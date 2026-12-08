//! `weft import`: reverse-compile an existing native plugin or marketplace into weft's
//! model and write it out, ready for `weft build` to cross-compile to every other
//! harness.

use std::fs;

use serde_json::{Map, Value};

use crate::core::diagnostics::{Error, Result};
use crate::kit::import::{
    ImportOptions, ImportResult, ImportedMarketplace, Importer, PluginSource, is_dir,
};
use crate::kit::{Artifact, HarnessAdapter};
use crate::path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportKind {
    Plugin,
    Marketplace,
}

impl ImportKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ImportKind::Plugin => "plugin",
            ImportKind::Marketplace => "marketplace",
        }
    }
}

/// What `import_native_plugin` wrote.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportOutput {
    pub kind: ImportKind,
    pub name: String,
    pub out_dir: String,
    /// `weft.yaml` or `marketplace.yaml` under `out_dir`.
    pub manifest_path: String,
    /// Component files written (none for a marketplace).
    pub file_count: usize,
    /// A marketplace's plugins imported alongside it.
    pub plugins: Vec<ImportedPlugin>,
    /// A marketplace's entries kept as references to a remote source.
    pub remote: Vec<String>,
    /// Entries left out of the marketplace, and why.
    pub warnings: Vec<String>,
}

/// A marketplace's plugin, imported under the marketplace's output directory.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedPlugin {
    pub name: String,
    pub out_dir: String,
    pub file_count: usize,
}

fn io(e: std::io::Error) -> Error {
    Error::msg(e.to_string())
}

fn name_of(document: &Value) -> String {
    document["name"].as_str().unwrap_or_default().to_string()
}

/// Write an imported plugin's `weft.yaml` and component files under `out_dir`.
fn write_plugin(out_dir: &str, plugin: &Value, files: &[Artifact]) -> Result<String> {
    let manifest_path = path::join2(out_dir, "weft.yaml");
    crate::core::fsx::write(&manifest_path, crate::yaml::stringify(plugin).as_bytes())
        .map_err(io)?;
    for f in files {
        crate::core::fsx::write_mode(
            &path::join2(out_dir, &f.rel_path),
            &f.contents,
            f.executable,
        )
        .map_err(io)?;
    }
    Ok(manifest_path)
}

/// `rel` normalized, when it stays inside the directory it is relative to.
fn inside(rel: &str) -> Option<String> {
    let normalized = path::normalize(rel.trim_end_matches('/'));
    let escapes = normalized == ".." || normalized.starts_with("../");
    (!path::is_absolute(rel) && !escapes).then_some(normalized)
}

/// Import the native plugin or marketplace in `dir` with `adapter`'s importer and write
/// the weft plugin (or marketplace) to `out_dir`. A marketplace's local plugins are
/// imported too, each where its `marketplace.yaml` entry points.
pub fn import_native_plugin(
    dir: &str,
    adapter: &dyn HarnessAdapter,
    out_dir: &str,
    namespace: Option<&str>,
) -> Result<ImportOutput> {
    let Some(importer) = adapter.importer() else {
        return Err(Error::msg(format!(
            "adapter \"{}\" does not support import",
            adapter.target()
        )));
    };
    let opts = ImportOptions {
        namespace: namespace.map(String::from),
        plugin_only: false,
    };
    let Some(result) = importer(dir, &opts)? else {
        return Err(Error::msg(format!(
            "no {} plugin or marketplace found in {dir}",
            adapter.target()
        )));
    };
    fs::create_dir_all(out_dir).map_err(io)?;

    match result {
        ImportResult::Marketplace(imported) => {
            let plugin_opts = ImportOptions {
                plugin_only: true,
                ..opts
            };
            import_marketplace(dir, importer, &plugin_opts, imported, out_dir)
        }
        ImportResult::Plugin {
            plugin,
            files,
            warnings,
        } => {
            let manifest_path = write_plugin(out_dir, &plugin, &files)?;
            Ok(ImportOutput {
                kind: ImportKind::Plugin,
                name: name_of(&plugin),
                out_dir: out_dir.to_string(),
                manifest_path,
                file_count: files.len(),
                plugins: Vec::new(),
                remote: Vec::new(),
                warnings,
            })
        }
    }
}

fn import_marketplace(
    dir: &str,
    importer: Importer,
    opts: &ImportOptions,
    imported: ImportedMarketplace,
    out_dir: &str,
) -> Result<ImportOutput> {
    let mut plugins = Vec::new();
    let mut remote = Vec::new();
    let mut warnings = imported.warnings;
    let mut entries = Vec::new();
    for entry in imported.plugins {
        let reference = match &entry.source {
            PluginSource::Remote(source) => {
                remote.push(source.clone());
                source.clone()
            }
            PluginSource::Local(rel) => {
                let Some(rel) = inside(rel) else {
                    warnings.push(format!(
                        "skipped plugin \"{}\": its source \"{rel}\" is outside the marketplace directory",
                        entry.name
                    ));
                    continue;
                };
                let src = path::join2(dir, &rel);
                let found = if is_dir(&src) {
                    importer(&src, opts)?
                } else {
                    None
                };
                let Some(ImportResult::Plugin {
                    plugin,
                    files,
                    warnings: plugin_warnings,
                }) = found
                else {
                    warnings.push(format!(
                        "skipped plugin \"{}\": no plugin found in {src}",
                        entry.name
                    ));
                    continue;
                };
                let name = name_of(&plugin);
                warnings.extend(plugin_warnings.into_iter().map(|w| format!("{name}: {w}")));
                // A plugin at the marketplace's own root can't share its output
                // directory with marketplace.yaml.
                let rel = if rel == "." {
                    format!("plugins/{name}")
                } else {
                    rel
                };
                let plugin_dir = path::join2(out_dir, &rel);
                write_plugin(&plugin_dir, &plugin, &files)?;
                plugins.push(ImportedPlugin {
                    name,
                    out_dir: plugin_dir,
                    file_count: files.len(),
                });
                format!("./{rel}")
            }
        };
        let mut document = Map::new();
        document.insert("plugin".into(), reference.into());
        document.extend(entry.fields);
        entries.push(Value::Object(document));
    }

    let mut marketplace = imported.header;
    marketplace.insert("plugins".into(), entries.into());
    let marketplace = Value::Object(marketplace);
    let manifest_path = path::join2(out_dir, "marketplace.yaml");
    fs::write(&manifest_path, crate::yaml::stringify(&marketplace)).map_err(io)?;
    Ok(ImportOutput {
        kind: ImportKind::Marketplace,
        name: name_of(&marketplace),
        out_dir: out_dir.to_string(),
        manifest_path,
        file_count: 0,
        plugins,
        remote,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::registry;
    use crate::core::fsx;

    fn temp_dir() -> String {
        fsx::mkdtemp(&path::join2(&fsx::tmpdir(), "weft-import-test-")).unwrap()
    }

    #[test]
    fn a_skills_only_adapter_does_not_support_import() {
        let registry = registry();
        let err = import_native_plugin(".", registry.get("zed").unwrap(), "out", None);
        assert_eq!(
            err.unwrap_err().to_string(),
            "adapter \"zed\" does not support import"
        );
    }

    #[test]
    fn a_bare_skills_dir_imports_as_a_plugin_with_its_files() {
        let root = temp_dir();
        let native = path::join2(&root, "native");
        fsx::write(
            &path::join(&[&native, "skills", "greet", "SKILL.md"]),
            b"hi",
        )
        .unwrap();
        let out = path::join2(&root, "out");

        let registry = registry();
        import_native_plugin(&native, registry.get("claude").unwrap(), &out, None).unwrap();

        let manifest = fs::read_to_string(path::join2(&out, "weft.yaml")).unwrap();
        let skill = fs::read_to_string(path::join(&[&out, "skills", "greet", "SKILL.md"])).unwrap();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            (manifest.as_str(), skill.as_str()),
            (
                "name: imported-plugin\nversion: 0.1.0\nowner:\n  name: imported-plugin\n  namespace: com.imported\ncomponents:\n  - skill: skills/greet\n",
                "hi"
            )
        );
    }

    fn write_claude_marketplace(root: &str, plugins: &str) {
        fsx::write(
            &path::join(&[root, ".claude-plugin", "marketplace.json"]),
            format!(r#"{{"name":"mkt","owner":{{"name":"Acme"}},"plugins":{plugins}}}"#).as_bytes(),
        )
        .unwrap();
    }

    #[test]
    fn a_marketplace_imports_its_local_plugins_where_the_entries_point() {
        let root = temp_dir();
        let native = path::join2(&root, "native");
        write_claude_marketplace(&native, r#"[{"name":"lint","source":"./plugins/lint"}]"#);
        fsx::write(
            &path::join(&[&native, "plugins", "lint", ".claude-plugin", "plugin.json"]),
            br#"{"name":"lint","version":"1.0.0"}"#,
        )
        .unwrap();
        fsx::write(
            &path::join(&[&native, "plugins", "lint", "skills", "lint", "SKILL.md"]),
            b"lint it",
        )
        .unwrap();
        let out = path::join2(&root, "out");

        let registry = registry();
        import_native_plugin(&native, registry.get("claude").unwrap(), &out, None).unwrap();

        let catalog = fs::read_to_string(path::join2(&out, "marketplace.yaml")).unwrap();
        let skill = fs::read_to_string(path::join(&[
            &out, "plugins", "lint", "skills", "lint", "SKILL.md",
        ]))
        .unwrap();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            (catalog.as_str(), skill.as_str()),
            (
                "name: mkt\nowner:\n  name: Acme\n  namespace: com.imported\nplugins:\n  - plugin: ./plugins/lint\n",
                "lint it"
            )
        );
    }

    #[test]
    fn a_bare_relative_source_is_imported_as_a_local_path() {
        // Cursor writes repo-root-relative sources without `./`; weft would read
        // `plugins/x` as a GitHub repository.
        let root = temp_dir();
        let native = path::join2(&root, "native");
        fsx::write(
            &path::join(&[&native, ".cursor-plugin", "marketplace.json"]),
            br#"{"name":"mkt","owner":{"name":"Acme"},"plugins":[{"name":"x","source":"plugins/x"}]}"#,
        )
        .unwrap();
        fsx::write(
            &path::join(&[&native, "plugins", "x", "skills", "s", "SKILL.md"]),
            b"s",
        )
        .unwrap();
        let out = path::join2(&root, "out");

        let registry = registry();
        let res =
            import_native_plugin(&native, registry.get("cursor").unwrap(), &out, None).unwrap();

        let catalog = fs::read_to_string(path::join2(&out, "marketplace.yaml")).unwrap();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            (
                catalog.contains("  - plugin: ./plugins/x\n"),
                res.plugins.len()
            ),
            (true, 1)
        );
    }

    #[test]
    fn a_plugin_at_the_marketplace_root_is_imported_under_plugins() {
        let root = temp_dir();
        let native = path::join2(&root, "native");
        write_claude_marketplace(&native, r#"[{"name":"solo","source":"./"}]"#);
        fsx::write(
            &path::join(&[&native, ".claude-plugin", "plugin.json"]),
            br#"{"name":"solo"}"#,
        )
        .unwrap();
        fsx::write(&path::join(&[&native, "skills", "s", "SKILL.md"]), b"s").unwrap();
        let out = path::join2(&root, "out");

        let registry = registry();
        import_native_plugin(&native, registry.get("claude").unwrap(), &out, None).unwrap();

        let catalog = fs::read_to_string(path::join2(&out, "marketplace.yaml")).unwrap();
        let manifest_written = fsx::exists(&path::join(&[&out, "plugins", "solo", "weft.yaml"]));
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            (
                catalog.contains("  - plugin: ./plugins/solo\n"),
                manifest_written
            ),
            (true, true)
        );
    }

    #[test]
    fn a_remote_plugin_is_kept_as_a_reference() {
        let root = temp_dir();
        write_claude_marketplace(
            &root,
            r#"[{"name":"far","source":{"source":"github","repo":"acme/far"}}]"#,
        );
        let out = path::join2(&root, "out");

        let registry = registry();
        let res = import_native_plugin(&root, registry.get("claude").unwrap(), &out, None).unwrap();

        let catalog = fs::read_to_string(path::join2(&out, "marketplace.yaml")).unwrap();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            (
                catalog.contains("  - plugin: github:acme/far\n"),
                res.remote
            ),
            (true, vec!["github:acme/far".to_string()])
        );
    }

    #[test]
    fn a_local_plugin_outside_the_marketplace_is_skipped_with_a_warning() {
        let root = temp_dir();
        write_claude_marketplace(&root, r#"[{"name":"out","source":"../elsewhere"}]"#);
        let out = path::join2(&root, "out");

        let registry = registry();
        let res = import_native_plugin(&root, registry.get("claude").unwrap(), &out, None).unwrap();
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(
            res.warnings,
            vec![
                "skipped plugin \"out\": its source \"../elsewhere\" is outside the marketplace directory"
            ]
        );
    }

    #[test]
    fn a_local_plugin_that_is_missing_is_skipped_with_a_warning() {
        let root = temp_dir();
        write_claude_marketplace(&root, r#"[{"name":"gone","source":"./plugins/gone"}]"#);
        let out = path::join2(&root, "out");

        let registry = registry();
        let res = import_native_plugin(&root, registry.get("claude").unwrap(), &out, None).unwrap();
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(
            res.warnings,
            vec![format!(
                "skipped plugin \"gone\": no plugin found in {root}/plugins/gone"
            )]
        );
    }
}
