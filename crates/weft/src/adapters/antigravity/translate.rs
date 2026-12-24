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

/// Runs a Claude Code hook in Antigravity: gives it Claude Code's input, and turns its
/// answer (exit code 2, a `permissionDecision`, text at session start) into Antigravity's.
const CLAUDE_HOOK: &str = include_str!("claude-hook.sh");

/// How a hooks.json reaches `CLAUDE_HOOK`.
pub enum HookScript {
    /// A file at this path, relative to the directory that holds hooks.json, which
    /// Antigravity runs hooks in.
    File(String),
    /// Inside each command, for a hooks.json that can't have a file next to it.
    Inline,
    /// Not at all: Antigravity on Windows runs hooks with cmd.exe. The hook gets
    /// Antigravity's input and its answer goes unread.
    None,
}

impl HookScript {
    /// The script file for a plugin's hooks. Each plugin has its own, so that removing one
    /// plugin leaves the others' hooks working.
    pub fn file(plugin: &str) -> Self {
        HookScript::File(format!("weft-hooks/{plugin}.sh"))
    }

    /// The path and contents of the file the commands need next to hooks.json, if any.
    pub fn contents(&self) -> Option<(&str, &'static str)> {
        match self {
            HookScript::File(path) => Some((path, CLAUDE_HOOK)),
            HookScript::Inline | HookScript::None => None,
        }
    }

    fn command(&self, event: &str, command: &str) -> String {
        let script = match self {
            HookScript::File(path) => format!("./{path}"),
            HookScript::Inline => format!("-c {} claude-hook.sh", shell_quote(CLAUDE_HOOK)),
            HookScript::None => return command.to_string(),
        };
        format!("sh {script} {event} {}", shell_quote(command))
    }
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// What a hook group adds to its event's list in Antigravity's `hooks.json`: a tool event
/// takes the group, with Antigravity's tool names in its matcher, and any other event its
/// handlers alone. Its commands run through `script`. An error names an event Antigravity
/// lacks.
pub fn hook_entries(event: &str, group: &Value, script: &HookScript) -> Result<Vec<Value>, String> {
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
            *c = script.command(event, c);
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

    /// Run a Claude Code hook command the way Antigravity runs the one in its hooks.json:
    /// its exit code and the JSON it answers with.
    #[cfg(unix)]
    fn run_hook(event: &str, command: &str, input: Value) -> (Option<i32>, Value) {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let group = json!({ "hooks": [{ "type": "command", "command": command }] });
        let entries = hook_entries(event, &group, &HookScript::Inline).unwrap();
        let handler = entries[0].pointer("/hooks/0").unwrap_or(&entries[0]);
        let mut child = Command::new("sh")
            .args(["-c", handler["command"].as_str().unwrap()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        // Antigravity escapes &, < and > in the JSON it sends.
        let input = input
            .to_string()
            .replace('&', r"\u0026")
            .replace('<', r"\u003c")
            .replace('>', r"\u003e");
        stdin.write_all(input.as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        let answer = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
        (output.status.code(), answer)
    }

    #[cfg(unix)]
    fn tool_call(name: &str, args: Value) -> Value {
        json!({ "cwd": "/repo", "toolCall": { "id": "1", "name": name, "args": args } })
    }

    #[cfg(unix)]
    #[test]
    fn a_guard_that_exits_2_denies_the_call_with_its_stderr() {
        let guard = r#"printf 'use "make"\nnot npm\n' >&2; exit 2"#;

        let ran = run_hook("PreToolUse", guard, tool_call("run_command", json!({})));

        assert_eq!(
            ran,
            (
                Some(0),
                json!({ "decision": "deny", "reason": "use \"make\"\nnot npm" })
            )
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_guard_reads_the_shell_command_where_claude_code_puts_it() {
        let guard =
            r#"grep -q '"tool_name":"Bash","tool_input":{"command":"rm \\"a\\""}' && exit 2"#;
        let call = tool_call("run_command", json!({ "CommandLine": "rm \"a\"" }));

        let (_, answer) = run_hook("PreToolUse", guard, call);

        assert_eq!(answer["decision"], "deny");
    }

    #[cfg(unix)]
    #[test]
    fn a_guard_reads_an_edit_where_claude_code_puts_it() {
        let guard = r#"grep -q '"tool_name":"Edit","tool_input":{"file_path":"a","new_string":"y","old_string":"x"}' && exit 2"#;
        let call = tool_call(
            "edit_file",
            json!({ "Path": "a", "Replacement": "y", "Target": "x" }),
        );

        let (_, answer) = run_hook("PreToolUse", guard, call);

        assert_eq!(answer["decision"], "deny");
    }

    #[cfg(unix)]
    #[test]
    fn a_permission_decision_becomes_antigravitys() {
        let guard = r#"echo '{"hookSpecificOutput":{"permissionDecision":"ask","permissionDecisionReason":"sure?"}}'"#;

        let (_, answer) = run_hook("PreToolUse", guard, tool_call("run_command", json!({})));

        assert_eq!(answer, json!({ "decision": "ask", "reason": "sure?" }));
    }

    #[cfg(unix)]
    #[test]
    fn a_hook_that_lets_the_call_through_answers_with_no_decision() {
        let ran = run_hook(
            "PreToolUse",
            "echo checked",
            tool_call("run_command", json!({})),
        );

        assert_eq!(ran, (Some(0), json!({})));
    }

    #[cfg(unix)]
    #[test]
    fn text_printed_at_session_start_reaches_the_model() {
        let ran = run_hook(
            "SessionStart",
            r#"echo "in $CLAUDE_PROJECT_DIR""#,
            json!({ "cwd": "/a & b" }),
        );

        assert_eq!(
            ran,
            (
                Some(0),
                json!({ "injectSteps": [{ "systemMessage": { "systemMessage": "in /a & b" } }] })
            )
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_stop_hook_that_blocks_keeps_the_agent_going() {
        let ran = run_hook(
            "Stop",
            "echo run the tests >&2; exit 2",
            json!({ "cwd": "/repo" }),
        );

        assert_eq!(
            ran,
            (
                Some(0),
                json!({ "decision": "continue", "reason": "run the tests" })
            )
        );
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
