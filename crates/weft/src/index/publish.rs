//! The deterministic publish gate (spec §9.1 step 9, §12) and the badges it earns.

use crate::adapters::Registry;
use crate::core::compile::lint;
use crate::core::diagnostics::{Diagnostic, Result};
use crate::eval::{EvalReport, RunEvalOptions, discover_evals, run_eval};

use super::scan::{ScanResult, scan_plugin};

pub struct BadgeResult {
    pub badges: Vec<&'static str>,
    /// Harnesses with a passing run, in first-seen order.
    pub harness_coverage: Vec<String>,
}

/// The badges validation, evals and the scan earn (spec §10):
/// - `valid`: static validation passed.
/// - `tested`: some harness has eval cases and some tested harness passed; an
///   UNTESTED harness never counts towards coverage.
/// - `scanned`: the scan found nothing.
///
/// (`verified` and `signed` aren't computed yet.)
pub fn compute_badges(valid: bool, eval_reports: &[EvalReport], scan_clean: bool) -> BadgeResult {
    let mut badges = Vec::new();
    if valid {
        badges.push("valid");
    }
    let mut coverage: Vec<String> = Vec::new();
    let mut any_cases = false;
    let mut any_tested_pass = false;
    for h in eval_reports.iter().flat_map(|r| &r.harnesses) {
        if !h.cases.is_empty() {
            any_cases = true;
        }
        if h.tested && h.pass {
            if !coverage.contains(&h.harness) {
                coverage.push(h.harness.clone());
            }
            any_tested_pass = true;
        }
    }
    if any_cases && any_tested_pass {
        badges.push("tested");
    }
    if scan_clean {
        badges.push("scanned");
    }
    BadgeResult {
        badges,
        harness_coverage: coverage,
    }
}

pub struct PublishResult {
    pub id: String,
    pub version: String,
    /// Static validation passed and no tested harness failed its evals.
    pub ok: bool,
    pub valid: bool,
    pub eval_failed: bool,
    pub badges: Vec<&'static str>,
    pub harness_coverage: Vec<String>,
    pub diagnostics: Vec<Diagnostic>,
    pub eval_reports: Vec<EvalReport>,
    /// None when the plugin is invalid, so the scan was skipped.
    pub scan: Option<ScanResult>,
}

/// Static validation must pass; then every component's evals run against the
/// harnesses on this machine, and any failed run blocks the publish. Judge and
/// differential are advisory, and UNTESTED harnesses never block.
pub fn publish_check(
    plugin_dir: &str,
    registry: &Registry,
    snapshot: bool,
) -> Result<PublishResult> {
    let (fb, pass) = lint(plugin_dir)?;
    let valid = !pass.diagnostics.has_errors();

    let mut eval_reports = Vec::new();
    if valid {
        for d in discover_evals(plugin_dir)? {
            eval_reports.push(run_eval(&RunEvalOptions {
                eval_file: &d.eval_file,
                plugin_dir,
                component_leaf: &d.component_leaf,
                component_kind: d.component_kind,
                registry,
                snapshot_baselines: snapshot,
            })?);
        }
    }
    let eval_failed = eval_reports.iter().any(EvalReport::any_tested_failure);
    let scan = valid.then(|| scan_plugin(plugin_dir));
    let BadgeResult {
        badges,
        harness_coverage,
    } = compute_badges(valid, &eval_reports, scan.as_ref().is_some_and(|s| s.clean));
    Ok(PublishResult {
        id: pass.id,
        version: fb.plugin.version,
        ok: valid && !eval_failed,
        valid,
        eval_failed,
        badges,
        harness_coverage,
        diagnostics: pass.diagnostics.items,
        eval_reports,
        scan,
    })
}
