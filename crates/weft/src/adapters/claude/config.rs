//! Claude Code's own config, for `weft apply`. User scope: `~/.claude/{skills,agents,
//! commands}`, `~/.claude/CLAUDE.md`, MCP servers in `~/.claude.json` (where `claude
//! mcp add --scope user` puts them), hooks in `~/.claude/settings.json`. Project scope:
//! the same under `.claude/`, MCP servers in `.mcp.json`, and CLAUDE.md as an import of
//! AGENTS.md, which the other harnesses read, so the instructions live in one file.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::core::diagnostics::Result;
use crate::kit::HarnessCompat;
use crate::kit::config::{
    ApplyScope, ConfigAdapter, ConfigCtx, ConfigFormat, McpLaunch, PlaceResult, Placement, key,
    passthrough_entries, place_file, place_tree, read_hook_groups, read_mcp_server, read_settings,
    skip,
};
use crate::schema::Component;

use super::{CLAUDE_CODE_NAME, CLAUDE_CODE_RANGE, CLAUDE_CODE_VERSION_COMMAND};

/// Claude Code's `mcpServers` entry, as `claude mcp add-json` writes it.
pub fn mcp_entry(launch: &McpLaunch) -> Value {
    match launch {
        McpLaunch::Stdio { command, args, env } => {
            json!({ "type": "stdio", "command": command, "args": args, "env": env })
        }
        McpLaunch::Remote {
            transport,
            url,
            headers,
        } => {
            let mut entry = Map::new();
            entry.insert("type".into(), (*transport).into());
            entry.insert("url".into(), url.clone().into());
            if !headers.is_empty() {
                entry.insert("headers".into(), Value::Object(headers.clone()));
            }
            Value::Object(entry)
        }
    }
}

pub struct ClaudeConfig {
    compat: HarnessCompat,
}

impl Default for ClaudeConfig {
    fn default() -> Self {
        ClaudeConfig {
            compat: HarnessCompat {
                name: CLAUDE_CODE_NAME,
                version_command: Some(CLAUDE_CODE_VERSION_COMMAND),
                range: CLAUDE_CODE_RANGE,
                marketplace: None,
            },
        }
    }
}

/// A single-file component (agent, command) as `<dir>/<leaf>.md`, or a directory as-is.
fn place_markdown(ctx: &ConfigCtx, component: &Component, dir: &str) -> Result<Vec<PlaceResult>> {
    let reference = component.reference();
    let files = ctx.files(reference)?;
    let leaf = component.leaf_name();
    if files.len() == 1 && files[0].rel.ends_with(".md") {
        return Ok(vec![place_file(
            ctx,
            reference,
            &format!("{dir}/{leaf}.md"),
        )?]);
    }
    place_tree(ctx, reference, &format!("{dir}/{leaf}"))
}

fn hook_placements(ctx: &ConfigCtx, reference: &str, path: &str) -> Result<Vec<PlaceResult>> {
    if !reference.ends_with(".json") {
        return Ok(Vec::new());
    }
    Ok(read_hook_groups(ctx, reference)?
        .into_iter()
        .map(|(event, group)| {
            PlaceResult::Place(Placement::element(
                path,
                ConfigFormat::Json,
                key(&["hooks", &event]),
                group,
            ))
        })
        .collect())
}

/// One developer's Claude config for a project: MCP servers in Claude's own local
/// scope (`~/.claude.json` under the project's path), hooks in
/// `.claude/settings.local.json`, instructions in `CLAUDE.local.md`.
fn place_local(component: &Component, ctx: &ConfigCtx) -> Result<Vec<PlaceResult>> {
    let reference = component.reference();
    match component.kind() {
        "mcp" => {
            let Some(server) = read_mcp_server(ctx, reference)? else {
                return Ok(Vec::new());
            };
            Ok(vec![PlaceResult::Place(Placement::entry(
                format!("{}/.claude.json", ctx.home),
                ConfigFormat::Json,
                key(&["projects", &ctx.base, "mcpServers", &server.name]),
                mcp_entry(&server.launch),
            ))])
        }
        "hook" => hook_placements(ctx, reference, ".claude/settings.local.json"),
        "instructions" if component.instructions_dir().is_empty() => Ok(vec![PlaceResult::Place(
            Placement::file("CLAUDE.local.md", ctx.read(reference)?),
        )]),
        "settings" => settings(ctx, reference),
        _ => Ok(Vec::new()),
    }
}

impl ConfigAdapter for ClaudeConfig {
    fn target(&self) -> &'static str {
        "claude"
    }

    fn name(&self) -> &'static str {
        "Claude Code"
    }

    fn harness(&self) -> Option<&HarnessCompat> {
        Some(&self.compat)
    }

    fn place(&self, component: &Component, ctx: &ConfigCtx) -> Result<Vec<PlaceResult>> {
        if ctx.scope == ApplyScope::Local {
            return place_local(component, ctx);
        }
        let reference = component.reference();
        match component.kind() {
            "skill" => place_tree(
                ctx,
                reference,
                &format!(".claude/skills/{}", component.leaf_name()),
            ),
            "agent" => place_markdown(ctx, component, ".claude/agents"),
            "command" => place_markdown(ctx, component, ".claude/commands"),
            "instructions" => {
                let dir = component.instructions_dir();
                if ctx.scope == ApplyScope::User {
                    if !dir.is_empty() {
                        return Ok(Vec::new());
                    }
                    return Ok(vec![PlaceResult::Place(Placement::file(
                        ".claude/CLAUDE.md",
                        ctx.read(reference)?,
                    ))]);
                }
                let prefix = if dir.is_empty() {
                    String::new()
                } else {
                    format!("{dir}/")
                };
                Ok(vec![
                    PlaceResult::Place(Placement::file(
                        format!("{prefix}AGENTS.md"),
                        ctx.read(reference)?,
                    )),
                    PlaceResult::Place(Placement::file(
                        format!("{prefix}CLAUDE.md"),
                        "@AGENTS.md\n",
                    )),
                ])
            }
            "mcp" => {
                let Some(server) = read_mcp_server(ctx, reference)? else {
                    return Ok(Vec::new());
                };
                let file = if ctx.scope == ApplyScope::User {
                    ".claude.json"
                } else {
                    ".mcp.json"
                };
                Ok(vec![PlaceResult::Place(Placement::entry(
                    file,
                    ConfigFormat::Json,
                    key(&["mcpServers", &server.name]),
                    mcp_entry(&server.launch),
                ))])
            }
            "hook" => hook_placements(ctx, reference, ".claude/settings.json"),
            "settings" => settings(ctx, reference),
            _ => Ok(Vec::new()),
        }
    }
}

/// Claude Code's names for weft's permission modes.
fn mode_name(mode: &str) -> &'static str {
    match mode {
        "ask" => "default",
        "accept-edits" => "acceptEdits",
        "auto" => "auto",
        _ => "bypassPermissions",
    }
}

/// A rule in Claude's syntax. A command prefix is written bare and with ` *`, so it
/// matches the command alone and with arguments.
pub fn claude_rules(rule: &Value) -> Vec<String> {
    let s = |k: &str| rule.get(k).and_then(Value::as_str);
    if let Some(shell) = s("shell") {
        return vec![format!("Bash({shell})"), format!("Bash({shell} *)")];
    }
    if let Some(read) = s("read") {
        return vec![format!("Read({read})")];
    }
    if let Some(edit) = s("edit") {
        return vec![format!("Edit({edit})")];
    }
    if let Some(fetch) = s("fetch") {
        return vec![format!("WebFetch(domain:{fetch})")];
    }
    let mcp = s("mcp").unwrap_or_default();
    let mut parts = mcp.split('/');
    let server = parts.next().unwrap_or_default();
    let tool = parts.next().unwrap_or("undefined");
    vec![format!("mcp__{server}__{tool}")]
}

/// Claude Code's settings, from code.claude.com/docs/en/settings and
/// /docs/en/permission-modes (Claude Code 2.1.332): `auto` and `bypassPermissions` are
/// read only from user settings; `effortLevel` has no `max` and is ignored at the user
/// scope for current models, which take `modelSettings.<model>.effortLevel`; project
/// and local `env` can't set the config dir, home, temp dir, XDG or OTEL exporters.
fn settings(ctx: &ConfigCtx, reference: &str) -> Result<Vec<PlaceResult>> {
    static PROJECT_ENV_DROPPED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(CLAUDE_CONFIG_DIR|HOME|TMPDIR|XDG_.*|OTEL_EXPORTER_.*)$").unwrap()
    });
    let settings = read_settings(ctx, reference)?;
    let path = if ctx.scope == ApplyScope::Local {
        ".claude/settings.local.json"
    } else {
        ".claude/settings.json"
    };
    let entry = |k: Vec<String>, value: Value| {
        PlaceResult::Place(Placement::entry(path, ConfigFormat::Json, k, value))
    };
    let mut out = Vec::new();
    let permissions = settings.get("permissions");
    let mode = permissions
        .and_then(|p| p.get("mode"))
        .and_then(Value::as_str);
    let user = ctx.scope == ApplyScope::User;
    if let Some(mode) = mode {
        if matches!(mode, "auto" | "bypass") && !user {
            out.push(skip(format!(
                "permissions.mode {mode}: Claude Code reads {} only from user settings",
                mode_name(mode)
            )));
        } else {
            out.push(entry(
                key(&["permissions", "defaultMode"]),
                mode_name(mode).into(),
            ));
        }
    }
    for list in ["allow", "ask", "deny"] {
        for rule in permissions
            .and_then(|p| p.get(list))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            for value in claude_rules(rule) {
                out.push(PlaceResult::Place(Placement::element(
                    path,
                    ConfigFormat::Json,
                    key(&["permissions", list]),
                    value.into(),
                )));
            }
        }
    }
    let model = settings
        .get("model")
        .and_then(|m| m.get("claude"))
        .and_then(Value::as_str);
    if let Some(model) = model {
        out.push(entry(key(&["model"]), model.into()));
    }
    match settings.get("effort").and_then(Value::as_str) {
        Some("max") => out.push(skip("effort max: Claude Code's highest effort level is xhigh")),
        Some(effort) if !user => out.push(entry(key(&["effortLevel"]), effort.into())),
        Some(effort) => match model {
            Some(model) => out.push(entry(key(&["modelSettings", model, "effortLevel"]), effort.into())),
            None => out.push(skip(
                "effort: Claude Code ignores a user-scope effortLevel for current models; set model.claude so it can go under modelSettings",
            )),
        },
        None => {}
    }
    for (name, value) in settings
        .get("env")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        if !user && PROJECT_ENV_DROPPED.is_match(name) {
            out.push(skip(format!(
                "env {name}: Claude Code ignores it in project and local settings"
            )));
        } else {
            out.push(entry(key(&["env", name]), value.clone()));
        }
    }
    if settings.get("attribution") == Some(&Value::Bool(false)) {
        out.push(entry(key(&["attribution"]), false.into()));
    }
    out.extend(passthrough_entries(
        path,
        ConfigFormat::Json,
        settings.get("passthrough").and_then(|p| p.get("claude")),
    ));
    Ok(out)
}

/// Claude Desktop's local MCP servers, in claude_desktop_config.json. It takes stdio
/// servers only (remote ones are connectors added in the app), and on WSL their
/// commands run on Windows. Desktop has no file-based skills, agents or hooks.
pub struct ClaudeDesktopConfig;

impl ConfigAdapter for ClaudeDesktopConfig {
    fn target(&self) -> &'static str {
        "claude-desktop"
    }

    fn name(&self) -> &'static str {
        "Claude Desktop"
    }

    fn place(&self, component: &Component, ctx: &ConfigCtx) -> Result<Vec<PlaceResult>> {
        use crate::kit::config::Os;
        if ctx.scope != ApplyScope::User || component.kind() != "mcp" {
            return Ok(Vec::new());
        }
        let path = if ctx.platform.os == Os::Darwin {
            Some("Library/Application Support/Claude/claude_desktop_config.json".to_string())
        } else if ctx.platform.os == Os::Win32 {
            // %APPDATA% under the user's profile.
            Some("AppData/Roaming/Claude/claude_desktop_config.json".to_string())
        } else {
            // On WSL the app is the Windows one, configured under the Windows profile.
            ctx.platform
                .windows_home
                .as_ref()
                .map(|h| format!("{h}/AppData/Roaming/Claude/claude_desktop_config.json"))
        };
        let server = read_mcp_server(ctx, component.reference())?;
        let (Some(path), Some(server)) = (path, server) else {
            return Ok(Vec::new());
        };
        let McpLaunch::Stdio { command, args, env } = server.launch else {
            return Ok(Vec::new());
        };
        let mut value = Map::new();
        value.insert("command".into(), command.into());
        value.insert("args".into(), Value::Array(args));
        if !env.is_empty() {
            value.insert("env".into(), Value::Object(env));
        }
        Ok(vec![PlaceResult::Place(Placement::entry(
            path,
            ConfigFormat::Json,
            key(&["mcpServers", &server.name]),
            Value::Object(value),
        ))])
    }
}
