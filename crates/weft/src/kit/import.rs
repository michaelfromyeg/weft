//! Reverse-compiling a native plugin or marketplace into weft's model (`weft import`):
//! what an adapter's importer returns, and the scans and readings importers share.
//!
//! Native manifests are untyped JSON; importers take a field only when it has a type
//! the weft manifest accepts (a scalar name is stringified), so what they write
//! validates.

use std::fs;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use super::{Artifact, ArtifactKind};
use crate::core::diagnostics::{Error, Result};
use crate::js;
use crate::path;

/// The MCP registry schema a reconstructed `server.json` declares.
pub const MCP_SCHEMA: &str =
    "https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json";

#[derive(Debug, Clone, Default)]
pub struct ImportOptions {
    /// Reverse-DNS namespace to assign (native plugins have no weft namespace).
    pub namespace: Option<String>,
    /// Import `dir` as a plugin even when it also holds a marketplace catalog, as a
    /// marketplace's plugin at its own root does.
    pub plugin_only: bool,
    /// The native marketplace entry that lists this plugin, when importing one of a
    /// marketplace's plugins: an entry can declare or add to the plugin's components.
    pub entry: Option<Value>,
    /// Whether that entry's source is the marketplace's own root.
    pub entry_at_root: bool,
}

impl ImportOptions {
    /// The namespace to assign, `com.imported` unless one was given.
    pub fn namespace(&self) -> &str {
        self.namespace.as_deref().unwrap_or("com.imported")
    }
}

/// An existing native plugin or marketplace, reverse-compiled. The documents are JSON
/// values in the key order they are written, since `weft.yaml` is emitted from them.
#[derive(Debug, Clone, PartialEq)]
pub enum ImportResult {
    /// A `weft.yaml` document and the component files to write under the output root.
    Plugin {
        plugin: Value,
        files: Vec<Artifact>,
        /// What the import couldn't carry over, for the user to check.
        warnings: Vec<String>,
    },
    Marketplace(ImportedMarketplace),
}

/// A native marketplace catalog. Its plugins aren't imported yet: the caller imports
/// each local one and decides what the `marketplace.yaml` entry points at.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedMarketplace {
    /// `marketplace.yaml` without its `plugins`: `name, owner, description?`.
    pub header: Map<String, Value>,
    pub plugins: Vec<CatalogEntry>,
    /// Entries left out because their source couldn't be determined.
    pub warnings: Vec<String>,
}

/// One plugin listed in a native marketplace.
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogEntry {
    /// The entry's `name` (or `#<position>` without one), for messages.
    pub name: String,
    /// The native entry as written.
    pub native: Value,
    pub source: PluginSource,
    /// The entry's other `marketplace.yaml` fields (`version`, `category`, `tags`).
    pub fields: Map<String, Value>,
}

/// Where a marketplace entry's plugin lives.
#[derive(Debug, Clone, PartialEq)]
pub enum PluginSource {
    /// A directory relative to the native marketplace's root.
    Local(String),
    /// A weft source string (`github:...`, a git URL, `npm:...`) that can't be imported
    /// from disk, kept as a reference.
    Remote(String),
    /// A source only this harness can use (a Claude `command` source, say): the entry
    /// is kept as this harness's own catalog entry.
    Native(&'static str),
}

/// An adapter's importer: `None` when `dir` holds nothing it recognizes.
pub type Importer = fn(dir: &str, opts: &ImportOptions) -> Result<Option<ImportResult>>;

fn io(e: std::io::Error) -> Error {
    Error::msg(e.to_string())
}

/// `JSON.parse(readFileSync(path, "utf8"))`, or `None` when it can't be read or
/// parsed, or is `null`.
pub fn read_json(path: &str) -> Option<Value> {
    let bytes = fs::read(path).ok()?;
    let value: Value = crate::json::parse(&String::from_utf8_lossy(&bytes)).ok()?;
    (!value.is_null()).then(|| js::with_js_key_order(value))
}

/// `readFileSync(path)`.
pub fn read_file(path: &str) -> Result<Vec<u8>> {
    fs::read(path).map_err(io)
}

/// `existsSync(path) && statSync(path).isDirectory()`.
pub fn is_dir(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_dir())
}

/// `statSync(path).isDirectory()`, which throws for a dangling entry.
fn stat_is_dir(path: &str) -> Result<bool> {
    Ok(fs::metadata(path).map_err(io)?.is_dir())
}

fn read_dir_names(dir: &str) -> Result<Vec<String>> {
    fs::read_dir(dir)
        .map_err(io)?
        .map(|e| {
            e.map(|e| e.file_name().to_string_lossy().into_owned())
                .map_err(io)
        })
        .collect()
}

/// Subdirectories of `dir` that contain `marker`, sorted.
pub fn subdirs_with(dir: &str, marker: &str) -> Result<Vec<String>> {
    if !is_dir(dir) {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for name in read_dir_names(dir)? {
        let sub = path::join2(dir, &name);
        if stat_is_dir(&sub)? && fs::metadata(path::join2(&sub, marker)).is_ok() {
            out.push(name);
        }
    }
    js::sort_strings(&mut out);
    Ok(out)
}

/// Every subdirectory of `dir`, sorted.
pub fn subdirs(dir: &str) -> Result<Vec<String>> {
    if !is_dir(dir) {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for name in read_dir_names(dir)? {
        if stat_is_dir(&path::join2(dir, &name))? {
            out.push(name);
        }
    }
    js::sort_strings(&mut out);
    Ok(out)
}

/// Files directly in `dir` whose names end in `ext`, sorted.
pub fn files_with_ext(dir: &str, ext: &str) -> Result<Vec<String>> {
    if !is_dir(dir) {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for name in read_dir_names(dir)? {
        if name.ends_with(ext) && fs::metadata(path::join2(dir, &name)).map_err(io)?.is_file() {
            out.push(name);
        }
    }
    js::sort_strings(&mut out);
    Ok(out)
}

/// Every file under `src_dir` (following symlinks), as artifacts under `dest_prefix/`.
pub fn copy_tree(src_dir: &str, dest_prefix: &str, kind: ArtifactKind) -> Result<Vec<Artifact>> {
    fn walk(
        dir: &str,
        src_dir: &str,
        dest_prefix: &str,
        kind: ArtifactKind,
        out: &mut Vec<Artifact>,
    ) -> Result<()> {
        let mut names = read_dir_names(dir)?;
        js::sort_strings(&mut names);
        // Version-control metadata is never part of a component.
        for name in names.into_iter().filter(|n| n != ".git") {
            let abs = path::join2(dir, &name);
            if stat_is_dir(&abs)? {
                walk(&abs, src_dir, dest_prefix, kind, out)?;
            } else {
                let rel = path::relative(src_dir, &abs);
                out.push(Artifact {
                    executable: crate::core::fsx::is_executable(&abs),
                    ..Artifact::new(format!("{dest_prefix}/{rel}"), read_file(&abs)?, kind)
                });
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(src_dir, src_dir, dest_prefix, kind, &mut out)?;
    Ok(out)
}

/// A plugin's components and files, gathered in the order they are found.
#[derive(Debug, Default)]
pub struct Components {
    components: Vec<Value>,
    files: Vec<Artifact>,
    warnings: Vec<String>,
    /// A harness's own manifest fields to pass through, by target.
    native: Map<String, Value>,
}

impl Components {
    /// Note something the import couldn't carry over.
    pub fn warn(&mut self, message: impl Into<String>) {
        self.warnings.push(message.into());
    }

    /// Each `skills/<name>` directory holding a `SKILL.md`, with every file in it.
    pub fn add_skills(&mut self, dir: &str) -> Result<()> {
        self.add_skills_at(dir, "skills")
    }

    /// The skills at `rel` under `dir`: `rel` itself when it holds a `SKILL.md`,
    /// otherwise each subdirectory of it that does. A skill already added is skipped.
    pub fn add_skills_at(&mut self, dir: &str, rel: &str) -> Result<()> {
        let abs = path::join2(dir, rel);
        let rels: Vec<String> = if fs::metadata(path::join2(&abs, "SKILL.md")).is_ok() {
            vec![rel.to_string()]
        } else {
            subdirs_with(&abs, "SKILL.md")?
                .into_iter()
                .map(|sk| path::join2(rel, &sk))
                .collect()
        };
        for src in rels {
            let name = match path::basename(&src).as_str() {
                "." | "" => dir_name(dir),
                base => base.to_string(),
            };
            // A plugin whose root is itself a skill (`skills: ["./"]`) gets it under
            // skills/, beside the plugin's own files rather than holding them.
            let rel = if src == "." {
                format!("skills/{name}")
            } else {
                src.clone()
            };
            if self.has("skill", &rel) {
                continue;
            }
            self.components.push(json!({ "skill": rel }));
            let mut files = copy_tree(&path::join2(dir, &src), &rel, ArtifactKind::Skill)?;
            if src == "." {
                files.retain(|f| {
                    let within = &f.rel_path[rel.len() + 1..];
                    ![
                        ".claude-plugin/",
                        ".codex-plugin/",
                        ".cursor-plugin/",
                        "skills/",
                    ]
                    .iter()
                    .any(|d| within.starts_with(d))
                });
            }
            let skill_md = path::join2(&rel, "SKILL.md");
            for f in files.iter_mut().filter(|f| f.rel_path == skill_md) {
                if let Some(named) = with_skill_name(&f.contents, &name) {
                    f.contents = named;
                    self.warnings.push(format!(
                        "{skill_md} has no name; named it \"{name}\" after its directory, as Claude Code does"
                    ));
                }
            }
            self.files.extend(files);
        }
        Ok(())
    }

    /// Pass a manifest field through for `target` (weft.yaml's `native`).
    pub fn add_native(&mut self, target: &str, key: &str, value: Value) {
        let fields = self.native.entry(target).or_insert_with(|| json!({}));
        if let Some(fields) = fields.as_object_mut() {
            fields.insert(key.into(), value);
        }
    }

    /// Whether nothing has been gathered.
    pub fn is_empty(&self) -> bool {
        self.components.is_empty()
    }

    /// Whether a `key` component already points at `rel`.
    pub fn has(&self, key: &str, rel: &str) -> bool {
        self.components
            .iter()
            .any(|c| c.get(key).and_then(Value::as_str) == Some(rel))
    }

    /// Whether a file has been gathered at `rel`, or under it when it is a directory.
    pub fn has_file_at(&self, rel: &str) -> bool {
        let prefix = format!("{rel}/");
        self.files
            .iter()
            .any(|f| f.rel_path == rel || f.rel_path.starts_with(&prefix))
    }

    /// A directory's every file as one `key` component at `rel`.
    pub fn add_source_dir(
        &mut self,
        key: &str,
        dir: &str,
        rel: &str,
        kind: ArtifactKind,
    ) -> Result<()> {
        self.components.push(json!({ key: rel }));
        let files = copy_tree(&path::join2(dir, rel), rel, kind)?;
        self.files.extend(files);
        Ok(())
    }

    /// Each `<sub>/<file><ext>` as a single-file component under `key` (`agent`,
    /// `command`).
    pub fn add_files(
        &mut self,
        dir: &str,
        sub: &str,
        ext: &str,
        key: &str,
        kind: ArtifactKind,
    ) -> Result<()> {
        let sub_dir = path::join2(dir, sub);
        for f in files_with_ext(&sub_dir, ext)? {
            let rel = path::join2(sub, &f);
            if !self.has(key, &rel) {
                self.add_source_file(key, rel, &path::join2(&sub_dir, &f), kind)?;
            }
        }
        Ok(())
    }

    /// One single-file component under `key`, copied from `src` with its executable bit.
    pub fn add_source_file(
        &mut self,
        key: &str,
        rel: String,
        src: &str,
        kind: ArtifactKind,
    ) -> Result<()> {
        self.components.push(json!({ key: rel }));
        self.files.push(Artifact {
            executable: crate::core::fsx::is_executable(src),
            ..Artifact::new(rel, read_file(src)?, kind)
        });
        Ok(())
    }

    /// One single-file component under `key`, written at `rel`.
    pub fn add_file(&mut self, key: &str, rel: String, contents: Vec<u8>, kind: ArtifactKind) {
        self.components.push(json!({ key: rel }));
        self.files.push(Artifact::new(rel, contents, kind));
    }

    /// An `mcp/<leaf>` component and its files.
    pub fn add_mcp(&mut self, leaf: &str, files: Vec<Artifact>) {
        self.components
            .push(json!({ "mcp": format!("mcp/{leaf}") }));
        self.files.extend(files);
    }

    /// An `mcp/<leaf>` component made of one reconstructed `server.json`.
    pub fn add_mcp_server(&mut self, leaf: &str, server: &Value) {
        let file = Artifact::new(
            format!("mcp/{leaf}/server.json"),
            super::json_file(server),
            ArtifactKind::Mcp,
        );
        self.add_mcp(leaf, vec![file]);
    }

    /// The imported plugin: `name, version, owner, description?, components`.
    pub fn into_plugin(
        self,
        name: &str,
        version: String,
        owner: Value,
        description: Option<String>,
    ) -> ImportResult {
        let mut plugin = Map::new();
        plugin.insert("name".into(), name.into());
        plugin.insert("version".into(), version.into());
        plugin.insert("owner".into(), owner);
        if let Some(d) = description {
            plugin.insert("description".into(), d.into());
        }
        plugin.insert("components".into(), self.components.into());
        if !self.native.is_empty() {
            plugin.insert("native".into(), Value::Object(self.native));
        }
        ImportResult::Plugin {
            plugin: Value::Object(plugin),
            files: self.files,
            warnings: self.warnings,
        }
    }
}

/// A SKILL.md whose frontmatter has no `name`, with `name` added as its first field;
/// `None` when it has one (or has no frontmatter to add it to). The Agent Skills format
/// other harnesses read requires the name; Claude Code falls back to the directory's.
fn with_skill_name(contents: &[u8], name: &str) -> Option<Vec<u8>> {
    let text = String::from_utf8_lossy(contents);
    let rest = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))?;
    let fm = crate::kit::frontmatter::parse(&text).ok()?;
    if fm.get("name").is_some() {
        return None;
    }
    Some(
        format!(
            "---\nname: {}\n{rest}",
            crate::yaml::stringify(&Value::String(name.into())).trim_end()
        )
        .into_bytes(),
    )
}

// --- hooks ---------------------------------------------------------------------------

/// A hooks file a native plugin declares (or the inline hooks its manifest holds).
pub struct HookSource {
    /// Its plugin-relative path, or `plugin.json` for an inline value.
    pub origin: String,
    pub value: Value,
    /// Whether the event map sits under a top-level `hooks` key (a file) rather than
    /// being the value itself (inline, in Claude Code's manifest).
    pub wrapped: bool,
}

/// A plugin's hooks files: the first of `defaults` that exists, then each entry of the
/// manifest's `hooks` field (a path, an inline value, or an array of either).
pub fn hook_sources(
    dir: &str,
    defaults: &[&str],
    declared: Option<&Value>,
    parts: &mut Components,
) -> Vec<HookSource> {
    let mut sources = Vec::new();
    if let Some((rel, file)) = defaults
        .iter()
        .find_map(|rel| Some((rel.to_string(), read_json(&path::join2(dir, rel))?)))
    {
        sources.push(HookSource {
            origin: rel,
            value: file,
            wrapped: true,
        });
    }
    let declared = match declared {
        Some(Value::Array(items)) => items.clone(),
        Some(Value::Null) | None => Vec::new(),
        Some(one) => vec![one.clone()],
    };
    for item in declared {
        match item {
            Value::String(rel) => {
                let rel = path::normalize(rel.strip_prefix("./").unwrap_or(&rel));
                if sources.iter().any(|s| s.origin == rel) {
                    continue;
                }
                match read_json(&path::join2(dir, &rel)) {
                    Some(file) => sources.push(HookSource {
                        origin: rel,
                        value: file,
                        wrapped: true,
                    }),
                    None => parts.warn(format!(
                        "hooks file {rel} could not be read; its hooks were not imported"
                    )),
                }
            }
            inline @ Value::Object(_) => {
                let wrapped = inline.get("hooks").is_some_and(Value::is_object);
                sources.push(HookSource {
                    origin: "plugin.json".into(),
                    value: inline,
                    wrapped,
                });
            }
            other => parts.warn(format!(
                "plugin.json hooks entry {} isn't a path or a hooks object; skipped",
                crate::json::to_js_string(&other)
            )),
        }
    }
    sources
}

/// The imported hooks as one canonical `hooks/hooks.json` component (Claude Code's
/// format), and the files they run: the rest of `hooks/` (less `sources` and other
/// harnesses' hooks files, which weft writes from this one), and any other plugin file
/// a command reaches through `${CLAUDE_PLUGIN_ROOT}` or a module lists, with the
/// directory it is in, for the helpers it may source. `harness` names the source for
/// messages.
pub fn add_canonical_hooks(
    dir: &str,
    events: &Map<String, Value>,
    modules: &[String],
    sources: &[HookSource],
    harness: &str,
    parts: &mut Components,
) -> Result<()> {
    if !events.is_empty() || !modules.is_empty() {
        let mut file = Map::new();
        if !events.is_empty() {
            file.insert("hooks".into(), Value::Object(events.clone()));
        }
        if !modules.is_empty() {
            let from_hooks: Vec<Value> = modules
                .iter()
                .map(|m| format!("./{}", path::relative("hooks", m)).into())
                .collect();
            file.insert("modules".into(), Value::Array(from_hooks));
        }
        let file = super::json_file(&Value::Object(file));
        parts.add_file("hook", "hooks/hooks.json".into(), file, ArtifactKind::Hook);
    }
    let hooks_dir = path::join2(dir, "hooks");
    for sub in subdirs(&hooks_dir)? {
        parts.add_source_dir("hook", dir, &format!("hooks/{sub}"), ArtifactKind::Hook)?;
    }
    for f in files_with_ext(&hooks_dir, "")? {
        let rel = format!("hooks/{f}");
        if f == "hooks.json" || sources.iter().any(|s| s.origin == rel) {
            continue;
        }
        let abs = path::join2(&hooks_dir, &f);
        if f.ends_with(".json") {
            if read_json(&abs).is_some_and(|v| v.get("hooks").is_some()) {
                parts.warn(format!(
                    "{rel} is a hooks file {harness} doesn't load (another harness's, say); skipped, since weft writes each harness's hooks from hooks/hooks.json"
                ));
                continue;
            }
            // Data the hooks read (a config, a tsconfig.json): a plain plugin file,
            // since a JSON hook component is a hooks file.
            parts.add_source_file("file", rel, &abs, ArtifactKind::Hook)?;
            continue;
        }
        parts.add_source_file("hook", rel, &abs, ArtifactKind::Hook)?;
    }
    for rel in plugin_paths(events)
        .into_iter()
        .chain(modules.iter().cloned())
    {
        ship_hook_path(dir, &rel, parts)?;
    }
    Ok(())
}

/// A command whose plugin files are reached through `root_vars` (a harness's plugin
/// root variables) or a leading `./` (a command run from the plugin's directory),
/// rewritten to reach them through `${CLAUDE_PLUGIN_ROOT}`.
pub fn from_plugin_root(command: &str, root_vars: &[&str], leading_dot: bool) -> String {
    let mut out = command.to_string();
    for var in root_vars {
        out = out
            .replace(&format!("${{{var}}}"), "${CLAUDE_PLUGIN_ROOT}")
            .replace(&format!("${var}/"), "${CLAUDE_PLUGIN_ROOT}/");
    }
    match out.strip_prefix("./").filter(|_| leading_dot) {
        Some(rest) => match rest.split_once(' ') {
            Some((first, tail)) => format!("\"${{CLAUDE_PLUGIN_ROOT}}/{first}\" {tail}"),
            None => format!("\"${{CLAUDE_PLUGIN_ROOT}}/{rest}\""),
        },
        None => out,
    }
}

/// A path the manifest lists, when it stays inside the plugin.
pub fn inside_plugin(rel: &str, parts: &mut Components) -> bool {
    let escapes = rel == ".." || rel.starts_with("../") || path::is_absolute(rel);
    if escapes {
        parts.warn(format!("{rel} is outside the plugin directory; skipped"));
    }
    !escapes
}

/// Ship a plugin file a hook command reaches, unless an imported component already
/// carries it: the directory it is in (scripts often source their neighbours), or the
/// file alone at the plugin root.
pub fn ship_hook_path(dir: &str, rel: &str, parts: &mut Components) -> Result<()> {
    if !inside_plugin(rel, parts) || parts.has_file_at(rel) {
        return Ok(());
    }
    let abs = path::join2(dir, rel);
    if !crate::core::fsx::exists(&abs) {
        parts.warn(format!(
            "a hook runs ${{CLAUDE_PLUGIN_ROOT}}/{rel}, which isn't in the plugin"
        ));
        return Ok(());
    }
    let parent = path::dirname(rel);
    // A harness's manifest directory holds the native manifests weft writes itself, so
    // only the file the hook runs comes from there.
    let in_manifest_dir = MANIFEST_DIRS
        .iter()
        .any(|d| parent == *d || parent.starts_with(&format!("{d}/")));
    // A JSON file is data the hook reads; as a `hook` it would be a hooks file.
    let key = if rel.ends_with(".json") {
        "file"
    } else {
        "hook"
    };
    if is_dir(&abs) {
        parts.add_source_dir("hook", dir, rel, ArtifactKind::Hook)
    } else if parent == "." || parent.is_empty() || in_manifest_dir || parts.has_file_at(&parent) {
        parts.add_source_file(key, rel.to_string(), &abs, ArtifactKind::Hook)
    } else {
        parts.add_source_dir("hook", dir, &parent, ArtifactKind::Hook)
    }
}

/// Where each harness keeps its plugin manifest.
const MANIFEST_DIRS: [&str; 5] = [
    ".claude-plugin",
    ".codex-plugin",
    ".cursor-plugin",
    ".github",
    ".plugin",
];

/// A hook group with only its `command` handlers, which is what weft's hooks format
/// carries; other handler types are reported.
pub fn command_group(group: &Value, event: &str, parts: &mut Components) -> Option<Value> {
    let handlers = group.get("hooks")?.as_array()?;
    let mut kept = Vec::new();
    for h in handlers {
        if h.get("type").and_then(Value::as_str) == Some("command")
            && h.get("command")
                .and_then(Value::as_str)
                .is_some_and(|c| !c.is_empty())
        {
            kept.push(h.clone());
        } else {
            let kind = h.get("type").map_or("untyped".into(), crate::js::to_string);
            parts.warn(format!(
                "a {kind} hook on {event} isn't a command hook; skipped"
            ));
        }
    }
    if kept.is_empty() {
        return None;
    }
    let mut out = Map::new();
    if let Some(matcher) = group.get("matcher").filter(|m| m.is_string()) {
        out.insert("matcher".into(), matcher.clone());
    }
    out.insert("hooks".into(), Value::Array(kept));
    Some(Value::Object(out))
}

/// The plugin files hook commands reach through `${CLAUDE_PLUGIN_ROOT}`, in order.
pub fn plugin_paths(events: &Map<String, Value>) -> Vec<String> {
    static PLUGIN_PATH: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\$\{?CLAUDE_PLUGIN_ROOT\}?"?/([^\s"';|&)]+)"#).unwrap());
    let mut seen: Vec<String> = Vec::new();
    for groups in events.values() {
        for handler in groups
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|g| g.get("hooks")?.as_array())
            .flatten()
        {
            let mut texts: Vec<&str> = ["command", "powershell"]
                .iter()
                .filter_map(|k| handler.get(*k).and_then(Value::as_str))
                .collect();
            texts.extend(
                handler
                    .get("args")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            );
            for text in texts {
                for caps in PLUGIN_PATH.captures_iter(text) {
                    let rel = path::normalize(&caps[1]);
                    if !seen.contains(&rel) {
                        seen.push(rel);
                    }
                }
            }
        }
    }
    seen
}

/// A scalar as text: a non-empty string as-is, a number or boolean stringified. Other
/// values have no sensible text.
pub fn scalar_string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        v @ (Value::Number(_) | Value::Bool(_)) => Some(js::to_string(v)),
        _ => None,
    }
}

/// A directory's own name, for a plugin or marketplace that doesn't declare one.
pub fn dir_name(dir: &str) -> String {
    match path::basename(&path::resolve1(dir)) {
        name if name.is_empty() => "imported-plugin".into(),
        name => name,
    }
}

/// `{ name, namespace, email? }`: the author's name, else `fallback`.
pub fn owner(author: Option<&Value>, fallback: &str, namespace: &str) -> Value {
    let mut owner = Map::new();
    let name = scalar_string(js::prop(author, "name")).unwrap_or_else(|| fallback.into());
    owner.insert("name".into(), name.into());
    owner.insert("namespace".into(), namespace.into());
    if let Some(Value::String(email)) = js::prop(author, "email")
        && !email.is_empty()
    {
        owner.insert("email".into(), email.clone().into());
    }
    Value::Object(owner)
}

/// The manifest's `description`, when it is a scalar.
pub fn description(manifest: Option<&Value>) -> Option<String> {
    scalar_string(js::prop(manifest, "description"))
}

/// The imported marketplace: `name, owner, description?` and the entries of the
/// native catalog's `plugins`, each located by `source_of` (`None` when the entry's
/// source can't be determined, which skips it with a warning).
pub fn marketplace(
    name: String,
    owner: Value,
    description: Option<String>,
    manifest: &Value,
    source_of: impl Fn(Option<&Value>) -> Option<PluginSource>,
) -> Result<ImportResult> {
    let mut header = Map::new();
    header.insert("name".into(), name.into());
    header.insert("owner".into(), owner);
    if let Some(d) = description {
        header.insert("description".into(), d.into());
    }
    let items = match js::prop(Some(manifest), "plugins") {
        None | Some(Value::Null) => &[][..],
        Some(Value::Array(items)) => items.as_slice(),
        Some(_) => {
            return Err(Error::msg("the marketplace's \"plugins\" must be an array"));
        }
    };
    let mut plugins = Vec::new();
    let mut warnings = Vec::new();
    for (i, p) in items.iter().enumerate() {
        let name =
            scalar_string(js::prop(Some(p), "name")).unwrap_or_else(|| format!("#{}", i + 1));
        let source = js::prop(Some(p), "source");
        match source_of(source) {
            Some(source) => plugins.push(catalog_entry(p, name, source)),
            None => warnings.push(match source {
                None | Some(Value::Null) => format!("skipped plugin \"{name}\": it has no source"),
                Some(other) => format!(
                    "skipped plugin \"{name}\": unrecognized source {}",
                    crate::json::to_js_string(other)
                ),
            }),
        }
    }
    Ok(ImportResult::Marketplace(ImportedMarketplace {
        header,
        plugins,
        warnings,
    }))
}

/// A marketplace entry's `version` and `category` (when scalars) and `tags` (the
/// scalar ones).
fn catalog_entry(p: &Value, name: String, source: PluginSource) -> CatalogEntry {
    let mut fields = Map::new();
    for key in ["version", "category"] {
        if let Some(v) = scalar_string(js::prop(Some(p), key)) {
            fields.insert(key.into(), v.into());
        }
    }
    if let Some(Value::Array(tags)) = js::prop(Some(p), "tags") {
        let tags: Vec<String> = tags.iter().filter_map(|t| scalar_string(Some(t))).collect();
        fields.insert("tags".into(), tags.into());
    }
    CatalogEntry {
        name,
        native: p.clone(),
        source,
        fields,
    }
}

/// A Claude-style marketplace `source`: a string is a path from the marketplace root,
/// an object (discriminated by `source`) a remote.
pub fn plugin_source(source: Option<&Value>) -> Option<PluginSource> {
    match source? {
        Value::String(s) if !s.is_empty() => Some(PluginSource::Local(s.clone())),
        other @ Value::Object(_) => remote_source(other).map(PluginSource::Remote),
        _ => None,
    }
}

/// A weft source string from a Claude-style remote `source` object, `None` when a
/// field it needs is missing. A repository's `path` becomes weft's `//subdir` and its
/// `ref` a `#ref`.
fn remote_source(source: &Value) -> Option<String> {
    let text = |key| match js::prop(Some(source), key) {
        Some(Value::String(s)) if !s.is_empty() => Some(s.as_str()),
        _ => None,
    };
    let subdir = text("path")
        .map(|p| format!("//{}", p.strip_prefix("./").unwrap_or(p)))
        .unwrap_or_default();
    // A commit `sha` pins the source and wins over `ref` (marketplace-reference).
    let reference = text("sha")
        .or_else(|| text("ref"))
        .map(|r| format!("#{r}"))
        .unwrap_or_default();
    match text("source")? {
        "github" => Some(format!("github:{}{subdir}{reference}", text("repo")?)),
        "url" | "git-subdir" => Some(format!("{}{subdir}{reference}", text("url")?)),
        "npm" => {
            let version = text("version").map(|v| format!("@{v}")).unwrap_or_default();
            Some(format!("npm:{}{version}", text("package")?))
        }
        _ => None,
    }
}

/// `server.json`'s leading fields: `$schema, name, description, version`.
pub fn server_base(namespace: &str, name: &str) -> Map<String, Value> {
    let mut base = Map::new();
    base.insert("$schema".into(), MCP_SCHEMA.into());
    base.insert("name".into(), format!("{namespace}/{name}").into());
    base.insert(
        "description".into(),
        format!("Imported {name} MCP server.").into(),
    );
    base.insert("version".into(), "0.0.0".into());
    base
}

/// A `server.json` reconstructed (lossily) from a native `mcpServers` run config: a
/// remote when it has a `url` (`type` sse or else streamable-http, with its
/// `headers`), else a local command.
pub fn run_config_server(namespace: &str, name: &str, cfg: &Value) -> Value {
    let base = server_base(namespace, name);
    let Some(url @ Value::String(u)) = js::prop(Some(cfg), "url") else {
        return local_server(base, cfg);
    };
    if u.is_empty() {
        return local_server(base, cfg);
    }
    let mut remote = Map::new();
    remote.insert("type".into(), remote_type(cfg).into());
    remote.insert("url".into(), url.clone());
    let headers = header_list(js::prop(Some(cfg), "headers"));
    if !headers.is_empty() {
        remote.insert("headers".into(), headers.into());
    }
    let mut server = base;
    server.insert("remotes".into(), json!([remote]));
    Value::Object(server)
}

/// A remote's `headers` object as `[{ name, value }]`; empty unless it is an object.
pub fn header_list(headers: Option<&Value>) -> Vec<Value> {
    let Some(Value::Object(headers)) = headers else {
        return Vec::new();
    };
    headers
        .iter()
        .map(|(name, value)| json!({ "name": name, "value": value }))
        .collect()
}

/// A `server.json` remote's transport from a native config's `type`: `sse` stays, and
/// everything else (`http`, `streamable-http`, none) is the standard's
/// `streamable-http`.
pub fn remote_type(cfg: &Value) -> &'static str {
    match js::prop(Some(cfg), "type") {
        Some(Value::String(t)) if t == "sse" => "sse",
        _ => "streamable-http",
    }
}

/// A plugin's MCP run configs by server name: the manifest's `mcpServers`, which is
/// the map itself or a path (or paths) to config files holding one, else
/// `default_file`'s. Configs that aren't objects are skipped.
pub fn mcp_servers(
    dir: &str,
    manifest: Option<&Value>,
    default_file: &str,
) -> Vec<(String, Value)> {
    let from_file = |rel: &str| {
        let config = read_json(&path::join2(dir, rel));
        match js::prop(config.as_ref(), "mcpServers") {
            Some(Value::Object(servers)) => servers.clone(),
            _ => Map::new(),
        }
    };
    let servers = match js::prop(manifest, "mcpServers") {
        Some(Value::Object(servers)) => servers.clone(),
        Some(Value::String(rel)) => from_file(rel),
        Some(Value::Array(rels)) => rels
            .iter()
            .filter_map(Value::as_str)
            .flat_map(from_file)
            .collect(),
        _ => from_file(default_file),
    };
    servers
        .into_iter()
        .filter(|(_, cfg)| cfg.is_object())
        .collect()
}

/// An `npx` run config's package: the first argument that isn't a flag, split into
/// `identifier@version`. `None` when that argument is empty or there is none, or an
/// argument before it isn't a string.
pub fn npx_package(base: &Map<String, Value>, args: &[Value]) -> Option<Value> {
    let mut ident = None;
    for a in args {
        let a = a.as_str()?;
        if a != "-y" && !a.starts_with('-') {
            ident = Some(a);
            break;
        }
    }
    let ident = ident.filter(|i| !i.is_empty())?;
    let (id, version) = match ident.rfind('@') {
        Some(at) if at > 0 => (&ident[..at], &ident[at + 1..]),
        _ => (ident, ""),
    };
    let mut package = Map::new();
    package.insert("registryType".into(), "npm".into());
    package.insert("identifier".into(), id.into());
    if !version.is_empty() {
        package.insert("version".into(), version.into());
    }
    package.insert("transport".into(), json!({ "type": "stdio" }));
    let mut server = base.clone();
    server.insert("packages".into(), json!([package]));
    Some(Value::Object(server))
}

/// A `server.json` from a `{ command, args, env }` run config: an npm package when it
/// runs through `npx`, else the command itself (each field copied when it has the type
/// `server.json` expects).
fn local_server(base: Map<String, Value>, cfg: &Value) -> Value {
    let field = |key| js::prop(Some(cfg), key);
    if field("command").and_then(Value::as_str) == Some("npx")
        && let Some(Value::Array(args)) = field("args")
        && let Some(server) = npx_package(&base, args)
    {
        return server;
    }
    let mut server = base;
    if let Some(command @ Value::String(c)) = field("command")
        && !c.is_empty()
    {
        server.insert("command".into(), command.clone());
    }
    if let Some(args @ Value::Array(_)) = field("args") {
        server.insert("args".into(), args.clone());
    }
    if let Some(env @ Value::Object(_)) = field("env") {
        server.insert("env".into(), env.clone());
    }
    Value::Object(server)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_harness_plugin_root_variable_becomes_claudes() {
        assert_eq!(
            from_plugin_root(
                "python3 ${PLUGIN_ROOT}/hooks/a.py $PLUGIN_ROOT/x",
                &["PLUGIN_ROOT"],
                false
            ),
            "python3 ${CLAUDE_PLUGIN_ROOT}/hooks/a.py ${CLAUDE_PLUGIN_ROOT}/x"
        );
    }

    #[test]
    fn a_command_run_from_the_plugin_directory_reaches_it_through_the_root() {
        assert_eq!(
            from_plugin_root("./hooks/run-hook.cmd start", &[], true),
            "\"${CLAUDE_PLUGIN_ROOT}/hooks/run-hook.cmd\" start"
        );
    }

    #[test]
    fn plugin_paths_reads_quoted_and_bare_plugin_root_paths() {
        let events = json!({ "SessionStart": [{ "hooks": [
            { "type": "command", "command": "sh \"${CLAUDE_PLUGIN_ROOT}/scripts/a.sh\" x" },
            { "type": "command", "command": "$CLAUDE_PLUGIN_ROOT/bin/b|tee", "powershell": "& ${CLAUDE_PLUGIN_ROOT}/hooks/c.ps1" }
        ] }] });
        assert_eq!(
            plugin_paths(events.as_object().unwrap()),
            vec!["scripts/a.sh", "bin/b", "hooks/c.ps1"]
        );
    }

    fn base() -> Map<String, Value> {
        server_base("com.example", "weather")
    }

    #[test]
    fn npx_package_splits_a_scoped_identifier_at_its_last_at() {
        let server = npx_package(&base(), &[json!("-y"), json!("@acme/weather@1.2.0")]).unwrap();
        assert_eq!(
            server["packages"],
            json!([{ "registryType": "npm", "identifier": "@acme/weather", "version": "1.2.0", "transport": { "type": "stdio" } }])
        );
    }

    #[test]
    fn npx_package_without_a_version_omits_it() {
        let server = npx_package(&base(), &[json!("@acme/weather")]).unwrap();
        assert_eq!(
            server["packages"],
            json!([{ "registryType": "npm", "identifier": "@acme/weather", "transport": { "type": "stdio" } }])
        );
    }

    #[test]
    fn npx_package_stops_at_an_empty_argument() {
        assert_eq!(npx_package(&base(), &[json!(""), json!("pkg")]), None);
    }

    #[test]
    fn npx_package_is_none_after_a_non_string_argument() {
        assert_eq!(npx_package(&base(), &[json!(1), json!("pkg")]), None);
    }

    #[test]
    fn local_server_drops_fields_of_the_wrong_type() {
        let server = local_server(
            base(),
            &json!({ "command": ["node"], "args": "s.js", "env": "K=v" }),
        );
        assert_eq!(
            crate::json::to_js_string(&server),
            "{\"$schema\":\"https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json\",\"name\":\"com.example/weather\",\"description\":\"Imported weather MCP server.\",\"version\":\"0.0.0\"}"
        );
    }

    #[test]
    fn header_list_of_a_string_is_empty() {
        assert_eq!(header_list(Some(&json!("K: v"))), Vec::<Value>::new());
    }

    #[test]
    fn remote_type_maps_http_to_streamable_http() {
        assert_eq!(remote_type(&json!({ "type": "http" })), "streamable-http");
    }

    #[test]
    fn remote_type_keeps_sse() {
        assert_eq!(remote_type(&json!({ "type": "sse" })), "sse");
    }

    fn temp_dir() -> String {
        crate::core::fsx::mkdtemp(&path::join2(
            &crate::core::fsx::tmpdir(),
            "weft-kit-import-",
        ))
        .unwrap()
    }

    #[test]
    fn mcp_servers_reads_a_manifest_path_to_a_config_file() {
        let dir = temp_dir();
        crate::core::fsx::write(
            &path::join2(&dir, "servers.json"),
            br#"{"mcpServers":{"w":{"command":"node"},"bad":null}}"#,
        )
        .unwrap();
        let manifest = json!({ "mcpServers": "./servers.json" });

        let servers = mcp_servers(&dir, Some(&manifest), ".mcp.json");
        fs::remove_dir_all(&dir).unwrap();

        assert_eq!(
            servers,
            vec![("w".to_string(), json!({ "command": "node" }))]
        );
    }

    #[test]
    fn local_server_keeps_a_plain_command() {
        let server = local_server(
            base(),
            &json!({ "command": "node", "args": ["s.js"], "env": {} }),
        );
        assert_eq!(
            crate::json::to_js_string(&server),
            "{\"$schema\":\"https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json\",\"name\":\"com.example/weather\",\"description\":\"Imported weather MCP server.\",\"version\":\"0.0.0\",\"command\":\"node\",\"args\":[\"s.js\"],\"env\":{}}"
        );
    }

    #[test]
    fn a_github_source_keeps_its_ref() {
        let source = json!({ "source": "github", "repo": "acme/tools", "ref": "v1" });
        assert_eq!(
            plugin_source(Some(&source)),
            Some(PluginSource::Remote("github:acme/tools#v1".into()))
        );
    }

    #[test]
    fn a_sha_pins_a_source_over_its_ref() {
        let source = json!({ "source": "github", "repo": "acme/tools", "ref": "v1", "sha": "0123456789abcdef0123456789abcdef01234567" });
        assert_eq!(
            plugin_source(Some(&source)),
            Some(PluginSource::Remote(
                "github:acme/tools#0123456789abcdef0123456789abcdef01234567".into()
            ))
        );
    }

    #[test]
    fn a_github_source_keeps_its_path_as_a_subdir() {
        let source = json!({ "source": "github", "repo": "acme/tools", "path": "./plugins/x" });
        assert_eq!(
            plugin_source(Some(&source)),
            Some(PluginSource::Remote("github:acme/tools//plugins/x".into()))
        );
    }

    #[test]
    fn a_git_subdir_source_keeps_its_path_and_ref() {
        let source = json!({
            "source": "git-subdir",
            "url": "https://git.example/tools.git",
            "path": "plugins/x",
            "ref": "v1",
        });
        assert_eq!(
            plugin_source(Some(&source)),
            Some(PluginSource::Remote(
                "https://git.example/tools.git//plugins/x#v1".into()
            ))
        );
    }

    #[test]
    fn an_npm_source_keeps_its_version() {
        let source = json!({ "source": "npm", "package": "@acme/tools", "version": "1.2.0" });
        assert_eq!(
            plugin_source(Some(&source)),
            Some(PluginSource::Remote("npm:@acme/tools@1.2.0".into()))
        );
    }

    #[test]
    fn an_npm_source_without_a_package_is_undetermined() {
        let source = json!({ "source": "npm" });
        assert_eq!(plugin_source(Some(&source)), None);
    }

    #[test]
    fn an_unknown_source_kind_is_undetermined() {
        let source = json!({ "source": "svn" });
        assert_eq!(plugin_source(Some(&source)), None);
    }

    #[test]
    fn a_string_source_is_a_local_path() {
        assert_eq!(
            plugin_source(Some(&json!("./plugins/x"))),
            Some(PluginSource::Local("./plugins/x".into()))
        );
    }

    #[test]
    fn owner_stringifies_a_numeric_author_name() {
        let author = json!({ "name": 7 });
        assert_eq!(
            owner(Some(&author), "fallback", "com.x"),
            json!({ "name": "7", "namespace": "com.x" })
        );
    }

    #[test]
    fn owner_falls_back_when_the_author_name_is_an_object() {
        let author = json!({ "name": { "first": "A" }, "email": "a@b.c" });
        assert_eq!(
            owner(Some(&author), "fallback", "com.x"),
            json!({ "name": "fallback", "namespace": "com.x", "email": "a@b.c" })
        );
    }

    #[test]
    fn owner_drops_a_non_string_email() {
        let author = json!({ "name": "A", "email": 5 });
        assert_eq!(
            owner(Some(&author), "fallback", "com.x"),
            json!({ "name": "A", "namespace": "com.x" })
        );
    }

    fn header_only(manifest: &Value) -> Result<ImportResult> {
        marketplace("m".into(), json!({}), None, manifest, plugin_source)
    }

    #[test]
    fn marketplace_rejects_plugins_that_are_not_an_array() {
        let manifest = json!({ "plugins": "nope" });
        assert_eq!(
            header_only(&manifest).unwrap_err().to_string(),
            "the marketplace's \"plugins\" must be an array"
        );
    }

    #[test]
    fn marketplace_skips_an_entry_without_a_source_with_a_warning() {
        let manifest = json!({ "plugins": [{ "name": "a" }, { "name": "b", "source": "./b" }] });
        let ImportResult::Marketplace(m) = header_only(&manifest).unwrap() else {
            panic!("expected a marketplace");
        };
        assert_eq!(
            (m.plugins.len(), m.warnings),
            (
                1,
                vec!["skipped plugin \"a\": it has no source".to_string()]
            )
        );
    }

    #[test]
    fn marketplace_names_an_unnamed_entry_by_position_in_a_warning() {
        let manifest = json!({ "plugins": [null, { "source": { "source": "npm" } }] });
        let ImportResult::Marketplace(m) = header_only(&manifest).unwrap() else {
            panic!("expected a marketplace");
        };
        assert_eq!(
            m.warnings,
            vec![
                "skipped plugin \"#1\": it has no source".to_string(),
                "skipped plugin \"#2\": unrecognized source {\"source\":\"npm\"}".to_string(),
            ]
        );
    }

    #[test]
    fn marketplace_entries_keep_only_scalar_fields() {
        let manifest = json!({ "plugins": [{
            "name": "a",
            "source": "./a",
            "version": 2,
            "category": { "x": 1 },
            "tags": ["t", 3, null],
        }] });
        let ImportResult::Marketplace(m) = header_only(&manifest).unwrap() else {
            panic!("expected a marketplace");
        };
        assert_eq!(
            Value::Object(m.plugins[0].fields.clone()),
            json!({ "version": "2", "tags": ["t", "3"] })
        );
    }
}
