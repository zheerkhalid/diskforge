//! Performance test: sequential and random reads and writes on a temporary
//! file, with the system cache switched off (unbuffered, write-through I/O).
//!
//! The only file ever written is the test file in a new folder DiskForge
//! creates for it; both are removed afterwards (the file is also marked
//! "delete on close", so it disappears even if the program is ended).

use crate::model::{Drive, DriveKind};
use crate::util::{fmt_count, now_unix, wide};
use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, BOOL, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetDiskFreeSpaceExW, GetDriveTypeW, ReadFile, SetEndOfFile, SetFilePointerEx,
    WriteFile, CREATE_NEW, FILE_BEGIN, FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_DELETE_ON_CLOSE,
    FILE_FLAG_NO_BUFFERING, FILE_FLAG_OVERLAPPED, FILE_FLAG_WRITE_THROUGH, FILE_SHARE_MODE,
};
use windows::Win32::System::Memory::{VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE};
use windows::Win32::System::Threading::{CreateEventW, WaitForMultipleObjects, WaitForSingleObject, INFINITE};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

/// The largest test file DiskForge will create, in MiB.
pub const MAX_SIZE_MB: u32 = 4096;
/// Free space that must stay free besides the test file.
pub const SPARE_BYTES: u64 = 1 << 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pattern {
    Sequential,
    Random,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Op {
    Read,
    Write,
}

impl Op {
    pub fn label(self) -> &'static str {
        match self {
            Op::Read => "Read",
            Op::Write => "Write",
        }
    }
}

/// One kind of test: pattern, block size, queue depth and threads.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TestSpec {
    pub pattern: Pattern,
    pub block: u32,
    pub queue: u32,
    pub threads: u32,
}

impl TestSpec {
    pub fn seq(queue: u32) -> TestSpec {
        TestSpec { pattern: Pattern::Sequential, block: 1 << 20, queue, threads: 1 }
    }

    pub fn rnd(queue: u32, threads: u32) -> TestSpec {
        TestSpec { pattern: Pattern::Random, block: 4096, queue, threads }
    }

    /// "Sequential 1 MiB, queue 8, 1 thread".
    pub fn label(&self) -> String {
        let block = if self.block >= 1 << 20 {
            format!("{} MiB", self.block >> 20)
        } else {
            format!("{} KiB", self.block >> 10)
        };
        format!(
            "{} {block}, queue {}, {} thread{}",
            match self.pattern {
                Pattern::Sequential => "Sequential",
                Pattern::Random => "Random",
            },
            self.queue,
            self.threads,
            if self.threads == 1 { "" } else { "s" }
        )
    }

    /// "SEQ 1M Q8T1": the compact form used in tables.
    pub fn short(&self) -> String {
        let block = if self.block >= 1 << 20 {
            format!("{}M", self.block >> 20)
        } else {
            format!("{}K", self.block >> 10)
        };
        format!(
            "{} {block} Q{}T{}",
            match self.pattern {
                Pattern::Sequential => "SEQ",
                Pattern::Random => "RND",
            },
            self.queue,
            self.threads
        )
    }
}

/// The standard set: what a drive does for large files, for many requests
/// at once, and for single small requests (what makes a PC feel quick).
pub fn standard_tests(random_queue: u32, random_threads: u32) -> Vec<TestSpec> {
    vec![
        TestSpec::seq(8),
        TestSpec::seq(1),
        TestSpec::rnd(random_queue.clamp(1, 64), random_threads.clamp(1, 16)),
        TestSpec::rnd(1, 1),
    ]
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TestResult {
    pub spec: Option<TestSpec>,
    pub op: Option<Op>,
    pub bytes_per_s: f64,
    pub iops: f64,
    pub avg_us: f64,
    pub p50_us: f64,
    pub p99_us: f64,
    pub p999_us: f64,
    pub ios: u64,
    /// In words, compared with what this kind of drive usually does.
    pub verdict: String,
}

impl TestResult {
    pub fn mb_s(&self) -> f64 {
        self.bytes_per_s / 1e6
    }
}

/// One complete run.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BenchRun {
    pub time: u64,
    pub letter: String,
    /// "Disk 1 · Contoso X1" (no serial number).
    pub drive: String,
    /// What the drive was compared with: "NVMe SSD on PCIe 4.0".
    pub class: String,
    pub size_mb: u32,
    pub seconds: u32,
    pub results: Vec<TestResult>,
    pub summary: String,
    pub cancelled: bool,
    pub error: String,
}

impl BenchRun {
    pub fn find(&self, spec: &TestSpec, op: Op) -> Option<&TestResult> {
        self.results
            .iter()
            .find(|r| r.spec.as_ref() == Some(spec) && r.op == Some(op))
    }
}

/// Where the run stands, for the progress bar.
#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub stage: String,
    pub done: f32,
    pub results: Vec<TestResult>,
    pub finished: Option<BenchRun>,
}

// ----------------------------------------------------------------------------------
// What to expect
// ----------------------------------------------------------------------------------

/// Typical results (MB/s) for a class of drive: (low, high) for sequential
/// read and write at queue 8, and random 4 KiB read and write at queue 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Expect {
    pub seq_read: (f64, f64),
    pub seq_write: (f64, f64),
    pub rnd_read: (f64, f64),
    pub rnd_write: (f64, f64),
}

/// The class a drive is compared with, and what that class usually does.
pub fn expectations(d: &Drive) -> (String, Option<Expect>) {
    let link = d.link.as_str();
    if d.kind == DriveKind::Nvme {
        let (class, e) = if link.contains("PCIe 5") {
            ("NVMe SSD on PCIe 5.0", Expect { seq_read: (9000.0, 14_500.0), seq_write: (7000.0, 13_000.0), rnd_read: (60.0, 110.0), rnd_write: (150.0, 400.0) })
        } else if link.contains("PCIe 4") {
            ("NVMe SSD on PCIe 4.0", Expect { seq_read: (3500.0, 7500.0), seq_write: (2500.0, 7000.0), rnd_read: (45.0, 100.0), rnd_write: (120.0, 350.0) })
        } else if link.contains("PCIe 3") {
            ("NVMe SSD on PCIe 3.0", Expect { seq_read: (1500.0, 3600.0), seq_write: (1000.0, 3300.0), rnd_read: (35.0, 90.0), rnd_write: (100.0, 300.0) })
        } else {
            ("NVMe SSD", Expect { seq_read: (1500.0, 7500.0), seq_write: (1000.0, 7000.0), rnd_read: (35.0, 100.0), rnd_write: (100.0, 350.0) })
        };
        return (class.into(), Some(e));
    }
    match (d.bus.as_str(), d.media.as_str()) {
        ("SATA" | "ATA", "SSD") => (
            "SATA SSD".into(),
            Some(Expect { seq_read: (450.0, 565.0), seq_write: (380.0, 535.0), rnd_read: (20.0, 60.0), rnd_write: (50.0, 160.0) }),
        ),
        ("SATA" | "ATA", "HDD") => (
            "hard disk".into(),
            Some(Expect { seq_read: (80.0, 290.0), seq_write: (80.0, 280.0), rnd_read: (0.3, 2.0), rnd_write: (0.8, 4.0) }),
        ),
        ("USB", "HDD") => (
            "USB hard disk".into(),
            Some(Expect { seq_read: (80.0, 250.0), seq_write: (80.0, 240.0), rnd_read: (0.3, 2.0), rnd_write: (0.5, 4.0) }),
        ),
        ("USB", "SSD") => (
            "USB SSD".into(),
            Some(Expect { seq_read: (350.0, 2100.0), seq_write: (300.0, 2000.0), rnd_read: (8.0, 60.0), rnd_write: (15.0, 150.0) }),
        ),
        ("USB", _) => ("USB drive".into(), None),
        ("SD" | "MMC", _) => ("memory card".into(), None),
        _ => (d.type_label(), None),
    }
}

/// "a SATA SSD", "an NVMe SSD".
pub fn with_article(class: &str) -> String {
    let an = class.starts_with("NVMe") || class.starts_with(['a', 'e', 'i', 'o', 'u']);
    format!("{} {class}", if an { "an" } else { "a" })
}

fn judge(value: f64, range: (f64, f64), class: &str) -> String {
    let (lo, hi) = range;
    let a = if with_article(class).starts_with("an ") { "an" } else { "a" };
    if value < lo * 0.6 {
        format!("well below what {a} {class} usually does ({lo:.0} to {hi:.0} MB/s)")
    } else if value < lo * 0.9 {
        format!("a bit below what {a} {class} usually does ({lo:.0} to {hi:.0} MB/s)")
    } else if value > hi * 1.15 {
        format!("faster than {a} {class} usually is; part of the test may have been served from the drive's cache")
    } else {
        format!("normal for {a} {class}")
    }
}

/// Adds the plain-language verdicts to the results and writes the summary.
pub fn explain(run: &mut BenchRun, drive: Option<&Drive>) {
    let (class, expect) = match drive {
        Some(d) => expectations(d),
        None => (String::new(), None),
    };
    run.class = class.clone();
    for r in &mut run.results {
        let (Some(spec), Some(op)) = (r.spec.clone(), r.op) else { continue };
        let range = expect.and_then(|e| match (spec.pattern, spec.queue, op) {
            (Pattern::Sequential, q, Op::Read) if q >= 4 => Some(e.seq_read),
            (Pattern::Sequential, q, Op::Write) if q >= 4 => Some(e.seq_write),
            (Pattern::Random, 1, Op::Read) if spec.threads == 1 => Some(e.rnd_read),
            (Pattern::Random, 1, Op::Write) if spec.threads == 1 => Some(e.rnd_write),
            _ => None,
        });
        r.verdict = match range {
            Some(range) => judge(r.mb_s(), range, &class),
            // The tests without a typical range are explained by their label.
            None => String::new(),
        };
    }
    let mut lines: Vec<String> = Vec::new();
    let seq = run.find(&TestSpec::seq(8), Op::Read).map(|r| r.mb_s());
    let rnd = run.find(&TestSpec::rnd(1, 1), Op::Read).map(|r| r.mb_s());
    if let (Some(e), Some(s)) = (expect, seq) {
        let (lo, hi) = e.seq_read;
        lines.push(if s < lo * 0.6 {
            format!("Large-file reading is well below what {} usually manages. Check that the drive is not nearly full, too hot, or connected through a slow port or cable.", with_article(&class))
        } else if s < lo * 0.9 {
            format!("Large-file reading is a little below a typical {class}.")
        } else if s > hi * 1.15 {
            format!("Large-file reading is faster than a typical {class}: part of the test fitted in the drive's cache.")
        } else {
            format!("Large-file reading is what you would expect from a good {class}.")
        });
    }
    if let Some(r) = rnd {
        lines.push(if r >= 30.0 {
            "Small random reads are quick: Windows and apps will start fast.".to_string()
        } else if r >= 8.0 {
            "Small random reads are decent; a modern SSD is faster.".to_string()
        } else {
            "Small random reads are slow, as on a hard disk: Windows and apps start slowly from this drive.".to_string()
        });
    }
    if let Some(d) = drive {
        if d.link_below_max() {
            lines.push(format!(
                "The drive is connected at {} although it supports {}: it may be in a slower slot or port.",
                d.link, d.link_max
            ));
        }
    }
    if run.size_mb <= 256 {
        lines.push(format!(
            "The test file was {} MiB. A larger file measures sustained speed better; small files mostly show the drive's fast cache.",
            run.size_mb
        ));
    }
    run.summary = lines.join(" ");
}

// ----------------------------------------------------------------------------------
// Engine
// ----------------------------------------------------------------------------------

/// Page-aligned memory (unbuffered I/O needs sector-aligned buffers).
struct Aligned {
    ptr: *mut u8,
    len: usize,
}

// SAFETY: the memory is owned by this value and only reached through it.
unsafe impl Send for Aligned {}

impl Aligned {
    fn new(len: usize) -> Option<Aligned> {
        // SAFETY: a fresh allocation; released in Drop.
        let ptr = unsafe { VirtualAlloc(None, len, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as *mut u8;
        (!ptr.is_null()).then_some(Aligned { ptr, len })
    }

    fn slice(&mut self) -> &mut [u8] {
        // SAFETY: `len` bytes were allocated at `ptr`.
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}

impl Drop for Aligned {
    fn drop(&mut self) {
        // SAFETY: allocated by VirtualAlloc in `new`.
        unsafe {
            let _ = VirtualFree(self.ptr as *mut c_void, 0, MEM_RELEASE);
        }
    }
}

struct Event(HANDLE);

impl Event {
    fn new() -> Option<Event> {
        // SAFETY: an unnamed manual-reset event, closed in Drop.
        unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.ok().map(Event)
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: created in `new`, closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct File(HANDLE);

// SAFETY: a kernel handle; overlapped I/O on it may come from any thread.
unsafe impl Send for File {}
unsafe impl Sync for File {}

impl Drop for File {
    fn drop(&mut self) {
        // SAFETY: opened by CreateFileW, closed once (this also deletes the
        // test file, which was opened with "delete on close").
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

const ERROR_IO_PENDING: i32 = 0x8007_03E5u32 as i32;

fn set_offset(ov: &mut OVERLAPPED, offset: u64) {
    ov.Anonymous.Anonymous.Offset = offset as u32;
    ov.Anonymous.Anonymous.OffsetHigh = (offset >> 32) as u32;
}

/// Starts one overlapped read or write. Ok(true) when it is pending.
fn start(file: HANDLE, op: Op, buf: &mut Aligned, ov: *mut OVERLAPPED) -> Result<bool, String> {
    // SAFETY: the buffer and the OVERLAPPED stay alive and unmoved until the
    // request has completed (the callers wait for every pending request).
    let r = unsafe {
        match op {
            Op::Read => ReadFile(file, Some(buf.slice()), None, Some(ov)),
            Op::Write => WriteFile(file, Some(buf.slice()), None, Some(ov)),
        }
    };
    match r {
        Ok(()) => Ok(false),
        Err(e) if e.code().0 == ERROR_IO_PENDING => Ok(true),
        Err(e) => Err(e.message().to_string()),
    }
}

/// One request, waited for.
fn blocking_io(file: HANDLE, op: Op, buf: &mut Aligned, offset: u64) -> Result<(), String> {
    let event = Event::new().ok_or("Could not create an event.")?;
    let mut ov = Box::new(OVERLAPPED { hEvent: event.0, ..Default::default() });
    set_offset(&mut ov, offset);
    let ovp: *mut OVERLAPPED = &mut *ov;
    start(file, op, buf, ovp)?;
    let mut n = 0u32;
    // SAFETY: waits for the request just started on the same OVERLAPPED.
    unsafe { GetOverlappedResult(file, ovp, &mut n, BOOL::from(true)) }.map_err(|e| e.message().to_string())?;
    if n as usize != buf.len {
        return Err("The drive transferred less data than asked.".into());
    }
    Ok(())
}

struct Slot {
    ov: Box<OVERLAPPED>,
    event: Event,
    buf: Aligned,
    started: Instant,
    pending: bool,
}

#[derive(Default)]
struct WorkerResult {
    ios: u64,
    bytes: u64,
    latencies: Vec<u32>,
    error: Option<String>,
}

fn xorshift(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

fn fill_random(buf: &mut [u8], seed: u64) {
    let mut s = seed | 1;
    for chunk in buf.chunks_mut(8) {
        let v = xorshift(&mut s).to_le_bytes();
        chunk.copy_from_slice(&v[..chunk.len()]);
    }
}

/// One thread of a test: keeps `queue` requests in flight until the deadline.
#[allow(clippy::too_many_arguments)]
fn worker(
    file: &File,
    op: Op,
    spec: &TestSpec,
    region: (u64, u64),
    deadline: Instant,
    stop: &AtomicBool,
    seed: u64,
) -> WorkerResult {
    let mut out = WorkerResult::default();
    let block = u64::from(spec.block);
    let (start_at, len) = region;
    let blocks = (len / block).max(1);
    let mut rng = seed | 1;
    let mut cursor = 0u64;
    let mut next_offset = |rng: &mut u64| -> u64 {
        let i = match spec.pattern {
            Pattern::Sequential => {
                let i = cursor % blocks;
                cursor += 1;
                i
            }
            Pattern::Random => xorshift(rng) % blocks,
        };
        start_at + i * block
    };
    let mut slots: Vec<Slot> = Vec::new();
    for i in 0..spec.queue.clamp(1, 64) {
        let (Some(event), Some(mut buf)) = (Event::new(), Aligned::new(spec.block as usize)) else {
            out.error = Some("Not enough memory for the test buffers.".into());
            break;
        };
        if op == Op::Write {
            fill_random(buf.slice(), seed ^ (u64::from(i) << 32) ^ 0x9E37_79B9);
        }
        let ov = Box::new(OVERLAPPED { hEvent: event.0, ..Default::default() });
        slots.push(Slot { ov, event, buf, started: Instant::now(), pending: false });
    }
    if out.error.is_some() || slots.is_empty() {
        return out;
    }
    out.latencies.reserve(1 << 16);
    let issue = |slot: &mut Slot, offset: u64| -> Result<(), String> {
        set_offset(&mut slot.ov, offset);
        slot.started = Instant::now();
        let ovp: *mut OVERLAPPED = &mut *slot.ov;
        start(file.0, op, &mut slot.buf, ovp)?;
        // Completed at once or pending: either way the event is signalled
        // when it is done, and GetOverlappedResult reports it.
        slot.pending = true;
        Ok(())
    };
    for slot in slots.iter_mut() {
        let o = next_offset(&mut rng);
        if let Err(e) = issue(slot, o) {
            out.error = Some(e);
            break;
        }
    }
    let handles: Vec<HANDLE> = slots.iter().map(|s| s.event.0).collect();
    while out.error.is_none() {
        // SAFETY: waiting on events owned by the slots.
        let w = unsafe { WaitForMultipleObjects(&handles, BOOL::from(false), 1000) };
        let i = w.0.wrapping_sub(WAIT_OBJECT_0.0) as usize;
        if i >= slots.len() {
            if Instant::now() >= deadline || stop.load(Ordering::Relaxed) {
                break;
            }
            continue;
        }
        let slot = &mut slots[i];
        let mut n = 0u32;
        let ovp: *const OVERLAPPED = &*slot.ov;
        // SAFETY: the request on this OVERLAPPED has signalled completion.
        let r = unsafe { GetOverlappedResult(file.0, ovp, &mut n, BOOL::from(false)) };
        slot.pending = false;
        // SAFETY: resetting our own event before the next request.
        unsafe {
            let _ = windows::Win32::System::Threading::ResetEvent(slot.event.0);
        }
        match r {
            Ok(()) => {
                out.ios += 1;
                out.bytes += u64::from(n);
                if out.latencies.len() < 4_000_000 {
                    out.latencies.push(slot.started.elapsed().as_micros().min(u32::MAX as u128) as u32);
                }
            }
            Err(e) => {
                out.error = Some(e.message().to_string());
                break;
            }
        }
        if Instant::now() >= deadline || stop.load(Ordering::Relaxed) {
            break;
        }
        let o = next_offset(&mut rng);
        if let Err(e) = issue(slot, o) {
            out.error = Some(e);
            break;
        }
    }
    // Every request still in flight must finish before its buffer is freed.
    for slot in slots.iter_mut().filter(|s| s.pending) {
        let ovp: *const OVERLAPPED = &*slot.ov;
        let mut n = 0u32;
        // SAFETY: waits for our own outstanding request.
        unsafe {
            let _ = GetOverlappedResult(file.0, ovp, &mut n, BOOL::from(true));
        }
        slot.pending = false;
    }
    out
}

fn percentile(sorted: &[u32], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let i = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    f64::from(sorted[i.min(sorted.len() - 1)])
}

/// Summarises the raw numbers of one test.
pub fn summarise(spec: &TestSpec, op: Op, ios: u64, bytes: u64, seconds: f64, mut latencies: Vec<u32>) -> TestResult {
    latencies.sort_unstable();
    let avg = if latencies.is_empty() {
        0.0
    } else {
        latencies.iter().map(|&v| f64::from(v)).sum::<f64>() / latencies.len() as f64
    };
    let seconds = seconds.max(1e-6);
    TestResult {
        spec: Some(spec.clone()),
        op: Some(op),
        bytes_per_s: bytes as f64 / seconds,
        iops: ios as f64 / seconds,
        avg_us: avg,
        p50_us: percentile(&latencies, 0.50),
        p99_us: percentile(&latencies, 0.99),
        p999_us: percentile(&latencies, 0.999),
        ios,
        verdict: String::new(),
    }
}

/// Free bytes on the volume of `dir`.
pub fn free_bytes(dir: &Path) -> Option<u64> {
    let w = wide(&dir.to_string_lossy());
    let mut free = 0u64;
    // SAFETY: NUL-terminated path, plain out-parameter.
    unsafe { GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

/// The start of the name of every test folder.
const FOLDER_PREFIX: &str = "DiskForge benchmark ";

/// Removes empty test folders left behind by a run that was ended before it
/// could tidy up (the test file itself is deleted by Windows when the
/// program ends). Only empty folders with DiskForge's own name are removed.
pub fn remove_stale_folders(parent: &Path) {
    let Ok(entries) = std::fs::read_dir(parent) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with(FOLDER_PREFIX) && e.file_type().is_ok_and(|t| t.is_dir()) {
            // `remove_dir` refuses folders that are not empty.
            let _ = std::fs::remove_dir(e.path());
        }
    }
}

/// The folder the test file goes into, on the volume `letter` ("D:"):
/// a new folder at the root, or in the user's temporary folder when that is
/// on the same volume (the root of the system drive needs administrator
/// rights).
pub fn test_folder(letter: &str) -> Result<PathBuf, String> {
    let letter = letter.trim().to_ascii_uppercase();
    if !(letter.len() == 2 && letter.ends_with(':') && letter.as_bytes()[0].is_ascii_alphabetic()) {
        return Err("Choose a drive letter for the test.".into());
    }
    if crate::sys::is_demo() {
        return Err("Demo mode: the speed test does not run, and nothing is written.".into());
    }
    let root = format!("{letter}\\");
    let w = wide(&root);
    // SAFETY: NUL-terminated string.
    let kind = unsafe { GetDriveTypeW(PCWSTR(w.as_ptr())) };
    if kind != 2 && kind != 3 {
        return Err(format!("{letter} is not a local drive that can be tested."));
    }
    let name = format!("{FOLDER_PREFIX}{}-{}", std::process::id(), now_unix());
    remove_stale_folders(Path::new(&root));
    let at_root = PathBuf::from(&root).join(&name);
    if std::fs::create_dir(&at_root).is_ok() {
        return Ok(at_root);
    }
    let temp = std::env::temp_dir();
    if temp.to_string_lossy().to_ascii_uppercase().starts_with(&letter) {
        remove_stale_folders(&temp);
        let p = temp.join(&name);
        std::fs::create_dir(&p).map_err(|e| format!("Could not create the test folder: {e}"))?;
        return Ok(p);
    }
    Err(format!("DiskForge may not create a test folder on {letter}. Try another drive, or restart as administrator."))
}

/// Runs the tests on a new test file in `folder` (which this run owns and
/// removes when done). Progress and the finished run go to `progress`.
pub fn run(
    folder: &Path,
    size_mb: u32,
    seconds: u32,
    tests: &[TestSpec],
    stop: &AtomicBool,
    progress: &Arc<Mutex<Progress>>,
) -> BenchRun {
    let mut result = BenchRun {
        time: now_unix(),
        size_mb,
        seconds,
        ..Default::default()
    };
    let r = run_inner(folder, size_mb, seconds, tests, stop, progress, &mut result);
    if let Err(e) = r {
        result.error = e;
    }
    result.cancelled = stop.load(Ordering::Relaxed);
    // The file is gone with its handle; the folder is removed only if empty.
    let _ = std::fs::remove_dir(folder);
    result
}

fn set_stage(progress: &Arc<Mutex<Progress>>, stage: String, done: f32) {
    if let Ok(mut p) = progress.lock() {
        p.stage = stage;
        p.done = done.clamp(0.0, 1.0);
    }
}

#[allow(clippy::too_many_arguments)]
fn run_inner(
    folder: &Path,
    size_mb: u32,
    seconds: u32,
    tests: &[TestSpec],
    stop: &AtomicBool,
    progress: &Arc<Mutex<Progress>>,
    result: &mut BenchRun,
) -> Result<(), String> {
    let size_mb = size_mb.clamp(16, MAX_SIZE_MB);
    let size = u64::from(size_mb) << 20;
    let free = free_bytes(folder).unwrap_or(0);
    if free < size + SPARE_BYTES {
        return Err(format!(
            "Not enough free space: the test needs {} MB plus 1 GB to spare.",
            fmt_count(u64::from(size_mb))
        ));
    }
    let path = folder.join("diskforge-test.tmp");
    let w = wide(&path.to_string_lossy());
    // SAFETY: NUL-terminated path; the handle is owned by `File`.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(w.as_ptr()),
            0x8000_0000 | 0x4000_0000,
            FILE_SHARE_MODE(0),
            None,
            CREATE_NEW,
            FILE_FLAGS_AND_ATTRIBUTES(
                FILE_FLAG_NO_BUFFERING.0 | FILE_FLAG_WRITE_THROUGH.0 | FILE_FLAG_OVERLAPPED.0 | FILE_FLAG_DELETE_ON_CLOSE.0,
            ),
            HANDLE::default(),
        )
    }
    .map_err(|e| format!("Could not create the test file: {}", e.message()))?;
    let file = File(handle);

    // Set the size, then fill the file with random data: drives may answer
    // reads of never-written areas without touching the flash.
    // SAFETY: plain calls on our own handle.
    unsafe {
        SetFilePointerEx(file.0, size as i64, None, FILE_BEGIN).map_err(|e| e.message().to_string())?;
        SetEndOfFile(file.0).map_err(|e| e.message().to_string())?;
    }
    let chunk = 1usize << 20;
    let mut buf = Aligned::new(chunk).ok_or("Not enough memory.")?;
    let mut offset = 0u64;
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    while offset < size {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        fill_random(buf.slice(), xorshift(&mut seed));
        blocking_io(file.0, Op::Write, &mut buf, offset)?;
        offset += chunk as u64;
        set_stage(progress, "Preparing the test file".into(), offset as f32 / size as f32 * 0.1);
    }
    drop(buf);

    let total = tests.len() * 2;
    let mut step = 0usize;
    for op in [Op::Read, Op::Write] {
        for spec in tests {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            step += 1;
            set_stage(progress, format!("{} · {}", op.label(), spec.label()), 0.1 + 0.9 * (step - 1) as f32 / total as f32);
            // A short pause lets the drive settle between tests.
            std::thread::sleep(Duration::from_millis(300));
            let threads = spec.threads.clamp(1, 16) as u64;
            let region_len = (size / threads) / u64::from(spec.block) * u64::from(spec.block);
            let started = Instant::now();
            let deadline = started + Duration::from_secs(u64::from(seconds.clamp(1, 60)));
            let outs: Vec<WorkerResult> = std::thread::scope(|scope| {
                let handles: Vec<_> = (0..threads)
                    .map(|t| {
                        let file = &file;
                        let spec = spec.clone();
                        scope.spawn(move || {
                            // Sequential threads get their own part of the file;
                            // random ones roam the whole file.
                            let region = match spec.pattern {
                                Pattern::Sequential => (t * region_len, region_len),
                                Pattern::Random => (0, size),
                            };
                            worker(file, op, &spec, region, deadline, stop, 0xA076_1D64_78BD_642F ^ ((t + 1) * 0x9E37))
                        })
                    })
                    .collect();
                // Report progress while the threads work.
                while handles.iter().any(|h| !h.is_finished()) {
                    let f = (started.elapsed().as_secs_f32() / seconds.max(1) as f32).min(1.0);
                    set_stage(progress, format!("{} · {}", op.label(), spec.label()), 0.1 + 0.9 * ((step - 1) as f32 + f) / total as f32);
                    std::thread::sleep(Duration::from_millis(100));
                }
                handles.into_iter().map(|h| h.join().unwrap_or_default()).collect()
            });
            let elapsed = started.elapsed().as_secs_f64();
            if let Some(e) = outs.iter().find_map(|o| o.error.clone()) {
                return Err(format!("The test stopped with an error: {e}"));
            }
            let ios = outs.iter().map(|o| o.ios).sum();
            let bytes = outs.iter().map(|o| o.bytes).sum();
            let latencies: Vec<u32> = outs.into_iter().flat_map(|o| o.latencies).collect();
            let r = summarise(spec, op, ios, bytes, elapsed, latencies);
            if let Ok(mut p) = progress.lock() {
                p.results.push(r.clone());
            }
            result.results.push(r);
        }
    }
    set_stage(progress, "Done".into(), 1.0);
    Ok(())
}

/// Waits for an event (used by tests of the helpers).
#[allow(dead_code)]
fn wait(h: HANDLE) {
    // SAFETY: a valid event handle.
    unsafe {
        let _ = WaitForSingleObject(h, INFINITE);
    }
}

/// Stops pending requests on a handle (not used in normal runs, which let
/// requests finish).
#[allow(dead_code)]
fn cancel(file: HANDLE) {
    // SAFETY: cancels our own requests only.
    unsafe {
        let _ = CancelIoEx(file, None);
    }
}

// ----------------------------------------------------------------------------------
// Saved runs and export
// ----------------------------------------------------------------------------------

pub fn runs_path() -> PathBuf {
    crate::sys::app_dir().join("benchmarks.json")
}

pub fn load_runs(path: &Path) -> Vec<BenchRun> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save_runs(path: &Path, runs: &[BenchRun]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let start = runs.len().saturating_sub(100);
    let text = serde_json::to_string_pretty(&runs[start..]).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| format!("Could not save the results: {e}"))
}

/// A run as plain text (also what "Copy" puts on the clipboard).
pub fn run_text(run: &BenchRun) -> String {
    let mut t = format!("DiskForge performance test, {}\n", crate::util::local_datetime(run.time));
    match (run.drive.is_empty(), run.letter.is_empty()) {
        (false, false) => t.push_str(&format!("Drive: {} ({})\n", run.drive, run.letter)),
        (true, false) => t.push_str(&format!("Drive: {}\n", run.letter)),
        (false, true) => t.push_str(&format!("Drive: {}\n", run.drive)),
        (true, true) => {}
    }
    t.push_str(&format!("Test file: {} MiB, {} s per test\n\n", run.size_mb, run.seconds));
    t.push_str(&format!("{:<18} {:>6} {:>12} {:>12} {:>10} {:>10}\n", "Test", "", "MB/s", "IOPS", "avg µs", "99% µs"));
    for r in &run.results {
        let (Some(spec), Some(op)) = (&r.spec, r.op) else { continue };
        t.push_str(&format!(
            "{:<18} {:>6} {:>12.1} {:>12.0} {:>10.0} {:>10.0}\n",
            spec.short(),
            op.label(),
            r.mb_s(),
            r.iops,
            r.avg_us,
            r.p99_us
        ));
    }
    if !run.summary.is_empty() {
        t.push('\n');
        t.push_str(&run.summary);
        t.push('\n');
    }
    if !run.error.is_empty() {
        t.push_str(&format!("\nError: {}\n", run.error));
    }
    t
}

pub fn run_csv(run: &BenchRun) -> String {
    let mut t = String::from("test,operation,block_bytes,queue,threads,mb_per_s,iops,avg_us,p50_us,p99_us,p999_us\n");
    for r in &run.results {
        let (Some(spec), Some(op)) = (&r.spec, r.op) else { continue };
        t.push_str(&format!(
            "{},{},{},{},{},{:.2},{:.0},{:.1},{:.1},{:.1},{:.1}\n",
            spec.short(),
            op.label(),
            spec.block,
            spec.queue,
            spec.threads,
            r.mb_s(),
            r.iops,
            r.avg_us,
            r.p50_us,
            r.p99_us,
            r.p999_us
        ));
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        assert_eq!(TestSpec::seq(8).short(), "SEQ 1M Q8T1");
        assert_eq!(TestSpec::rnd(32, 4).short(), "RND 4K Q32T4");
        assert_eq!(TestSpec::rnd(1, 1).label(), "Random 4 KiB, queue 1, 1 thread");
        assert_eq!(standard_tests(32, 1).len(), 4);
        assert_eq!(standard_tests(900, 0)[2], TestSpec::rnd(64, 1));
    }

    #[test]
    fn statistics() {
        let lat: Vec<u32> = (1..=1000).rev().collect();
        let r = summarise(&TestSpec::rnd(1, 1), Op::Read, 1000, 4_096_000, 2.0, lat);
        assert_eq!(r.iops, 500.0);
        assert!((r.mb_s() - 2.048).abs() < 1e-9);
        assert!((r.avg_us - 500.5).abs() < 1e-9);
        assert_eq!(r.p50_us, 501.0);
        assert_eq!(r.p99_us, 990.0);
        let empty = summarise(&TestSpec::seq(1), Op::Write, 0, 0, 0.0, Vec::new());
        assert_eq!((empty.mb_s(), empty.p99_us), (0.0, 0.0));
    }

    fn nvme(link: &str) -> Drive {
        Drive { kind: DriveKind::Nvme, bus: "NVMe".into(), media: "SSD".into(), link: link.into(), ..Default::default() }
    }

    fn result(spec: TestSpec, op: Op, mb: f64) -> TestResult {
        TestResult { spec: Some(spec), op: Some(op), bytes_per_s: mb * 1e6, ..Default::default() }
    }

    #[test]
    fn results_are_explained() {
        let mut run = BenchRun {
            size_mb: 1024,
            results: vec![
                result(TestSpec::seq(8), Op::Read, 3400.0),
                result(TestSpec::seq(8), Op::Write, 800.0),
                result(TestSpec::rnd(1, 1), Op::Read, 55.0),
                result(TestSpec::rnd(32, 1), Op::Read, 600.0),
            ],
            ..Default::default()
        };
        explain(&mut run, Some(&nvme("PCIe 3.0 x4")));
        assert_eq!(run.class, "NVMe SSD on PCIe 3.0");
        assert_eq!(run.results[0].verdict, "normal for an NVMe SSD on PCIe 3.0");
        assert!(run.results[1].verdict.starts_with("a bit below"), "{}", run.results[1].verdict);
        assert!(run.summary.contains("what you would expect"));
        assert!(run.summary.contains("start fast"));
        assert!(run.results[3].verdict.is_empty());

        // A Gen4 drive in a Gen3 slot is told so; a slow result is flagged.
        let mut d = nvme("PCIe 3.0 x4");
        d.link_max = "PCIe 4.0 x4".into();
        let mut run = BenchRun {
            size_mb: 64,
            results: vec![result(TestSpec::seq(8), Op::Read, 400.0)],
            ..Default::default()
        };
        explain(&mut run, Some(&d));
        assert!(run.results[0].verdict.starts_with("well below"));
        assert!(run.summary.contains("slower slot"));
        assert!(run.summary.contains("64 MiB"));

        let hdd = Drive { bus: "SATA".into(), media: "HDD".into(), kind: DriveKind::AtaHdd, ..Default::default() };
        assert_eq!(expectations(&hdd).0, "hard disk");
        let usb = Drive { bus: "USB".into(), ..Default::default() };
        assert!(expectations(&usb).1.is_none());
    }

    #[test]
    fn exports() {
        let mut run = BenchRun { letter: "D:".into(), size_mb: 64, seconds: 2, ..Default::default() };
        run.results.push(result(TestSpec::seq(8), Op::Read, 123.4));
        let text = run_text(&run);
        assert!(text.contains("SEQ 1M Q8T1"));
        assert!(text.contains("123.4"));
        let csv = run_csv(&run);
        assert_eq!(csv.lines().count(), 2);
        assert!(csv.lines().nth(1).unwrap().starts_with("SEQ 1M Q8T1,Read,1048576,8,1,123.40"));
    }

    #[test]
    fn folders_are_refused_on_bad_letters() {
        assert!(test_folder("").is_err());
        assert!(test_folder("..").is_err());
        assert!(test_folder("\\\\server").is_err());
    }

    #[test]
    fn demo_mode_creates_no_test_folder() {
        // The speed test page used to create (and remove) a real folder on
        // the chosen drive even in demo mode.
        crate::sys::set_demo(true);
        let r = test_folder("D:");
        crate::sys::set_demo(false);
        assert!(r.unwrap_err().contains("Demo mode"));
    }

    #[test]
    fn only_empty_leftover_test_folders_are_removed() {
        let dir = std::env::temp_dir().join(format!("diskforge-stale-{}", std::process::id()));
        let empty = dir.join(format!("{FOLDER_PREFIX}1-2"));
        let busy = dir.join(format!("{FOLDER_PREFIX}3-4"));
        let other = dir.join("Other folder");
        for d in [&empty, &busy, &other] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(busy.join("keep.txt"), b"x").unwrap();
        remove_stale_folders(&dir);
        assert!(!empty.exists());
        assert!(busy.join("keep.txt").exists(), "a folder with files is never touched");
        assert!(other.exists(), "folders with other names are never touched");
        remove_stale_folders(&dir.join("missing"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A real, small run on D: (read-only for everything but the test file,
    /// which is created in a new folder and removed). Not part of the normal
    /// run: `cargo test --lib bench::tests::live_small_run_on_d -- --ignored`.
    #[test]
    #[ignore = "writes a 64 MiB test file on D: (and removes it)"]
    fn live_small_run_on_d() {
        let folder = test_folder("D:").expect("folder");
        let stop = AtomicBool::new(false);
        let progress = Arc::new(Mutex::new(Progress::default()));
        let tests = vec![TestSpec::seq(8), TestSpec::rnd(1, 1), TestSpec::rnd(32, 2)];
        let run = run(&folder, 64, 2, &tests, &stop, &progress);
        println!("{}", run_text(&run));
        assert!(run.error.is_empty(), "{}", run.error);
        assert_eq!(run.results.len(), 6);
        assert!(run.results.iter().all(|r| r.ios > 0 && r.bytes_per_s > 0.0));
        assert!(!folder.exists(), "the test folder is removed");
    }
}
