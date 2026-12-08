//! The `weft` command line.

mod log;
mod report;
mod scaffold;

use clap::{Args, Parser, Subcommand};
use serde_json::json;

use crate::core::compile::lint;
use crate::core::diagnostics::{Error, Result};
use crate::core::version::WEFT_VERSION;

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
