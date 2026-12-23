//! Health snapshots over time, and the alerts raised when a drive gets worse.
//!
//! Each drive has its own JSON-lines file in `%LOCALAPPDATA%\DiskForge\history`,
//! named after a hash of its model and serial number (the serial itself is
//! never stored). Alerts are kept in `events.json`.

use crate::model::{Assessment, Health, TempRange};
use crate::util::fmt_count;
use serde::{Deserialize, Serialize};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// A new snapshot is written at most this often while nothing changes.
pub const MIN_INTERVAL_S: u64 = 15 * 60;
/// Snapshots kept per drive; older ones are thinned out beyond this.
pub const MAX_SNAPSHOTS: usize = 20_000;
/// Alerts kept.
pub const MAX_EVENTS: usize = 300;

/// What a drive looked like at one moment.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(rename = "t")]
    pub time: u64,
    /// [`Health::rank`].
    #[serde(default)]
    pub status: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poh: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycles: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wear: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spare: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub realloc: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncorrectable: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crc: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsafe_shutdowns: Option<u64>,
}

impl Snapshot {
    pub fn from_assessment(a: &Assessment, time: u64) -> Snapshot {
        Snapshot {
            time,
            status: a.status.rank(),
            health: a.health_pct,
            temp: a.temperature_c,
            poh: a.power_on_hours,
            cycles: a.power_cycles,
            written: a.written_bytes,
            read: a.read_bytes,
            wear: a.wear_used_pct,
            spare: a.available_spare_pct,
            realloc: a.reallocated,
            pending: a.pending,
            uncorrectable: a.uncorrectable,
            media: a.media_errors,
            crc: a.crc_errors,
            unsafe_shutdowns: a.unsafe_shutdowns,
        }
    }

    pub fn health(&self) -> Health {
        Health::from_rank(self.status)
    }

    /// Bad sectors of any kind (reallocated + pending + uncorrectable, or
    /// NVMe media errors), for the chart.
    pub fn bad_sectors(&self) -> Option<u64> {
        let parts = [self.realloc, self.pending, self.uncorrectable, self.media];
        if parts.iter().all(Option::is_none) {
            None
        } else {
            Some(parts.iter().map(|p| p.unwrap_or(0)).sum())
        }
    }

    /// True when something other than the temperature or the running counters
    /// differs: such a snapshot is always worth keeping.
    fn differs_in_substance(&self, other: &Snapshot) -> bool {
        self.status != other.status
            || self.health != other.health
            || self.wear != other.wear
            || self.spare != other.spare
            || self.realloc != other.realloc
            || self.pending != other.pending
            || self.uncorrectable != other.uncorrectable
            || self.media != other.media
            || self.crc != other.crc
    }
}

/// An alert: something about a drive got worse.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub time: u64,
    /// [`crate::model::Drive::key`].
    pub drive_key: String,
    /// "Disk 1 · Contoso X1" (no serial number).
    pub drive: String,
    pub severity: Health,
    pub title: String,
    pub text: String,
}

fn grew(
    out: &mut Vec<(Health, String, String)>,
    before: Option<u64>,
    now: Option<u64>,
    what: &str,
    explain: &str,
    severity: Health,
) {
    if let (Some(b), Some(n)) = (before, now) {
        if n > b {
            out.push((
                severity,
                format!("{what} went up"),
                format!("{what}: {} → {}. {explain}", fmt_count(b), fmt_count(n)),
            ));
        }
    }
}

/// What got worse between two snapshots of the same drive. `reason` is the
/// first reason of the new verdict, used when the status itself got worse.
pub fn compare(
    before: &Snapshot,
    now: &Snapshot,
    range: &TempRange,
    reason: Option<&str>,
) -> Vec<(Health, String, String)> {
    let mut out = Vec::new();
    let (b, n) = (before.health(), now.health());
    // Heat alone is announced as heat (below), not as worse health: it would
    // be told twice, and also when alerts about temperature are switched off.
    let only_heat = n == Health::Watch && reason.is_some_and(|r| r.starts_with(crate::health::HEAT_REASON));
    if n > b && n >= Health::Watch && !only_heat {
        out.push((
            n,
            format!("Health is now \"{}\"", n.label()),
            format!(
                "It was \"{}\" before. {}",
                b.label(),
                reason.unwrap_or(n.advice())
            ),
        ));
    }
    grew(
        &mut out,
        before.realloc,
        now.realloc,
        "Reallocated sectors",
        "The drive replaced more damaged sectors with spare ones.",
        Health::Watch,
    );
    grew(
        &mut out,
        before.pending,
        now.pending,
        "Pending sectors",
        "More sectors could not be read reliably. Back up your files.",
        Health::ReplaceSoon,
    );
    grew(
        &mut out,
        before.uncorrectable,
        now.uncorrectable,
        "Uncorrectable sectors",
        "More data could not be read even after retries. Back up your files.",
        Health::ReplaceSoon,
    );
    grew(
        &mut out,
        before.media,
        now.media,
        "Media errors",
        "The drive failed to read back stored data again. Back up your files.",
        Health::ReplaceSoon,
    );
    grew(
        &mut out,
        before.crc,
        now.crc,
        "Cable (CRC) errors",
        "Data arrived damaged between the drive and the computer: check the cable.",
        Health::Watch,
    );
    if let (Some(w0), Some(w1)) = (before.wear, now.wear) {
        if w1 / 10 > w0 / 10 && w1 >= 50 {
            out.push((
                if w1 >= 90 { Health::ReplaceSoon } else { Health::Watch },
                format!("{w1} % of the rated life is used"),
                format!("The drive's wear went from {w0} % to {w1} %."),
            ));
        }
    }
    if let (Some(s0), Some(s1)) = (before.spare, now.spare) {
        if s1 < s0 && s1 < 50 {
            out.push((
                Health::Watch,
                "Spare capacity is shrinking".into(),
                format!("Spare flash capacity went from {s0} % to {s1} %."),
            ));
        }
    }
    if let (Some(t0), Some(t1)) = (before.temp, now.temp) {
        if t1 >= range.critical && t0 < range.critical {
            out.push((
                Health::Watch,
                format!("Too hot: {t1:.0} °C"),
                format!(
                    "The drive reached {t1:.0} °C (its limit is about {:.0} °C). Improve the airflow around it.",
                    range.critical
                ),
            ));
        } else if t1 >= range.warn && t0 < range.warn {
            out.push((
                Health::Watch,
                format!("Running hot: {t1:.0} °C"),
                format!(
                    "The drive reached {t1:.0} °C; comfortable is up to about {:.0} °C.",
                    range.ideal_max
                ),
            ));
        }
    }
    if let (Some(h0), Some(h1)) = (before.health, now.health) {
        if h1 + 5 <= h0 && !out.iter().any(|e| e.1.starts_with("Health is now")) {
            out.push((
                Health::Watch,
                format!("Health dropped to {h1} %"),
                format!("The health figure went from {h0} % to {h1} %."),
            ));
        }
    }
    out
}

/// Seconds during which the same heat alert is not repeated.
pub const HEAT_REPEAT_S: u64 = 6 * 3600;

pub fn is_heat(title: &str) -> bool {
    title.starts_with("Too hot") || title.starts_with("Running hot")
}

/// True when `events` already hold this heat alert for the drive from the
/// last hours: a temperature that swings around a limit is told once, not at
/// every check.
pub fn heat_told_already(events: &[Event], key: &str, title: &str, now: u64) -> bool {
    let kind = title.split(':').next();
    is_heat(title)
        && events
            .iter()
            .any(|e| e.drive_key == key && e.title.split(':').next() == kind && now.saturating_sub(e.time) < HEAT_REPEAT_S)
}

/// Files on disk.
#[derive(Clone, Debug)]
pub struct Store {
    pub dir: PathBuf,
}

impl Store {
    pub fn new(app_dir: &Path) -> Store {
        Store {
            dir: app_dir.to_path_buf(),
        }
    }

    fn file(&self, key: &str) -> PathBuf {
        // Keys are hexadecimal; anything else is refused as a file name.
        let safe: String = key.chars().filter(|c| c.is_ascii_hexdigit()).collect();
        self.dir.join("history").join(format!("{safe}.jsonl"))
    }

    /// All snapshots of a drive, oldest first. Damaged lines are skipped.
    pub fn load(&self, key: &str) -> Vec<Snapshot> {
        let Ok(bytes) = std::fs::read(self.file(key)) else {
            return Vec::new();
        };
        let text = String::from_utf8_lossy(&bytes);
        let mut out: Vec<Snapshot> = text
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        out.sort_by_key(|s| s.time);
        out
    }

    /// Adds a snapshot when enough time has passed or something important
    /// changed. Returns the previous snapshot (to compare with) and whether
    /// the new one was written.
    pub fn record(&self, key: &str, snap: &Snapshot) -> std::io::Result<(Option<Snapshot>, bool)> {
        let all = self.load(key);
        let last = all.last().cloned();
        let due = match &last {
            None => true,
            Some(l) => {
                snap.time >= l.time + MIN_INTERVAL_S || snap.differs_in_substance(l)
            }
        };
        if !due {
            return Ok((last, false));
        }
        let path = self.file(key);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if all.len() + 1 > MAX_SNAPSHOTS {
            let thinned = thin(&all, MAX_SNAPSHOTS * 3 / 4);
            let mut text = String::new();
            for s in thinned.iter().chain(std::iter::once(snap)) {
                text.push_str(&serde_json::to_string(s).unwrap_or_default());
                text.push('\n');
            }
            crate::util::write_atomic(&path, &text)?;
        } else {
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .read(true)
                .append(true)
                .open(&path)?;
            // After a line that was cut off (a power cut), start a new one,
            // or this snapshot would be lost with it.
            let mut last = *b"\n";
            if f.metadata()?.len() > 0 {
                f.seek(SeekFrom::End(-1))?;
                f.read_exact(&mut last)?;
            }
            let start = if last == *b"\n" { "" } else { "\n" };
            f.write_all(format!("{start}{}\n", serde_json::to_string(snap).unwrap_or_default()).as_bytes())?;
        }
        Ok((last, true))
    }

    fn events_file(&self) -> PathBuf {
        self.dir.join("events.json")
    }

    pub fn load_events(&self) -> Vec<Event> {
        crate::util::read_list(&self.events_file())
    }

    pub fn save_events(&self, events: &[Event]) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let start = events.len().saturating_sub(MAX_EVENTS);
        let text = serde_json::to_string_pretty(&events[start..]).unwrap_or_default();
        crate::util::write_atomic(&self.events_file(), &text)
    }

    /// Removes every snapshot and alert.
    pub fn clear(&self) -> std::io::Result<()> {
        let dir = self.dir.join("history");
        if dir.is_dir() {
            for entry in std::fs::read_dir(&dir)?.flatten() {
                let p = entry.path();
                if p.extension().is_some_and(|e| e == "jsonl") {
                    std::fs::remove_file(p)?;
                }
            }
        }
        let events = self.events_file();
        if events.exists() {
            std::fs::remove_file(events)?;
        }
        Ok(())
    }
}

/// Keeps the newest half untouched and every other one of the rest, until at
/// most `target` remain. Snapshots where something important changed are kept.
pub fn thin(all: &[Snapshot], target: usize) -> Vec<Snapshot> {
    if all.len() <= target {
        return all.to_vec();
    }
    let mut keep: Vec<Snapshot> = all.to_vec();
    while keep.len() > target {
        let half = keep.len() / 2;
        let mut next = Vec::with_capacity(keep.len());
        for (i, s) in keep.iter().enumerate() {
            let important = i > 0 && s.differs_in_substance(&keep[i - 1]);
            if i >= half || i % 2 == 0 || important {
                next.push(s.clone());
            }
        }
        if next.len() == keep.len() {
            // Nothing could be dropped: cut the oldest.
            next.drain(..keep.len() - target);
        }
        keep = next;
    }
    keep
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("diskforge-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn record_load_and_rate_limit() {
        let dir = temp_dir("hist");
        let store = Store::new(&dir);
        let key = "00ff00ff00ff00ff";
        let s0 = Snapshot {
            time: 1_000,
            status: 1,
            temp: Some(40.0),
            realloc: Some(0),
            ..Default::default()
        };
        assert_eq!(store.record(key, &s0).unwrap(), (None, true));
        // Five minutes later, only the temperature changed: not written.
        let s1 = Snapshot {
            time: 1_300,
            temp: Some(42.0),
            ..s0.clone()
        };
        let (prev, written) = store.record(key, &s1).unwrap();
        assert_eq!(prev, Some(s0.clone()));
        assert!(!written);
        // A new bad sector is written at once.
        let s2 = Snapshot {
            time: 1_400,
            realloc: Some(1),
            ..s0.clone()
        };
        assert!(store.record(key, &s2).unwrap().1);
        // Later than the interval: written.
        let s3 = Snapshot {
            time: 1_400 + MIN_INTERVAL_S,
            ..s2.clone()
        };
        assert!(store.record(key, &s3).unwrap().1);
        assert_eq!(store.load(key).len(), 3);
        // Damaged lines are skipped.
        let path = store.file(key);
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str("{not json\n");
        std::fs::write(&path, text).unwrap();
        assert_eq!(store.load(key).len(), 3);
        // Path tricks in the key are refused.
        assert!(!store.file("..\\..\\x").to_string_lossy().contains(".."));
        store.clear().unwrap();
        assert!(store.load(key).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cut_off_line_costs_only_itself() {
        let dir = temp_dir("cut");
        let store = Store::new(&dir);
        let key = "00ff00ff00ff00ff";
        let snap = |time| Snapshot { time, ..Default::default() };
        store.record(key, &snap(1_000)).unwrap();
        let mut bytes = std::fs::read(store.file(key)).unwrap();
        bytes.extend_from_slice(b"{\"t\":50\xff");
        std::fs::write(store.file(key), bytes).unwrap();
        assert_eq!(store.load(key).len(), 1);
        store.record(key, &snap(10_000)).unwrap();
        assert_eq!(store.load(key).iter().map(|s| s.time).collect::<Vec<_>>(), [1_000, 10_000]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn heat_is_told_once_and_not_as_worse_health() {
        let range = TempRange::default();
        let cool = Snapshot { status: 1, temp: Some(40.0), ..Default::default() };
        let hot = Snapshot { status: 2, temp: Some(62.0), ..Default::default() };
        let reason = format!("{} 62 °C is warm.", crate::health::HEAT_REASON);
        let found = compare(&cool, &hot, &range, Some(&reason));
        assert_eq!(found.iter().map(|e| e.1.as_str()).collect::<Vec<_>>(), ["Running hot: 62 °C"]);
        assert_eq!(compare(&cool, &hot, &range, Some("A bad sector."))[0].1, "Health is now \"Watch\"");

        let told = [Event { time: 1_000, drive_key: "a".into(), title: "Running hot: 62 °C".into(), ..Default::default() }];
        assert!(heat_told_already(&told, "a", "Running hot: 61 °C", 2_000));
        assert!(!heat_told_already(&told, "a", "Too hot: 71 °C", 2_000), "worse than what was told");
        assert!(!heat_told_already(&told, "b", "Running hot: 61 °C", 2_000));
        assert!(!heat_told_already(&told, "a", "Running hot: 61 °C", 1_000 + HEAT_REPEAT_S));
        assert!(!heat_told_already(&told, "a", "Pending sectors went up", 2_000));
    }

    #[test]
    fn events_round_trip_and_cap() {
        let dir = temp_dir("events");
        let store = Store::new(&dir);
        let events: Vec<Event> = (0..MAX_EVENTS as u64 + 20)
            .map(|i| Event {
                time: i,
                title: format!("e{i}"),
                ..Default::default()
            })
            .collect();
        store.save_events(&events).unwrap();
        let back = store.load_events();
        assert_eq!(back.len(), MAX_EVENTS);
        assert_eq!(back.last().unwrap().title, format!("e{}", MAX_EVENTS + 19));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_got_worse() {
        let range = TempRange::default();
        let before = Snapshot {
            status: Health::Good.rank(),
            health: Some(100),
            realloc: Some(0),
            pending: Some(0),
            crc: Some(2),
            wear: Some(68),
            temp: Some(45.0),
            ..Default::default()
        };
        assert!(compare(&before, &before, &range, None).is_empty());
        let now = Snapshot {
            status: Health::ReplaceSoon.rank(),
            health: Some(60),
            realloc: Some(4),
            pending: Some(3),
            crc: Some(5),
            wear: Some(71),
            temp: Some(75.0),
            ..before.clone()
        };
        let found = compare(&before, &now, &range, Some("3 sectors are pending."));
        let titles: Vec<&str> = found.iter().map(|e| e.1.as_str()).collect();
        assert!(titles.contains(&"Health is now \"Replace soon\""), "{titles:?}");
        assert!(titles.contains(&"Reallocated sectors went up"));
        assert!(titles.contains(&"Pending sectors went up"));
        assert!(titles.contains(&"Cable (CRC) errors went up"));
        assert!(titles.contains(&"71 % of the rated life is used"));
        assert!(titles.contains(&"Too hot: 75 °C"));
        // The status change already covers the drop of the figure.
        assert!(!titles.iter().any(|t| t.starts_with("Health dropped")));
        assert!(found[0].2.contains("3 sectors are pending"));
        // Getting better is not an alert.
        assert!(compare(&now, &before, &range, None).is_empty());
    }

    #[test]
    fn thinning_keeps_recent_and_important() {
        let all: Vec<Snapshot> = (0..1000u64)
            .map(|i| Snapshot {
                time: i,
                realloc: Some(if i >= 10 { 5 } else { 0 }),
                ..Default::default()
            })
            .collect();
        let kept = thin(&all, 600);
        assert!(kept.len() <= 600);
        assert_eq!(kept.last().unwrap().time, 999);
        assert!(kept.iter().any(|s| s.time == 10), "the change is kept");
        assert!(kept.windows(2).all(|w| w[0].time < w[1].time));
    }

    #[test]
    fn bad_sector_sum() {
        let s = Snapshot {
            realloc: Some(2),
            pending: Some(3),
            ..Default::default()
        };
        assert_eq!(s.bad_sectors(), Some(5));
        assert_eq!(Snapshot::default().bad_sectors(), None);
    }
}
