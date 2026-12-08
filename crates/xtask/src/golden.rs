//! The golden corpus: end-to-end cases that run a weft CLI in a sandboxed HOME and
//! working directory and record everything it did (exit code, stdout, stderr, and every
//! file it added, changed or removed). Recorded from the TypeScript CLI, the corpus is
//! the spec the Rust port is checked against.
//!
//! Every case runs at a fixed absolute path (`/private/tmp/weft-golden/<group>/<case>`)
//! because weft writes absolute paths into files it then hashes (lockfiles, ledgers);
//! a path that differed between runs or machines would change those hashes. `/private/tmp`
//! is the real path of macOS's `/tmp`; on Linux, create it once with
//! `sudo mkdir -p /private/tmp && sudo chmod 1777 /private/tmp`.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use regex::Regex;
use serde::Deserialize;
use sha2::{Digest, Sha256};

const SANDBOX_ROOT: &str = "/private/tmp/weft-golden";
const DEFAULT_CLI: &str = "target/weft-ts";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    name: String,
    /// Sandbox path -> repo path of a directory to copy in (e.g. `work/plugin: fixtures/sample-plugin`).
    #[serde(default)]
    fixtures: BTreeMap<String, String>,
    /// Sandbox path -> file contents, written after the fixtures (so they can override them).
    #[serde(default)]
    files: BTreeMap<String, String>,
    /// Sandbox directories to turn into a git repository with one commit of their contents.
    #[serde(default)]
    git: Vec<String>,
    /// Fake harness CLIs (golden/bin/fake-harness) to put on PATH, e.g. `[claude, codex]`.
    #[serde(default)]
    harnesses: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    /// weft arguments, split on whitespace (quote with '' or "" to keep spaces). `<SB>`
    /// in arguments, scripts and env values is replaced with the sandbox path.
    weft: Option<String>,
    /// A shell script that changes the sandbox between weft runs (output not recorded).
    sh: Option<String>,
    /// Working directory, relative to the sandbox. Default `work`.
    cwd: Option<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

struct Group {
    name: String,
    cases: Vec<Case>,
}

pub fn run(args: &[String]) -> Result<bool> {
    let mut update = false;
    let mut variant: Option<String> = None;
    let mut cli = std::env::var("WEFT_GOLDEN_CLI").unwrap_or_else(|_| DEFAULT_CLI.to_string());
    let mut filters = Vec::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--update" => update = true,
            "--cli" => cli = it.next().context("--cli needs a command")?.clone(),
            "--variant" => variant = Some(it.next().context("--variant needs a name")?.clone()),
            _ => filters.push(arg.clone()),
        }
    }

    let repo = repo_root();
    let cli = resolve_cli(&cli, &repo)?;
    let groups = load_groups(&repo.join("golden/cases"))?;
    let selected: Vec<(&Group, &Case)> = groups
        .iter()
        .flat_map(|g| g.cases.iter().map(move |c| (g, c)))
        .filter(|(g, c)| {
            let id = format!("{}/{}", g.name, c.name);
            filters.is_empty() || filters.iter().any(|f| id.contains(f.as_str()))
        })
        .collect();
    if selected.is_empty() {
        bail!("no golden cases match {filters:?}");
    }

    let tools = Tools::find()?;
    let results: Mutex<Vec<(String, Result<String>)>> = Mutex::new(Vec::new());
    let next = Mutex::new(selected.iter());
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let Some((group, case)) = next.lock().unwrap().next() else {
                        break;
                    };
                    let id = format!("{}/{}", group.name, case.name);
                    let outcome = run_case(&repo, &cli, &tools, &group.name, case);
                    results.lock().unwrap().push((id, outcome));
                }
            });
        }
    });
    let mut results = results.into_inner().unwrap();
    results.sort_by(|a, b| a.0.cmp(&b.0));

    let expected_dir = repo.join("golden/expected");
    let mut ok = true;
    for (id, outcome) in &results {
        let actual = match outcome {
            Ok(text) => text,
            Err(err) => {
                ok = false;
                eprintln!("FAIL {id}: {err:#}");
                continue;
            }
        };
        let base = expected_dir.join(format!("{id}.txt"));
        let variant_path = variant
            .as_ref()
            .map(|v| expected_dir.join(format!("{id}.{v}.txt")));
        if update {
            fs::create_dir_all(base.parent().unwrap())?;
            match &variant_path {
                // A variant records only where its output deliberately differs.
                Some(vp) => {
                    if fs::read_to_string(&base).ok().as_deref() == Some(actual.as_str()) {
                        if vp.exists() {
                            fs::remove_file(vp)?;
                        }
                    } else {
                        fs::write(vp, actual)?;
                    }
                }
                None => fs::write(&base, actual)?,
            }
            continue;
        }
        let path = variant_path.filter(|p| p.exists()).unwrap_or(base);
        let expected = fs::read_to_string(&path).unwrap_or_default();
        if &expected == actual {
            continue;
        }
        ok = false;
        eprintln!("FAIL {id}: output differs from {}", path.display());
        let diff = similar::TextDiff::from_lines(&expected, actual);
        eprint!(
            "{}",
            diff.unified_diff()
                .context_radius(3)
                .header("expected", "actual")
        );
    }
    if update && filters.is_empty() && variant.is_none() {
        remove_stale(&expected_dir, &results)?;
    }
    let verb = if update { "recorded" } else { "checked" };
    eprintln!("{verb} {} golden case(s)", results.len());
    Ok(ok)
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .to_path_buf()
}

/// Make the CLI command independent of the cleared environment: an absolute program
/// path, and repo-relative file arguments made absolute.
fn resolve_cli(cli: &str, repo: &Path) -> Result<Vec<String>> {
    let mut words: Vec<String> = cli.split_whitespace().map(String::from).collect();
    let Some(program) = words.first_mut() else {
        bail!("--cli is empty");
    };
    *program = if program.contains('/') {
        absolute(repo, program)
    } else {
        which(program)
            .with_context(|| format!("{program} is not on PATH"))?
            .display()
            .to_string()
    };
    for word in &mut words[1..] {
        if repo.join(&*word).exists() {
            *word = absolute(repo, word);
        }
    }
    Ok(words)
}

fn absolute(repo: &Path, path: &str) -> String {
    repo.join(path).display().to_string()
}

fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|p| p.is_file())
}

fn load_groups(dir: &Path) -> Result<Vec<Group>> {
    let mut groups = Vec::new();
    let mut files: Vec<PathBuf> = fs::read_dir(dir)?
        .map(|e| e.map(|e| e.path()))
        .collect::<Result<_, _>>()?;
    files.sort();
    for file in files
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "yaml"))
    {
        let text = fs::read_to_string(&file)?;
        let cases: Vec<Case> =
            serde_saphyr::from_str(&text).with_context(|| format!("parsing {}", file.display()))?;
        let name = file.file_stem().unwrap().to_string_lossy().into_owned();
        let mut seen = std::collections::BTreeSet::new();
        for case in &cases {
            if !seen.insert(case.name.as_str()) {
                bail!("{}: duplicate case {}", file.display(), case.name);
            }
            for step in &case.steps {
                if step.weft.is_some() == step.sh.is_some() {
                    bail!(
                        "{name}/{}: each step needs exactly one of weft or sh",
                        case.name
                    );
                }
            }
        }
        groups.push(Group { name, cases });
    }
    Ok(groups)
}

/// Programs a case's sandbox may use besides the CLI under test.
struct Tools {
    git: PathBuf,
}

impl Tools {
    fn find() -> Result<Self> {
        Ok(Self {
            git: which("git").context("git is not on PATH")?,
        })
    }
}

fn run_case(
    repo: &Path,
    cli: &[String],
    tools: &Tools,
    group: &str,
    case: &Case,
) -> Result<String> {
    let sb = PathBuf::from(SANDBOX_ROOT).join(group).join(&case.name);
    if sb.exists() {
        fs::remove_dir_all(&sb)?;
    }
    for dir in ["home", "work", "bin", "tmp"] {
        fs::create_dir_all(sb.join(dir)).with_context(|| {
            format!("creating {} (see golden.rs for Linux setup)", sb.display())
        })?;
    }
    // Only these programs are on PATH, so a real harness on this machine can't leak in.
    symlink(&tools.git, sb.join("bin/git"))?;
    for name in &case.harnesses {
        let fake = repo.join("golden/bin/fake-harness");
        fs::copy(&fake, sb.join("bin").join(name))?;
    }

    for (dest, src) in &case.fixtures {
        copy_dir(&repo.join(src), &sb.join(dest))
            .with_context(|| format!("copying fixture {src}"))?;
    }
    for (dest, contents) in &case.files {
        let path = sb.join(dest);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(&path, contents)?;
        if dest.ends_with(".sh") {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        }
    }
    let sb_text = sb.display().to_string();
    let expand = |s: &str| s.replace("<SB>", &sb_text);
    let env = base_env(&sb, &case.env);
    for dir in &case.git {
        let cwd = sb.join(dir);
        sh(
            &cwd,
            &env,
            "git -c init.defaultBranch=main init -q && git add -A && git commit -q -m init",
        )?;
    }

    let normalizer = Normalizer::new(&sb);
    let mut out = format!("# {group}/{}\n", case.name);
    let mut before = snapshot(&sb)?;
    for step in &case.steps {
        let cwd = sb.join(step.cwd.as_deref().unwrap_or("work"));
        let mut env = env.clone();
        env.extend(step.env.iter().map(|(k, v)| (k.clone(), expand(v))));
        out.push('\n');
        if let Some(script) = &step.sh {
            sh(&cwd, &env, &expand(script))?;
            for (i, line) in script.trim_end().lines().enumerate() {
                out.push_str(if i == 0 { "$ sh: " } else { "> " });
                out.push_str(line);
                out.push('\n');
            }
        } else {
            let args = split_args(&expand(step.weft.as_deref().unwrap()))?;
            let output = Command::new(&cli[0])
                .args(&cli[1..])
                .args(&args)
                .current_dir(&cwd)
                .env_clear()
                .envs(&env)
                .output()
                .with_context(|| format!("running {}", cli.join(" ")))?;
            out.push_str(&format!("$ weft {}\n", step.weft.as_deref().unwrap()));
            match output.status.code() {
                Some(code) => out.push_str(&format!("exit {code}\n")),
                None => out.push_str("exit (killed by a signal)\n"),
            }
            render_stream(&mut out, "stdout", &output.stdout, &normalizer);
            render_stream(&mut out, "stderr", &output.stderr, &normalizer);
        }
        let after = snapshot(&sb)?;
        render_changes(&mut out, &before, &after, &normalizer);
        before = after;
    }
    Ok(out)
}

fn base_env(sb: &Path, extra: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let s = |p: &str| sb.join(p).display().to_string();
    let mut env: BTreeMap<String, String> = [
        ("HOME", s("home")),
        ("PATH", format!("{}:/usr/bin:/bin", s("bin"))),
        ("TMPDIR", s("tmp")),
        ("USER", "golden".into()),
        ("LANG", "C.UTF-8".into()),
        ("NO_COLOR", "1".into()),
        ("WEFT_PLATFORM", "linux".into()),
        ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ("GIT_AUTHOR_NAME", "Golden".into()),
        ("GIT_AUTHOR_EMAIL", "golden@example.com".into()),
        ("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z".into()),
        ("GIT_COMMITTER_NAME", "Golden".into()),
        ("GIT_COMMITTER_EMAIL", "golden@example.com".into()),
        ("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z".into()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let sb_text = sb.display().to_string();
    env.extend(
        extra
            .iter()
            .map(|(k, v)| (k.clone(), v.replace("<SB>", &sb_text))),
    );
    env
}

fn sh(cwd: &Path, env: &BTreeMap<String, String>, script: &str) -> Result<()> {
    let output = Command::new("/bin/sh")
        .arg("-c")
        .arg(script)
        .current_dir(cwd)
        .env_clear()
        .envs(env)
        .output()?;
    if !output.status.success() {
        bail!(
            "sh step failed: {script}\n{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}

/// Split like a shell would for simple cases: whitespace separates words, and '' or ""
/// quote a word that holds spaces.
fn split_args(line: &str) -> Result<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote: Option<char> = None;
    for c in line.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => word.get_or_insert_with(String::new).push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_with(String::new);
            }
            (None, c) if c.is_whitespace() => words.extend(word.take()),
            (None, c) => word.get_or_insert_with(String::new).push(c),
        }
    }
    if quote.is_some() {
        bail!("unterminated quote in {line:?}");
    }
    words.extend(word);
    Ok(words)
}

fn copy_dir(src: &Path, dest: &Path) -> Result<()> {
    for entry in walkdir::WalkDir::new(src) {
        let entry = entry?;
        let target = dest.join(entry.path().strip_prefix(src)?);
        let kind = entry.file_type();
        if kind.is_dir() {
            fs::create_dir_all(&target)?;
        } else if kind.is_symlink() {
            symlink(fs::read_link(entry.path())?, &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

#[derive(PartialEq)]
enum Entry {
    File { bytes: Vec<u8>, executable: bool },
    Symlink(PathBuf),
}

/// Every file and symlink under `home/` and `work/`, keyed by sandbox-relative path.
/// `.git` directories are skipped: their contents aren't weft's output.
fn snapshot(sb: &Path) -> Result<BTreeMap<String, Entry>> {
    let mut entries = BTreeMap::new();
    for top in ["home", "work"] {
        let walker = walkdir::WalkDir::new(sb.join(top))
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|e| e.file_name() != ".git");
        for entry in walker {
            let entry = entry?;
            let rel = entry.path().strip_prefix(sb)?.display().to_string();
            let kind = entry.file_type();
            if kind.is_symlink() {
                entries.insert(rel, Entry::Symlink(fs::read_link(entry.path())?));
            } else if kind.is_file() {
                let executable = entry.metadata()?.permissions().mode() & 0o111 != 0;
                let bytes = fs::read(entry.path())?;
                entries.insert(rel, Entry::File { bytes, executable });
            }
        }
    }
    Ok(entries)
}

/// Rewrites what legitimately differs between runs: the sandbox path, timestamps, and
/// random temp-dir names.
struct Normalizer {
    sandbox: String,
    time: Regex,
    tmp: Regex,
}

impl Normalizer {
    fn new(sb: &Path) -> Self {
        Self {
            sandbox: sb.display().to_string(),
            time: Regex::new(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?Z").unwrap(),
            tmp: Regex::new(r"<SB>/tmp/[^/\s\x22']+").unwrap(),
        }
    }

    fn text(&self, s: &str) -> String {
        let s = s.replace(&self.sandbox, "<SB>");
        let s = self.time.replace_all(&s, "<TIME>");
        self.tmp.replace_all(&s, "<SB>/tmp/<TMP>").into_owned()
    }
}

fn render_stream(out: &mut String, name: &str, bytes: &[u8], n: &Normalizer) {
    if bytes.is_empty() {
        return;
    }
    out.push_str(&format!("-- {name}\n"));
    render_content(out, bytes, n);
}

fn render_content(out: &mut String, bytes: &[u8], n: &Normalizer) {
    let Ok(text) = std::str::from_utf8(bytes) else {
        let hash = Sha256::digest(bytes);
        let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        out.push_str(&format!(
            "| <binary, {} bytes, sha256 {hex}>\n",
            bytes.len()
        ));
        return;
    };
    let text = n.text(text);
    for line in text.lines() {
        out.push_str(if line.is_empty() { "|" } else { "| " });
        out.push_str(line);
        out.push('\n');
    }
    if !text.is_empty() && !text.ends_with('\n') {
        out.push_str("\\ no newline at end\n");
    }
}

fn render_changes(
    out: &mut String,
    before: &BTreeMap<String, Entry>,
    after: &BTreeMap<String, Entry>,
    n: &Normalizer,
) {
    let mut paths: Vec<&String> = before.keys().chain(after.keys()).collect();
    paths.sort();
    paths.dedup();
    for path in paths {
        let (old, new) = (before.get(path), after.get(path));
        if old == new {
            continue;
        }
        let Some(new) = new else {
            out.push_str(&format!("- {path}\n"));
            continue;
        };
        let mark = if old.is_some() { '~' } else { '+' };
        match new {
            Entry::Symlink(target) => {
                let target = n.text(&target.display().to_string());
                out.push_str(&format!("{mark} {path} -> {target}\n"));
            }
            Entry::File { bytes, executable } => {
                let exec = if *executable { " (executable)" } else { "" };
                out.push_str(&format!("{mark} {path}{exec}\n"));
                render_content(out, bytes, n);
            }
        }
    }
}

fn remove_stale(expected_dir: &Path, results: &[(String, Result<String>)]) -> Result<()> {
    let live: std::collections::BTreeSet<String> =
        results.iter().map(|(id, _)| id.clone()).collect();
    for entry in walkdir::WalkDir::new(expected_dir) {
        let entry = entry?;
        let rel = entry
            .path()
            .strip_prefix(expected_dir)?
            .display()
            .to_string();
        // `<group>/<case>.txt`, or a variant's `<group>/<case>.<variant>.txt`.
        let id = rel
            .trim_end_matches(".txt")
            .split('.')
            .next()
            .unwrap_or_default()
            .to_string();
        if entry.file_type().is_file() && !live.contains(&id) {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}
