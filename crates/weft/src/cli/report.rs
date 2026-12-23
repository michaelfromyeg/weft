//! How diagnostics and summaries are printed.

use serde_json::{Value, json};

use crate::cli::log;
use crate::core::diagnostics::{Diagnostic, Severity};
use crate::eval::{CompareReport, EvalReport};

fn format_diagnostic(d: &Diagnostic) -> String {
    let tag = match d.severity {
        Severity::Error => "error",
        Severity::Warning => "warn",
    };
    let location = if d.location.is_empty() {
        String::new()
    } else {
        format!("{}: ", d.location)
    };
    format!("  {tag:<5} {location}{}", d.message)
}

pub fn print_diagnostics(items: &[Diagnostic]) {
    for d in items {
        let line = format_diagnostic(d);
        if d.severity == Severity::Error {
            log::error(&line);
        } else {
            log::warn(&line);
        }
    }
}

/// An eval report: per-harness PASS/FAIL/UNTESTED with each assertion's status.
pub fn print_eval_report(report: &EvalReport) {
    log::data(&report.to_json());
    log::info(&format!("\nEval: {}", report.component));
    for h in &report.harnesses {
        if !h.tested {
            let reason = h.reason.as_deref().unwrap_or("undefined");
            log::info(&format!("  {}: UNTESTED ({reason})", h.harness));
            continue;
        }
        log::info(&format!(
            "  {}: {}",
            h.harness,
            if h.pass { "PASS" } else { "FAIL" }
        ));
        for c in &h.cases {
            log::info(&format!(
                "    - {}: {}",
                c.name,
                if c.pass { "pass" } else { "fail" }
            ));
            if let Some(failure) = &c.harness_failure {
                log::info(&format!("        {} {failure}", h.harness));
            }
            for a in &c.assertions {
                log::info(&format!(
                    "        {}: {} ({})",
                    a.kind,
                    a.status.as_str(),
                    a.detail
                ));
            }
        }
    }
}

/// The A/B "vibes" comparison: each case's before vs after final text.
pub fn print_comparison(component: &str, reference: &str, reports: &[CompareReport]) {
    let as_json: Vec<Value> = reports.iter().map(CompareReport::to_json).collect();
    log::data(&json!({ "component": component, "ref": reference, "reports": as_json }));
    if reports.is_empty() {
        log::info(&format!(
            "\n{component}: no runnable harness to compare (all UNTESTED)."
        ));
        return;
    }
    let or_empty = |text: &str| {
        let text = crate::js::trim(text);
        if text.is_empty() {
            "(empty)".to_string()
        } else {
            text.to_string()
        }
    };
    for r in reports {
        for c in &r.cases {
            log::info(&format!(
                "\n=== {component} :: {} [{}] ===",
                c.name, r.harness
            ));
            log::info(&format!("prompt: {}", c.prompt));
            log::info(&format!(
                "\n--- before ({reference}) ---\n{}",
                or_empty(&c.before)
            ));
            log::info(&format!(
                "\n--- after (working tree) ---\n{}",
                or_empty(&c.after)
            ));
        }
    }
    log::info("\n(read the pairs and judge which definition reads better.)");
}
