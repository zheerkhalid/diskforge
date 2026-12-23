//! The overall verdict on a drive: a status, a health figure, the reasons in
//! plain sentences, temperature, wear and an estimate of the life left.
//!
//! Pure functions over the decoded attributes and the drive's own history.

use crate::history::Snapshot;
use crate::model::{Assessment, Drive, DriveKind, Health, Reason, SmartAttribute};
use crate::smart::{self, *};
use crate::util::{fmt_bytes, fmt_count, fmt_hours};

/// How the reason about a drive's temperature starts.
pub const HEAT_REASON: &str = "The temperature:";

/// Hours a day a PC is assumed to be on when the history cannot tell.
pub const ASSUMED_HOURS_PER_DAY: f64 = 8.0;

fn by_id(attrs: &[SmartAttribute], id: u8) -> Option<&SmartAttribute> {
    attrs.iter().find(|a| a.id == Some(id))
}

fn by_name<'a>(attrs: &'a [SmartAttribute], name: &str) -> Option<&'a SmartAttribute> {
    attrs.iter().find(|a| a.id.is_none() && a.name == name)
}

fn plural(n: u64, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{} {many}", fmt_count(n))
    }
}

/// Works out the verdict for one drive. `history` is the drive's earlier
/// snapshots (oldest first); `rated_tbw` the write endurance the maker
/// promises, in terabytes, when the user has entered it.
pub fn assess(d: &Drive, history: &[Snapshot], rated_tbw: Option<f64>, now: u64) -> Assessment {
    let attrs = &d.attributes;
    let kind = d.kind;
    let mut a = Assessment {
        temp_range: smart::temp_range_for(kind, d.reported_temp_limits),
        ..Default::default()
    };
    let known = |x: &&SmartAttribute| x.status != Health::Unknown;

    // ---- the numbers -------------------------------------------------------------
    if kind == DriveKind::Nvme {
        a.temperature_c = by_name(attrs, NVME_TEMPERATURE).filter(known).map(|x| x.raw as f32);
        a.power_on_hours = by_name(attrs, NVME_POWER_ON_HOURS).map(|x| x.raw);
        a.power_cycles = by_name(attrs, NVME_POWER_CYCLES).map(|x| x.raw);
        a.unsafe_shutdowns = by_name(attrs, NVME_UNSAFE_SHUTDOWNS).map(|x| x.raw);
        a.written_bytes = by_name(attrs, NVME_DATA_WRITTEN).map(|x| x.raw);
        a.read_bytes = by_name(attrs, NVME_DATA_READ).map(|x| x.raw);
        a.wear_used_pct = by_name(attrs, NVME_PERCENTAGE_USED).map(|x| x.raw.min(255) as u8);
        a.media_errors = by_name(attrs, NVME_MEDIA_ERRORS).map(|x| x.raw);
        a.available_spare_pct = by_name(attrs, NVME_AVAILABLE_SPARE).map(|x| x.raw.min(100) as u8);
    } else {
        a.temperature_c = [194u8, 190]
            .iter()
            .filter_map(|&id| by_id(attrs, id))
            .find(known)
            .map(|x| x.raw as f32);
        a.power_on_hours = by_id(attrs, 9)
            .filter(|x| !x.display.contains("unit unknown"))
            .map(|x| x.raw);
        a.power_cycles = by_id(attrs, 12).map(|x| x.raw);
        a.unsafe_shutdowns = by_id(attrs, 192).or_else(|| by_id(attrs, 174)).map(|x| x.raw);
        a.written_bytes = by_id(attrs, 241).or_else(|| by_id(attrs, 246)).map(|x| x.raw);
        a.read_bytes = by_id(attrs, 242).map(|x| x.raw);
        a.reallocated = by_id(attrs, 5).map(|x| x.raw);
        a.pending = by_id(attrs, 197).map(|x| x.raw);
        a.uncorrectable = by_id(attrs, 198).map(|x| x.raw);
        a.crc_errors = by_id(attrs, 199).map(|x| x.raw);
        if kind == DriveKind::AtaSsd {
            a.wear_used_pct = [231u8, 233, 169, 177, 202]
                .iter()
                .filter_map(|&id| by_id(attrs, id))
                .filter_map(|x| x.current)
                .find(|&c| c <= 100)
                .map(|left| 100 - left);
        }
    }
    if a.temperature_c.is_none() {
        a.temperature_c = d.fallback_temperature;
    }
    if let Some(t) = a.temperature_c {
        a.temp_status = smart::judge_temperature(t, &a.temp_range).0;
    }

    // ---- no health data ----------------------------------------------------------
    if attrs.is_empty() {
        match d.predicts_failure {
            Some(true) => {
                a.status = Health::Failing;
                a.health_pct = Some(5);
                a.headline = "This drive reports that it expects to fail. Back up your data now.".into();
                a.reasons.push(Reason {
                    severity: Health::Failing,
                    text: "The drive's own health check says it is likely to fail soon.".into(),
                });
            }
            Some(false) => {
                a.status = Health::Unknown;
                a.headline = format!(
                    "Windows says this drive does not expect to fail, but its detailed health data is not available: {}.",
                    if d.smart_note.is_empty() { "the drive does not share it" } else { &d.smart_note }
                );
            }
            None => {
                a.status = Health::Unknown;
                a.headline = format!(
                    "The health of this drive could not be read: {}.",
                    if d.smart_note.is_empty() { "the drive does not share it" } else { &d.smart_note }
                );
            }
        }
        a.life_text = String::new();
        return a;
    }

    // ---- status and reasons ------------------------------------------------------
    let mut reasons: Vec<Reason> = Vec::new();
    let mut status = Health::Good;
    let mut covered: Vec<String> = Vec::new();
    let push = |reasons: &mut Vec<Reason>, severity: Health, text: String| {
        reasons.push(Reason { severity, text });
    };

    if d.predicts_failure == Some(true) {
        status = Health::Failing;
        push(
            &mut reasons,
            Health::Failing,
            "The drive's own health check says it is likely to fail soon.".into(),
        );
    }

    for x in attrs {
        // Temperature is about the surroundings, not the drive's condition:
        // it is reported separately below.
        let is_temp = x.name == NVME_TEMPERATURE || matches!(x.id, Some(190) | Some(194));
        if is_temp || x.status < Health::Watch {
            continue;
        }
        status = status.worst(x.status);
        let n = x.raw;
        let text = match (x.id, x.name.as_str()) {
            (Some(5), _) => format!(
                "{} been replaced with spare ones (reallocated sectors). A few can happen over a drive's life; a growing number means the surface is wearing out.",
                plural(n, "damaged sector has", "damaged sectors have")
            ),
            (Some(197), _) => format!(
                "{} could not be read reliably and {} waiting to be checked (pending sectors). Files stored there may be damaged. If the number grows, replace the drive.",
                plural(n, "sector", "sectors"),
                if n == 1 { "is" } else { "are" }
            ),
            (Some(198), _) => format!(
                "{} could not be read even after many retries (uncorrectable sectors). Data in them is probably lost.",
                plural(n, "sector", "sectors")
            ),
            (Some(187), _) => format!(
                "The drive has had {} it could not correct.",
                plural(n, "read error", "read errors")
            ),
            (Some(199), _) => format!(
                "{} arrived damaged between the drive and the computer (CRC errors). This is almost always the cable or connector, not the drive: reseat or replace the data cable.",
                plural(n, "transfer", "transfers")
            ),
            (Some(10), _) => format!(
                "The motor needed more than one try to spin up {}. This can mean a failing motor or a weak power supply.",
                plural(n, "time", "times")
            ),
            (None, NVME_MEDIA_ERRORS) => format!(
                "The drive could not read back stored data {} (media errors). Files may be damaged.",
                plural(n, "time", "times")
            ),
            (None, NVME_CRITICAL_WARNING) => format!("The drive raises a warning itself: {}.", x.display.to_lowercase()),
            (None, NVME_AVAILABLE_SPARE) => format!(
                "Only {} of the spare flash capacity is left. When it runs out the drive can no longer replace worn cells.",
                x.display
            ),
            (None, NVME_PERCENTAGE_USED) => String::new(),
            (Some(id), _) if [231u8, 233, 169, 177, 202].contains(&id) && kind == DriveKind::AtaSsd => String::new(),
            _ => format!("{}: {}", x.name, x.verdict.trim_end_matches('.').to_string() + "."),
        };
        covered.push(x.name.clone());
        if !text.is_empty() {
            push(&mut reasons, x.status, text);
        }
    }

    if let Some(used) = a.wear_used_pct {
        let sev = if used >= 90 {
            Health::ReplaceSoon
        } else if used >= 75 {
            Health::Watch
        } else {
            Health::Good
        };
        status = status.worst(sev);
        if sev >= Health::Watch {
            push(
                &mut reasons,
                sev,
                if used >= 100 {
                    "The rated write endurance is used up (100 % worn). Many drives keep working well beyond it, but the maker no longer promises it.".to_string()
                } else {
                    format!("About {used} % of the drive's rated write endurance is used.")
                },
            );
        }
    }

    if let Some(t) = a.temperature_c {
        let (sev, text) = smart::judge_temperature(t, &a.temp_range);
        if sev >= Health::Watch {
            status = status.worst(Health::Watch);
            push(&mut reasons, Health::Watch, format!("{HEAT_REASON} {text}."));
        }
    }

    if !d.self_test.is_empty() {
        let sev = self_test_severity(&d.self_test);
        if sev >= Health::Watch {
            status = status.worst(sev);
            push(&mut reasons, sev, d.self_test.clone());
        }
    }

    // ---- trends from the history -------------------------------------------------
    for (label, now_value, pick) in [
        ("Reallocated sectors", a.reallocated, (|s: &Snapshot| s.realloc) as fn(&Snapshot) -> Option<u64>),
        ("Pending sectors", a.pending, |s: &Snapshot| s.pending),
        ("Uncorrectable sectors", a.uncorrectable, |s: &Snapshot| s.uncorrectable),
        ("Media errors", a.media_errors, |s: &Snapshot| s.media),
    ] {
        let Some(now_value) = now_value else { continue };
        let month_ago = now.saturating_sub(30 * 86_400);
        let Some(then) = history.iter().find(|s| s.time >= month_ago && pick(s).is_some()) else {
            continue;
        };
        let before = pick(then).unwrap_or(0);
        if now_value > before {
            let days = ((now.saturating_sub(then.time)) as f64 / 86_400.0).ceil().max(1.0) as u64;
            let sev = if now_value - before >= 10 { Health::ReplaceSoon } else { Health::Watch };
            status = status.worst(sev);
            push(
                &mut reasons,
                sev,
                format!(
                    "{label} grew from {} to {} in the last {}. A number that keeps growing is the clearest sign a drive is failing.",
                    fmt_count(before),
                    fmt_count(now_value),
                    plural(days, "day", "days")
                ),
            );
        }
    }

    reasons.sort_by_key(|x| std::cmp::Reverse(x.severity));
    reasons.dedup_by(|x, y| x.text == y.text);

    // ---- the health figure -------------------------------------------------------
    let mut pct: f64 = match a.wear_used_pct {
        Some(used) => 100.0 - f64::from(used.min(100)),
        None => 100.0,
    };
    let penalty = |n: Option<u64>, base: f64, per: f64, max: f64| -> f64 {
        match n {
            Some(n) if n > 0 => (base + per * n as f64).min(max),
            _ => 0.0,
        }
    };
    pct -= penalty(a.reallocated, 4.0, 0.35, 50.0);
    pct -= penalty(a.pending, 10.0, 3.0, 60.0);
    pct -= penalty(a.uncorrectable, 10.0, 2.0, 50.0);
    pct -= penalty(by_id(attrs, 187).map(|x| x.raw), 5.0, 1.0, 40.0);
    pct -= penalty(by_id(attrs, 10).map(|x| x.raw), 10.0, 2.0, 30.0);
    pct -= penalty(by_id(attrs, 184).map(|x| x.raw), 20.0, 0.0, 20.0);
    pct -= penalty(a.media_errors, 10.0, 2.0, 60.0);
    let cap: f64 = match status {
        Health::Failing => 10.0,
        Health::ReplaceSoon => 39.0,
        _ => 100.0,
    };
    pct = pct.min(cap);
    if let Some(spare) = a.available_spare_pct {
        pct = pct.min(f64::from(spare).max(0.0) + 5.0).min(100.0);
    }
    a.health_pct = Some(pct.round().clamp(0.0, 100.0) as u8);
    a.status = status;
    a.reasons = reasons;

    a.headline = match status {
        Health::Failing => "This drive is failing. Back up your data now.".to_string(),
        Health::ReplaceSoon => "This drive is wearing out or developing faults. Plan to replace it.".to_string(),
        Health::Watch => "This drive works, but there is something to keep an eye on.".to_string(),
        _ => {
            let mut t = "This drive is in good health.".to_string();
            if let Some(used) = a.wear_used_pct {
                t.push_str(&format!(" About {used} % of its rated life is used."));
            }
            t
        }
    };

    // ---- life left ---------------------------------------------------------------
    let (text, years) = life_estimate(d, &a, history, rated_tbw, now);
    a.life_text = text;
    a.life_years = years;
    let _ = covered;
    a
}

fn self_test_severity(text: &str) -> Health {
    if text.contains("failed in") || text.contains("failed while") || text.ends_with("self-test failed.") {
        Health::Failing
    } else if text.contains("failed") || text.contains("fatal") {
        Health::ReplaceSoon
    } else if text.contains("serious error") {
        Health::Watch
    } else {
        Health::Good
    }
}

/// Hours a day the drive is on, from the history when it covers at least a
/// week; the assumption otherwise. The bool says whether it was measured.
fn hours_per_day(history: &[Snapshot], power_on_hours: Option<u64>, now: u64) -> (f64, bool) {
    if let (Some(first), Some(poh)) = (history.iter().find(|s| s.poh.is_some()), power_on_hours) {
        let days = now.saturating_sub(first.time) as f64 / 86_400.0;
        let hours = poh.saturating_sub(first.poh.unwrap_or(poh)) as f64;
        if days >= 7.0 && hours > 0.0 {
            return ((hours / days).clamp(0.5, 24.0), true);
        }
    }
    (ASSUMED_HOURS_PER_DAY, false)
}

pub fn years_text(years: f64) -> String {
    if years >= 10.0 {
        "more than 10 years".to_string()
    } else if years >= 2.0 {
        format!("about {:.0} years", years)
    } else if years >= 1.0 {
        format!("about {:.1} years", years)
    } else {
        let months = (years * 12.0).round().max(1.0);
        format!("about {months:.0} months")
    }
}

/// The remaining-life estimate in words, and in years when it is a number.
pub fn life_estimate(
    d: &Drive,
    a: &Assessment,
    history: &[Snapshot],
    rated_tbw: Option<f64>,
    now: u64,
) -> (String, Option<f32>) {
    if a.status == Health::Failing {
        return (
            "It could stop working at any time. Copy your files to another drive now.".into(),
            Some(0.0),
        );
    }
    let mut parts: Vec<String> = Vec::new();
    let mut years: Option<f64> = None;

    if let (Some(tbw), Some(written)) = (rated_tbw.filter(|t| *t > 0.0), a.written_bytes) {
        let rated = tbw * 1e12;
        let share = written as f64 / rated * 100.0;
        parts.push(format!(
            "It has written {} of the {tbw:.0} TB the maker rates it for ({share:.0} %).",
            fmt_bytes(written)
        ));
    }

    if d.kind.is_ssd() {
        if let Some(used) = a.wear_used_pct {
            if used >= 100 {
                parts.insert(
                    0,
                    "The rated endurance is used up. Many drives keep working well beyond it, but plan to replace this one.".into(),
                );
                years = Some(0.0);
            } else {
                // Prefer the measured trend: wear over calendar time.
                let trend = history
                    .iter()
                    .find(|s| s.wear.is_some() && now.saturating_sub(s.time) >= 14 * 86_400)
                    .and_then(|s| {
                        let days = now.saturating_sub(s.time) as f64 / 86_400.0;
                        let grown = f64::from(used) - f64::from(s.wear?);
                        (grown > 0.0).then(|| (grown / days, days))
                    });
                if let Some((per_day, days)) = trend {
                    let y = (100.0 - f64::from(used)) / per_day / 365.0;
                    years = Some(y);
                    parts.insert(
                        0,
                        format!(
                            "At the rate it wore over the last {:.0} days, its rated endurance lasts {} more.",
                            days,
                            years_text(y)
                        ),
                    );
                } else if let (Some(poh), true) = (a.power_on_hours, used >= 1) {
                    if poh >= 100 {
                        let left_hours = poh as f64 * f64::from(100 - used) / f64::from(used);
                        let (hpd, measured) = hours_per_day(history, a.power_on_hours, now);
                        let y = left_hours / hpd / 365.0;
                        years = Some(y);
                        parts.insert(
                            0,
                            format!(
                                "With the same use as so far ({used} % worn in {} of running time), its rated endurance lasts {} more{}.",
                                fmt_hours(poh),
                                years_text(y),
                                if measured {
                                    String::new()
                                } else {
                                    format!(", assuming the PC is on about {ASSUMED_HOURS_PER_DAY:.0} hours a day")
                                }
                            ),
                        );
                    }
                } else if used == 0 {
                    parts.insert(0, "It is hardly worn: less than 1 % of its rated life is used.".into());
                    years = Some(10.0);
                }
            }
        } else if let (Some(tbw), Some(written), Some(poh)) =
            (rated_tbw.filter(|t| *t > 0.0), a.written_bytes, a.power_on_hours)
        {
            let rated = tbw * 1e12;
            if written > 0 && poh >= 100 && (written as f64) < rated {
                let left_hours = poh as f64 * (rated - written as f64) / written as f64;
                let (hpd, _) = hours_per_day(history, a.power_on_hours, now);
                let y = left_hours / hpd / 365.0;
                years = Some(y);
                parts.insert(
                    0,
                    format!("Writing as much as so far, the rated endurance lasts {} more.", years_text(y)),
                );
            }
        }
    } else if d.kind == DriveKind::AtaHdd {
        parts.insert(
            0,
            "Hard disks do not wear out from writing, so their life cannot be worked out from these numbers. Watch for sectors that go bad: they are the clearest warning.".into(),
        );
        if let Some(poh) = a.power_on_hours {
            if poh >= 35_000 {
                parts.push(format!(
                    "It has been running for {}. Drives this old fail more often, so keep your backups current.",
                    fmt_hours(poh)
                ));
            }
        }
    }
    if a.status == Health::ReplaceSoon && years.is_none_or(|y| y > 1.0) {
        parts.push("Its faults matter more than its wear: plan to replace it soon.".into());
    }
    (parts.join(" "), years.map(|y| y.min(10.0) as f32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smart::tests::{ata_blocks, nvme_log, put128};

    fn drive(kind: DriveKind, attrs: Vec<SmartAttribute>) -> Drive {
        Drive {
            kind,
            media: if kind == DriveKind::AtaHdd { "HDD" } else { "SSD" }.into(),
            attributes: attrs,
            ..Default::default()
        }
    }

    const NOW: u64 = 1_780_000_000;

    #[test]
    fn healthy_nvme_with_life_estimate() {
        let mut log = nvme_log(0, 273 + 41, 100, 10, 8);
        put128(&mut log, 48, 60_000_000);
        put128(&mut log, 128, 6_000);
        let d = drive(DriveKind::Nvme, parse_nvme(&log, None));
        let a = assess(&d, &[], None, NOW);
        assert_eq!(a.status, Health::Good);
        assert_eq!(a.health_pct, Some(92));
        assert!(a.reasons.is_empty());
        assert!(a.headline.contains("good health"));
        assert_eq!(a.temperature_c, Some(41.0));
        // 8 % in 6000 h -> 69,000 h more, at 8 h a day ~ 23 years -> capped.
        assert!(a.life_text.contains("more than 10 years"), "{}", a.life_text);
        assert!(a.life_text.contains("assuming"));
        assert_eq!(a.life_years, Some(10.0));
        // A rated endurance adds the written share.
        let a = assess(&d, &[], Some(600.0), NOW);
        assert!(a.life_text.contains("600 TB"), "{}", a.life_text);
    }

    #[test]
    fn failing_hdd_gets_plain_reasons() {
        let (data, thr) = ata_blocks(&[
            (5, 0x33, 60, 60, 36, 420),
            (9, 0x32, 50, 50, 0, 41_000),
            (197, 0x12, 100, 100, 0, 160),
            (198, 0x10, 100, 100, 0, 12),
            (199, 0x3e, 200, 200, 0, 0),
            (194, 0x22, 40, 40, 0, 41),
        ]);
        let d = drive(DriveKind::AtaHdd, parse_ata(&data, &thr, DriveKind::AtaHdd, ""));
        let a = assess(&d, &[], None, NOW);
        assert_eq!(a.status, Health::Failing);
        assert!(a.health_pct.unwrap() <= 10);
        assert!(a.headline.contains("Back up your data now"));
        assert_eq!(a.reasons[0].severity, Health::Failing);
        assert!(a.reasons.iter().any(|r| r.text.contains("pending sectors")));
        assert!(a.reasons.iter().any(|r| r.text.contains("reallocated")));
        assert!(a.life_text.contains("any time"));
        assert_eq!(a.pending, Some(160));
    }

    #[test]
    fn crc_errors_blame_the_cable() {
        let (data, thr) = ata_blocks(&[(199, 0x3e, 200, 200, 0, 57), (9, 0x32, 99, 99, 0, 3_000)]);
        let d = drive(DriveKind::AtaSsd, parse_ata(&data, &thr, DriveKind::AtaSsd, "Samsung SSD"));
        let a = assess(&d, &[], None, NOW);
        assert_eq!(a.status, Health::Watch);
        assert!(a.reasons[0].text.contains("cable"));
        // A cable problem does not lower the drive's own health figure.
        assert_eq!(a.health_pct, Some(100));
    }

    #[test]
    fn worn_ssd_and_trend_estimate() {
        let (data, thr) = ata_blocks(&[(9, 0x32, 99, 99, 0, 20_000), (231, 0x13, 20, 20, 0, 0)]);
        let d = drive(DriveKind::AtaSsd, parse_ata(&data, &thr, DriveKind::AtaSsd, "Contoso SSD"));
        let a = assess(&d, &[], None, NOW);
        assert_eq!(a.wear_used_pct, Some(80));
        assert_eq!(a.status, Health::Watch);
        assert_eq!(a.health_pct, Some(20));
        assert!(a.reasons.iter().any(|r| r.text.contains("80 %")));
        // With 100 days of history in which it wore 5 %: 20 % left at 0.05 %/day.
        let history = vec![Snapshot {
            time: NOW - 100 * 86_400,
            wear: Some(75),
            poh: Some(19_000),
            ..Default::default()
        }];
        let a = assess(&d, &history, None, NOW);
        assert!(a.life_text.contains("last 100 days"), "{}", a.life_text);
        let y = a.life_years.unwrap();
        assert!((1.0..1.2).contains(&y), "{y}");
    }

    #[test]
    fn growing_bad_sectors_are_a_reason() {
        let (data, thr) = ata_blocks(&[(5, 0x33, 100, 100, 36, 30), (197, 0x12, 100, 100, 0, 0)]);
        let d = drive(DriveKind::AtaHdd, parse_ata(&data, &thr, DriveKind::AtaHdd, ""));
        let history = vec![Snapshot {
            time: NOW - 10 * 86_400,
            realloc: Some(8),
            ..Default::default()
        }];
        let a = assess(&d, &history, None, NOW);
        assert_eq!(a.status, Health::ReplaceSoon);
        assert!(a.reasons[0].text.contains("grew from 8 to 30 in the last 10 days"), "{:?}", a.reasons);
        // Old history (beyond 30 days) is not a trend.
        let old = vec![Snapshot {
            time: NOW - 90 * 86_400,
            realloc: Some(8),
            ..Default::default()
        }];
        assert_eq!(assess(&d, &old, None, NOW).status, Health::Watch);
    }

    #[test]
    fn hot_drive_is_watch_not_replace() {
        let mut log = nvme_log(0, 273 + 84, 100, 10, 2);
        put128(&mut log, 128, 100);
        let d = drive(DriveKind::Nvme, parse_nvme(&log, None));
        let a = assess(&d, &[], None, NOW);
        assert_eq!(a.status, Health::Watch);
        assert_eq!(a.temp_status, Health::Watch);
        assert!(a.reasons[0].text.contains("too hot"));
        assert_eq!(a.health_pct, Some(98));
    }

    #[test]
    fn usb_bridge_without_smart() {
        let mut d = drive(DriveKind::Other, Vec::new());
        d.smart_note = "the USB enclosure does not pass the drive's health data through".into();
        d.predicts_failure = Some(false);
        let a = assess(&d, &[], None, NOW);
        assert_eq!(a.status, Health::Unknown);
        assert_eq!(a.health_pct, None);
        assert!(a.headline.contains("USB enclosure"));
        d.predicts_failure = Some(true);
        assert_eq!(assess(&d, &[], None, NOW).status, Health::Failing);
        d.predicts_failure = None;
        d.fallback_temperature = Some(38.0);
        let a = assess(&d, &[], None, NOW);
        assert!(a.headline.contains("could not be read"));
        assert_eq!(a.temperature_c, Some(38.0));
    }

    #[test]
    fn self_test_failure_counts() {
        let (data, thr) = ata_blocks(&[(9, 0x32, 99, 99, 0, 1_000)]);
        let mut d = drive(DriveKind::AtaHdd, parse_ata(&data, &thr, DriveKind::AtaHdd, ""));
        d.self_test = "The last self-test failed while reading: part of the surface could not be read.".into();
        assert_eq!(assess(&d, &[], None, NOW).status, Health::Failing);
        d.self_test = "The last self-test completed without finding an error.".into();
        assert_eq!(assess(&d, &[], None, NOW).status, Health::Good);
    }

    #[test]
    fn old_hdd_mentions_age() {
        let (data, thr) = ata_blocks(&[(9, 0x32, 50, 50, 0, 52_000)]);
        let d = drive(DriveKind::AtaHdd, parse_ata(&data, &thr, DriveKind::AtaHdd, ""));
        let a = assess(&d, &[], None, NOW);
        assert!(a.life_text.contains("do not wear out"));
        assert!(a.life_text.contains("fail more often"));
        assert_eq!(a.life_years, None);
    }
}
