# Changelog

All notable changes to DiskForge are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the version numbers follow
[Semantic Versioning](https://semver.org/).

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
