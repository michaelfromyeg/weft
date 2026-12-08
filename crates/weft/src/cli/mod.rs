//! The `weft` command line.

mod log;
mod report;
mod scaffold;

use std::collections::HashMap;

use clap::{Args, Parser, Subcommand};
use serde_json::{Map, Value, json};

use crate::adapters;
use crate::core::api::{self, BuildOptions, HarnessOptions, Written};
use crate::core::compile::lint;
use crate::core::diagnostics::{Error, Result};
use crate::core::harness::HarnessCheck;
use crate::core::loader::has_marketplace_manifest;
use crate::core::place::DriftReport;
use crate::core::resolve::resolve_source_dir;
use crate::core::version::WEFT_VERSION;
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
}

fn run(command: Command) -> Result<()> {
    match command {
        Command::Init {
            dir,
            name,
            namespace,
        } => init(&dir, name.as_deref(), namespace.as_deref()),
        Command::Validate { dir } => validate(&dir),
        Command::Build(args) => build(&args),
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
    std::process::exit(1);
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

fn validate(dir: &str) -> Result<()> {
    let (fb, pass) = lint(dir)?;
    let items = &pass.diagnostics.items;
    if !items.is_empty() {
        report::print_diagnostics(items);
    }
    if pass.diagnostics.has_errors() {
        log::error(&format!("\n{}: invalid", pass.id));
        std::process::exit(1);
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
    std::process::exit(1);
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
