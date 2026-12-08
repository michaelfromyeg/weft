//! `weft import --from claude`: a Claude plugin or marketplace back into weft's model.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::core::diagnostics::Result;
use crate::js;
use crate::kit::ArtifactKind;
use crate::kit::import::{
    Components, ImportOptions, ImportResult, PluginSource, description, dir_name, marketplace,
    mcp_servers, owner, plugin_source, read_json, run_config_server, scalar_string,
};
use crate::path;

fn import_plugin(dir: &str, manifest: &Value, namespace: &str) -> Result<ImportResult> {
    let mut parts = Components::default();
    parts.add_skills(dir)?;
    parts.add_files(dir, "agents", ".md", "agent", ArtifactKind::Agent)?;
    parts.add_files(dir, "commands", ".md", "command", ArtifactKind::Command)?;
    add_hooks(dir, manifest, &mut parts)?;

    for (server_name, cfg) in mcp_servers(dir, Some(manifest), ".mcp.json") {
        let server = run_config_server(namespace, &server_name, &cfg);
        parts.add_mcp_server(&server_name, &server);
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
    let description = description(Some(manifest));
    let plugin_root = js::prop(js::prop(Some(manifest), "metadata"), "pluginRoot")
        .and_then(Value::as_str)
        .map(String::from);
    marketplace(name, owner, description, manifest, |source| {
        resolve_plugin_root(plugin_source(source)?, plugin_root.as_deref())
    })
}

/// A bare source name (one directory name: no `/`, not `.` or `..`) resolves under
/// `metadata.pluginRoot`; any other source is unaffected (code.claude.com/docs/en/plugins/
/// marketplace-reference, "Bare names under pluginRoot").
fn resolve_plugin_root(source: PluginSource, plugin_root: Option<&str>) -> Option<PluginSource> {
    match (source, plugin_root) {
        (PluginSource::Local(name), Some(root))
            if !name.contains('/') && name != "." && name != ".." =>
        {
            Some(PluginSource::Local(path::join2(root, &name)))
        }
        (source, _) => Some(source),
    }
}

/// A hooks file wraps the event map in a top-level `hooks` key; an inline manifest
/// value is the event map itself.
fn event_map(value: &Value, wrapped: bool) -> Option<&Map<String, Value>> {
    let map = if wrapped { value.get("hooks")? } else { value };
    map.as_object()
}

/// A plugin's hooks: `hooks/hooks.json`, merged with what `plugin.json`'s `hooks` field
/// declares (a `./` path to a hooks file, an inline event map, or an array of either),
/// as Claude Code loads them (code.claude.com/docs/en/plugins-reference). They become one
/// canonical `hooks/hooks.json` component. Other files in `hooks/` (the scripts hook
/// commands run) are kept as hook components, which a build places back in `hooks/`.
fn add_hooks(dir: &str, manifest: &Value, parts: &mut Components) -> Result<()> {
    let hooks_dir = path::join2(dir, "hooks");
    let mut sources: Vec<(String, Value, bool)> = Vec::new();
    let default = path::join2(&hooks_dir, "hooks.json");
    if let Some(file) = read_json(&default) {
        sources.push(("hooks/hooks.json".into(), file, true));
    }
    let declared = match js::prop(Some(manifest), "hooks") {
        Some(Value::Array(items)) => items.clone(),
        Some(Value::Null) | None => Vec::new(),
        Some(one) => vec![one.clone()],
    };
    for item in declared {
        match item {
            Value::String(rel) => {
                let rel = rel.strip_prefix("./").unwrap_or(&rel).to_string();
                match read_json(&path::join2(dir, &rel)) {
                    Some(file) => sources.push((rel, file, true)),
                    None => parts.warn(format!(
                        "hooks file {rel} could not be read; its hooks were not imported"
                    )),
                }
            }
            inline @ Value::Object(_) => sources.push(("plugin.json".into(), inline, false)),
            other => parts.warn(format!(
                "plugin.json hooks entry {} isn't a path or a hooks object; skipped",
                crate::json::to_js_string(&other)
            )),
        }
    }

    let mut merged: Map<String, Value> = Map::new();
    for (origin, value, wrapped) in &sources {
        let Some(events) = event_map(value, *wrapped) else {
            parts.warn(format!("{origin} has no hooks map; skipped"));
            continue;
        };
        for (event, groups) in events {
            for group in groups.as_array().into_iter().flatten() {
                if let Some(group) = command_group(group, event, parts) {
                    let list = merged.entry(event.clone()).or_insert_with(|| json!([]));
                    list.as_array_mut().expect("an array").push(group);
                }
            }
        }
    }
    if !merged.is_empty() {
        warn_unshipped_paths(&merged, parts);
        let file = crate::kit::json_file(&json!({ "hooks": merged }));
        parts.add_file("hook", "hooks/hooks.json".into(), file, ArtifactKind::Hook);
    }

    for f in crate::kit::import::files_with_ext(&hooks_dir, "")? {
        if f == "hooks.json"
            || sources
                .iter()
                .any(|(origin, _, _)| *origin == format!("hooks/{f}"))
        {
            continue;
        }
        parts.add_source_file(
            "hook",
            format!("hooks/{f}"),
            &path::join2(&hooks_dir, &f),
            ArtifactKind::Hook,
        )?;
    }
    Ok(())
}

/// A hook group with only its `command` handlers, which is what weft's hooks format
/// carries; other handler types are reported.
fn command_group(group: &Value, event: &str, parts: &mut Components) -> Option<Value> {
    let handlers = group.get("hooks")?.as_array()?;
    let mut kept = Vec::new();
    for h in handlers {
        if h.get("type").and_then(Value::as_str) == Some("command")
            && h.get("command")
                .and_then(Value::as_str)
                .is_some_and(|c| !c.is_empty())
        {
            kept.push(h.clone());
        } else {
            let kind = h.get("type").map_or("untyped".into(), crate::js::to_string);
            parts.warn(format!(
                "a {kind} hook on {event} isn't a command hook; skipped"
            ));
        }
    }
    if kept.is_empty() {
        return None;
    }
    let mut out = Map::new();
    if let Some(matcher) = group.get("matcher").filter(|m| m.is_string()) {
        out.insert("matcher".into(), matcher.clone());
    }
    out.insert("hooks".into(), Value::Array(kept));
    Some(Value::Object(out))
}

/// Hook commands that run plugin files outside `hooks/`, which weft doesn't ship.
fn warn_unshipped_paths(events: &Map<String, Value>, parts: &mut Components) {
    static PLUGIN_PATH: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\$\{CLAUDE_PLUGIN_ROOT\}"?/([^\s"']+)"#).unwrap());
    let mut seen: Vec<String> = Vec::new();
    for groups in events.values() {
        for handler in groups
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|g| g.get("hooks")?.as_array())
            .flatten()
        {
            let mut texts: Vec<&str> = handler
                .get("command")
                .and_then(Value::as_str)
                .into_iter()
                .collect();
            texts.extend(
                handler
                    .get("args")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            );
            for text in texts {
                for caps in PLUGIN_PATH.captures_iter(text) {
                    let rel = caps[1].to_string();
                    if !rel.starts_with("hooks/") && !seen.contains(&rel) {
                        seen.push(rel);
                    }
                }
            }
        }
    }
    for rel in seen {
        parts.warn(format!(
            "a hook runs ${{CLAUDE_PLUGIN_ROOT}}/{rel}, which weft only ships from hooks/; move it there"
        ));
    }
}

/// Reverse-compile a Claude plugin or marketplace directory.
pub fn import_claude(dir: &str, opts: &ImportOptions) -> Result<Option<ImportResult>> {
    let namespace = opts.namespace();
    let catalog = read_json(&path::join(&[dir, ".claude-plugin", "marketplace.json"]));
    if !opts.plugin_only
        && let Some(catalog) = catalog.filter(Value::is_object)
    {
        return import_marketplace(dir, &catalog, namespace).map(Some);
    }

    let manifest = read_json(&path::join(&[dir, ".claude-plugin", "plugin.json"]))
        .or_else(|| read_json(&path::join2(dir, "plugin.json")));
    if let Some(manifest) = manifest.filter(Value::is_object) {
        return import_plugin(dir, &manifest, namespace).map(Some);
    }

    // No manifest, but a bare plugin layout (skills/ etc.) is still importable.
    if crate::core::fsx::exists(&path::join2(dir, "skills")) {
        let bare = serde_json::json!({ "name": "imported-plugin" });
        return import_plugin(dir, &bare, namespace).map(Some);
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_name_resolves_under_plugin_root() {
        assert_eq!(
            resolve_plugin_root(PluginSource::Local("formatter".into()), Some("./plugins")),
            Some(PluginSource::Local("plugins/formatter".into()))
        );
    }

    #[test]
    fn a_dot_slash_path_ignores_plugin_root() {
        assert_eq!(
            resolve_plugin_root(
                PluginSource::Local("./tools/linter".into()),
                Some("./plugins")
            ),
            Some(PluginSource::Local("./tools/linter".into()))
        );
    }

    #[test]
    fn a_path_with_a_slash_is_not_a_bare_name() {
        assert_eq!(
            resolve_plugin_root(PluginSource::Local("team/fmt".into()), Some("./plugins")),
            Some(PluginSource::Local("team/fmt".into()))
        );
    }

    #[test]
    fn a_prompt_hook_is_dropped_from_its_group() {
        let mut parts = Components::default();
        let group = json!({ "matcher": "Bash", "hooks": [
            { "type": "prompt", "prompt": "ok?" },
            { "type": "command", "command": "guard" }
        ] });
        assert_eq!(
            command_group(&group, "PreToolUse", &mut parts),
            Some(
                json!({ "matcher": "Bash", "hooks": [{ "type": "command", "command": "guard" }] })
            )
        );
    }
}
