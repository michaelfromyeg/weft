//! `weft import --from codex`: a Codex plugin or marketplace back into weft's model.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::core::diagnostics::Result;
use crate::core::fsx;
use crate::js;
use crate::kit::Artifact;
use crate::kit::ArtifactKind;
use crate::kit::import::{
    Components, ImportOptions, ImportResult, PluginSource, catalog_entry, description, is_dir,
    local_server, map_plugins, marketplace, owner, read_file, read_json, server_base, subdirs_with,
};
use crate::path;

/// JavaScript's `.` excludes every line terminator, not just `\n`.
static GITHUB_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"github\.com/([^/]+)/([^\n\r\x{2028}\x{2029}]+?)(?:\.git)?$").unwrap()
});

/// Where a Codex marketplace entry's `source` object points.
fn plugin_source(source: Option<&Value>) -> PluginSource {
    let field = |key| js::prop(source, key);
    let or_empty = |key| js::non_nullish(field(key)).map_or_else(String::new, js::to_string);
    match field("source").and_then(Value::as_str) {
        Some("local") => PluginSource::Local(or_empty("path")),
        _ => PluginSource::Remote(source_to_string(source)),
    }
}

/// A weft source string from a Codex marketplace entry's remote `source` object.
fn source_to_string(source: Option<&Value>) -> String {
    if let Some(Value::String(s)) = source {
        return s.clone();
    }
    let field = |key| js::prop(source, key);
    let or_empty = |key| js::non_nullish(field(key)).map_or_else(String::new, js::to_string);
    match field("source").and_then(Value::as_str) {
        Some("git-subdir") => {
            let url = or_empty("url");
            let Some(gh) = GITHUB_URL.captures(&url) else {
                return url;
            };
            let sub = match field("path") {
                Some(Value::String(p)) => p.strip_prefix("./").unwrap_or(p).to_string(),
                _ => String::new(),
            };
            let reference = match field("ref") {
                Some(Value::String(r)) => r.clone(),
                _ => String::new(),
            };
            let mut out = format!("github:{}/{}", &gh[1], &gh[2]);
            if !sub.is_empty() {
                out.push_str(&format!("/{sub}"));
            }
            if !reference.is_empty() {
                out.push_str(&format!("#{reference}"));
            }
            out
        }
        _ => js::to_string_or_undefined(source),
    }
}

/// A `server.json` reconstructed from a Codex run config (lossy).
fn synthesize_server_json(namespace: &str, name: &str, cfg: &Value) -> Result<Value> {
    let base = server_base(namespace, name);
    let url = js::prop(Some(cfg), "url");
    if js::truthy(url) {
        let kind = js::non_nullish(js::prop(Some(cfg), "type"))
            .cloned()
            .unwrap_or_else(|| "streamable-http".into());
        let mut server = base;
        server.insert(
            "remotes".into(),
            json!([{ "type": kind, "url": url.cloned() }]),
        );
        return Ok(Value::Object(server));
    }
    local_server(base, cfg)
}

/// A plugin's `.mcp.json` server map, in the direct `{ "<name>": {...} }` form weft
/// emits or the wrapped `{ "mcp_servers": {...} }` form Codex also documents. Entries
/// that aren't objects are skipped.
fn read_mcp_json(file: &str) -> Vec<(String, Value)> {
    let Some(parsed) = read_json(file).filter(|p| js::truthy(Some(p))) else {
        return Vec::new();
    };
    let wrapped = js::prop(Some(&parsed), "mcp_servers")
        .filter(|m| js::truthy(Some(m)) && (m.is_object() || m.is_array()));
    let map = wrapped.unwrap_or(&parsed);
    // Collected through an object, as the TypeScript did, so a repeated key keeps its
    // first position.
    let mut servers = Map::new();
    for (name, cfg) in js::entries(map) {
        if js::truthy(Some(&cfg)) && (cfg.is_object() || cfg.is_array()) {
            servers.insert(name, cfg);
        }
    }
    servers.into_iter().collect()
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
    parts.add_files(dir, "agents", ".toml", "agent", ArtifactKind::Agent)?;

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
            let server = synthesize_server_json(namespace, &server_name, &cfg)?;
            parts.add_mcp_server(&server_name, &server);
        }
    }

    let version = js::non_nullish(js::prop(manifest, "version"))
        .map_or_else(|| "0.1.0".into(), js::to_string);
    let owner = owner(js::prop(manifest, "author"), name, namespace);
    Ok(parts.into_plugin(name, version, owner, description(manifest)))
}

fn import_marketplace(manifest: &Value, namespace: &str) -> Result<ImportResult> {
    // The Codex catalog has no owner; it carries `interface.displayName` instead.
    let name = js::to_string_or_undefined(js::prop(Some(manifest), "name"));
    let display_name = js::prop(js::prop(Some(manifest), "interface"), "displayName");
    let owner_name = js::non_nullish(display_name)
        .cloned()
        .unwrap_or_else(|| name.clone().into());
    let plugins = map_plugins(manifest, |p| {
        Ok(catalog_entry(p, plugin_source(js::prop(Some(p), "source"))))
    })?;
    let owner = json!({ "name": owner_name, "namespace": namespace });
    Ok(marketplace(name, owner, None, plugins))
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
        && let Some(catalog) = catalog.filter(|c| js::truthy(Some(c)))
    {
        return import_marketplace(&catalog, namespace).map(Some);
    }

    let manifest = read_json(&path::join(&[dir, ".codex-plugin", "plugin.json"]));
    let trimmed = dir.trim_end_matches('/');
    let basename = match trimmed.rsplit('/').next() {
        Some(b) if !b.is_empty() => b,
        _ => "imported-plugin",
    };
    let name = match js::prop(manifest.as_ref(), "name") {
        Some(Value::String(n)) => n.clone(),
        _ => basename.to_string(),
    };

    // A plugin is anything with the Codex component layout (manifest is best-effort).
    if js::truthy(manifest.as_ref())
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
            source_to_string(Some(&source)),
            "github:acme/tools/plugins/lint#v2"
        );
    }

    #[test]
    fn a_non_github_git_subdir_source_keeps_its_url() {
        let source = json!({ "source": "git-subdir", "url": "https://git.example/tools.git" });
        assert_eq!(
            source_to_string(Some(&source)),
            "https://git.example/tools.git"
        );
    }

    #[test]
    fn a_local_source_without_a_path_is_empty() {
        assert_eq!(
            plugin_source(Some(&json!({ "source": "local" }))),
            PluginSource::Local(String::new())
        );
    }
}
