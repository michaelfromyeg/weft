//! Antigravity plugins (agy 1.5.27; antigravity.google/docs/build-plugins, hooks, mcp,
//! subagents, and `agy plugin validate`):
//! - the manifest is `.antigravity-plugin/plugin.json`; components sit at the plugin
//!   root: `skills/<name>/SKILL.md`, `agents/<name>.md`, `rules/AGENTS.md`,
//!   `hooks.json`, `mcp_config.json`;
//! - plugins have no commands, so a command becomes a skill that only runs when asked
//!   for, as `agy plugin import` converts Claude Code's;
//! - hook commands run in the plugin's directory, so `${CLAUDE_PLUGIN_ROOT}` is `.`;
//!   MCP servers reach it as `${PLUGIN_ROOT}`;
//! - a marketplace lists only https zip archives with a checksum, and users can't add
//!   one, so a build writes no Antigravity catalog.

use serde_json::{Map, Value, json};

use super::config::antigravity_mcp_entry;
use crate::core::diagnostics::{Error, Result};
use crate::kit::config::{McpLaunch, mcp_launch, replace_plugin_root};
use crate::kit::frontmatter;
use crate::kit::{
    Artifact, ArtifactKind, HarnessAdapter, HarnessCompat, InstallMethod, InstallPaths, PluginCtx,
    ResolvedMarketplace, Scope, author, copy_dir, json_file,
};
use crate::path;
use crate::schema::{Component, Plugin};

/// Bump on any change to the plugin shape weft writes for Antigravity (spec §5).
const TARGET_SCHEMA: &str = "antigravity-plugin/1";

/// The agy versions weft's Antigravity plugins were verified against: 1.5.27, with
/// `agy plugin validate --strict` and `agy plugin list`. Bump when re-verified.
pub const AGY_RANGE: &str = ">=1.5.27 <1.6.0";

/// Claude Code tool names and Antigravity's, as `agy plugin validate` suggests them.
const TOOL_NAMES: &[(&str, &str)] = &[
    ("Bash", "run_command"),
    ("Read", "view_file"),
    ("Write", "write_to_file"),
    ("Edit", "replace_file_content"),
    ("MultiEdit", "multi_replace_file_content"),
    ("Glob", "find_by_name"),
    ("Grep", "grep_search"),
    ("LS", "list_dir"),
    ("WebFetch", "read_url_content"),
    ("WebSearch", "search_web"),
    ("NotebookEdit", "notebook_edit"),
    ("Task", "invoke_subagent"),
    ("Agent", "invoke_subagent"),
];

/// The hook events Antigravity has, and whether each takes matcher groups (the tool
/// events) or a flat handler list.
const EVENTS: &[(&str, bool)] = &[
    ("SessionStart", false),
    ("Stop", false),
    ("PreToolUse", true),
    ("PostToolUse", true),
];

/// Antigravity's agent model tiers; anything else makes it skip the agent.
const MODEL_TIERS: &[&str] = &["inherit", "flash_lite", "flash", "pro"];

fn antigravity_tool(name: &str) -> &str {
    TOOL_NAMES
        .iter()
        .find(|(claude, _)| *claude == name)
        .map_or(name, |(_, agy)| agy)
}

/// A Claude Code matcher (`Bash|Edit`) with each tool name Antigravity's.
fn antigravity_matcher(matcher: &str) -> String {
    matcher
        .split('|')
        .map(antigravity_tool)
        .collect::<Vec<_>>()
        .join("|")
}

pub struct Antigravity {
    compat: HarnessCompat,
}

impl Default for Antigravity {
    fn default() -> Self {
        Antigravity {
            compat: HarnessCompat {
                name: "Antigravity CLI",
                version_command: Some("agy --version"),
                range: AGY_RANGE,
                marketplace: None,
            },
        }
    }
}

/// Antigravity loads this much of a SKILL.md body (agy 1.5.27 changelog).
const SKILL_BODY_LIMIT: usize = 24_000;

/// A Markdown file's frontmatter (as an object) and body. Claude Code reads frontmatter
/// that isn't strict YAML (`argument-hint: [name] [--flag <x>]`), so when it doesn't
/// parse, its `key: value` lines are read as plain strings instead of failing the build.
fn split_markdown(ctx: &PluginCtx, reference: &str) -> Result<(Map<String, Value>, String)> {
    let md = ctx.read_string(reference)?;
    if let Ok(fm) = frontmatter::parse(&md) {
        let data = match fm.data {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        return Ok((data, fm.body));
    }
    let rest = md.strip_prefix("---\n").unwrap_or(&md);
    let Some((head, body)) = rest.split_once("\n---\n") else {
        return Err(Error::msg(format!("{reference}: frontmatter isn't closed")));
    };
    let data = head
        .lines()
        .filter(|line| !line.starts_with(' '))
        .filter_map(|line| line.split_once(':'))
        .filter(|(k, _)| !k.is_empty())
        .map(|(k, v)| {
            (
                k.trim().to_string(),
                Value::from(v.trim().trim_matches('"')),
            )
        })
        .collect();
    Ok((data, body.to_string()))
}

/// The folder a skill is written to: its SKILL.md `name` when that is a valid
/// Antigravity name, else its own folder's.
fn skill_name(ctx: &PluginCtx, reference: &str, leaf: &str) -> String {
    split_markdown(ctx, &format!("{reference}/SKILL.md"))
        .ok()
        .and_then(|(data, _)| data.get("name").and_then(Value::as_str).map(String::from))
        .filter(|n| is_kebab(n))
        .unwrap_or_else(|| leaf.to_string())
}

/// A skill directory, named after its SKILL.md `name` (Antigravity requires the folder
/// to match it), with a warning when the body is past what Antigravity loads.
fn skill(ctx: &PluginCtx, reference: &str, leaf: &str) -> Result<Vec<Artifact>> {
    let (_, body) = split_markdown(ctx, &format!("{reference}/SKILL.md"))?;
    let name = skill_name(ctx, reference, leaf);
    let name = name.as_str();
    if body.len() > SKILL_BODY_LIMIT {
        ctx.warn(format!(
            "skill {name}: Antigravity loads only the first {SKILL_BODY_LIMIT} bytes of SKILL.md ({} here)",
            body.len()
        ));
    }
    let mut files = copy_dir(
        ctx,
        reference,
        &format!("skills/{name}"),
        ArtifactKind::Skill,
    )?;
    // A `name` Antigravity can't use (`pinecone:docs`) becomes the folder's.
    let skill_md = format!("skills/{name}/SKILL.md");
    for f in files.iter_mut().filter(|f| f.rel_path == skill_md) {
        let text = String::from_utf8_lossy(&f.contents).into_owned();
        if let Some(fixed) = with_frontmatter_name(&text, name) {
            f.contents = fixed.into_bytes();
        }
    }
    Ok(files)
}

/// `md` with its frontmatter's `name:` line set to `name`, or `None` when it already
/// is (or has no frontmatter `name:` line).
fn with_frontmatter_name(md: &str, name: &str) -> Option<String> {
    let rest = md.strip_prefix("---\n")?;
    let end = rest.find("\n---")?;
    let head = &rest[..end];
    let line = head.lines().find(|l| l.starts_with("name:"))?;
    let wanted = format!("name: {name}");
    if line.trim_end() == wanted {
        return None;
    }
    let new_head = head.replacen(line, &wanted, 1);
    Some(format!("---\n{new_head}{}", &rest[end..]))
}

/// Antigravity's names: lowercase letters, digits and single hyphens, 1-64 chars.
fn is_kebab(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name.split('-').all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

/// An agent with Antigravity's frontmatter: its name and description, a model only when
/// it is one of Antigravity's tiers, and its tools under Antigravity's names. An unknown
/// tool name stays, which makes the agent's tool list stricter, not looser.
fn agent(ctx: &PluginCtx, reference: &str, leaf: &str) -> Result<Vec<Artifact>> {
    let (data, body) = split_markdown(ctx, reference)?;
    let mut out = Map::new();
    out.insert(
        "name".into(),
        data.get("name").cloned().unwrap_or_else(|| leaf.into()),
    );
    let description = data
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("");
    if description.trim().is_empty() {
        ctx.warn(format!(
            "Antigravity requires an agent description; left out agent {leaf}"
        ));
        return Ok(Vec::new());
    }
    out.insert("description".into(), description.into());
    match data.get("model").and_then(Value::as_str) {
        Some(model) if MODEL_TIERS.contains(&model) => {
            out.insert("model".into(), model.into());
        }
        Some(model) => ctx.warn(format!(
            "agent {leaf}: Antigravity's models are {}; model {model} left out",
            MODEL_TIERS.join(", ")
        )),
        None => {}
    }
    let tools: Vec<Value> = match data.get("tools") {
        Some(Value::String(list)) => list.split(',').map(str::trim).map(Value::from).collect(),
        Some(Value::Array(list)) => list.clone(),
        _ => Vec::new(),
    };
    if !tools.is_empty() {
        let mapped: Vec<Value> = tools
            .iter()
            .filter_map(Value::as_str)
            .map(|t| Value::from(antigravity_tool(t)))
            .collect();
        out.insert("tools".into(), Value::Array(mapped));
    }
    Ok(vec![Artifact::new(
        format!("agents/{leaf}.md"),
        frontmatter::render(&Value::Object(out), &body),
        ArtifactKind::Agent,
    )])
}

/// A command as a skill the model doesn't pick on its own (`disable-model-invocation`),
/// so it runs only when the user asks for it by name.
fn command_skill(ctx: &PluginCtx, reference: &str, leaf: &str) -> Result<Vec<Artifact>> {
    let skill_names: Vec<String> = ctx
        .components()
        .filter(|c| c.kind() == "skill")
        .map(|c| skill_name(ctx, c.reference(), &c.leaf_name()))
        .collect();
    if skill_names.iter().any(|n| n == leaf) {
        ctx.warn(format!(
            "command {leaf}: the plugin has a skill of the same name, which Antigravity uses; command left out"
        ));
        return Ok(Vec::new());
    }
    let (data, body) = split_markdown(ctx, reference)?;
    let description = data
        .get("description")
        .and_then(Value::as_str)
        .filter(|d| !d.trim().is_empty())
        .map_or_else(|| format!("Run the {leaf} command."), String::from);
    let skill = json!({
        "name": leaf,
        "description": description,
        "disable-model-invocation": true,
    });
    Ok(vec![Artifact::new(
        format!("skills/{leaf}/SKILL.md"),
        frontmatter::render(&skill, &body),
        ArtifactKind::Command,
    )])
}

/// A hook command that reads `CLAUDE_PROJECT_DIR`, which Claude Code, Cursor and Copilot
/// set and Antigravity doesn't: agy runs hooks in the plugin's directory and passes the
/// project only as `cwd` in the JSON on stdin (agy 1.5.27). The command first exports
/// that `cwd`, then gets the same input on its own stdin.
fn with_project_dir(command: &str) -> String {
    if !command.contains("CLAUDE_PROJECT_DIR") {
        return command.to_string();
    }
    format!(
        r#"input=$(cat); export CLAUDE_PROJECT_DIR="$(printf '%s' "$input" | sed -n 's/.*"cwd": *"\([^"]*\)".*/\1/p')"; printf '%s' "$input" | {{ {command}; }}"#
    )
}

/// The plugin's hooks as Antigravity's `hooks.json`: one group named after the plugin,
/// tool events as matcher groups with Antigravity's tool names, the others as flat
/// handler lists. Events Antigravity lacks are left out with a warning.
fn hooks(plugin: &str, ctx: &PluginCtx) -> Result<Option<Artifact>> {
    let groups = ctx.hook_groups()?;
    if groups.is_empty() {
        return Ok(None);
    }
    let mut events = Map::new();
    for (event, group) in groups {
        let Some((_, matched)) = EVENTS.iter().find(|(e, _)| *e == event) else {
            ctx.warn(format!("Antigravity has no {event} hook event; left out"));
            continue;
        };
        let mut handlers: Vec<Value> = group
            .get("hooks")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for handler in &mut handlers {
            if let Some(Value::String(c)) = handler.get_mut("command") {
                *c = with_project_dir(
                    &c.replace("${CLAUDE_PLUGIN_ROOT}", ".")
                        .replace("$CLAUDE_PLUGIN_ROOT", "."),
                );
            }
        }
        let list = events
            .entry(event.clone())
            .or_insert_with(|| Value::Array(Vec::new()));
        let Value::Array(list) = list else { continue };
        if *matched {
            let mut entry = Map::new();
            if let Some(m) = group
                .get("matcher")
                .and_then(Value::as_str)
                .filter(|m| !m.is_empty())
            {
                entry.insert("matcher".into(), antigravity_matcher(m).into());
            }
            entry.insert("hooks".into(), Value::Array(handlers));
            list.push(Value::Object(entry));
        } else {
            list.extend(handlers);
        }
    }
    if events.is_empty() {
        return Ok(None);
    }
    Ok(Some(Artifact::new(
        "hooks.json",
        json_file(&json!({ plugin: events })),
        ArtifactKind::Hook,
    )))
}

/// Antigravity expands `${PLUGIN_ROOT}` in a server's args, cwd and env but not its
/// command, so a command in the plugin runs as `./<path>` from `cwd: ${PLUGIN_ROOT}`.
fn plugin_relative_command(entry: &mut Value, name: &str, ctx: &PluginCtx) {
    let Some(command) = entry.get("command").and_then(Value::as_str) else {
        return;
    };
    let Some(rel) = command
        .strip_prefix("${CLAUDE_PLUGIN_ROOT}/")
        .or_else(|| command.strip_prefix("$CLAUDE_PLUGIN_ROOT/"))
    else {
        return;
    };
    if entry.get("cwd").is_some() {
        ctx.warn(format!(
            "MCP server {name}: Antigravity can't run a command in the plugin from another cwd; left as is"
        ));
        return;
    }
    let rel = format!("./{rel}");
    entry["command"] = rel.into();
    entry["cwd"] = "${PLUGIN_ROOT}".into();
}

/// Declare each `${VAR}` a server reads. Claude Code fills those from the environment;
/// Antigravity fills only declared variables, which the user sets when enabling the
/// plugin. `${PLUGIN_ROOT}` and `${PLUGIN_DATA}` are Antigravity's own.
fn declare_variables(entry: &mut Value) {
    static VAR: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\$\{([A-Za-z_][A-Za-z0-9_]*)\}").unwrap());
    let text = crate::json::to_js_string(entry);
    let mut names: Vec<String> = Vec::new();
    for caps in VAR.captures_iter(&text) {
        let name = caps[1].to_string();
        if name != "PLUGIN_ROOT" && name != "PLUGIN_DATA" && !names.contains(&name) {
            names.push(name);
        }
    }
    if names.is_empty() {
        return;
    }
    let variables: Vec<Value> = names
        .into_iter()
        .map(|name| json!({ "name": name, "title": name }))
        .collect();
    entry["variables"] = Value::Array(variables);
}

/// A server name usable in Antigravity's tool names (`mcp_<plugin>_<server>_<tool>`):
/// letters, digits, `_` and `-`, anything else as `-`.
fn tool_safe(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

/// The plugin's MCP servers as `mcp_config.json`, reaching the plugin's own files
/// through `${PLUGIN_ROOT}`. Antigravity has no SSE transport.
fn mcp_config(ctx: &PluginCtx) -> Option<Artifact> {
    let entries = crate::kit::mcp::servers(ctx, |server| {
        let name = crate::kit::mcp::server_name(server);
        match mcp_launch(server) {
            Some(McpLaunch::Remote {
                transport: "sse", ..
            }) => {
                ctx.warn(format!(
                    "Antigravity has no SSE MCP servers; left out {name}"
                ));
                None
            }
            Some(launch) => {
                let mut entry = antigravity_mcp_entry(&launch);
                for key in ["args", "env", "cwd"] {
                    if let Some(v) = entry.get_mut(key) {
                        replace_plugin_root(v, "${PLUGIN_ROOT}");
                    }
                }
                plugin_relative_command(&mut entry, &name, ctx);
                declare_variables(&mut entry);
                Some(entry)
            }
            None => {
                ctx.warn(format!(
                    "MCP server {name} declares nothing to run; left out"
                ));
                None
            }
        }
    });
    let mut servers = Map::new();
    for (name, entry) in entries {
        let safe = tool_safe(&name);
        if safe != name {
            ctx.warn(format!(
                "MCP server {name} is {safe} for Antigravity, whose tool names allow only letters, digits, _ and -"
            ));
        }
        servers.insert(safe, entry);
    }
    (!servers.is_empty()).then(|| {
        Artifact::new(
            "mcp_config.json",
            json_file(&json!({ "mcpServers": servers })),
            ArtifactKind::Manifest,
        )
    })
}

impl HarnessAdapter for Antigravity {
    fn target(&self) -> &'static str {
        "antigravity"
    }

    fn version(&self) -> &'static str {
        "0.1.0"
    }

    fn target_schema(&self) -> &'static str {
        TARGET_SCHEMA
    }

    fn harness(&self) -> Option<&HarnessCompat> {
        Some(&self.compat)
    }

    fn detect(&self, scope: Scope, cwd: &str) -> InstallPaths {
        let root = match scope {
            Scope::User => path::join2(&crate::core::home(), ".gemini/config"),
            Scope::Project => path::join2(cwd, ".agents"),
        };
        InstallPaths {
            plugins: path::join2(&root, "plugins"),
            root,
        }
    }

    /// `agy plugin install` copies a plugin to ~/.gemini/config/plugins/<name>, and agy
    /// lists a plugin placed there the same way (agy 1.5.27).
    fn install_method(&self, scope: Scope, cwd: &str) -> InstallMethod {
        match scope {
            Scope::User => InstallMethod::Place {
                plugins: self.detect(scope, cwd).plugins,
            },
            Scope::Project => InstallMethod::Unsupported(
                "Antigravity installs plugins for the user only; use --scope user",
            ),
        }
    }

    fn transform(&self, component: &Component, ctx: &PluginCtx) -> Result<Vec<Artifact>> {
        let reference = component.reference();
        let leaf = component.leaf_name();
        match component.kind() {
            "skill" => skill(ctx, reference, &leaf),
            "agent" => agent(ctx, reference, &leaf),
            "command" => command_skill(ctx, reference, &leaf),
            "instructions" => Ok(vec![Artifact::new(
                "rules/AGENTS.md",
                ctx.read(reference)?,
                ArtifactKind::Manifest,
            )]),
            "hook" => crate::kit::place_hook(ctx, reference),
            "file" => crate::kit::place_file(ctx, reference, ArtifactKind::Hook),
            // A verbatim provenance copy; the runnable config goes into mcp_config.json.
            "mcp" => copy_dir(ctx, reference, &format!("mcp/{leaf}"), ArtifactKind::Mcp),
            _ => Ok(Vec::new()),
        }
    }

    fn emit_manifest(&self, plugin: &Plugin, ctx: &PluginCtx) -> Result<Vec<Artifact>> {
        let mut manifest = Map::new();
        manifest.insert("name".into(), plugin.name.clone().into());
        manifest.insert("version".into(), plugin.version.clone().into());
        if let Some(d) = plugin.description.as_ref().filter(|d| !d.is_empty()) {
            manifest.insert("description".into(), d.clone().into());
        }
        manifest.insert(
            "author".into(),
            author(&plugin.owner.name, plugin.owner.email.as_deref()),
        );
        ctx.merge_native_manifest(&mut manifest);
        let mut artifacts = vec![Artifact::new(
            ".antigravity-plugin/plugin.json",
            json_file(&Value::Object(manifest)),
            ArtifactKind::Manifest,
        )];
        crate::kit::warn_mods_unsupported(ctx, "Antigravity")?;
        artifacts.extend(hooks(&plugin.name, ctx)?);
        artifacts.extend(mcp_config(ctx));
        Ok(artifacts)
    }

    /// Antigravity's marketplaces list https zip archives with a checksum and can't be
    /// added by users, so there's no catalog to write; this weft-only index keeps the
    /// build output inspectable.
    fn emit_catalog(&self, marketplace: &ResolvedMarketplace) -> Vec<Artifact> {
        let plugins: Vec<Value> = marketplace
            .entries
            .iter()
            .map(|e| json!({ "name": e.name, "source": e.source }))
            .collect();
        vec![Artifact::new(
            "weft-marketplace.json",
            json_file(&json!({ "name": marketplace.name, "plugins": plugins })),
            ArtifactKind::Catalog,
        )]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_invalid_skill_name_becomes_the_folder_name() {
        assert_eq!(
            with_frontmatter_name(
                "---\nname: pinecone:docs\ndescription: D.\n---\nBody\n",
                "docs"
            ),
            Some("---\nname: docs\ndescription: D.\n---\nBody\n".to_string())
        );
    }

    #[test]
    fn a_matching_skill_name_is_left_alone() {
        assert_eq!(
            with_frontmatter_name("---\nname: docs\n---\nBody\n", "docs"),
            None
        );
    }

    #[test]
    fn server_names_keep_only_tool_name_characters() {
        assert_eq!(
            [
                tool_safe("bigdata.com"),
                tool_safe("Mintlify Admin"),
                tool_safe("ok_name-1")
            ],
            ["bigdata-com", "Mintlify-Admin", "ok_name-1"]
        );
    }

    #[test]
    fn a_server_declares_the_variables_it_reads() {
        let mut entry = json!({
            "serverUrl": "https://x.test/mcp",
            "headers": { "Authorization": "Bearer ${API_TOKEN}" },
            "env": { "DIR": "${PLUGIN_ROOT}/data" }
        });

        declare_variables(&mut entry);

        assert_eq!(
            entry["variables"],
            json!([{ "name": "API_TOKEN", "title": "API_TOKEN" }])
        );
    }

    #[test]
    fn a_hook_reading_the_project_dir_gets_it_from_stdin() {
        let command = with_project_dir("touch \"$CLAUDE_PROJECT_DIR/x\"");

        let out = std::process::Command::new("sh")
            .args(["-c", &format!("cd /tmp && {command} && echo ok")])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                use std::io::Write;
                let dir = crate::core::fsx::mkdtemp(&crate::path::join2(
                    &crate::core::fsx::tmpdir(),
                    "weft-agy-hook-",
                ))
                .unwrap();
                write!(
                    child.stdin.take().unwrap(),
                    r#"{{"cwd":"{dir}","hookEventName":"SessionStart"}}"#
                )?;
                let output = child.wait_with_output()?;
                let created = std::path::Path::new(&dir).join("x").exists();
                let _ = std::fs::remove_dir_all(&dir);
                Ok((
                    String::from_utf8_lossy(&output.stdout).trim().to_string(),
                    created,
                ))
            })
            .unwrap();

        assert_eq!(out, ("ok".to_string(), true));
    }

    #[test]
    fn a_hook_without_the_project_dir_is_unchanged() {
        assert_eq!(with_project_dir("./scripts/check.sh"), "./scripts/check.sh");
    }

    #[test]
    fn kebab_names() {
        assert_eq!(
            [
                is_kebab("aikido-issues"),
                is_kebab("Issues"),
                is_kebab("a--b"),
                is_kebab("")
            ],
            [true, false, false, false]
        );
    }

    #[test]
    fn a_claude_matcher_uses_antigravity_tool_names() {
        assert_eq!(
            antigravity_matcher("Bash|Edit|mcp__x"),
            "run_command|replace_file_content|mcp__x"
        );
    }
}
