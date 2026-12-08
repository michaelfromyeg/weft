//! `weft import --from copilot`: a GitHub Copilot plugin or marketplace back into
//! weft's model.

use serde_json::{Map, Value, json};

use crate::core::diagnostics::Result;
use crate::core::fsx;
use crate::js;
use crate::kit::import::{
    Components, ImportOptions, ImportResult, add_canonical_hooks, description, dir_name,
    from_plugin_root, hook_sources, marketplace, mcp_servers, owner, plugin_source, read_file,
    read_json, run_config_server, scalar_string, subdirs_with,
};
use crate::kit::{Artifact, ArtifactKind};
use crate::path;

/// Copilot's four plugin.json locations, in search order (harness-research.md, Copilot).
const MANIFEST_PATHS: [&[&str]; 4] = [
    &["plugin.json"],
    &[".plugin", "plugin.json"],
    &[".github", "plugin", "plugin.json"],
    &[".claude-plugin", "plugin.json"],
];

/// A manifest `author`/`owner`, which Copilot also allows as a bare name.
fn person(raw: Option<&Value>) -> Option<Value> {
    match raw {
        Some(Value::String(name)) => Some(json!({ "name": name })),
        other => other.cloned(),
    }
}

/// A Copilot tool matcher (on a camelCase event) in Claude's tool names, as Copilot
/// itself maps them for PascalCase events (hooks-configuration, Dec 2026). Only plain
/// alternations are translated.
fn claude_matcher(matcher: &str) -> String {
    if !matcher
        .split('|')
        .all(|t| !t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
    {
        return matcher.to_string();
    }
    let mut tools: Vec<&str> = Vec::new();
    for tool in matcher.split('|') {
        let tool = match tool {
            "bash" | "powershell" => "Bash",
            "view" => "Read",
            "create" => "Write",
            "edit" => "Edit",
            "grep" => "Grep",
            "glob" => "Glob",
            "web_fetch" => "WebFetch",
            "task" => "Agent",
            t => t,
        };
        if !tools.contains(&tool) {
            tools.push(tool);
        }
    }
    tools.join("|")
}

/// A Copilot plugin's hooks (hooks.json or hooks/hooks.json, or what plugin.json's
/// `hooks` names) in the canonical format: Claude Code's event names, one group per
/// handler, `bash` (or `command`) as the command.
fn add_hooks(dir: &str, manifest: &Value, parts: &mut Components) -> Result<()> {
    let sources = hook_sources(
        dir,
        &["hooks.json", "hooks/hooks.json"],
        js::prop(Some(manifest), "hooks"),
        parts,
    );
    let mut events: Map<String, Value> = Map::new();
    for source in &sources {
        let map = if source.wrapped {
            source.value.get("hooks")
        } else {
            Some(&source.value)
        };
        for (event, handlers) in map.and_then(Value::as_object).into_iter().flatten() {
            let found = super::EVENTS
                .iter()
                .find(|(camel, pascal, _)| *camel == event || *pascal == Some(event.as_str()));
            let Some((camel, _, Some(canonical))) = found else {
                parts.warn(format!(
                    "Copilot's {event} hook has no portable event; skipped"
                ));
                continue;
            };
            for handler in handlers.as_array().into_iter().flatten() {
                let kind = handler
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("command");
                let command = ["bash", "command"]
                    .iter()
                    .find_map(|k| handler.get(*k).and_then(Value::as_str))
                    .filter(|_| kind == "command");
                let Some(command) = command else {
                    let only = if handler.get("powershell").is_some() {
                        "only a powershell command"
                    } else {
                        "no command"
                    };
                    parts.warn(format!("a {kind} hook on {event} has {only}, which weft's hooks can't carry; skipped"));
                    continue;
                };
                // Copilot doesn't document where plugin hooks run; a `./` command that
                // names one of the plugin's files means that file.
                let first = command.strip_prefix("./").and_then(|r| r.split(' ').next());
                let in_plugin =
                    first.is_some_and(|f| crate::core::fsx::exists(&path::join2(dir, f)));
                let command = from_plugin_root(command, &[], in_plugin);
                let mut out = Map::new();
                out.insert("type".into(), "command".into());
                out.insert("command".into(), command.into());
                if let Some(t) = handler.get("timeoutSec").or_else(|| handler.get("timeout")) {
                    out.insert("timeout".into(), t.clone());
                }
                let mut group = Map::new();
                if let Some(m) = handler.get("matcher").and_then(Value::as_str) {
                    let m = if event == camel {
                        claude_matcher(m)
                    } else {
                        m.to_string()
                    };
                    group.insert("matcher".into(), m.into());
                }
                group.insert("hooks".into(), json!([out]));
                if let Value::Array(list) = events.entry(*canonical).or_insert_with(|| json!([])) {
                    list.push(Value::Object(group));
                }
            }
        }
    }
    add_canonical_hooks(dir, &events, &[], &sources, "Copilot", parts)
}

fn import_plugin(dir: &str, manifest: &Value, namespace: &str) -> Result<ImportResult> {
    let mut parts = Components::default();
    parts.add_skills(dir)?;
    // Copilot agents are agents/<name>.agent.md.
    parts.add_files(dir, "agents", ".agent.md", "agent", ArtifactKind::Agent)?;
    parts.add_files(dir, "commands", ".md", "command", ArtifactKind::Command)?;
    add_hooks(dir, manifest, &mut parts)?;

    // Prefer a verbatim mcp/<leaf>/server.json (a weft-built plugin carries one); only
    // without an mcp/ dir is it reconstructed from the native run config.
    let mcp_dir = path::join2(dir, "mcp");
    if fsx::exists(&mcp_dir) {
        for leaf in subdirs_with(&mcp_dir, "server.json")? {
            let contents = read_file(&path::join(&[&mcp_dir, &leaf, "server.json"]))?;
            let file = Artifact::new(
                format!("mcp/{leaf}/server.json"),
                contents,
                ArtifactKind::Mcp,
            );
            parts.add_mcp(&leaf, vec![file]);
        }
    } else {
        for (server_name, cfg) in mcp_servers(dir, Some(manifest), "mcp-config.json") {
            let server = run_config_server(namespace, &server_name, &cfg);
            parts.add_mcp_server(&server_name, &server);
        }
    }

    let name = scalar_string(js::prop(Some(manifest), "name")).unwrap_or_else(|| dir_name(dir));
    let version =
        scalar_string(js::prop(Some(manifest), "version")).unwrap_or_else(|| "0.1.0".into());
    let author = person(js::prop(Some(manifest), "author"));
    let owner = owner(author.as_ref(), &name, namespace);
    Ok(parts.into_plugin(&name, version, owner, description(Some(manifest))))
}

fn import_marketplace(dir: &str, manifest: &Value, namespace: &str) -> Result<ImportResult> {
    let name = scalar_string(js::prop(Some(manifest), "name")).unwrap_or_else(|| dir_name(dir));
    let raw_owner = person(js::prop(Some(manifest), "owner"));
    let owner = owner(raw_owner.as_ref(), &name, namespace);
    // The marketplace description nests under `metadata` (top-level is the legacy form).
    let nested = js::prop(js::prop(Some(manifest), "metadata"), "description");
    let description = scalar_string(nested).or_else(|| description(Some(manifest)));
    marketplace(name, owner, description, manifest, plugin_source)
}

/// Reverse-compile a GitHub Copilot plugin or marketplace directory.
pub fn import_copilot(dir: &str, opts: &ImportOptions) -> Result<Option<ImportResult>> {
    let namespace = opts.namespace();
    // `.github/plugin/` is Copilot's marketplace location; `.claude-plugin/` the fallback.
    let catalog = read_json(&path::join(&[dir, ".github", "plugin", "marketplace.json"]))
        .or_else(|| read_json(&path::join(&[dir, ".claude-plugin", "marketplace.json"])));
    if !opts.plugin_only
        && let Some(catalog) = catalog.filter(Value::is_object)
    {
        return import_marketplace(dir, &catalog, namespace).map(Some);
    }

    for segs in MANIFEST_PATHS {
        let mut parts = vec![dir];
        parts.extend_from_slice(segs);
        if let Some(manifest) = read_json(&path::join(&parts)).filter(Value::is_object) {
            return import_plugin(dir, &manifest, namespace).map(Some);
        }
    }

    // No manifest, but a bare plugin layout (skills/ etc.) is still importable.
    if fsx::exists(&path::join2(dir, "skills")) {
        let bare = json!({ "name": "imported-plugin" });
        return import_plugin(dir, &bare, namespace).map(Some);
    }
    Ok(None)
}
