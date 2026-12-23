//! Where compiled artifacts land, with content hashes: a build's output tree, or a
//! scope's install directories.

use crate::core::compile::{CompileResult, TargetOutput, synth_marketplace};
use crate::core::fsx;
use crate::kit::{ArtifactKind, HarnessAdapter, ResolvedMarketplace};
use crate::path;

/// sha256 of compiled output, hex.
pub fn sha256(contents: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(contents)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// An artifact's destination and hash, with its contents until written.
#[derive(Debug, Clone)]
pub struct PlannedWrite {
    pub target: String,
    /// Relative to the per-target output base.
    pub rel_path: String,
    pub abs: String,
    pub hash: String,
    pub kind: ArtifactKind,
    pub contents: Vec<u8>,
    pub executable: bool,
}

/// One plugin's artifacts under `<base>/plugins/<plugin>/` (or `<base>/` for a flat
/// adapter). Their contents move into the plan, so a build holds each file once.
pub fn plan_plugin_artifacts(
    target: &mut TargetOutput,
    base: &str,
    plugin_name: &str,
) -> Vec<PlannedWrite> {
    let flat = target.adapter.flat();
    let name = target.target;
    target
        .artifacts
        .iter_mut()
        .map(|t| {
            let rel = if flat {
                t.artifact.rel_path.clone()
            } else {
                path::join(&["plugins", plugin_name, &t.artifact.rel_path])
            };
            PlannedWrite {
                target: name.to_string(),
                abs: path::join2(base, &rel),
                rel_path: rel,
                hash: sha256(&t.artifact.contents),
                kind: t.artifact.kind,
                contents: std::mem::take(&mut t.artifact.contents),
                executable: t.artifact.executable,
            }
        })
        .collect()
}

/// A harness's native catalog at `<base>/`.
pub fn plan_catalog(
    adapter: &dyn HarnessAdapter,
    marketplace: &ResolvedMarketplace,
    base: &str,
) -> Vec<PlannedWrite> {
    adapter
        .emit_catalog(marketplace)
        .into_iter()
        .map(|a| PlannedWrite {
            target: adapter.target().to_string(),
            abs: path::join2(base, &a.rel_path),
            hash: sha256(&a.contents),
            rel_path: a.rel_path,
            kind: a.kind,
            contents: a.contents,
            executable: a.executable,
        })
        .collect()
}

/// `weft build` for one plugin: each target's plugin tree under `<out>/<target>/`
/// with a one-entry catalog; `bare` writes straight to `<out>`.
pub fn plan_build(result: &mut CompileResult, out_dir: &str, bare: bool) -> Vec<PlannedWrite> {
    let plugin = &result.fb.plugin;
    let marketplace = synth_marketplace(plugin);
    let mut planned = Vec::new();
    for t in &mut result.targets {
        let base = if bare {
            out_dir.to_string()
        } else {
            path::join2(out_dir, t.target)
        };
        planned.extend(plan_plugin_artifacts(t, &base, &plugin.name));
        planned.extend(plan_catalog(t.adapter, &marketplace, &base));
    }
    planned
}

/// Relative paths two targets would write with different content in one `--out`.
pub fn find_conflicts(planned: &[PlannedWrite]) -> Vec<String> {
    let mut seen: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    let mut conflicts: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for p in planned {
        match seen.get(p.abs.as_str()) {
            None => {
                seen.insert(&p.abs, &p.hash);
            }
            Some(hash) if *hash != p.hash => {
                conflicts.insert(p.rel_path.clone());
            }
            Some(_) => {}
        }
    }
    conflicts.into_iter().collect()
}

pub fn write_planned(planned: &[PlannedWrite]) -> std::io::Result<()> {
    for p in planned {
        fsx::write_mode(&p.abs, &p.contents, p.executable)?;
    }
    Ok(())
}

/// How on-disk output differs from a fresh compile (`weft build --check`). Orphans
/// (files a previous build wrote that this one wouldn't) aren't detected.
#[derive(Debug, Clone, PartialEq)]
pub struct DriftReport {
    pub missing: Vec<String>,
    pub stale: Vec<String>,
    pub checked: usize,
}

impl DriftReport {
    pub fn clean(&self) -> bool {
        self.missing.is_empty() && self.stale.is_empty()
    }
}
