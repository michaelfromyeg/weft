//! Cursor: plugins and marketplaces (`.cursor-plugin/`).

pub mod config;
pub mod import;
pub mod mcp;

use serde_json::{Map, Value, json};

use crate::core::diagnostics::Result;
use crate::kit::{
    Artifact, ArtifactKind, HarnessAdapter, HarnessCompat, InstallMethod, InstallPaths,
    MarketplaceSupport, PluginCtx, ResolvedMarketplace, Scope, author, catalog_plugin, copy_dir,
    copy_file_or_dir, hooks_file, json_file, place_hook,
};
use crate::path;
use crate::schema::{Component, Plugin};

/// Bump on any change to Cursor's plugin or marketplace manifest shape (spec §5).
const TARGET_SCHEMA: &str = "cursor-plugin/2";

pub struct Cursor {
    compat: HarnessCompat,
}

impl Default for Cursor {
    fn default() -> Self {
        Cursor {
            compat: HarnessCompat {
                name: "Cursor",
                version_command: Some("cursor-agent --version"),
                // cursor-agent's date versions, which weft detects: plugins, hooks and
                // `--plugin-dir` verified with 2026.12.04 (docs/harness-research.md).
                range: ">=2026.12.4 <2026.13.0",
                // cursor-agent registers a user-scope marketplace from a git URL and
                // removes it (2026.12.04); installing is in-app only.
                marketplace: Some(MarketplaceSupport::CliRegister {
                    bin: "cursor-agent",
                    add: marketplace_add_args,
                    remove: |name| {
                        ["plugin", "marketplace", "remove", name]
                            .map(String::from)
                            .to_vec()
                    },
                    install_steps: "/plugins in cursor-agent, or Settings -> Plugins",
                }),
            },
        }
    }
}

/// `cursor-agent plugin marketplace add` takes a git URL (it rejects a bare
/// `owner/repo`) and the ref as `--git-ref`, so `owner/repo#ref` becomes
/// `https://github.com/owner/repo.git --git-ref ref`.
fn marketplace_add_args(source: &str) -> Vec<String> {
    let (location, reference) = match source.split_once('#') {
        Some((location, reference)) => (location, Some(reference)),
        None => (source, None),
    };
    let is_owner_repo = !location.contains("://")
        && !location.starts_with("git@")
        && location.split('/').count() == 2;
    let url = if is_owner_repo {
        format!("https://github.com/{location}.git")
    } else {
        location.to_string()
    };
    let mut args = vec!["plugin".into(), "marketplace".into(), "add".into(), url];
    if let Some(reference) = reference.filter(|r| !r.is_empty()) {
        args.extend(["--git-ref".into(), reference.into()]);
    }
    args
}

/// Canonical hook groups as Cursor's plugin hooks: `{event: [{command, timeout?,
/// matcher?}]}` with Cursor's event and tool names. Plugin hooks run from the plugin's
/// install directory with CURSOR_PLUGIN_ROOT pointing at it, so a command's
/// `${CLAUDE_PLUGIN_ROOT}` becomes `${CURSOR_PLUGIN_ROOT}`
/// (docs.grok.com/build/agents-window/hooks, Dec 2026).
fn cursor_events(groups: Vec<(String, Value)>, ctx: &PluginCtx) -> Map<String, Value> {
    let mut events = Map::new();
    for (event, group) in groups {
        let Some(cursor) = config::cursor_event(&event) else {
            ctx.warn(format!("Cursor has no {event} hook event; left out"));
            continue;
        };
        let entries = config::cursor_hook_entries(&event, &group)
            .into_iter()
            .map(|mut entry| {
                if let Some(Value::String(c)) = entry.get_mut("command") {
                    *c = c
                        .replace("${CLAUDE_PLUGIN_ROOT}", "${CURSOR_PLUGIN_ROOT}")
                        .replace("$CLAUDE_PLUGIN_ROOT", "$CURSOR_PLUGIN_ROOT");
                }
                entry
            });
        if let Value::Array(list) = events
            .entry(cursor)
            .or_insert_with(|| Value::Array(Vec::new()))
        {
            list.extend(entries);
        }
    }
    events
}

impl HarnessAdapter for Cursor {
    fn target(&self) -> &'static str {
        "cursor"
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
            Scope::User => path::join2(&crate::core::home(), ".cursor"),
            Scope::Project => path::join2(cwd, ".cursor"),
        };
        InstallPaths {
            plugins: path::join2(&root, "plugins"),
            root,
        }
    }

    /// Cursor loads a user's local plugins from ~/.cursor/plugins/local/<plugin>
    /// (`loadUserLocalPlugins` in cursor-agent 2026.12.04); its marketplaces take only
    /// git URLs, and it has no project-level plugin directory.
    fn install_method(&self, scope: Scope, _cwd: &str) -> InstallMethod {
        match scope {
            Scope::User => InstallMethod::Place {
                plugins: path::join(&[&crate::core::home(), ".cursor", "plugins", "local"]),
            },
            Scope::Project => InstallMethod::Unsupported(
                "Cursor loads local plugins for the user only; use --scope user, or `weft apply --scope project` for a project's config",
            ),
        }
    }

    fn transform(&self, component: &Component, ctx: &PluginCtx) -> Result<Vec<Artifact>> {
        let reference = component.reference();
        let leaf = component.leaf_name();
        match component.kind() {
            // Cursor reads .cursor/skills and .claude/skills; the dir is copied verbatim.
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
        let servers = crate::kit::mcp::servers(ctx, |s| Some(mcp::run_config(s)));
        crate::kit::mcp::warn_user_config(ctx, &servers, "Cursor");
        if !servers.is_empty() {
            manifest.insert("mcpServers".into(), Value::Object(servers));
        }
        ctx.merge_native_manifest(&mut manifest);
        let mut artifacts = vec![Artifact::new(
            ".cursor-plugin/plugin.json",
            json_file(&Value::Object(manifest)),
            ArtifactKind::Manifest,
        )];
        crate::kit::warn_mods_unsupported(ctx, "Cursor")?;
        artifacts.extend(hooks_file(
            ctx,
            |groups| cursor_events(groups, ctx),
            &[("version", json!(1))],
        )?);
        Ok(artifacts)
    }

    fn emit_catalog(&self, marketplace: &ResolvedMarketplace) -> Vec<Artifact> {
        let plugins: Vec<Value> = marketplace
            .entries
            .iter()
            .map(|entry| {
                // Cursor's `source` is a bare repo-root-relative path ("plugins/x"), as
                // in its own example marketplaces.
                let source = entry.source.strip_prefix("./").unwrap_or(&entry.source);
                catalog_plugin(entry, source.to_string())
            })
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
        vec![Artifact::new(
            ".cursor-plugin/marketplace.json",
            json_file(&Value::Object(catalog)),
            ArtifactKind::Catalog,
        )]
    }

    fn importer(&self) -> Option<crate::kit::import::Importer> {
        Some(import::import_cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_github_source_with_a_ref_becomes_a_url_and_git_ref() {
        assert_eq!(
            marketplace_add_args("michaelfromyeg/weft#dogfood/cursor"),
            vec![
                "plugin",
                "marketplace",
                "add",
                "https://github.com/michaelfromyeg/weft.git",
                "--git-ref",
                "dogfood/cursor"
            ]
        );
    }

    #[test]
    fn a_git_url_is_passed_as_is() {
        assert_eq!(
            marketplace_add_args("https://gitlab.example/acme/plugins.git"),
            vec![
                "plugin",
                "marketplace",
                "add",
                "https://gitlab.example/acme/plugins.git"
            ]
        );
    }
}
