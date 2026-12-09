//! The ledger (`.weft/applied.json`, or `applied.local.json` for the local scope): what
//! each source's applies placed, so a later apply can find and safely undo it.

use std::fs;

use serde_json::{Map, Value, json};

use super::files::link_target;
use super::{io, resolve_path};
use crate::core::diagnostics::{Error, Result};
use crate::core::place::sha256;
use crate::kit::config::{ApplyScope, ConfigFormat, Owned, Placement};
use crate::path;

/// One placement as the ledger remembers it: enough to find and safely undo it, and
/// the targets it was placed for (older ledgers lack them).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Record {
    pub(super) path: String,
    pub(super) owned: RecordKind,
    pub(super) targets: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum RecordKind {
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

    pub(super) fn id(&self) -> String {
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

pub(super) fn placement_id(p: &Placement) -> String {
    match &p.owned {
        Owned::File { .. } => format!("file:{}", p.path),
        Owned::Link { .. } => format!("link:{}", p.path),
        Owned::Entry { key, .. } => entry_id(&p.path, key),
        Owned::Element { key, value, .. } => element_id(&p.path, key, value),
    }
}

/// Paths under the base are stored relative to it, so a project's ledger can be
/// committed and read on any checkout.
pub(super) struct Ledger {
    pub(super) sources: Vec<(String, LedgerSource)>,
}

pub(super) struct LedgerSource {
    pub(super) placements: Vec<Record>,
    pub(super) only: Option<Vec<String>>,
}

impl Ledger {
    pub(super) fn get(&self, id: &str) -> Option<&LedgerSource> {
        self.sources.iter().find(|(s, _)| s == id).map(|(_, l)| l)
    }

    pub(super) fn remove(&mut self, id: &str) {
        self.sources.retain(|(s, _)| s != id);
    }

    pub(super) fn set(&mut self, id: &str, source: LedgerSource) {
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

pub(super) fn read_ledger(base: &str, scope: ApplyScope) -> Result<Ledger> {
    let p = path::join2(base, ledger_file(scope));
    let Ok(text) = fs::read_to_string(&p) else {
        return Ok(Ledger {
            sources: Vec::new(),
        });
    };
    let stored: Value = crate::json::parse(&text).map_err(|e| Error::msg(format!("{p}: {e}")))?;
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

pub(super) fn write_ledger(base: &str, scope: ApplyScope, ledger: &Ledger) -> Result<()> {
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

/// A path as the ledger stores it: relative when under `base`.
fn ledger_path(base: &str, p: &str) -> String {
    if p.starts_with(&format!("{base}/")) {
        path::relative(base, p)
    } else {
        p.to_string()
    }
}

pub(super) fn to_record(p: &Placement, targets: Option<Vec<String>>) -> Record {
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

/// Backups and the local scope's ledger are one developer's state, never part of a
/// project's commit.
pub(super) fn ignore_local_state(base: &str) -> Result<()> {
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
