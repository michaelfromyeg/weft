//! `weft eval`: run a plugin's evals, or compare them against an older version.

use super::{exit, log, parse_list, report};
use crate::adapters;
use crate::core::diagnostics::{Error, Result};
use crate::path;

/// The "before" side of a vibes comparison: an existing path is used as the older
/// plugin dir; anything else is a git ref, checked out into a throwaway worktree.
struct CompareDir {
    dir: String,
    /// (repo root, worktree) to remove afterwards.
    worktree: Option<(String, String)>,
}

/// `git <args>` with stderr discarded, failing the way `execFileSync` reported it.
fn git_output(args: &[&str]) -> Result<String> {
    let output = std::process::Command::new("git")
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    match output {
        Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
        _ => Err(Error::msg(format!(
            "Command failed: git {}",
            args.join(" ")
        ))),
    }
}

fn resolve_compare_dir(reference: &str, current_dir: &str) -> Result<CompareDir> {
    if crate::core::fsx::exists(reference) {
        return Ok(CompareDir {
            dir: reference.to_string(),
            worktree: None,
        });
    }
    let repo_root = crate::js::trim(&git_output(&[
        "-C",
        current_dir,
        "rev-parse",
        "--show-toplevel",
    ])?)
    .to_string();
    let rel = path::relative(&repo_root, &path::resolve1(current_dir));
    let wt = crate::core::fsx::mkdtemp(&path::join2(
        &crate::core::fsx::tmpdir(),
        "weft-compare-wt-",
    ))
    .map_err(|e| Error::msg(e.to_string()))?;
    // Owned before `git worktree add` runs, so its temp dir is removed even if that fails.
    let compare_dir = CompareDir {
        dir: path::join2(&wt, &rel),
        worktree: Some((repo_root, wt)),
    };
    let (repo_root, wt) = compare_dir.worktree.as_ref().unwrap();
    git_output(&[
        "-C", repo_root, "worktree", "add", "--detach", wt, reference,
    ])?;
    Ok(compare_dir)
}

impl Drop for CompareDir {
    fn drop(&mut self) {
        if let Some((repo_root, wt)) = &self.worktree {
            let _ = git_output(&["-C", repo_root, "worktree", "remove", "--force", wt]);
            let _ = std::fs::remove_dir_all(wt);
        }
    }
}

pub(super) fn eval(
    dir: &str,
    component: Option<&str>,
    harness: Option<&str>,
    compare: Option<&str>,
) -> Result<()> {
    use crate::eval::{EvalFile, RunEvalOptions, compare_versions, discover_evals, run_eval};
    let registry = adapters::registry();
    let component = component.filter(|c| !c.is_empty());
    let all = discover_evals(dir)?;
    if let Some(c) = component
        && !all.is_empty()
        && !all.iter().any(|d| d.component_leaf == c)
    {
        let names: Vec<&str> = all.iter().map(|d| d.component_leaf.as_str()).collect();
        log::error(&format!(
            "no component \"{c}\" with evals; components with evals: {}",
            names.join(", ")
        ));
        exit(1);
    }
    let discovered: Vec<_> = all
        .into_iter()
        .filter(|d| component.is_none_or(|c| d.component_leaf == c))
        .collect();
    if discovered.is_empty() {
        log::info("No evals found (a component adds them with an `evals:` file).");
        return Ok(());
    }
    let only_harness = parse_list(harness);
    let filter_harnesses = |ef: &EvalFile| match &only_harness {
        Some(only) => EvalFile {
            harnesses: ef
                .harnesses
                .iter()
                .filter(|h| only.contains(h))
                .cloned()
                .collect(),
            ..ef.clone()
        },
        None => ef.clone(),
    };

    // Vibes A/B: each case's before (a git ref or dir) vs after (the working tree).
    if let Some(reference) = compare.filter(|c| !c.is_empty()) {
        let before = resolve_compare_dir(reference, dir)?;
        return discovered.iter().try_for_each(|d| {
            let reports = compare_versions(
                &filter_harnesses(&d.eval_file),
                &d.component_leaf,
                &before.dir,
                dir,
                &registry,
            )?;
            report::print_comparison(&d.component_leaf, reference, &reports);
            Ok(())
        });
    }

    let mut any_fail = false;
    for d in &discovered {
        let report = run_eval(&RunEvalOptions {
            eval_file: &filter_harnesses(&d.eval_file),
            plugin_dir: dir,
            component_leaf: &d.component_leaf,
            component_kind: d.component_kind,
            registry: &registry,
            snapshot_baselines: false,
        })?;
        report::print_eval_report(&report);
        any_fail |= report.any_tested_failure();
    }
    if any_fail {
        exit(1);
    }
    Ok(())
}
