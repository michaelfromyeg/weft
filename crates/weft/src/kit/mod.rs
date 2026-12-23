//! The contract between weft's canonical model and one harness's native format, and
//! what adapters build with.

pub mod config;
pub mod frontmatter;
pub mod import;
pub mod mcp;
pub mod native;

use serde_json::{Map, Value, json};

use crate::core::diagnostics::{Error, Result};
use crate::core::loader::FetchedPlugin;
use crate::schema::{Component, Owner, Plugin};

/// What an artifact is, for the trust summary and lockfile grouping. Never decides
/// placement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactKind {
    Skill,
    Mcp,
    Agent,
    Command,
    Hook,
    Manifest,
    Catalog,
}

/// One file an adapter emits, relative to the native plugin or output root.
#[derive(Debug, Clone, PartialEq)]
pub struct Artifact {
    pub rel_path: String,
    pub contents: Vec<u8>,
    pub kind: ArtifactKind,
    /// A passthrough artifact, recorded disabled until the user opts in (spec §11).
    pub passthrough: bool,
    /// The file's executable bit, carried from its source.
    pub executable: bool,
}

impl Artifact {
    pub fn new(
        rel_path: impl Into<String>,
        contents: impl Into<Vec<u8>>,
        kind: ArtifactKind,
    ) -> Self {
        Artifact {
            rel_path: rel_path.into(),
            contents: contents.into(),
            kind,
            passthrough: false,
            executable: false,
        }
    }
}

/// `JSON.stringify(value, null, 2) + "\n"`, how every JSON manifest is written.
pub fn json_file(value: &serde_json::Value) -> Vec<u8> {
    crate::json::to_pretty_file(value).into_bytes()
}

/// `{ name, email? }`, the author/owner object most manifests use.
pub fn author(name: &str, email: Option<&str>) -> Value {
    match email.filter(|e| !e.is_empty()) {
        Some(email) => json!({ "name": name, "email": email }),
        None => json!({ "name": name }),
    }
}

/// The fields most plugin manifests start with: `name`, `version`, `author`, then
/// `description` when set.
pub fn manifest_header(plugin: &Plugin) -> Map<String, Value> {
    let mut manifest = Map::new();
    manifest.insert("name".into(), plugin.name.clone().into());
    manifest.insert("version".into(), plugin.version.clone().into());
    manifest.insert(
        "author".into(),
        author(&plugin.owner.name, plugin.owner.email.as_deref()),
    );
    insert_opt(&mut manifest, "description", plugin.description.as_deref());
    manifest
}

/// Insert a string when it is present and non-empty (JavaScript's `if (value)`).
pub fn insert_opt(map: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    if let Some(v) = value.filter(|v| !v.is_empty()) {
        map.insert(key.into(), v.into());
    }
}

/// Owned strings, for CLI argument lists and config key paths.
pub fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// A catalog's plugin entry in the common shape: `name`, `source`, then whichever of
/// `description`, `version`, `category` and `tags` are set.
pub fn catalog_plugin(entry: &CatalogEntry, source: String) -> Value {
    let mut p = Map::new();
    p.insert("name".into(), entry.name.clone().into());
    p.insert("source".into(), source.into());
    insert_opt(&mut p, "description", entry.description.as_deref());
    insert_opt(&mut p, "version", entry.version.as_deref());
    insert_opt(&mut p, "category", entry.category.as_deref());
    if let Some(tags) = &entry.tags {
        p.insert("tags".into(), json!(tags));
    }
    Value::Object(p)
}

/// `source` with a `./` prefix, as Claude-style catalogs write it.
pub fn dot_relative(source: &str) -> String {
    if source.starts_with("./") {
        source.to_string()
    } else {
        format!("./{source}")
    }
}

/// How `weft install` puts a plugin where a harness loads it.
pub enum InstallMethod {
    /// Copy its files under `plugins` (one directory per plugin, unless the adapter is
    /// flat): the harness reads them from there.
    Place { plugins: String },
    /// Write it as a one-plugin local marketplace, then have the harness's own CLI
    /// register that marketplace and install the plugin from it. Reinstalling after
    /// an update refreshes a harness that keeps its own copy.
    Cli(PluginCli),
    /// The harness can't install plugins at this scope; the message says what to use.
    Unsupported(&'static str),
}

/// A harness CLI's plugin commands. Each returns the arguments after `bin`.
#[derive(Clone, Copy)]
pub struct PluginCli {
    pub bin: &'static str,
    /// Register a marketplace: a local directory or a repository (repeating it is
    /// harmless).
    pub add_marketplace: fn(source: &str) -> Vec<String>,
    pub remove_marketplace: fn(name: &str) -> Vec<String>,
    /// Install `plugin` from `marketplace` (repeating it is harmless).
    pub install: fn(plugin: &str, marketplace: &str) -> Vec<String>,
    pub uninstall: fn(plugin: &str, marketplace: &str) -> Vec<String>,
    /// Arguments that put any of the commands above at the install's scope.
    pub scope_args: fn(scope: Scope) -> Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    User,
    Project,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::User => "user",
            Scope::Project => "project",
        }
    }
}

/// One plugin's resolved metadata for a catalog entry.
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogEntry {
    pub name: String,
    /// Where the catalog points for this plugin, e.g. `./plugins/<name>`.
    pub source: String,
    pub description: Option<String>,
    pub version: Option<String>,
    pub category: Option<String>,
    pub tags: Option<Vec<String>>,
}

/// A marketplace with every entry resolved to concrete metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedMarketplace {
    pub name: String,
    pub owner: Owner,
    pub description: Option<String>,
    pub entries: Vec<CatalogEntry>,
    /// This harness's own catalog entries, listed as they are (`native` entries).
    pub native: Vec<Value>,
}

/// How weft drives a harness's own marketplace through its CLI.
pub enum MarketplaceSupport {
    Cli(PluginCli),
    /// The CLI registers and removes marketplaces, but plugins install only in the
    /// app (`install_steps`).
    CliRegister {
        bin: &'static str,
        /// Register a marketplace from weft's source (`owner/repo[#ref]` or a git URL).
        add: fn(source: &str) -> Vec<String>,
        remove: fn(name: &str) -> Vec<String>,
        install_steps: &'static str,
    },
}

/// The harness CLI an adapter targets and the version range its format was verified
/// against (versioning axis 4).
pub struct HarnessCompat {
    /// For messages, e.g. "Codex CLI".
    pub name: &'static str,
    /// A shell command that prints the installed version.
    pub version_command: Option<&'static str>,
    /// A node-semver range, e.g. `>=0.121.0 <0.140.0`.
    pub range: &'static str,
    pub marketplace: Option<MarketplaceSupport>,
}

/// A read-only view of the plugin being compiled.
pub struct PluginCtx<'a> {
    pub plugin: &'a Plugin,
    pub fb: &'a FetchedPlugin,
    /// The target being compiled.
    pub target: &'a str,
    /// The target harness's version, when declared (`--harness claude@2.1.300`) or
    /// detected; `None` when unknown.
    pub harness_version: Option<String>,
    /// What the adapter couldn't carry over, reported as build warnings.
    pub warnings: std::cell::RefCell<Vec<String>>,
}

impl PluginCtx<'_> {
    /// The plugin's components compiled for this target, in order.
    pub fn components(&self) -> impl Iterator<Item = &Component> {
        self.plugin.components.iter().filter(|c| {
            c.targets_of(crate::schema::TARGETS)
                .iter()
                .any(|t| t == self.target)
        })
    }

    /// Every canonical hooks file (`hook: <file>.json`) compiled for this target, parsed,
    /// with its plugin-relative path.
    fn read_hooks_files(&self) -> Result<Vec<(&str, Value)>> {
        self.components()
            .filter(|c| c.kind() == "hook" && c.reference().ends_with(".json"))
            .map(|c| {
                let path = c.reference();
                let file = crate::json::parse(&self.read_string(path)?)
                    .map_err(|e| Error::msg(format!("{path}: {e}")))?;
                Ok((path, file))
            })
            .collect()
    }

    /// The groups of every canonical hooks file compiled for this target, merged as
    /// `(event, group)` pairs in order.
    pub fn hook_groups(&self) -> Result<Vec<(String, Value)>> {
        let mut out = Vec::new();
        for (_, file) in self.read_hooks_files()? {
            for (event, groups) in file
                .get("hooks")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
            {
                for g in groups.as_array().into_iter().flatten() {
                    out.push((event.clone(), g.clone()));
                }
            }
        }
        Ok(out)
    }

    /// The Claude Code mod modules every hooks file compiled for this target lists, as
    /// plugin-relative paths (a module path is relative to its hooks file).
    pub fn hook_modules(&self) -> Result<Vec<String>> {
        let mut out: Vec<String> = Vec::new();
        for (path, file) in self.read_hooks_files()? {
            let dir = crate::path::dirname(path);
            for m in file
                .get("modules")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(m) = m.as_str() {
                    let rel = crate::path::normalize(&crate::path::join2(&dir, m));
                    if !out.contains(&rel) {
                        out.push(rel);
                    }
                }
            }
        }
        Ok(out)
    }

    /// The plugin's `native` manifest fields for this target, merged over the manifest
    /// weft built.
    pub fn merge_native_manifest(&self, manifest: &mut Map<String, Value>) {
        native::merge(manifest, &self.plugin.native_fields(self.target));
    }

    /// Note something this target can't carry, for the build's warnings.
    pub fn warn(&self, message: impl Into<String>) {
        self.warnings.borrow_mut().push(message.into());
    }

    /// `version_has` for the target harness's version, warning in the build.
    pub fn harness_has(&self, feature: &str, harness: &str, since: &str) -> bool {
        version_has(
            self.harness_version.as_deref(),
            feature,
            harness,
            since,
            |message| self.warn(message),
        )
    }

    pub fn read(&self, rel: &str) -> Result<Vec<u8>> {
        self.fb
            .read(rel)
            .map_err(|e| Error::msg(format!("{}: {e}", crate::path::join2(&self.fb.root, rel))))
    }

    /// Whether a plugin file has its executable bit set.
    pub fn is_executable(&self, rel: &str) -> bool {
        crate::core::fsx::is_executable(&crate::path::join2(&self.fb.root, rel))
    }

    pub fn read_string(&self, rel: &str) -> Result<String> {
        Ok(String::from_utf8_lossy(&self.read(rel)?).into_owned())
    }

    /// Files under a plugin directory, relative to the plugin root, sorted.
    pub fn list(&self, rel_dir: &str) -> Vec<String> {
        self.fb.list(rel_dir)
    }
}

/// Whether `harness`, at `version`, has a feature that arrived in `since`: true when the
/// version is at least that, false (with a warning) when it is older. An unknown version
/// counts as new enough, with a warning that the output needs `since`.
pub fn version_has(
    version: Option<&str>,
    feature: &str,
    harness: &str,
    since: &str,
    warn: impl FnOnce(String),
) -> bool {
    match version {
        Some(v) if !crate::core::harness::satisfies(v, &format!(">={since}")) => {
            warn(format!(
                "{feature} needs {harness} {since} or later (have {v}); left out"
            ));
            false
        }
        Some(_) => true,
        None => {
            warn(format!(
                "{feature} needs {harness} {since} or later; declare the version with --harness to check"
            ));
            true
        }
    }
}

/// The seam between weft's model and one harness's plugin format (spec §7).
pub trait HarnessAdapter: Sync {
    fn target(&self) -> &'static str;
    /// This adapter's own version (versioning axis 3).
    fn version(&self) -> &'static str;
    /// The harness manifest schema version this adapter emits.
    fn target_schema(&self) -> &'static str;
    fn harness(&self) -> Option<&HarnessCompat> {
        None
    }
    /// Place artifacts straight under the scope, without `plugins/<name>/`.
    fn flat(&self) -> bool {
        false
    }
    /// How `weft install` installs a plugin for this harness at `scope`.
    fn install_method(&self, scope: Scope, cwd: &str) -> InstallMethod;
    /// One component's native artifacts.
    fn transform(&self, component: &Component, ctx: &PluginCtx) -> Result<Vec<Artifact>>;
    /// The plugin-level manifest(s), e.g. Claude's `plugin.json`.
    fn emit_manifest(&self, plugin: &Plugin, ctx: &PluginCtx) -> Result<Vec<Artifact>>;
    /// The native marketplace catalog.
    fn emit_catalog(&self, marketplace: &ResolvedMarketplace) -> Vec<Artifact>;
    /// A `native` marketplace entry (this harness's own catalog entry, `name` included)
    /// as the catalog lists it, or `None` (with a warning) when the harness, at
    /// `version` when known, can't use it.
    fn native_entry(
        &self,
        entry: &Value,
        version: Option<&str>,
        warn: &mut dyn FnMut(String),
    ) -> Option<Value> {
        let _ = (entry, version, warn);
        None
    }

    /// Reverse-compiles this harness's native plugins and marketplaces, for adapters
    /// that support `weft import`.
    fn importer(&self) -> Option<import::Importer> {
        None
    }
}

/// Copy every file under a plugin directory to `dest_prefix/`, keeping its structure.
pub fn copy_dir(
    ctx: &PluginCtx,
    reference: &str,
    dest_prefix: &str,
    kind: ArtifactKind,
) -> Result<Vec<Artifact>> {
    ctx.list(reference)
        .into_iter()
        .map(|file| {
            let within = match file.strip_prefix(&format!("{reference}/")) {
                Some(rest) => rest.to_string(),
                None => crate::path::basename(&file),
            };
            Ok(Artifact {
                executable: ctx.is_executable(&file),
                ..Artifact::new(format!("{dest_prefix}/{within}"), ctx.read(&file)?, kind)
            })
        })
        .collect()
}

/// Warn that this target can't run the plugin's Claude Code mods.
pub fn warn_mods_unsupported(ctx: &PluginCtx, harness: &str) -> Result<()> {
    if !ctx.hook_modules()?.is_empty() {
        ctx.warn(format!(
            "{harness} can't run Claude Code mods (hooks modules); left out"
        ));
    }
    Ok(())
}

/// The plugin's hooks as one `hooks/hooks.json` (the file Claude Code, Codex, Cursor and
/// Copilot each load from a plugin by default), its event map built by `events` from
/// the merged canonical groups; `None` when the plugin has no hooks for this target.
pub fn hooks_file(
    ctx: &PluginCtx,
    events: impl Fn(Vec<(String, Value)>) -> Map<String, Value>,
    top: &[(&str, Value)],
) -> Result<Option<Artifact>> {
    let groups = ctx.hook_groups()?;
    let has_modules = top.iter().any(|(k, _)| *k == "modules");
    if groups.is_empty() && !has_modules {
        return Ok(None);
    }
    let mut file = Map::new();
    for (k, v) in top {
        file.insert((*k).into(), v.clone());
    }
    if !groups.is_empty() {
        file.insert("hooks".into(), Value::Object(events(groups)));
    }
    Ok(Some(Artifact::new(
        "hooks/hooks.json",
        json_file(&Value::Object(file)),
        ArtifactKind::Hook,
    )))
}

/// Canonical groups regrouped under their events, in order.
pub fn canonical_events(groups: Vec<(String, Value)>) -> Map<String, Value> {
    let mut events = Map::new();
    for (event, group) in groups {
        if let Value::Array(list) = events
            .entry(event)
            .or_insert_with(|| Value::Array(Vec::new()))
        {
            list.push(group);
        }
    }
    events
}

/// Place a hook component's files. A `.json` hooks file is written by `hooks_file`; a
/// script (or a directory of them) is placed like a `file` component.
pub fn place_hook(ctx: &PluginCtx, reference: &str) -> Result<Vec<Artifact>> {
    if reference.ends_with(".json") {
        return Ok(Vec::new());
    }
    place_file(ctx, reference, ArtifactKind::Hook)
}

/// Place a plugin file (or directory) at its own path and name, so whatever reaches it
/// at `<plugin root>/<path>` (a hook command, a script it sources) finds it.
pub fn place_file(ctx: &PluginCtx, reference: &str, kind: ArtifactKind) -> Result<Vec<Artifact>> {
    let reference = crate::path::normalize(reference.trim_end_matches('/'));
    if ctx.list(&reference).is_empty() {
        return Ok(vec![Artifact {
            executable: ctx.is_executable(&reference),
            ..Artifact::new(reference.clone(), ctx.read(&reference)?, kind)
        }]);
    }
    copy_dir(ctx, &reference, &reference, kind)
}

/// Place a `passthrough` component, one file as it is, in `dir` under its own name. It
/// is recorded disabled until the user opts in (spec §11).
pub fn place_passthrough(ctx: &PluginCtx, reference: &str, dir: &str) -> Result<Vec<Artifact>> {
    Ok(vec![Artifact {
        passthrough: true,
        executable: ctx.is_executable(reference),
        ..Artifact::new(
            format!("{dir}/{}", crate::path::basename(reference)),
            ctx.read(reference)?,
            ArtifactKind::Hook,
        )
    }])
}

/// Place a component that is a single Markdown file or a directory.
pub fn copy_file_or_dir(
    ctx: &PluginCtx,
    reference: &str,
    dest_prefix: &str,
    kind: ArtifactKind,
) -> Result<Vec<Artifact>> {
    if ctx.list(reference).is_empty() {
        let ext = crate::path::extname(reference);
        let ext = if ext.is_empty() {
            ".md".to_string()
        } else {
            ext
        };
        return Ok(vec![Artifact {
            executable: ctx.is_executable(reference),
            ..Artifact::new(format!("{dest_prefix}{ext}"), ctx.read(reference)?, kind)
        }]);
    }
    copy_dir(ctx, reference, dest_prefix, kind)
}
