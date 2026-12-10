//! Claude Code: plugins and marketplaces (`.claude-plugin/`).

pub mod config;
pub mod import;
pub mod mcp;

use serde_json::{Map, Value};

use crate::core::diagnostics::Result;
use crate::kit::{
    Artifact, ArtifactKind, HarnessAdapter, HarnessCompat, InstallMethod, InstallPaths,
    MarketplaceSupport, PluginCli, PluginCtx, ResolvedMarketplace, Scope, author, canonical_events,
    catalog_plugin, copy_dir, copy_file_or_dir, dot_relative, hooks_file, insert_opt, json_file,
    place_hook, strings,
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

pub const CLI: PluginCli = PluginCli {
    bin: "claude",
    add_marketplace: |source| strings(&["plugin", "marketplace", "add", source]),
    remove_marketplace: |name| strings(&["plugin", "marketplace", "remove", name]),
    install: |plugin, mkt| strings(&["plugin", "install", &format!("{plugin}@{mkt}")]),
    uninstall: |plugin, mkt| strings(&["plugin", "uninstall", &format!("{plugin}@{mkt}")]),
    // A project install is personal (`local`: .claude/settings.local.json), since
    // Claude records the marketplace's absolute path, which can't be shared.
    scope_args: |scope| match scope {
        Scope::User => strings(&["--scope", "user"]),
        Scope::Project => strings(&["--scope", "local"]),
    },
};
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
                marketplace: Some(MarketplaceSupport::Cli(CLI)),
            },
        }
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

    /// Claude Code installs from a local marketplace through its CLI, at the user or
    /// the project scope, and loads the plugin from the marketplace in place (verified
    /// with Claude Code 2.1.332).
    fn install_method(&self, _scope: Scope, _cwd: &str) -> InstallMethod {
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
        let servers = mcp_servers(ctx);
        if !servers.is_empty() {
            manifest.insert("mcpServers".into(), Value::Object(servers));
        }
        let mut native = plugin.native_fields("claude");
        // userConfig arrived in Claude Code 2.1.83 (its CHANGELOG: "Plugin options").
        if native.contains_key("userConfig")
            && !ctx.harness_has("user configuration (userConfig)", "Claude Code", "2.1.83")
        {
            native.remove("userConfig");
        }
        crate::kit::native::merge(&mut manifest, &native);
        let mut artifacts = vec![Artifact::new(
            ".claude-plugin/plugin.json",
            json_file(&Value::Object(manifest)),
            ArtifactKind::Manifest,
        )];
        // Mods arrived in Claude Code 2.1.287 (its CHANGELOG: "Added Claude Mods").
        let modules = ctx.hook_modules()?;
        let mut top = Vec::new();
        if !modules.is_empty() && ctx.harness_has("mods (hooks modules)", "Claude Code", "2.1.287")
        {
            let from_hooks: Vec<Value> = modules
                .iter()
                .map(|m| format!("./{}", path::relative("hooks", m)).into())
                .collect();
            top.push(("modules", Value::Array(from_hooks)));
        }
        artifacts.extend(hooks_file(ctx, canonical_events, &top)?);
        Ok(artifacts)
    }

    fn emit_catalog(&self, marketplace: &ResolvedMarketplace) -> Vec<Artifact> {
        let plugins: Vec<Value> = marketplace
            .entries
            .iter()
            .map(|entry| catalog_plugin(entry, dot_relative(&entry.source)))
            .chain(marketplace.native.iter().cloned())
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

    fn importer(&self) -> Option<crate::kit::import::Importer> {
        Some(import::import_claude)
    }

    fn native_entry(
        &self,
        entry: &Value,
        version: Option<&str>,
        warn: &mut dyn FnMut(String),
    ) -> Option<Value> {
        let kind = entry
            .get("source")
            .and_then(|s| s.get("source"))
            .and_then(Value::as_str);
        // When Claude Code added each source type (its CHANGELOG).
        let since = match kind {
            Some("command") => Some("2.1.229"),
            Some("archive") => Some("2.1.224"),
            Some("git-subdir") => Some("2.1.69"),
            _ => None,
        };
        let (Some(kind), Some(since)) = (kind, since) else {
            return Some(entry.clone());
        };
        match version {
            Some(v) if !crate::core::harness::satisfies(v, &format!(">={since}")) => {
                warn(format!(
                    "a {kind} source needs Claude Code {since} or later (have {v}); left out"
                ));
                None
            }
            Some(_) => Some(entry.clone()),
            None => {
                warn(format!(
                    "a {kind} source needs Claude Code {since} or later; declare the version with --harness to check"
                ));
                Some(entry.clone())
            }
        }
    }
}

/// Every MCP component's runnable config, keyed by server name.
pub fn mcp_servers(ctx: &PluginCtx) -> Map<String, Value> {
    crate::kit::mcp::servers(ctx, |server| Some(mcp::run_config(server)))
}
