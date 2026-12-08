//! Plugin sources: a local path, a git repository (`github:owner/repo`, a URL,
//! `owner/repo`), or an npm package, with an optional `//subdir` and `#ref`. Remote
//! sources are fetched into `~/.weft/cache` and pinned.

use std::process::{Command, Stdio};
use std::sync::LazyLock;

use regex::Regex;

use crate::core::diagnostics::{Error, Result};
use crate::core::fsx;
use crate::core::loader::{FetchedPlugin, has_plugin_manifest, load_plugin_dir};
use crate::path;

#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    Local(String),
    Github {
        repo: String,
        reference: Option<String>,
        subdir: Option<String>,
    },
    Git {
        url: String,
        reference: Option<String>,
        subdir: Option<String>,
    },
    Npm {
        package: String,
        version: Option<String>,
        subdir: Option<String>,
    },
}

/// Split a remote source into its base, `//subdir` and `#ref`. A protocol's own `//`
/// isn't a subdir.
fn split_ref_and_subdir(s: &str) -> (String, Option<String>, Option<String>) {
    static PROTO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[a-z+]+://").unwrap());
    let (head, reference) = match s.find('#') {
        Some(i) => (&s[..i], Some(s[i + 1..].to_string())),
        None => (s, None),
    };
    let reference = reference.filter(|r| !r.is_empty());
    let proto = PROTO.find(head).map_or("", |m| m.as_str());
    let rest = &head[proto.len()..];
    match rest.find("//") {
        None => (head.to_string(), None, reference),
        Some(i) => (
            format!("{proto}{}", &rest[..i]),
            Some(rest[i + 2..].to_string()).filter(|s| !s.is_empty()),
            reference,
        ),
    }
}

/// Parse a plugin or dependency source (spec §6.1).
pub fn parse_source(src: &str) -> Source {
    static OWNER_REPO: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[\w.-]+/[\w.-]+$").unwrap());
    static HTTP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^https?://").unwrap());
    if src.starts_with("./") || src.starts_with("../") || path::is_absolute(src) {
        return Source::Local(src.to_string());
    }
    if let Some(raw) = src.strip_prefix("npm:") {
        let (spec, subdir) = match raw.find("//") {
            Some(i) => (&raw[..i], Some(raw[i + 2..].to_string())),
            None => (raw, None),
        };
        // A version follows the last `@`, as long as that isn't a scope's leading `@`.
        let (package, version) = match spec.rfind('@') {
            Some(i) if i > 0 => (&spec[..i], Some(spec[i + 1..].to_string())),
            _ => (spec, None),
        };
        return Source::Npm {
            package: package.to_string(),
            version: version.filter(|v| !v.is_empty()),
            subdir: subdir.filter(|s| !s.is_empty()),
        };
    }
    if let Some(rest) = src.strip_prefix("github:") {
        let (repo, subdir, reference) = split_ref_and_subdir(rest);
        return Source::Github {
            repo,
            reference,
            subdir,
        };
    }
    if src.starts_with("git@")
        || src.starts_with("git+")
        || src.starts_with("file://")
        || HTTP.is_match(src)
    {
        let (url, subdir, reference) =
            split_ref_and_subdir(src.strip_prefix("git+").unwrap_or(src));
        return Source::Git {
            url,
            reference,
            subdir,
        };
    }
    let (base, subdir, reference) = split_ref_and_subdir(src);
    if OWNER_REPO.is_match(&base) {
        return Source::Github {
            repo: base,
            reference,
            subdir,
        };
    }
    Source::Local(src.to_string())
}

fn cache_dir() -> String {
    path::join(&[&crate::core::home(), ".weft", "cache"])
}

fn cache_dir_for(key: &str) -> String {
    path::join2(
        &cache_dir(),
        &crate::core::place::sha256(key.as_bytes())[..16],
    )
}

/// Run a command, returning its trimmed stdout, or its error output as the error.
fn run(program: &str, args: &[&str], cwd: Option<&str>) -> Result<String> {
    let mut cmd = Command::new(program);
    // A repository that is gone or private makes git ask for a password; fail instead.
    cmd.args(args)
        .stdin(Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0");
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    let output = cmd
        .output()
        .map_err(|e| Error::msg(format!("{program}: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if program == "git" && stderr.contains("not our ref") {
            let sha = args.last().copied().unwrap_or_default();
            return Err(Error::msg(format!(
                "the pinned commit {sha} is no longer in the repository"
            )));
        }
        if program == "git" && stderr.contains("terminal prompts disabled") {
            let url = args
                .iter()
                .find(|a| a.contains("://"))
                .copied()
                .unwrap_or("the repository");
            return Err(Error::msg(format!(
                "{url} doesn't exist or isn't public (git asked for credentials)"
            )));
        }
        return Err(Error::msg(format!(
            "Command failed with exit code {}: {program} {}\n\n{}",
            output.status.code().unwrap_or(1),
            args.join(" "),
            stderr.trim_end()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Clone (or refresh) a repository into the cache and check out `reference`.
/// The lock for one cache directory, so only one git runs in it at a time.
fn cache_lock(dir: &str) -> std::sync::Arc<std::sync::Mutex<()>> {
    static LOCKS: LazyLock<
        std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<std::sync::Mutex<()>>>>,
    > = LazyLock::new(Default::default);
    LOCKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(dir.to_string())
        .or_default()
        .clone()
}

fn git_fetch(url: &str, reference: Option<&str>) -> Result<(String, String)> {
    git_fetch_into(&cache_dir(), url, reference)
}

/// Fetch `url` at `reference` (a branch, a tag, a full ref, or a commit SHA) into a
/// directory under `cache`, returning it and the commit checked out.
fn git_fetch_into(cache: &str, url: &str, reference: Option<&str>) -> Result<(String, String)> {
    static SHA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[0-9a-f]{40}$").unwrap());
    std::fs::create_dir_all(cache).map_err(|e| Error::msg(e.to_string()))?;
    let dir = path::join2(
        cache,
        &crate::core::place::sha256(format!("{url}@{}", reference.unwrap_or("default")).as_bytes())
            [..16],
    );
    // Marketplace entries are fetched in parallel, and several can share a repository.
    let lock = cache_lock(&dir);
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    let pinned = reference.filter(|r| SHA.is_match(r));
    let have_pinned = pinned.is_some_and(|sha| {
        fsx::exists(&path::join2(&dir, ".git"))
            && run(
                "git",
                &["cat-file", "-e", &format!("{sha}^{{commit}}")],
                Some(&dir),
            )
            .is_ok()
    });
    if let (true, Some(sha)) = (have_pinned, pinned) {
        // A commit never changes, so one already fetched needs no network.
        run("git", &["checkout", "--detach", "-q", sha], Some(&dir))?;
    } else if fsx::exists(&path::join2(&dir, ".git")) {
        // What was fetched, not the local branch of that name, which stays where the
        // first clone left it.
        let mut args = vec!["fetch", "--depth", "1", "origin"];
        args.extend(reference);
        run("git", &args, Some(&dir))?;
        run("git", &["checkout", "--detach", "FETCH_HEAD"], Some(&dir))?;
    } else if let Some(sha) = reference.filter(|r| SHA.is_match(r)) {
        // Just that commit where the server allows it (GitHub does), else everything.
        std::fs::create_dir_all(&dir).map_err(|e| Error::msg(e.to_string()))?;
        run("git", &["init", "-q"], Some(&dir))?;
        run("git", &["remote", "add", "origin", url], Some(&dir))?;
        if run("git", &["fetch", "--depth", "1", "origin", sha], Some(&dir)).is_err() {
            run("git", &["fetch", "origin"], Some(&dir))?;
        }
        run("git", &["checkout", "--detach", sha], Some(&dir))?;
    } else {
        let mut args = vec!["clone", "--depth", "1"];
        // `--branch` takes a branch or tag name, not a full ref.
        let short = reference.map(|r| {
            r.strip_prefix("refs/tags/")
                .or_else(|| r.strip_prefix("refs/heads/"))
                .unwrap_or(r)
        });
        if let Some(r) = short {
            args.extend(["--branch", r]);
        }
        args.extend([url, dir.as_str()]);
        run("git", &args, None)?;
    }
    let sha = run("git", &["rev-parse", "HEAD"], Some(&dir))?;
    Ok((dir, sha))
}

/// Fetch an npm package's tarball into the cache and extract it (no dependency
/// install). Returns the package directory and its resolved version.
fn npm_fetch(package: &str, version: Option<&str>) -> Result<(String, String)> {
    let spec = match version {
        Some(v) => format!("{package}@{v}"),
        None => package.to_string(),
    };
    let dir = cache_dir_for(&format!("npm:{spec}"));
    let lock = cache_lock(&dir);
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    let package_dir = path::join2(&dir, "package");
    // A pinned version is immutable; an unpinned spec re-fetches to pick up a publish.
    if let Some(v) = version
        && fsx::exists(&package_dir)
    {
        return Ok((package_dir, v.to_string()));
    }
    std::fs::create_dir_all(&dir).map_err(|e| Error::msg(e.to_string()))?;
    let stdout = run(
        "npm",
        &["pack", &spec, "--pack-destination", &dir, "--json"],
        Some(&dir),
    )?;
    let meta: serde_json::Value =
        crate::json::parse(&stdout).map_err(|e| Error::msg(e.to_string()))?;
    let first = meta
        .get(0)
        .ok_or_else(|| Error::msg(format!("npm pack produced no tarball for \"{spec}\"")))?;
    let filename = first
        .get("filename")
        .and_then(|f| f.as_str())
        .unwrap_or_default();
    run(
        "tar",
        &["-xzf", &path::join2(&dir, filename), "-C", &dir],
        None,
    )?;
    let resolved = first
        .get("version")
        .and_then(|v| v.as_str())
        .map(String::from)
        .or_else(|| version.map(String::from))
        .unwrap_or_default();
    Ok((package_dir, resolved))
}

/// A source fetched to a directory, with the ref and SHA it resolved to.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedSource {
    pub dir: String,
    pub reference: String,
    pub sha: String,
}

fn fetch_source_dir(src: &Source) -> Result<ResolvedSource> {
    let with_subdir = |dir: String, subdir: &Option<String>| match subdir {
        Some(s) => path::join2(&dir, s),
        None => dir,
    };
    match src {
        Source::Github {
            repo,
            reference,
            subdir,
        }
        | Source::Git {
            url: repo,
            reference,
            subdir,
        } => {
            let url = match src {
                Source::Github { .. } => format!("https://github.com/{repo}.git"),
                _ => repo.clone(),
            };
            let (dir, sha) = git_fetch(&url, reference.as_deref())?;
            Ok(ResolvedSource {
                dir: with_subdir(dir, subdir),
                reference: reference.clone().unwrap_or_else(|| "default".into()),
                sha,
            })
        }
        Source::Npm {
            package,
            version,
            subdir,
        } => {
            let (dir, sha) = npm_fetch(package, version.as_deref())?;
            Ok(ResolvedSource {
                dir: with_subdir(dir, subdir),
                reference: version.clone().unwrap_or_else(|| "latest".into()),
                sha,
            })
        }
        Source::Local(_) => unreachable!("local sources aren't fetched"),
    }
}

/// A fetched plugin plus the ref and SHA it resolved to (for the lockfile).
pub struct ResolvedPlugin {
    pub fb: FetchedPlugin,
    pub reference: String,
    pub sha: String,
}

/// Resolve a plugin source: local paths relative to `from_root`, remote ones fetched.
pub fn resolve_plugin_ref(source: &str, from_root: &str) -> Result<ResolvedPlugin> {
    resolve_entry(source, from_root, None)
}

/// `resolve_plugin_ref` for a marketplace entry that carries a harness's own catalog
/// entry (`native`), used to import a fetched native plugin.
pub fn resolve_entry(
    source: &str,
    from_root: &str,
    native: Option<(&str, serde_json::Value)>,
) -> Result<ResolvedPlugin> {
    let src = parse_source(source);
    if let Source::Local(p) = &src {
        let dir = if path::is_absolute(p) {
            p.clone()
        } else {
            path::resolve(&[from_root, p])
        };
        return Ok(ResolvedPlugin {
            fb: load_or_message(&dir, source, native)?,
            reference: "local".into(),
            sha: String::new(),
        });
    }
    let fetched = fetch_source_dir(&src)?;
    Ok(ResolvedPlugin {
        fb: load_or_message(&fetched.dir, source, native)?,
        reference: fetched.reference,
        sha: fetched.sha,
    })
}

/// Resolve a build or install target (a plugin or a marketplace) to a directory. A
/// path that exists is always local, so `a/b` isn't read as GitHub's `owner/repo`.
pub fn resolve_source_dir(source: &str, from_root: &str) -> Result<ResolvedSource> {
    let local = if path::is_absolute(source) {
        source.to_string()
    } else {
        path::resolve(&[from_root, source])
    };
    let local_source = || ResolvedSource {
        dir: local.clone(),
        reference: "local".into(),
        sha: String::new(),
    };
    if fsx::exists(&local) {
        return Ok(local_source());
    }
    match parse_source(source) {
        Source::Local(_) => Ok(local_source()),
        remote => fetch_source_dir(&remote),
    }
}

/// Load the weft plugin in `dir`. A directory with no `weft.yaml` but a native plugin
/// (a Claude plugin in a marketplace, say) is imported first, so a weft marketplace can
/// list the native plugins other people publish and still build them for every harness.
fn load_or_message(
    dir: &str,
    source: &str,
    native: Option<(&str, serde_json::Value)>,
) -> Result<FetchedPlugin> {
    let dir = if has_plugin_manifest(dir) {
        dir.to_string()
    } else {
        crate::core::import::import_to_scratch(dir, &crate::adapters::registry(), native)?
            .unwrap_or_else(|| dir.to_string())
    };
    load_plugin_dir(&dir).map_err(|issues| {
        let lines: Vec<String> = issues
            .iter()
            .map(|i| format!("  {}: {}", i.path, i.message))
            .collect();
        Error::msg(format!(
            "failed to load \"{source}\":\n{}",
            lines.join("\n")
        ))
    })
}

/// Best-effort git ref and SHA for the lockfile; sentinels outside a repository.
pub fn git_info(dir: &str) -> (String, String) {
    let Ok(sha) = run("git", &["rev-parse", "HEAD"], Some(dir)) else {
        return ("local".into(), String::new());
    };
    let reference = run("git", &["describe", "--tags", "--exact-match"], Some(dir))
        .or_else(|_| run("git", &["rev-parse", "--abbrev-ref", "HEAD"], Some(dir)))
        .unwrap_or_else(|_| "HEAD".into());
    (reference, sha)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A repository with a tagged first commit and a second commit on `main`.
    fn repo_with_tag(root: &str) -> (String, String, String) {
        let repo = path::join2(root, "upstream");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| run("git", args, Some(&repo)).unwrap();
        git(&["init", "-q", "-b", "main"]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t.io",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "one",
        ]);
        git(&["tag", "v1"]);
        let first = git(&["rev-parse", "HEAD"]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t.io",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "two",
        ]);
        let second = git(&["rev-parse", "HEAD"]);
        (format!("file://{repo}"), first, second)
    }

    #[test]
    fn a_full_tag_ref_is_fetched_by_its_tag() {
        let root = fsx::mkdtemp(&path::join2(&fsx::tmpdir(), "weft-git-test-")).unwrap();
        let (url, first, _) = repo_with_tag(&root);

        let (_, sha) =
            git_fetch_into(&path::join2(&root, "cache"), &url, Some("refs/tags/v1")).unwrap();

        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(sha, first);
    }

    #[test]
    fn a_commit_sha_is_fetched_alone() {
        let root = fsx::mkdtemp(&path::join2(&fsx::tmpdir(), "weft-git-test-")).unwrap();
        let (url, first, _) = repo_with_tag(&root);
        run(
            "git",
            &["config", "uploadpack.allowAnySHA1InWant", "true"],
            Some(&path::join2(&root, "upstream")),
        )
        .unwrap();

        let (_, sha) = git_fetch_into(&path::join2(&root, "cache"), &url, Some(&first)).unwrap();

        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(sha, first);
    }

    #[test]
    fn a_pinned_commit_already_fetched_needs_no_upstream() {
        let root = fsx::mkdtemp(&path::join2(&fsx::tmpdir(), "weft-git-test-")).unwrap();
        let (url, first, _) = repo_with_tag(&root);
        run(
            "git",
            &["config", "uploadpack.allowAnySHA1InWant", "true"],
            Some(&path::join2(&root, "upstream")),
        )
        .unwrap();
        let cache = path::join2(&root, "cache");
        git_fetch_into(&cache, &url, Some(&first)).unwrap();
        std::fs::remove_dir_all(path::join2(&root, "upstream")).unwrap();

        let (_, sha) = git_fetch_into(&cache, &url, Some(&first)).unwrap();

        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(sha, first);
    }

    #[test]
    fn one_commit_fetched_from_many_threads_at_once_succeeds_everywhere() {
        let root = fsx::mkdtemp(&path::join2(&fsx::tmpdir(), "weft-git-test-")).unwrap();
        let (url, first, _) = repo_with_tag(&root);
        run(
            "git",
            &["config", "uploadpack.allowAnySHA1InWant", "true"],
            Some(&path::join2(&root, "upstream")),
        )
        .unwrap();
        let cache = path::join2(&root, "cache");

        let shas: Vec<String> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..8)
                .map(|_| s.spawn(|| git_fetch_into(&cache, &url, Some(&first)).map(|(_, sha)| sha)))
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap().unwrap())
                .collect()
        });

        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(shas, vec![first; 8]);
    }

    #[test]
    fn a_branch_fetched_again_moves_to_its_new_commit() {
        let root = fsx::mkdtemp(&path::join2(&fsx::tmpdir(), "weft-git-test-")).unwrap();
        let (url, _, _) = repo_with_tag(&root);
        let cache = path::join2(&root, "cache");
        git_fetch_into(&cache, &url, Some("main")).unwrap();
        let upstream = path::join2(&root, "upstream");
        run(
            "git",
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t.io",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "three",
            ],
            Some(&upstream),
        )
        .unwrap();
        let third = run("git", &["rev-parse", "HEAD"], Some(&upstream)).unwrap();

        let (_, sha) = git_fetch_into(&cache, &url, Some("main")).unwrap();

        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(sha, third);
    }

    #[test]
    fn a_native_claude_plugin_without_weft_yaml_is_imported() {
        let root = fsx::mkdtemp(&path::join2(&fsx::tmpdir(), "weft-resolve-test-")).unwrap();
        fsx::write(
            &path::join(&[&root, "lint", ".claude-plugin", "plugin.json"]),
            br#"{"name":"lint","version":"1.2.0"}"#,
        )
        .unwrap();
        fsx::write(
            &path::join(&[&root, "lint", "skills", "lint", "SKILL.md"]),
            b"---\nname: lint\ndescription: Lint code.\n---\nLint it.\n",
        )
        .unwrap();

        let resolved = resolve_plugin_ref("./lint", &root).unwrap();

        let skill = resolved.fb.read_string("skills/lint/SKILL.md").unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            (resolved.fb.plugin.id(), resolved.fb.plugin.version, skill),
            (
                "com.imported/lint".to_string(),
                "1.2.0".to_string(),
                "---\nname: lint\ndescription: Lint code.\n---\nLint it.\n".to_string()
            )
        );
    }

    #[test]
    fn relative_paths_are_local() {
        assert_eq!(parse_source("../base"), Source::Local("../base".into()));
    }

    #[test]
    fn owner_repo_is_github_shorthand() {
        assert_eq!(
            parse_source("acme/tools//plugins/x#v1"),
            Source::Github {
                repo: "acme/tools".into(),
                reference: Some("v1".into()),
                subdir: Some("plugins/x".into())
            }
        );
    }

    #[test]
    fn a_file_url_keeps_its_protocol_slashes() {
        assert_eq!(
            parse_source("file:///repos/src"),
            Source::Git {
                url: "file:///repos/src".into(),
                reference: None,
                subdir: None
            }
        );
    }

    #[test]
    fn a_scoped_npm_package_with_a_version() {
        assert_eq!(
            parse_source("npm:@acme/tools@1.2.0"),
            Source::Npm {
                package: "@acme/tools".into(),
                version: Some("1.2.0".into()),
                subdir: None
            }
        );
    }
}
