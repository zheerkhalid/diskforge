<div align="center">

<img src="docs/assets/diskforge-icon.png" alt="DiskForge logo" width="128" height="128" />

# DiskForge

### Is your drive OK? The answer first, the details one click away.

A drive health and performance tool for Windows, written in **Rust**.
Every SSD, hard disk, NVMe and USB drive in your PC: a clear verdict in plain words, the full health data decoded, history charts, alerts, a speed test, a read-only surface scan and a shareable report. No kernel driver.

<p>
  <img alt="Platform" src="https://img.shields.io/badge/Windows-10%20%7C%2011-0078D6?style=for-the-badge&logo=windows11&logoColor=white" />
  <img alt="Rust" src="https://img.shields.io/badge/Rust-stable-B7410E?style=for-the-badge&logo=rust&logoColor=white" />
  <img alt="License" src="https://img.shields.io/badge/License-MIT-26C6DA?style=for-the-badge" />
  <img alt="EXE size" src="https://img.shields.io/badge/EXE-4.7%20MB-8E24AA?style=for-the-badge" />
</p>

<p>
  <img alt="No driver" src="https://img.shields.io/badge/kernel%20driver-none-10C98F?style=flat-square" />
  <img alt="Read-only" src="https://img.shields.io/badge/drives-read%20only-10C98F?style=flat-square" />
  <img alt="Setup and portable" src="https://img.shields.io/badge/setup%20%2B%20portable-no%20runtimes-10C98F?style=flat-square" />
  <img alt="No telemetry" src="https://img.shields.io/badge/telemetry-none-10C98F?style=flat-square" />
  <img alt="Tests" src="https://img.shields.io/badge/tests-101%20passing-10C98F?style=flat-square" />
  <img alt="Made by Zheer Khalid" src="https://img.shields.io/badge/made%20by-Zheer%20Khalid-26C6DA?style=flat-square" />
</p>

[**Features**](#-features) ·
[**Screenshots**](#%EF%B8%8F-screenshots) ·
[**Download**](#-download) ·
[**Limits**](#-limits) ·
[**Changelog**](CHANGELOG.md) ·
[**Developer**](#-developer)

<img src="docs/screenshots/overview.png" alt="DiskForge overview" width="900" />

</div>

---

## ✨ Features

<table>
<tr>
<td width="50%" valign="top">

### 🩺 A verdict you can read
- Every drive gets a status (**Good**, **Watch**, **Replace soon**, **Failing**) and a health percentage
- The reasons as plain sentences: "8 sectors could not be read reliably…", "57 transfers arrived damaged: check the cable"
- Remaining life: SSD wear, data written against the rated endurance (TBW) you enter, and the trend of bad sectors on hard disks
- Temperature against safe ranges for each kind of drive (NVMe drives' own limits when they report them)
- Says clearly when a drive or USB enclosure does not pass its health data through

</td>
<td width="50%" valign="top">

### 🔬 All the health data, decoded
- ATA SMART (SATA SSDs and hard disks), the NVMe health log, and USB drives through SAT pass-through
- Every value with its name, decoded raw value, status, what it is and what it means for this drive
- Thresholds, current and worst values and raw bytes in a technical view
- Maker-specific formats: write counters in 32 MiB / GiB / sector units, packed temperatures, error counters that are really rates
- Power-on time, power cycles, unsafe shutdowns, media and cable (CRC) errors explained

</td>
</tr>
<tr>
<td width="50%" valign="top">

### 💽 Everything about each drive
- Model, firmware, serial number (hidden until you reveal it), capacity, sector sizes, rotation rate
- Connection and speed: NVMe on PCIe 4.0 x4, SATA 6 Gb/s, USB with UAS or the older mode, and a note when a drive runs slower than it could
- Features: TRIM, NCQ, write cache, self-encryption (Opal), BitLocker, host memory buffer, self-test, sanitize, power management
- Partition style and partitions, volumes with file system and free space, check-disk status

</td>
<td width="50%" valign="top">

### 📈 History and alerts
- A snapshot at every check (at most every 15 minutes), kept on your PC
- Charts of temperature, health and wear, data written and bad sectors, for 7, 30 or 90 days or everything
- An alert when something gets worse: more bad sectors, cable errors, wear, heat, or a worse status
- Notification-area icon showing the worst state or the hottest temperature, Windows notifications, start with Windows
- Timed checks leave hard disks that have spun down asleep (they keep the last values until they are awake or you press F5)

</td>
</tr>
<tr>
<td width="50%" valign="top">

### ⚡ Speed test and live activity
- Sequential and random reads and writes on a temporary file, with the system cache off
- File size, duration, queue depth and threads you choose; response times including the slowest 1 %
- Results compared with what that kind of drive usually does, saved in a history, copy as text or save as CSV
- Live read and write speed, requests per second, busy time, waiting requests and response time

</td>
<td width="50%" valign="top">

### 🧰 Surface scan, tools, reports
- Read-only surface scan with a map of slow and unreadable areas, and a list of them you can save as CSV
- The scan goes on in the notification area when you close the window, and tells you when it is done
- TRIM status, with a button for Windows' own optimiser; check-disk status per volume
- Which drive letter is on which physical drive
- Report as HTML, text or JSON with serial numbers and volume names hidden by default
- Command line: `--report`, `--json`, `--demo`, `--selftest`

</td>
</tr>
</table>

## 🖼️ Screenshots

<table>
<tr>
<td width="50%" align="center"><b>A drive that needs replacing</b><br><img src="docs/screenshots/drive-2.png" alt="Drive summary" /></td>
<td width="50%" align="center"><b>Health data, decoded</b><br><img src="docs/screenshots/health-2.png" alt="Health data table" /></td>
</tr>
<tr>
<td width="50%" align="center"><b>History</b><br><img src="docs/screenshots/history-1.png" alt="History charts" /></td>
<td width="50%" align="center"><b>Speed test</b><br><img src="docs/screenshots/benchmark.png" alt="Speed test results" /></td>
</tr>
<tr>
<td width="50%" align="center"><b>Surface scan</b><br><img src="docs/screenshots/surface.png" alt="Surface scan map" /></td>
<td width="50%" align="center"><b>Live activity</b><br><img src="docs/screenshots/activity.png" alt="Live activity" /></td>
</tr>
<tr>
<td width="50%" align="center"><b>Tools</b><br><img src="docs/screenshots/tools.png" alt="Tools" /></td>
<td width="50%" align="center"><b>Light theme</b><br><img src="docs/screenshots/overview-light.png" alt="Light theme" /></td>
</tr>
</table>

<sub>Screenshots use the built-in demo mode (<code>DiskForge.exe --demo</code>), with invented drives.</sub>

## 📥 Download

Get it from the [**latest release**](https://github.com/zheerkhalid/diskforge/releases/latest):

| File | What it is |
|---|---|
| `DiskForge-Setup.exe` | Per-user installer with shortcuts and an uninstaller |
| `DiskForge-x.y.z-portable-x64.zip` | Portable: unzip and run |
| `DiskForge.exe` | The bare 4.7 MB EXE |

DiskForge runs as a normal user. NVMe health data, the speed test and everything else work without administrator rights. **Restart as administrator** (one click in the header) is needed for two things only, because Windows reserves them for administrators: the health data of SATA and most USB drives, and reading a whole drive for the surface scan.

Only one copy runs at a time: starting DiskForge again brings up the window of the copy that is already running.

## 🚫 Limits

DiskForge installs **no kernel driver**. Good to know:

- **No warning is not a guarantee.** Many drives fail without any sign in their health data. Keep backups.
- Some USB enclosures and card readers do not pass health data through at all. DiskForge says so instead of guessing.
- Drives behind a hardware RAID controller or Storage Spaces usually show no health data.
- Remaining-life estimates are estimates: from the wear trend when there is enough history, otherwise from power-on time, assuming about 8 hours of use a day.
- A few makers count written data in units DiskForge cannot know for sure; such values are marked as estimates.
- The speed test measures a temporary file, so the result depends on free space and on what else is running. Small files mostly show the drive's fast cache.

**DiskForge only reads.** It never changes a drive's settings (power management, noise, write cache), never updates firmware, never runs a write test, and never starts Windows' optimiser or a disk check by itself. The only file it ever writes to a drive is the speed test's temporary file, which is deleted when the test ends.

## ⌨️ Keyboard shortcuts

| Keys | What they do |
|---|---|
| `Ctrl+1` ... `Ctrl+8` | Open a page (in the order of the navigation) |
| `Ctrl+E` | Export a report |
| `F5` | Read all drives again |
| `Esc` | Close a dialog |

## 🏗️ Build from source

Requires Rust (stable, MSVC toolchain) on Windows.

```powershell
git clone https://github.com/zheerkhalid/diskforge
cd diskforge
cargo build --release
# -> target\release\DiskForge.exe
cargo test
```

| Command | What it does |
|---|---|
| `DiskForge.exe --demo` | Invented drives, history and results |
| `DiskForge.exe --tray` | Start in the notification area |
| `DiskForge.exe --report out.html [--format html\|txt\|json] [--no-mask]` | Write a report without the window |
| `DiskForge.exe --json` | Print the report as JSON |
| `DiskForge.exe --selftest` | Check the decoding and read this PC's drives once |
| `DiskForge.exe --new-instance` | Open a second copy on purpose |

`scripts\package.ps1` builds the portable ZIP and, with Inno Setup 6 installed, the installer. The icon is drawn in code at build time. The C runtime is linked statically, so the EXE runs on a clean Windows install.

## 👨‍💻 Developer

<table>
<tr>
<td align="center" width="140">
  <a href="https://zheer.dev">
    <img src="docs/assets/zheer-logo.png" alt="Zheer Khalid logo" width="110" />
  </a>
</td>
<td>

**Designed and developed by [Zheer Khalid](https://zheer.dev)**

🌐 Website: **[zheer.dev](https://zheer.dev)**  
🐙 GitHub: **[@zheerkhalid](https://github.com/zheerkhalid)**  
🧩 Also by Zheer: **[PulseForge](https://github.com/zheerkhalid/pulseforge)**, **[SpaceForge](https://github.com/zheerkhalid/spaceforge)**, **[FindForge](https://github.com/zheerkhalid/findforge)**, **[RescueForge](https://github.com/zheerkhalid/rescueforge)**, **[ShredForge](https://github.com/zheerkhalid/shredforge)**, **[BootForge](https://github.com/zheerkhalid/bootforge)** and **[SnapForge](https://github.com/zheerkhalid/snapforge)**

If DiskForge is useful to you, a ⭐ on the repo is appreciated.

</td>
</tr>
</table>

## 📄 License

MIT © 2026 [Zheer Khalid](https://zheer.dev). See [`LICENSE`](LICENSE).

<div align="center">
<sub>Built with 🦀 Rust and ❤️ by <a href="https://zheer.dev">zheer.dev</a></sub>
</div>
