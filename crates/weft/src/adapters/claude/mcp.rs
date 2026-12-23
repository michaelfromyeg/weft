//! A runnable Claude `mcpServers` entry from an MCP-standard `server.json`.

use serde_json::{Map, Value};

use crate::kit::mcp;

pub fn run_config(server: &Value) -> Value {
    mcp::run_config(server, |remote, url| {
        let mut config = Map::new();
        // `claude mcp add` also turns the standard's "streamable-http" into "http".
        config.insert("type".into(), mcp::transport(remote).into());
        config.insert("url".into(), url.into());
        if let Some(headers) = mcp::remote_headers(remote) {
            config.insert("headers".into(), Value::Object(headers));
        }
        Value::Object(config)
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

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
