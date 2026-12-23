//! `weft install`, `update` and `uninstall`: place a plugin for a harness and track it
//! in the lockfile.

use serde_json::json;

use super::{exit, log, parse_list};
use crate::adapters;
use crate::core::compile::CompileResult;
use crate::core::diagnostics::Result;
use crate::core::harness::{Probe, at_once, probe};
use crate::core::install::{self as api, HarnessReport};
use crate::core::loader::has_marketplace_manifest;
use crate::core::lockfile::{lock_dir_for_scope, read_lock};
use crate::core::marketplace::Status;
use crate::core::resolve::resolve_source_dir;
use crate::core::secrets::ValueSource;
use crate::kit::Scope;
use crate::path;

fn install_scope(scope: &str) -> Scope {
    if scope == "user" {
        Scope::User
    } else {
        Scope::Project
    }
}

/// Whether the target's harness is on this machine: its version command answers with a
/// version, or is still running when weft stops waiting for it.
fn harness_available(registry: &adapters::Registry, target: &str) -> bool {
    registry
        .get(target)
        .and_then(|a| a.harness())
        .and_then(|h| h.version_command)
        .is_some_and(|cmd| probe(cmd) != Probe::NotFound)
}

/// What runs and on whose authority, shown before a first install (spec §11).
fn print_trust_summary(result: &CompileResult) {
    let plugin = &result.fb.plugin;
    log::info(&format!(
        "\nTrust summary for {}@{}",
        result.id, plugin.version
    ));
    log::info(&format!(
        "  publisher: {} <{}> (unverified)",
        plugin.owner.name, plugin.owner.namespace
    ));
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for c in &result.components {
        match counts.iter_mut().find(|(k, _)| *k == c.kind) {
            Some((_, n)) => *n += 1,
            None => counts.push((c.kind, 1)),
        }
    }
    let summary: Vec<String> = counts.iter().map(|(k, n)| format!("{n} {k}")).collect();
    log::info(&format!(
        "  components: {}",
        if summary.is_empty() {
            "none".to_string()
        } else {
            summary.join(", ")
        }
    ));
    let executables: Vec<String> = result
        .targets
        .iter()
        .flat_map(|t| {
            t.artifacts
                .iter()
                .filter(|a| a.artifact.passthrough)
                .map(move |a| format!("{}:{}", t.target, a.artifact.rel_path))
        })
        .collect();
    log::info(&if executables.is_empty() {
        "  executables: none".to_string()
    } else {
        format!(
            "  executables (placed DISABLED): {}",
            executables.join(", ")
        )
    });
    let mcp = counts
        .iter()
        .find(|(k, _)| *k == "mcp")
        .map_or(0, |(_, n)| *n);
    log::info(&format!("  mcp servers that will run: {mcp}"));
    log::info("  badges: valid (computed) | signed/verified/scanned: not yet\n");
}

/// Print what weft did through each harness's CLI, and the targets it left out; exit
/// non-zero when a harness command failed.
fn print_harness_report(report: &HarnessReport) {
    for s in &report.skipped {
        log::warn(&format!("skipped {}: {}", s.target, s.reason));
    }
    for step in &report.steps {
        match step.status {
            Status::Ok => log::info(&format!("  {}: ran `{}`", step.target, step.command)),
            Status::NotInstalled => log::warn(&format!(
                "{}: its CLI isn't on PATH; to finish, run `{}`",
                step.target, step.command
            )),
            _ => log::error(&format!(
                "{}: `{}` failed: {}",
                step.target,
                step.command,
                step.message.as_deref().unwrap_or("")
            )),
        }
    }
    if report.failed() {
        exit(1);
    }
}

pub(super) fn install(
    dir: &str,
    scope: &str,
    target: Option<&str>,
    only: Option<&str>,
    all: bool,
    managed: Option<&str>,
    cwd: Option<String>,
) -> Result<()> {
    let registry = adapters::registry();
    let scope = install_scope(scope);
    let requested = parse_list(target)
        .unwrap_or_else(|| registry.targets().iter().map(|t| t.to_string()).collect());
    let mut targets = requested.clone();
    if !all {
        // Skip harnesses that aren't on this machine, and say so (spec §9.2).
        let available = at_once(&requested, |t| harness_available(&registry, t));
        let mut present = Vec::new();
        for (target, available) in requested.into_iter().zip(available) {
            if available {
                present.push(target);
            } else {
                log::info(&format!("  skipped {target}: harness not detected"));
            }
        }
        if present.is_empty() {
            log::error("No requested harness is installed. Use --all to place anyway.");
            exit(1);
        }
        targets = present;
    }
    let cwd = cwd.unwrap_or_else(path::cwd);
    let opts = api::InstallOptions {
        scope,
        cwd: &cwd,
        targets: Some(targets),
        only: parse_list(only),
        allow_namespaces: parse_list(managed),
    };
    let dir = resolve_source_dir(dir, &path::cwd())?.dir;

    if has_marketplace_manifest(&dir) {
        let mp = api::install_marketplace(&dir, &registry, &opts)?;
        for skipped in &mp.skipped {
            log::warn(skipped);
        }
        let ids: Vec<&str> = mp.installs.iter().map(|i| i.result.id.as_str()).collect();
        log::data(&json!({
            "marketplace": mp.name,
            "plugins": ids,
            "scope": scope.as_str(),
            "lockfile": mp.lock_path,
        }));
        log::info(&format!(
            "Installed marketplace {} ({} plugins, {})",
            mp.name,
            mp.installs.len(),
            scope.as_str()
        ));
        for i in &mp.installs {
            log::info(&format!(
                "  {}@{}: {} artifacts",
                i.result.id,
                i.result.fb.plugin.version,
                i.entry.artifacts.len()
            ));
        }
        log::info(&format!("  lockfile: {}", mp.lock_path));
        print_harness_report(&mp.harness);
        return Ok(());
    }

    let res = api::install(&dir, &registry, &opts)?;
    let i = &res.install;
    print_trust_summary(&i.result);
    let version = &i.result.fb.plugin.version;
    log::data(&json!({
        "id": i.result.id,
        "version": version,
        "scope": scope.as_str(),
        "artifacts": i.entry.artifacts.len(),
        "lockfile": res.lock_path,
    }));
    log::info(&format!(
        "Installed {}@{version} ({})",
        i.result.id,
        scope.as_str()
    ));
    log::info(&format!("  {} artifacts placed", i.entry.artifacts.len()));
    if !i.secrets.resolved.is_empty() {
        let missing: Vec<&str> = i
            .secrets
            .resolved
            .iter()
            .filter(|r| r.source == ValueSource::Missing)
            .map(|r| r.env.as_str())
            .collect();
        let mut line = format!("  config: {} declared", i.secrets.resolved.len());
        if let Some(p) = &i.secrets.path {
            line.push_str(&format!(" -> {p} (gitignored)"));
        }
        if !missing.is_empty() {
            line.push_str(&format!("; missing: {}", missing.join(", ")));
        }
        log::info(&line);
    }
    log::info(&format!("  lockfile: {}", res.lock_path));
    print_harness_report(&res.harness);
    Ok(())
}

pub(super) fn uninstall(dir: &str, scope: &str, plugin: Option<&str>) -> Result<()> {
    // An explicit dir wins; otherwise the lock lives with the scope's target.
    let dir = if dir == "." {
        lock_dir_for_scope(install_scope(scope), &path::cwd())
    } else {
        dir.to_string()
    };
    let res = api::uninstall(&adapters::registry(), &dir, plugin)?;
    log::data(&json!({ "removed": res.removed, "plugins": res.plugins }));
    log::info(&format!(
        "Uninstalled {} plugin(s), {} artifact(s)",
        res.plugins.len(),
        res.removed.len()
    ));
    print_harness_report(&res.harness);
    Ok(())
}

pub(super) fn update(
    dir: &str,
    scope: &str,
    target: Option<&str>,
    cwd: Option<String>,
) -> Result<()> {
    let scope = install_scope(scope);
    let cwd = cwd.unwrap_or_else(path::cwd);
    // Default to the targets already installed, so update matches what install placed.
    let locked: Option<Vec<String>> = read_lock(&lock_dir_for_scope(scope, &cwd)).map(|lock| {
        let mut targets: Vec<String> = Vec::new();
        for a in lock.artifacts {
            if !targets.contains(&a.target) {
                targets.push(a.target);
            }
        }
        targets
    });
    let opts = api::InstallOptions {
        scope,
        cwd: &cwd,
        targets: parse_list(target).or(locked),
        only: None,
        allow_namespaces: None,
    };
    let res = api::update(dir, &adapters::registry(), &opts)?;
    log::data(&json!({ "id": res.id, "changed": res.changed, "removed": res.removed }));
    log::info(&format!(
        "Updated {}: {} artifact(s) changed",
        res.id,
        res.changed.len()
    ));
    for p in &res.changed {
        log::info(&format!("  ~ {p}"));
    }
    for p in &res.removed {
        log::info(&format!("  - {p}"));
    }
    print_harness_report(&res.harness);
    Ok(())
}
