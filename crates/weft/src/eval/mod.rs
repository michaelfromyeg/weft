//! `weft eval`: drive the real harness CLIs headlessly and assert over what each did
//! (spec §9.5). A harness that can't be driven is reported UNTESTED, never faked.

mod assert;
mod baselines;
mod compare;
mod drivers;
mod process;
mod runner;

use serde::Deserialize;
use serde_json::Value;

use crate::core::diagnostics::{Error, Result};
use crate::core::fsx;
use crate::core::loader::{FetchedPlugin, load_plugin_dir};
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
    /// A regular expression some tool call's name must match, for a tool each harness
    /// names its own way (an MCP tool: `mcp__plugin_p_vault__codeword`, `vault_codeword`).
    pub tool_matches: Option<String>,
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
    /// Authored as a string: inline JSON Schema text, or a path to a schema file
    /// relative to the plugin. `discover_evals` replaces it with the schema itself.
    pub json_schema: Option<Value>,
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
    /// The component's kind (`skill`, `mcp`, `hook`, ...).
    pub component_kind: &'static str,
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
        let mut eval_file: EvalFile =
            serde_json::from_value(parsed).map_err(|e| Error::msg(e.to_string()))?;
        resolve_json_schemas(&mut eval_file, &fb)
            .map_err(|message| Error::msg(format!("invalid evals \"{evals_rel}\": {message}")))?;
        out.push(DiscoveredEval {
            component_leaf: c.leaf_name(),
            component_kind: c.kind(),
            evals_path: evals_rel.to_string(),
            eval_file,
        });
    }
    Ok(out)
}

/// Replace each output assertion's authored `jsonSchema` string with the schema it
/// names, so a missing file or an invalid schema fails loading rather than every sample.
fn resolve_json_schemas(
    eval_file: &mut EvalFile,
    fb: &FetchedPlugin,
) -> std::result::Result<(), String> {
    for c in &mut eval_file.cases {
        for a in &mut c.assert {
            if let Assertion::Trace(t) = a
                && let Some(pattern) = &t.tool_matches
                && assert::compile_regex(pattern).is_none()
            {
                return Err(format!(
                    "case \"{}\": toolMatches \"{pattern}\" is not a valid regular expression",
                    c.name
                ));
            }
            let Assertion::Output(o) = a else { continue };
            let Some(Value::String(authored)) = &o.json_schema else {
                continue;
            };
            let schema = load_json_schema(authored, fb)
                .map_err(|e| format!("case \"{}\": jsonSchema {e}", c.name))?;
            o.json_schema = Some(schema);
        }
    }
    Ok(())
}

/// Inline schema text is a JSON object or boolean; anything else is a file path.
fn load_json_schema(authored: &str, fb: &FetchedPlugin) -> std::result::Result<Value, String> {
    let schema = match serde_json::from_str::<Value>(authored) {
        Ok(v @ (Value::Object(_) | Value::Bool(_))) => v,
        _ => {
            let text = fb.read_string(authored).map_err(|e| {
                let reason = fsx::node_error(&e, "open", &path::join2(&fb.root, authored));
                format!("could not be read ({reason})")
            })?;
            serde_json::from_str(&text).map_err(|e| format!("\"{authored}\" is not JSON: {e}"))?
        }
    };
    jsonschema::validator_for(&schema).map_err(|e| format!("is not a valid JSON Schema: {e}"))?;
    Ok(schema)
}
