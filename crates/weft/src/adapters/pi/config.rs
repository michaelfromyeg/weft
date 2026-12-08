//! pi's and oh-my-pi's own config, for `weft apply`. Both read the AGENTS.md in their
//! agent dir, and a project's at its root.

use serde_json::{Map, Value, json};

use crate::core::diagnostics::Result;
use crate::kit::HarnessCompat;
use crate::kit::config::{
    ApplyScope, ConfigAdapter, ConfigCtx, ConfigFormat, McpLaunch, PlaceResult, Placement,
    entries_for, key, place_agents_md, place_file, place_in_ignored_project_files, place_tree,
    read_mcp_server, read_settings, skip,
};
use crate::schema::Component;

/// A single Markdown file placed as `<dir>/<leaf>.md`; anything else has no place.
fn place_markdown_file(
    ctx: &ConfigCtx,
    component: &Component,
    dir: &str,
) -> Result<Vec<PlaceResult>> {
    let reference = component.reference();
    let files = ctx.files(reference)?;
    if !(files.len() == 1 && files[0].rel.ends_with(".md")) {
        return Ok(Vec::new());
    }
    Ok(vec![place_file(
        ctx,
        reference,
        &format!("{dir}/{}.md", component.leaf_name()),
    )?])
}

fn mcp_entry(
    ctx: &ConfigCtx,
    reference: &str,
    file: &str,
    render: fn(&McpLaunch) -> Option<Value>,
) -> Result<Option<Placement>> {
    let Some(server) = read_mcp_server(ctx, reference)? else {
        return Ok(None);
    };
    Ok(render(&server.launch).map(|value| {
        Placement::entry(
            file,
            ConfigFormat::Json,
            key(&["mcpServers", &server.name]),
            value,
        )
    }))
}

/// A stdio server's `command`, `args` and (non-empty) `env`, as both pi and omp take it.
fn stdio_entry(command: &str, args: &[Value], env: &Map<String, Value>) -> Map<String, Value> {
    let mut entry = Map::new();
    entry.insert("command".into(), command.into());
    entry.insert("args".into(), Value::Array(args.to_vec()));
    if !env.is_empty() {
        entry.insert("env".into(), Value::Object(env.clone()));
    }
    entry
}

/// pi's mcp.json entry: stdio or streamable HTTP; pi does not speak legacy SSE.
pub fn pi_mcp_entry(launch: &McpLaunch) -> Option<Value> {
    match launch {
        McpLaunch::Stdio { command, args, env } => {
            Some(Value::Object(stdio_entry(command, args, env)))
        }
        McpLaunch::Remote { transport, .. } if *transport == "sse" => None,
        McpLaunch::Remote { url, headers, .. } => {
            let mut entry = Map::new();
            entry.insert("url".into(), url.clone().into());
            if !headers.is_empty() {
                entry.insert("headers".into(), Value::Object(headers.clone()));
            }
            Some(Value::Object(entry))
        }
    }
}

/// omp's mcp.json entry: Claude's shape, `type` included, SSE supported.
pub fn omp_mcp_entry(launch: &McpLaunch) -> Option<Value> {
    match launch {
        McpLaunch::Stdio { command, args, env } => {
            Some(Value::Object(stdio_entry(command, args, env)))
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
            Some(Value::Object(entry))
        }
    }
}

/// pi's config, in `~/.pi/agent` or a project's `.pi`: prompt templates in `prompts/`,
/// MCP servers in `mcp.json`, and skills on the shared `.agents/skills` path.
/// Instructions are `~/.pi/agent/AGENTS.md` or the project's AGENTS.md. pi has no
/// sub-agents, and its hooks are TypeScript extensions, so neither kind has a place.
pub struct PiConfig {
    compat: HarnessCompat,
}

impl Default for PiConfig {
    fn default() -> Self {
        PiConfig {
            // Formats checked against pi 1.8.0's docs.
            compat: HarnessCompat {
                name: "pi",
                version_command: Some("pi --version"),
                range: ">=1.0.0 <2.0.0",
                marketplace: None,
            },
        }
    }
}

impl ConfigAdapter for PiConfig {
    fn target(&self) -> &'static str {
        "pi"
    }

    fn name(&self) -> &'static str {
        "pi"
    }

    fn harness(&self) -> Option<&HarnessCompat> {
        Some(&self.compat)
    }

    fn place(&self, component: &Component, ctx: &ConfigCtx) -> Result<Vec<PlaceResult>> {
        if ctx.scope == ApplyScope::Local {
            return place_in_ignored_project_files(self, component, ctx, &["mcp", "settings"]);
        }
        let reference = component.reference();
        let root = if ctx.scope == ApplyScope::User {
            ".pi/agent"
        } else {
            ".pi"
        };
        match component.kind() {
            "skill" => place_tree(
                ctx,
                reference,
                &format!(".agents/skills/{}", component.leaf_name()),
            ),
            "command" => place_markdown_file(ctx, component, &format!("{root}/prompts")),
            "instructions" => place_agents_md(component, ctx, &format!("{root}/AGENTS.md")),
            "mcp" => {
                let entry = mcp_entry(ctx, reference, &format!("{root}/mcp.json"), pi_mcp_entry)?;
                // Built-in MCP support (and mcp.json) arrived in pi 0.99.0.
                Ok(entry
                    .map(|p| {
                        PlaceResult::Place(Placement {
                            min_version: Some("0.99.0".into()),
                            ..p
                        })
                    })
                    .into_iter()
                    .collect())
            }
            "settings" => Ok(pi_settings(&read_settings(ctx, reference)?, root)),
            _ => Ok(Vec::new()),
        }
    }
}

/// oh-my-pi's config, in `~/.omp/agent` or a project's `.omp`: Markdown sub-agents in
/// `agents/`, commands in `commands/`, skills in `skills/` (omp doesn't read
/// `.agents/skills`), and MCP servers in `mcp.json`. Instructions are
/// `~/.omp/agent/AGENTS.md` or the project's AGENTS.md. Hooks are TypeScript modules,
/// so a hooks.json has no place.
pub struct OmpConfig {
    compat: HarnessCompat,
}

impl Default for OmpConfig {
    fn default() -> Self {
        OmpConfig {
            // Formats checked against the omp 19.4 sources.
            compat: HarnessCompat {
                name: "oh-my-pi",
                version_command: Some("omp --version"),
                range: ">=19.0.0 <20.0.0",
                marketplace: None,
            },
        }
    }
}

impl ConfigAdapter for OmpConfig {
    fn target(&self) -> &'static str {
        "omp"
    }

    fn name(&self) -> &'static str {
        "oh-my-pi"
    }

    fn harness(&self) -> Option<&HarnessCompat> {
        Some(&self.compat)
    }

    fn place(&self, component: &Component, ctx: &ConfigCtx) -> Result<Vec<PlaceResult>> {
        if ctx.scope == ApplyScope::Local {
            return place_in_ignored_project_files(self, component, ctx, &["mcp", "settings"]);
        }
        let reference = component.reference();
        let root = if ctx.scope == ApplyScope::User {
            ".omp/agent"
        } else {
            ".omp"
        };
        match component.kind() {
            "skill" => place_tree(
                ctx,
                reference,
                &format!("{root}/skills/{}", component.leaf_name()),
            ),
            "agent" => place_markdown_file(ctx, component, &format!("{root}/agents")),
            "command" => place_markdown_file(ctx, component, &format!("{root}/commands")),
            "instructions" => place_agents_md(component, ctx, &format!("{root}/AGENTS.md")),
            "mcp" => Ok(
                mcp_entry(ctx, reference, &format!("{root}/mcp.json"), omp_mcp_entry)?
                    .map(PlaceResult::Place)
                    .into_iter()
                    .collect(),
            ),
            "settings" => Ok(omp_settings(&read_settings(ctx, reference)?, root)),
            _ => Ok(Vec::new()),
        }
    }
}

/// What neither pi nor omp can express, reported the same way by both.
fn unsupported(settings: &Value, harness: &str) -> Vec<PlaceResult> {
    let mut out = Vec::new();
    if settings
        .get("env")
        .and_then(Value::as_object)
        .is_some_and(|env| !env.is_empty())
    {
        out.push(skip(format!(
            "env: {harness} has no setting for command environment variables"
        )));
    }
    if settings.get("attribution") == Some(&Value::Bool(false)) {
        out.push(skip(format!(
            "attribution: {harness} has no attribution setting"
        )));
    }
    out
}

fn permission_mode(settings: &Value) -> Option<&str> {
    settings
        .get("permissions")
        .and_then(|p| p.get("mode"))
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
}

fn rules<'a>(settings: &'a Value, list: &str) -> &'a [Value] {
    settings
        .get("permissions")
        .and_then(|p| p.get(list))
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// pi's settings.json (`~/.pi/agent/settings.json`, a project's `.pi/settings.json`;
/// pi 1.8.0 docs/settings.md): defaultProvider + defaultModel, and
/// defaultThinkingLevel (off | minimal | low | medium | high | xhigh | max). pi has no
/// approval system: it runs every tool, relying on OS isolation.
fn pi_settings(settings: &Value, root: &str) -> Vec<PlaceResult> {
    let path = format!("{root}/settings.json");
    let json = ConfigFormat::Json;
    let mut out = Vec::new();
    if let Some(mode) = permission_mode(settings)
        && mode != "bypass"
    {
        out.push(skip(format!(
            "permissions.mode {mode}: pi has no approval system and runs every tool"
        )));
    }
    if ["allow", "ask", "deny"]
        .iter()
        .any(|list| !rules(settings, list).is_empty())
    {
        out.push(skip("permissions rules: pi has no approval system"));
    }
    let model = settings
        .get("model")
        .and_then(|m| m.get("pi"))
        .and_then(Value::as_str);
    match model {
        Some(model) if model.contains('/') => {
            let (provider, name) = model.split_once('/').unwrap_or_default();
            out.extend(entries_for(
                &path,
                json,
                &[],
                Some(&json!({ "defaultProvider": provider, "defaultModel": name })),
            ));
        }
        Some(model) if !model.is_empty() => {
            out.push(skip(format!(
                "model.pi {model}: write it as provider/model"
            )));
        }
        _ => {}
    }
    if let Some(effort) = settings
        .get("effort")
        .filter(|e| crate::js::truthy(Some(e)))
    {
        out.extend(entries_for(
            &path,
            json,
            &[],
            Some(&json!({ "defaultThinkingLevel": effort })),
        ));
    }
    out.extend(unsupported(settings, "pi"));
    out.extend(entries_for(
        &path,
        json,
        &[],
        settings.get("passthrough").and_then(|p| p.get("pi")),
    ));
    out
}

/// oh-my-pi's config.yml (`~/.omp/agent/config.yml`, a project's `.omp/config.yml`;
/// omp 19.4 docs/settings.md, approval-mode.md):
/// - tools.approvalMode: always-ask (prompts write and exec) | write (prompts exec) |
///   yolo (default) | always-ask-cached. No reviewer mode.
/// - bash.patterns: [{match, approval: allow | prompt | deny}], first match wins, `*`
///   the only wildcard; a project can tighten, never loosen.
/// - tools.approval.<tool>: exact MCP tool names (mcp__<server>_<tool>).
/// - modelRoles.default "provider/model", defaultThinkingLevel (minimal | low | medium
///   | high | xhigh | max | auto).
fn omp_settings(settings: &Value, root: &str) -> Vec<PlaceResult> {
    let path = format!("{root}/config.yml");
    let yaml = ConfigFormat::Yaml;
    let mut out = Vec::new();
    if let Some(mode) = permission_mode(settings) {
        let approval_mode = match mode {
            "ask" => Some("always-ask"),
            "accept-edits" => Some("write"),
            "bypass" => Some("yolo"),
            _ => None,
        };
        match approval_mode {
            Some(value) => out.push(PlaceResult::Place(Placement::entry(
                &path,
                yaml,
                key(&["tools", "approvalMode"]),
                value.into(),
            ))),
            None => out.push(skip(format!(
                "permissions.mode {mode}: oh-my-pi has no reviewer mode"
            ))),
        }
    }
    // First match wins, so deny goes first, then ask, then allow.
    for list in ["deny", "ask", "allow"] {
        for rule in rules(settings, list) {
            out.extend(omp_rule(&path, list, rule));
        }
    }
    let model = settings.get("model").and_then(|m| m.get("omp"));
    if let Some(model) = model.filter(|m| crate::js::truthy(Some(m))) {
        out.push(PlaceResult::Place(Placement::entry(
            &path,
            yaml,
            key(&["modelRoles", "default"]),
            model.clone(),
        )));
    }
    if let Some(effort) = settings
        .get("effort")
        .filter(|e| crate::js::truthy(Some(e)))
    {
        out.extend(entries_for(
            &path,
            yaml,
            &[],
            Some(&json!({ "defaultThinkingLevel": effort })),
        ));
    }
    out.extend(unsupported(settings, "oh-my-pi"));
    out.extend(entries_for(
        &path,
        yaml,
        &[],
        settings.get("passthrough").and_then(|p| p.get("omp")),
    ));
    out
}

/// A rule in omp's config: a shell rule as two bash patterns, an exact MCP tool as its
/// tool approval.
fn omp_rule(path: &str, list: &str, rule: &Value) -> Vec<PlaceResult> {
    let approval = match list {
        "deny" => "deny",
        "ask" => "prompt",
        _ => "allow",
    };
    if let Some(shell) = rule.get("shell").and_then(Value::as_str) {
        // The command alone, and with arguments: "git diff*" would also match "git diffx".
        return [shell.to_string(), format!("{shell} *")]
            .into_iter()
            .map(|m| {
                PlaceResult::Place(Placement::element(
                    path,
                    ConfigFormat::Yaml,
                    key(&["bash", "patterns"]),
                    json!({ "match": m, "approval": approval }),
                ))
            })
            .collect();
    }
    if let Some(mcp) = rule.get("mcp").and_then(Value::as_str)
        && !mcp.ends_with("/*")
    {
        let mut parts = mcp.split('/');
        let server = parts.next().unwrap_or_default();
        let tool = parts.next().unwrap_or("undefined");
        return vec![PlaceResult::Place(Placement::entry(
            path,
            ConfigFormat::Yaml,
            key(&["tools", "approval", &format!("mcp__{server}_{tool}")]),
            approval.into(),
        ))];
    }
    vec![skip(format!(
        "permissions.{list} {}: oh-my-pi rules match commands and exact MCP tools only",
        crate::json::to_js_string(rule)
    ))]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pi_has_no_sse_entry() {
        let launch = McpLaunch::Remote {
            transport: "sse",
            url: "https://x.test/sse".into(),
            headers: Map::new(),
        };

        assert_eq!(pi_mcp_entry(&launch), None);
    }

    #[test]
    fn an_omp_remote_entry_keeps_its_transport_type() {
        let launch = McpLaunch::Remote {
            transport: "sse",
            url: "https://x.test/sse".into(),
            headers: Map::new(),
        };

        assert_eq!(
            omp_mcp_entry(&launch),
            Some(json!({ "type": "sse", "url": "https://x.test/sse" }))
        );
    }

    #[test]
    fn a_pi_model_splits_into_provider_and_model_at_the_first_slash() {
        let settings = json!({ "model": { "pi": "openrouter/anthropic/claude" } });

        assert_eq!(
            pi_settings(&settings, ".pi"),
            vec![
                PlaceResult::Place(Placement::entry(
                    ".pi/settings.json",
                    ConfigFormat::Json,
                    key(&["defaultProvider"]),
                    json!("openrouter"),
                )),
                PlaceResult::Place(Placement::entry(
                    ".pi/settings.json",
                    ConfigFormat::Json,
                    key(&["defaultModel"]),
                    json!("anthropic/claude"),
                )),
            ]
        );
    }

    #[test]
    fn a_pi_model_without_a_provider_is_skipped() {
        let settings = json!({ "model": { "pi": "sonnet" } });

        assert_eq!(
            pi_settings(&settings, ".pi"),
            vec![skip("model.pi sonnet: write it as provider/model")]
        );
    }

    #[test]
    fn pi_skips_every_mode_but_bypass() {
        let settings = json!({ "permissions": { "mode": "bypass" } });

        assert_eq!(pi_settings(&settings, ".pi"), Vec::new());
    }

    #[test]
    fn an_omp_shell_rule_is_two_bash_patterns() {
        let out = omp_rule(".omp/config.yml", "ask", &json!({ "shell": "git push" }));

        assert_eq!(
            out,
            vec![
                PlaceResult::Place(Placement::element(
                    ".omp/config.yml",
                    ConfigFormat::Yaml,
                    key(&["bash", "patterns"]),
                    json!({ "match": "git push", "approval": "prompt" }),
                )),
                PlaceResult::Place(Placement::element(
                    ".omp/config.yml",
                    ConfigFormat::Yaml,
                    key(&["bash", "patterns"]),
                    json!({ "match": "git push *", "approval": "prompt" }),
                )),
            ]
        );
    }

    #[test]
    fn an_omp_mcp_rule_is_a_tool_approval() {
        let out = omp_rule(
            ".omp/config.yml",
            "deny",
            &json!({ "mcp": "github/delete_repo" }),
        );

        assert_eq!(
            out,
            vec![PlaceResult::Place(Placement::entry(
                ".omp/config.yml",
                ConfigFormat::Yaml,
                key(&["tools", "approval", "mcp__github_delete_repo"]),
                json!("deny"),
            ))]
        );
    }

    #[test]
    fn an_omp_rule_for_a_whole_mcp_server_is_skipped() {
        let out = omp_rule(".omp/config.yml", "allow", &json!({ "mcp": "github/*" }));

        assert_eq!(
            out,
            vec![skip(
                "permissions.allow {\"mcp\":\"github/*\"}: oh-my-pi rules match commands and exact MCP tools only"
            )]
        );
    }

    #[test]
    fn omp_has_no_reviewer_mode() {
        let settings = json!({ "permissions": { "mode": "auto" } });

        assert_eq!(
            omp_settings(&settings, ".omp"),
            vec![skip("permissions.mode auto: oh-my-pi has no reviewer mode")]
        );
    }
}
