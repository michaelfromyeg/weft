//! `weft import --from codex`: a Codex plugin or marketplace back into weft's model.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::core::diagnostics::{Error, Result};
use crate::core::fsx;
use crate::js;
use crate::kit::Artifact;
use crate::kit::import::{
    Components, ImportOptions, ImportResult, PluginSource, add_canonical_hooks, command_group,
    description, dir_name, files_with_ext, from_plugin_root, hook_sources, is_dir, marketplace,
    owner, read_file, read_json, run_config_server, scalar_string, subdirs_with,
};
use crate::kit::{ArtifactKind, frontmatter};
use crate::path;

/// JavaScript's `.` excludes every line terminator, not just `\n`.
static GITHUB_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"github\.com/([^/]+)/([^\n\r\x{2028}\x{2029}]+?)(?:\.git)?$").unwrap()
});

/// Where a Codex marketplace entry's `source` points, `None` when a field it needs is
/// missing or weft can't fetch it. Codex 0.175 (core-plugins/src/marketplace.rs) takes a
/// plain local path, or an object: `local`, `url` / `git-subdir` (with `ref` or `sha`;
/// the sha wins), or `npm` (`package`, `version`, `registry`).
fn plugin_source(source: Option<&Value>) -> Option<PluginSource> {
    if let Some(Value::String(path)) = source {
        return (!path.is_empty()).then(|| PluginSource::Local(path.clone()));
    }
    let text = |key| match js::prop(source, key) {
        Some(Value::String(s)) if !s.is_empty() => Some(s.as_str()),
        _ => None,
    };
    match text("source")? {
        "local" => Some(PluginSource::Local(text("path")?.to_string())),
        // weft fetches from the public registry only.
        "npm" if text("registry").is_some() => None,
        "npm" => {
            let package = text("package")?;
            Some(PluginSource::Remote(match text("version") {
                Some(version) => format!("npm:{package}@{version}"),
                None => format!("npm:{package}"),
            }))
        }
        // A whole repository; openai/plugins lists two this way (Dec 2026).
        "git-subdir" | "url" => {
            let url = text("url")?;
            let mut out = match GITHUB_URL.captures(url) {
                Some(gh) => format!("github:{}/{}", &gh[1], &gh[2]),
                None => url.to_string(),
            };
            // weft marks a repository's subdirectory with `//`.
            if let Some(sub) = text("path") {
                out.push_str(&format!("//{}", sub.strip_prefix("./").unwrap_or(sub)));
            }
            if let Some(reference) = text("sha").or_else(|| text("ref")) {
                out.push_str(&format!("#{reference}"));
            }
            Some(PluginSource::Remote(out))
        }
        _ => None,
    }
}

/// A plugin's `.mcp.json` server map, in the wrapped `{ "mcpServers": {...} }` form weft
/// emits or the bare `{ "<name>": {...} }` form Codex 0.123+ also reads
/// (codex-mcp/src/plugin_config.rs). Entries that aren't objects are skipped.
fn read_mcp_json(file: &str) -> Vec<(String, Value)> {
    let parsed = read_json(file);
    let map = match js::prop(parsed.as_ref(), "mcpServers") {
        Some(wrapped @ Value::Object(_)) => Some(wrapped),
        _ => parsed.as_ref(),
    };
    let Some(Value::Object(map)) = map else {
        return Vec::new();
    };
    map.iter()
        .filter(|(_, cfg)| cfg.is_object())
        .map(|(name, cfg)| (name.clone(), cfg.clone()))
        .collect()
}

/// A Codex subagent TOML (`name`, `description`, `developer_instructions`) as a weft
/// agent: Markdown with the name and description as frontmatter and the instructions
/// as its body.
fn agent_markdown(file: &str, toml_text: &str) -> Result<String> {
    let agent: toml::Table = toml::from_str(toml_text)
        .map_err(|e| Error::msg(format!("{file}: invalid TOML: {}", e.message())))?;
    let text = |key| agent.get(key).and_then(toml::Value::as_str);
    let mut data = Map::new();
    let stem = path::basename(file).trim_end_matches(".toml").to_string();
    data.insert("name".into(), text("name").unwrap_or(&stem).into());
    if let Some(description) = text("description") {
        data.insert("description".into(), description.into());
    }
    let body = text("developer_instructions")
        .map(js::trim)
        .unwrap_or_default();
    Ok(frontmatter::render(
        &Value::Object(data),
        &format!("{body}\n"),
    ))
}

/// A Codex plugin's hooks: hooks/hooks.json, or what the manifest declares under
/// `extensions["com.openai"].hooks` (a root `plugin.json`) or top-level `hooks`
/// (`.codex-plugin/plugin.json`; core-plugins/src/agent_plugin_manifest.rs). Codex's
/// format is the canonical one; its commands reach the plugin through PLUGIN_ROOT
/// (learn.chatgpt.com/docs/plugins/build, Dec 2026).
fn add_hooks(dir: &str, manifest: Option<&Value>, parts: &mut Components) -> Result<()> {
    let openai = js::prop(js::prop(manifest, "extensions"), "com.openai");
    let declared = js::prop(openai, "hooks").or_else(|| js::prop(manifest, "hooks"));
    let sources = hook_sources(dir, &["hooks/hooks.json"], declared, parts);
    let mut events: Map<String, Value> = Map::new();
    for source in &sources {
        let map = if source.wrapped {
            source.value.get("hooks")
        } else {
            Some(&source.value)
        };
        for (event, groups) in map.and_then(Value::as_object).into_iter().flatten() {
            for group in groups.as_array().into_iter().flatten() {
                let Some(mut group) = command_group(group, event, parts) else {
                    continue;
                };
                for handler in group["hooks"].as_array_mut().into_iter().flatten() {
                    if let Some(Value::String(c)) = handler.get_mut("command") {
                        *c = from_plugin_root(c, &["PLUGIN_ROOT"], false);
                    }
                }
                if let Value::Array(list) = events.entry(event.clone()).or_insert_with(|| json!([]))
                {
                    list.push(group);
                }
            }
        }
    }
    add_canonical_hooks(dir, &events, &[], &sources, "Codex", parts)
}

fn import_plugin(
    dir: &str,
    manifest: Option<&Value>,
    name: &str,
    namespace: &str,
) -> Result<ImportResult> {
    let mut parts = Components::default();
    // The per-skill agents/openai.yaml sidecar is harness metadata: it comes along as a
    // skill file but is never wired as an agent.
    parts.add_skills(dir)?;
    add_hooks(dir, manifest, &mut parts)?;
    let agents_dir = path::join2(dir, "agents");
    for f in files_with_ext(&agents_dir, ".toml")? {
        let toml_file = path::join2(&agents_dir, &f);
        let text = String::from_utf8_lossy(&read_file(&toml_file)?).into_owned();
        let markdown = agent_markdown(&toml_file, &text)?;
        let rel = format!("agents/{}.md", f.trim_end_matches(".toml"));
        parts.add_file("agent", rel, markdown.into_bytes(), ArtifactKind::Agent);
    }

    // Prefer the verbatim server.json copies a weft build leaves under mcp/; only
    // without an mcp/ dir is it reconstructed from .mcp.json.
    let mcp_dir = path::join2(dir, "mcp");
    let mcp_json = path::join2(dir, ".mcp.json");
    if is_dir(&mcp_dir) {
        for leaf in subdirs_with(&mcp_dir, "server.json")? {
            let contents = read_file(&path::join(&[&mcp_dir, &leaf, "server.json"]))?;
            let file = Artifact::new(
                format!("mcp/{leaf}/server.json"),
                contents,
                ArtifactKind::Mcp,
            );
            parts.add_mcp(&leaf, vec![file]);
        }
    } else if fsx::exists(&mcp_json) {
        for (server_name, cfg) in read_mcp_json(&mcp_json) {
            let server = run_config_server(namespace, &server_name, &cfg);
            parts.add_mcp_server(&server_name, &server);
        }
    }

    let version = scalar_string(js::prop(manifest, "version")).unwrap_or_else(|| "0.1.0".into());
    let owner = owner(js::prop(manifest, "author"), name, namespace);
    Ok(parts.into_plugin(name, version, owner, description(manifest)))
}

fn import_marketplace(dir: &str, manifest: &Value, namespace: &str) -> Result<ImportResult> {
    let name = scalar_string(js::prop(Some(manifest), "name")).unwrap_or_else(|| dir_name(dir));
    // The Codex catalog has no owner; it carries `interface.displayName` instead.
    let display_name = js::prop(js::prop(Some(manifest), "interface"), "displayName");
    let owner_name = scalar_string(display_name).unwrap_or_else(|| name.clone());
    let owner = json!({ "name": owner_name, "namespace": namespace });
    marketplace(name, owner, None, manifest, plugin_source)
}

/// Reverse-compile a Codex plugin or marketplace directory.
pub fn import_codex(dir: &str, opts: &ImportOptions) -> Result<Option<ImportResult>> {
    let namespace = opts.namespace();

    // Native Codex marketplace catalog (shared `.agents` tree).
    let catalog = read_json(&path::join(&[
        dir,
        ".agents",
        "plugins",
        "marketplace.json",
    ]));
    if !opts.plugin_only
        && let Some(catalog) = catalog.filter(Value::is_object)
    {
        return import_marketplace(dir, &catalog, namespace).map(Some);
    }

    let manifest = read_json(&path::join(&[dir, ".codex-plugin", "plugin.json"]));
    let name = scalar_string(js::prop(manifest.as_ref(), "name")).unwrap_or_else(|| dir_name(dir));

    // A plugin is anything with the Codex component layout (manifest is best-effort).
    if manifest.as_ref().is_some_and(Value::is_object)
        || fsx::exists(&path::join2(dir, "skills"))
        || fsx::exists(&path::join2(dir, "agents"))
    {
        return import_plugin(dir, manifest.as_ref(), &name, namespace).map(Some);
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_github_git_subdir_source_becomes_a_github_ref() {
        let source = json!({
            "source": "git-subdir",
            "url": "https://github.com/acme/tools.git",
            "path": "./plugins/lint",
            "ref": "v2",
        });
        assert_eq!(
            plugin_source(Some(&source)),
            Some(PluginSource::Remote(
                "github:acme/tools//plugins/lint#v2".into()
            ))
        );
    }

    #[test]
    fn a_url_source_is_the_whole_repository() {
        let source = json!({ "source": "url", "url": "https://github.com/acme/tools.git" });
        assert_eq!(
            plugin_source(Some(&source)),
            Some(PluginSource::Remote("github:acme/tools".into()))
        );
    }

    #[test]
    fn a_non_github_git_subdir_source_keeps_its_url() {
        let source = json!({ "source": "git-subdir", "url": "https://git.example/tools.git" });
        assert_eq!(
            plugin_source(Some(&source)),
            Some(PluginSource::Remote("https://git.example/tools.git".into()))
        );
    }

    #[test]
    fn a_non_github_git_subdir_source_keeps_its_path_and_ref() {
        let source = json!({
            "source": "git-subdir",
            "url": "https://git.example/tools.git",
            "path": "plugins/lint",
            "ref": "v2",
        });
        assert_eq!(
            plugin_source(Some(&source)),
            Some(PluginSource::Remote(
                "https://git.example/tools.git//plugins/lint#v2".into()
            ))
        );
    }

    fn mcp_json(contents: &str) -> String {
        let dir =
            crate::core::fsx::mkdtemp(&path::join2(&crate::core::fsx::tmpdir(), "weft-codex-mcp-"))
                .unwrap();
        let file = path::join2(&dir, ".mcp.json");
        std::fs::write(&file, contents).unwrap();
        file
    }

    #[test]
    fn a_wrapped_mcp_json_is_read() {
        let file = mcp_json(r#"{"mcpServers":{"w":{"command":"srv"}}}"#);

        let servers = read_mcp_json(&file);

        assert_eq!(
            servers,
            vec![("w".to_string(), json!({ "command": "srv" }))]
        );
    }

    #[test]
    fn a_bare_mcp_json_server_map_is_read() {
        let file = mcp_json(r#"{"w":{"command":"srv"}}"#);

        let servers = read_mcp_json(&file);

        assert_eq!(
            servers,
            vec![("w".to_string(), json!({ "command": "srv" }))]
        );
    }

    #[test]
    fn an_agent_toml_becomes_markdown_with_frontmatter() {
        let toml = "name = \"reviewer\"\ndescription = \"Reviews diffs.\"\ndeveloper_instructions = \"\"\"\nReview the diff.\n\"\"\"\n";
        assert_eq!(
            agent_markdown("agents/reviewer.toml", toml).unwrap(),
            "---\nname: reviewer\ndescription: Reviews diffs.\n---\nReview the diff.\n"
        );
    }

    #[test]
    fn an_agent_toml_without_a_name_is_named_after_its_file() {
        assert_eq!(
            agent_markdown("agents/helper.toml", "").unwrap(),
            "---\nname: helper\n---\n"
        );
    }

    #[test]
    fn an_invalid_agent_toml_is_an_error_naming_the_file() {
        let err = agent_markdown("agents/x.toml", "name = ").unwrap_err();
        assert!(err.to_string().starts_with("agents/x.toml: invalid TOML: "));
    }

    #[test]
    fn mcp_json_entries_that_are_arrays_are_skipped() {
        let dir = crate::core::fsx::mkdtemp(&path::join2(
            &crate::core::fsx::tmpdir(),
            "weft-codex-import-",
        ))
        .unwrap();
        let file = path::join2(&dir, ".mcp.json");
        crate::core::fsx::write(&file, br#"{"a":["node"],"b":{"command":"node"}}"#).unwrap();

        let servers = read_mcp_json(&file);
        std::fs::remove_dir_all(&dir).unwrap();

        assert_eq!(
            servers,
            vec![("b".to_string(), json!({ "command": "node" }))]
        );
    }

    #[test]
    fn a_plain_string_source_is_a_local_path() {
        assert_eq!(
            plugin_source(Some(&json!("./plugins/x"))),
            Some(PluginSource::Local("./plugins/x".into()))
        );
    }

    #[test]
    fn an_npm_source_keeps_its_version() {
        assert_eq!(
            plugin_source(Some(
                &json!({ "source": "npm", "package": "@acme/tools", "version": "1.2.0" })
            )),
            Some(PluginSource::Remote("npm:@acme/tools@1.2.0".into()))
        );
    }

    #[test]
    fn an_npm_source_from_another_registry_is_undetermined() {
        assert_eq!(
            plugin_source(Some(
                &json!({ "source": "npm", "package": "x", "registry": "https://npm.acme" })
            )),
            None
        );
    }

    #[test]
    fn a_sha_wins_over_a_ref() {
        assert_eq!(
            plugin_source(Some(&json!({
                "source": "url", "url": "https://github.com/acme/tools.git", "ref": "main", "sha": "abc123"
            }))),
            Some(PluginSource::Remote("github:acme/tools#abc123".into()))
        );
    }

    #[test]
    fn a_local_source_without_a_path_is_undetermined() {
        assert_eq!(plugin_source(Some(&json!({ "source": "local" }))), None);
    }

    #[test]
    fn a_local_source_is_its_path() {
        let source = json!({ "source": "local", "path": "./plugins/x" });
        assert_eq!(
            plugin_source(Some(&source)),
            Some(PluginSource::Local("./plugins/x".into()))
        );
    }
}
