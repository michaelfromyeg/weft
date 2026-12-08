//! `weft import --from opencode`: an OpenCode plugin directory or weft's OpenCode
//! catalog back into weft's model.

use serde_json::{Map, Value, json};

use crate::core::diagnostics::Result;
use crate::core::fsx;
use crate::js;
use crate::kit::import::{
    Components, ImportOptions, ImportResult, catalog_entry, description, header_list, map_plugins,
    marketplace, npx_package, null_property, owner, read_file, read_json, server_base,
    source_to_string, subdirs_with,
};
use crate::kit::{Artifact, ArtifactKind};
use crate::path;

/// `command[0]` and `command.slice(1)` of OpenCode's argv, which may also be a string
/// (indexed by character, as JavaScript would). `None` when it has no elements.
fn split_command(command: Option<&Value>) -> Option<(Value, Value)> {
    match command {
        Some(Value::Array(items)) if !items.is_empty() => {
            Some((items[0].clone(), Value::Array(items[1..].to_vec())))
        }
        Some(Value::String(s)) if !s.is_empty() => {
            let mut chars = s.chars();
            let first = chars.next().map(String::from).unwrap_or_default();
            Some((first.into(), chars.as_str().into()))
        }
        _ => None,
    }
}

/// A `server.json` reconstructed from OpenCode's runnable `mcp` entry (lossy). A local
/// `command` is an argv array and the env key is `environment`.
fn synthesize_server_json(namespace: &str, name: &str, cfg: &Value) -> Result<Value> {
    if cfg.is_null() {
        return Err(null_property("cfg.type"));
    }
    let field = |key| js::prop(Some(cfg), key);
    let mut server = server_base(namespace, name);
    if field("type").and_then(Value::as_str) == Some("remote") {
        let mut remote = Map::new();
        remote.insert("type".into(), "streamable-http".into());
        if let Some(url) = field("url") {
            remote.insert("url".into(), url.clone());
        }
        let headers = field("headers").filter(|h| js::truthy(Some(h)));
        if let Some(headers) = headers.map(header_list).filter(|h| !h.is_empty()) {
            remote.insert("headers".into(), headers.into());
        }
        server.insert("remotes".into(), json!([remote]));
        return Ok(Value::Object(server));
    }
    let command = js::non_nullish(field("command"));
    // npm-style: ["npx", "-y", "<ident>"] -> an npm package.
    if let Some(Value::Array(argv)) = command
        && argv.first().and_then(Value::as_str) == Some("npx")
        && let Some(package) = npx_package(&server, &argv[1..])?
    {
        return Ok(package);
    }
    // Bare command: the first element is the executable, the rest its args.
    if let Some((exe, args)) = split_command(command) {
        server.insert("command".into(), exe);
        server.insert("args".into(), args);
    }
    if let Some(env) = field("environment").filter(|e| js::truthy(Some(e))) {
        server.insert("env".into(), env.clone());
    }
    Ok(Value::Object(server))
}

fn import_plugin(dir: &str, namespace: &str) -> Result<ImportResult> {
    let mut parts = Components::default();
    parts.add_skills(dir)?;
    parts.add_files(dir, "agents", ".md", "agent", ArtifactKind::Agent)?;
    parts.add_files(dir, "commands", ".md", "command", ArtifactKind::Command)?;

    // Prefer the verbatim mcp/<leaf>/server.json copies the adapter wrote; only without
    // them is server.json reconstructed from opencode.json's mcp block.
    let config = read_json(&path::join2(dir, "opencode.json"));
    let mcp_dir = path::join2(dir, "mcp");
    let verbatim = subdirs_with(&mcp_dir, "server.json")?;
    if !verbatim.is_empty() {
        for leaf in verbatim {
            let contents = read_file(&path::join(&[&mcp_dir, &leaf, "server.json"]))?;
            let file = Artifact::new(
                format!("mcp/{leaf}/server.json"),
                contents,
                ArtifactKind::Mcp,
            );
            parts.add_mcp(&leaf, vec![file]);
        }
    } else {
        let servers = js::non_nullish(js::prop(config.as_ref(), "mcp"));
        for (server_name, cfg) in servers.map(js::entries).unwrap_or_default() {
            let server = synthesize_server_json(namespace, &server_name, &cfg)?;
            parts.add_mcp_server(&server_name, &server);
        }
    }

    // OpenCode has no plugin manifest: the name is opencode.json's "name", else the
    // directory's basename.
    let config_name = js::prop(config.as_ref(), "name");
    let name = if js::truthy(config_name) {
        js::to_string_or_undefined(config_name)
    } else {
        path::basename(dir)
    };
    let owner = json!({ "name": name, "namespace": namespace });
    Ok(parts.into_plugin(&name, "0.1.0".into(), owner, None))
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

/// Reverse-compile an OpenCode plugin directory or weft's OpenCode catalog.
pub fn import_opencode(dir: &str, opts: &ImportOptions) -> Result<Option<ImportResult>> {
    let namespace = opts.namespace();

    // OpenCode has no native marketplace; the adapter emits a weft-only catalog.
    let catalog = read_json(&path::join2(dir, "weft-marketplace.json"));
    if let Some(catalog) = catalog.filter(|c| js::truthy(Some(c))) {
        return import_marketplace(&catalog, namespace).map(Some);
    }

    // Any plural component dir (or opencode.json) makes this an importable plugin.
    let markers = ["skills", "agents", "commands", "mcp", "opencode.json"];
    if markers.iter().any(|m| fsx::exists(&path::join2(dir, m))) {
        return import_plugin(dir, namespace).map(Some);
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_local_argv_splits_into_command_and_args() {
        let cfg = json!({ "type": "local", "command": ["node", "server.js"], "environment": { "K": "v" } });
        let server = synthesize_server_json("com.x", "s", &cfg).unwrap();
        assert_eq!(
            (&server["command"], &server["args"], &server["env"]),
            (&json!("node"), &json!(["server.js"]), &json!({ "K": "v" }))
        );
    }

    #[test]
    fn a_remote_without_a_url_omits_it() {
        let cfg = json!({ "type": "remote" });
        let server = synthesize_server_json("com.x", "s", &cfg).unwrap();
        assert_eq!(server["remotes"], json!([{ "type": "streamable-http" }]));
    }

    #[test]
    fn a_string_command_is_indexed_by_character_like_javascript() {
        let cfg = json!({ "command": "node" });
        let server = synthesize_server_json("com.x", "s", &cfg).unwrap();
        assert_eq!(
            (&server["command"], &server["args"]),
            (&json!("n"), &json!("ode"))
        );
    }
}
