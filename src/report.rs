//! Reports of all drives as HTML, plain text or JSON. Serial numbers and
//! volume names are masked unless the caller asks otherwise.

use crate::model::{mask_serial, Drive, Health, Scan, MASK};
use crate::util::{fmt_bytes, fmt_count, fmt_hours, fmt_temp, local_datetime};
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Html,
    Text,
    Json,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Format::Html => "html",
            Format::Text => "txt",
            Format::Json => "json",
        }
    }

    pub fn from_name(name: &str) -> Option<Format> {
        match name.to_ascii_lowercase().as_str() {
            "html" | "htm" => Some(Format::Html),
            "txt" | "text" => Some(Format::Text),
            "json" => Some(Format::Json),
            _ => None,
        }
    }
}

/// A copy of the scan with private values replaced.
pub fn masked(scan: &Scan) -> Scan {
    let mut s = scan.clone();
    for d in &mut s.drives {
        d.serial = if d.serial.is_empty() { String::new() } else { mask_serial(&d.serial) };
    }
    for v in &mut s.volumes {
        if !v.label.is_empty() {
            v.label = MASK.to_string();
        }
    }
    s
}

#[derive(Serialize)]
struct JsonReport<'a> {
    program: &'static str,
    version: &'static str,
    generated: String,
    private_values_masked: bool,
    worst: &'static str,
    scan: &'a Scan,
}

pub fn render(scan: &Scan, format: Format, mask: bool, generated: u64, fahrenheit: bool) -> String {
    let owned;
    let scan = if mask {
        owned = masked(scan);
        &owned
    } else {
        scan
    };
    match format {
        Format::Json => serde_json::to_string_pretty(&JsonReport {
            program: "DiskForge",
            version: env!("CARGO_PKG_VERSION"),
            generated: local_datetime(generated),
            private_values_masked: mask,
            worst: scan.worst().key(),
            scan,
        })
        .unwrap_or_default(),
        Format::Text => text(scan, mask, generated, fahrenheit),
        Format::Html => html(scan, mask, generated, fahrenheit),
    }
}

fn opt<T>(v: Option<T>, f: impl Fn(T) -> String) -> String {
    v.map(f).unwrap_or_else(|| "not reported".into())
}

/// The headline numbers of a drive as (label, value) rows.
pub fn key_facts(d: &Drive, fahrenheit: bool) -> Vec<(String, String)> {
    let a = &d.assessment;
    let mut rows: Vec<(String, String)> = vec![
        ("Health".into(), match a.health_pct {
            Some(p) => format!("{} ({p} %)", a.status.label()),
            None => a.status.label().into(),
        }),
        ("Temperature".into(), opt(a.temperature_c, |t| fmt_temp(t, fahrenheit))),
        ("Power-on time".into(), opt(a.power_on_hours, |h| format!("{} hours ({})", fmt_count(h), fmt_hours(h)))),
        ("Power cycles".into(), opt(a.power_cycles, fmt_count)),
    ];
    if let Some(u) = a.unsafe_shutdowns {
        rows.push(("Unsafe shutdowns".into(), fmt_count(u)));
    }
    if let Some(w) = a.written_bytes {
        rows.push(("Data written".into(), fmt_bytes(w)));
    }
    if let Some(r) = a.read_bytes {
        rows.push(("Data read".into(), fmt_bytes(r)));
    }
    if let Some(w) = a.wear_used_pct {
        rows.push(("Rated life used".into(), format!("{w} %")));
    }
    if let Some(s) = a.available_spare_pct {
        rows.push(("Spare capacity".into(), format!("{s} %")));
    }
    for (label, v) in [
        ("Reallocated sectors", a.reallocated),
        ("Pending sectors", a.pending),
        ("Uncorrectable sectors", a.uncorrectable),
        ("Media errors", a.media_errors),
        ("Cable (CRC) errors", a.crc_errors),
    ] {
        if let Some(v) = v {
            rows.push((label.into(), fmt_count(v)));
        }
    }
    rows
}

/// Identity and connection as (label, value) rows.
pub fn identity(d: &Drive) -> Vec<(String, String)> {
    let mut rows: Vec<(String, String)> = vec![
        ("Model".into(), d.title()),
        ("Serial number".into(), if d.serial.is_empty() { "not reported".into() } else { d.serial.clone() }),
        ("Firmware".into(), if d.firmware.is_empty() { "not reported".into() } else { d.firmware.clone() }),
        ("Type".into(), d.type_label()),
        ("Capacity".into(), format!("{} ({} bytes)", fmt_bytes(d.size_bytes), fmt_count(d.size_bytes))),
    ];
    if !d.link.is_empty() {
        let mut link = d.link.clone();
        if !d.link_max.is_empty() {
            link.push_str(&format!(" (supports {})", d.link_max));
        }
        rows.push(("Connection speed".into(), link));
    }
    if !d.bus_detail.is_empty() {
        rows.push(("Connection".into(), d.bus_detail.clone()));
    }
    match d.rotation_rpm {
        Some(0) => rows.push(("Rotation".into(), "None (solid state)".into())),
        Some(rpm) => rows.push(("Rotation".into(), format!("{} rpm", fmt_count(u64::from(rpm))))),
        None => {}
    }
    if let (Some(l), Some(p)) = (d.logical_sector, d.physical_sector) {
        rows.push(("Sector size".into(), if l == p { format!("{l} bytes") } else { format!("{l} bytes logical, {p} bytes physical") }));
    }
    if !d.standard.is_empty() {
        rows.push(("Standard".into(), d.standard.clone()));
    }
    if !d.partition_style.is_empty() {
        rows.push(("Partition style".into(), d.partition_style.clone()));
    }
    rows.push(("Health data from".into(), if d.smart_source.is_empty() { "nowhere".into() } else { d.smart_source.clone() }));
    if !d.self_test.is_empty() {
        rows.push(("Last self-test".into(), d.self_test.clone()));
    }
    rows.extend(d.info.iter().cloned());
    rows
}

fn text(scan: &Scan, mask: bool, generated: u64, fahrenheit: bool) -> String {
    let mut t = format!(
        "DiskForge {} drive report\nCreated: {}\n{}\n\nOverall: {}\n",
        env!("CARGO_PKG_VERSION"),
        local_datetime(generated),
        if mask { "Serial numbers and volume names are hidden." } else { "Serial numbers and volume names are shown." },
        scan.worst().label()
    );
    if let Some(trim) = scan.trim_enabled {
        t.push_str(&format!("TRIM: {}\n", if trim { "Windows sends it to SSDs" } else { "switched off in Windows" }));
    }
    for d in &scan.drives {
        let a = &d.assessment;
        t.push_str(&format!("\n=== {} · {} ===\n", d.disk_name(), d.title()));
        t.push_str(&format!("{}\n", a.headline));
        for r in &a.reasons {
            t.push_str(&format!("  [{}] {}\n", r.severity.label(), r.text));
        }
        if !a.life_text.is_empty() {
            t.push_str(&format!("Life left: {}\n", a.life_text));
        }
        t.push('\n');
        for (k, v) in identity(d).into_iter().chain(key_facts(d, fahrenheit)) {
            t.push_str(&format!("{k:<32} {v}\n"));
        }
        if !d.features.is_empty() {
            t.push_str("\nFeatures\n");
            for f in &d.features {
                t.push_str(&format!("  {:<30} {}\n", f.name, f.text));
            }
        }
        if !d.partitions.is_empty() {
            t.push_str("\nPartitions\n");
            for p in &d.partitions {
                t.push_str(&format!("  {:>2}  {:<22} {:>10}  {}\n", p.number, p.kind, fmt_bytes(p.size), p.letter));
            }
        }
        if !d.attributes.is_empty() {
            t.push_str("\nHealth data\n");
            t.push_str(&format!("  {:>3}  {:<34} {:>5} {:>5} {:>5}  {:<28} {}\n", "ID", "Name", "Now", "Worst", "Limit", "Value", "Status"));
            for at in &d.attributes {
                let n = |v: Option<u8>| v.map(|v| v.to_string()).unwrap_or_default();
                t.push_str(&format!(
                    "  {:>3}  {:<34} {:>5} {:>5} {:>5}  {:<28} {}\n",
                    at.id.map(|i| i.to_string()).unwrap_or_default(),
                    at.name,
                    n(at.current),
                    n(at.worst),
                    n(at.threshold),
                    at.display,
                    at.status.label()
                ));
            }
        } else if !d.smart_note.is_empty() {
            t.push_str(&format!("\nHealth data: not available ({})\n", d.smart_note));
        }
    }
    if !scan.volumes.is_empty() {
        t.push_str("\n=== Volumes ===\n");
        for v in &scan.volumes {
            t.push_str(&format!(
                "{:<4} {:<16} {:<6} {:>10} total {:>10} free  disk {}  {}\n",
                v.mount,
                v.label,
                v.filesystem,
                fmt_bytes(v.total),
                fmt_bytes(v.free),
                v.drive_index.map(|i| i.to_string()).unwrap_or("-".into()),
                match v.bitlocker {
                    Some(true) => "BitLocker on",
                    Some(false) => "not encrypted",
                    None => "",
                }
            ));
        }
    }
    t
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn status_class(h: Health) -> &'static str {
    match h {
        Health::Good => "good",
        Health::Watch => "watch",
        Health::ReplaceSoon => "soon",
        Health::Failing => "fail",
        Health::Unknown => "unknown",
    }
}

fn html(scan: &Scan, mask: bool, generated: u64, fahrenheit: bool) -> String {
    let mut h = String::new();
    h.push_str(r#"<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>DiskForge drive report</title><style>
body{font-family:"Segoe UI",system-ui,sans-serif;background:#0f1419;color:#e8eef2;margin:0;padding:32px;line-height:1.45}
main{max-width:1100px;margin:0 auto}h1{font-weight:600;margin:0 0 4px}h2{margin:36px 0 6px;font-weight:600}h3{margin:22px 0 8px;font-weight:600;color:#9fb3c0}
.muted{color:#93a4b0}.card{background:#172029;border:1px solid #26333e;border-radius:12px;padding:16px 20px;margin:12px 0}
table{border-collapse:collapse;width:100%;font-size:14px}td,th{padding:6px 10px;border-bottom:1px solid #24313b;text-align:left;vertical-align:top}th{color:#93a4b0;font-weight:600}
.pill{display:inline-block;padding:2px 10px;border-radius:999px;font-weight:600;font-size:13px}
.good{background:#123d2c;color:#3ee49a}.watch{background:#3d3312;color:#f2c14e}.soon{background:#45250f;color:#ff9a4d}.fail{background:#471719;color:#ff6b6b}.unknown{background:#283541;color:#a9b8c3}
.r-good{color:#3ee49a}.r-watch{color:#f2c14e}.r-soon{color:#ff9a4d}.r-fail{color:#ff6b6b}
footer{margin-top:40px;color:#6f808c;font-size:13px}
</style></head><body><main>"#);
    h.push_str(&format!(
        "<h1>Drive report</h1><div class=\"muted\">Created by DiskForge {} on {}. {}</div>",
        env!("CARGO_PKG_VERSION"),
        esc(&local_datetime(generated)),
        if mask { "Serial numbers and volume names are hidden." } else { "Serial numbers and volume names are shown." }
    ));
    let worst = scan.worst();
    h.push_str(&format!(
        "<div class=\"card\">Overall: <span class=\"pill {}\">{}</span> &nbsp; {} drive{}{}</div>",
        status_class(worst),
        worst.label(),
        scan.drives.len(),
        if scan.drives.len() == 1 { "" } else { "s" },
        match scan.trim_enabled {
            Some(true) => " · TRIM is on in Windows",
            Some(false) => " · TRIM is switched off in Windows",
            None => "",
        }
    ));
    for d in &scan.drives {
        let a = &d.assessment;
        h.push_str(&format!(
            "<h2>{} · {}</h2><div class=\"card\"><span class=\"pill {}\">{}{}</span> &nbsp; {}",
            esc(&d.disk_name()),
            esc(&d.title()),
            status_class(a.status),
            a.status.label(),
            a.health_pct.map(|p| format!(" · {p} %")).unwrap_or_default(),
            esc(&a.headline)
        ));
        if !a.reasons.is_empty() {
            h.push_str("<ul>");
            for r in &a.reasons {
                h.push_str(&format!("<li class=\"r-{}\">{}</li>", status_class(r.severity), esc(&r.text)));
            }
            h.push_str("</ul>");
        }
        if !a.life_text.is_empty() {
            h.push_str(&format!("<p><b>Life left:</b> {}</p>", esc(&a.life_text)));
        }
        h.push_str("</div><h3>Summary</h3><table>");
        for (k, v) in identity(d).into_iter().chain(key_facts(d, fahrenheit)) {
            h.push_str(&format!("<tr><th>{}</th><td>{}</td></tr>", esc(&k), esc(&v)));
        }
        h.push_str("</table>");
        if !d.features.is_empty() {
            h.push_str("<h3>Features</h3><table>");
            for f in &d.features {
                h.push_str(&format!("<tr><th>{}</th><td>{}</td><td class=\"muted\">{}</td></tr>", esc(&f.name), esc(&f.text), esc(&f.explanation)));
            }
            h.push_str("</table>");
        }
        if !d.partitions.is_empty() {
            h.push_str("<h3>Partitions</h3><table><tr><th>#</th><th>Kind</th><th>Size</th><th>Letter</th></tr>");
            for p in &d.partitions {
                h.push_str(&format!("<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>", p.number, esc(&p.kind), fmt_bytes(p.size), esc(&p.letter)));
            }
            h.push_str("</table>");
        }
        if !d.attributes.is_empty() {
            h.push_str("<h3>Health data</h3><table><tr><th>ID</th><th>Name</th><th>Now</th><th>Worst</th><th>Limit</th><th>Value</th><th>Status</th><th>What it means</th></tr>");
            for at in &d.attributes {
                let n = |v: Option<u8>| v.map(|v| v.to_string()).unwrap_or_default();
                h.push_str(&format!(
                    "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td class=\"r-{}\">{}</td><td class=\"muted\">{}. {}</td></tr>",
                    at.id.map(|i| i.to_string()).unwrap_or_default(),
                    esc(&at.name),
                    n(at.current),
                    n(at.worst),
                    n(at.threshold),
                    esc(&at.display),
                    status_class(at.status),
                    at.status.label(),
                    esc(&at.meaning),
                    esc(&at.verdict)
                ));
            }
            h.push_str("</table>");
        } else if !d.smart_note.is_empty() {
            h.push_str(&format!("<p class=\"muted\">Health data is not available: {}.</p>", esc(&d.smart_note)));
        }
    }
    if !scan.volumes.is_empty() {
        h.push_str("<h2>Volumes</h2><table><tr><th>Letter</th><th>Name</th><th>File system</th><th>Size</th><th>Free</th><th>Disk</th><th>Encryption</th></tr>");
        for v in &scan.volumes {
            h.push_str(&format!(
                "<tr><td>{}</td><td dir=\"auto\">{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                esc(&v.mount),
                esc(&v.label),
                esc(&v.filesystem),
                fmt_bytes(v.total),
                fmt_bytes(v.free),
                v.drive_index.map(|i| i.to_string()).unwrap_or("-".into()),
                match v.bitlocker {
                    Some(true) => "BitLocker",
                    Some(false) => "None",
                    None => "Unknown",
                }
            ));
        }
        h.push_str("</table>");
    }
    h.push_str("<footer>DiskForge only reads from drives. Made by Zheer Khalid · zheer.dev</footer></main></body></html>");
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_mask_private_values() {
        let scan = crate::demo::scan();
        for format in [Format::Html, Format::Text, Format::Json] {
            let out = render(&scan, format, true, crate::demo::NOW, false);
            assert!(!out.contains("DF0DEMO00000000001"), "{format:?} leaks a serial");
            assert!(!out.contains("Games"), "{format:?} leaks a volume name");
            assert!(out.contains("Contoso Velocity 990 2TB"));
            let open = render(&scan, format, false, crate::demo::NOW, false);
            assert!(open.contains("DF0DEMO00000000001"));
        }
        let json: serde_json::Value = serde_json::from_str(&render(&scan, Format::Json, true, 0, false)).unwrap();
        assert_eq!(json["worst"], "replace-soon");
        assert_eq!(json["scan"]["drives"].as_array().unwrap().len(), 4);
        let html = render(&scan, Format::Html, true, 0, true);
        assert!(html.contains("°F"));
        assert!(html.starts_with("<!DOCTYPE html>"));
        assert!(!html.contains("<script"));
    }

    #[test]
    fn html_is_escaped() {
        let mut scan = crate::demo::scan();
        scan.drives[0].model = "<b>x</b> & y".into();
        let html = render(&scan, Format::Html, true, 0, false);
        assert!(html.contains("&lt;b&gt;x&lt;/b&gt; &amp; y"));
        assert_eq!(Format::from_name("TXT"), Some(Format::Text));
        assert_eq!(Format::from_name("pdf"), None);
    }
}
