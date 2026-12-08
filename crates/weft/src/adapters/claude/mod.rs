//! Claude Code: plugins and marketplaces (`.claude-plugin/`).

pub mod mcp;

use serde_json::{Map, Value, json};

use crate::core::diagnostics::Result;
use crate::kit::{
    Artifact, ArtifactKind, HarnessAdapter, HarnessCompat, InstallPaths, MarketplaceSupport,
    PluginCtx, ResolvedMarketplace, Scope, copy_dir, copy_file_or_dir, json_file,
};
use crate::path;
use crate::schema::{Component, Plugin};

/// Bump on any change to Claude's plugin or marketplace manifest shape (spec §5).
const TARGET_SCHEMA: &str = "claude-code-plugin/2.1";

/// Claude Code's CLI and the version line weft's Claude formats (plugin,
/// marketplace and user config) were verified against.
pub const CLAUDE_CODE_NAME: &str = "Claude Code";
pub const CLAUDE_CODE_VERSION_COMMAND: &str = "claude --version";
pub const CLAUDE_CODE_RANGE: &str = ">=2.0.0 <3.0.0";

pub struct Claude {
    compat: HarnessCompat,
}

impl Default for Claude {
    fn default() -> Self {
        Claude {
            compat: HarnessCompat {
                name: CLAUDE_CODE_NAME,
                version_command: Some(CLAUDE_CODE_VERSION_COMMAND),
                range: CLAUDE_CODE_RANGE,
                marketplace: Some(MarketplaceSupport::Cli {
                    bin: "claude",
                    add: |source| strings(&["plugin", "marketplace", "add", source]),
                    remove: |name| strings(&["plugin", "marketplace", "remove", name]),
                    install: |plugin, marketplace| {
                        strings(&["plugin", "install", &format!("{plugin}@{marketplace}")])
                    },
                }),
            },
        }
    }
}

pub fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// `{ name, email? }`.
pub fn author(name: &str, email: Option<&str>) -> Value {
    match email.filter(|e| !e.is_empty()) {
        Some(email) => json!({ "name": name, "email": email }),
        None => json!({ "name": name }),
    }
}

impl HarnessAdapter for Claude {
    fn target(&self) -> &'static str {
        "claude"
    }

    fn version(&self) -> &'static str {
        "0.1.0"
    }

    fn target_schema(&self) -> &'static str {
        TARGET_SCHEMA
    }

    fn harness(&self) -> Option<&HarnessCompat> {
        Some(&self.compat)
    }

    fn detect(&self, scope: Scope, cwd: &str) -> InstallPaths {
        let root = match scope {
            Scope::User => path::join2(&crate::core::home(), ".claude"),
            Scope::Project => path::join2(cwd, ".claude"),
        };
        InstallPaths {
            plugins: path::join2(&root, "plugins"),
            root,
        }
    }

    fn transform(&self, component: &Component, ctx: &PluginCtx) -> Result<Vec<Artifact>> {
        let reference = component.reference();
        let leaf = component.leaf_name();
        match component.kind() {
            "skill" => copy_dir(
                ctx,
                reference,
                &format!("skills/{leaf}"),
                ArtifactKind::Skill,
            ),
            "agent" => copy_file_or_dir(
                ctx,
                reference,
                &format!("agents/{leaf}"),
                ArtifactKind::Agent,
            ),
            "command" => copy_file_or_dir(
                ctx,
                reference,
                &format!("commands/{leaf}"),
                ArtifactKind::Command,
            ),
            "hook" => {
                copy_file_or_dir(ctx, reference, &format!("hooks/{leaf}"), ArtifactKind::Hook)
            }
            // A verbatim provenance copy; the runnable config goes inline in plugin.json.
            "mcp" => copy_dir(ctx, reference, &format!("mcp/{leaf}"), ArtifactKind::Mcp),
            "passthrough" => Ok(vec![Artifact {
                executable: true,
                ..Artifact::new(
                    format!("hooks/{}", path::basename(reference)),
                    ctx.read(reference)?,
                    ArtifactKind::Hook,
                )
            }]),
            _ => Ok(Vec::new()),
        }
    }

    fn emit_manifest(&self, plugin: &Plugin, ctx: &PluginCtx) -> Result<Vec<Artifact>> {
        let mut manifest = Map::new();
        manifest.insert("name".into(), plugin.name.clone().into());
        manifest.insert("version".into(), plugin.version.clone().into());
        manifest.insert(
            "author".into(),
            author(&plugin.owner.name, plugin.owner.email.as_deref()),
        );
        if let Some(d) = plugin.description.as_ref().filter(|d| !d.is_empty()) {
            manifest.insert("description".into(), d.clone().into());
        }
        let servers = mcp_servers(plugin, ctx);
        if !servers.is_empty() {
            manifest.insert("mcpServers".into(), Value::Object(servers));
        }
        Ok(vec![Artifact::new(
            ".claude-plugin/plugin.json",
            json_file(&Value::Object(manifest)),
            ArtifactKind::Manifest,
        )])
    }

    fn emit_catalog(&self, marketplace: &ResolvedMarketplace) -> Vec<Artifact> {
        let plugins: Vec<Value> = marketplace
            .entries
            .iter()
            .map(|entry| {
                let mut p = Map::new();
                p.insert("name".into(), entry.name.clone().into());
                let source = if entry.source.starts_with("./") {
                    entry.source.clone()
                } else {
                    format!("./{}", entry.source)
                };
                p.insert("source".into(), source.into());
                insert_opt(&mut p, "description", entry.description.as_deref());
                insert_opt(&mut p, "version", entry.version.as_deref());
                insert_opt(&mut p, "category", entry.category.as_deref());
                if let Some(tags) = &entry.tags {
                    p.insert("tags".into(), json!(tags));
                }
                Value::Object(p)
            })
            .collect();
        let mut catalog = Map::new();
        catalog.insert("name".into(), marketplace.name.clone().into());
        catalog.insert(
            "owner".into(),
            author(&marketplace.owner.name, marketplace.owner.email.as_deref()),
        );
        catalog.insert("plugins".into(), Value::Array(plugins));
        insert_opt(
            &mut catalog,
            "description",
            marketplace.description.as_deref(),
        );
        vec![Artifact::new(
            ".claude-plugin/marketplace.json",
            json_file(&Value::Object(catalog)),
            ArtifactKind::Catalog,
        )]
    }
}

/// Insert a string when it is present and non-empty (JavaScript's `if (value)`).
pub fn insert_opt(map: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    if let Some(v) = value.filter(|v| !v.is_empty()) {
        map.insert(key.into(), v.into());
    }
}

/// Every MCP component's runnable config, keyed by server name. A `server.json` that
/// doesn't parse is skipped; validation already reported it.
pub fn mcp_servers(plugin: &Plugin, ctx: &PluginCtx) -> Map<String, Value> {
    let mut servers = Map::new();
    for c in plugin.components.iter().filter(|c| c.kind() == "mcp") {
        let Ok(text) = ctx.read_string(&format!("{}/server.json", c.reference())) else {
            continue;
        };
        if let Ok(server) = serde_json::from_str::<Value>(&text) {
            servers.insert(mcp::server_name(&server), mcp::run_config(&server));
        }
    }
    servers
}
