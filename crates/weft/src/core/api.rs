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
use crate::core::resolve::{Source, parse_source};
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
        return Err(conflict_error(conflicts));
    }
    Ok(dedupe(planned))
}

fn conflict_error(conflicts: Vec<String>) -> Error {
    Error::compile(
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
    )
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
    /// Native entries a target couldn't list, and why.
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
    /// `native` entries: a harness's own catalog entry by target.
    pub native: Vec<NativeEntry>,
    pub root: String,
}

pub struct NativeEntry {
    pub name: String,
    pub by_target: serde_json::Map<String, Value>,
}

pub struct MarketplaceEntry {
    pub plugin: String,
    pub name: Option<String>,
    /// A harness's own catalog entry for this plugin, by target: how to import the
    /// fetched plugin when it is a native one rather than a weft plugin.
    pub native: Option<serde_json::Map<String, Value>>,
    pub version: Option<String>,
    pub category: Option<String>,
    pub tags: Option<Vec<String>>,
}

pub fn load_marketplace(dir: &str) -> Result<Marketplace> {
    let loaded = load_marketplace_dir(dir).map_err(|issues| {
        issues_to_error(format!("failed to load marketplace in {dir}"), issues)
    })?;
    let m = &loaded.marketplace;
    let items = m["plugins"].as_array().cloned().unwrap_or_default();
    let mut problems = Vec::new();
    let mut native = Vec::new();
    for (i, e) in items.iter().enumerate() {
        match (e.get("plugin"), e.get("native"), opt_str(e, "name")) {
            (Some(_), _, _) => {}
            (None, Some(Value::Object(by_target)), Some(name)) => native.push(NativeEntry {
                name,
                by_target: by_target.clone(),
            }),
            (None, Some(_), None) => problems.push((i, "a native entry needs a name")),
            _ => problems.push((i, "an entry needs a plugin or a native entry")),
        }
    }
    if !problems.is_empty() {
        return Err(Error::compile(
            format!("failed to load marketplace in {dir}"),
            problems
                .into_iter()
                .map(|(i, message)| Diagnostic {
                    severity: Severity::Error,
                    location: format!("plugins[{i}]"),
                    message: message.into(),
                })
                .collect(),
        ));
    }
    let entries = items
        .iter()
        .filter(|e| e.get("plugin").is_some())
        .map(|e| MarketplaceEntry {
            plugin: opt_str(e, "plugin").unwrap_or_default(),
            name: opt_str(e, "name"),
            native: e.get("native").and_then(Value::as_object).cloned(),
            version: opt_str(e, "version"),
            category: opt_str(e, "category"),
            tags: e
                .get("tags")
                .and_then(|t| serde_json::from_value(t.clone()).ok()),
        })
        .collect();
    Ok(Marketplace {
        name: opt_str(m, "name").unwrap_or_default(),
        owner: serde_json::from_value(m["owner"].clone()).map_err(|e| Error::msg(e.to_string()))?,
        description: opt_str(m, "description"),
        entries,
        native,
        root: loaded.root,
    })
}

/// Fetch a marketplace entry's plugin. A native plugin is imported as its own catalog
/// entry (`native`) declares it, named as the entry names it.
fn resolve_marketplace_entry(
    entry: &MarketplaceEntry,
    root: &str,
) -> Result<crate::core::resolve::ResolvedPlugin> {
    let native = entry.native.as_ref().and_then(|by_target| {
        let (target, own) = by_target.iter().next()?;
        let mut own = own.as_object().cloned().unwrap_or_default();
        if let Some(name) = &entry.name {
            own.entry("name").or_insert_with(|| name.clone().into());
        }
        Some((target.as_str(), Value::Object(own)))
    });
    let native = native.or_else(|| {
        let name = entry.name.as_ref()?;
        Some(("", serde_json::json!({ "name": name })))
    });
    crate::core::resolve::resolve_entry(&entry.plugin, root, native)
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
    let resolved = resolve_marketplace_entry(entry, root).map_err(|err| {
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
    let adapters: Vec<&dyn HarnessAdapter> = opts
        .targets
        .clone()
        .unwrap_or_else(|| registry.targets().iter().map(|t| t.to_string()).collect())
        .iter()
        .filter_map(|t| registry.get(t))
        .collect();
    let base_of = |target: &str| {
        if opts.bare {
            opts.out_dir.to_string()
        } else {
            path::join2(opts.out_dir, target)
        }
    };

    let mut output = StreamedOutput::new(opts.out_dir, opts.check)?;
    let mut warnings = Vec::new();
    let mut plugins = Vec::new();
    // Per target: the catalog's entries, and (for a flat target, one skills directory
    // for everything) which plugin owns each top-level path: the first wins.
    let mut catalogs: Vec<Vec<CatalogEntry>> = vec![Vec::new(); adapters.len()];
    let mut claimed: Vec<HashMap<String, String>> = vec![HashMap::new(); adapters.len()];

    // Remote plugins are fetched and compiled in parallel, a window at a time, and
    // handled in catalog order; each plugin's files are written (or checked) as soon as
    // it is handled, so a large catalog never sits in memory whole.
    const WINDOW: usize = 16;
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
    for window in marketplace.entries.chunks(WINDOW) {
        let results = compile_in_parallel(window, workers, |entry| {
            compile_marketplace_entry(
                entry,
                &marketplace.root,
                registry,
                opts.targets.as_deref(),
                &versions,
            )
        });
        for (entry, built) in window.iter().zip(results) {
            let mut result = match built {
                Ok((result, _, _)) => result,
                // Someone else's plugin that can't be fetched or compiled is left out,
                // so one broken upstream doesn't stop the catalog; a local one is an
                // error.
                Err(err) if !matches!(parse_source(&entry.plugin), Source::Local(_)) => {
                    warnings.push(format!("left out \"{}\": {}", entry.plugin, err.detailed()));
                    continue;
                }
                Err(err) => {
                    output.abandon();
                    return Err(err);
                }
            };
            let p = result.fb.plugin.clone();
            for (i, adapter) in adapters.iter().enumerate() {
                let target = adapter.target();
                let Some(target_output) = result.targets.iter_mut().find(|t| t.target == target)
                else {
                    continue;
                };
                let mut writes = plan_plugin_artifacts(target_output, &base_of(target), &p.name);
                if adapter.flat() {
                    let mut dropped: Vec<String> = Vec::new();
                    writes.retain(|w| {
                        let top: String = w.rel_path.split('/').take(2).collect::<Vec<_>>().join("/");
                        let owner = claimed[i].entry(top.clone()).or_insert_with(|| p.name.clone());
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
                output.add(writes)?;
                catalogs[i].push(CatalogEntry {
                    name: p.name.clone(),
                    source: format!("./plugins/{}", p.name),
                    description: p.description.clone().filter(|d| !d.is_empty()),
                    version: Some(entry.version.clone().unwrap_or_else(|| p.version.clone())),
                    category: entry.category.clone().filter(|c| !c.is_empty()),
                    tags: entry.tags.clone(),
                });
            }
            plugins.push(result);
        }
    }

    for (i, adapter) in adapters.iter().enumerate() {
        let target = adapter.target();
        let mut native = Vec::new();
        for entry in &marketplace.native {
            let Some(own) = entry.by_target.get(target) else {
                let listed: Vec<&str> = entry.by_target.keys().map(String::as_str).collect();
                warnings.push(format!(
                    "{target}: \"{}\" is listed only for {}",
                    entry.name,
                    listed.join(", ")
                ));
                continue;
            };
            let mut listed = serde_json::Map::new();
            listed.insert("name".into(), entry.name.clone().into());
            listed.extend(own.as_object().cloned().unwrap_or_default());
            let mut warn = |m: String| warnings.push(format!("{target}: \"{}\": {m}", entry.name));
            native.extend(adapter.native_entry(
                &Value::Object(listed),
                versions.get(target).map(String::as_str),
                &mut warn,
            ));
        }
        let resolved = ResolvedMarketplace {
            native,
            name: marketplace.name.clone(),
            owner: marketplace.owner.clone(),
            description: marketplace.description.clone().filter(|d| !d.is_empty()),
            entries: std::mem::take(&mut catalogs[i]),
        };
        output.add(plan_catalog(*adapter, &resolved, &base_of(target)))?;
    }
    let (written, drift) = output.finish()?;
    Ok(BuildMarketplaceResult {
        name: marketplace.name,
        plugins,
        warnings,
        written,
        drift,
        harness_checks,
    })
}

/// `compile` applied to each item on up to `workers` threads, results in item order.
fn compile_in_parallel<T: Sync, R: Send>(
    items: &[T],
    workers: usize,
    compile: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let slots: Vec<std::sync::Mutex<Option<R>>> =
        items.iter().map(|_| std::sync::Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        for _ in 0..workers.min(items.len()) {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    let result = compile(item);
                    *slots[i].lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
                }
            });
        }
    });
    slots
        .into_iter()
        .map(|s| {
            s.into_inner()
                .unwrap_or_else(|e| e.into_inner())
                .expect("every item compiled")
        })
        .collect()
}

/// A marketplace build's files, written as each plugin is handled: into a staging
/// directory beside the output, moved into place only once the whole build has no
/// conflicts, so a failed build writes nothing. Only hashes are kept. `--check`
/// compares each file with what is on disk instead.
struct StreamedOutput {
    out_dir: String,
    staging: String,
    check: bool,
    /// Every planned path: its hash and relative path.
    seen: HashMap<String, (String, String)>,
    /// Staged files, (staged path, final path), in order.
    staged: Vec<(String, String)>,
    conflicts: std::collections::BTreeSet<String>,
    written: Vec<Written>,
    missing: Vec<String>,
    stale: Vec<String>,
}

impl StreamedOutput {
    fn new(out_dir: &str, check: bool) -> Result<Self> {
        let staging = path::join2(out_dir, &format!(".weft-staging-{}", std::process::id()));
        Ok(StreamedOutput {
            out_dir: out_dir.to_string(),
            staging,
            check,
            seen: HashMap::new(),
            staged: Vec::new(),
            conflicts: Default::default(),
            written: Vec::new(),
            missing: Vec::new(),
            stale: Vec::new(),
        })
    }

    fn add(&mut self, writes: Vec<PlannedWrite>) -> Result<()> {
        for w in writes {
            match self.seen.get(&w.abs) {
                Some((hash, _)) if *hash != w.hash => {
                    self.conflicts.insert(w.rel_path.clone());
                    continue;
                }
                Some(_) => continue,
                None => {}
            }
            self.seen
                .insert(w.abs.clone(), (w.hash.clone(), w.rel_path.clone()));
            self.written.push(Written {
                target: w.target.clone(),
            });
            if self.check {
                match std::fs::read(&w.abs) {
                    Err(_) if !crate::core::fsx::exists(&w.abs) => self.missing.push(w.rel_path),
                    Ok(bytes) if crate::core::place::sha256(&bytes) == w.hash => {}
                    _ => self.stale.push(w.rel_path),
                }
                continue;
            }
            let staged = path::join2(&self.staging, &path::relative(&self.out_dir, &w.abs));
            crate::core::fsx::write_mode(&staged, &w.contents, w.executable).map_err(io)?;
            self.staged.push((staged, w.abs));
        }
        Ok(())
    }

    fn abandon(&self) {
        let _ = std::fs::remove_dir_all(&self.staging);
    }

    fn finish(self) -> Result<(Vec<Written>, Option<DriftReport>)> {
        if !self.conflicts.is_empty() {
            self.abandon();
            return Err(conflict_error(self.conflicts.into_iter().collect()));
        }
        if self.check {
            let checked = self.written.len();
            return Ok((
                self.written,
                Some(DriftReport {
                    clean: self.missing.is_empty() && self.stale.is_empty(),
                    missing: self.missing,
                    stale: self.stale,
                    checked,
                }),
            ));
        }
        for (staged, abs) in &self.staged {
            if let Some(parent) = std::path::Path::new(abs).parent() {
                std::fs::create_dir_all(parent).map_err(io)?;
            }
            std::fs::rename(staged, abs).map_err(io)?;
        }
        self.abandon();
        Ok((self.written, None))
    }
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
    /// Entries left out, and why.
    pub skipped: Vec<String>,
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
    let skipped = marketplace
        .native
        .iter()
        .map(|entry| {
            format!(
                "skipped \"{}\": it is a harness's own catalog entry, which weft can't install; add the built marketplace to that harness instead",
                entry.name
            )
        })
        .collect();
    let mut installs = Vec::new();
    for entry in &marketplace.entries {
        let resolved = resolve_marketplace_entry(entry, &marketplace.root).map_err(|err| {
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
        skipped,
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
