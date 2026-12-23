//! Assertion evaluation over a case's sample transcripts (spec §9.5). Trace and output
//! are deterministic; judge is advisory unless `gate: true` and needs a judge model;
//! differential compares the case score to a committed baseline.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

use super::drivers::Transcript;
use super::{Assertion, DifferentialAssert, JudgeAssert, OutputAssert, TraceAssert};
use crate::json::js_number;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssertStatus {
    Pass,
    Fail,
    Degraded,
    Skipped,
}

impl AssertStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            AssertStatus::Pass => "pass",
            AssertStatus::Fail => "fail",
            AssertStatus::Degraded => "degraded",
            AssertStatus::Skipped => "skipped",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AssertResult {
    pub kind: &'static str,
    pub status: AssertStatus,
    pub detail: String,
}

impl AssertResult {
    pub fn to_json(&self) -> Value {
        json!({ "kind": self.kind, "status": self.status.as_str(), "detail": self.detail })
    }
}

/// What a judge model is asked about one sample.
pub struct JudgeInput<'a> {
    pub candidate: &'a str,
    pub reference: Option<&'a str>,
    pub rubric: &'a str,
    pub mode: &'a str,
    pub samples: f64,
}

pub struct JudgeVerdict {
    pub pass: bool,
}

#[derive(Default)]
pub struct AssertContext<'a> {
    /// A judge model; the CLI wires none, so judge assertions are skipped there.
    pub judge: Option<&'a dyn Fn(&JudgeInput) -> JudgeVerdict>,
    /// Deterministic score of the case (fraction of trace/output passing).
    pub case_score: Option<f64>,
    /// Baseline score for (component, harness) from `evals/.baselines/`.
    pub baseline_score: Option<f64>,
}

/// Evaluate one assertion against a case's sample transcripts.
pub fn evaluate_assertion(
    a: &Assertion,
    transcripts: &[Transcript],
    ctx: &AssertContext,
) -> AssertResult {
    match a {
        Assertion::Trace(t) => evaluate_trace(t, transcripts),
        Assertion::Output(o) => evaluate_output(o, transcripts),
        Assertion::Judge(j) => evaluate_judge(j, transcripts, ctx),
        Assertion::Differential(d) => evaluate_differential(d, ctx),
    }
}

/// Whether `seq` appears as an ordered subsequence of `arr`.
fn is_subsequence(seq: &[String], arr: &[String]) -> bool {
    let mut i = 0;
    for item in arr {
        if seq.get(i) == Some(item) {
            i += 1;
        }
        if i == seq.len() {
            return true;
        }
    }
    seq.is_empty()
}

fn trace_sample_passes(a: &TraceAssert, t: &Transcript) -> bool {
    let names: Vec<String> = t.tool_calls.iter().map(|c| c.name.clone()).collect();
    if let Some(tool) = a.tool_called.as_ref().filter(|s| !s.is_empty())
        && !names.contains(tool)
    {
        return false;
    }
    if let Some(pattern) = a.tool_matches.as_ref().filter(|s| !s.is_empty()) {
        let Some(re) = compile_regex(pattern) else {
            return false;
        };
        if !names.iter().any(|n| re.is_match(n).unwrap_or(false)) {
            return false;
        }
    }
    if let Some(tool) = a.tool_not_called.as_ref().filter(|s| !s.is_empty())
        && names.contains(tool)
    {
        return false;
    }
    if let Some(max) = a.max_calls
        && t.tool_calls.len() as f64 > max
    {
        return false;
    }
    if let Some(seq) = &a.sequence
        && !is_subsequence(seq, &names)
    {
        return false;
    }
    true
}

fn evaluate_trace(a: &TraceAssert, transcripts: &[Transcript]) -> AssertResult {
    if !transcripts.is_empty() && transcripts.iter().all(|t| t.trace_unavailable) {
        return AssertResult {
            kind: "trace",
            status: AssertStatus::Degraded,
            detail: "harness exposes no tool-call trace; trace assertion not evaluated".into(),
        };
    }
    let passes = transcripts
        .iter()
        .filter(|t| trace_sample_passes(a, t))
        .count();
    let rate = if transcripts.is_empty() {
        0.0
    } else {
        passes as f64 / transcripts.len() as f64
    };
    let mut detail = format!(
        "{passes}/{} samples passed (minPassRate {})",
        transcripts.len(),
        js_number(a.min_pass_rate)
    );
    // Name what a failing sample did call, since tool names differ by harness.
    if let Some(failed) = transcripts.iter().find(|t| !trace_sample_passes(a, t)) {
        let names: Vec<&str> = failed.tool_calls.iter().map(|c| c.name.as_str()).collect();
        detail.push_str(&if names.is_empty() {
            "; a failing sample called no tools".to_string()
        } else {
            format!("; a failing sample called: {}", names.join(", "))
        });
    }
    AssertResult {
        kind: "trace",
        status: pass_or_fail(rate >= a.min_pass_rate),
        detail,
    }
}

fn pass_or_fail(ok: bool) -> AssertStatus {
    if ok {
        AssertStatus::Pass
    } else {
        AssertStatus::Fail
    }
}

/// A pattern as JavaScript's `new RegExp` reads it, with a leading `(?flags)` taken as
/// the flags argument. None where JavaScript would throw on the flags or pattern.
pub(super) fn compile_regex(pattern: &str) -> Option<fancy_regex::Regex> {
    static FLAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\(\?([a-z]+)\)").unwrap());
    let (body, flags) = match FLAGS.captures(pattern) {
        Some(m) => (&pattern[m[0].len()..], m.get(1).unwrap().as_str()),
        None => (pattern, ""),
    };
    let mut seen = String::new();
    for f in flags.chars() {
        if !"dgimsuvy".contains(f) || seen.contains(f) {
            return None;
        }
        seen.push(f);
    }
    if seen.contains('u') && seen.contains('v') {
        return None;
    }
    let inline: String = seen.chars().filter(|f| "ims".contains(*f)).collect();
    let mut source = if inline.is_empty() {
        String::new()
    } else {
        format!("(?{inline})")
    };
    // `test` on a fresh sticky regex only matches at index 0.
    if seen.contains('y') {
        source.push_str(&format!(r"\A(?:{body})"));
    } else {
        source.push_str(body);
    }
    fancy_regex::Regex::new(&source).ok()
}

fn output_text_passes(a: &OutputAssert, text: &str) -> bool {
    if let Some(equals) = &a.equals
        && crate::js::trim(text) != crate::js::trim(equals)
    {
        return false;
    }
    if let Some(pattern) = &a.matches {
        return compile_regex(pattern).is_some_and(|re| re.is_match(text).unwrap_or(false));
    }
    true
}

/// Why `text` fails `schema`: not JSON, or the first constraint it breaks.
fn json_schema_error(schema: &Value, text: &str) -> Option<String> {
    let instance: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => return Some(format!("output is not JSON ({e})")),
    };
    let validator = match jsonschema::validator_for(schema) {
        Ok(v) => v,
        Err(e) => return Some(format!("invalid JSON Schema ({e})")),
    };
    let error = validator.iter_errors(&instance).next()?;
    let at = match error.instance_path().as_str() {
        "" => "the output".to_string(),
        pointer => pointer.to_string(),
    };
    Some(format!(
        "{at}: {error} (schema {})",
        error.schema_path().as_str()
    ))
}

fn evaluate_output(a: &OutputAssert, transcripts: &[Transcript]) -> AssertResult {
    if transcripts.is_empty() {
        return AssertResult {
            kind: "output",
            status: AssertStatus::Fail,
            detail: "no samples".into(),
        };
    }
    let mut passes = 0;
    let mut first_schema_error = None;
    for (i, t) in transcripts.iter().enumerate() {
        let schema_error = a
            .json_schema
            .as_ref()
            .and_then(|schema| json_schema_error(schema, &t.final_text));
        if output_text_passes(a, &t.final_text) && schema_error.is_none() {
            passes += 1;
        }
        if first_schema_error.is_none()
            && let Some(e) = schema_error
        {
            first_schema_error = Some(format!("; sample {}: {e}", i + 1));
        }
    }
    let rate = passes as f64 / transcripts.len() as f64;
    AssertResult {
        kind: "output",
        status: pass_or_fail(rate >= a.min_pass_rate),
        detail: format!(
            "{passes}/{} samples matched (minPassRate {}){}",
            transcripts.len(),
            js_number(a.min_pass_rate),
            first_schema_error.unwrap_or_default()
        ),
    }
}

fn evaluate_judge(
    a: &JudgeAssert,
    transcripts: &[Transcript],
    ctx: &AssertContext,
) -> AssertResult {
    let Some(judge) = ctx.judge else {
        return AssertResult {
            kind: "judge",
            status: AssertStatus::Skipped,
            detail: "no judge model configured (advisory)".into(),
        };
    };
    let mut passes = 0;
    for t in transcripts {
        let verdict = judge(&JudgeInput {
            candidate: &t.final_text,
            reference: a.reference.as_deref(),
            rubric: &a.rubric,
            mode: &a.mode,
            samples: a.samples,
        });
        if verdict.pass {
            passes += 1;
        }
    }
    let ok = passes * 2 > transcripts.len();
    // Advisory unless `gate: true`: a non-gating judge never fails the case.
    let status = match (ok, a.gate) {
        (true, _) => AssertStatus::Pass,
        (false, true) => AssertStatus::Fail,
        (false, false) => AssertStatus::Skipped,
    };
    AssertResult {
        kind: "judge",
        status,
        detail: format!(
            "{passes}/{} judge verdicts pass{}",
            transcripts.len(),
            if a.gate { "" } else { " (advisory)" }
        ),
    }
}

fn evaluate_differential(a: &DifferentialAssert, ctx: &AssertContext) -> AssertResult {
    let Some(baseline) = ctx.baseline_score else {
        return AssertResult {
            kind: "differential",
            status: AssertStatus::Skipped,
            detail: "no baseline (run weft publish to snapshot one)".into(),
        };
    };
    let score = ctx.case_score.unwrap_or(0.0);
    AssertResult {
        kind: "differential",
        status: pass_or_fail(score - baseline >= -a.no_worse_than),
        detail: format!(
            "score {} vs baseline {} (noWorseThan {})",
            to_fixed(score, 2),
            to_fixed(baseline, 2),
            js_number(a.no_worse_than)
        ),
    }
}

/// `Number.prototype.toFixed(digits)`: rounds the exact binary value half up, so
/// `0.125` gives `0.13` where Rust's formatting gives `0.12`.
pub fn to_fixed(x: f64, digits: usize) -> String {
    if !x.is_finite() || x.abs() >= 1e21 {
        return js_number(x);
    }
    let sign = if x < 0.0 { "-" } else { "" };
    // 1074 fractional digits print any f64 exactly.
    let exact = format!("{:.1074}", x.abs());
    let (int_part, frac) = exact.split_once('.').unwrap();
    let mut kept: Vec<u8> = format!("{int_part}{}", &frac[..digits]).into_bytes();
    if frac.as_bytes()[digits] >= b'5' {
        let mut i = kept.len();
        loop {
            if i == 0 {
                kept.insert(0, b'1');
                break;
            }
            i -= 1;
            if kept[i] == b'9' {
                kept[i] = b'0';
            } else {
                kept[i] += 1;
                break;
            }
        }
    }
    let kept = String::from_utf8(kept).unwrap();
    let split = kept.len() - digits;
    if digits == 0 {
        format!("{sign}{kept}")
    } else {
        format!("{sign}{}.{}", &kept[..split], &kept[split..])
    }
}

#[cfg(test)]
mod tests {
    use super::super::drivers::ToolCall;
    use super::*;

    fn transcript(text: &str, tools: &[&str]) -> Transcript {
        Transcript {
            final_text: text.into(),
            tool_calls: tools
                .iter()
                .map(|n| ToolCall {
                    name: n.to_string(),
                })
                .collect(),
            failure: None,
            trace_unavailable: false,
        }
    }

    fn trace(tool_called: Option<&str>) -> TraceAssert {
        TraceAssert {
            tool_called: tool_called.map(String::from),
            tool_matches: None,
            tool_not_called: None,
            sequence: None,
            max_calls: None,
            min_pass_rate: 1.0,
        }
    }

    fn output(matches: Option<&str>) -> OutputAssert {
        OutputAssert {
            equals: None,
            matches: matches.map(String::from),
            json_schema: None,
            min_pass_rate: 1.0,
        }
    }

    fn run(a: Assertion, transcripts: &[Transcript]) -> AssertResult {
        evaluate_assertion(&a, transcripts, &AssertContext::default())
    }

    #[test]
    fn trace_passes_when_the_tool_was_called() {
        let r = run(
            Assertion::Trace(trace(Some("Read"))),
            &[transcript("", &["Read"])],
        );
        assert_eq!(r.detail, "1/1 samples passed (minPassRate 1)");
    }

    #[test]
    fn trace_fails_below_the_min_pass_rate() {
        let r = run(
            Assertion::Trace(trace(Some("Read"))),
            &[transcript("", &["Read"]), transcript("", &["Grep"])],
        );
        assert_eq!(r.status, AssertStatus::Fail);
    }

    #[test]
    fn a_failed_trace_names_the_tools_a_sample_called() {
        let a = trace(Some("Task"));
        let t = transcript("", &["Read", "Agent"]);

        let result = evaluate_trace(&a, &[t]);

        assert_eq!(
            result.detail,
            "0/1 samples passed (minPassRate 1); a failing sample called: Read, Agent"
        );
    }

    #[test]
    fn tool_matches_passes_when_some_tool_name_matches() {
        let a = TraceAssert {
            tool_matches: Some("(?i)vault.*codeword".into()),
            ..trace(None)
        };
        let t = transcript("", &["Read", "mcp__plugin_probe_vault__codeword"]);

        assert!(trace_sample_passes(&a, &t));
    }

    #[test]
    fn tool_matches_fails_when_no_tool_name_matches() {
        let a = TraceAssert {
            tool_matches: Some("vault.*codeword".into()),
            ..trace(None)
        };
        let t = transcript("", &["bash", "read"]);

        assert!(!trace_sample_passes(&a, &t));
    }

    #[test]
    fn an_empty_tool_called_is_ignored_like_a_falsy_value() {
        let r = run(Assertion::Trace(trace(Some(""))), &[transcript("", &[])]);
        assert_eq!(r.status, AssertStatus::Pass);
    }

    #[test]
    fn trace_sequence_is_an_ordered_subsequence() {
        let a = TraceAssert {
            sequence: Some(vec!["read".into(), "edit".into()]),
            ..trace(None)
        };
        let r = run(
            Assertion::Trace(a),
            &[transcript("", &["edit", "read", "grep", "edit"])],
        );
        assert_eq!(r.status, AssertStatus::Pass);
    }

    #[test]
    fn trace_over_max_calls_fails() {
        let a = TraceAssert {
            max_calls: Some(1.0),
            ..trace(None)
        };
        let r = run(Assertion::Trace(a), &[transcript("", &["a", "b"])]);
        assert_eq!(r.status, AssertStatus::Fail);
    }

    #[test]
    fn trace_is_degraded_when_no_sample_has_a_trace() {
        let mut t = transcript("x", &[]);
        t.trace_unavailable = true;
        let r = run(Assertion::Trace(trace(Some("Read"))), &[t]);
        assert_eq!(r.status, AssertStatus::Degraded);
    }

    #[test]
    fn trace_without_samples_reports_zero_of_zero() {
        let r = run(Assertion::Trace(trace(Some("Read"))), &[]);
        assert_eq!(r.detail, "0/0 samples passed (minPassRate 1)");
    }

    #[test]
    fn output_without_samples_fails() {
        let r = run(Assertion::Output(output(Some("."))), &[]);
        assert_eq!(r.detail, "no samples");
    }

    #[test]
    fn output_flags_prefix_becomes_regex_flags() {
        let r = run(
            Assertion::Output(output(Some("(?i)BUG"))),
            &[transcript("a bug", &[])],
        );
        assert_eq!(r.status, AssertStatus::Pass);
    }

    #[test]
    fn output_with_an_invalid_javascript_flag_fails() {
        let r = run(
            Assertion::Output(output(Some("(?x)bug"))),
            &[transcript("bug", &[])],
        );
        assert_eq!(r.status, AssertStatus::Fail);
    }

    #[test]
    fn output_with_an_invalid_pattern_fails() {
        let r = run(
            Assertion::Output(output(Some("[unclosed"))),
            &[transcript("[unclosed", &[])],
        );
        assert_eq!(r.status, AssertStatus::Fail);
    }

    #[test]
    fn a_sticky_flag_anchors_at_the_start() {
        let r = run(
            Assertion::Output(output(Some("(?y)bug"))),
            &[transcript("a bug", &[])],
        );
        assert_eq!(r.status, AssertStatus::Fail);
    }

    #[test]
    fn output_equals_compares_trimmed_text() {
        let a = OutputAssert {
            equals: Some(" done ".into()),
            ..output(None)
        };
        let r = run(Assertion::Output(a), &[transcript("done\n", &[])]);
        assert_eq!(r.status, AssertStatus::Pass);
    }

    fn schema_output(schema: Value) -> Assertion {
        Assertion::Output(OutputAssert {
            json_schema: Some(schema),
            ..output(None)
        })
    }

    #[test]
    fn output_json_schema_passes_a_conforming_sample() {
        let schema = json!({ "type": "object", "required": ["bugs"] });
        let r = run(
            schema_output(schema),
            &[transcript(r#" {"bugs": []} "#, &[])],
        );
        assert_eq!(r.detail, "1/1 samples matched (minPassRate 1)");
    }

    #[test]
    fn output_json_schema_names_the_constraint_that_failed() {
        let schema = json!({
            "type": "object",
            "properties": { "count": { "type": "integer" } }
        });
        let r = run(
            schema_output(schema),
            &[
                transcript(r#"{"count": 1}"#, &[]),
                transcript(r#"{"count": "two"}"#, &[]),
            ],
        );
        assert_eq!(
            r.detail,
            r#"1/2 samples matched (minPassRate 1); sample 2: /count: "two" is not of type "integer" (schema /properties/count/type)"#
        );
    }

    #[test]
    fn output_json_schema_violation_at_the_root_fails() {
        let r = run(
            schema_output(json!({ "type": "array" })),
            &[transcript("{}", &[])],
        );
        assert_eq!(
            r.detail,
            "0/1 samples matched (minPassRate 1); sample 1: the output: {} is not of type \"array\" (schema /type)"
        );
    }

    #[test]
    fn output_json_schema_fails_text_that_is_not_json() {
        let r = run(schema_output(json!({})), &[transcript("Bug: x", &[])]);
        assert_eq!(
            r.detail,
            "0/1 samples matched (minPassRate 1); sample 1: output is not JSON (expected value at line 1 column 1)"
        );
    }

    fn judge(gate: bool) -> Assertion {
        Assertion::Judge(JudgeAssert {
            rubric: "r".into(),
            mode: "pairwise".into(),
            reference: None,
            samples: 3.0,
            gate,
        })
    }

    #[test]
    fn judge_without_a_model_is_skipped() {
        let r = run(judge(true), &[transcript("x", &[])]);
        assert_eq!(r.detail, "no judge model configured (advisory)");
    }

    #[test]
    fn a_failing_gated_judge_fails() {
        let no = |_: &JudgeInput| JudgeVerdict { pass: false };
        let ctx = AssertContext {
            judge: Some(&no),
            ..Default::default()
        };
        let r = evaluate_assertion(&judge(true), &[transcript("x", &[])], &ctx);
        assert_eq!(r.status, AssertStatus::Fail);
    }

    #[test]
    fn a_failing_advisory_judge_is_skipped() {
        let no = |_: &JudgeInput| JudgeVerdict { pass: false };
        let ctx = AssertContext {
            judge: Some(&no),
            ..Default::default()
        };
        let r = evaluate_assertion(&judge(false), &[transcript("x", &[])], &ctx);
        assert_eq!(r.detail, "0/1 judge verdicts pass (advisory)");
    }

    #[test]
    fn differential_compares_to_the_baseline_with_two_decimals() {
        let ctx = AssertContext {
            case_score: Some(0.25),
            baseline_score: Some(0.875),
            ..Default::default()
        };
        let a = Assertion::Differential(DifferentialAssert { no_worse_than: 0.1 });
        let r = evaluate_assertion(&a, &[], &ctx);
        assert_eq!(r.detail, "score 0.25 vs baseline 0.88 (noWorseThan 0.1)");
    }

    #[test]
    fn differential_without_a_baseline_is_skipped() {
        let a = Assertion::Differential(DifferentialAssert { no_worse_than: 0.0 });
        assert_eq!(run(a, &[]).status, AssertStatus::Skipped);
    }

    #[test]
    fn to_fixed_rounds_exact_ties_up() {
        assert_eq!(to_fixed(0.125, 2), "0.13");
    }

    #[test]
    fn to_fixed_rounds_the_binary_value_not_the_decimal_literal() {
        assert_eq!(to_fixed(1.005, 2), "1.00");
    }

    #[test]
    fn to_fixed_carries_into_the_integer_part() {
        assert_eq!(to_fixed(9.999, 2), "10.00");
    }

    #[test]
    fn to_fixed_keeps_the_sign_of_small_negatives() {
        assert_eq!(to_fixed(-0.001, 2), "-0.00");
    }
}
