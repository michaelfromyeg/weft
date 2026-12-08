//! Component paths that are globs (`skill: .agents/skills/*`, `instructions:
//! "**/AGENTS.md"`), expanded into one component per match when the plugin loads.

use std::process::Command;

use globset::GlobBuilder;

use crate::path;
use crate::schema::{ParseIssue, Plugin};

/// Directories never worth searching, for a plugin outside a git checkout.
const SKIPPED_DIRS: &[&str] = &[".git", "node_modules"];

/// Expand glob component paths. Skill and MCP patterns match directories; the rest
/// match files. In a git checkout, files git ignores are never matched.
pub fn expand_globs(plugin: Plugin, root: &str) -> (Plugin, Vec<ParseIssue>) {
    let mut issues = Vec::new();
    let mut files: Option<Vec<String>> = None;
    let mut components = Vec::new();
    for (i, component) in plugin.components.iter().enumerate() {
        let pattern = component.reference().to_string();
        if !is_glob(&pattern) {
            components.push(component.clone());
            continue;
        }
        let files = files.get_or_insert_with(|| list_files(root));
        let dirs = matches!(component.kind(), "skill" | "mcp");
        let matches = match_paths(files, &pattern, dirs);
        if matches.is_empty() {
            issues.push(ParseIssue {
                path: format!("components.{i}"),
                message: format!("\"{pattern}\" matches no files"),
            });
        }
        components.extend(matches.iter().map(|m| component.with_ref(m)));
    }
    (
        Plugin {
            components,
            ..plugin
        },
        issues,
    )
}

/// Whether picomatch would treat the pattern as a glob.
fn is_glob(pattern: &str) -> bool {
    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 1,
            '*' | '?' | '[' | '{' => return true,
            '(' if i > 0 && matches!(chars[i - 1], '!' | '@' | '+') => return true,
            _ => {}
        }
        i += 1;
    }
    false
}

fn match_paths(files: &[String], pattern: &str, dirs: bool) -> Vec<String> {
    let Ok(glob) = GlobBuilder::new(pattern).literal_separator(true).build() else {
        return Vec::new();
    };
    let matcher = glob.compile_matcher();
    let mut candidates: Vec<String> = Vec::new();
    for file in files {
        if dirs {
            let mut d = path::dirname(file);
            while d != "." {
                candidates.push(d.clone());
                d = path::dirname(&d);
            }
        } else {
            candidates.push(file.clone());
        }
    }
    candidates.sort();
    candidates.dedup();
    candidates.retain(|p| matcher.is_match(p));
    candidates
}

/// Every file under `root`, relative and `/`-separated.
fn list_files(root: &str) -> Vec<String> {
    let output = Command::new("git")
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ])
        .current_dir(root)
        .stderr(std::process::Stdio::null())
        .output();
    match output {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout)
            .split('\0')
            // A deleted-but-unstaged file is still listed as cached.
            .filter(|f| !f.is_empty() && std::path::Path::new(&path::join2(root, f)).exists())
            .map(String::from)
            .collect(),
        _ => walk(root, root),
    }
}

fn walk(root: &str, dir: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    for name in names {
        if SKIPPED_DIRS.contains(&name.as_str()) {
            continue;
        }
        let abs = path::join2(dir, &name);
        // Symlinks aren't followed: a link weft placed would match its own source.
        let Ok(meta) = std::fs::symlink_metadata(&abs) else {
            continue;
        };
        if meta.is_dir() {
            out.extend(walk(root, &abs));
        } else if meta.is_file() {
            out.push(path::relative(root, &abs));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_paths_are_not_globs() {
        assert!(!is_glob("skills/greet"));
    }

    #[test]
    fn a_star_is_a_glob() {
        assert!(is_glob(".agents/skills/*"));
    }

    #[test]
    fn an_escaped_star_is_not_a_glob() {
        assert!(!is_glob(r"weird\*name"));
    }

    #[test]
    fn directory_patterns_match_ancestors_of_files() {
        let files = vec![
            "skills/a/SKILL.md".to_string(),
            "skills/b/x/y.md".to_string(),
        ];
        assert_eq!(
            match_paths(&files, "skills/*", true),
            ["skills/a", "skills/b"]
        );
    }

    #[test]
    fn a_globstar_matches_at_the_root_too() {
        let files = vec!["AGENTS.md".to_string(), "web/AGENTS.md".to_string()];
        assert_eq!(
            match_paths(&files, "**/AGENTS.md", false),
            ["AGENTS.md", "web/AGENTS.md"]
        );
    }

    #[test]
    fn a_star_does_not_cross_directories() {
        let files = vec!["web/AGENTS.md".to_string(), "web/x/AGENTS.md".to_string()];
        assert_eq!(match_paths(&files, "*/AGENTS.md", false), ["web/AGENTS.md"]);
    }
}
