//! Importing hooks: the hooks files a native plugin declares, rewritten into one
//! canonical `hooks/hooks.json`, and the plugin files their commands run.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use super::{Components, files_with_ext, is_dir, read_json, subdirs};
use crate::core::diagnostics::Result;
use crate::kit::ArtifactKind;
use crate::path;

/// A hooks file a native plugin declares (or the inline hooks its manifest holds).
pub struct HookSource {
    /// Its plugin-relative path, or `plugin.json` for an inline value.
    pub origin: String,
    pub value: Value,
    /// Whether the event map sits under a top-level `hooks` key (a file) rather than
    /// being the value itself (inline, in Claude Code's manifest).
    pub wrapped: bool,
}

impl HookSource {
    /// Its map from event to hook entries, `None` when it has none.
    pub fn events(&self) -> Option<&Map<String, Value>> {
        let map = if self.wrapped {
            self.value.get("hooks")?
        } else {
            &self.value
        };
        map.as_object()
    }
}

/// A plugin's hooks files: the first of `defaults` that exists, then each entry of the
/// manifest's `hooks` field (a path, an inline value, or an array of either).
pub fn hook_sources(
    dir: &str,
    defaults: &[&str],
    declared: Option<&Value>,
    parts: &mut Components,
) -> Vec<HookSource> {
    let mut sources = Vec::new();
    if let Some((rel, file)) = defaults
        .iter()
        .find_map(|rel| Some((rel.to_string(), read_json(&path::join2(dir, rel))?)))
    {
        sources.push(HookSource {
            origin: rel,
            value: file,
            wrapped: true,
        });
    }
    let declared = match declared {
        Some(Value::Array(items)) => items.clone(),
        Some(Value::Null) | None => Vec::new(),
        Some(one) => vec![one.clone()],
    };
    for item in declared {
        match item {
            Value::String(rel) => {
                let rel = path::normalize(rel.strip_prefix("./").unwrap_or(&rel));
                if sources.iter().any(|s| s.origin == rel) {
                    continue;
                }
                match read_json(&path::join2(dir, &rel)) {
                    Some(file) => sources.push(HookSource {
                        origin: rel,
                        value: file,
                        wrapped: true,
                    }),
                    None => parts.warn(format!(
                        "hooks file {rel} could not be read; its hooks were not imported"
                    )),
                }
            }
            inline @ Value::Object(_) => {
                let wrapped = inline.get("hooks").is_some_and(Value::is_object);
                sources.push(HookSource {
                    origin: "plugin.json".into(),
                    value: inline,
                    wrapped,
                });
            }
            other => parts.warn(format!(
                "plugin.json hooks entry {} isn't a path or a hooks object; skipped",
                crate::json::to_js_string(&other)
            )),
        }
    }
    sources
}

/// The imported hooks as one canonical `hooks/hooks.json` component (Claude Code's
/// format), and the files they run: the rest of `hooks/` (less `sources` and other
/// harnesses' hooks files, which weft writes from this one), and any other plugin file
/// a command reaches through `${CLAUDE_PLUGIN_ROOT}` or a module lists, with the
/// directory it is in, for the helpers it may source. `harness` names the source for
/// messages.
pub fn add_canonical_hooks(
    dir: &str,
    events: &Map<String, Value>,
    modules: &[String],
    sources: &[HookSource],
    harness: &str,
    parts: &mut Components,
) -> Result<()> {
    if !events.is_empty() || !modules.is_empty() {
        let mut file = Map::new();
        if !events.is_empty() {
            file.insert("hooks".into(), Value::Object(events.clone()));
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
    let hooks_dir = path::join2(dir, "hooks");
    for sub in subdirs(&hooks_dir)? {
        parts.add_source_dir("hook", dir, &format!("hooks/{sub}"), ArtifactKind::Hook)?;
    }
    for f in files_with_ext(&hooks_dir, "")? {
        let rel = format!("hooks/{f}");
        if f == "hooks.json" || sources.iter().any(|s| s.origin == rel) {
            continue;
        }
        let abs = path::join2(&hooks_dir, &f);
        if f.ends_with(".json") {
            if read_json(&abs).is_some_and(|v| v.get("hooks").is_some()) {
                parts.warn(format!(
                    "{rel} is a hooks file {harness} doesn't load (another harness's, say); skipped, since weft writes each harness's hooks from hooks/hooks.json"
                ));
                continue;
            }
            // Data the hooks read (a config, a tsconfig.json): a plain plugin file,
            // since a JSON hook component is a hooks file.
            parts.add_source_file("file", rel, &abs, ArtifactKind::Hook)?;
            continue;
        }
        parts.add_source_file("hook", rel, &abs, ArtifactKind::Hook)?;
    }
    for rel in plugin_paths(events)
        .into_iter()
        .chain(modules.iter().cloned())
    {
        ship_hook_path(dir, &rel, parts)?;
    }
    Ok(())
}

/// A command whose plugin files are reached through `root_vars` (a harness's plugin
/// root variables) or a leading `./` (a command run from the plugin's directory),
/// rewritten to reach them through `${CLAUDE_PLUGIN_ROOT}`.
pub fn from_plugin_root(command: &str, root_vars: &[&str], leading_dot: bool) -> String {
    let mut out = command.to_string();
    for var in root_vars {
        out = out
            .replace(&format!("${{{var}}}"), "${CLAUDE_PLUGIN_ROOT}")
            .replace(&format!("${var}/"), "${CLAUDE_PLUGIN_ROOT}/");
    }
    match out.strip_prefix("./").filter(|_| leading_dot) {
        Some(rest) => match rest.split_once(' ') {
            Some((first, tail)) => format!("\"${{CLAUDE_PLUGIN_ROOT}}/{first}\" {tail}"),
            None => format!("\"${{CLAUDE_PLUGIN_ROOT}}/{rest}\""),
        },
        None => out,
    }
}

/// A path the manifest lists, when it stays inside the plugin.
pub fn inside_plugin(rel: &str, parts: &mut Components) -> bool {
    let escapes = rel == ".." || rel.starts_with("../") || path::is_absolute(rel);
    if escapes {
        parts.warn(format!("{rel} is outside the plugin directory; skipped"));
    }
    !escapes
}

/// Ship a plugin file a hook command reaches, unless an imported component already
/// carries it: the directory it is in (scripts often source their neighbours), or the
/// file alone at the plugin root.
pub fn ship_hook_path(dir: &str, rel: &str, parts: &mut Components) -> Result<()> {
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
    // A harness's manifest directory holds the native manifests weft writes itself, so
    // only the file the hook runs comes from there.
    let in_manifest_dir = MANIFEST_DIRS
        .iter()
        .any(|d| parent == *d || parent.starts_with(&format!("{d}/")));
    // A JSON file is data the hook reads; as a `hook` it would be a hooks file.
    let key = if rel.ends_with(".json") {
        "file"
    } else {
        "hook"
    };
    if is_dir(&abs) {
        parts.add_source_dir("hook", dir, rel, ArtifactKind::Hook)
    } else if parent == "." || parent.is_empty() || in_manifest_dir || parts.has_file_at(&parent) {
        parts.add_source_file(key, rel.to_string(), &abs, ArtifactKind::Hook)
    } else {
        parts.add_source_dir("hook", dir, &parent, ArtifactKind::Hook)
    }
}

/// Where each harness keeps its plugin manifest.
const MANIFEST_DIRS: [&str; 5] = [
    ".claude-plugin",
    ".codex-plugin",
    ".cursor-plugin",
    ".github",
    ".plugin",
];

/// A hook group with only its `command` handlers, which is what weft's hooks format
/// carries; other handler types are reported.
pub fn command_group(group: &Value, event: &str, parts: &mut Components) -> Option<Value> {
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
pub fn plugin_paths(events: &Map<String, Value>) -> Vec<String> {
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_harness_plugin_root_variable_becomes_claudes() {
        assert_eq!(
            from_plugin_root(
                "python3 ${PLUGIN_ROOT}/hooks/a.py $PLUGIN_ROOT/x",
                &["PLUGIN_ROOT"],
                false
            ),
            "python3 ${CLAUDE_PLUGIN_ROOT}/hooks/a.py ${CLAUDE_PLUGIN_ROOT}/x"
        );
    }

    #[test]
    fn a_command_run_from_the_plugin_directory_reaches_it_through_the_root() {
        assert_eq!(
            from_plugin_root("./hooks/run-hook.cmd start", &[], true),
            "\"${CLAUDE_PLUGIN_ROOT}/hooks/run-hook.cmd\" start"
        );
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
}
