//! OpenCode's own config, for `weft apply` (opencode.ai/docs: config, skills, agents,
//! commands, mcp-servers, rules; checked with OpenCode 1.19.6):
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

use super::{OPENCODE_CLI_RANGE, OPENCODE_CLI_VERSION_COMMAND};
use crate::core::diagnostics::{Error, Result};
use crate::kit::HarnessCompat;
use crate::kit::config::{
    ApplyScope, ConfigAdapter, ConfigCtx, ConfigFormat, McpLaunch, PlaceResult, Placement, key,
    place_agents_md, place_in_ignored_project_files, place_tree, read_mcp_server, skip,
};
use crate::kit::frontmatter;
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
/// `description` (and, for an agent, `mode: subagent`). Claude Code's `tools`,
/// `model` ids and `allowed-tools` mean something else, or nothing, to OpenCode.
fn opencode_markdown(md: &str, reference: &str, subagent: bool) -> Result<Vec<u8>> {
    let fm =
        frontmatter::parse(md).map_err(|e| Error::msg(format!("{reference}: frontmatter: {e}")))?;
    let mut data = Map::new();
    if let Some(description) = fm.get("description").and_then(Value::as_str) {
        data.insert("description".into(), description.into());
    }
    if subagent {
        data.insert("mode".into(), "subagent".into());
    }
    Ok(frontmatter::render(&Value::Object(data), &fm.body).into_bytes())
}

pub struct OpencodeConfig {
    compat: HarnessCompat,
}

impl Default for OpencodeConfig {
    fn default() -> Self {
        OpencodeConfig {
            compat: HarnessCompat {
                name: "OpenCode",
                version_command: Some(OPENCODE_CLI_VERSION_COMMAND),
                range: OPENCODE_CLI_RANGE,
                marketplace: None,
            },
        }
    }
}

impl ConfigAdapter for OpencodeConfig {
    fn target(&self) -> &'static str {
        "opencode"
    }

    fn name(&self) -> &'static str {
        "OpenCode"
    }

    fn harness(&self) -> Option<&HarnessCompat> {
        Some(&self.compat)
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
                    opencode_markdown(&md, reference, subagent)?,
                ))])
            }
            "instructions" => place_agents_md(component, ctx, ".config/opencode/AGENTS.md"),
            "mcp" => {
                let Some(server) = read_mcp_server(ctx, reference)? else {
                    return Ok(Vec::new());
                };
                let file = match ctx.scope {
                    ApplyScope::User => ".config/opencode/opencode.json",
                    _ => "opencode.json",
                };
                Ok(vec![PlaceResult::Place(Placement::entry(
                    file,
                    ConfigFormat::Json,
                    key(&["mcp", &server.name]),
                    opencode_mcp_entry(&server.launch),
                ))])
            }
            "hook" => Ok(vec![skip(
                "OpenCode has no command hooks (its plugins are JavaScript modules)",
            )]),
            "settings" => Ok(vec![skip("OpenCode settings aren't mapped yet")]),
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

    #[test]
    fn an_agent_keeps_only_its_description_and_becomes_a_subagent() {
        let md = "---\nname: reviewer\ndescription: Reviews diffs.\ntools: Read, Grep\nmodel: sonnet\n---\nReview it.\n";

        let out = opencode_markdown(md, "agents/reviewer.md", true).unwrap();

        assert_eq!(
            String::from_utf8(out).unwrap(),
            "---\ndescription: Reviews diffs.\nmode: subagent\n---\nReview it.\n"
        );
    }
}
