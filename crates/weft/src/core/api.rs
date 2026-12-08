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

/// The known version of each checked harness, keyed by target.
fn known_versions(checks: &[HarnessCheck]) -> HashMap<String, String> {
    checks
        .iter()
        .filter_map(|c| Some((c.target.clone(), c.version.clone()?)))
        .collect()
}

/// The harness checks for the adapters `targets` names (every adapter by default).
fn check_targets(
    registry: &Registry,
    targets: Option<&[String]>,
    opts: &HarnessOptions,
) -> Vec<HarnessCheck> {
    let names: Vec<String> = targets.map_or_else(
        || registry.targets().iter().map(|t| t.to_string()).collect(),
        |t| t.to_vec(),
    );
    let adapters: Vec<&dyn HarnessAdapter> = names.iter().filter_map(|t| registry.get(t)).collect();
    check_harnesses(&adapters, opts)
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
                        "more than one target or plugin writes different content to \"{rel}\"; build the conflicting targets to separate --out directories instead"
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
    let harness_checks = check_targets(registry, opts.targets.as_deref(), &opts.harness);
    let mut result = compile(
        fb,
        registry,
        opts.targets.as_deref(),
        None,
        &known_versions(&harness_checks),
    )?;
    if result.diagnostics.has_errors() {
        return Err(Error::compile(
            "compile failed",
            result.diagnostics.errors(),
        ));
    }
    let planned = union_plan(plan_build(&mut result, opts.out_dir, opts.bare))?;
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
    /// What a target left out, and why.
    pub warnings: Vec<String>,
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
    versions: &HashMap<String, String>,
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
    let result = compile(merged, registry, targets, None, versions)?;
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
    let harness_checks = check_targets(registry, opts.targets.as_deref(), &opts.harness);
    let versions = known_versions(&harness_checks);
    let mut compiled = Vec::new();
    let mut warnings = Vec::new();
    for entry in &marketplace.entries {
        let (result, _, _) = compile_marketplace_entry(
            entry,
            &marketplace.root,
            registry,
            opts.targets.as_deref(),
            &versions,
        )?;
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
        // A flat target (one skills directory for everything) can hold one skill of a
        // name: the first plugin's wins, and a later plugin's is left out.
        let mut claimed: HashMap<String, String> = HashMap::new();
        for (entry, result) in &mut compiled {
            let Some(output) = result.targets.iter_mut().find(|t| t.target == target) else {
                continue;
            };
            let p = &result.fb.plugin;
            let mut writes = plan_plugin_artifacts(output, &base, &p.name);
            if adapter.flat() {
                let mut dropped: Vec<String> = Vec::new();
                writes.retain(|w| {
                    let top: String = w.rel_path.split('/').take(2).collect::<Vec<_>>().join("/");
                    let owner = claimed.entry(top.clone()).or_insert_with(|| p.name.clone());
                    if *owner == p.name {
                        return true;
                    }
                    if !dropped.contains(&top) {
                        warnings.push(format!(
                            "{target}: {top} from \"{}\" left out; \"{owner}\" already has it, and {target} has one directory for every plugin's",
                            p.name
                        ));
                        dropped.push(top);
                    }
                    false
                });
            }
            planned.extend(writes);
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
    let planned = union_plan(planned)?;
    let (written, drift) = finish(planned, opts.check)?;
    Ok(BuildMarketplaceResult {
        name: marketplace.name,
        plugins: compiled.into_iter().map(|(_, r)| r).collect(),
        warnings,
        written,
        drift,
        harness_checks,
    })
}

// --- install, update, uninstall ---------------------------------------------------

use crate::core::lockfile::{
    LockEntry, Lockfile, build_lock_entry, lock_dir_for_scope, merge_lock, now_iso, read_lock,
    write_lock,
};
use crate::core::place::plan_scope_artifacts;
use crate::core::resolve::git_info;
use crate::core::secrets::{SecretsResult, resolve_config};
use crate::kit::Scope;

fn io(e: std::io::Error) -> Error {
    Error::msg(e.to_string())
}

#[derive(Clone)]
pub struct InstallOptions<'a> {
    pub scope: Scope,
    pub cwd: &'a str,
    pub targets: Option<Vec<String>>,
    /// Piecemeal: only these component leaves (spec §9.2).
    pub only: Option<Vec<String>>,
    /// Managed mode: only these namespaces may be installed (spec §11).
    pub allow_namespaces: Option<Vec<String>>,
}

/// One plugin's install: its compiled result, lock entry and config summary.
pub struct PluginInstall<'r> {
    pub result: CompileResult<'r>,
    pub entry: LockEntry,
    pub secrets: SecretsResult,
}

pub struct InstallResult<'r> {
    pub install: PluginInstall<'r>,
    pub lockfile: Lockfile,
    pub lock_path: String,
}

fn managed_block(allow: Option<&[String]>, namespace: &str) -> Option<String> {
    let allow = allow?;
    (!allow.iter().any(|a| a == namespace)).then(|| {
        format!(
            "namespace \"{namespace}\" is not allowlisted (managed mode allows: {})",
            allow.join(", ")
        )
    })
}

/// Compile a resolved plugin and place it into the scope (the lockfile is written by
/// the caller, once).
fn install_resolved<'r>(
    fb: FetchedPlugin,
    dependencies: &[DependencyRecord],
    registry: &'r Registry,
    opts: &InstallOptions,
    reference: &str,
    sha: &str,
) -> Result<PluginInstall<'r>> {
    let result = compile(
        fb,
        registry,
        opts.targets.as_deref(),
        opts.only.as_deref(),
        &HashMap::new(),
    )?;
    if result.diagnostics.has_errors() {
        return Err(Error::compile(
            "compile failed",
            result.diagnostics.errors(),
        ));
    }
    if let Some(blocked) = managed_block(
        opts.allow_namespaces.as_deref(),
        &result.fb.plugin.owner.namespace,
    ) {
        return Err(Error::compile(
            "install blocked by managed policy",
            vec![Diagnostic {
                severity: Severity::Error,
                location: "managed".into(),
                message: blocked,
            }],
        ));
    }
    let mut records = Vec::new();
    for p in plan_scope_artifacts(&result, opts.scope, opts.cwd) {
        crate::core::fsx::write_mode(&p.record.path, &p.contents, p.executable).map_err(io)?;
        records.push(p.record);
    }
    let secrets = resolve_config(&result.fb.plugin, opts.cwd).map_err(io)?;
    let entry = build_lock_entry(&result, records, reference, sha, dependencies);
    Ok(PluginInstall {
        result,
        entry,
        secrets,
    })
}

fn commit_lock(scope: Scope, cwd: &str, entries: Vec<LockEntry>) -> Result<(Lockfile, String)> {
    let dir = lock_dir_for_scope(scope, cwd);
    std::fs::create_dir_all(&dir).map_err(io)?;
    let lockfile = merge_lock(read_lock(&dir), entries, &now_iso());
    let lock_path = write_lock(&dir, &lockfile).map_err(io)?;
    Ok((lockfile, lock_path))
}

/// Compile a plugin, place it into the scope, resolve its config, and record it in
/// the target's `weft.lock`.
pub fn install<'r>(
    plugin_dir: &str,
    registry: &'r Registry,
    opts: &InstallOptions,
) -> Result<InstallResult<'r>> {
    let (fb, dependencies) = load_resolved(plugin_dir)?;
    let (reference, sha) = git_info(plugin_dir);
    let install = install_resolved(fb, &dependencies, registry, opts, &reference, &sha)?;
    let (lockfile, lock_path) = commit_lock(opts.scope, opts.cwd, vec![install.entry.clone()])?;
    Ok(InstallResult {
        install,
        lockfile,
        lock_path,
    })
}

pub struct InstallMarketplaceResult<'r> {
    pub name: String,
    pub installs: Vec<PluginInstall<'r>>,
    pub lock_path: String,
}

/// Install every plugin a marketplace lists into one target lockfile.
pub fn install_marketplace<'r>(
    marketplace_dir: &str,
    registry: &'r Registry,
    opts: &InstallOptions,
) -> Result<InstallMarketplaceResult<'r>> {
    let marketplace = load_marketplace(marketplace_dir)?;
    let mut installs = Vec::new();
    for entry in &marketplace.entries {
        let resolved = resolve_plugin_ref(&entry.plugin, &marketplace.root).map_err(|err| {
            Error::compile(
                format!("marketplace entry \"{}\" failed", entry.plugin),
                vec![Diagnostic {
                    severity: Severity::Error,
                    location: "plugins".into(),
                    message: err.to_string(),
                }],
            )
        })?;
        let mut fb = resolved.fb;
        if let Some(v) = &entry.version {
            fb.plugin.version = v.clone();
        }
        let (merged, deps) = resolve_dependencies(fb)?;
        let entry_opts = InstallOptions {
            only: None,
            ..opts.clone()
        };
        installs.push(install_resolved(
            merged,
            &deps,
            registry,
            &entry_opts,
            &resolved.reference,
            &resolved.sha,
        )?);
    }
    let entries = installs.iter().map(|i| i.entry.clone()).collect();
    let (_, lock_path) = commit_lock(opts.scope, opts.cwd, entries)?;
    Ok(InstallMarketplaceResult {
        name: marketplace.name,
        installs,
        lock_path,
    })
}

pub struct UninstallResult {
    pub removed: Vec<String>,
    /// Plugin ids removed from the lock.
    pub plugins: Vec<String>,
}

/// Remove empty directories upward from each removed file (best effort).
fn prune_empty_dirs(paths: &[String]) {
    let mut dirs: Vec<String> = Vec::new();
    for p in paths {
        let d = path::dirname(p);
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    for start in dirs {
        let mut d = start;
        while !d.is_empty() && d != path::dirname(&d) {
            let empty = std::fs::read_dir(&d).is_ok_and(|mut entries| entries.next().is_none());
            if !empty || std::fs::remove_dir_all(&d).is_err() {
                break;
            }
            d = path::dirname(&d);
        }
    }
}

/// Remove what `install` placed into a target, from the paths its `weft.lock`
/// records: one plugin (by id or bare name), or all of them.
pub fn uninstall(dir: &str, plugin: Option<&str>) -> Result<UninstallResult> {
    let Some(lock) = read_lock(dir) else {
        return Err(Error::compile(
            "nothing to uninstall",
            vec![Diagnostic {
                severity: Severity::Error,
                location: "weft.lock".into(),
                message: format!("no weft.lock found in {dir}"),
            }],
        ));
    };
    let ids: Vec<String> = lock
        .plugins
        .iter()
        .filter(|p| plugin.is_none_or(|m| p.id == m || p.id.ends_with(&format!("/{m}"))))
        .map(|p| p.id.clone())
        .collect();
    if let Some(m) = plugin
        && ids.is_empty()
    {
        return Err(Error::compile(
            format!("plugin \"{m}\" is not installed here"),
            vec![Diagnostic {
                severity: Severity::Error,
                location: "weft.lock".into(),
                message: format!("no plugin matching \"{m}\""),
            }],
        ));
    }
    let mut removed = Vec::new();
    for a in lock.artifacts.iter().filter(|a| ids.contains(&a.plugin)) {
        if crate::core::fsx::exists(&a.path) {
            let _ = std::fs::remove_file(&a.path);
            removed.push(a.path.clone());
        }
    }
    prune_empty_dirs(&removed);
    let remaining: Vec<_> = lock
        .plugins
        .iter()
        .filter(|p| !ids.contains(&p.id))
        .cloned()
        .collect();
    if remaining.is_empty() {
        let _ = std::fs::remove_file(path::join2(dir, "weft.lock"));
    } else {
        let artifacts = lock
            .artifacts
            .iter()
            .filter(|a| !ids.contains(&a.plugin))
            .cloned()
            .collect();
        write_lock(
            dir,
            &Lockfile {
                plugins: remaining,
                artifacts,
                ..lock
            },
        )
        .map_err(io)?;
    }
    Ok(UninstallResult {
        removed,
        plugins: ids,
    })
}

pub struct UpdateResult {
    pub id: String,
    /// Artifacts whose content hash changed (or are new) since the lockfile.
    pub changed: Vec<String>,
}

/// Recompile a plugin and re-place only the artifacts whose content hash changed
/// since the target's `weft.lock` (spec §5, §9.3).
pub fn update(
    plugin_dir: &str,
    registry: &Registry,
    opts: &InstallOptions,
) -> Result<UpdateResult> {
    let lock_dir = lock_dir_for_scope(opts.scope, opts.cwd);
    let prev = read_lock(&lock_dir);
    let (fb, dependencies) = load_resolved(plugin_dir)?;
    let result = compile(
        fb,
        registry,
        opts.targets.as_deref(),
        opts.only.as_deref(),
        &HashMap::new(),
    )?;
    if result.diagnostics.has_errors() {
        return Err(Error::compile(
            "compile failed",
            result.diagnostics.errors(),
        ));
    }
    // Diff against this plugin's own prior artifacts; the rest of the lock is untouched.
    let prev_hash: HashMap<String, String> = prev
        .as_ref()
        .map(|l| {
            l.artifacts
                .iter()
                .filter(|a| a.plugin == result.id)
                .map(|a| (a.path.clone(), a.hash.clone()))
                .collect()
        })
        .unwrap_or_default();
    let planned = plan_scope_artifacts(&result, opts.scope, opts.cwd);
    let mut changed = Vec::new();
    for p in &planned {
        if prev_hash.get(&p.record.path) == Some(&p.record.hash) {
            continue;
        }
        crate::core::fsx::write_mode(&p.record.path, &p.contents, p.executable).map_err(io)?;
        changed.push(p.record.path.clone());
    }
    let (reference, sha) = git_info(plugin_dir);
    let entry = build_lock_entry(
        &result,
        planned.into_iter().map(|p| p.record).collect(),
        &reference,
        &sha,
        &dependencies,
    );
    std::fs::create_dir_all(&lock_dir).map_err(io)?;
    let lockfile = merge_lock(prev, vec![entry], &now_iso());
    write_lock(&lock_dir, &lockfile).map_err(io)?;
    Ok(UpdateResult {
        id: result.id,
        changed,
    })
}
