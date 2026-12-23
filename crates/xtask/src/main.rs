#[cfg(unix)]
mod golden;

/// The golden corpus runs on Unix: its cases are shell scripts in POSIX sandboxes. On
/// Windows, `cargo xtask check` runs the tests and builds without it.
#[cfg(not(unix))]
mod golden {
    pub fn run(_args: &[String]) -> anyhow::Result<bool> {
        eprintln!("note: the golden corpus runs on Unix only; skipped");
        Ok(true)
    }
}

use std::path::Path;
use std::process::{Command, ExitCode};

const USAGE: &str = "\
usage: cargo xtask check
       cargo xtask fix
       cargo xtask schemas
       cargo xtask golden [--update] [--cli <command>] [filter...]

  check runs everything CI checks: format, lint, tests, the golden corpus, and that the
  generated CLI reference and this repo's agent config are current. It stops at the
  first failure.

  fix applies every autofix: format, clippy's fixes, and the CLI reference.

  schemas writes the JSON Schemas into npm/weft-schema/dist/schemas for publishing.

  golden runs the golden corpus (golden/cases/*.yaml) against a weft CLI and compares the
  result with golden/expected/. --update rewrites the expected files instead.
  --cli defaults to $WEFT_GOLDEN_CLI, else target/debug/weft (build it first).
  A filter keeps the cases whose `<group>/<name>` contains it.";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("check") => check(),
        Some("fix") => fix(),
        Some("golden") => golden::run(&args[1..]),
        Some("schemas") => schemas(),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::from(2)
        }
    }
}

fn root() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

/// Run `program args` from the repository root, saying what it runs; false when it fails.
fn step(program: &str, args: &[&str]) -> anyhow::Result<bool> {
    eprintln!("$ {program} {}", args.join(" "));
    let status = Command::new(program)
        .args(args)
        .current_dir(root())
        .status()?;
    Ok(status.success())
}

const CLI: &str = "target/debug/weft";

/// Builds `CLI` with the features `cargo test --workspace` resolves, so it reuses that
/// build (`-p weft` would resolve fewer and rebuild serde and weft). Only the one binary,
/// since Windows can't replace the running xtask.
const BUILD_CLI: &[&str] = &["build", "-q", "--workspace", "--bin", "weft", "--locked"];

fn check() -> anyhow::Result<bool> {
    let steps: [(&str, &[&str]); 5] = [
        ("cargo", &["fmt", "--all", "--check"]),
        (
            "cargo",
            &[
                "clippy",
                "--workspace",
                "--all-targets",
                "--locked",
                "--",
                "-D",
                "warnings",
            ],
        ),
        ("cargo", &["test", "--workspace", "--locked"]),
        ("cargo", BUILD_CLI),
        (CLI, &["apply", "--scope", "project", "--check"]),
    ];
    for (program, args) in steps {
        // This repo's applied config is committed with symlinks, which a Windows
        // checkout has as plain files and weft copies rather than links there.
        if cfg!(windows) && args.first() == Some(&"apply") {
            eprintln!("note: the project config check runs on Unix only; skipped");
            continue;
        }
        if !step(program, args)? {
            return Ok(false);
        }
    }
    if !shell(false)? {
        return Ok(false);
    }
    // Dependency checks (deny.toml), where the tools are installed; CI always runs them.
    let dependency_checks: [(&str, &[&str]); 2] = [
        ("cargo-deny", &["deny", "check"]),
        ("cargo-shear", &["shear"]),
    ];
    for (tool, args) in dependency_checks {
        if Command::new(tool).arg("--version").output().is_err() {
            eprintln!("note: {tool} isn't installed; skipped");
            continue;
        }
        if !step("cargo", args)? {
            return Ok(false);
        }
    }
    eprintln!("$ cargo xtask golden");
    if !golden::run(&[])? {
        return Ok(false);
    }
    // The CLI reference is generated: render it aside and compare.
    let rendered = std::env::temp_dir().join(format!("weft-cli-{}.md", std::process::id()));
    let rendered_arg = rendered.to_string_lossy().into_owned();
    if !step(CLI, &["docs", "--out", &rendered_arg])? {
        return Ok(false);
    }
    let fresh = std::fs::read(&rendered)?;
    let _ = std::fs::remove_file(&rendered);
    if fresh != std::fs::read(root().join("docs/cli.md"))? {
        eprintln!("docs/cli.md is stale: run `cargo xtask fix` and commit it");
        return Ok(false);
    }
    eprintln!("check passed");
    Ok(true)
}

fn fix() -> anyhow::Result<bool> {
    let steps: [(&str, &[&str]); 4] = [
        ("cargo", &["fmt", "--all"]),
        (
            "cargo",
            &[
                "clippy",
                "--fix",
                "--allow-dirty",
                "--allow-staged",
                "--workspace",
                "--all-targets",
                "--locked",
            ],
        ),
        ("cargo", BUILD_CLI),
        (CLI, &["docs", "--out", "docs/cli.md"]),
    ];
    for (program, args) in steps {
        if !step(program, args)? {
            return Ok(false);
        }
    }
    shell(true)
}

/// The repo's shell scripts: tracked files with a shell shebang.
fn shell_scripts() -> anyhow::Result<Vec<String>> {
    let out = Command::new("git")
        .arg("ls-files")
        .current_dir(root())
        .output()?;
    let files = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|f| {
            std::fs::read(root().join(f)).is_ok_and(|bytes| {
                let first = bytes.split(|b| *b == b'\n').next().unwrap_or_default();
                let first = String::from_utf8_lossy(first);
                first.starts_with("#!") && ["/sh", "bash", "zsh"].iter().any(|s| first.contains(s))
            })
        })
        .map(String::from)
        .collect();
    Ok(files)
}

/// shellcheck every script; check (or with `write`, apply) shfmt's formatting, with its
/// flags from .editorconfig. Fixture scripts are test data whose bytes the golden
/// corpus records, so shfmt leaves them as they are. A tool that isn't installed is
/// skipped with a note (CI has both).
fn shell(write: bool) -> anyhow::Result<bool> {
    let scripts = shell_scripts()?;
    let formatted: Vec<&str> = scripts
        .iter()
        .map(String::as_str)
        .filter(|f| !f.starts_with("fixtures/") && !f.starts_with("golden/fixtures/"))
        .collect();
    let script_refs: Vec<&str> = scripts.iter().map(String::as_str).collect();
    let runs: [(&str, Vec<&str>); 2] = [
        ("shellcheck", script_refs),
        (
            "shfmt",
            [&[if write { "-w" } else { "-d" }][..], &formatted].concat(),
        ),
    ];
    for (tool, args) in runs {
        if Command::new(tool).arg("--version").output().is_err() {
            eprintln!("note: {tool} isn't installed; skipped");
            continue;
        }
        if !step(tool, &args)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Write each manifest's JSON Schema where the schemas-only npm package serves them.
fn schemas() -> anyhow::Result<bool> {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../npm/weft-schema/dist/schemas");
    std::fs::create_dir_all(&dir)?;
    for (name, schema) in weft::schema::jsonschema::all() {
        let file = dir.join(format!("{}.schema.json", name.replace('.', "-")));
        std::fs::write(&file, weft::json::to_pretty_file(&schema))?;
        eprintln!("wrote {}", file.display());
    }
    Ok(true)
}
