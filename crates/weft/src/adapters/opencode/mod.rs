//! OpenCode: a directory convention (`agents/`, `commands/`, `skills/`, `plugins/`) plus
//! an `mcp` block merged into `opencode.json`. OpenCode has no plugin manifest and no
//! marketplace.

pub mod config;
pub mod import;
pub mod mcp;

use serde_json::{Map, Value};

use crate::core::diagnostics::Result;
use crate::kit::{
    Artifact, ArtifactKind, HarnessAdapter, HarnessCompat, InstallMethod, PluginCtx,
    ResolvedMarketplace, Scope, catalog_plugin, copy_dir, copy_file_or_dir, dot_relative,
    insert_opt, json_file, place_passthrough,
};
use crate::schema::{Component, Plugin};

/// Bump on any change to OpenCode's directory convention or `opencode.json` shape
/// (spec §5).
const TARGET_SCHEMA: &str = "opencode/1";

/// OpenCode's CLI and the version range weft's OpenCode formats were verified against:
/// skills, MCP servers (config dir and applied), agents and commands with OpenCode
/// 1.19.6 and 2.6.7 (2026-12-23). Bump the ceiling when re-verified.
pub static COMPAT: HarnessCompat = HarnessCompat {
    name: "OpenCode",
    version_command: Some("opencode --version"),
    range: ">=0.1.0 <3.0.0",
    marketplace: None,
};

pub struct Opencode;

/// An agent or command at `dest`: a Markdown file with the frontmatter OpenCode reads, as
/// `weft apply` writes it, or a directory copied as it is.
fn markdown(
    ctx: &PluginCtx,
    reference: &str,
    dest: &str,
    kind: ArtifactKind,
) -> Result<Vec<Artifact>> {
    let mut files = copy_file_or_dir(ctx, reference, dest, kind)?;
    if ctx.list(reference).is_empty() {
        for file in &mut files {
            let md = String::from_utf8_lossy(&file.contents);
            file.contents = config::opencode_markdown(&md, kind == ArtifactKind::Agent);
        }
    }
    Ok(files)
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
        Some(&COMPAT)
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
            "agent" => markdown(
                ctx,
                reference,
                &format!("agents/{leaf}"),
                ArtifactKind::Agent,
            ),
            "command" => markdown(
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
            // A passthrough is an executable plugin.
            "passthrough" => place_passthrough(ctx, reference, "plugins"),
            // A verbatim provenance copy; the runnable config goes into opencode.json.
            "mcp" => copy_dir(ctx, reference, &format!("mcp/{leaf}"), ArtifactKind::Mcp),
            _ => Ok(Vec::new()),
        }
    }

    /// The plugin's `mcp` block. The build output is a config directory, which OpenCode
    /// loads from `OPENCODE_CONFIG_DIR` (OpenCode 2: with `--standalone`); a server in the plugin is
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
