//! User settings, stored as JSON in `%LOCALAPPDATA%\DiskForge\settings.json`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeChoice {
    Dark,
    Light,
    System,
}

/// How often the drives are checked in the background, in minutes.
pub const CHECK_MINUTES: [u32; 6] = [5, 10, 15, 30, 60, 180];

/// Benchmark test file sizes offered, in MiB.
pub const BENCH_SIZES_MB: [u32; 6] = [64, 128, 256, 512, 1024, 4096];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemeChoice,
    pub fahrenheit: bool,
    /// Minutes between background health checks.
    pub check_minutes: u32,
    pub tray_icon: bool,
    /// Closing the window keeps DiskForge running in the tray.
    pub close_to_tray: bool,
    /// Windows notifications when a drive gets worse.
    pub notifications: bool,
    /// Also notify about temperature (hot drives).
    pub notify_temperature: bool,
    /// Record snapshots for the history charts.
    pub keep_history: bool,
    /// The tray icon shows the hottest drive's temperature instead of the
    /// program icon.
    pub tray_temperature: bool,
    /// Rated write endurance per drive key, in TB, as entered by the user.
    pub rated_tbw: BTreeMap<String, f64>,
    /// Benchmark: test file size (MiB), seconds per test, and the drive letter.
    pub bench_size_mb: u32,
    pub bench_seconds: u32,
    pub bench_letter: String,
    /// Benchmark: queue depth and threads of the custom random test.
    pub bench_queue: u32,
    pub bench_threads: u32,
    pub window_size: Option<(f32, f32)>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: ThemeChoice::Dark,
            fahrenheit: false,
            check_minutes: 15,
            tray_icon: true,
            close_to_tray: true,
            notifications: true,
            notify_temperature: true,
            keep_history: true,
            tray_temperature: false,
            rated_tbw: BTreeMap::new(),
            bench_size_mb: 256,
            bench_seconds: 5,
            bench_letter: String::new(),
            bench_queue: 32,
            bench_threads: 1,
            window_size: None,
        }
    }
}

impl Settings {
    /// Brings values from an edited or older file back into range.
    pub fn sanitize(&mut self) {
        if !CHECK_MINUTES.contains(&self.check_minutes) {
            self.check_minutes = 15;
        }
        if !BENCH_SIZES_MB.contains(&self.bench_size_mb) {
            self.bench_size_mb = 256;
        }
        self.bench_seconds = self.bench_seconds.clamp(2, 30);
        self.bench_queue = self.bench_queue.clamp(1, 64);
        self.bench_threads = self.bench_threads.clamp(1, 16);
        self.rated_tbw.retain(|k, v| {
            k.len() == 16 && k.chars().all(|c| c.is_ascii_hexdigit()) && v.is_finite() && *v > 0.0 && *v < 1e6
        });
        let letter = self.bench_letter.trim().to_ascii_uppercase();
        self.bench_letter = if letter.len() == 2 && letter.ends_with(':') && letter.as_bytes()[0].is_ascii_alphabetic() {
            letter
        } else {
            String::new()
        };
        if let Some((w, h)) = self.window_size {
            if !(w.is_finite() && h.is_finite() && (640.0..=10_000.0).contains(&w) && (480.0..=10_000.0).contains(&h)) {
                self.window_size = None;
            }
        }
    }

    pub fn load_from(path: &Path) -> Settings {
        Settings::load_reporting(path).0
    }

    /// Like [`Settings::load_from`]; the text says what was wrong with the
    /// file. What cannot be used is replaced by defaults, everything else is
    /// kept, and a copy of the damaged file stays in the folder.
    pub fn load_reporting(path: &Path) -> (Settings, Option<String>) {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Settings::default(), None),
            Err(e) => return (Settings::default(), Some(format!("The settings could not be read ({e}); defaults are used."))),
        };
        let (mut s, note) = match serde_json::from_slice::<Settings>(&bytes) {
            Ok(s) => (s, None),
            Err(_) => {
                crate::util::keep_damaged(path, &bytes);
                let s = match serde_json::from_slice(&bytes) {
                    Ok(serde_json::Value::Object(found)) => Settings::salvage(found),
                    _ => Settings::default(),
                };
                (s, Some("The settings file was damaged. What could not be read was reset; the old file was kept as settings.damaged.json.".to_string()))
            }
        };
        s.sanitize();
        (s, note)
    }

    /// Takes over every field that is valid on its own.
    fn salvage(found: serde_json::Map<String, serde_json::Value>) -> Settings {
        let mut good = Settings::default();
        for (key, value) in found {
            let Ok(serde_json::Value::Object(mut all)) = serde_json::to_value(&good) else { break };
            all.insert(key, value);
            if let Ok(s) = serde_json::from_value(serde_json::Value::Object(all)) {
                good = s;
            }
        }
        good
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::util::write_atomic(path, &json).map_err(|e| format!("Could not save settings: {e}"))
    }

    pub fn path() -> PathBuf {
        crate::sys::app_dir().join("settings.json")
    }

    pub fn load() -> Settings {
        Settings::load_from(&Settings::path())
    }

    pub fn save(&self) -> Result<(), String> {
        self.save_to(&Settings::path())
    }

    pub fn tbw_for(&self, key: &str) -> Option<f64> {
        self.rated_tbw.get(key).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_bad_value_does_not_reset_the_rest() {
        let dir = std::env::temp_dir().join(format!("diskforge-settings-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let text = r#"{"theme":"Purple","check_minutes":60,"rated_tbw":{"0123456789abcdef":600.0}}"#;
        std::fs::write(&path, text).unwrap();
        let (s, note) = Settings::load_reporting(&path);
        assert_eq!((s.check_minutes, s.tbw_for("0123456789abcdef"), s.theme), (60, Some(600.0), ThemeChoice::Dark));
        assert!(note.unwrap().contains("damaged"));
        assert_eq!(std::fs::read_to_string(dir.join("settings.damaged.json")).unwrap(), text);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn round_trip_and_tolerant_loading() {
        let dir = std::env::temp_dir().join(format!("diskforge-settings-test-{}", std::process::id()));
        let path = dir.join("settings.json");
        assert_eq!(Settings::load_from(&path), Settings::default());
        let mut s = Settings {
            theme: ThemeChoice::Light,
            check_minutes: 60,
            bench_letter: "d:".into(),
            ..Default::default()
        };
        s.rated_tbw.insert("0123456789abcdef".into(), 600.0);
        s.save_to(&path).unwrap();
        let back = Settings::load_from(&path);
        assert_eq!(back.theme, ThemeChoice::Light);
        assert_eq!(back.check_minutes, 60);
        assert_eq!(back.bench_letter, "D:");
        assert_eq!(back.tbw_for("0123456789abcdef"), Some(600.0));
        // Damaged and out-of-range values.
        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(Settings::load_from(&path), Settings::default());
        std::fs::write(
            &path,
            r#"{"check_minutes": 7, "bench_queue": 900, "bench_letter": "..\\x", "rated_tbw": {"bad": 5.0, "0123456789abcdef": -1.0}, "window_size": [10.0, 10.0], "unknown": 1}"#,
        )
        .unwrap();
        let s = Settings::load_from(&path);
        assert_eq!(s.check_minutes, 15);
        assert_eq!(s.bench_queue, 64);
        assert_eq!(s.bench_letter, "");
        assert!(s.rated_tbw.is_empty());
        assert_eq!(s.window_size, None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
