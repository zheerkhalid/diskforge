//! Decoding of the identify data drives report about themselves: ATA
//! IDENTIFY DEVICE (512 bytes) and NVMe Identify Controller (4096 bytes).
//! Pure functions, tested with invented data.

/// What an ATA drive says about itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AtaIdentity {
    pub model: String,
    pub serial: String,
    pub firmware: String,
    /// Fastest SATA generation supported (1, 2, 3) and the one in use now.
    pub sata_gen_max: u8,
    pub sata_gen_now: u8,
    pub ncq: bool,
    pub queue_depth: u16,
    pub trim: bool,
    pub smart_supported: bool,
    pub smart_enabled: bool,
    pub write_cache_supported: bool,
    pub write_cache_enabled: bool,
    pub security_supported: bool,
    pub security_enabled: bool,
    pub security_locked: bool,
    pub security_frozen: bool,
    pub apm: Option<u8>,
    pub aam: Option<u8>,
    pub apm_supported: bool,
    pub aam_supported: bool,
    /// `Some(0)` for a drive that does not spin (an SSD).
    pub rpm: Option<u32>,
    pub logical_sector: u32,
    pub physical_sector: u32,
    pub ata_version: String,
    pub sata_version: String,
    pub tcg: bool,
    pub sectors: u64,
    pub form_factor: String,
}

fn word(data: &[u8], w: usize) -> u16 {
    data.get(w * 2..w * 2 + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .unwrap_or(0)
}

/// A word is meaningful when it is neither 0 nor 0xFFFF.
fn valid(w: u16) -> bool {
    w != 0 && w != 0xFFFF
}

/// ATA strings store two characters per word, high byte first.
pub fn ata_string(data: &[u8], first: usize, last: usize) -> String {
    let mut out = String::new();
    for w in first..=last {
        let v = word(data, w);
        for b in [(v >> 8) as u8, (v & 0xFF) as u8] {
            if (0x20..0x7F).contains(&b) {
                out.push(b as char);
            }
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn parse_ata_identify(data: &[u8]) -> Option<AtaIdentity> {
    if data.len() != 512 || data.iter().all(|&b| b == 0) || data.iter().all(|&b| b == 0xFF) {
        return None;
    }
    // Word 255: when its low byte is the signature A5h, all bytes add up to 0.
    let w255 = word(data, 255);
    if w255 & 0xFF == 0xA5 {
        let sum = data.iter().fold(0u8, |s, &b| s.wrapping_add(b));
        if sum != 0 {
            return None;
        }
    }
    let model = ata_string(data, 27, 46);
    if model.is_empty() {
        return None;
    }
    let mut id = AtaIdentity {
        model,
        serial: ata_string(data, 10, 19),
        firmware: ata_string(data, 23, 26),
        ..Default::default()
    };
    let w76 = word(data, 76);
    if valid(w76) {
        id.sata_gen_max = if w76 & 0x08 != 0 {
            3
        } else if w76 & 0x04 != 0 {
            2
        } else if w76 & 0x02 != 0 {
            1
        } else {
            0
        };
        id.ncq = w76 & 0x100 != 0;
        let w77 = word(data, 77);
        if valid(w77) {
            id.sata_gen_now = ((w77 >> 1) & 0x7) as u8;
            if id.sata_gen_now > 3 {
                id.sata_gen_now = 0;
            }
        }
    }
    id.queue_depth = (word(data, 75) & 0x1F) + 1;
    let (w82, w83, w85, w86) = (word(data, 82), word(data, 83), word(data, 85), word(data, 86));
    if valid(w82) {
        id.smart_supported = w82 & 0x01 != 0;
        id.security_supported = w82 & 0x02 != 0;
        id.write_cache_supported = w82 & 0x20 != 0;
    }
    if valid(w85) {
        id.smart_enabled = w85 & 0x01 != 0;
        id.security_enabled = w85 & 0x02 != 0;
        id.write_cache_enabled = w85 & 0x20 != 0;
    }
    if valid(w83) && w83 & 0xC000 == 0x4000 {
        id.apm_supported = w83 & 0x08 != 0;
        id.aam_supported = w83 & 0x200 != 0;
        if id.apm_supported && valid(w86) && w86 & 0x08 != 0 {
            id.apm = Some((word(data, 91) & 0xFF) as u8);
        }
        if id.aam_supported && valid(w86) && w86 & 0x200 != 0 {
            id.aam = Some((word(data, 94) & 0xFF) as u8);
        }
    }
    let w128 = word(data, 128);
    if valid(w128) && w128 & 1 != 0 {
        id.security_supported = true;
        id.security_enabled = w128 & 0x02 != 0;
        id.security_locked = w128 & 0x04 != 0;
        id.security_frozen = w128 & 0x08 != 0;
    }
    id.trim = word(data, 169) & 1 != 0;
    let w217 = word(data, 217);
    id.rpm = match w217 {
        1 => Some(0),
        0x0401..=0xFFFE => Some(u32::from(w217)),
        _ => None,
    };
    let lba48 = u64::from(word(data, 100))
        | u64::from(word(data, 101)) << 16
        | u64::from(word(data, 102)) << 32
        | u64::from(word(data, 103)) << 48;
    let lba28 = u64::from(word(data, 60)) | u64::from(word(data, 61)) << 16;
    id.sectors = if lba48 > 0 { lba48 } else { lba28 };

    id.logical_sector = 512;
    let w106 = word(data, 106);
    if w106 & 0xC000 == 0x4000 {
        if w106 & 0x1000 != 0 {
            let words = u32::from(word(data, 117)) | u32::from(word(data, 118)) << 16;
            if (256..=32768).contains(&words) {
                id.logical_sector = words * 2;
            }
        }
        let ratio = 1u32 << (w106 & 0x0F).min(6);
        id.physical_sector = if w106 & 0x2000 != 0 {
            id.logical_sector * ratio
        } else {
            id.logical_sector
        };
    } else {
        id.physical_sector = id.logical_sector;
    }

    let w80 = word(data, 80);
    if valid(w80) {
        id.ata_version = match 15 - w80.leading_zeros() as i32 {
            12 => "ACS-5",
            11 => "ACS-4",
            10 => "ACS-3",
            9 => "ACS-2",
            8 => "ATA8-ACS",
            7 => "ATA/ATAPI-7",
            6 => "ATA/ATAPI-6",
            5 => "ATA/ATAPI-5",
            4 => "ATA/ATAPI-4",
            _ => "",
        }
        .to_string();
    }
    let w222 = word(data, 222);
    if valid(w222) && w222 >> 12 == 1 {
        let top = 15 - (w222 & 0x0FFF).leading_zeros() as i32;
        id.sata_version = match top {
            10 => "SATA 3.5",
            9 => "SATA 3.4",
            8 => "SATA 3.3",
            7 => "SATA 3.2",
            6 => "SATA 3.1",
            5 => "SATA 3.0",
            4 => "SATA 2.6",
            3 => "SATA 2.5",
            2 => "SATA II",
            1 => "SATA 1.0a",
            _ => "",
        }
        .to_string();
    }
    let w48 = word(data, 48);
    id.tcg = w48 & 0xC000 == 0x4000 && w48 & 1 != 0;
    id.form_factor = match word(data, 168) & 0x0F {
        1 => "5.25 inch",
        2 => "3.5 inch",
        3 => "2.5 inch",
        4 => "1.8 inch",
        5 => "smaller than 1.8 inch",
        6 => "mSATA",
        7 => "M.2",
        8 => "MicroSSD",
        9 => "CFast",
        _ => "",
    }
    .to_string();
    Some(id)
}

pub fn sata_speed(generation: u8) -> &'static str {
    match generation {
        1 => "SATA 1.5 Gb/s",
        2 => "SATA 3 Gb/s",
        3 => "SATA 6 Gb/s",
        _ => "",
    }
}

/// What an NVMe controller says about itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NvmeIdentity {
    pub vendor_id: u16,
    pub model: String,
    pub serial: String,
    pub firmware: String,
    /// "NVMe 1.4".
    pub version: String,
    pub security_commands: bool,
    pub self_test: bool,
    pub firmware_slots: u8,
    /// Warning and critical composite temperature, °C.
    pub warn_temp: Option<f32>,
    pub crit_temp: Option<f32>,
    /// Host memory buffer the drive would like, in bytes (DRAM-less drives).
    pub host_memory_buffer: u64,
    pub capacity: u128,
    pub trim: bool,
    pub volatile_write_cache: bool,
    pub autonomous_power: bool,
    pub power_states: u8,
    pub sanitize: bool,
}

fn ascii(data: &[u8], range: std::ops::Range<usize>) -> String {
    data.get(range)
        .unwrap_or(&[])
        .iter()
        .filter(|b| (0x20..0x7F).contains(*b))
        .map(|&b| b as char)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn parse_nvme_identify(data: &[u8]) -> Option<NvmeIdentity> {
    if data.len() < 1024 || data.iter().take(1024).all(|&b| b == 0) {
        return None;
    }
    let u16_at = |o: usize| u16::from_le_bytes([data[o], data[o + 1]]);
    let u32_at = |o: usize| u32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]);
    let model = ascii(data, 24..64);
    if model.is_empty() {
        return None;
    }
    let ver = u32_at(80);
    let version = if ver == 0 {
        String::new()
    } else {
        let (major, minor) = (ver >> 16, (ver >> 8) & 0xFF);
        format!("NVMe {major}.{minor}")
    };
    let temp = |k: u16| crate::smart::kelvin_to_celsius(k).map(|c| c as f32);
    let mut cap = [0u8; 16];
    cap.copy_from_slice(&data[280..296]);
    let oacs = u16_at(256);
    Some(NvmeIdentity {
        vendor_id: u16_at(0),
        model,
        serial: ascii(data, 4..24),
        firmware: ascii(data, 64..72),
        version,
        security_commands: oacs & 0x01 != 0,
        self_test: oacs & 0x10 != 0,
        firmware_slots: (data[260] >> 1) & 0x07,
        warn_temp: temp(u16_at(266)),
        crit_temp: temp(u16_at(268)),
        host_memory_buffer: u64::from(u32_at(272)) * 4096,
        capacity: u128::from_le_bytes(cap),
        trim: data.len() > 521 && u16_at(520) & 0x04 != 0,
        volatile_write_cache: data.len() > 525 && data[525] & 0x01 != 0,
        autonomous_power: data[265] & 0x01 != 0,
        power_states: data[263].saturating_add(1),
        sanitize: u32_at(328) & 0x07 != 0,
    })
}

/// "PCIe 4.0 x4" from the PCI link properties (speed code 1 = 2.5 GT/s ...).
pub fn pcie_text(speed: u32, width: u32) -> String {
    let generation = match speed {
        1 => "1.0",
        2 => "2.0",
        3 => "3.0",
        4 => "4.0",
        5 => "5.0",
        6 => "6.0",
        _ => return String::new(),
    };
    if (1..=32).contains(&width) {
        format!("PCIe {generation} x{width}")
    } else {
        format!("PCIe {generation}")
    }
}

/// Well-known NVMe vendor ids, for the information table.
pub fn pci_vendor(id: u16) -> &'static str {
    match id {
        0x144D => "Samsung",
        0x15B7 => "Western Digital / SanDisk",
        0x1C5C => "SK hynix",
        0x8086 => "Intel",
        0x1344 => "Micron / Crucial",
        0x1987 => "Phison",
        0x126F => "Silicon Motion",
        0x1E0F => "Kioxia",
        0x1179 => "Toshiba",
        0x2646 => "Kingston",
        0x1CC1 => "ADATA",
        0x1D79 => "Transcend",
        0x1E4B => "Maxio",
        0x1BB1 => "Seagate",
        0x10EC => "Realtek",
        0x1B4B => "Marvell",
        0x1D97 => "Shenzhen Longsys / Lexar",
        0x1F40 => "Netac",
        0x1E49 => "YMTC",
        _ => "",
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn put_string(data: &mut [u8], first: usize, text: &str, words: usize) {
        let mut bytes: Vec<u8> = text.bytes().collect();
        bytes.resize(words * 2, b' ');
        for i in 0..words {
            data[(first + i) * 2] = bytes[i * 2 + 1];
            data[(first + i) * 2 + 1] = bytes[i * 2];
        }
    }

    fn set(data: &mut [u8], w: usize, v: u16) {
        data[w * 2..w * 2 + 2].copy_from_slice(&v.to_le_bytes());
    }

    pub(crate) fn ata_identify_block(model: &str, ssd: bool) -> Vec<u8> {
        let mut d = vec![0u8; 512];
        put_string(&mut d, 10, "TESTSERIAL01", 10);
        put_string(&mut d, 23, "FW01", 4);
        put_string(&mut d, 27, model, 20);
        set(&mut d, 75, 31);
        set(&mut d, 76, 0x010E); // Gen1-3, NCQ
        set(&mut d, 77, 0x0004); // running at Gen2
        set(&mut d, 80, 0x07F0); // up to ACS-3
        set(&mut d, 82, 0x7469); // SMART, security, write cache
        set(&mut d, 83, 0x7408); // APM supported
        set(&mut d, 85, 0x7429); // SMART, write cache enabled
        set(&mut d, 86, 0x7408); // APM enabled
        set(&mut d, 91, 0x80FE);
        set(&mut d, 100, 0x6DB0);
        set(&mut d, 101, 0x7470);
        set(&mut d, 106, 0x6003); // 8 logical per physical
        set(&mut d, 128, 0x0021); // supported, frozen? no: bit0 + bit5
        set(&mut d, 169, if ssd { 1 } else { 0 });
        set(&mut d, 217, if ssd { 1 } else { 7200 });
        set(&mut d, 222, 0x107F); // SATA up to 3.1
        set(&mut d, 168, if ssd { 3 } else { 2 });
        set(&mut d, 48, 0x4001);
        // Signature and checksum.
        d[510] = 0xA5;
        let sum = d.iter().fold(0u8, |s, &b| s.wrapping_add(b));
        d[511] = 0u8.wrapping_sub(sum);
        d
    }

    #[test]
    fn ata_identify() {
        let d = ata_identify_block("Contoso CS900 480GB", true);
        let id = parse_ata_identify(&d).expect("parses");
        assert_eq!(id.model, "Contoso CS900 480GB");
        assert_eq!(id.serial, "TESTSERIAL01");
        assert_eq!(id.firmware, "FW01");
        assert_eq!((id.sata_gen_max, id.sata_gen_now), (3, 2));
        assert_eq!(sata_speed(id.sata_gen_now), "SATA 3 Gb/s");
        assert!(id.ncq && id.trim && id.smart_enabled && id.write_cache_enabled);
        assert_eq!(id.queue_depth, 32);
        assert_eq!(id.rpm, Some(0));
        assert_eq!((id.logical_sector, id.physical_sector), (512, 4096));
        assert_eq!(id.ata_version, "ACS-3");
        assert_eq!(id.sata_version, "SATA 3.1");
        assert_eq!(id.apm, Some(0xFE));
        assert_eq!(id.aam, None);
        assert!(id.tcg);
        assert!(id.security_supported && !id.security_enabled);
        assert_eq!(id.form_factor, "2.5 inch");
        assert_eq!(id.sectors, 0x7470_6DB0);

        let hdd = parse_ata_identify(&ata_identify_block("Fabrikam 4TB", false)).unwrap();
        assert_eq!(hdd.rpm, Some(7200));
        assert!(!hdd.trim);

        // A broken checksum, nothing, or garbage is refused.
        let mut bad = d.clone();
        bad[100] ^= 0x55;
        assert!(parse_ata_identify(&bad).is_none());
        assert!(parse_ata_identify(&[0u8; 512]).is_none());
        assert!(parse_ata_identify(&[0xFFu8; 512]).is_none());
        assert!(parse_ata_identify(&[1u8; 100]).is_none());
    }

    pub(crate) fn nvme_identify_block() -> Vec<u8> {
        let mut d = vec![0u8; 4096];
        d[0..2].copy_from_slice(&0x144Du16.to_le_bytes());
        d[4..24].copy_from_slice(b"S0000000000000000001");
        let mut model = b"Contoso NV2 1TB".to_vec();
        model.resize(40, b' ');
        d[24..64].copy_from_slice(&model);
        d[64..72].copy_from_slice(b"3B2QGXA7");
        d[80..84].copy_from_slice(&0x0001_0400u32.to_le_bytes());
        d[256..258].copy_from_slice(&0x0017u16.to_le_bytes());
        d[260] = 0x06;
        d[263] = 4;
        d[265] = 1;
        d[266..268].copy_from_slice(&(273u16 + 82).to_le_bytes());
        d[268..270].copy_from_slice(&(273u16 + 85).to_le_bytes());
        d[272..276].copy_from_slice(&16384u32.to_le_bytes());
        d[280..296].copy_from_slice(&1_000_204_886_016u128.to_le_bytes());
        d[520..522].copy_from_slice(&0x005Fu16.to_le_bytes());
        d[525] = 1;
        d
    }

    #[test]
    fn nvme_identify() {
        let id = parse_nvme_identify(&nvme_identify_block()).expect("parses");
        assert_eq!(id.model, "Contoso NV2 1TB");
        assert_eq!(id.firmware, "3B2QGXA7");
        assert_eq!(id.version, "NVMe 1.4");
        assert_eq!(pci_vendor(id.vendor_id), "Samsung");
        assert!(id.security_commands && id.self_test && id.trim && id.volatile_write_cache);
        assert_eq!(id.firmware_slots, 3);
        assert_eq!(id.warn_temp, Some(82.0));
        assert_eq!(id.crit_temp, Some(85.0));
        assert_eq!(id.host_memory_buffer, 64 << 20);
        assert_eq!(id.capacity, 1_000_204_886_016);
        assert_eq!(id.power_states, 5);
        assert!(parse_nvme_identify(&[0u8; 4096]).is_none());
        assert!(parse_nvme_identify(&[0u8; 10]).is_none());
        let _ = parse_nvme_identify(&[0xFFu8; 4096]);
    }

    #[test]
    fn pcie_links() {
        assert_eq!(pcie_text(4, 4), "PCIe 4.0 x4");
        assert_eq!(pcie_text(3, 2), "PCIe 3.0 x2");
        assert_eq!(pcie_text(3, 0), "PCIe 3.0");
        assert_eq!(pcie_text(0, 4), "");
        assert_eq!(pcie_text(99, 4), "");
    }
}
