//! Run a component's evals: install it into a scratch project per harness, run every
//! case headlessly, and evaluate the assertions.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::assert::{AssertContext, AssertResult, AssertStatus, evaluate_assertion};
use super::baselines::{Baseline, load_baseline, write_baseline};
use super::drivers::{Driver, Transcript, driver_for};
use super::process::sh;
use super::{Assertion, Case, EvalFile};
use crate::adapters::Registry;
use crate::core::api::load_resolved;
use crate::core::compile::compile;
use crate::core::diagnostics::Error;
use crate::core::fsx;
use crate::core::place::{plan_build, write_planned};

use crate::path;

const SCRIPT_TIMEOUT: Duration = Duration::from_secs(60);

pub struct CaseResult {
    pub name: String,
    pub assertions: Vec<AssertResult>,
    pub verify_passed: Option<bool>,
    /// Deterministic score: the fraction of trace/output assertions that passed.
    pub score: f64,
    pub pass: bool,
}

pub struct HarnessReport {
    pub harness: String,
    pub tested: bool,
    /// Why a harness was not tested (no driver, CLI absent, install or run failed).
    pub reason: Option<String>,
    pub cases: Vec<CaseResult>,
    /// Mean case score (snapshotted as the next release's baseline).
    pub score: f64,
    pub pass: bool,
}

pub struct EvalReport {
    pub component: String,
    pub harnesses: Vec<HarnessReport>,
}

impl EvalReport {
    /// The report as TypeScript's `JSON.stringify` wrote it.
    pub fn to_json(&self) -> Value {
        let harnesses: Vec<Value> = self
            .harnesses
            .iter()
            .map(|h| {
                let mut o = Map::new();
                o.insert("harness".into(), h.harness.clone().into());
                o.insert(
                    "status".into(),
                    if h.tested { "tested" } else { "untested" }.into(),
                );
                if let Some(reason) = &h.reason {
                    o.insert("reason".into(), reason.clone().into());
                }
                let cases: Vec<Value> = h.cases.iter().map(CaseResult::to_json).collect();
                o.insert("cases".into(), cases.into());
                o.insert("score".into(), crate::json::number(h.score));
                o.insert("pass".into(), h.pass.into());
                Value::Object(o)
            })
            .collect();
        json!({ "component": self.component, "harnesses": harnesses })
    }

    /// Whether a harness that was actually run failed.
    pub fn any_tested_failure(&self) -> bool {
        self.harnesses.iter().any(|h| h.tested && !h.pass)
    }
}

impl CaseResult {
    fn to_json(&self) -> Value {
        let mut o = Map::new();
        o.insert("name".into(), self.name.clone().into());
        let assertions: Vec<Value> = self.assertions.iter().map(AssertResult::to_json).collect();
        o.insert("assertions".into(), assertions.into());
        if let Some(v) = self.verify_passed {
            o.insert("verifyPassed".into(), v.into());
        }
        o.insert("score".into(), crate::json::number(self.score));
        o.insert("pass".into(), self.pass.into());
        Value::Object(o)
    }
}

pub struct RunEvalOptions<'a> {
    pub eval_file: &'a EvalFile,
    pub plugin_dir: &'a str,
    pub component_leaf: &'a str,
    pub registry: &'a Registry,
    /// Snapshot each harness's mean score into `evals/.baselines/`.
    pub snapshot_baselines: bool,
}

/// `samples` as JavaScript's `for (let i = 0; i < samples; i++)` counts it.
fn sample_count(samples: f64) -> usize {
    let mut n = 0;
    while (n as f64) < samples {
        n += 1;
    }
    n
}

fn run_samples(c: &Case, driver: &Driver, cwd: &str) -> Result<Vec<Transcript>, String> {
    (0..sample_count(c.samples))
        .map(|_| driver.run(&c.prompt, cwd))
        .collect()
}

fn non_empty(s: &Option<String>) -> Option<&str> {
    s.as_deref().filter(|s| !s.is_empty())
}

fn run_case(
    c: &Case,
    driver: &Driver,
    cwd: &str,
    baseline_score: Option<f64>,
) -> Result<CaseResult, String> {
    if let Some(setup) = non_empty(&c.setup) {
        sh(setup, cwd, SCRIPT_TIMEOUT);
    }
    let transcripts = run_samples(c, driver, cwd)?;

    // Pass 1: the deterministic tier (trace/output) gives the case score.
    let mut results: Vec<Option<AssertResult>> = vec![None; c.assert.len()];
    let (mut det_total, mut det_pass) = (0, 0);
    for (i, a) in c.assert.iter().enumerate() {
        if matches!(a, Assertion::Trace(_) | Assertion::Output(_)) {
            let r = evaluate_assertion(a, &transcripts, &AssertContext::default());
            det_total += 1;
            if r.status == AssertStatus::Pass {
                det_pass += 1;
            }
            results[i] = Some(r);
        }
    }
    let score = if det_total > 0 {
        det_pass as f64 / det_total as f64
    } else {
        1.0
    };

    // Pass 2: judge (advisory unless gated) and differential (score vs baseline).
    let ctx = AssertContext {
        judge: None,
        case_score: Some(score),
        baseline_score,
    };
    for (i, a) in c.assert.iter().enumerate() {
        if matches!(a, Assertion::Judge(_) | Assertion::Differential(_)) {
            results[i] = Some(evaluate_assertion(a, &transcripts, &ctx));
        }
    }
    let assertions: Vec<AssertResult> = results.into_iter().flatten().collect();

    let verify_passed = non_empty(&c.verify).map(|v| sh(v, cwd, SCRIPT_TIMEOUT) == 0);
    if let Some(cleanup) = non_empty(&c.cleanup) {
        sh(cleanup, cwd, SCRIPT_TIMEOUT);
    }
    // degraded/skipped assertions don't fail a case; a failed one or a failed verify does.
    let pass =
        !assertions.iter().any(|a| a.status == AssertStatus::Fail) && verify_passed.unwrap_or(true);
    Ok(CaseResult {
        name: c.name.clone(),
        assertions,
        verify_passed,
        score,
        pass,
    })
}

fn untested(harness: &str, reason: String) -> HarnessReport {
    HarnessReport {
        harness: harness.to_string(),
        tested: false,
        reason: Some(reason),
        cases: Vec::new(),
        score: 0.0,
        pass: false,
    }
}

/// Install the component into a scratch project for `driver`'s harness (keeping the
/// eval lock out of the source plugin) and run every case there. The error is why the
/// harness couldn't be tested: the install failed, or a case couldn't be run.
fn run_harness(
    opts: &RunEvalOptions,
    driver: &Driver,
    scratch: &str,
    baseline_score: Option<f64>,
) -> Result<(Vec<CaseResult>, f64), String> {
    install_scratch(
        opts.plugin_dir,
        opts.component_leaf,
        driver.target,
        opts.registry,
        scratch,
    )
    .map_err(|e| format!("install failed: {e}"))?;
    let mut cases = Vec::new();
    for c in &opts.eval_file.cases {
        let result = run_case(c, driver, scratch, baseline_score)
            .map_err(|e| format!("run failed in case \"{}\": {e}", c.name))?;
        cases.push(result);
    }
    let score = if cases.is_empty() {
        1.0
    } else {
        cases.iter().fold(0.0, |s, c| s + c.score) / cases.len() as f64
    };
    Ok((cases, score))
}

/// Build one component for one harness into `scratch/.weft-eval` (the `weft build`
/// layout), without registering it with the harness.
pub(super) fn install_scratch(
    plugin_dir: &str,
    component_leaf: &str,
    target: &str,
    registry: &Registry,
    scratch: &str,
) -> crate::core::diagnostics::Result<()> {
    let (fb, _) = load_resolved(plugin_dir)?;
    let mut result = compile(
        fb,
        registry,
        Some(&[target.to_string()]),
        Some(&[component_leaf.to_string()]),
        &HashMap::new(),
    )?;
    if result.diagnostics.has_errors() {
        return Err(Error::compile(
            "compile failed",
            result.diagnostics.errors(),
        ));
    }
    let out = path::join2(scratch, ".weft-eval");
    write_planned(&plan_build(&mut result, &out, false)).map_err(|e| Error::msg(e.to_string()))
}

/// A fresh scratch directory under the system temp dir.
pub(super) fn scratch_dir(prefix: &str) -> crate::core::diagnostics::Result<String> {
    fsx::mkdtemp(&path::join2(&fsx::tmpdir(), prefix))
        .map_err(|e| crate::core::diagnostics::Error::msg(e.to_string()))
}

/// Drive each harness headlessly and assert over what it did. A harness with no
/// driver, or whose CLI isn't installed, is reported UNTESTED.
pub fn run_eval(opts: &RunEvalOptions) -> crate::core::diagnostics::Result<EvalReport> {
    let mut harnesses = Vec::new();
    for harness in &opts.eval_file.harnesses {
        let driver = driver_for(harness);
        let Some(driver) = driver.filter(Driver::available) else {
            let reason = if driver.is_some() {
                "CLI not installed or not headless-capable"
            } else {
                "no driver for this harness"
            };
            harnesses.push(untested(harness, reason.into()));
            continue;
        };
        let baseline_score = load_baseline(opts.plugin_dir, &opts.eval_file.component, harness);
        let scratch = scratch_dir(&format!("weft-eval-{harness}-"))?;
        let outcome = run_harness(opts, &driver, &scratch, baseline_score);
        let _ = std::fs::remove_dir_all(&scratch);
        let (cases, score) = match outcome {
            Ok(tested) => tested,
            Err(reason) => {
                harnesses.push(untested(harness, reason));
                continue;
            }
        };
        if opts.snapshot_baselines {
            let snapshot = Baseline {
                version: "current".into(),
                score,
            };
            write_baseline(
                opts.plugin_dir,
                &opts.eval_file.component,
                driver.target,
                &snapshot,
            )
            .map_err(|e| Error::msg(format!("could not write the {harness} baseline: {e}")))?;
        }
        harnesses.push(HarnessReport {
            harness: harness.clone(),
            tested: true,
            reason: None,
            pass: cases.iter().all(|c| c.pass),
            cases,
            score,
        });
    }
    Ok(EvalReport {
        component: opts.eval_file.component.clone(),
        harnesses,
    })
}
