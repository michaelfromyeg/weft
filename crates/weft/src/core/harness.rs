//! Comparing an installed (or declared) harness version with the range an adapter's
//! format was verified against (versioning axis 4).

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::core::version::{coerce, format};
use crate::kit::HarnessCompat;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionSource {
    Declared,
    Detected,
    Unknown,
}

impl VersionSource {
    pub fn as_str(self) -> &'static str {
        match self {
            VersionSource::Declared => "declared",
            VersionSource::Detected => "detected",
            VersionSource::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HarnessCheck {
    pub target: String,
    pub name: String,
    pub range: String,
    /// The version compared against `range`; none when undeclared and undetectable.
    pub version: Option<String>,
    pub source: VersionSource,
    /// Known once a version is; none when no version could be determined.
    pub satisfied: Option<bool>,
}

/// Run a shell command and return its stdout, or none if it fails, exits non-zero or
/// runs longer than `timeout`.
pub fn run_shell(command: &str, timeout: Duration) -> Option<String> {
    let mut child = Command::new("/bin/sh")
        .arg("-c")
        .arg(command)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut out = String::new();
                child.stdout.take()?.read_to_string(&mut out).ok()?;
                return status.success().then_some(out);
            }
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                return None;
            }
        }
    }
}

/// Best-effort: the version the harness's version command prints, or none.
pub fn detect_version(version_command: &str) -> Option<String> {
    let out = run_shell(version_command, Duration::from_secs(5))?;
    coerce(&out).map(format)
}

/// Compare a harness's version with its verified range. A declared version (from
/// `--harness codex@0.130`) wins over detection; `detect: false` keeps builds
/// hermetic.
pub fn check_harness(
    target: &str,
    compat: &HarnessCompat,
    declared: Option<&str>,
    detect: bool,
) -> HarnessCheck {
    let (version, source) = match declared {
        Some(d) => match coerce(d) {
            Some(v) => (Some(format(v)), VersionSource::Declared),
            None => (None, VersionSource::Unknown),
        },
        None => match compat
            .version_command
            .filter(|_| detect)
            .and_then(detect_version)
        {
            Some(v) => (Some(v), VersionSource::Detected),
            None => (None, VersionSource::Unknown),
        },
    };
    let satisfied = version.as_deref().map(|v| satisfies(v, compat.range));
    HarnessCheck {
        target: target.to_string(),
        name: compat.name.to_string(),
        range: compat.range.to_string(),
        version,
        source,
        satisfied,
    }
}

/// node-semver's `satisfies` for the plain ranges adapters declare: comparators
/// (`>=1.2.3`, `<2.0.0`, `=1.0.0`, `1.0.0`) separated by spaces, alternatives by `||`.
pub fn satisfies(version: &str, range: &str) -> bool {
    let Some(v) = coerce(version) else {
        return false;
    };
    range.split("||").any(|alt| {
        alt.split_whitespace().all(|comparator| {
            let (op, rest) = ["<=", ">=", "<", ">", "="]
                .iter()
                .find_map(|op| comparator.strip_prefix(op).map(|r| (*op, r)))
                .unwrap_or(("=", comparator));
            let Some(bound) = coerce(rest) else {
                return false;
            };
            match op {
                "<=" => v <= bound,
                ">=" => v >= bound,
                "<" => v < bound,
                ">" => v > bound,
                _ => v == bound,
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inside_a_range() {
        assert!(satisfies("2.1.0", ">=2.0.0 <3.0.0"));
    }

    #[test]
    fn at_the_exclusive_upper_bound() {
        assert!(!satisfies("3.0.0", ">=2.0.0 <3.0.0"));
    }

    #[test]
    fn either_alternative() {
        assert!(satisfies("1.5.0", ">=2.0.0 || <1.6.0"));
    }

    #[test]
    fn a_declared_version_is_coerced() {
        let compat = HarnessCompat {
            name: "Codex CLI",
            version_command: None,
            range: ">=0.121.0 <0.140.0",
            marketplace: None,
        };
        let check = check_harness("codex", &compat, Some("0.130"), false);
        assert_eq!(
            (check.version.as_deref(), check.source, check.satisfied),
            (Some("0.130.0"), VersionSource::Declared, Some(true))
        );
    }
}
