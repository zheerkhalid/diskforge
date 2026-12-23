//! The data the collectors produce and the pages, reports and history read.

use serde::{Deserialize, Serialize};

/// The verdict for a drive or a single reading, from best to worst.
/// `Unknown` sorts first so that `max` gives the worst known state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Health {
    #[default]
    Unknown,
    Good,
    Watch,
    ReplaceSoon,
    Failing,
}

impl Health {
    pub fn label(self) -> &'static str {
        match self {
            Health::Unknown => "Unknown",
            Health::Good => "Good",
            Health::Watch => "Watch",
            Health::ReplaceSoon => "Replace soon",
            Health::Failing => "Failing",
        }
    }

    /// One sentence for someone who does not know what SMART is.
    pub fn advice(self) -> &'static str {
        match self {
            Health::Unknown => "The drive does not share its health data, so DiskForge cannot judge it.",
            Health::Good => "Nothing to do. Keep your usual backups.",
            Health::Watch => "The drive works, but something is worth keeping an eye on. Make sure your backups are current.",
            Health::ReplaceSoon => "Back up the files you care about and plan to replace this drive.",
            Health::Failing => "Back up your data now. This drive may stop working at any time.",
        }
    }

    pub fn worst(self, other: Health) -> Health {
        self.max(other)
    }

    /// For sorting and charts: 0 unknown, 1 good ... 4 failing.
    pub fn rank(self) -> u8 {
        self as u8
    }

    pub fn from_rank(rank: u8) -> Health {
        match rank {
            1 => Health::Good,
            2 => Health::Watch,
            3 => Health::ReplaceSoon,
            4 => Health::Failing,
            _ => Health::Unknown,
        }
    }

    /// A short machine name for JSON and the command line.
    pub fn key(self) -> &'static str {
        match self {
            Health::Unknown => "unknown",
            Health::Good => "good",
            Health::Watch => "watch",
            Health::ReplaceSoon => "replace-soon",
            Health::Failing => "failing",
        }
    }
}

/// What kind of drive the attributes come from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DriveKind {
    Nvme,
    AtaSsd,
    AtaHdd,
    #[default]
    Other,
}

impl DriveKind {
    pub fn is_ssd(self) -> bool {
        matches!(self, DriveKind::Nvme | DriveKind::AtaSsd)
    }
}

/// One row of the health table: an ATA SMART attribute (with an id) or a
/// field of the NVMe health log (without).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SmartAttribute {
    pub id: Option<u8>,
    pub name: String,
    pub current: Option<u8>,
    pub worst: Option<u8>,
    pub threshold: Option<u8>,
    /// The decoded number (a count, hours, degrees, bytes ...).
    pub raw: u64,
    /// The six raw bytes as hexadecimal (ATA only), for the technical view.
    pub raw_hex: String,
    /// The value as people read it: "33 °C", "12,480 hours", "1.2 TB".
    pub display: String,
    pub status: Health,
    /// What the attribute is, in plain words.
    pub meaning: String,
    /// What this value means for the drive.
    pub verdict: String,
}

/// A yes / no / unknown fact about a drive, with an explanation.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Feature {
    pub name: String,
    /// `Some(true)` supported or on, `Some(false)` not, `None` unknown.
    pub state: Option<bool>,
    /// The state in words ("On", "Supported, enabled", "Not reported").
    pub text: String,
    pub explanation: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Partition {
    pub number: u32,
    pub kind: String,
    pub offset: u64,
    pub size: u64,
    /// "C:" when the partition has a drive letter.
    pub letter: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Volume {
    /// "C:".
    pub mount: String,
    pub label: String,
    pub filesystem: String,
    pub total: u64,
    pub free: u64,
    /// "Fixed", "Removable", "Network", "Optical", "RAM disk".
    pub kind: String,
    /// `Some(true)` when BitLocker protects the volume.
    pub bitlocker: Option<bool>,
    /// The physical drive the volume lives on (its first extent).
    pub drive_index: Option<u32>,
    /// The volume is marked "dirty": Windows will check it at the next start.
    pub dirty: Option<bool>,
}

impl Volume {
    pub fn used_pct(&self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            (self.total.saturating_sub(self.free) as f64 / self.total as f64 * 100.0) as f32
        }
    }
}

/// A plain-language reason behind a drive's verdict.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Reason {
    pub severity: Health,
    pub text: String,
}

/// Temperature limits for one kind of drive, in °C.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TempRange {
    /// Up to here is comfortable.
    pub ideal_max: f32,
    /// From here on it is hot (Watch).
    pub warn: f32,
    /// From here on it is too hot (the drive may slow down or get damaged).
    pub critical: f32,
}

impl Default for TempRange {
    fn default() -> Self {
        TempRange {
            ideal_max: 50.0,
            warn: 60.0,
            critical: 70.0,
        }
    }
}

/// The overall picture of a drive, worked out from its health data.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Assessment {
    pub status: Health,
    /// 0 ... 100 where the data allows a figure.
    pub health_pct: Option<u8>,
    /// One sentence that sums it up.
    pub headline: String,
    /// The reasons, worst first. Empty for a drive without problems.
    pub reasons: Vec<Reason>,
    pub temperature_c: Option<f32>,
    pub temp_range: TempRange,
    pub temp_status: Health,
    pub power_on_hours: Option<u64>,
    pub power_cycles: Option<u64>,
    pub unsafe_shutdowns: Option<u64>,
    pub written_bytes: Option<u64>,
    pub read_bytes: Option<u64>,
    /// Share of the rated life used (SSDs).
    pub wear_used_pct: Option<u8>,
    pub reallocated: Option<u64>,
    pub pending: Option<u64>,
    pub uncorrectable: Option<u64>,
    pub media_errors: Option<u64>,
    pub crc_errors: Option<u64>,
    pub available_spare_pct: Option<u8>,
    /// Estimated remaining life, in words.
    pub life_text: String,
    /// Estimated remaining life in years, when it can be put in a number.
    pub life_years: Option<f32>,
}

/// Everything about one physical drive.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Drive {
    /// N of `\\.\PhysicalDriveN`.
    pub index: u32,
    pub model: String,
    pub serial: String,
    pub firmware: String,
    /// "NVMe", "SATA", "USB", "SAS", "SCSI", "RAID", "SD" ...
    pub bus: String,
    /// More about the connection: "USB Attached SCSI (UAS)".
    pub bus_detail: String,
    /// The speed the link runs at now: "PCIe 4.0 x4", "SATA 6 Gb/s".
    pub link: String,
    /// The fastest the drive supports (the same as `link` when it runs at
    /// its best); empty when unknown.
    pub link_max: String,
    pub kind: DriveKind,
    /// "SSD", "HDD" or "" when unknown.
    pub media: String,
    pub rotation_rpm: Option<u32>,
    pub size_bytes: u64,
    pub logical_sector: Option<u32>,
    pub physical_sector: Option<u32>,
    pub removable: bool,
    /// NVMe or ATA version the drive speaks ("NVMe 1.4", "ACS-4").
    pub standard: String,
    pub features: Vec<Feature>,
    pub partition_style: String,
    pub partitions: Vec<Partition>,
    /// Where the health data came from ("NVMe health log", "ATA SMART",
    /// "ATA SMART through the USB bridge", "Windows").
    pub smart_source: String,
    /// Why there is no (full) health data, in plain words; empty when there is.
    pub smart_note: String,
    pub attributes: Vec<SmartAttribute>,
    /// What Windows says the drive predicts about itself.
    pub predicts_failure: Option<bool>,
    /// The result of the last built-in self-test, in plain words.
    pub self_test: String,
    /// Temperature limits the drive reports itself (NVMe): warning, critical.
    pub reported_temp_limits: Option<(f32, f32)>,
    /// Temperature Windows reports when SMART is not readable.
    pub fallback_temperature: Option<f32>,
    /// Other technical facts: (label, value).
    pub info: Vec<(String, String)>,
    pub assessment: Assessment,
    /// A hard disk that had spun down at a background check and was left
    /// alone: its health values are carried over from the check before.
    #[serde(default)]
    pub asleep: bool,
    /// Model and serial number as Windows reports them (a drive behind a USB
    /// adapter shows its own in `model` and `serial`): tells whether the
    /// same drive is still there. Never written to a report.
    #[serde(skip)]
    pub windows_id: String,
}

impl Drive {
    /// "Disk 0", the name Windows' Disk Management uses.
    pub fn disk_name(&self) -> String {
        format!("Disk {}", self.index)
    }

    /// A short name for lists: the model, or "Disk 2" when it has none.
    pub fn title(&self) -> String {
        if self.model.is_empty() {
            self.disk_name()
        } else {
            self.model.clone()
        }
    }

    /// "NVMe SSD", "SATA HDD", "USB drive".
    pub fn type_label(&self) -> String {
        match (self.bus.as_str(), self.media.as_str()) {
            ("", "") => "Drive".into(),
            (bus, "") => format!("{bus} drive"),
            ("", media) => media.to_string(),
            (bus, media) => format!("{bus} {media}"),
        }
    }

    /// A stable key for the history of this drive that does not reveal the
    /// serial number: a hash of model and serial.
    pub fn key(&self) -> String {
        let text = format!("{}|{}|{}", self.model, self.serial, self.size_bytes / 1_000_000_000);
        format!("{:016x}", fnv1a(text.as_bytes()))
    }

    /// "PCIe 4.0 x4 (the fastest it supports)", "SATA 3 Gb/s (supports
    /// SATA 6 Gb/s)", or just the speed when the maximum is unknown.
    pub fn link_text(&self) -> String {
        if self.link.is_empty() {
            String::new()
        } else if self.link_max.is_empty() {
            self.link.clone()
        } else if self.link_max == self.link {
            format!("{} (the fastest it supports)", self.link)
        } else {
            format!("{} (supports {})", self.link, self.link_max)
        }
    }

    /// True when the drive is connected more slowly than it could be.
    pub fn link_below_max(&self) -> bool {
        !self.link.is_empty() && !self.link_max.is_empty() && self.link != self.link_max
    }

    pub fn letters(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .partitions
            .iter()
            .filter(|p| !p.letter.is_empty())
            .map(|p| p.letter.clone())
            .collect();
        out.sort();
        out.dedup();
        out
    }

    pub fn feature(&self, name: &str) -> Option<&Feature> {
        self.features.iter().find(|f| f.name == name)
    }
}

/// 64-bit FNV-1a: small, stable between runs and versions.
pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Live activity of one drive.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DiskSample {
    pub index: u32,
    pub read_bps: f64,
    pub write_bps: f64,
    pub read_iops: f64,
    pub write_iops: f64,
    /// Share of the time the drive was busy, 0 ... 100.
    pub active_pct: f32,
    /// Requests waiting right now.
    pub queue_depth: f32,
    /// Average time a request took, in milliseconds.
    pub avg_ms: f32,
}

/// What the health check found, for the pages, the report and the tray.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Scan {
    pub drives: Vec<Drive>,
    pub volumes: Vec<Volume>,
    /// When it was read (Unix seconds).
    pub time: u64,
    pub elevated: bool,
    /// TRIM for the whole system: `Some(true)` when Windows sends it.
    pub trim_enabled: Option<bool>,
}

impl Scan {
    pub fn drive(&self, index: u32) -> Option<&Drive> {
        self.drives.iter().find(|d| d.index == index)
    }

    pub fn volumes_of(&self, index: u32) -> Vec<&Volume> {
        self.volumes
            .iter()
            .filter(|v| v.drive_index == Some(index))
            .collect()
    }

    /// The worst drive state, for the tray icon.
    pub fn worst(&self) -> Health {
        self.drives
            .iter()
            .map(|d| d.assessment.status)
            .fold(Health::Unknown, Health::worst)
    }

    /// The worst state in words. "Good" alone would hide drives whose health
    /// could not be read.
    pub fn overall(&self) -> String {
        let worst = self.worst();
        match self.unknown() {
            n if n > 0 && worst == Health::Good => format!("{}, {n} unknown", worst.label()),
            _ => worst.label().to_string(),
        }
    }

    /// Drives whose health could not be read.
    pub fn unknown(&self) -> usize {
        self.drives.iter().filter(|d| d.assessment.status == Health::Unknown).count()
    }

    pub fn hottest(&self) -> Option<f32> {
        self.drives
            .iter()
            .filter_map(|d| d.assessment.temperature_c)
            .fold(None, |m, t| Some(m.map_or(t, |m: f32| m.max(t))))
    }
}

/// Text that stands in for private values in reports and screenshots.
pub const MASK: &str = "(hidden)";

/// Masks all but the last two characters of a serial number.
pub fn mask_serial(serial: &str) -> String {
    let chars: Vec<char> = serial.chars().collect();
    if chars.len() <= 4 {
        return "•".repeat(chars.len().max(4));
    }
    let keep: String = chars[chars.len() - 2..].iter().collect();
    format!("{}{keep}", "•".repeat(chars.len() - 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_order_and_labels() {
        assert!(Health::Failing > Health::ReplaceSoon);
        assert!(Health::ReplaceSoon > Health::Watch);
        assert!(Health::Watch > Health::Good);
        assert!(Health::Good > Health::Unknown);
        assert_eq!(Health::Good.worst(Health::Watch), Health::Watch);
        assert_eq!(Health::Unknown.worst(Health::Good), Health::Good);
        for h in [
            Health::Unknown,
            Health::Good,
            Health::Watch,
            Health::ReplaceSoon,
            Health::Failing,
        ] {
            assert_eq!(Health::from_rank(h.rank()), h);
            assert!(!h.label().is_empty() && !h.advice().is_empty());
        }
    }

    #[test]
    fn keys_hide_the_serial() {
        let d = Drive {
            model: "Contoso X1".into(),
            serial: "SECRET123".into(),
            size_bytes: 1_000_204_886_016,
            ..Default::default()
        };
        let key = d.key();
        assert_eq!(key.len(), 16);
        assert!(!key.contains("SECRET"));
        assert_eq!(key, d.clone().key(), "stable");
        let other = Drive {
            serial: "SECRET124".into(),
            ..d.clone()
        };
        assert_ne!(key, other.key());
    }

    #[test]
    fn serial_masking() {
        assert_eq!(mask_serial("ABCDEFGH12"), "••••••••12");
        assert_eq!(mask_serial("AB"), "••••");
        assert_eq!(mask_serial(""), "••••");
        assert!(!mask_serial("S4EWNX0R123456").contains("S4E"));
    }

    #[test]
    fn titles() {
        let mut d = Drive {
            index: 3,
            ..Default::default()
        };
        assert_eq!(d.title(), "Disk 3");
        assert_eq!(d.type_label(), "Drive");
        d.bus = "NVMe".into();
        d.media = "SSD".into();
        assert_eq!(d.type_label(), "NVMe SSD");
        d.media.clear();
        d.bus = "USB".into();
        assert_eq!(d.type_label(), "USB drive");
    }
}
