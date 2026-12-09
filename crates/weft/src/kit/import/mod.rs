//! Reverse-compiling a native plugin or marketplace into weft's model (`weft import`):
//! what an adapter's importer returns, and the scans and readings importers share.
//!
//! Native manifests are untyped JSON; importers take a field only when it has a type
//! the weft manifest accepts (a scalar name is stringified), so what they write
//! validates.

mod components;
mod hooks;
mod marketplace;
mod server_json;

use std::fs;

use serde_json::{Map, Value};

use super::{Artifact, ArtifactKind};
use crate::core::diagnostics::{Error, Result};
use crate::js;
use crate::path;

pub use components::Components;
pub use hooks::{
    add_canonical_hooks, command_group, from_plugin_root, hook_sources, inside_plugin,
};
pub use marketplace::{marketplace, plugin_source};
pub use server_json::{header_list, mcp_servers, npx_package, run_config_server, server_base};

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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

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
}
