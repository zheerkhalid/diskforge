//! Invented drives, history, alerts and test results for `--demo`: for
//! screenshots and trying the program. Nothing on this PC is read.
//!
//! The health data is made as raw SMART sectors and NVMe log pages and goes
//! through the same decoding as real drives.

use crate::bench::{self, BenchRun, Op, TestResult, TestSpec};
use crate::collect::drives::{self as real, F_BITLOCKER, F_CACHE, F_HMB, F_NCQ, F_SED, F_SMART, F_TRIM};
use crate::history::{Event, Snapshot};
use crate::model::*;
use crate::smart;
use crate::surface::{ScanResult, BLOCK, UNREADABLE};

const GB: u64 = 1_000_000_000;

fn ata_block(rows: &[(u8, u8, u8, u8, u8, u64)]) -> (Vec<u8>, Vec<u8>) {
    let mut data = vec![0u8; 512];
    let mut thresholds = vec![0u8; 512];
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

#[allow(clippy::too_many_arguments)]
fn nvme_page(temp_c: u16, spare: u8, used: u8, read_units: u128, written_units: u128, cycles: u128, hours: u128, unsafe_off: u128) -> Vec<u8> {
    let mut log = vec![0u8; 512];
    log[1..3].copy_from_slice(&(273 + temp_c).to_le_bytes());
    log[3] = spare;
    log[4] = 10;
    log[5] = used;
    let mut put = |o: usize, v: u128| log[o..o + 16].copy_from_slice(&v.to_le_bytes());
    put(32, read_units);
    put(48, written_units);
    put(64, read_units * 31);
    put(80, written_units * 22);
    put(96, 2_140);
    put(112, cycles);
    put(128, hours);
    put(144, unsafe_off);
    put(176, 14);
    log[200..202].copy_from_slice(&(273 + temp_c + 3).to_le_bytes());
    log[202..204].copy_from_slice(&(273 + temp_c - 6).to_le_bytes());
    log
}

fn feature(name: &str, state: Option<bool>, text: &str, explanation: &str) -> Feature {
    Feature { name: name.into(), state, text: text.into(), explanation: explanation.into() }
}

fn part(number: u32, kind: &str, offset: u64, size: u64, letter: &str) -> Partition {
    Partition { number, kind: kind.into(), offset, size, letter: letter.into() }
}

/// The invented drives, before assessment.
pub fn drives() -> Vec<Drive> {
    let mut out = Vec::new();

    // 0: a healthy NVMe system drive.
    let mut d = Drive {
        index: 0,
        model: "Contoso Velocity 990 2TB".into(),
        serial: "DF0DEMO00000000001".into(),
        firmware: "4B2QJXD7".into(),
        bus: "NVMe".into(),
        link: "PCIe 4.0 x4".into(),
        link_max: "PCIe 4.0 x4".into(),
        kind: DriveKind::Nvme,
        media: "SSD".into(),
        rotation_rpm: Some(0),
        size_bytes: 2_000_398_934_016,
        logical_sector: Some(512),
        physical_sector: Some(512),
        standard: "NVMe 2.0".into(),
        partition_style: "GPT".into(),
        partitions: vec![
            part(1, "EFI system", 1 << 20, 260 << 20, ""),
            part(2, "Microsoft reserved", 261 << 20, 16 << 20, ""),
            part(3, "Basic data", 277 << 20, 1_999_000_000_000, "C:"),
            part(4, "Recovery", 1_999_400_000_000, 750 << 20, ""),
        ],
        smart_source: "NVMe health log".into(),
        self_test: "The last short self-test completed without finding an error.".into(),
        reported_temp_limits: Some((82.0, 85.0)),
        predicts_failure: Some(false),
        info: vec![
            ("Temperature limits (from the drive)".into(), "warning 82 °C, critical 85 °C".into()),
            ("Controller maker".into(), "Contoso".into()),
            ("Firmware slots".into(), "3".into()),
            ("Power states".into(), "5, switched automatically".into()),
            ("Windows' own health verdict".into(), "Healthy".into()),
        ],
        ..Default::default()
    };
    d.attributes = smart::parse_nvme(&nvme_page(41, 100, 6, 98_000_000, 61_000_000, 1_842, 9_870, 37), d.reported_temp_limits);
    d.features = vec![
        feature(F_TRIM, Some(true), "Supported", "Lets Windows tell the SSD which blocks are no longer in use, which keeps it fast and reduces wear."),
        feature(F_SMART, Some(true), "Always on (NVMe health log)", "Every NVMe drive keeps a health log, which DiskForge reads to judge its health."),
        feature(F_CACHE, Some(true), "Present", "Holds data briefly in fast memory before it is written. Faster; a power cut can lose the last few writes."),
        feature(F_SED, Some(true), "Security commands supported (often TCG Opal)", "Hardware encryption built into the drive. Whether it is in use depends on the software that manages it."),
        feature(F_HMB, Some(false), "Not used (the drive has its own memory)", "Drives without their own memory chip borrow a little of the computer's memory to stay fast."),
        feature(F_BITLOCKER, Some(true), "All volumes encrypted", "Windows' own encryption of the volumes on this drive. Without the key, nobody can read them."),
    ];
    out.push(d);

    // 1: a well-used SATA SSD with a loose cable.
    let mut d = Drive {
        index: 1,
        model: "Fabrikam Swift S3 1TB".into(),
        serial: "DF0DEMO00000000002".into(),
        firmware: "SVT02B6Q".into(),
        bus: "SATA".into(),
        link: "SATA 6 Gb/s".into(),
        link_max: "SATA 6 Gb/s".into(),
        kind: DriveKind::AtaSsd,
        media: "SSD".into(),
        rotation_rpm: Some(0),
        size_bytes: 1_000_204_886_016,
        logical_sector: Some(512),
        physical_sector: Some(4096),
        standard: "ACS-4, SATA 3.3".into(),
        partition_style: "GPT".into(),
        partitions: vec![part(1, "Basic data", 1 << 20, 1_000_202_000_000, "D:")],
        smart_source: "ATA SMART".into(),
        self_test: "The last self-test completed without finding an error (or none has run).".into(),
        predicts_failure: Some(false),
        info: vec![("Form factor".into(), "2.5 inch".into())],
        ..Default::default()
    };
    let (data, thr) = ata_block(&[
        (5, 0x33, 100, 100, 10, 0),
        (9, 0x32, 95, 95, 0, 26_410),
        (12, 0x32, 99, 99, 0, 3_214),
        (177, 0x13, 26, 26, 5, 2_210),
        (179, 0x13, 100, 100, 10, 0),
        (181, 0x32, 100, 100, 10, 0),
        (182, 0x32, 100, 100, 10, 0),
        (183, 0x13, 100, 100, 10, 0),
        (187, 0x32, 100, 100, 0, 0),
        (190, 0x32, 62, 49, 0, 38),
        (194, 0x22, 62, 49, 0, 0x0033_0014_0026),
        (195, 0x1a, 200, 200, 0, 0),
        (199, 0x3e, 99, 99, 0, 57),
        (235, 0x12, 99, 99, 0, 61),
        (241, 0x32, 99, 99, 0, 284_000_000_000),
        (242, 0x32, 99, 99, 0, 412_000_000_000),
    ]);
    d.attributes = smart::parse_ata(&data, &thr, DriveKind::AtaSsd, &d.model);
    d.features = vec![
        feature(F_TRIM, Some(true), "Supported", "Lets Windows tell an SSD which blocks are no longer in use, which keeps it fast and reduces wear. Hard disks do not need it."),
        feature(F_NCQ, Some(true), "Supported (up to 32 commands)", "Lets the drive reorder waiting requests to finish them sooner."),
        feature(F_SMART, Some(true), "On", "The drive's own record of its condition, which DiskForge reads to judge its health."),
        feature(F_CACHE, Some(true), "On", "Holds data briefly in fast memory before it is written. Faster; a power cut can lose the last few writes."),
        feature(F_SED, Some(false), "Not reported", "Hardware encryption built into the drive. Whether it is in use depends on the software that manages it."),
        feature(F_BITLOCKER, Some(false), "Not encrypted", "Windows' own encryption of the volumes on this drive. Without the key, nobody can read them."),
    ];
    out.push(d);

    // 2: an older hard disk with growing bad sectors.
    let mut d = Drive {
        index: 2,
        model: "Northwind Archive 8TB".into(),
        serial: "DF0DEMO00000000003".into(),
        firmware: "NA01".into(),
        bus: "SATA".into(),
        link: "SATA 3 Gb/s".into(),
        link_max: "SATA 6 Gb/s".into(),
        kind: DriveKind::AtaHdd,
        media: "HDD".into(),
        rotation_rpm: Some(7200),
        size_bytes: 8_001_563_222_016,
        logical_sector: Some(512),
        physical_sector: Some(4096),
        standard: "ACS-3, SATA 3.1".into(),
        partition_style: "GPT".into(),
        partitions: vec![part(1, "Basic data", 1 << 20, 8_001_560_000_000, "E:")],
        smart_source: "ATA SMART".into(),
        self_test: "The last self-test completed without finding an error (or none has run).".into(),
        predicts_failure: Some(false),
        info: vec![("Form factor".into(), "3.5 inch".into()), ("Windows' own health verdict".into(), "Warning".into())],
        ..Default::default()
    };
    let (data, thr) = ata_block(&[
        (1, 0x0b, 100, 100, 16, 0),
        (3, 0x07, 151, 151, 24, 8_412),
        (4, 0x12, 100, 100, 0, 1_906),
        (5, 0x33, 98, 98, 5, 64),
        (7, 0x0b, 100, 100, 67, 0),
        (9, 0x12, 94, 94, 0, 43_120),
        (10, 0x13, 100, 100, 60, 0),
        (12, 0x32, 100, 100, 0, 1_904),
        (192, 0x32, 99, 99, 0, 1_231),
        (193, 0x12, 99, 99, 0, 1_247),
        (194, 0x02, 142, 142, 0, 0x0039_0012_002A),
        (196, 0x32, 98, 98, 0, 71),
        (197, 0x22, 100, 100, 0, 8),
        (198, 0x08, 100, 100, 0, 0),
        (199, 0x0a, 200, 200, 0, 0),
    ]);
    d.attributes = smart::parse_ata(&data, &thr, DriveKind::AtaHdd, &d.model);
    d.features = vec![
        feature(F_TRIM, Some(false), "Not supported", "Lets Windows tell an SSD which blocks are no longer in use, which keeps it fast and reduces wear. Hard disks do not need it."),
        feature(F_NCQ, Some(true), "Supported (up to 32 commands)", "Lets the drive reorder waiting requests to finish them sooner."),
        feature(F_SMART, Some(true), "On", "The drive's own record of its condition, which DiskForge reads to judge its health."),
        feature(F_CACHE, Some(true), "On", "Holds data briefly in fast memory before it is written. Faster; a power cut can lose the last few writes."),
        feature("Power management (APM)", Some(true), "On, level 128", "How eagerly the drive saves power (low levels park heads or spin down sooner). DiskForge only shows it and never changes it."),
        feature(F_BITLOCKER, Some(false), "Not encrypted", "Windows' own encryption of the volumes on this drive. Without the key, nobody can read them."),
    ];
    out.push(d);

    // 3: a USB enclosure that hides the drive's health data.
    let d = Drive {
        index: 3,
        model: "Tailspin Pocket SSD".into(),
        serial: "DF0DEMO00000000004".into(),
        firmware: "0204".into(),
        bus: "USB".into(),
        bus_detail: "USB Attached SCSI (UAS), the faster USB storage mode".into(),
        kind: DriveKind::Other,
        media: "SSD".into(),
        size_bytes: 500_107_862_016,
        logical_sector: Some(512),
        physical_sector: Some(512),
        removable: true,
        partition_style: "MBR".into(),
        partitions: vec![part(1, "NTFS / exFAT", 1 << 20, 500_100_000_000, "F:")],
        smart_source: "Windows (yes / no only)".into(),
        smart_note: real::USB_HIDES.into(),
        predicts_failure: Some(false),
        fallback_temperature: None,
        features: vec![
            feature(F_TRIM, Some(true), "Supported", "Lets Windows tell an SSD which blocks are no longer in use, which keeps it fast and reduces wear. Hard disks do not need it."),
            feature(F_CACHE, Some(false), "Off", "Holds data briefly in fast memory before it is written. Faster; a power cut can lose the last few writes."),
            feature(F_BITLOCKER, Some(false), "Not encrypted", "Windows' own encryption of the volumes on this drive. Without the key, nobody can read them."),
        ],
        ..Default::default()
    };
    out.push(d);
    out
}

pub fn volumes() -> Vec<Volume> {
    let v = |mount: &str, label: &str, fs: &str, total: u64, free: u64, kind: &str, bitlocker: Option<bool>, drive: u32| Volume {
        mount: mount.into(),
        label: label.into(),
        filesystem: fs.into(),
        total,
        free,
        kind: kind.into(),
        bitlocker,
        drive_index: Some(drive),
        dirty: Some(false),
    };
    vec![
        v("C:", "Windows", "NTFS", 1_998_900_000_000, 1_143_000_000_000, "Fixed", Some(true), 0),
        v("D:", "Games", "NTFS", 1_000_100_000_000, 212_000_000_000, "Fixed", Some(false), 1),
        v("E:", "Archive", "NTFS", 8_001_400_000_000, 2_870_000_000_000, "Fixed", Some(false), 2),
        // A Kurdish volume name ("Pictures"), drawn right to left.
        v("F:", "وێنەکان", "exFAT", 500_000_000_000, 318_000_000_000, "Removable", Some(false), 3),
    ]
}

/// Fixed "now" for the demo, so screenshots do not change.
pub const NOW: u64 = 1_796_000_000;

/// 90 days of invented history for a drive.
pub fn history(index: u32) -> Vec<Snapshot> {
    let days = 90u64;
    (0..days * 4)
        .map(|i| {
            let t = NOW - (days * 4 - i) * 6 * 3600;
            let f = i as f64 / (days * 4) as f64;
            // A slow drift plus some irregular day-to-day change.
            let x = i as f64;
            let wave = (noise(x / 2.5, index * 3 + 11) - 0.5) * 5.0 + (noise(x / 23.0, index * 3 + 12) - 0.5) * 6.0 + (x * 0.6).sin() * 0.8;
            let mut s = Snapshot { time: t, status: 1, ..Default::default() };
            match index {
                0 => {
                    s.temp = Some((40.0 + wave) as f32);
                    s.wear = Some(if f < 0.55 { 5 } else { 6 });
                    s.health = Some(100 - s.wear.unwrap_or(0));
                    s.written = Some(((27.0 + 4.2 * f) * 1e12) as u64);
                    s.read = Some(((44.0 + 6.0 * f) * 1e12) as u64);
                    s.poh = Some(9_870 - ((1.0 - f) * 820.0) as u64);
                    s.media = Some(0);
                    s.spare = Some(100);
                }
                1 => {
                    s.temp = Some((36.0 + wave * 0.8) as f32);
                    s.wear = Some((68.0 + 6.0 * f) as u8);
                    s.health = Some(100 - s.wear.unwrap_or(0));
                    s.written = Some(((139.0 + 6.4 * f) * 1e12) as u64);
                    s.crc = Some(if f < 0.7 { 0 } else if f < 0.85 { 21 } else { 57 });
                    s.realloc = Some(0);
                    s.poh = Some(26_410 - ((1.0 - f) * 900.0) as u64);
                    s.status = if f < 0.7 { 1 } else { 2 };
                }
                2 => {
                    s.temp = Some((40.0 + wave * 0.6) as f32);
                    let r = if f < 0.4 { 24.0 } else { 24.0 + (f - 0.4) / 0.6 * 40.0 };
                    s.realloc = Some(r as u64);
                    s.pending = Some(if f < 0.8 { 0 } else if f < 0.95 { 3 } else { 8 });
                    s.uncorrectable = Some(0);
                    s.poh = Some(43_120 - ((1.0 - f) * 2_100.0) as u64);
                    s.status = if f < 0.4 { 2 } else { 3 };
                    s.health = Some((88.0 - f * 40.0) as u8);
                }
                _ => {}
            }
            s
        })
        .collect()
}

pub fn scan() -> Scan {
    let mut drives = drives();
    for d in &mut drives {
        let h = history(d.index);
        let tbw = (d.index == 0).then_some(1200.0);
        d.assessment = crate::health::assess(d, &h, tbw, NOW);
    }
    Scan { drives, volumes: volumes(), time: NOW, elevated: true, trim_enabled: Some(true) }
}

pub fn events() -> Vec<Event> {
    let e = |ago_h: u64, drive: &str, severity: Health, title: &str, text: &str| Event {
        time: NOW - ago_h * 3600,
        drive_key: String::new(),
        drive: drive.into(),
        severity,
        title: title.into(),
        text: text.into(),
    };
    vec![
        e(26 * 24, "Disk 2 · Northwind Archive 8TB", Health::ReplaceSoon, "Health is now \"Replace soon\"", "It was \"Watch\" before. 40 more damaged sectors have been replaced with spare ones since last month."),
        e(13 * 24, "Disk 1 · Fabrikam Swift S3 1TB", Health::Watch, "Cable (CRC) errors went up", "Cable (CRC) errors: 0 → 21. Data arrived damaged between the drive and the computer: check the cable."),
        e(9 * 24, "Disk 2 · Northwind Archive 8TB", Health::ReplaceSoon, "Pending sectors went up", "Pending sectors: 0 → 3. More sectors could not be read reliably. Back up your files."),
        e(6 * 24, "Disk 1 · Fabrikam Swift S3 1TB", Health::Watch, "Cable (CRC) errors went up", "Cable (CRC) errors: 21 → 57. Data arrived damaged between the drive and the computer: check the cable."),
        e(3 * 24 + 5, "Disk 0 · Contoso Velocity 990 2TB", Health::Watch, "Running hot: 71 °C", "The drive reached 71 °C during a long copy; comfortable is up to about 55 °C."),
        e(30, "Disk 2 · Northwind Archive 8TB", Health::ReplaceSoon, "Pending sectors went up", "Pending sectors: 3 → 8. More sectors could not be read reliably. Back up your files."),
    ]
}

fn r(spec: TestSpec, op: Op, mb: f64, avg_us: f64) -> TestResult {
    let iops = mb * 1e6 / f64::from(spec.block);
    TestResult {
        spec: Some(spec),
        op: Some(op),
        bytes_per_s: mb * 1e6,
        iops,
        avg_us,
        p50_us: avg_us * 0.9,
        p99_us: avg_us * 2.6,
        p999_us: avg_us * 5.5,
        ios: (iops * 5.0) as u64,
        verdict: String::new(),
    }
}

pub fn bench_runs() -> Vec<BenchRun> {
    let scan = scan();
    let mut runs = Vec::new();
    let tests = bench::standard_tests(32, 1);
    let mk = |drive: &Drive, letter: &str, ago_days: u64, v: [(f64, f64); 8]| {
        let mut run = BenchRun {
            time: NOW - ago_days * 86_400,
            letter: letter.into(),
            drive: format!("{} · {}", drive.disk_name(), drive.model),
            size_mb: 1024,
            seconds: 5,
            ..Default::default()
        };
        for (i, op) in [Op::Read, Op::Write].iter().enumerate() {
            for (j, spec) in tests.iter().enumerate() {
                let (mb, lat) = v[i * 4 + j];
                run.results.push(r(spec.clone(), *op, mb, lat));
            }
        }
        bench::explain(&mut run, Some(drive));
        run
    };
    runs.push(mk(&scan.drives[2], "E:", 40, [(231.0, 34_000.0), (224.0, 4_600.0), (2.1, 62_000.0), (0.71, 5_700.0), (218.0, 36_000.0), (215.0, 4_850.0), (2.9, 44_000.0), (1.9, 2_100.0)]));
    runs.push(mk(&scan.drives[1], "D:", 12, [(551.0, 15_100.0), (498.0, 2_090.0), (371.0, 353.0), (38.2, 107.0), (512.0, 16_300.0), (471.0, 2_210.0), (309.0, 424.0), (96.5, 42.0)]));
    runs.push(mk(&scan.drives[0], "C:", 2, [(7_045.0, 1_190.0), (4_120.0, 254.0), (2_810.0, 46.0), (84.6, 48.0), (6_610.0, 1_270.0), (5_480.0, 191.0), (2_390.0, 55.0), (231.0, 17.0)]));
    runs
}

/// Smooth pseudo-random value in 0 ... 1 (value noise).
fn noise(x: f64, seed: u32) -> f64 {
    let h = |n: i64| -> f64 {
        let mut v = (n as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ u64::from(seed).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        v ^= v >> 31;
        v = v.wrapping_mul(0x94D0_49BB_1331_11EB);
        v ^= v >> 29;
        (v % 10_000) as f64 / 10_000.0
    };
    let i = x.floor();
    let f = x - i;
    let f = f * f * (3.0 - 2.0 * f);
    h(i as i64) * (1.0 - f) + h(i as i64 + 1) * f
}

/// Live activity for the demo, moving with `t` (seconds).
pub fn activity(t: f64) -> Vec<DiskSample> {
    (0..4u32)
        .map(|i| {
            let base = [900e6, 160e6, 95e6, 25e6][i as usize];
            // Bursts: mostly quiet, now and then busy.
            let burst = (noise(t / 9.0, i * 7 + 1) - 0.45).max(0.0) / 0.55;
            let jitter = noise(t / 1.5, i * 7 + 2);
            let busy = (burst.powf(1.6) * (0.5 + 0.5 * jitter)).clamp(0.0, 1.0);
            let read = base * (0.01 + busy);
            let wburst = (noise(t / 13.0, i * 7 + 3) - 0.6).max(0.0) / 0.4;
            let write = base * 0.6 * (0.005 + wburst.powf(1.4) * noise(t / 2.0, i * 7 + 4));
            DiskSample {
                index: i,
                read_bps: read,
                write_bps: write,
                read_iops: read / 65536.0,
                write_iops: write / 131072.0,
                active_pct: ((read + write) / base * 80.0).clamp(0.0, 100.0) as f32,
                queue_depth: (busy * 4.0) as f32,
                avg_ms: [0.08, 0.4, 8.5, 1.2][i as usize] * (0.7 + busy) as f32,
            }
        })
        .collect()
}

/// A finished surface scan of the demo hard disk (the first 200 GB).
pub fn surface() -> ScanResult {
    let n = 200_000u64 * 1_000_000 / BLOCK;
    let mut state = 0x1234_5678u32;
    let blocks: Vec<u16> = (0..n)
        .map(|i| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (state >> 24) as u16;
            match i {
                61_200..=61_210 => 420 + noise,
                120_000..=120_003 => 820,
                _ if noise > 250 && i % 211 == 0 => 60 + noise / 4,
                _ => 4 + noise % 6,
            }
        })
        .collect();
    let mut blocks = blocks;
    blocks[61_205] = UNREADABLE;
    blocks[61_206] = UNREADABLE;
    ScanResult {
        time: NOW - 3 * 3600,
        drive: "Disk 2 · Northwind Archive 8TB".into(),
        start: 0,
        length: n * BLOCK,
        seconds: n as f64 * BLOCK as f64 / 205e6,
        blocks,
        cancelled: false,
        error: String::new(),
        partitions: drives().into_iter().find(|d| d.index == 2).map(|d| d.partitions).unwrap_or_default(),
    }
}

#[allow(dead_code)]
fn _unused() -> u64 {
    GB
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_drives_cover_every_state() {
        let s = scan();
        let states: Vec<Health> = s.drives.iter().map(|d| d.assessment.status).collect();
        assert_eq!(states, vec![Health::Good, Health::Watch, Health::ReplaceSoon, Health::Unknown]);
        assert!(s.drives[1].assessment.reasons.iter().any(|r| r.text.contains("cable")));
        assert!(s.drives[2].assessment.reasons.iter().any(|r| r.text.contains("grew from")));
        assert!(s.drives[3].assessment.headline.contains("USB enclosure"));
        assert!(s.drives[0].assessment.life_text.contains("1200 TB"));
        for d in &s.drives {
            assert!(d.serial.starts_with("DF0DEMO"), "only invented serials");
            assert_eq!(s.volumes_of(d.index).len(), 1);
        }
    }

    #[test]
    fn demo_extras() {
        assert_eq!(history(0).len(), 360);
        assert!(history(2).last().unwrap().realloc.unwrap() > history(2)[0].realloc.unwrap());
        assert_eq!(bench_runs().len(), 3);
        assert!(bench_runs().iter().all(|r| r.results.len() == 8 && !r.summary.is_empty()));
        assert_eq!(activity(3.0).len(), 4);
        let surface = surface();
        assert!(surface.count(crate::surface::Speed::Unreadable) == 2);
        assert!(!events().is_empty());
    }
}
