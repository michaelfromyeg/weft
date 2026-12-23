//! `weft build`: compile a plugin or marketplace into per-harness output.

use serde_json::{Map, Value, json};

use super::{BuildArgs, exit, log, parse_harness_versions, parse_list, report, report_harness};
use crate::adapters;
use crate::core::api::{self, BuildOptions, HarnessOptions, Written};
use crate::core::diagnostics::Result;
use crate::core::loader::has_marketplace_manifest;
use crate::core::place::DriftReport;
use crate::core::resolve::resolve_source_dir;
use crate::path;

/// Print a `--check` report, exiting 1 when `out` is stale (the CI guard).
fn report_drift(drift: &DriftReport, out: &str) {
    log::data(&json!({
        "check": true,
        "out": out,
        "clean": drift.clean(),
        "missing": drift.missing,
        "stale": drift.stale,
        "checked": drift.checked,
    }));
    if drift.clean() {
        log::info(&format!("{out} is up to date ({} files)", drift.checked));
        return;
    }
    for p in &drift.missing {
        log::error(&format!("  + missing {p}"));
    }
    for p in &drift.stale {
        log::error(&format!("  ~ stale   {p}"));
    }
    log::error(&format!(
        "\n{out} is out of date with source ({} missing, {} stale); rerun the same build without --check and commit the result",
        drift.missing.len(),
        drift.stale.len()
    ));
    exit(1);
}

/// Files written per target, in first-seen order.
fn count_by_target(written: &[Written]) -> Vec<(String, usize)> {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for w in written {
        match counts.iter_mut().find(|(t, _)| *t == w.target) {
            Some((_, n)) => *n += 1,
            None => counts.push((w.target.clone(), 1)),
        }
    }
    counts
}

fn counts_json(counts: &[(String, usize)]) -> Value {
    Value::Object(
        counts
            .iter()
            .map(|(t, n)| (t.clone(), json!(n)))
            .collect::<Map<_, _>>(),
    )
}

pub(super) fn build(args: &BuildArgs) -> Result<()> {
    let registry = adapters::registry();
    let opts = BuildOptions {
        out_dir: &args.out,
        targets: parse_list(args.target.as_deref()),
        bare: args.bare,
        check: args.check,
        harness: HarnessOptions {
            declared: parse_harness_versions(args.harness.as_deref()),
            detect: !args.no_harness_check,
        },
    };
    // A remote ref is fetched into the cache; a local path is used as-is.
    let dir = resolve_source_dir(&args.dir, &path::cwd())?.dir;
    let out = &args.out;

    if has_marketplace_manifest(&dir) {
        let built = api::build_marketplace(&dir, &registry, &opts)?;
        for plugin in &built.plugins {
            if !plugin.diagnostics.items.is_empty() {
                log::warn(&format!("{}:", plugin.id));
                report::print_diagnostics(&plugin.diagnostics.items);
            }
        }
        for warning in &built.warnings {
            log::warn(warning);
        }
        report_harness(&built.harness_checks);
        if let Some(drift) = &built.drift {
            report_drift(drift, out);
            return Ok(());
        }
        let counts = count_by_target(&built.written);
        log::data(&json!({
            "marketplace": built.name,
            "plugins": built.plugins.len(),
            "out": out,
            "files": counts_json(&counts),
        }));
        log::info(&format!(
            "Built marketplace {} ({} plugins) -> {out}/",
            built.name,
            built.plugins.len()
        ));
        for (t, n) in counts {
            log::info(&format!("  {t}: {n} files"));
        }
        return Ok(());
    }

    let built = api::build(&dir, &registry, &opts)?;
    let items = &built.result.diagnostics.items;
    if !items.is_empty() {
        report::print_diagnostics(items);
    }
    report_harness(&built.harness_checks);
    if let Some(drift) = &built.drift {
        report_drift(drift, out);
        return Ok(());
    }
    let counts = count_by_target(&built.written);
    log::data(&json!({ "id": built.result.id, "out": out, "files": counts_json(&counts) }));
    log::info(&format!("Built {} -> {out}/", built.result.id));
    for (t, n) in counts {
        log::info(&format!("  {t}: {n} files (catalog at {out}/{t})"));
    }
    Ok(())
}
