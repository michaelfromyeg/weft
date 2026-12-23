//! Declared config values (spec §11: declare, never store). Values come from the
//! environment or a declared default and go only to a git-ignored local file, never to
//! the lockfile or the plugin.

use serde_json::{Map, Value};

use crate::core::fsx;
use crate::path;
use crate::schema::Plugin;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueSource {
    Env,
    Default,
    Missing,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConfigResolution {
    pub env: String,
    /// Where the value came from; never the value.
    pub source: ValueSource,
    pub secret: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SecretsResult {
    pub resolved: Vec<ConfigResolution>,
    /// The git-ignored file the values were written to, if any were found.
    pub path: Option<String>,
}

/// Add `patterns` to `<base>/.weft/.gitignore`, keeping what it already lists: the
/// directory also holds files a project commits (the `weft apply` ledger). A `*` that an
/// older weft wrote stays too: it may be all that keeps a signing key or a secrets file
/// out of git.
pub fn ignore_in_weft_dir(base: &str, patterns: &[&str]) -> std::io::Result<()> {
    let ignore = path::join(&[base, ".weft", ".gitignore"]);
    let current = std::fs::read_to_string(&ignore).unwrap_or_default();
    let mut lines: Vec<&str> = current.lines().filter(|l| !l.is_empty()).collect();
    let listed = lines.len();
    for pattern in patterns {
        if !lines.contains(pattern) {
            lines.push(pattern);
        }
    }
    if lines.len() == listed {
        return Ok(());
    }
    fsx::write(&ignore, format!("{}\n", lines.join("\n")).as_bytes())
}

pub fn resolve_config(plugin: &Plugin, cwd: &str) -> std::io::Result<SecretsResult> {
    let mut resolved = Vec::new();
    let mut values = Map::new();
    for component in &plugin.components {
        for v in component.config() {
            if let Ok(from_env) = std::env::var(&v.env) {
                values.insert(v.env.clone(), Value::String(from_env));
                resolved.push(ConfigResolution {
                    env: v.env,
                    source: ValueSource::Env,
                    secret: v.secret,
                });
            } else if let Some(default) = v.default {
                values.insert(v.env.clone(), Value::String(default));
                resolved.push(ConfigResolution {
                    env: v.env,
                    source: ValueSource::Default,
                    secret: v.secret,
                });
            } else {
                resolved.push(ConfigResolution {
                    env: v.env,
                    source: ValueSource::Missing,
                    secret: v.secret,
                });
            }
        }
    }
    if values.is_empty() {
        return Ok(SecretsResult {
            resolved,
            path: None,
        });
    }
    let dir = path::join2(cwd, ".weft");
    ignore_in_weft_dir(cwd, &["secrets.local.json"])?;
    let file = path::join2(&dir, "secrets.local.json");
    fsx::write(
        &file,
        crate::json::to_pretty_file(&Value::Object(values)).as_bytes(),
    )?;
    Ok(SecretsResult {
        resolved,
        path: Some(file),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_older_wefts_ignore_everything_line_stays() {
        let base = fsx::mkdtemp(&path::join2(&fsx::tmpdir(), "weft-ignore-test-")).unwrap();
        let ignore = path::join(&[&base, ".weft", ".gitignore"]);
        fsx::write(&ignore, b"*\n").unwrap();

        ignore_in_weft_dir(&base, &["signing.key"]).unwrap();

        let text = std::fs::read_to_string(&ignore).unwrap();
        std::fs::remove_dir_all(&base).unwrap();
        assert_eq!(text, "*\nsigning.key\n");
    }
}
