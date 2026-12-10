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
        let Some(adapter) = registry.get(target) else {
            continue;
        };
        let Some(compat) = adapter.harness() else {
            continue;
        };
        let Some(mp) = &compat.marketplace else {
            continue;
        };
        let name = compat.name.to_string();
        match mp {
            MarketplaceSupport::Gui(steps) => {
                let message = match action {
                    Action::Add(source) => format!(
                        "register in-app -> {steps}, pointing at {}",
                        normalize_source(source)
                    ),
                    Action::Remove(_) => format!("remove in-app -> {steps}"),
                    Action::Install { .. } => format!("install in-app -> {steps}"),
                };
                results.push(ActionResult {
                    target: target.clone(),
                    name,
                    status: Status::Manual,
                    command: None,
                    message: Some(message),
                });
            }
            MarketplaceSupport::CliRegister {
                bin,
                add,
                remove,
                install_steps,
            } => {
                let args = match action {
                    Action::Add(source) => add(normalize_source(source)),
                    Action::Remove(name) => remove(name),
                    Action::Install { .. } => {
                        results.push(ActionResult {
                            target: target.clone(),
                            name,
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
                    name,
                    status,
                    command: Some(command_line(bin, &args)),
                    message,
                });
            }
            MarketplaceSupport::Cli(cli) => {
                let args = match action {
                    Action::Add(source) => (cli.add_marketplace)(normalize_source(source)),
                    Action::Remove(name) => (cli.remove_marketplace)(name),
                    Action::Install {
                        plugin,
                        marketplace,
                    } => (cli.install)(plugin, marketplace),
                };
                let command = command_line(cli.bin, &args);
                let (status, message) = run_cli(cli.bin, &args, None);
                results.push(ActionResult {
                    target: target.clone(),
                    name,
                    status,
                    command: Some(command),
                    message,
                });
            }
        }
    }
    results
}
