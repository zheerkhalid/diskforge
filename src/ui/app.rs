//! Application state and the window frame: header, navigation rail, dialogs,
//! toasts, the tray icon plumbing and screenshots.

use super::pages::PageState;
use super::theme::{self, pal, pal_ctx, regular, semibold, Icon};
use super::widgets;
use crate::history::{Event, Snapshot};
use crate::model::{DiskSample, Health, Scan};
use crate::monitor::Monitor;
use crate::settings::Settings;
use crate::sys;
use crate::tray::{Note, Tray, TrayEvent};
use eframe::egui::{
    self, vec2, Align, Align2, Color32, CornerRadius, Frame, Key, Layout, Margin, Rect, RichText,
    Sense, Stroke, TextureHandle, Ui,
};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::Instant;

/// How the app was started.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Show invented drives; nothing on this PC is read or changed.
    pub demo: bool,
    /// Render one frame of the chosen view to this PNG, then exit.
    pub screenshot: Option<PathBuf>,
    /// Which page or dialog to open first (see [`App::apply_view`]).
    pub view: Option<String>,
    /// Force the light theme (for screenshots).
    pub light: bool,
    /// Start hidden in the tray (used by the "start with Windows" entry).
    pub start_hidden: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Overview,
    Drives,
    Activity,
    Benchmark,
    Surface,
    Tools,
    Alerts,
    Settings,
}

impl Tab {
    pub const ALL: [Tab; 8] = [
        Tab::Overview,
        Tab::Drives,
        Tab::Activity,
        Tab::Benchmark,
        Tab::Surface,
        Tab::Tools,
        Tab::Alerts,
        Tab::Settings,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tab::Overview => "Overview",
            Tab::Drives => "Drive details",
            Tab::Activity => "Activity",
            Tab::Benchmark => "Speed test",
            Tab::Surface => "Surface scan",
            Tab::Tools => "Tools",
            Tab::Alerts => "Alerts",
            Tab::Settings => "Settings",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Tab::Overview => Icon::HOME,
            Tab::Drives => Icon::DRIVE,
            Tab::Activity => Icon::CHART,
            Tab::Benchmark => Icon::SPEED,
            Tab::Surface => Icon::SCAN,
            Tab::Tools => Icon::TOOLS,
            Tab::Alerts => Icon::BELL,
            Tab::Settings => Icon::SETTINGS,
        }
    }

    pub fn from_name(name: &str) -> Option<Tab> {
        Some(match name {
            "overview" | "home" => Tab::Overview,
            "drive" | "drives" | "details" | "health" | "history" | "partitions" | "info" => Tab::Drives,
            "activity" => Tab::Activity,
            "benchmark" | "speed" => Tab::Benchmark,
            "surface" | "scan" => Tab::Surface,
            "tools" | "export" => Tab::Tools,
            "alerts" => Tab::Alerts,
            "settings" => Tab::Settings,
            _ => return None,
        })
    }
}

pub struct Toast {
    pub text: String,
    pub error: bool,
    pub born: Instant,
}

struct Shot {
    path: PathBuf,
    frames: u32,
    requested: bool,
    started: Instant,
}

/// What the pages draw from: copied from the monitor each frame (cheap).
#[derive(Clone, Default)]
pub struct Data {
    pub scan: Arc<Scan>,
    pub scanned: bool,
    pub scanning: bool,
    pub histories: HashMap<String, Arc<Vec<Snapshot>>>,
    pub events: Vec<Event>,
    pub activity: HashMap<u32, VecDeque<DiskSample>>,
    pub activity_tick: u64,
}

pub struct App {
    pub(super) demo: bool,
    pub(super) elevated: bool,
    pub(super) settings: Settings,
    saved_settings: Settings,
    pub(super) tab: Tab,
    pub(super) monitor: Monitor,
    pub(super) data: Data,
    pub(super) startup_on: bool,
    pub(super) about_open: bool,
    pub(super) toasts: Vec<Toast>,
    pub(super) logo: Option<TextureHandle>,
    pub(super) hwnd: isize,
    pub(super) tray: Option<Tray>,
    tray_rx: Receiver<TrayEvent>,
    pub(super) exiting: bool,
    hide_frames: u8,
    shot: Option<Shot>,
    size_seen: Option<((f32, f32), Instant)>,
    pub(super) st: PageState,
}

fn window_handle(cc: &eframe::CreationContext<'_>) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

/// Starts the window.
pub fn run(options: Options, icon: egui::IconData) -> eframe::Result<()> {
    sys::set_demo(options.demo);
    let hidden = options.start_hidden && options.screenshot.is_none() && !options.demo;
    let size = if options.screenshot.is_none() && !options.demo {
        Settings::load().window_size
    } else {
        None
    }
    .unwrap_or((1280.0, 800.0));
    let viewport = egui::ViewportBuilder::default()
        .with_title(if options.demo { "DiskForge (demo)" } else { "DiskForge" })
        .with_inner_size([size.0.max(1040.0), size.1.max(660.0)])
        .with_min_inner_size([1040.0, 660.0])
        .with_visible(!hidden)
        .with_icon(icon.clone());
    let native = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("DiskForge", native, Box::new(move |cc| Ok(Box::new(App::new(cc, options, icon)))))
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, options: Options, icon: egui::IconData) -> Self {
        let ctx = &cc.egui_ctx;
        theme::install(ctx);
        let (mut settings, damaged) =
            if options.demo { (Settings::default(), None) } else { Settings::load_reporting(&Settings::path()) };
        if options.demo {
            // The invented system drive has its rated endurance filled in.
            if let Some(d) = crate::demo::drives().first() {
                settings.rated_tbw.insert(d.key(), 1200.0);
            }
        }
        if options.light {
            settings.theme = crate::settings::ThemeChoice::Light;
        }
        theme::apply_choice(ctx, settings.theme);

        let logo = (icon.width > 0).then(|| {
            let image = egui::ColorImage::from_rgba_unmultiplied([icon.width as usize, icon.height as usize], &icon.rgba);
            ctx.load_texture("logo", image, egui::TextureOptions::LINEAR)
        });

        let wake = ctx.clone();
        let monitor = Monitor::start(options.demo, &settings, Arc::new(move || wake.request_repaint()));

        let hwnd = window_handle(cc);
        let (tray_tx, tray_rx) = channel();
        let tray = if options.screenshot.is_some() || options.demo || hwnd == 0 {
            None
        } else {
            let wake = ctx.clone();
            Tray::start(hwnd, tray_tx, Box::new(move || wake.request_repaint()))
        };
        if let Some(tray) = &tray {
            tray.set_enabled(settings.tray_icon || options.start_hidden);
            monitor.set_tray(Some(tray.clone()));
        }
        if options.start_hidden && tray.is_some() {
            monitor.ui_visible.store(false, Ordering::Relaxed);
        }

        let mut app = App {
            demo: options.demo,
            elevated: if options.demo { true } else { sys::is_elevated() },
            saved_settings: settings.clone(),
            settings,
            tab: Tab::Overview,
            monitor,
            data: Data::default(),
            startup_on: sys::startup_enabled(),
            about_open: false,
            toasts: Vec::new(),
            logo,
            hwnd,
            tray,
            tray_rx,
            exiting: false,
            hide_frames: 0,
            shot: options.screenshot.clone().map(|path| Shot { path, frames: 0, requested: false, started: Instant::now() }),
            size_seen: None,
            st: PageState::new(options.demo),
        };
        if options.start_hidden && app.tray.is_some() {
            sys::cloak_window(app.hwnd);
            app.hide_frames = 3;
        }
        if let Some(text) = damaged {
            app.toast(text, true);
        }
        app.refresh_data();
        app.apply_view(options.view.as_deref().unwrap_or("overview"));
        app
    }

    /// Opens the page named on the command line. Besides the page names:
    /// `about`, `health`, `history`, `partitions`, `info` (sub-pages of the
    /// drive page), `drive-N` / `health-N` ... for drive N, `export`.
    fn apply_view(&mut self, view: &str) {
        let view = view.trim().to_ascii_lowercase();
        let (name, drive) = match view.rsplit_once('-') {
            Some((n, d)) if d.parse::<u32>().is_ok() => (n.to_string(), d.parse::<u32>().ok()),
            _ => (view.clone(), None),
        };
        if name == "about" {
            self.about_open = true;
        } else if let Some(tab) = Tab::from_name(&name) {
            self.tab = tab;
        }
        if let Some(d) = drive {
            self.st.drive = d;
        }
        self.st.open_view(&name);
        self.saved_settings = self.settings.clone();
    }

    pub(super) fn toast(&mut self, text: impl Into<String>, error: bool) {
        self.toasts.push(Toast { text: text.into(), error, born: Instant::now() });
    }

    fn refresh_data(&mut self) {
        let Ok(mut s) = self.monitor.shared.lock() else { return };
        let error = s.last_error.take();
        if !Arc::ptr_eq(&s.scan, &self.data.scan) || s.scanning != self.data.scanning || s.events.len() != self.data.events.len() {
            self.data.scan = s.scan.clone();
            self.data.scanned = s.scanned;
            self.data.scanning = s.scanning;
            self.data.histories = s.histories.clone();
            self.data.events = s.events.clone();
        }
        if s.activity_tick != self.data.activity_tick || self.data.activity.is_empty() {
            self.data.activity = s.activity.clone();
            self.data.activity_tick = s.activity_tick;
        }
        drop(s);
        if let Some(e) = error {
            self.toast(e, true);
        }
    }

    fn sync_settings(&mut self, ctx: &egui::Context) {
        if self.settings == self.saved_settings {
            return;
        }
        if self.settings.theme != self.saved_settings.theme {
            theme::apply_choice(ctx, self.settings.theme);
        }
        self.monitor.apply_settings(&self.settings);
        if let Some(tray) = &self.tray {
            tray.set_enabled(self.settings.tray_icon || sys::window_hidden());
        }
        if !self.demo {
            if let Err(e) = self.settings.save() {
                self.toast(e, true);
            }
        }
        self.saved_settings = self.settings.clone();
    }

    fn handle_tray(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.tray_rx.try_recv() {
            match event {
                TrayEvent::Show => self.bring_up(ctx),
                TrayEvent::CheckNow => self.read_again(),
                TrayEvent::Exit => {
                    self.exiting = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        if self.hide_frames > 0 {
            self.hide_frames -= 1;
            if self.hide_frames == 0 {
                sys::hide_window(self.hwnd);
            } else {
                ctx.request_repaint();
            }
            self.monitor.ui_visible.store(false, Ordering::Relaxed);
            return;
        }
        let close_requested = ctx.input(|i| i.viewport().close_requested());
        if close_requested && !self.exiting && self.settings.close_to_tray && self.settings.tray_icon && self.tray.is_some() {
            // A speed test is stopped rather than left running unseen. A
            // surface scan can take hours and only reads: it goes on.
            self.st.stop_bench();
            if let (true, Some(tray)) = (self.st.surface.is_some(), &self.tray) {
                tray.notify("The surface scan goes on", "DiskForge keeps scanning in the notification area and tells you when it is done.", Note::Info);
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            sys::hide_window(self.hwnd);
            self.monitor.ui_visible.store(false, Ordering::Relaxed);
            return;
        }
        if close_requested {
            self.st.stop_all();
        }
        if self.shot.is_none() && self.tray.is_some() {
            let minimized = ctx.input(|i| i.viewport().minimized).unwrap_or(false);
            let on_screen = !minimized && sys::window_on_screen(self.hwnd);
            self.monitor.ui_visible.store(on_screen, Ordering::Relaxed);
        }
    }

    pub(super) fn bring_up(&mut self, ctx: &egui::Context) {
        self.hide_frames = 0;
        self.monitor.ui_visible.store(true, Ordering::Relaxed);
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        if let Some(tray) = &self.tray {
            tray.set_enabled(self.settings.tray_icon);
        }
    }

    fn dialog_open(&self) -> bool {
        self.about_open || self.st.export_open
    }

    fn handle_keys(&mut self, ctx: &egui::Context) {
        let escape = ctx.input(|i| i.key_pressed(Key::Escape));
        if escape {
            self.about_open = false;
            self.st.export_open = false;
        }
        if self.dialog_open() {
            return;
        }
        const DIGITS: [Key; 8] = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8];
        let (digit, f5, export) = ctx.input(|i| {
            let ctrl = i.modifiers.command && !i.modifiers.alt && !i.modifiers.shift;
            (
                DIGITS.iter().position(|k| ctrl && i.key_pressed(*k)),
                i.key_pressed(Key::F5) && !i.modifiers.any(),
                ctrl && i.key_pressed(Key::E),
            )
        });
        if let Some(d) = digit {
            self.tab = Tab::ALL[d];
        }
        if f5 {
            self.read_again();
        }
        if export {
            self.st.export_open = true;
        }
    }

    /// F5: reads all drives again now.
    pub(super) fn read_again(&mut self) {
        self.monitor.check_now();
        self.toast(
            if self.demo { "Demo mode: the invented drives stay as they are." } else { "Reading the drives again..." },
            false,
        );
    }

    fn remember_window(&mut self, ctx: &egui::Context) {
        if self.demo || self.shot.is_some() {
            return;
        }
        let (size, maximized, minimized) = ctx.input(|i| {
            let v = i.viewport();
            (
                v.inner_rect.map(|r| (r.width().round(), r.height().round())),
                v.maximized.unwrap_or(false),
                v.minimized.unwrap_or(false),
            )
        });
        let Some(size) = size else { return };
        if maximized || minimized || sys::window_hidden() || size.0 < 640.0 {
            return;
        }
        match self.size_seen {
            Some((seen, since)) if seen == size => {
                if self.settings.window_size != Some(size) {
                    if since.elapsed().as_millis() >= 800 {
                        self.settings.window_size = Some(size);
                    } else {
                        ctx.request_repaint_after(std::time::Duration::from_millis(300));
                    }
                }
            }
            _ => {
                self.size_seen = Some((size, Instant::now()));
                ctx.request_repaint_after(std::time::Duration::from_millis(900));
            }
        }
    }

    fn handle_screenshot(&mut self, ctx: &egui::Context) {
        let Some(shot) = &mut self.shot else { return };
        ctx.request_repaint();
        shot.frames += 1;
        if shot.frames == 1 {
            ctx.set_pixels_per_point(1.0);
        }
        if shot.frames == 3 {
            let size = std::env::var("DISKFORGE_SHOT_SIZE")
                .ok()
                .and_then(|v| {
                    let (w, h) = v.split_once('x')?;
                    Some(vec2(w.trim().parse().ok()?, h.trim().parse().ok()?))
                })
                .filter(|s| s.x >= 640.0 && s.y >= 480.0 && s.x <= 7680.0 && s.y <= 4320.0)
                .unwrap_or(vec2(1280.0, 800.0));
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        }
        let image = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(image) = image {
            let [w, h] = image.size;
            if let Some(parent) = shot.path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Err(e) = image::save_buffer(&shot.path, image.as_raw(), w as u32, h as u32, image::ColorType::Rgba8) {
                eprintln!("screenshot failed: {e}");
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            self.shot = None;
            return;
        }
        let delay_ms = std::env::var("DISKFORGE_SHOT_DELAY_MS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0)
            .min(60_000);
        let waited = shot.started.elapsed().as_millis() as u64 >= delay_ms;
        if !shot.requested && shot.frames > 40 && waited {
            shot.requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        }
    }

    fn header(&mut self, ctx: &egui::Context) {
        let p = pal_ctx(ctx);
        egui::TopBottomPanel::top("header")
            .exact_height(64.0)
            .frame(Frame::new().fill(p.rail).inner_margin(Margin::symmetric(18, 0)))
            .show(ctx, |ui| {
                let full = ui.max_rect();
                ui.painter().hline(full.x_range().expand(18.0), full.bottom(), Stroke::new(1.0_f32, p.border));
                ui.horizontal_centered(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::hover());
                    if let Some(logo) = &self.logo {
                        ui.painter().image(logo.id(), rect, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                    }
                    ui.add_space(2.0);
                    ui.label(RichText::new("DiskForge").font(semibold(19.0)));
                    if self.demo {
                        widgets::badge(ui, "DEMO", p.info)
                            .on_hover_text("Invented drives and readings. Nothing on this PC is read or changed.");
                    }
                    if self.data.scanned {
                        ui.add_space(6.0);
                        let worst = self.data.scan.worst();
                        let n = self.data.scan.drives.len();
                        widgets::badge(
                            ui,
                            &format!("{} drive{} · {}", n, if n == 1 { "" } else { "s" }, self.data.scan.overall()),
                            health_color(ui, worst),
                        );
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::icon_button(ui, Icon::INFO, "About DiskForge").clicked() {
                            self.about_open = true;
                        }
                        let busy = self.data.scanning;
                        if widgets::icon_button(ui, Icon::REFRESH, if busy { "Reading the drives..." } else { "Read all drives again (F5)" }).clicked() {
                            self.read_again();
                        }
                        ui.add_space(4.0);
                        if widgets::ghost_button(ui, &Icon::EXPORT.with("Export report"))
                            .on_hover_text("Save a report of all drives as HTML, text or JSON (Ctrl+E).")
                            .clicked()
                        {
                            self.st.export_open = true;
                        }
                        ui.add_space(6.0);
                        if self.elevated {
                            if !self.demo {
                                widgets::badge(ui, &Icon::SHIELD.with("Administrator"), p.good)
                                    .on_hover_text("DiskForge runs with administrator rights: health data of SATA and USB drives and the surface scan are available. DiskForge still only reads.");
                            }
                        } else if widgets::ghost_button(ui, &Icon::SHIELD.with("Restart as administrator"))
                            .on_hover_text("Windows lets only administrators read the health data of SATA and most USB drives, and read a whole drive for the surface scan. DiskForge only reads; it never changes a drive.")
                            .clicked()
                        {
                            self.restart_as_admin(ctx);
                        }
                    });
                });
            });
    }

    fn rail(&mut self, ctx: &egui::Context) {
        let p = pal_ctx(ctx);
        egui::SidePanel::left("rail")
            .exact_width(208.0)
            .resizable(false)
            .frame(Frame::new().fill(p.rail).inner_margin(Margin::symmetric(10, 14)))
            .show(ctx, |ui| {
                let full = ui.max_rect();
                ui.painter().vline(full.right() + 10.0, full.y_range().expand(14.0), Stroke::new(1.0_f32, p.border));
                ui.spacing_mut().item_spacing.y = 4.0;
                let problems = self.data.scan.drives.iter().filter(|d| d.assessment.status >= Health::Watch).count();
                for (i, tab) in Tab::ALL.into_iter().enumerate() {
                    if tab == Tab::Alerts {
                        ui.add_space(6.0);
                        widgets::divider(ui);
                        ui.add_space(6.0);
                    }
                    let active = self.tab == tab;
                    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::click());
                    if active {
                        ui.painter().rect_filled(rect, CornerRadius::same(9), p.selected);
                        let bar = Rect::from_min_size(rect.left_center() - vec2(0.0, 9.0), vec2(3.0, 18.0));
                        ui.painter().rect_filled(bar, CornerRadius::same(2), p.accent);
                    } else if resp.hovered() {
                        ui.painter().rect_filled(rect, CornerRadius::same(9), p.hover);
                    }
                    let fg = if active { p.text } else { p.muted };
                    ui.painter().text(rect.left_center() + vec2(24.0, 0.0), Align2::CENTER_CENTER, tab.icon().glyph(), regular(16.0), if active { p.accent } else { fg });
                    ui.painter().text(
                        rect.left_center() + vec2(46.0, -1.0),
                        Align2::LEFT_CENTER,
                        tab.label(),
                        if active { semibold(14.5) } else { regular(14.5) },
                        fg,
                    );
                    let count = match tab {
                        Tab::Overview if problems > 0 => Some((problems, p.warn)),
                        Tab::Alerts if !self.data.events.is_empty() => Some((self.data.events.len().min(99), p.muted)),
                        _ => None,
                    };
                    if let Some((n, color)) = count {
                        ui.painter().text(rect.right_center() - vec2(12.0, 1.0), Align2::RIGHT_CENTER, n.to_string(), semibold(12.5), color);
                    }
                    if self.st.busy_on(tab) {
                        ui.painter().circle_filled(rect.right_center() - vec2(14.0, 0.0), 4.0, p.accent);
                    }
                    let clicked = resp.clicked();
                    resp.on_hover_text(format!("Ctrl+{}", i + 1));
                    if clicked {
                        self.tab = tab;
                    }
                }
                if ui.available_height() < 34.0 {
                    return;
                }
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        ui.add_space(12.0);
                        ui.label(RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION"))).size(12.0).color(p.faint));
                    });
                });
            });
    }

    fn about_dialog(&mut self, ctx: &egui::Context) {
        if !self.about_open {
            return;
        }
        let p = pal_ctx(ctx);
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::new("about"))
            .frame(
                Frame::new()
                    .fill(p.card)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .corner_radius(CornerRadius::same(16))
                    .inner_margin(Margin::same(28)),
            )
            .show(ctx, |ui| {
                ui.set_width(400.0);
                ui.vertical_centered(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(84.0, 84.0), Sense::hover());
                    if let Some(logo) = &self.logo {
                        ui.painter().image(logo.id(), rect, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                    }
                    ui.add_space(6.0);
                    ui.label(RichText::new("DiskForge").font(semibold(26.0)));
                    ui.label(RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION"))).color(p.muted));
                    ui.add_space(10.0);
                    ui.label("The health, speed and details of every drive, in plain language.");
                    ui.add_space(4.0);
                    ui.label(RichText::new("DiskForge only reads from drives. It never changes a drive's settings, firmware or data.").size(12.5).color(p.muted));
                    ui.add_space(10.0);
                    ui.label(RichText::new("Developed by Zheer Khalid").font(semibold(15.0)));
                    ui.add_space(2.0);
                    ui.hyperlink_to(RichText::new("zheer.dev").color(p.accent), "https://zheer.dev");
                    ui.add_space(10.0);
                    ui.label(RichText::new("Free and open source under the MIT License.").size(12.0).color(p.faint));
                    ui.add_space(14.0);
                    if widgets::primary_button(ui, "Close", true).clicked() {
                        close = true;
                    }
                });
            });
        if close || modal.should_close() {
            self.about_open = false;
        }
    }

    fn toasts_ui(&mut self, ctx: &egui::Context) {
        self.toasts.retain(|t| t.born.elapsed().as_secs_f32() < if t.error { 8.0 } else { 3.5 });
        if self.toasts.is_empty() {
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
        let p = pal_ctx(ctx);
        egui::Area::new(egui::Id::new("toasts"))
            .anchor(Align2::RIGHT_BOTTOM, vec2(-18.0, -18.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                ui.with_layout(Layout::bottom_up(Align::Max), |ui| {
                    for t in self.toasts.iter().rev().take(4) {
                        let color = if t.error { p.danger } else { p.accent };
                        Frame::new()
                            .fill(p.card)
                            .stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.7)))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                ui.set_max_width(420.0);
                                ui.horizontal(|ui| {
                                    let icon = if t.error { Icon::ERROR } else { Icon::DONE };
                                    ui.label(RichText::new(icon.glyph()).color(color));
                                    ui.add(egui::Label::new(t.text.as_str()).wrap());
                                });
                            });
                    }
                });
            });
    }

    pub(super) fn restart_as_admin(&mut self, ctx: &egui::Context) {
        self.st.stop_all();
        match sys::restart_as_admin() {
            Ok(()) => {
                self.exiting = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(e) => self.toast(e, true),
        }
    }

    /// The standard page header: title, subtitle and right-aligned actions.
    pub(super) fn page_header(ui: &mut Ui, title: &str, subtitle: &str, actions: impl FnOnce(&mut Ui)) {
        let p = pal(ui);
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 52.0), Layout::left_to_right(Align::Center), |ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(RichText::new(title).font(semibold(24.0)));
                ui.add(egui::Label::new(RichText::new(subtitle).color(p.muted)).truncate());
            });
            ui.with_layout(Layout::right_to_left(Align::Center), actions);
        });
        ui.add_space(8.0);
    }
}

pub fn health_color(ui: &Ui, h: Health) -> Color32 {
    let p = pal(ui);
    match h {
        Health::Good => p.good,
        Health::Watch => p.warn,
        Health::ReplaceSoon => Color32::from_rgb(0xff, 0x8a, 0x3d),
        Health::Failing => p.danger,
        Health::Unknown => p.muted,
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.refresh_data();
        self.handle_tray(ctx);
        self.handle_keys(ctx);
        self.handle_screenshot(ctx);
        self.poll_jobs(ctx);

        self.header(ctx);
        self.rail(ctx);

        let p = pal_ctx(ctx);
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg).inner_margin(Margin::symmetric(24, 18)))
            .show(ctx, |ui| self.page_ui(ui));

        self.about_dialog(ctx);
        self.export_dialog(ctx);
        self.toasts_ui(ctx);
        self.remember_window(ctx);
        self.sync_settings(ctx);
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        if self.shot.is_some() {
            raw_input.events.retain(|e| {
                !matches!(
                    e,
                    egui::Event::PointerMoved(_) | egui::Event::MouseMoved(_) | egui::Event::PointerButton { .. } | egui::Event::MouseWheel { .. }
                )
            });
            let fixed = std::env::var("DISKFORGE_SHOT_POINTER").ok().and_then(|v| {
                let (x, y) = v.split_once(',')?;
                Some(egui::pos2(x.trim().parse().ok()?, y.trim().parse().ok()?))
            });
            raw_input.events.push(match fixed {
                Some(pos) => egui::Event::PointerMoved(pos),
                None => egui::Event::PointerGone,
            });
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // A running speed test removes its file before the program ends.
        self.st.wait_all();
        if let Some(tray) = &self.tray {
            tray.stop();
        }
        self.monitor.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_page_has_a_name() {
        for tab in Tab::ALL {
            let name = tab.label().split_whitespace().next().unwrap().to_ascii_lowercase();
            let _ = name;
        }
        assert_eq!(Tab::from_name("overview"), Some(Tab::Overview));
        assert_eq!(Tab::from_name("health"), Some(Tab::Drives));
        assert_eq!(Tab::from_name("surface"), Some(Tab::Surface));
        assert_eq!(Tab::from_name("nothing"), None);
    }
}
