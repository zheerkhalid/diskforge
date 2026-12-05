//! `--selftest`: quick checks that the decoding works and that this PC's
//! drives can be read. Read-only; prints no serial numbers or volume names.

use crate::model::Health;
use crate::report::{self, Format};

pub struct Check {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

fn check(name: &str, ok: bool, detail: impl Into<String>) -> Check {
    Check { name: name.into(), ok, detail: detail.into() }
}

/// Runs the checks. `live` also reads this PC's drives (read-only).
pub fn run(live: bool) -> Vec<Check> {
    let mut out = Vec::new();

    // Decoding, with invented data.
    let demo = crate::demo::scan();
    let states: Vec<Health> = demo.drives.iter().map(|d| d.assessment.status).collect();
    out.push(check(
        "Health verdicts from invented drives",
        states == [Health::Good, Health::Watch, Health::ReplaceSoon, Health::Unknown],
        states.iter().map(|s| s.label()).collect::<Vec<_>>().join(", "),
    ));
    let masked = report::render(&demo, Format::Text, true, crate::demo::NOW, false);
    out.push(check(
        "Reports hide serial numbers",
        !masked.contains("DF0DEMO"),
        format!("{} characters of text", masked.len()),
    ));
    let json = report::render(&demo, Format::Json, true, crate::demo::NOW, false);
    out.push(check(
        "JSON report is valid",
        serde_json::from_str::<serde_json::Value>(&json).is_ok(),
        format!("{} bytes", json.len()),
    ));

    if live {
        let elevated = crate::sys::is_elevated();
        let started = std::time::Instant::now();
        let scan = crate::collect::drives::scan(elevated);
        out.push(check(
            "Drives found on this PC",
            !scan.drives.is_empty(),
            format!(
                "{} drive(s), {} volume(s) in {} ms{}",
                scan.drives.len(),
                scan.volumes.len(),
                started.elapsed().as_millis(),
                if elevated { ", as administrator" } else { ", as a normal user" }
            ),
        ));
        for d in &scan.drives {
            let a = crate::health::assess(d, &[], None, crate::util::now_unix());
            let data = if d.attributes.is_empty() {
                format!("no health data ({})", if d.smart_note.is_empty() { "none reported" } else { &d.smart_note })
            } else {
                format!("{} health values from {}", d.attributes.len(), d.smart_source)
            };
            out.push(check(
                &format!("{}: {}", d.disk_name(), d.type_label()),
                true,
                format!(
                    "{}; {}; {}{}",
                    crate::util::fmt_bytes(d.size_bytes),
                    data,
                    a.status.label(),
                    a.temperature_c.map(|t| format!(", {t:.0} °C")).unwrap_or_default()
                ),
            ));
        }
    }
    out
}

pub fn print(checks: &[Check]) -> bool {
    let mut all = true;
    for c in checks {
        all &= c.ok;
        println!("[{}] {} - {}", if c.ok { " ok " } else { "FAIL" }, c.name, c.detail);
    }
    println!("{}", if all { "All checks passed." } else { "Some checks failed." });
    all
}

#[cfg(test)]
mod tests {
    #[test]
    fn offline_checks_pass() {
        let checks = super::run(false);
        assert!(checks.iter().all(|c| c.ok), "{:?}", checks.iter().map(|c| (&c.name, c.ok)).collect::<Vec<_>>());
    }
}
