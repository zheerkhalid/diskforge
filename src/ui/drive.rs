//! One drive: summary, the health table, history charts, partitions and
//! all details.

use super::app::{health_color, App};
use super::charts::{self, Band, ChartSpec, Series};
use super::overview::volume_row;
use super::pages::{kv_row, DriveView};
use super::theme::{pal, semibold, Icon};
use super::widgets;
use crate::history::Snapshot;
use crate::model::{Drive, DriveKind, Health};
use crate::util::{fmt_bytes, fmt_count, fmt_temp, local_date};
use eframe::egui::{self, vec2, Align, Color32, Layout, RichText, ScrollArea, Ui};

impl App {
    pub(super) fn drive_ui(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let scan = self.data.scan.clone();
        if scan.drives.is_empty() {
            App::page_header(ui, "Drive details", "", |_| {});
            widgets::empty_state(ui, Icon::DRIVE, p.muted, if self.data.scanned { "No drives found" } else { "Reading the drives..." }, "");
            return;
        }
        if scan.drive(self.st.drive).is_none() {
            self.st.drive = scan.drives[0].index;
        }
        let d = scan.drive(self.st.drive).cloned().unwrap_or_default();
        let subtitle = format!("{}  ·  {}  ·  {}", d.disk_name(), d.type_label(), fmt_bytes(d.size_bytes));
        App::page_header(ui, &d.title(), &subtitle, |_| {});
        let mut sel = self.st.drive;
        self.drive_chips(ui, &mut sel);
        self.st.drive = sel;
        ui.add_space(6.0);
        let labels: Vec<&str> = DriveView::ALL.iter().map(|v| v.label()).collect();
        let current = DriveView::ALL.iter().position(|v| *v == self.st.drive_view).unwrap_or(0);
        if let Some(i) = widgets::segmented(ui, &labels, current) {
            self.st.drive_view = DriveView::ALL[i];
        }
        ui.add_space(10.0);
        ScrollArea::vertical().auto_shrink([false, false]).id_salt(("drive", d.index, current)).show(ui, |ui| match self.st.drive_view {
            DriveView::Summary => self.drive_summary(ui, &d),
            DriveView::Health => self.health_table(ui, &d),
            DriveView::History => self.history_view(ui, &d),
            DriveView::Partitions => self.partitions_view(ui, &d),
            DriveView::Details => self.details_view(ui, &d),
        });
    }

    fn drive_summary(&mut self, ui: &mut Ui, d: &Drive) {
        let p = pal(ui);
        let a = &d.assessment;
        let color = health_color(ui, a.status);
        widgets::card(ui, |ui| {
            ui.horizontal_top(|ui| {
                let big = a.health_pct.map(|v| format!("{v}%")).unwrap_or("?".into());
                charts::ring(ui, 150.0, a.health_pct.map(|v| f32::from(v) / 100.0), color, &big, a.status.label());
                ui.add_space(14.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new(a.status.label()).font(semibold(22.0)).color(color));
                    ui.add(egui::Label::new(RichText::new(&a.headline).size(15.0)).wrap());
                    ui.add_space(4.0);
                    ui.label(RichText::new(a.status.advice()).color(p.muted));
                    ui.add_space(6.0);
                    if a.reasons.is_empty() && a.status == Health::Good {
                        ui.label(RichText::new("Nothing in the health data points to a problem.").color(p.muted));
                    }
                    for r in &a.reasons {
                        ui.horizontal_top(|ui| {
                            widgets::badge(ui, r.severity.label(), health_color(ui, r.severity));
                            ui.add(egui::Label::new(&r.text).wrap());
                        });
                    }
                });
            });
        });
        ui.add_space(10.0);
        let wide = ui.available_width() > 860.0;
        let cols = if wide { 2 } else { 1 };
        ui.columns(cols, |c| {
            let (left, right) = if cols == 2 {
                let (l, r) = c.split_at_mut(1);
                (&mut l[0], Some(&mut r[0]))
            } else {
                (&mut c[0], None)
            };
            self.life_card(left, d);
            left.add_space(10.0);
            let target = match right {
                Some(r) => r,
                None => left,
            };
            self.temperature_card(target, d);
            target.add_space(10.0);
            self.errors_card(target, d);
        });
        ui.add_space(10.0);
        widgets::card(ui, |ui| {
            widgets::section(ui, "Key figures");
            ui.add_space(4.0);
            let facts = crate::report::key_facts(d, self.settings.fahrenheit);
            super::pages::kv_grid(ui, "facts", &facts);
        });
    }

    fn life_card(&mut self, ui: &mut Ui, d: &Drive) {
        let p = pal(ui);
        let a = &d.assessment;
        widgets::card(ui, |ui| {
            widgets::section(ui, "Life left");
            ui.add_space(4.0);
            if let Some(w) = a.wear_used_pct {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{} % of the rated life used", w)).font(semibold(15.0)));
                });
                let color = if w >= 90 { p.danger } else if w >= 75 { p.warn } else { p.accent };
                charts::meter(ui, f32::from(w) / 100.0, color, ui.available_width(), 9.0);
                ui.add_space(4.0);
            }
            if a.life_text.is_empty() {
                ui.label(RichText::new("Not enough information for an estimate yet.").color(p.muted));
            } else {
                ui.add(egui::Label::new(&a.life_text).wrap());
            }
            if d.kind.is_ssd() || d.media == "SSD" {
                ui.add_space(8.0);
                let key = d.key();
                if self.st.tbw_for != key {
                    self.st.tbw_for = key.clone();
                    self.st.tbw_text = self.settings.tbw_for(&key).map(|v| format!("{v}")).unwrap_or_default();
                }
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Rated endurance (TBW)").color(p.muted)).on_hover_text(
                        "The amount of data the maker promises the drive can write in its life, in terabytes. It is on the maker's data sheet. DiskForge compares it with what has been written so far.",
                    );
                    let r = ui.add(egui::TextEdit::singleline(&mut self.st.tbw_text).desired_width(70.0).hint_text("e.g. 600"));
                    ui.label("TB");
                    if r.lost_focus() || ui.input(|i| i.key_pressed(egui::Key::Enter)) && r.has_focus() {
                        let v: Option<f64> = self.st.tbw_text.trim().replace(',', ".").parse().ok().filter(|v: &f64| *v > 0.0 && *v < 1e6);
                        let changed = match v {
                            Some(v) => self.settings.rated_tbw.insert(key.clone(), v) != Some(v),
                            None => self.settings.rated_tbw.remove(&key).is_some(),
                        };
                        if changed {
                            self.monitor.check_now();
                        }
                    }
                });
                if let (Some(tb), Some(w)) = (self.settings.tbw_for(&d.key()), a.written_bytes) {
                    let frac = (w as f64 / 1e12 / tb) as f32;
                    ui.label(RichText::new(format!("{} written of {} TB rated ({:.0} %)", fmt_bytes(w), tb, frac * 100.0)).size(12.5).color(p.muted));
                    charts::meter(ui, frac, if frac > 0.9 { p.warn } else { p.info }, ui.available_width(), 7.0);
                }
            }
        });
    }

    fn temperature_card(&self, ui: &mut Ui, d: &Drive) {
        let p = pal(ui);
        let a = &d.assessment;
        let f = self.settings.fahrenheit;
        widgets::card(ui, |ui| {
            widgets::section(ui, "Temperature");
            ui.add_space(4.0);
            let Some(t) = a.temperature_c else {
                ui.label(RichText::new("This drive does not report its temperature.").color(p.muted));
                return;
            };
            let r = &a.temp_range;
            ui.label(RichText::new(fmt_temp(t, f)).font(semibold(26.0)).color(health_color(ui, a.temp_status.worst(Health::Good))));
            // A scale from 0 °C to a little past the critical limit.
            let top = (r.critical + 10.0).max(t + 5.0);
            let parts = [
                (r.ideal_max / top, p.good.gamma_multiply(0.7)),
                ((r.warn - r.ideal_max) / top, p.warn.gamma_multiply(0.55)),
                ((r.critical - r.warn) / top, Color32::from_rgb(0xff, 0x8a, 0x3d).gamma_multiply(0.7)),
                ((top - r.critical) / top, p.danger.gamma_multiply(0.7)),
            ];
            let rect = charts::segmented_bar(ui, &parts, 10.0);
            let x = rect.left() + rect.width() * (t / top).clamp(0.0, 1.0);
            ui.painter().circle_filled(egui::pos2(x, rect.center().y), 7.0, p.text);
            ui.painter().circle_filled(egui::pos2(x, rect.center().y), 4.5, p.card);
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!(
                    "Comfortable up to {}, warm up to {}, too hot from {}{}.",
                    fmt_temp(r.ideal_max, f),
                    fmt_temp(r.warn, f),
                    fmt_temp(r.critical, f),
                    if d.reported_temp_limits.is_some() { " (limits set by the drive itself)" } else { " (typical for this kind of drive)" }
                ))
                .size(12.5)
                .color(p.muted),
            );
        });
    }

    fn errors_card(&self, ui: &mut Ui, d: &Drive) {
        let p = pal(ui);
        let a = &d.assessment;
        widgets::card(ui, |ui| {
            widgets::section(ui, "Errors, explained");
            ui.add_space(4.0);
            let rows: Vec<(&str, Option<u64>, &str)> = vec![
                ("Reallocated sectors", a.reallocated, "Worn-out spots the drive has already replaced with spare ones. A few are not alarming; a growing number is."),
                ("Pending sectors", a.pending, "Spots the drive could not read reliably and is waiting to replace. Data stored there may be lost."),
                ("Uncorrectable sectors", a.uncorrectable, "Spots that could not be read even with error correction."),
                ("Media errors", a.media_errors, "Data the drive could not read or write correctly (NVMe)."),
                ("Cable (CRC) errors", a.crc_errors, "Data damaged on the way between drive and computer. This is almost always the cable or the connector, not the drive itself."),
                ("Unsafe shutdowns", a.unsafe_shutdowns, "Times power was cut without the drive being told first (power cuts, holding the power button). Usually harmless; many in a short time are worth avoiding."),
            ];
            let mut any = false;
            egui::Grid::new(("errors", d.index)).num_columns(2).spacing(vec2(18.0, 6.0)).show(ui, |ui| {
                for (label, v, help) in rows {
                    let Some(v) = v else { continue };
                    any = true;
                    let bad = v > 0 && label != "Unsafe shutdowns";
                    ui.label(RichText::new(label).color(p.muted)).on_hover_text(help);
                    ui.label(RichText::new(fmt_count(v)).font(semibold(14.0)).color(if bad { p.warn } else { p.text })).on_hover_text(help);
                    ui.end_row();
                }
            });
            if !any {
                ui.label(RichText::new("This drive does not report error counters.").color(p.muted));
            } else {
                ui.label(RichText::new("Hover a name for what it means.").size(12.0).color(p.faint));
            }
        });
    }

    fn health_table(&mut self, ui: &mut Ui, d: &Drive) {
        let p = pal(ui);
        if d.attributes.is_empty() {
            let text = if d.smart_note.is_empty() {
                "This drive did not report any health data.".to_string()
            } else {
                format!("No health data: {}.", d.smart_note)
            };
            widgets::empty_state(ui, Icon::HEART, p.muted, "No health data", &text);
            if d.smart_note == crate::collect::drives::NEEDS_ADMIN && !self.elevated {
                ui.vertical_centered(|ui| {
                    if widgets::primary_button(ui, &Icon::SHIELD.with("Restart as administrator"), true).clicked() {
                        let ctx = ui.ctx().clone();
                        self.restart_as_admin(&ctx);
                    }
                });
            }
            return;
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{} values from {}", d.attributes.len(), d.smart_source)).color(p.muted));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                widgets::checkbox(ui, &mut self.st.show_raw, "Technical columns");
            });
        });
        ui.add_space(6.0);
        let raw = self.st.show_raw;
        let ata = d.attributes.iter().any(|a| a.id.is_some());
        widgets::card(ui, |ui| {
            let w = ui.available_width();
            let id_w = if ata { 34.0 } else { 0.0 };
            let name_w = 220.0;
            let value_w = 170.0;
            let status_w = 104.0;
            let tech_w = if raw && ata { 230.0 } else { 0.0 };
            let meaning_w = (w - id_w - name_w - value_w - status_w - tech_w - 40.0).max(160.0);
            let header = |ui: &mut Ui, text: &str, width: f32| {
                ui.allocate_ui_with_layout(vec2(width, 20.0), Layout::left_to_right(Align::Center), |ui| {
                    ui.set_width(width);
                    ui.label(RichText::new(text).size(12.5).color(p.faint));
                });
            };
            ui.horizontal(|ui| {
                if ata {
                    header(ui, "ID", id_w);
                }
                header(ui, "Name", name_w);
                header(ui, "Value", value_w);
                header(ui, "Status", status_w);
                if raw && ata {
                    header(ui, "Now / worst / limit · raw", tech_w);
                }
                header(ui, "What it means", meaning_w);
            });
            widgets::divider(ui);
            for (i, at) in d.attributes.iter().enumerate() {
                let row = ui.horizontal_top(|ui| {
                    let cell = |ui: &mut Ui, width: f32, add: &mut dyn FnMut(&mut Ui)| {
                        ui.allocate_ui_with_layout(vec2(width, 18.0), Layout::top_down(Align::Min), |ui| {
                            ui.set_width(width);
                            add(ui);
                        });
                    };
                    if ata {
                        cell(ui, id_w, &mut |ui| {
                            ui.label(RichText::new(at.id.map(|v| v.to_string()).unwrap_or_default()).color(p.muted));
                        });
                    }
                    cell(ui, name_w, &mut |ui| {
                        ui.add(egui::Label::new(RichText::new(&at.name).font(semibold(13.5))).wrap());
                    });
                    cell(ui, value_w, &mut |ui| {
                        ui.add(egui::Label::new(&at.display).wrap());
                    });
                    cell(ui, status_w, &mut |ui| {
                        widgets::badge(ui, at.status.label(), health_color(ui, at.status));
                    });
                    if raw && ata {
                        cell(ui, tech_w, &mut |ui| {
                            let n = |v: Option<u8>| v.map(|v| v.to_string()).unwrap_or("-".into());
                            ui.label(RichText::new(format!("{} / {} / {}", n(at.current), n(at.worst), n(at.threshold))).monospace().size(12.5));
                            ui.label(RichText::new(&at.raw_hex).monospace().size(12.0).color(p.faint));
                        });
                    }
                    cell(ui, meaning_w, &mut |ui| {
                        ui.add(egui::Label::new(RichText::new(&at.meaning).size(13.0).color(p.muted)).wrap());
                        if !at.verdict.is_empty() {
                            ui.add(egui::Label::new(RichText::new(&at.verdict).size(13.0).color(if at.status >= Health::Watch { health_color(ui, at.status) } else { p.text })).wrap());
                        }
                    });
                });
                let _ = row;
                if i + 1 < d.attributes.len() {
                    ui.add_space(2.0);
                    widgets::divider(ui);
                    ui.add_space(2.0);
                }
            }
        });
        if ata {
            ui.add_space(6.0);
            ui.label(
                RichText::new("For ATA drives, \"Now\" and \"Worst\" are the drive's own 1-to-253 scores (higher is better); when one reaches the limit set by the maker, the drive considers that value failed. Raw values are decoded per maker where the format is known.")
                    .size(12.5)
                    .color(p.faint),
            );
        }
    }

    fn history_view(&mut self, ui: &mut Ui, d: &Drive) {
        let p = pal(ui);
        let hist = self.data.histories.get(&d.key()).cloned().unwrap_or_default();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Show").color(p.muted));
            let options = [(7, "7 days"), (30, "30 days"), (90, "90 days"), (0, "Everything")];
            let cur = options.iter().position(|o| o.0 == self.st.history_days).unwrap_or(2);
            if let Some(i) = widgets::segmented(ui, &options.iter().map(|o| o.1).collect::<Vec<_>>(), cur) {
                self.st.history_days = options[i].0;
            }
            ui.label(RichText::new(format!("{} readings kept", fmt_count(hist.len() as u64))).size(12.5).color(p.faint));
        });
        ui.add_space(8.0);
        if hist.len() < 2 {
            widgets::empty_state(
                ui,
                Icon::CHART,
                p.muted,
                "No history yet",
                if self.settings.keep_history {
                    "DiskForge records the drive's health at every check (every 15 minutes at most while it runs). The charts fill in over the coming days."
                } else {
                    "History is switched off in the settings."
                },
            );
            return;
        }
        let now = if self.demo { crate::demo::NOW } else { crate::util::now_unix() };
        let from = if self.st.history_days == 0 { 0 } else { now.saturating_sub(u64::from(self.st.history_days) * 86_400) };
        let snaps: Vec<&Snapshot> = hist.iter().filter(|s| s.time >= from).collect();
        let x_range = (self.st.history_days != 0).then_some((from as f64, now as f64));
        let pick = |f: &dyn Fn(&Snapshot) -> Option<f64>| -> Vec<(f64, f64)> { snaps.iter().filter_map(|s| f(s).map(|v| (s.time as f64, v))).collect() };
        let x_fmt = |x: f64| local_date(x as u64);
        let fahrenheit = self.settings.fahrenheit;
        let r = &d.assessment.temp_range;
        let mut drew = false;

        let temps = pick(&|s| s.temp.map(f64::from));
        if !temps.is_empty() {
            drew = true;
            let y_fmt = |v: f64| fmt_temp(v as f32, fahrenheit);
            chart_card(ui, "Temperature", "Hover for the reading at a moment.", &ChartSpec {
                height: 170.0,
                series: vec![Series { label: "Temperature", color: p.accent, points: temps }],
                bands: vec![
                    Band { from: f64::from(r.warn), to: f64::from(r.critical), color: p.warn.gamma_multiply(0.08) },
                    Band { from: f64::from(r.critical), to: 200.0, color: p.danger.gamma_multiply(0.10) },
                ],
                y_fmt: &y_fmt,
                x_fmt: &x_fmt,
                zero: false,
                min_span: 15.0,
                x_range,
                fill: false,
            });
        }
        let health = pick(&|s| s.health.map(f64::from));
        let wear = pick(&|s| s.wear.map(f64::from));
        if !health.is_empty() || !wear.is_empty() {
            drew = true;
            let y_fmt = |v: f64| format!("{v:.0} %");
            let mut series = Vec::new();
            if !health.is_empty() {
                series.push(Series { label: "Health", color: p.good, points: health });
            }
            if !wear.is_empty() {
                series.push(Series { label: "Life used", color: p.info, points: wear });
            }
            chart_card(ui, "Health and wear", "", &ChartSpec { height: 170.0, series, bands: vec![], y_fmt: &y_fmt, x_fmt: &x_fmt, zero: true, min_span: 10.0, x_range, fill: false });
        }
        let written = pick(&|s| s.written.map(|v| v as f64));
        if !written.is_empty() {
            drew = true;
            let (div, unit) = charts::byte_unit(written.iter().map(|w| w.1).fold(1.0, f64::max));
            let y_fmt = move |v: f64| format!("{} {unit}", charts::short_number(v));
            let growth = written.last().map(|l| l.1 - written[0].1).unwrap_or(0.0);
            let span_days = (written.last().map(|l| l.0).unwrap_or(0.0) - written[0].0) / 86_400.0;
            let note = if span_days >= 1.0 {
                format!("{} written in this period, about {} a day.", fmt_bytes(growth.max(0.0) as u64), fmt_bytes((growth / span_days).max(0.0) as u64))
            } else {
                String::new()
            };
            let scaled: Vec<(f64, f64)> = written.iter().map(|&(x, y)| (x, y / div)).collect();
            chart_card(ui, "Data written (total)", &note, &ChartSpec {
                height: 170.0,
                series: vec![Series { label: "Written", color: p.accent, points: scaled }],
                bands: vec![],
                y_fmt: &y_fmt,
                x_fmt: &x_fmt,
                zero: false,
                min_span: 1.0,
                x_range,
                fill: true,
            });
        }
        let bad = pick(&|s| s.bad_sectors().map(|v| v as f64));
        let media = pick(&|s| s.media.map(|v| v as f64));
        let crc = pick(&|s| s.crc.map(|v| v as f64));
        if !bad.is_empty() || !media.is_empty() || !crc.is_empty() {
            drew = true;
            let y_fmt = |v: f64| fmt_count(v.max(0.0) as u64);
            let mut series = Vec::new();
            if !bad.is_empty() {
                series.push(Series { label: "Bad sectors (replaced + pending + uncorrectable)", color: p.danger, points: bad });
            }
            if !media.is_empty() {
                series.push(Series { label: "Media errors", color: p.danger, points: media });
            }
            if !crc.is_empty() {
                series.push(Series { label: "Cable (CRC) errors", color: p.warn, points: crc });
            }
            chart_card(ui, "Errors and bad sectors", "A line that rises means the drive is getting worse.", &ChartSpec {
                height: 170.0,
                series,
                bands: vec![],
                y_fmt: &y_fmt,
                x_fmt: &x_fmt,
                zero: true,
                min_span: 5.0,
                x_range,
                fill: false,
            });
        }
        if !drew {
            ui.label(RichText::new("No charted values in this period.").color(p.muted));
        }
        let _ = DriveKind::Other;
    }

    fn partitions_view(&mut self, ui: &mut Ui, d: &Drive) {
        let p = pal(ui);
        let scan = self.data.scan.clone();
        widgets::card(ui, |ui| {
            ui.horizontal(|ui| {
                widgets::section(ui, "Layout");
                ui.label(RichText::new(if d.partition_style.is_empty() { "unknown style".to_string() } else { format!("{} partition style", d.partition_style) }).color(p.muted))
                    .on_hover_text("GPT is the modern layout (needed for drives over 2 TB and for UEFI start-up); MBR is the older one.");
            });
            ui.add_space(6.0);
            if d.partitions.is_empty() || d.size_bytes == 0 {
                ui.label(RichText::new("No partitions reported.").color(p.muted));
                return;
            }
            let colors = [p.accent, p.info, p.good, p.warn, Color32::from_rgb(0x4d, 0x9d, 0xe0), Color32::from_rgb(0xe0, 0x6c, 0x9f)];
            let parts: Vec<(f32, Color32)> = d.partitions.iter().enumerate().map(|(i, pt)| ((pt.size as f64 / d.size_bytes as f64) as f32, colors[i % colors.len()])).collect();
            charts::segmented_bar(ui, &parts, 22.0);
            ui.add_space(8.0);
            egui::Grid::new(("parts", d.index)).num_columns(5).spacing(vec2(22.0, 6.0)).striped(true).show(ui, |ui| {
                for h in ["", "#", "Kind", "Size", "Starts at", "Letter"] {
                    ui.label(RichText::new(h).size(12.5).color(p.faint));
                }
                ui.end_row();
                for (i, pt) in d.partitions.iter().enumerate() {
                    let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), egui::Sense::hover());
                    ui.painter().circle_filled(r.center(), 5.0, colors[i % colors.len()]);
                    ui.label(pt.number.to_string());
                    ui.label(&pt.kind);
                    ui.label(fmt_bytes(pt.size));
                    ui.label(RichText::new(fmt_bytes(pt.offset)).color(p.muted));
                    ui.label(RichText::new(&pt.letter).font(semibold(14.0)));
                    ui.end_row();
                }
            });
            let used: u64 = d.partitions.iter().map(|p| p.size).sum();
            if d.size_bytes > used + (1 << 30) {
                ui.label(RichText::new(format!("{} is not in any partition.", fmt_bytes(d.size_bytes - used))).size(12.5).color(p.muted));
            }
        });
        ui.add_space(10.0);
        let volumes = scan.volumes_of(d.index);
        widgets::card(ui, |ui| {
            widgets::section(ui, "Volumes");
            ui.add_space(4.0);
            if volumes.is_empty() {
                ui.label(RichText::new("No volumes with a drive letter on this drive.").color(p.muted));
            }
            for v in volumes {
                volume_row(ui, v);
                ui.horizontal(|ui| {
                    ui.add_space(30.0);
                    let (text, color) = match v.dirty {
                        Some(true) => ("Windows has marked this volume for a check (it will run at the next start).", p.warn),
                        Some(false) => ("File system clean: no check needed.", p.muted),
                        None => ("Check-disk status: unknown.", p.faint),
                    };
                    ui.label(RichText::new(text).size(12.5).color(color));
                });
                ui.add_space(4.0);
            }
        });
    }

    fn details_view(&mut self, ui: &mut Ui, d: &Drive) {
        let p = pal(ui);
        if !d.smart_note.is_empty() {
            widgets::card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(Icon::INFO.glyph()).color(p.info));
                    ui.add(egui::Label::new(format!("Health data: {}.", d.smart_note)).wrap());
                });
            });
            ui.add_space(10.0);
        }
        let mut reveal = self.st.reveal_serial;
        widgets::card(ui, |ui| {
            widgets::section(ui, "Identity and connection");
            ui.add_space(4.0);
            egui::Grid::new(("identity", d.index)).num_columns(2).spacing(vec2(24.0, 8.0)).show(ui, |ui| {
                for (k, v) in crate::report::identity(d) {
                    if k == "Serial number" {
                        ui.label(RichText::new(&k).color(p.muted));
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(self.serial_text(&d.serial)).monospace());
                            if !d.serial.is_empty() {
                                let (icon, tip) = if reveal { (Icon::HIDE, "Hide the serial number") } else { (Icon::EYE, "Show the serial number") };
                                if widgets::icon_button(ui, icon, tip).clicked() {
                                    reveal = !reveal;
                                }
                                if reveal && widgets::icon_button(ui, Icon::COPY, "Copy the serial number").clicked() {
                                    let _ = crate::sys::copy_to_clipboard(&d.serial);
                                }
                            }
                        });
                        ui.end_row();
                    } else {
                        kv_row(ui, &k, &v, None);
                    }
                }
            });
        });
        self.st.reveal_serial = reveal;
        ui.add_space(10.0);
        widgets::card(ui, |ui| {
            widgets::section(ui, "Features");
            ui.add_space(4.0);
            if d.features.is_empty() {
                ui.label(RichText::new("No features reported.").color(p.muted));
            }
            for f in &d.features {
                ui.horizontal_top(|ui| {
                    let (glyph, color) = match f.state {
                        Some(true) => (Icon::CHECK.glyph(), p.good),
                        Some(false) => (Icon::CLOSE.glyph(), p.faint),
                        None => ("?", p.faint),
                    };
                    ui.allocate_ui_with_layout(vec2(22.0, 20.0), Layout::left_to_right(Align::Center), |ui| {
                        ui.label(RichText::new(glyph).color(color));
                    });
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&f.name).font(semibold(14.0)));
                            ui.label(RichText::new(&f.text).color(p.muted));
                        });
                        ui.add(egui::Label::new(RichText::new(&f.explanation).size(12.5).color(p.faint)).wrap());
                    });
                });
                ui.add_space(4.0);
            }
        });
    }
}

fn chart_card(ui: &mut Ui, title: &str, note: &str, spec: &ChartSpec) {
    let p = pal(ui);
    widgets::card(ui, |ui| {
        ui.horizontal(|ui| {
            widgets::section(ui, title);
            if !note.is_empty() {
                ui.label(RichText::new(note).size(12.5).color(p.muted));
            }
        });
        if spec.series.len() > 1 {
            let items: Vec<(&str, Color32)> = spec.series.iter().map(|s| (s.label, s.color)).collect();
            charts::legend(ui, &items);
        }
        charts::chart(ui, spec);
    });
    ui.add_space(10.0);
}
