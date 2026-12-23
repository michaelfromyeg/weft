//! A runnable Cursor `mcpServers` entry from an MCP-standard `server.json`. Cursor uses
//! Claude's stdio `{command, args, env}` and remote `{url, headers}` shapes, but its
//! remote entry has no `type` key: the transport is inferred from `command` vs `url`.

use serde_json::{Map, Value};

use crate::kit::mcp;

pub fn run_config(server: &Value) -> Value {
    mcp::run_config(server, |remote, url| {
        // Unverified: whether Cursor wants headers as a map or an array; a flat map,
        // as Claude takes, is what weft has always emitted.
        let mut config = Map::new();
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
    fn a_pypi_package_runs_through_uvx() {
        assert_eq!(
            run_config(&json!({ "packages": [{ "registryType": "pypi", "identifier": "tool" }] })),
            json!({ "command": "uvx", "args": ["tool"] })
        );
    }

    #[test]
    fn a_remote_has_a_url_and_header_map_but_no_type() {
        assert_eq!(
            run_config(&json!({ "remotes": [{
                "type": "streamable-http",
                "url": "https://x/mcp",
                "headers": [{ "name": "Authorization", "value": "Bearer t" }]
            }] })),
            json!({ "url": "https://x/mcp", "headers": { "Authorization": "Bearer t" } })
        );
    }

    #[test]
    fn a_bare_command_without_args_is_just_the_command() {
        assert_eq!(
            run_config(&json!({ "command": "node" })),
            json!({ "command": "node" })
        );
    }
}
