//! Fuzz-style tests: every decoder that reads bytes handed back by a drive or
//! by Windows gets random and half-valid input and must not panic. The
//! generator is seeded, so a failure is repeatable.

use crate::collect::activity::{parse_perf, rates};
use crate::collect::drives::{
    normalize_serial, parse_alignment, parse_device_descriptor, parse_layout, parse_temperature,
    parse_write_cache,
};
use crate::collect::identify::{ata_string, parse_ata_identify, parse_nvme_identify};
use crate::model::{Drive, DriveKind, Scan};
use crate::smart::{ata_self_test, nvme_self_test, parse_ata, parse_nvme, BLOCK};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }

    /// Random bytes, with a bias towards the values decoders treat specially.
    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len)
            .map(|_| match self.below(8) {
                0 => 0,
                1 => 0xFF,
                2 => 0x80,
                _ => self.next() as u8,
            })
            .collect()
    }

    /// A length near the sizes the decoders look for.
    fn len(&mut self) -> usize {
        const SIZES: [usize; 10] = [0, 1, 4, 12, 36, 48, 511, 512, 564, 1024];
        match self.below(3) {
            0 => SIZES[self.below(SIZES.len() as u64) as usize],
            1 => SIZES[self.below(SIZES.len() as u64) as usize] + self.below(200) as usize,
            _ => self.below(4097) as usize,
        }
    }
}

const ROUNDS: usize = 2_000;

#[test]
fn smart_decoders_survive_random_bytes() {
    let mut r = Rng(0x5EED_0001);
    let kinds = [DriveKind::Nvme, DriveKind::AtaSsd, DriveKind::AtaHdd, DriveKind::Other];
    let models = ["", "ST4000DM004", "Samsung SSD 870", "KINGSTON SA400", "INTEL SSDSC", "Fabrikam"];
    for _ in 0..ROUNDS {
        let n = r.len();
        let data = r.bytes(n);
        let tlen = if r.below(2) == 0 { BLOCK } else { r.len() };
        let thresholds = r.bytes(tlen);
        let kind = kinds[r.below(4) as usize];
        let model = models[r.below(models.len() as u64) as usize];
        let _ = parse_ata(&data, &thresholds, kind, model);
        let limits = match r.below(3) {
            0 => None,
            1 => Some((r.below(200) as f32 - 50.0, r.below(200) as f32 - 50.0)),
            _ => Some((f32::NAN, f32::INFINITY)),
        };
        let _ = parse_nvme(&data, limits);
        let _ = ata_self_test(&data);
        let _ = nvme_self_test(&data);
    }
}

#[test]
fn smart_decoders_survive_half_valid_blocks() {
    // Real-looking blocks with random fields: every attribute id, every
    // flag, raw values at the extremes.
    let mut r = Rng(0x5EED_0002);
    for _ in 0..ROUNDS {
        let mut data = r.bytes(BLOCK);
        let mut thresholds = r.bytes(BLOCK);
        for slot in 0..30 {
            let at = 2 + slot * 12;
            // Distinct ids, so that the block is believed and decoded.
            data[at] = ((slot as u64 * 9 + r.below(9)) % 256) as u8;
            thresholds[at] = data[at];
        }
        for kind in [DriveKind::AtaSsd, DriveKind::AtaHdd] {
            let attrs = parse_ata(&data, &thresholds, kind, "ST1000");
            for a in &attrs {
                assert!(!a.name.is_empty() && !a.display.is_empty(), "{a:?}");
            }
            // The assessment and the reports must cope with whatever came out.
            let d = Drive { kind, media: if kind == DriveKind::AtaHdd { "HDD" } else { "SSD" }.into(), attributes: attrs, ..Default::default() };
            let _ = crate::health::assess(&d, &[], Some(600.0), 1_800_000_000);
        }
        let mut log = r.bytes(BLOCK);
        log[3] = r.below(101) as u8;
        log[4] = r.below(101) as u8;
        let attrs = parse_nvme(&log, Some((70.0, 80.0)));
        let mut d = Drive { kind: DriveKind::Nvme, media: "SSD".into(), attributes: attrs, ..Default::default() };
        d.assessment = crate::health::assess(&d, &[], None, 1_800_000_000);
        let scan = Scan { drives: vec![d], ..Default::default() };
        for f in [crate::report::Format::Html, crate::report::Format::Text, crate::report::Format::Json] {
            let _ = crate::report::render(&scan, f, true, 0, false);
        }
    }
}

#[test]
fn nvme_counters_are_128_bit_little_endian() {
    // Data units of 512,000 bytes; the 128-bit counter saturates instead of
    // wrapping, and the high half of a counter is not ignored.
    let mut log = crate::smart::tests::nvme_log(0, 273 + 30, 100, 10, 0);
    crate::smart::tests::put128(&mut log, 48, 1);
    let w = parse_nvme(&log, None).into_iter().find(|a| a.name == crate::smart::NVME_DATA_WRITTEN).unwrap();
    assert_eq!(w.raw, 512_000);
    crate::smart::tests::put128(&mut log, 48, 1u128 << 64);
    let w = parse_nvme(&log, None).into_iter().find(|a| a.name == crate::smart::NVME_DATA_WRITTEN).unwrap();
    assert_eq!(w.raw, u64::MAX, "a value beyond 64 bits saturates");
    crate::smart::tests::put128(&mut log, 128, (1u128 << 64) + 5);
    let h = parse_nvme(&log, None).into_iter().find(|a| a.name == crate::smart::NVME_POWER_ON_HOURS).unwrap();
    assert_eq!(h.raw, u64::MAX);
    // Kelvin: 0 is "not reported", 273 is 0 °C.
    let t = |k: u16| parse_nvme(&crate::smart::tests::nvme_log(0, k, 100, 10, 0), None)
        .into_iter()
        .find(|a| a.name == crate::smart::NVME_TEMPERATURE)
        .unwrap();
    assert_eq!(t(0).display, "no reading");
    assert_eq!(t(273).display, "0 °C");
    assert_eq!(t(273 + 45).display, "45 °C");
}

#[test]
fn identify_decoders_survive_random_bytes() {
    let mut r = Rng(0x5EED_0003);
    for _ in 0..ROUNDS {
        let n = r.len();
        let data = r.bytes(n);
        let _ = parse_ata_identify(&data);
        let _ = parse_nvme_identify(&data);
        let first = r.below(300) as usize;
        let _ = ata_string(&data, first, first + r.below(40) as usize);
        // A valid checksum, so that the rest of the block is decoded.
        if n == 512 {
            let mut block = data.clone();
            block[510] = 0xA5;
            let sum = block[..511].iter().fold(0u8, |s, &b| s.wrapping_add(b));
            block[511] = 0u8.wrapping_sub(sum);
            if let Some(id) = parse_ata_identify(&block) {
                assert!(id.sata_gen_now <= 3 && id.sata_gen_max <= 3);
                assert!(id.queue_depth >= 1 && id.queue_depth <= 32);
            }
        }
        if n >= 1024 {
            if let Some(id) = parse_nvme_identify(&data) {
                for t in [id.warn_temp, id.crit_temp].into_iter().flatten() {
                    assert!((-60.0..=150.0).contains(&t), "{t}");
                }
            }
        }
    }
}

#[test]
fn windows_descriptor_decoders_survive_random_bytes() {
    let mut r = Rng(0x5EED_0004);
    for _ in 0..ROUNDS {
        let n = r.len();
        let mut data = r.bytes(n);
        let _ = parse_device_descriptor(&data);
        let _ = parse_layout(&data);
        let _ = parse_temperature(&data);
        let _ = parse_write_cache(&data);
        let _ = parse_alignment(&data);
        let _ = parse_perf(&data);
        // Offsets and counts pointing at the very end, or past it.
        if n >= 48 {
            let end = (n as u32).wrapping_sub(r.below(3) as u32);
            for field in [12usize, 16, 20, 24] {
                data[field..field + 4].copy_from_slice(&end.to_le_bytes());
            }
            data[4..8].copy_from_slice(&(r.next() as u32).to_le_bytes());
            data[12..14].copy_from_slice(&(r.next() as u16).to_le_bytes());
            let _ = parse_device_descriptor(&data);
            let (_, parts) = parse_layout(&data);
            assert!(parts.len() <= 256);
            let _ = parse_temperature(&data);
        }
        let text: String = data.iter().take(64).map(|&b| b as char).collect();
        let _ = normalize_serial(&text);
    }
}

#[test]
fn activity_rates_survive_random_counters() {
    let mut r = Rng(0x5EED_0005);
    for _ in 0..ROUNDS {
        let a = parse_perf(&r.bytes(72));
        let b = parse_perf(&r.bytes(72));
        if let (Some(a), Some(b)) = (a, b) {
            let s = rates(0, &a, &b);
            assert!(s.read_bps >= 0.0 && s.write_bps >= 0.0);
            assert!((0.0..=100.0).contains(&s.active_pct));
            assert!(s.avg_ms >= 0.0);
        }
    }
}
