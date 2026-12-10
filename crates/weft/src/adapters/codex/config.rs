//! Codex's own config, for `weft apply`: skills on the shared `.agents/skills` path,
//! subagents as TOML in `.codex/agents`, MCP servers as tables in `.codex/config.toml`,
//! and hooks in `.codex/hooks.json` (the same shape as Claude's), under `$HOME` or a
//! project alike. Instructions are `~/.codex/AGENTS.md` or the project's AGENTS.md.
//! Commands are skipped: Codex removed custom prompts in 0.118.

use serde_json::{Map, Value};

use crate::core::diagnostics::{Error, Result};
use crate::kit::HarnessCompat;
use crate::kit::config::{
    ApplyScope, ConfigAdapter, ConfigCtx, ConfigFormat, McpLaunch, PlaceResult, Placement,
    entries_for, key, passthrough_entries, place_agents_md, place_in_ignored_project_files,
    place_tree, read_hook_groups, read_mcp_server, read_settings, skip,
};
use crate::kit::frontmatter;
use crate::schema::Component;

use super::{CODEX_CLI_NAME, CODEX_CLI_RANGE, CODEX_CLI_VERSION_COMMAND, agent};

/// Codex's `[mcp_servers.<name>]` table. Codex speaks stdio and streamable HTTP only,
/// so an SSE server has no Codex form.
pub fn codex_mcp_table(launch: &McpLaunch) -> Option<Value> {
    let mut table = Map::new();
    match launch {
        McpLaunch::Stdio { command, args, env } => {
            table.insert("command".into(), command.clone().into());
            if !args.is_empty() {
                table.insert("args".into(), Value::Array(args.clone()));
            }
            if !env.is_empty() {
                table.insert("env".into(), Value::Object(env.clone()));
            }
        }
        McpLaunch::Remote { transport, .. } if *transport == "sse" => return None,
        McpLaunch::Remote { url, headers, .. } => {
            table.insert("url".into(), url.clone().into());
            if !headers.is_empty() {
                table.insert("http_headers".into(), Value::Object(headers.clone()));
            }
        }
    }
    Some(Value::Object(table))
}

pub struct CodexConfig {
    compat: HarnessCompat,
}

impl Default for CodexConfig {
    fn default() -> Self {
        CodexConfig {
            compat: HarnessCompat {
                name: CODEX_CLI_NAME,
                version_command: Some(CODEX_CLI_VERSION_COMMAND),
                range: CODEX_CLI_RANGE,
                marketplace: None,
            },
        }
    }
}

impl ConfigAdapter for CodexConfig {
    fn target(&self) -> &'static str {
        "codex"
    }

    fn name(&self) -> &'static str {
        "Codex"
    }

    fn harness(&self) -> Option<&HarnessCompat> {
        Some(&self.compat)
    }

    fn place(&self, component: &Component, ctx: &ConfigCtx) -> Result<Vec<PlaceResult>> {
        // Codex has no per-developer config file (no config.local.toml), and
        // AGENTS.override.md replaces AGENTS.md rather than adding to it.
        if ctx.scope == ApplyScope::Local {
            return place_in_ignored_project_files(
                self,
                component,
                ctx,
                &["mcp", "hook", "settings"],
            );
        }
        let reference = component.reference();
        let leaf = component.leaf_name();
        match component.kind() {
            "skill" => place_tree(ctx, reference, &format!(".agents/skills/{leaf}")),
            "agent" => {
                let files = ctx.files(reference)?;
                let [file] = files.as_slice() else {
                    return Ok(Vec::new());
                };
                let md = String::from_utf8_lossy(&file.contents);
                let fm = frontmatter::parse(&md)
                    .map_err(|e| Error::msg(format!("{reference}: frontmatter: {e}")))?;
                let name = fm.get("name").and_then(Value::as_str).unwrap_or(&leaf);
                let description = fm.get("description").and_then(Value::as_str).unwrap_or("");
                // Codex skips an agent file missing either, with a startup warning
                // (agent-roles/src/loader.rs, 0.139 through 0.175).
                if description.trim().is_empty() || crate::js::trim(&fm.body).is_empty() {
                    return Ok(vec![skip(
                        "Codex requires a subagent to have a description and instructions",
                    )]);
                }
                Ok(vec![PlaceResult::Place(Placement::file(
                    format!(".codex/agents/{leaf}.toml"),
                    agent::render_agent_toml(name, description, &fm.body),
                ))])
            }
            // Codex removed custom prompts (~/.codex/prompts) in 0.118.
            "command" => Ok(vec![skip(
                "Codex has no custom commands since 0.118; ship it as a skill instead",
            )]),
            "instructions" => place_agents_md(component, ctx, ".codex/AGENTS.md"),
            "mcp" => {
                let Some(server) = read_mcp_server(ctx, reference)? else {
                    return Ok(Vec::new());
                };
                let Some(table) = codex_mcp_table(&server.launch) else {
                    return Ok(Vec::new());
                };
                Ok(vec![PlaceResult::Place(Placement::entry(
                    ".codex/config.toml",
                    ConfigFormat::Toml,
                    key(&["mcp_servers", &server.name]),
                    table,
                ))])
            }
            "hook" => {
                if !reference.ends_with(".json") {
                    return Ok(Vec::new());
                }
                Ok(read_hook_groups(ctx, reference)?
                    .into_iter()
                    .map(|(event, group)| {
                        PlaceResult::Place(Placement::element(
                            ".codex/hooks.json",
                            ConfigFormat::Json,
                            key(&["hooks", &event]),
                            group,
                        ))
                    })
                    .collect())
            }
            "settings" => {
                let settings = read_settings(ctx, reference)?;
                Ok(codex_settings(
                    &settings,
                    &ctx.plugin.owner.namespace,
                    &ctx.plugin.name,
                ))
            }
            _ => Ok(Vec::new()),
        }
    }
}

/// Codex's keys for weft's permission modes; none for `accept-edits`. The reviewer is
/// set explicitly for `ask`: a user-level auto_review would otherwise answer the
/// prompts `ask` means to show.
fn mode_keys(mode: &str) -> Option<Value> {
    let pairs: &[(&str, &str)] = match mode {
        "ask" => &[
            ("approval_policy", "on-request"),
            ("sandbox_mode", "read-only"),
            ("approvals_reviewer", "user"),
        ],
        "auto" => &[
            ("approval_policy", "on-request"),
            ("sandbox_mode", "workspace-write"),
            ("approvals_reviewer", "auto_review"),
        ],
        "bypass" => &[
            ("approval_policy", "never"),
            ("sandbox_mode", "danger-full-access"),
        ],
        _ => return None,
    };
    Some(Value::Object(
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), Value::from(*v)))
            .collect(),
    ))
}

/// A shell rule as a Codex Starlark `prefix_rule`, one pattern element per word.
fn prefix_rule(shell: &str, decision: &str) -> String {
    let pattern: Vec<String> = shell
        .split(' ')
        .map(|w| crate::json::to_js_string(&Value::from(w)))
        .collect();
    format!(
        "prefix_rule(pattern = [{}], decision = \"{decision}\")",
        pattern.join(", ")
    )
}

/// Codex's settings in config.toml, from its config reference and
/// agent-approvals-security docs (Codex 0.174.0):
/// - approval_policy (on-request | never | granular) and sandbox_mode (read-only |
///   workspace-write | danger-full-access) are separate, plus approvals_reviewer =
///   "auto_review" for a reviewer subagent. Codex has no edits-only mode:
///   workspace-write also runs sandboxed commands unasked.
/// - Shell rules are Starlark files in .codex/rules (or ~/.codex/rules):
///   prefix_rule(pattern = [...], decision = "allow" | "prompt" | "forbidden"). An
///   "allow" runs the command outside the sandbox without asking, which is broader
///   than other harnesses' allow, so allow rules aren't written.
/// - model, model_reasoning_effort, shell_environment_policy.set (env for spawned
///   commands only).
fn codex_settings(settings: &Value, namespace: &str, plugin: &str) -> Vec<PlaceResult> {
    let path = ".codex/config.toml";
    let toml = ConfigFormat::Toml;
    let mut out = Vec::new();
    let permissions = settings.get("permissions");
    let list = |name: &str| {
        permissions
            .and_then(|p| p.get(name))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };

    if let Some(mode) = permissions
        .and_then(|p| p.get("mode"))
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
    {
        match mode_keys(mode) {
            Some(keys) => out.extend(entries_for(path, toml, &[], Some(&keys))),
            None => out.push(skip(
                "permissions.mode accept-edits: Codex has no edits-only mode (workspace-write also runs commands unasked)",
            )),
        }
    }

    let mut rules = Vec::new();
    for rule in list("allow") {
        out.push(skip(format!(
            "permissions.allow {}: a Codex allow rule runs the command outside the sandbox, so it isn't written",
            crate::json::to_js_string(&rule)
        )));
    }
    for (name, decision) in [("ask", "prompt"), ("deny", "forbidden")] {
        for rule in list(name) {
            match rule.get("shell").and_then(Value::as_str) {
                Some(shell) => rules.push(prefix_rule(shell, decision)),
                None => out.push(skip(format!(
                    "permissions.{name} {}: Codex rules match commands only",
                    crate::json::to_js_string(&rule)
                ))),
            }
        }
    }
    if !rules.is_empty() {
        out.push(PlaceResult::Place(Placement::file(
            format!(".codex/rules/{plugin}.rules"),
            format!(
                "# Written by weft from {namespace}/{plugin}.\n{}\n",
                rules.join("\n")
            ),
        )));
    }

    let model = settings.get("model").and_then(|m| m.get("codex"));
    if crate::js::truthy(model) {
        out.push(entry(path, toml, "model", model.cloned()));
    }
    let effort = settings.get("effort");
    if crate::js::truthy(effort) {
        out.push(entry(path, toml, "model_reasoning_effort", effort.cloned()));
    }
    out.extend(entries_for(
        path,
        toml,
        &["shell_environment_policy", "set"],
        settings.get("env"),
    ));
    if settings.get("attribution") == Some(&Value::Bool(false)) {
        out.push(skip(
            "attribution: Codex has no setting for commit or PR attribution",
        ));
    }
    out.extend(passthrough_entries(
        path,
        toml,
        settings.get("passthrough").and_then(|p| p.get("codex")),
    ));
    out
}

fn entry(path: &str, format: ConfigFormat, name: &str, value: Option<Value>) -> PlaceResult {
    PlaceResult::Place(Placement::entry(
        path,
        format,
        key(&[name]),
        value.unwrap_or(Value::Null),
    ))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn placed(results: &[PlaceResult]) -> Vec<(String, Vec<String>, Value)> {
        results
            .iter()
            .filter_map(|r| match r {
                PlaceResult::Place(Placement {
                    path,
                    owned: crate::kit::config::Owned::Entry { key, value, .. },
                    ..
                }) => Some((path.clone(), key.clone(), value.clone())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn an_sse_server_has_no_codex_table() {
        let launch = McpLaunch::Remote {
            transport: "sse",
            url: "https://x.test/sse".into(),
            headers: Map::new(),
        };

        assert_eq!(codex_mcp_table(&launch), None);
    }

    #[test]
    fn a_remote_servers_headers_are_http_headers() {
        let launch = McpLaunch::Remote {
            transport: "http",
            url: "https://x.test/mcp".into(),
            headers: json!({ "Authorization": "Bearer t" })
                .as_object()
                .cloned()
                .unwrap(),
        };

        assert_eq!(
            codex_mcp_table(&launch),
            Some(
                json!({ "url": "https://x.test/mcp", "http_headers": { "Authorization": "Bearer t" } })
            )
        );
    }

    #[test]
    fn a_stdio_server_without_args_or_env_is_only_its_command() {
        let launch = McpLaunch::Stdio {
            command: "srv".into(),
            args: Vec::new(),
            env: Map::new(),
        };

        assert_eq!(codex_mcp_table(&launch), Some(json!({ "command": "srv" })));
    }

    #[test]
    fn a_shell_rule_becomes_a_prefix_rule_per_word() {
        assert_eq!(
            prefix_rule("git push", "forbidden"),
            r#"prefix_rule(pattern = ["git", "push"], decision = "forbidden")"#
        );
    }

    #[test]
    fn ask_and_deny_shell_rules_are_written_to_a_rules_file() {
        let settings = json!({ "permissions": { "ask": [{ "shell": "npm publish" }], "deny": [{ "shell": "rm" }] } });

        let out = codex_settings(&settings, "com.acme", "tools");

        assert_eq!(
            out,
            vec![PlaceResult::Place(Placement::file(
                ".codex/rules/tools.rules",
                "# Written by weft from com.acme/tools.\nprefix_rule(pattern = [\"npm\", \"publish\"], decision = \"prompt\")\nprefix_rule(pattern = [\"rm\"], decision = \"forbidden\")\n",
            ))]
        );
    }

    #[test]
    fn an_allow_rule_is_skipped() {
        let settings = json!({ "permissions": { "allow": [{ "shell": "ls" }] } });

        let out = codex_settings(&settings, "com.acme", "tools");

        assert_eq!(
            out,
            vec![skip(
                "permissions.allow {\"shell\":\"ls\"}: a Codex allow rule runs the command outside the sandbox, so it isn't written"
            )]
        );
    }

    #[test]
    fn bypass_sets_approval_policy_and_sandbox_mode() {
        let settings = json!({ "permissions": { "mode": "bypass" } });

        let out = codex_settings(&settings, "com.acme", "tools");

        assert_eq!(
            placed(&out),
            vec![
                (
                    ".codex/config.toml".into(),
                    key(&["approval_policy"]),
                    json!("never")
                ),
                (
                    ".codex/config.toml".into(),
                    key(&["sandbox_mode"]),
                    json!("danger-full-access")
                ),
            ]
        );
    }

    #[test]
    fn env_goes_under_shell_environment_policy_set() {
        let settings = json!({ "env": { "CI": "1" } });

        let out = codex_settings(&settings, "com.acme", "tools");

        assert_eq!(
            placed(&out),
            vec![(
                ".codex/config.toml".into(),
                key(&["shell_environment_policy", "set", "CI"]),
                json!("1")
            )]
        );
    }
}
