//! `weft install`, `update` and `uninstall`: put a compiled plugin where each harness
//! loads it, the way that harness supports (`HarnessAdapter::install_method`), and
//! record it in the target's `weft.lock`.
//!
//! A harness with a plugin CLI gets the plugin as a one-plugin local marketplace
//! (`<weft dir>/marketplaces/<target>/<plugin>`, the `weft build` layout), which weft
//! then registers and installs through that CLI. Every other harness reads the files
//! weft places for it.

use std::collections::HashMap;

use crate::adapters::Registry;
use crate::core::api::{load_marketplace, load_resolved, resolve_marketplace_entry};
use crate::core::compile::{CompileResult, compile, synth_marketplace};
use crate::core::deps::{DependencyRecord, resolve_dependencies};
use crate::core::diagnostics::{Diagnostic, Error, Result, Severity};
use crate::core::fsx;
use crate::core::loader::FetchedPlugin;
use crate::core::lockfile::{
    ArtifactRecord, LockEntry, Lockfile, build_lock_entry, lock_dir_for_scope, merge_lock, now_iso,
    read_lock, write_lock,
};
use crate::core::marketplace::{Status, command_line, run_cli};
use crate::core::place::sha256;
use crate::core::resolve::git_info;
use crate::core::secrets::{SecretsResult, resolve_config};
use crate::kit::{InstallMethod, PluginCli, Scope};
use crate::path;

/// `ArtifactRecord::placement` for files a harness reads where weft put them.
pub const PLACED: &str = "copy";
/// `ArtifactRecord::placement` for files in a local marketplace weft registered with
/// the harness's CLI.
pub const MARKETPLACE: &str = "marketplace";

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

/// One command weft ran through a harness's CLI.
pub struct HarnessStep {
    pub target: String,
    pub command: String,
    pub status: Status,
    /// Error output, when it failed.
    pub message: Option<String>,
}

/// A target weft left out, and why.
pub struct Skipped {
    pub target: String,
    pub reason: String,
}

/// What an install, update or uninstall did beyond the files: the harness commands
/// it ran and the targets it left out.
#[derive(Default)]
pub struct HarnessReport {
    pub steps: Vec<HarnessStep>,
    pub skipped: Vec<Skipped>,
}

impl HarnessReport {
    pub fn failed(&self) -> bool {
        self.steps.iter().any(|s| s.status == Status::Failed)
    }

    fn extend(&mut self, other: HarnessReport) {
        self.steps.extend(other.steps);
        self.skipped.extend(other.skipped);
    }
}

/// One plugin's install: its compiled result, lock entry and config summary.
pub struct PluginInstall<'r> {
    pub result: CompileResult<'r>,
    pub entry: LockEntry,
    pub secrets: SecretsResult,
}

pub struct InstallResult<'r> {
    pub install: PluginInstall<'r>,
    pub harness: HarnessReport,
    pub lockfile: Lockfile,
    pub lock_path: String,
}

/// A file to write for one target, with its lockfile record.
struct PlannedFile {
    record: ArtifactRecord,
    contents: Vec<u8>,
    executable: bool,
}

/// A target registered through its CLI: the marketplace weft writes for it.
struct Registration {
    cli: PluginCli,
    dir: String,
    marketplace: String,
}

struct TargetPlan {
    target: String,
    files: Vec<PlannedFile>,
    registration: Option<Registration>,
}

/// The name of the one-plugin marketplace weft registers for `plugin`, prefixed so it
/// can't take the name of a marketplace the user added themselves.
pub fn marketplace_name(plugin: &str) -> String {
    format!("weft-{plugin}")
}

/// Where weft keeps a target's marketplace for `plugin`: under `~/.weft` for the user,
/// the project's `.weft` otherwise.
fn marketplace_dir(scope: Scope, cwd: &str, target: &str, plugin: &str) -> String {
    let weft_dir = match scope {
        Scope::User => lock_dir_for_scope(scope, cwd),
        Scope::Project => path::join2(cwd, ".weft"),
    };
    path::join(&[weft_dir.as_str(), "marketplaces", target, plugin])
}

/// A plugin's bare name from its lockfile id (`namespace/name`).
fn plugin_name(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}

/// Lay out each target's files where its install method puts them. Executable
/// (passthrough) artifacts are recorded disabled (spec §11).
fn plan(result: &CompileResult, scope: Scope, cwd: &str) -> (Vec<TargetPlan>, Vec<Skipped>) {
    let name = &result.fb.plugin.name;
    let mut plans = Vec::new();
    let mut skipped = Vec::new();
    for t in &result.targets {
        let record =
            |path: String, component: &str, contents: &[u8], placement: &str| ArtifactRecord {
                plugin: result.id.clone(),
                component: component.to_string(),
                target: t.target.to_string(),
                scope: scope.as_str().to_string(),
                path,
                hash: sha256(contents),
                placement: placement.to_string(),
                enabled: true,
            };
        let (plugin_dir, placement, registration) = match t.adapter.install_method(scope, cwd) {
            InstallMethod::Unsupported(reason) => {
                skipped.push(Skipped {
                    target: t.target.to_string(),
                    reason: reason.to_string(),
                });
                continue;
            }
            InstallMethod::Place { plugins } if t.adapter.flat() => (plugins, PLACED, None),
            InstallMethod::Place { plugins } => (path::join2(&plugins, name), PLACED, None),
            InstallMethod::Cli(cli) => {
                let dir = marketplace_dir(scope, cwd, t.target, name);
                let registration = Registration {
                    cli,
                    marketplace: marketplace_name(name),
                    dir: dir.clone(),
                };
                (
                    path::join(&[dir.as_str(), "plugins", name]),
                    MARKETPLACE,
                    Some(registration),
                )
            }
        };
        let mut files: Vec<PlannedFile> = t
            .artifacts
            .iter()
            .map(|tagged| {
                let a = &tagged.artifact;
                let mut record = record(
                    path::join2(&plugin_dir, &a.rel_path),
                    &tagged.component_id,
                    &a.contents,
                    placement,
                );
                record.enabled = !a.passthrough;
                PlannedFile {
                    record,
                    contents: a.contents.clone(),
                    executable: a.executable,
                }
            })
            .collect();
        if let Some(reg) = &registration {
            let mut catalog = synth_marketplace(&result.fb.plugin);
            catalog.name = reg.marketplace.clone();
            for a in t.adapter.emit_catalog(&catalog) {
                files.push(PlannedFile {
                    record: record(
                        path::join2(&reg.dir, &a.rel_path),
                        "marketplace",
                        &a.contents,
                        MARKETPLACE,
                    ),
                    contents: a.contents,
                    executable: a.executable,
                });
            }
        }
        plans.push(TargetPlan {
            target: t.target.to_string(),
            files,
            registration,
        });
    }
    (plans, skipped)
}

/// Run `bin args` for a target (in `cwd`, which a project-scope command acts on).
fn run_step(target: &str, cli: &PluginCli, args: Vec<String>, cwd: &str) -> HarnessStep {
    let (status, message) = run_cli(cli.bin, &args, Some(cwd));
    HarnessStep {
        target: target.to_string(),
        command: command_line(cli.bin, &args),
        status,
        message,
    }
}

fn with_scope(cli: &PluginCli, mut args: Vec<String>, scope: Scope) -> Vec<String> {
    args.extend((cli.scope_args)(scope));
    args
}

/// Register a target's marketplace and install the plugin from it. Both commands are
/// harmless to repeat, and repeating the install refreshes a harness that keeps its
/// own copy of the plugin. Stops at the first command that doesn't succeed.
fn register(
    target: &str,
    plugin: &str,
    reg: &Registration,
    scope: Scope,
    cwd: &str,
) -> Vec<HarnessStep> {
    let cli = &reg.cli;
    let add = with_scope(cli, (cli.add_marketplace)(&reg.dir), scope);
    let install = with_scope(cli, (cli.install)(plugin, &reg.marketplace), scope);
    let added = run_step(target, cli, add, cwd);
    let next = match added.status {
        Status::Ok => run_step(target, cli, install, cwd),
        // Still say what the install would run, so the user can finish by hand.
        Status::NotInstalled => HarnessStep {
            target: target.to_string(),
            command: command_line(cli.bin, &install),
            status: Status::NotInstalled,
            message: None,
        },
        _ => return vec![added],
    };
    vec![added, next]
}

/// Undo `register`: uninstall the plugin, then remove its marketplace. Runs both, so a
/// half-registered plugin still comes out.
fn unregister(
    target: &str,
    plugin: &str,
    cli: &PluginCli,
    scope: Scope,
    cwd: &str,
) -> Vec<HarnessStep> {
    let marketplace = marketplace_name(plugin);
    let uninstall = with_scope(cli, (cli.uninstall)(plugin, &marketplace), scope);
    let remove = with_scope(cli, (cli.remove_marketplace)(&marketplace), scope);
    vec![
        run_step(target, cli, uninstall, cwd),
        run_step(target, cli, remove, cwd),
    ]
}

fn write_file(f: &PlannedFile) -> Result<()> {
    fsx::write_mode(&f.record.path, &f.contents, f.executable).map_err(io)
}

/// Keep a project's marketplaces out of git: they hold absolute paths and copies of
/// the plugin, which every user installs for themselves.
fn ignore_project_marketplaces(scope: Scope, cwd: &str) -> Result<()> {
    if scope != Scope::Project {
        return Ok(());
    }
    let ignore = path::join(&[cwd, ".weft", "marketplaces", ".gitignore"]);
    if fsx::exists(&ignore) {
        return Ok(());
    }
    fsx::write(&ignore, b"*\n").map_err(io)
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

fn compile_checked<'r>(
    fb: FetchedPlugin,
    registry: &'r Registry,
    opts: &InstallOptions,
) -> Result<CompileResult<'r>> {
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
    Ok(result)
}

/// Compile a resolved plugin and install it for each target (the lockfile is written
/// by the caller, once).
fn install_resolved<'r>(
    fb: FetchedPlugin,
    dependencies: &[DependencyRecord],
    registry: &'r Registry,
    opts: &InstallOptions,
    reference: &str,
    sha: &str,
) -> Result<(PluginInstall<'r>, HarnessReport)> {
    let result = compile_checked(fb, registry, opts)?;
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
    let (plans, skipped) = plan(&result, opts.scope, opts.cwd);
    let mut report = HarnessReport {
        steps: Vec::new(),
        skipped,
    };
    let mut records = Vec::new();
    for p in plans {
        for f in &p.files {
            write_file(f)?;
        }
        if let Some(reg) = &p.registration {
            ignore_project_marketplaces(opts.scope, opts.cwd)?;
            let name = &result.fb.plugin.name;
            report
                .steps
                .extend(register(&p.target, name, reg, opts.scope, opts.cwd));
        }
        records.extend(p.files.into_iter().map(|f| f.record));
    }
    let secrets = resolve_config(&result.fb.plugin, opts.cwd).map_err(io)?;
    let entry = build_lock_entry(&result, records, reference, sha, dependencies);
    Ok((
        PluginInstall {
            result,
            entry,
            secrets,
        },
        report,
    ))
}

fn commit_lock(scope: Scope, cwd: &str, entries: Vec<LockEntry>) -> Result<(Lockfile, String)> {
    let dir = lock_dir_for_scope(scope, cwd);
    std::fs::create_dir_all(&dir).map_err(io)?;
    let lockfile = merge_lock(read_lock(&dir), entries, &now_iso());
    let lock_path = write_lock(&dir, &lockfile).map_err(io)?;
    Ok((lockfile, lock_path))
}

/// Compile a plugin, install it for each target, resolve its config, and record it in
/// the target's `weft.lock`.
pub fn install<'r>(
    plugin_dir: &str,
    registry: &'r Registry,
    opts: &InstallOptions,
) -> Result<InstallResult<'r>> {
    let (fb, dependencies) = load_resolved(plugin_dir)?;
    let (reference, sha) = git_info(plugin_dir);
    let (install, harness) = install_resolved(fb, &dependencies, registry, opts, &reference, &sha)?;
    let (lockfile, lock_path) = commit_lock(opts.scope, opts.cwd, vec![install.entry.clone()])?;
    Ok(InstallResult {
        install,
        harness,
        lockfile,
        lock_path,
    })
}

pub struct InstallMarketplaceResult<'r> {
    pub name: String,
    /// Entries left out, and why.
    pub skipped: Vec<String>,
    pub installs: Vec<PluginInstall<'r>>,
    pub harness: HarnessReport,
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
    let mut harness = HarnessReport::default();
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
        let (install, report) = install_resolved(
            merged,
            &deps,
            registry,
            &entry_opts,
            &resolved.reference,
            &resolved.sha,
        )?;
        installs.push(install);
        harness.extend(report);
    }
    let entries = installs.iter().map(|i| i.entry.clone()).collect();
    let (_, lock_path) = commit_lock(opts.scope, opts.cwd, entries)?;
    Ok(InstallMarketplaceResult {
        skipped,
        name: marketplace.name,
        installs,
        harness,
        lock_path,
    })
}

pub struct UninstallResult {
    pub removed: Vec<String>,
    /// Plugin ids removed from the lock.
    pub plugins: Vec<String>,
    pub harness: HarnessReport,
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

/// The plugin CLI a lockfile record was registered through, if any.
fn registered_cli(
    registry: &Registry,
    record: &ArtifactRecord,
    cwd: &str,
) -> Option<(PluginCli, Scope)> {
    if record.placement != MARKETPLACE {
        return None;
    }
    let scope = if record.scope == Scope::User.as_str() {
        Scope::User
    } else {
        Scope::Project
    };
    match registry.get(&record.target)?.install_method(scope, cwd) {
        InstallMethod::Cli(cli) => Some((cli, scope)),
        _ => None,
    }
}

/// Remove what `install` put into a target, from what its `weft.lock` records: one
/// plugin (by id or bare name), or all of them. A plugin installed through a harness's
/// CLI is uninstalled and its marketplace removed there first.
pub fn uninstall(registry: &Registry, dir: &str, plugin: Option<&str>) -> Result<UninstallResult> {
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
        .filter(|p| plugin.is_none_or(|m| p.id == m || plugin_name(&p.id) == m))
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
    let mut harness = HarnessReport::default();
    let mut unregistered: Vec<(String, String)> = Vec::new();
    for a in lock.artifacts.iter().filter(|a| ids.contains(&a.plugin)) {
        let key = (a.plugin.clone(), a.target.clone());
        if unregistered.contains(&key) {
            continue;
        }
        if let Some((cli, scope)) = registered_cli(registry, a, dir) {
            harness.steps.extend(unregister(
                &a.target,
                plugin_name(&a.plugin),
                &cli,
                scope,
                dir,
            ));
            unregistered.push(key);
        }
    }
    let mut removed = Vec::new();
    for a in lock.artifacts.iter().filter(|a| ids.contains(&a.plugin)) {
        if fsx::exists(&a.path) {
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
        harness,
    })
}

pub struct UpdateResult {
    pub id: String,
    /// Artifacts whose content hash changed (or are new) since the lockfile.
    pub changed: Vec<String>,
    /// Artifacts the previous install placed that this one no longer has.
    pub removed: Vec<String>,
    pub harness: HarnessReport,
}

/// Recompile a plugin and rewrite only the artifacts whose content hash changed since
/// the target's `weft.lock` (spec §5, §9.3), removing ones it no longer produces. A
/// target installed through its CLI whose files changed is reinstalled there.
pub fn update(
    plugin_dir: &str,
    registry: &Registry,
    opts: &InstallOptions,
) -> Result<UpdateResult> {
    let lock_dir = lock_dir_for_scope(opts.scope, opts.cwd);
    let prev = read_lock(&lock_dir);
    let (fb, dependencies) = load_resolved(plugin_dir)?;
    let result = compile_checked(fb, registry, opts)?;
    let prev_artifacts: Vec<&ArtifactRecord> = prev
        .as_ref()
        .map(|l| {
            l.artifacts
                .iter()
                .filter(|a| a.plugin == result.id)
                .collect()
        })
        .unwrap_or_default();
    let prev_hash: HashMap<&str, &str> = prev_artifacts
        .iter()
        .map(|a| (a.path.as_str(), a.hash.as_str()))
        .collect();
    let (plans, skipped) = plan(&result, opts.scope, opts.cwd);
    let mut harness = HarnessReport {
        steps: Vec::new(),
        skipped,
    };
    let mut changed = Vec::new();
    let mut removed = Vec::new();
    let mut records = Vec::new();
    for p in plans {
        let mut target_changed = false;
        for f in &p.files {
            if prev_hash.get(f.record.path.as_str()) == Some(&f.record.hash.as_str()) {
                continue;
            }
            write_file(f)?;
            changed.push(f.record.path.clone());
            target_changed = true;
        }
        for a in prev_artifacts.iter().filter(|a| a.target == p.target) {
            if !p.files.iter().any(|f| f.record.path == a.path) && fsx::exists(&a.path) {
                let _ = std::fs::remove_file(&a.path);
                removed.push(a.path.clone());
                target_changed = true;
            }
        }
        if let Some(reg) = &p.registration
            && target_changed
        {
            ignore_project_marketplaces(opts.scope, opts.cwd)?;
            let name = &result.fb.plugin.name;
            harness
                .steps
                .extend(register(&p.target, name, reg, opts.scope, opts.cwd));
        }
        records.extend(p.files.into_iter().map(|f| f.record));
    }
    prune_empty_dirs(&removed);
    let (reference, sha) = git_info(plugin_dir);
    let entry = build_lock_entry(&result, records, &reference, &sha, &dependencies);
    std::fs::create_dir_all(&lock_dir).map_err(io)?;
    let lockfile = merge_lock(prev, vec![entry], &now_iso());
    write_lock(&lock_dir, &lockfile).map_err(io)?;
    Ok(UpdateResult {
        id: result.id,
        changed,
        removed,
        harness,
    })
}
