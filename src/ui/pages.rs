//! Page state, background jobs (speed test, surface scan), the export
//! dialog and helpers shared by the pages.

use super::app::{health_color, App, Tab};
use super::theme::{pal, pal_ctx, semibold, Icon};
use super::widgets;
use crate::bench::{self, BenchRun, Progress};
use crate::model::{Drive, MASK};
use crate::report::{self, Format};
use crate::surface::{ScanProgress, ScanResult};
use eframe::egui::{self, vec2, CornerRadius, Frame, Margin, RichText, Sense, Stroke, Ui};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DriveView {
    Summary,
    Health,
    History,
    Partitions,
    Details,
}

impl DriveView {
    pub const ALL: [DriveView; 5] = [DriveView::Summary, DriveView::Health, DriveView::History, DriveView::Partitions, DriveView::Details];

    pub fn label(self) -> &'static str {
        match self {
            DriveView::Summary => "Summary",
            DriveView::Health => "Health data",
            DriveView::History => "History",
            DriveView::Partitions => "Partitions",
            DriveView::Details => "Details & features",
        }
    }
}

pub struct Job<P, R> {
    pub progress: Arc<Mutex<P>>,
    pub stop: Arc<AtomicBool>,
    pub handle: Option<JoinHandle<R>>,
}

impl<P, R> Job<P, R> {
    fn finished(&self) -> bool {
        self.handle.as_ref().is_none_or(|h| h.is_finished())
    }
}

pub struct PageState {
    pub drive: u32,
    pub drive_view: DriveView,
    pub reveal_serial: bool,
    /// Health table: show the technical columns.
    pub show_raw: bool,
    /// History: days shown (0 = everything).
    pub history_days: u32,
    pub tbw_text: String,
    pub tbw_for: String,
    // Speed test
    pub bench: Option<Job<Progress, BenchRun>>,
    pub bench_runs: Vec<BenchRun>,
    pub bench_selected: usize,
    pub bench_loaded: bool,
    // Surface scan
    pub surface_drive: u32,
    pub surface_start_gb: u32,
    pub surface_length: usize,
    pub surface: Option<Job<ScanProgress, ScanResult>>,
    pub surface_result: Option<ScanResult>,
    // Export
    pub export_open: bool,
    pub export_format: usize,
    pub export_mask: bool,
    /// When "Delete the health history" was clicked once.
    pub delete_armed: Option<std::time::Instant>,
}

/// Lengths offered for the surface scan, in GB (0 = the whole drive).
pub const SURFACE_LENGTHS: [(u32, &str); 5] = [(1, "1 GB"), (10, "10 GB"), (100, "100 GB"), (500, "500 GB"), (0, "Whole drive")];

impl PageState {
    pub fn new(demo: bool) -> PageState {
        PageState {
            drive: 0,
            drive_view: DriveView::Summary,
            reveal_serial: false,
            show_raw: false,
            history_days: 90,
            tbw_text: String::new(),
            tbw_for: String::new(),
            bench: None,
            bench_runs: if demo { crate::demo::bench_runs() } else { Vec::new() },
            bench_selected: usize::MAX,
            bench_loaded: demo,
            surface_drive: if demo { 2 } else { 0 },
            surface_start_gb: 0,
            surface_length: 1,
            surface: None,
            surface_result: demo.then(crate::demo::surface),
            export_open: false,
            export_format: 0,
            export_mask: true,
            delete_armed: None,
        }
    }

    pub fn open_view(&mut self, name: &str) {
        match name {
            "health" => self.drive_view = DriveView::Health,
            "history" => self.drive_view = DriveView::History,
            "partitions" => self.drive_view = DriveView::Partitions,
            "info" | "details" => self.drive_view = DriveView::Details,
            "export" => self.export_open = true,
            "drive" => self.drive_view = DriveView::Summary,
            _ => {}
        }
    }

    pub fn busy_on(&self, tab: Tab) -> bool {
        match tab {
            Tab::Benchmark => self.bench.is_some(),
            Tab::Surface => self.surface.is_some(),
            _ => false,
        }
    }

    /// Asks a running speed test to stop.
    pub fn stop_bench(&mut self) {
        if let Some(j) = &self.bench {
            j.stop.store(true, Ordering::Relaxed);
        }
    }

    /// Asks running jobs to stop (they end within a moment and clean up).
    pub fn stop_all(&mut self) {
        self.stop_bench();
        if let Some(j) = &self.surface {
            j.stop.store(true, Ordering::Relaxed);
        }
    }

    pub fn wait_all(&mut self) {
        self.stop_all();
        if let Some(mut j) = self.bench.take() {
            if let Some(h) = j.handle.take() {
                let _ = h.join();
            }
        }
        if let Some(mut j) = self.surface.take() {
            if let Some(h) = j.handle.take() {
                let _ = h.join();
            }
        }
    }
}

impl App {
    pub(super) fn page_ui(&mut self, ui: &mut Ui) {
        match self.tab {
            Tab::Overview => self.overview_ui(ui),
            Tab::Drives => self.drive_ui(ui),
            Tab::Activity => self.activity_ui(ui),
            Tab::Benchmark => self.bench_ui(ui),
            Tab::Surface => self.surface_ui(ui),
            Tab::Tools => self.tools_ui(ui),
            Tab::Alerts => self.alerts_ui(ui),
            Tab::Settings => self.settings_ui(ui),
        }
    }

    /// Collects finished jobs and keeps the window updating while they run.
    pub(super) fn poll_jobs(&mut self, ctx: &egui::Context) {
        if self.st.bench.as_ref().is_some_and(|j| j.finished()) {
            let mut job = self.st.bench.take().expect("checked");
            if let Some(Ok(mut run)) = job.handle.take().map(|h| h.join()) {
                let drive = self.drive_of_letter(&run.letter);
                if let Some(d) = &drive {
                    run.drive = format!("{} · {}", d.disk_name(), d.title());
                }
                bench::explain(&mut run, drive.as_ref());
                if run.error.is_empty() && !run.results.is_empty() {
                    self.toast(if run.cancelled { "Speed test stopped. The test file was removed." } else { "Speed test finished. The test file was removed." }, false);
                    self.st.bench_runs.push(run);
                    self.st.bench_selected = usize::MAX;
                    if !self.demo {
                        if let Err(e) = bench::save_runs(&bench::runs_path(), &self.st.bench_runs) {
                            self.toast(e, true);
                        }
                    }
                } else if !run.error.is_empty() {
                    self.toast(run.error.clone(), true);
                } else {
                    self.toast("Speed test stopped.", false);
                }
            }
        } else if self.st.bench.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        }
        if self.st.surface.as_ref().is_some_and(|j| j.finished()) {
            let mut job = self.st.surface.take().expect("checked");
            if let Some(Ok(r)) = job.handle.take().map(|h| h.join()) {
                if !r.error.is_empty() && r.blocks.is_empty() {
                    self.toast(r.error.clone(), true);
                }
                self.st.surface_result = Some(r);
            }
        } else if self.st.surface.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
    }

    /// The physical drive that holds the volume `letter` ("D:").
    pub(super) fn drive_of_letter(&self, letter: &str) -> Option<Drive> {
        let v = self.data.scan.volumes.iter().find(|v| v.mount.eq_ignore_ascii_case(letter))?;
        self.data.scan.drive(v.drive_index?).cloned()
    }

    /// A serial number as shown: hidden until the user reveals it.
    pub(super) fn serial_text(&self, serial: &str) -> String {
        if serial.is_empty() {
            "not reported".into()
        } else if self.st.reveal_serial {
            serial.to_string()
        } else {
            crate::model::mask_serial(serial)
        }
    }

    /// Drive chooser shown at the top of the drive pages.
    pub(super) fn drive_chips(&mut self, ui: &mut Ui, selected: &mut u32) {
        let drives: Vec<(u32, String, crate::model::Health)> = self
            .data
            .scan
            .drives
            .iter()
            .map(|d| (d.index, format!("{} · {}", d.disk_name(), short_model(&d.title())), d.assessment.status))
            .collect();
        ui.horizontal_wrapped(|ui| {
            for (index, label, status) in drives {
                let active = *selected == index;
                let p = pal(ui);
                let color = health_color(ui, status);
                let fill = if active { p.selected } else { p.card };
                let stroke = if active { p.accent } else { p.border };
                let r = Frame::new()
                    .fill(fill)
                    .stroke(Stroke::new(1.0_f32, stroke))
                    .corner_radius(CornerRadius::same(16))
                    .inner_margin(Margin::symmetric(12, 6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (dot, _) = ui.allocate_exact_size(vec2(9.0, 9.0), Sense::hover());
                            ui.painter().circle_filled(dot.center(), 4.5, color);
                            ui.label(RichText::new(label).color(if active { p.text } else { p.muted }));
                        });
                    })
                    .response
                    .interact(Sense::click())
                    .on_hover_text(status.label());
                if r.clicked() {
                    *selected = index;
                }
            }
        });
    }

    pub(super) fn export_dialog(&mut self, ctx: &egui::Context) {
        if !self.st.export_open {
            return;
        }
        let p = pal_ctx(ctx);
        let mut close = false;
        let mut save = false;
        let modal = egui::Modal::new(egui::Id::new("export"))
            .frame(
                Frame::new()
                    .fill(p.card)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .corner_radius(CornerRadius::same(16))
                    .inner_margin(Margin::same(24)),
            )
            .show(ctx, |ui| {
                ui.set_width(460.0);
                ui.label(RichText::new("Export a report").font(semibold(20.0)));
                ui.add_space(4.0);
                ui.label(RichText::new("Everything DiskForge knows about your drives, in one file.").color(p.muted));
                ui.add_space(12.0);
                ui.label("Format");
                if let Some(i) = widgets::segmented(ui, &["HTML page", "Text", "JSON"], self.st.export_format) {
                    self.st.export_format = i;
                }
                ui.add_space(10.0);
                widgets::checkbox(ui, &mut self.st.export_mask, "Hide serial numbers and volume names");
                ui.label(
                    RichText::new(if self.st.export_mask {
                        "Safe to share: serial numbers keep only their last two characters and volume names read \"(hidden)\"."
                    } else {
                        "The report will contain the full serial numbers and the names of your volumes."
                    })
                    .size(12.5)
                    .color(if self.st.export_mask { p.muted } else { p.warn }),
                );
                ui.add_space(16.0);
                // Buttons left to right (no right-to-left layout in dialogs).
                ui.horizontal(|ui| {
                    if widgets::primary_button(ui, &Icon::EXPORT.with("Save..."), self.data.scanned).clicked() {
                        save = true;
                    }
                    if widgets::ghost_button(ui, &Icon::COPY.with("Copy as text")).clicked() {
                        let text = report::render(&self.data.scan, Format::Text, self.st.export_mask, crate::util::now_unix(), self.settings.fahrenheit);
                        match crate::sys::copy_to_clipboard(&text) {
                            Ok(()) => self.toast("The report is on the clipboard.", false),
                            Err(e) => self.toast(e, true),
                        }
                        close = true;
                    }
                    if widgets::ghost_button(ui, "Cancel").clicked() {
                        close = true;
                    }
                });
            });
        if save {
            let format = [Format::Html, Format::Text, Format::Json][self.st.export_format.min(2)];
            let now = crate::util::now_unix();
            let name = format!("DiskForge report {}.{}", crate::util::file_stamp(now), format.extension());
            if let Some(path) = rfd::FileDialog::new()
                .set_title("Save the report")
                .set_file_name(&name)
                .add_filter(format.extension().to_ascii_uppercase(), &[format.extension()])
                .save_file()
            {
                let text = report::render(&self.data.scan, format, self.st.export_mask, now, self.settings.fahrenheit);
                match std::fs::write(&path, text) {
                    Ok(()) => {
                        self.toast("Report saved.", false);
                        if format == Format::Html {
                            let _ = crate::sys::open_file(&path);
                        }
                    }
                    Err(e) => self.toast(format!("Could not save the report: {e}"), true),
                }
                close = true;
            }
        }
        if close || modal.should_close() {
            self.st.export_open = false;
        }
    }
}

/// "Contoso Velocity 990 2TB" stays; very long names are cut.
pub fn short_model(s: &str) -> String {
    let n = s.chars().count();
    if n <= 30 {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(29).collect::<String>())
    }
}

/// One "label: value" row in a two-column table, with an optional
/// explanation shown when hovering the label.
pub fn kv_row(ui: &mut Ui, label: &str, value: &str, hint: Option<&str>) {
    let p = pal(ui);
    let r = ui.label(RichText::new(label).color(p.muted));
    if let Some(h) = hint {
        r.on_hover_text(h);
    }
    if super::bidi::needs_native(value) {
        super::bidi::label(ui, value, 14.0, false, p.text);
    } else {
        ui.add(egui::Label::new(value).wrap());
    }
    ui.end_row();
}

/// A two-column grid of rows.
pub fn kv_grid(ui: &mut Ui, id: &str, rows: &[(String, String)]) {
    egui::Grid::new(id).num_columns(2).spacing(vec2(24.0, 8.0)).striped(false).show(ui, |ui| {
        for (k, v) in rows {
            kv_row(ui, k, v, None);
        }
    });
}

/// A volume name as shown (right-to-left names drawn by Windows).
pub fn volume_label(ui: &mut Ui, label: &str, size: f32, color: egui::Color32) {
    if label.is_empty() {
        ui.label(RichText::new("(no name)").size(size).color(pal(ui).faint));
    } else if label == MASK || !super::bidi::needs_native(label) {
        ui.label(RichText::new(label).size(size).color(color));
    } else {
        super::bidi::label(ui, label, size, false, color);
    }
}
