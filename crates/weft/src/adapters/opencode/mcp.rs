//! A runnable OpenCode `mcp` entry from an MCP-standard `server.json`. OpenCode's shape
//! differs from most harnesses (docs/harness-research.md): a local server's `command`
//! is the whole argv as one array and its env key is `environment`, and every entry
//! carries `enabled`.
//!   local  -> { type: "local", command: [...argv], environment?: {...}, enabled: true }
//!   remote -> { type: "remote", url, headers?: {...}, enabled: true }

use serde_json::{Map, Value, json};

use crate::kit::mcp::{
    NO_TRANSPORT, package_command, package_env, remote, remote_headers, truthy_field,
};

/// Always a config; the `Option` is the shape `kit::mcp::servers` takes.
pub fn run_config(server: &Value) -> Option<Value> {
    // Unverified: OpenCode's docs only show npx examples; the uvx and docker runners
    // mirror the other adapters.
    if let Some((command, args)) = package_command(server) {
        let mut argv = vec![command];
        argv.extend(args);
        let mut config = json!({ "type": "local", "command": argv, "enabled": true });
        let env = package_env(server);
        if !env.is_empty() {
            config["environment"] = Value::Object(env);
        }
        return Some(config);
    }

    if let Some((remote, url)) = remote(server) {
        let mut config = Map::new();
        config.insert("type".into(), "remote".into());
        config.insert("url".into(), url.into());
        config.insert("enabled".into(), true.into());
        if let Some(headers) = remote_headers(remote) {
            config.insert("headers".into(), Value::Object(headers));
        }
        return Some(Value::Object(config));
    }

    if let Some(command) = truthy_field(server, "command") {
        let mut argv = vec![command.clone()];
        argv.extend(args(server.get("args")));
        let mut config = Map::new();
        config.insert("type".into(), "local".into());
        config.insert("command".into(), Value::Array(argv));
        config.insert("enabled".into(), true.into());
        if let Some(env) = truthy_field(server, "env") {
            config.insert("environment".into(), env.clone());
        }
        return Some(Value::Object(config));
    }

    Some(json!({ "type": "local", "command": ["echo", NO_TRANSPORT], "enabled": true }))
}

/// A bare command's arguments: an array's items, or a lone string as one argument.
/// Anything else is ignored (validation warns about it).
fn args(value: Option<&Value>) -> Vec<Value> {
    match value {
        Some(Value::Array(items)) => items.clone(),
        Some(Value::String(s)) => vec![Value::String(s.clone())],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_npm_package_is_one_npx_argv() {
        assert_eq!(
            run_config(&json!({ "packages": [{ "identifier": "@a/b", "version": "2" }] })),
            Some(json!({ "type": "local", "command": ["npx", "-y", "@a/b@2"], "enabled": true }))
        );
    }

    #[test]
    fn a_pypi_package_runs_through_uvx_without_a_flag() {
        assert_eq!(
            run_config(&json!({ "packages": [{ "registryType": "pypi", "identifier": "tool" }] })),
            Some(json!({ "type": "local", "command": ["uvx", "tool"], "enabled": true }))
        );
    }

    #[test]
    fn a_packages_environment_variables_are_its_environment() {
        assert_eq!(
            run_config(&json!({ "packages": [{
                "identifier": "@a/b",
                "environmentVariables": [{ "name": "PORT", "default": "80" }]
            }] })),
            Some(json!({
                "type": "local",
                "command": ["npx", "-y", "@a/b"],
                "enabled": true,
                "environment": { "PORT": "80" }
            }))
        );
    }

    #[test]
    fn a_remote_is_enabled_before_its_headers() {
        assert_eq!(
            crate::json::to_js_string(
                &run_config(&json!({ "remotes": [{
                    "url": "https://x/mcp",
                    "headers": [{ "name": "K", "value": "v" }]
                }] }))
                .unwrap()
            ),
            r#"{"type":"remote","url":"https://x/mcp","enabled":true,"headers":{"K":"v"}}"#
        );
    }

    #[test]
    fn a_bare_command_folds_args_into_the_argv_and_renames_env() {
        assert_eq!(
            run_config(&json!({ "command": "node", "args": ["s.js"], "env": { "K": "v" } })),
            Some(json!({
                "type": "local",
                "command": ["node", "s.js"],
                "enabled": true,
                "environment": { "K": "v" }
            }))
        );
    }

    #[test]
    fn a_bare_command_keeps_its_server_when_args_isnt_a_list() {
        assert_eq!(
            run_config(&json!({ "command": "node", "args": { "a": 1 } })),
            Some(json!({ "type": "local", "command": ["node"], "enabled": true }))
        );
    }

    #[test]
    fn a_string_args_is_one_argument() {
        assert_eq!(
            run_config(&json!({ "command": "node", "args": "server.js" })),
            Some(json!({ "type": "local", "command": ["node", "server.js"], "enabled": true }))
        );
    }
}
