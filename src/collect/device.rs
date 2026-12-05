//! Device handles and control codes.
//!
//! Every request DiskForge sends is a query. The only commands that reach a
//! drive are the read-only ones listed in [`super::passthrough`].

use crate::util::wide;
use std::ffi::c_void;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;

pub const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
pub const IOCTL_STORAGE_PREDICT_FAILURE: u32 = 0x002D_1100;
pub const IOCTL_STORAGE_GET_DEVICE_NUMBER: u32 = 0x002D_1080;
pub const IOCTL_DISK_GET_DRIVE_GEOMETRY_EX: u32 = 0x0007_00A0;
pub const IOCTL_DISK_GET_LENGTH_INFO: u32 = 0x0007_405C;
pub const IOCTL_DISK_GET_DRIVE_LAYOUT_EX: u32 = 0x0007_0050;
pub const IOCTL_DISK_PERFORMANCE: u32 = 0x0007_0020;
pub const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
pub const FSCTL_IS_VOLUME_DIRTY: u32 = 0x0009_0078;

pub const PROPERTY_DEVICE: u32 = 0;
pub const PROPERTY_ADAPTER: u32 = 1;
pub const PROPERTY_WRITE_CACHE: u32 = 4;
pub const PROPERTY_ACCESS_ALIGNMENT: u32 = 6;
pub const PROPERTY_SEEK_PENALTY: u32 = 7;
pub const PROPERTY_TRIM: u32 = 8;
pub const PROPERTY_PROTOCOL_SPECIFIC: u32 = 50;
pub const PROPERTY_TEMPERATURE: u32 = 52;

pub const GENERIC_READ: u32 = 0x8000_0000;
pub const GENERIC_READ_WRITE: u32 = 0xC000_0000;
/// `HRESULT_FROM_WIN32(ERROR_ACCESS_DENIED)`.
pub const ACCESS_DENIED: u32 = 0x8007_0005;

/// An open device handle that is closed when dropped.
pub struct Handle(pub HANDLE);

// SAFETY: a kernel handle is not tied to the thread that opened it.
unsafe impl Send for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle was returned by CreateFileW and is closed exactly once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Opens a device path. `access` 0 asks for no access at all, which is
/// enough for property queries and works without administrator rights.
pub fn open_device(path: &str, access: u32) -> Result<Handle, u32> {
    open_device_flags(path, access, 0)
}

pub fn open_device_flags(path: &str, access: u32, flags: u32) -> Result<Handle, u32> {
    let w = wide(path);
    // SAFETY: the path is NUL-terminated and outlives the call.
    let result = unsafe {
        CreateFileW(
            PCWSTR(w.as_ptr()),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(flags),
            HANDLE::default(),
        )
    };
    match result {
        Ok(h) if !h.is_invalid() => Ok(Handle(h)),
        Ok(_) => Err(0),
        Err(e) => Err(e.code().0 as u32),
    }
}

/// Sends a control code. Returns the number of bytes written to `output`,
/// or the error code.
pub fn ioctl(handle: &Handle, code: u32, input: &[u8], output: &mut [u8]) -> Result<usize, u32> {
    let mut returned = 0u32;
    // SAFETY: both buffers are live slices and their true lengths are passed.
    let result = unsafe {
        DeviceIoControl(
            handle.0,
            code,
            if input.is_empty() {
                None
            } else {
                Some(input.as_ptr() as *const c_void)
            },
            input.len() as u32,
            if output.is_empty() {
                None
            } else {
                Some(output.as_mut_ptr() as *mut c_void)
            },
            output.len() as u32,
            Some(&mut returned),
            None,
        )
    };
    match result {
        Ok(()) => Ok((returned as usize).min(output.len())),
        Err(e) => Err(e.code().0 as u32),
    }
}

pub fn le_u16(buf: &[u8], offset: usize) -> Option<u16> {
    let b = buf.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

pub fn le_u32(buf: &[u8], offset: usize) -> Option<u32> {
    let b = buf.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

pub fn le_u64(buf: &[u8], offset: usize) -> Option<u64> {
    let b = buf.get(offset..offset.checked_add(8)?)?;
    let mut a = [0u8; 8];
    a.copy_from_slice(b);
    Some(u64::from_le_bytes(a))
}

/// A size or offset the system reports as a signed 64-bit number.
pub fn le_size(buf: &[u8], offset: usize) -> Option<u64> {
    le_u64(buf, offset).filter(|&v| v <= i64::MAX as u64)
}

pub fn drive_path(index: u32) -> String {
    format!(r"\\.\PhysicalDrive{index}")
}

/// `IOCTL_STORAGE_QUERY_PROPERTY` for a standard descriptor.
pub fn query_property(handle: &Handle, property: u32, size: usize) -> Option<Vec<u8>> {
    let mut input = [0u8; 12];
    input[..4].copy_from_slice(&property.to_le_bytes());
    let mut out = vec![0u8; size];
    let n = ioctl(handle, IOCTL_STORAGE_QUERY_PROPERTY, &input, &mut out).ok()?;
    out.truncate(n);
    Some(out)
}

/// An NVMe data request through the storage protocol query (handled by the
/// Windows NVMe driver; only "get log page" and "identify" are ever asked).
/// `data_type` 1 = identify, 2 = log page.
pub fn nvme_query(handle: &Handle, data_type: u32, value: u32, length: usize) -> Result<Vec<u8>, u32> {
    debug_assert!(data_type == 1 || data_type == 2);
    const QUERY: usize = 8;
    const SPECIFIC: usize = 40;
    let mut buf = vec![0u8; QUERY + SPECIFIC + length];
    let fields: [u32; 8] = [
        PROPERTY_PROTOCOL_SPECIFIC,
        0, // PropertyStandardQuery
        3, // ProtocolTypeNvme
        data_type,
        value,
        0, // sub value
        SPECIFIC as u32,
        length as u32,
    ];
    for (i, v) in fields.iter().enumerate() {
        buf[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    let input = buf.clone();
    let n = ioctl(handle, IOCTL_STORAGE_QUERY_PROPERTY, &input, &mut buf)?;
    let out = &buf[..n];
    let offset = le_u32(out, QUERY + 16).ok_or(0u32)? as usize;
    let returned = le_u32(out, QUERY + 20).ok_or(0u32)? as usize;
    let start = QUERY.checked_add(offset).ok_or(0u32)?;
    // Some drivers leave the length at 0 although they filled the buffer.
    let len = if returned == 0 { length } else { returned.min(length) };
    out.get(start..start + len).map(<[u8]>::to_vec).ok_or(0)
}
