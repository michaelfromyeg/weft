//! Drive each harness's own marketplace CLI from one command (spec §6.4): register a
//! marketplace, remove it, or install a plugin from it, on every harness that has one.

use std::process::{Command, Stdio};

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

fn run_cli(bin: &str, args: &[String]) -> (Status, Option<String>) {
    let output = Command::new(bin).args(args).stdin(Stdio::null()).output();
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
            MarketplaceSupport::Cli {
                bin,
                add,
                remove,
                install,
            } => {
                let args = match action {
                    Action::Add(source) => add(normalize_source(source)),
                    Action::Remove(name) => remove(name),
                    Action::Install {
                        plugin,
                        marketplace,
                    } => install(plugin, marketplace),
                };
                let command = std::iter::once(bin.to_string())
                    .chain(args.iter().cloned())
                    .collect::<Vec<_>>()
                    .join(" ");
                let (status, message) = run_cli(bin, &args);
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
