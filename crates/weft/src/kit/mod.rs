//! The contract between weft's canonical model and one harness's native format, and
//! what adapters build with.

pub mod config;
pub mod frontmatter;
pub mod import;
pub mod mcp;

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

/// Insert a string when it is present and non-empty (JavaScript's `if (value)`).
pub fn insert_opt(map: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    if let Some(v) = value.filter(|v| !v.is_empty()) {
        map.insert(key.into(), v.into());
    }
}

/// Owned strings, for marketplace CLI argument lists.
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

/// Install directories for one harness at one scope.
#[derive(Debug, Clone, PartialEq)]
pub struct InstallPaths {
    pub root: String,
    pub plugins: String,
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
}

/// How weft drives a harness's own marketplace: through its CLI, or by telling the
/// user the in-app steps.
pub enum MarketplaceSupport {
    Cli {
        bin: &'static str,
        add: fn(&str) -> Vec<String>,
        remove: fn(&str) -> Vec<String>,
        install: fn(&str, &str) -> Vec<String>,
    },
    Gui(&'static str),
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
    /// Fully-qualified id -> bare alias.
    pub reverse_aliases: Vec<(String, String)>,
}

impl PluginCtx<'_> {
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

    /// A component's bare alias, or its id when it has none.
    pub fn alias_for(&self, id: &str) -> String {
        self.reverse_aliases
            .iter()
            .find(|(cid, _)| cid == id)
            .map_or_else(|| id.to_string(), |(_, leaf)| leaf.clone())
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
    fn detect(&self, scope: Scope, cwd: &str) -> InstallPaths;
    /// One component's native artifacts.
    fn transform(&self, component: &Component, ctx: &PluginCtx) -> Result<Vec<Artifact>>;
    /// The plugin-level manifest(s), e.g. Claude's `plugin.json`.
    fn emit_manifest(&self, plugin: &Plugin, ctx: &PluginCtx) -> Result<Vec<Artifact>>;
    /// The native marketplace catalog.
    fn emit_catalog(&self, marketplace: &ResolvedMarketplace) -> Vec<Artifact>;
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
