//! The "vibes" A/B: each case's final text from two versions of a component, side by
//! side, for a human (or a pairwise judge) to read. Nothing is scored.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{Value, json};

use super::EvalFile;
use super::drivers::{Driver, driver_for};
use super::process::sh;
use super::runner::{load_into_scratch, scratch_dir};
use crate::adapters::Registry;
use crate::core::diagnostics::{Error, Result};

pub struct CompareCase {
    pub name: String,
    pub prompt: String,
    /// Final text from the older version.
    pub before: String,
    /// Final text from the working tree.
    pub after: String,
}

pub struct CompareReport {
    pub harness: String,
    pub cases: Vec<CompareCase>,
}

impl CompareReport {
    pub fn to_json(&self) -> Value {
        let cases: Vec<Value> = self
            .cases
            .iter()
            .map(|c| json!({ "name": c.name, "prompt": c.prompt, "before": c.before, "after": c.after }))
            .collect();
        json!({ "harness": self.harness, "cases": cases })
    }
}

/// Install one version into a scratch dir and capture each case's final text.
fn run_side(
    dir: &str,
    component_leaf: &str,
    driver: &Driver,
    registry: &Registry,
    eval_file: &EvalFile,
) -> Result<HashMap<String, String>> {
    let scratch = scratch_dir(&format!("weft-compare-{}-", driver.target))?;
    let outcome = (|| -> Result<HashMap<String, String>> {
        let (loaded, project) = load_into_scratch(dir, component_leaf, driver, registry, &scratch)?;
        let mut out = HashMap::new();
        for c in &eval_file.cases {
            if let Some(setup) = c.setup.as_deref().filter(|s| !s.is_empty()) {
                sh(setup, &project, Duration::MAX);
            }
            let t = driver
                .run(&c.prompt, &project, &loaded)
                .map_err(Error::msg)?;
            out.insert(c.name.clone(), t.final_text);
            if let Some(cleanup) = c.cleanup.as_deref().filter(|s| !s.is_empty()) {
                sh(cleanup, &project, Duration::MAX);
            }
        }
        Ok(out)
    })();
    let _ = std::fs::remove_dir_all(&scratch);
    outcome
}

/// Run each case's prompt against two versions of a component (`before_dir`, then
/// `after_dir`) on every harness that can be driven, and pair the final texts.
pub fn compare_versions(
    eval_file: &EvalFile,
    component_leaf: &str,
    before_dir: &str,
    after_dir: &str,
    registry: &Registry,
) -> Result<Vec<CompareReport>> {
    let mut reports = Vec::new();
    for harness in &eval_file.harnesses {
        let Some(driver) = driver_for(harness).filter(|d| d.unavailable().is_none()) else {
            continue;
        };
        let before = run_side(before_dir, component_leaf, &driver, registry, eval_file)?;
        let after = run_side(after_dir, component_leaf, &driver, registry, eval_file)?;
        let text = |side: &HashMap<String, String>, name: &str| {
            side.get(name).cloned().unwrap_or_default()
        };
        reports.push(CompareReport {
            harness: harness.clone(),
            cases: eval_file
                .cases
                .iter()
                .map(|c| CompareCase {
                    name: c.name.clone(),
                    prompt: c.prompt.clone(),
                    before: text(&before, &c.name),
                    after: text(&after, &c.name),
                })
                .collect(),
        });
    }
    Ok(reports)
}
