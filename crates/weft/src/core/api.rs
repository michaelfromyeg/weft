//! The operations behind the CLI commands.

use std::collections::HashMap;

use serde_json::Value;

use crate::adapters::Registry;
use crate::core::compile::{CompileResult, compile, issues_to_error, load_or_fail};
use crate::core::deps::{DependencyRecord, resolve_dependencies};
use crate::core::diagnostics::{Diagnostic, Error, Result, Severity};
use crate::core::harness::{HarnessCheck, check_harness};
use crate::core::loader::{FetchedPlugin, load_marketplace_dir};
use crate::core::place::{
    DriftReport, PlannedWrite, dedupe, diff_planned, find_conflicts, plan_build, plan_catalog,
    plan_plugin_artifacts, write_planned,
};
use crate::core::resolve::resolve_plugin_ref;
use crate::kit::{CatalogEntry, HarnessAdapter, ResolvedMarketplace};
use crate::path;
use crate::schema::Owner;

/// Load a plugin and merge in its dependencies.
pub fn load_resolved(plugin_dir: &str) -> Result<(FetchedPlugin, Vec<DependencyRecord>)> {
    resolve_dependencies(load_or_fail(plugin_dir)?)
}

/// What to compare harness versions against: versions declared with `--harness`, and
/// whether to run each harness's version command for the rest.
#[derive(Default, Clone)]
pub struct HarnessOptions {
    pub declared: HashMap<String, String>,
    pub detect: bool,
}

pub fn check_harnesses(
    adapters: &[&dyn HarnessAdapter],
    opts: &HarnessOptions,
) -> Vec<HarnessCheck> {
    adapters
        .iter()
        .filter_map(|a| {
            let compat = a.harness()?;
            Some(check_harness(
                a.target(),
                compat,
                opts.declared.get(a.target()).map(String::as_str),
                opts.detect,
            ))
        })
        .collect()
}

pub struct BuildOptions<'a> {
    pub out_dir: &'a str,
    pub targets: Option<Vec<String>>,
    pub bare: bool,
    pub check: bool,
    pub harness: HarnessOptions,
}

/// One file a build wrote (or, checking, would write).
pub struct Written {
    pub target: String,
}

pub struct BuildResult<'r> {
    pub result: CompileResult<'r>,
    pub written: Vec<Written>,
    pub drift: Option<DriftReport>,
    pub harness_checks: Vec<HarnessCheck>,
}

/// Error on any path two targets would write with different content, then write each
/// shared file once.
fn union_plan(planned: Vec<PlannedWrite>) -> Result<Vec<PlannedWrite>> {
    let conflicts = find_conflicts(&planned);
    if !conflicts.is_empty() {
        return Err(Error::compile(
            "bare build target conflict",
            conflicts
                .into_iter()
                .map(|rel| Diagnostic {
                    severity: Severity::Error,
                    message: format!(
                        "multiple --target builds write different content to \"{rel}\"; build the conflicting targets to separate --out directories instead"
                    ),
                    location: rel,
                })
                .collect(),
        ));
    }
    Ok(dedupe(planned))
}

fn finish(planned: Vec<PlannedWrite>, check: bool) -> Result<(Vec<Written>, Option<DriftReport>)> {
    let written = planned
        .iter()
        .map(|p| Written {
            target: p.target.clone(),
        })
        .collect();
    if check {
        return Ok((written, Some(diff_planned(&planned))));
    }
    write_planned(&planned).map_err(|e| Error::msg(e.to_string()))?;
    Ok((written, None))
}

/// Compile a plugin and write each target's marketplace and plugin layout under
/// `out_dir` (no install).
pub fn build<'r>(
    plugin_dir: &str,
    registry: &'r Registry,
    opts: &BuildOptions,
) -> Result<BuildResult<'r>> {
    let (fb, _) = load_resolved(plugin_dir)?;
    let result = compile(fb, registry, opts.targets.as_deref(), None)?;
    if result.diagnostics.has_errors() {
        return Err(Error::compile(
            "compile failed",
            result.diagnostics.errors(),
        ));
    }
    let adapters: Vec<&dyn HarnessAdapter> = result.targets.iter().map(|t| t.adapter).collect();
    let harness_checks = check_harnesses(&adapters, &opts.harness);
    let planned = union_plan(plan_build(&result, opts.out_dir, opts.bare))?;
    let (written, drift) = finish(planned, opts.check)?;
    Ok(BuildResult {
        result,
        written,
        drift,
        harness_checks,
    })
}

pub struct BuildMarketplaceResult<'r> {
    pub name: String,
    pub plugins: Vec<CompileResult<'r>>,
    pub written: Vec<Written>,
    pub drift: Option<DriftReport>,
    pub harness_checks: Vec<HarnessCheck>,
}

fn opt_str(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(String::from)
}

/// A loaded `marketplace.yaml`'s fields.
pub struct Marketplace {
    pub name: String,
    pub owner: Owner,
    pub description: Option<String>,
    pub entries: Vec<MarketplaceEntry>,
    pub root: String,
}

pub struct MarketplaceEntry {
    pub plugin: String,
    pub version: Option<String>,
    pub category: Option<String>,
    pub tags: Option<Vec<String>>,
}

pub fn load_marketplace(dir: &str) -> Result<Marketplace> {
    let loaded = load_marketplace_dir(dir).map_err(|issues| {
        issues_to_error(format!("failed to load marketplace in {dir}"), issues)
    })?;
    let m = &loaded.marketplace;
    let entries = m["plugins"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|e| MarketplaceEntry {
                    plugin: opt_str(e, "plugin").unwrap_or_default(),
                    version: opt_str(e, "version"),
                    category: opt_str(e, "category"),
                    tags: e
                        .get("tags")
                        .and_then(|t| serde_json::from_value(t.clone()).ok()),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Marketplace {
        name: opt_str(m, "name").unwrap_or_default(),
        owner: serde_json::from_value(m["owner"].clone()).map_err(|e| Error::msg(e.to_string()))?,
        description: opt_str(m, "description"),
        entries,
        root: loaded.root,
    })
}

/// Resolve and compile each plugin a marketplace lists, entry version overrides
/// applied (so the catalog and plugin.json agree).
pub fn compile_marketplace_entry<'r>(
    entry: &MarketplaceEntry,
    root: &str,
    registry: &'r Registry,
    targets: Option<&[String]>,
) -> Result<(
    CompileResult<'r>,
    crate::core::resolve::ResolvedPlugin,
    Vec<DependencyRecord>,
)> {
    let resolved = resolve_plugin_ref(&entry.plugin, root).map_err(|err| {
        Error::compile(
            format!("marketplace entry \"{}\" failed", entry.plugin),
            vec![Diagnostic {
                severity: Severity::Error,
                location: "plugins".into(),
                message: err.to_string(),
            }],
        )
    })?;
    let mut fb = resolved.fb.clone();
    if let Some(v) = &entry.version {
        fb.plugin.version = v.clone();
    }
    let (merged, deps) = resolve_dependencies(fb)?;
    let result = compile(merged, registry, targets, None)?;
    if result.diagnostics.has_errors() {
        return Err(Error::compile(
            format!("plugin \"{}\" failed", result.id),
            result.diagnostics.errors(),
        ));
    }
    Ok((result, resolved, deps))
}

/// Compile a curated `marketplace.yaml` into one native catalog per target, with
/// every plugin's tree under `<out>/<target>/plugins/` (spec §6.2).
pub fn build_marketplace<'r>(
    marketplace_dir: &str,
    registry: &'r Registry,
    opts: &BuildOptions,
) -> Result<BuildMarketplaceResult<'r>> {
    let marketplace = load_marketplace(marketplace_dir)?;
    let mut compiled = Vec::new();
    for entry in &marketplace.entries {
        let (result, _, _) =
            compile_marketplace_entry(entry, &marketplace.root, registry, opts.targets.as_deref())?;
        compiled.push((entry, result));
    }
    let targets: Vec<String> = opts
        .targets
        .clone()
        .unwrap_or_else(|| registry.targets().iter().map(|t| t.to_string()).collect());
    let mut planned = Vec::new();
    let mut adapters: Vec<&dyn HarnessAdapter> = Vec::new();
    for target in &targets {
        let Some(adapter) = registry.get(target) else {
            continue;
        };
        adapters.push(adapter);
        let base = if opts.bare {
            opts.out_dir.to_string()
        } else {
            path::join2(opts.out_dir, target)
        };
        let mut entries = Vec::new();
        for (entry, result) in &compiled {
            let Some(output) = result.targets.iter().find(|t| t.target == target) else {
                continue;
            };
            let p = &result.fb.plugin;
            planned.extend(plan_plugin_artifacts(output, &base, &p.name));
            entries.push(CatalogEntry {
                name: p.name.clone(),
                source: format!("./plugins/{}", p.name),
                description: p.description.clone().filter(|d| !d.is_empty()),
                version: Some(entry.version.clone().unwrap_or_else(|| p.version.clone())),
                category: entry.category.clone().filter(|c| !c.is_empty()),
                tags: entry.tags.clone(),
            });
        }
        let resolved = ResolvedMarketplace {
            name: marketplace.name.clone(),
            owner: marketplace.owner.clone(),
            description: marketplace.description.clone().filter(|d| !d.is_empty()),
            entries,
        };
        planned.extend(plan_catalog(adapter, &resolved, &base));
    }
    let harness_checks = check_harnesses(&adapters, &opts.harness);
    let planned = union_plan(planned)?;
    let (written, drift) = finish(planned, opts.check)?;
    Ok(BuildMarketplaceResult {
        name: marketplace.name,
        plugins: compiled.into_iter().map(|(_, r)| r).collect(),
        written,
        drift,
        harness_checks,
    })
}
