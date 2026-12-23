//! Find, read and validate a plugin or marketplace manifest in a directory.

use std::fs;

use serde_json::Value;

use crate::core::diagnostics::{self, Error};
use crate::core::globs::expand_globs;
use crate::path;
use crate::schema::{self, Component, ParseIssue, Plugin, defs};

/// A plugin whose files are on disk under `root`.
#[derive(Debug, Clone)]
pub struct FetchedPlugin {
    pub plugin: Plugin,
    /// The directory as given (relative paths stay relative, as they are printed).
    pub root: String,
}

impl FetchedPlugin {
    /// A file from the plugin, relative to `root`.
    pub fn read(&self, rel: &str) -> std::io::Result<Vec<u8>> {
        fs::read(path::join2(&self.root, rel))
    }

    pub fn read_string(&self, rel: &str) -> std::io::Result<String> {
        Ok(String::from_utf8_lossy(&self.read(rel)?).into_owned())
    }

    /// `read` for a file the plugin can't do without: the error is a message naming it.
    pub fn require(&self, rel: &str) -> diagnostics::Result<Vec<u8>> {
        self.read(rel)
            .map_err(|e| Error::msg(format!("{}: {e}", path::join2(&self.root, rel))))
    }

    /// `read_string` with `require`'s error.
    pub fn require_string(&self, rel: &str) -> diagnostics::Result<String> {
        Ok(String::from_utf8_lossy(&self.require(rel)?).into_owned())
    }

    /// Every file under a plugin directory, relative to `root`, in sorted order.
    pub fn list(&self, rel_dir: &str) -> Vec<String> {
        walk_files(&self.root, &path::join2(&self.root, rel_dir))
    }
}

/// A loaded marketplace manifest and its directory.
#[derive(Debug, Clone)]
pub struct FetchedMarketplace {
    pub marketplace: Value,
    pub root: String,
}

fn walk_files(root: &str, dir: &str) -> Vec<String> {
    if !std::path::Path::new(dir).is_dir() {
        return Vec::new();
    }
    let mut names: Vec<String> = fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    let mut out = Vec::new();
    for name in names {
        let abs = path::join2(dir, &name);
        if std::path::Path::new(&abs).is_dir() {
            out.extend(walk_files(root, &abs));
        } else {
            out.push(path::relative(root, &abs));
        }
    }
    out
}

/// Give components without their own `targets` the plugin's. A passthrough names its
/// one target.
fn with_default_targets(plugin: Plugin) -> Plugin {
    let Some(targets) = plugin.targets.clone() else {
        return plugin;
    };
    let components = plugin
        .components
        .into_iter()
        .map(|c| {
            if c.kind() == "passthrough" || c.0.contains_key("targets") {
                c
            } else {
                let mut map = c.0;
                map.insert(
                    "targets".into(),
                    Value::Array(targets.iter().cloned().map(Value::String).collect()),
                );
                Component(map)
            }
        })
        .collect();
    Plugin {
        components,
        ..plugin
    }
}

const MANIFEST_NAMES: &[&str] = &["weft.yaml", "weft.yml", "weft.json5", "weft.json"];
const MARKETPLACE_NAMES: &[&str] = &[
    "marketplace.yaml",
    "marketplace.yml",
    "marketplace.json5",
    "marketplace.json",
];

fn find_manifest(dir: &str, names: &[&str]) -> Option<String> {
    names
        .iter()
        .map(|n| path::join2(dir, n))
        .find(|p| std::path::Path::new(p).exists())
}

/// Whether `dir` holds a weft plugin manifest.
pub fn has_plugin_manifest(dir: &str) -> bool {
    find_manifest(dir, MANIFEST_NAMES).is_some()
}

/// Load and validate the plugin manifest in `dir`, expanding glob component paths.
pub fn load_plugin_dir(dir: &str) -> Result<FetchedPlugin, Vec<ParseIssue>> {
    let Some(manifest_path) = find_manifest(dir, MANIFEST_NAMES) else {
        return Err(vec![ParseIssue {
            path: dir.to_string(),
            message: format!(
                "no plugin manifest found (one of: {})",
                MANIFEST_NAMES.join(", ")
            ),
        }]);
    };
    let text = read_manifest(&manifest_path)?;
    let plugin = schema::load_plugin(&text, &manifest_path)?;
    let (plugin, issues) = expand_globs(with_default_targets(plugin), dir);
    if !issues.is_empty() {
        return Err(issues);
    }
    Ok(FetchedPlugin {
        plugin,
        root: dir.to_string(),
    })
}

fn read_manifest(path: &str) -> Result<String, Vec<ParseIssue>> {
    fs::read(path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .map_err(|e| {
            vec![ParseIssue {
                path: path.to_string(),
                message: e.to_string(),
            }]
        })
}

/// Whether `dir` holds a marketplace (a catalog of plugins) rather than a plugin.
pub fn has_marketplace_manifest(dir: &str) -> bool {
    find_manifest(dir, MARKETPLACE_NAMES).is_some()
}

/// Load and validate the marketplace manifest in `dir`.
pub fn load_marketplace_dir(dir: &str) -> Result<FetchedMarketplace, Vec<ParseIssue>> {
    let Some(manifest_path) = find_manifest(dir, MARKETPLACE_NAMES) else {
        return Err(vec![ParseIssue {
            path: dir.to_string(),
            message: format!(
                "no marketplace manifest found (one of: {})",
                MARKETPLACE_NAMES.join(", ")
            ),
        }]);
    };
    let text = read_manifest(&manifest_path)?;
    let marketplace = schema::load_manifest(&defs::MARKETPLACE, &text, &manifest_path)?;
    Ok(FetchedMarketplace {
        marketplace,
        root: dir.to_string(),
    })
}
