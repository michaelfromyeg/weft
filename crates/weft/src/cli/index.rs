//! `weft publish` and `weft index`: the registry side, gating a release and building
//! the plugin index.

use serde_json::json;

use super::{exit, log, report};
use crate::adapters;
use crate::core::diagnostics::{Error, Result};

pub(super) fn publish(dir: &str, snapshot: bool) -> Result<()> {
    let res = crate::index::publish_check(dir, &adapters::registry(), snapshot)?;
    log::data(&json!({
        "id": res.id,
        "version": res.version,
        "ok": res.ok,
        "valid": res.valid,
        "scanClean": res.scan.as_ref().map(|s| s.clean),
        "badges": res.badges,
        "harnessCoverage": res.harness_coverage,
    }));
    log::info(&format!("Publish check: {}@{}", res.id, res.version));
    if !res.diagnostics.is_empty() {
        report::print_diagnostics(&res.diagnostics);
    }
    log::info(&format!(
        "  valid: {}",
        if res.valid { "yes" } else { "NO" }
    ));
    log::info(&format!(
        "  scan: {}",
        match &res.scan {
            None => "skipped (the plugin is invalid)".to_string(),
            Some(scan) if scan.clean => "clean".to_string(),
            Some(scan) => format!("{} finding(s)", scan.findings.len()),
        }
    ));
    let or_none = |items: Vec<&str>| {
        if items.is_empty() {
            "none".to_string()
        } else {
            items.join(", ")
        }
    };
    log::info(&format!("  badges: {}", or_none(res.badges.clone())));
    log::info(&format!(
        "  harness coverage: {}",
        or_none(res.harness_coverage.iter().map(String::as_str).collect())
    ));
    for r in &res.eval_reports {
        report::print_eval_report(r);
    }
    if !res.ok {
        log::error("\nPublish BLOCKED: the deterministic tier failed.");
        exit(1);
    }
    log::info("\nPublish gate passed.");
    Ok(())
}

pub(super) fn index(dirs: &[String], out: &str, federate: bool) -> Result<()> {
    use crate::index::{
        DEFAULT_REGISTRY, fetch_mcp_registry, index_from_plugin_dirs, serialize_index,
    };
    let mut index = index_from_plugin_dirs(dirs)?;
    if federate {
        let servers = fetch_mcp_registry(DEFAULT_REGISTRY, 30)?;
        index = crate::index::federate(&index, &servers, &crate::core::lockfile::now_iso());
    }
    std::fs::write(out, serialize_index(&index))
        .map_err(|e| Error::msg(crate::core::fsx::node_error(&e, "open", out)))?;
    let plugins = index["plugins"].as_array().map_or(0, Vec::len);
    let federated = index["federated"].as_array().map_or(0, Vec::len);
    let fed = if federate {
        format!(", federated {federated} source(s)")
    } else {
        String::new()
    };
    log::data(&json!({ "plugins": plugins, "federated": federated, "out": out }));
    log::info(&format!("Wrote index ({plugins} plugins{fed}) -> {out}"));
    Ok(())
}
