//! `weft import --from copilot`: a GitHub Copilot plugin or marketplace back into
//! weft's model.

use serde_json::{Map, Value, json};

use crate::core::diagnostics::Result;
use crate::core::fsx;
use crate::js;
use crate::kit::import::{
    Components, ImportOptions, ImportResult, catalog_entry, description, header_list, local_server,
    map_plugins, marketplace, null_property, owner, read_file, read_json, server_base,
    source_to_string, subdirs_with,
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

/// A `server.json` reconstructed from a Copilot `mcpServers` run config (lossy): `type`
/// is local|stdio|http|sse, with command/args/env for the local kinds and url/headers
/// for the remote ones.
fn synthesize_server_json(namespace: &str, name: &str, cfg: &Value) -> Result<Value> {
    if cfg.is_null() {
        return Err(null_property("cfg.url"));
    }
    let base = server_base(namespace, name);
    let url = js::prop(Some(cfg), "url");
    if js::truthy(url) {
        let kind = match js::prop(Some(cfg), "type") {
            Some(Value::String(t)) if t == "sse" => "sse",
            _ => "streamable-http",
        };
        let mut remote = Map::new();
        remote.insert("type".into(), kind.into());
        remote.insert("url".into(), url.cloned().unwrap_or(Value::Null));
        let headers = js::prop(Some(cfg), "headers").filter(|h| js::truthy(Some(h)));
        if let Some(headers) = headers.map(header_list).filter(|h| !h.is_empty()) {
            remote.insert("headers".into(), headers.into());
        }
        let mut server = base;
        server.insert("remotes".into(), json!([remote]));
        return Ok(Value::Object(server));
    }
    local_server(base, cfg)
}

/// A manifest `author`/`owner`, which Copilot also allows as a bare name.
fn person(raw: Option<&Value>) -> Option<Value> {
    match raw {
        Some(Value::String(name)) => Some(json!({ "name": name })),
        other => other.cloned(),
    }
}

fn import_plugin(dir: &str, manifest: &Value, namespace: &str) -> Result<ImportResult> {
    let mut parts = Components::default();
    parts.add_skills(dir)?;
    // Copilot agents are agents/<name>.agent.md.
    parts.add_files(dir, "agents", ".agent.md", "agent", ArtifactKind::Agent)?;
    parts.add_files(dir, "commands", ".md", "command", ArtifactKind::Command)?;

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
        let from_config = read_json(&path::join2(dir, "mcp-config.json"));
        let servers = js::non_nullish(js::prop(Some(manifest), "mcpServers"))
            .or_else(|| js::non_nullish(js::prop(from_config.as_ref(), "mcpServers")));
        for (server_name, cfg) in servers.map(js::entries).unwrap_or_default() {
            let server = synthesize_server_json(namespace, &server_name, &cfg)?;
            parts.add_mcp_server(&server_name, &server);
        }
    }

    let name = js::to_string_or_undefined(js::prop(Some(manifest), "name"));
    let version = js::non_nullish(js::prop(Some(manifest), "version"))
        .map_or_else(|| "0.1.0".into(), js::to_string);
    let author = person(js::prop(Some(manifest), "author"));
    let owner = owner(author.as_ref(), &name, namespace);
    Ok(parts.into_plugin(&name, version, owner, description(Some(manifest))))
}

fn import_marketplace(manifest: &Value, namespace: &str) -> Result<ImportResult> {
    let raw_owner = person(js::prop(Some(manifest), "owner"));
    let plugins = map_plugins(manifest, |p| {
        Ok(catalog_entry(
            p,
            source_to_string(js::prop(Some(p), "source")),
        ))
    })?;
    // The marketplace description nests under `metadata` (top-level is the legacy form).
    let nested = js::non_nullish(js::prop(
        js::prop(Some(manifest), "metadata"),
        "description",
    ));
    let description = nested
        .cloned()
        .unwrap_or_else(|| description(Some(manifest)).unwrap_or_default().into());
    let name = js::to_string_or_undefined(js::prop(Some(manifest), "name"));
    let owner = owner(raw_owner.as_ref(), &name, namespace);
    Ok(marketplace(name, owner, Some(&description), plugins))
}

/// Reverse-compile a GitHub Copilot plugin or marketplace directory.
pub fn import_copilot(dir: &str, opts: &ImportOptions) -> Result<Option<ImportResult>> {
    let namespace = opts.namespace();
    // `.github/plugin/` is Copilot's marketplace location; `.claude-plugin/` the fallback.
    let catalog = read_json(&path::join(&[dir, ".github", "plugin", "marketplace.json"]))
        .or_else(|| read_json(&path::join(&[dir, ".claude-plugin", "marketplace.json"])));
    if let Some(catalog) = catalog.filter(|c| js::truthy(Some(c))) {
        return import_marketplace(&catalog, namespace).map(Some);
    }

    for segs in MANIFEST_PATHS {
        let mut parts = vec![dir];
        parts.extend_from_slice(segs);
        if let Some(manifest) = read_json(&path::join(&parts)).filter(|m| js::truthy(Some(m))) {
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
