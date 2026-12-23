//! Planning helpers for `apply`: which components to place, where their sources really
//! live, and checks that fail before anything is written.

use std::collections::BTreeSet;
use std::fs;
use std::process::{Command, Stdio};

use super::VersionSkip;
use super::ledger::placement_id;
use crate::core::compile::ResolvedComponent;
use crate::core::diagnostics::{Diagnostic, Error, Result};
use crate::core::harness::HarnessCheck;
use crate::core::loader::FetchedPlugin;
use crate::js::deep_equal;
use crate::kit::config::{Owned, Placement};
use crate::path;

/// Where a path really is once symlinks are followed: the real path of its nearest
/// existing ancestor joined with the rest, so it works for paths that don't exist yet.
pub(super) fn real_location(p: &str) -> String {
    let mut rest: Vec<String> = Vec::new();
    let mut current = p.to_string();
    while !std::path::Path::new(&current).exists() {
        let parent = path::dirname(&current);
        if parent == current {
            return p.to_string();
        }
        rest.insert(0, path::basename(&current));
        current = parent;
    }
    let real = fs::canonicalize(&current).map_or(current, |r| r.display().to_string());
    let mut parts = vec![real];
    parts.extend(rest);
    path::join(&parts)
}

pub(super) fn is_within(p: &str, dir: &str) -> bool {
    p == dir || p.starts_with(&format!("{dir}/"))
}

/// Real paths of every file the plugin's components are built from.
pub(super) fn source_files(fb: &FetchedPlugin, resolved: &[ResolvedComponent]) -> BTreeSet<String> {
    let mut paths = BTreeSet::new();
    for rc in resolved {
        let reference = rc.component.reference();
        let abs = path::join2(&fb.root, reference);
        let p = std::path::Path::new(&abs);
        if !p.exists() {
            continue;
        }
        if p.is_dir() {
            for rel in fb.list(reference) {
                paths.insert(real_location(&path::join2(&fb.root, &rel)));
            }
        } else {
            paths.insert(real_location(&abs));
        }
    }
    paths
}

/// Whether git ignores `p` in the checkout `base` is in (a tracked file isn't).
pub(super) fn is_git_ignored(p: &str, base: &str) -> bool {
    Command::new("git")
        .args(["check-ignore", "-q", p])
        .current_dir(base)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

pub(super) fn fail_on_version_problems(
    harnesses: &[HarnessCheck],
    skips: &[VersionSkip],
) -> Result<()> {
    let mut problems: Vec<Diagnostic> = harnesses
        .iter()
        .filter(|h| h.satisfied == Some(false))
        .map(|h| {
            Diagnostic::error(
                &h.target,
                format!(
                    "{} {} is outside the range weft has verified ({})",
                    h.name,
                    h.version.as_deref().unwrap_or("null"),
                    h.range
                ),
            )
        })
        .collect();
    problems.extend(skips.iter().map(|s| {
        Diagnostic::error(
            &s.path,
            format!(
                "{} needs {} {} or newer; {} is installed",
                s.component, s.target, s.needs, s.have
            ),
        )
    }));
    if problems.is_empty() {
        Ok(())
    } else {
        Err(Error::compile("harness versions (--strict)", problems))
    }
}

/// The components `only` names. A name passed now must exist; a remembered one the
/// plugin has since dropped is ignored.
pub(super) fn select_components(
    resolved: &[ResolvedComponent],
    only: Option<&[String]>,
    explicit: bool,
) -> Result<Vec<ResolvedComponent>> {
    let Some(only) = only else {
        return Ok(resolved.to_vec());
    };
    let unknown: Vec<&str> = only
        .iter()
        .filter(|leaf| !resolved.iter().any(|r| &r.leaf == *leaf))
        .map(String::as_str)
        .collect();
    if explicit && !unknown.is_empty() {
        let available: Vec<&str> = resolved.iter().map(|r| r.leaf.as_str()).collect();
        return Err(Error::compile(
            "unknown component",
            vec![Diagnostic::error(
                "only",
                format!(
                    "no component named {}; available: {}",
                    unknown.join(", "),
                    available.join(", ")
                ),
            )],
        ));
    }
    Ok(resolved
        .iter()
        .filter(|r| only.contains(&r.leaf))
        .cloned()
        .collect())
}

pub(super) fn describe(p: &Placement) -> String {
    match &p.owned {
        Owned::Entry { key, .. } | Owned::Element { key, .. } => {
            format!("{} {}", p.path, key.join("."))
        }
        _ => p.path.clone(),
    }
}

/// Identical placements from two targets collapse to one; conflicting ones (same
/// file or key, different content) fail before anything is written.
pub(super) fn unique_placements(placements: Vec<Placement>) -> Result<Vec<Placement>> {
    let mut unique: Vec<(String, Placement)> = Vec::new();
    let mut conflicts = Vec::new();
    for p in placements {
        let id = placement_id(&p);
        match unique.iter().find(|(i, _)| *i == id) {
            None => unique.push((id, p)),
            Some((_, prev)) if !same_placement(prev, &p) => conflicts.push(Diagnostic::error(
                &p.path,
                format!("two targets place different content at {}", describe(&p)),
            )),
            Some(_) => {}
        }
    }
    if !conflicts.is_empty() {
        return Err(Error::compile("conflicting placements", conflicts));
    }
    Ok(unique.into_iter().map(|(_, p)| p).collect())
}

fn same_placement(a: &Placement, b: &Placement) -> bool {
    match (&a.owned, &b.owned) {
        (Owned::File { contents: x, .. }, Owned::File { contents: y, .. }) => x == y,
        (Owned::Link { source: x }, Owned::Link { source: y }) => x == y,
        (
            Owned::Entry { value: x, .. } | Owned::Element { value: x, .. },
            Owned::Entry { value: y, .. } | Owned::Element { value: y, .. },
        ) => deep_equal(x, y),
        _ => false,
    }
}
