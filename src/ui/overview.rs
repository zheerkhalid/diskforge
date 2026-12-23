//! The first page: every drive with its verdict, in plain words.

use super::app::{health_color, App, Tab};
use super::charts;
use super::pages::{volume_label, DriveView};
use super::theme::{pal, regular, semibold, Icon};
use super::widgets;
use crate::model::{Drive, Health, Volume};
use crate::util::{fmt_bytes, fmt_count, fmt_temp};
use eframe::egui::{self, vec2, Align, CornerRadius, Frame, Layout, Margin, RichText, ScrollArea, Sense, Stroke, Ui};

impl App {
    pub(super) fn overview_ui(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let scan = self.data.scan.clone();
        let subtitle = if !self.data.scanned {
            "Reading your drives...".to_string()
        } else {
            let worst = scan.worst();
            match worst {
                Health::Good if scan.unknown() > 0 => {
                    let (n, bad) = (scan.drives.len() - scan.unknown(), scan.unknown());
                    format!("{n} drive{} healthy. The health of {bad} could not be read.", if n == 1 { " looks" } else { "s look" })
                }
                Health::Good => format!("All {} drive{} look healthy.", scan.drives.len(), if scan.drives.len() == 1 { "" } else { "s" }),
                Health::Unknown => "DiskForge could not read the health of every drive.".into(),
                _ => {
                    let n = scan.drives.iter().filter(|d| d.assessment.status >= Health::Watch).count();
                    format!("{n} drive{} need{} your attention.", if n == 1 { "" } else { "s" }, if n == 1 { "s" } else { "" })
                }
            }
        };
        App::page_header(ui, "Your drives", &subtitle, |_| {});
        if !self.data.scanned {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.spinner();
                ui.label(RichText::new("Reading the drives' health...").color(p.muted));
            });
            return;
        }
        if scan.drives.is_empty() {
            widgets::empty_state(ui, Icon::DRIVE, p.muted, "No drives found", "Windows did not report any physical drives that DiskForge can read.");
            return;
        }
        let mut open: Option<(u32, DriveView)> = None;
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let needs_admin = !self.elevated && scan.drives.iter().any(|d| d.smart_note == crate::collect::drives::NEEDS_ADMIN);
            if needs_admin {
                self.admin_banner(ui);
                ui.add_space(8.0);
            }
            for d in &scan.drives {
                let volumes = scan.volumes_of(d.index);
                if let Some(v) = self.drive_card(ui, d, &volumes) {
                    open = Some((d.index, v));
                }
                ui.add_space(10.0);
            }
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "No warning is not a guarantee: many drives fail without any sign in their health data. Keep a backup of anything you would miss.",
                )
                .size(12.5)
                .color(p.faint),
            );
        });
        if let Some((index, view)) = open {
            self.st.drive = index;
            self.st.drive_view = view;
            self.tab = Tab::Drives;
        }
    }

    pub(super) fn admin_banner(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let mut restart = false;
        Frame::new()
            .fill(p.info.gamma_multiply(0.12))
            .stroke(Stroke::new(1.0_f32, p.info.gamma_multiply(0.5)))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::symmetric(16, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(Icon::SHIELD.glyph()).size(20.0).color(p.info));
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Some drives need administrator rights").font(semibold(14.5)));
                        ui.label(
                            RichText::new("Windows only lets administrators read the health data of SATA and most USB drives. DiskForge still only reads; it never changes anything.")
                                .size(12.5)
                                .color(p.muted),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::primary_button(ui, "Restart as administrator", true).clicked() {
                            restart = true;
                        }
                    });
                });
            });
        if restart {
            let ctx = ui.ctx().clone();
            self.restart_as_admin(&ctx);
        }
    }

    /// One drive. Returns the sub-page to open when clicked.
    fn drive_card(&self, ui: &mut Ui, d: &Drive, volumes: &[&Volume]) -> Option<DriveView> {
        let p = pal(ui);
        let a = &d.assessment;
        let color = health_color(ui, a.status);
        let mut open = None;
        let resp = Frame::new()
            .fill(p.card)
            .stroke(Stroke::new(1.0_f32, p.border))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::same(18))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_top(|ui| {
                    let (big, small) = match a.health_pct {
                        Some(pct) => (format!("{pct}%"), a.status.label().to_string()),
                        None => ("?".to_string(), a.status.label().to_string()),
                    };
                    charts::ring(ui, 116.0, a.health_pct.map(|v| f32::from(v) / 100.0), color, &big, &small);
                    ui.add_space(12.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(d.title()).font(semibold(18.0)));
                            widgets::badge(ui, a.status.label(), color);
                        });
                        let mut line = vec![d.disk_name(), d.type_label(), fmt_bytes(d.size_bytes)];
                        if !d.link.is_empty() {
                            line.push(d.link.clone());
                        }
                        ui.label(RichText::new(line.join("  ·  ")).color(p.muted));
                        ui.add_space(2.0);
                        ui.add(egui::Label::new(RichText::new(&a.headline).size(14.5)).wrap());
                        for r in a.reasons.iter().take(3) {
                            ui.horizontal_top(|ui| {
                                ui.label(RichText::new("•").color(health_color(ui, r.severity)));
                                ui.add(egui::Label::new(RichText::new(&r.text).size(13.0).color(p.muted)).wrap());
                            });
                        }
                        if a.reasons.len() > 3 {
                            ui.label(RichText::new(format!("and {} more", a.reasons.len() - 3)).size(12.5).color(p.faint));
                        }
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 22.0;
                            if let Some(t) = a.temperature_c {
                                stat(ui, "Temperature", &fmt_temp(t, self.settings.fahrenheit), health_color(ui, a.temp_status.worst(Health::Good)));
                            }
                            if let Some(h) = a.power_on_hours {
                                stat(ui, "Powered on", &format!("{} h", fmt_count(h)), p.text);
                            }
                            if let Some(w) = a.written_bytes {
                                stat(ui, "Written", &fmt_bytes(w), p.text);
                            }
                            if let Some(w) = a.wear_used_pct {
                                stat(ui, "Life used", &format!("{w} %"), p.text);
                            }
                            if let Some(y) = a.life_years {
                                stat(ui, "Life left", &crate::health::years_text(f64::from(y)), p.text);
                            }
                        });
                        if !volumes.is_empty() {
                            ui.add_space(8.0);
                            for v in volumes {
                                volume_row(ui, v);
                            }
                        }
                    });
                });
            })
            .response;
        let resp = resp.interact(Sense::click());
        if resp.hovered() {
            ui.painter().rect_stroke(resp.rect, CornerRadius::same(14), Stroke::new(1.0_f32, p.accent.gamma_multiply(0.6)), egui::StrokeKind::Inside);
        }
        if resp.on_hover_text("Open this drive's details").clicked() {
            open = Some(DriveView::Summary);
        }
        open
    }
}

fn stat(ui: &mut Ui, label: &str, value: &str, color: egui::Color32) {
    let p = pal(ui);
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.label(RichText::new(label).size(12.0).color(p.faint));
        ui.label(RichText::new(value).font(semibold(15.5)).color(color));
    });
}

/// "C:  Windows   [bar]  1.1 TB free of 2 TB".
pub fn volume_row(ui: &mut Ui, v: &Volume) {
    let p = pal(ui);
    ui.horizontal(|ui| {
        ui.label(RichText::new(&v.mount).font(semibold(13.5)));
        ui.allocate_ui_with_layout(vec2(140.0, 20.0), Layout::left_to_right(Align::Center), |ui| {
            ui.set_width(140.0);
            volume_label(ui, &v.label, 13.0, p.muted);
        });
        let used = v.used_pct() / 100.0;
        let color = if used > 0.95 { p.danger } else if used > 0.85 { p.warn } else { p.accent };
        charts::meter(ui, used, color, 200.0, 7.0);
        ui.label(
            RichText::new(format!("{} free of {}  ·  {}", fmt_bytes(v.free), fmt_bytes(v.total), v.filesystem))
                .font(regular(12.5))
                .color(p.muted),
        );
        if v.bitlocker == Some(true) {
            ui.label(RichText::new("BitLocker").size(12.0).color(p.good));
        }
    });
}
