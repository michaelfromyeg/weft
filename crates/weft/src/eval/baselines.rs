//! Committed eval baselines (`evals/.baselines/<component>/<harness>.json`), which the
//! differential assertion compares a case's score against (spec §9.5).

use std::sync::LazyLock;

use regex::Regex;
use serde_json::json;

use crate::path;

pub struct Baseline {
    pub version: String,
    pub score: f64,
}

fn baseline_file(plugin_dir: &str, component: &str, harness: &str) -> String {
    static UNSAFE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^A-Za-z0-9_.-]").unwrap());
    let safe = UNSAFE.replace_all(component, "_");
    path::join(&[
        plugin_dir,
        "evals",
        ".baselines",
        &safe,
        &format!("{harness}.json"),
    ])
}

/// The committed baseline score for (component, harness), if there is a readable one.
///
/// A file whose `score` isn't a number counts as no baseline. (TypeScript took any
/// value there and then failed on it, reporting the harness as an install failure.)
pub fn load_baseline(plugin_dir: &str, component: &str, harness: &str) -> Option<f64> {
    let text = std::fs::read_to_string(baseline_file(plugin_dir, component, harness)).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value.get("score")?.as_f64()
}

/// Snapshot a baseline, so the next release's differential evals compare against it.
pub fn write_baseline(
    plugin_dir: &str,
    component: &str,
    harness: &str,
    baseline: &Baseline,
) -> std::io::Result<String> {
    let file = baseline_file(plugin_dir, component, harness);
    let body = json!({ "version": baseline.version, "score": crate::json::number(baseline.score) });
    crate::core::fsx::write(&file, crate::json::to_pretty_file(&body).as_bytes())?;
    Ok(file)
}
