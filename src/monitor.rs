//! Background work: health checks at an interval (with history, alerts and
//! the tray icon) and live activity once a second while the window shows.

use crate::collect::activity::DiskSampler;
use crate::collect::drives;
use crate::history::{self, Event, Snapshot, Store};
use crate::model::{DiskSample, Drive, Health, Scan};
use crate::settings::Settings;
use crate::tray::{Note, Tray};
use crate::util::{fmt_temp, now_unix};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Seconds of live activity kept for the charts.
pub const ACTIVITY_SECONDS: usize = 300;

#[derive(Default)]
pub struct Shared {
    pub scan: Arc<Scan>,
    pub scanned: bool,
    pub scanning: bool,
    pub histories: HashMap<String, Arc<Vec<Snapshot>>>,
    pub events: Vec<Event>,
    /// Per drive index: the last [`ACTIVITY_SECONDS`] samples.
    pub activity: HashMap<u32, VecDeque<DiskSample>>,
    pub activity_tick: u64,
    pub last_error: Option<String>,
}

/// The settings the background thread needs.
#[derive(Clone, Debug, PartialEq)]
struct Config {
    check_s: u64,
    notifications: bool,
    notify_temperature: bool,
    keep_history: bool,
    tray_temperature: bool,
    fahrenheit: bool,
    rated_tbw: std::collections::BTreeMap<String, f64>,
}

impl Config {
    fn from(s: &Settings) -> Config {
        Config {
            check_s: u64::from(s.check_minutes) * 60,
            notifications: s.notifications,
            notify_temperature: s.notify_temperature,
            keep_history: s.keep_history,
            tray_temperature: s.tray_temperature,
            fahrenheit: s.fahrenheit,
            rated_tbw: s.rated_tbw.clone(),
        }
    }
}

pub struct Monitor {
    pub shared: Arc<Mutex<Shared>>,
    config: Arc<Mutex<Config>>,
    check_now: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    pub ui_visible: Arc<AtomicBool>,
    tray: Arc<Mutex<Option<Tray>>>,
    demo: bool,
}

impl Monitor {
    pub fn start(demo: bool, settings: &Settings, wake: Arc<dyn Fn() + Send + Sync>) -> Monitor {
        let m = Monitor {
            shared: Arc::new(Mutex::new(Shared::default())),
            config: Arc::new(Mutex::new(Config::from(settings))),
            check_now: Arc::new(AtomicBool::new(true)),
            stop: Arc::new(AtomicBool::new(false)),
            ui_visible: Arc::new(AtomicBool::new(true)),
            tray: Arc::new(Mutex::new(None)),
            demo,
        };
        if demo {
            let mut s = m.shared.lock().expect("fresh lock");
            let scan = crate::demo::scan();
            for d in &scan.drives {
                s.histories.insert(d.key(), Arc::new(crate::demo::history(d.index)));
            }
            s.scan = Arc::new(scan);
            s.scanned = true;
            s.events = crate::demo::events();
            // A full five minutes of invented activity.
            for i in 0..ACTIVITY_SECONDS {
                for sample in crate::demo::activity(i as f64) {
                    s.activity.entry(sample.index).or_default().push_back(sample);
                }
            }
        }
        // Health checks.
        {
            let (shared, config, check_now, stop, tray, wake) = (
                m.shared.clone(),
                m.config.clone(),
                m.check_now.clone(),
                m.stop.clone(),
                m.tray.clone(),
                wake.clone(),
            );
            if !demo {
                std::thread::Builder::new()
                    .name("diskforge-health".into())
                    .spawn(move || health_loop(shared, config, check_now, stop, tray, wake))
                    .ok();
            }
        }
        // Live activity.
        {
            let (shared, stop, visible) = (m.shared.clone(), m.stop.clone(), m.ui_visible.clone());
            std::thread::Builder::new()
                .name("diskforge-activity".into())
                .spawn(move || activity_loop(shared, stop, visible, wake, demo))
                .ok();
        }
        m
    }

    pub fn set_tray(&self, tray: Option<Tray>) {
        if let Ok(mut t) = self.tray.lock() {
            *t = tray;
        }
        if let Ok(s) = self.shared.lock() {
            if s.scanned {
                if let Ok(c) = self.config.lock() {
                    update_tray(&self.tray, &s.scan, &c);
                }
            }
        }
    }

    pub fn apply_settings(&self, settings: &Settings) {
        let new = Config::from(settings);
        if let Ok(mut c) = self.config.lock() {
            let rerate = c.rated_tbw != new.rated_tbw;
            let tray_changed = c.tray_temperature != new.tray_temperature || c.fahrenheit != new.fahrenheit;
            *c = new;
            if rerate {
                self.check_now.store(true, Ordering::Relaxed);
            }
            if tray_changed {
                if let Ok(s) = self.shared.lock() {
                    update_tray(&self.tray, &s.scan, &c);
                }
            }
        }
    }

    /// Reads all drives again now (F5, the tray menu, after elevation).
    pub fn check_now(&self) {
        if !self.demo {
            self.check_now.store(true, Ordering::Relaxed);
        }
    }

    pub fn clear_events(&self) {
        if let Ok(mut s) = self.shared.lock() {
            s.events.clear();
        }
        if !self.demo {
            let _ = Store::new(&crate::sys::app_dir()).save_events(&[]);
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The tray icon shows the worst state (or the hottest temperature) and a
/// tooltip with one line per drive.
fn update_tray(tray: &Arc<Mutex<Option<Tray>>>, scan: &Scan, c: &Config) {
    let Ok(guard) = tray.lock() else { return };
    let Some(tray) = guard.as_ref() else { return };
    let worst = scan.worst();
    let value = if c.tray_temperature {
        scan.hottest()
            .map(|t| {
                let v = if c.fahrenheit { crate::util::c_to_f(t) } else { t };
                format!("{v:.0}")
            })
            .unwrap_or_default()
    } else {
        match worst {
            Health::Failing | Health::ReplaceSoon => "!".to_string(),
            _ => String::new(),
        }
    };
    let mut tip = format!("DiskForge: {}", if scan.drives.is_empty() { "no drives".to_string() } else { scan.overall() });
    for d in scan.drives.iter().take(4) {
        let temp = d
            .assessment
            .temperature_c
            .map(|t| format!(", {}", fmt_temp(t, c.fahrenheit)))
            .unwrap_or_default();
        let name: String = d.title().chars().take(22).collect();
        tip.push_str(&format!("\n{}: {}{}", name, d.assessment.status.label(), temp));
    }
    tray.set_value(&value, &tip);
}

fn health_loop(
    shared: Arc<Mutex<Shared>>,
    config: Arc<Mutex<Config>>,
    check_now: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    tray: Arc<Mutex<Option<Tray>>>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let store = Store::new(&crate::sys::app_dir());
    if let Ok(mut s) = shared.lock() {
        s.events = store.load_events();
    }
    let elevated = crate::sys::is_elevated();
    let mut last: Option<Instant> = None;
    // What each drive looked like at the previous check, so that an alert
    // is raised once and not at every check.
    let mut last_seen: HashMap<String, Snapshot> = HashMap::new();
    let mut save_failed = false;
    while !stop.load(Ordering::Relaxed) {
        let c = config.lock().map(|c| c.clone()).ok();
        let Some(c) = c else { break };
        let forced = check_now.swap(false, Ordering::Relaxed);
        let due = forced || last.is_none_or(|l| l.elapsed().as_secs() >= c.check_s);
        if !due {
            std::thread::sleep(Duration::from_millis(250));
            continue;
        }
        last = Some(Instant::now());
        if let Ok(mut s) = shared.lock() {
            s.scanning = true;
        }
        wake();
        // A timed check leaves spun-down hard disks asleep (reading their
        // health would wake them); a check the user asked for reads all.
        let before: Arc<Scan> = shared.lock().map(|s| s.scan.clone()).unwrap_or_default();
        let skip = if forced { Vec::new() } else { sleep_candidates(&before) };
        let mut scan = drives::scan_with(elevated, &skip);
        for d in &mut scan.drives {
            if d.asleep {
                match same_drive(&before, d) {
                    Some(prev) => carry_over(d, prev),
                    // Another drive has this number now: read it at once.
                    None => check_now.store(true, Ordering::Relaxed),
                }
            }
        }
        let now = now_unix();
        let mut new_events: Vec<Event> = Vec::new();
        let mut save_error: Option<String> = None;
        let told: Vec<Event> = shared.lock().map(|s| s.events.clone()).unwrap_or_default();
        let mut histories = HashMap::new();
        for d in &mut scan.drives {
            let key = d.key();
            let past = store.load(&key);
            d.assessment = crate::health::assess(d, &past, c.rated_tbw.get(&key).copied(), now);
            // Nothing new to record or compare: no data, or values carried
            // over from the last check because the disk was asleep.
            if d.asleep || (d.attributes.is_empty() && d.predicts_failure.is_none()) {
                histories.insert(key, Arc::new(past));
                continue;
            }
            let snap = Snapshot::from_assessment(&d.assessment, now);
            let previous = last_seen.get(&key).cloned().or_else(|| past.last().cloned());
            last_seen.insert(key.clone(), snap.clone());
            let mut all = past;
            if c.keep_history {
                match store.record(&key, &snap) {
                    Ok((_, true)) => all.push(snap.clone()),
                    Ok(_) => {}
                    Err(e) => save_error = Some(format!("The health history could not be saved: {e}")),
                }
            }
            if let Some(prev) = previous {
                let reason = d.assessment.reasons.first().map(|r| r.text.as_str());
                for (severity, title, text) in history::compare(&prev, &snap, &d.assessment.temp_range, reason) {
                    if !c.notify_temperature && history::is_heat(&title) || history::heat_told_already(&told, &key, &title, now) {
                        continue;
                    }
                    new_events.push(Event {
                        time: now,
                        drive_key: key.clone(),
                        drive: format!("{} · {}", d.disk_name(), d.title()),
                        severity,
                        title,
                        text,
                    });
                }
            }
            histories.insert(key, Arc::new(all));
        }
        if let Ok(guard) = tray.lock() {
            if let Some(t) = guard.as_ref() {
                if c.notifications {
                    for e in new_events.iter().take(3) {
                        t.notify(&format!("{}: {}", short_drive(&e.drive), e.title), &e.text, if e.severity >= Health::ReplaceSoon { Note::Error } else { Note::Warning });
                    }
                }
            }
        }
        if let Ok(mut s) = shared.lock() {
            s.events.extend(new_events.iter().cloned());
            if !new_events.is_empty() {
                if let Err(e) = store.save_events(&s.events) {
                    save_error = Some(format!("The alerts could not be saved: {e}"));
                }
            }
            // Told once, not at every check.
            if save_error.is_some() && !save_failed {
                s.last_error = save_error.clone();
            }
            save_failed = save_error.is_some();
            let start = s.events.len().saturating_sub(history::MAX_EVENTS);
            s.events.drain(..start);
            s.histories = histories;
            s.scan = Arc::new(scan);
            s.scanned = true;
            s.scanning = false;
            update_tray(&tray, &s.scan, &c);
        }
        wake();
    }
}

/// The drives a timed check may leave alone when they have spun down: hard
/// disks whose health was read before (there is something to show).
pub fn sleep_candidates(previous: &Scan) -> Vec<u32> {
    previous
        .drives
        .iter()
        .filter(|d| d.media == "HDD" && !d.attributes.is_empty())
        .map(|d| d.index)
        .collect()
}

/// The drive `now` as it was at the previous check, or `None` when another
/// drive has taken its number since.
pub fn same_drive<'a>(previous: &'a Scan, now: &Drive) -> Option<&'a Drive> {
    previous
        .drives
        .iter()
        .find(|p| p.index == now.index && p.size_bytes == now.size_bytes && p.windows_id == now.windows_id)
}

/// Label of the information row on a drive left asleep.
pub const POWER_STATE: &str = "Power state";

/// Gives a drive that was left asleep the health values of the last check,
/// keeping what was read now (partitions) and saying so.
pub fn carry_over(asleep: &mut Drive, previous: &Drive) {
    let partitions = std::mem::take(&mut asleep.partitions);
    let style = std::mem::take(&mut asleep.partition_style);
    *asleep = previous.clone();
    asleep.partitions = partitions;
    asleep.partition_style = style;
    asleep.asleep = true;
    asleep.info.retain(|(k, _)| k != POWER_STATE);
    asleep.info.push((
        POWER_STATE.into(),
        "Spun down at the last check and not woken: the health values are from the check before".into(),
    ));
}

fn short_drive(name: &str) -> String {
    name.split(" · ").next().unwrap_or(name).to_string()
}

fn activity_loop(
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    visible: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
    demo: bool,
) {
    let mut sampler = DiskSampler::new();
    let started = Instant::now();
    let mut t = ACTIVITY_SECONDS as f64;
    while !stop.load(Ordering::Relaxed) {
        let tick = Instant::now();
        if visible.load(Ordering::Relaxed) {
            let samples = if demo {
                t += 1.0;
                crate::demo::activity(t)
            } else {
                sampler.sample()
            };
            if let Ok(mut s) = shared.lock() {
                for sample in samples {
                    let q = s.activity.entry(sample.index).or_default();
                    q.push_back(sample);
                    while q.len() > ACTIVITY_SECONDS {
                        q.pop_front();
                    }
                }
                s.activity_tick += 1;
            }
            wake();
        }
        let _ = started;
        let spent = tick.elapsed();
        let wait = Duration::from_millis(1000).saturating_sub(spent);
        // Sleep in short steps so that stopping is quick.
        let until = Instant::now() + wait;
        while Instant::now() < until && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Partition;

    #[test]
    fn sleeping_hard_disks_keep_their_last_values() {
        let scan = crate::demo::scan();
        // Only hard disks with health data are left asleep by a timed check.
        let hdds: Vec<u32> = scan.drives.iter().filter(|d| d.media == "HDD" && !d.attributes.is_empty()).map(|d| d.index).collect();
        assert!(!hdds.is_empty());
        assert_eq!(sleep_candidates(&scan), hdds);
        assert!(sleep_candidates(&Scan::default()).is_empty());

        let previous = scan.drives.iter().find(|d| d.index == hdds[0]).unwrap().clone();
        let mut now = Drive {
            index: previous.index,
            size_bytes: previous.size_bytes,
            asleep: true,
            smart_note: crate::collect::drives::ASLEEP.into(),
            partitions: vec![Partition { number: 9, ..Default::default() }],
            partition_style: "GPT".into(),
            ..Default::default()
        };
        assert!(same_drive(&scan, &now).is_some());
        let other = Drive { windows_id: "another|drive".into(), ..now.clone() };
        assert!(same_drive(&scan, &other).is_none(), "same number and size, but not the same drive");
        carry_over(&mut now, &previous);
        assert!(now.asleep);
        assert_eq!(now.attributes, previous.attributes);
        assert_eq!(now.key(), previous.key(), "the history stays with the drive");
        assert_eq!(now.partitions[0].number, 9, "what was read now is kept");
        assert_eq!(now.info.iter().filter(|(k, _)| k == POWER_STATE).count(), 1);
        // Asleep twice in a row: still one note.
        let again = now.clone();
        carry_over(&mut now, &again);
        assert_eq!(now.info.iter().filter(|(k, _)| k == POWER_STATE).count(), 1);
    }
}
