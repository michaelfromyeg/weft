//! A runnable Claude `mcpServers` entry from an MCP-standard `server.json`.

use serde_json::{Map, Value, json};

use crate::kit::mcp::{NO_TRANSPORT, package_command, remote, remote_headers, truthy_field};

pub fn run_config(server: &Value) -> Value {
    if let Some((command, args)) = package_command(server) {
        return json!({ "command": command, "args": args });
    }

    if let Some((remote, url)) = remote(server) {
        // Claude accepts stdio|sse|http; the standard's "streamable-http" is Claude's
        // "http" (`claude mcp add` normalizes it the same way).
        let kind = if remote.get("type").and_then(Value::as_str) == Some("sse") {
            "sse"
        } else {
            "http"
        };
        let mut config = Map::new();
        config.insert("type".into(), kind.into());
        config.insert("url".into(), url.into());
        if let Some(headers) = remote_headers(remote) {
            config.insert("headers".into(), Value::Object(headers));
        }
        return Value::Object(config);
    }

    if let Some(command) = truthy_field(server, "command") {
        let mut config = Map::new();
        config.insert("command".into(), command.clone());
        if let Some(args) = truthy_field(server, "args") {
            config.insert("args".into(), args.clone());
        }
        if let Some(env) = truthy_field(server, "env") {
            config.insert("env".into(), env.clone());
        }
        return Value::Object(config);
    }

    json!({ "command": "echo", "args": [NO_TRANSPORT] })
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
}
