# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.6.0](https://github.com/bwilczynski/synoctl/compare/v0.5.2...v0.6.0) - 2026-12-23

### Added

- [**breaking**] hide secret environment values in containers get
- show the progress of a running backup

## [0.5.2](https://github.com/bwilczynski/synoctl/compare/v0.5.1...v0.5.2) - 2026-12-22

### Fixed

- a data scrub is info, not an unknown volume state

## [0.5.1](https://github.com/bwilczynski/synoctl/compare/v0.5.0...v0.5.1) - 2026-12-21

### Added

- show why a backup task needs attention

### Fixed

- read backup times that carry seconds
- restore-only backup tasks are errors

## [0.5.0](https://github.com/bwilczynski/synoctl/compare/v0.4.0...v0.5.0) - 2026-12-19

### Added

- [**breaking**] typed data on status rows

## [0.4.0](https://github.com/bwilczynski/synoctl/compare/v0.3.0...v0.4.0) - 2026-12-02

### Added

- [**breaking**] degraded volumes are errors, repairs are info ([#19](https://github.com/bwilczynski/synoctl/pull/19))

## [0.3.0](https://github.com/bwilczynski/synoctl/compare/v0.2.1...v0.3.0) - 2026-10-25

### Added

- add backups logs

### Fixed

- seed the follow cursor with the whole overlap and match padded task IDs
- [**breaking**] label backup tasks as Hyper Backup does

## [0.2.1](https://github.com/bwilczynski/synoctl/compare/v0.2.0...v0.2.1) - 2026-10-18

### Fixed

- include storage-pool health in the status volumes row
- report an update only when the release is a newer version
- do not track updates for digest-pinned images with a tag

## [0.2.0](https://github.com/bwilczynski/synoctl/compare/v0.1.3...v0.2.0) - 2026-10-17

### Added

- [**breaking**] filter volumes and backups lists, show running containers and available updates by default

## [0.1.3](https://github.com/bwilczynski/synoctl/compare/v0.1.2...v0.1.3) - 2026-10-17

### Fixed

- keep warning when others can write the config
- warn about config permissions only when the file holds a secret

## [0.1.2](https://github.com/bwilczynski/synoctl/compare/v0.1.1...v0.1.2) - 2026-10-17

### Added

- find update sources from image labels ([#5](https://github.com/bwilczynski/synoctl/pull/5))

## [0.1.1](https://github.com/bwilczynski/synoctl/compare/v0.1.0...v0.1.1) - 2026-10-16

### Added

- read the password from a password_command

## [0.1.0](https://github.com/bwilczynski/synoctl/releases/tag/v0.1.0) - 2026-10-15

### Added

- config init and config check
- shell completion with NAS IDs
- synoctl command tree with table and JSON output
- one-screen NAS status with verdicts
- docker containers, images, networks and image update tracking
- system info, utilization, storage volumes and Hyper Backup tasks
- client for the DSM Web API with config, stored session and response cache

### Fixed

- drop restart count from container lists
- keep cached responses separate per DSM account
- hash cache file names so long requests are cached
