//! Google Antigravity's user config, for `weft apply`, under `~/.gemini`: GEMINI.md,
//! skills in `skills/`, and MCP servers in `config/mcp_config.json` (shared by the IDE
//! and the agy CLI). Antigravity has no file-based sub-agents, commands or hooks.

use serde_json::{Map, Value};

use crate::core::diagnostics::Result;
use crate::kit::config::{
    ApplyScope, ConfigAdapter, ConfigCtx, ConfigFormat, McpLaunch, PlaceResult, Placement,
    entries_for, key, passthrough_entries, place_tree, read_mcp_server, read_settings, skip,
};
use crate::schema::Component;

/// Antigravity's mcp_config.json entry. A remote server's address is `serverUrl` (it
/// rejects `url`/`httpUrl`), with no transport `type`.
pub fn antigravity_mcp_entry(launch: &McpLaunch) -> Value {
    let mut entry = Map::new();
    match launch {
        McpLaunch::Stdio { command, args, env } => {
            entry.insert("command".into(), command.clone().into());
            entry.insert("args".into(), Value::Array(args.clone()));
            if !env.is_empty() {
                entry.insert("env".into(), Value::Object(env.clone()));
            }
        }
        McpLaunch::Remote { url, headers, .. } => {
            entry.insert("serverUrl".into(), url.clone().into());
            if !headers.is_empty() {
                entry.insert("headers".into(), Value::Object(headers.clone()));
            }
        }
    }
    Value::Object(entry)
}

pub struct AntigravityConfig;

impl ConfigAdapter for AntigravityConfig {
    fn target(&self) -> &'static str {
        "antigravity"
    }

    fn name(&self) -> &'static str {
        "Antigravity"
    }

    fn place(&self, component: &Component, ctx: &ConfigCtx) -> Result<Vec<PlaceResult>> {
        // Antigravity's workspace-level locations aren't documented well enough to
        // write to yet; only the user's ~/.gemini config is managed.
        if ctx.scope != ApplyScope::User {
            return Ok(Vec::new());
        }
        let reference = component.reference();
        match component.kind() {
            "skill" => place_tree(
                ctx,
                reference,
                &format!(".gemini/skills/{}", component.leaf_name()),
            ),
            "instructions" => Ok(vec![PlaceResult::Place(Placement::file(
                ".gemini/GEMINI.md",
                ctx.read(reference)?,
            ))]),
            "mcp" => {
                let Some(server) = read_mcp_server(ctx, reference)? else {
                    return Ok(Vec::new());
                };
                Ok(vec![PlaceResult::Place(Placement::entry(
                    ".gemini/config/mcp_config.json",
                    ConfigFormat::Json,
                    key(&["mcpServers", &server.name]),
                    antigravity_mcp_entry(&server.launch),
                ))])
            }
            "settings" => Ok(antigravity_settings(&read_settings(ctx, reference)?)),
            _ => Ok(Vec::new()),
        }
    }
}

/// The keys that set a weft permission mode: agentMode and toolPermission together.
fn mode_keys(mode: &str) -> &'static [(&'static str, &'static str)] {
    match mode {
        "ask" => &[("agentMode", ""), ("toolPermission", "request-review")],
        "accept-edits" => &[
            ("agentMode", "accept-edits"),
            ("toolPermission", "request-review"),
        ],
        "auto" => &[("agentMode", "auto")],
        _ => &[
            ("agentMode", "accept-edits"),
            ("toolPermission", "always-proceed"),
        ],
    }
}

/// The rule in Antigravity's syntax, or none when it would match more than asked:
/// paths are whole directories (so no globs), and `read_url` includes subdomains (so
/// only for rules that restrict).
fn antigravity_rule(rule: &Value, list: &str) -> Option<String> {
    let s = |k: &str| rule.get(k).and_then(Value::as_str);
    let is_glob = |p: &str| p.contains(['*', '?', '[', ']', '{', '}']);
    if let Some(shell) = s("shell") {
        return Some(format!("command({shell})"));
    }
    if let Some(read) = s("read") {
        return (!is_glob(read)).then(|| format!("read_file({read})"));
    }
    if let Some(edit) = s("edit") {
        return (!is_glob(edit)).then(|| format!("write_file({edit})"));
    }
    if let Some(fetch) = s("fetch") {
        return (list != "allow").then(|| format!("read_url({fetch})"));
    }
    Some(format!("mcp({})", s("mcp").unwrap_or("undefined")))
}

/// Antigravity CLI's `~/.gemini/antigravity-cli/settings.json` (agy 1.5.25,
/// antigravity.google docs: settings, permissions):
/// - agentMode ("" | accept-edits | auto | plan) and toolPermission (request-review |
///   proceed-in-sandbox | always-proceed | strict) together set the mode.
///   always-proceed covers commands, web and MCP; file edits follow agentMode.
/// - permissions.{allow,ask,deny}: command(prefix), read_file(path) and
///   write_file(path) (a path and everything under it, not a glob), read_url(domain)
///   (subdomains included), mcp(server/tool).
///
/// The model is saved by its display label, not an id, so it isn't mapped.
fn antigravity_settings(settings: &Value) -> Vec<PlaceResult> {
    let path = ".gemini/antigravity-cli/settings.json";
    let json = ConfigFormat::Json;
    let mut out = Vec::new();
    let permissions = settings.get("permissions");
    if let Some(mode) = permissions
        .and_then(|p| p.get("mode"))
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
    {
        let keys: Map<String, Value> = mode_keys(mode)
            .iter()
            .map(|(k, v)| (k.to_string(), Value::from(*v)))
            .collect();
        out.extend(entries_for(path, json, &[], Some(&Value::Object(keys))));
    }
    for list in ["allow", "ask", "deny"] {
        for rule in permissions
            .and_then(|p| p.get(list))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            match antigravity_rule(rule, list) {
                Some(value) => out.push(PlaceResult::Place(Placement::element(
                    path,
                    json,
                    key(&["permissions", list]),
                    value.into(),
                ))),
                None => out.push(skip(format!(
                    "permissions.{list} {}: Antigravity would match more than the rule says (paths are whole directories, domains include subdomains)",
                    crate::json::to_js_string(rule)
                ))),
            }
        }
    }
    if crate::js::truthy(settings.get("model").and_then(|m| m.get("antigravity"))) {
        out.push(skip(
            "model: Antigravity saves the model by its label; pick it with /model",
        ));
    }
    if crate::js::truthy(settings.get("effort")) {
        out.push(skip("effort: Antigravity has no effort setting"));
    }
    if settings
        .get("env")
        .and_then(Value::as_object)
        .is_some_and(|env| !env.is_empty())
    {
        out.push(skip(
            "env: Antigravity has no setting for command environment variables",
        ));
    }
    if settings.get("attribution") == Some(&Value::Bool(false)) {
        out.push(skip("attribution: Antigravity has no attribution setting"));
    }
    out.extend(passthrough_entries(
        path,
        json,
        settings
            .get("passthrough")
            .and_then(|p| p.get("antigravity")),
    ));
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_remote_entry_uses_server_url() {
        let launch = McpLaunch::Remote {
            transport: "http",
            url: "https://x.test/mcp".into(),
            headers: Map::new(),
        };

        assert_eq!(
            antigravity_mcp_entry(&launch),
            json!({ "serverUrl": "https://x.test/mcp" })
        );
    }

    #[test]
    fn a_glob_read_rule_has_no_antigravity_form() {
        assert_eq!(antigravity_rule(&json!({ "read": "src/**" }), "deny"), None);
    }

    #[test]
    fn a_fetch_rule_is_written_only_when_it_restricts() {
        assert_eq!(
            antigravity_rule(&json!({ "fetch": "example.com" }), "deny"),
            Some("read_url(example.com)".into())
        );
    }

    #[test]
    fn an_allowed_fetch_rule_is_skipped() {
        assert_eq!(
            antigravity_rule(&json!({ "fetch": "example.com" }), "allow"),
            None
        );
    }

    #[test]
    fn ask_mode_clears_agent_mode_and_requests_review() {
        let settings = json!({ "permissions": { "mode": "ask" } });

        assert_eq!(
            antigravity_settings(&settings),
            vec![
                PlaceResult::Place(Placement::entry(
                    ".gemini/antigravity-cli/settings.json",
                    ConfigFormat::Json,
                    key(&["agentMode"]),
                    json!(""),
                )),
                PlaceResult::Place(Placement::entry(
                    ".gemini/antigravity-cli/settings.json",
                    ConfigFormat::Json,
                    key(&["toolPermission"]),
                    json!("request-review"),
                )),
            ]
        );
    }
}
