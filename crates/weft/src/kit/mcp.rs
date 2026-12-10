//! Reading an MCP-standard `server.json` (the registry's ServerJSON: `packages[]`,
//! `remotes[]`, or a bare `command`) into the pieces every harness's run config is built
//! from. Each adapter shapes those pieces into its own format.

use serde_json::{Map, Value};

use super::PluginCtx;

/// The short server key harnesses use: the part after the reverse-DNS namespace.
pub fn server_name(server: &Value) -> String {
    let raw = server
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("server");
    let after = match raw.rfind('/') {
        Some(i) => &raw[i + 1..],
        None => raw,
    };
    if after.is_empty() { "server" } else { after }.to_string()
}

/// How the first package runs: `docker run` for OCI images, `uvx` for PyPI, else
/// `npx -y`, with `@version` pinned when one is given. `None` without a package that
/// has an identifier.
pub fn package_command(server: &Value) -> Option<(String, Vec<String>)> {
    let pkg = server.get("packages")?.get(0)?;
    let identifier = pkg
        .get("identifier")
        .and_then(Value::as_str)
        .filter(|i| !i.is_empty())?;
    let registry = pkg.get("registryType").and_then(Value::as_str);
    if registry == Some("oci") {
        let args = ["run", "-i", "--rm", identifier];
        return Some(("docker".into(), args.map(String::from).to_vec()));
    }
    let ident = match pkg.get("version").and_then(Value::as_str) {
        Some(v) if !v.is_empty() => format!("{identifier}@{v}"),
        _ => identifier.to_string(),
    };
    Some(match registry.unwrap_or("npm") {
        "pypi" => ("uvx".into(), vec![ident]),
        _ => ("npx".into(), vec!["-y".into(), ident]),
    })
}

/// The first remote and its URL, when it has one.
pub fn remote(server: &Value) -> Option<(&Value, &str)> {
    let remote = server.get("remotes")?.get(0)?;
    let url = remote
        .get("url")
        .and_then(Value::as_str)
        .filter(|u| !u.is_empty())?;
    Some((remote, url))
}

/// A remote's `headers` array as a name -> value map, or `None` when it has none.
/// A header without a value is dropped, as `JSON.stringify` drops `undefined`.
pub fn remote_headers(remote: &Value) -> Option<Map<String, Value>> {
    let headers = remote
        .get("headers")
        .and_then(Value::as_array)
        .filter(|h| !h.is_empty())?;
    Some(
        headers
            .iter()
            .filter_map(|h| {
                let name = h
                    .get("name")
                    .map_or("undefined".into(), crate::js::to_string);
                Some((name, h.get("value")?.clone()))
            })
            .collect(),
    )
}

/// A server.json field that is present and truthy (JavaScript's `if (server.x)`).
pub fn truthy_field<'a>(server: &'a Value, key: &str) -> Option<&'a Value> {
    server.get(key).filter(|v| crate::js::truthy(Some(v)))
}

/// The message weft runs in place of a server whose server.json declares nothing
/// runnable.
pub const NO_TRANSPORT: &str = "server.json declares no runnable transport";

/// Every MCP component's run config, keyed by server name. A `server.json` that doesn't
/// read or parse is skipped (validation already reported it), as is one `run_config`
/// returns `None` for (where the TypeScript threw inside the same `try`).
/// Warn when a server reads a Claude Code `${user_config.*}` value, which only Claude
/// Code fills in.
pub fn warn_user_config(ctx: &PluginCtx, servers: &Map<String, Value>, harness: &str) {
    for (name, config) in servers {
        if crate::json::to_js_string(config).contains("${user_config.") {
            ctx.warn(format!(
                "MCP server {name} reads Claude Code's ${{user_config.*}} values, which {harness} doesn't fill in"
            ));
        }
    }
}

pub fn servers(
    ctx: &PluginCtx,
    run_config: impl Fn(&Value) -> Option<Value>,
) -> Map<String, Value> {
    let mut servers = Map::new();
    for c in ctx.components().filter(|c| c.kind() == "mcp") {
        let Ok(text) = ctx.read_string(&format!("{}/server.json", c.reference())) else {
            continue;
        };
        let Ok(server) = crate::json::parse(&text) else {
            continue;
        };
        if let Some(mut config) = run_config(&server) {
            if let (Value::Object(entry), Some(native)) = (&mut config, c.native_for(ctx.target)) {
                crate::kit::native::merge(entry, native);
            }
            servers.insert(server_name(&server), config);
        }
    }
    servers
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_server_name_drops_the_namespace() {
        assert_eq!(
            server_name(&json!({ "name": "com.acme/weather" })),
            "weather"
        );
    }

    #[test]
    fn a_server_without_a_name_is_called_server() {
        assert_eq!(server_name(&json!({})), "server");
    }

    #[test]
    fn an_oci_package_runs_through_docker() {
        assert_eq!(
            package_command(
                &json!({ "packages": [{ "registryType": "oci", "identifier": "acme/img" }] })
            ),
            Some((
                "docker".to_string(),
                vec![
                    "run".to_string(),
                    "-i".to_string(),
                    "--rm".to_string(),
                    "acme/img".to_string()
                ]
            ))
        );
    }

    #[test]
    fn a_package_without_a_registry_type_is_npm() {
        assert_eq!(
            package_command(&json!({ "packages": [{ "identifier": "@a/b" }] })),
            Some((
                "npx".to_string(),
                vec!["-y".to_string(), "@a/b".to_string()]
            ))
        );
    }

    #[test]
    fn a_header_without_a_value_is_dropped() {
        assert_eq!(
            remote_headers(&json!({ "headers": [{ "name": "A", "value": "1" }, { "name": "B" }] })),
            Some(json!({ "A": "1" }).as_object().unwrap().clone())
        );
    }
}
