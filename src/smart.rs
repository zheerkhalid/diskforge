//! Decoding of ATA SMART attributes and the NVMe health log into plain
//! language. Pure functions: no device access here, so every rule can be
//! tested with invented data.

use crate::model::{DriveKind, Health, SmartAttribute, TempRange};
use crate::util::{fmt_bytes, fmt_count, fmt_hours};

/// Names of the NVMe health-log rows that the assessment looks for.
pub const NVME_CRITICAL_WARNING: &str = "Critical warning";
pub const NVME_TEMPERATURE: &str = "Temperature";
pub const NVME_AVAILABLE_SPARE: &str = "Available spare";
pub const NVME_SPARE_THRESHOLD: &str = "Available spare threshold";
pub const NVME_PERCENTAGE_USED: &str = "Percentage used";
pub const NVME_DATA_READ: &str = "Data read";
pub const NVME_DATA_WRITTEN: &str = "Data written";
pub const NVME_POWER_CYCLES: &str = "Power cycles";
pub const NVME_POWER_ON_HOURS: &str = "Power-on hours";
pub const NVME_UNSAFE_SHUTDOWNS: &str = "Unsafe shutdowns";
pub const NVME_MEDIA_ERRORS: &str = "Media errors";

/// Bytes in one sector of a SMART data block or one NVMe health log page.
pub const BLOCK: usize = 512;

/// Comfortable, hot and too hot, per kind of drive. NVMe drives that report
/// their own limits use those instead (see [`temp_range_for`]).
pub fn temp_range(kind: DriveKind) -> TempRange {
    match kind {
        DriveKind::AtaHdd => TempRange {
            ideal_max: 45.0,
            warn: 50.0,
            critical: 60.0,
        },
        DriveKind::AtaSsd => TempRange {
            ideal_max: 50.0,
            warn: 60.0,
            critical: 70.0,
        },
        DriveKind::Nvme => TempRange {
            ideal_max: 55.0,
            warn: 70.0,
            critical: 80.0,
        },
        DriveKind::Other => TempRange::default(),
    }
}

/// The range for a drive, using the warning and critical temperatures an
/// NVMe drive reports about itself when they are believable.
pub fn temp_range_for(kind: DriveKind, reported: Option<(f32, f32)>) -> TempRange {
    let mut r = temp_range(kind);
    if let Some((warn, crit)) = reported {
        if (50.0..=100.0).contains(&warn) && crit >= warn && crit <= 110.0 {
            r.warn = warn;
            r.critical = crit;
            r.ideal_max = r.ideal_max.min(warn - 10.0);
        }
    }
    r
}

/// The verdict on one temperature.
pub fn judge_temperature(c: f32, range: &TempRange) -> (Health, String) {
    if c >= range.critical {
        (
            Health::Watch,
            format!(
                "{c:.0} °C is too hot (the limit is about {:.0} °C): the drive may slow itself down, and heat shortens its life. Improve the airflow around it",
                range.critical
            ),
        )
    } else if c >= range.warn {
        (
            Health::Watch,
            format!(
                "{c:.0} °C is warm for this kind of drive (comfortable is up to about {:.0} °C). Check the airflow around it",
                range.ideal_max
            ),
        )
    } else if c > range.ideal_max {
        (
            Health::Good,
            format!("{c:.0} °C is fine, though on the warm side"),
        )
    } else {
        (Health::Good, format!("{c:.0} °C is a normal value"))
    }
}

// ----------------------------------------------------------------------------------
// ATA
// ----------------------------------------------------------------------------------

/// How the raw value of an ATA attribute is read and judged.
#[derive(Clone, Copy, PartialEq)]
enum Fmt {
    /// A plain counter shown for information.
    Count,
    /// A counter where any non-zero value is a warning sign:
    /// (watch from, replace soon from, failing from).
    Critical(u64, u64, u64),
    /// Interface CRC errors: a cable hint.
    Crc,
    /// Command timeouts: only many of them are worth a mention.
    Timeouts,
    Hours,
    /// Temperature in the low byte of the raw value (lowest and highest in
    /// bytes 2 and 4 on many drives).
    Temp,
    /// Data written or read; the unit depends on the maker.
    Writes,
    /// The normalised value is the percentage of life left.
    Life,
    Millis,
    /// Vendor-specific encoding: judged by the threshold only.
    Opaque,
}

struct Spec {
    name: &'static str,
    fmt: Fmt,
    meaning: &'static str,
}

fn ata_spec(id: u8, kind: DriveKind) -> Spec {
    let hdd = kind == DriveKind::AtaHdd;
    let (name, fmt, meaning) = match id {
        1 => (
            "Read error rate",
            Fmt::Opaque,
            "How often the drive had to correct errors while reading (the raw number is vendor-specific)",
        ),
        2 => (
            "Throughput performance",
            Fmt::Opaque,
            "The drive's own rating of its overall throughput",
        ),
        3 => (
            "Spin-up time",
            Fmt::Millis,
            "How long the platters take to reach full speed",
        ),
        4 => (
            "Start/stop count",
            Fmt::Count,
            "How many times the drive has started and stopped spinning",
        ),
        5 => (
            "Reallocated sectors",
            Fmt::Critical(1, 50, 500),
            "Damaged sectors the drive has replaced with spare ones",
        ),
        7 => (
            "Seek error rate",
            Fmt::Opaque,
            "How often the heads missed their target track (the raw number is vendor-specific)",
        ),
        8 => (
            "Seek time performance",
            Fmt::Opaque,
            "The drive's own rating of how fast its heads move",
        ),
        9 => (
            "Power-on hours",
            Fmt::Hours,
            "The total time the drive has been switched on",
        ),
        10 => (
            "Spin retry count",
            Fmt::Critical(1, 10, u64::MAX),
            "Times the drive needed more than one attempt to spin up",
        ),
        11 => (
            "Calibration retries",
            Fmt::Count,
            "Times the drive had to repeat its head calibration",
        ),
        12 => (
            "Power cycle count",
            Fmt::Count,
            "How many times the drive has been switched on",
        ),
        13 => (
            "Soft read error rate",
            Fmt::Opaque,
            "Read errors the drive corrected on its own",
        ),
        169 => (
            "Remaining life",
            Fmt::Life,
            "The share of the drive's rated write endurance that is left",
        ),
        170 => (
            "Available reserved space",
            Fmt::Opaque,
            "Spare flash blocks kept for replacing worn ones",
        ),
        171 => (
            "Program fail count",
            Fmt::Count,
            "Times writing to a flash block failed",
        ),
        172 => (
            "Erase fail count",
            Fmt::Count,
            "Times erasing a flash block failed",
        ),
        173 => (
            "Wear leveling count",
            Fmt::Opaque,
            "How evenly and how often the flash blocks have been erased",
        ),
        174 => (
            "Unexpected power loss",
            Fmt::Count,
            "Times the power was cut without a clean shutdown",
        ),
        175 => (
            "Program fail count (chip)",
            Fmt::Count,
            "Times writing to a flash block failed, counted per chip",
        ),
        176 => (
            "Erase fail count (chip)",
            Fmt::Count,
            "Times erasing a flash block failed, counted per chip",
        ),
        177 => (
            "Wear leveling (life left)",
            Fmt::Life,
            "The share of the drive's rated erase cycles that is left",
        ),
        178 => (
            "Used reserved blocks (chip)",
            Fmt::Count,
            "Spare flash blocks already used on the most worn chip",
        ),
        179 => (
            "Used reserved blocks",
            Fmt::Count,
            "Spare flash blocks already used to replace worn ones",
        ),
        180 => (
            "Unused reserved blocks",
            Fmt::Count,
            "Spare flash blocks still available",
        ),
        181 => (
            "Program fail count (total)",
            Fmt::Count,
            "Times writing to a flash block failed over the drive's life",
        ),
        182 => (
            "Erase fail count (total)",
            Fmt::Count,
            "Times erasing a flash block failed over the drive's life",
        ),
        183 => (
            "Runtime bad blocks",
            Fmt::Count,
            "Blocks that went bad during use (on some drives: interface speed downshifts)",
        ),
        184 => (
            "End-to-end errors",
            Fmt::Critical(1, 1, u64::MAX),
            "Data that was damaged inside the drive between its cache and the media",
        ),
        187 => (
            "Reported uncorrectable errors",
            Fmt::Critical(1, 10, 1000),
            "Read errors the drive could not correct and had to report",
        ),
        188 => (
            "Command timeouts",
            Fmt::Timeouts,
            "Commands that were aborted because the drive did not answer in time",
        ),
        189 => (
            "High fly writes",
            Fmt::Count,
            "Writes made while a head was flying higher than it should",
        ),
        190 => (
            "Airflow temperature",
            Fmt::Temp,
            "The temperature of the air inside the drive",
        ),
        191 => (
            "Shock sensor events",
            Fmt::Count,
            "Errors caused by knocks or vibration",
        ),
        192 => (
            "Unsafe shutdowns",
            Fmt::Count,
            "Times the drive lost power without being shut down properly",
        ),
        193 => (
            "Load cycle count",
            Fmt::Count,
            "How many times the heads have been parked and released",
        ),
        194 => ("Temperature", Fmt::Temp, "The temperature of the drive"),
        195 => (
            "Hardware ECC recovered",
            Fmt::Opaque,
            "Errors fixed by the built-in error correction (the raw number is vendor-specific)",
        ),
        196 => (
            "Reallocation events",
            Fmt::Critical(1, 50, u64::MAX),
            "Attempts to move data from a damaged sector to a spare one",
        ),
        197 => (
            "Pending sectors",
            Fmt::Critical(1, 10, 100),
            "Unstable sectors waiting to be checked and possibly replaced",
        ),
        198 => (
            "Uncorrectable sectors",
            Fmt::Critical(1, 10, 100),
            "Sectors that could not be read or written even after retries",
        ),
        199 => (
            "Interface CRC errors",
            Fmt::Crc,
            "Transfers between drive and computer that arrived damaged",
        ),
        200 => (
            "Write error rate",
            Fmt::Opaque,
            "Errors found while writing",
        ),
        201 => (
            "Soft read error rate",
            Fmt::Opaque,
            "Read errors the drive corrected on its own",
        ),
        202 if hdd => (
            "Data address mark errors",
            Fmt::Count,
            "Errors finding the start of a data block on the platter",
        ),
        202 => (
            "Lifetime remaining",
            Fmt::Life,
            "The share of the drive's rated write endurance that is left",
        ),
        206 => (
            "Flying height",
            Fmt::Opaque,
            "How high the heads fly above the platters",
        ),
        225 => (
            "Host writes",
            Fmt::Count,
            "Data written by the computer, in a vendor-specific unit",
        ),
        226 => (
            "Workload media wear",
            Fmt::Opaque,
            "Wear caused by the recent workload (vendor-specific)",
        ),
        227 => (
            "Workload read/write ratio",
            Fmt::Opaque,
            "The mix of reading and writing in the recent workload (vendor-specific)",
        ),
        228 => (
            "Power-off retract count",
            Fmt::Count,
            "Times the heads were pulled back because the power went away",
        ),
        229 => (
            "Vendor-specific 229",
            Fmt::Opaque,
            "A manufacturer-specific value",
        ),
        230 => (
            "Drive life protection status",
            Fmt::Opaque,
            "Whether the drive is slowing writes down to protect its lifespan (vendor-specific)",
        ),
        231 => (
            "SSD life left",
            Fmt::Life,
            "The share of the drive's rated write endurance that is left",
        ),
        232 => (
            "Available reserved space",
            Fmt::Opaque,
            "Spare flash capacity still available for replacing worn blocks",
        ),
        233 => (
            "Media wearout indicator",
            Fmt::Life,
            "The share of the drive's rated erase cycles that is left",
        ),
        234 => (
            "Vendor-specific 234",
            Fmt::Opaque,
            "A manufacturer-specific value (often erase counts or thermal throttling)",
        ),
        235 => (
            "Power-loss recovery count",
            Fmt::Count,
            "Times the drive had to recover after losing power (vendor-specific)",
        ),
        241 => (
            "Total data written",
            Fmt::Writes,
            "All the data the computer has written to this drive",
        ),
        242 => (
            "Total data read",
            Fmt::Writes,
            "All the data the computer has read from this drive",
        ),
        243 => (
            "Total data written (extended)",
            Fmt::Count,
            "Upper part of the written-data counter (vendor-specific)",
        ),
        246 => (
            "Total host sectors written",
            Fmt::Writes,
            "All the data the computer has written to this drive",
        ),
        249 => (
            "Flash writes",
            Fmt::Count,
            "Data written to the flash cells, in a vendor-specific unit",
        ),
        250 => (
            "Read error retry rate",
            Fmt::Opaque,
            "How often a read had to be repeated",
        ),
        251 => (
            "Minimum spares remaining",
            Fmt::Opaque,
            "The lowest share of spare blocks left on any part of the drive",
        ),
        252 => (
            "Newly added bad blocks",
            Fmt::Count,
            "Flash blocks that went bad after the drive left the factory",
        ),
        254 => (
            "Free-fall events",
            Fmt::Count,
            "Times the drive detected that it was falling and parked its heads",
        ),
        _ => (
            "",
            Fmt::Opaque,
            "A manufacturer-specific value without an agreed meaning",
        ),
    };
    Spec { name, fmt, meaning }
}

/// A temperature byte that can be believed.
fn plausible_celsius(value: u64) -> Option<u8> {
    let v = (value & 0xFF) as u8;
    (1..=125).contains(&v).then_some(v)
}

/// The unit of the "data written / read" counters, which differs between
/// makers. Returns (bytes per unit, true when the unit was guessed).
pub fn write_unit(
    model: &str,
    id: u8,
    raw: u64,
    power_on_hours: Option<u64>,
    kind: DriveKind,
) -> (u64, bool) {
    const GIB: u64 = 1 << 30;
    let m = model.to_ascii_uppercase();
    if id == 241 || id == 242 {
        if m.contains("INTEL") {
            return (32 << 20, false);
        }
        if m.contains("KINGSTON")
            || m.contains("SANDISK")
            || m.starts_with("WDC WDS")
            || m.starts_with("WDS")
        {
            return (GIB, false);
        }
    }
    let known = [
        "SAMSUNG", "CRUCIAL", "MICRON", "CT", "ST", "WDC WD", "TOSHIBA", "HGST", "HITACHI", "MZ",
    ];
    if known.iter().any(|k| m.starts_with(k)) {
        return (512, false);
    }
    // Unknown maker: as sectors, unless that gives an unbelievably small
    // figure for an SSD that has been in use for a long time.
    if kind.is_ssd() && raw > 0 && raw < 2_000_000 && power_on_hours.unwrap_or(0) > 1_000 {
        return (GIB, true);
    }
    (512, false)
}

/// What the drive's last built-in self-test found, from byte 363 of the
/// SMART data sector. `None` when the byte holds nothing meaningful.
pub fn ata_self_test(data: &[u8]) -> Option<(Health, String)> {
    if data.len() != BLOCK {
        return None;
    }
    let status = data[363] >> 4;
    let left = (data[363] & 0x0F).min(10) * 10;
    Some(match status {
        0 => (
            Health::Good,
            "The last self-test completed without finding an error (or none has run).".into(),
        ),
        1 => (
            Health::Good,
            "The last self-test was stopped before it finished.".into(),
        ),
        2 => (
            Health::Good,
            "The last self-test was interrupted by a reset.".into(),
        ),
        3 => (
            Health::Watch,
            "The last self-test could not finish because of a serious error.".into(),
        ),
        4 => (
            Health::ReplaceSoon,
            "The last self-test failed (the drive did not say why).".into(),
        ),
        5 => (
            Health::Failing,
            "The last self-test failed in its electrical part.".into(),
        ),
        6 => (
            Health::Failing,
            "The last self-test failed in its mechanical (seek) part.".into(),
        ),
        7 => (
            Health::Failing,
            "The last self-test failed while reading: part of the surface could not be read."
                .into(),
        ),
        8 => (
            Health::ReplaceSoon,
            "The last self-test suspects the drive was handled roughly.".into(),
        ),
        15 => (
            Health::Good,
            format!("A self-test is running now ({left} % left)."),
        ),
        _ => return None,
    })
}

fn rate_display(raw: u64, op: &str) -> (u64, String) {
    let errors = (raw >> 32) & 0xFFFF;
    let ops = raw & 0xFFFF_FFFF;
    (
        errors,
        format!("{} errors in {} {op}", fmt_count(errors), fmt_count(ops)),
    )
}

/// One entry of a SMART data sector: (id, flags, current, worst, raw, raw bytes).
type Entry = (u8, u8, u8, u8, u64, [u8; 6]);

/// Decodes the SMART READ DATA sector and the matching thresholds sector of
/// an ATA drive. Returns an empty list when the data is not a SMART block.
pub fn parse_ata(
    data: &[u8],
    thresholds: &[u8],
    kind: DriveKind,
    model: &str,
) -> Vec<SmartAttribute> {
    if data.len() != BLOCK {
        return Vec::new();
    }
    let mut entries: Vec<Entry> = Vec::new();
    for slot in 0..30 {
        let Some(entry) = data.get(2 + slot * 12..2 + slot * 12 + 12) else {
            break;
        };
        let id = entry[0];
        if id == 0 {
            continue;
        }
        if entries.iter().any(|e| e.0 == id) {
            // The same id twice: this is not a SMART data block.
            return Vec::new();
        }
        let mut raw_bytes = [0u8; 8];
        raw_bytes[..6].copy_from_slice(&entry[5..11]);
        let mut six = [0u8; 6];
        six.copy_from_slice(&entry[5..11]);
        entries.push((
            id,
            entry[1],
            entry[3],
            entry[4],
            u64::from_le_bytes(raw_bytes),
            six,
        ));
    }
    let hours = entries
        .iter()
        .find(|e| e.0 == 9)
        .map(|e| e.4 & 0xFFFF_FFFF);
    entries
        .into_iter()
        .map(|(id, flags, current, worst, raw, six)| {
            let threshold = if thresholds.len() == BLOCK {
                (0..30)
                    .filter_map(|i| thresholds.get(2 + i * 12..2 + i * 12 + 2))
                    .find(|t| t[0] == id)
                    .map(|t| t[1])
            } else {
                None
            };
            let ctx = Ctx {
                kind,
                model,
                hours,
                prefail: flags & 1 != 0,
            };
            ata_attribute(id, current, worst, threshold, raw, six, &ctx)
        })
        .collect()
}

struct Ctx<'a> {
    kind: DriveKind,
    model: &'a str,
    hours: Option<u64>,
    prefail: bool,
}

fn critical_verdict(n: u64, watch: u64, replace: u64, failing: u64) -> (Health, String) {
    if n >= failing {
        (
            Health::Failing,
            format!(
                "{} so far, which is a lot; back up your data now and replace the drive",
                fmt_count(n)
            ),
        )
    } else if n >= replace {
        (
            Health::ReplaceSoon,
            format!(
                "{} so far; back up your data and plan to replace the drive",
                fmt_count(n)
            ),
        )
    } else if n >= watch {
        (
            Health::Watch,
            format!(
                "{} so far; keep a backup and watch whether the number grows",
                fmt_count(n)
            ),
        )
    } else {
        (Health::Good, "none, which is ideal".to_string())
    }
}

fn ata_attribute(
    id: u8,
    current: u8,
    worst: u8,
    threshold: Option<u8>,
    raw: u64,
    six: [u8; 6],
    ctx: &Ctx,
) -> SmartAttribute {
    let kind = ctx.kind;
    let spec = ata_spec(id, kind);
    let name = if spec.name.is_empty() {
        format!("Vendor-specific {id}")
    } else {
        spec.name.to_string()
    };
    let low32 = raw & 0xFFFF_FFFF;
    let info = "shown for information, not a sign of trouble".to_string();
    let within = "the drive rates this as within its limits".to_string();
    let seagate_hdd =
        kind == DriveKind::AtaHdd && ctx.model.to_ascii_uppercase().starts_with("ST");
    let (number, display, mut status, mut verdict) = match spec.fmt {
        Fmt::Count => (raw, fmt_count(raw), Health::Good, info),
        Fmt::Opaque if seagate_hdd && matches!(id, 1 | 7 | 195) => {
            let op = if id == 7 { "seeks" } else { "reads" };
            let (errors, display) = rate_display(raw, op);
            (errors, display, Health::Good, within)
        }
        Fmt::Opaque => (raw, fmt_count(raw), Health::Good, within),
        Fmt::Critical(watch, replace, failing) => {
            let (status, verdict) = critical_verdict(low32, watch, replace, failing);
            (low32, fmt_count(low32), status, verdict)
        }
        Fmt::Crc => {
            let (status, verdict) = if low32 > 0 {
                (
                    Health::Watch,
                    format!(
                        "{} so far, which usually points to a loose or faulty data cable (or a poor USB enclosure) rather than the drive itself; if the number keeps growing, replace the cable",
                        fmt_count(low32)
                    ),
                )
            } else {
                (Health::Good, "none, which is ideal".to_string())
            };
            (low32, fmt_count(low32), status, verdict)
        }
        Fmt::Timeouts => {
            // Several makers pack three counters into the raw value: use the lowest.
            let n = raw & 0xFFFF;
            let (status, verdict) = if n >= 100 {
                (
                    Health::Watch,
                    format!(
                        "{} so far; often a sign of a cable or power problem",
                        fmt_count(n)
                    ),
                )
            } else if n > 0 {
                (
                    Health::Good,
                    format!("{} so far, which is not unusual", fmt_count(n)),
                )
            } else {
                (Health::Good, "none, which is ideal".to_string())
            };
            (n, fmt_count(n), status, verdict)
        }
        Fmt::Hours => {
            if low32 > 200_000 {
                (
                    low32,
                    format!("{} (unit unknown)", fmt_count(low32)),
                    Health::Good,
                    "this drive counts in its own unit (probably minutes or seconds), so the number is not hours".to_string(),
                )
            } else {
                (
                    low32,
                    format!("{} hours ({})", fmt_count(low32), fmt_hours(low32)),
                    Health::Good,
                    info,
                )
            }
        }
        Fmt::Millis => {
            let ms = raw & 0xFFFF;
            (ms, format!("{} ms", fmt_count(ms)), Health::Good, within)
        }
        Fmt::Writes => {
            let (unit, guessed) = write_unit(ctx.model, id, raw, ctx.hours, kind);
            let bytes = raw.saturating_mul(unit);
            let verdict = if guessed {
                "shown for information; the unit is not documented for this drive, so the figure is an estimate".to_string()
            } else {
                info
            };
            (bytes, fmt_bytes(bytes), Health::Good, verdict)
        }
        Fmt::Temp => match plausible_celsius(raw) {
            Some(c) => {
                let (status, verdict) = judge_temperature(f32::from(c), &temp_range(kind));
                let (lo, hi) = (six[2], six[4]);
                let display = if lo > 0 && lo <= c && hi >= c && hi <= 125 && six[3] == 0 && six[5] == 0
                {
                    format!("{c} °C (lowest {lo}, highest {hi})")
                } else {
                    format!("{c} °C")
                };
                (u64::from(c), display, status, verdict)
            }
            None => (
                raw,
                "no reading".to_string(),
                Health::Unknown,
                "the drive does not report a believable value".to_string(),
            ),
        },
        Fmt::Life => {
            if current <= 100 {
                let (status, verdict) = if current <= 10 {
                    (
                        Health::ReplaceSoon,
                        format!("only about {current} % is left; plan to replace the drive"),
                    )
                } else if current <= 25 {
                    (
                        Health::Watch,
                        format!("about {current} % is left; the drive is well worn"),
                    )
                } else {
                    (Health::Good, format!("about {current} % is left"))
                };
                (u64::from(current), format!("{current} %"), status, verdict)
            } else {
                (raw, fmt_count(raw), Health::Good, within)
            }
        }
    };
    let limit = threshold.filter(|&t| t > 0 && t != 0xFF);
    if spec.fmt != Fmt::Temp {
        if let Some(t) = limit {
            if current <= t {
                if ctx.prefail {
                    status = Health::Failing;
                    verdict = "the value has fallen to the limit set by the maker, which the drive itself counts as a failure".to_string();
                } else {
                    status = status.worst(Health::ReplaceSoon);
                    verdict = "the value has fallen to the limit set by the maker: this part of the drive has reached the end of its expected life".to_string();
                }
            } else if worst <= t && status < Health::Watch {
                status = Health::Watch;
                verdict = "the value was at the maker's limit at some point in the past, though it is fine now".to_string();
            }
        }
    }
    SmartAttribute {
        id: Some(id),
        name,
        current: Some(current),
        worst: Some(worst),
        threshold,
        raw: number,
        raw_hex: six.iter().rev().map(|b| format!("{b:02X}")).collect(),
        display,
        status,
        meaning: spec.meaning.to_string(),
        verdict: capitalise(&verdict),
    }
}

pub fn capitalise(text: &str) -> String {
    let mut c = text.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

// ----------------------------------------------------------------------------------
// NVMe
// ----------------------------------------------------------------------------------

fn le128(log: &[u8], offset: usize) -> u128 {
    let mut a = [0u8; 16];
    if let Some(b) = log.get(offset..offset + 16) {
        a.copy_from_slice(b);
    }
    u128::from_le_bytes(a)
}

fn clamp64(v: u128) -> u64 {
    u64::try_from(v).unwrap_or(u64::MAX)
}

/// Kelvin to °C, or `None` for "not reported" and garbage.
pub fn kelvin_to_celsius(kelvin: u16) -> Option<i32> {
    (213..=423)
        .contains(&kelvin)
        .then(|| i32::from(kelvin) - 273)
}

fn row(
    name: &str,
    raw: u64,
    display: String,
    status: Health,
    meaning: &str,
    verdict: &str,
) -> SmartAttribute {
    SmartAttribute {
        id: None,
        name: name.to_string(),
        current: None,
        worst: None,
        threshold: None,
        raw,
        raw_hex: String::new(),
        display,
        status,
        meaning: meaning.to_string(),
        verdict: capitalise(verdict),
    }
}

/// Decodes the NVMe SMART / Health Information log page (log identifier 2).
/// `limits` are the warning and critical temperatures from the drive's
/// identify data, when known. Returns an empty list when the data is not a
/// believable health log.
pub fn parse_nvme(log: &[u8], limits: Option<(f32, f32)>) -> Vec<SmartAttribute> {
    use Health::{Failing, Good, ReplaceSoon, Watch};
    if log.len() != BLOCK || log.iter().all(|&b| b == 0) {
        return Vec::new();
    }
    let warning = log[0];
    let kelvin = u16::from_le_bytes([log[1], log[2]]);
    let spare = log[3];
    let spare_threshold = log[4];
    let used = log[5];
    if spare > 100 || spare_threshold > 100 {
        return Vec::new();
    }
    let info = "shown for information, not a sign of trouble";
    let mut out = Vec::new();

    let mut problems: Vec<&str> = Vec::new();
    let mut warning_status = Good;
    for (bit, text, status) in [
        (0u8, "spare capacity is below its limit", ReplaceSoon),
        (1, "temperature is outside its limits", Watch),
        (2, "reliability is degraded by media errors", Failing),
        (3, "the drive has switched itself to read-only", Failing),
        (4, "the backup power for cached data has failed", ReplaceSoon),
        (5, "a persistent memory region is unreliable", Watch),
    ] {
        if warning & (1 << bit) != 0 {
            problems.push(text);
            warning_status = warning_status.worst(status);
        }
    }
    out.push(row(
        NVME_CRITICAL_WARNING,
        u64::from(warning),
        if problems.is_empty() {
            "None".to_string()
        } else {
            capitalise(&problems.join("; "))
        },
        warning_status,
        "Warnings the drive raises itself when something needs attention",
        if problems.is_empty() {
            "none are raised, which is ideal"
        } else {
            "at least one is raised, so back up your data and check this drive"
        },
    ));

    let range = temp_range_for(DriveKind::Nvme, limits);
    match kelvin_to_celsius(kelvin) {
        Some(c) => {
            let (status, verdict) = judge_temperature(c as f32, &range);
            out.push(row(
                NVME_TEMPERATURE,
                c.max(0) as u64,
                format!("{c} °C"),
                status,
                "The overall temperature of the drive",
                &verdict,
            ));
        }
        None => out.push(row(
            NVME_TEMPERATURE,
            0,
            "no reading".to_string(),
            Health::Unknown,
            "The overall temperature of the drive",
            "the drive does not report a believable value",
        )),
    }

    let (status, verdict) = if spare < spare_threshold {
        (
            ReplaceSoon,
            format!("{spare} % is below the drive's own limit of {spare_threshold} %; back up your data and replace the drive"),
        )
    } else if spare_threshold > 0 && spare < spare_threshold.saturating_add(10) {
        (
            Watch,
            format!("{spare} % is close to the drive's own limit of {spare_threshold} %; plan to replace the drive"),
        )
    } else {
        (Good, format!("{spare} % is left, which is fine"))
    };
    out.push(row(
        NVME_AVAILABLE_SPARE,
        u64::from(spare),
        format!("{spare} %"),
        status,
        "Spare flash capacity kept for replacing worn-out cells",
        &verdict,
    ));
    out.push(row(
        NVME_SPARE_THRESHOLD,
        u64::from(spare_threshold),
        format!("{spare_threshold} %"),
        Good,
        "The spare capacity below which the drive raises a warning",
        "a fixed limit set by the maker",
    ));

    let (status, verdict) = if used >= 100 {
        (
            ReplaceSoon,
            format!("{used} % means the rated write endurance is used up; the drive may keep working for a long time, but plan to replace it"),
        )
    } else if used >= 90 {
        (
            ReplaceSoon,
            format!("{used} % of the rated write endurance is used; plan to replace the drive"),
        )
    } else if used >= 75 {
        (
            Watch,
            format!("{used} % of the rated write endurance is used; the drive is well worn"),
        )
    } else {
        (
            Good,
            format!("{used} % of the rated write endurance is used, which is fine"),
        )
    };
    out.push(row(
        NVME_PERCENTAGE_USED,
        u64::from(used),
        format!("{used} %"),
        status,
        "How much of the life the maker rates the drive for has been used",
        &verdict,
    ));

    // Data units are thousands of 512-byte blocks.
    for (name, offset, meaning) in [
        (
            NVME_DATA_READ,
            32usize,
            "All the data the computer has read from this drive",
        ),
        (
            NVME_DATA_WRITTEN,
            48,
            "All the data the computer has written to this drive",
        ),
    ] {
        let bytes = clamp64(le128(log, offset).saturating_mul(512_000));
        out.push(row(name, bytes, fmt_bytes(bytes), Good, meaning, info));
    }

    let counters: [(&str, usize, &str); 5] = [
        (
            "Host read commands",
            64,
            "How many read requests the drive has completed",
        ),
        (
            "Host write commands",
            80,
            "How many write requests the drive has completed",
        ),
        (
            "Controller busy time",
            96,
            "Minutes the drive's controller has spent working on requests",
        ),
        (
            NVME_POWER_CYCLES,
            112,
            "How many times the drive has been switched on",
        ),
        (
            NVME_POWER_ON_HOURS,
            128,
            "The total time the drive has been switched on",
        ),
    ];
    for (name, offset, meaning) in counters {
        let v = clamp64(le128(log, offset));
        let display = match name {
            NVME_POWER_ON_HOURS => format!("{} hours ({})", fmt_count(v), fmt_hours(v)),
            "Controller busy time" => format!("{} min", fmt_count(v)),
            _ => fmt_count(v),
        };
        out.push(row(name, v, display, Good, meaning, info));
    }

    let unsafe_shutdowns = clamp64(le128(log, 144));
    out.push(row(
        NVME_UNSAFE_SHUTDOWNS,
        unsafe_shutdowns,
        fmt_count(unsafe_shutdowns),
        Good,
        "Times the drive lost power without being shut down properly (a power cut, holding the power button, a crash)",
        "shown for information; frequent ones risk losing data that was being written",
    ));

    let media = clamp64(le128(log, 160));
    let (status, verdict) = critical_verdict(media, 1, 10, 1000);
    out.push(row(
        NVME_MEDIA_ERRORS,
        media,
        fmt_count(media),
        status,
        "Times the drive could not read back data it had stored",
        &verdict,
    ));

    let errors = clamp64(le128(log, 176));
    out.push(row(
        "Error log entries",
        errors,
        fmt_count(errors),
        Good,
        "Entries in the drive's internal error log, which also records harmless rejected commands",
        info,
    ));

    let warm = u64::from(u32::from_le_bytes([log[192], log[193], log[194], log[195]]));
    out.push(row(
        "Warning temperature time",
        warm,
        format!("{} min", fmt_count(warm)),
        Good,
        "Minutes the drive has spent above its warning temperature",
        if warm > 0 {
            "it has been hot at times, so check the airflow around it"
        } else {
            "never, which is ideal"
        },
    ));
    let critical = u64::from(u32::from_le_bytes([log[196], log[197], log[198], log[199]]));
    out.push(row(
        "Critical temperature time",
        critical,
        format!("{} min", fmt_count(critical)),
        if critical > 0 { Watch } else { Good },
        "Minutes the drive has spent above its critical temperature",
        if critical > 0 {
            "it has overheated before, so improve the cooling around it"
        } else {
            "never, which is ideal"
        },
    ));

    for sensor in 0..8usize {
        let at = 200 + sensor * 2;
        let k = u16::from_le_bytes([log[at], log[at + 1]]);
        if k == 0 {
            continue;
        }
        if let Some(c) = kelvin_to_celsius(k) {
            out.push(row(
                &format!("Temperature sensor {}", sensor + 1),
                c.max(0) as u64,
                format!("{c} °C"),
                Good,
                "An additional temperature sensor inside the drive",
                info,
            ));
        }
    }
    out
}

/// What the NVMe device self-test log (log identifier 6) says about the most
/// recent test. `None` when no test has been recorded.
pub fn nvme_self_test(log: &[u8]) -> Option<(Health, String)> {
    if log.len() < 32 {
        return None;
    }
    if log[0] & 0x0F != 0 {
        return Some((
            Health::Good,
            format!("A self-test is running now ({} % done).", log[1].min(100)),
        ));
    }
    let entry = log.get(4..32)?;
    let result = entry[0] & 0x0F;
    let kind = match entry[0] >> 4 {
        1 => "short ",
        2 => "extended ",
        _ => "",
    };
    Some(match result {
        0 => (
            Health::Good,
            format!("The last {kind}self-test completed without finding an error."),
        ),
        1..=4 | 8 | 9 => (
            Health::Good,
            format!("The last {kind}self-test was stopped before it finished."),
        ),
        5 => (
            Health::ReplaceSoon,
            format!("The last {kind}self-test ended with a fatal error."),
        ),
        6 | 7 => (Health::Failing, format!("The last {kind}self-test failed.")),
        _ => return None,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// (id, flags, current, worst, threshold, raw)
    type Row = (u8, u8, u8, u8, u8, u64);

    pub(crate) fn ata_blocks(rows: &[Row]) -> (Vec<u8>, Vec<u8>) {
        let mut data = vec![0u8; BLOCK];
        let mut thresholds = vec![0u8; BLOCK];
        data[0] = 0x10;
        for (i, &(id, flags, current, worst, threshold, raw)) in rows.iter().enumerate() {
            let at = 2 + i * 12;
            data[at] = id;
            data[at + 1] = flags;
            data[at + 3] = current;
            data[at + 4] = worst;
            data[at + 5..at + 11].copy_from_slice(&raw.to_le_bytes()[..6]);
            thresholds[at] = id;
            thresholds[at + 1] = threshold;
        }
        (data, thresholds)
    }

    fn find(attrs: &[SmartAttribute], id: u8) -> &SmartAttribute {
        attrs
            .iter()
            .find(|a| a.id == Some(id))
            .expect("attribute present")
    }

    fn named<'a>(attrs: &'a [SmartAttribute], name: &str) -> &'a SmartAttribute {
        attrs
            .iter()
            .find(|a| a.name == name)
            .expect("attribute present")
    }

    #[test]
    fn healthy_sata_ssd() {
        let (data, thresholds) = ata_blocks(&[
            (5, 0x33, 100, 100, 10, 0),
            (9, 0x32, 99, 99, 0, 12_480),
            (12, 0x32, 99, 99, 0, 1_520),
            (177, 0x13, 97, 97, 0, 61),
            (194, 0x22, 67, 52, 0, 0x0030_0014_0021),
            (199, 0x3e, 100, 100, 0, 0),
            (241, 0x32, 99, 99, 0, 20_000_000_000),
        ]);
        let attrs = parse_ata(
            &data,
            &thresholds,
            DriveKind::AtaSsd,
            "Samsung SSD 870 EVO 1TB",
        );
        assert_eq!(attrs.len(), 7);
        assert!(attrs.iter().all(|a| a.status == Health::Good), "{attrs:#?}");
        assert!(attrs
            .iter()
            .all(|a| !a.meaning.is_empty() && !a.verdict.is_empty() && !a.display.is_empty()));
        let t = find(&attrs, 194);
        assert_eq!(t.display, "33 °C (lowest 20, highest 48)");
        assert_eq!(t.raw, 33);
        assert_eq!(t.raw_hex, "003000140021");
        assert_eq!(find(&attrs, 9).display, "12,480 hours (1 y 5 mo)");
        assert_eq!(find(&attrs, 5).threshold, Some(10));
        assert_eq!(find(&attrs, 177).display, "97 %");
        assert_eq!(find(&attrs, 241).raw, 20_000_000_000 * 512);
    }

    #[test]
    fn hard_disk_with_bad_sectors() {
        let (data, thresholds) = ata_blocks(&[
            (5, 0x33, 98, 98, 36, 24),
            (9, 0x32, 71, 71, 0, 25_400),
            (10, 0x13, 100, 100, 97, 0),
            (197, 0x12, 100, 100, 0, 8),
            (198, 0x10, 100, 100, 0, 0),
            (199, 0x3e, 200, 200, 0, 3),
            (202, 0x32, 100, 253, 0, 0),
        ]);
        let attrs = parse_ata(&data, &thresholds, DriveKind::AtaHdd, "WDC WD40EFRX-68N32N0");
        assert_eq!(find(&attrs, 5).status, Health::Watch);
        assert_eq!(find(&attrs, 197).status, Health::Watch);
        assert_eq!(find(&attrs, 198).status, Health::Good);
        assert_eq!(find(&attrs, 199).status, Health::Watch);
        assert!(find(&attrs, 199).verdict.contains("cable"));
        assert_eq!(find(&attrs, 202).name, "Data address mark errors");

        // Many more: replace soon, then failing.
        let (data, thresholds) =
            ata_blocks(&[(5, 0x33, 90, 90, 36, 120), (197, 0x12, 100, 100, 0, 350)]);
        let attrs = parse_ata(&data, &thresholds, DriveKind::AtaHdd, "");
        assert_eq!(find(&attrs, 5).status, Health::ReplaceSoon);
        assert_eq!(find(&attrs, 197).status, Health::Failing);
    }

    #[test]
    fn thresholds_prefail_and_old_age() {
        // A pre-fail attribute at its limit: the drive counts itself as failing.
        let (data, thresholds) = ata_blocks(&[(5, 0x33, 30, 30, 36, 2_400)]);
        let a = &parse_ata(&data, &thresholds, DriveKind::AtaHdd, "")[0];
        assert_eq!(a.status, Health::Failing);
        assert!(a.verdict.contains("limit"));
        // An old-age attribute at its limit: end of life, not sudden failure.
        let (data, thresholds) = ata_blocks(&[(233, 0x32, 1, 1, 5, 0)]);
        let a = parse_ata(&data, &thresholds, DriveKind::AtaSsd, "");
        assert_eq!(find(&a, 233).status, Health::ReplaceSoon);
        // Fine now, at the limit in the past.
        let (data, thresholds) = ata_blocks(&[(3, 0x27, 90, 20, 21, 4_000)]);
        let a = &parse_ata(&data, &thresholds, DriveKind::AtaHdd, "")[0];
        assert_eq!(a.status, Health::Watch);
        assert!(a.verdict.contains("past"));
        // A threshold of 0xFF or 0 means "no limit".
        let (data, thresholds) = ata_blocks(&[(1, 0x0f, 100, 100, 0xFF, 0)]);
        assert_eq!(
            parse_ata(&data, &thresholds, DriveKind::AtaHdd, "")[0].status,
            Health::Good
        );
    }

    #[test]
    fn odd_vendor_raw_formats() {
        // Seagate packs errors in the top 16 bits and operations in the low 32.
        let packed = (3u64 << 32) | 171_234_567;
        let (data, thresholds) = ata_blocks(&[
            (1, 0x0f, 117, 99, 6, packed),
            (7, 0x0f, 80, 60, 30, 9_876_543),
        ]);
        let attrs = parse_ata(&data, &thresholds, DriveKind::AtaHdd, "ST4000DM004-2CV104");
        assert_eq!(find(&attrs, 1).display, "3 errors in 171,234,567 reads");
        assert_eq!(find(&attrs, 7).display, "0 errors in 9,876,543 seeks");
        // The same numbers on another maker's drive are opaque.
        let attrs = parse_ata(&data, &thresholds, DriveKind::AtaHdd, "TOSHIBA HDWD110");
        assert_eq!(find(&attrs, 1).raw, packed);

        // Written data in GiB (Kingston), 32 MiB (Intel) and sectors (Samsung).
        let (data, thresholds) = ata_blocks(&[
            (9, 0x32, 100, 100, 0, 4_000),
            (241, 0x32, 100, 100, 0, 12_000),
        ]);
        let k = parse_ata(&data, &thresholds, DriveKind::AtaSsd, "KINGSTON SA400S37480G");
        assert_eq!(find(&k, 241).raw, 12_000 << 30);
        let i = parse_ata(&data, &thresholds, DriveKind::AtaSsd, "INTEL SSDSC2KW512G8");
        assert_eq!(find(&i, 241).raw, 12_000 * (32 << 20));
        let s = parse_ata(&data, &thresholds, DriveKind::AtaSsd, "Samsung SSD 860 EVO");
        assert_eq!(find(&s, 241).raw, 12_000 * 512);
        // Unknown maker, long use, tiny figure: guessed as GiB and said so.
        let u = parse_ata(&data, &thresholds, DriveKind::AtaSsd, "Fabrikam SSD 512");
        assert_eq!(find(&u, 241).raw, 12_000 << 30);
        assert!(find(&u, 241).verdict.contains("estimate"));

        // Power-on time in an unknown unit is not shown as hours.
        let (data, thresholds) = ata_blocks(&[(9, 0x32, 100, 100, 0, 3_600_000)]);
        let a = &parse_ata(&data, &thresholds, DriveKind::AtaHdd, "")[0];
        assert!(a.display.contains("unit unknown"));
        // Packed command timeouts: only the low counter counts.
        let (data, thresholds) = ata_blocks(&[(188, 0x32, 100, 99, 0, 0x0001_0001_0002)]);
        let a = &parse_ata(&data, &thresholds, DriveKind::AtaHdd, "")[0];
        assert_eq!(a.raw, 2);
        assert_eq!(a.status, Health::Good);
    }

    #[test]
    fn temperatures_by_kind() {
        let (data, thresholds) = ata_blocks(&[(194, 0x22, 40, 40, 0, 55)]);
        let hdd = parse_ata(&data, &thresholds, DriveKind::AtaHdd, "");
        assert_eq!(hdd[0].status, Health::Watch);
        let ssd = parse_ata(&data, &thresholds, DriveKind::AtaSsd, "");
        assert_eq!(ssd[0].status, Health::Good);
        // Zero is "no reading".
        let (data, thresholds) = ata_blocks(&[(194, 0x22, 100, 100, 0, 0)]);
        assert_eq!(
            parse_ata(&data, &thresholds, DriveKind::AtaSsd, "")[0].status,
            Health::Unknown
        );
        // Limits the drive reports itself are used when believable.
        let r = temp_range_for(DriveKind::Nvme, Some((84.0, 88.0)));
        assert_eq!((r.warn, r.critical), (84.0, 88.0));
        let r = temp_range_for(DriveKind::Nvme, Some((0.0, 1.0)));
        assert_eq!(r, temp_range(DriveKind::Nvme));
        assert_eq!(judge_temperature(90.0, &r).0, Health::Watch);
        assert!(judge_temperature(90.0, &r).1.contains("too hot"));
    }

    #[test]
    fn self_test_results() {
        let mut data = vec![0u8; BLOCK];
        assert_eq!(ata_self_test(&data).unwrap().0, Health::Good);
        data[363] = 0x73;
        assert_eq!(ata_self_test(&data).unwrap().0, Health::Failing);
        data[363] = 0xF3;
        assert!(ata_self_test(&data).unwrap().1.contains("30 % left"));
        data[363] = 0xA0;
        assert!(ata_self_test(&data).is_none());
        assert!(ata_self_test(&[0u8; 10]).is_none());

        let mut log = vec![0u8; 564];
        log[4] = 0x0F; // unused entry
        assert!(nvme_self_test(&log).is_none());
        log[4] = 0x10;
        assert!(nvme_self_test(&log)
            .unwrap()
            .1
            .contains("short self-test completed"));
        log[4] = 0x27;
        assert_eq!(nvme_self_test(&log).unwrap().0, Health::Failing);
        log[0] = 2;
        log[1] = 40;
        assert!(nvme_self_test(&log).unwrap().1.contains("40 %"));
        assert!(nvme_self_test(&[]).is_none());
    }

    pub(crate) fn nvme_log(warning: u8, kelvin: u16, spare: u8, threshold: u8, used: u8) -> Vec<u8> {
        let mut log = vec![0u8; BLOCK];
        log[0] = warning;
        log[1..3].copy_from_slice(&kelvin.to_le_bytes());
        log[3] = spare;
        log[4] = threshold;
        log[5] = used;
        log
    }

    pub(crate) fn put128(log: &mut [u8], offset: usize, value: u128) {
        log[offset..offset + 16].copy_from_slice(&value.to_le_bytes());
    }

    #[test]
    fn healthy_nvme() {
        let mut log = nvme_log(0, 273 + 41, 100, 10, 3);
        put128(&mut log, 32, 10_000_000);
        put128(&mut log, 48, 20_000_000);
        put128(&mut log, 64, 123_456_789);
        put128(&mut log, 112, 840);
        put128(&mut log, 128, 5_300);
        put128(&mut log, 144, 12);
        log[200..202].copy_from_slice(&(273u16 + 44).to_le_bytes());
        let attrs = parse_nvme(&log, None);
        assert!(attrs.iter().all(|a| a.status == Health::Good), "{attrs:#?}");
        assert_eq!(named(&attrs, NVME_TEMPERATURE).display, "41 °C");
        assert_eq!(named(&attrs, NVME_CRITICAL_WARNING).display, "None");
        assert_eq!(named(&attrs, "Temperature sensor 1").display, "44 °C");
        assert!(!attrs.iter().any(|a| a.name == "Temperature sensor 2"));
        assert_eq!(named(&attrs, NVME_DATA_WRITTEN).raw, 20_000_000 * 512_000);
        assert_eq!(named(&attrs, NVME_UNSAFE_SHUTDOWNS).raw, 12);
    }

    #[test]
    fn failing_nvme() {
        let mut log = nvme_log(0b0000_1101, 273 + 78, 4, 10, 131);
        put128(&mut log, 160, 17);
        log[196..200].copy_from_slice(&9u32.to_le_bytes());
        put128(&mut log, 48, u128::MAX);
        let attrs = parse_nvme(&log, None);
        let w = named(&attrs, NVME_CRITICAL_WARNING);
        assert_eq!(w.status, Health::Failing);
        assert!(w.display.starts_with("Spare capacity"));
        assert!(w.display.contains("read-only"));
        assert_eq!(named(&attrs, NVME_AVAILABLE_SPARE).status, Health::ReplaceSoon);
        assert_eq!(named(&attrs, NVME_TEMPERATURE).status, Health::Watch);
        assert_eq!(named(&attrs, NVME_PERCENTAGE_USED).status, Health::ReplaceSoon);
        assert_eq!(named(&attrs, NVME_MEDIA_ERRORS).status, Health::ReplaceSoon);
        assert_eq!(named(&attrs, NVME_DATA_WRITTEN).raw, u64::MAX, "saturates");
        // The drive's own limit makes 78 °C acceptable.
        let attrs = parse_nvme(&log, Some((82.0, 85.0)));
        assert_eq!(named(&attrs, NVME_TEMPERATURE).status, Health::Good);
    }

    #[test]
    fn corrupt_input_is_rejected_quietly() {
        for kind in [
            DriveKind::Nvme,
            DriveKind::AtaSsd,
            DriveKind::AtaHdd,
            DriveKind::Other,
        ] {
            assert!(parse_ata(&[], &[], kind, "").is_empty());
            assert!(parse_ata(&[0u8; 100], &[0u8; 100], kind, "").is_empty());
            assert!(parse_ata(&[0u8; BLOCK], &[0u8; BLOCK], kind, "").is_empty());
            assert!(parse_ata(&[0xFFu8; BLOCK], &[0xFFu8; BLOCK], kind, "").is_empty());
        }
        assert!(parse_nvme(&[], None).is_empty());
        assert!(parse_nvme(&[1u8; 511], None).is_empty());
        assert!(parse_nvme(&[0u8; BLOCK], None).is_empty());
        assert!(parse_nvme(&[0xFFu8; BLOCK], None).is_empty());
        let mut state = 0x9E37_79B9u32;
        for _ in 0..300 {
            let block: Vec<u8> = (0..BLOCK)
                .map(|_| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (state >> 24) as u8
                })
                .collect();
            for kind in [DriveKind::Nvme, DriveKind::AtaSsd, DriveKind::AtaHdd] {
                let _ = parse_ata(&block, &block, kind, "ST1000");
                let _ = parse_nvme(&block, Some((70.0, 80.0)));
                let _ = ata_self_test(&block);
                let _ = nvme_self_test(&block);
            }
        }
        let attrs = parse_nvme(&nvme_log(0, 0xFFFF, 100, 5, 1), None);
        assert_eq!(named(&attrs, NVME_TEMPERATURE).status, Health::Unknown);
    }
}
