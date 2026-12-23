# Changelog

All notable changes to DiskForge are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the version numbers follow
[Semantic Versioning](https://semver.org/).

## [1.1.0] - 2026-12-23

### Added

- **Problem areas list on the Surface scan page**: every slow or unreadable stretch with its position, size and the drive letter it belongs to, and a button that saves the list as CSV.
- **A surface scan goes on in the notification area.** Closing the window used to stop it without a word. Now it continues, and a notification tells you when it is finished.

### Fixed

- **Another disk's health could be shown** for a sleeping disk after drives were swapped: values were carried over by disk number and size only. The drive's identity is now compared, and a different drive is read again.
- **Unplugging a drive during a surface scan** marked everything after that point as unreadable. The scan now ends and says that the drive is gone.
- The surface scan skipped the last part of a drive when its size was not a whole number of megabytes.
- The surface scan refuses to start when the chosen drive was replaced by another one in the meantime.
- "All drives look healthy" was shown even when some drives could not be read. Those are now counted as unknown.
- **Temperature alerts came twice**, the second time as "Health is now Watch", and that one even came with temperature alerts switched off.
- After "Restart as administrator", starting DiskForge again opened a second copy instead of showing the running one.
- **Damaged files no longer lose everything.** Settings, speed test results and the health history keep every readable part, a copy of the damaged file is kept, and files are saved in one step, so a power cut cannot cut them off.
- Errors while saving the health history or deleting a speed test result were not shown.
- "Delete the health history" now asks for a second click.

## [1.0.2] - 2026-12-19

### Changed

- **Updated dependencies: security fixes.** serde_json 1.0.157 (three advisories in 1.0.154) and newer serde, serde_core, serde_derive and owned_ttf_parser (the old versions were yanked).
- The release build now uses exactly the versions in Cargo.lock (`cargo build --locked`), and Cargo.toml states the minimum Rust version (1.88).
- Small code tidy-ups for the newest Rust lints; no change in behaviour.

## [1.0.1] - 2026-12-05

### Fixed

- **Maximum link speed**: "Connection speed" now always shows the fastest link the drive supports, also when it already runs at it ("PCIe 4.0 x4 (the fastest it supports)"). Before, the maximum was left empty unless the drive ran slower than it could, for NVMe and SATA drives alike.
- **Demo mode no longer touches the disk**: starting the speed test in demo mode created (and removed) a real, empty test folder on the chosen drive. The test folder is now refused in demo mode.
- **Command line**: `--report` without a file name opened the window instead of writing a report, `--report --format txt` wrote a report to a file named `--format`, and mistyped switches were silently ignored. Missing values, unknown switches and unknown formats now print a clear message and the usage, with exit code 2.

### Added

- **Sleeping hard disks are left asleep**: a timed background check no longer wakes a hard disk that has spun down. It keeps the health values of the check before and says so under Details ("Power state"); F5 or "Check now" still reads every drive.
- **Leftover test folders are tidied up**: an empty speed-test folder left behind by a run that was ended abruptly is removed at the next run (only empty folders with DiskForge's own name).
- **Fuzz-style tests** for every decoder of drive and Windows data (ATA SMART, NVMe health log, ATA and NVMe identify, device descriptor, partition layout, temperature, write cache, alignment, activity counters): random and half-valid bytes, thousands of rounds, no panics. Plus tests of the 128-bit NVMe counters (512,000-byte data units, saturation) and the Kelvin conversion.

## [1.0.0] - 2026-12-05

First release.

### Added

- **Overview** of every physical drive with a status (Good, Watch, Replace soon, Failing), a health percentage and the reasons in plain sentences.
- **Health data** from ATA SMART, the NVMe health log and USB drives through SAT pass-through, every value decoded and explained, with thresholds and raw bytes in a technical view. A clear note when a USB enclosure or controller hides the health data.
- **Remaining life**: SSD wear, data written against the rated endurance (TBW) you enter, wear trend from the history, and bad-sector trends for hard disks.
- **Temperature** against safe ranges per kind of drive, using an NVMe drive's own limits when it reports them.
- **Drive details**: model, firmware, serial number (hidden until revealed), connection and link speed, capacity, sector sizes, rotation rate, features (TRIM, NCQ, write cache, Opal, BitLocker, host memory buffer, self-test, sanitize, power management), partitions and volumes.
- **History and alerts**: snapshots stored in the user's app data, charts of temperature, wear, data written and bad sectors, and an alert when something gets worse.
- **Monitoring**: notification-area icon with the worst state or the hottest temperature, checks at an interval, Windows notifications, optional start with Windows.
- **Speed test**: sequential and random reads and writes on a temporary file with the system cache off; configurable size, duration, queue depth and threads; response-time percentiles; results explained, kept in a history and exported as text or CSV.
- **Surface scan**: read-only, with a map of slow and unreadable areas.
- **Live activity**: read and write speed, requests per second, busy time, waiting requests and response time.
- **Tools**: TRIM status and Windows' optimiser, check-disk status, the letter-to-drive map, and reports as HTML, text or JSON with private values hidden by default.
- **Command line**: `--report`, `--json`, `--demo`, `--selftest`.
