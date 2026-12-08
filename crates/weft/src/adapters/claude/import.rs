//! `weft import --from claude`: a Claude plugin or marketplace back into weft's model.

use serde_json::Value;

use crate::core::diagnostics::Result;
use crate::js;
use crate::kit::ArtifactKind;
use crate::kit::import::{
    Components, ImportOptions, ImportResult, catalog_entry, description, local_server, map_plugins,
    marketplace, null_property, owner, read_json, server_base, source_to_string,
};
use crate::path;

/// A `server.json` reconstructed from a Claude `mcpServers` run config (lossy).
fn synthesize_server_json(namespace: &str, name: &str, cfg: &Value) -> Result<Value> {
    if cfg.is_null() {
        return Err(null_property("cfg.url"));
    }
    let base = server_base(namespace, name);
    let url = js::prop(Some(cfg), "url");
    if js::truthy(url) {
        let kind = js::non_nullish(js::prop(Some(cfg), "type"))
            .cloned()
            .unwrap_or_else(|| "streamable-http".into());
        let mut server = base;
        server.insert(
            "remotes".into(),
            serde_json::json!([{ "type": kind, "url": url.cloned() }]),
        );
        return Ok(Value::Object(server));
    }
    local_server(base, cfg)
}

fn import_plugin(dir: &str, manifest: &Value, namespace: &str) -> Result<ImportResult> {
    let mut parts = Components::default();
    parts.add_skills(dir)?;
    parts.add_files(dir, "agents", ".md", "agent", ArtifactKind::Agent)?;
    parts.add_files(dir, "commands", ".md", "command", ArtifactKind::Command)?;

    let from_mcp_json = read_json(&path::join2(dir, ".mcp.json"));
    let servers = js::non_nullish(js::prop(Some(manifest), "mcpServers"))
        .or_else(|| js::non_nullish(js::prop(from_mcp_json.as_ref(), "mcpServers")));
    for (server_name, cfg) in servers.map(js::entries).unwrap_or_default() {
        let server = synthesize_server_json(namespace, &server_name, &cfg)?;
        parts.add_mcp_server(&server_name, &server);
    }

    let name = js::to_string_or_undefined(js::prop(Some(manifest), "name"));
    let version = js::non_nullish(js::prop(Some(manifest), "version"))
        .map_or_else(|| "0.1.0".into(), js::to_string);
    let owner = owner(js::prop(Some(manifest), "author"), &name, namespace);
    Ok(parts.into_plugin(&name, version, owner, description(Some(manifest))))
}

fn import_marketplace(manifest: &Value, namespace: &str) -> Result<ImportResult> {
    let plugins = map_plugins(manifest, |p| {
        Ok(catalog_entry(
            p,
            source_to_string(js::prop(Some(p), "source")),
        ))
    })?;
    let name = js::to_string_or_undefined(js::prop(Some(manifest), "name"));
    let owner = owner(js::prop(Some(manifest), "owner"), &name, namespace);
    let description = description(Some(manifest)).map(Value::String);
    Ok(marketplace(name, owner, description.as_ref(), plugins))
}

/// Reverse-compile a Claude plugin or marketplace directory.
pub fn import_claude(dir: &str, opts: &ImportOptions) -> Result<Option<ImportResult>> {
    let namespace = opts.namespace();
    let catalog = read_json(&path::join(&[dir, ".claude-plugin", "marketplace.json"]));
    if let Some(catalog) = catalog.filter(|c| js::truthy(Some(c))) {
        return import_marketplace(&catalog, namespace).map(Some);
    }

    let manifest = read_json(&path::join(&[dir, ".claude-plugin", "plugin.json"]))
        .or_else(|| read_json(&path::join2(dir, "plugin.json")));
    if let Some(manifest) = manifest.filter(|m| js::truthy(Some(m))) {
        return import_plugin(dir, &manifest, namespace).map(Some);
    }

    // No manifest, but a bare plugin layout (skills/ etc.) is still importable.
    if crate::core::fsx::exists(&path::join2(dir, "skills")) {
        let bare = serde_json::json!({ "name": "imported-plugin" });
        return import_plugin(dir, &bare, namespace).map(Some);
    }
    Ok(None)
}
