//! OpenCode: a directory convention (`agents/`, `commands/`, `skills/`, `plugins/`) plus
//! an `mcp` block merged into `opencode.json`. OpenCode has no plugin manifest and no
//! marketplace.

pub mod config;
pub mod import;
pub mod mcp;

use serde_json::{Map, Value};

use crate::core::diagnostics::Result;
use crate::kit::{
    Artifact, ArtifactKind, HarnessAdapter, HarnessCompat, InstallMethod, InstallPaths, PluginCtx,
    ResolvedMarketplace, Scope, catalog_plugin, copy_dir, copy_file_or_dir, dot_relative,
    insert_opt, json_file,
};
use crate::path;
use crate::schema::{Component, Plugin};

/// Bump on any change to OpenCode's directory convention or `opencode.json` shape
/// (spec §5).
const TARGET_SCHEMA: &str = "opencode/1";

/// OpenCode's CLI and the version range weft's OpenCode formats were verified against:
/// skills, MCP servers (config dir and applied), agents and commands with OpenCode
/// 1.19.6 (2026-12-09). Bump the ceiling when re-verified.
pub const OPENCODE_CLI_VERSION_COMMAND: &str = "opencode --version";
pub const OPENCODE_CLI_RANGE: &str = ">=0.1.0 <1.20.0";

pub struct Opencode {
    compat: HarnessCompat,
}

impl Default for Opencode {
    fn default() -> Self {
        Opencode {
            compat: HarnessCompat {
                name: "OpenCode",
                version_command: Some(OPENCODE_CLI_VERSION_COMMAND),
                range: OPENCODE_CLI_RANGE,
                marketplace: None,
            },
        }
    }
}

impl HarnessAdapter for Opencode {
    fn target(&self) -> &'static str {
        "opencode"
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

    /// User config lives under XDG `~/.config/opencode`, project config under
    /// `<cwd>/.opencode`.
    fn detect(&self, scope: Scope, cwd: &str) -> InstallPaths {
        let root = match scope {
            Scope::User => path::join2(&crate::core::home(), ".config/opencode"),
            Scope::Project => path::join2(cwd, ".opencode"),
        };
        InstallPaths {
            plugins: path::join2(&root, "plugins"),
            root,
        }
    }

    /// OpenCode has no plugins to install into: `weft apply` writes a plugin into its
    /// config instead.
    fn install_method(&self, _scope: Scope, _cwd: &str) -> InstallMethod {
        InstallMethod::Unsupported(
            "OpenCode has no plugins to install; use `weft apply`, which writes the plugin into OpenCode's config",
        )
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
            // OpenCode has no command hooks (its plugins are JavaScript modules), so
            // neither the hooks nor the files they run have a place.
            "hook" if reference.ends_with(".json") => {
                ctx.warn("OpenCode has no command hooks (its plugins are JavaScript modules); hooks left out");
                Ok(Vec::new())
            }
            "hook" => Ok(Vec::new()),
            // A passthrough is an executable plugin in plugins/, placed disabled (spec §11).
            "passthrough" => Ok(vec![Artifact {
                passthrough: true,
                executable: ctx.is_executable(reference),
                ..Artifact::new(
                    format!("plugins/{}", path::basename(reference)),
                    ctx.read(reference)?,
                    ArtifactKind::Hook,
                )
            }]),
            // A verbatim provenance copy; the runnable config goes into opencode.json.
            "mcp" => copy_dir(ctx, reference, &format!("mcp/{leaf}"), ArtifactKind::Mcp),
            _ => Ok(Vec::new()),
        }
    }

    /// The plugin's `mcp` block. The build output is a config directory, which OpenCode
    /// loads from `OPENCODE_CONFIG_DIR` (OpenCode 1.19.6); a server in the plugin is
    /// reached through that variable, since OpenCode doesn't set ${CLAUDE_PLUGIN_ROOT}
    /// and substitutes `{env:...}` anywhere in its config.
    fn emit_manifest(&self, _plugin: &Plugin, ctx: &PluginCtx) -> Result<Vec<Artifact>> {
        let servers = crate::kit::mcp::servers(ctx, |server| {
            mcp::run_config(server).map(|mut config| {
                crate::kit::config::replace_plugin_root(&mut config, "{env:OPENCODE_CONFIG_DIR}");
                config
            })
        });
        crate::kit::mcp::warn_user_config(ctx, &servers, "OpenCode");
        // OpenCode plugins have no manifest; native.opencode goes into the opencode.json
        // the plugin's config directory holds.
        let mut config = Map::new();
        if !servers.is_empty() {
            config.insert("mcp".into(), Value::Object(servers));
        }
        ctx.merge_native_manifest(&mut config);
        if config.is_empty() {
            return Ok(Vec::new());
        }
        Ok(vec![Artifact::new(
            "opencode.json",
            json_file(&Value::Object(config)),
            ArtifactKind::Manifest,
        )])
    }

    /// OpenCode reads no catalog, so this is a weft-only index that keeps the build
    /// output inspectable.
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
            serde_json::to_value(&marketplace.owner).expect("an owner serializes"),
        );
        catalog.insert("plugins".into(), Value::Array(plugins));
        insert_opt(
            &mut catalog,
            "description",
            marketplace.description.as_deref(),
        );
        vec![Artifact::new(
            "weft-marketplace.json",
            json_file(&Value::Object(catalog)),
            ArtifactKind::Catalog,
        )]
    }

    fn importer(&self) -> Option<crate::kit::import::Importer> {
        Some(import::import_opencode)
    }
}
