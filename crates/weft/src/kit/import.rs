//! Reverse-compiling a native plugin or marketplace into weft's model (`weft import`):
//! what an adapter's importer returns, and the scans and readings importers share.
//!
//! Native manifests are untyped JSON; importers take a field only when it has a type
//! the weft manifest accepts (a scalar name is stringified), so what they write
//! validates.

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
    /// Entries left out because their source couldn't be determined.
    pub warnings: Vec<String>,
}

/// One plugin listed in a native marketplace.
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogEntry {
    /// The entry's `name` (or `#<position>` without one), for messages.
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
/// field it needs is missing.
fn remote_source(source: &Value) -> Option<String> {
    let text = |key| match js::prop(Some(source), key) {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    };
    let suffix = |key, sep: &str| text(key).map(|v| format!("{sep}{v}")).unwrap_or_default();
    match text("source")?.as_str() {
        "github" => Some(format!("github:{}{}", text("repo")?, suffix("ref", "#"))),
        "url" | "git-subdir" => text("url"),
        "npm" => Some(format!(
            "npm:{}{}",
            text("package")?,
            suffix("version", "@")
        )),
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
    fn a_github_source_keeps_its_ref() {
        let source = json!({ "source": "github", "repo": "acme/tools", "ref": "v1" });
        assert_eq!(
            plugin_source(Some(&source)),
            Some(PluginSource::Remote("github:acme/tools#v1".into()))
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
