//! GitHub Copilot CLI: plugins (`plugin.json` at the plugin root) and marketplaces
//! (`.github/plugin/`).

pub mod import;
pub mod mcp;

use serde_json::{Map, Value, json};

use crate::core::diagnostics::Result;
use crate::kit::{
    Artifact, ArtifactKind, HarnessAdapter, HarnessCompat, InstallMethod, InstallPaths,
    MarketplaceSupport, PluginCli, PluginCtx, ResolvedMarketplace, Scope, author, catalog_plugin,
    copy_dir, dot_relative, hooks_file, json_file, place_hook, strings,
};
use crate::path;
use crate::schema::{Component, Plugin};

/// Bump on any change to Copilot's plugin or marketplace manifest shape (spec §5).
/// /2: the catalog moved to `.github/plugin/marketplace.json` with a `metadata` wrapper.
const TARGET_SCHEMA: &str = "copilot-plugin/2";

pub const CLI: PluginCli = PluginCli {
    bin: "copilot",
    add_marketplace: |source| strings(&["plugin", "marketplace", "add", source]),
    remove_marketplace: |name| strings(&["plugin", "marketplace", "remove", name]),
    install: |plugin, mkt| strings(&["plugin", "install", &format!("{plugin}@{mkt}")]),
    // Copilot uninstalls by bare name.
    uninstall: |plugin, _mkt| strings(&["plugin", "uninstall", plugin]),
    scope_args: |_| Vec::new(),
};
pub struct Copilot {
    compat: HarnessCompat,
}

impl Default for Copilot {
    fn default() -> Self {
        Copilot {
            compat: HarnessCompat {
                name: "Copilot CLI",
                version_command: Some("copilot --version"),
                // Verified against Copilot CLI v1.0.62 (manual install test: marketplace
                // add + plugin install).
                range: ">=1.0.0 <2.0.0",
                marketplace: Some(MarketplaceSupport::Cli(CLI)),
            },
        }
    }
}

/// Place a component that is a single Markdown file or a directory. A single file gets
/// the harness-required extension (e.g. `.agent.md`), not its source's.
fn copy_file_or_dir(
    ctx: &PluginCtx,
    reference: &str,
    dest_prefix: &str,
    ext: &str,
    kind: ArtifactKind,
) -> Result<Vec<Artifact>> {
    if ctx.list(reference).is_empty() {
        return Ok(vec![Artifact::new(
            format!("{dest_prefix}{ext}"),
            ctx.read(reference)?,
            kind,
        )]);
    }
    copy_dir(ctx, reference, dest_prefix, kind)
}

/// Copilot's hook events (docs.github.com/en/copilot/reference/hooks-configuration,
/// Dec 2026), each as (its camelCase name, the PascalCase alias it accepts, the
/// canonical event). A PascalCase name gets Claude Code-shaped (snake_case) payloads, so
/// it is what weft writes where Copilot has one.
pub const EVENTS: [(&str, Option<&str>, Option<&str>); 14] = [
    ("agentStop", Some("Stop"), Some("Stop")),
    ("errorOccurred", Some("ErrorOccurred"), None),
    ("notification", None, Some("Notification")),
    (
        "permissionRequest",
        Some("PermissionRequest"),
        Some("PermissionRequest"),
    ),
    ("postToolUse", Some("PostToolUse"), Some("PostToolUse")),
    (
        "postToolUseFailure",
        Some("PostToolUseFailure"),
        Some("PostToolUseFailure"),
    ),
    ("preCompact", Some("PreCompact"), Some("PreCompact")),
    ("preToolUse", Some("PreToolUse"), Some("PreToolUse")),
    ("sessionEnd", Some("SessionEnd"), Some("SessionEnd")),
    ("sessionStart", Some("SessionStart"), Some("SessionStart")),
    ("subagentStart", None, Some("SubagentStart")),
    ("subagentStop", Some("SubagentStop"), Some("SubagentStop")),
    (
        "userPromptSubmitted",
        Some("UserPromptSubmit"),
        Some("UserPromptSubmit"),
    ),
    ("userPromptTransformed", None, None),
];

/// Canonical hook groups as Copilot's hooks file: one flat handler list per event,
/// each `{type, command, timeout?, matcher?}`, under the event's PascalCase name, or
/// its camelCase one (with Copilot's own payload) where it has no PascalCase name.
fn copilot_events(groups: Vec<(String, Value)>, ctx: &PluginCtx) -> Map<String, Value> {
    let mut events = Map::new();
    for (event, group) in groups {
        let Some((camel, pascal, _)) = EVENTS.iter().find(|(_, _, c)| *c == Some(event.as_str()))
        else {
            ctx.warn(format!("Copilot has no {event} hook event; left out"));
            continue;
        };
        let key = pascal.unwrap_or(camel);
        if pascal.is_none() {
            ctx.warn(format!(
                "Copilot runs {event} hooks as {camel}, with its own (camelCase) payload rather than Claude Code's"
            ));
        }
        let matcher = group.get("matcher").cloned();
        let handlers = group
            .get("hooks")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let list = events
            .entry(key.to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        for handler in handlers {
            let mut entry = Map::new();
            for key in ["type", "command", "timeout"] {
                if let Some(v) = handler.get(key) {
                    entry.insert(key.into(), v.clone());
                }
            }
            if let Some(m) = &matcher {
                entry.insert("matcher".into(), m.clone());
            }
            if let Value::Array(list) = list {
                list.push(Value::Object(entry));
            }
        }
    }
    events
}

impl HarnessAdapter for Copilot {
    fn target(&self) -> &'static str {
        "copilot"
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

    /// Copilot keys its config dir off `COPILOT_HOME` (default `~/.copilot`) and has no
    /// documented project scope; `<cwd>/.copilot` is a best-effort guess.
    fn detect(&self, scope: Scope, cwd: &str) -> InstallPaths {
        let root = match scope {
            Scope::User => std::env::var("COPILOT_HOME")
                .unwrap_or_else(|_| path::join2(&crate::core::home(), ".copilot")),
            Scope::Project => path::join2(cwd, ".copilot"),
        };
        InstallPaths {
            plugins: path::join2(&root, "installed-plugins"),
            root,
        }
    }

    /// Copilot installs from a local marketplace through its CLI, for the user only,
    /// and loads the plugin from the marketplace in place (verified with Copilot CLI
    /// 1.0.123; installing a plugin directory directly is deprecated there).
    fn install_method(&self, scope: Scope, _cwd: &str) -> InstallMethod {
        if scope == Scope::Project {
            return InstallMethod::Unsupported(
                "Copilot installs plugins for the user only; use --scope user",
            );
        }
        InstallMethod::Cli(CLI)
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
            // Confirmed: agents are agents/<name>.agent.md.
            "agent" => copy_file_or_dir(
                ctx,
                reference,
                &format!("agents/{leaf}"),
                ".agent.md",
                ArtifactKind::Agent,
            ),
            // Best-effort: Copilot's docs don't confirm a commands/ directory.
            "command" => copy_file_or_dir(
                ctx,
                reference,
                &format!("commands/{leaf}"),
                ".md",
                ArtifactKind::Command,
            ),
            "hook" => place_hook(ctx, reference),
            "file" => crate::kit::place_file(ctx, reference, ArtifactKind::Hook),
            // A verbatim provenance copy; the runnable config goes inline in plugin.json.
            "mcp" => copy_dir(ctx, reference, &format!("mcp/{leaf}"), ArtifactKind::Mcp),
            "passthrough" => Ok(vec![Artifact {
                passthrough: true,
                executable: ctx.is_executable(reference),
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
        let servers = crate::kit::mcp::servers(ctx, |s| Some(mcp::run_config(s)));
        crate::kit::mcp::warn_user_config(ctx, &servers, "Copilot");
        if !servers.is_empty() {
            manifest.insert("mcpServers".into(), Value::Object(servers));
        }
        // At the plugin root, one of Copilot's four search locations (.plugin/, root,
        // .github/plugin/, .claude-plugin/).
        crate::kit::warn_mods_unsupported(ctx, "Copilot")?;
        let hooks = hooks_file(
            ctx,
            |groups| copilot_events(groups, ctx),
            &[("version", json!(1))],
        )?;
        if hooks.is_some() {
            manifest.insert("hooks".into(), "./hooks/hooks.json".into());
            if ctx
                .hook_groups()?
                .iter()
                .any(|(_, g)| crate::json::to_js_string(g).contains("CLAUDE_PLUGIN_ROOT"))
            {
                ctx.warn("a hook command uses ${CLAUDE_PLUGIN_ROOT}, and Copilot's docs don't say whether its plugin hooks set it");
            }
        }
        let mut artifacts = vec![Artifact::new(
            "plugin.json",
            json_file(&Value::Object(manifest)),
            ArtifactKind::Manifest,
        )];
        artifacts.extend(hooks);
        Ok(artifacts)
    }

    fn emit_catalog(&self, marketplace: &ResolvedMarketplace) -> Vec<Artifact> {
        let plugins: Vec<Value> = marketplace
            .entries
            .iter()
            .map(|entry| catalog_plugin(entry, dot_relative(&entry.source)))
            .collect();
        let mut catalog = Map::new();
        catalog.insert("name".into(), marketplace.name.clone().into());
        catalog.insert(
            "owner".into(),
            author(&marketplace.owner.name, marketplace.owner.email.as_deref()),
        );
        catalog.insert("plugins".into(), Value::Array(plugins));
        // The marketplace description nests under `metadata`, not at the top level.
        if let Some(d) = marketplace.description.as_ref().filter(|d| !d.is_empty()) {
            catalog.insert("metadata".into(), json!({ "description": d }));
        }
        // Confirmed against github/copilot-plugins: `.github/plugin/` is where Copilot
        // looks for the catalog.
        vec![Artifact::new(
            ".github/plugin/marketplace.json",
            json_file(&Value::Object(catalog)),
            ArtifactKind::Catalog,
        )]
    }

    fn importer(&self) -> Option<crate::kit::import::Importer> {
        Some(import::import_copilot)
    }
}
