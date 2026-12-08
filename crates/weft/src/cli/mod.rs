//! The `weft` command line.

mod log;
mod report;
mod scaffold;

use std::collections::HashMap;

use clap::{Args, Parser, Subcommand};
use serde_json::{Map, Value, json};

use crate::adapters;
use crate::core::api::{self, BuildOptions, HarnessOptions, Written};
use crate::core::compile::CompileResult;
use crate::core::compile::lint;
use crate::core::diagnostics::{Error, Result};
use crate::core::harness::HarnessCheck;
use crate::core::import::ImportKind;
use crate::core::loader::has_marketplace_manifest;
use crate::core::lockfile::{lock_dir_for_scope, read_lock};
use crate::core::place::DriftReport;
use crate::core::resolve::resolve_source_dir;
use crate::core::secrets::ValueSource;
use crate::core::version::WEFT_VERSION;
use crate::kit::Scope;
use crate::path;

#[derive(Parser)]
#[command(
    name = "weft",
    about = "Author once, compile to every coding-agent harness.",
    disable_version_flag = true
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
    #[command(flatten)]
    output: OutputFlags,
}

/// Read by the output funnel straight from the command line; declared so clap accepts
/// them anywhere.
#[derive(Args)]
struct OutputFlags {
    /// Machine-readable output
    #[arg(long, global = true, hide = true)]
    json: bool,
    /// Errors only
    #[arg(short, long, global = true, hide = true)]
    quiet: bool,
    /// Include debug lines
    #[arg(short, long, global = true, hide = true)]
    verbose: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Scaffold a new plugin (weft.yaml + a sample skill)
    Init {
        /// Target directory
        #[arg(default_value = ".")]
        dir: String,
        /// Plugin name (kebab-case)
        #[arg(long)]
        name: Option<String>,
        /// Reverse-DNS namespace, e.g. com.acme
        #[arg(long)]
        namespace: Option<String>,
    },
    /// Statically validate a plugin (the valid badge)
    Validate {
        /// Plugin directory
        #[arg(default_value = ".")]
        dir: String,
    },
    /// Compile a plugin (or a marketplace of plugins) to harness manifests
    Build(BuildArgs),
    /// Compile + place a plugin (or a whole marketplace) into harness scopes
    Install {
        /// Local dir, or a remote ref (github:/npm:/owner/repo, optional //subdir)
        #[arg(default_value = ".")]
        dir: String,
        /// user | project
        #[arg(long, default_value = "project")]
        scope: String,
        /// Comma-separated targets (default: all registered)
        #[arg(long)]
        target: Option<String>,
        /// Comma-separated component names to install piecemeal (e.g. one skill)
        #[arg(long)]
        only: Option<String>,
        /// Install to requested targets even if the harness is not detected
        #[arg(long)]
        all: bool,
        /// Managed mode: only allow these namespaces (comma-separated allowlist)
        #[arg(long)]
        managed: Option<String>,
        /// Project root for project-scope placement (default: cwd)
        #[arg(long)]
        cwd: Option<String>,
    },
    /// Remove what install placed into this project (read from its weft.lock)
    Uninstall {
        /// Install target holding weft.lock (default: derived from --scope)
        #[arg(default_value = ".")]
        dir: String,
        /// user | project
        #[arg(long, default_value = "project")]
        scope: String,
        /// Remove only this plugin (id or bare name); default removes all
        #[arg(long)]
        plugin: Option<String>,
    },
    /// Write a plugin into every harness's own config (skills, agents, instructions, MCP servers, hooks), for the user or a project, removing what an earlier apply placed that it no longer declares
    Apply(ApplyArgs),
    /// Remove everything `weft apply` placed for a plugin (by id, e.g. com.me/dots)
    Unapply {
        /// Plugin id; omit to list applied ids
        id: Option<String>,
        /// Show what would change; write nothing
        #[arg(long)]
        dry_run: bool,
        /// user | project | local
        #[arg(long, default_value = "user")]
        scope: String,
        /// Directory applied into (default: $HOME for user, the current directory for project and local)
        #[arg(long)]
        into: Option<String>,
    },
    /// Re-resolve refs, recompile, and re-place only artifacts whose hash changed
    Update {
        /// Plugin directory
        #[arg(default_value = ".")]
        dir: String,
        /// user | project
        #[arg(long, default_value = "project")]
        scope: String,
        /// Comma-separated targets (default: all registered)
        #[arg(long)]
        target: Option<String>,
        /// Project root for project-scope placement (default: cwd)
        #[arg(long)]
        cwd: Option<String>,
    },
    /// Reverse-compile an existing native plugin/marketplace into a Weft plugin
    Import {
        /// Dir with an existing native plugin or marketplace
        #[arg(default_value = ".")]
        dir: String,
        /// Source harness format
        #[arg(long, default_value = "claude")]
        from: String,
        /// Output directory
        #[arg(long, default_value = "imported")]
        out: String,
        /// Reverse-DNS namespace to assign (default com.imported)
        #[arg(long)]
        namespace: Option<String>,
    },
    /// Drive each harness's native marketplace CLI (register/install everywhere)
    #[command(subcommand)]
    Marketplace(MarketplaceCommand),
    /// Run a component's evals against the real harnesses (reports UNTESTED honestly)
    Eval {
        /// Plugin directory
        #[arg(default_value = ".")]
        dir: String,
        /// Only eval this component leaf name
        #[arg(long)]
        component: Option<String>,
        /// Restrict to these harnesses (comma-separated)
        #[arg(long)]
        harness: Option<String>,
        /// Vibes A/B: run each case against this git ref (or dir) and the working tree, side by side
        #[arg(long)]
        compare: Option<String>,
    },
    /// Run the deterministic publish gate (static valid + trace/output evals)
    Publish {
        /// Plugin directory
        #[arg(default_value = ".")]
        dir: String,
        /// Snapshot eval scores into evals/.baselines/ for the next release
        #[arg(long)]
        snapshot: bool,
    },
    /// Sign weft.lock's artifact set (ed25519) -> weft.sig + weft.pub (the signed badge)
    Sign {
        /// Plugin dir with weft.lock
        #[arg(default_value = ".")]
        dir: String,
    },
    /// Verify weft.sig against weft.lock and the on-disk artifacts
    Verify {
        /// Plugin dir with weft.lock
        #[arg(default_value = ".")]
        dir: String,
    },
    /// Build a metadata index from plugin dirs (optionally federating the MCP Registry)
    Index {
        /// Plugin directories
        #[arg(default_value = ".")]
        dirs: Vec<String>,
        /// Output index file
        #[arg(long, default_value = "index.json")]
        out: String,
        /// Ingest the MCP Registry (GET /v0.1/servers)
        #[arg(long)]
        federate: bool,
    },
    /// Print the full CLI reference (a CLI map), generated from the command tree
    Docs {
        /// Write the Markdown reference to this file instead of stdout
        #[arg(long)]
        out: Option<String>,
    },
}

#[derive(Subcommand)]
enum MarketplaceCommand {
    /// Register a marketplace with every installed harness
    Add {
        /// owner/repo, a URL, or a local path to the marketplace
        source: String,
        /// Comma-separated targets (default: all registered)
        #[arg(long)]
        target: Option<String>,
    },
    /// Remove a registered marketplace from every harness
    Remove {
        /// The marketplace name to remove
        name: String,
        /// Comma-separated targets (default: all registered)
        #[arg(long)]
        target: Option<String>,
    },
    /// Install a plugin from a registered marketplace on every harness
    Install {
        /// Plugin name, or plugin@marketplace
        plugin: String,
        /// Marketplace name (if not in plugin@mkt)
        #[arg(short, long)]
        marketplace: Option<String>,
        /// Comma-separated targets (default: all registered)
        #[arg(long)]
        target: Option<String>,
    },
}

#[derive(Args)]
struct ApplyArgs {
    /// Plugin directory
    #[arg(default_value = ".")]
    dir: String,
    /// user (under $HOME) | project (a repo's committed .claude/, .mcp.json, AGENTS.md, ...) | local (your own, uncommitted config for a repo: .claude/settings.local.json, Claude's local MCP servers, git-ignored files)
    #[arg(long, default_value = "user")]
    scope: String,
    /// Directory to apply into (default: $HOME for user, the current directory for project and local)
    #[arg(long)]
    into: Option<String>,
    /// Comma-separated components to apply (e.g. linear,postgres). Remembered, so a later apply keeps the selection
    #[arg(long)]
    only: Option<String>,
    /// Comma-separated harnesses (default: all)
    #[arg(long)]
    target: Option<String>,
    /// Show what would change; write nothing
    #[arg(long)]
    dry_run: bool,
    /// Write nothing; exit 1 if applying would change anything (CI: generated config is stale or hand-edited)
    #[arg(long)]
    check: bool,
    /// Declare installed harness version(s), e.g. `codex@0.130` (comma-separated), instead of detecting them
    #[arg(long)]
    harness: Option<String>,
    /// Fail, writing nothing, if a harness is outside weft's verified range or too old for a component
    #[arg(long)]
    strict: bool,
}

#[derive(Args)]
struct BuildArgs {
    /// Local dir, or a remote ref (github:/npm:/owner/repo, optional //subdir)
    #[arg(default_value = ".")]
    dir: String,
    /// Output directory
    #[arg(long, default_value = ".weft-out")]
    out: String,
    /// Comma-separated targets (default: all registered)
    #[arg(long)]
    target: Option<String>,
    /// Write straight to --out without the <target>/ subdir, so a repo root becomes a native marketplace. Accepts multiple --target (unioned into one tree); errors if two targets write different content to the same path.
    #[arg(long)]
    bare: bool,
    /// Verify --out is already up to date with a fresh compile instead of writing (exit 1 on drift); the CI guard for a committed `--out . --bare` marketplace. Does not detect orphaned files.
    #[arg(long)]
    check: bool,
    /// Declare installed harness version(s) to check the emitted format against, e.g. `codex@0.130` (comma-separated). Skips auto-detection for those targets.
    #[arg(long)]
    harness: Option<String>,
    /// Detect the installed harness version per target and warn when the emitted format is outside the adapter's verified range (axis 4). Use --no-harness-check for hermetic builds.
    #[arg(long, overrides_with = "no_harness_check")]
    harness_check: bool,
    #[arg(long, hide = true)]
    no_harness_check: bool,
}

/// Run the CLI and exit.
pub fn main() {
    let args: Vec<String> = std::env::args().collect();
    // Scripts and the Homebrew formula test compare this output exactly.
    if args.len() == 2 && args[1] == "--version" {
        log::info(WEFT_VERSION);
        return;
    }
    let cli = Cli::parse();
    if let Err(err) = run(cli.command) {
        fail(err);
    }
    crate::core::fsx::remove_scratch();
}

fn run(command: Command) -> Result<()> {
    match command {
        Command::Init {
            dir,
            name,
            namespace,
        } => init(&dir, name.as_deref(), namespace.as_deref()),
        Command::Validate { dir } => validate(&dir),
        Command::Docs { out } => docs(out.as_deref()),
        Command::Build(args) => build(&args),
        Command::Install {
            dir,
            scope,
            target,
            only,
            all,
            managed,
            cwd,
        } => install(
            &dir,
            &scope,
            target.as_deref(),
            only.as_deref(),
            all,
            managed.as_deref(),
            cwd,
        ),
        Command::Uninstall { dir, scope, plugin } => uninstall(&dir, &scope, plugin.as_deref()),
        Command::Import {
            dir,
            from,
            out,
            namespace,
        } => import(&dir, &from, &out, namespace.as_deref()),
        Command::Marketplace(cmd) => marketplace(cmd),
        Command::Apply(args) => apply(&args),
        Command::Unapply {
            id,
            dry_run,
            scope,
            into,
        } => unapply(id.as_deref(), dry_run, &scope, into.as_deref()),
        Command::Sign { dir } => sign(&dir),
        Command::Verify { dir } => verify(&dir),
        Command::Update {
            dir,
            scope,
            target,
            cwd,
        } => update(&dir, &scope, target.as_deref(), cwd),
        Command::Eval {
            dir,
            component,
            harness,
            compare,
        } => eval(
            &dir,
            component.as_deref(),
            harness.as_deref(),
            compare.as_deref(),
        ),
        Command::Publish { dir, snapshot } => publish(&dir, snapshot),
        Command::Index {
            dirs,
            out,
            federate,
        } => index(&dirs, &out, federate),
    }
}

fn fail(err: Error) -> ! {
    match &err {
        Error::Compile {
            message,
            diagnostics,
        } => {
            log::error(&format!("\n{message}:"));
            report::print_diagnostics(diagnostics);
        }
        Error::Message(message) => log::error(&format!("\n{message}")),
    }
    exit(1);
}

fn init(dir: &str, name: Option<&str>, namespace: Option<&str>) -> Result<()> {
    let created = scaffold::scaffold(dir, name, namespace)?;
    log::info(&format!(
        "Scaffolded plugin \"{}\" in {}",
        created.name, created.dir
    ));
    for f in &created.files {
        log::info(&format!("  + {f}"));
    }
    log::info(&format!("\nNext: weft validate {dir} && weft build {dir}"));
    Ok(())
}

fn import(dir: &str, from: &str, out: &str, namespace: Option<&str>) -> Result<()> {
    let registry = adapters::registry();
    let Some(adapter) = registry.get(from) else {
        log::error(&format!("unknown source harness \"{from}\""));
        exit(1);
    };
    let namespace = namespace.filter(|n| !n.is_empty());
    let res = crate::core::import::import_native_plugin(dir, adapter, out, namespace)?;
    let is_plugin = res.kind == ImportKind::Plugin;
    let mut data = json!({
        "kind": res.kind.as_str(),
        "name": res.name,
        "manifest": res.manifest_path,
        "out": res.out_dir,
    });
    if is_plugin {
        data["files"] = json!(res.file_count);
    } else {
        let plugins: Vec<Value> = res
            .plugins
            .iter()
            .map(|p| json!({ "name": p.name, "out": p.out_dir, "files": p.file_count }))
            .collect();
        data["plugins"] = json!(plugins);
        data["remote"] = json!(res.remote);
        data["warnings"] = json!(res.warnings);
    }
    log::data(&data);
    for warning in &res.warnings {
        log::warn(&format!("! {warning}"));
    }
    log::info(&format!(
        "Imported {} \"{}\" -> {}",
        res.kind.as_str(),
        res.name,
        res.manifest_path
    ));
    if is_plugin {
        log::info(&format!("  {} component file(s)", res.file_count));
    }
    for p in &res.plugins {
        log::info(&format!(
            "  plugin \"{}\" -> {} ({} component file(s))",
            p.name, p.out_dir, p.file_count
        ));
    }
    for source in &res.remote {
        log::info(&format!(
            "  plugin {source} is remote: kept as a reference, not imported"
        ));
    }
    log::info(&format!("  next: weft build {}", res.out_dir));
    Ok(())
}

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

fn validate(dir: &str) -> Result<()> {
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

/// A comma-separated value as a trimmed list, or none when empty.
fn parse_list(value: Option<&str>) -> Option<Vec<String>> {
    let items: Vec<String> = value?
        .split(',')
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    (!items.is_empty()).then_some(items)
}

/// `codex@0.130,claude@2.1` as {codex: "0.130", claude: "2.1"}.
fn parse_harness_versions(spec: Option<&str>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for pair in spec.unwrap_or_default().split(',').map(str::trim) {
        if let Some(at) = pair.rfind('@').filter(|at| *at > 0) {
            out.insert(pair[..at].to_string(), pair[at + 1..].to_string());
        }
    }
    out
}

/// Warn for each harness whose version is outside the verified range.
fn report_harness(checks: &[HarnessCheck]) {
    for c in checks.iter().filter(|c| c.satisfied == Some(false)) {
        log::warn(&format!(
            "! {}: {} {} is outside the verified range \"{}\" ({}). The emitted format may be stale -- check for a weft update, or re-verify the adapter.",
            c.target,
            c.name,
            c.version.as_deref().unwrap_or("null"),
            c.range,
            c.source.as_str()
        ));
    }
}

/// Print a `--check` report, exiting 1 when `out` is stale (the CI guard).
fn report_drift(drift: &DriftReport, out: &str) {
    log::data(&json!({
        "check": true,
        "out": out,
        "clean": drift.clean,
        "missing": drift.missing,
        "stale": drift.stale,
        "checked": drift.checked,
    }));
    if drift.clean {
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

fn build(args: &BuildArgs) -> Result<()> {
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

fn install_scope(scope: &str) -> Scope {
    if scope == "user" {
        Scope::User
    } else {
        Scope::Project
    }
}

/// Whether the target's headless driver can run here (its CLI answers `--version`).
fn harness_available(target: &str) -> bool {
    crate::eval::driver_for(target).is_some_and(|d| d.available())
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

fn install(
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
        let (present, missing): (Vec<String>, Vec<String>) =
            requested.into_iter().partition(|t| harness_available(t));
        for t in &missing {
            log::info(&format!("  skipped {t}: harness not detected"));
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
    Ok(())
}

fn uninstall(dir: &str, scope: &str, plugin: Option<&str>) -> Result<()> {
    // An explicit dir wins; otherwise the lock lives with the scope's target.
    let dir = if dir == "." {
        lock_dir_for_scope(install_scope(scope), &path::cwd())
    } else {
        dir.to_string()
    };
    let res = api::uninstall(&dir, plugin)?;
    log::data(&json!({ "removed": res.removed, "plugins": res.plugins }));
    log::info(&format!(
        "Uninstalled {} plugin(s), {} artifact(s)",
        res.plugins.len(),
        res.removed.len()
    ));
    Ok(())
}

fn update(dir: &str, scope: &str, target: Option<&str>, cwd: Option<String>) -> Result<()> {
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
    log::data(&json!({ "id": res.id, "changed": res.changed }));
    log::info(&format!(
        "Updated {}: {} artifact(s) changed",
        res.id,
        res.changed.len()
    ));
    for p in &res.changed {
        log::info(&format!("  ~ {p}"));
    }
    Ok(())
}

fn marketplace(cmd: MarketplaceCommand) -> Result<()> {
    use crate::core::marketplace::{Action, Status, dispatch};
    let registry = adapters::registry();
    let targets_for = |target: Option<&str>| {
        parse_list(target)
            .unwrap_or_else(|| registry.targets().iter().map(|t| t.to_string()).collect())
    };
    let results = match &cmd {
        MarketplaceCommand::Add { source, target } => {
            log::info(&format!("Registering marketplace {source}:"));
            dispatch(
                &registry,
                &targets_for(target.as_deref()),
                &Action::Add(source),
            )
        }
        MarketplaceCommand::Remove { name, target } => {
            log::info(&format!("Removing marketplace {name}:"));
            dispatch(
                &registry,
                &targets_for(target.as_deref()),
                &Action::Remove(name),
            )
        }
        MarketplaceCommand::Install {
            plugin,
            marketplace,
            target,
        } => {
            let mut plugin = plugin.as_str();
            let mut marketplace = marketplace.clone();
            if let Some(at) = plugin.rfind('@').filter(|at| *at > 0) {
                if marketplace.is_none() {
                    marketplace = Some(plugin[at + 1..].to_string());
                }
                plugin = &plugin[..at];
            }
            let Some(marketplace) = marketplace.filter(|m| !m.is_empty()) else {
                log::error(
                    "specify the marketplace: `weft marketplace install <plugin>@<marketplace>` or --marketplace <name>",
                );
                exit(1);
            };
            log::info(&format!("Installing {plugin} from {marketplace}:"));
            dispatch(
                &registry,
                &targets_for(target.as_deref()),
                &Action::Install {
                    plugin,
                    marketplace: &marketplace,
                },
            )
        }
    };
    let as_json: Vec<Value> = results
        .iter()
        .map(|r| {
            let mut o = Map::new();
            o.insert("target".into(), r.target.clone().into());
            o.insert("name".into(), r.name.clone().into());
            o.insert("status".into(), r.status.as_str().into());
            if let Some(c) = &r.command {
                o.insert("command".into(), c.clone().into());
            }
            if let Some(m) = &r.message {
                o.insert("message".into(), m.clone().into());
            }
            Value::Object(o)
        })
        .collect();
    log::data(&json!({ "results": as_json }));
    if results.is_empty() {
        log::warn("No registered harness exposes a marketplace.");
        return Ok(());
    }
    let mut failed = 0;
    for r in &results {
        let command = r.command.as_deref().unwrap_or_default();
        let message = r.message.as_deref().unwrap_or_default();
        match r.status {
            Status::Ok => log::info(&format!("  ok   {}: {command}", r.name)),
            Status::Manual => log::info(&format!("  app  {}: {message}", r.name)),
            Status::NotInstalled => log::info(&format!("  skip {}: not installed", r.name)),
            Status::Failed => {
                failed += 1;
                let message = if message.is_empty() {
                    "command failed"
                } else {
                    message
                };
                log::error(&format!("  FAIL {}: {message}", r.name));
            }
        }
    }
    if failed > 0 {
        exit(1);
    }
    Ok(())
}

fn sign(dir: &str) -> Result<()> {
    use crate::core::sign::{
        generate_key, private_key_pem, public_key_pem, read_private_key, sign_lock,
    };
    let Some(lock) = read_lock(dir) else {
        log::error("no weft.lock found (run `weft install` first)");
        exit(1);
    };
    let io = |e: std::io::Error| Error::msg(e.to_string());
    let weft_dir = path::join2(dir, ".weft");
    std::fs::create_dir_all(&weft_dir).map_err(io)?;
    std::fs::write(path::join2(&weft_dir, ".gitignore"), "*\n").map_err(io)?;
    let key_path = path::join2(&weft_dir, "signing.key");
    let key = if crate::core::fsx::exists(&key_path) {
        read_private_key(&std::fs::read_to_string(&key_path).map_err(io)?)?
    } else {
        let key = generate_key()?;
        std::fs::write(&key_path, private_key_pem(&key)?).map_err(io)?;
        std::fs::write(path::join2(dir, "weft.pub"), public_key_pem(&key)?).map_err(io)?;
        key
    };
    std::fs::write(
        path::join2(dir, "weft.sig"),
        format!("{}\n", sign_lock(&lock, &key)),
    )
    .map_err(io)?;
    log::info(&format!(
        "Signed {} artifacts -> weft.sig (key kept in .weft/, public key in weft.pub)",
        lock.artifacts.len()
    ));
    Ok(())
}

fn verify(dir: &str) -> Result<()> {
    use crate::core::sign::{read_public_key, verify_artifacts};
    let Some(lock) = read_lock(dir) else {
        log::error("no weft.lock found");
        exit(1);
    };
    let read = |name: &str| {
        let p = path::join2(dir, name);
        std::fs::read_to_string(&p).map_err(|e| Error::msg(format!("{e}, open '{p}'")))
    };
    let sig = read("weft.sig")?.trim().to_string();
    let key = read_public_key(&read("weft.pub")?)?;
    let res = verify_artifacts(&lock, &key, &sig);
    log::data(&json!({ "signatureValid": res.signature_valid, "tampered": res.tampered }));
    log::info(&format!(
        "signature: {}",
        if res.signature_valid {
            "valid"
        } else {
            "INVALID"
        }
    ));
    log::info(&format!("tampered artifacts: {}", res.tampered.len()));
    for p in &res.tampered {
        log::info(&format!("  ! {p}"));
    }
    if !res.signature_valid || !res.tampered.is_empty() {
        exit(1);
    }
    log::info("signed badge verified.");
    Ok(())
}

fn parse_apply_scope(arg: &str) -> Result<crate::kit::config::ApplyScope> {
    use crate::kit::config::ApplyScope;
    match arg {
        "user" => Ok(ApplyScope::User),
        "project" => Ok(ApplyScope::Project),
        "local" => Ok(ApplyScope::Local),
        other => Err(Error::msg(format!(
            "--scope must be \"user\", \"project\" or \"local\", not \"{other}\""
        ))),
    }
}

fn default_base(scope: crate::kit::config::ApplyScope) -> String {
    if scope == crate::kit::config::ApplyScope::User {
        crate::core::home()
    } else {
        path::cwd()
    }
}

/// The machine being applied to. `WEFT_PLATFORM` pins it (the golden corpus does);
/// on WSL the Windows profile lets Windows apps (Claude Desktop) be configured.
fn detect_platform() -> crate::kit::config::Platform {
    use crate::kit::config::{Os, Platform};
    let plain = |os| Platform {
        os,
        windows_home: None,
    };
    match std::env::var("WEFT_PLATFORM").as_deref() {
        Ok("darwin") => return plain(Os::Darwin),
        Ok("linux") => return plain(Os::Linux),
        Ok("win32") => return plain(Os::Win32),
        Ok("other") => return plain(Os::Other),
        _ => {}
    }
    if cfg!(target_os = "macos") {
        return plain(Os::Darwin);
    }
    if !cfg!(target_os = "linux") {
        return plain(Os::Other);
    }
    let wsl = std::fs::read_to_string("/proc/version")
        .is_ok_and(|v| v.to_lowercase().contains("microsoft"));
    if !wsl {
        return plain(Os::Linux);
    }
    let run = |cmd: &str, args: &[&str]| {
        std::process::Command::new(cmd)
            .args(args)
            .stderr(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    let windows_home =
        run("cmd.exe", &["/C", "echo %USERPROFILE%"]).and_then(|p| run("wslpath", &[&p]));
    Platform {
        os: Os::Linux,
        windows_home,
    }
}

/// `  op  path [key]`, with paths relative to the base (`~/x` at the user scope).
fn print_apply_actions(
    actions: &[crate::core::apply::ApplyAction],
    base: &str,
    scope: crate::kit::config::ApplyScope,
) {
    let prefix = if scope == crate::kit::config::ApplyScope::User {
        "~/"
    } else {
        ""
    };
    for a in actions {
        let short = match a.path.strip_prefix(&format!("{base}/")) {
            Some(rest) => format!("{prefix}{rest}"),
            None => a.path.clone(),
        };
        let key = a
            .key
            .as_ref()
            .map_or(String::new(), |k| format!(" {}", k.join(".")));
        let note = a.note.map_or(String::new(), |n| format!("  ({n})"));
        let line = format!("  {:<6} {short}{key}{note}", a.op);
        if a.op == "keep" {
            log::warn(&line);
        } else {
            log::info(&line);
        }
    }
}

fn harness_check_json(h: &HarnessCheck) -> Value {
    json!({
        "target": h.target,
        "name": h.name,
        "range": h.range,
        "version": h.version,
        "source": h.source.as_str(),
        "satisfied": h.satisfied,
    })
}

fn apply(args: &ApplyArgs) -> Result<()> {
    use crate::core::apply::{ApplyOptions, apply};
    let scope = parse_apply_scope(&args.scope)?;
    let base = path::resolve1(&args.into.clone().unwrap_or_else(|| default_base(scope)));
    let check = args.check;
    let dry_run = check || args.dry_run;
    let adapters = adapters::config_adapters();
    let adapter_refs: Vec<&dyn crate::kit::config::ConfigAdapter> =
        adapters.iter().map(|a| a.as_ref()).collect();
    let home = crate::core::home();
    let res = apply(&ApplyOptions {
        plugin_dir: &path::resolve1(&args.dir),
        adapters: &adapter_refs,
        targets: if args.target.is_some() {
            Some(parse_list(args.target.as_deref()).unwrap_or_default())
        } else {
            None
        },
        scope,
        base: &base,
        home: &home,
        only: if args.only.is_some() {
            Some(parse_list(args.only.as_deref()).unwrap_or_default())
        } else {
            None
        },
        dry_run,
        platform: detect_platform(),
        harness_versions: parse_harness_versions(args.harness.as_deref()),
        detect_versions: true,
        strict: args.strict,
    })?;
    log::data(&json!({
        "id": res.id,
        "dryRun": dry_run,
        "actions": res.actions.iter().map(|a| a.to_json()).collect::<Vec<_>>(),
        "skipped": res.skipped.iter().map(|s| {
            let mut o = Map::new();
            o.insert("component".into(), s.component.clone().into());
            o.insert("kind".into(), s.kind.into());
            o.insert("target".into(), s.target.clone().into());
            if let Some(r) = &s.reason {
                o.insert("reason".into(), r.clone().into());
            }
            Value::Object(o)
        }).collect::<Vec<_>>(),
        "harnesses": res.harnesses.iter().map(harness_check_json).collect::<Vec<_>>(),
        "versionSkips": res.version_skips.iter().map(|s| json!({
            "component": s.component,
            "target": s.target,
            "path": s.path,
            "needs": s.needs,
            "have": s.have,
        })).collect::<Vec<_>>(),
    }));
    for h in &res.harnesses {
        log::debug(&format!(
            "  found  {} {}",
            h.name,
            h.version.as_deref().unwrap_or("(not installed)")
        ));
    }
    report_harness(&res.harnesses);
    print_apply_actions(&res.actions, &base, scope);
    for s in &res.skipped {
        match &s.reason {
            Some(reason) => log::warn(&format!(
                "  skip   {} for {}: {reason}",
                s.component, s.target
            )),
            None => log::debug(&format!(
                "  skip   {} ({}): no place in {}",
                s.component, s.kind, s.target
            )),
        }
    }
    for s in &res.version_skips {
        log::warn(&format!(
            "  skip   {} for {}: needs {}+, {} is installed",
            s.component, s.target, s.needs, s.have
        ));
    }
    let verb = if dry_run { "would make" } else { "made" };
    log::info(&format!(
        "{}: {verb} {} change(s)",
        res.id,
        res.actions.len()
    ));
    if check && !res.actions.is_empty() {
        let scope_flag = if scope == crate::kit::config::ApplyScope::User {
            String::new()
        } else {
            format!(" --scope {}", scope.as_str())
        };
        let commit = if scope == crate::kit::config::ApplyScope::Project {
            " and commit the result"
        } else {
            ""
        };
        log::error(&format!(
            "Out of date: run `weft apply{scope_flag}`{commit}."
        ));
        exit(1);
    }
    Ok(())
}

fn unapply(id: Option<&str>, dry_run: bool, scope: &str, into: Option<&str>) -> Result<()> {
    let scope = parse_apply_scope(scope)?;
    let base = path::resolve1(&into.map_or_else(|| default_base(scope), String::from));
    let Some(id) = id else {
        let ids = crate::core::apply::applied_sources(&base, scope)?;
        log::data(&json!({ "applied": ids }));
        for id in &ids {
            log::info(id);
        }
        return Ok(());
    };
    let actions = crate::core::apply::unapply(id, scope, &base, dry_run)?;
    log::data(
        &json!({ "id": id, "actions": actions.iter().map(|a| a.to_json()).collect::<Vec<_>>() }),
    );
    print_apply_actions(&actions, &base, scope);
    log::info(&format!("{id}: {} change(s)", actions.len()));
    Ok(())
}

/// The "before" side of a vibes comparison: an existing path is used as the older
/// plugin dir; anything else is a git ref, checked out into a throwaway worktree.
struct CompareDir {
    dir: String,
    /// (repo root, worktree) to remove afterwards.
    worktree: Option<(String, String)>,
}

/// `git <args>` with stderr discarded, failing the way `execFileSync` reported it.
fn git_output(args: &[&str]) -> Result<String> {
    let output = std::process::Command::new("git")
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    match output {
        Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
        _ => Err(Error::msg(format!(
            "Command failed: git {}",
            args.join(" ")
        ))),
    }
}

fn resolve_compare_dir(reference: &str, current_dir: &str) -> Result<CompareDir> {
    if crate::core::fsx::exists(reference) {
        return Ok(CompareDir {
            dir: reference.to_string(),
            worktree: None,
        });
    }
    let repo_root = crate::js::trim(&git_output(&[
        "-C",
        current_dir,
        "rev-parse",
        "--show-toplevel",
    ])?)
    .to_string();
    let rel = path::relative(&repo_root, &path::resolve1(current_dir));
    let wt = crate::core::fsx::mkdtemp(&path::join2(
        &crate::core::fsx::tmpdir(),
        "weft-compare-wt-",
    ))
    .map_err(|e| Error::msg(e.to_string()))?;
    // Owned before `git worktree add` runs, so its temp dir is removed even if that fails.
    let compare_dir = CompareDir {
        dir: path::join2(&wt, &rel),
        worktree: Some((repo_root, wt)),
    };
    let (repo_root, wt) = compare_dir.worktree.as_ref().unwrap();
    git_output(&[
        "-C", repo_root, "worktree", "add", "--detach", wt, reference,
    ])?;
    Ok(compare_dir)
}

impl Drop for CompareDir {
    fn drop(&mut self) {
        if let Some((repo_root, wt)) = &self.worktree {
            let _ = git_output(&["-C", repo_root, "worktree", "remove", "--force", wt]);
            let _ = std::fs::remove_dir_all(wt);
        }
    }
}

fn eval(
    dir: &str,
    component: Option<&str>,
    harness: Option<&str>,
    compare: Option<&str>,
) -> Result<()> {
    use crate::eval::{EvalFile, RunEvalOptions, compare_versions, discover_evals, run_eval};
    let registry = adapters::registry();
    let component = component.filter(|c| !c.is_empty());
    let all = discover_evals(dir)?;
    if let Some(c) = component
        && !all.is_empty()
        && !all.iter().any(|d| d.component_leaf == c)
    {
        let names: Vec<&str> = all.iter().map(|d| d.component_leaf.as_str()).collect();
        log::error(&format!(
            "no component \"{c}\" with evals; components with evals: {}",
            names.join(", ")
        ));
        exit(1);
    }
    let discovered: Vec<_> = all
        .into_iter()
        .filter(|d| component.is_none_or(|c| d.component_leaf == c))
        .collect();
    if discovered.is_empty() {
        log::info("No evals found (a component adds them with an `evals:` file).");
        return Ok(());
    }
    let only_harness = parse_list(harness);
    let filter_harnesses = |ef: &EvalFile| match &only_harness {
        Some(only) => EvalFile {
            harnesses: ef
                .harnesses
                .iter()
                .filter(|h| only.contains(h))
                .cloned()
                .collect(),
            ..ef.clone()
        },
        None => ef.clone(),
    };

    // Vibes A/B: each case's before (a git ref or dir) vs after (the working tree).
    if let Some(reference) = compare.filter(|c| !c.is_empty()) {
        let before = resolve_compare_dir(reference, dir)?;
        return discovered.iter().try_for_each(|d| {
            let reports = compare_versions(
                &filter_harnesses(&d.eval_file),
                &d.component_leaf,
                &before.dir,
                dir,
                &registry,
            )?;
            report::print_comparison(&d.component_leaf, reference, &reports);
            Ok(())
        });
    }

    let mut any_fail = false;
    for d in &discovered {
        let report = run_eval(&RunEvalOptions {
            eval_file: &filter_harnesses(&d.eval_file),
            plugin_dir: dir,
            component_leaf: &d.component_leaf,
            registry: &registry,
            snapshot_baselines: false,
        })?;
        report::print_eval_report(&report);
        any_fail |= report.any_tested_failure();
    }
    if any_fail {
        exit(1);
    }
    Ok(())
}

fn publish(dir: &str, snapshot: bool) -> Result<()> {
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

fn index(dirs: &[String], out: &str, federate: bool) -> Result<()> {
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

/// The Markdown CLI reference, rendered from the command tree so it can't drift.
pub fn render_cli_reference() -> String {
    use clap::CommandFactory;
    let mut root = Cli::command().term_width(100);
    let mut out = vec![
        "# Weft CLI reference".to_string(),
        String::new(),
        "_Generated from the CLI definition by `weft docs` -- do not edit by hand._".to_string(),
        String::new(),
        "## `weft`".to_string(),
        String::new(),
        "```".to_string(),
        root.render_help().to_string().trim_end().to_string(),
        "```".to_string(),
        String::new(),
    ];
    root.build();
    let mut commands: Vec<(String, clap::Command)> = Vec::new();
    for sub in root.get_subcommands() {
        commands.push((sub.get_name().to_string(), sub.clone()));
        for nested in sub.get_subcommands() {
            commands.push((
                format!("{} {}", sub.get_name(), nested.get_name()),
                nested.clone(),
            ));
        }
    }
    commands.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, mut cmd) in commands {
        out.push(format!("## `weft {name}`"));
        out.push(String::new());
        if let Some(about) = cmd.get_about() {
            out.push(about.to_string());
            out.push(String::new());
        }
        let mut cmd = std::mem::take(&mut cmd).bin_name(format!("weft {name}"));
        out.push("```".to_string());
        out.push(cmd.render_help().to_string().trim_end().to_string());
        out.push("```".to_string());
        out.push(String::new());
    }
    format!("{}\n", out.join("\n"))
}

fn docs(out: Option<&str>) -> Result<()> {
    let md = render_cli_reference();
    match out {
        Some(p) => {
            std::fs::write(p, md).map_err(|e| Error::msg(e.to_string()))?;
            log::info(&format!("Wrote CLI reference to {p}"));
        }
        None => print!("{md}"),
    }
    Ok(())
}

/// Exit, removing the scratch directories this run made (merged dependency trees).
fn exit(code: i32) -> ! {
    crate::core::fsx::remove_scratch();
    std::process::exit(code)
}
