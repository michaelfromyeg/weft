//! Where compiled artifacts land, with content hashes: a build's output tree, or a
//! scope's install directories.

use std::fs;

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
/// adapter).
pub fn plan_plugin_artifacts(
    target: &TargetOutput,
    base: &str,
    plugin_name: &str,
) -> Vec<PlannedWrite> {
    target
        .artifacts
        .iter()
        .map(|t| {
            let rel = if target.adapter.flat() {
                t.artifact.rel_path.clone()
            } else {
                path::join(&["plugins", plugin_name, &t.artifact.rel_path])
            };
            PlannedWrite {
                target: target.target.to_string(),
                abs: path::join2(base, &rel),
                rel_path: rel,
                hash: sha256(&t.artifact.contents),
                kind: t.artifact.kind,
                contents: t.artifact.contents.clone(),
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
pub fn plan_build(result: &CompileResult, out_dir: &str, bare: bool) -> Vec<PlannedWrite> {
    let plugin = &result.fb.plugin;
    let marketplace = synth_marketplace(plugin);
    let mut planned = Vec::new();
    for t in &result.targets {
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
    let mut seen: Vec<(&str, &str)> = Vec::new();
    let mut conflicts: Vec<String> = Vec::new();
    for p in planned {
        match seen.iter().find(|(abs, _)| *abs == p.abs) {
            None => seen.push((&p.abs, &p.hash)),
            Some((_, hash)) if *hash != p.hash => {
                if !conflicts.contains(&p.rel_path) {
                    conflicts.push(p.rel_path.clone());
                }
            }
            Some(_) => {}
        }
    }
    conflicts.sort();
    conflicts
}

/// Drop later writes to a path already planned (first wins). Only after
/// `find_conflicts` confirmed same-path writes are identical.
pub fn dedupe(planned: Vec<PlannedWrite>) -> Vec<PlannedWrite> {
    let mut seen = std::collections::HashSet::new();
    planned
        .into_iter()
        .filter(|p| seen.insert(p.abs.clone()))
        .collect()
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
    pub clean: bool,
    pub missing: Vec<String>,
    pub stale: Vec<String>,
    pub checked: usize,
}

pub fn diff_planned(planned: &[PlannedWrite]) -> DriftReport {
    let mut missing = Vec::new();
    let mut stale = Vec::new();
    for p in planned {
        match fs::read(&p.abs) {
            Err(_) if !fsx::exists(&p.abs) => missing.push(p.rel_path.clone()),
            Ok(bytes) if sha256(&bytes) == p.hash => {}
            _ => stale.push(p.rel_path.clone()),
        }
    }
    DriftReport {
        clean: missing.is_empty() && stale.is_empty(),
        missing,
        stale,
        checked: planned.len(),
    }
}

/// A planned install: the lockfile record and the bytes to write.
pub struct PlannedArtifact {
    pub record: crate::core::lockfile::ArtifactRecord,
    pub contents: Vec<u8>,
    pub executable: bool,
}

/// Where each target's plugin tree would land in a scope, with content hashes.
/// Executable (passthrough) artifacts are recorded disabled (spec §11).
pub fn plan_scope_artifacts(
    result: &CompileResult,
    scope: crate::kit::Scope,
    cwd: &str,
) -> Vec<PlannedArtifact> {
    let name = &result.fb.plugin.name;
    let mut planned = Vec::new();
    for t in &result.targets {
        let paths = t.adapter.detect(scope, cwd);
        let plugin_dir = if t.adapter.flat() {
            paths.plugins.clone()
        } else {
            path::join2(&paths.plugins, name)
        };
        for tagged in &t.artifacts {
            let a = &tagged.artifact;
            planned.push(PlannedArtifact {
                record: crate::core::lockfile::ArtifactRecord {
                    plugin: result.id.clone(),
                    component: tagged.component_id.clone(),
                    target: t.target.to_string(),
                    scope: scope.as_str().to_string(),
                    path: path::join2(&plugin_dir, &a.rel_path),
                    hash: sha256(&a.contents),
                    placement: "copy".into(),
                    enabled: !a.passthrough,
                },
                contents: a.contents.clone(),
                executable: a.executable,
            });
        }
    }
    planned
}
