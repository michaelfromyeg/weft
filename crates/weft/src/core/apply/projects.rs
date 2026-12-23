//! Components limited to some projects (`projects:` on a skill, agent or command).
//! A user-scope apply places them in each checkout of those projects, git worktrees
//! included, where the harness reads a project's own skills, agents and commands.
//! Nothing goes in the user's config, so they don't load anywhere else.
//!
//! What is placed is kept out of git by a `.gitignore` beside it: a skill's directory
//! gets its own (`*`), an agent or command file gets a line in its directory's. Not
//! `.git/info/exclude`: a repository that commits its skills un-ignores them in its
//! `.gitignore` (`!.agents/skills/**`), which outranks the exclude file, while a
//! deeper `.gitignore` outranks both.

use std::collections::{BTreeMap, BTreeSet};
use std::process::{Command, Stdio};
use std::rc::Rc;

use serde_json::Value;

use super::plan::real_location;
use super::resolve_path;
use crate::kit::config::{ConfigFormat, Owned, PlaceResult, Placement, skip};
use crate::path;

/// One working tree of a project.
#[derive(Debug)]
pub(super) struct Checkout {
    pub(super) root: String,
    /// Every path git tracks here, relative to `root`.
    tracked: BTreeSet<String>,
}

impl Checkout {
    /// None when git can't say what it tracks: weft couldn't tell a committed file from
    /// its own, and would overwrite it.
    fn open(root: String) -> Option<Self> {
        let listing = git(&root, &["ls-files", "-z"])?;
        let tracked = listing.split_terminator('\0').map(String::from).collect();
        Some(Checkout { root, tracked })
    }

    /// Whether git tracks `rel`, or anything in it when it is a directory.
    fn tracks(&self, rel: &str) -> bool {
        let inside = format!("{rel}/");
        self.tracked.contains(rel)
            || self
                .tracked
                .range(inside.clone()..)
                .next()
                .is_some_and(|p| p.starts_with(&inside))
    }
}

/// The checkouts of every project looked up in one apply. Components often share
/// projects, so each project's git questions are asked once.
#[derive(Default)]
pub(super) struct ProjectCheckouts {
    /// By project directory; none when it isn't a git checkout.
    found: BTreeMap<String, Option<Vec<Rc<Checkout>>>>,
}

impl ProjectCheckouts {
    /// Every checkout of each project in `projects` (`~/` is the home directory), and a
    /// problem for each project that is on this machine but isn't a git checkout. A
    /// project that isn't here is skipped quietly: one plugin is applied on machines that
    /// have it and machines that don't.
    pub(super) fn of(
        &mut self,
        projects: &[String],
        home: &str,
    ) -> (Vec<Rc<Checkout>>, Vec<String>) {
        let mut checkouts: Vec<Rc<Checkout>> = Vec::new();
        let mut problems = Vec::new();
        for project in projects {
            let dir = match project.strip_prefix("~/") {
                Some(rest) => path::join2(home, rest),
                None => project.clone(),
            };
            if !std::path::Path::new(&dir).is_dir() {
                continue;
            }
            let found = self
                .found
                .entry(dir)
                .or_insert_with_key(|dir| open_checkouts(dir));
            let Some(found) = found else {
                problems.push(format!("projects: {project} isn't a git checkout"));
                continue;
            };
            for checkout in found {
                if !checkouts.iter().any(|c| c.root == checkout.root) {
                    checkouts.push(Rc::clone(checkout));
                }
            }
        }
        (checkouts, problems)
    }
}

/// Every checkout of the project at `dir`, or none when it isn't a git checkout.
fn open_checkouts(dir: &str) -> Option<Vec<Rc<Checkout>>> {
    let listing = git(dir, &["worktree", "list", "--porcelain"])?;
    worktrees(&listing)
        .iter()
        .map(|root| Checkout::open(real_location(root)).map(Rc::new))
        .collect()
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

/// One adapter's project-scope placements for a component in `checkout` (`results`,
/// relative to it), made absolute at their real location (a `.claude/skills` that
/// links to `.agents/skills` lands where the link points), with the `.gitignore` that
/// keeps them out of git. A file git tracks there is never overwritten, and a component
/// that can't be kept out of git isn't placed.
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
        if checkout.tracks(&rel) {
            out.push(skip(format!(
                "{rel} is committed in {}; weft won't overwrite it",
                checkout.root
            )));
            continue;
        }
        files.push(rel);
        out.push(PlaceResult::Place(Placement { path: real, ..p }));
    }
    let Some(ignored) = excluded_path(kind, &files) else {
        return out;
    };
    let in_root = |rel: &str| path::join2(&checkout.root, rel);
    let (gitignore, keep_out) = if kind == "skill" {
        let gitignore = format!("{ignored}/.gitignore");
        let own = Placement::file(in_root(&gitignore), "*\n");
        (gitignore, vec![own])
    } else {
        let dir = path::dirname(&ignored);
        let gitignore = if dir.is_empty() || dir == "." {
            ".gitignore".to_string()
        } else {
            format!("{dir}/.gitignore")
        };
        let line = |l: String| {
            Placement::element(
                in_root(&gitignore),
                ConfigFormat::Lines,
                Vec::new(),
                Value::String(l),
            )
        };
        let lines = vec![
            line(format!("/{}", path::basename(&ignored))),
            line("/.gitignore".to_string()),
        ];
        (gitignore, lines)
    };
    if checkout.tracks(&gitignore) {
        out.retain(|r| !matches!(r, PlaceResult::Place(_)));
        out.push(skip(format!(
            "{gitignore} is committed in {}, so weft can't keep {ignored} out of git",
            checkout.root
        )));
        return out;
    }
    out.extend(keep_out.into_iter().map(PlaceResult::Place));
    out
}

/// What to keep out of git for a component's placed files (relative to the checkout):
/// a skill's directory, or an agent's or command's file.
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
    use crate::core::fsx;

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

    fn checkout_tracking(paths: &[&str]) -> Checkout {
        Checkout {
            root: "/repo".to_string(),
            tracked: strings(paths).into_iter().collect(),
        }
    }

    #[test]
    fn a_directory_with_a_committed_file_is_tracked() {
        let checkout = checkout_tracking(&[".agents/skills/review/SKILL.md"]);
        assert!(checkout.tracks(".agents/skills/review"));
    }

    #[test]
    fn a_directory_beside_one_with_the_same_prefix_is_not_tracked() {
        let checkout = checkout_tracking(&[
            ".agents/skills/review-2/SKILL.md",
            ".agents/skills/reviewer/SKILL.md",
        ]);
        assert!(!checkout.tracks(".agents/skills/review"));
    }

    #[test]
    fn opening_a_checkout_reads_what_git_tracks() {
        let root = fsx::mkdtemp(&path::join2(&fsx::tmpdir(), "weft-checkout-test-")).unwrap();
        fsx::write(&path::join2(&root, "docs/caf\u{e9} notes.md"), b"x").unwrap();
        fsx::write(&path::join2(&root, "loose.md"), b"x").unwrap();
        git(&root, &["init", "-q"]).unwrap();
        git(&root, &["add", "docs"]).unwrap();

        let checkout = Checkout::open(root.clone()).unwrap();

        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            checkout.tracked,
            BTreeSet::from(["docs/caf\u{e9} notes.md".to_string()])
        );
    }

    #[test]
    fn a_checkout_whose_index_git_cant_read_doesnt_open() {
        let root = fsx::mkdtemp(&path::join2(&fsx::tmpdir(), "weft-checkout-test-")).unwrap();
        git(&root, &["init", "-q"]).unwrap();
        fsx::write(&path::join2(&root, ".git/index"), b"not an index").unwrap();

        let checkout = Checkout::open(root.clone());

        std::fs::remove_dir_all(&root).unwrap();
        assert!(checkout.is_none());
    }

    #[test]
    fn lists_each_worktree_on_disk_once() {
        let listing = "worktree /\nHEAD abc\nbranch refs/heads/main\n\nworktree /nonexistent/x\nHEAD def\ndetached\n\nbare\n";
        assert_eq!(worktrees(listing), strings(&["/"]));
    }
}
