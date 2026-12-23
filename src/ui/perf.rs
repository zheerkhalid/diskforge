//! Live activity, the speed test and the surface scan.

use super::app::App;
use super::charts::{self, ChartSpec, Series};
use super::pages::{Job, SURFACE_LENGTHS};
use super::theme::{pal, semibold, Icon};
use super::widgets;
use crate::bench::{self, Op, TestSpec};
use crate::model::DiskSample;
use crate::settings::BENCH_SIZES_MB;
use crate::tray::Note;
use crate::surface::{self, ScanProgress, Speed, BLOCK};
use crate::util::{fmt_bytes, fmt_count, fmt_rate, local_datetime};
use eframe::egui::{self, vec2, Align, Color32, Layout, RichText, ScrollArea, Ui};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

impl App {
    pub(super) fn activity_ui(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        App::page_header(ui, "Activity", "What each drive is doing right now, updated every second.", |_| {});
        let scan = self.data.scan.clone();
        if scan.drives.is_empty() {
            widgets::empty_state(ui, Icon::CHART, p.muted, "No drives yet", "");
            return;
        }
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for d in &scan.drives {
                let samples: Vec<DiskSample> = self.data.activity.get(&d.index).map(|q| q.iter().cloned().collect()).unwrap_or_default();
                let last = samples.last().cloned().unwrap_or_default();
                widgets::card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("{} · {}", d.disk_name(), d.title())).font(semibold(15.5)));
                        let letters = d.letters().join(" ");
                        if !letters.is_empty() {
                            ui.label(RichText::new(letters).color(p.muted));
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 26.0;
                        figure(ui, "Reading", &fmt_rate(last.read_bps), p.accent);
                        figure(ui, "Writing", &fmt_rate(last.write_bps), p.info);
                        figure(ui, "Requests / s", &fmt_count((last.read_iops + last.write_iops).round() as u64), p.text);
                        figure(ui, "Busy", &format!("{:.0} %", last.active_pct), if last.active_pct > 90.0 { p.warn } else { p.text });
                        figure(ui, "Waiting requests", &format!("{:.1}", last.queue_depth), p.text);
                        figure(ui, "Response time", &format!("{:.1} ms", last.avg_ms), if last.avg_ms > 50.0 { p.warn } else { p.text });
                    });
                    ui.add_space(4.0);
                    let n = samples.len() as f64;
                    let x_fmt = |x: f64| {
                        let ago = (n - 1.0 - x).max(0.0).round();
                        if ago < 1.0 { "now".to_string() } else { format!("{ago:.0} s ago") }
                    };
                    let peak = samples.iter().map(|s| s.read_bps.max(s.write_bps)).fold(1.0, f64::max);
                    let (div, unit) = charts::byte_unit(peak);
                    let y_fmt = move |v: f64| format!("{} {unit}/s", charts::short_number(v));
                    let read: Vec<(f64, f64)> = samples.iter().enumerate().map(|(i, s)| (i as f64, s.read_bps / div)).collect();
                    let write: Vec<(f64, f64)> = samples.iter().enumerate().map(|(i, s)| (i as f64, s.write_bps / div)).collect();
                    charts::legend(ui, &[("Reading", p.accent), ("Writing", p.info)]);
                    charts::chart(ui, &ChartSpec {
                        height: 130.0,
                        series: vec![Series { label: "Reading", color: p.accent, points: read }, Series { label: "Writing", color: p.info, points: write }],
                        bands: vec![],
                        y_fmt: &y_fmt,
                        x_fmt: &x_fmt,
                        zero: true,
                        min_span: 1.0,
                        x_range: Some((0.0, (crate::monitor::ACTIVITY_SECONDS - 1) as f64)),
                        fill: true,
                    });
                });
                ui.add_space(10.0);
            }
            ui.label(
                RichText::new("\"Busy\" is the share of time the drive had work to do; \"response time\" is how long a request took on average. Both come from Windows' own disk counters.")
                    .size(12.5)
                    .color(p.faint),
            );
        });
    }

    // ------------------------------------------------------------------------------
    // Speed test
    // ------------------------------------------------------------------------------

    fn load_runs(&mut self) {
        if !self.st.bench_loaded {
            self.st.bench_loaded = true;
            self.st.bench_runs = bench::load_runs(&bench::runs_path());
        }
    }

    pub(super) fn bench_ui(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        self.load_runs();
        App::page_header(ui, "Speed test", "How fast a drive reads and writes, measured on a temporary file.", |_| {});
        let scan = self.data.scan.clone();
        let letters: Vec<String> = scan.volumes.iter().filter(|v| v.kind == "Fixed" || v.kind == "Removable").map(|v| v.mount.clone()).collect();
        if self.settings.bench_letter.is_empty() || !letters.contains(&self.settings.bench_letter) {
            if let Some(l) = letters.first() {
                self.settings.bench_letter = l.clone();
            }
        }
        let running = self.st.bench.is_some();
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            widgets::card(ui, |ui| {
                ui.add_enabled_ui(!running, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Drive");
                        egui::ComboBox::from_id_salt("bench-letter").selected_text(&self.settings.bench_letter).width(90.0).show_ui(ui, |ui| {
                            for l in &letters {
                                let label = match self.drive_of_letter(l) {
                                    Some(d) => format!("{l}  {}", d.title()),
                                    None => l.clone(),
                                };
                                ui.selectable_value(&mut self.settings.bench_letter, l.clone(), label);
                            }
                        });
                        ui.add_space(10.0);
                        ui.label("Test file");
                        egui::ComboBox::from_id_salt("bench-size").selected_text(size_label(self.settings.bench_size_mb)).width(90.0).show_ui(ui, |ui| {
                            for s in BENCH_SIZES_MB {
                                ui.selectable_value(&mut self.settings.bench_size_mb, s, size_label(s));
                            }
                        });
                        ui.add_space(10.0);
                        ui.label("Each test");
                        egui::ComboBox::from_id_salt("bench-seconds").selected_text(format!("{} s", self.settings.bench_seconds)).width(70.0).show_ui(ui, |ui| {
                            for s in [2, 3, 5, 10, 20] {
                                ui.selectable_value(&mut self.settings.bench_seconds, s, format!("{s} s"));
                            }
                        });
                        ui.add_space(10.0);
                        ui.label("Busy test").on_hover_text("The third test: random 4 KiB requests with this many waiting at once (queue depth) and this many threads.");
                        egui::ComboBox::from_id_salt("bench-queue").selected_text(format!("queue {}", self.settings.bench_queue)).width(90.0).show_ui(ui, |ui| {
                            for q in [4, 8, 16, 32, 64] {
                                ui.selectable_value(&mut self.settings.bench_queue, q, format!("queue {q}"));
                            }
                        });
                        egui::ComboBox::from_id_salt("bench-threads").selected_text(format!("{} thread{}", self.settings.bench_threads, if self.settings.bench_threads == 1 { "" } else { "s" })).width(100.0).show_ui(ui, |ui| {
                            for t in [1, 2, 4, 8, 16] {
                                ui.selectable_value(&mut self.settings.bench_threads, t, format!("{t} thread{}", if t == 1 { "" } else { "s" }));
                            }
                        });
                    });
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if running {
                        if widgets::danger_button(ui, &Icon::STOP.with("Stop"), true).clicked() {
                            self.st.stop_all();
                        }
                    } else if widgets::primary_button(ui, &Icon::PLAY.with("Start the test"), !letters.is_empty()).clicked() {
                        self.start_bench();
                    }
                    ui.label(
                        RichText::new(format!(
                            "Writes one temporary {} file on {} with the system cache switched off, and deletes it afterwards. Nothing else on the drive is touched.",
                            size_label(self.settings.bench_size_mb),
                            self.settings.bench_letter
                        ))
                        .size(12.5)
                        .color(p.muted),
                    );
                });
                if let Some(job) = &self.st.bench {
                    let prog = job.progress.lock().map(|g| (g.stage.clone(), g.done)).unwrap_or_default();
                    ui.add_space(8.0);
                    ui.label(RichText::new(&prog.0).color(p.muted));
                    charts::meter(ui, prog.1, p.accent, ui.available_width(), 8.0);
                }
            });
            ui.add_space(10.0);
            // The run to show: the live one, the chosen one or the latest.
            let live: Option<bench::BenchRun> = self.st.bench.as_ref().and_then(|j| {
                j.progress.lock().ok().map(|g| bench::BenchRun { results: g.results.clone(), letter: self.settings.bench_letter.clone(), ..Default::default() })
            });
            let shown = live.or_else(|| {
                let i = if self.st.bench_selected == usize::MAX { self.st.bench_runs.len().checked_sub(1)? } else { self.st.bench_selected };
                self.st.bench_runs.get(i).cloned()
            });
            match shown {
                Some(run) => self.bench_results(ui, &run, running),
                None => widgets::empty_state(ui, Icon::SPEED, p.muted, "No results yet", "Choose a drive and start the test. It takes about half a minute."),
            }
            if !self.st.bench_runs.is_empty() {
                ui.add_space(10.0);
                self.bench_history(ui);
            }
        });
    }

    fn start_bench(&mut self) {
        // Demo mode first: it must not create even the empty test folder.
        if self.demo {
            self.toast("Demo mode: the speed test does not run. The results shown are invented.", false);
            return;
        }
        let letter = self.settings.bench_letter.clone();
        let folder = match bench::test_folder(&letter) {
            Ok(f) => f,
            Err(e) => {
                self.toast(e, true);
                return;
            }
        };
        let tests = bench::standard_tests(self.settings.bench_queue, self.settings.bench_threads);
        let progress = Arc::new(Mutex::new(bench::Progress::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (size, seconds) = (self.settings.bench_size_mb, self.settings.bench_seconds);
        let (p2, s2) = (progress.clone(), stop.clone());
        let handle = std::thread::Builder::new()
            .name("diskforge-bench".into())
            .spawn(move || {
                let mut run = bench::run(&folder, size, seconds, &tests, &s2, &p2);
                run.letter = letter;
                run
            })
            .ok();
        self.st.bench = Some(Job { progress, stop, handle });
    }

    fn bench_results(&mut self, ui: &mut Ui, run: &bench::BenchRun, live: bool) {
        let p = pal(ui);
        widgets::card(ui, |ui| {
            ui.horizontal(|ui| {
                widgets::section(ui, if live { "Results so far" } else { "Results" });
                if !live {
                    ui.label(RichText::new(format!("{} · {} · {} file", local_datetime(run.time), if run.drive.is_empty() { &run.letter } else { &run.drive }, size_label(run.size_mb))).color(p.muted));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::icon_button(ui, Icon::EXPORT, "Save as CSV").clicked() {
                            if let Some(path) = rfd::FileDialog::new().set_title("Save the results").set_file_name(format!("DiskForge speed test {}.csv", crate::util::file_stamp(run.time))).add_filter("CSV", &["csv"]).save_file() {
                                match std::fs::write(&path, bench::run_csv(run)) {
                                    Ok(()) => self.toast("Results saved.", false),
                                    Err(e) => self.toast(format!("Could not save: {e}"), true),
                                }
                            }
                        }
                        if widgets::icon_button(ui, Icon::COPY, "Copy as text").clicked() {
                            match crate::sys::copy_to_clipboard(&bench::run_text(run)) {
                                Ok(()) => self.toast("Results copied.", false),
                                Err(e) => self.toast(e, true),
                            }
                        }
                    });
                }
            });
            ui.add_space(6.0);
            let specs: Vec<TestSpec> = {
                let mut v: Vec<TestSpec> = Vec::new();
                for r in &run.results {
                    if let Some(s) = &r.spec {
                        if !v.contains(s) {
                            v.push(s.clone());
                        }
                    }
                }
                v
            };
            let max = run.results.iter().map(|r| r.mb_s()).fold(1.0, f64::max);
            egui::Grid::new("bench-grid").num_columns(3).spacing(vec2(22.0, 12.0)).show(ui, |ui| {
                ui.label("");
                ui.label(RichText::new("Read").font(semibold(14.0)).color(p.accent));
                ui.label(RichText::new("Write").font(semibold(14.0)).color(p.info));
                ui.end_row();
                for spec in &specs {
                    ui.vertical(|ui| {
                        ui.set_min_width(200.0);
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(RichText::new(spec.short()).font(semibold(14.0)));
                        ui.label(RichText::new(test_meaning(spec)).size(12.0).color(p.faint));
                    });
                    for (op, color) in [(Op::Read, p.accent), (Op::Write, p.info)] {
                        ui.vertical(|ui| {
                            ui.set_min_width(260.0);
                            ui.spacing_mut().item_spacing.y = 2.0;
                            match run.find(spec, op) {
                                Some(r) => {
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(format!("{:.1}", r.mb_s())).font(semibold(20.0)));
                                        ui.label(RichText::new("MB/s").color(p.muted));
                                        ui.label(RichText::new(format!("{} IOPS", fmt_count(r.iops.round() as u64))).size(12.5).color(p.muted));
                                    });
                                    charts::meter(ui, (r.mb_s() / max) as f32, color, 240.0, 6.0);
                                    ui.label(RichText::new(format!("response {:.0} µs avg, {:.0} µs for the slowest 1 %", r.avg_us, r.p99_us)).size(12.0).color(p.faint));
                                    if !r.verdict.is_empty() {
                                        ui.label(RichText::new(&r.verdict).size(12.5).color(if r.verdict.contains("below") { p.warn } else { p.muted }));
                                    }
                                }
                                None => {
                                    ui.label(RichText::new("—").color(p.faint));
                                }
                            }
                        });
                    }
                    ui.end_row();
                }
            });
            if !run.summary.is_empty() {
                ui.add_space(6.0);
                widgets::divider(ui);
                ui.add_space(6.0);
                ui.add(egui::Label::new(&run.summary).wrap());
            }
            if run.cancelled {
                ui.label(RichText::new("This test was stopped before the end.").size(12.5).color(p.warn));
            }
        });
    }

    fn bench_history(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let mut delete: Option<usize> = None;
        widgets::card(ui, |ui| {
            widgets::section(ui, "Earlier tests");
            ui.add_space(4.0);
            let n = self.st.bench_runs.len();
            let selected = if self.st.bench_selected == usize::MAX { n.saturating_sub(1) } else { self.st.bench_selected };
            for i in (0..n).rev() {
                let run = &self.st.bench_runs[i];
                let seq = run.find(&TestSpec::seq(8), Op::Read).map(|r| format!("{:.0} MB/s read", r.mb_s())).unwrap_or_default();
                let rnd = run.find(&TestSpec::rnd(1, 1), Op::Read).map(|r| format!("{:.1} MB/s small reads", r.mb_s())).unwrap_or_default();
                ui.horizontal(|ui| {
                    let label = format!("{}   {}   {}", local_datetime(run.time), if run.drive.is_empty() { &run.letter } else { &run.drive }, run.letter);
                    if ui.selectable_label(i == selected, label).clicked() {
                        self.st.bench_selected = i;
                    }
                    ui.label(RichText::new(format!("{seq}   {rnd}")).color(p.muted));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::icon_button(ui, Icon::CLOSE, "Remove from the list").clicked() {
                            delete = Some(i);
                        }
                    });
                });
            }
        });
        if let Some(i) = delete {
            self.st.bench_runs.remove(i);
            self.st.bench_selected = usize::MAX;
            if !self.demo {
                if let Err(e) = bench::save_runs(&bench::runs_path(), &self.st.bench_runs) {
                    self.toast(e, true);
                }
            }
        }
    }

    // ------------------------------------------------------------------------------
    // Surface scan
    // ------------------------------------------------------------------------------

    pub(super) fn surface_ui(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        App::page_header(ui, "Surface scan", "Reads a drive block by block to find areas that are slow or unreadable. Read-only.", |_| {});
        let scan = self.data.scan.clone();
        if scan.drives.is_empty() {
            widgets::empty_state(ui, Icon::SCAN, p.muted, "No drives yet", "");
            return;
        }
        if scan.drive(self.st.surface_drive).is_none() {
            self.st.surface_drive = scan.drives[0].index;
        }
        let running = self.st.surface.is_some();
        let d = scan.drive(self.st.surface_drive).cloned().unwrap_or_default();
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            if !self.elevated {
                self.admin_banner(ui);
                ui.add_space(8.0);
            }
            widgets::card(ui, |ui| {
                ui.add_enabled_ui(!running, |ui| {
                    let mut sel = self.st.surface_drive;
                    self.drive_chips(ui, &mut sel);
                    self.st.surface_drive = sel;
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label("Start at");
                        let max_gb = (d.size_bytes / 1_000_000_000) as u32;
                        ui.add(egui::DragValue::new(&mut self.st.surface_start_gb).range(0..=max_gb.saturating_sub(1)).suffix(" GB").speed(1.0));
                        ui.add_space(10.0);
                        ui.label("Length");
                        let labels: Vec<&str> = SURFACE_LENGTHS.iter().map(|l| l.1).collect();
                        if let Some(i) = widgets::segmented(ui, &labels, self.st.surface_length) {
                            self.st.surface_length = i;
                        }
                    });
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if running {
                        if widgets::danger_button(ui, &Icon::STOP.with("Stop"), true).clicked() {
                            self.st.stop_all();
                        }
                    } else if widgets::primary_button(ui, &Icon::PLAY.with("Start the scan"), self.elevated && d.size_bytes > 0).clicked() {
                        self.start_surface(&d);
                    }
                    ui.add(egui::Label::new(
                        RichText::new("Only reads. Nothing is written, repaired or moved, so the scan cannot harm data. A whole hard disk takes hours; you can stop at any time, and closing the window to the notification area lets it go on.")
                            .size(12.5)
                            .color(p.muted),
                    ).wrap());
                });
            });
            ui.add_space(10.0);
            let (blocks, total_blocks, start, finished): (Vec<u16>, u64, u64, Option<surface::ScanResult>) = match &self.st.surface {
                Some(job) => {
                    let g = job.progress.lock().map(|g| (g.blocks.clone(), g.total_bytes)).unwrap_or_default();
                    (g.0, g.1.div_ceil(BLOCK), u64::from(self.st.surface_start_gb) * 1_000_000_000, None)
                }
                None => match &self.st.surface_result {
                    Some(r) => (r.blocks.clone(), r.length.div_ceil(BLOCK), r.start, Some(r.clone())),
                    None => (Vec::new(), 0, 0, None),
                },
            };
            if total_blocks == 0 {
                widgets::empty_state(ui, Icon::SCAN, p.muted, "No scan yet", "Choose a drive and a range, then start the scan.");
                return;
            }
            widgets::card(ui, |ui| {
                ui.horizontal(|ui| {
                    widgets::section(ui, "Map");
                    let done = blocks.len() as u64;
                    ui.label(
                        RichText::new(format!(
                            "{} of {} scanned from {}{}",
                            fmt_bytes(done * BLOCK),
                            fmt_bytes(total_blocks * BLOCK),
                            fmt_bytes(start),
                            finished.as_ref().map(|r| format!(" · {} · {:.0} MB/s on average", r.drive, r.average_mb_s())).unwrap_or_default()
                        ))
                        .color(p.muted),
                    );
                });
                if self.st.surface.is_some() {
                    charts::meter(ui, blocks.len() as f32 / total_blocks.max(1) as f32, p.accent, ui.available_width(), 6.0);
                }
                ui.add_space(6.0);
                let per = (total_blocks as usize).div_ceil(4000).max(1);
                let cells_total = (total_blocks as usize).div_ceil(per);
                let cells = surface::cells(&blocks, blocks.len().div_ceil(per));
                let hovered = charts::block_map(ui, &cells, cells_total, 260.0);
                if let Some(i) = hovered {
                    let from = start + (i * per) as u64 * BLOCK;
                    let slice = blocks.get(i * per..((i + 1) * per).min(blocks.len())).unwrap_or(&[]);
                    let worst = slice.iter().copied().max();
                    ui.label(
                        RichText::new(format!(
                            "{} to {}: {}",
                            fmt_bytes(from),
                            fmt_bytes(from + per as u64 * BLOCK),
                            match worst {
                                Some(surface::UNREADABLE) => "could not be read".to_string(),
                                Some(ms) => format!("slowest block {ms} ms"),
                                None => "not scanned yet".to_string(),
                            }
                        ))
                        .size(12.5)
                        .color(p.muted),
                    );
                } else {
                    ui.label(RichText::new(format!("Each square is {} of the drive and shows its slowest block. Hover for details.", fmt_bytes(per as u64 * BLOCK))).size(12.5).color(p.faint));
                }
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    for s in Speed::ALL {
                        let n = blocks.iter().filter(|&&b| Speed::of(b) == s).count();
                        let (r, _) = ui.allocate_exact_size(vec2(12.0, 12.0), egui::Sense::hover());
                        ui.painter().rect_filled(r, 2.0, charts::speed_color(ui, s));
                        ui.label(RichText::new(format!("{}: {}", s.label(), fmt_count(n as u64))).size(12.5).color(p.muted));
                        ui.add_space(10.0);
                    }
                });
                if let Some(r) = finished {
                    ui.add_space(6.0);
                    widgets::divider(ui);
                    ui.add_space(6.0);
                    let color: Color32 = if r.count(Speed::Unreadable) > 0 { p.danger } else if r.count(Speed::VerySlow) > 0 { p.warn } else { p.text };
                    ui.add(egui::Label::new(RichText::new(r.summary()).color(color)).wrap());
                    if !r.error.is_empty() {
                        ui.label(RichText::new(&r.error).color(p.warn));
                    }
                }
            });
            if let Some(r) = &self.st.surface_result {
                let areas = r.problem_areas();
                if !running && !areas.is_empty() {
                    let csv = self.problem_areas_ui(ui, &areas).then(|| (r.areas_csv(), r.time));
                    if let Some((csv, time)) = csv {
                        self.save_areas(&csv, time);
                    }
                }
            }
        });
    }

    /// The list of slow and unreadable areas. True when "Save as CSV" was
    /// clicked.
    fn problem_areas_ui(&self, ui: &mut Ui, areas: &[surface::Area]) -> bool {
        const SHOWN: usize = 50;
        let p = pal(ui);
        let mut save = false;
        ui.add_space(10.0);
        widgets::card(ui, |ui| {
            ui.horizontal(|ui| {
                widgets::section(ui, "Problem areas");
                ui.label(RichText::new("Where the slow and unreadable parts are.").color(p.muted));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    save = widgets::icon_button(ui, Icon::EXPORT, "Save as CSV").clicked();
                });
            });
            ui.add_space(4.0);
            egui::Grid::new("surface-areas").num_columns(4).spacing(vec2(26.0, 6.0)).striped(true).show(ui, |ui| {
                for h in ["Position", "Size", "Result", "Where"] {
                    ui.label(RichText::new(h).size(12.5).color(p.faint));
                }
                ui.end_row();
                // Unreadable ones first: they matter most.
                let mut order: Vec<&surface::Area> = areas.iter().collect();
                order.sort_by_key(|a| (a.speed != Speed::Unreadable, a.from));
                for a in order.into_iter().take(SHOWN) {
                    ui.label(format!("{:.3} GB", a.from as f64 / (1u64 << 30) as f64));
                    ui.label(fmt_bytes(a.to - a.from));
                    match a.slowest_ms {
                        Some(ms) => ui.label(RichText::new(format!("slow, up to {ms} ms")).color(p.warn)),
                        None => ui.label(RichText::new("could not be read").color(p.danger)),
                    };
                    ui.label(&a.place);
                    ui.end_row();
                }
            });
            if areas.len() > SHOWN {
                ui.label(RichText::new(format!("and {} more: save the list to see all.", areas.len() - SHOWN)).size(12.5).color(p.faint));
            }
        });
        save
    }

    fn save_areas(&mut self, csv: &str, time: u64) {
        let name = format!("DiskForge problem areas {}.csv", crate::util::file_stamp(time));
        let Some(path) = rfd::FileDialog::new().set_title("Save the list").set_file_name(name).add_filter("CSV", &["csv"]).save_file() else { return };
        match std::fs::write(&path, csv) {
            Ok(()) => self.toast("List saved.", false),
            Err(e) => self.toast(format!("Could not save: {e}"), true),
        }
    }

    fn start_surface(&mut self, d: &crate::model::Drive) {
        if self.demo {
            self.toast("Demo mode: the scan does not run. The map shown is invented.", false);
            return;
        }
        let (gb, _) = SURFACE_LENGTHS[self.st.surface_length.min(SURFACE_LENGTHS.len() - 1)];
        let (start, length) = surface::range(d.size_bytes, self.st.surface_start_gb, gb);
        if !crate::collect::drives::still_there(d) {
            self.toast("This drive was removed or replaced by another one. Reading the drives again...", true);
            self.monitor.check_now();
            return;
        }
        let path = format!("\\\\.\\PhysicalDrive{}", d.index);
        let label = format!("{} · {}", d.disk_name(), d.title());
        let progress = Arc::new(Mutex::new(ScanProgress::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (p2, s2) = (progress.clone(), stop.clone());
        let (tray, visible, partitions) = (self.tray.clone(), self.monitor.ui_visible.clone(), d.partitions.clone());
        let handle = std::thread::Builder::new()
            .name("diskforge-surface".into())
            .spawn(move || {
                let mut r = surface::scan(&path, &label, start, length, &s2, &p2);
                r.partitions = partitions;
                // Finished while the window is in the notification area.
                if let (false, false, Some(tray)) = (r.cancelled, visible.load(Ordering::Relaxed), &tray) {
                    let bad = !r.error.is_empty() || r.count(Speed::Unreadable) > 0;
                    let text = if r.error.is_empty() { r.summary() } else { r.error.clone() };
                    tray.notify(&format!("Surface scan of {} finished", r.drive), &text, if bad { Note::Warning } else { Note::Info });
                }
                r
            })
            .ok();
        self.st.surface_result = None;
        self.st.surface = Some(Job { progress, stop, handle });
    }
}

fn figure(ui: &mut Ui, label: &str, value: &str, color: Color32) {
    let p = pal(ui);
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.label(RichText::new(label).size(12.0).color(p.faint));
        ui.label(RichText::new(value).font(semibold(16.0)).color(color));
    });
}

fn size_label(mb: u32) -> String {
    if mb >= 1024 {
        format!("{} GiB", mb / 1024)
    } else {
        format!("{mb} MiB")
    }
}

fn test_meaning(spec: &TestSpec) -> &'static str {
    match (spec.pattern, spec.queue > 1) {
        (bench::Pattern::Sequential, true) => "large files, many requests at once",
        (bench::Pattern::Sequential, false) => "large files, one request at a time",
        (bench::Pattern::Random, true) => "small pieces, many at once (busy PC)",
        (bench::Pattern::Random, false) => "small pieces, one at a time (start-up feel)",
    }
}
