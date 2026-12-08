//! `weft import --from cursor`: a Cursor plugin or marketplace back into weft's model.

use serde_json::{Map, Value, json};

use super::config;
use crate::core::diagnostics::Result;
use crate::core::fsx;
use crate::js;
use crate::kit::ArtifactKind;
use crate::kit::import::{
    Components, ImportOptions, ImportResult, add_canonical_hooks, copy_tree, description, dir_name,
    from_plugin_root, hook_sources, marketplace, mcp_servers, owner, plugin_source, read_json,
    run_config_server, scalar_string, subdirs_with,
};
use crate::path;

/// A Cursor plugin's hooks (hooks/hooks.json, or what plugin.json's `hooks` names) in
/// the canonical format: Claude Code's event and tool names, one group per entry, and
/// commands that reach the plugin through `${CLAUDE_PLUGIN_ROOT}` (Cursor runs plugin
/// hooks from the plugin's directory, with CURSOR_PLUGIN_ROOT set to it;
/// docs.grok.com/build/agents-window/hooks, Dec 2026).
fn add_hooks(dir: &str, manifest: &Value, parts: &mut Components) -> Result<()> {
    let sources = hook_sources(
        dir,
        &["hooks/hooks.json"],
        js::prop(Some(manifest), "hooks"),
        parts,
    );
    let mut events: Map<String, Value> = Map::new();
    let mut dropped: Vec<String> = Vec::new();
    for source in &sources {
        let map = if source.wrapped {
            source.value.get("hooks")
        } else {
            Some(&source.value)
        };
        for (event, entries) in map.and_then(Value::as_object).into_iter().flatten() {
            let Some(canonical) = config::canonical_event(event) else {
                parts.warn(format!(
                    "Cursor's {event} hook has no portable event; skipped"
                ));
                continue;
            };
            for entry in entries.as_array().into_iter().flatten() {
                let kind = entry
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("command");
                let Some(command) = entry
                    .get("command")
                    .and_then(Value::as_str)
                    .filter(|_| kind == "command")
                else {
                    parts.warn(format!(
                        "a {kind} hook on {event} isn't a command hook; skipped"
                    ));
                    continue;
                };
                let mut handler = Map::new();
                handler.insert("type".into(), "command".into());
                let command =
                    from_plugin_root(command, &["CURSOR_PLUGIN_ROOT", "CLAUDE_PLUGIN_ROOT"], true);
                handler.insert("command".into(), command.into());
                if let Some(t) = entry.get("timeout").filter(|t| t.is_number()) {
                    handler.insert("timeout".into(), t.clone());
                }
                for key in entry.as_object().into_iter().flatten().map(|(k, _)| k) {
                    if !["type", "command", "timeout", "matcher"].contains(&key.as_str())
                        && !dropped.contains(key)
                    {
                        parts.warn(format!(
                            "Cursor's hook field {key} has no portable equivalent; dropped"
                        ));
                        dropped.push(key.clone());
                    }
                }
                let mut group = Map::new();
                if let Some(m) = entry.get("matcher").and_then(Value::as_str) {
                    group.insert("matcher".into(), config::claude_matcher(m).into());
                }
                group.insert("hooks".into(), json!([handler]));
                if let Value::Array(list) = events.entry(canonical).or_insert_with(|| json!([])) {
                    list.push(Value::Object(group));
                }
            }
        }
    }
    add_canonical_hooks(dir, &events, &[], &sources, "Cursor", parts)
}

fn import_plugin(dir: &str, manifest: &Value, namespace: &str) -> Result<ImportResult> {
    let mut parts = Components::default();
    parts.add_skills(dir)?;
    parts.add_files(dir, "agents", ".md", "agent", ArtifactKind::Agent)?;
    parts.add_files(dir, "commands", ".md", "command", ArtifactKind::Command)?;
    add_hooks(dir, manifest, &mut parts)?;

    // Prefer a verbatim mcp/<leaf>/ (a weft-built plugin keeps it); only without one is
    // server.json reconstructed from the native `mcpServers` config.
    let mcp_root = path::join2(dir, "mcp");
    let verbatim = subdirs_with(&mcp_root, "server.json")?;
    if !verbatim.is_empty() {
        for leaf in verbatim {
            let files = copy_tree(
                &path::join2(&mcp_root, &leaf),
                &format!("mcp/{leaf}"),
                ArtifactKind::Mcp,
            )?;
            parts.add_mcp(&leaf, files);
        }
    } else {
        for (server_name, cfg) in mcp_servers(dir, Some(manifest), "mcp.json") {
            let server = run_config_server(namespace, &server_name, &cfg);
            parts.add_mcp_server(&server_name, &server);
        }
    }

    let name = scalar_string(js::prop(Some(manifest), "name")).unwrap_or_else(|| dir_name(dir));
    let version =
        scalar_string(js::prop(Some(manifest), "version")).unwrap_or_else(|| "0.1.0".into());
    let owner = owner(js::prop(Some(manifest), "author"), &name, namespace);
    Ok(parts.into_plugin(&name, version, owner, description(Some(manifest))))
}

fn import_marketplace(dir: &str, manifest: &Value, namespace: &str) -> Result<ImportResult> {
    let name = scalar_string(js::prop(Some(manifest), "name")).unwrap_or_else(|| dir_name(dir));
    let owner = owner(js::prop(Some(manifest), "owner"), &name, namespace);
    // The marketplace description nests under `metadata` (top-level is the legacy form).
    let nested = js::prop(js::prop(Some(manifest), "metadata"), "description");
    let description = scalar_string(nested).or_else(|| description(Some(manifest)));
    marketplace(name, owner, description, manifest, plugin_source)
}

/// Reverse-compile a Cursor plugin or marketplace directory.
pub fn import_cursor(dir: &str, opts: &ImportOptions) -> Result<Option<ImportResult>> {
    let namespace = opts.namespace();
    let catalog = read_json(&path::join(&[dir, ".cursor-plugin", "marketplace.json"]));
    if !opts.plugin_only
        && let Some(catalog) = catalog.filter(Value::is_object)
    {
        return import_marketplace(dir, &catalog, namespace).map(Some);
    }

    let manifest = read_json(&path::join(&[dir, ".cursor-plugin", "plugin.json"]))
        .or_else(|| read_json(&path::join2(dir, "plugin.json")));
    if let Some(manifest) = manifest.filter(Value::is_object) {
        return import_plugin(dir, &manifest, namespace).map(Some);
    }

    // No manifest, but a bare plugin layout (skills/ etc.) is still importable.
    if fsx::exists(&path::join2(dir, "skills")) {
        let bare = json!({ "name": "imported-plugin" });
        return import_plugin(dir, &bare, namespace).map(Some);
    }
    Ok(None)
}
