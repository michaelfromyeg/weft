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

use super::COMPAT;
use super::config::antigravity_mcp_entry;
use super::translate::{self, HookScript, Translated};
use crate::core::diagnostics::Result;
use crate::kit::config::{McpLaunch, mcp_launch, replace_plugin_root};
use crate::kit::{
    Artifact, ArtifactKind, HarnessAdapter, HarnessCompat, InstallMethod, PluginCtx,
    ResolvedMarketplace, Scope, author, copy_dir, json_file,
};
use crate::path;
use crate::schema::{Component, Plugin};

/// Bump on any change to the plugin shape weft writes for Antigravity (spec §5).
const TARGET_SCHEMA: &str = "antigravity-plugin/1";

pub struct Antigravity;

/// Antigravity loads this much of a SKILL.md body (agy 1.5.27 changelog).
const SKILL_BODY_LIMIT: usize = 24_000;

/// A skill directory, named after its SKILL.md `name` (Antigravity requires the folder
/// to match it), with a warning when the body is past what Antigravity loads.
fn skill(ctx: &PluginCtx, reference: &str, leaf: &str) -> Result<Vec<Artifact>> {
    let skill_md = ctx.read_string(&format!("{reference}/SKILL.md"))?;
    let (_, body) = translate::split_markdown(&skill_md);
    let name = translate::skill_name(&skill_md, leaf);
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

/// The translated component as a plugin file, with a warning for what was left out.
fn artifacts(
    ctx: &PluginCtx,
    rel_path: String,
    translated: Translated,
    kind: ArtifactKind,
) -> Vec<Artifact> {
    for note in translated.notes {
        ctx.warn(note);
    }
    translated
        .contents
        .map(|contents| Artifact::new(rel_path, contents, kind))
        .into_iter()
        .collect()
}

/// A command as a skill (Antigravity plugins have no commands).
fn command(ctx: &PluginCtx, reference: &str, leaf: &str) -> Result<Vec<Artifact>> {
    let mut skills = Vec::new();
    for c in ctx.components().filter(|c| c.kind() == "skill") {
        let skill_md = ctx.read_string(&format!("{}/SKILL.md", c.reference()))?;
        skills.push(translate::skill_name(&skill_md, &c.leaf_name()));
    }
    let translated = translate::command_skill(&ctx.read_string(reference)?, leaf, &skills);
    Ok(artifacts(
        ctx,
        format!("skills/{leaf}/SKILL.md"),
        translated,
        ArtifactKind::Command,
    ))
}

/// The plugin's hooks as Antigravity's `hooks.json`: one group named after the plugin.
/// Events Antigravity lacks are left out with a warning.
fn hooks(plugin: &str, ctx: &PluginCtx) -> Result<Vec<Artifact>> {
    let script = HookScript::file(plugin);
    let mut events = Map::new();
    for (event, mut group) in ctx.hook_groups()? {
        replace_plugin_root(&mut group, ".");
        let entries = match translate::hook_entries(&event, &group, &script) {
            Ok(entries) => entries,
            Err(reason) => {
                ctx.warn(reason);
                continue;
            }
        };
        let list = events
            .entry(event)
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(list) = list {
            list.extend(entries);
        }
    }
    if events.is_empty() {
        return Ok(Vec::new());
    }
    let hooks_json = json_file(&json!({ plugin: events }));
    Ok(script
        .contents()
        .into_iter()
        .map(|(path, contents)| Artifact::new(path, contents, ArtifactKind::Hook))
        .chain([Artifact::new("hooks.json", hooks_json, ArtifactKind::Hook)])
        .collect())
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
        Some(&COMPAT)
    }

    /// `agy plugin install` copies a plugin to ~/.gemini/config/plugins/<name>, and agy
    /// lists a plugin placed there the same way (agy 1.5.27).
    fn install_method(&self, scope: Scope, _cwd: &str) -> InstallMethod {
        match scope {
            Scope::User => InstallMethod::Place {
                plugins: path::join2(&crate::core::home(), ".gemini/config/plugins"),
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
            "agent" => Ok(artifacts(
                ctx,
                format!("agents/{leaf}.md"),
                translate::agent(&ctx.read_string(reference)?, &leaf),
                ArtifactKind::Agent,
            )),
            "command" => command(ctx, reference, &leaf),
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
}
