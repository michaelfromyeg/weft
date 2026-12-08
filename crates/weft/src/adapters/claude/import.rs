//! `weft import --from claude`: a Claude plugin or marketplace back into weft's model.

use serde_json::{Map, Value, json};

use crate::core::diagnostics::Result;
use crate::js;
use crate::kit::ArtifactKind;
use crate::kit::import::{
    Components, ImportOptions, ImportResult, PluginSource, add_canonical_hooks, command_group,
    description, dir_name, hook_sources, inside_plugin, marketplace, mcp_servers, owner,
    plugin_source, read_json, run_config_server, scalar_string,
};
use crate::path;

/// The plugin-root-relative paths a manifest component field lists (a string or an
/// array of them), `./` dropped; `None` when the field isn't set.
fn component_paths(manifest: &Value, key: &str) -> Option<Vec<String>> {
    let clean = |p: &str| {
        let p = p.strip_prefix("./").unwrap_or(p).trim_end_matches('/');
        if p.is_empty() {
            ".".to_string()
        } else {
            path::normalize(p)
        }
    };
    match js::prop(Some(manifest), key)? {
        Value::String(s) => Some(vec![clean(s)]),
        Value::Array(items) => Some(items.iter().filter_map(Value::as_str).map(clean).collect()),
        _ => None,
    }
}

const COMPONENT_FIELDS: [&str; 6] = [
    "commands",
    "agents",
    "skills",
    "hooks",
    "outputStyles",
    "themes",
];

/// The manifest Claude Code loads for a marketplace's plugin (code.claude.com/docs/en/
/// plugins/marketplace-reference, "How an entry combines with plugin.json"): without a
/// `plugin.json` the entry is the manifest; with one, `plugin.json` is, and (unless
/// `strict: false`) the entry's component fields are appended, its `hooks` replacing
/// the manifest's per event.
fn effective_manifest(
    plugin_json: Option<Value>,
    entry: Option<&Value>,
    parts: &mut Components,
) -> Value {
    let Some(entry) = entry else {
        return plugin_json.unwrap_or_else(|| json!({}));
    };
    let Some(Value::Object(mut manifest)) = plugin_json else {
        return entry.clone();
    };
    let declared: Vec<&str> = COMPONENT_FIELDS
        .into_iter()
        .filter(|k| js::prop(Some(entry), k).is_some_and(|v| !v.is_null()))
        .collect();
    if declared.is_empty() {
        return Value::Object(manifest);
    }
    if entry.get("strict") == Some(&Value::Bool(false)) {
        parts.warn(format!(
            "both plugin.json and its strict: false marketplace entry declare components ({}), which Claude Code refuses to load; imported plugin.json's",
            declared.join(", ")
        ));
        return Value::Object(manifest);
    }
    for key in declared {
        let added = js::prop(Some(entry), key).cloned().unwrap_or(Value::Null);
        if key == "hooks" {
            manifest.insert("entryHooks".into(), added);
            continue;
        }
        let mut list = match manifest.remove(key) {
            Some(Value::Array(items)) => items,
            Some(Value::Null) | None => Vec::new(),
            Some(one) => vec![one],
        };
        match added {
            Value::Array(items) => list.extend(items),
            one => list.push(one),
        }
        manifest.insert(key.into(), Value::Array(list));
    }
    Value::Object(manifest)
}

/// Single-file components (`agents`, `commands`): the manifest's paths, each a
/// Markdown file or a directory of them, which replace the default directory.
fn add_markdown_components(
    dir: &str,
    manifest: &Value,
    field: &str,
    key: &str,
    kind: ArtifactKind,
    parts: &mut Components,
) -> Result<()> {
    let rels = component_paths(manifest, field).unwrap_or_else(|| vec![field.to_string()]);
    for rel in rels {
        if !inside_plugin(&rel, parts) {
            continue;
        }
        let abs = path::join2(dir, &rel);
        if crate::kit::import::is_dir(&abs) {
            parts.add_files(dir, &rel, ".md", key, kind)?;
        } else if crate::core::fsx::exists(&abs) && !parts.has(key, &rel) {
            parts.add_source_file(key, rel, &abs, kind)?;
        }
    }
    Ok(())
}

/// Claude plugin features weft has no component for: a manifest field, or the default
/// file or directory that declares the same thing (code.claude.com/docs/en/
/// plugins-reference, Dec 2026).
const UNSUPPORTED: [(&str, Option<&str>, &str); 8] = [
    ("lspServers", Some(".lsp.json"), "LSP servers"),
    ("outputStyles", Some("output-styles"), "output styles"),
    ("workflows", Some("workflows"), "workflows"),
    ("experimental", None, "experimental themes and monitors"),
    ("channels", None, "channels"),
    ("types", None, "mod type declarations"),
    ("monitors", Some("monitors"), "monitors"),
    ("bin", Some("bin"), "executables added to PATH (bin/)"),
];

fn warn_unsupported(dir: &str, manifest: &Value, parts: &mut Components) {
    for (field, default, what) in UNSUPPORTED {
        let declared = js::prop(Some(manifest), field).is_some_and(|v| !v.is_null());
        let present = default.is_some_and(|d| crate::core::fsx::exists(&path::join2(dir, d)));
        if declared || present {
            parts.warn(format!(
                "the plugin's {what} have no weft equivalent; not imported"
            ));
        }
    }
}

fn import_plugin(dir: &str, opts: &ImportOptions) -> Result<Option<ImportResult>> {
    let namespace = opts.namespace();
    let plugin_json = read_json(&path::join(&[dir, ".claude-plugin", "plugin.json"]))
        .or_else(|| read_json(&path::join2(dir, "plugin.json")))
        .filter(Value::is_object);
    let has_layout = ["skills", "commands", "agents", "hooks"]
        .iter()
        .any(|d| crate::core::fsx::exists(&path::join2(dir, d)));
    let bare = plugin_json.is_none() && opts.entry.is_none();
    if bare && !has_layout {
        return Ok(None);
    }
    let mut parts = Components::default();
    let manifest = effective_manifest(plugin_json, opts.entry.as_ref(), &mut parts);
    warn_unsupported(dir, &manifest, &mut parts);
    // Values the user is asked for when enabling the plugin, which its MCP servers and
    // hooks read as ${user_config.KEY}: Claude Code's own, so passed through for it.
    if let Some(user_config) = js::prop(Some(&manifest), "userConfig").filter(|v| v.is_object()) {
        parts.add_native("claude", "userConfig", user_config.clone());
    }

    // A marketplace-root entry that lists skills loads only those; otherwise listed
    // skills add to the default directory (plugins-reference, "How each key combines").
    let listed = component_paths(&manifest, "skills");
    if !(opts.entry_at_root && listed.is_some()) {
        parts.add_skills(dir)?;
    }
    for rel in listed.unwrap_or_default() {
        if inside_plugin(&rel, &mut parts) {
            parts.add_skills_at(dir, &rel)?;
        }
    }
    add_markdown_components(
        dir,
        &manifest,
        "agents",
        "agent",
        ArtifactKind::Agent,
        &mut parts,
    )?;
    add_markdown_components(
        dir,
        &manifest,
        "commands",
        "command",
        ArtifactKind::Command,
        &mut parts,
    )?;
    add_hooks(dir, &manifest, &mut parts)?;

    // The default `.mcp.json` loads first and the manifest's `mcpServers` merge into it.
    let mut servers = mcp_servers(dir, None, ".mcp.json");
    if js::prop(Some(&manifest), "mcpServers").is_some() {
        for (name, cfg) in mcp_servers(dir, Some(&manifest), ".mcp.json") {
            servers.retain(|(n, _)| *n != name);
            servers.push((name, cfg));
        }
    }
    for (server_name, cfg) in servers {
        let server = run_config_server(namespace, &server_name, &cfg);
        parts.add_mcp_server(&server_name, &server);
    }

    if parts.is_empty() {
        parts.warn("the plugin has no components Claude Code would load");
    }
    // A marketplace knows its plugins by the entry's name (several entries can share
    // one plugin.json name, as a monorepo's often do).
    let name = scalar_string(js::prop(opts.entry.as_ref(), "name"))
        .or_else(|| scalar_string(js::prop(Some(&manifest), "name")))
        .unwrap_or_else(|| {
            if bare {
                "imported-plugin".into()
            } else {
                dir_name(dir)
            }
        });
    let version =
        scalar_string(js::prop(Some(&manifest), "version")).unwrap_or_else(|| "0.1.0".into());
    let owner = owner(js::prop(Some(&manifest), "author"), &name, namespace);
    Ok(Some(parts.into_plugin(
        &name,
        version,
        owner,
        description(Some(&manifest)),
    )))
}

fn import_marketplace(dir: &str, manifest: &Value, namespace: &str) -> Result<ImportResult> {
    let name = scalar_string(js::prop(Some(manifest), "name")).unwrap_or_else(|| dir_name(dir));
    let owner = owner(js::prop(Some(manifest), "owner"), &name, namespace);
    let description = description(Some(manifest));
    let plugin_root = js::prop(js::prop(Some(manifest), "metadata"), "pluginRoot")
        .and_then(Value::as_str)
        .map(String::from);
    marketplace(
        name,
        owner,
        description,
        manifest,
        |source| match plugin_source(source) {
            Some(found) => resolve_plugin_root(found, plugin_root.as_deref()),
            // Sources weft can't fetch: one that runs a local command to find the plugin,
            // or a zip archive (marketplace-reference, "Plugin sources").
            None => {
                let kind = js::prop(source, "source").and_then(Value::as_str);
                matches!(kind, Some("command" | "archive"))
                    .then_some(PluginSource::Native("claude"))
            }
        },
    )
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

/// A plugin's hooks: `hooks/hooks.json`, merged with what the manifest's `hooks` field
/// declares (a `./` path to a hooks file, an inline event map, or an array of either),
/// as Claude Code loads them (code.claude.com/docs/en/plugins-reference); a marketplace
/// entry's inline hooks (`entryHooks`) then replace the matchers of the events they
/// name. They become one canonical `hooks/hooks.json` component, with the files the
/// hooks run (see `add_canonical_hooks`).
fn add_hooks(dir: &str, manifest: &Value, parts: &mut Components) -> Result<()> {
    let sources = hook_sources(
        dir,
        &["hooks/hooks.json"],
        js::prop(Some(manifest), "hooks"),
        parts,
    );
    let mut merged: Map<String, Value> = Map::new();
    let mut modules: Vec<String> = Vec::new();
    for source in &sources {
        // A hooks file's mod modules are relative to the file.
        let listed = source
            .value
            .get("modules")
            .and_then(Value::as_array)
            .filter(|_| source.wrapped);
        for m in listed.into_iter().flatten().filter_map(Value::as_str) {
            let rel = path::normalize(&path::join2(&path::dirname(&source.origin), m));
            if !modules.contains(&rel) {
                modules.push(rel);
            }
        }
        match event_map(&source.value, source.wrapped) {
            Some(events) => add_events(events, &mut merged, parts),
            None if listed.is_some() => {}
            None => parts.warn(format!("{} has no hooks map; skipped", source.origin)),
        }
    }
    if let Some(Value::Object(entry_events)) = js::prop(Some(manifest), "entryHooks") {
        let mut replaced = Map::new();
        add_events(entry_events, &mut replaced, parts);
        merged.extend(replaced);
    }
    add_canonical_hooks(dir, &merged, &modules, &sources, "Claude Code", parts)
}

fn add_events(
    events: &Map<String, Value>,
    merged: &mut Map<String, Value>,
    parts: &mut Components,
) {
    for (event, groups) in events {
        for group in groups.as_array().into_iter().flatten() {
            if let Some(group) = command_group(group, event, parts) {
                let list = merged.entry(event.clone()).or_insert_with(|| json!([]));
                list.as_array_mut().expect("an array").push(group);
            }
        }
    }
}

/// Reverse-compile a Claude plugin or marketplace directory.
pub fn import_claude(dir: &str, opts: &ImportOptions) -> Result<Option<ImportResult>> {
    let catalog = read_json(&path::join(&[dir, ".claude-plugin", "marketplace.json"]));
    if !opts.plugin_only
        && let Some(catalog) = catalog.filter(Value::is_object)
    {
        return import_marketplace(dir, &catalog, opts.namespace()).map(Some);
    }
    import_plugin(dir, opts)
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
    fn a_strict_entry_adds_its_components_to_plugin_json() {
        let mut parts = Components::default();
        let manifest = effective_manifest(
            Some(json!({ "name": "p", "skills": "./extra" })),
            Some(&json!({ "name": "p", "skills": ["./more"], "commands": "./cmds" })),
            &mut parts,
        );
        assert_eq!(
            manifest,
            json!({ "name": "p", "skills": ["./extra", "./more"], "commands": ["./cmds"] })
        );
    }

    #[test]
    fn a_non_strict_entry_with_components_beside_plugin_json_keeps_plugin_json() {
        let mut parts = Components::default();
        let manifest = effective_manifest(
            Some(json!({ "name": "p" })),
            Some(&json!({ "strict": false, "skills": ["./more"] })),
            &mut parts,
        );
        assert_eq!(manifest, json!({ "name": "p" }));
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
