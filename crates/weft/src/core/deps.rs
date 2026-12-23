//! A plugin's `depends` (spec §9.1 step 2): each dependency, and each of theirs, is
//! fetched, and its selected components are vendored into a merged copy of the plugin
//! under `_deps/<name>/`. A dependency's whole tree is copied so shared assets travel.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::core::diagnostics::{Error, Result};
use crate::core::fsx;
use crate::core::loader::FetchedPlugin;
use crate::core::resolve::resolve_plugin_ref;
use crate::path;

/// One dependency vendored into a plugin, as `weft.lock` records it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DependencyRecord {
    pub id: String,
    pub range: String,
    #[serde(rename = "resolvedSha")]
    pub resolved_sha: String,
}

fn not_git(src: &str) -> bool {
    static GIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/\.git(/|$)").unwrap());
    !GIT.is_match(src)
}

/// One plugin in the dependency graph, reached through some chain of `depends`.
struct Node {
    fb: FetchedPlugin,
    /// The leaves its dependents selected; none means all of them.
    want: Option<Vec<String>>,
    record: DependencyRecord,
}

/// Fetch `source` and everything it depends on, depth first. `stack` is the chain of
/// plugin ids from the root, for cycle detection; a plugin reached twice (a diamond) is
/// included once, with the union of what its dependents selected.
fn visit(
    dep: &crate::schema::Dependency,
    from_root: &str,
    stack: &mut Vec<String>,
    nodes: &mut Vec<Node>,
) -> Result<()> {
    let resolved = resolve_plugin_ref(&dep.plugin, from_root)?;
    let id = resolved.fb.plugin.id();
    if stack.contains(&id) {
        let mut cycle = stack.clone();
        cycle.push(id);
        return Err(Error::msg(format!(
            "dependency cycle: {}",
            cycle.join(" -> ")
        )));
    }
    if let Some(want) = &dep.components {
        let missing: Vec<&str> = want
            .iter()
            .filter(|leaf| {
                !resolved
                    .fb
                    .plugin
                    .components
                    .iter()
                    .any(|c| &c.leaf_name() == *leaf)
            })
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            return Err(Error::msg(format!(
                "dependency {id} has no component(s): {}",
                missing.join(", ")
            )));
        }
    }
    if let Some(node) = nodes.iter_mut().find(|n| n.record.id == id) {
        node.want = match (node.want.take(), &dep.components) {
            (Some(mut have), Some(more)) => {
                for leaf in more {
                    if !have.contains(leaf) {
                        have.push(leaf.clone());
                    }
                }
                Some(have)
            }
            _ => None,
        };
        return Ok(());
    }
    nodes.push(Node {
        want: dep.components.clone(),
        record: DependencyRecord {
            id: id.clone(),
            range: dep.version.clone().unwrap_or_else(|| "*".into()),
            resolved_sha: resolved.sha.clone(),
        },
        fb: resolved.fb.clone(),
    });
    stack.push(id);
    for inner in resolved.fb.plugin.depends.clone().unwrap_or_default() {
        visit(&inner, &resolved.fb.root, stack, nodes)?;
    }
    stack.pop();
    Ok(())
}

/// The plugin with its dependencies' components merged in, transitively (or the
/// plugin itself when it has none). Each dependency is vendored once, under
/// `_deps/<name>/`.
pub fn resolve_dependencies(fb: FetchedPlugin) -> Result<(FetchedPlugin, Vec<DependencyRecord>)> {
    let depends = fb.plugin.depends.clone().unwrap_or_default();
    if depends.is_empty() {
        return Ok((fb, Vec::new()));
    }
    let mut nodes = Vec::new();
    let mut stack = vec![fb.plugin.id()];
    for dep in &depends {
        visit(dep, &fb.root, &mut stack, &mut nodes)?;
    }

    let merged = fsx::scratch_dir(&path::join2(&fsx::tmpdir(), "weft-merged-"))?;
    fsx::copy_tree(&fb.root, &merged, &not_git)?;
    let mut components = fb.plugin.components.clone();
    for node in &nodes {
        let dest = path::join2("_deps", &node.fb.plugin.name);
        fsx::copy_tree(&node.fb.root, &path::join2(&merged, &dest), &not_git)?;
        for c in &node.fb.plugin.components {
            if node
                .want
                .as_ref()
                .is_none_or(|want| want.contains(&c.leaf_name()))
            {
                components.push(c.with_ref(&path::join2(&dest, c.reference())));
            }
        }
    }
    let mut plugin = fb.plugin;
    plugin.components = components;
    Ok((
        FetchedPlugin {
            plugin,
            root: merged,
        },
        nodes.into_iter().map(|n| n.record).collect(),
    ))
}
