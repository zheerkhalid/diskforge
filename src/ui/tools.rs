//! Tools (TRIM, check disk, letters, export), alerts and settings.

use super::app::{health_color, App};
use super::pages::volume_label;
use super::theme::{pal, semibold, Icon};
use super::widgets;
use crate::settings::{ThemeChoice, CHECK_MINUTES};
use crate::util::{fmt_bytes, local_datetime};
use eframe::egui::{self, vec2, Align, Layout, RichText, ScrollArea, Ui};

impl App {
    pub(super) fn tools_ui(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        App::page_header(ui, "Tools", "Windows' own drive tools, the letter map and reports.", |_| {});
        let scan = self.data.scan.clone();
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            // TRIM and optimisation.
            widgets::card(ui, |ui| {
                widgets::section(ui, "TRIM and drive optimisation");
                ui.add_space(4.0);
                let (text, color) = match scan.trim_enabled {
                    Some(true) => ("Windows sends TRIM to SSDs: deleted space is handed back to the drive, which keeps it fast.", p.good),
                    Some(false) => ("TRIM is switched off in Windows. SSDs slow down over time without it. Windows' optimiser can show and fix this.", p.warn),
                    None => ("DiskForge could not read whether TRIM is on.", p.muted),
                };
                ui.label(RichText::new(text).color(color));
                let ssds: Vec<String> = scan
                    .drives
                    .iter()
                    .filter(|d| d.kind.is_ssd() || d.media == "SSD")
                    .map(|d| {
                        let t = d.feature(crate::collect::drives::F_TRIM).map(|f| f.text.clone()).unwrap_or_else(|| "not reported".into());
                        format!("{} · {}: TRIM {}", d.disk_name(), d.title(), t.to_lowercase())
                    })
                    .collect();
                for s in ssds {
                    ui.label(RichText::new(s).size(12.5).color(p.muted));
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if widgets::ghost_button(ui, &Icon::TOOLS.with("Open Windows' drive optimiser")).clicked() {
                        if let Err(e) = crate::sys::open_optimizer() {
                            self.toast(e, true);
                        }
                    }
                    ui.label(RichText::new("Windows trims SSDs and defragments hard disks on a schedule. DiskForge never starts it by itself.").size(12.5).color(p.faint));
                });
            });
            ui.add_space(10.0);
            // Check disk.
            widgets::card(ui, |ui| {
                widgets::section(ui, "File system check");
                ui.add_space(4.0);
                ui.label(RichText::new("Windows marks a volume as needing a check when its file system may be damaged (after a crash or a removed USB drive, for example).").color(p.muted));
                ui.add_space(4.0);
                egui::Grid::new("chk").num_columns(4).spacing(vec2(18.0, 6.0)).show(ui, |ui| {
                    for v in &scan.volumes {
                        ui.label(RichText::new(&v.mount).font(semibold(14.0)));
                        volume_label(ui, &v.label, 14.0, p.muted);
                        let (t, c) = match v.dirty {
                            Some(true) => ("Needs a check", p.warn),
                            Some(false) => ("Clean", p.good),
                            None => ("Unknown", p.faint),
                        };
                        ui.label(RichText::new(t).color(c));
                        if widgets::ghost_button(ui, "Check this volume...").on_hover_text("Opens the volume's Tools page in Windows, where you can start a check yourself.").clicked() {
                            if let Err(e) = crate::sys::open_volume_tools(&v.mount) {
                                self.toast(e, true);
                            }
                        }
                        ui.end_row();
                    }
                });
                ui.label(RichText::new("DiskForge only reads this status; it never runs a check or repair itself.").size(12.5).color(p.faint));
            });
            ui.add_space(10.0);
            // Letters to drives.
            widgets::card(ui, |ui| {
                ui.horizontal(|ui| {
                    widgets::section(ui, "Which letter is on which drive");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::ghost_button(ui, "Open Disk Management").clicked() {
                            if let Err(e) = crate::sys::open_disk_management() {
                                self.toast(e, true);
                            }
                        }
                    });
                });
                ui.add_space(4.0);
                egui::Grid::new("letters").num_columns(6).spacing(vec2(18.0, 6.0)).striped(true).show(ui, |ui| {
                    for h in ["Letter", "Name", "File system", "Size", "Physical drive", "Model"] {
                        ui.label(RichText::new(h).size(12.5).color(p.faint));
                    }
                    ui.end_row();
                    for v in &scan.volumes {
                        ui.label(RichText::new(&v.mount).font(semibold(14.0)));
                        volume_label(ui, &v.label, 14.0, p.text);
                        ui.label(&v.filesystem);
                        ui.label(fmt_bytes(v.total));
                        let d = v.drive_index.and_then(|i| scan.drive(i));
                        ui.label(match v.drive_index {
                            Some(i) => format!("Disk {i} (\\\\.\\PhysicalDrive{i})"),
                            None => "spans several disks or unknown".into(),
                        });
                        ui.label(d.map(|d| d.title()).unwrap_or_default());
                        ui.end_row();
                    }
                });
            });
            ui.add_space(10.0);
            widgets::card(ui, |ui| {
                widgets::section(ui, "Report");
                ui.add_space(4.0);
                ui.label(RichText::new("Save everything about your drives as an HTML page, text or JSON, for yourself or for someone helping you. Serial numbers and volume names are hidden unless you choose otherwise.").color(p.muted));
                ui.add_space(4.0);
                if widgets::primary_button(ui, &Icon::EXPORT.with("Export report..."), self.data.scanned).clicked() {
                    self.st.export_open = true;
                }
            });
        });
    }

    pub(super) fn alerts_ui(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let events = self.data.events.clone();
        let mut clear = false;
        App::page_header(ui, "Alerts", "When a drive gets worse between two checks, it is noted here (and announced, if you like).", |ui| {
            if !events.is_empty() && widgets::ghost_button(ui, "Clear").clicked() {
                clear = true;
            }
        });
        if clear {
            self.monitor.clear_events();
            self.data.events.clear();
        }
        if events.is_empty() {
            widgets::empty_state(ui, Icon::BELL, p.good, "Nothing has got worse", "DiskForge compares every check with the one before. Rising bad sectors, cable errors, wear or temperature will show up here.");
            return;
        }
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for e in events.iter().rev() {
                widgets::card(ui, |ui| {
                    ui.horizontal(|ui| {
                        widgets::badge(ui, e.severity.label(), health_color(ui, e.severity));
                        ui.label(RichText::new(&e.title).font(semibold(14.5)));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(RichText::new(local_datetime(e.time)).size(12.5).color(p.faint));
                        });
                    });
                    ui.label(RichText::new(&e.drive).size(12.5).color(p.muted));
                    ui.add(egui::Label::new(&e.text).wrap());
                });
                ui.add_space(8.0);
            }
        });
    }

    pub(super) fn settings_ui(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        App::page_header(ui, "Settings", "", |_| {});
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            widgets::card(ui, |ui| {
                widgets::section(ui, "Appearance");
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("Theme");
                    let cur = match self.settings.theme {
                        ThemeChoice::Dark => 0,
                        ThemeChoice::Light => 1,
                        ThemeChoice::System => 2,
                    };
                    if let Some(i) = widgets::segmented(ui, &["Dark", "Light", "Like Windows"], cur) {
                        self.settings.theme = [ThemeChoice::Dark, ThemeChoice::Light, ThemeChoice::System][i];
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Temperatures in");
                    if let Some(i) = widgets::segmented(ui, &["°C", "°F"], usize::from(self.settings.fahrenheit)) {
                        self.settings.fahrenheit = i == 1;
                    }
                });
            });
            ui.add_space(10.0);
            widgets::card(ui, |ui| {
                widgets::section(ui, "Monitoring");
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("Check the drives every");
                    let labels: Vec<String> = CHECK_MINUTES.iter().map(|m| if *m >= 60 { format!("{} h", m / 60) } else { format!("{m} min") }).collect();
                    let refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
                    let cur = CHECK_MINUTES.iter().position(|m| *m == self.settings.check_minutes).unwrap_or(2);
                    if let Some(i) = widgets::segmented(ui, &refs, cur) {
                        self.settings.check_minutes = CHECK_MINUTES[i];
                    }
                });
                ui.label(RichText::new("A check only reads the drives' health data. A hard disk that has spun down is left asleep and keeps the values of the check before; F5 reads every drive now.").size(12.5).color(p.faint));
                ui.add_space(6.0);
                widgets::checkbox(ui, &mut self.settings.keep_history, "Keep a history of every drive's health (for the charts and alerts)");
                widgets::checkbox(ui, &mut self.settings.notifications, "Show a Windows notification when a drive gets worse");
                ui.add_enabled_ui(self.settings.notifications, |ui| {
                    widgets::checkbox(ui, &mut self.settings.notify_temperature, "Also when a drive runs hot");
                });
            });
            ui.add_space(10.0);
            widgets::card(ui, |ui| {
                widgets::section(ui, "Notification area");
                ui.add_space(4.0);
                widgets::checkbox(ui, &mut self.settings.tray_icon, "Show DiskForge in the notification area");
                ui.add_enabled_ui(self.settings.tray_icon, |ui| {
                    widgets::checkbox(ui, &mut self.settings.close_to_tray, "Closing the window keeps DiskForge running there");
                    widgets::checkbox(ui, &mut self.settings.tray_temperature, "The icon shows the hottest drive's temperature");
                });
                let mut startup = self.startup_on;
                if widgets::checkbox(ui, &mut startup, "Start with Windows (in the notification area)").changed() && !self.demo {
                    match crate::sys::set_startup(startup) {
                        Ok(()) => self.startup_on = startup,
                        Err(e) => self.toast(e, true),
                    }
                }
            });
            ui.add_space(10.0);
            widgets::card(ui, |ui| {
                widgets::section(ui, "Data");
                ui.add_space(4.0);
                ui.label(RichText::new("Settings, history and speed-test results are kept in your user folder. Serial numbers are never stored: drives are recognised by a fingerprint.").color(p.muted));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if widgets::ghost_button(ui, &Icon::FOLDER_OPEN.with("Open the data folder")).clicked() {
                        let dir = crate::sys::app_dir();
                        let _ = std::fs::create_dir_all(&dir);
                        if let Err(e) = crate::sys::open_folder(&dir) {
                            self.toast(e, true);
                        }
                    }
                    // Months of readings: a second click within a few seconds.
                    let armed = self.st.delete_armed.is_some_and(|t| t.elapsed().as_secs() < 6);
                    if armed {
                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
                    }
                    let label = if armed { "Click again to delete it for good" } else { "Delete the health history" };
                    let clicked = widgets::danger_button(ui, label, !self.demo).clicked();
                    if clicked {
                        self.st.delete_armed = (!armed).then(std::time::Instant::now);
                    }
                    if clicked && armed {
                        match crate::history::Store::new(&crate::sys::app_dir()).clear() {
                            Ok(()) => {
                                self.monitor.clear_events();
                                self.monitor.check_now();
                                self.toast("The history was deleted.", false);
                            }
                            Err(e) => self.toast(format!("Could not delete the history: {e}"), true),
                        }
                    }
                });
            });
        });
    }
}
