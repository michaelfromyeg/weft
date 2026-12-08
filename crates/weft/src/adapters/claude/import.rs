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

/// A path the manifest lists, when it stays inside the plugin.
fn inside_plugin(rel: &str, parts: &mut Components) -> bool {
    let escapes = rel == ".." || rel.starts_with("../") || path::is_absolute(rel);
    if escapes {
        parts.warn(format!("{rel} is outside the plugin directory; skipped"));
    }
    !escapes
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
/// name. They become one canonical `hooks/hooks.json` component. The files the hooks
/// run come along: the rest of `hooks/`, and any other plugin file a command reaches
/// through `${CLAUDE_PLUGIN_ROOT}` (with the directory it is in, for the helpers it
/// may source).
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
                let rel = path::normalize(rel.strip_prefix("./").unwrap_or(&rel));
                if rel == "hooks/hooks.json" {
                    continue;
                }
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
    let mut modules: Vec<String> = Vec::new();
    for (origin, value, wrapped) in &sources {
        // A hooks file's mod modules are relative to the file.
        let listed = value
            .get("modules")
            .and_then(Value::as_array)
            .filter(|_| *wrapped);
        for m in listed.into_iter().flatten().filter_map(Value::as_str) {
            let rel = path::normalize(&path::join2(&path::dirname(origin), m));
            if !modules.contains(&rel) {
                modules.push(rel);
            }
        }
        match event_map(value, *wrapped) {
            Some(events) => add_events(events, &mut merged, parts),
            None if listed.is_some() => {}
            None => parts.warn(format!("{origin} has no hooks map; skipped")),
        }
    }
    if let Some(Value::Object(entry_events)) = js::prop(Some(manifest), "entryHooks") {
        let mut replaced = Map::new();
        add_events(entry_events, &mut replaced, parts);
        merged.extend(replaced);
    }
    if !merged.is_empty() || !modules.is_empty() {
        let mut file = Map::new();
        if !merged.is_empty() {
            file.insert("hooks".into(), Value::Object(merged.clone()));
        }
        if !modules.is_empty() {
            let from_hooks: Vec<Value> = modules
                .iter()
                .map(|m| format!("./{}", path::relative("hooks", m)).into())
                .collect();
            file.insert("modules".into(), Value::Array(from_hooks));
        }
        let file = crate::kit::json_file(&Value::Object(file));
        parts.add_file("hook", "hooks/hooks.json".into(), file, ArtifactKind::Hook);
    }

    for sub in crate::kit::import::subdirs(&hooks_dir)? {
        parts.add_source_dir("hook", dir, &format!("hooks/{sub}"), ArtifactKind::Hook)?;
    }
    for f in crate::kit::import::files_with_ext(&hooks_dir, "")? {
        let rel = format!("hooks/{f}");
        if f == "hooks.json" || sources.iter().any(|(origin, _, _)| *origin == rel) {
            continue;
        }
        let abs = path::join2(&hooks_dir, &f);
        if f.ends_with(".json") && read_json(&abs).is_some_and(|v| v.get("hooks").is_some()) {
            parts.warn(format!(
                "{rel} is a hooks file Claude Code doesn't load (another harness's, say); skipped, since weft writes each harness's hooks from hooks/hooks.json"
            ));
            continue;
        }
        parts.add_source_file("hook", rel, &abs, ArtifactKind::Hook)?;
    }
    for rel in plugin_paths(&merged).into_iter().chain(modules) {
        ship_hook_path(dir, &rel, parts)?;
    }
    Ok(())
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

/// Ship a plugin file a hook command reaches, unless an imported component already
/// carries it: the directory it is in (scripts often source their neighbours), or the
/// file alone at the plugin root.
fn ship_hook_path(dir: &str, rel: &str, parts: &mut Components) -> Result<()> {
    if !inside_plugin(rel, parts) || parts.has_file_at(rel) {
        return Ok(());
    }
    let abs = path::join2(dir, rel);
    if !crate::core::fsx::exists(&abs) {
        parts.warn(format!(
            "a hook runs ${{CLAUDE_PLUGIN_ROOT}}/{rel}, which isn't in the plugin"
        ));
        return Ok(());
    }
    let parent = path::dirname(rel);
    if crate::kit::import::is_dir(&abs) {
        parts.add_source_dir("hook", dir, rel, ArtifactKind::Hook)
    } else if parent == "." || parent.is_empty() {
        parts.add_source_file("hook", rel.to_string(), &abs, ArtifactKind::Hook)
    } else if !parts.has_file_at(&parent) {
        parts.add_source_dir("hook", dir, &parent, ArtifactKind::Hook)
    } else {
        parts.add_source_file("hook", rel.to_string(), &abs, ArtifactKind::Hook)
    }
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

/// The plugin files hook commands reach through `${CLAUDE_PLUGIN_ROOT}`, in order.
fn plugin_paths(events: &Map<String, Value>) -> Vec<String> {
    static PLUGIN_PATH: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\$\{?CLAUDE_PLUGIN_ROOT\}?"?/([^\s"';|&)]+)"#).unwrap());
    let mut seen: Vec<String> = Vec::new();
    for groups in events.values() {
        for handler in groups
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|g| g.get("hooks")?.as_array())
            .flatten()
        {
            let mut texts: Vec<&str> = ["command", "powershell"]
                .iter()
                .filter_map(|k| handler.get(*k).and_then(Value::as_str))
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
                    let rel = path::normalize(&caps[1]);
                    if !seen.contains(&rel) {
                        seen.push(rel);
                    }
                }
            }
        }
    }
    seen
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
    fn plugin_paths_reads_quoted_and_bare_plugin_root_paths() {
        let events = json!({ "SessionStart": [{ "hooks": [
            { "type": "command", "command": "sh \"${CLAUDE_PLUGIN_ROOT}/scripts/a.sh\" x" },
            { "type": "command", "command": "$CLAUDE_PLUGIN_ROOT/bin/b|tee", "powershell": "& ${CLAUDE_PLUGIN_ROOT}/hooks/c.ps1" }
        ] }] });
        assert_eq!(
            plugin_paths(events.as_object().unwrap()),
            vec!["scripts/a.sh", "bin/b", "hooks/c.ps1"]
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
