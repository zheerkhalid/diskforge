#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use diskforge::report::{self, Format};
use diskforge::ui::{self, Options};
use eframe::egui;
use std::path::PathBuf;

const USAGE: &str = "DiskForge

  DiskForge.exe                      open the program
  DiskForge.exe --tray               start hidden in the notification area
  DiskForge.exe --demo               show invented drives; nothing on this PC is read
  DiskForge.exe --report <file> [--format html|txt|json] [--no-mask] [--demo]
                                     write a report of all drives and exit; serial numbers
                                     and volume names are hidden unless --no-mask is given
  DiskForge.exe --json [--no-mask] [--demo]
                                     print the report as JSON and exit
  DiskForge.exe --selftest           check the decoding and read this PC's drives once
                                     (read-only; no serial numbers are printed)
  DiskForge.exe --screenshot <png> [--view overview|drive|health|history|partitions|info|
                activity|benchmark|surface|tools|alerts|settings|about] [--light]
                                     render the window to a PNG and exit
  DiskForge.exe --new-instance       open a second copy";

/// A windowed program has no console of its own: borrow the parent's.
fn attach_console() {
    // SAFETY: plain call; failing (no parent console) is fine.
    unsafe {
        let _ = windows::Win32::System::Console::AttachConsole(windows::Win32::System::Console::ATTACH_PARENT_PROCESS);
    }
}

fn scan_for_report(demo: bool) -> diskforge::model::Scan {
    if demo {
        return diskforge::demo::scan();
    }
    let mut scan = diskforge::collect::drives::scan(diskforge::sys::is_elevated());
    let store = diskforge::history::Store::new(&diskforge::sys::app_dir());
    let settings = diskforge::settings::Settings::load();
    let now = diskforge::util::now_unix();
    for d in &mut scan.drives {
        let key = d.key();
        let past = store.load(&key);
        d.assessment = diskforge::health::assess(d, &past, settings.tbw_for(&key), now);
    }
    scan
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |flag: &str| args.iter().any(|a| a == flag);
    let value = |flag: &str| diskforge::cli::value(&args, flag);

    if let Err(e) = diskforge::cli::check(&args) {
        attach_console();
        println!("{e}\n\n{USAGE}");
        std::process::exit(2);
    }

    if has("--help") || has("-h") || has("/?") {
        attach_console();
        println!("{USAGE}");
        return Ok(());
    }
    if has("--selftest") {
        attach_console();
        let checks = diskforge::selftest::run(!has("--demo"));
        let ok = diskforge::selftest::print(&checks);
        std::process::exit(if ok { 0 } else { 1 });
    }
    if has("--json") && value("--report").is_none() {
        attach_console();
        let scan = scan_for_report(has("--demo"));
        let generated = if has("--demo") { diskforge::demo::NOW } else { diskforge::util::now_unix() };
        println!("{}", report::render(&scan, Format::Json, !has("--no-mask"), generated, false));
        std::process::exit(0);
    }
    if let Some(path) = value("--report") {
        attach_console();
        let format = match value("--format") {
            None => Format::from_name(path.rsplit('.').next().unwrap_or("")).unwrap_or(Format::Html),
            Some(f) => match Format::from_name(&f) {
                Some(f) => f,
                None => {
                    println!("Unknown format \"{f}\": use html, txt or json.");
                    std::process::exit(2);
                }
            },
        };
        let format = if has("--json") { Format::Json } else { format };
        let scan = scan_for_report(has("--demo"));
        let generated = if has("--demo") { diskforge::demo::NOW } else { diskforge::util::now_unix() };
        let text = report::render(&scan, format, !has("--no-mask"), generated, false);
        match std::fs::write(&path, text) {
            Ok(()) => {
                println!("Report written ({} drive(s)).", scan.drives.len());
                std::process::exit(0);
            }
            Err(e) => {
                println!("Could not write the report: {e}");
                std::process::exit(1);
            }
        }
    }

    if has(diskforge::sys::TAKE_OVER_FLAG) {
        diskforge::sys::take_over();
    }
    let own_window = has("--demo") || has("--screenshot");
    if !own_window
        && !has(diskforge::sys::NEW_INSTANCE_FLAG)
        && !has(diskforge::sys::TAKE_OVER_FLAG)
        && diskforge::sys::claim_instance(has("--tray")) == diskforge::sys::Startup::HandOver
    {
        return Ok(());
    }

    let options = Options {
        demo: has("--demo"),
        screenshot: value("--screenshot").map(PathBuf::from),
        view: value("--view").or_else(|| std::env::var("DISKFORGE_VIEW").ok()),
        light: has("--light"),
        start_hidden: has("--tray"),
    };
    ui::run(options, window_icon())
}

fn window_icon() -> egui::IconData {
    let bytes = include_bytes!(concat!(env!("OUT_DIR"), "/icon-256.png"));
    match image::load_from_memory(bytes) {
        Ok(img) => {
            let rgba = img.into_rgba8();
            let (width, height) = rgba.dimensions();
            egui::IconData { rgba: rgba.into_raw(), width, height }
        }
        Err(_) => egui::IconData::default(),
    }
}
