//! Components limited to some projects (`projects:` on a skill, agent or command).
//! A user-scope apply places them in each checkout of those projects, git worktrees
//! included, where the harness reads a project's own skills, agents and commands, and
//! keeps them out of git with a line in the repository's `info/exclude`, which every
//! worktree shares. Nothing goes in the user's config, so they don't load anywhere else.

use std::process::{Command, Stdio};

use serde_json::Value;

use super::plan::real_location;
use super::resolve_path;
use crate::kit::config::{ConfigFormat, Owned, PlaceResult, Placement, skip};
use crate::path;

/// One working tree of a project: where to place, and the exclude file that keeps
/// what is placed there out of git.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Checkout {
    pub(super) root: String,
    exclude: String,
}

/// Every checkout of each project in `projects` (`~/` is the home directory), and a
/// problem for each project that is on this machine but isn't a git checkout. A project
/// that isn't here is skipped quietly: one plugin is applied on machines that have it and
/// machines that don't.
pub(super) fn checkouts(projects: &[String], home: &str) -> (Vec<Checkout>, Vec<String>) {
    let mut found: Vec<Checkout> = Vec::new();
    let mut problems = Vec::new();
    for project in projects {
        let dir = match project.strip_prefix("~/") {
            Some(rest) => path::join2(home, rest),
            None => project.clone(),
        };
        if !std::path::Path::new(&dir).is_dir() {
            continue;
        }
        let Some(listing) = git(&dir, &["worktree", "list", "--porcelain"]) else {
            problems.push(format!("projects: {project} isn't a git checkout"));
            continue;
        };
        for root in worktrees(&listing) {
            let root = real_location(&root);
            let Some(common) = git(
                &root,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            ) else {
                continue;
            };
            let checkout = Checkout {
                exclude: path::join(&[&real_location(common.trim()), "info", "exclude"]),
                root,
            };
            if !found.contains(&checkout) {
                found.push(checkout);
            }
        }
    }
    (found, problems)
}

/// The working trees `git worktree list --porcelain` lists that are on disk.
fn worktrees(listing: &str) -> Vec<String> {
    listing
        .split("\n\n")
        .filter(|block| !block.lines().any(|l| l == "bare"))
        .filter_map(|block| block.lines().find_map(|l| l.strip_prefix("worktree ")))
        .filter(|root| std::path::Path::new(root).is_dir())
        .map(String::from)
        .collect()
}

fn git(dir: &str, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Whether git tracks `rel` in the checkout at `root`.
fn is_tracked(root: &str, rel: &str) -> bool {
    git(root, &["ls-files", "--error-unmatch", "--", rel]).is_some()
}

/// One adapter's project-scope placements for a component in `checkout` (`results`,
/// relative to it), made absolute at their real location (a `.claude/skills` that
/// links to `.agents/skills` lands where the link points), with the exclude line that
/// keeps them out of git. A file git tracks there is never overwritten.
pub(super) fn place_in_checkout(
    checkout: &Checkout,
    kind: &str,
    results: Vec<PlaceResult>,
) -> Vec<PlaceResult> {
    let mut out = Vec::new();
    let mut files = Vec::new();
    for r in results {
        let PlaceResult::Place(p) = r else {
            out.push(r);
            continue;
        };
        if !matches!(p.owned, Owned::File { .. } | Owned::Link { .. }) {
            out.push(skip(format!(
                "{}: only files can be placed in a project from the user scope",
                p.path
            )));
            continue;
        }
        let full = resolve_path(&checkout.root, &p.path);
        let real = path::join2(
            &real_location(&path::dirname(&full)),
            &path::basename(&full),
        );
        let rel = path::relative(&checkout.root, &real);
        if rel == ".." || rel.starts_with("../") {
            out.push(skip(format!("{}: lands outside {}", p.path, checkout.root)));
            continue;
        }
        if is_tracked(&checkout.root, &rel) {
            out.push(skip(format!(
                "{rel} is committed in {}; weft won't overwrite it",
                checkout.root
            )));
            continue;
        }
        files.push(rel);
        out.push(PlaceResult::Place(Placement { path: real, ..p }));
    }
    if let Some(ignored) = excluded_path(kind, &files) {
        out.push(PlaceResult::Place(Placement::element(
            checkout.exclude.clone(),
            ConfigFormat::Lines,
            Vec::new(),
            Value::String(format!("/{ignored}")),
        )));
    }
    out
}

/// What to exclude for a component's placed files (relative to the checkout): a
/// skill's directory, or an agent's or command's file.
fn excluded_path(kind: &str, files: &[String]) -> Option<String> {
    let first = files.first()?;
    if kind != "skill" && files.len() == 1 {
        return Some(first.clone());
    }
    let first_dir = path::dirname(first);
    let mut common: Vec<&str> = first_dir.split('/').collect();
    for f in &files[1..] {
        let dir = path::dirname(f);
        let parts: Vec<&str> = dir.split('/').collect();
        let same = common
            .iter()
            .zip(&parts)
            .take_while(|(a, b)| a == b)
            .count();
        common.truncate(same);
    }
    let joined = common.join("/");
    (!joined.is_empty() && joined != ".").then_some(joined)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn excludes_a_skills_directory() {
        let files = strings(&[
            ".agents/skills/review/SKILL.md",
            ".agents/skills/review/scripts/x.py",
        ]);
        assert_eq!(
            excluded_path("skill", &files),
            Some(".agents/skills/review".to_string())
        );
    }

    #[test]
    fn excludes_a_single_file_skills_directory() {
        let files = strings(&[".agents/skills/review/SKILL.md"]);
        assert_eq!(
            excluded_path("skill", &files),
            Some(".agents/skills/review".to_string())
        );
    }

    #[test]
    fn excludes_an_agents_file() {
        let files = strings(&[".claude/agents/reviewer.md"]);
        assert_eq!(
            excluded_path("agent", &files),
            Some(".claude/agents/reviewer.md".to_string())
        );
    }

    #[test]
    fn lists_each_worktree_on_disk_once() {
        let listing = "worktree /\nHEAD abc\nbranch refs/heads/main\n\nworktree /nonexistent/x\nHEAD def\ndetached\n\nbare\n";
        assert_eq!(worktrees(listing), strings(&["/"]));
    }
}
