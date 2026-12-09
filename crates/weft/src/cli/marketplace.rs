//! `weft marketplace`: register marketplaces and install from them through each
//! harness's own CLI.

use serde_json::{Map, Value, json};

use super::{MarketplaceCommand, exit, log, parse_list};
use crate::adapters;
use crate::core::diagnostics::Result;

pub(super) fn marketplace(cmd: MarketplaceCommand) -> Result<()> {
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
