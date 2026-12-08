//! `weft import`: reverse-compile an existing native plugin or marketplace into weft's
//! model and write it out, ready for `weft build` to cross-compile to every other
//! harness.

use std::fs;

use serde_json::{Map, Value};

use crate::adapters::Registry;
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

/// An imported owner's email, kept only when weft's schema accepts it: the first valid
/// address of a list (`"a@x.io, b@x.io"`), else none. Native manifests don't check
/// theirs (one real catalog has a scraper's "[email protected]").
fn clean_owner_email(document: &mut Value, warnings: &mut Vec<String>) {
    let Some(owner) = document.get_mut("owner").and_then(Value::as_object_mut) else {
        return;
    };
    let Some(email) = owner.get("email").and_then(Value::as_str).map(String::from) else {
        return;
    };
    if crate::schema::zod::is_email(&email) {
        return;
    }
    match email
        .split([',', ';', ' '])
        .map(str::trim)
        .find(|e| crate::schema::zod::is_email(e))
    {
        Some(first) => {
            owner.insert("email".into(), first.into());
        }
        None => {
            owner.remove("email");
            warnings.push(format!(
                "dropped the owner email \"{email}\", which isn't an email address"
            ));
        }
    }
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

/// Import the native plugin in `dir` into a scratch directory, returning that
/// directory; `None` when nothing recognizes it. With `entry` (a harness and that
/// harness's own catalog entry for the plugin) only that harness's importer runs, and
/// it reads the plugin as the entry declares it; otherwise the first adapter whose
/// importer recognizes the directory wins (an empty harness name means any).
pub fn import_to_scratch(
    dir: &str,
    registry: &Registry,
    entry: Option<(&str, Value)>,
) -> Result<Option<String>> {
    let only = entry
        .as_ref()
        .map(|(t, _)| t.to_string())
        .filter(|t| !t.is_empty());
    let opts = ImportOptions {
        plugin_only: true,
        entry: entry.map(|(_, e)| e),
        ..ImportOptions::default()
    };
    // An importer that finds components wins over one that only recognizes the entry.
    let mut chosen: Option<(Value, Vec<Artifact>)> = None;
    for target in registry.targets() {
        if only.as_deref().is_some_and(|t| t != target) {
            continue;
        }
        let Some(importer) = registry.get(target).and_then(|a| a.importer()) else {
            continue;
        };
        if let Some(ImportResult::Plugin {
            mut plugin, files, ..
        }) = importer(dir, &opts)?
        {
            clean_owner_email(&mut plugin, &mut Vec::new());
            let has_components = plugin["components"]
                .as_array()
                .is_some_and(|c| !c.is_empty());
            if has_components {
                chosen = Some((plugin, files));
                break;
            }
            chosen.get_or_insert((plugin, files));
        }
    }
    let Some((plugin, files)) = chosen else {
        return Ok(None);
    };
    let out =
        crate::core::fsx::scratch_dir(&path::join2(&crate::core::fsx::tmpdir(), "weft-native-"))
            .map_err(io)?;
    write_plugin(&out, &plugin, &files)?;
    Ok(Some(out))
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
        ..ImportOptions::default()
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
            import_marketplace(
                dir,
                importer,
                adapter.target(),
                &plugin_opts,
                imported,
                out_dir,
            )
        }
        ImportResult::Plugin {
            mut plugin,
            files,
            mut warnings,
        } => {
            clean_owner_email(&mut plugin, &mut warnings);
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

/// The catalog entry fields that shape what a plugin holds, kept on a remote entry so
/// the plugin imports the same way when it is fetched.
const ENTRY_FIELDS: [&str; 9] = [
    "strict",
    "skills",
    "commands",
    "agents",
    "hooks",
    "mcpServers",
    "outputStyles",
    "themes",
    "lspServers",
];

fn import_marketplace(
    dir: &str,
    importer: Importer,
    importer_target: &str,
    opts: &ImportOptions,
    imported: ImportedMarketplace,
    out_dir: &str,
) -> Result<ImportOutput> {
    let mut plugins = Vec::new();
    let mut remote = Vec::new();
    let mut warnings = imported.warnings;
    let mut entries = Vec::new();
    let mut used: Vec<String> = Vec::new();
    for entry in imported.plugins {
        let reference = match &entry.source {
            PluginSource::Native(target) => {
                let mut native = entry.native.as_object().cloned().unwrap_or_default();
                native.remove("name");
                let mut document = Map::new();
                document.insert("name".into(), entry.name.clone().into());
                document.insert("native".into(), serde_json::json!({ *target: native }));
                warnings.push(format!(
                    "plugin \"{}\" has a source only {target} can use; kept as {target}'s own catalog entry",
                    entry.name
                ));
                entries.push(Value::Object(document));
                continue;
            }
            PluginSource::Remote(source) => {
                remote.push(source.clone());
                // The plugin is imported when it is built, as its harness would load it
                // from this entry: keep the name, and the fields that declare components.
                let mut document = Map::new();
                document.insert("plugin".into(), source.clone().into());
                document.insert("name".into(), entry.name.clone().into());
                let own: Map<String, Value> = entry
                    .native
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter(|(k, _)| ENTRY_FIELDS.contains(&k.as_str()))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                if !own.is_empty() {
                    document.insert("native".into(), serde_json::json!({ importer_target: own }));
                }
                document.extend(entry.fields);
                entries.push(Value::Object(document));
                continue;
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
                let entry_opts = ImportOptions {
                    entry: Some(entry.native.clone()),
                    entry_at_root: rel == ".",
                    ..opts.clone()
                };
                let found = if is_dir(&src) {
                    importer(&src, &entry_opts)?
                } else {
                    None
                };
                let Some(ImportResult::Plugin {
                    mut plugin,
                    files,
                    warnings: mut plugin_warnings,
                }) = found
                else {
                    warnings.push(format!(
                        "skipped plugin \"{}\": no plugin found in {src}",
                        entry.name
                    ));
                    continue;
                };
                clean_owner_email(&mut plugin, &mut plugin_warnings);
                let name = name_of(&plugin);
                warnings.extend(plugin_warnings.into_iter().map(|w| format!("{name}: {w}")));
                // A plugin at the marketplace's own root can't share its output
                // directory with marketplace.yaml, and entries that share a source
                // directory (each selecting its own components) can't share theirs.
                let rel = if rel == "." || used.contains(&rel) {
                    format!("plugins/{name}")
                } else {
                    rel
                };
                if used.contains(&rel) {
                    warnings.push(format!(
                        "skipped plugin \"{}\": another plugin is already imported at {rel}",
                        entry.name
                    ));
                    continue;
                }
                used.push(rel.clone());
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
    let mut marketplace = Value::Object(marketplace);
    clean_owner_email(&mut marketplace, &mut warnings);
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
    fn a_remote_entry_keeps_its_name_and_the_fields_that_declare_components() {
        let root = temp_dir();
        write_claude_marketplace(
            &root,
            r#"[{"name":"far","category":"x","strict":false,"skills":["./"],"source":{"source":"github","repo":"acme/far"}}]"#,
        );
        let out = path::join2(&root, "out");

        let registry = registry();
        import_native_plugin(&root, registry.get("claude").unwrap(), &out, None).unwrap();

        let catalog = fs::read_to_string(path::join2(&out, "marketplace.yaml")).unwrap();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            catalog,
            "name: mkt\nowner:\n  name: Acme\n  namespace: com.imported\nplugins:\n  - plugin: github:acme/far\n    name: far\n    native:\n      claude:\n        strict: false\n        skills:\n          - ./\n    category: x\n"
        );
    }

    #[test]
    fn plugins_that_select_skills_from_one_root_import_separately() {
        let root = temp_dir();
        write_claude_marketplace(
            &root,
            r#"[{"name":"docs","source":"./","strict":false,"skills":["./skills/pdf"]},{"name":"hi","source":"./","strict":false,"skills":["./skills/hello"]}]"#,
        );
        for skill in ["pdf", "hello"] {
            fsx::write(
                &path::join(&[&root, "skills", skill, "SKILL.md"]),
                format!("---\nname: {skill}\ndescription: d\n---\n").as_bytes(),
            )
            .unwrap();
        }
        let out = path::join2(&root, "out");

        let registry = registry();
        import_native_plugin(&root, registry.get("claude").unwrap(), &out, None).unwrap();

        let docs = fs::read_to_string(path::join(&[&out, "plugins", "docs", "weft.yaml"])).unwrap();
        let hi = fs::read_to_string(path::join(&[&out, "plugins", "hi", "weft.yaml"])).unwrap();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            (
                docs.contains("  - skill: skills/pdf\n") && !docs.contains("hello"),
                hi.contains("  - skill: skills/hello\n") && !hi.contains("pdf")
            ),
            (true, true)
        );
    }

    #[test]
    fn a_command_source_is_kept_as_claudes_own_entry() {
        let root = temp_dir();
        write_claude_marketplace(
            &root,
            r#"[{"name":"xcode","source":{"source":"command","command":"xcrun path"}}]"#,
        );
        let out = path::join2(&root, "out");

        let registry = registry();
        import_native_plugin(&root, registry.get("claude").unwrap(), &out, None).unwrap();

        let catalog = fs::read_to_string(path::join2(&out, "marketplace.yaml")).unwrap();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            catalog,
            "name: mkt\nowner:\n  name: Acme\n  namespace: com.imported\nplugins:\n  - name: xcode\n    native:\n      claude:\n        source:\n          source: command\n          command: xcrun path\n"
        );
    }

    #[test]
    fn an_owner_email_list_keeps_its_first_address() {
        let mut doc = serde_json::json!({ "owner": { "name": "A", "email": "a@x.io, b@x.io" } });
        clean_owner_email(&mut doc, &mut Vec::new());
        assert_eq!(
            doc,
            serde_json::json!({ "owner": { "name": "A", "email": "a@x.io" } })
        );
    }

    #[test]
    fn an_owner_email_that_isnt_one_is_dropped_with_a_warning() {
        let mut doc = serde_json::json!({ "owner": { "name": "A", "email": "[email protected]" } });
        let mut warnings = Vec::new();
        clean_owner_email(&mut doc, &mut warnings);
        assert_eq!(
            (doc, warnings),
            (
                serde_json::json!({ "owner": { "name": "A" } }),
                vec![
                    "dropped the owner email \"[email protected]\", which isn't an email address"
                        .to_string()
                ]
            )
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
