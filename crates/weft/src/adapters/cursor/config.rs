//! Cursor's own config (the editor and its CLI), for `weft apply`, in `~/.cursor` or a
//! project's `.cursor`: commands in `commands/`, sub-agents in `agents/`, MCP servers in
//! `mcp.json`, hooks in `hooks.json`, skills on the shared `.agents/skills` path, and
//! the project's AGENTS.md files (nested ones included). User rules live only in
//! Cursor's settings UI, so user-scope instructions have no place.
//!
//! Cursor also reads Claude Code's skills, agents and hooks (`.claude/skills`,
//! `.claude/agents`, `.claude/settings.json`) and the shared `.agents/skills`, with its
//! third-party import setting on (the default; always on in the CLI). When this apply
//! already writes those for another target, Cursor gets nothing extra, or it would load
//! each one twice and run each hook twice.
//!
//! Commands are always copied: whether Cursor follows a symlinked command file is
//! undocumented. No harness range: the CLI prints a date-hash version (e.g.
//! 2026.12.04-3564be9), not semver.
//! Source: docs.grok.com/build (Cursor's docs, Dec 2026), see harness-research.md.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::core::diagnostics::Result;
use crate::kit::config::{
    ApplyScope, ConfigAdapter, ConfigCtx, ConfigFormat, McpLaunch, Owned, PlaceResult, Placement,
    entries_for, passthrough_entries, permission_mode, place_agents_md,
    place_in_ignored_project_files, place_markdown_file, place_mcp, place_tree, read_hook_groups,
    read_settings, rules, skip,
};
use crate::kit::strings;
use crate::schema::Component;

/// Cursor's hooks.json event for a canonical (Claude Code) event: the mapping Cursor
/// applies when it runs Claude Code's own hooks, plus the two native events with the
/// same meaning that mapping predates (postToolUseFailure, subagentStart). Notification,
/// PermissionRequest and Claude's other events have no Cursor event.
/// Sources: docs.grok.com/build/agents-window/reference/third-party-hooks and
/// docs.grok.com/build/agents-window/hooks, "Hook categories" (Dec 2026).
pub fn cursor_event(event: &str) -> Option<&'static str> {
    Some(match event {
        "PreToolUse" => "preToolUse",
        "PostToolUse" => "postToolUse",
        "PostToolUseFailure" => "postToolUseFailure",
        "SubagentStart" => "subagentStart",
        "UserPromptSubmit" => "beforeSubmitPrompt",
        "Stop" => "stop",
        "SubagentStop" => "subagentStop",
        "SessionStart" => "sessionStart",
        "SessionEnd" => "sessionEnd",
        "PreCompact" => "preCompact",
        _ => return None,
    })
}

/// The canonical (Claude Code) event for a Cursor hook event, the inverse of
/// `cursor_event`; `None` for Cursor's own events (beforeShellExecution, ...).
pub fn canonical_event(cursor: &str) -> Option<&'static str> {
    const CANONICAL: [&str; 10] = [
        "PreToolUse",
        "PostToolUse",
        "PostToolUseFailure",
        "SubagentStart",
        "UserPromptSubmit",
        "Stop",
        "SubagentStop",
        "SessionStart",
        "SessionEnd",
        "PreCompact",
    ];
    CANONICAL
        .into_iter()
        .find(|e| cursor_event(e) == Some(cursor))
}

/// A Cursor tool matcher in Claude's tool names, the inverse of `cursor_matcher`:
/// `Shell` is `Bash`, and `Write` (which covers Claude's Edit and Write) is
/// `Edit|Write`.
pub fn claude_matcher(matcher: &str) -> String {
    static PLAIN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[A-Za-z_]+(\|[A-Za-z_]+)*$").unwrap());
    if !PLAIN.is_match(matcher) {
        return matcher.to_string();
    }
    let mut tools: Vec<&str> = Vec::new();
    for tool in matcher.split('|') {
        let names: &[&str] = match tool {
            "Shell" => &["Bash"],
            "Write" => &["Edit", "Write"],
            t => &[t][..],
        };
        for name in names {
            if !tools.contains(name) {
                tools.push(name);
            }
        }
    }
    tools.join("|")
}

/// A Claude tool matcher in Cursor's tool names (`Bash` is `Shell`, `Edit` is
/// `Write`). Only plain alternations (`Bash`, `Edit|Write`) are translated; anything
/// else passes through as is.
pub fn cursor_matcher(matcher: &str) -> String {
    static PLAIN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[A-Za-z_]+(\|[A-Za-z_]+)*$").unwrap());
    if !PLAIN.is_match(matcher) {
        return matcher.to_string();
    }
    let mut tools: Vec<&str> = Vec::new();
    for tool in matcher.split('|') {
        let tool = match tool {
            "Bash" => "Shell",
            "Edit" => "Write",
            t => t,
        };
        if !tools.contains(&tool) {
            tools.push(tool);
        }
    }
    tools.join("|")
}

/// One Cursor hooks.json entry per handler in a canonical hook group: the handler
/// without its `type`, plus the group's matcher on the events where Cursor matches the
/// same thing as Claude Code: the tool, or the subagent's type
/// (docs.grok.com/build/agents-window/hooks, "Available matchers by hook", Dec 2026).
pub fn cursor_hook_entries(event: &str, group: &Value) -> Vec<Value> {
    let matcher = group
        .get("matcher")
        .filter(|m| crate::js::truthy(Some(m)))
        .map(crate::js::to_string)
        .and_then(|matcher| match event {
            "PreToolUse" | "PostToolUse" | "PostToolUseFailure" => Some(cursor_matcher(&matcher)),
            "SubagentStart" | "SubagentStop" => Some(matcher),
            _ => None,
        });
    group
        .get("hooks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|handler| {
            let mut entry: Map<String, Value> = handler
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(k, _)| k.as_str() != "type")
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            if let Some(matcher) = &matcher {
                entry.insert("matcher".into(), matcher.clone().into());
            }
            Value::Object(entry)
        })
        .collect()
}

/// Cursor's `mcpServers` entry: `command` or `url` decides the transport, so there's
/// no `type`.
pub fn cursor_mcp_entry(launch: &McpLaunch) -> Value {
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
            entry.insert("url".into(), url.clone().into());
            if !headers.is_empty() {
                entry.insert("headers".into(), Value::Object(headers.clone()));
            }
        }
    }
    Value::Object(entry)
}

/// True when another target in this apply places `component` somewhere Cursor also
/// reads.
fn placed_by_another_target(component: &Component, ctx: &ConfigCtx, others: &[&str]) -> bool {
    others
        .iter()
        .any(|t| ctx.targets.iter().any(|c| c == t) && component.is_for(t))
}

pub struct CursorConfig;

impl ConfigAdapter for CursorConfig {
    fn target(&self) -> &'static str {
        "cursor"
    }

    fn name(&self) -> &'static str {
        "Cursor"
    }

    fn place(&self, component: &Component, ctx: &ConfigCtx) -> Result<Vec<PlaceResult>> {
        // Cursor has no per-developer variant of mcp.json or hooks.json. A local Claude
        // hook (settings.local.json) already reaches Cursor.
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
            "skill" => {
                if placed_by_another_target(component, ctx, &["claude", "codex", "pi"]) {
                    return Ok(Vec::new());
                }
                place_tree(ctx, reference, &format!(".agents/skills/{leaf}"))
            }
            "agent" => {
                if placed_by_another_target(component, ctx, &["claude"]) {
                    return Ok(Vec::new());
                }
                place_markdown_file(ctx, component, ".cursor/agents")
            }
            "command" => {
                let mut files = ctx.files(reference)?;
                if files.len() != 1 {
                    return Ok(Vec::new());
                }
                Ok(vec![PlaceResult::Place(Placement::file(
                    format!(".cursor/commands/{leaf}.md"),
                    files.remove(0).contents,
                ))])
            }
            "instructions" => {
                if ctx.scope == ApplyScope::User {
                    return Ok(Vec::new());
                }
                place_agents_md(component, ctx, "")
            }
            "mcp" => place_mcp(
                ctx,
                reference,
                ".cursor/mcp.json",
                ConfigFormat::Json,
                &["mcpServers"],
                |launch| Some(cursor_mcp_entry(launch)),
            ),
            "hook" => {
                if !reference.ends_with(".json")
                    || placed_by_another_target(component, ctx, &["claude"])
                {
                    return Ok(Vec::new());
                }
                let mut placements = vec![PlaceResult::Place(Placement::new(
                    ".cursor/hooks.json",
                    Owned::Entry {
                        format: ConfigFormat::Json,
                        key: strings(&["version"]),
                        value: json!(1),
                        shared: true,
                    },
                ))];
                for (event, group) in read_hook_groups(ctx, reference)? {
                    let Some(cursor_event) = cursor_event(&event) else {
                        continue;
                    };
                    for entry in cursor_hook_entries(&event, &group) {
                        placements.push(PlaceResult::Place(Placement::element(
                            ".cursor/hooks.json",
                            ConfigFormat::Json,
                            strings(&["hooks", cursor_event]),
                            entry,
                        )));
                    }
                }
                Ok(if placements.len() > 1 {
                    placements
                } else {
                    Vec::new()
                })
            }
            "settings" => {
                let settings = read_settings(ctx, reference)?;
                Ok(cursor_settings(&settings, ctx.scope == ApplyScope::User))
            }
            _ => Ok(Vec::new()),
        }
    }
}

/// A rule in the Cursor CLI's syntax, or none for a multi-word command, since how
/// `Shell(...)` matches arguments isn't documented.
fn cli_rule(rule: &Value) -> Option<String> {
    let s = |k: &str| rule.get(k).and_then(Value::as_str);
    if let Some(shell) = s("shell") {
        return (!shell.contains(' ')).then(|| format!("Shell({shell})"));
    }
    if let Some(read) = s("read") {
        return Some(format!("Read({read})"));
    }
    if let Some(edit) = s("edit") {
        return Some(format!("Write({edit})"));
    }
    if let Some(fetch) = s("fetch") {
        return Some(format!("WebFetch({fetch})"));
    }
    Some(format!(
        "Mcp({})",
        s("mcp").unwrap_or_default().replacen('/', ":", 1)
    ))
}

/// Cursor's settings (docs.grok.com/build, and the legacy CLI's docs, Dec 2026):
/// - The editor's run mode is set in its UI only. Its permissions.json
///   (~/.cursor/permissions.json, .cursor/permissions.json) holds allowlists, no deny:
///   terminalAllowlist (command prefixes) and mcpAllowlist ("server:tool"). Lists from
///   both files are concatenated.
/// - The CLI's ~/.cursor/cli-config.json has approvalMode (allowlist | auto-review |
///   unrestricted, global only), permissions.{allow,deny} with Shell(base), Read(glob),
///   Write(glob), WebFetch(domain), Mcp(server:tool), and
///   attribution.attributeCommitsToAgent / attributePRsToAgent. A project's
///   .cursor/cli.json takes permissions only.
fn cursor_settings(settings: &Value, user: bool) -> Vec<PlaceResult> {
    let cli_file = if user {
        ".cursor/cli-config.json"
    } else {
        ".cursor/cli.json"
    };
    let permissions_file = ".cursor/permissions.json";
    let json = ConfigFormat::Json;
    let element = |path: &str, k: &[&str], value: Value| {
        PlaceResult::Place(Placement::element(path, json, strings(k), value))
    };
    let mut out = Vec::new();

    let mode = permission_mode(settings);
    let cli_mode = mode.and_then(|m| match m {
        "ask" => Some("allowlist"),
        "auto" => Some("auto-review"),
        "bypass" => Some("unrestricted"),
        _ => None,
    });
    match (mode, cli_mode) {
        (Some(mode), _) if !user => out.push(skip(format!(
            "permissions.mode {mode}: Cursor's approval mode is user-wide (the editor's is set in its UI)"
        ))),
        (Some(_), Some(cli_mode)) => out.extend(entries_for(
            cli_file,
            json,
            &[],
            Some(&json!({ "approvalMode": cli_mode })),
        )),
        (Some(mode), None) => out.push(skip(format!(
            "permissions.mode {mode}: Cursor has no edits-only mode"
        ))),
        (None, _) => {}
    }

    for rule in rules(settings, "allow") {
        if let Some(shell) = rule.get("shell") {
            out.push(element(
                permissions_file,
                &["terminalAllowlist"],
                shell.clone(),
            ));
        }
        if let Some(mcp) = rule.get("mcp").and_then(Value::as_str) {
            out.push(element(
                permissions_file,
                &["mcpAllowlist"],
                mcp.replacen('/', ":", 1).into(),
            ));
        }
    }
    for name in ["allow", "deny"] {
        for rule in rules(settings, name) {
            match cli_rule(rule) {
                Some(value) => out.push(element(cli_file, &["permissions", name], value.into())),
                None => out.push(skip(format!(
                    "permissions.{name} {}: Cursor's CLI matches one-word commands only",
                    crate::json::to_js_string(rule)
                ))),
            }
        }
    }
    for rule in rules(settings, "ask") {
        out.push(skip(format!(
            "permissions.ask {}: Cursor has no ask list",
            crate::json::to_js_string(rule)
        )));
    }

    if crate::js::truthy(settings.get("model").and_then(|m| m.get("cursor"))) {
        out.push(skip("model: Cursor's model is chosen in the app"));
    }
    if crate::js::truthy(settings.get("effort")) {
        out.push(skip("effort: Cursor has no effort setting"));
    }
    if settings
        .get("env")
        .and_then(Value::as_object)
        .is_some_and(|env| !env.is_empty())
    {
        out.push(skip(
            "env: Cursor has no setting for command environment variables",
        ));
    }
    if settings.get("attribution") == Some(&Value::Bool(false)) {
        if user {
            out.extend(entries_for(
                cli_file,
                json,
                &["attribution"],
                Some(&json!({ "attributeCommitsToAgent": false, "attributePRsToAgent": false })),
            ));
        } else {
            out.push(skip("attribution: Cursor reads it from user settings only"));
        }
    }
    let passthrough = settings.get("passthrough").and_then(|p| p.get("cursor"));
    if crate::js::truthy(passthrough) && !user {
        out.push(skip(
            "passthrough: a project's .cursor/cli.json takes permissions only",
        ));
    } else {
        out.extend(passthrough_entries(cli_file, json, passthrough));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_matcher_uses_cursors_tool_names() {
        assert_eq!(cursor_matcher("Bash|Read"), "Shell|Read");
    }

    #[test]
    fn a_matcher_that_maps_two_tools_to_one_lists_it_once() {
        assert_eq!(cursor_matcher("Edit|Write"), "Write");
    }

    #[test]
    fn a_regex_matcher_passes_through() {
        assert_eq!(cursor_matcher("mcp__.*"), "mcp__.*");
    }

    #[test]
    fn a_hook_entry_drops_the_handler_type_and_adds_the_matcher() {
        let group =
            json!({ "matcher": "Bash", "hooks": [{ "type": "command", "command": "lint" }] });

        assert_eq!(
            cursor_hook_entries("PreToolUse", &group),
            vec![json!({ "command": "lint", "matcher": "Shell" })]
        );
    }

    #[test]
    fn a_failed_tool_hook_keeps_its_matcher_in_cursors_tool_names() {
        let group =
            json!({ "matcher": "Bash", "hooks": [{ "type": "command", "command": "note" }] });

        assert_eq!(
            cursor_hook_entries("PostToolUseFailure", &group),
            vec![json!({ "command": "note", "matcher": "Shell" })]
        );
    }

    #[test]
    fn a_subagent_start_matcher_is_kept_as_written() {
        let group =
            json!({ "matcher": "Bash|explore", "hooks": [{ "type": "command", "command": "hi" }] });

        assert_eq!(
            cursor_hook_entries("SubagentStart", &group),
            vec![json!({ "command": "hi", "matcher": "Bash|explore" })]
        );
    }

    #[test]
    fn a_subagent_stop_matcher_is_kept_as_written() {
        let group =
            json!({ "matcher": "explore", "hooks": [{ "type": "command", "command": "bye" }] });

        assert_eq!(
            cursor_hook_entries("SubagentStop", &group),
            vec![json!({ "command": "bye", "matcher": "explore" })]
        );
    }

    #[test]
    fn a_matcher_on_a_non_tool_event_is_dropped() {
        let group =
            json!({ "matcher": "startup", "hooks": [{ "type": "command", "command": "hi" }] });

        assert_eq!(
            cursor_hook_entries("SessionStart", &group),
            vec![json!({ "command": "hi" })]
        );
    }

    #[test]
    fn a_stdio_entry_has_no_type() {
        let launch = McpLaunch::Stdio {
            command: "srv".into(),
            args: vec!["--x".into()],
            env: Map::new(),
        };

        assert_eq!(
            cursor_mcp_entry(&launch),
            json!({ "command": "srv", "args": ["--x"] })
        );
    }

    #[test]
    fn a_multi_word_shell_rule_has_no_cli_form() {
        assert_eq!(cli_rule(&json!({ "shell": "git push" })), None);
    }

    #[test]
    fn an_mcp_rule_uses_a_colon() {
        assert_eq!(
            cli_rule(&json!({ "mcp": "github/create_issue" })),
            Some("Mcp(github:create_issue)".into())
        );
    }

    #[test]
    fn a_project_mode_is_skipped_as_user_wide() {
        let settings = json!({ "permissions": { "mode": "ask" } });

        assert_eq!(
            cursor_settings(&settings, false),
            vec![skip(
                "permissions.mode ask: Cursor's approval mode is user-wide (the editor's is set in its UI)"
            )]
        );
    }

    #[test]
    fn a_user_mode_is_the_clis_approval_mode() {
        let settings = json!({ "permissions": { "mode": "bypass" } });

        assert_eq!(
            cursor_settings(&settings, true),
            vec![PlaceResult::Place(Placement::entry(
                ".cursor/cli-config.json",
                ConfigFormat::Json,
                strings(&["approvalMode"]),
                json!("unrestricted"),
            ))]
        );
    }

    #[test]
    fn an_empty_env_is_nothing_to_report() {
        let settings = json!({ "env": {} });

        assert_eq!(cursor_settings(&settings, true), vec![]);
    }

    #[test]
    fn a_non_empty_env_is_reported_as_unsupported() {
        let settings = json!({ "env": { "CI": "1" } });

        assert_eq!(
            cursor_settings(&settings, true),
            vec![skip(
                "env: Cursor has no setting for command environment variables"
            )]
        );
    }
}
