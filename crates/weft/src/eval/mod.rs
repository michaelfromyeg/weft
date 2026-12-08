//! `weft eval`: drive the real harness CLIs headlessly and assert over what each did
//! (spec §9.5). A harness that can't be driven is reported UNTESTED, never faked.

mod assert;
mod baselines;
mod compare;
mod drivers;
mod process;
mod runner;

use serde::Deserialize;

use crate::core::diagnostics::{Error, Result};
use crate::core::fsx;
use crate::core::loader::load_plugin_dir;
use crate::path;
use crate::schema::{defs, load_manifest};

pub use assert::{AssertContext, AssertResult, AssertStatus, JudgeInput, JudgeVerdict};
pub use assert::{evaluate_assertion, to_fixed};
pub use baselines::{Baseline, load_baseline, write_baseline};
pub use compare::{CompareCase, CompareReport, compare_versions};
pub use drivers::{Driver, ToolCall, Transcript, driver_for};
pub use runner::{CaseResult, EvalReport, HarnessReport, RunEvalOptions, run_eval};

/// A component's eval file, validated against the `EvalFile` schema (defaults applied).
#[derive(Debug, Clone, Deserialize)]
pub struct EvalFile {
    pub component: String,
    pub harnesses: Vec<String>,
    pub cases: Vec<Case>,
}

/// One prompt run against each harness, with the assertions over its transcripts.
#[derive(Debug, Clone, Deserialize)]
pub struct Case {
    pub name: String,
    pub prompt: String,
    pub setup: Option<String>,
    pub verify: Option<String>,
    pub cleanup: Option<String>,
    /// How many times to run the prompt (a JavaScript number: `i < samples` decides).
    pub samples: f64,
    pub assert: Vec<Assertion>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Assertion {
    Trace(TraceAssert),
    Output(OutputAssert),
    Judge(JudgeAssert),
    Differential(DifferentialAssert),
}

impl Assertion {
    pub fn kind(&self) -> &'static str {
        match self {
            Assertion::Trace(_) => "trace",
            Assertion::Output(_) => "output",
            Assertion::Judge(_) => "judge",
            Assertion::Differential(_) => "differential",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceAssert {
    pub tool_called: Option<String>,
    pub tool_not_called: Option<String>,
    pub sequence: Option<Vec<String>>,
    pub max_calls: Option<f64>,
    pub min_pass_rate: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputAssert {
    pub equals: Option<String>,
    pub matches: Option<String>,
    pub json_schema: Option<String>,
    pub min_pass_rate: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JudgeAssert {
    pub rubric: String,
    pub mode: String,
    pub reference: Option<String>,
    pub samples: f64,
    pub gate: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DifferentialAssert {
    pub no_worse_than: f64,
}

/// A component that declares an `evals` file, with the file loaded.
#[derive(Debug, Clone)]
pub struct DiscoveredEval {
    pub component_leaf: String,
    pub evals_path: String,
    pub eval_file: EvalFile,
}

/// Find the components in a plugin that declare an `evals` file and load each.
pub fn discover_evals(plugin_dir: &str) -> Result<Vec<DiscoveredEval>> {
    let fb = load_plugin_dir(plugin_dir).map_err(|issues| {
        let lines: Vec<String> = issues
            .iter()
            .map(|i| format!("{}: {}", i.path, i.message))
            .collect();
        Error::msg(lines.join("\n"))
    })?;
    let mut out = Vec::new();
    for c in &fb.plugin.components {
        let Some(evals_rel) = c.str("evals").filter(|e| !e.is_empty()) else {
            continue;
        };
        let text = fb.read_string(evals_rel).map_err(|e| {
            Error::msg(fsx::node_error(
                &e,
                "open",
                &path::join2(&fb.root, evals_rel),
            ))
        })?;
        let parsed = load_manifest(&defs::EVAL_FILE, &text, evals_rel).map_err(|issues| {
            let messages: Vec<&str> = issues.iter().map(|i| i.message.as_str()).collect();
            Error::msg(format!(
                "invalid evals \"{evals_rel}\": {}",
                messages.join("; ")
            ))
        })?;
        let eval_file: EvalFile =
            serde_json::from_value(parsed).map_err(|e| Error::msg(e.to_string()))?;
        out.push(DiscoveredEval {
            component_leaf: c.leaf_name(),
            evals_path: evals_rel.to_string(),
            eval_file,
        });
    }
    Ok(out)
}
