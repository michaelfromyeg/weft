//! Google Antigravity's own config (the app, the IDE and the agy CLI), for `weft apply`.
//! The user's lives in `~/.gemini/config` and a project's in `.agents`, with the same
//! layout in both: skills in `skills/`, sub-agents in `agents/`, hooks in `hooks.json`
//! and MCP servers in `mcp_config.json`. Instructions are `~/.gemini/GEMINI.md` and the
//! project's AGENTS.md files. Settings are the CLI's, for the user only.
//!
//! Antigravity also reads `~/.agents/skills`, so when this apply writes a skill there for
//! another target, Antigravity gets no second copy.
//! Source: antigravity.google/docs (skills, subagents, hooks, mcp, rules; Dec 2026) and the
//! docs bundled with agy 1.6.3, see harness-research.md.

use serde_json::{Map, Value};

use super::COMPAT;
use super::translate::{self, HookScript, Translated};
use crate::adapters::SHARED_SKILLS_TARGETS;
use crate::core::diagnostics::Result;
use crate::kit::config::{
    ApplyScope, ConfigAdapter, ConfigCtx, ConfigFormat, McpLaunch, Os, PlaceResult, Placement,
    entries_for, git_ignored_only, passthrough_entries, permission_mode, place_agents_md,
    place_in_ignored_project_files, place_mcp, place_tree, placed_by_another_target,
    read_hook_groups, read_settings, rules, skip, unsupported_env_and_attribution,
};
use crate::kit::{HarnessCompat, strings};
use crate::schema::Component;

/// Antigravity's mcp_config.json entry. A remote server's address is `serverUrl` (`url`
/// works too, `httpUrl` doesn't), with no transport `type`.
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

    fn harness(&self) -> Option<&HarnessCompat> {
        Some(&COMPAT)
    }

    fn place(&self, component: &Component, ctx: &ConfigCtx) -> Result<Vec<PlaceResult>> {
        // Antigravity has no per-developer variant of a project's files.
        if ctx.scope == ApplyScope::Local {
            if component.kind() == "hook" && component.reference().ends_with(".json") {
                // Git may ignore hooks.json but not a script beside it.
                let project = ctx.with_scope(ApplyScope::Project);
                let script = hook_script(ctx, HookScript::Inline);
                return place_hooks(&project, component.reference(), ".agents", &script)
                    .map(git_ignored_only);
            }
            return place_in_ignored_project_files(self, component, ctx, &["mcp"]);
        }
        let user = ctx.scope == ApplyScope::User;
        let dir = if user { ".gemini/config" } else { ".agents" };
        let reference = component.reference();
        let leaf = component.leaf_name();
        match component.kind() {
            "skill" => {
                if user && in_shared_skills(component, ctx) {
                    return Ok(Vec::new());
                }
                place_tree(ctx, reference, &format!("{dir}/skills/{leaf}"))
            }
            "agent" => {
                let files = ctx.files(reference)?;
                let [file] = files.as_slice() else {
                    return Ok(Vec::new());
                };
                let md = String::from_utf8_lossy(&file.contents);
                Ok(place_translated(
                    format!("{dir}/agents/{leaf}.md"),
                    translate::agent(&md, &leaf),
                ))
            }
            "command" => {
                let others = shared_skills_readers(ctx);
                if !user && !others.is_empty() {
                    return Ok(vec![skip(format!(
                        "Antigravity runs a project's command as a skill in .agents/skills, where {} would load it too; ship it as a skill instead",
                        others.join(", ")
                    ))]);
                }
                Ok(place_translated(
                    format!("{dir}/skills/{leaf}/SKILL.md"),
                    translate::command_skill(
                        &ctx.read_string(reference)?,
                        &leaf,
                        &skill_names(ctx)?,
                    ),
                ))
            }
            "instructions" => place_agents_md(component, ctx, ".gemini/GEMINI.md"),
            "mcp" => place_mcp(
                ctx,
                reference,
                &format!("{dir}/mcp_config.json"),
                ConfigFormat::Json,
                &["mcpServers"],
                |launch| match launch {
                    McpLaunch::Remote {
                        transport: "sse", ..
                    } => None,
                    launch => Some(antigravity_mcp_entry(launch)),
                },
            ),
            "hook" if reference.ends_with(".json") => {
                let script = hook_script(ctx, HookScript::file(&ctx.plugin.name));
                place_hooks(ctx, reference, dir, &script)
            }
            "settings" if user => Ok(antigravity_settings(&read_settings(ctx, reference)?)),
            _ => Ok(Vec::new()),
        }
    }
}

/// True when another target in this apply writes the skill to `~/.agents/skills`. Cursor
/// does only when it can't read Claude's copy.
fn in_shared_skills(component: &Component, ctx: &ConfigCtx) -> bool {
    placed_by_another_target(component, ctx, SHARED_SKILLS_TARGETS)
        || (placed_by_another_target(component, ctx, &["cursor"])
            && !placed_by_another_target(component, ctx, &["claude"]))
}

/// The other targets of this apply that load every skill in a project's `.agents/skills`.
fn shared_skills_readers<'a>(ctx: &'a ConfigCtx) -> Vec<&'a str> {
    ctx.targets
        .iter()
        .map(String::as_str)
        .filter(|t| SHARED_SKILLS_TARGETS.contains(t) || ["cursor", "omp"].contains(t))
        .collect()
}

/// The names Antigravity's skills from this plugin take: each one's folder and its
/// SKILL.md `name`.
fn skill_names(ctx: &ConfigCtx) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for c in &ctx.plugin.components {
        if c.kind() == "skill" && c.is_for("antigravity") {
            let skill_md = ctx.read_string(&format!("{}/SKILL.md", c.reference()))?;
            names.push(translate::skill_name(&skill_md, &c.leaf_name()));
            names.push(c.leaf_name());
        }
    }
    Ok(names)
}

fn place_translated(path: String, translated: Translated) -> Vec<PlaceResult> {
    let placed = translated
        .contents
        .map(|contents| PlaceResult::Place(Placement::file(path, contents)));
    placed
        .into_iter()
        .chain(translated.notes.into_iter().map(skip))
        .collect()
}

/// `script`, except on Windows, where Antigravity can't run it.
fn hook_script(ctx: &ConfigCtx, script: HookScript) -> HookScript {
    if ctx.platform.os == Os::Win32 {
        HookScript::None
    } else {
        script
    }
}

/// A hooks file's handlers in `<dir>/hooks.json`, in a group named after the plugin.
/// Antigravity runs them in `dir`.
fn place_hooks(
    ctx: &ConfigCtx,
    reference: &str,
    dir: &str,
    script: &HookScript,
) -> Result<Vec<PlaceResult>> {
    let mut out = Vec::new();
    for (event, group) in read_hook_groups(ctx, reference, dir)? {
        match translate::hook_entries(&event, &group, script) {
            Ok(entries) => out.extend(entries.into_iter().map(|entry| {
                PlaceResult::Place(Placement::element(
                    format!("{dir}/hooks.json"),
                    ConfigFormat::Json,
                    strings(&[&ctx.plugin.name, &event]),
                    entry,
                ))
            })),
            Err(reason) => out.push(skip(reason)),
        }
    }
    if let Some((path, contents)) = script.contents()
        && out.iter().any(|r| matches!(r, PlaceResult::Place(_)))
    {
        out.push(PlaceResult::Place(Placement::file(
            format!("{dir}/{path}"),
            contents,
        )));
    }
    Ok(out)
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
    if let Some(mode) = permission_mode(settings) {
        let keys: Map<String, Value> = mode_keys(mode)
            .iter()
            .map(|(k, v)| (k.to_string(), Value::from(*v)))
            .collect();
        out.extend(entries_for(path, json, &[], Some(&Value::Object(keys))));
    }
    for list in ["allow", "ask", "deny"] {
        for rule in rules(settings, list) {
            match antigravity_rule(rule, list) {
                Some(value) => out.push(PlaceResult::Place(Placement::element(
                    path,
                    json,
                    strings(&["permissions", list]),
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
    out.extend(unsupported_env_and_attribution(settings, "Antigravity"));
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
                    strings(&["agentMode"]),
                    json!(""),
                )),
                PlaceResult::Place(Placement::entry(
                    ".gemini/antigravity-cli/settings.json",
                    ConfigFormat::Json,
                    strings(&["toolPermission"]),
                    json!("request-review"),
                )),
            ]
        );
    }
}
