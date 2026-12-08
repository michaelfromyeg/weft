//! `weft import --from cursor`: a Cursor plugin or marketplace back into weft's model.

use serde_json::{Map, Value, json};

use crate::core::diagnostics::Result;
use crate::core::fsx;
use crate::js;
use crate::kit::ArtifactKind;
use crate::kit::import::{
    Components, ImportOptions, ImportResult, catalog_entry, copy_tree, description, header_list,
    local_server, map_plugins, marketplace, null_property, owner, read_json, server_base,
    source_to_string, subdirs_with,
};
use crate::path;

/// A `server.json` reconstructed from a Cursor `mcpServers` run config (lossy). Cursor
/// has no `type` on a remote entry (transport follows from `url` vs `command`), so a
/// reconstructed remote is `streamable-http`.
fn synthesize_server_json(namespace: &str, name: &str, cfg: &Value) -> Result<Value> {
    if cfg.is_null() {
        return Err(null_property("cfg.url"));
    }
    let base = server_base(namespace, name);
    let url = js::prop(Some(cfg), "url");
    if js::truthy(url) {
        let mut remote = Map::new();
        remote.insert("type".into(), "streamable-http".into());
        remote.insert("url".into(), url.cloned().unwrap_or(Value::Null));
        if let Some(headers) = js::prop(Some(cfg), "headers").filter(|h| js::truthy(Some(h))) {
            remote.insert("headers".into(), header_list(headers).into());
        }
        let mut server = base;
        server.insert("remotes".into(), json!([remote]));
        return Ok(Value::Object(server));
    }
    local_server(base, cfg)
}

fn import_plugin(dir: &str, manifest: &Value, namespace: &str) -> Result<ImportResult> {
    let mut parts = Components::default();
    parts.add_skills(dir)?;
    parts.add_files(dir, "agents", ".md", "agent", ArtifactKind::Agent)?;
    parts.add_files(dir, "commands", ".md", "command", ArtifactKind::Command)?;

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
        let from_mcp_json = read_json(&path::join2(dir, "mcp.json"));
        let servers = js::non_nullish(js::prop(Some(manifest), "mcpServers"))
            .or_else(|| js::non_nullish(js::prop(from_mcp_json.as_ref(), "mcpServers")));
        for (server_name, cfg) in servers.map(js::entries).unwrap_or_default() {
            let server = synthesize_server_json(namespace, &server_name, &cfg)?;
            parts.add_mcp_server(&server_name, &server);
        }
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
    // The marketplace description nests under `metadata` (top-level is the legacy form).
    let nested = js::non_nullish(js::prop(
        js::prop(Some(manifest), "metadata"),
        "description",
    ));
    let description = nested
        .cloned()
        .unwrap_or_else(|| description(Some(manifest)).unwrap_or_default().into());
    let name = js::to_string_or_undefined(js::prop(Some(manifest), "name"));
    let owner = owner(js::prop(Some(manifest), "owner"), &name, namespace);
    Ok(marketplace(name, owner, Some(&description), plugins))
}

/// Reverse-compile a Cursor plugin or marketplace directory.
pub fn import_cursor(dir: &str, opts: &ImportOptions) -> Result<Option<ImportResult>> {
    let namespace = opts.namespace();
    let catalog = read_json(&path::join(&[dir, ".cursor-plugin", "marketplace.json"]));
    if let Some(catalog) = catalog.filter(|c| js::truthy(Some(c))) {
        return import_marketplace(&catalog, namespace).map(Some);
    }

    let manifest = read_json(&path::join(&[dir, ".cursor-plugin", "plugin.json"]))
        .or_else(|| read_json(&path::join2(dir, "plugin.json")));
    if let Some(manifest) = manifest.filter(|m| js::truthy(Some(m))) {
        return import_plugin(dir, &manifest, namespace).map(Some);
    }

    // No manifest, but a bare plugin layout (skills/ etc.) is still importable.
    if fsx::exists(&path::join2(dir, "skills")) {
        let bare = json!({ "name": "imported-plugin" });
        return import_plugin(dir, &bare, namespace).map(Some);
    }
    Ok(None)
}
