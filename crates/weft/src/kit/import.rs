//! Reverse-compiling a native plugin or marketplace into weft's model (`weft import`):
//! what an adapter's importer returns, and the scans and readings importers share.
//!
//! Importers read untyped JSON the way the TypeScript did, so values keep JavaScript's
//! semantics: `??` and truthiness checks, `String(x)` conversions, and values copied
//! through as-is where TypeScript copied them (a numeric `author.name` stays a number).

use std::fs;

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
}

/// One plugin listed in a native marketplace.
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogEntry {
    /// The entry's `name`, for messages.
    pub name: String,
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
}

/// An adapter's importer: `None` when `dir` holds nothing it recognizes.
pub type Importer = fn(dir: &str, opts: &ImportOptions) -> Result<Option<ImportResult>>;

fn io(e: std::io::Error) -> Error {
    Error::msg(e.to_string())
}

/// The error JavaScript throws reading a property of `null`.
pub fn null_property(expr: &str) -> Error {
    Error::msg(format!("null is not an object (evaluating '{expr}')"))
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
        for name in names {
            let abs = path::join2(dir, &name);
            if stat_is_dir(&abs)? {
                walk(&abs, src_dir, dest_prefix, kind, out)?;
            } else {
                let rel = path::relative(src_dir, &abs);
                out.push(Artifact::new(
                    format!("{dest_prefix}/{rel}"),
                    read_file(&abs)?,
                    kind,
                ));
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
}

impl Components {
    /// Each `skills/<name>` directory holding a `SKILL.md`, with every file in it.
    pub fn add_skills(&mut self, dir: &str) -> Result<()> {
        let skills_dir = path::join2(dir, "skills");
        for sk in subdirs_with(&skills_dir, "SKILL.md")? {
            let rel = format!("skills/{sk}");
            self.components.push(json!({ "skill": rel }));
            let files = copy_tree(&path::join2(&skills_dir, &sk), &rel, ArtifactKind::Skill)?;
            self.files.extend(files);
        }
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
            let rel = format!("{sub}/{f}");
            self.components.push(json!({ key: rel }));
            let contents = read_file(&path::join2(&sub_dir, &f))?;
            self.files.push(Artifact::new(rel, contents, kind));
        }
        Ok(())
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
        ImportResult::Plugin {
            plugin: Value::Object(plugin),
            files: self.files,
        }
    }
}

/// `{ name: author?.name ?? fallback, namespace, email? }`.
pub fn owner(author: Option<&Value>, fallback: &str, namespace: &str) -> Value {
    let mut owner = Map::new();
    let name = js::non_nullish(js::prop(author, "name"))
        .cloned()
        .unwrap_or_else(|| fallback.into());
    owner.insert("name".into(), name);
    owner.insert("namespace".into(), namespace.into());
    let email = js::prop(author, "email");
    if js::truthy(email) {
        owner.insert("email".into(), email.cloned().unwrap_or(Value::Null));
    }
    Value::Object(owner)
}

/// `String(manifest.description)` when it is truthy.
pub fn description(manifest: Option<&Value>) -> Option<String> {
    let d = js::prop(manifest, "description");
    js::truthy(d).then(|| js::to_string_or_undefined(d))
}

/// The imported marketplace: `name, owner, description?` and its plugins. The
/// description is written as-is when truthy.
pub fn marketplace(
    name: String,
    owner: Value,
    description: Option<&Value>,
    plugins: Vec<CatalogEntry>,
) -> ImportResult {
    let mut header = Map::new();
    header.insert("name".into(), name.into());
    header.insert("owner".into(), owner);
    if js::truthy(description) {
        header.insert(
            "description".into(),
            description.cloned().unwrap_or(Value::Null),
        );
    }
    ImportResult::Marketplace(ImportedMarketplace { header, plugins })
}

/// `(manifest.plugins ?? []).map(entry)`.
pub fn map_plugins(
    manifest: &Value,
    entry: impl Fn(&Value) -> Result<CatalogEntry>,
) -> Result<Vec<CatalogEntry>> {
    match js::non_nullish(js::prop(Some(manifest), "plugins")) {
        None => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|p| {
                if p.is_null() {
                    return Err(null_property("p.source"));
                }
                entry(p)
            })
            .collect(),
        Some(_) => Err(Error::msg("(manifest.plugins ?? []).map is not a function")),
    }
}

/// A marketplace entry in the common shape: `version`, `category` (each `String(...)`
/// when truthy) and `tags` (when an array).
pub fn catalog_entry(p: &Value, source: PluginSource) -> CatalogEntry {
    let mut fields = Map::new();
    for key in ["version", "category"] {
        let v = js::prop(Some(p), key);
        if js::truthy(v) {
            fields.insert(key.into(), js::to_string_or_undefined(v).into());
        }
    }
    if let Some(tags @ Value::Array(_)) = js::prop(Some(p), "tags") {
        fields.insert("tags".into(), tags.clone());
    }
    CatalogEntry {
        name: js::to_string_or_undefined(js::prop(Some(p), "name")),
        source,
        fields,
    }
}

/// A Claude-style marketplace `source`: a string is a path from the marketplace root,
/// an object (discriminated by `source`) a remote.
pub fn plugin_source(source: Option<&Value>) -> PluginSource {
    match source {
        Some(Value::String(s)) => PluginSource::Local(s.clone()),
        other => PluginSource::Remote(source_to_string(other)),
    }
}

/// A weft source string from a Claude-style remote `source` object.
fn source_to_string(source: Option<&Value>) -> String {
    let field = |key| js::prop(source, key);
    let str_of = |key| js::to_string_or_undefined(field(key));
    let suffix = |key, sep: &str| {
        if js::truthy(field(key)) {
            format!("{sep}{}", str_of(key))
        } else {
            String::new()
        }
    };
    match field("source").and_then(Value::as_str) {
        Some("github") => format!("github:{}{}", str_of("repo"), suffix("ref", "#")),
        Some("url" | "git-subdir") => str_of("url"),
        Some("npm") => format!("npm:{}{}", str_of("package"), suffix("version", "@")),
        _ => js::to_string_or_undefined(source),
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

/// A remote's `headers` object as `[{ name, value }]`.
pub fn header_list(headers: &Value) -> Vec<Value> {
    js::entries(headers)
        .into_iter()
        .map(|(name, value)| json!({ "name": name, "value": value }))
        .collect()
}

/// An `npx` run config's package: the first argument that isn't a flag, split into
/// `identifier@version`. `None` when that argument is empty or there is none.
pub fn npx_package(base: &Map<String, Value>, args: &[Value]) -> Result<Option<Value>> {
    let mut ident = None;
    for a in args {
        match a {
            Value::String(s) if s == "-y" => {}
            Value::String(s) if !s.starts_with('-') => {
                ident = Some(s.as_str());
                break;
            }
            Value::String(_) => {}
            Value::Null => return Err(null_property("a.startsWith")),
            _ => {
                return Err(Error::msg(
                    "a.startsWith is not a function. (In 'a.startsWith(\"-\")', 'a.startsWith' is undefined)",
                ));
            }
        }
    }
    let Some(ident) = ident.filter(|i| !i.is_empty()) else {
        return Ok(None);
    };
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
    Ok(Some(Value::Object(server)))
}

/// A `server.json` from a `{ command, args, env }` run config: an npm package when it
/// runs through `npx`, else the command itself (each field copied when truthy).
pub fn local_server(base: Map<String, Value>, cfg: &Value) -> Result<Value> {
    let field = |key| js::prop(Some(cfg), key);
    if field("command").and_then(Value::as_str) == Some("npx")
        && let Some(Value::Array(args)) = field("args")
        && let Some(server) = npx_package(&base, args)?
    {
        return Ok(server);
    }
    let mut server = base;
    for key in ["command", "args", "env"] {
        if let Some(v) = field(key).filter(|v| js::truthy(Some(v))) {
            server.insert(key.into(), v.clone());
        }
    }
    Ok(Value::Object(server))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Map<String, Value> {
        server_base("com.example", "weather")
    }

    #[test]
    fn npx_package_splits_a_scoped_identifier_at_its_last_at() {
        let server = npx_package(&base(), &[json!("-y"), json!("@acme/weather@1.2.0")])
            .unwrap()
            .unwrap();
        assert_eq!(
            server["packages"],
            json!([{ "registryType": "npm", "identifier": "@acme/weather", "version": "1.2.0", "transport": { "type": "stdio" } }])
        );
    }

    #[test]
    fn npx_package_without_a_version_omits_it() {
        let server = npx_package(&base(), &[json!("@acme/weather")])
            .unwrap()
            .unwrap();
        assert_eq!(
            server["packages"],
            json!([{ "registryType": "npm", "identifier": "@acme/weather", "transport": { "type": "stdio" } }])
        );
    }

    #[test]
    fn npx_package_stops_at_an_empty_argument() {
        assert_eq!(
            npx_package(&base(), &[json!(""), json!("pkg")]).unwrap(),
            None
        );
    }

    #[test]
    fn npx_package_rejects_a_non_string_argument_like_javascript() {
        assert_eq!(
            npx_package(&base(), &[json!(1)]).unwrap_err().to_string(),
            "a.startsWith is not a function. (In 'a.startsWith(\"-\")', 'a.startsWith' is undefined)"
        );
    }

    #[test]
    fn local_server_keeps_a_plain_command() {
        let server = local_server(
            base(),
            &json!({ "command": "node", "args": ["s.js"], "env": {} }),
        )
        .unwrap();
        assert_eq!(
            crate::json::to_js_string(&server),
            "{\"$schema\":\"https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json\",\"name\":\"com.example/weather\",\"description\":\"Imported weather MCP server.\",\"version\":\"0.0.0\",\"command\":\"node\",\"args\":[\"s.js\"],\"env\":{}}"
        );
    }

    #[test]
    fn source_to_string_formats_a_github_source_with_its_ref() {
        let source = json!({ "source": "github", "repo": "acme/tools", "ref": "v1" });
        assert_eq!(source_to_string(Some(&source)), "github:acme/tools#v1");
    }

    #[test]
    fn source_to_string_prints_undefined_fields_as_javascript_does() {
        let source = json!({ "source": "npm" });
        assert_eq!(source_to_string(Some(&source)), "npm:undefined");
    }

    #[test]
    fn source_to_string_of_an_unknown_object_is_object_object() {
        let source = json!({ "source": "svn" });
        assert_eq!(source_to_string(Some(&source)), "[object Object]");
    }

    #[test]
    fn owner_copies_a_non_string_author_name_as_is() {
        let author = json!({ "name": 7 });
        assert_eq!(
            owner(Some(&author), "fallback", "com.x"),
            json!({ "name": 7, "namespace": "com.x" })
        );
    }

    #[test]
    fn owner_falls_back_when_the_author_name_is_null() {
        let author = json!({ "name": null, "email": "a@b.c" });
        assert_eq!(
            owner(Some(&author), "fallback", "com.x"),
            json!({ "name": "fallback", "namespace": "com.x", "email": "a@b.c" })
        );
    }

    #[test]
    fn map_plugins_rejects_a_non_array_like_javascript() {
        let manifest = json!({ "plugins": "nope" });
        assert!(
            map_plugins(&manifest, |p| Ok(catalog_entry(
                p,
                PluginSource::Local(String::new())
            )))
            .is_err()
        );
    }
}
