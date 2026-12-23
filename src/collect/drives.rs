//! Physical drives: identity, connection, features, partitions, volumes and
//! health data.
//!
//! Everything here is a read-only query. No command that writes, trims,
//! erases, tests or changes a drive setting is ever sent.

use super::device::*;
use super::identify::{self, AtaIdentity, NvmeIdentity};
use super::passthrough::{self, AtaRead};
use crate::model::{Drive, DriveKind, Feature, Health, Partition, Scan, Volume};
use crate::smart;
use crate::util::{fmt_bytes, from_wide, wide};
use windows::core::{GUID, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_DevNode_PropertyW, CM_Get_Parent, SetupDiDestroyDeviceInfoList,
    SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
    CR_SUCCESS, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA,
};
use windows::Win32::Devices::Properties::{DEVPROPKEY, DEVPROPTYPE};
use windows::Win32::Foundation::HWND;
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDriveStringsW, GetVolumeInformationW,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Diagnostics::Debug::{
    SetThreadErrorMode, SEM_FAILCRITICALERRORS, THREAD_ERROR_MODE,
};
use windows::Win32::UI::Shell::PropertiesSystem::{PSGetPropertyKeyFromName, PROPERTYKEY};
use windows::Win32::UI::Shell::{IShellItem2, SHCreateItemFromParsingName};

/// Highest `PhysicalDriveN` index that is probed.
pub const MAX_DRIVE_INDEX: u32 = 63;

/// Why the health data is missing, in plain words.
pub const NEEDS_ADMIN: &str =
    "reading it needs administrator rights (use \"Restart as administrator\")";
pub const USB_HIDES: &str =
    "the USB enclosure or adapter this drive sits in does not pass the drive's health data through";
pub const NO_PASS_THROUGH: &str = "this kind of connection does not pass health data through";
pub const ASLEEP: &str =
    "the hard disk had spun down, and a background check does not wake it (press F5 to read it now)";

// ----------------------------------------------------------------------------------
// Pure decoding
// ----------------------------------------------------------------------------------

/// What `StorageDeviceProperty` says about a drive.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeviceDescriptor {
    pub model: String,
    pub firmware: String,
    pub serial: String,
    pub bus: u32,
    pub removable: bool,
    pub command_queueing: bool,
}

fn descriptor_string(buf: &[u8], offset: u32) -> String {
    let offset = offset as usize;
    if offset == 0 || offset >= buf.len() {
        return String::new();
    }
    let rest = &buf[offset..];
    let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
    rest[..end.min(256)]
        .iter()
        .filter(|b| (0x20..0x7F).contains(*b))
        .map(|&b| b as char)
        .collect::<String>()
        .trim()
        .to_string()
}

pub fn parse_device_descriptor(buf: &[u8]) -> Option<DeviceDescriptor> {
    if buf.len() < 36 {
        return None;
    }
    let vendor = descriptor_string(buf, le_u32(buf, 12)?);
    let product = descriptor_string(buf, le_u32(buf, 16)?);
    let model = if vendor.is_empty() || product.starts_with(&vendor) {
        product
    } else if product.is_empty() {
        vendor
    } else {
        format!("{vendor} {product}")
    };
    Some(DeviceDescriptor {
        model: model.split_whitespace().collect::<Vec<_>>().join(" "),
        firmware: descriptor_string(buf, le_u32(buf, 20)?),
        serial: normalize_serial(&descriptor_string(buf, le_u32(buf, 24)?)),
        bus: le_u32(buf, 28)?,
        removable: buf[10] != 0,
        command_queueing: buf[11] != 0,
    })
}

/// Tidies a serial number. Some drivers hand out the ATA serial as text in
/// hexadecimal with every pair of characters swapped: that form is decoded.
pub fn normalize_serial(raw: &str) -> String {
    let t = raw.trim().trim_end_matches('.').trim();
    if t.len() >= 16 && t.len().is_multiple_of(2) && t.bytes().all(|b| b.is_ascii_hexdigit()) {
        let bytes: Vec<u8> = (0..t.len() / 2)
            .filter_map(|i| u8::from_str_radix(&t[i * 2..i * 2 + 2], 16).ok())
            .collect();
        if bytes.len() == t.len() / 2 && bytes.iter().all(|b| (0x20..0x7F).contains(b)) {
            let mut swapped = bytes.clone();
            for pair in swapped.as_chunks_mut::<2>().0 {
                pair.swap(0, 1);
            }
            let text: String = swapped.iter().map(|&b| b as char).collect();
            let text = text.trim();
            if !text.is_empty() {
                return text.to_string();
            }
        }
    }
    t.to_string()
}

pub fn bus_name(bus: u32) -> &'static str {
    match bus {
        1 => "SCSI",
        2 => "ATAPI",
        3 => "ATA",
        4 => "FireWire",
        6 => "Fibre Channel",
        7 => "USB",
        8 => "RAID",
        9 => "iSCSI",
        10 => "SAS",
        11 => "SATA",
        12 => "SD",
        13 => "MMC",
        14 | 15 => "Virtual",
        16 => "Storage Spaces",
        17 => "NVMe",
        18 => "Storage-class memory",
        19 => "UFS",
        _ => "",
    }
}

fn guid_text(b: &[u8]) -> String {
    if b.len() < 16 {
        return String::new();
    }
    format!(
        "{:02X}{:02X}{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9], b[10], b[11], b[12], b[13],
        b[14], b[15]
    )
}

fn gpt_type_name(guid: &str) -> &'static str {
    match guid {
        "C12A7328-F81F-11D2-BA4B-00A0C93EC93B" => "EFI system",
        "E3C9E316-0B5C-4DB8-817D-F92DF00215AE" => "Microsoft reserved",
        "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7" => "Basic data",
        "DE94BBA4-06D1-4D40-A16A-BFD50179D6AC" => "Recovery",
        "5808C8AA-7E8F-42E0-85D2-E1E90434CFB3" => "Dynamic disk metadata",
        "AF9B60A0-1431-4F62-BC68-3311714A69AD" => "Dynamic disk data",
        "E75CAF8F-F680-4CEE-AFA3-B001E56EFC2D" => "Storage Spaces",
        "0FC63DAF-8483-4772-8E79-3D69D8477DE4" => "Linux file system",
        "0657FD6D-A4AB-43C4-84E5-0933C84B4F4F" => "Linux swap",
        "E6D6D379-F507-44C2-A23C-238F2A3DF928" => "Linux LVM",
        "A19D880F-05FC-4D3B-A006-743F0F84911E" => "Linux RAID",
        "21686148-6449-6E6F-744E-656564454649" => "BIOS boot",
        "48465300-0000-11AA-AA11-00306543ECAC" => "Apple HFS+",
        "7C3457EF-0000-11AA-AA11-00306543ECAC" => "Apple APFS",
        _ => "Other",
    }
}

fn mbr_type_name(kind: u8) -> &'static str {
    match kind {
        0x01 => "FAT12",
        0x04 | 0x06 | 0x0E => "FAT16",
        0x05 | 0x0F => "Extended",
        0x07 => "NTFS / exFAT",
        0x0B | 0x0C => "FAT32",
        0x12 | 0x27 => "Recovery",
        0x42 => "Dynamic disk",
        0x82 => "Linux swap",
        0x83 => "Linux file system",
        0x8E => "Linux LVM",
        0xEE => "GPT protective",
        0xEF => "EFI system",
        _ => "Other",
    }
}

/// Decodes a `DRIVE_LAYOUT_INFORMATION_EX` buffer into the partition style
/// and the partitions in use.
pub fn parse_layout(buf: &[u8]) -> (String, Vec<Partition>) {
    const HEADER: usize = 48;
    const ENTRY: usize = 144;
    let (Some(style), Some(count)) = (le_u32(buf, 0), le_u32(buf, 4)) else {
        return (String::new(), Vec::new());
    };
    let style_name = match style {
        0 => "MBR",
        1 => "GPT",
        2 => "RAW",
        _ => "",
    };
    let mut partitions = Vec::new();
    for i in 0..(count as usize).min(256) {
        let Some(entry) = buf.get(HEADER + i * ENTRY..HEADER + (i + 1) * ENTRY) else {
            break;
        };
        let (Some(offset), Some(size), Some(number)) =
            (le_size(entry, 8), le_size(entry, 16), le_u32(entry, 24))
        else {
            continue;
        };
        if size == 0 {
            continue;
        }
        let kind = match le_u32(entry, 0) {
            Some(0) => {
                if entry[32] == 0 {
                    continue;
                }
                mbr_type_name(entry[32])
            }
            Some(1) => gpt_type_name(&guid_text(&entry[32..48])),
            _ => "Other",
        };
        partitions.push(Partition {
            number,
            kind: kind.to_string(),
            offset,
            size,
            letter: String::new(),
        });
    }
    partitions.sort_by_key(|p| p.offset);
    (style_name.to_string(), partitions)
}

/// The first believable temperature (°C) in a
/// `STORAGE_TEMPERATURE_DATA_DESCRIPTOR`.
pub fn parse_temperature(buf: &[u8]) -> Option<f32> {
    let count = usize::from(le_u16(buf, 12)?);
    (0..count.min(16))
        .filter_map(|i| le_u16(buf, 24 + i * 16 + 2))
        .map(|raw| raw as i16)
        .find(|&t| (1..=125).contains(&t))
        .map(f32::from)
}

/// `STORAGE_WRITE_CACHE_PROPERTY`: (enabled, changeable, power protected).
pub fn parse_write_cache(buf: &[u8]) -> Option<(Option<bool>, bool, bool)> {
    let enabled = match le_u32(buf, 12)? {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    };
    let changeable = le_u32(buf, 16)? == 2;
    let protected = buf.get(25).copied().unwrap_or(0) != 0;
    Some((enabled, changeable, protected))
}

/// `STORAGE_ACCESS_ALIGNMENT_DESCRIPTOR`: (logical, physical) sector size.
pub fn parse_alignment(buf: &[u8]) -> Option<(u32, u32)> {
    let logical = le_u32(buf, 16)?;
    let physical = le_u32(buf, 20)?;
    let ok = |v: u32| (512..=65536).contains(&v) && v.is_power_of_two();
    (ok(logical) && ok(physical)).then_some((logical, physical))
}

// ----------------------------------------------------------------------------------
// Device queries
// ----------------------------------------------------------------------------------

/// `IOCTL_STORAGE_PREDICT_FAILURE`: the drive's own yes/no, plus the
/// vendor data block (often the SMART data sector on ATA drives).
fn predict_failure(handle: &Handle) -> Result<(bool, Vec<u8>), u32> {
    let mut out = vec![0u8; 4 + 512];
    let n = ioctl(handle, IOCTL_STORAGE_PREDICT_FAILURE, &[], &mut out)?;
    if n < 4 {
        return Err(0);
    }
    let failing = le_u32(&out, 0).unwrap_or(0) != 0;
    out.truncate(n);
    Ok((failing, out.split_off(4)))
}

fn disk_size(handle: &Handle) -> (u64, Option<u32>) {
    let mut out = [0u8; 256];
    if let Ok(n) = ioctl(handle, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[], &mut out) {
        let buf = &out[..n];
        if let Some(size) = le_size(buf, 24) {
            return (size, le_u32(buf, 20).filter(|&s| s > 0));
        }
    }
    let mut out = [0u8; 8];
    match ioctl(handle, IOCTL_DISK_GET_LENGTH_INFO, &[], &mut out) {
        Ok(n) => (le_size(&out[..n], 0).unwrap_or(0), None),
        Err(_) => (0, None),
    }
}

fn layout(handle: &Handle) -> (String, Vec<Partition>) {
    let mut size = 48 + 144 * 16;
    for _ in 0..5 {
        let mut out = vec![0u8; size];
        match ioctl(handle, IOCTL_DISK_GET_DRIVE_LAYOUT_EX, &[], &mut out) {
            Ok(n) => return parse_layout(&out[..n]),
            // ERROR_INSUFFICIENT_BUFFER / ERROR_MORE_DATA.
            Err(0x8007_007A) | Err(0x8007_00EA) => size *= 4,
            Err(_) => break,
        }
    }
    (String::new(), Vec::new())
}

/// "C:\", "D:\", ...
pub fn logical_roots() -> Vec<String> {
    let mut buf = [0u16; 512];
    // SAFETY: the slice carries its own length.
    let n = unsafe { GetLogicalDriveStringsW(Some(&mut buf)) } as usize;
    if n == 0 || n > buf.len() {
        return Vec::new();
    }
    buf[..n]
        .split(|&c| c == 0)
        .filter(|s| !s.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

/// Where each lettered volume lives: (letter, drive index, offset on the drive).
pub fn letter_extents() -> Vec<(String, u32, u64)> {
    let mut found = Vec::new();
    for root in logical_roots() {
        let letter = root.trim_end_matches('\\').to_string();
        let w = wide(&root);
        // SAFETY: NUL-terminated string that outlives the call.
        let kind = unsafe { GetDriveTypeW(PCWSTR(w.as_ptr())) };
        if kind != 2 && kind != 3 {
            continue;
        }
        let Ok(handle) = open_device(&format!(r"\\.\{letter}"), 0) else {
            continue;
        };
        let mut out = [0u8; 8 + 24 * 8];
        let Ok(n) = ioctl(&handle, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], &mut out) else {
            continue;
        };
        let buf = &out[..n];
        let count = le_u32(buf, 0).unwrap_or(0) as usize;
        for i in 0..count.min(8) {
            if let (Some(disk), Some(offset)) = (le_u32(buf, 8 + i * 24), le_size(buf, 16 + i * 24)) {
                found.push((letter.clone(), disk, offset));
            }
        }
    }
    found
}

// ---- device tree: PCIe link and the USB driver -----------------------------------------

const PCI_LINK: GUID = GUID::from_u128(0x3ab22e31_8264_4b4e_9af5_a8d2d8e33e62);
const DEVICE_SERVICE: GUID = GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0);
const DISK_INTERFACE: GUID = GUID::from_u128(0x53f56307_b6bf_11d0_94f2_00a0c91efb8b);

fn devnode_u32(node: u32, fmtid: GUID, pid: u32) -> Option<u32> {
    let key = DEVPROPKEY { fmtid, pid };
    let mut kind = DEVPROPTYPE(0);
    let mut value = 0u32;
    let mut size = 4u32;
    // SAFETY: a 4-byte buffer with its size; the call writes at most that.
    let r = unsafe {
        CM_Get_DevNode_PropertyW(
            node,
            &key,
            &mut kind,
            Some(&mut value as *mut u32 as *mut u8),
            &mut size,
            0,
        )
    };
    (r == CR_SUCCESS && size == 4).then_some(value)
}

fn devnode_text(node: u32, fmtid: GUID, pid: u32) -> Option<String> {
    let key = DEVPROPKEY { fmtid, pid };
    let mut kind = DEVPROPTYPE(0);
    let mut buf = [0u16; 256];
    let mut size = (buf.len() * 2) as u32;
    // SAFETY: the buffer and its size in bytes are passed together.
    let r = unsafe {
        CM_Get_DevNode_PropertyW(
            node,
            &key,
            &mut kind,
            Some(buf.as_mut_ptr() as *mut u8),
            &mut size,
            0,
        )
    };
    (r == CR_SUCCESS).then(|| from_wide(&buf))
}

fn parent(node: u32) -> Option<u32> {
    let mut p = 0u32;
    // SAFETY: plain out-parameter.
    let r = unsafe { CM_Get_Parent(&mut p, node, 0) };
    (r == CR_SUCCESS && p != 0).then_some(p)
}

/// The device-tree node of every disk, by `PhysicalDriveN` number.
fn disk_nodes() -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    // SAFETY: the information set is destroyed before returning; every
    // structure has its size field set and outlives the call it is used in.
    unsafe {
        let Ok(set) = SetupDiGetClassDevsW(
            Some(&DISK_INTERFACE),
            PCWSTR::null(),
            HWND::default(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        ) else {
            return out;
        };
        for i in 0..128u32 {
            let mut data = SP_DEVICE_INTERFACE_DATA {
                cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInterfaces(set, None, &DISK_INTERFACE, i, &mut data).is_err() {
                break;
            }
            let mut needed = 0u32;
            let _ = SetupDiGetDeviceInterfaceDetailW(set, &data, None, 0, Some(&mut needed), None);
            if !(8..=8192).contains(&needed) {
                continue;
            }
            let mut buf = vec![0u32; (needed as usize).div_ceil(4) + 1];
            buf[0] = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            let mut info = SP_DEVINFO_DATA {
                cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiGetDeviceInterfaceDetailW(
                set,
                &data,
                Some(buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W),
                needed,
                None,
                Some(&mut info),
            )
            .is_err()
            {
                continue;
            }
            let units: Vec<u16> = buf[1..]
                .iter()
                .flat_map(|w| [(w & 0xFFFF) as u16, (w >> 16) as u16])
                .collect();
            let path = from_wide(&units);
            let Ok(h) = open_device(&path, 0) else { continue };
            let mut num = [0u8; 12];
            if let Ok(n) = ioctl(&h, IOCTL_STORAGE_GET_DEVICE_NUMBER, &[], &mut num) {
                if let Some(index) = le_u32(&num[..n], 4) {
                    out.push((index, info.DevInst));
                }
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    out
}

/// The fastest PCIe link a drive supports, from the device's "maximum link
/// speed / width" properties. Empty when they are missing or do not make
/// sense (a maximum below the speed in use).
pub fn max_link_text(speed: u32, width: u32, max_speed: u32, max_width: u32) -> String {
    if max_speed < speed || max_width < width {
        return String::new();
    }
    identify::pcie_text(max_speed, max_width)
}

/// True when Windows says the disk has spun down (a low-power state). Asking
/// does not wake it. Any failure counts as "awake".
fn spun_down(handle: &Handle) -> bool {
    let mut on = windows::Win32::Foundation::BOOL(1);
    // SAFETY: a valid handle and a plain out-parameter.
    let ok = unsafe { windows::Win32::System::Power::GetDevicePowerState(handle.0, &mut on) };
    ok.as_bool() && !on.as_bool()
}

/// What the device tree says about how a disk is attached.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Attachment {
    /// (speed code, width) now and at most, of the nearest PCIe link.
    pub pcie_now: Option<(u32, u32)>,
    pub pcie_max: Option<(u32, u32)>,
    /// The driver of the nearest USB storage device: "UASPStor" or "USBSTOR".
    pub usb_driver: String,
}

fn attachment(node: u32, bus: u32) -> Attachment {
    let mut a = Attachment::default();
    let mut current = node;
    for _ in 0..8 {
        let Some(p) = parent(current) else { break };
        current = p;
        if bus == 7 && a.usb_driver.is_empty() {
            if let Some(service) = devnode_text(current, DEVICE_SERVICE, 6) {
                if service.eq_ignore_ascii_case("UASPStor") || service.eq_ignore_ascii_case("USBSTOR") {
                    a.usb_driver = service;
                }
            }
            // Below a USB bridge the PCIe link is the host controller's: not useful.
            continue;
        }
        if bus == 17 {
            if let (Some(s), Some(w)) = (devnode_u32(current, PCI_LINK, 9), devnode_u32(current, PCI_LINK, 10)) {
                a.pcie_now = Some((s, w));
                if let (Some(ms), Some(mw)) = (devnode_u32(current, PCI_LINK, 11), devnode_u32(current, PCI_LINK, 12)) {
                    a.pcie_max = Some((ms, mw));
                }
                break;
            }
        }
    }
    a
}

// ---- health -------------------------------------------------------------------------

fn kind_of(bus: u32, media: &str) -> DriveKind {
    if bus == 17 {
        DriveKind::Nvme
    } else if media == "HDD" {
        DriveKind::AtaHdd
    } else if media == "SSD" {
        DriveKind::AtaSsd
    } else {
        DriveKind::Other
    }
}

/// The ATA reads (identify, SMART data, thresholds) on a read/write handle,
/// trying the ways that make sense for the bus. Returns the first way that
/// produced believable SMART data, and the denied flag.
struct AtaReads {
    identity: Option<AtaIdentity>,
    data: Option<Vec<u8>>,
    thresholds: Vec<u8>,
    via: &'static str,
    denied: bool,
}

fn read_ata(index: u32, bus: u32) -> AtaReads {
    let mut r = AtaReads {
        identity: None,
        data: None,
        thresholds: Vec::new(),
        via: "",
        denied: false,
    };
    let rw = match open_device(&drive_path(index), GENERIC_READ_WRITE) {
        Ok(h) => h,
        Err(code) => {
            r.denied = code == ACCESS_DENIED;
            return r;
        }
    };
    type Way = fn(&Handle, AtaRead) -> Result<Vec<u8>, u32>;
    let ways: Vec<(&'static str, Way)> = if matches!(bus, 2 | 3 | 11) {
        vec![("ATA SMART", passthrough::ata), ("ATA SMART", passthrough::legacy)]
    } else {
        vec![
            ("ATA SMART through the bridge", |h, c| passthrough::sat(h, c, false)),
            ("ATA SMART through the bridge", |h, c| passthrough::sat(h, c, true)),
            ("ATA SMART", passthrough::ata),
        ]
    };
    for (via, way) in ways {
        let identity = way(&rw, AtaRead::Identify)
            .ok()
            .and_then(|b| identify::parse_ata_identify(&b));
        match way(&rw, AtaRead::SmartData) {
            Ok(data) if data.len() == smart::BLOCK && data.iter().any(|&b| b != 0) => {
                r.thresholds = way(&rw, AtaRead::SmartThresholds).unwrap_or_default();
                r.data = Some(data);
                r.identity = identity;
                r.via = via;
                return r;
            }
            Err(code) if code == ACCESS_DENIED => r.denied = true,
            _ => {}
        }
        if r.identity.is_none() {
            r.identity = identity;
        }
    }
    r
}

/// Reads whatever health information the drive gives up.
fn read_health(handle: &Handle, bus: u32, d: &mut Drive, elevated: bool) {
    let mut denied = false;
    if bus == 17 {
        // Identify first: it carries the drive's own temperature limits.
        let mut query = |data_type: u32, value: u32, len: usize| -> Result<Vec<u8>, u32> {
            match nvme_query(handle, data_type, value, len) {
                Ok(v) => Ok(v),
                Err(_) => match open_device(&drive_path(d.index), GENERIC_READ_WRITE) {
                    Ok(rw) => nvme_query(&rw, data_type, value, len),
                    Err(code) => {
                        denied |= code == ACCESS_DENIED;
                        Err(code)
                    }
                },
            }
        };
        let identity = query(1, 1, 4096).ok().and_then(|b| identify::parse_nvme_identify(&b));
        let log = query(2, 2, smart::BLOCK);
        let self_test = query(2, 6, 564).ok();
        if let Some(id) = &identity {
            apply_nvme_identity(d, id);
        }
        match log {
            Ok(page) => d.attributes = smart::parse_nvme(&page, d.reported_temp_limits),
            Err(code) => denied |= code == ACCESS_DENIED,
        }
        if let Some((_, text)) = self_test.as_deref().and_then(smart::nvme_self_test) {
            d.self_test = text;
        }
        if !d.attributes.is_empty() {
            d.smart_source = "NVMe health log".into();
        }
    } else if matches!(bus, 1 | 2 | 3 | 7 | 10 | 11) {
        let reads = read_ata(d.index, bus);
        denied |= reads.denied;
        if let Some(id) = &reads.identity {
            apply_ata_identity(d, id);
        }
        d.kind = kind_of(bus, &d.media);
        if let Some(data) = &reads.data {
            let kind = if d.kind == DriveKind::Other { DriveKind::AtaSsd } else { d.kind };
            d.attributes = smart::parse_ata(data, &reads.thresholds, kind, &d.model);
            if let Some((_, text)) = smart::ata_self_test(data) {
                d.self_test = text;
            }
            if !d.attributes.is_empty() {
                d.smart_source = reads.via.into();
            }
        }
    }

    match predict_failure(handle) {
        Ok((fail, vendor)) => {
            d.predicts_failure = Some(fail);
            if d.attributes.is_empty() && matches!(bus, 2 | 3 | 11) {
                let found = smart::parse_ata(&vendor, &[], d.kind, &d.model);
                // Only believe the block when it carries the two counters
                // every SMART drive has.
                let has = |id: u8| found.iter().any(|a| a.id == Some(id));
                if has(9) && has(12) {
                    d.attributes = found;
                    d.smart_source = "ATA SMART (through Windows, without limits)".into();
                }
            }
            if d.smart_source.is_empty() {
                d.smart_source = "Windows (yes / no only)".into();
            }
        }
        Err(code) => denied |= code == ACCESS_DENIED,
    }

    if d.attributes.is_empty() {
        d.smart_note = if bus == 7 {
            if elevated {
                USB_HIDES.to_string()
            } else {
                format!("{NEEDS_ADMIN}; some USB enclosures do not pass it through at all")
            }
        } else if denied || (!elevated && matches!(bus, 1 | 2 | 3 | 10 | 11 | 17)) {
            NEEDS_ADMIN.to_string()
        } else {
            NO_PASS_THROUGH.to_string()
        };
    } else if d.smart_source.contains("without limits") {
        d.smart_note = if elevated {
            String::new()
        } else {
            format!("the maker's limits (thresholds) are missing: {NEEDS_ADMIN}")
        };
    }
}

fn feature(name: &str, state: Option<bool>, text: &str, explanation: &str) -> Feature {
    Feature {
        name: name.into(),
        state,
        text: text.into(),
        explanation: explanation.into(),
    }
}

fn set_feature(d: &mut Drive, f: Feature) {
    if let Some(old) = d.features.iter_mut().find(|x| x.name == f.name) {
        // A drive's own answer beats Windows' guess; never replace a known
        // state with an unknown one.
        if f.state.is_some() || old.state.is_none() {
            *old = f;
        }
    } else {
        d.features.push(f);
    }
}

pub const F_TRIM: &str = "TRIM";
pub const F_NCQ: &str = "Command queuing (NCQ)";
pub const F_SMART: &str = "Health monitoring (SMART)";
pub const F_CACHE: &str = "Write cache";
pub const F_SED: &str = "Self-encrypting (TCG Opal)";
pub const F_SECURITY: &str = "ATA security (password)";
pub const F_APM: &str = "Power management (APM)";
pub const F_AAM: &str = "Noise management (AAM)";
pub const F_BITLOCKER: &str = "BitLocker";
pub const F_HMB: &str = "Host memory buffer";
pub const F_SELFTEST: &str = "Built-in self-test";
pub const F_SANITIZE: &str = "Sanitize (secure erase)";

fn apply_ata_identity(d: &mut Drive, id: &AtaIdentity) {
    if d.model.is_empty() || d.bus == "USB" {
        d.model = id.model.clone();
    }
    if d.firmware.is_empty() || d.bus == "USB" {
        d.firmware = id.firmware.clone();
    }
    if d.serial.is_empty() || d.bus == "USB" {
        d.serial = id.serial.clone();
    }
    if id.sata_gen_now > 0 {
        d.link = identify::sata_speed(id.sata_gen_now).into();
        // The fastest the drive supports, also when it runs at that speed,
        // so that "Connection speed" can say so.
        if id.sata_gen_max >= id.sata_gen_now {
            d.link_max = identify::sata_speed(id.sata_gen_max).into();
        }
    }
    match id.rpm {
        Some(0) => d.media = "SSD".into(),
        Some(rpm) => {
            d.media = "HDD".into();
            d.rotation_rpm = Some(rpm);
        }
        None => {}
    }
    if id.logical_sector > 0 {
        d.logical_sector = Some(id.logical_sector);
        d.physical_sector = Some(id.physical_sector.max(id.logical_sector));
    }
    d.standard = [id.ata_version.as_str(), id.sata_version.as_str()]
        .iter()
        .filter(|s| !s.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if !id.form_factor.is_empty() {
        d.info.push(("Form factor".into(), id.form_factor.clone()));
    }
    if id.sectors > 0 {
        d.info.push(("Sectors (LBA)".into(), crate::util::fmt_count(id.sectors)));
    }
    let yn = |b: bool| if b { "Supported" } else { "Not supported" };
    set_feature(d, feature(F_TRIM, Some(id.trim), yn(id.trim),
        "Lets Windows tell an SSD which blocks are no longer in use, which keeps it fast and reduces wear. Hard disks do not need it."));
    set_feature(d, feature(F_NCQ, Some(id.ncq),
        &if id.ncq { format!("Supported (up to {} commands)", id.queue_depth) } else { "Not supported".into() },
        "Lets the drive reorder waiting requests to finish them sooner."));
    set_feature(d, feature(F_SMART, Some(id.smart_enabled),
        if id.smart_enabled { "On" } else if id.smart_supported { "Supported, switched off" } else { "Not supported" },
        "The drive's own record of its condition, which DiskForge reads to judge its health."));
    if id.write_cache_supported {
        set_feature(d, feature(F_CACHE, Some(id.write_cache_enabled),
            if id.write_cache_enabled { "On" } else { "Off" },
            "Holds data briefly in fast memory before it is written. Faster; a power cut can lose the last few writes."));
    }
    set_feature(d, feature(F_SED, Some(id.tcg), if id.tcg { "Supported" } else { "Not reported" },
        "Hardware encryption built into the drive. Whether it is in use depends on the software that manages it."));
    if id.security_supported {
        let text = if id.security_locked {
            "Locked with a password"
        } else if id.security_enabled {
            "Password set"
        } else if id.security_frozen {
            "No password (frozen, cannot be changed until restart)"
        } else {
            "No password"
        };
        set_feature(d, feature(F_SECURITY, Some(id.security_enabled), text,
            "A drive-level password. Most PCs never set one."));
    }
    if id.apm_supported {
        set_feature(d, feature(F_APM, Some(id.apm.is_some()),
            &match id.apm { Some(l) => format!("On, level {l}"), None => "Off".into() },
            "How eagerly the drive saves power (low levels park heads or spin down sooner). DiskForge only shows it and never changes it."));
    }
    if id.aam_supported {
        set_feature(d, feature(F_AAM, Some(id.aam.is_some()),
            &match id.aam { Some(l) => format!("On, level {l}"), None => "Off".into() },
            "Trades seek speed for quieter operation on older hard disks. Shown only, never changed."));
    }
}

fn apply_nvme_identity(d: &mut Drive, id: &NvmeIdentity) {
    if d.model.is_empty() {
        d.model = id.model.clone();
    }
    if d.firmware.is_empty() {
        d.firmware = id.firmware.clone();
    }
    d.standard = id.version.clone();
    if let (Some(w), Some(c)) = (id.warn_temp, id.crit_temp) {
        d.reported_temp_limits = Some((w, c));
        d.info.push(("Temperature limits (from the drive)".into(), format!("warning {w:.0} °C, critical {c:.0} °C")));
    }
    let vendor = identify::pci_vendor(id.vendor_id);
    if !vendor.is_empty() {
        d.info.push(("Controller maker".into(), vendor.into()));
    }
    if id.firmware_slots > 0 {
        d.info.push(("Firmware slots".into(), id.firmware_slots.to_string()));
    }
    d.info.push(("Power states".into(), format!("{}{}", id.power_states, if id.autonomous_power { ", switched automatically" } else { "" })));
    let yn = |b: bool| if b { "Supported" } else { "Not supported" };
    set_feature(d, feature(F_TRIM, Some(id.trim), yn(id.trim),
        "Lets Windows tell the SSD which blocks are no longer in use (on NVMe it is called Deallocate), which keeps it fast and reduces wear."));
    set_feature(d, feature(F_SMART, Some(true), "Always on (NVMe health log)",
        "Every NVMe drive keeps a health log, which DiskForge reads to judge its health."));
    set_feature(d, feature(F_CACHE, Some(id.volatile_write_cache),
        if id.volatile_write_cache { "Present" } else { "None (or protected against power loss)" },
        "Holds data briefly in fast memory before it is written. Faster; a power cut can lose the last few writes."));
    set_feature(d, feature(F_SED, Some(id.security_commands),
        if id.security_commands { "Security commands supported (often TCG Opal)" } else { "Not reported" },
        "Hardware encryption built into the drive. Whether it is in use depends on the software that manages it."));
    set_feature(d, feature(F_HMB, Some(id.host_memory_buffer > 0),
        &if id.host_memory_buffer > 0 { format!("Uses {} of the computer's memory", fmt_bytes(id.host_memory_buffer)) } else { "Not used (the drive has its own memory)".into() },
        "Drives without their own memory chip borrow a little of the computer's memory to stay fast."));
    set_feature(d, feature(F_SELFTEST, Some(id.self_test), yn(id.self_test),
        "The drive can check itself. DiskForge shows the last result but never starts a test."));
    set_feature(d, feature(F_SANITIZE, Some(id.sanitize), yn(id.sanitize),
        "Can wipe all data inside the drive. DiskForge never uses it."));
}

fn read_drive(
    index: u32,
    letters: &[(String, u32, u64)],
    nodes: &[(u32, u32)],
    elevated: bool,
    skip_if_asleep: bool,
) -> Option<Drive> {
    let handle = open_device(&drive_path(index), 0).ok()?;
    let mut d = Drive {
        index,
        ..Default::default()
    };
    let descriptor = query_property(&handle, PROPERTY_DEVICE, 1024)
        .and_then(|b| parse_device_descriptor(&b))
        .unwrap_or_default();
    let bus = descriptor.bus;
    d.model = descriptor.model;
    d.firmware = descriptor.firmware;
    d.serial = descriptor.serial;
    d.windows_id = windows_id(&d.model, &d.serial);
    d.removable = descriptor.removable;
    d.bus = bus_name(bus).to_string();

    let seek_penalty = query_property(&handle, PROPERTY_SEEK_PENALTY, 16)
        .filter(|b| b.len() >= 9)
        .map(|b| b[8] != 0);
    let trim = query_property(&handle, PROPERTY_TRIM, 16)
        .filter(|b| b.len() >= 9)
        .map(|b| b[8] != 0);
    d.media = match (seek_penalty, trim, bus) {
        (_, _, 17) => "SSD",
        (_, _, 12..=16) => "",
        (Some(true), _, _) => "HDD",
        (Some(false), _, _) => "SSD",
        (None, Some(true), _) => "SSD",
        _ => "",
    }
    .to_string();
    if let Some(trim) = trim {
        set_feature(&mut d, feature(F_TRIM, Some(trim), if trim { "Supported" } else { "Not supported" },
            "Lets Windows tell an SSD which blocks are no longer in use, which keeps it fast and reduces wear. Hard disks do not need it."));
    }
    if let Some((enabled, changeable, protected)) =
        query_property(&handle, PROPERTY_WRITE_CACHE, 64).and_then(|b| parse_write_cache(&b))
    {
        let mut text = match enabled {
            Some(true) => "On".to_string(),
            Some(false) => "Off".to_string(),
            None => "Not reported".to_string(),
        };
        if protected {
            text.push_str(", protected against power loss");
        }
        if !changeable && enabled.is_some() {
            text.push_str(" (fixed)");
        }
        set_feature(&mut d, feature(F_CACHE, enabled, &text,
            "Holds data briefly in fast memory before it is written. Faster; a power cut can lose the last few writes."));
    }
    if matches!(bus, 3 | 11) {
        set_feature(&mut d, feature(F_NCQ, Some(descriptor.command_queueing),
            if descriptor.command_queueing { "Supported" } else { "Not reported" },
            "Lets the drive reorder waiting requests to finish them sooner."));
    }
    if let Some((logical, physical)) =
        query_property(&handle, PROPERTY_ACCESS_ALIGNMENT, 64).and_then(|b| parse_alignment(&b))
    {
        d.logical_sector = Some(logical);
        d.physical_sector = Some(physical);
    }
    // A hard disk that has spun down is left alone when the caller allows
    // it: every health read (and the temperature query) would wake it.
    d.asleep = skip_if_asleep && d.media == "HDD" && spun_down(&handle);
    if d.asleep {
        d.smart_note = ASLEEP.to_string();
    }
    if !d.asleep {
        d.fallback_temperature =
            query_property(&handle, PROPERTY_TEMPERATURE, 512).and_then(|b| parse_temperature(&b));
    }

    let (size, sector) = disk_size(&handle);
    d.size_bytes = size;
    if d.logical_sector.is_none() {
        d.logical_sector = sector;
    }
    let (style, mut partitions) = layout(&handle);
    for p in &mut partitions {
        if let Some((letter, ..)) = letters.iter().find(|(_, disk, offset)| {
            *disk == index && *offset >= p.offset && *offset < p.offset.saturating_add(p.size)
        }) {
            p.letter = letter.clone();
        }
    }
    d.partition_style = style;
    d.partitions = partitions;

    if let Some((_, node)) = nodes.iter().find(|(i, _)| *i == index) {
        let a = attachment(*node, bus);
        if let Some((s, w)) = a.pcie_now {
            d.link = identify::pcie_text(s, w);
            if let Some((ms, mw)) = a.pcie_max {
                d.link_max = max_link_text(s, w, ms, mw);
            }
        }
        match a.usb_driver.to_ascii_lowercase().as_str() {
            "uaspstor" => d.bus_detail = "USB Attached SCSI (UAS), the faster USB storage mode".into(),
            "usbstor" => d.bus_detail = "USB mass storage (BOT), the older and slower USB storage mode".into(),
            _ => {}
        }
    }

    d.kind = kind_of(bus, &d.media);
    if !d.asleep {
        read_health(&handle, bus, &mut d, elevated);
    }
    d.kind = kind_of(bus, &d.media);
    if d.rotation_rpm.is_none() && d.media == "SSD" {
        d.rotation_rpm = Some(0);
    }
    Some(d)
}

fn windows_id(model: &str, serial: &str) -> String {
    format!("{model}|{serial}")
}

/// True when disk number `d.index` is still the drive that was read as `d`:
/// Windows gives the number of a removed drive to the next one plugged in.
pub fn still_there(d: &Drive) -> bool {
    let Ok(handle) = open_device(&drive_path(d.index), 0) else { return false };
    let now = query_property(&handle, PROPERTY_DEVICE, 1024)
        .and_then(|b| parse_device_descriptor(&b))
        .unwrap_or_default();
    windows_id(&now.model, &now.serial) == d.windows_id && disk_size(&handle).0 == d.size_bytes
}

/// What Windows' storage management reports per disk number: spindle speed
/// and its own health verdict. Slow (WMI): part of the background scan only.
fn windows_disk_facts() -> Vec<(u32, Option<u32>, String)> {
    let Ok(rows) = super::wmi::query(
        "ROOT\\Microsoft\\Windows\\Storage",
        "SELECT DeviceId, SpindleSpeed, HealthStatus FROM MSFT_PhysicalDisk",
    ) else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|r| {
            let id = r.get("DeviceId")?.as_text()?.parse::<u32>().ok()?;
            let rpm = r
                .get("SpindleSpeed")
                .and_then(|v| v.as_i64())
                .filter(|&v| v > 0 && v < 100_000)
                .map(|v| v as u32);
            let health = match r.get("HealthStatus").and_then(|v| v.as_i64()) {
                Some(0) => "Healthy",
                Some(1) => "Warning",
                Some(2) => "Unhealthy",
                _ => "",
            };
            Some((id, rpm, health.to_string()))
        })
        .collect()
}

/// Every physical drive with identification, connection, partitions and
/// health data (not yet assessed). Takes tens of milliseconds per drive.
pub fn drives(elevated: bool, skip_if_asleep: &[u32]) -> Vec<Drive> {
    let letters = letter_extents();
    let nodes = disk_nodes();
    let facts = windows_disk_facts();
    (0..=MAX_DRIVE_INDEX)
        .filter_map(|index| read_drive(index, &letters, &nodes, elevated, skip_if_asleep.contains(&index)))
        .map(|mut d| {
            if let Some((_, rpm, health)) = facts.iter().find(|f| f.0 == d.index) {
                if d.rotation_rpm.is_none() {
                    d.rotation_rpm = *rpm;
                }
                if !health.is_empty() {
                    d.info.push(("Windows' own health verdict".into(), health.clone()));
                }
            }
            d
        })
        .collect()
}

/// Mounted volumes with their usage, encryption and "dirty" state.
pub fn volumes() -> Vec<Volume> {
    let extents = letter_extents();
    let mut old_mode = THREAD_ERROR_MODE(0);
    // SAFETY: only affects this thread; stops "no disk in drive" dialogs for
    // empty card readers. The previous mode is restored below.
    let mode_set =
        unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, Some(&mut old_mode)) }.is_ok();
    // SAFETY: initialises COM for this thread (the shell is asked for the
    // encryption state); balanced below when it succeeded.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let key = bitlocker_key();
    let mut out = Vec::new();
    for root in logical_roots() {
        let w = wide(&root);
        let path = PCWSTR(w.as_ptr());
        // SAFETY: NUL-terminated string that outlives the calls below.
        let kind = match unsafe { GetDriveTypeW(path) } {
            2 => "Removable",
            3 => "Fixed",
            4 => "Network",
            5 => "Optical",
            6 => "RAM disk",
            _ => continue,
        };
        let mount = root.trim_end_matches('\\').to_string();
        let mut label = [0u16; 261];
        let mut filesystem = [0u16; 261];
        // SAFETY: the slices carry their own lengths.
        let mounted = unsafe {
            GetVolumeInformationW(path, Some(&mut label), None, None, None, Some(&mut filesystem))
        }
        .is_ok();
        let (mut total, mut free) = (0u64, 0u64);
        if mounted {
            // SAFETY: plain out-parameters.
            let _ = unsafe { GetDiskFreeSpaceExW(path, None, Some(&mut total), Some(&mut free)) };
        } else if kind != "Fixed" {
            continue;
        }
        let local = kind == "Fixed" || kind == "Removable";
        out.push(Volume {
            drive_index: extents
                .iter()
                .find(|(letter, ..)| *letter == mount)
                .map(|(_, disk, _)| *disk),
            dirty: if local { volume_dirty(&mount) } else { None },
            mount,
            label: from_wide(&label),
            filesystem: from_wide(&filesystem),
            total,
            free: free.min(total),
            bitlocker: if local {
                key.as_ref().and_then(|key| bitlocker_state(&root, key))
            } else {
                None
            },
            kind: kind.to_string(),
        });
    }
    if mode_set {
        // SAFETY: restores the mode saved above.
        let _ = unsafe { SetThreadErrorMode(old_mode, None) };
    }
    if com.is_ok() {
        // SAFETY: balances the successful initialisation above.
        unsafe { CoUninitialize() };
    }
    out
}

/// `FSCTL_IS_VOLUME_DIRTY`: Windows has marked the volume for a check at the
/// next start. A read-only query; `None` when it cannot be asked (it usually
/// needs administrator rights).
fn volume_dirty(mount: &str) -> Option<bool> {
    let handle = open_device(&format!(r"\\.\{mount}"), GENERIC_READ).ok()?;
    let mut out = [0u8; 4];
    let n = ioctl(&handle, FSCTL_IS_VOLUME_DIRTY, &[], &mut out).ok()?;
    le_u32(&out[..n], 0).map(|flags| flags & 1 != 0)
}

pub fn bitlocker_from_code(code: i32) -> Option<bool> {
    match code {
        1 | 3 | 4 | 5 | 6 => Some(true),
        2 => Some(false),
        _ => None,
    }
}

fn bitlocker_key() -> Option<PROPERTYKEY> {
    let mut key = PROPERTYKEY::default();
    // SAFETY: a constant NUL-terminated name and a valid out-parameter.
    unsafe { PSGetPropertyKeyFromName(windows::core::w!("System.Volume.BitLockerProtection"), &mut key) }.ok()?;
    Some(key)
}

fn bitlocker_state(root: &str, key: &PROPERTYKEY) -> Option<bool> {
    let w = wide(root);
    // SAFETY: NUL-terminated path; the interface is released when dropped.
    unsafe {
        let item: IShellItem2 = SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None).ok()?;
        bitlocker_from_code(item.GetInt32(key).ok()?)
    }
}

/// Whether Windows sends TRIM to SSDs (`DisableDeleteNotification` = 0).
pub fn trim_enabled() -> Option<bool> {
    let key = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey("SYSTEM\\CurrentControlSet\\Control\\FileSystem")
        .ok()?;
    let v: u32 = key.get_value("DisableDeleteNotification").ok()?;
    Some(v == 0)
}

/// Adds the BitLocker feature to each drive from its volumes.
pub fn link_volumes(drives: &mut [Drive], volumes: &[Volume]) {
    for d in drives.iter_mut() {
        let states: Vec<Option<bool>> = volumes
            .iter()
            .filter(|v| v.drive_index == Some(d.index))
            .map(|v| v.bitlocker)
            .collect();
        if states.is_empty() {
            continue;
        }
        let on = states.iter().filter(|s| **s == Some(true)).count();
        let (state, text) = if on == states.len() {
            (Some(true), "All volumes encrypted".to_string())
        } else if on > 0 {
            (Some(true), format!("{on} of {} volumes encrypted", states.len()))
        } else if states.iter().all(|s| *s == Some(false)) {
            (Some(false), "Not encrypted".to_string())
        } else {
            (None, "Not reported".to_string())
        };
        set_feature(d, feature(F_BITLOCKER, state, &text,
            "Windows' own encryption of the volumes on this drive. Without the key, nobody can read them."));
    }
}

/// A full read of all drives and volumes (health not yet assessed).
pub fn scan(elevated: bool) -> Scan {
    scan_with(elevated, &[])
}

/// [`scan`], leaving the hard disks in `skip_if_asleep` (by number) alone
/// when they have spun down: such a drive comes back with `asleep` set and
/// without health data.
pub fn scan_with(elevated: bool, skip_if_asleep: &[u32]) -> Scan {
    let mut drives = drives(elevated, skip_if_asleep);
    let volumes = volumes();
    link_volumes(&mut drives, &volumes);
    Scan {
        drives,
        volumes,
        time: crate::util::now_unix(),
        elevated,
        trim_enabled: trim_enabled(),
    }
}

/// Health state for drives that have nothing to say.
pub fn note_status(d: &Drive) -> Health {
    if d.attributes.is_empty() && d.predicts_failure.is_none() {
        Health::Unknown
    } else {
        d.assessment.status
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn descriptor(vendor: &str, product: &str, firmware: &str, serial: &str, bus: u32) -> Vec<u8> {
        let mut buf = vec![0u8; 36];
        buf[10] = 1;
        buf[11] = 1;
        buf[28..32].copy_from_slice(&bus.to_le_bytes());
        for (field, text) in [(12usize, vendor), (16, product), (20, firmware), (24, serial)] {
            if text.is_empty() {
                continue;
            }
            let at = buf.len() as u32;
            buf[field..field + 4].copy_from_slice(&at.to_le_bytes());
            buf.extend_from_slice(text.as_bytes());
            buf.push(0);
        }
        buf
    }

    #[test]
    fn device_descriptor() {
        let buf = descriptor("", "Fabrikam  Rocket 2TB ", "FW10.2 ", "  TESTSN00042  ", 17);
        let d = parse_device_descriptor(&buf).expect("parses");
        assert_eq!(d.model, "Fabrikam Rocket 2TB");
        assert_eq!(d.firmware, "FW10.2");
        assert_eq!(d.serial, "TESTSN00042");
        assert_eq!(bus_name(d.bus), "NVMe");
        assert!(d.removable && d.command_queueing);
        let d = parse_device_descriptor(&descriptor("Contoso ", "Stick", "", "", 7)).expect("parses");
        assert_eq!(d.model, "Contoso Stick");
        assert_eq!(bus_name(d.bus), "USB");
        assert!(parse_device_descriptor(&[]).is_none());
        assert!(parse_device_descriptor(&[0u8; 35]).is_none());
        let d = parse_device_descriptor(&[0xFFu8; 64]).expect("parses");
        assert_eq!(d.model, "");
    }

    #[test]
    fn serial_numbers() {
        assert_eq!(normalize_serial("  AB12CD34  "), "AB12CD34");
        let swapped = "ETTS2143";
        let hex: String = swapped.bytes().map(|b| format!("{b:02x}")).collect();
        assert_eq!(normalize_serial(&hex), "TEST1234");
        assert_eq!(normalize_serial("5000C500A1B2C3D4"), "5000C500A1B2C3D4");
        assert_eq!(normalize_serial(""), "");
    }

    #[test]
    fn partition_tables() {
        let mut buf = vec![0u8; 48];
        buf[..4].copy_from_slice(&1u32.to_le_bytes());
        buf[4..8].copy_from_slice(&2u32.to_le_bytes());
        let efi: [u8; 16] = [0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B];
        for (offset, size, number, kind) in [(1u64 << 20, 100u64 << 20, 1u32, efi), (200 << 20, 50 << 30, 2, [7u8; 16])] {
            let mut e = vec![0u8; 144];
            e[..4].copy_from_slice(&1u32.to_le_bytes());
            e[8..16].copy_from_slice(&offset.to_le_bytes());
            e[16..24].copy_from_slice(&size.to_le_bytes());
            e[24..28].copy_from_slice(&number.to_le_bytes());
            e[32..48].copy_from_slice(&kind);
            buf.extend(e);
        }
        let (style, parts) = parse_layout(&buf);
        assert_eq!(style, "GPT");
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].kind, "EFI system");
        assert_eq!(parts[1].kind, "Other");
        for cut in 0..buf.len() {
            let _ = parse_layout(&buf[..cut]);
        }
        assert!(parse_layout(&[0xFFu8; 4096]).1.is_empty());
    }

    #[test]
    fn small_descriptors() {
        let mut wc = vec![0u8; 32];
        wc[12..16].copy_from_slice(&2u32.to_le_bytes());
        wc[16..20].copy_from_slice(&2u32.to_le_bytes());
        wc[25] = 1;
        assert_eq!(parse_write_cache(&wc), Some((Some(true), true, true)));
        assert_eq!(parse_write_cache(&[0u8; 8]), None);
        let mut al = vec![0u8; 28];
        al[16..20].copy_from_slice(&512u32.to_le_bytes());
        al[20..24].copy_from_slice(&4096u32.to_le_bytes());
        assert_eq!(parse_alignment(&al), Some((512, 4096)));
        al[20..24].copy_from_slice(&4095u32.to_le_bytes());
        assert_eq!(parse_alignment(&al), None);
        let mut t = vec![0u8; 24 + 16];
        t[12] = 1;
        t[26] = 41;
        assert_eq!(parse_temperature(&t), Some(41.0));
        assert_eq!(parse_temperature(&[]), None);
    }

    #[test]
    fn identity_fills_the_drive() {
        let block = super::identify::tests::ata_identify_block("Contoso CS900 480GB", true);
        let id = identify::parse_ata_identify(&block).unwrap();
        let mut d = Drive { bus: "SATA".into(), ..Default::default() };
        apply_ata_identity(&mut d, &id);
        assert_eq!(d.media, "SSD");
        assert_eq!(d.link, "SATA 3 Gb/s");
        assert_eq!(d.link_max, "SATA 6 Gb/s");
        assert_eq!(d.feature(F_TRIM).unwrap().state, Some(true));
        assert!(d.feature(F_NCQ).unwrap().text.contains("32"));
        assert_eq!(d.physical_sector, Some(4096));

        let id = identify::parse_nvme_identify(&super::identify::tests::nvme_identify_block()).unwrap();
        let mut d = Drive { bus: "NVMe".into(), ..Default::default() };
        apply_nvme_identity(&mut d, &id);
        assert_eq!(d.reported_temp_limits, Some((82.0, 85.0)));
        assert_eq!(d.standard, "NVMe 1.4");
        assert!(d.feature(F_HMB).unwrap().text.contains("64.0 MB"));
        // A known state is not replaced by an unknown one.
        set_feature(&mut d, feature(F_TRIM, None, "?", ""));
        assert_eq!(d.feature(F_TRIM).unwrap().state, Some(true));
    }

    #[test]
    fn maximum_link_speed_is_always_known() {
        // Running at its best: the maximum is still filled in (it was empty).
        assert_eq!(max_link_text(4, 4, 4, 4), "PCIe 4.0 x4");
        // A Gen4 drive in a Gen3 slot, and one on fewer lanes.
        assert_eq!(max_link_text(3, 4, 4, 4), "PCIe 4.0 x4");
        assert_eq!(max_link_text(4, 2, 4, 4), "PCIe 4.0 x4");
        // Nonsense (maximum below the speed in use) or unknown codes: empty.
        assert_eq!(max_link_text(4, 4, 3, 4), "");
        assert_eq!(max_link_text(4, 4, 4, 1), "");
        assert_eq!(max_link_text(4, 4, 9, 4), "");

        let mut d = Drive { link: "PCIe 4.0 x4".into(), link_max: max_link_text(4, 4, 4, 4), ..Default::default() };
        assert_eq!(d.link_text(), "PCIe 4.0 x4 (the fastest it supports)");
        assert!(!d.link_below_max());
        d.link = "PCIe 3.0 x4".into();
        assert_eq!(d.link_text(), "PCIe 3.0 x4 (supports PCIe 4.0 x4)");
        assert!(d.link_below_max());
        d.link_max.clear();
        assert_eq!(d.link_text(), "PCIe 3.0 x4");
        assert!(!d.link_below_max());

        // A SATA drive at its fastest speed says so too.
        let mut block = super::identify::tests::ata_identify_block("Contoso CS900 480GB", true);
        block[77 * 2] = 3 << 1;
        let sum = block[..511].iter().fold(0u8, |s, &b| s.wrapping_add(b));
        block[511] = 0u8.wrapping_sub(sum);
        let id = identify::parse_ata_identify(&block).unwrap();
        let mut d = Drive { bus: "SATA".into(), ..Default::default() };
        apply_ata_identity(&mut d, &id);
        assert_eq!((d.link.as_str(), d.link_max.as_str()), ("SATA 6 Gb/s", "SATA 6 Gb/s"));
        let row = crate::report::identity(&d).into_iter().find(|r| r.0 == "Connection speed").unwrap();
        assert_eq!(row.1, "SATA 6 Gb/s (the fastest it supports)");
    }

    #[test]
    fn bitlocker_per_drive() {
        let mut drives = vec![Drive { index: 0, ..Default::default() }, Drive { index: 1, ..Default::default() }];
        let vols = vec![
            Volume { drive_index: Some(0), bitlocker: Some(true), ..Default::default() },
            Volume { drive_index: Some(0), bitlocker: Some(false), ..Default::default() },
            Volume { drive_index: Some(1), bitlocker: Some(false), ..Default::default() },
        ];
        link_volumes(&mut drives, &vols);
        assert_eq!(drives[0].feature(F_BITLOCKER).unwrap().text, "1 of 2 volumes encrypted");
        assert_eq!(drives[1].feature(F_BITLOCKER).unwrap().state, Some(false));
        for code in [1, 3, 4, 5, 6] {
            assert_eq!(bitlocker_from_code(code), Some(true));
        }
        assert_eq!(bitlocker_from_code(2), Some(false));
        assert_eq!(bitlocker_from_code(0), None);
    }

    /// Reads this PC's drives (read-only). Prints only non-identifying facts.
    #[test]
    fn live_scan() {
        let elevated = crate::sys::is_elevated();
        let s = scan(elevated);
        println!("live: elevated={elevated} drives={} volumes={} trim={:?}", s.drives.len(), s.volumes.len(), s.trim_enabled);
        for d in &s.drives {
            println!(
                "  disk {}: bus={} media={} link={:?} link_max={:?} detail={:?} kind={:?} size>0={} sectors={:?}/{:?} style={} partitions={} source={:?} note={:?} attributes={} self_test={} temp_limits={:?} features={} predicts={:?} standard={:?}",
                d.index, d.bus, d.media, d.link, d.link_max, d.bus_detail, d.kind, d.size_bytes > 0,
                d.logical_sector, d.physical_sector, d.partition_style, d.partitions.len(), d.smart_source,
                d.smart_note, d.attributes.len(), !d.self_test.is_empty(), d.reported_temp_limits,
                d.features.len(), d.predicts_failure, d.standard
            );
            for f in &d.features {
                println!("    feature {}: {}", f.name, f.text);
            }
        }
        assert!(s.drives.iter().any(|d| d.size_bytes > 0));
        assert!(!s.volumes.is_empty());
        for v in &s.volumes {
            assert!(v.free <= v.total);
        }
    }
}
