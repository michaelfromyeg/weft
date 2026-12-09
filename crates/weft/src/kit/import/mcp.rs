//! Reconstructing an MCP `server.json` from a native plugin's run configs.

use serde_json::{Map, Value, json};

use super::read_json;
use crate::js;
use crate::path;

/// The MCP registry schema a reconstructed `server.json` declares.
pub const MCP_SCHEMA: &str =
    "https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json";

/// `server.json`'s leading fields: `$schema, name, description, version`.
pub fn server_base(namespace: &str, name: &str) -> Map<String, Value> {
    let mut base = Map::new();
    base.insert("$schema".into(), MCP_SCHEMA.into());
    base.insert("name".into(), format!("{namespace}/{name}").into());
    base.insert(
        "description".into(),
        format!("Imported {name} MCP server.").into(),
    );
    base.insert("version".into(), "0.0.0".into());
    base
}

/// A `server.json` reconstructed (lossily) from a native `mcpServers` run config: a
/// remote when it has a `url` (`type` sse or else streamable-http, with its
/// `headers`), else a local command.
pub fn run_config_server(namespace: &str, name: &str, cfg: &Value) -> Value {
    let base = server_base(namespace, name);
    let Some(url @ Value::String(u)) = js::prop(Some(cfg), "url") else {
        return local_server(base, cfg);
    };
    if u.is_empty() {
        return local_server(base, cfg);
    }
    let mut remote = Map::new();
    remote.insert("type".into(), remote_type(cfg).into());
    remote.insert("url".into(), url.clone());
    let headers = header_list(js::prop(Some(cfg), "headers"));
    if !headers.is_empty() {
        remote.insert("headers".into(), headers.into());
    }
    let mut server = base;
    server.insert("remotes".into(), json!([remote]));
    Value::Object(server)
}

/// A remote's `headers` object as `[{ name, value }]`; empty unless it is an object.
pub fn header_list(headers: Option<&Value>) -> Vec<Value> {
    let Some(Value::Object(headers)) = headers else {
        return Vec::new();
    };
    headers
        .iter()
        .map(|(name, value)| json!({ "name": name, "value": value }))
        .collect()
}

/// A `server.json` remote's transport from a native config's `type`: `sse` stays, and
/// everything else (`http`, `streamable-http`, none) is the standard's
/// `streamable-http`.
pub fn remote_type(cfg: &Value) -> &'static str {
    match js::prop(Some(cfg), "type") {
        Some(Value::String(t)) if t == "sse" => "sse",
        _ => "streamable-http",
    }
}

/// A plugin's MCP run configs by server name: the manifest's `mcpServers`, which is
/// the map itself or a path (or paths) to config files holding one, else
/// `default_file`'s. Configs that aren't objects are skipped.
pub fn mcp_servers(
    dir: &str,
    manifest: Option<&Value>,
    default_file: &str,
) -> Vec<(String, Value)> {
    let from_file = |rel: &str| {
        let config = read_json(&path::join2(dir, rel));
        match js::prop(config.as_ref(), "mcpServers") {
            Some(Value::Object(servers)) => servers.clone(),
            _ => Map::new(),
        }
    };
    let servers = match js::prop(manifest, "mcpServers") {
        Some(Value::Object(servers)) => servers.clone(),
        Some(Value::String(rel)) => from_file(rel),
        Some(Value::Array(rels)) => rels
            .iter()
            .filter_map(Value::as_str)
            .flat_map(from_file)
            .collect(),
        _ => from_file(default_file),
    };
    servers
        .into_iter()
        .filter(|(_, cfg)| cfg.is_object())
        .collect()
}

/// An `npx` run config's package: the first argument that isn't a flag, split into
/// `identifier@version`. `None` when that argument is empty or there is none, or an
/// argument before it isn't a string.
pub fn npx_package(base: &Map<String, Value>, args: &[Value]) -> Option<Value> {
    let mut ident = None;
    for a in args {
        let a = a.as_str()?;
        if a != "-y" && !a.starts_with('-') {
            ident = Some(a);
            break;
        }
    }
    let ident = ident.filter(|i| !i.is_empty())?;
    let (id, version) = match ident.rfind('@') {
        Some(at) if at > 0 => (&ident[..at], &ident[at + 1..]),
        _ => (ident, ""),
    };
    let mut package = Map::new();
    package.insert("registryType".into(), "npm".into());
    package.insert("identifier".into(), id.into());
    if !version.is_empty() {
        package.insert("version".into(), version.into());
    }
    package.insert("transport".into(), json!({ "type": "stdio" }));
    let mut server = base.clone();
    server.insert("packages".into(), json!([package]));
    Some(Value::Object(server))
}

/// A `server.json` from a `{ command, args, env }` run config: an npm package when it
/// runs through `npx`, else the command itself (each field copied when it has the type
/// `server.json` expects).
fn local_server(base: Map<String, Value>, cfg: &Value) -> Value {
    let field = |key| js::prop(Some(cfg), key);
    if field("command").and_then(Value::as_str) == Some("npx")
        && let Some(Value::Array(args)) = field("args")
        && let Some(server) = npx_package(&base, args)
    {
        return server;
    }
    let mut server = base;
    if let Some(command @ Value::String(c)) = field("command")
        && !c.is_empty()
    {
        server.insert("command".into(), command.clone());
    }
    if let Some(args @ Value::Array(_)) = field("args") {
        server.insert("args".into(), args.clone());
    }
    if let Some(env @ Value::Object(_)) = field("env") {
        server.insert("env".into(), env.clone());
    }
    Value::Object(server)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn base() -> Map<String, Value> {
        server_base("com.example", "weather")
    }

    #[test]
    fn npx_package_splits_a_scoped_identifier_at_its_last_at() {
        let server = npx_package(&base(), &[json!("-y"), json!("@acme/weather@1.2.0")]).unwrap();
        assert_eq!(
            server["packages"],
            json!([{ "registryType": "npm", "identifier": "@acme/weather", "version": "1.2.0", "transport": { "type": "stdio" } }])
        );
    }

    #[test]
    fn npx_package_without_a_version_omits_it() {
        let server = npx_package(&base(), &[json!("@acme/weather")]).unwrap();
        assert_eq!(
            server["packages"],
            json!([{ "registryType": "npm", "identifier": "@acme/weather", "transport": { "type": "stdio" } }])
        );
    }

    #[test]
    fn npx_package_stops_at_an_empty_argument() {
        assert_eq!(npx_package(&base(), &[json!(""), json!("pkg")]), None);
    }

    #[test]
    fn npx_package_is_none_after_a_non_string_argument() {
        assert_eq!(npx_package(&base(), &[json!(1), json!("pkg")]), None);
    }

    #[test]
    fn local_server_drops_fields_of_the_wrong_type() {
        let server = local_server(
            base(),
            &json!({ "command": ["node"], "args": "s.js", "env": "K=v" }),
        );
        assert_eq!(
            crate::json::to_js_string(&server),
            "{\"$schema\":\"https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json\",\"name\":\"com.example/weather\",\"description\":\"Imported weather MCP server.\",\"version\":\"0.0.0\"}"
        );
    }

    #[test]
    fn header_list_of_a_string_is_empty() {
        assert_eq!(header_list(Some(&json!("K: v"))), Vec::<Value>::new());
    }

    #[test]
    fn remote_type_maps_http_to_streamable_http() {
        assert_eq!(remote_type(&json!({ "type": "http" })), "streamable-http");
    }

    #[test]
    fn remote_type_keeps_sse() {
        assert_eq!(remote_type(&json!({ "type": "sse" })), "sse");
    }

    fn temp_dir() -> String {
        crate::core::fsx::mkdtemp(&path::join2(
            &crate::core::fsx::tmpdir(),
            "weft-kit-import-",
        ))
        .unwrap()
    }

    #[test]
    fn mcp_servers_reads_a_manifest_path_to_a_config_file() {
        let dir = temp_dir();
        crate::core::fsx::write(
            &path::join2(&dir, "servers.json"),
            br#"{"mcpServers":{"w":{"command":"node"},"bad":null}}"#,
        )
        .unwrap();
        let manifest = json!({ "mcpServers": "./servers.json" });

        let servers = mcp_servers(&dir, Some(&manifest), ".mcp.json");
        fs::remove_dir_all(&dir).unwrap();

        assert_eq!(
            servers,
            vec![("w".to_string(), json!({ "command": "node" }))]
        );
    }

    #[test]
    fn local_server_keeps_a_plain_command() {
        let server = local_server(
            base(),
            &json!({ "command": "node", "args": ["s.js"], "env": {} }),
        );
        assert_eq!(
            crate::json::to_js_string(&server),
            "{\"$schema\":\"https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json\",\"name\":\"com.example/weather\",\"description\":\"Imported weather MCP server.\",\"version\":\"0.0.0\",\"command\":\"node\",\"args\":[\"s.js\"],\"env\":{}}"
        );
    }
}
