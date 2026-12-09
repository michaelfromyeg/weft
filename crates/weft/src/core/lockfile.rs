//! `weft.lock`: the ledger of everything installed into one target (a project, or
//! `~/.weft` for the user scope). It drives update, uninstall and verify.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::core::compile::CompileResult;
use crate::core::version::WEFT_VERSION;
use crate::kit::Scope;
use crate::path;
use crate::schema::{self, defs};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArtifactRecord {
    pub plugin: String,
    pub component: String,
    pub target: String,
    pub scope: String,
    /// Absolute placement path.
    pub path: String,
    pub hash: String,
    pub placement: String,
    /// Executable artifacts start disabled (spec §11).
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DependencyLock {
    pub id: String,
    pub range: String,
    #[serde(rename = "resolvedSha")]
    pub resolved_sha: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginLock {
    pub id: String,
    pub version: String,
    #[serde(rename = "ref")]
    pub reference: String,
    pub sha: String,
    pub dependencies: Vec<DependencyLock>,
    /// Bare leaf -> fully-qualified id.
    pub aliases: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdapterRecord {
    pub version: String,
    #[serde(rename = "targetSchema")]
    pub target_schema: String,
    #[serde(rename = "harnessRange", skip_serializing_if = "Option::is_none")]
    pub harness_range: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lockfile {
    #[serde(rename = "weftVersion")]
    pub weft_version: String,
    #[serde(rename = "generatedAt")]
    pub generated_at: String,
    pub plugins: Vec<PluginLock>,
    pub artifacts: Vec<ArtifactRecord>,
    /// Adapter versions per target, in first-recorded order.
    pub adapters: Map<String, Value>,
}

/// One plugin's contribution: its record, placed artifacts, and adapters used.
#[derive(Debug, Clone)]
pub struct LockEntry {
    pub plugin: PluginLock,
    pub artifacts: Vec<ArtifactRecord>,
    pub adapters: Map<String, Value>,
}

pub fn build_lock_entry(
    result: &CompileResult,
    artifacts: Vec<ArtifactRecord>,
    reference: &str,
    sha: &str,
    dependencies: &[crate::core::deps::DependencyRecord],
) -> LockEntry {
    let mut adapters = Map::new();
    for t in &result.targets {
        let record = AdapterRecord {
            version: t.adapter.version().to_string(),
            target_schema: t.adapter.target_schema().to_string(),
            harness_range: t.adapter.harness().map(|h| h.range.to_string()),
        };
        adapters.insert(
            t.target.to_string(),
            serde_json::to_value(record).expect("an adapter record serializes"),
        );
    }
    LockEntry {
        plugin: PluginLock {
            id: result.id.clone(),
            version: result.fb.plugin.version.clone(),
            reference: reference.to_string(),
            sha: sha.to_string(),
            dependencies: dependencies
                .iter()
                .map(|d| DependencyLock {
                    id: d.id.clone(),
                    range: d.range.clone(),
                    resolved_sha: d.resolved_sha.clone(),
                })
                .collect(),
            aliases: result
                .aliases
                .iter()
                .map(|(leaf, id)| (leaf.clone(), Value::String(id.clone())))
                .collect(),
        },
        artifacts,
        adapters,
    }
}

/// Upsert entries by plugin id: a reinstalled plugin replaces its record, and its
/// artifacts for the targets the entry covers. Its artifacts for other targets, and
/// every other plugin, stay.
pub fn merge_lock(
    existing: Option<Lockfile>,
    entries: Vec<LockEntry>,
    generated_at: &str,
) -> Lockfile {
    let replacing: Vec<String> = entries.iter().map(|e| e.plugin.id.clone()).collect();
    let replaced_target = |a: &ArtifactRecord| {
        entries
            .iter()
            .any(|e| e.plugin.id == a.plugin && e.adapters.contains_key(&a.target))
    };
    let (mut plugins, mut artifacts, mut adapters) = match existing {
        Some(lock) => (lock.plugins, lock.artifacts, lock.adapters),
        None => (Vec::new(), Vec::new(), Map::new()),
    };
    plugins.retain(|p| !replacing.contains(&p.id));
    artifacts.retain(|a| !replaced_target(a));
    for e in entries {
        plugins.push(e.plugin);
        artifacts.extend(e.artifacts);
        for (k, v) in e.adapters {
            adapters.insert(k, v);
        }
    }
    Lockfile {
        weft_version: WEFT_VERSION.to_string(),
        generated_at: generated_at.to_string(),
        plugins,
        artifacts,
        adapters,
    }
}

/// Where a target's `weft.lock` lives: the project for project scope, `~/.weft` for
/// the user scope.
pub fn lock_dir_for_scope(scope: Scope, cwd: &str) -> String {
    match scope {
        Scope::User => path::join2(&crate::core::home(), ".weft"),
        Scope::Project => cwd.to_string(),
    }
}

pub fn serialize(lock: &Lockfile) -> String {
    crate::json::to_pretty_file(&serde_json::to_value(lock).expect("a lockfile serializes"))
}

pub fn write_lock(dir: &str, lock: &Lockfile) -> std::io::Result<String> {
    let p = path::join2(dir, "weft.lock");
    std::fs::write(&p, serialize(lock))?;
    Ok(p)
}

/// Read and validate a lockfile; none when absent or malformed.
pub fn read_lock(dir: &str) -> Option<Lockfile> {
    let text = std::fs::read_to_string(path::join2(dir, "weft.lock")).ok()?;
    let raw: Value = crate::json::parse(&text).ok()?;
    let valid = schema::validate(&defs::LOCKFILE, &raw).ok()?;
    serde_json::from_value(valid).ok()
}

/// The current time as `Date.prototype.toISOString()` writes it.
pub fn now_iso() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs() as i64;
    let millis = now.subsec_millis();
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Days since 1970-01-01 to a (year, month, day), from Howard Hinnant's algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_to_dates() {
        assert_eq!(civil_from_days(20_454), (2026, 1, 1));
    }

    #[test]
    fn the_epoch() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
    }

    fn artifact(plugin: &str, target: &str, path: &str) -> ArtifactRecord {
        ArtifactRecord {
            plugin: plugin.into(),
            component: "com.acme/skill".into(),
            target: target.into(),
            scope: "user".into(),
            path: path.into(),
            hash: "h".into(),
            placement: "copy".into(),
            enabled: true,
        }
    }

    fn entry(plugin: &str, targets: &[&str], artifacts: Vec<ArtifactRecord>) -> LockEntry {
        LockEntry {
            plugin: PluginLock {
                id: plugin.into(),
                version: "1.0.0".into(),
                reference: String::new(),
                sha: String::new(),
                dependencies: Vec::new(),
                aliases: Map::new(),
            },
            artifacts,
            adapters: targets
                .iter()
                .map(|t| (t.to_string(), Value::Null))
                .collect(),
        }
    }

    #[test]
    fn reinstalling_for_one_target_keeps_the_others() {
        let first = merge_lock(
            None,
            vec![entry(
                "com.acme/p",
                &["claude", "codex"],
                vec![
                    artifact("com.acme/p", "claude", "/c/old"),
                    artifact("com.acme/p", "codex", "/x/old"),
                ],
            )],
            "t1",
        );

        let second = merge_lock(
            Some(first),
            vec![entry(
                "com.acme/p",
                &["codex"],
                vec![artifact("com.acme/p", "codex", "/x/new")],
            )],
            "t2",
        );

        let paths: Vec<&str> = second.artifacts.iter().map(|a| a.path.as_str()).collect();
        assert_eq!(paths, vec!["/c/old", "/x/new"]);
    }
}
