//! Drive each harness's own marketplace CLI from one command (spec §6.4): register a
//! marketplace, remove it, or install a plugin from it, on every harness that has one.

use std::process::Stdio;

use crate::adapters::Registry;
use crate::kit::MarketplaceSupport;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    Failed,
    NotInstalled,
    Manual,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Failed => "failed",
            Status::NotInstalled => "not-installed",
            Status::Manual => "manual",
        }
    }
}

pub struct ActionResult {
    pub target: String,
    pub name: String,
    pub status: Status,
    /// The command weft ran (CLI harnesses).
    pub command: Option<String>,
    /// Error output (failed) or the in-app steps (manual).
    pub message: Option<String>,
}

pub enum Action<'a> {
    Add(&'a str),
    Remove(&'a str),
    Install {
        plugin: &'a str,
        marketplace: &'a str,
    },
}

pub(crate) fn command_line(bin: &str, args: &[String]) -> String {
    std::iter::once(bin)
        .chain(args.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Run a harness CLI, in `cwd` when given.
pub(crate) fn run_cli(bin: &str, args: &[String], cwd: Option<&str>) -> (Status, Option<String>) {
    let mut command = crate::core::program::command(bin);
    command.args(args).stdin(Stdio::null());
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let output = command.output();
    match output {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Status::NotInstalled, None),
        Err(e) => (Status::Failed, Some(e.to_string())),
        Ok(out) if out.status.success() => (Status::Ok, None),
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let message = if stderr.is_empty() {
                format!(
                    "Command failed with exit code {}: {bin} {}",
                    out.status.code().unwrap_or(1),
                    args.join(" ")
                )
            } else {
                stderr
            };
            (Status::Failed, Some(message))
        }
    }
}

/// Strip weft's `github:` scheme: harness CLIs take a bare `owner/repo`.
fn normalize_source(source: &str) -> &str {
    source.strip_prefix("github:").unwrap_or(source)
}

/// Run one action on every adapter (of `targets`) that has a marketplace.
pub fn dispatch(registry: &Registry, targets: &[String], action: &Action) -> Vec<ActionResult> {
    let mut results = Vec::new();
    for target in targets {
        let Some(compat) = registry.get(target).and_then(|a| a.harness()) else {
            continue;
        };
        let Some(marketplace) = &compat.marketplace else {
            continue;
        };
        let (bin, args) = match (marketplace, action) {
            (MarketplaceSupport::Cli(cli), Action::Add(source)) => {
                (cli.bin, (cli.add_marketplace)(normalize_source(source)))
            }
            (MarketplaceSupport::Cli(cli), Action::Remove(name)) => {
                (cli.bin, (cli.remove_marketplace)(name))
            }
            (
                MarketplaceSupport::Cli(cli),
                Action::Install {
                    plugin,
                    marketplace,
                },
            ) => (cli.bin, (cli.install)(plugin, marketplace)),
            (MarketplaceSupport::CliRegister { bin, add, .. }, Action::Add(source)) => {
                (*bin, add(normalize_source(source)))
            }
            (MarketplaceSupport::CliRegister { bin, remove, .. }, Action::Remove(name)) => {
                (*bin, remove(name))
            }
            (MarketplaceSupport::CliRegister { install_steps, .. }, Action::Install { .. }) => {
                results.push(ActionResult {
                    target: target.clone(),
                    name: compat.name.to_string(),
                    status: Status::Manual,
                    command: None,
                    message: Some(format!("install in-app -> {install_steps}")),
                });
                continue;
            }
        };
        let (status, message) = run_cli(bin, &args, None);
        results.push(ActionResult {
            target: target.clone(),
            name: compat.name.to_string(),
            status,
            command: Some(command_line(bin, &args)),
            message,
        });
    }
    results
}
