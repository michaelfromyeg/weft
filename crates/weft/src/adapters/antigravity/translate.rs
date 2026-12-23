//! Antigravity's own forms of an agent, a command and a hook, for a plugin and for
//! `weft apply` alike. Antigravity reads the same shapes from a plugin's root, the user's
//! `~/.gemini/config` and a project's `.agents` (antigravity.google/docs: subagents,
//! skills, hooks; agy 1.6.3).

use serde_json::{Map, Value, json};

use crate::kit::frontmatter;

/// Claude Code tool names and Antigravity's (antigravity.google/docs/hooks, and the names
/// `agy plugin validate` suggests).
const TOOL_NAMES: &[(&str, &str)] = &[
    ("Bash", "run_command"),
    ("Read", "read_file"),
    ("Write", "write_file"),
    ("Edit", "edit_file"),
    ("MultiEdit", "edit_file"),
    ("Glob", "find_by_name"),
    ("Grep", "grep_search"),
    ("LS", "list_dir"),
    ("WebFetch", "read_url_content"),
    ("WebSearch", "search_web"),
    ("NotebookEdit", "notebook_edit"),
    ("Task", "invoke_subagent"),
    ("Agent", "invoke_subagent"),
];

/// The names Antigravity's file tools had before. agy 1.6.3 still lists them for agents
/// that ask for them, and a hook's matcher only matches the name a call was made with.
const OLD_TOOL_NAMES: &[(&str, &[&str])] = &[
    ("read_file", &["view_file"]),
    ("write_file", &["write_to_file"]),
    (
        "edit_file",
        &["replace_file_content", "multi_replace_file_content"],
    ),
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

/// A Claude Code matcher (`Bash|Edit`) with each tool name Antigravity's, old and new.
fn antigravity_matcher(matcher: &str) -> String {
    let mut names: Vec<&str> = Vec::new();
    for claude in matcher.split('|') {
        let tool = antigravity_tool(claude);
        let old = OLD_TOOL_NAMES.iter().find(|(new, _)| *new == tool);
        for name in std::iter::once(&tool).chain(old.map_or(&[][..], |(_, old)| old)) {
            if !names.contains(name) {
                names.push(name);
            }
        }
    }
    names.join("|")
}

/// A component rewritten for Antigravity.
#[derive(Debug, PartialEq)]
pub struct Translated {
    /// None when Antigravity has no form for it.
    pub contents: Option<String>,
    /// What was left out, and why.
    pub notes: Vec<String>,
}

impl Translated {
    fn left_out(reason: String) -> Self {
        Translated {
            contents: None,
            notes: vec![reason],
        }
    }
}

/// A Markdown file's frontmatter (as an object) and body.
pub fn split_markdown(md: &str) -> (Map<String, Value>, String) {
    let fm = frontmatter::parse_lenient(md);
    let data = match fm.data {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    (data, fm.body)
}

/// The name Antigravity gives a skill: its SKILL.md's `name` when that is valid, else its
/// folder's.
pub fn skill_name(skill_md: &str, leaf: &str) -> String {
    let (data, _) = split_markdown(skill_md);
    data.get("name")
        .and_then(Value::as_str)
        .filter(|n| is_kebab(n))
        .unwrap_or(leaf)
        .to_string()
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
pub fn agent(md: &str, leaf: &str) -> Translated {
    let (data, body) = split_markdown(md);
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
        return Translated::left_out(format!(
            "Antigravity requires an agent description; left out agent {leaf}"
        ));
    }
    out.insert("description".into(), description.into());
    let mut notes = Vec::new();
    match data.get("model").and_then(Value::as_str) {
        Some(model) if MODEL_TIERS.contains(&model) => {
            out.insert("model".into(), model.into());
        }
        Some(model) => notes.push(format!(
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
        let mut names: Vec<&str> = Vec::new();
        for tool in tools.iter().filter_map(Value::as_str) {
            let name = antigravity_tool(tool);
            if !names.contains(&name) {
                names.push(name);
            }
        }
        out.insert("tools".into(), json!(names));
    }
    Translated {
        contents: Some(frontmatter::render(&Value::Object(out), &body)),
        notes,
    }
}

/// A command as a skill the model doesn't pick on its own (`disable-model-invocation`),
/// so it runs only when the user asks for it by name. `skills` are the names the plugin's
/// own skills take.
pub fn command_skill(md: &str, leaf: &str, skills: &[String]) -> Translated {
    if skills.iter().any(|n| n == leaf) {
        return Translated::left_out(format!(
            "command {leaf}: the plugin has a skill of the same name, which Antigravity uses; command left out"
        ));
    }
    let (data, body) = split_markdown(md);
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
    Translated {
        contents: Some(frontmatter::render(&skill, &body)),
        notes: Vec::new(),
    }
}

/// A hook command that reads `CLAUDE_PROJECT_DIR`, which Claude Code, Cursor and Copilot
/// set and Antigravity doesn't: agy runs hooks in the directory that holds
/// hooks.json and passes the project only as `cwd` in the JSON on stdin (agy 1.5.27). The command first exports
/// that `cwd`, then gets the same input on its own stdin.
fn with_project_dir(command: &str) -> String {
    if !command.contains("CLAUDE_PROJECT_DIR") {
        return command.to_string();
    }
    format!(
        r#"input=$(cat); export CLAUDE_PROJECT_DIR="$(printf '%s' "$input" | sed -n 's/.*"cwd": *"\([^"]*\)".*/\1/p')"; printf '%s' "$input" | {{ {command}; }}"#
    )
}

/// What a hook group adds to its event's list in Antigravity's `hooks.json`: a tool event
/// takes the group, with Antigravity's tool names in its matcher, and any other event its
/// handlers alone. An error names an event Antigravity lacks.
pub fn hook_entries(event: &str, group: &Value) -> Result<Vec<Value>, String> {
    let Some((_, matched)) = EVENTS.iter().find(|(e, _)| *e == event) else {
        return Err(format!("Antigravity has no {event} hook event; left out"));
    };
    let mut handlers: Vec<Value> = group
        .get("hooks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for handler in &mut handlers {
        if let Some(Value::String(c)) = handler.get_mut("command") {
            *c = with_project_dir(c);
        }
    }
    if !*matched {
        return Ok(handlers);
    }
    let mut entry = Map::new();
    if let Some(m) = group
        .get("matcher")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
    {
        entry.insert("matcher".into(), antigravity_matcher(m).into());
    }
    entry.insert("hooks".into(), Value::Array(handlers));
    Ok(vec![Value::Object(entry)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_without_a_description_is_left_out() {
        assert_eq!(
            agent("---\nname: planner\n---\nPlan.\n", "planner"),
            Translated {
                contents: None,
                notes: vec![
                    "Antigravity requires an agent description; left out agent planner".into()
                ],
            }
        );
    }

    #[test]
    fn a_command_named_like_a_skill_is_left_out() {
        assert_eq!(
            command_skill("Ship it.\n", "ship", &["ship".into()]),
            Translated {
                contents: None,
                notes: vec![
                    "command ship: the plugin has a skill of the same name, which Antigravity uses; command left out".into()
                ],
            }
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
            antigravity_matcher("Bash|Read|mcp__x"),
            "run_command|read_file|view_file|mcp__x"
        );
    }

    #[test]
    fn claude_tools_that_are_one_tool_in_antigravity_are_matched_once() {
        assert_eq!(
            antigravity_matcher("Edit|MultiEdit"),
            "edit_file|replace_file_content|multi_replace_file_content"
        );
    }

    #[test]
    fn an_agents_tools_are_listed_once() {
        let md = "---\nname: a\ndescription: d\ntools: Edit, MultiEdit, Bash\n---\nx\n";

        let translated = agent(md, "a").contents.unwrap();

        assert_eq!(
            split_markdown(&translated).0.get("tools"),
            Some(&json!(["edit_file", "run_command"]))
        );
    }
}
