//! How diagnostics and summaries are printed.

use crate::cli::log;
use crate::core::diagnostics::{Diagnostic, Severity};

fn format_diagnostic(d: &Diagnostic) -> String {
    let tag = match d.severity {
        Severity::Error => "error",
        Severity::Warning => "warn",
        Severity::Info => "info",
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
