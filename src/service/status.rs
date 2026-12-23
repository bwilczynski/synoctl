//! `status`: one screen answering "is anything wrong on the NAS?", in the
//! style of `unifictl status`. Never fails: an area that cannot be read is
//! `unknown`, and one whose DSM package is missing is left out.

use jiff::Timestamp;

use super::volumes::{disk, volume_status, volumes};
use super::{BackupFilter, ContainerFilter, Service, UpdateFilter};
use crate::error::{Error, Result};
use crate::model::docker::{ContainerList, ContainerStatus, UpdateList, UpdateStatus};
use crate::model::{
    AreaData, BackupTask, BackupTaskList, BackupTaskResult, BackupTaskStatus, DiskStatus,
    NasStatus, StatusArea, StatusRow, SystemInfo, Verdict, VolumeStatus,
};
use crate::render::format::{format_bytes, format_uptime};

/// Volume use that warns, and that is an error.
pub const VOLUME_WARN_PCT: f64 = 80.0;
pub const VOLUME_ERROR_PCT: f64 = 95.0;
/// Disk temperature that warns.
pub const DISK_WARN_C: i64 = 50;

impl Service {
    pub fn status(&self, now: Timestamp) -> NasStatus {
        let (info, storage, containers, backups, updates) = std::thread::scope(|s| {
            let info = s.spawn(|| self.api.system_info());
            let storage = s.spawn(|| self.api.storage());
            let containers = s.spawn(|| self.list_containers(&ContainerFilter::default()));
            let backups = s.spawn(|| self.list_backups(&BackupFilter::default()));
            let updates = s.spawn(|| self.list_updates(&UpdateFilter::default(), false, now));
            (
                join(info),
                join(storage),
                join(containers),
                join(backups),
                join(updates),
            )
        });
        let mut rows = vec![system_row(info.map(|i| {
            let uptime = super::parse_uptime(&i.up_time).unwrap_or(0);
            let warn = i.temperature_warning || i.sys_tempwarn;
            (
                SystemInfo {
                    model: i.model,
                    firmware: i.firmware_ver,
                    ram_mb: i.ram_size,
                    uptime_seconds: uptime,
                },
                i.sys_temp,
                warn,
            )
        }))];
        match storage {
            Ok(st) => {
                rows.push(volumes_row(&st));
                rows.push(disks_row(&st));
            }
            Err(e) => {
                rows.push(unknown(StatusArea::Volumes, "storage", &e));
                rows.push(unknown(StatusArea::Disks, "storage", &e));
            }
        }
        rows.extend(optional(
            StatusArea::Containers,
            "containers",
            containers,
            containers_row,
        ));
        rows.extend(optional(
            StatusArea::Backups,
            "backup tasks",
            backups.map(|w| w.data),
            backups_row,
        ));
        rows.extend(optional(StatusArea::Updates, "releases", updates, |w| {
            updates_row(&w.data, &w.warnings)
        }));
        NasStatus { rows }
    }
}

fn join<T>(h: std::thread::ScopedJoinHandle<'_, T>) -> T {
    h.join().unwrap_or_else(|p| std::panic::resume_unwind(p))
}

fn row(area: StatusArea, verdict: Verdict, summary: String, problems: Vec<String>) -> StatusRow {
    StatusRow {
        area,
        verdict,
        summary,
        problems,
        data: None,
    }
}

impl StatusRow {
    fn with(mut self, data: AreaData) -> Self {
        self.data = Some(data);
        self
    }
}

fn unknown(area: StatusArea, what: &str, e: &Error) -> StatusRow {
    row(
        area,
        Verdict::Unknown,
        format!("cannot read {what}: {e}"),
        Vec::new(),
    )
}

/// A row for an area whose DSM package may be missing: left out then.
fn optional<T>(
    area: StatusArea,
    what: &str,
    r: Result<T>,
    f: impl FnOnce(T) -> StatusRow,
) -> Option<StatusRow> {
    match r {
        Ok(v) => Some(f(v)),
        Err(Error::NotInstalled(_)) => None,
        Err(e) => Some(unknown(area, what, &e)),
    }
}

fn rank(v: Verdict) -> u8 {
    match v {
        Verdict::Ok => 0,
        Verdict::Info => 1,
        Verdict::Unknown => 2,
        Verdict::Warn => 3,
        Verdict::Error => 4,
    }
}

fn worst(a: Verdict, b: Verdict) -> Verdict {
    if rank(b) > rank(a) { b } else { a }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn system_row(r: Result<(SystemInfo, i64, bool)>) -> StatusRow {
    match r {
        Ok((info, temp, warn)) => {
            let data = AreaData::System {
                uptime_seconds: info.uptime_seconds,
                temperature_c: temp,
                temperature_warning: warn,
            };
            row(
                StatusArea::System,
                if warn { Verdict::Warn } else { Verdict::Ok },
                format!(
                    "{}  {}  up {}  {temp}°C",
                    info.model,
                    info.firmware,
                    format_uptime(info.uptime_seconds)
                ),
                if warn {
                    vec!["system temperature warning".into()]
                } else {
                    Vec::new()
                },
            )
            .with(data)
        }
        Err(e) => unknown(StatusArea::System, "system info", &e),
    }
}

/// Degraded has lost its redundancy: a disk to replace. A repair or a data
/// scrub settles on its own. A state we don't know is worth a look.
fn volume_verdict(s: VolumeStatus) -> Verdict {
    match s {
        VolumeStatus::Normal => Verdict::Ok,
        VolumeStatus::Repairing | VolumeStatus::Scrubbing => Verdict::Info,
        VolumeStatus::Unknown => Verdict::Warn,
        VolumeStatus::Degraded | VolumeStatus::Crashed => Verdict::Error,
    }
}

/// The state as a status line names it: a scrub carries its progress, as
/// DSM shows it, when DSM reports one.
fn state_text(s: VolumeStatus, progress: &crate::dsm::types::Progress) -> String {
    match progress.percent.parse::<f64>() {
        Ok(pct) if s == VolumeStatus::Scrubbing => format!("{} {pct:.0}%", s.as_str()),
        _ => s.as_str().to_string(),
    }
}

/// Volumes and the storage pools under them: a pool can fail while its
/// volumes still read normal. Problems are listed worst first, so a
/// shortened line keeps the one that set the verdict.
fn volumes_row(st: &crate::dsm::types::Storage) -> StatusRow {
    let vols = volumes(st);
    let mut verdict = Verdict::Ok;
    let mut problems: Vec<(Verdict, String)> = Vec::new();
    for p in &st.storage_pools {
        let status = volume_status(&p.status);
        let state = volume_verdict(status);
        if state != Verdict::Ok {
            let on: Vec<&str> = st
                .volumes
                .iter()
                .filter(|v| v.pool_path == p.id)
                .map(|v| v.id.as_str())
                .collect();
            let mut problem = format!("pool {} {}", p.id, state_text(status, &p.progress));
            if !on.is_empty() {
                problem.push_str(&format!(" ({})", on.join(", ")));
            }
            problems.push((state, problem));
            verdict = worst(verdict, state);
        }
    }
    for v in &vols {
        let state = volume_verdict(v.status);
        let raw = st.volumes.iter().find(|r| r.id == v.id);
        // A pool line already names its volumes: a scrub or repair runs on
        // the pool, and DSM reports the same state on each volume. Compared
        // as DSM spells it: two states synoctl does not know both read
        // `unknown`, yet may be different faults.
        let same_as_pool = raw.is_some_and(|r| {
            st.storage_pools
                .iter()
                .any(|p| p.id == r.pool_path && p.status == r.status)
        });
        if state != Verdict::Ok && !same_as_pool {
            let text = raw.map_or_else(
                || v.status.as_str().to_string(),
                |r| state_text(v.status, &r.progress),
            );
            problems.push((state, format!("{} {text}", v.id)));
            verdict = worst(verdict, state);
        }
        if let Some(pct) = v.used_percent().filter(|p| *p >= VOLUME_WARN_PCT) {
            let level = if pct >= VOLUME_ERROR_PCT {
                Verdict::Error
            } else {
                Verdict::Warn
            };
            problems.push((
                level,
                format!(
                    "{} {pct:.0}% used ({} of {})",
                    v.id,
                    format_bytes(v.used_bytes),
                    format_bytes(v.total_bytes)
                ),
            ));
            verdict = worst(verdict, level);
        }
    }
    // Stable: traversal order is kept within a verdict.
    problems.sort_by_key(|(v, _)| std::cmp::Reverse(rank(*v)));
    row(
        StatusArea::Volumes,
        verdict,
        plural(vols.len(), "volume", "volumes"),
        problems.into_iter().map(|(_, p)| p).collect(),
    )
    .with(AreaData::Volumes { items: vols })
}

fn disks_row(st: &crate::dsm::types::Storage) -> StatusRow {
    let disks: Vec<_> = st.disks.iter().map(disk).collect();
    let mut verdict = Verdict::Ok;
    let mut problems = Vec::new();
    for d in &disks {
        let state = match d.status {
            DiskStatus::Normal => Verdict::Ok,
            DiskStatus::Warning => Verdict::Warn,
            DiskStatus::Failing | DiskStatus::Critical => Verdict::Error,
        };
        if state != Verdict::Ok {
            problems.push(format!("{} {}", d.id, d.status.as_str()));
            verdict = worst(verdict, state);
        }
        if d.temperature_celsius >= DISK_WARN_C {
            problems.push(format!("{} {}°C", d.id, d.temperature_celsius));
            verdict = worst(verdict, Verdict::Warn);
        }
    }
    let hottest_c = disks.iter().map(|d| d.temperature_celsius).max();
    let mut summary = plural(disks.len(), "disk", "disks");
    if let Some(max) = hottest_c {
        summary.push_str(&format!(", hottest {max}°C"));
    }
    row(StatusArea::Disks, verdict, summary, problems).with(AreaData::Disks {
        count: disks.len(),
        hottest_c,
    })
}

fn containers_row(list: ContainerList) -> StatusRow {
    let running = list
        .items
        .iter()
        .filter(|c| c.status == ContainerStatus::Running)
        .count();
    let mut verdict = Verdict::Ok;
    let mut problems = Vec::new();
    for (status, label, level) in [
        (ContainerStatus::Dead, "dead", Verdict::Error),
        (ContainerStatus::Restarting, "restarting", Verdict::Warn),
        (ContainerStatus::Paused, "paused", Verdict::Warn),
        (ContainerStatus::Stopped, "stopped", Verdict::Warn),
    ] {
        let names: Vec<&str> = list
            .items
            .iter()
            .filter(|c| c.status == status)
            .map(|c| c.name.as_str())
            .collect();
        if !names.is_empty() {
            problems.push(format!("{label}: {}", names.join(", ")));
            verdict = worst(verdict, level);
        }
    }
    row(
        StatusArea::Containers,
        verdict,
        format!("{running} of {} running", list.items.len()),
        problems,
    )
    .with(AreaData::Containers {
        running,
        total: list.items.len(),
    })
}

/// Problems ranked like Hyper Backup's task list: a task's
/// state comes first, and its last result counts only while it is idle.
fn backups_row(list: BackupTaskList) -> StatusRow {
    let mut verdict = Verdict::Ok;
    let mut problems = Vec::new();
    type Matches = fn(&BackupTask) -> bool;
    let groups: [(&str, Verdict, Matches); 8] = [
        ("failed", Verdict::Error, |t| {
            idle(t, BackupTaskResult::Failed)
        }),
        ("canceled", Verdict::Error, |t| {
            idle(t, BackupTaskResult::Canceled)
        }),
        ("error", Verdict::Error, |t| {
            t.status == BackupTaskStatus::Error
        }),
        ("warning", Verdict::Warn, |t| {
            idle(t, BackupTaskResult::Warning)
        }),
        ("suspended", Verdict::Warn, |t| {
            t.status == BackupTaskStatus::Suspended
        }),
        ("result unknown", Verdict::Warn, |t| {
            idle(t, BackupTaskResult::Unknown)
        }),
        ("checking", Verdict::Info, |t| {
            t.status == BackupTaskStatus::Checking
        }),
        // Nothing wrong, but it can slow the NAS down.
        ("running", Verdict::Info, |t| {
            t.status == BackupTaskStatus::Running
        }),
    ];
    for (label, level, matches) in groups {
        let names: Vec<String> = list
            .items
            .iter()
            .filter(|t| matches(t))
            .map(|t| match (t.status, t.progress, &t.error) {
                (BackupTaskStatus::Running, Some(pct), _) => format!("{} ({pct}%)", t.name),
                // An error left from an earlier run.
                (BackupTaskStatus::Running, None, _) | (_, _, None) => t.name.clone(),
                (_, _, Some(e)) => format!("{} ({e})", t.name),
            })
            .collect();
        if !names.is_empty() {
            problems.push(format!("{label}: {}", names.join(", ")));
            verdict = worst(verdict, level);
        }
    }
    row(
        StatusArea::Backups,
        verdict,
        plural(list.items.len(), "task", "tasks"),
        problems,
    )
    .with(AreaData::Backups {
        tasks: list.items.len(),
    })
}

/// An idle task whose last run ended `r`; DSM shows a busy task's activity
/// instead of its last result.
fn idle(t: &BackupTask, r: BackupTaskResult) -> bool {
    t.status == BackupTaskStatus::Idle && t.last_result == r
}

fn updates_row(list: &UpdateList, warnings: &[String]) -> StatusRow {
    let behind: Vec<String> = list
        .items
        .iter()
        .filter(|u| u.status == UpdateStatus::UpdateAvailable)
        .map(|u| format!("{} {} → {}", u.name, u.current_version, u.latest_version))
        .collect();
    let count = |st| list.items.iter().filter(|u| u.status == st).count();
    let data = AreaData::Updates {
        behind: behind.len(),
        up_to_date: count(UpdateStatus::UpToDate),
        total: list.items.len(),
    };
    if !behind.is_empty() {
        return row(
            StatusArea::Updates,
            Verdict::Info,
            format!("{} behind", plural(behind.len(), "container", "containers")),
            vec![behind.join(", ")],
        )
        .with(data);
    }
    let lookup_failed = warnings
        .iter()
        .find(|w| w.starts_with("release lookup for "));
    let stale = list.items.iter().any(|u| u.status == UpdateStatus::Stale);
    if let (Some(w), true) = (lookup_failed, stale) {
        return row(
            StatusArea::Updates,
            Verdict::Unknown,
            format!("cannot read releases: {w}"),
            Vec::new(),
        );
    }
    let mut parts = vec![format!(
        "{} of {} up to date",
        count(UpdateStatus::UpToDate),
        list.items.len()
    )];
    if stale {
        parts.push(format!("{} not checked yet", count(UpdateStatus::Stale)));
    }
    let unknown = count(UpdateStatus::Unknown);
    if unknown > 0 {
        parts.push(format!("{unknown} without a release source"));
    }
    let incomparable = count(UpdateStatus::Incomparable);
    if incomparable > 0 {
        parts.push(format!("{incomparable} with tags that cannot be compared"));
    }
    row(
        StatusArea::Updates,
        Verdict::Ok,
        parts.join(", "),
        Vec::new(),
    )
    .with(data)
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;

    use super::*;
    use crate::dsm::fixtures::FixtureApi;
    use crate::model::StatusArea::*;
    use crate::model::Verdict::*;
    use crate::releases::{FixtureReleases, Release, Repo};
    use crate::service::testutil::{fixtures, svc};

    fn now() -> Timestamp {
        "2026-04-25T12:00:00Z".parse().unwrap()
    }

    fn releases() -> FixtureReleases {
        FixtureReleases::of([
            (
                Repo::github("immich-app/immich-server"),
                Release {
                    tag_name: "v2.6.3".into(),
                    html_url: "https://github.com/immich-app/immich-server/releases/tag/v2.6.3"
                        .into(),
                    published_at: now(),
                },
            ),
            (
                Repo::github("immich-app/immich-machine-learning"),
                Release {
                    tag_name: "v2.7.0".into(),
                    html_url:
                        "https://github.com/immich-app/immich-machine-learning/releases/tag/v2.7.0"
                            .into(),
                    published_at: now(),
                },
            ),
        ])
    }

    fn status(api: FixtureApi) -> NasStatus {
        svc(api)
            .with_updates(Box::new(releases()), vec![], String::new())
            .status(now())
    }

    fn verdicts(s: &NasStatus) -> Vec<(StatusArea, Verdict)> {
        s.rows.iter().map(|r| (r.area, r.verdict)).collect()
    }

    fn row(s: &NasStatus, area: StatusArea) -> &StatusRow {
        s.rows.iter().find(|r| r.area == area).unwrap()
    }

    #[test]
    fn fixture_status() {
        let s = status(fixtures());
        assert_eq!(
            verdicts(&s),
            [
                (System, Ok),
                (Volumes, Ok),
                (Disks, Ok),
                (Containers, Warn),
                (Backups, Warn),
                (Updates, Info)
            ]
        );
        assert_eq!(
            row(&s, System).summary,
            "DS918+  DSM 7.1.1-42962 Update 9  up 4d 4h 0m 0s  43°C"
        );
        assert_eq!(row(&s, Volumes).summary, "1 volume");
        assert!(row(&s, Volumes).problems.is_empty());
        assert_eq!(row(&s, Disks).summary, "4 disks, hottest 41°C");
        assert_eq!(row(&s, Containers).summary, "2 of 3 running");
        assert_eq!(row(&s, Containers).problems, ["stopped: prometheus"]);
        assert_eq!(row(&s, Backups).summary, "2 tasks");
        assert_eq!(
            row(&s, Backups).problems,
            ["result unknown: Backup to REMOTE"]
        );
        assert_eq!(row(&s, Updates).summary, "1 container behind");
        assert_eq!(
            row(&s, Updates).problems,
            ["immich_machine_learning v2.6.3 → v2.7.0"]
        );
        assert!(!s.has_error());
    }

    #[test]
    fn status_rows_carry_data() {
        let s = status(fixtures());
        assert_eq!(
            row(&s, System).data,
            Some(AreaData::System {
                uptime_seconds: 4 * 86400 + 4 * 3600,
                temperature_c: 43,
                temperature_warning: false
            })
        );
        assert_eq!(
            row(&s, Volumes).data,
            Some(AreaData::Volumes {
                items: volumes(&fixtures().storage)
            })
        );
        assert_eq!(
            row(&s, Disks).data,
            Some(AreaData::Disks {
                count: 4,
                hottest_c: Some(41)
            })
        );
        assert_eq!(
            row(&s, Containers).data,
            Some(AreaData::Containers {
                running: 2,
                total: 3
            })
        );
        assert_eq!(row(&s, Backups).data, Some(AreaData::Backups { tasks: 2 }));
        assert_eq!(
            row(&s, Updates).data,
            Some(AreaData::Updates {
                behind: 1,
                up_to_date: 1,
                total: 3
            })
        );
        let mut api = fixtures();
        api.storage.disks.clear();
        assert_eq!(
            row(&status(api), Disks).data,
            Some(AreaData::Disks {
                count: 0,
                hottest_c: None
            })
        );
    }

    #[test]
    fn status_data_json_shape() {
        let s = status(fixtures());
        let data = |a| serde_json::to_value(row(&s, a)).unwrap()["data"].clone();
        assert_eq!(
            data(System),
            serde_json::json!({"kind": "system", "uptimeSeconds": 360000,
                "temperatureC": 43, "temperatureWarning": false})
        );
        assert_eq!(
            data(Disks),
            serde_json::json!({"kind": "disks", "count": 4, "hottestC": 41})
        );
        assert_eq!(
            data(Updates),
            serde_json::json!({"kind": "updates", "behind": 1, "upToDate": 1, "total": 3})
        );
        assert_eq!(
            data(Containers),
            serde_json::json!({"kind": "containers", "running": 2, "total": 3})
        );
        assert_eq!(
            data(Backups),
            serde_json::json!({"kind": "backups", "tasks": 2})
        );
        assert_eq!(
            data(Volumes),
            serde_json::json!({"kind": "volumes", "items": [{
                "id": "volume_1", "name": "volume_1", "status": "normal",
                "raidType": "single", "fileSystem": "btrfs",
                "totalBytes": 11508017246208_i64, "usedBytes": 8230588534784_i64}]})
        );
        let mut api = fixtures();
        api.storage.disks.clear();
        assert_eq!(
            serde_json::to_value(row(&status(api), Disks)).unwrap()["data"],
            serde_json::json!({"kind": "disks", "count": 0})
        );
    }

    #[test]
    fn unknown_rows_carry_no_data() {
        let e = crate::error::Error::NotInstalled("x".into());
        let u = unknown(Containers, "containers", &e);
        assert_eq!(u.data, None);
        assert!(serde_json::to_value(&u).unwrap().get("data").is_none());
    }

    fn with_usage(api: &mut FixtureApi, pct: i64) {
        let v = &mut api.storage.volumes[0].size;
        v.total = "1000".into();
        v.used = (pct * 10).to_string();
    }

    #[test]
    fn volume_thresholds() {
        let mut api = fixtures();
        with_usage(&mut api, 79);
        assert_eq!(row(&status(api), Volumes).verdict, Ok);
        let mut api = fixtures();
        with_usage(&mut api, 80);
        let s = status(api);
        assert_eq!(row(&s, Volumes).verdict, Warn);
        assert_eq!(
            row(&s, Volumes).problems,
            ["volume_1 80% used (800 B of 1000 B)"]
        );
        let mut api = fixtures();
        with_usage(&mut api, 95);
        assert_eq!(row(&status(api), Volumes).verdict, Error);
        let mut api = fixtures();
        api.storage.volumes[0].status = "crashed".into();
        let s = status(api);
        assert_eq!(row(&s, Volumes).verdict, Error);
        assert_eq!(row(&s, Volumes).problems, ["volume_1 crashed"]);
        let mut api = fixtures();
        api.storage.volumes[0].status = "degraded".into();
        let s = status(api);
        assert_eq!(row(&s, Volumes).verdict, Error, "redundancy is gone");
        assert!(s.has_error());
        let mut api = fixtures();
        api.storage.volumes[0].status = "repairing".into();
        assert_eq!(
            row(&status(api), Volumes).verdict,
            Info,
            "settles on its own"
        );
        let mut api = fixtures();
        api.storage.volumes[0].status = "migrating".into();
        let s = status(api);
        assert_eq!(row(&s, Volumes).verdict, Warn, "a state we don't know");
        assert_eq!(row(&s, Volumes).problems, ["volume_1 unknown"]);
    }

    #[test]
    fn volume_problems_are_listed_worst_first() {
        let mut api = fixtures();
        api.storage.storage_pools[0].status = "repairing".into();
        let mut second = api.storage.volumes[0].clone();
        second.id = "volume_2".into();
        second.status = "migrating".into();
        api.storage.volumes.push(second);
        let mut third = api.storage.volumes[0].clone();
        third.id = "volume_3".into();
        third.status = "degraded".into();
        api.storage.volumes.push(third);
        let s = status(api);
        assert_eq!(row(&s, Volumes).verdict, Error);
        assert_eq!(
            row(&s, Volumes).problems,
            [
                "volume_3 degraded",
                "volume_2 unknown",
                "pool reuse_1 repairing (volume_1, volume_2, volume_3)",
            ]
        );
    }

    /// DSM while a data scrub runs: pool and volume both read
    /// `background_scrubbing`, with the pool's progress.
    #[test]
    fn scrubbing_is_info_with_progress() {
        let mut api = fixtures();
        let pool = &mut api.storage.storage_pools[0];
        pool.status = "background_scrubbing".into();
        pool.progress.percent = "12.34".into();
        let vol = &mut api.storage.volumes[0];
        vol.status = "background_scrubbing".into();
        vol.progress.percent = "12.34".into();
        let s = status(api);
        assert_eq!(row(&s, Volumes).verdict, Info, "maintenance, not a fault");
        assert_eq!(
            row(&s, Volumes).problems,
            ["pool reuse_1 scrubbing 12% (volume_1)"],
            "the volume line would only repeat its pool's"
        );
        assert!(!s.has_error());

        let mut api = fixtures();
        api.storage.storage_pools[0].status = "background_scrubbing".into();
        assert_eq!(
            row(&status(api), Volumes).problems,
            ["pool reuse_1 scrubbing (volume_1)"],
            "no progress, no percentage"
        );

        let mut api = fixtures();
        api.storage.volumes[0].status = "background_scrubbing".into();
        api.storage.volumes[0].progress.percent = "50".into();
        assert_eq!(
            row(&status(api), Volumes).problems,
            ["volume_1 scrubbing 50%"],
            "a volume whose pool reads otherwise keeps its own line"
        );

        let mut api = fixtures();
        api.storage.storage_pools[0].status = "migrating".into();
        api.storage.volumes[0].status = "expanding".into();
        assert_eq!(
            row(&status(api), Volumes).problems,
            ["pool reuse_1 unknown (volume_1)", "volume_1 unknown"],
            "two states we don't know may be two different faults"
        );
    }

    #[test]
    fn pool_health() {
        let mut api = fixtures();
        api.storage.storage_pools[0].status = "crashed".into();
        let s = status(api);
        assert_eq!(row(&s, Volumes).verdict, Error);
        assert_eq!(
            row(&s, Volumes).problems,
            ["pool reuse_1 crashed (volume_1)"]
        );
        assert!(s.has_error());
        for (state, verdict) in [("degraded", Error), ("repairing", Info)] {
            let mut api = fixtures();
            api.storage.storage_pools[0].status = state.into();
            let s = status(api);
            assert_eq!(row(&s, Volumes).verdict, verdict, "{state}");
            assert_eq!(
                row(&s, Volumes).problems,
                [format!("pool reuse_1 {state} (volume_1)")]
            );
            assert!(
                matches!(&row(&s, Volumes).data, Some(AreaData::Volumes { items }) if !items.is_empty()),
                "{state}"
            );
        }
    }

    #[test]
    fn disk_thresholds() {
        let mut api = fixtures();
        api.storage.disks[1].temp = 50;
        let s = status(api);
        assert_eq!(row(&s, Disks).verdict, Warn);
        assert_eq!(row(&s, Disks).problems, ["sdb 50°C"]);
        for (st, v) in [("warning", Warn), ("failing", Error), ("critical", Error)] {
            let mut api = fixtures();
            api.storage.disks[0].status = st.into();
            let s = status(api);
            assert_eq!(row(&s, Disks).verdict, v, "{st}");
            assert_eq!(row(&s, Disks).problems, [format!("sda {st}")]);
        }
    }

    #[test]
    fn dead_container_is_error() {
        let mut api = fixtures();
        api.containers.as_mut().unwrap().containers[0].state.dead = true;
        let s = status(api);
        assert_eq!(row(&s, Containers).verdict, Error);
        assert_eq!(
            row(&s, Containers).problems,
            ["dead: immich_server", "stopped: prometheus"]
        );
        assert_eq!(
            row(&s, Containers).data,
            Some(AreaData::Containers {
                running: 1,
                total: 3
            })
        );
        assert!(s.has_error());
    }

    #[test]
    fn all_running_is_ok() {
        let mut api = fixtures();
        api.containers.as_mut().unwrap().containers[2].state.running = true;
        assert_eq!(row(&status(api), Containers).verdict, Ok);
    }

    #[test]
    fn failed_backup_is_error() {
        let mut api = fixtures();
        api.backup_statuses.get_mut(&3).unwrap().last_bkp_result = "error".into();
        let s = status(api);
        assert_eq!(row(&s, Backups).verdict, Error);
        assert_eq!(row(&s, Backups).problems[0], "failed: Backup to LOCAL");
        assert!(s.has_error());
    }

    #[test]
    fn backup_problem_names_dsm_error() {
        let mut api = fixtures();
        let st = api.backup_statuses.get_mut(&3).unwrap();
        st.last_bkp_error = "SYNO.SDS.Backup.Application:error:status_target_broken".into();
        api.backup_tasks.as_mut().unwrap().task_list[0].state = "restore_only".into();
        let s = status(api);
        assert_eq!(row(&s, Backups).verdict, Error);
        assert_eq!(
            row(&s, Backups).problems,
            [
                "error: Backup to LOCAL (destination corrupted)",
                "result unknown: Backup to REMOTE"
            ]
        );
    }

    #[test]
    fn suspended_backup_warns() {
        let mut api = fixtures();
        api.backup_statuses.get_mut(&3).unwrap().last_bkp_result = "suspend".into();
        api.backup_tasks.as_mut().unwrap().task_list.truncate(1);
        let s = status(api);
        assert_eq!(row(&s, Backups).verdict, Warn);
        assert_eq!(row(&s, Backups).problems, ["suspended: Backup to LOCAL"]);
    }

    /// Fixture task 3 alone, its list `state`/`status` and last result set.
    fn one_task(state: &str, activity: &str, last: &str) -> NasStatus {
        let mut api = fixtures();
        api.backup_statuses.get_mut(&3).unwrap().last_bkp_result = last.into();
        let tasks = api.backup_tasks.as_mut().unwrap();
        tasks.task_list.truncate(1);
        tasks.task_list[0].state = state.into();
        tasks.task_list[0].status = activity.into();
        status(api)
    }

    #[test]
    fn backup_row_follows_dsm_labels() {
        for (state, st, last, verdict, problems) in [
            (
                "backupable",
                "none",
                "partial",
                Warn,
                vec!["warning: Backup to LOCAL"],
            ),
            (
                "backupable",
                "none",
                "cancel",
                Error,
                vec!["canceled: Backup to LOCAL"],
            ),
            (
                "backupable",
                "none",
                "none",
                Warn,
                vec!["result unknown: Backup to LOCAL"],
            ),
            // A busy task shows its activity, not an earlier failure.
            (
                "backupable",
                "backup",
                "failed",
                Info,
                vec!["running: Backup to LOCAL"],
            ),
            // Integrity check waiting for an offline target.
            (
                "error_detect",
                "none",
                "failed",
                Info,
                vec!["checking: Backup to LOCAL"],
            ),
            (
                "unauth",
                "none",
                "done",
                Error,
                vec!["error: Backup to LOCAL"],
            ),
            (
                "broken",
                "none",
                "done",
                Error,
                vec!["error: Backup to LOCAL"],
            ),
        ] {
            let s = one_task(state, st, last);
            assert_eq!(
                (row(&s, Backups).verdict, row(&s, Backups).problems.clone()),
                (verdict, problems.iter().map(|p| p.to_string()).collect()),
                "{state}/{st}/{last}"
            );
        }
    }

    #[test]
    fn running_backup_is_info_with_progress() {
        let mut api = fixtures();
        let st = api.backup_statuses.get_mut(&3).unwrap();
        st.progress = Some(42);
        st.last_bkp_error = "SYNO.SDS.Backup.Application:error:status_target_broken".into();
        let tasks = api.backup_tasks.as_mut().unwrap();
        tasks.task_list.truncate(1);
        tasks.task_list[0].status = "backup".into();
        let s = status(api);
        assert_eq!(row(&s, Backups).verdict, Info);
        assert_eq!(
            row(&s, Backups).problems,
            ["running: Backup to LOCAL (42%)"]
        );
        assert!(!s.has_error());
    }

    #[test]
    fn running_backup_does_not_hide_a_failed_one() {
        let mut api = fixtures();
        api.backup_statuses.get_mut(&3).unwrap().last_bkp_result = "failed".into();
        let running = crate::dsm::types::BackupTaskStatus {
            last_bkp_result: "backingup".into(),
            progress: Some(42),
            ..Default::default()
        };
        api.backup_statuses.insert(4, running);
        api.backup_tasks.as_mut().unwrap().task_list[1].status = "backup".into();
        let s = status(api);
        assert_eq!(row(&s, Backups).verdict, Error);
        assert_eq!(
            row(&s, Backups).problems,
            ["failed: Backup to LOCAL", "running: Backup to REMOTE (42%)"]
        );
        assert!(s.has_error());
    }

    #[test]
    fn healthy_backups_are_ok() {
        // Task 3 ends `done` with error code 4401, which DSM shows as success.
        let mut api = fixtures();
        api.backup_tasks.as_mut().unwrap().task_list.truncate(1);
        let s = status(api);
        assert_eq!(
            (row(&s, Backups).verdict, row(&s, Backups).summary.as_str()),
            (Ok, "1 task")
        );
    }

    #[test]
    fn system_temperature_warning() {
        let mut api = fixtures();
        api.system_info.temperature_warning = true;
        let s = status(api);
        assert_eq!(row(&s, System).verdict, Warn);
        assert_eq!(row(&s, System).problems, ["system temperature warning"]);
        assert!(matches!(
            row(&s, System).data,
            Some(AreaData::System {
                temperature_warning: true,
                ..
            })
        ));
    }

    #[test]
    fn unreadable_area_is_unknown_not_failure() {
        let mut api = fixtures();
        api.fail_only = vec!["storage"];
        let s = status(api);
        assert_eq!(row(&s, Volumes).verdict, Unknown);
        assert_eq!(row(&s, Disks).verdict, Unknown);
        assert!(
            row(&s, Volumes)
                .summary
                .starts_with("cannot read storage: ")
        );
        assert_eq!(row(&s, Volumes).data, None);
        assert_eq!(row(&s, Disks).data, None);
        assert_eq!(row(&s, System).verdict, Ok);
        assert!(!s.has_error());
    }

    #[test]
    fn missing_packages_drop_rows() {
        let mut api = fixtures();
        api.containers = None;
        api.backup_tasks = None;
        assert_eq!(
            verdicts(&status(api))
                .iter()
                .map(|(a, _)| *a)
                .collect::<Vec<_>>(),
            [System, Volumes, Disks]
        );
    }

    #[test]
    fn updates_up_to_date_or_unchecked() {
        let mut api = fixtures();
        api.containers.as_mut().unwrap().containers[1].image =
            "ghcr.io/immich-app/immich-machine-learning:v2.7.0".into();
        let s = status(api);
        assert_eq!(
            (row(&s, Updates).verdict, row(&s, Updates).summary.as_str()),
            (Ok, "2 of 3 up to date, 1 without a release source")
        );
        assert_eq!(
            row(&s, Updates).data,
            Some(AreaData::Updates {
                behind: 0,
                up_to_date: 2,
                total: 3
            })
        );
        let s = svc(fixtures()).status(now());
        assert_eq!(
            (row(&s, Updates).verdict, row(&s, Updates).summary.as_str()),
            (
                Ok,
                "0 of 3 up to date, 2 not checked yet, 1 without a release source"
            )
        );
        assert_eq!(
            row(&s, Updates).data,
            Some(AreaData::Updates {
                behind: 0,
                up_to_date: 0,
                total: 3
            })
        );
    }

    #[test]
    fn incomparable_tags_are_counted() {
        let mut api = fixtures();
        api.containers.as_mut().unwrap().containers[1].image =
            "ghcr.io/immich-app/immich-machine-learning:stable".into();
        let s = status(api);
        assert_eq!(
            (row(&s, Updates).verdict, row(&s, Updates).summary.as_str()),
            (
                Ok,
                "1 of 3 up to date, 1 without a release source, 1 with tags that cannot be compared"
            )
        );
        assert_eq!(
            row(&s, Updates).data,
            Some(AreaData::Updates {
                behind: 0,
                up_to_date: 1,
                total: 3
            })
        );
    }

    struct RateLimited;
    impl crate::releases::Releases for RateLimited {
        fn latest(
            &self,
            repos: &std::collections::BTreeSet<Repo>,
            _: bool,
        ) -> (std::collections::BTreeMap<Repo, Release>, Vec<String>) {
            let warnings = repos
                .iter()
                .map(|r| {
                    format!(
                        "release lookup for {} failed: rate limited (set GITHUB_TOKEN)",
                        r.path
                    )
                })
                .collect();
            (Default::default(), warnings)
        }
    }

    #[test]
    fn failed_release_lookup_is_unknown() {
        let s = svc(fixtures())
            .with_updates(Box::new(RateLimited), vec![], String::new())
            .status(now());
        let r = row(&s, Updates);
        assert_eq!(r.verdict, Unknown);
        assert!(
            r.summary
                .starts_with("cannot read releases: release lookup for "),
            "{}",
            r.summary
        );
        assert_eq!(r.data, None);
        assert!(!s.has_error());
    }

    #[test]
    fn json_is_rows() {
        let v = serde_json::to_value(status(fixtures())).unwrap();
        assert_eq!(v["rows"][3]["area"], "containers");
        assert_eq!(v["rows"][3]["verdict"], "warn");
        assert_eq!(v["rows"][3]["problems"][0], "stopped: prometheus");
    }
}
