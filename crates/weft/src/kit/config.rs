//! `weft apply` writes a plugin straight into each harness's own config files: the
//! user's under `$HOME`, or a project's (`.claude/`, `.mcp.json`, `AGENTS.md`, ...).
//! A placement is one thing weft owns there; paths are absolute or relative to the
//! base apply writes into. Ownership is what makes apply safe to re-run and able to
//! remove: weft records each placement and later changes only those, never the rest
//! of a file the harness or the user also writes.

use serde_json::{Map, Value};

use crate::core::diagnostics::{Error, Result};
use crate::core::loader::FetchedPlugin;
use crate::kit::{HarnessCompat, strings};
use crate::path;
use crate::schema::{Component, Plugin, defs};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyScope {
    User,
    Project,
    /// One developer's uncommitted config for a project.
    Local,
}

impl ApplyScope {
    pub fn as_str(self) -> &'static str {
        match self {
            ApplyScope::User => "user",
            ApplyScope::Project => "project",
            ApplyScope::Local => "local",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigFormat {
    Json,
    Toml,
    Yaml,
    /// A plain text file of lines (`.git/info/exclude`), owned one line at a time as
    /// elements of the array at the empty key.
    Lines,
}

impl ConfigFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            ConfigFormat::Json => "json",
            ConfigFormat::Toml => "toml",
            ConfigFormat::Yaml => "yaml",
            ConfigFormat::Lines => "lines",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "json" => Some(ConfigFormat::Json),
            "toml" => Some(ConfigFormat::Toml),
            "yaml" => Some(ConfigFormat::Yaml),
            "lines" => Some(ConfigFormat::Lines),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Owned {
    /// A whole file (a skill's files, an agent, the instructions file).
    File { contents: Vec<u8>, executable: bool },
    /// A symlink to a plugin file or directory (`source`, relative to the plugin root).
    Link { source: String },
    /// One key in a shared config file, e.g. `mcpServers.<name>` in ~/.claude.json.
    /// A `shared` value (Cursor's hooks.json `version`) is set only when absent and
    /// never owned or removed.
    Entry {
        format: ConfigFormat,
        key: Vec<String>,
        value: Value,
        shared: bool,
    },
    /// One element of an array in a shared config file, e.g. a hook group.
    Element {
        format: ConfigFormat,
        key: Vec<String>,
        value: Value,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    pub path: String,
    pub owned: Owned,
    /// Place only if git ignores the file (a local-scope placement in a project file
    /// the harness has no per-developer variant of).
    pub git_ignored_only: bool,
    /// The oldest harness version that reads this placement.
    pub min_version: Option<String>,
}

impl Placement {
    pub fn file(path: impl Into<String>, contents: impl Into<Vec<u8>>) -> Self {
        Self::new(
            path,
            Owned::File {
                contents: contents.into(),
                executable: false,
            },
        )
    }

    pub fn entry(
        path: impl Into<String>,
        format: ConfigFormat,
        key: Vec<String>,
        value: Value,
    ) -> Self {
        Self::new(
            path,
            Owned::Entry {
                format,
                key,
                value,
                shared: false,
            },
        )
    }

    pub fn element(
        path: impl Into<String>,
        format: ConfigFormat,
        key: Vec<String>,
        value: Value,
    ) -> Self {
        Self::new(path, Owned::Element { format, key, value })
    }

    pub fn new(path: impl Into<String>, owned: Owned) -> Self {
        Placement {
            path: path.into(),
            owned,
            git_ignored_only: false,
            min_version: None,
        }
    }
}

/// Where a component lands, or part of it a harness can't express faithfully (a
/// permission mode it lacks), reported with the reason instead of written loosely.
#[derive(Debug, Clone, PartialEq)]
pub enum PlaceResult {
    Place(Placement),
    Skip(String),
}

pub fn skip(reason: impl Into<String>) -> PlaceResult {
    PlaceResult::Skip(reason.into())
}

/// A plugin file, as `ConfigCtx::files` lists it.
#[derive(Debug, Clone)]
pub struct SourceFile {
    /// Relative to the component's path (a skill's `SKILL.md`, `scripts/x.py`).
    pub rel: String,
    pub contents: Vec<u8>,
    pub executable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Darwin,
    Linux,
    Win32,
    Other,
}

/// The machine being applied to. On WSL, `windows_home` is the Windows profile as a
/// Linux path, for Windows apps such as Claude Desktop.
#[derive(Debug, Clone, PartialEq)]
pub struct Platform {
    pub os: Os,
    pub windows_home: Option<String>,
}

impl Platform {
    /// The machine being applied to. `WEFT_PLATFORM` pins it (the golden corpus does);
    /// on WSL the Windows profile lets Windows apps (Claude Desktop) be configured.
    pub fn detect() -> Platform {
        let plain = |os| Platform {
            os,
            windows_home: None,
        };
        match std::env::var("WEFT_PLATFORM").as_deref() {
            Ok("darwin") => return plain(Os::Darwin),
            Ok("linux") => return plain(Os::Linux),
            Ok("win32") => return plain(Os::Win32),
            Ok("other") => return plain(Os::Other),
            _ => {}
        }
        if cfg!(target_os = "macos") {
            return plain(Os::Darwin);
        }
        if cfg!(windows) {
            return plain(Os::Win32);
        }
        if !cfg!(target_os = "linux") {
            return plain(Os::Other);
        }
        let wsl = std::fs::read_to_string("/proc/version")
            .is_ok_and(|v| v.to_lowercase().contains("microsoft"));
        if !wsl {
            return plain(Os::Linux);
        }
        let run = |cmd: &str, args: &[&str]| {
            std::process::Command::new(cmd)
                .args(args)
                .stderr(std::process::Stdio::null())
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        };
        let windows_home =
            run("cmd.exe", &["/C", "echo %USERPROFILE%"]).and_then(|p| run("wslpath", &[&p]));
        Platform {
            os: Os::Linux,
            windows_home,
        }
    }
}

pub struct ConfigCtx<'a> {
    pub plugin: &'a Plugin,
    pub scope: ApplyScope,
    /// The absolute directory relative placements resolve against.
    pub base: String,
    pub home: String,
    /// Every target this apply writes for: a harness that also reads another's config
    /// (Cursor runs Claude Code's hooks) uses it to avoid placing things twice.
    pub targets: Vec<String>,
    pub platform: Platform,
    /// Place verbatim sources as symlinks instead of copies: a project whose plugin
    /// lives in the repo it configures.
    pub link: bool,
    pub fb: &'a FetchedPlugin,
}

impl ConfigCtx<'_> {
    pub fn read(&self, rel: &str) -> Result<Vec<u8>> {
        self.fb.require(rel)
    }

    pub fn read_string(&self, rel: &str) -> Result<String> {
        self.fb.require_string(rel)
    }

    /// Every file under a plugin directory, or the single file `reference` names.
    pub fn files(&self, reference: &str) -> Result<Vec<SourceFile>> {
        let abs = path::join2(&self.fb.root, reference);
        let listed = if std::path::Path::new(&abs).is_dir() {
            self.fb.list(reference)
        } else {
            vec![reference.to_string()]
        };
        let single = listed.len() == 1;
        listed
            .iter()
            .map(|rel| {
                let file = path::join2(&self.fb.root, rel);
                std::fs::metadata(&file).map_err(|e| Error::msg(e.to_string()))?;
                Ok(SourceFile {
                    rel: if single && rel == reference {
                        path::basename(reference)
                    } else {
                        path::relative(reference, rel)
                    },
                    contents: self.read(rel)?,
                    executable: crate::core::fsx::is_executable(&file),
                })
            })
            .collect()
    }

    /// A copy with another scope, for adapters that reuse their project placements.
    pub fn with_scope(&self, scope: ApplyScope) -> ConfigCtx<'_> {
        ConfigCtx {
            plugin: self.plugin,
            scope,
            base: self.base.clone(),
            home: self.home.clone(),
            targets: self.targets.clone(),
            platform: self.platform.clone(),
            link: self.link,
            fb: self.fb,
        }
    }
}

/// One harness's config layout. `place` returns where a component lands, or nothing
/// when the harness has no place for that kind (core reports the skip).
pub trait ConfigAdapter: Sync {
    fn target(&self) -> &'static str;
    /// For messages.
    fn name(&self) -> &'static str;
    /// The version command and verified range, for harnesses with a versioned CLI.
    fn harness(&self) -> Option<&HarnessCompat> {
        None
    }
    fn place(&self, component: &Component, ctx: &ConfigCtx) -> Result<Vec<PlaceResult>>;
}

/// A component's directory at `dest_dir`: a link when `ctx.link`, otherwise a copy of
/// every file, keeping its layout and executable bits.
pub fn place_tree(ctx: &ConfigCtx, reference: &str, dest_dir: &str) -> Result<Vec<PlaceResult>> {
    if ctx.link {
        return Ok(vec![PlaceResult::Place(Placement::new(
            dest_dir,
            Owned::Link {
                source: reference.to_string(),
            },
        ))]);
    }
    Ok(ctx
        .files(reference)?
        .into_iter()
        .map(|f| {
            PlaceResult::Place(Placement::new(
                format!("{dest_dir}/{}", f.rel),
                Owned::File {
                    contents: f.contents,
                    executable: f.executable,
                },
            ))
        })
        .collect())
}

/// One plugin file at `dest`: a link when `ctx.link`, otherwise a copy.
pub fn place_file(ctx: &ConfigCtx, reference: &str, dest: &str) -> Result<PlaceResult> {
    if ctx.link {
        return Ok(PlaceResult::Place(Placement::new(
            dest,
            Owned::Link {
                source: reference.to_string(),
            },
        )));
    }
    let files = ctx.files(reference)?;
    let (contents, executable) = match files.into_iter().next() {
        Some(f) => (f.contents, f.executable),
        None => (ctx.read(reference)?, false),
    };
    Ok(PlaceResult::Place(Placement::new(
        dest,
        Owned::File {
            contents,
            executable,
        },
    )))
}

/// A single Markdown file placed as `<dir>/<leaf>.md`; anything else has no place.
pub fn place_markdown_file(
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

/// An MCP server as one entry of the config file at `path`, under `prefix` and the
/// server's name. No place when its server.json declares no way to launch it. `render`
/// gives `None` for an SSE server when the harness has no SSE transport; it is skipped.
pub fn place_mcp(
    ctx: &ConfigCtx,
    reference: &str,
    path: &str,
    format: ConfigFormat,
    prefix: &[&str],
    render: impl Fn(&McpLaunch) -> Option<Value>,
) -> Result<Vec<PlaceResult>> {
    let Some(server) = read_mcp_server(ctx, reference)? else {
        return Ok(Vec::new());
    };
    let Some(value) = render(&server.launch) else {
        return Ok(vec![skip("SSE MCP servers aren't supported")]);
    };
    let key = [prefix, &[&server.name]].concat();
    Ok(vec![PlaceResult::Place(Placement::entry(
        path,
        format,
        strings(&key),
        value,
    ))])
}

/// A canonical hooks file's groups, each appended as it is to its event's list under
/// `hooks` in the JSON config file at `path`. A hook script has no place of its own.
pub fn place_hook_groups(ctx: &ConfigCtx, reference: &str, path: &str) -> Result<Vec<PlaceResult>> {
    if !reference.ends_with(".json") {
        return Ok(Vec::new());
    }
    Ok(read_hook_groups(ctx, reference, "")?
        .into_iter()
        .map(|(event, group)| place_hook_group(path, &event, group))
        .collect())
}

/// One canonical hook group, appended to its event's list under `hooks` in the JSON
/// config file at `path`.
pub fn place_hook_group(path: &str, event: &str, group: Value) -> PlaceResult {
    PlaceResult::Place(Placement::element(
        path,
        ConfigFormat::Json,
        strings(&["hooks", event]),
        group,
    ))
}

/// Instructions for a harness that reads AGENTS.md: `user_path` at the user scope,
/// the project's AGENTS.md, or for nested instructions their directory's AGENTS.md
/// (no place at the user scope).
pub fn place_agents_md(
    component: &Component,
    ctx: &ConfigCtx,
    user_path: &str,
) -> Result<Vec<PlaceResult>> {
    let contents = ctx.read(component.reference())?;
    let dir = component.instructions_dir();
    if !dir.is_empty() {
        if ctx.scope == ApplyScope::User {
            return Ok(Vec::new());
        }
        return Ok(vec![PlaceResult::Place(Placement::file(
            format!("{dir}/AGENTS.md"),
            contents,
        ))]);
    }
    let dest = if ctx.scope == ApplyScope::User {
        user_path
    } else {
        "AGENTS.md"
    };
    Ok(vec![PlaceResult::Place(Placement::file(dest, contents))])
}

/// Local-scope placements for a harness without per-developer variants of its project
/// files: `kinds` go where the project scope puts them, written only where git ignores
/// the file.
pub fn place_in_ignored_project_files(
    adapter: &dyn ConfigAdapter,
    component: &Component,
    ctx: &ConfigCtx,
    kinds: &[&str],
) -> Result<Vec<PlaceResult>> {
    if !kinds.contains(&component.kind()) {
        return Ok(Vec::new());
    }
    adapter
        .place(component, &ctx.with_scope(ApplyScope::Project))
        .map(git_ignored_only)
}

/// The placements, each made only where git ignores its file.
pub fn git_ignored_only(placed: Vec<PlaceResult>) -> Vec<PlaceResult> {
    placed
        .into_iter()
        .map(|r| match r {
            PlaceResult::Place(p) => PlaceResult::Place(Placement {
                git_ignored_only: true,
                ..p
            }),
            skip => skip,
        })
        .collect()
}

/// A settings component's file (YAML or JSON), validated.
pub fn read_settings(ctx: &ConfigCtx, reference: &str) -> Result<Value> {
    let text = ctx.read_string(reference)?;
    let raw = match crate::yaml::parse(&text).map_err(|e| Error::msg(e.0))? {
        Value::Null => Value::Object(Map::new()),
        v => v,
    };
    defs::SETTINGS.parse(&raw).map_err(|issues| {
        let lines: Vec<String> = issues
            .iter()
            .map(|i| format!("{}: {}", i.dotted_path(), i.message))
            .collect();
        Error::msg(lines.join("\n"))
    })
}

/// One owned entry per key of an object, at `prefix` in a config file: each key is
/// owned (and removed) on its own, and the user's other keys stay.
pub fn entries_for(
    path: &str,
    format: ConfigFormat,
    prefix: &[&str],
    values: Option<&Value>,
) -> Vec<PlaceResult> {
    let Some(Value::Object(map)) = values else {
        return Vec::new();
    };
    map.iter()
        .map(|(k, value)| {
            let mut key: Vec<String> = prefix.iter().map(|s| s.to_string()).collect();
            key.push(k.clone());
            PlaceResult::Place(Placement::entry(path, format, key, value.clone()))
        })
        .collect()
}

/// A settings component's `passthrough` for one harness, placed leaf by leaf: weft owns
/// (and on removal removes) only the keys it declares, so a table the harness or the
/// user also writes to, like Codex's `[tui]` or Claude's `modelSettings`, keeps its other
/// keys. Arrays, scalars and empty objects are leaves, placed whole.
pub fn passthrough_entries(
    path: &str,
    format: ConfigFormat,
    values: Option<&Value>,
) -> Vec<PlaceResult> {
    fn leaves(
        key: &mut Vec<String>,
        value: &Value,
        out: &mut Vec<PlaceResult>,
        at: (&str, ConfigFormat),
    ) {
        match value {
            Value::Object(map) if !map.is_empty() => {
                for (k, v) in map {
                    key.push(k.clone());
                    leaves(key, v, out, at);
                    key.pop();
                }
            }
            leaf => out.push(PlaceResult::Place(Placement::entry(
                at.0,
                at.1,
                key.clone(),
                leaf.clone(),
            ))),
        }
    }
    let mut out = Vec::new();
    if let Some(values @ Value::Object(_)) = values {
        leaves(&mut Vec::new(), values, &mut out, (path, format));
    }
    out
}

/// True when another target in this apply also places `component`, among `others`.
pub fn placed_by_another_target(component: &Component, ctx: &ConfigCtx, others: &[&str]) -> bool {
    others
        .iter()
        .any(|t| ctx.targets.iter().any(|c| c == t) && component.is_for(t))
}

/// How to launch an MCP server, independent of any harness.
#[derive(Debug, Clone, PartialEq)]
pub enum McpLaunch {
    Stdio {
        command: String,
        args: Vec<Value>,
        env: Map<String, Value>,
    },
    Remote {
        /// "http" or "sse".
        transport: &'static str,
        url: String,
        headers: Map<String, Value>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct McpServer {
    /// The key harnesses register it under: the part of `name` after the last `/`.
    pub name: String,
    pub launch: McpLaunch,
}

/// Read a component's `server.json` and resolve how to launch it; none if it
/// declares no way.
pub fn read_mcp_server(ctx: &ConfigCtx, reference: &str) -> Result<Option<McpServer>> {
    let text = ctx.read_string(&format!("{reference}/server.json"))?;
    let server: Value = crate::json::parse(&text).map_err(|e| Error::msg(e.to_string()))?;
    let raw = match server.get("name") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => reference.to_string(),
        Some(other) => crate::js::to_string(other),
    };
    let name = match raw.rfind('/') {
        Some(i) => raw[i + 1..].to_string(),
        None => raw,
    };
    let root = applied_plugin_root(ctx, "");
    let launch = mcp_launch(&server).map(|launch| match launch {
        // A server in the plugin is reached the way applied hooks reach their files.
        McpLaunch::Stdio {
            command,
            mut args,
            mut env,
        } => {
            let mut command = Value::String(command);
            replace_plugin_root(&mut command, &root);
            args.iter_mut().for_each(|a| replace_plugin_root(a, &root));
            env.values_mut().for_each(|v| replace_plugin_root(v, &root));
            McpLaunch::Stdio {
                command: command.as_str().unwrap_or_default().to_string(),
                args,
                env,
            }
        }
        remote => remote,
    });
    Ok(launch.map(|launch| McpServer { name, launch }))
}

pub fn mcp_launch(server: &Value) -> Option<McpLaunch> {
    let truthy = |v: Option<&Value>| crate::js::truthy(v);
    if truthy(server.get("command")) {
        return Some(McpLaunch::Stdio {
            command: crate::js::to_string(&server["command"]),
            args: server
                .get("args")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            env: server
                .get("env")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
        });
    }
    let remote = server.get("remotes").and_then(|r| r.get(0));
    if let Some(remote) = remote
        && truthy(remote.get("url"))
    {
        let headers = remote
            .get("headers")
            .and_then(Value::as_array)
            .map(|hs| {
                hs.iter()
                    .filter_map(|h| {
                        let name = h
                            .get("name")
                            .map_or("undefined".into(), crate::js::to_string);
                        Some((name, h.get("value")?.clone()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        return Some(McpLaunch::Remote {
            transport: super::mcp::transport(remote),
            url: crate::js::to_string(&remote["url"]),
            headers,
        });
    }
    let pkg = server.get("packages").and_then(|p| p.get(0))?;
    if !truthy(pkg.get("identifier")) {
        return None;
    }
    let identifier = crate::js::to_string(&pkg["identifier"]);
    let registry = pkg
        .get("registryType")
        .and_then(Value::as_str)
        .unwrap_or("npm");
    let version = pkg
        .get("version")
        .filter(|v| truthy(Some(v)))
        .map(crate::js::to_string);
    let ident = match version {
        Some(v) if registry != "oci" => format!("{identifier}@{v}"),
        _ => identifier,
    };
    let (command, args): (&str, Vec<String>) = match registry {
        "pypi" => ("uvx", vec![ident]),
        "oci" => (
            "docker",
            vec!["run".into(), "-i".into(), "--rm".into(), ident],
        ),
        _ => ("npx", vec!["-y".into(), ident]),
    };
    Some(McpLaunch::Stdio {
        command: command.into(),
        args: args.into_iter().map(Value::String).collect(),
        env: super::mcp::package_env(server),
    })
}

/// A canonical hooks.json component as `(event, group)` pairs, in file order. `run_from`
/// is the directory of the project the harness runs hooks in ("" for the project itself).
pub fn read_hook_groups(
    ctx: &ConfigCtx,
    reference: &str,
    run_from: &str,
) -> Result<Vec<(String, Value)>> {
    let text = ctx.read_string(reference)?;
    let raw: Value = crate::json::parse(&text).map_err(|e| Error::msg(e.to_string()))?;
    let file = defs::HOOKS_FILE
        .parse(&raw)
        .map_err(|_| Error::msg(format!("{reference}: not a valid hooks file")))?;
    let root = applied_plugin_root(ctx, run_from);
    let mut out = Vec::new();
    if let Some(hooks) = file.get("hooks").and_then(Value::as_object) {
        for (event, groups) in hooks {
            for g in groups.as_array().into_iter().flatten() {
                out.push((event.clone(), with_plugin_root(g, &root)));
            }
        }
    }
    Ok(out)
}

/// Where applied hooks and MCP servers reach the plugin's files. A harness sets
/// ${CLAUDE_PLUGIN_ROOT} only for a plugin it installed; applied config runs the files
/// where the plugin lives: relative to `run_from` in the project in a project's committed
/// config (which can't hold a machine's paths), by absolute path otherwise.
fn applied_plugin_root(ctx: &ConfigCtx, run_from: &str) -> String {
    let root = path::resolve(&[&crate::path::cwd(), &ctx.fb.root]);
    if ctx.scope != ApplyScope::Project {
        return root;
    }
    let in_project = path::relative(&ctx.base, &root);
    if in_project == ".." || in_project.starts_with("../") || path::is_absolute(&in_project) {
        return root;
    }
    match path::relative(&path::join2(&ctx.base, run_from), &root) {
        rel if rel.is_empty() => ".".into(),
        rel if rel == ".." || rel.starts_with("../") => rel,
        rel => format!("./{rel}"),
    }
}

/// `${CLAUDE_PLUGIN_ROOT}` (and `$CLAUDE_PLUGIN_ROOT`) replaced by `root` in a string,
/// or in each string of an array or object.
pub fn replace_plugin_root(v: &mut Value, root: &str) {
    replace_variable(v, "CLAUDE_PLUGIN_ROOT", root);
}

/// `${name}` and `$name` replaced by `value` in a string, or in each string of an array
/// or object.
pub fn replace_variable(v: &mut Value, name: &str, value: &str) {
    match v {
        Value::String(s) => {
            *s = s
                .replace(&format!("${{{name}}}"), value)
                .replace(&format!("${name}"), value);
        }
        Value::Array(items) => items
            .iter_mut()
            .for_each(|i| replace_variable(i, name, value)),
        Value::Object(map) => map
            .values_mut()
            .for_each(|i| replace_variable(i, name, value)),
        _ => {}
    }
}

/// A hook group with each handler's `${CLAUDE_PLUGIN_ROOT}` replaced by `root`.
fn with_plugin_root(group: &Value, root: &str) -> Value {
    let mut group = group.clone();
    for handler in group
        .get_mut("hooks")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        for key in ["command", "powershell", "args"] {
            if let Some(v) = handler.get_mut(key) {
                replace_plugin_root(v, root);
            }
        }
    }
    group
}

/// A skip for each setting a harness has no place for: command env vars, and turning
/// attribution off.
pub fn unsupported_env_and_attribution(settings: &Value, harness: &str) -> Vec<PlaceResult> {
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

/// The settings' permission mode, if set.
pub fn permission_mode(settings: &Value) -> Option<&str> {
    settings
        .get("permissions")
        .and_then(|p| p.get("mode"))
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
}

/// The settings' rules in one list (`allow`, `ask` or `deny`).
pub fn rules<'a>(settings: &'a Value, list: &str) -> &'a [Value] {
    settings
        .get("permissions")
        .and_then(|p| p.get(list))
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}
