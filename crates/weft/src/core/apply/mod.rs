//! `weft apply`: write a plugin into each harness's own config files (the user's, a
//! project's, or one developer's for a project), and remove what an earlier apply of
//! the same plugin placed that it no longer declares. Only what weft placed is ever
//! changed or removed; a file or value edited since is left and reported.

mod config_files;
mod files;
mod ledger;
mod plan;
mod projects;
mod reconcile;

use std::collections::BTreeSet;
use std::fs;

use serde_json::{Map, Value, json};

use crate::core::compile::{load_or_fail, static_pass};
use crate::core::diagnostics::{Diagnostic, Error, Result, Severity};
use crate::core::harness::{HarnessCheck, check_harness};
use crate::core::version::coerce;
use crate::kit::config::{
    ApplyScope, ConfigAdapter, ConfigCtx, Owned, PlaceResult, Placement, Platform,
};
use crate::path;
use crate::schema::TARGETS;

pub use ledger::applied_sources;
use ledger::{placement_id, read_ledger};
use plan::{
    fail_on_version_problems, is_git_ignored, is_within, real_location, select_components,
    source_files, unique_placements,
};
use reconcile::{Reconcile, reconcile};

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
    let link = crate::core::fsx::SYMLINKS
        && scope == ApplyScope::Project
        && is_within(&real_location(&fb.root), &real_location(base));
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

    // Components limited to some projects: where they go, found once for every target.
    let project_checkouts: Vec<Option<(Vec<projects::Checkout>, Vec<String>)>> = selected
        .iter()
        .map(|rc| {
            rc.component
                .projects()
                .map(|p| projects::checkouts(&p, opts.home))
        })
        .collect();

    let mut reported_projects = std::collections::HashSet::new();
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
        for (rc, in_projects) in selected.iter().zip(&project_checkouts) {
            if !rc.component.targets_of(TARGETS).iter().any(|t| t == target) {
                continue;
            }
            let results = match in_projects {
                None => adapter.place(&rc.component, &ctx)?,
                Some(_) if scope != ApplyScope::User => vec![crate::kit::config::skip(
                    "projects: only a user-scope apply places a component in its projects",
                )],
                Some((checkouts, problems)) => {
                    // A project's problems are the component's, not a target's: once.
                    let mut results: Vec<PlaceResult> = if reported_projects.insert(rc.id.clone()) {
                        problems
                            .iter()
                            .map(|p| crate::kit::config::skip(p.clone()))
                            .collect()
                    } else {
                        Vec::new()
                    };
                    for checkout in checkouts {
                        let in_checkout = ConfigCtx {
                            base: checkout.root.clone(),
                            link: false,
                            ..ctx.with_scope(ApplyScope::Project)
                        };
                        results.extend(projects::place_in_checkout(
                            checkout,
                            rc.kind,
                            adapter.place(&rc.component, &in_checkout)?,
                        ));
                    }
                    results
                }
            };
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
                    PlaceResult::Place(p) => placed.push(match rc.component.native_for(target) {
                        Some(native) if rc.component.kind() == "agent" => {
                            with_native_agent(p, native, &fb)?
                        }
                        // An MCP server's entry in the harness's config file.
                        Some(native) if rc.component.kind() == "mcp" => match p.owned {
                            Owned::Entry {
                                format,
                                key,
                                value: serde_json::Value::Object(mut entry),
                                shared,
                            } => {
                                crate::kit::native::merge(&mut entry, native);
                                Placement {
                                    owned: Owned::Entry {
                                        format,
                                        key,
                                        value: serde_json::Value::Object(entry),
                                        shared,
                                    },
                                    ..p
                                }
                            }
                            owned => Placement { owned, ..p },
                        },
                        _ => p,
                    }),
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

/// An agent placement with the component's `native` keys for its harness merged in. A
/// link to the source becomes a copy, since the placed file now differs from it.
fn with_native_agent(
    p: Placement,
    native: &serde_json::Map<String, serde_json::Value>,
    fb: &crate::core::loader::FetchedPlugin,
) -> Result<Placement> {
    let contents = match &p.owned {
        Owned::File { contents, .. } => contents.clone(),
        Owned::Link { source } => fb.read(source).map_err(|e| {
            Error::msg(format!(
                "{}: native needs an agent file, not a directory ({e})",
                path::join2(&fb.root, source)
            ))
        })?,
        _ => return Ok(p),
    };
    Ok(Placement {
        owned: Owned::File {
            contents: crate::kit::native::merge_into_file(&p.path, &contents, native)?,
            executable: false,
        },
        ..p
    })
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
