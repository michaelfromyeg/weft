//! Importing a native marketplace catalog: its entries and where each plugin lives.

use serde_json::{Map, Value};

use super::{CatalogEntry, ImportResult, ImportedMarketplace, PluginSource, scalar_string};
use crate::core::diagnostics::{Error, Result};
use crate::js;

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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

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
