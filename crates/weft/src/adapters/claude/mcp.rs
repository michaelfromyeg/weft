//! A runnable Claude `mcpServers` entry from an MCP-standard `server.json` (the
//! registry's ServerJSON: `packages[]`, `remotes[]`, or a bare `command`).

use serde_json::{Map, Value, json};

/// The short server key Claude uses: the part after the reverse-DNS namespace.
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

pub fn run_config(server: &Value) -> Value {
    let pkg = server.get("packages").and_then(|p| p.get(0));
    if let Some(identifier) = pkg
        .and_then(|p| p.get("identifier"))
        .and_then(Value::as_str)
        && !identifier.is_empty()
    {
        let pkg = pkg.unwrap();
        let registry = pkg.get("registryType").and_then(Value::as_str);
        if registry == Some("oci") {
            return json!({ "command": "docker", "args": ["run", "-i", "--rm", identifier] });
        }
        let runner = match registry.unwrap_or("npm") {
            "pypi" => "uvx",
            _ => "npx",
        };
        let ident = match pkg.get("version").and_then(Value::as_str) {
            Some(v) if !v.is_empty() => format!("{identifier}@{v}"),
            _ => identifier.to_string(),
        };
        let args = if runner == "npx" {
            json!(["-y", ident])
        } else {
            json!([ident])
        };
        return json!({ "command": runner, "args": args });
    }

    let remote = server.get("remotes").and_then(|r| r.get(0));
    if let Some(url) = remote.and_then(|r| r.get("url")).and_then(Value::as_str)
        && !url.is_empty()
    {
        // Claude accepts stdio|sse|http; the standard's "streamable-http" is Claude's
        // "http" (`claude mcp add` normalizes it the same way).
        let remote = remote.unwrap();
        let kind = if remote.get("type").and_then(Value::as_str) == Some("sse") {
            "sse"
        } else {
            "http"
        };
        let mut config = Map::new();
        config.insert("type".into(), kind.into());
        config.insert("url".into(), url.into());
        if let Some(headers) = remote.get("headers").and_then(Value::as_array)
            && !headers.is_empty()
        {
            // A header without a value is dropped, as JSON.stringify drops `undefined`.
            let map: Map<String, Value> = headers
                .iter()
                .filter_map(|h| {
                    let name = h
                        .get("name")
                        .map_or("undefined".into(), crate::js::to_string);
                    Some((name, h.get("value")?.clone()))
                })
                .collect();
            config.insert("headers".into(), Value::Object(map));
        }
        return Value::Object(config);
    }

    if let Some(command) = server.get("command").filter(|c| crate::js::truthy(Some(c))) {
        let mut config = Map::new();
        config.insert("command".into(), command.clone());
        if let Some(args) = server.get("args").filter(|a| crate::js::truthy(Some(a))) {
            config.insert("args".into(), args.clone());
        }
        if let Some(env) = server.get("env").filter(|e| crate::js::truthy(Some(e))) {
            config.insert("env".into(), env.clone());
        }
        return Value::Object(config);
    }

    json!({ "command": "echo", "args": ["server.json declares no runnable transport"] })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_npm_package_runs_through_npx() {
        assert_eq!(
            run_config(
                &json!({ "packages": [{ "registryType": "npm", "identifier": "@a/b", "version": "1.0.0" }] })
            ),
            json!({ "command": "npx", "args": ["-y", "@a/b@1.0.0"] })
        );
    }

    #[test]
    fn a_pypi_package_runs_through_uvx() {
        assert_eq!(
            run_config(&json!({ "packages": [{ "registryType": "pypi", "identifier": "tool" }] })),
            json!({ "command": "uvx", "args": ["tool"] })
        );
    }

    #[test]
    fn a_streamable_http_remote_is_claudes_http() {
        assert_eq!(
            run_config(
                &json!({ "remotes": [{ "type": "streamable-http", "url": "https://x/mcp" }] })
            ),
            json!({ "type": "http", "url": "https://x/mcp" })
        );
    }

    #[test]
    fn the_server_name_drops_the_namespace() {
        assert_eq!(
            server_name(&json!({ "name": "com.acme/weather" })),
            "weather"
        );
    }
}
