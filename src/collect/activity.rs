//! Live activity per physical drive: the same counters Windows' performance
//! monitor shows (bytes, requests, busy time, queue), read with
//! `IOCTL_DISK_PERFORMANCE` on a handle that needs no access rights.

use super::device::{drive_path, ioctl, le_size, le_u32, open_device, Handle, IOCTL_DISK_PERFORMANCE};
use super::drives::MAX_DRIVE_INDEX;
use crate::model::DiskSample;
use std::time::Instant;

const RESCAN_S: f64 = 10.0;

/// The counters of one `DISK_PERFORMANCE` reading.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Perf {
    pub read: u64,
    pub written: u64,
    pub read_time: u64,
    pub write_time: u64,
    pub idle: u64,
    pub reads: u32,
    pub writes: u32,
    pub queue: u32,
    pub query: u64,
}

pub fn parse_perf(buf: &[u8]) -> Option<Perf> {
    Some(Perf {
        read: le_size(buf, 0)?,
        written: le_size(buf, 8)?,
        read_time: le_size(buf, 16)?,
        write_time: le_size(buf, 24)?,
        idle: le_size(buf, 32)?,
        reads: le_u32(buf, 40)?,
        writes: le_u32(buf, 44)?,
        queue: le_u32(buf, 48)?,
        query: le_size(buf, 56)?,
    })
}

/// Rates between two readings of the same drive.
pub fn rates(index: u32, prev: &Perf, now: &Perf) -> DiskSample {
    let ticks = now.query.saturating_sub(prev.query);
    let mut s = DiskSample {
        index,
        queue_depth: now.queue.min(100_000) as f32,
        ..Default::default()
    };
    if ticks == 0 {
        return s;
    }
    // Times are in units of 100 nanoseconds.
    let seconds = ticks as f64 / 1e7;
    s.read_bps = now.read.saturating_sub(prev.read) as f64 / seconds;
    s.write_bps = now.written.saturating_sub(prev.written) as f64 / seconds;
    let reads = now.reads.wrapping_sub(prev.reads);
    let writes = now.writes.wrapping_sub(prev.writes);
    // A counter that ran backwards (a reset) gives an absurd difference.
    let (reads, writes) = if reads > 10_000_000 || writes > 10_000_000 { (0, 0) } else { (reads, writes) };
    s.read_iops = f64::from(reads) / seconds;
    s.write_iops = f64::from(writes) / seconds;
    let busy = now.read_time.saturating_sub(prev.read_time) + now.write_time.saturating_sub(prev.write_time);
    let count = u64::from(reads) + u64::from(writes);
    if count > 0 {
        s.avg_ms = (busy as f64 / count as f64 / 1e4) as f32;
    }
    if now.idle > 0 && now.idle >= prev.idle {
        let idle = (now.idle - prev.idle) as f64 / ticks as f64;
        s.active_pct = ((1.0 - idle) * 100.0).clamp(0.0, 100.0) as f32;
    }
    s
}

struct Tracked {
    index: u32,
    handle: Handle,
    last: Option<Perf>,
}

/// Live read / write rates per physical drive.
#[derive(Default)]
pub struct DiskSampler {
    drives: Vec<Tracked>,
    scanned: Option<Instant>,
}

impl DiskSampler {
    pub fn new() -> DiskSampler {
        DiskSampler::default()
    }

    fn rescan(&mut self) {
        for index in 0..=MAX_DRIVE_INDEX {
            if self.drives.iter().any(|t| t.index == index) {
                continue;
            }
            if let Ok(handle) = open_device(&drive_path(index), 0) {
                self.drives.push(Tracked { index, handle, last: None });
            }
        }
        self.drives.sort_by_key(|t| t.index);
        self.scanned = Some(Instant::now());
    }

    pub fn sample(&mut self) -> Vec<DiskSample> {
        let due = self
            .scanned
            .map(|at| at.elapsed().as_secs_f64() >= RESCAN_S)
            .unwrap_or(true);
        if due {
            self.rescan();
        }
        let mut out = Vec::with_capacity(self.drives.len());
        let mut gone = Vec::new();
        for t in &mut self.drives {
            let mut buf = [0u8; 128];
            let now = ioctl(&t.handle, IOCTL_DISK_PERFORMANCE, &[], &mut buf)
                .ok()
                .and_then(|n| parse_perf(&buf[..n]));
            match now {
                Some(now) => {
                    out.push(match &t.last {
                        Some(prev) => rates(t.index, prev, &now),
                        None => DiskSample { index: t.index, ..Default::default() },
                    });
                    t.last = Some(now);
                }
                None => gone.push(t.index),
            }
        }
        self.drives.retain(|t| !gone.contains(&t.index));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn perf_buffer(p: &Perf) -> Vec<u8> {
        let mut buf = vec![0u8; 88];
        buf[..8].copy_from_slice(&p.read.to_le_bytes());
        buf[8..16].copy_from_slice(&p.written.to_le_bytes());
        buf[16..24].copy_from_slice(&p.read_time.to_le_bytes());
        buf[24..32].copy_from_slice(&p.write_time.to_le_bytes());
        buf[32..40].copy_from_slice(&p.idle.to_le_bytes());
        buf[40..44].copy_from_slice(&p.reads.to_le_bytes());
        buf[44..48].copy_from_slice(&p.writes.to_le_bytes());
        buf[48..52].copy_from_slice(&p.queue.to_le_bytes());
        buf[56..64].copy_from_slice(&p.query.to_le_bytes());
        buf
    }

    #[test]
    fn activity_rates() {
        let a = Perf { read: 1_000, written: 5_000, idle: 10_000_000, query: 20_000_000, ..Default::default() };
        let b = Perf {
            read: 1_000 + 4_000_000,
            written: 5_000 + 1_000_000,
            read_time: 300_000,
            write_time: 100_000,
            idle: 10_000_000 + 15_000_000,
            reads: 300,
            writes: 100,
            queue: 3,
            query: 20_000_000 + 20_000_000,
        };
        assert_eq!(parse_perf(&perf_buffer(&b)), Some(b));
        let s = rates(4, &a, &b);
        assert_eq!(s.index, 4);
        assert_eq!(s.read_bps, 2_000_000.0);
        assert_eq!(s.write_bps, 500_000.0);
        assert_eq!(s.read_iops, 150.0);
        assert_eq!(s.write_iops, 50.0);
        // 400,000 x 100 ns over 400 requests = 0.1 ms each.
        assert!((s.avg_ms - 0.1).abs() < 1e-4);
        assert!((s.active_pct - 25.0).abs() < 0.01);
        assert_eq!(s.queue_depth, 3.0);
        let s = rates(0, &b, &a);
        assert_eq!((s.read_bps, s.write_bps, s.read_iops), (0.0, 0.0, 0.0));
        assert_eq!(rates(0, &b, &b).read_bps, 0.0);
        assert_eq!(parse_perf(&[]), None);
        assert_eq!(parse_perf(&[0xFFu8; 88]), None);
    }

    #[test]
    fn live_sampler() {
        let mut sampler = DiskSampler::new();
        let first = sampler.sample();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let second = sampler.sample();
        println!("activity: {} drives", second.len());
        assert_eq!(first.len(), second.len());
        for d in &second {
            assert!((0.0..=100.0).contains(&d.active_pct));
            assert!(d.read_bps >= 0.0 && d.write_bps >= 0.0 && d.avg_ms >= 0.0);
        }
    }
}
