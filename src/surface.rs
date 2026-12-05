//! Read-only surface scan: reads a drive block by block and times every
//! read, to find blocks that are slow or cannot be read at all.
//!
//! The drive is opened for reading only. Nothing is ever written, so the
//! scan cannot repair, remap or damage anything; it only looks.

use crate::util::wide;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_NO_BUFFERING, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Memory::{VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE};
use windows::Win32::System::IO::OVERLAPPED;

/// Bytes read per block.
pub const BLOCK: u64 = 1 << 20;
/// Stored for a block that could not be read.
pub const UNREADABLE: u16 = u16::MAX;

/// How long a block took, grouped for the map and the legend.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Speed {
    Fast,
    Normal,
    Slowish,
    Slow,
    VerySlow,
    Unreadable,
}

impl Speed {
    pub const ALL: [Speed; 6] = [Speed::Fast, Speed::Normal, Speed::Slowish, Speed::Slow, Speed::VerySlow, Speed::Unreadable];

    pub fn of(ms: u16) -> Speed {
        match ms {
            UNREADABLE => Speed::Unreadable,
            0..=9 => Speed::Fast,
            10..=49 => Speed::Normal,
            50..=149 => Speed::Slowish,
            150..=499 => Speed::Slow,
            _ => Speed::VerySlow,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Speed::Fast => "under 10 ms",
            Speed::Normal => "10 to 50 ms",
            Speed::Slowish => "50 to 150 ms",
            Speed::Slow => "150 to 500 ms (slow)",
            Speed::VerySlow => "over 500 ms (very slow)",
            Speed::Unreadable => "could not be read",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ScanResult {
    pub time: u64,
    pub drive: String,
    /// First byte scanned and the number of bytes.
    pub start: u64,
    pub length: u64,
    /// Milliseconds per block ([`UNREADABLE`] for read errors).
    pub blocks: Vec<u16>,
    pub seconds: f64,
    pub cancelled: bool,
    pub error: String,
}

impl ScanResult {
    pub fn count(&self, speed: Speed) -> usize {
        self.blocks.iter().filter(|&&b| Speed::of(b) == speed).count()
    }

    pub fn average_mb_s(&self) -> f64 {
        let bytes = self.blocks.len() as f64 * BLOCK as f64;
        if self.seconds > 0.0 {
            bytes / self.seconds / 1e6
        } else {
            0.0
        }
    }

    /// The verdict in a sentence or two.
    pub fn summary(&self) -> String {
        if self.blocks.is_empty() {
            return if self.error.is_empty() {
                "Nothing was scanned.".into()
            } else {
                self.error.clone()
            };
        }
        let bad = self.count(Speed::Unreadable);
        let very = self.count(Speed::VerySlow);
        let slow = self.count(Speed::Slow);
        let scanned = crate::util::fmt_bytes(self.blocks.len() as u64 * BLOCK);
        let mut text = if bad > 0 {
            format!(
                "{bad} block{} of {scanned} could not be read. Files stored there may be damaged: back up your data and check the drive's health.",
                if bad == 1 { "" } else { "s" }
            )
        } else if very > 0 {
            format!(
                "Every block of {scanned} could be read, but {very} took over half a second. Very slow areas often come before read errors; keep an eye on the drive's health.",
            )
        } else if slow > 0 {
            format!(
                "Every block of {scanned} could be read; {slow} were slow (150 to 500 ms). A few can be normal on a busy or older hard disk."
            )
        } else {
            format!("Every block of {scanned} could be read without delay.")
        };
        if self.cancelled {
            text.push_str(" The scan was stopped before the end.");
        }
        text
    }
}

#[derive(Clone, Debug, Default)]
pub struct ScanProgress {
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub blocks: Vec<u16>,
    pub started: Option<Instant>,
    pub finished: Option<ScanResult>,
}

struct Aligned(*mut u8, usize);

impl Aligned {
    fn new(len: usize) -> Option<Aligned> {
        // SAFETY: fresh allocation, released in Drop.
        let p = unsafe { VirtualAlloc(None, len, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as *mut u8;
        (!p.is_null()).then_some(Aligned(p, len))
    }
}

impl Drop for Aligned {
    fn drop(&mut self) {
        // SAFETY: allocated in `new`.
        unsafe {
            let _ = VirtualFree(self.0 as *mut std::ffi::c_void, 0, MEM_RELEASE);
        }
    }
}

struct Reader(HANDLE);

impl Drop for Reader {
    fn drop(&mut self) {
        // SAFETY: opened by CreateFileW, closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Opens `path` (a `\\.\PhysicalDriveN` or a file) for reading only.
fn open_read_only(path: &str) -> Result<Reader, String> {
    let w = wide(path);
    // SAFETY: NUL-terminated path; GENERIC_READ only.
    unsafe {
        CreateFileW(
            PCWSTR(w.as_ptr()),
            0x8000_0000,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_NO_BUFFERING.0),
            HANDLE::default(),
        )
    }
    .map(Reader)
    .map_err(|e| {
        if e.code().0 as u32 == 0x8007_0005 {
            "Reading a whole drive needs administrator rights. Use \"Restart as administrator\".".to_string()
        } else {
            format!("The drive could not be opened: {}", e.message())
        }
    })
}

/// One timed read at `offset`. Returns milliseconds, or `UNREADABLE`.
fn read_block(r: &Reader, buf: &mut Aligned, offset: u64, len: usize) -> u16 {
    let mut ov = OVERLAPPED::default();
    ov.Anonymous.Anonymous.Offset = offset as u32;
    ov.Anonymous.Anonymous.OffsetHigh = (offset >> 32) as u32;
    let mut n = 0u32;
    let started = Instant::now();
    // SAFETY: a synchronous handle: the read completes before the call
    // returns; the buffer holds `len` bytes.
    let ok = unsafe {
        let slice = std::slice::from_raw_parts_mut(buf.0, len.min(buf.1));
        ReadFile(r.0, Some(slice), Some(&mut n), Some(&mut ov))
    }
    .is_ok();
    if !ok || (n as usize) < len {
        return UNREADABLE;
    }
    started.elapsed().as_millis().min(u128::from(UNREADABLE - 1)) as u16
}

/// Scans `length` bytes from `start` of `path`, read-only. `start` and
/// `length` are rounded to whole blocks. A read error is tried once more
/// before the block is marked unreadable.
pub fn scan(
    path: &str,
    drive_label: &str,
    start: u64,
    length: u64,
    stop: &AtomicBool,
    progress: &Arc<Mutex<ScanProgress>>,
) -> ScanResult {
    let start = start / BLOCK * BLOCK;
    let length = length / BLOCK * BLOCK;
    let mut result = ScanResult {
        time: crate::util::now_unix(),
        drive: drive_label.to_string(),
        start,
        length,
        ..Default::default()
    };
    let began = Instant::now();
    if let Ok(mut p) = progress.lock() {
        p.total_bytes = length;
        p.done_bytes = 0;
        p.blocks.clear();
        p.started = Some(began);
    }
    let reader = match open_read_only(path) {
        Ok(r) => r,
        Err(e) => {
            result.error = e;
            return result;
        }
    };
    let Some(mut buf) = Aligned::new(BLOCK as usize) else {
        result.error = "Not enough memory.".into();
        return result;
    };
    let count = length / BLOCK;
    for i in 0..count {
        if stop.load(Ordering::Relaxed) {
            result.cancelled = true;
            break;
        }
        let offset = start + i * BLOCK;
        let mut ms = read_block(&reader, &mut buf, offset, BLOCK as usize);
        if ms == UNREADABLE {
            ms = read_block(&reader, &mut buf, offset, BLOCK as usize);
        }
        result.blocks.push(ms);
        if let Ok(mut p) = progress.lock() {
            p.blocks.push(ms);
            p.done_bytes = (i + 1) * BLOCK;
        }
    }
    result.seconds = began.elapsed().as_secs_f64();
    result
}

/// Groups blocks into at most `cells` cells for the map, each showing the
/// worst block in it.
pub fn cells(blocks: &[u16], cells: usize) -> Vec<Speed> {
    if blocks.is_empty() || cells == 0 {
        return Vec::new();
    }
    let per = blocks.len().div_ceil(cells).max(1);
    blocks
        .chunks(per)
        .map(|c| c.iter().map(|&b| Speed::of(b)).max().unwrap_or(Speed::Fast))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_groups() {
        assert_eq!(Speed::of(0), Speed::Fast);
        assert_eq!(Speed::of(10), Speed::Normal);
        assert_eq!(Speed::of(149), Speed::Slowish);
        assert_eq!(Speed::of(150), Speed::Slow);
        assert_eq!(Speed::of(600), Speed::VerySlow);
        assert_eq!(Speed::of(UNREADABLE), Speed::Unreadable);
    }

    #[test]
    fn map_cells_keep_the_worst() {
        let blocks = vec![1, 2, 3, 600, 5, 6, UNREADABLE, 8];
        let c = cells(&blocks, 4);
        assert_eq!(c, vec![Speed::Fast, Speed::VerySlow, Speed::Fast, Speed::Unreadable]);
        assert_eq!(cells(&blocks, 100).len(), 8);
        assert!(cells(&[], 10).is_empty());
    }

    #[test]
    fn summaries() {
        let mut r = ScanResult { blocks: vec![1; 100], seconds: 1.0, ..Default::default() };
        assert!(r.summary().contains("without delay"));
        assert!((r.average_mb_s() - 104.8576).abs() < 1e-6);
        r.blocks[5] = 200;
        assert!(r.summary().contains("slow"));
        r.blocks[6] = 900;
        assert!(r.summary().contains("half a second"));
        r.blocks[7] = UNREADABLE;
        assert!(r.summary().starts_with("1 block of"));
        r.cancelled = true;
        assert!(r.summary().contains("stopped"));
        let e = ScanResult { error: "denied".into(), ..Default::default() };
        assert_eq!(e.summary(), "denied");
    }

    /// The first 16 MB of physical drive 0, read-only. Without administrator
    /// rights Windows refuses to open the drive, which must be reported as
    /// a clear message. Run with `-- --ignored`.
    #[test]
    #[ignore = "reads the start of physical drive 0 (read-only)"]
    fn live_short_range_of_drive_0() {
        let stop = AtomicBool::new(false);
        let progress = Arc::new(Mutex::new(ScanProgress::default()));
        let r = scan("\\\\.\\PhysicalDrive0", "Disk 0", 0, 16 * BLOCK, &stop, &progress);
        if r.error.is_empty() {
            assert_eq!(r.blocks.len(), 16);
            println!("live surface: {} blocks, worst {:?}, {}", r.blocks.len(), r.blocks.iter().max(), r.summary());
        } else {
            assert!(r.blocks.is_empty());
            println!("live surface: {}", r.error);
        }
    }

    /// The scan engine on a file: read-only, a short range.
    #[test]
    fn scans_a_file_read_only() {
        let dir = std::env::temp_dir().join(format!("diskforge-surface-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("blocks.bin");
        std::fs::write(&path, vec![7u8; 4 * BLOCK as usize]).unwrap();
        let before = std::fs::metadata(&path).unwrap().modified().unwrap();
        let stop = AtomicBool::new(false);
        let progress = Arc::new(Mutex::new(ScanProgress::default()));
        let r = scan(&path.to_string_lossy(), "test", BLOCK, 2 * BLOCK + 5, &stop, &progress);
        assert!(r.error.is_empty(), "{}", r.error);
        assert_eq!(r.blocks.len(), 2);
        assert_eq!(r.count(Speed::Unreadable), 0);
        assert_eq!(progress.lock().unwrap().done_bytes, 2 * BLOCK);
        // Reading past the end is reported as unreadable, not as a crash.
        let r = scan(&path.to_string_lossy(), "test", 3 * BLOCK, 2 * BLOCK, &stop, &progress);
        assert_eq!(r.blocks, vec![r.blocks[0], UNREADABLE]);
        assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), before, "nothing written");
        // A stop request ends the scan at once.
        stop.store(true, Ordering::Relaxed);
        let r = scan(&path.to_string_lossy(), "test", 0, 4 * BLOCK, &stop, &progress);
        assert!(r.cancelled && r.blocks.is_empty());
        let missing = scan("Z:\\no\\such\\file", "x", 0, BLOCK, &AtomicBool::new(false), &progress);
        assert!(!missing.error.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
