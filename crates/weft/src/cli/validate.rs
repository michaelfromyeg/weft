//! `weft validate`: lint a plugin or marketplace without building it.

use serde_json::json;

use super::{exit, log, report};
use crate::core::api;
use crate::core::compile::lint;
use crate::core::diagnostics::Result;
use crate::core::loader::has_marketplace_manifest;
use crate::path;

/// Validate a marketplace: its manifest, then each plugin stored with it. Remote
/// plugins aren't fetched; `weft build` checks those.
fn validate_marketplace(dir: &str) -> Result<()> {
    let mp = api::load_marketplace(dir)?;
    let mut invalid = 0;
    let mut remote = 0;
    for entry in &mp.entries {
        let crate::core::resolve::Source::Local(rel) =
            crate::core::resolve::parse_source(&entry.plugin)
        else {
            remote += 1;
            continue;
        };
        let (_, pass) = lint(&path::resolve(&[&mp.root, &rel]))?;
        if !pass.diagnostics.items.is_empty() {
            log::warn(&format!("{}:", pass.id));
            report::print_diagnostics(&pass.diagnostics.items);
        }
        if pass.diagnostics.has_errors() {
            invalid += 1;
        }
    }
    let local = mp.entries.len() - remote;
    if invalid > 0 {
        log::error(&format!(
            "\n{}: {invalid} of {local} plugins invalid",
            mp.name
        ));
        exit(1);
    }
    log::data(
        &json!({ "marketplace": mp.name, "valid": true, "plugins": local, "remote": remote, "native": mp.native.len() }),
    );
    let count =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let mut parts = vec![count(local, "plugin", "plugins")];
    if remote > 0 {
        parts.push(format!(
            "{} not fetched",
            count(remote, "remote plugin", "remote plugins")
        ));
    }
    if !mp.native.is_empty() {
        parts.push(count(mp.native.len(), "native entry", "native entries"));
    }
    log::info(&format!("{}: valid ({})", mp.name, parts.join(", ")));
    Ok(())
}

pub(super) fn validate(dir: &str) -> Result<()> {
    if has_marketplace_manifest(dir) {
        return validate_marketplace(dir);
    }
    let (fb, pass) = lint(dir)?;
    let items = &pass.diagnostics.items;
    if !items.is_empty() {
        report::print_diagnostics(items);
    }
    if pass.diagnostics.has_errors() {
        log::error(&format!("\n{}: invalid", pass.id));
        exit(1);
    }
    let count = fb.plugin.components.len();
    log::data(&json!({ "id": pass.id, "valid": true, "components": count }));
    log::info(&format!("{}: valid ({count} components)", pass.id));
    Ok(())
}
