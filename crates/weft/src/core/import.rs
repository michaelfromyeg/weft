//! `weft import`: reverse-compile an existing native plugin or marketplace into weft's
//! model and write it out, ready for `weft build` to cross-compile to every other
//! harness.

use std::fs;

use serde_json::Value;

use crate::core::diagnostics::{Error, Result};
use crate::kit::HarnessAdapter;
use crate::kit::import::{ImportOptions, ImportResult};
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
}

fn io(e: std::io::Error) -> Error {
    Error::msg(e.to_string())
}

fn name_of(document: &Value) -> String {
    document["name"].as_str().unwrap_or_default().to_string()
}

/// Import the native plugin or marketplace in `dir` with `adapter`'s importer and write
/// the weft plugin (or marketplace) to `out_dir`.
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
    };
    let Some(result) = importer(dir, &opts)? else {
        return Err(Error::msg(format!(
            "no {} plugin or marketplace found in {dir}",
            adapter.target()
        )));
    };
    fs::create_dir_all(out_dir).map_err(io)?;

    match result {
        ImportResult::Marketplace { marketplace } => {
            let manifest_path = path::join2(out_dir, "marketplace.yaml");
            fs::write(&manifest_path, crate::yaml::stringify(&marketplace)).map_err(io)?;
            Ok(ImportOutput {
                kind: ImportKind::Marketplace,
                name: name_of(&marketplace),
                out_dir: out_dir.to_string(),
                manifest_path,
                file_count: 0,
            })
        }
        ImportResult::Plugin { plugin, files } => {
            let manifest_path = path::join2(out_dir, "weft.yaml");
            fs::write(&manifest_path, crate::yaml::stringify(&plugin)).map_err(io)?;
            for f in &files {
                crate::core::fsx::write(&path::join2(out_dir, &f.rel_path), &f.contents)
                    .map_err(io)?;
            }
            Ok(ImportOutput {
                kind: ImportKind::Plugin,
                name: name_of(&plugin),
                out_dir: out_dir.to_string(),
                manifest_path,
                file_count: files.len(),
            })
        }
    }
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
}
