//! One entry in a Codex plugin's `.mcp.json` server map, from an MCP-standard
//! `server.json`. Codex infers the transport from the keys present (`command` -> stdio,
//! `url` -> http); there is no `transport` key (harness-research.md, Codex MCP).

use serde_json::{Map, Value, json};

use crate::kit::config::replace_variable;
use crate::kit::mcp;

/// How Codex runs a server; `None` for an SSE one, a transport Codex doesn't speak.
pub fn run_config(server: &Value) -> Option<Value> {
    if mcp::package_command(server).is_none()
        && mcp::remote(server).is_some_and(|(remote, _)| mcp::transport(remote) == "sse")
    {
        return None;
    }
    let mut config = mcp::run_config(server, |remote, url| {
        let mut entry = Map::new();
        entry.insert("url".into(), url.into());
        if let Some(headers) = mcp::remote_headers(remote) {
            entry.insert("http_headers".into(), Value::Object(headers));
        }
        Value::Object(entry)
    });
    run_from_plugin_root(&mut config);
    Some(config)
}

/// Codex doesn't expand the plugin root in a server's command, args or env, but it
/// resolves a relative `cwd` against it (Codex 0.180, codex-mcp/src/plugin_config.rs). So
/// a server that mentions the root runs there and reaches the plugin's files by relative
/// path; any other server keeps the session's working directory.
fn run_from_plugin_root(config: &mut Value) {
    let mut relative = config.clone();
    for key in ["command", "args", "env"] {
        if let Some(value) = relative.get_mut(key) {
            for variable in ["CLAUDE_PLUGIN_ROOT", "PLUGIN_ROOT"] {
                replace_variable(value, variable, ".");
            }
        }
    }
    if relative != *config {
        relative["cwd"] = json!(".");
        *config = relative;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pinned_npm_package_runs_through_npx() {
        assert_eq!(
            run_config(&json!({ "packages": [{ "identifier": "@a/b", "version": "1.0.0" }] })),
            Some(json!({ "command": "npx", "args": ["-y", "@a/b@1.0.0"] }))
        );
    }

    #[test]
    fn a_remotes_headers_are_http_headers() {
        assert_eq!(
            run_config(&json!({ "remotes": [{
                "type": "streamable-http",
                "url": "https://x/mcp",
                "headers": [{ "name": "A", "value": "1" }]
            }] })),
            Some(json!({ "url": "https://x/mcp", "http_headers": { "A": "1" } }))
        );
    }

    #[test]
    fn an_sse_remote_has_no_codex_form() {
        assert_eq!(
            run_config(&json!({ "remotes": [{ "type": "sse", "url": "https://x/sse" }] })),
            None
        );
    }

    #[test]
    fn a_package_runs_even_beside_an_sse_remote() {
        assert_eq!(
            run_config(&json!({
                "packages": [{ "identifier": "@a/b" }],
                "remotes": [{ "type": "sse", "url": "https://x/sse" }]
            })),
            Some(json!({ "command": "npx", "args": ["-y", "@a/b"] }))
        );
    }

    #[test]
    fn a_bare_command_keeps_its_args_and_env() {
        assert_eq!(
            run_config(&json!({ "command": "node", "args": ["s.js"], "env": { "K": "v" } })),
            Some(json!({ "command": "node", "args": ["s.js"], "env": { "K": "v" } }))
        );
    }

    #[test]
    fn a_server_in_the_plugin_runs_from_the_plugin_root() {
        assert_eq!(
            run_config(&json!({
                "command": "${CLAUDE_PLUGIN_ROOT}/bin/srv",
                "args": ["--data=$CLAUDE_PLUGIN_ROOT/data", "${PLUGIN_ROOT}"],
                "env": { "CONFIG": "${PLUGIN_ROOT}/config.json" }
            })),
            Some(json!({
                "command": "./bin/srv",
                "args": ["--data=./data", "."],
                "env": { "CONFIG": "./config.json" },
                "cwd": "."
            }))
        );
    }

    #[test]
    fn a_server_with_no_transport_echoes_a_warning() {
        assert_eq!(
            run_config(&json!({ "name": "x" })),
            Some(json!({
                "command": "echo",
                "args": ["server.json declares no runnable transport"]
            }))
        );
    }
}
