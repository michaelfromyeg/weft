//! OpenCode's own config, for `weft apply` (opencode.ai/docs: config, skills, agents,
//! commands, mcp-servers, rules; checked with OpenCode 1.19.6 and 2.6.7):
//! - skills on the shared `.agents/skills` path, which OpenCode reads at user and
//!   project scope alike;
//! - agents and commands as Markdown in `agents/` and `commands/` under
//!   `~/.config/opencode` or the project's `.opencode`;
//! - MCP servers in an `opencode.json` that weft owns: OpenCode merges it with an
//!   `opencode.jsonc` beside it, so a user's commented config is never rewritten;
//! - instructions in `~/.config/opencode/AGENTS.md` or the project's AGENTS.md.
//!
//! OpenCode has no command hooks (its plugins are JavaScript modules).

use serde_json::{Map, Value};

use super::COMPAT;
use crate::core::diagnostics::Result;
use crate::kit::config::{
    ApplyScope, ConfigAdapter, ConfigCtx, ConfigFormat, McpLaunch, PlaceResult, Placement,
    passthrough_entries, permission_mode, place_agents_md, place_in_ignored_project_files,
    place_mcp, place_tree, read_settings, rules, skip, unsupported_env_and_attribution,
};
use crate::kit::frontmatter;
use crate::kit::{HarnessCompat, strings};
use crate::schema::Component;

/// OpenCode's `mcp` entry for a server: the whole argv as `command`, env as
/// `environment`.
pub fn opencode_mcp_entry(launch: &McpLaunch) -> Value {
    let mut entry = Map::new();
    match launch {
        McpLaunch::Stdio { command, args, env } => {
            let mut argv = vec![Value::String(command.clone())];
            argv.extend(args.iter().cloned());
            entry.insert("type".into(), "local".into());
            entry.insert("command".into(), Value::Array(argv));
            if !env.is_empty() {
                entry.insert("environment".into(), Value::Object(env.clone()));
            }
        }
        McpLaunch::Remote { url, headers, .. } => {
            entry.insert("type".into(), "remote".into());
            entry.insert("url".into(), url.clone().into());
            if !headers.is_empty() {
                entry.insert("headers".into(), Value::Object(headers.clone()));
            }
        }
    }
    entry.insert("enabled".into(), true.into());
    Value::Object(entry)
}

/// A Markdown agent or command with only the frontmatter OpenCode reads: its
/// `description` (and, for an agent, `mode: subagent`, since OpenCode 2 makes an agent
/// without a mode a primary one, which can't be called as a subagent). Claude Code's
/// `tools`, `model` ids and `allowed-tools` mean something else, or nothing, to OpenCode,
/// and OpenCode 2 skips a file with a `tools` list or a `model` like `sonnet` (2.6.7).
pub(super) fn opencode_markdown(md: &str, subagent: bool) -> Vec<u8> {
    let fm = frontmatter::parse_lenient(md);
    let mut data = Map::new();
    if let Some(description) = fm.get("description").and_then(Value::as_str) {
        data.insert("description".into(), description.into());
    }
    if subagent {
        data.insert("mode".into(), "subagent".into());
    }
    frontmatter::render(&Value::Object(data), &fm.body).into_bytes()
}

/// OpenCode 1 ("V1") settings, in the `opencode.json` weft owns. OpenCode 2 converts
/// them in memory as it loads them; OpenCode 1 rejects OpenCode 2's own `permissions`
/// rule list, so V1's `permission` is what both read
/// (packages/core/src/v1/config/permission.ts at v1.19.6):
/// - `permission.<tool>`: an action (allow | ask | deny), or `{pattern: action}`.
///   Rules apply in key order and the last match wins; `*` and `?` are wildcards in
///   both the tool and the pattern, and `"git diff *"` also matches `git diff`.
/// - `bash` patterns match the command; `read` and `edit` (edit, write, patch)
///   patterns match the path relative to the project's git worktree
///   (packages/opencode/src/tool/{read,edit,write}.ts); an MCP tool is
///   `<server>_<tool>`; `webfetch` takes an action only, with no domain.
/// - `model`: "provider/model".
///
/// The permission object is written whole, so its key order (the rule order) is
/// weft's: the mode first, then allow, ask and deny rules, so a deny wins.
fn opencode_settings(settings: &Value, file: &str) -> Vec<PlaceResult> {
    let mut out = Vec::new();
    let mut permission: Map<String, Value> = Map::new();
    let add = |permission: &mut Map<String, Value>, tool: &str, pattern: &str, action: &str| {
        if pattern == "*" && !permission.contains_key(tool) {
            permission.insert(tool.into(), action.into());
            return;
        }
        let entry = permission
            .entry(tool.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Value::String(existing) = entry {
            let existing = existing.clone();
            *entry = Value::Object(Map::from_iter([("*".to_string(), existing.into())]));
        }
        if let Value::Object(patterns) = entry {
            patterns.insert(pattern.into(), action.into());
        }
    };
    if let Some(mode) = permission_mode(settings) {
        // OpenCode allows every tool by default. Asking keeps reads free, as the other
        // harnesses' ask modes do.
        let base: &[(&str, &str)] = match mode {
            "ask" => &[
                ("*", "ask"),
                ("read", "allow"),
                ("glob", "allow"),
                ("grep", "allow"),
                ("list", "allow"),
            ],
            "accept-edits" => &[
                ("*", "ask"),
                ("read", "allow"),
                ("glob", "allow"),
                ("grep", "allow"),
                ("list", "allow"),
                ("edit", "allow"),
            ],
            "bypass" => &[("*", "allow")],
            _ => &[],
        };
        if base.is_empty() {
            out.push(skip(format!(
                "permissions.mode {mode}: OpenCode has no reviewer mode"
            )));
        }
        for (tool, action) in base {
            add(&mut permission, tool, "*", action);
        }
    }
    for list in ["allow", "ask", "deny"] {
        for rule in rules(settings, list) {
            match opencode_rule(rule) {
                Ok((tool, pattern)) => add(&mut permission, &tool, &pattern, list),
                Err(reason) => out.push(skip(format!(
                    "permissions.{list} {}: {reason}",
                    crate::json::to_js_string(rule)
                ))),
            }
        }
    }
    if !permission.is_empty() {
        out.push(PlaceResult::Place(Placement::entry(
            file,
            ConfigFormat::Json,
            strings(&["permission"]),
            Value::Object(permission),
        )));
    }
    match settings
        .get("model")
        .and_then(|m| m.get("opencode"))
        .and_then(Value::as_str)
    {
        Some(model) if model.contains('/') => out.push(PlaceResult::Place(Placement::entry(
            file,
            ConfigFormat::Json,
            strings(&["model"]),
            model.into(),
        ))),
        Some(model) if !model.is_empty() => out.push(skip(format!(
            "model.opencode {model}: write it as provider/model"
        ))),
        _ => {}
    }
    if settings
        .get("effort")
        .is_some_and(|e| crate::js::truthy(Some(e)))
    {
        out.push(skip(
            "effort: OpenCode sets it per model as `provider/model#variant`, and an unknown variant fails the run; use passthrough.opencode",
        ));
    }
    out.extend(unsupported_env_and_attribution(settings, "OpenCode"));
    out.extend(passthrough_entries(
        file,
        ConfigFormat::Json,
        settings.get("passthrough").and_then(|p| p.get("opencode")),
    ));
    out
}

/// One rule as OpenCode's (tool, pattern), or why it has none. OpenCode matches a path
/// relative to the project, as weft's path rules are, so `./.env` is `.env`; an
/// absolute or home path can't be matched that way.
fn opencode_rule(rule: &Value) -> std::result::Result<(String, String), &'static str> {
    let text = |k: &str| rule.get(k).and_then(Value::as_str);
    if let Some(shell) = text("shell") {
        return Ok(("bash".into(), format!("{shell} *")));
    }
    if let Some(mcp) = text("mcp") {
        let (server, tool) = mcp.split_once('/').unwrap_or((mcp, "*"));
        return Ok((format!("{server}_{tool}"), "*".into()));
    }
    if text("fetch").is_some() {
        return Err("OpenCode's webfetch permission can't name a domain");
    }
    let (tool, path) = match (text("read"), text("edit")) {
        (Some(p), _) => ("read", p),
        (_, Some(p)) => ("edit", p),
        _ => return Err("OpenCode has no equivalent rule"),
    };
    if path.starts_with('/') || path.starts_with('~') {
        return Err("OpenCode matches paths relative to the project, not absolute ones");
    }
    Ok((tool.into(), path.trim_start_matches("./").into()))
}

pub struct OpencodeConfig;

impl ConfigAdapter for OpencodeConfig {
    fn target(&self) -> &'static str {
        "opencode"
    }

    fn name(&self) -> &'static str {
        "OpenCode"
    }

    fn harness(&self) -> Option<&HarnessCompat> {
        Some(&COMPAT)
    }

    fn place(&self, component: &Component, ctx: &ConfigCtx) -> Result<Vec<PlaceResult>> {
        // OpenCode has no per-developer variant of its project config.
        if ctx.scope == ApplyScope::Local {
            return place_in_ignored_project_files(self, component, ctx, &["mcp"]);
        }
        let dir = match ctx.scope {
            ApplyScope::User => ".config/opencode",
            _ => ".opencode",
        };
        let reference = component.reference();
        let leaf = component.leaf_name();
        match component.kind() {
            "skill" => place_tree(ctx, reference, &format!(".agents/skills/{leaf}")),
            "agent" | "command" => {
                let files = ctx.files(reference)?;
                let [file] = files.as_slice() else {
                    return Ok(vec![skip("OpenCode reads a single Markdown file here")]);
                };
                let subagent = component.kind() == "agent";
                let folder = if subagent { "agents" } else { "commands" };
                let md = String::from_utf8_lossy(&file.contents);
                Ok(vec![PlaceResult::Place(Placement::file(
                    format!("{dir}/{folder}/{leaf}.md"),
                    opencode_markdown(&md, subagent),
                ))])
            }
            "instructions" => place_agents_md(component, ctx, ".config/opencode/AGENTS.md"),
            "mcp" => {
                let file = match ctx.scope {
                    ApplyScope::User => ".config/opencode/opencode.json",
                    _ => "opencode.json",
                };
                place_mcp(
                    ctx,
                    reference,
                    file,
                    ConfigFormat::Json,
                    &["mcp"],
                    |launch| Some(opencode_mcp_entry(launch)),
                )
            }
            "hook" => Ok(vec![skip(
                "OpenCode has no command hooks (its plugins are JavaScript modules)",
            )]),
            "settings" => {
                let file = match ctx.scope {
                    ApplyScope::User => ".config/opencode/opencode.json",
                    _ => "opencode.json",
                };
                Ok(opencode_settings(&read_settings(ctx, reference)?, file))
            }
            _ => Ok(Vec::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_stdio_server_is_one_argv_with_its_environment() {
        let launch = McpLaunch::Stdio {
            command: "python3".into(),
            args: vec![json!("/p/server.py")],
            env: [("KEY".to_string(), json!("v"))].into_iter().collect(),
        };

        assert_eq!(
            opencode_mcp_entry(&launch),
            json!({
                "type": "local",
                "command": ["python3", "/p/server.py"],
                "environment": { "KEY": "v" },
                "enabled": true
            })
        );
    }

    #[test]
    fn a_remote_server_keeps_its_headers() {
        let launch = McpLaunch::Remote {
            transport: "http",
            url: "https://mcp.example/mcp".into(),
            headers: [("Authorization".to_string(), json!("Bearer x"))]
                .into_iter()
                .collect(),
        };

        assert_eq!(
            opencode_mcp_entry(&launch),
            json!({
                "type": "remote",
                "url": "https://mcp.example/mcp",
                "headers": { "Authorization": "Bearer x" },
                "enabled": true
            })
        );
    }

    /// The value weft sets at `key`, and every skip reason.
    fn placed(results: &[PlaceResult], key: &str) -> Option<Value> {
        results.iter().find_map(|r| match r {
            PlaceResult::Place(Placement {
                owned: crate::kit::config::Owned::Entry { key: k, value, .. },
                ..
            }) if k.join(".") == key => Some(value.clone()),
            _ => None,
        })
    }

    fn skips(results: &[PlaceResult]) -> Vec<String> {
        results
            .iter()
            .filter_map(|r| match r {
                PlaceResult::Skip(reason) => Some(reason.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn accept_edits_with_rules_orders_the_mode_first_and_deny_last() {
        let settings = json!({
            "permissions": {
                "mode": "accept-edits",
                "allow": [{ "shell": "git diff" }, { "mcp": "github/get_issue" }],
                "ask": [{ "shell": "git push" }],
                "deny": [{ "read": "./.env" }, { "shell": "git diff" }]
            }
        });

        let results = opencode_settings(&settings, "opencode.json");

        assert_eq!(
            crate::json::to_js_string(&placed(&results, "permission").unwrap()),
            r#"{"*":"ask","read":{"*":"allow",".env":"deny"},"glob":"allow","grep":"allow","list":"allow","edit":"allow","bash":{"git diff *":"deny","git push *":"ask"},"github_get_issue":"allow"}"#
        );
    }

    #[test]
    fn a_path_rule_is_relative_to_the_project() {
        let settings = json!({ "permissions": { "allow": [{ "edit": "./src/**" }] } });

        let results = opencode_settings(&settings, "opencode.json");

        assert_eq!(
            placed(&results, "permission"),
            Some(json!({ "edit": { "src/**": "allow" } }))
        );
    }

    #[test]
    fn an_absolute_path_rule_is_skipped() {
        let settings = json!({ "permissions": { "deny": [{ "read": "/etc/hosts" }] } });

        let results = opencode_settings(&settings, "opencode.json");

        assert_eq!(
            skips(&results),
            vec![
                r#"permissions.deny {"read":"/etc/hosts"}: OpenCode matches paths relative to the project, not absolute ones"#
            ]
        );
    }

    #[test]
    fn a_domain_rule_and_the_auto_mode_are_skipped() {
        let settings = json!({
            "permissions": { "mode": "auto", "deny": [{ "fetch": "example.com" }] }
        });

        let results = opencode_settings(&settings, "opencode.json");

        assert_eq!(
            skips(&results),
            vec![
                "permissions.mode auto: OpenCode has no reviewer mode",
                r#"permissions.deny {"fetch":"example.com"}: OpenCode's webfetch permission can't name a domain"#,
            ]
        );
    }

    #[test]
    fn effort_is_skipped_with_where_opencode_takes_it() {
        let results = opencode_settings(&json!({ "effort": "high" }), "opencode.json");

        assert_eq!(
            skips(&results),
            vec![
                "effort: OpenCode sets it per model as `provider/model#variant`, and an unknown variant fails the run; use passthrough.opencode"
            ]
        );
    }

    #[test]
    fn the_model_is_written_as_provider_slash_model() {
        let settings = json!({ "model": { "opencode": "anthropic/claude-sonnet-5-5" } });

        let results = opencode_settings(&settings, "opencode.json");

        assert_eq!(
            placed(&results, "model"),
            Some(json!("anthropic/claude-sonnet-5-5"))
        );
    }

    #[test]
    fn an_agent_keeps_only_its_description_and_becomes_a_subagent() {
        let md = "---\nname: reviewer\ndescription: Reviews diffs.\ntools: Read, Grep\nmodel: sonnet\n---\nReview it.\n";

        let out = opencode_markdown(md, true);

        assert_eq!(
            String::from_utf8(out).unwrap(),
            "---\ndescription: Reviews diffs.\nmode: subagent\n---\nReview it.\n"
        );
    }
}
