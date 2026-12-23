//! The operations behind the CLI commands.

use std::collections::HashMap;

use serde_json::Value;

use crate::adapters::Registry;
use crate::core::compile::{
    CompileResult, compile, compile_checked, issues_to_error, load_or_fail,
};
use crate::core::deps::{DependencyRecord, resolve_dependencies};
use crate::core::diagnostics::{Diagnostic, Error, Result};
use crate::core::harness::{HarnessCheck, check_harness};
use crate::core::loader::{FetchedPlugin, load_marketplace_dir};
use crate::core::place::{
    DriftReport, PlannedWrite, find_conflicts, plan_build, plan_catalog, plan_plugin_artifacts,
};
use crate::core::resolve::{ResolvedPlugin, Source, parse_source, resolve_entry};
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

fn conflict_error(conflicts: Vec<String>) -> Error {
    Error::compile(
        "bare build target conflict",
        conflicts
            .into_iter()
            .map(|rel| {
                let message = format!(
                    "more than one target or plugin writes different content to \"{rel}\"; build the conflicting targets to separate --out directories instead"
                );
                Diagnostic::error(rel, message)
            })
            .collect(),
    )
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
    let mut result = compile_checked(
        fb,
        registry,
        opts.targets.as_deref(),
        None,
        &known_versions(&harness_checks),
    )?;
    let planned = plan_build(&mut result, opts.out_dir, opts.bare);
    // The whole plan is in hand, so a conflicting build can fail before it writes.
    let conflicts = find_conflicts(&planned);
    if !conflicts.is_empty() {
        return Err(conflict_error(conflicts));
    }
    let mut output = StreamedOutput::new(opts.check);
    output.add(planned)?;
    let (written, drift) = output.finish()?;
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
                .map(|(i, message)| Diagnostic::error(format!("plugins[{i}]"), message))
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
fn resolve_marketplace_entry(entry: &MarketplaceEntry, root: &str) -> Result<ResolvedPlugin> {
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
    resolve_entry(&entry.plugin, root, native)
}

/// Fetch a marketplace entry's plugin ready to compile: at the entry's version, if it
/// names one (so the catalog and plugin.json agree), with its dependencies merged in.
pub(crate) fn load_marketplace_entry(
    entry: &MarketplaceEntry,
    root: &str,
) -> Result<(ResolvedPlugin, Vec<DependencyRecord>)> {
    let mut resolved = resolve_marketplace_entry(entry, root).map_err(|err| {
        Error::compile(
            format!("marketplace entry \"{}\" failed", entry.plugin),
            vec![Diagnostic::error("plugins", err.to_string())],
        )
    })?;
    if let Some(v) = &entry.version {
        resolved.fb.plugin.version = v.clone();
    }
    let (fb, dependencies) = resolve_dependencies(resolved.fb)?;
    Ok((ResolvedPlugin { fb, ..resolved }, dependencies))
}

fn compile_marketplace_entry<'r>(
    entry: &MarketplaceEntry,
    root: &str,
    registry: &'r Registry,
    targets: Option<&[String]>,
    versions: &HashMap<String, String>,
) -> Result<CompileResult<'r>> {
    let (resolved, _) = load_marketplace_entry(entry, root)?;
    let result = compile(resolved.fb, registry, targets, None, versions)?;
    result
        .diagnostics
        .fail_on_errors(format!("plugin \"{}\" failed", result.id))?;
    Ok(result)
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

    let mut output = StreamedOutput::new(opts.check);
    let mut warnings = Vec::new();
    let mut plugins = Vec::new();
    let mut names: HashMap<String, String> = HashMap::new();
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
                Ok(result) => result,
                // Someone else's plugin that can't be fetched or compiled is left out,
                // so one broken upstream doesn't stop the catalog; a local one is an
                // error.
                Err(err) if !matches!(parse_source(&entry.plugin), Source::Local(_)) => {
                    warnings.push(format!("left out \"{}\": {}", entry.plugin, err.detailed()));
                    continue;
                }
                Err(err) => return Err(err),
            };
            let p = result.fb.plugin.clone();
            // Each plugin is placed at plugins/<name>, which a catalog lists once.
            if let Some(first) = names.insert(p.name.clone(), entry.plugin.clone()) {
                return Err(Error::msg(format!(
                    "two marketplace entries are named \"{}\": {first} and {}; a catalog lists each plugin once",
                    p.name, entry.plugin
                )));
            }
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

/// A build's files, each written once, as they are added, so only hashes are kept (a
/// marketplace adds one plugin at a time). A path two plugins (or targets) write with
/// different content fails the build; files already written by then stay, all of them
/// correct output. `--check` compares each file with what is on disk instead.
struct StreamedOutput {
    check: bool,
    /// Every planned path, with its hash.
    seen: HashMap<String, String>,
    conflicts: std::collections::BTreeSet<String>,
    written: Vec<Written>,
    missing: Vec<String>,
    stale: Vec<String>,
}

impl StreamedOutput {
    fn new(check: bool) -> Self {
        StreamedOutput {
            check,
            seen: HashMap::new(),
            conflicts: Default::default(),
            written: Vec::new(),
            missing: Vec::new(),
            stale: Vec::new(),
        }
    }

    fn add(&mut self, writes: Vec<PlannedWrite>) -> Result<()> {
        for w in writes {
            match self.seen.get(&w.abs) {
                Some(hash) if *hash != w.hash => {
                    self.conflicts.insert(w.rel_path.clone());
                    continue;
                }
                Some(_) => continue,
                None => {}
            }
            self.seen.insert(w.abs.clone(), w.hash.clone());
            self.written.push(Written {
                target: w.target.clone(),
            });
            if self.check {
                match std::fs::read(&w.abs) {
                    Err(_) if !crate::core::fsx::exists(&w.abs) => self.missing.push(w.rel_path),
                    Ok(bytes) if crate::core::place::sha256(&bytes) == w.hash => {}
                    _ => self.stale.push(w.rel_path),
                }
            } else if self.conflicts.is_empty() {
                crate::core::fsx::write_mode(&w.abs, &w.contents, w.executable)?;
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<(Vec<Written>, Option<DriftReport>)> {
        if !self.conflicts.is_empty() {
            return Err(conflict_error(self.conflicts.into_iter().collect()));
        }
        if !self.check {
            return Ok((self.written, None));
        }
        let checked = self.written.len();
        Ok((
            self.written,
            Some(DriftReport {
                missing: self.missing,
                stale: self.stale,
                checked,
            }),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::registry;
    use crate::core::fsx;

    #[test]
    fn a_build_whose_targets_conflict_writes_nothing() {
        let root = fsx::mkdtemp(&path::join2(&fsx::tmpdir(), "weft-build-test-")).unwrap();
        fsx::write(
            &path::join2(&root, "weft.yaml"),
            b"name: p\nversion: 1.0.0\nowner: { name: Me, namespace: com.me }\ncomponents:\n  - skill: skills/greet\n",
        )
        .unwrap();
        fsx::write(
            &path::join2(&root, "skills/greet/SKILL.md"),
            b"---\nname: greet\ndescription: Greet the user by name.\n---\nSay hello.\n",
        )
        .unwrap();
        let out = path::join2(&root, "out");
        let registry = registry();

        // Both write their own weft-marketplace.json.
        let result = build(
            &root,
            &registry,
            &BuildOptions {
                out_dir: &out,
                targets: Some(vec!["opencode".into(), "antigravity".into()]),
                bare: true,
                check: false,
                harness: HarnessOptions::default(),
            },
        );

        let message = result.err().map(|e| e.to_string());
        let wrote = fsx::exists(&out);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            (message.as_deref(), wrote),
            (Some("bare build target conflict"), false)
        );
    }
}
