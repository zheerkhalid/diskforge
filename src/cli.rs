//! Checking the command line before anything runs, so that a mistyped switch
//! or a missing file name gives a clear message instead of opening the
//! window (or writing a report to a file called "--format").

/// Switches that stand alone.
const FLAGS: &[&str] = &[
    "--help", "-h", "/?", "--tray", "--demo", "--json", "--no-mask", "--selftest", "--light",
    crate::sys::NEW_INSTANCE_FLAG, crate::sys::TAKE_OVER_FLAG,
];

/// Switches followed by a value.
const WITH_VALUE: &[&str] = &["--report", "--format", "--screenshot", "--view"];

/// The value after `flag`, when there is one that is not itself a switch.
pub fn value(args: &[String], flag: &str) -> Option<String> {
    let i = args.iter().position(|a| a == flag)?;
    args.get(i + 1).filter(|v| !v.starts_with("--")).cloned()
}

/// Checks every argument: known switches only, each value present.
pub fn check(args: &[String]) -> Result<(), String> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if WITH_VALUE.contains(&a) {
            match args.get(i + 1) {
                Some(v) if !v.starts_with("--") && !v.trim().is_empty() => i += 2,
                _ => return Err(format!("{a} needs a value after it.")),
            }
            continue;
        }
        if !FLAGS.contains(&a) {
            return Err(format!("Unknown option \"{a}\"."));
        }
        i += 1;
    }
    if let Some(f) = value(args, "--format") {
        if crate::report::Format::from_name(&f).is_none() {
            return Err(format!("Unknown format \"{f}\": use html, txt or json."));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn good_command_lines_pass() {
        for line in [
            "",
            "--tray",
            "--demo",
            "--json --no-mask",
            "--report out.html",
            "--report out.txt --format txt --no-mask --demo",
            "--selftest",
            "--screenshot a.png --view drive-2 --light --demo",
            "--new-instance",
            "/?",
        ] {
            assert_eq!(check(&args(line)), Ok(()), "{line}");
        }
        assert_eq!(value(&args("--report r.html --demo"), "--report").as_deref(), Some("r.html"));
    }

    #[test]
    fn mistakes_are_reported() {
        // A missing file name used to open the window, or write a report to
        // a file named after the next switch.
        assert!(check(&args("--report")).unwrap_err().contains("--report needs a value"));
        assert!(check(&args("--report --format txt")).is_err());
        assert_eq!(value(&args("--report --format txt"), "--report"), None);
        assert!(check(&args("--screenshot")).is_err());
        assert!(check(&args("--format pdf --report x.pdf")).unwrap_err().contains("pdf"));
        assert!(check(&args("--rport out.html")).unwrap_err().contains("--rport"));
        assert!(check(&args("--json extra")).unwrap_err().contains("extra"));
    }
}
