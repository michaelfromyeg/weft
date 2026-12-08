//! The `weft.index/1` metadata index (spec §10): which plugins exist, at which
//! versions, with which badges. It never hosts plugin contents. An index is kept as
//! its JSON value, in the key order TypeScript wrote.

mod federation;
mod publish;
mod scan;

use serde_json::{Map, Value, json};

use crate::core::compile::lint;
use crate::core::diagnostics::{Error, Result};
use crate::core::resolve::git_info;
use crate::schema::{defs, validate};

pub use federation::{
    DEFAULT_REGISTRY, federate, fetch_mcp_registry, mcp_servers_to_entries, parse_servers,
};
pub use publish::{BadgeResult, PublishResult, compute_badges, publish_check};
pub use scan::{ScanFinding, ScanResult, scan_plugin, scan_text};

/// One published version of a plugin, as the index records it.
pub struct IndexPluginInput {
    pub id: String,
    pub source: String,
    pub version: String,
    pub reference: String,
    pub sha: String,
    pub badges: Vec<String>,
    pub harness_coverage: Vec<String>,
}

/// Build an index from per-version plugin metadata. Entries are grouped by id (the
/// first source wins) and accumulate versions in order.
pub fn build_index(plugins: &[IndexPluginInput], federated: &[Value]) -> Value {
    let mut entries: Vec<Map<String, Value>> = Vec::new();
    for p in plugins {
        let version = json!({
            "version": p.version,
            "ref": p.reference,
            "sha": p.sha,
            "badges": p.badges,
            "harnessCoverage": p.harness_coverage,
        });
        match entries.iter_mut().find(|e| e["id"] == p.id.as_str()) {
            Some(entry) => entry["versions"].as_array_mut().unwrap().push(version),
            None => {
                let mut entry = Map::new();
                entry.insert("id".into(), p.id.clone().into());
                entry.insert("source".into(), p.source.clone().into());
                entry.insert("versions".into(), Value::Array(vec![version]));
                entries.push(entry);
            }
        }
    }
    let mut index = Map::new();
    index.insert("schema".into(), "weft.index/1".into());
    index.insert(
        "plugins".into(),
        Value::Array(entries.into_iter().map(Value::Object).collect()),
    );
    if !federated.is_empty() {
        index.insert("federated".into(), Value::Array(federated.to_vec()));
    }
    Value::Object(index)
}

/// The index file's text: `JSON.stringify(index, null, 2)` and a newline.
pub fn serialize_index(index: &Value) -> String {
    crate::json::to_pretty_file(index)
}

/// Build an index from plugin directories: each is statically validated for the
/// `valid` badge and stamped with its git ref and SHA. (`tested` comes from the
/// publish gate, which runs evals.)
pub fn index_from_plugin_dirs(dirs: &[String]) -> Result<Value> {
    let mut inputs = Vec::new();
    for dir in dirs {
        let (fb, pass) = lint(dir)?;
        let (reference, sha) = git_info(dir);
        inputs.push(IndexPluginInput {
            id: pass.id.clone(),
            source: dir.clone(),
            version: fb.plugin.version.clone(),
            reference,
            sha,
            badges: if pass.diagnostics.has_errors() {
                Vec::new()
            } else {
                vec!["valid".into()]
            },
            harness_coverage: Vec::new(),
        });
    }
    Ok(build_index(&inputs, &[]))
}

/// Parse and validate a serialized index.
pub fn load_index(text: &str) -> Result<Value> {
    let raw: Value = serde_json::from_str(text).map_err(|e| Error::msg(e.to_string()))?;
    validate(&defs::INDEX_FILE, &raw).map_err(|issues| {
        let messages: Vec<String> = issues
            .iter()
            .map(|i| format!("{}: {}", i.path, i.message))
            .collect();
        Error::msg(messages.join("\n"))
    })
}

fn plugins(index: &Value) -> &[Value] {
    index["plugins"].as_array().map_or(&[], Vec::as_slice)
}

pub fn find_plugin<'a>(index: &'a Value, id: &str) -> Option<&'a Value> {
    plugins(index).iter().find(|p| p["id"] == id)
}

/// The last-listed version of an entry (publish order).
pub fn latest_version(entry: &Value) -> Option<&Value> {
    entry["versions"].as_array()?.last()
}

/// Entries whose latest version carries `badge`.
pub fn plugins_with_badge<'a>(index: &'a Value, badge: &str) -> Vec<&'a Value> {
    plugins(index)
        .iter()
        .filter(|p| {
            latest_version(p)
                .and_then(|v| v["badges"].as_array())
                .is_some_and(|b| b.iter().any(|x| x == badge))
        })
        .collect()
}

/// Opt-in, aggregate-only install telemetry: one more install for `id`. A count,
/// never identity.
pub fn record_install(index: &Value, id: &str) -> Value {
    let mut index = index.clone();
    if let Some(list) = index["plugins"].as_array_mut() {
        for p in list.iter_mut().filter(|p| p["id"] == id) {
            let count = |key: &str| p["telemetry"][key].as_f64().unwrap_or(0.0);
            let telemetry = json!({
                "installs": crate::json::number(count("installs") + 1.0),
                "activeUsage": crate::json::number(count("activeUsage")),
            });
            p.as_object_mut()
                .unwrap()
                .insert("telemetry".into(), telemetry);
        }
    }
    index
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(id: &str, version: &str) -> IndexPluginInput {
        IndexPluginInput {
            id: id.into(),
            source: format!("src-{version}"),
            version: version.into(),
            reference: "main".into(),
            sha: "abc".into(),
            badges: vec!["valid".into()],
            harness_coverage: Vec::new(),
        }
    }

    #[test]
    fn versions_of_one_id_group_under_the_first_source() {
        let index = build_index(&[input("a/x", "1.0.0"), input("a/x", "1.1.0")], &[]);
        assert_eq!(
            serde_json::to_string(&index["plugins"]).unwrap(),
            r#"[{"id":"a/x","source":"src-1.0.0","versions":[{"version":"1.0.0","ref":"main","sha":"abc","badges":["valid"],"harnessCoverage":[]},{"version":"1.1.0","ref":"main","sha":"abc","badges":["valid"],"harnessCoverage":[]}]}]"#
        );
    }

    #[test]
    fn an_index_without_federation_has_no_federated_key() {
        let index = build_index(&[], &[]);
        assert_eq!(
            serde_json::to_string(&index).unwrap(),
            r#"{"schema":"weft.index/1","plugins":[]}"#
        );
    }

    #[test]
    fn plugins_with_badge_reads_the_latest_version() {
        let mut old = input("a/x", "1.0.0");
        old.badges = vec!["tested".into()];
        let index = build_index(&[old, input("a/x", "1.1.0")], &[]);
        assert_eq!(plugins_with_badge(&index, "tested").len(), 0);
    }

    #[test]
    fn record_install_counts_up_from_zero() {
        let index = build_index(&[input("a/x", "1.0.0")], &[]);
        let index = record_install(&record_install(&index, "a/x"), "a/x");
        assert_eq!(
            find_plugin(&index, "a/x").unwrap()["telemetry"],
            json!({ "installs": 2, "activeUsage": 0 })
        );
    }

    #[test]
    fn load_index_rejects_an_unknown_badge() {
        let text = r#"{"schema":"weft.index/1","plugins":[{"id":"a","source":"s","versions":[{"version":"1","ref":"r","sha":"","badges":["shiny"],"harnessCoverage":[]}]}]}"#;
        assert!(load_index(text).is_err());
    }
}
