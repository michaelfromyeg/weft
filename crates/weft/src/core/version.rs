//! The weft version, and a plugin's `weft_min_version`.

use std::sync::LazyLock;

use regex::Regex;

pub const WEFT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The first `major[.minor[.patch]]` in a string, like node-semver's `coerce` but
/// reading a part with a leading zero as its number: cursor-agent's versions are dates
/// (`2026.12.04-3564be9` is 2026.12.4).
pub fn coerce(s: &str) -> Option<(u64, u64, u64)> {
    static COERCE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:^|[^0-9])([0-9]{1,16})(?:\.([0-9]{1,16}))?(?:\.([0-9]{1,16}))?(?:$|[^0-9])")
            .unwrap()
    });
    let caps = COERCE.captures(s)?;
    // A number past MAX_SAFE_INTEGER makes the whole coercion fail, as in node-semver.
    let part = |i: usize| match caps.get(i).map(|m| m.as_str()) {
        None => Some(0),
        Some(p) => p.parse().ok().filter(|n| *n <= 9_007_199_254_740_991),
    };
    Some((part(1)?, part(2)?, part(3)?))
}

pub fn format(v: (u64, u64, u64)) -> String {
    format!("{}.{}.{}", v.0, v.1, v.2)
}

/// An error message when the running weft is older than `min`.
pub fn check_min_version(min: Option<&str>) -> Option<String> {
    let min = min?;
    let Some(wanted) = coerce(min) else {
        return Some(format!("weft_min_version \"{min}\" is not a valid semver"));
    };
    let current = coerce(WEFT_VERSION).expect("weft's own version is semver");
    (current < wanted).then(|| format!("plugin requires Weft >= {min}, but this is {WEFT_VERSION}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coerce_fills_missing_parts() {
        assert_eq!(coerce("v2.1"), Some((2, 1, 0)));
    }

    #[test]
    fn coerce_finds_a_version_inside_text() {
        assert_eq!(coerce("codex-cli 0.130.0"), Some((0, 130, 0)));
    }

    #[test]
    fn coerce_reads_a_date_version_with_leading_zeros() {
        assert_eq!(coerce("2026.12.04-3564be9"), Some((2026, 12, 4)));
    }

    #[test]
    fn coerce_rejects_a_part_past_the_safe_integer_range() {
        assert_eq!(coerce("9007199254740992.0.0"), None);
    }

    #[test]
    fn a_newer_minimum_is_an_error() {
        assert_eq!(
            check_min_version(Some("99.0.0")),
            Some(format!(
                "plugin requires Weft >= 99.0.0, but this is {WEFT_VERSION}"
            ))
        );
    }

    #[test]
    fn an_older_minimum_is_fine() {
        assert_eq!(check_min_version(Some("0.1.0")), None);
    }
}
