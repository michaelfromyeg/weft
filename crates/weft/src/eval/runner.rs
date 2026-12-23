//! Run a component's evals: install it into a scratch project per harness, run every
//! case headlessly, and evaluate the assertions.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::assert::{AssertContext, AssertResult, AssertStatus, evaluate_assertion};
use super::baselines::{Baseline, load_baseline, write_baseline};
use super::drivers::{Driver, Load, Loaded, Transcript, driver_for};
use super::process::sh;
use super::{Assertion, Case, EvalFile};
use crate::adapters::Registry;
use crate::core::api::load_resolved;
use crate::core::apply::{ApplyOptions, apply};
use crate::core::compile::compile_checked;
use crate::core::diagnostics::Error;
use crate::core::fsx;
use crate::core::place::{plan_build, write_planned};
use crate::kit::config::{ApplyScope, Platform};

use crate::path;

const SCRIPT_TIMEOUT: Duration = Duration::from_secs(60);

pub struct CaseResult {
    pub name: String,
    pub assertions: Vec<AssertResult>,
    pub verify_passed: Option<bool>,
    /// How the harness itself failed, from the first sample where it did.
    pub harness_failure: Option<String>,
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
    /// The report as `--json` prints it.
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
        if let Some(failure) = &self.harness_failure {
            o.insert("harnessFailure".into(), failure.clone().into());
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
    pub component_kind: &'a str,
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

fn run_samples(
    c: &Case,
    driver: &Driver,
    cwd: &str,
    loaded: &Loaded,
) -> Result<Vec<Transcript>, String> {
    (0..sample_count(c.samples))
        .map(|_| driver.run(&c.prompt, cwd, loaded))
        .collect()
}

fn non_empty(s: &Option<String>) -> Option<&str> {
    s.as_deref().filter(|s| !s.is_empty())
}

fn run_case(
    c: &Case,
    driver: &Driver,
    cwd: &str,
    loaded: &Loaded,
    baseline_score: Option<f64>,
) -> Result<CaseResult, String> {
    if let Some(setup) = non_empty(&c.setup) {
        sh(setup, cwd, SCRIPT_TIMEOUT);
    }
    let transcripts = run_samples(c, driver, cwd, loaded)?;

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
    // degraded/skipped assertions don't fail a case; a failed one or a failed verify does,
    // and so does a harness that failed every time, which tested nothing.
    let harness_never_worked =
        !transcripts.is_empty() && transcripts.iter().all(|t| t.failure.is_some());
    let pass = !harness_never_worked
        && !assertions.iter().any(|a| a.status == AssertStatus::Fail)
        && verify_passed.unwrap_or(true);
    Ok(CaseResult {
        name: c.name.clone(),
        assertions,
        verify_passed,
        harness_failure: transcripts.into_iter().find_map(|t| t.failure),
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

/// Load the component for `driver`'s harness in a scratch project and run every case
/// there. The error is why the harness couldn't be tested: loading failed, or a case
/// couldn't be run.
fn run_harness(
    opts: &RunEvalOptions,
    driver: &Driver,
    scratch: &str,
    baseline_score: Option<f64>,
) -> Result<(Vec<CaseResult>, f64), String> {
    let (loaded, project) = load_into_scratch(
        opts.plugin_dir,
        opts.component_leaf,
        driver,
        opts.registry,
        scratch,
    )
    .map_err(|e| format!("loading the plugin failed: {e}"))?;
    let mut cases = Vec::new();
    for c in &opts.eval_file.cases {
        let result = run_case(c, driver, &project, &loaded, baseline_score)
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

/// Make one component available to `driver`'s harness for runs in a project under
/// `scratch`, without touching the user's harness config: built into `scratch/build`
/// (the `weft build` layout) for a harness that loads a plugin per run, or applied as
/// the project's config for one that doesn't. Returns the project to run in.
///
/// The build sits beside the project, not in it: Copilot CLI 1.0.124 doesn't run the
/// hooks of a `--plugin-dir` inside the working directory.
pub(super) fn load_into_scratch(
    plugin_dir: &str,
    component_leaf: &str,
    driver: &Driver,
    registry: &Registry,
    scratch: &str,
) -> crate::core::diagnostics::Result<(Loaded, String)> {
    if driver.load == Load::ProjectConfig {
        let eval_dir = path::join(&[crate::core::home().as_str(), ".weft", "eval"]);
        let lock = lock_dir(&eval_dir, driver.target)?;
        let project = path::join2(&eval_dir, driver.target);
        let _ = std::fs::remove_dir_all(&project);
        std::fs::create_dir_all(&project)?;
        apply_to_scratch(plugin_dir, component_leaf, driver.target, &project)?;
        let loaded = Loaded {
            plugin_root: None,
            dir_lock: Some(lock),
        };
        return Ok((loaded, project));
    }
    let project = path::join2(scratch, "project");
    std::fs::create_dir_all(&project)?;
    let (fb, _) = load_resolved(plugin_dir)?;
    let mut result = compile_checked(
        fb,
        registry,
        Some(&[driver.target.to_string()]),
        Some(&[component_leaf.to_string()]),
        &HashMap::new(),
    )?;
    let out = path::join2(scratch, "build");
    write_planned(&plan_build(&mut result, &out, false))?;
    let name = &result.fb.plugin.name;
    let plugin_root = path::join(&[out.as_str(), driver.target, "plugins", name]);
    if let Load::ProjectPlugins(dir) = driver.load {
        let dest = path::join(&[project.as_str(), dir, name]);
        fsx::copy_tree(&plugin_root, &dest, &|_| true)?;
        return Ok((Loaded::default(), project));
    }
    let loaded = Loaded {
        plugin_root: Some(plugin_root),
        dir_lock: None,
    };
    Ok((loaded, project))
}

/// An exclusive lock on `<parent>/<name>.lock`, waiting for any other weft eval using
/// the fixed `<parent>/<name>` directory to finish. Released when the file is dropped.
fn lock_dir(parent: &str, name: &str) -> std::io::Result<std::fs::File> {
    std::fs::create_dir_all(parent)?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path::join2(parent, &format!("{name}.lock")))?;
    file.lock()?;
    Ok(file)
}

/// `weft apply --scope project` of one component for one harness into `scratch`.
fn apply_to_scratch(
    plugin_dir: &str,
    component_leaf: &str,
    target: &str,
    scratch: &str,
) -> crate::core::diagnostics::Result<()> {
    let adapters = crate::adapters::config_adapters();
    let adapter_refs: Vec<&dyn crate::kit::config::ConfigAdapter> =
        adapters.iter().map(|a| a.as_ref()).collect();
    apply(&ApplyOptions {
        plugin_dir,
        adapters: &adapter_refs,
        targets: Some(vec![target.to_string()]),
        scope: ApplyScope::Project,
        base: scratch,
        home: &crate::core::home(),
        only: Some(vec![component_leaf.to_string()]),
        dry_run: false,
        platform: Platform::detect(),
        harness_versions: HashMap::new(),
        detect_versions: false,
        strict: false,
    })
    .map(|_| ())
}

/// A fresh scratch directory under the system temp dir.
pub(super) fn scratch_dir(prefix: &str) -> crate::core::diagnostics::Result<String> {
    Ok(fsx::mkdtemp(&path::join2(&fsx::tmpdir(), prefix))?)
}

/// Drive each harness headlessly and assert over what it did. A harness with no
/// driver, or whose CLI isn't installed, is reported UNTESTED.
pub fn run_eval(opts: &RunEvalOptions) -> crate::core::diagnostics::Result<EvalReport> {
    let mut harnesses = Vec::new();
    for harness in &opts.eval_file.harnesses {
        let Some(driver) = driver_for(harness) else {
            harnesses.push(untested(harness, "no driver for this harness".into()));
            continue;
        };
        if let Some(reason) = driver.unavailable() {
            harnesses.push(untested(harness, reason));
            continue;
        }
        if let Some(reason) = driver.cannot_load(opts.component_kind) {
            harnesses.push(untested(harness, reason.into()));
            continue;
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_eval_waits_for_the_fixed_directory() {
        let parent = fsx::mkdtemp(&path::join2(&fsx::tmpdir(), "weft-lock-test-")).unwrap();
        let held = lock_dir(&parent, "codex").unwrap();
        let other = std::fs::File::open(path::join2(&parent, "codex.lock")).unwrap();

        let outcome = |r: Result<(), std::fs::TryLockError>| match r {
            Ok(()) => "locked".to_string(),
            Err(std::fs::TryLockError::WouldBlock) => "would block".to_string(),
            Err(std::fs::TryLockError::Error(e)) => format!("error: {e}"),
        };

        let while_held = outcome(other.try_lock());
        drop(held);
        // A process another test forks can hold a copy of the lock's descriptor until
        // it execs, and flock releases only when every copy is closed, so retry briefly.
        let mut after = outcome(other.try_lock());
        for _ in 0..50 {
            if after == "locked" {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            after = outcome(other.try_lock());
        }
        let _ = std::fs::remove_dir_all(&parent);

        assert_eq!(
            (while_held.as_str(), after.as_str()),
            ("would block", "locked")
        );
    }
}
