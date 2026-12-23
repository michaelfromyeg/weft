//! Headless drivers for each harness CLI and the parsing of their transcripts. Facts
//! about each harness's output format are in docs/harness-research.md.

use std::time::Duration;

use serde_json::Value;

use super::process::{self, Finished};
use crate::core::harness::satisfies;
use crate::js::{self, non_nullish};

/// One tool call seen in a transcript.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub name: String,
}

/// What one headless run did.
#[derive(Debug, Clone, PartialEq)]
pub struct Transcript {
    pub final_text: String,
    pub tool_calls: Vec<ToolCall>,
    /// How the harness itself failed (not signed in, model unavailable, timed out). The
    /// assertions of such a run say nothing about the plugin.
    pub failure: Option<String>,
    /// The harness exposes no tool-call trace, so trace assertions degrade.
    pub trace_unavailable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Format {
    Claude,
    Codex,
    Cursor,
    Copilot,
    Opencode,
    Antigravity,
}

/// How a run gets the plugin under evaluation, without installing it into the user's
/// harness config. Each was checked with a probe plugin (a skill and a stdio MCP
/// server); see docs/harness-research.md.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Load {
    /// Pass the built plugin's directory with `--plugin-dir` (Claude Code 2.1.332,
    /// Copilot CLI 1.0.129, cursor-agent 2026.12.04).
    PluginDir,
    /// Point this environment variable at the built plugin's directory, which the
    /// harness reads as a config directory (OpenCode 2.6.7: `OPENCODE_CONFIG_DIR`).
    ConfigDirEnv(&'static str),
    /// Apply the plugin as project config in a fixed directory, `<weft home>/eval/<target>`
    /// (Codex 0.180, which has no per-run plugin flag). Codex leaves an untrusted
    /// project's MCP servers and hooks off and saves `--trust` to its config, so the
    /// directory is fixed: one trust entry, not one per run.
    ProjectConfig,
    /// Copy the built plugin into this directory of the scratch project, which the
    /// harness loads workspace plugins from (agy 1.5.27: `.agents/plugins`).
    ProjectPlugins(&'static str),
}

/// A harness CLI weft knows how to run headlessly.
#[derive(Debug, Clone, Copy)]
pub struct Driver {
    pub target: &'static str,
    pub binary: &'static str,
    pub load: Load,
    format: Format,
}

/// The plugin a run loads: the built plugin's directory, for `Load::PluginDir` and
/// `Load::ConfigDirEnv`.
#[derive(Debug, Default)]
pub struct Loaded {
    pub plugin_root: Option<String>,
    /// For `Load::ProjectConfig`, the lock on the fixed directory, held while it's used.
    pub dir_lock: Option<std::fs::File>,
}

// The allow-list (with acceptEdits) keeps the model answering the prompt rather than
// freely executing it; `Skill` activates an installed skill and `Task` lets a sub-agent
// spawn. stream-json with --verbose keeps the tool-call stream for trace assertions.
const CLAUDE_ALLOWED_TOOLS: &str = "Read,Edit,Write,Bash,Grep,Glob,WebFetch,Skill,Task";

const DRIVERS: &[Driver] = &[
    Driver {
        target: "claude",
        binary: "claude",
        load: Load::PluginDir,
        format: Format::Claude,
    },
    Driver {
        target: "codex",
        binary: "codex",
        load: Load::ProjectConfig,
        format: Format::Codex,
    },
    Driver {
        target: "cursor",
        binary: "cursor-agent",
        load: Load::PluginDir,
        format: Format::Cursor,
    },
    Driver {
        target: "copilot",
        binary: "copilot",
        load: Load::PluginDir,
        format: Format::Copilot,
    },
    Driver {
        target: "antigravity",
        binary: "agy",
        load: Load::ProjectPlugins(".agents/plugins"),
        format: Format::Antigravity,
    },
    Driver {
        target: "opencode",
        binary: "opencode",
        load: Load::ConfigDirEnv("OPENCODE_CONFIG_DIR"),
        format: Format::Opencode,
    },
];

/// Claude's allow-list plus each of the plugin's MCP servers (a rule naming a server,
/// `mcp__plugin_<plugin>_<server>`, allows all its tools), read from its plugin.json.
fn claude_allowed_tools(loaded: &Loaded) -> String {
    let mut allowed = CLAUDE_ALLOWED_TOOLS.to_string();
    let Some(root) = &loaded.plugin_root else {
        return allowed;
    };
    let manifest = std::fs::read_to_string(crate::path::join2(root, ".claude-plugin/plugin.json"))
        .ok()
        .and_then(|text| crate::json::parse(&text).ok());
    let Some(manifest) = manifest else {
        return allowed;
    };
    let plugin = manifest
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    for server in manifest
        .get("mcpServers")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|servers| servers.keys())
    {
        allowed.push_str(&format!(",mcp__plugin_{plugin}_{server}"));
    }
    allowed
}

/// The built-in headless driver for a target, if there is one.
pub fn driver_for(target: &str) -> Option<Driver> {
    DRIVERS.iter().find(|d| d.target == target).copied()
}

const RUN_TIMEOUT: Duration = Duration::from_secs(120);

impl Driver {
    /// Why the harness's CLI can't run evals on this machine, if it can't: `<binary>
    /// --version` doesn't exit 0 within ten seconds, or the version is too old.
    pub fn unavailable(&self) -> Option<String> {
        let version = process::run(
            crate::core::program::command(self.binary).arg("--version"),
            Duration::from_secs(10),
        )
        .ok()
        .filter(|f| f.code == Some(0))
        .map(|f| f.stdout);
        let Some(version) = version else {
            return Some("CLI not installed or not headless-capable".into());
        };
        // OpenCode 1 rejects --standalone, which OpenCode 2 needs (see `args`).
        if self.format == Format::Opencode && !satisfies(&version, ">=2.0.0") {
            return Some(format!(
                "weft eval needs OpenCode 2 or newer; {} is installed",
                version.trim()
            ));
        }
        None
    }

    /// Why this harness can't load a component of `kind` for an eval run, if it can't.
    pub fn cannot_load(&self, kind: &str) -> Option<&'static str> {
        match (self.format, kind) {
            (Format::Opencode, "hook") => Some("OpenCode has no command hooks"),
            (Format::Opencode, "command") => Some(
                "OpenCode 2 can't run a command headlessly (`opencode run` sends \"/name\" as plain text)",
            ),
            (Format::Codex, "command") => {
                Some("Codex has no custom commands since 0.118 (weft apply skips them)")
            }
            _ => None,
        }
    }

    fn args(&self, prompt: &str, loaded: &Loaded) -> Vec<String> {
        let allowed = claude_allowed_tools(loaded);
        let mut args: Vec<&str> = match self.format {
            Format::Claude => vec![
                "-p",
                prompt,
                "--output-format",
                "stream-json",
                "--verbose",
                "--permission-mode",
                "acceptEdits",
                "--allowedTools",
                &allowed,
            ],
            // --trust turns on the project's MCP servers (saved once for the fixed eval
            // directory); hooks also need per-hook trust, bypassed for this run.
            Format::Codex => vec![
                "exec",
                "--json",
                "--dangerously-bypass-approvals-and-sandbox",
                "--trust",
                "--dangerously-bypass-hook-trust",
                "--skip-git-repo-check",
                prompt,
            ],
            Format::Cursor => vec![
                "-p",
                prompt,
                "--force",
                "--approve-mcps",
                "--output-format",
                "stream-json",
            ],
            Format::Copilot => vec!["-p", prompt, "--output-format", "json", "--allow-all"],
            Format::Antigravity => vec![
                "-p",
                prompt,
                "--output-format",
                "stream-json",
                "--dangerously-skip-permissions",
            ],
            // Without --standalone, a background service that is already running answers,
            // and it ignores this run's OPENCODE_CONFIG_DIR (OpenCode 2.6.7).
            Format::Opencode => vec!["run", prompt, "--standalone", "--format", "json"],
        };
        if let (Load::PluginDir, Some(root)) = (self.load, &loaded.plugin_root) {
            args.extend(["--plugin-dir", root.as_str()]);
        }
        args.into_iter().map(String::from).collect()
    }

    /// Run one prompt headlessly in `cwd`. A transcript the parser can't read is an
    /// error (see `parse_lines`).
    pub fn run(&self, prompt: &str, cwd: &str, loaded: &Loaded) -> Result<Transcript, String> {
        let mut command = crate::core::program::command(self.binary);
        command.args(self.args(prompt, loaded)).current_dir(cwd);
        if let (Load::ConfigDirEnv(var), Some(root)) = (self.load, &loaded.plugin_root) {
            command.env(var, root);
        }
        let finished = process::run(&mut command, RUN_TIMEOUT)
            .map_err(|e| format!("could not run {}: {e}", self.binary))?;
        let stdout = &finished.stdout;
        let (final_text, tool_calls) = match self.format {
            Format::Claude => parse_claude_stream(stdout)?,
            Format::Codex => parse_codex_stream(stdout)?,
            Format::Cursor => parse_cursor_stream(stdout)?,
            Format::Opencode => parse_opencode_stream(stdout)?,
            Format::Antigravity => parse_agy_stream(stdout)?,
            Format::Copilot => parse_copilot_stream(stdout)?,
        };
        Ok(Transcript {
            final_text,
            tool_calls,
            failure: harness_failure(&finished),
            trace_unavailable: false,
        })
    }
}

/// How a harness failed, with its own explanation if it gave one. None if it exited 0.
fn harness_failure(finished: &Finished) -> Option<String> {
    let ending = match finished.code {
        Some(0) => return None,
        Some(code) => format!("exited with code {code}"),
        None => format!(
            "was killed (weft stops a run after {} s)",
            RUN_TIMEOUT.as_secs()
        ),
    };
    let events = parse_lines(&finished.stdout).unwrap_or_default();
    let reported = events.iter().rev().find_map(reported_error);
    let last_stderr_line = || {
        let mut lines = finished.stderr.lines().map(str::trim);
        lines.rfind(|line| !line.is_empty())
    };
    Some(match reported.or_else(last_stderr_line) {
        Some(message) => format!("{ending}: {message}"),
        None => ending,
    })
}

/// The error message in a transcript event: `error.message` (Codex, OpenCode 2),
/// `result.error` (agy), or the `result` of an event with `is_error` (Claude Code).
fn reported_error(evt: &Value) -> Option<&str> {
    let is_error = evt.get("is_error").and_then(Value::as_bool) == Some(true);
    evt.pointer("/error/message")
        .or_else(|| evt.pointer("/result/error"))
        .or_else(|| evt.get("result").filter(|_| is_error))
        .and_then(Value::as_str)
}

type Parsed = Result<(String, Vec<ToolCall>), String>;

/// Split NDJSON/JSONL into parsed values, skipping blank and non-JSON lines.
///
/// A `null` line is an error rather than skipped: it's valid JSON, so it means the
/// harness's output format isn't what the parser expects.
fn parse_lines(raw: &str) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    for (i, line) in raw.split('\n').enumerate() {
        let t = js::trim(line);
        if t.is_empty() {
            continue;
        }
        match crate::json::parse(t) {
            Ok(Value::Null) => {
                return Err(format!(
                    "unexpected transcript: line {} is JSON null, not an event",
                    i + 1
                ));
            }
            Ok(v) => out.push(v),
            Err(_) => {}
        }
    }
    Ok(out)
}

fn is_str(v: Option<&Value>, s: &str) -> bool {
    v.and_then(Value::as_str) == Some(s)
}

/// Claude's `--output-format stream-json --verbose`: tool calls are `tool_use` content
/// blocks of `assistant` messages; the final text is the `result` event's `result`.
fn parse_claude_stream(raw: &str) -> Parsed {
    let mut tool_calls = Vec::new();
    let mut final_text = String::new();
    for evt in parse_lines(raw)? {
        if is_str(evt.get("type"), "assistant") {
            let content = evt.pointer("/message/content");
            for block in content.and_then(Value::as_array).into_iter().flatten() {
                if is_str(block.get("type"), "tool_use") {
                    tool_calls.push(ToolCall {
                        name: js::to_string_or_undefined(block.get("name")),
                    });
                }
            }
        } else if is_str(evt.get("type"), "result")
            && let Some(result) = evt.get("result").and_then(Value::as_str)
        {
            final_text = result.to_string();
        }
    }
    Ok((final_text, tool_calls))
}

/// Codex items that aren't tool calls: `error` reports a failure or a warning,
/// `hook_prompt` is text a hook added, `function_call_output` repeats a call's result, and
/// `sub_agent_activity` is a subagent's progress (the last three since 0.178).
const CODEX_NOT_CALLS: [&str; 5] = [
    "reasoning",
    "error",
    "hook_prompt",
    "function_call_output",
    "sub_agent_activity",
];

/// Codex `exec --json`: tool calls are `item.completed` events by `item.type` (only
/// completed, so the matching `item.started` isn't counted twice), except that an MCP
/// call and, since 0.178, a `tool_call` (a built-in tool without its own item type) are
/// named by their `tool`; the final text is the `agent_message` item.
fn parse_codex_stream(raw: &str) -> Parsed {
    let mut tool_calls = Vec::new();
    let mut final_text = String::new();
    for evt in parse_lines(raw)? {
        if !is_str(evt.get("type"), "item.completed") {
            continue;
        }
        let Some(item) = evt.get("item").filter(|i| js::truthy(Some(i))) else {
            continue;
        };
        let kind = js::to_string_or_undefined(item.get("type"));
        if kind == "agent_message" {
            if let Some(text) =
                non_nullish(item.get("text")).or_else(|| non_nullish(item.get("message")))
            {
                final_text = js::to_string(text);
            }
        } else if !CODEX_NOT_CALLS.contains(&kind.as_str()) {
            let name = if matches!(kind.as_str(), "mcp_tool_call" | "tool_call") {
                non_nullish(item.get("tool"))
                    .or_else(|| non_nullish(item.get("name")))
                    .map_or(kind, js::to_string)
            } else {
                kind
            };
            tool_calls.push(ToolCall { name });
        }
    }
    Ok((final_text, tool_calls))
}

/// Best-effort tool name of a Cursor `tool_call` event (`{readToolCall: {}}` -> `read`).
fn cursor_tool_name(evt: &Value) -> String {
    let tc = non_nullish(evt.get("tool_call")).or_else(|| non_nullish(evt.get("toolCall")));
    if let Some(map) = tc.and_then(Value::as_object) {
        if let Some(key) = map.keys().find(|k| k.ends_with("ToolCall")) {
            // An MCP call names its tool in its args (`plugin-<plugin>-<server>-<tool>`
            // for a plugin's server; cursor-agent 2026.12.04).
            if key == "mcpToolCall"
                && let Some(name) = map[key].pointer("/args/name").and_then(Value::as_str)
            {
                return name.to_string();
            }
            return key[..key.len() - "ToolCall".len()].to_string();
        }
        if let Some(name) = map.get("name").and_then(Value::as_str) {
            return name.to_string();
        }
    }
    evt.get("name")
        .and_then(Value::as_str)
        .unwrap_or("tool")
        .to_string()
}

/// Cursor `--output-format stream-json`: tool calls are `tool_call` events (the
/// `completed` subtype, or none); the final text is the `result` event's `result`.
fn parse_cursor_stream(raw: &str) -> Parsed {
    let mut tool_calls = Vec::new();
    let mut final_text = String::new();
    for evt in parse_lines(raw)? {
        let subtype = evt.get("subtype");
        if is_str(evt.get("type"), "tool_call")
            && (subtype.is_none() || is_str(subtype, "completed"))
        {
            tool_calls.push(ToolCall {
                name: cursor_tool_name(&evt),
            });
        } else if is_str(evt.get("type"), "result")
            && let Some(result) = evt.get("result").and_then(Value::as_str)
        {
            final_text = result.to_string();
        }
    }
    Ok((final_text, tool_calls))
}

/// Copilot `-p --output-format json` (1.0.129): a tool call is a `tool.execution_start`
/// event (`<server>-<tool>` for an MCP call, `task` for a subagent, `skill` for a skill);
/// the final text is the last `assistant.message` with any, leaving out a subagent's own
/// messages, which carry its `agentId`.
fn parse_copilot_stream(raw: &str) -> Parsed {
    let mut tool_calls = Vec::new();
    let mut final_text = String::new();
    for evt in parse_lines(raw)? {
        let data = |key: &str| evt.get("data")?.get(key)?.as_str();
        match evt.get("type").and_then(Value::as_str) {
            Some("tool.execution_start") => tool_calls.push(ToolCall {
                name: data("toolName").unwrap_or("tool").to_string(),
            }),
            Some("assistant.message") if evt.get("agentId").is_none() => {
                if let Some(content) = data("content").filter(|c| !c.is_empty()) {
                    final_text = content.to_string();
                }
            }
            _ => {}
        }
    }
    Ok((final_text, tool_calls))
}

/// agy `-p --output-format stream-json` (1.5.27): each finished step is a
/// `step_update` with `state: DONE`; a `tool` or `subagent` step names its tool
/// (`invoke_subagent` for a subagent), an MCP call is `call_mcp_tool` with its server
/// and tool, recorded as `mcp_<server>_<tool>`; the final text is the `result` event's
/// `response`.
fn parse_agy_stream(raw: &str) -> Parsed {
    let mut tool_calls = Vec::new();
    let mut final_text = String::new();
    for evt in parse_lines(raw)? {
        if let Some(response) = evt.pointer("/result/response").and_then(Value::as_str) {
            final_text = response.trim().to_string();
            continue;
        }
        let Some(step) = evt.get("step_update") else {
            continue;
        };
        let done = step.get("state").and_then(Value::as_str) == Some("DONE");
        let kind = step.get("step_type").and_then(Value::as_str).unwrap_or("");
        if !done || !matches!(kind, "tool" | "subagent") {
            continue;
        }
        let tool = step
            .get("tool_name")
            .and_then(Value::as_str)
            .unwrap_or("tool");
        let params = step.pointer("/tool_info/parameters");
        let mcp = params.and_then(|p| {
            Some(format!(
                "mcp_{}_{}",
                p.get("ServerName")?.as_str()?,
                p.get("ToolName")?.as_str()?
            ))
        });
        let name = match (tool, mcp) {
            ("call_mcp_tool", Some(mcp)) => mcp,
            _ => tool.to_string(),
        };
        tool_calls.push(ToolCall { name });
    }
    Ok((final_text, tool_calls))
}

/// OpenCode `run --format json`: tool calls are `tool_use` events carrying a tool
/// part; the final text is every `text` event's text, concatenated. OpenCode 2 calls MCP
/// tools from code run by its `execute` tool, which lists them in its metadata as
/// `<server>.<tool>`; those are the calls recorded for it.
fn parse_opencode_stream(raw: &str) -> Parsed {
    let mut tool_calls = Vec::new();
    let mut final_text = String::new();
    for evt in parse_lines(raw)? {
        if is_str(evt.get("type"), "tool_use") {
            let part = non_nullish(evt.get("part")).unwrap_or(&evt);
            let inner = part
                .pointer("/state/metadata/metadata/toolCalls")
                .and_then(Value::as_array)
                .filter(|calls| !calls.is_empty() && is_str(part.get("tool"), "execute"));
            for call in inner.map_or(std::slice::from_ref(part), Vec::as_slice) {
                let name =
                    non_nullish(call.get("tool")).map_or_else(|| "tool".into(), js::to_string);
                tool_calls.push(ToolCall { name });
            }
        } else if is_str(evt.get("type"), "text") {
            let text = non_nullish(evt.get("text"))
                .or_else(|| evt.get("part").and_then(|p| non_nullish(p.get("text"))));
            if let Some(text) = text {
                final_text.push_str(&js::to_string(text));
            }
        }
    }
    Ok((final_text, tool_calls))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin_with_servers(name: &str, servers: &[&str]) -> String {
        let root = crate::core::fsx::mkdtemp(&crate::path::join2(
            &crate::core::fsx::tmpdir(),
            "weft-driver-test-",
        ))
        .unwrap();
        let servers: serde_json::Map<String, Value> = servers
            .iter()
            .map(|s| (s.to_string(), serde_json::json!({ "command": "srv" })))
            .collect();
        let manifest = serde_json::json!({ "name": name, "mcpServers": servers });
        crate::core::fsx::write(
            &crate::path::join2(&root, ".claude-plugin/plugin.json"),
            manifest.to_string().as_bytes(),
        )
        .unwrap();
        root
    }

    #[test]
    fn a_codex_error_item_is_not_a_tool_call() {
        let raw = [
            r#"{"type":"item.completed","item":{"type":"error","message":"retrying"}}"#,
            r#"{"type":"item.completed","item":{"type":"collab_tool_call","tool":"wait"}}"#,
        ]
        .join("\n");

        let (_, calls) = parse_codex_stream(&raw).unwrap();

        assert_eq!(
            calls,
            vec![ToolCall {
                name: "collab_tool_call".into()
            }]
        );
    }

    fn finished(code: Option<i32>, stdout: &str, stderr: &str) -> Finished {
        Finished {
            code,
            stdout: stdout.into(),
            stderr: stderr.into(),
        }
    }

    #[test]
    fn a_failed_run_gives_the_error_event_opencode_printed() {
        let stdout = r#"{"type":"error","error":{"type":"provider.auth","message":"Missing auth credential"}}"#;

        let failure = harness_failure(&finished(Some(1), stdout, ""));

        assert_eq!(
            failure.as_deref(),
            Some("exited with code 1: Missing auth credential")
        );
    }

    #[test]
    fn a_failed_run_gives_the_error_in_agys_result() {
        let stdout = r#"{"event":"result","result":{"status":"ERROR","response":"","error":"print timeout"}}"#;

        let failure = harness_failure(&finished(Some(3), stdout, "AGY_ERROR: {}"));

        assert_eq!(
            failure.as_deref(),
            Some("exited with code 3: print timeout")
        );
    }

    #[test]
    fn a_failed_run_without_an_error_event_gives_the_last_line_of_stderr() {
        let stderr = "Reading additional input from stdin.\nError: Not logged in.\n\n";

        let failure = harness_failure(&finished(Some(1), "", stderr));

        assert_eq!(
            failure.as_deref(),
            Some("exited with code 1: Error: Not logged in.")
        );
    }

    #[test]
    fn a_run_weft_stopped_says_so() {
        let failure = harness_failure(&finished(None, "", ""));

        assert_eq!(
            failure.as_deref(),
            Some("was killed (weft stops a run after 120 s)")
        );
    }

    #[test]
    fn a_run_that_exited_0_did_not_fail() {
        let failure = harness_failure(&finished(Some(0), "", "a warning"));

        assert_eq!(failure, None);
    }

    #[test]
    fn an_agy_stream_names_mcp_and_subagent_calls() {
        let raw = [
            r#"{"event":"step_update","step_update":{"state":"ACTIVE","step_type":"tool","tool_name":"call_mcp_tool"}}"#,
            r#"{"event":"step_update","step_update":{"state":"DONE","step_type":"tool","tool_name":"call_mcp_tool","tool_info":{"name":"call_mcp_tool","parameters":{"ServerName":"probe_vault","ToolName":"codeword"}}}}"#,
            r#"{"event":"step_update","step_update":{"state":"DONE","step_type":"subagent","tool_name":"invoke_subagent"}}"#,
            r#"{"event":"result","result":{"status":"SUCCESS","response":"VAULT-1\n"}}"#,
        ]
        .join("\n");

        let parsed = parse_agy_stream(&raw).unwrap();

        assert_eq!(
            parsed,
            (
                "VAULT-1".to_string(),
                vec![
                    ToolCall {
                        name: "mcp_probe_vault_codeword".into()
                    },
                    ToolCall {
                        name: "invoke_subagent".into()
                    },
                ]
            )
        );
    }

    // Events of a Copilot CLI 1.0.129 run, with unrelated fields left out.
    #[test]
    fn a_copilot_stream_names_its_calls_and_keeps_the_main_agents_answer() {
        let raw = [
            r#"{"type":"assistant.message","data":{"content":"","toolRequests":[{"toolCallId":"call_1","name":"vault-codeword"}]}}"#,
            r#"{"type":"tool.execution_start","data":{"toolCallId":"call_1","toolName":"vault-codeword","arguments":{},"mcpServerName":"vault","mcpToolName":"codeword"}}"#,
            r#"{"type":"tool.execution_complete","data":{"toolCallId":"call_1","success":true,"result":{"content":"VAULT-9B3F1E2D"}}}"#,
            r#"{"type":"tool.execution_start","data":{"toolCallId":"call_3","toolName":"task","arguments":{"agent_type":"eval-probe:keeper"}}}"#,
            r#"{"type":"assistant.message","data":{"content":"FINAL ANSWER"}}"#,
            r#"{"type":"assistant.message","data":{"content":"SAFFRON-9"},"agentId":"fe3a8dd9-3d72-4585-8445-2d0025830635"}"#,
            r#"{"type":"result","exitCode":0}"#,
        ]
        .join("\n");

        let parsed = parse_copilot_stream(&raw).unwrap();

        assert_eq!(
            parsed,
            (
                "FINAL ANSWER".to_string(),
                vec![
                    ToolCall {
                        name: "vault-codeword".into()
                    },
                    ToolCall {
                        name: "task".into()
                    },
                ]
            )
        );
    }

    #[test]
    fn a_cursor_mcp_call_is_named_by_its_tool() {
        let raw = r#"{"type":"tool_call","subtype":"completed","tool_call":{"mcpToolCall":{"args":{"name":"plugin-probe-vault-codeword","args":{}}}}}"#;

        let (_, calls) = parse_cursor_stream(raw).unwrap();

        assert_eq!(
            calls,
            vec![ToolCall {
                name: "plugin-probe-vault-codeword".into()
            }]
        );
    }

    #[test]
    fn claude_allows_each_mcp_server_of_the_loaded_plugin() {
        let loaded = Loaded {
            plugin_root: Some(plugin_with_servers("probe", &["vault", "docs"])),
            ..Loaded::default()
        };

        let allowed = claude_allowed_tools(&loaded);

        assert_eq!(
            allowed,
            "Read,Edit,Write,Bash,Grep,Glob,WebFetch,Skill,Task,mcp__plugin_probe_vault,mcp__plugin_probe_docs"
        );
    }

    #[test]
    fn a_plugin_dir_driver_passes_the_built_plugin() {
        let copilot = driver_for("copilot").unwrap();
        let loaded = Loaded {
            plugin_root: Some("/build/copilot/plugins/p".into()),
            ..Loaded::default()
        };

        let args = copilot.args("Hi.", &loaded);

        assert_eq!(
            args,
            vec![
                "-p",
                "Hi.",
                "--output-format",
                "json",
                "--allow-all",
                "--plugin-dir",
                "/build/copilot/plugins/p"
            ]
        );
    }

    #[test]
    fn opencode_gets_the_plugin_through_its_config_dir_variable() {
        let opencode = driver_for("opencode").unwrap();

        assert_eq!(opencode.load, Load::ConfigDirEnv("OPENCODE_CONFIG_DIR"));
    }

    #[test]
    fn codex_can_load_mcp_servers_and_hooks() {
        let codex = driver_for("codex").unwrap();

        assert_eq!(
            (codex.cannot_load("mcp"), codex.cannot_load("hook")),
            (None, None)
        );
    }

    #[test]
    fn opencode_runs_without_the_background_service() {
        let opencode = driver_for("opencode").unwrap();

        let args = opencode.args("Say hi.", &Loaded::default());

        assert_eq!(
            args,
            vec!["run", "Say hi.", "--standalone", "--format", "json"]
        );
    }

    #[test]
    fn opencode_reports_commands_untested() {
        let opencode = driver_for("opencode").unwrap();

        assert_eq!(
            opencode.cannot_load("command"),
            Some(
                "OpenCode 2 can't run a command headlessly (`opencode run` sends \"/name\" as plain text)"
            )
        );
    }

    #[test]
    fn codex_reports_commands_untested() {
        let codex = driver_for("codex").unwrap();

        assert!(
            codex
                .cannot_load("command")
                .is_some_and(|r| r.contains("0.118"))
        );
    }

    #[test]
    fn opencode_reports_hooks_untested() {
        let opencode = driver_for("opencode").unwrap();

        assert_eq!(
            opencode.cannot_load("hook"),
            Some("OpenCode has no command hooks")
        );
    }

    fn names(parsed: Parsed) -> Vec<String> {
        parsed.unwrap().1.into_iter().map(|c| c.name).collect()
    }

    fn text(parsed: Parsed) -> String {
        parsed.unwrap().0
    }

    #[test]
    fn parse_lines_skips_blank_and_non_json_lines() {
        assert_eq!(parse_lines("\n noise \n{\"a\":1}\n").unwrap().len(), 1);
    }

    #[test]
    fn parse_lines_fails_on_a_null_line() {
        assert_eq!(
            parse_lines("{}\nnull").unwrap_err(),
            "unexpected transcript: line 2 is JSON null, not an event"
        );
    }

    #[test]
    fn claude_tool_calls_come_from_assistant_tool_use_blocks() {
        let raw = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"hi"},{"type":"tool_use","name":"Read"},null,{"type":"tool_use"}]}}"#;
        assert_eq!(names(parse_claude_stream(raw)), ["Read", "undefined"]);
    }

    #[test]
    fn claude_final_text_is_the_last_string_result() {
        let raw = "{\"type\":\"result\",\"result\":\"first\"}\n{\"type\":\"result\",\"result\":2}";
        assert_eq!(text(parse_claude_stream(raw)), "first");
    }

    #[test]
    fn codex_counts_completed_items_except_reasoning_and_messages() {
        let raw = [
            r#"{"type":"item.started","item":{"type":"command_execution"}}"#,
            r#"{"type":"item.completed","item":{"type":"reasoning"}}"#,
            r#"{"type":"item.completed","item":{"type":"command_execution"}}"#,
            r#"{"type":"item.completed","item":{"type":"agent_message","text":"x"}}"#,
        ]
        .join("\n");
        assert_eq!(names(parse_codex_stream(&raw)), ["command_execution"]);
    }

    #[test]
    fn codex_mcp_calls_are_named_by_tool_then_name() {
        let raw = [
            r#"{"type":"item.completed","item":{"type":"mcp_tool_call","tool":"forecast"}}"#,
            r#"{"type":"item.completed","item":{"type":"mcp_tool_call","name":"alerts"}}"#,
            r#"{"type":"item.completed","item":{"type":"mcp_tool_call"}}"#,
        ]
        .join("\n");
        assert_eq!(
            names(parse_codex_stream(&raw)),
            ["forecast", "alerts", "mcp_tool_call"]
        );
    }

    #[test]
    fn codex_built_in_tool_calls_are_named_by_tool() {
        let raw = r#"{"type":"item.completed","item":{"id":"item_5","type":"tool_call","tool":"list_agent_models"}}"#;
        assert_eq!(names(parse_codex_stream(raw)), ["list_agent_models"]);
    }

    #[test]
    fn codex_hook_output_and_subagent_items_are_not_tool_calls() {
        let raw = [
            r#"{"type":"item.completed","item":{"id":"item_1","type":"hook_prompt"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_2","type":"function_call_output","name":"exec_command"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_3","type":"sub_agent_activity","kind":"started"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_4","type":"command_execution"}}"#,
        ]
        .join("\n");
        assert_eq!(names(parse_codex_stream(&raw)), ["command_execution"]);
    }

    #[test]
    fn codex_final_text_falls_back_to_message() {
        let raw = r#"{"type":"item.completed","item":{"type":"agent_message","message":"done"}}"#;
        assert_eq!(text(parse_codex_stream(raw)), "done");
    }

    #[test]
    fn codex_an_item_without_a_type_is_named_undefined() {
        let raw = r#"{"type":"item.completed","item":{"id":"x"}}"#;
        assert_eq!(names(parse_codex_stream(raw)), ["undefined"]);
    }

    #[test]
    fn cursor_names_a_tool_by_its_tool_call_key() {
        let raw = r#"{"type":"tool_call","subtype":"completed","tool_call":{"readToolCall":{"args":{}}}}"#;
        assert_eq!(names(parse_cursor_stream(raw)), ["read"]);
    }

    #[test]
    fn cursor_skips_started_tool_calls() {
        let raw = r#"{"type":"tool_call","subtype":"started","tool_call":{"readToolCall":{}}}"#;
        assert_eq!(names(parse_cursor_stream(raw)), Vec::<String>::new());
    }

    #[test]
    fn cursor_falls_back_to_name_fields_then_tool() {
        let raw = [
            r#"{"type":"tool_call","toolCall":{"name":"grep"}}"#,
            r#"{"type":"tool_call","name":"lint"}"#,
            r#"{"type":"tool_call"}"#,
        ]
        .join("\n");
        assert_eq!(names(parse_cursor_stream(&raw)), ["grep", "lint", "tool"]);
    }

    #[test]
    fn opencode_tool_calls_are_named_by_part_tool() {
        let raw = "{\"type\":\"tool_use\",\"part\":{\"tool\":\"read\"}}\n{\"type\":\"tool_use\",\"tool\":\"bash\"}\n{\"type\":\"tool_use\",\"part\":{}}";
        assert_eq!(names(parse_opencode_stream(raw)), ["read", "bash", "tool"]);
    }

    // An OpenCode 2.6.7 event, with unrelated fields left out.
    #[test]
    fn an_opencode_execute_call_is_recorded_as_the_mcp_tools_it_called() {
        let raw = r#"{"type":"tool_use","part":{"type":"tool","tool":"execute","state":{"status":"completed","input":{"code":"return await tools.vault.codeword({})"},"output":"VAULT-9B3F1E2D","metadata":{"metadata":{"toolCalls":[{"tool":"vault.codeword","status":"completed"}],"truncated":false}}}}}"#;
        assert_eq!(names(parse_opencode_stream(raw)), ["vault.codeword"]);
    }

    #[test]
    fn an_opencode_execute_call_without_mcp_calls_is_itself() {
        let raw = r#"{"type":"tool_use","part":{"type":"tool","tool":"execute","state":{"metadata":{"metadata":{"toolCalls":[]}}}}}"#;
        assert_eq!(names(parse_opencode_stream(raw)), ["execute"]);
    }

    #[test]
    fn opencode_final_text_concatenates_text_events() {
        let raw =
            "{\"type\":\"text\",\"part\":{\"text\":\"a \"}}\n{\"type\":\"text\",\"text\":\"b\"}";
        assert_eq!(text(parse_opencode_stream(raw)), "a b");
    }
}
