//! One entry in a Codex plugin's `.mcp.json` server map, from an MCP-standard
//! `server.json`. Codex infers the transport from the keys present (`command` -> stdio,
//! `url` -> http); there is no `transport` key (harness-research.md, Codex MCP).

use serde_json::{Map, Value, json};

use crate::kit::mcp::{NO_TRANSPORT, package_command, remote, truthy_field};

pub fn run_config(server: &Value) -> Value {
    if let Some((command, args)) = package_command(server) {
        return json!({ "command": command, "args": args });
    }

    if let Some((_, url)) = remote(server) {
        // Codex http servers carry only `url` here; headers and bearer tokens live
        // under documented sub-keys weft doesn't synthesize without provenance.
        return json!({ "url": url });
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
    fn a_pinned_npm_package_runs_through_npx() {
        assert_eq!(
            run_config(&json!({ "packages": [{ "identifier": "@a/b", "version": "1.0.0" }] })),
            json!({ "command": "npx", "args": ["-y", "@a/b@1.0.0"] })
        );
    }

    #[test]
    fn a_remote_keeps_only_its_url() {
        assert_eq!(
            run_config(&json!({ "remotes": [{
                "type": "sse",
                "url": "https://x/mcp",
                "headers": [{ "name": "A", "value": "1" }]
            }] })),
            json!({ "url": "https://x/mcp" })
        );
    }

    #[test]
    fn a_bare_command_keeps_its_args_and_env() {
        assert_eq!(
            run_config(&json!({ "command": "node", "args": ["s.js"], "env": { "K": "v" } })),
            json!({ "command": "node", "args": ["s.js"], "env": { "K": "v" } })
        );
    }

    #[test]
    fn a_server_with_no_transport_echoes_a_warning() {
        assert_eq!(
            run_config(&json!({ "name": "x" })),
            json!({ "command": "echo", "args": ["server.json declares no runnable transport"] })
        );
    }
}
