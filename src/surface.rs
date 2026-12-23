//! Read-only surface scan: reads a drive block by block and times every
//! read, to find blocks that are slow or cannot be read at all.
//!
//! The drive is opened for reading only. Nothing is ever written, so the
//! scan cannot repair, remap or damage anything; it only looks.

use crate::model::Partition;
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
    /// The drive's partitions, to say where a problem lies.
    #[serde(default)]
    pub partitions: Vec<Partition>,
}

/// Neighbouring blocks that were slow or could not be read.
#[derive(Clone, Debug, PartialEq)]
pub struct Area {
    /// First byte on the drive and the byte after the last.
    pub from: u64,
    pub to: u64,
    pub speed: Speed,
    /// The slowest block that could be read, in milliseconds.
    pub slowest_ms: Option<u16>,
    /// "D:", "EFI system partition" or "outside any partition".
    pub place: String,
}

/// The range to scan on a drive of `size` bytes: from `start_gb`, `length_gb`
/// long (0 = to the end). Whole blocks, except that the end of the drive is
/// always reached.
pub fn range(size: u64, start_gb: u32, length_gb: u32) -> (u64, u64) {
    let start = (u64::from(start_gb) * 1_000_000_000).min(size) / BLOCK * BLOCK;
    let rest = size - start;
    let length = (u64::from(length_gb) * 1_000_000_000).div_ceil(BLOCK) * BLOCK;
    (start, if length_gb == 0 { rest } else { length.min(rest) })
}

fn place(partitions: &[Partition], from: u64, to: u64) -> String {
    let mut names: Vec<String> = Vec::new();
    for p in partitions.iter().filter(|p| p.offset < to && p.offset.saturating_add(p.size) > from) {
        let name = if p.letter.is_empty() { format!("{} partition", p.kind) } else { p.letter.clone() };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    if names.is_empty() {
        "outside any partition".into()
    } else {
        names.join(", ")
    }
}

impl ScanResult {
    /// Bytes covered by the blocks so far (the last block of a drive can be
    /// shorter than the others).
    pub fn scanned_bytes(&self) -> u64 {
        (self.blocks.len() as u64 * BLOCK).min(self.length)
    }

    /// Everything slow or unreadable, in the order of the drive. Neighbours
    /// are one area; unreadable blocks are kept apart from slow ones.
    pub fn problem_areas(&self) -> Vec<Area> {
        let mut out: Vec<Area> = Vec::new();
        for (i, &ms) in self.blocks.iter().enumerate() {
            let speed = Speed::of(ms);
            if speed < Speed::Slow {
                continue;
            }
            let from = self.start + i as u64 * BLOCK;
            let to = (from + BLOCK).min(self.start + self.length);
            let bad = speed == Speed::Unreadable;
            match out.last_mut() {
                Some(a) if a.to == from && (a.speed == Speed::Unreadable) == bad => {
                    a.to = to;
                    a.speed = a.speed.max(speed);
                    a.slowest_ms = a.slowest_ms.max((!bad).then_some(ms));
                }
                _ => out.push(Area { from, to, speed, slowest_ms: (!bad).then_some(ms), place: String::new() }),
            }
        }
        for a in &mut out {
            a.place = place(&self.partitions, a.from, a.to);
        }
        out
    }

    /// The problem areas as a table for a spreadsheet.
    pub fn areas_csv(&self) -> String {
        let mut t = String::from("First byte,Last byte,Size in bytes,Result,Slowest block (ms),Where\r\n");
        for a in self.problem_areas() {
            let ms = a.slowest_ms.map(|m| m.to_string()).unwrap_or_default();
            let result = if a.speed == Speed::Unreadable { "could not be read" } else { "slow" };
            t.push_str(&format!("{},{},{},{result},{ms},\"{}\"\r\n", a.from, a.to - 1, a.to - a.from, a.place.replace('"', "\"\"")));
        }
        t
    }

    pub fn count(&self, speed: Speed) -> usize {
        self.blocks.iter().filter(|&&b| Speed::of(b) == speed).count()
    }

    pub fn average_mb_s(&self) -> f64 {
        let bytes = self.scanned_bytes() as f64;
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
        let scanned = crate::util::fmt_bytes(self.scanned_bytes());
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
        if !self.error.is_empty() {
            text.push_str(" The scan ended early.");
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

/// Errors that mean the drive itself is gone, not that a block is bad:
/// invalid handle, not ready, device not there, volume changed, media
/// changed, no media, not connected, removed, no such device.
fn drive_is_gone(code: u32) -> bool {
    matches!(code & 0xFFFF, 6 | 21 | 55 | 433 | 1006 | 1110 | 1112 | 1167 | 1617) && code >> 16 == 0x8007
}

/// One timed read at `offset`. Returns milliseconds, or the error code.
fn read_block(r: &Reader, buf: &mut Aligned, offset: u64, len: usize) -> Result<u16, u32> {
    let mut ov = OVERLAPPED::default();
    ov.Anonymous.Anonymous.Offset = offset as u32;
    ov.Anonymous.Anonymous.OffsetHigh = (offset >> 32) as u32;
    let mut n = 0u32;
    let started = Instant::now();
    // SAFETY: a synchronous handle: the read completes before the call
    // returns; the buffer holds `len` bytes.
    let read = unsafe {
        let slice = std::slice::from_raw_parts_mut(buf.0, len.min(buf.1));
        ReadFile(r.0, Some(slice), Some(&mut n), Some(&mut ov))
    };
    read.map_err(|e| e.code().0 as u32)?;
    if (n as usize) < len {
        return Err(0);
    }
    Ok(started.elapsed().as_millis().min(u128::from(UNREADABLE - 1)) as u16)
}

/// Scans `length` bytes from `start` of `path`, read-only (see [`range`]).
/// A read error is tried once more before the block is marked unreadable;
/// when the drive itself has gone, the scan ends with an error instead of
/// calling everything that is left unreadable.
pub fn scan(
    path: &str,
    drive_label: &str,
    start: u64,
    length: u64,
    stop: &AtomicBool,
    progress: &Arc<Mutex<ScanProgress>>,
) -> ScanResult {
    let start = start / BLOCK * BLOCK;
    let length = length / 512 * 512;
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
    let count = length.div_ceil(BLOCK);
    for i in 0..count {
        if stop.load(Ordering::Relaxed) {
            result.cancelled = true;
            break;
        }
        let offset = start + i * BLOCK;
        let len = BLOCK.min(start + length - offset) as usize;
        let read = read_block(&reader, &mut buf, offset, len).or_else(|_| read_block(&reader, &mut buf, offset, len));
        let ms = match read {
            Ok(ms) => ms,
            Err(code) if drive_is_gone(code) => {
                result.error = "The drive was disconnected or stopped answering, so the scan ended there. Connect it again and start a new scan from that position.".into();
                break;
            }
            Err(_) => UNREADABLE,
        };
        result.blocks.push(ms);
        if let Ok(mut p) = progress.lock() {
            p.blocks.push(ms);
            p.done_bytes = ((i + 1) * BLOCK).min(length);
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
    fn a_missing_drive_is_not_a_bad_block() {
        // Not connected, no such device, not ready.
        for code in [0x8007_048F, 0x8007_01B1, 0x8007_0015] {
            assert!(drive_is_gone(code), "{code:x}");
        }
        // CRC error, I/O device error, sector not found, end of file.
        for code in [0x8007_0017, 0x8007_045D, 0x8007_001B, 0x8007_0026, 0] {
            assert!(!drive_is_gone(code), "{code:x}");
        }
    }

    #[test]
    fn the_range_reaches_the_end_of_the_drive() {
        let size = 500_107_862_016;
        assert_eq!(range(size, 0, 0), (0, size));
        let (start, length) = range(size, 499, 10);
        assert_eq!((start % BLOCK, start + length), (0, size));
        let (start, length) = range(size, 3, 1);
        assert!(start <= 3_000_000_000 && start + length >= 4_000_000_000);
        assert_eq!((start % BLOCK, length % BLOCK), (0, 0));
        assert_eq!(range(size, 900, 1).1, size % BLOCK, "a start past the end");
        assert_eq!(range(0, 0, 0), (0, 0));
    }

    #[test]
    fn problem_areas_say_where_they_are() {
        let part = |letter: &str, kind: &str, offset, size| Partition { letter: letter.into(), kind: kind.into(), offset, size, ..Default::default() };
        let mut blocks = vec![1u16; 10];
        blocks[2] = 200;
        blocks[3] = 700;
        blocks[4] = UNREADABLE;
        blocks[5] = UNREADABLE;
        blocks[9] = 600;
        let r = ScanResult {
            start: 10 * BLOCK,
            length: 9 * BLOCK + 512,
            blocks,
            partitions: vec![part("D:", "Basic data", 0, 14 * BLOCK), part("", "Recovery", 14 * BLOCK, 2 * BLOCK)],
            ..Default::default()
        };
        let a = r.problem_areas();
        assert_eq!(a.len(), 3);
        assert_eq!((a[0].from, a[0].to, a[0].speed, a[0].slowest_ms), (12 * BLOCK, 14 * BLOCK, Speed::VerySlow, Some(700)));
        assert_eq!(a[0].place, "D:");
        assert_eq!((a[1].speed, a[1].slowest_ms, a[1].place.as_str()), (Speed::Unreadable, None, "Recovery partition"));
        assert_eq!((a[2].to - a[2].from, a[2].place.as_str()), (512, "outside any partition"));
        let csv = r.areas_csv();
        assert_eq!(csv.lines().count(), 4);
        assert!(csv.contains(",could not be read,,\"Recovery partition\""), "{csv}");
        assert!(ScanResult { blocks: vec![1; 5], length: 5 * BLOCK, ..Default::default() }.problem_areas().is_empty());
    }

    #[test]
    fn summaries() {
        let mut r = ScanResult { blocks: vec![1; 100], length: 100 * BLOCK, seconds: 1.0, ..Default::default() };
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
        // The end of a drive that is not a whole number of blocks is read too.
        let odd = dir.join("odd.bin");
        std::fs::write(&odd, vec![7u8; BLOCK as usize + 4096]).unwrap();
        let r = scan(&odd.to_string_lossy(), "test", 0, BLOCK + 4096, &stop, &progress);
        assert_eq!((r.blocks.len(), r.count(Speed::Unreadable), r.scanned_bytes()), (2, 0, BLOCK + 4096));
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
