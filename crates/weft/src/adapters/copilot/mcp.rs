//! A runnable Copilot `mcpServers` entry from an MCP-standard `server.json`. Copilot's
//! shape (research, Copilot): `type` is `local|stdio|http|sse`; `command`, `args` and
//! `env` for local servers, `url` and `headers` for remote ones; `tools` is `"*"` or a
//! list.

use serde_json::{Map, Value, json};

use crate::kit::mcp::{
    NO_TRANSPORT, package_command, package_env, remote, remote_headers, transport, truthy_field,
};

pub fn run_config(server: &Value) -> Value {
    if let Some((command, args)) = package_command(server) {
        let mut config =
            json!({ "type": "local", "command": command, "args": args, "tools": ["*"] });
        let env = package_env(server);
        if !env.is_empty() {
            config["env"] = Value::Object(env);
        }
        return config;
    }

    if let Some((remote, url)) = remote(server) {
        let mut config = Map::new();
        config.insert("type".into(), transport(remote).into());
        config.insert("url".into(), url.into());
        config.insert("tools".into(), json!(["*"]));
        if let Some(headers) = remote_headers(remote) {
            config.insert("headers".into(), Value::Object(headers));
        }
        return Value::Object(config);
    }

    if let Some(command) = truthy_field(server, "command") {
        let mut config = Map::new();
        config.insert("type".into(), "local".into());
        config.insert("command".into(), command.clone());
        config.insert("tools".into(), json!(["*"]));
        if let Some(args) = truthy_field(server, "args") {
            config.insert("args".into(), args.clone());
        }
        if let Some(env) = truthy_field(server, "env") {
            config.insert("env".into(), env.clone());
        }
        return Value::Object(config);
    }

    json!({ "type": "local", "command": "echo", "args": [NO_TRANSPORT], "tools": ["*"] })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_package_is_a_local_server_with_every_tool() {
        assert_eq!(
            run_config(&json!({ "packages": [{ "registryType": "npm", "identifier": "@a/b" }] })),
            json!({ "type": "local", "command": "npx", "args": ["-y", "@a/b"], "tools": ["*"] })
        );
    }

    #[test]
    fn a_package_keeps_its_environment_variables() {
        assert_eq!(
            run_config(&json!({ "packages": [{
                "identifier": "@a/b",
                "environmentVariables": [{ "name": "PORT", "default": "80" }]
            }] })),
            json!({
                "type": "local",
                "command": "npx",
                "args": ["-y", "@a/b"],
                "tools": ["*"],
                "env": { "PORT": "80" }
            })
        );
    }

    #[test]
    fn an_sse_remote_keeps_its_type_and_headers() {
        assert_eq!(
            run_config(&json!({ "remotes": [{
                "type": "sse",
                "url": "https://x/sse",
                "headers": [{ "name": "K", "value": "v" }]
            }] })),
            json!({ "type": "sse", "url": "https://x/sse", "tools": ["*"], "headers": { "K": "v" } })
        );
    }

    #[test]
    fn a_bare_command_lists_tools_before_args_and_env() {
        assert_eq!(
            crate::json::to_js_string(&run_config(
                &json!({ "command": "node", "args": ["s.js"], "env": { "K": "v" } })
            )),
            r#"{"type":"local","command":"node","tools":["*"],"args":["s.js"],"env":{"K":"v"}}"#
        );
    }
}
