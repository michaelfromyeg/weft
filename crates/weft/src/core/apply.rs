//! `weft apply`: write a plugin into each harness's own config files (the user's, a
//! project's, or one developer's for a project), and remove what an earlier apply of
//! the same plugin placed that it no longer declares. Only what weft placed is ever
//! changed or removed; a file or value edited since is left and reported.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};

use serde_json::{Map, Value, json};

use crate::core::compile::{ResolvedComponent, load_or_fail, static_pass};
use crate::core::config_doc::ConfigDoc;
use crate::core::diagnostics::{Diagnostic, Error, Result, Severity};
use crate::core::harness::{HarnessCheck, check_harness};
use crate::core::loader::FetchedPlugin;
use crate::core::place::sha256;
use crate::core::version::coerce;
use crate::js::deep_equal;
use crate::kit::config::{
    ApplyScope, ConfigAdapter, ConfigCtx, ConfigFormat, Owned, PlaceResult, Placement, Platform,
};
use crate::path;
use crate::schema::TARGETS;

/// What apply did (or, in a dry run, would do) to one file.
#[derive(Debug, Clone, PartialEq)]
pub struct ApplyAction {
    pub op: &'static str,
    pub path: String,
    /// Key path inside a config file, for set/unset/add/remove.
    pub key: Option<Vec<String>>,
    /// Why, when it isn't obvious.
    pub note: Option<&'static str>,
}

impl ApplyAction {
    fn new(op: &'static str, path: &str) -> Self {
        ApplyAction {
            op,
            path: path.to_string(),
            key: None,
            note: None,
        }
    }

    fn keyed(op: &'static str, path: &str, key: &[String]) -> Self {
        ApplyAction {
            key: Some(key.to_vec()),
            ..Self::new(op, path)
        }
    }

    fn noted(self, note: &'static str) -> Self {
        ApplyAction {
            note: Some(note),
            ..self
        }
    }

    pub fn to_json(&self) -> Value {
        let mut o = Map::new();
        o.insert("op".into(), self.op.into());
        o.insert("path".into(), self.path.clone().into());
        if let Some(k) = &self.key {
            o.insert("key".into(), json!(k));
        }
        if let Some(n) = self.note {
            o.insert("note".into(), n.into());
        }
        Value::Object(o)
    }
}

/// A component a target has no place for, or held back with a reason.
#[derive(Debug, Clone, PartialEq)]
pub struct ApplySkip {
    pub component: String,
    pub kind: &'static str,
    pub target: String,
    pub reason: Option<String>,
}

/// A placement held back because the installed harness is older than it needs.
#[derive(Debug, Clone, PartialEq)]
pub struct VersionSkip {
    pub component: String,
    pub target: String,
    pub path: String,
    pub needs: String,
    pub have: String,
}

pub struct ApplyResult {
    pub id: String,
    pub actions: Vec<ApplyAction>,
    pub skipped: Vec<ApplySkip>,
    pub harnesses: Vec<HarnessCheck>,
    pub version_skips: Vec<VersionSkip>,
}

pub struct ApplyOptions<'a> {
    pub plugin_dir: &'a str,
    pub adapters: &'a [&'a dyn ConfigAdapter],
    pub targets: Option<Vec<String>>,
    pub scope: ApplyScope,
    pub base: &'a str,
    pub home: &'a str,
    /// Apply only these components; remembered in the ledger.
    pub only: Option<Vec<String>>,
    pub dry_run: bool,
    pub platform: Platform,
    pub harness_versions: std::collections::HashMap<String, String>,
    pub detect_versions: bool,
    pub strict: bool,
}

// --- the ledger ---------------------------------------------------------------------

/// One placement as the ledger remembers it: enough to find and safely undo it, and
/// the targets it was placed for (older ledgers lack them).
#[derive(Debug, Clone, PartialEq)]
struct Record {
    path: String,
    owned: RecordKind,
    targets: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq)]
enum RecordKind {
    File {
        hash: String,
    },
    /// The link's text: the source, relative to the link's directory.
    Link {
        target: String,
    },
    Entry {
        format: ConfigFormat,
        key: Vec<String>,
        value: Value,
    },
    Element {
        format: ConfigFormat,
        key: Vec<String>,
        value: Value,
    },
}

impl Record {
    fn to_json(&self, path: &str) -> Value {
        let mut o = Map::new();
        let kind = match &self.owned {
            RecordKind::File { .. } => "file",
            RecordKind::Link { .. } => "link",
            RecordKind::Entry { .. } => "entry",
            RecordKind::Element { .. } => "element",
        };
        o.insert("kind".into(), kind.into());
        o.insert("path".into(), path.into());
        match &self.owned {
            RecordKind::File { hash } => {
                o.insert("hash".into(), hash.clone().into());
            }
            RecordKind::Link { target } => {
                o.insert("target".into(), target.clone().into());
            }
            RecordKind::Entry { format, key, value }
            | RecordKind::Element { format, key, value } => {
                o.insert("format".into(), format.as_str().into());
                o.insert("key".into(), json!(key));
                o.insert("value".into(), value.clone());
            }
        }
        if let Some(t) = &self.targets {
            o.insert("targets".into(), json!(t));
        }
        Value::Object(o)
    }

    fn from_json(v: &Value, base: &str) -> Option<Record> {
        let str_of = |k: &str| v.get(k).and_then(Value::as_str).map(String::from);
        let path = resolve_path(base, &str_of("path")?);
        let key = || -> Option<Vec<String>> { serde_json::from_value(v.get("key")?.clone()).ok() };
        let format = || ConfigFormat::parse(&str_of("format")?);
        let owned = match str_of("kind")?.as_str() {
            "file" => RecordKind::File {
                hash: str_of("hash")?,
            },
            "link" => RecordKind::Link {
                target: str_of("target")?,
            },
            "entry" => RecordKind::Entry {
                format: format()?,
                key: key()?,
                value: v.get("value")?.clone(),
            },
            "element" => RecordKind::Element {
                format: format()?,
                key: key()?,
                value: v.get("value")?.clone(),
            },
            _ => return None,
        };
        let targets = v
            .get("targets")
            .and_then(|t| serde_json::from_value(t.clone()).ok());
        Some(Record {
            path,
            owned,
            targets,
        })
    }

    fn id(&self) -> String {
        match &self.owned {
            RecordKind::File { .. } => format!("file:{}", self.path),
            RecordKind::Link { .. } => format!("link:{}", self.path),
            RecordKind::Entry { key, .. } => entry_id(&self.path, key),
            RecordKind::Element { key, value, .. } => element_id(&self.path, key, value),
        }
    }
}

fn entry_id(path: &str, key: &[String]) -> String {
    format!("entry:{path}:{}", crate::json::to_js_string(&json!(key)))
}

fn element_id(path: &str, key: &[String], value: &Value) -> String {
    format!(
        "element:{path}:{}:{}",
        crate::json::to_js_string(&json!(key)),
        crate::json::to_js_string(value)
    )
}

fn placement_id(p: &Placement) -> String {
    match &p.owned {
        Owned::File { .. } => format!("file:{}", p.path),
        Owned::Link { .. } => format!("link:{}", p.path),
        Owned::Entry { key, .. } => entry_id(&p.path, key),
        Owned::Element { key, value, .. } => element_id(&p.path, key, value),
    }
}

/// Paths under the base are stored relative to it, so a project's ledger can be
/// committed and read on any checkout.
struct Ledger {
    sources: Vec<(String, LedgerSource)>,
}

struct LedgerSource {
    placements: Vec<Record>,
    only: Option<Vec<String>>,
}

impl Ledger {
    fn get(&self, id: &str) -> Option<&LedgerSource> {
        self.sources.iter().find(|(s, _)| s == id).map(|(_, l)| l)
    }

    fn remove(&mut self, id: &str) {
        self.sources.retain(|(s, _)| s != id);
    }

    fn set(&mut self, id: &str, source: LedgerSource) {
        match self.sources.iter_mut().find(|(s, _)| s == id) {
            Some((_, l)) => *l = source,
            None => self.sources.push((id.to_string(), source)),
        }
    }
}

fn ledger_file(scope: ApplyScope) -> &'static str {
    if scope == ApplyScope::Local {
        ".weft/applied.local.json"
    } else {
        ".weft/applied.json"
    }
}

fn read_ledger(base: &str, scope: ApplyScope) -> Result<Ledger> {
    let p = path::join2(base, ledger_file(scope));
    let Ok(text) = fs::read_to_string(&p) else {
        return Ok(Ledger {
            sources: Vec::new(),
        });
    };
    let stored: Value = serde_json::from_str(&text).map_err(|e| Error::msg(format!("{p}: {e}")))?;
    let mut sources = Vec::new();
    if let Some(map) = stored.get("sources").and_then(Value::as_object) {
        for (id, source) in map {
            let placements = source
                .get("placements")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|r| Record::from_json(r, base))
                        .collect()
                })
                .unwrap_or_default();
            let only = source
                .get("only")
                .and_then(|o| serde_json::from_value(o.clone()).ok());
            sources.push((id.clone(), LedgerSource { placements, only }));
        }
    }
    Ok(Ledger { sources })
}

fn write_ledger(base: &str, scope: ApplyScope, ledger: &Ledger) -> Result<()> {
    let mut sorted: Vec<&(String, LedgerSource)> = ledger.sources.iter().collect();
    sorted.sort_by(|a, b| locale_compare(&a.0, &b.0));
    let mut sources = Map::new();
    for (id, source) in sorted {
        let mut o = Map::new();
        o.insert(
            "placements".into(),
            Value::Array(
                source
                    .placements
                    .iter()
                    .map(|r| r.to_json(&ledger_path(base, &r.path)))
                    .collect(),
            ),
        );
        if let Some(only) = &source.only {
            o.insert("only".into(), json!(only));
        }
        sources.insert(id.clone(), Value::Object(o));
    }
    if scope == ApplyScope::Local {
        ignore_local_state(base)?;
    }
    let p = path::join2(base, ledger_file(scope));
    crate::core::fsx::write(
        &p,
        crate::json::to_pretty_file(&json!({ "version": 1, "sources": sources })).as_bytes(),
    )
    .map_err(io)
}

/// `String.prototype.localeCompare` for plugin ids: case-insensitive first.
fn locale_compare(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| b.cmp(a))
}

/// The source ids the ledger in `base` tracks for a scope.
pub fn applied_sources(base: &str, scope: ApplyScope) -> Result<Vec<String>> {
    let mut ids: Vec<String> = read_ledger(base, scope)?
        .sources
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    ids.sort();
    Ok(ids)
}

// --- apply ----------------------------------------------------------------------------

fn io(e: std::io::Error) -> Error {
    Error::msg(e.to_string())
}

fn resolve_path(base: &str, p: &str) -> String {
    if path::is_absolute(p) {
        p.to_string()
    } else {
        path::join2(base, p)
    }
}

/// A path as the ledger stores it: relative when under `base`.
fn ledger_path(base: &str, p: &str) -> String {
    if p.starts_with(&format!("{base}/")) {
        path::relative(base, p)
    } else {
        p.to_string()
    }
}

/// Where a path really is once symlinks are followed: the real path of its nearest
/// existing ancestor joined with the rest, so it works for paths that don't exist yet.
fn real_location(p: &str) -> String {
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

fn is_within(p: &str, dir: &str) -> bool {
    p == dir || p.starts_with(&format!("{dir}/"))
}

/// Real paths of every file the plugin's components are built from.
fn source_files(fb: &FetchedPlugin, resolved: &[ResolvedComponent]) -> BTreeSet<String> {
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
fn is_git_ignored(p: &str, base: &str) -> bool {
    Command::new("git")
        .args(["check-ignore", "-q", p])
        .current_dir(base)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn error(location: &str, message: String) -> Diagnostic {
    Diagnostic {
        severity: Severity::Error,
        location: location.to_string(),
        message,
    }
}

pub fn apply(opts: &ApplyOptions) -> Result<ApplyResult> {
    let base = opts.base;
    let scope = opts.scope;
    let fb = load_or_fail(opts.plugin_dir)?;
    let pass = static_pass(&fb)?;
    if pass.diagnostics.has_errors() {
        return Err(Error::compile(
            "validation failed",
            pass.diagnostics.errors(),
        ));
    }
    let link =
        scope == ApplyScope::Project && is_within(&real_location(&fb.root), &real_location(base));
    let wanted = opts.targets.as_ref();
    let is_wanted = |t: &str| wanted.is_none_or(|w| w.iter().any(|x| x == t));
    let targets: Vec<String> = opts
        .adapters
        .iter()
        .map(|a| a.target().to_string())
        .filter(|t| is_wanted(t))
        .collect();
    let ctx = ConfigCtx {
        plugin: &fb.plugin,
        scope,
        base: base.to_string(),
        home: opts.home.to_string(),
        targets,
        platform: opts.platform.clone(),
        link,
        fb: &fb,
    };
    let only = match &opts.only {
        Some(o) => Some(o.clone()),
        None => read_ledger(base, scope)?
            .get(&pass.id)
            .and_then(|s| s.only.clone()),
    };
    let selected = select_components(&pass.resolved, only.as_deref(), opts.only.is_some())?;
    let sources = source_files(&fb, &pass.resolved);

    let mut placements: Vec<Placement> = Vec::new();
    let mut placed_for: Vec<(String, BTreeSet<String>)> = Vec::new();
    let mut skipped = Vec::new();
    let mut harnesses = Vec::new();
    let mut version_skips = Vec::new();
    for adapter in opts.adapters {
        let target = adapter.target();
        if !is_wanted(target) {
            continue;
        }
        let check = adapter.harness().map(|h| {
            check_harness(
                target,
                h,
                opts.harness_versions.get(target).map(String::as_str),
                opts.detect_versions,
            )
        });
        let installed = check.as_ref().and_then(|c| c.version.clone());
        harnesses.extend(check);
        for rc in &selected {
            if !rc.component.targets_of(TARGETS).iter().any(|t| t == target) {
                continue;
            }
            let results = adapter.place(&rc.component, &ctx)?;
            if results.is_empty() {
                skipped.push(ApplySkip {
                    component: rc.id.clone(),
                    kind: rc.kind,
                    target: target.into(),
                    reason: None,
                });
            }
            let mut placed = Vec::new();
            for r in results {
                match r {
                    PlaceResult::Skip(reason) => skipped.push(ApplySkip {
                        component: rc.id.clone(),
                        kind: rc.kind,
                        target: target.into(),
                        reason: Some(reason),
                    }),
                    PlaceResult::Place(p) => placed.push(p),
                }
            }
            for placement in placed {
                let full = resolve_path(base, &placement.path);
                let p = match placement.owned {
                    Owned::Link { source } => Placement {
                        path: full,
                        owned: Owned::Link {
                            source: path::join2(&fb.root, &source),
                        },
                        ..placement
                    },
                    owned => Placement {
                        path: full,
                        owned,
                        ..placement
                    },
                };
                // A project's plugin may live in the repo it configures, so a placement
                // can land on its own source (AGENTS.md onto AGENTS.md, a skill link onto
                // the skill). The source is the user's, never weft's to manage.
                let real = path::join2(
                    &real_location(&path::dirname(&p.path)),
                    &path::basename(&p.path),
                );
                if let Owned::Link { source } = &p.owned
                    && real == real_location(source)
                {
                    continue;
                }
                if let Owned::File { contents, .. } = &p.owned
                    && sources.contains(&real)
                {
                    if fs::read(&p.path).ok().as_deref() != Some(contents.as_slice()) {
                        return Err(Error::compile(
                            "placement overwrites a source file",
                            vec![error(
                                &p.path,
                                format!(
                                    "{} for {target} would overwrite this plugin's own source file; move the source elsewhere (instructions belong in AGENTS.md)",
                                    rc.id
                                ),
                            )],
                        ));
                    }
                    continue;
                }
                if p.git_ignored_only && !is_git_ignored(&p.path, base) {
                    skipped.push(ApplySkip {
                        component: rc.id.clone(),
                        kind: rc.kind,
                        target: target.into(),
                        reason: Some(format!(
                            "{} isn't git-ignored, so a per-developer change would be committed",
                            path::relative(base, &p.path)
                        )),
                    });
                    continue;
                }
                if let (Some(have), Some(needs)) = (&installed, &p.min_version)
                    && coerce(have) < coerce(needs)
                {
                    version_skips.push(VersionSkip {
                        component: rc.id.clone(),
                        target: target.into(),
                        path: p.path.clone(),
                        needs: needs.clone(),
                        have: have.clone(),
                    });
                    continue;
                }
                let id = placement_id(&p);
                match placed_for.iter_mut().find(|(i, _)| *i == id) {
                    Some((_, set)) => {
                        set.insert(target.to_string());
                    }
                    None => placed_for.push((id, BTreeSet::from([target.to_string()]))),
                }
                placements.push(p);
            }
        }
    }

    if opts.strict {
        fail_on_version_problems(&harnesses, &version_skips)?;
    }
    let desired = unique_placements(placements)?;
    let actions = reconcile(
        &pass.id,
        desired,
        base,
        scope,
        &Reconcile {
            dry_run: opts.dry_run,
            only,
            placed_for,
            targets: opts.targets.clone(),
        },
    )?;
    Ok(ApplyResult {
        id: pass.id,
        actions,
        skipped,
        harnesses,
        version_skips,
    })
}

fn fail_on_version_problems(harnesses: &[HarnessCheck], skips: &[VersionSkip]) -> Result<()> {
    let mut problems: Vec<Diagnostic> = harnesses
        .iter()
        .filter(|h| h.satisfied == Some(false))
        .map(|h| {
            error(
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
        error(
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

/// Remove everything a source's earlier applies placed.
pub fn unapply(id: &str, scope: ApplyScope, base: &str, dry_run: bool) -> Result<Vec<ApplyAction>> {
    reconcile(
        id,
        Vec::new(),
        base,
        scope,
        &Reconcile {
            dry_run,
            only: None,
            placed_for: Vec::new(),
            targets: None,
        },
    )
}

/// The components `only` names. A name passed now must exist; a remembered one the
/// plugin has since dropped is ignored.
fn select_components(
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
            vec![error(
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

fn describe(p: &Placement) -> String {
    match &p.owned {
        Owned::Entry { key, .. } | Owned::Element { key, .. } => {
            format!("{} {}", p.path, key.join("."))
        }
        _ => p.path.clone(),
    }
}

/// Identical placements from two targets collapse to one; conflicting ones (same
/// file or key, different content) fail before anything is written.
fn unique_placements(placements: Vec<Placement>) -> Result<Vec<Placement>> {
    let mut unique: Vec<(String, Placement)> = Vec::new();
    let mut conflicts = Vec::new();
    for p in placements {
        let id = placement_id(&p);
        match unique.iter().find(|(i, _)| *i == id) {
            None => unique.push((id, p)),
            Some((_, prev)) if !same_placement(prev, &p) => conflicts.push(error(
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

/// A link's text: its source relative to the link's directory, so a committed link
/// works in any checkout.
fn link_target(p: &str, source: &str) -> String {
    path::relative(&path::dirname(p), source)
}

fn to_record(p: &Placement, targets: Option<Vec<String>>) -> Record {
    let owned = match &p.owned {
        Owned::File { contents, .. } => RecordKind::File {
            hash: sha256(contents),
        },
        Owned::Link { source } => RecordKind::Link {
            target: link_target(&p.path, source),
        },
        Owned::Entry {
            format, key, value, ..
        } => RecordKind::Entry {
            format: *format,
            key: key.clone(),
            value: value.clone(),
        },
        Owned::Element { format, key, value } => RecordKind::Element {
            format: *format,
            key: key.clone(),
            value: value.clone(),
        },
    };
    Record {
        path: p.path.clone(),
        owned,
        targets,
    }
}

struct Reconcile {
    dry_run: bool,
    only: Option<Vec<String>>,
    /// The targets each desired placement is for, by placement id.
    placed_for: Vec<(String, BTreeSet<String>)>,
    /// The targets this apply was limited to; none = all.
    targets: Option<Vec<String>>,
}

/// Bring one source's placements in `base` to `desired`, then update the ledger.
fn reconcile(
    id: &str,
    desired: Vec<Placement>,
    base: &str,
    scope: ApplyScope,
    opts: &Reconcile,
) -> Result<Vec<ApplyAction>> {
    let mut ledger = read_ledger(base, scope)?;
    let previous: Vec<Record> = ledger
        .get(id)
        .map(|s| s.placements.clone())
        .unwrap_or_default();
    let previous_ids: BTreeSet<String> = previous.iter().map(Record::id).collect();
    let desired_ids: BTreeSet<String> = desired.iter().map(placement_id).collect();
    let owned: Vec<&Placement> = desired
        .iter()
        .filter(|p| !matches!(p.owned, Owned::Entry { shared: true, .. }))
        .collect();
    check_ownership(&ledger, id, &owned)?;

    // Under --target, a placement is this apply's to remove only when every target it
    // was placed for is one being applied.
    let in_scope = |r: &Record| match &opts.targets {
        None => true,
        Some(t) => r
            .targets
            .as_ref()
            .is_some_and(|rt| rt.iter().all(|x| t.contains(x))),
    };
    let stale: Vec<&Record> = previous
        .iter()
        .filter(|r| in_scope(r) && !desired_ids.contains(&r.id()))
        .collect();
    let kept: Vec<Record> = previous
        .iter()
        .filter(|r| !(in_scope(r) || desired_ids.contains(&r.id())))
        .cloned()
        .collect();
    let targets_of = |p: &Placement| -> Option<Vec<String>> {
        let pid = placement_id(p);
        let now = opts
            .placed_for
            .iter()
            .find(|(i, _)| *i == pid)
            .map(|(_, s)| s)?;
        let mut merged = now.clone();
        if let Some(before) = previous.iter().find(|r| r.id() == pid)
            && !in_scope(before)
        {
            merged.extend(before.targets.clone().unwrap_or_default());
        }
        Some(merged.into_iter().collect())
    };

    let io = Io {
        dry_run: opts.dry_run,
    };
    let mut actions = Vec::new();
    for r in &stale {
        match &r.owned {
            RecordKind::File { hash } => actions.extend(remove_file(&r.path, hash, base, &io)?),
            RecordKind::Link { target } => actions.extend(remove_link(&r.path, target, base, &io)?),
            _ => {}
        }
    }
    for p in &desired {
        match &p.owned {
            Owned::File {
                contents,
                executable,
            } => actions.extend(write_file(
                &p.path,
                contents,
                *executable,
                previous_ids.contains(&placement_id(p)),
                base,
                &io,
            )?),
            Owned::Link { source } => actions.extend(write_link(&p.path, source, base, &io)?),
            _ => {}
        }
    }
    actions.extend(edit_config_files(&desired, &stale, &previous_ids, &io)?);

    if !opts.dry_run {
        let mut records: Vec<Record> = owned.iter().map(|p| to_record(p, targets_of(p))).collect();
        records.extend(kept);
        if records.is_empty() && opts.only.is_none() {
            ledger.remove(id);
        } else {
            ledger.set(
                id,
                LedgerSource {
                    placements: records,
                    only: opts.only.clone(),
                },
            );
        }
        write_ledger(base, scope, &ledger)?;
    }
    Ok(actions)
}

/// A placement another source already owns is a conflict, never a silent takeover.
fn check_ownership(ledger: &Ledger, id: &str, desired: &[&Placement]) -> Result<()> {
    let mut conflicts = Vec::new();
    for p in desired {
        let pid = placement_id(p);
        let other = ledger
            .sources
            .iter()
            .filter(|(source, _)| source != id)
            .find(|(_, s)| s.placements.iter().any(|r| r.id() == pid))
            .map(|(source, _)| source);
        if let Some(other) = other {
            conflicts.push(error(
                &p.path,
                format!("{} is already applied by {other}", describe(p)),
            ));
        }
    }
    if conflicts.is_empty() {
        Ok(())
    } else {
        Err(Error::compile(
            "placement owned by another source",
            conflicts,
        ))
    }
}

/// Disk effects, no-ops in a dry run so both share the planning logic.
struct Io {
    dry_run: bool,
}

impl Io {
    /// `executable` none keeps an existing file's mode (shared config files).
    fn write(&self, p: &str, contents: &[u8], executable: Option<bool>) -> Result<()> {
        if self.dry_run {
            return Ok(());
        }
        crate::core::fsx::write(p, contents).map_err(io)?;
        if let Some(exec) = executable {
            fs::set_permissions(
                p,
                fs::Permissions::from_mode(if exec { 0o755 } else { 0o644 }),
            )
            .map_err(io)?;
        }
        Ok(())
    }

    fn link(&self, p: &str, target: &str) -> Result<()> {
        if self.dry_run {
            return Ok(());
        }
        remove_any(p);
        fs::create_dir_all(path::dirname(p)).map_err(io)?;
        std::os::unix::fs::symlink(target, p).map_err(io)
    }

    fn remove(&self, p: &str, base: &str) -> Result<()> {
        if self.dry_run {
            return Ok(());
        }
        let _ = fs::remove_file(p);
        prune_empty_dirs(&path::dirname(p), base);
        Ok(())
    }

    /// Copy a file or directory under `.weft/backup` before it is replaced.
    fn backup(&self, p: &str, base: &str) -> Result<()> {
        if self.dry_run {
            return Ok(());
        }
        ignore_local_state(base)?;
        let dest = path::join(&[base, ".weft", "backup", &path::relative(base, p)]);
        crate::core::fsx::copy_tree(p, &dest, &|_| true).map_err(io)
    }
}

fn remove_any(p: &str) {
    match fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => {
            let _ = fs::remove_dir_all(p);
        }
        Ok(_) => {
            let _ = fs::remove_file(p);
        }
        Err(_) => {}
    }
}

/// Remove directories left empty by a removal, up to (not including) `base`.
fn prune_empty_dirs(dir: &str, base: &str) {
    let mut current = dir.to_string();
    while current != base
        && current.starts_with(&format!("{base}/"))
        && fs::read_dir(&current).is_ok_and(|mut e| e.next().is_none())
    {
        if fs::remove_dir(&current).is_err() {
            return;
        }
        current = path::dirname(&current);
    }
}

fn is_executable(p: &str) -> bool {
    fs::metadata(p).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

fn write_file(
    p: &str,
    contents: &[u8],
    executable: bool,
    owned: bool,
    base: &str,
    io: &Io,
) -> Result<Vec<ApplyAction>> {
    if std::path::Path::new(p).exists() {
        let same_bytes = fs::read(p).ok().as_deref() == Some(contents);
        let same_mode = is_executable(p) == executable;
        if same_bytes && same_mode {
            return Ok(Vec::new());
        }
        if !(owned || same_bytes) {
            io.backup(p, base)?;
            io.write(p, contents, Some(executable))?;
            return Ok(vec![ApplyAction::new("write", p).noted(
                "replaced a file weft didn't place (backed up under .weft/backup)",
            )]);
        }
    }
    io.write(p, contents, Some(executable))?;
    Ok(vec![ApplyAction::new("write", p)])
}

/// The text of the symlink at `p`, or none when nothing or something else is there.
fn read_link(p: &str) -> Option<String> {
    let meta = fs::symlink_metadata(p).ok()?;
    if !meta.file_type().is_symlink() {
        return None;
    }
    fs::read_link(p).ok().map(|t| t.display().to_string())
}

fn exists_or_dangling(p: &str) -> bool {
    fs::symlink_metadata(p).is_ok()
}

fn write_link(p: &str, source: &str, base: &str, io: &Io) -> Result<Vec<ApplyAction>> {
    let target = link_target(p, source);
    if read_link(p).as_deref() == Some(target.as_str()) {
        return Ok(Vec::new());
    }
    // Anything else there (a copy an earlier apply or script made) is saved first.
    let replacing = exists_or_dangling(p) && read_link(p).is_none();
    if replacing {
        io.backup(p, base)?;
    }
    io.link(p, &target)?;
    let action = ApplyAction::new("link", p);
    Ok(vec![if replacing {
        action.noted("replaced what was there (backed up under .weft/backup)")
    } else {
        action
    }])
}

fn remove_link(p: &str, target: &str, base: &str, io: &Io) -> Result<Vec<ApplyAction>> {
    if read_link(p).as_deref() == Some(target) {
        io.remove(p, base)?;
        return Ok(vec![ApplyAction::new("delete", p)]);
    }
    if !exists_or_dangling(p) {
        return Ok(Vec::new());
    }
    Ok(vec![ApplyAction::new("keep", p).noted(
        "no longer declared, but changed since weft linked it",
    )])
}

fn remove_file(p: &str, hash: &str, base: &str, io: &Io) -> Result<Vec<ApplyAction>> {
    if !std::path::Path::new(p).exists() {
        return Ok(Vec::new());
    }
    if fs::read(p).map(|b| sha256(&b)).ok().as_deref() != Some(hash) {
        return Ok(vec![
            ApplyAction::new("keep", p)
                .noted("no longer declared, but changed since weft wrote it"),
        ]);
    }
    io.remove(p, base)?;
    Ok(vec![ApplyAction::new("delete", p)])
}

struct Slot<'a> {
    path: String,
    format: ConfigFormat,
    add: Vec<&'a Placement>,
    drop: Vec<&'a Record>,
}

/// Every owned-key and owned-element change, one read and one write per config file.
fn edit_config_files(
    desired: &[Placement],
    stale: &[&Record],
    previous_ids: &BTreeSet<String>,
    io: &Io,
) -> Result<Vec<ApplyAction>> {
    let mut slots: Vec<Slot> = Vec::new();
    fn slot<'s, 'a>(
        slots: &'s mut Vec<Slot<'a>>,
        path: &str,
        format: ConfigFormat,
    ) -> &'s mut Slot<'a> {
        if let Some(i) = slots.iter().position(|s| s.path == path) {
            return &mut slots[i];
        }
        slots.push(Slot {
            path: path.to_string(),
            format,
            add: Vec::new(),
            drop: Vec::new(),
        });
        slots.last_mut().unwrap()
    }
    for r in stale {
        if let RecordKind::Entry { format, .. } | RecordKind::Element { format, .. } = &r.owned {
            slot(&mut slots, &r.path, *format).drop.push(r);
        }
    }
    for p in desired {
        if let Owned::Entry { format, .. } | Owned::Element { format, .. } = &p.owned {
            slot(&mut slots, &p.path, *format).add.push(p);
        }
    }

    let mut actions = Vec::new();
    for Slot {
        path: p,
        format,
        add,
        drop,
    } in slots
    {
        let before = fs::read_to_string(&p)
            .ok()
            .filter(|_| std::path::Path::new(&p).exists());
        let mut doc = ConfigDoc::open(format, before.as_deref(), &p)?;
        for r in &drop {
            match &r.owned {
                RecordKind::Element { key, value, .. } => {
                    if doc.has_element(key, value) {
                        doc.remove_element(key, value)?;
                        actions.push(ApplyAction::keyed("remove", &p, key));
                    }
                }
                RecordKind::Entry { key, value, .. } => {
                    let current = doc.get(key);
                    if current.as_ref().is_some_and(|c| deep_equal(c, value)) {
                        doc.unset(key)?;
                        actions.push(ApplyAction::keyed("unset", &p, key));
                    } else if current.is_some() {
                        actions.push(
                            ApplyAction::keyed("keep", &p, key)
                                .noted("no longer declared, but changed since weft set it"),
                        );
                    }
                }
                _ => {}
            }
        }
        for pl in &add {
            match &pl.owned {
                Owned::Element { key, value, .. } => {
                    if !doc.has_element(key, value) {
                        doc.add_element(key, value.clone())?;
                        actions.push(ApplyAction::keyed("add", &p, key));
                    }
                }
                Owned::Entry {
                    key,
                    value,
                    shared: true,
                    ..
                } => {
                    if doc.get(key).is_none() {
                        doc.set(key, value.clone())?;
                        actions.push(ApplyAction::keyed("set", &p, key));
                    }
                }
                Owned::Entry { key, value, .. } => {
                    let current = doc.get(key);
                    if !current.as_ref().is_some_and(|c| deep_equal(c, value)) {
                        let replacing =
                            current.is_some() && !previous_ids.contains(&placement_id(pl));
                        doc.set(key, value.clone())?;
                        let action = ApplyAction::keyed("set", &p, key);
                        actions.push(if replacing {
                            action.noted("replaced a value weft didn't set")
                        } else {
                            action
                        });
                    }
                }
                _ => {}
            }
        }
        if format == ConfigFormat::Json {
            for r in &drop {
                if let RecordKind::Entry { key, .. } | RecordKind::Element { key, .. } = &r.owned {
                    prune_empty_parents(&mut doc, key)?;
                }
            }
            if before.is_some() && !drop.is_empty() && is_empty_object(doc.get(&[]).as_ref()) {
                // Everything left was emptied by weft's own removals: the file goes too.
                io.remove(&p, &path::dirname(&p))?;
                continue;
            }
        }
        let after = doc.serialize();
        if after != before.clone().unwrap_or_default() {
            io.write(&p, after.as_bytes(), None)?;
        }
    }
    Ok(actions)
}

fn is_empty_object(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Object(m)) if m.is_empty())
}

/// Remove the objects a removal left empty, from `key`'s parent up.
fn prune_empty_parents(doc: &mut ConfigDoc, key: &[String]) -> Result<()> {
    for depth in (1..key.len()).rev() {
        let parent = &key[..depth];
        if !is_empty_object(doc.get(parent).as_ref()) {
            return Ok(());
        }
        doc.unset(parent)?;
    }
    Ok(())
}

/// Backups and the local scope's ledger are one developer's state, never part of a
/// project's commit.
fn ignore_local_state(base: &str) -> Result<()> {
    let ignore = path::join(&[base, ".weft", ".gitignore"]);
    let mut lines: Vec<String> = fs::read_to_string(&ignore)
        .map(|t| {
            t.split('\n')
                .filter(|l| !l.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let missing: Vec<String> = ["backup/", "applied.local.json"]
        .iter()
        .filter(|w| !lines.iter().any(|l| l == *w))
        .map(|s| s.to_string())
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    lines.extend(missing);
    crate::core::fsx::write(&ignore, format!("{}\n", lines.join("\n")).as_bytes()).map_err(io)
}
