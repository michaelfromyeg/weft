//! A plugin's `depends` (spec §9.1 step 2): each dependency is fetched, and its
//! selected components are vendored into a merged copy of the plugin under
//! `_deps/<name>/`. The whole dependency tree is copied so shared assets travel.

use std::sync::LazyLock;

use regex::Regex;

use crate::core::diagnostics::{Error, Result};
use crate::core::fsx;
use crate::core::loader::FetchedPlugin;
use crate::core::resolve::resolve_plugin_ref;
use crate::path;

#[derive(Debug, Clone, PartialEq)]
pub struct DependencyRecord {
    pub id: String,
    pub range: String,
    pub resolved_sha: String,
}

fn not_git(src: &str) -> bool {
    static GIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/\.git(/|$)").unwrap());
    !GIT.is_match(src)
}

/// The plugin with its dependencies' components merged in (or the plugin itself when
/// it has none). Only direct dependencies are resolved.
pub fn resolve_dependencies(fb: FetchedPlugin) -> Result<(FetchedPlugin, Vec<DependencyRecord>)> {
    let depends = fb.plugin.depends.clone().unwrap_or_default();
    if depends.is_empty() {
        return Ok((fb, Vec::new()));
    }
    let io = |e: std::io::Error| Error::msg(e.to_string());
    let merged = fsx::mkdtemp(&path::join2(&fsx::tmpdir(), "weft-merged-")).map_err(io)?;
    fsx::copy_tree(&fb.root, &merged, &not_git).map_err(io)?;

    let mut components = fb.plugin.components.clone();
    let mut records = Vec::new();
    let mut seen = vec![fb.plugin.id()];
    for dep in &depends {
        let resolved = resolve_plugin_ref(&dep.plugin, &fb.root)?;
        let dp = &resolved.fb.plugin;
        let dep_id = dp.id();
        if seen.contains(&dep_id) {
            return Err(Error::msg(format!("dependency cycle detected at {dep_id}")));
        }
        seen.push(dep_id.clone());
        if let Some(want) = &dep.components {
            let missing: Vec<&str> = want
                .iter()
                .filter(|leaf| !dp.components.iter().any(|c| &c.leaf_name() == *leaf))
                .map(String::as_str)
                .collect();
            if !missing.is_empty() {
                return Err(Error::msg(format!(
                    "dependency {dep_id} has no component(s): {}",
                    missing.join(", ")
                )));
            }
        }
        let dest = path::join2("_deps", &dp.name);
        fsx::copy_tree(&resolved.fb.root, &path::join2(&merged, &dest), &not_git).map_err(io)?;
        for c in &dp.components {
            if dep
                .components
                .as_ref()
                .is_none_or(|want| want.contains(&c.leaf_name()))
            {
                components.push(c.with_ref(&path::join2(&dest, c.reference())));
            }
        }
        records.push(DependencyRecord {
            id: dep_id,
            range: dep.version.clone().unwrap_or_else(|| "*".into()),
            resolved_sha: resolved.sha,
        });
    }
    let mut plugin = fb.plugin;
    plugin.components = components;
    Ok((
        FetchedPlugin {
            plugin,
            manifest_path: path::join2(&merged, "weft.yaml"),
            root: merged,
        },
        records,
    ))
}
