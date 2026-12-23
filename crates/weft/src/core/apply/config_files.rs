//! Owned keys and array elements in shared config files: one read and one write per
//! file, removing stale values weft set and setting the desired ones.

use std::collections::BTreeSet;
use std::fs;

use serde_json::Value;

use super::ApplyAction;
use super::files::Io;
use super::ledger::{Record, RecordKind, placement_id};
use crate::core::config_doc::ConfigDoc;
use crate::core::diagnostics::Result;
use crate::js::deep_equal;
use crate::kit::config::{ConfigFormat, Owned, Placement};
use crate::path;

struct Slot<'a> {
    path: String,
    format: ConfigFormat,
    add: Vec<&'a Placement>,
    drop: Vec<&'a Record>,
}

/// Every owned-key and owned-element change, one read and one write per config file.
pub(super) fn edit_config_files(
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
                        actions.push(ApplyAction::keyed("remove", &p, &element_label(key, value)));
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
                        actions.push(ApplyAction::keyed("add", &p, &element_label(key, value)));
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
        for r in &drop {
            if let RecordKind::Entry { key, .. } | RecordKind::Element { key, .. } = &r.owned {
                prune_empty_parents(&mut doc, key)?;
            }
        }
        let emptied = match format {
            ConfigFormat::Json => is_empty_object(doc.get(&[]).as_ref()),
            ConfigFormat::Lines | ConfigFormat::Toml | ConfigFormat::Yaml => {
                doc.serialize().trim().is_empty()
            }
        };
        if before.is_some() && !drop.is_empty() && emptied {
            // Everything left was emptied by weft's own removals: the file goes too.
            io.remove(&p, &path::dirname(&p))?;
            continue;
        }
        let after = doc.serialize();
        if after != before.clone().unwrap_or_default() {
            io.write(&p, after.as_bytes(), None)?;
        }
    }
    Ok(actions)
}

/// How an element's action names it: its array's key, or for a lines file (the array
/// at the empty key) the line itself.
fn element_label(key: &[String], value: &Value) -> Vec<String> {
    match (key.is_empty(), value) {
        (true, Value::String(line)) => vec![line.clone()],
        _ => key.to_vec(),
    }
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
