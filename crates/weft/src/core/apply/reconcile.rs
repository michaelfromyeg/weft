//! Reconciling one source's placements: write what is desired, remove what an earlier
//! apply placed that is no longer declared, and record the result in the ledger.

use std::collections::BTreeSet;

use super::ApplyAction;
use super::config_files::edit_config_files;
use super::files::{Io, remove_file, remove_link, write_file, write_link};
use super::ledger::{
    Ledger, LedgerSource, Record, RecordKind, placement_id, read_ledger, to_record, write_ledger,
};
use super::plan::describe;
use crate::core::diagnostics::{Diagnostic, Error, Result};
use crate::kit::config::{ApplyScope, Owned, Placement};

pub(super) struct Reconcile {
    pub(super) dry_run: bool,
    pub(super) only: Option<Vec<String>>,
    /// The targets each desired placement is for, by placement id.
    pub(super) placed_for: Vec<(String, BTreeSet<String>)>,
    /// The targets this apply was limited to; none = all.
    pub(super) targets: Option<Vec<String>>,
}

/// Bring one source's placements in `base` to `desired`, then update the ledger.
pub(super) fn reconcile(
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
            conflicts.push(Diagnostic::error(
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
