# Backup progress (design)

Date: 2026-12-23
Status: approved (issue #28)

## Why

A running backup showed only `running`, not how far along it is. It can also
slow the NAS down, so `synoctl status` should mention it.

## Design

- `SYNO.Backup.Task` `status` sends a `progress` block while a task runs, and
  none while it is idle. Its `progress` field is a whole percent. synoctl
  already makes this call.
- `backups list`, `list --wide` and `backups get` show `running 42%`.
- JSON adds `"progress": 42`, only while the task runs. `status` stays
  `"running"`, so filters and scripts keep working.
- `synoctl status` shows `running: <task> (42%)` at `info`, which does not
  change the exit code.
- No usable percentage (no block, `show_progress` false, another shape):
  plain `running`, never an error.

## Non-goals

Byte counts, speed, time left, and a live view.

## Approaches

- **Percentage in STATUS (picked):** like `scrubbing 12%` in `status`.
- A PROGRESS column: empty almost all the time.
- Computing it from `processed_size` / `total_size`: gains decimals, but can
  disagree with DSM's own number.
