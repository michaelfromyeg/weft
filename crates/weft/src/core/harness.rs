//! Comparing an installed (or declared) harness version with the range an adapter's
//! format was verified against (versioning axis 4).

use std::collections::HashMap;
use std::io::Read;
use std::process::Stdio;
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

/// What a harness's version command said about it.
#[derive(Debug, PartialEq)]
pub enum Probe {
    Version(String),
    /// The command is missing, failed, or printed no version.
    NotFound,
    /// The command was still running at the timeout: the harness is there, but slow (a
    /// first run, a busy machine), so its version isn't known.
    TimedOut,
}

/// Run a harness's version command, giving up after `timeout`.
fn probe_within(version_command: &str, timeout: Duration) -> Probe {
    let Ok(mut child) = crate::core::program::shell(version_command)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return Probe::NotFound;
    };
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(5)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Probe::TimedOut;
            }
            Err(_) => return Probe::NotFound,
        }
    };
    let mut out = String::new();
    let read = child
        .stdout
        .take()
        .is_some_and(|mut stdout| stdout.read_to_string(&mut out).is_ok());
    match coerce(&out).filter(|_| read && status.success()) {
        Some(version) => Probe::Version(format(version)),
        None => Probe::NotFound,
    }
}

pub fn probe(version_command: &str) -> Probe {
    probe_within(version_command, Duration::from_secs(5))
}

/// Compare each harness's version with its verified range, in the order given. A version
/// in `declared` (from `--harness codex@0.130`) wins over detection; `detect: false`
/// keeps builds hermetic. The version commands run at the same time: each takes up to a
/// second, which is most of what a run would otherwise wait for.
pub fn check_harnesses(
    harnesses: &[(&str, &HarnessCompat)],
    declared: &HashMap<String, String>,
    detect: bool,
) -> Vec<HarnessCheck> {
    at_once(harnesses, |(target, compat)| {
        let declared = declared.get(*target).map(String::as_str);
        check_harness(target, compat, declared, detect)
    })
}

/// `f` of every item, each on its own thread, in the items' order.
pub fn at_once<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    std::thread::scope(|scope| {
        let threads: Vec<_> = items.iter().map(|item| scope.spawn(|| f(item))).collect();
        threads
            .into_iter()
            .map(|t| t.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
            .collect()
    })
}

fn check_harness(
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
        None => match compat.version_command.filter(|_| detect).map(probe) {
            Some(Probe::Version(v)) => (Some(v), VersionSource::Detected),
            _ => (None, VersionSource::Unknown),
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

    #[cfg(unix)]
    #[test]
    fn a_command_that_prints_a_version_is_probed() {
        assert_eq!(
            probe_within("echo 'codex-cli 0.180.0'", Duration::from_secs(60)),
            Probe::Version("0.180.0".into())
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_command_is_not_found() {
        assert_eq!(
            probe_within("weft-no-such-harness --version", Duration::from_secs(60)),
            Probe::NotFound
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_command_still_running_at_the_timeout_is_not_missing() {
        assert_eq!(
            probe_within("exec sleep 60", Duration::from_millis(50)),
            Probe::TimedOut
        );
    }
}
