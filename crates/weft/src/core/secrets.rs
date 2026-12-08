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
    // Ignore the whole local-config dir so resolved values never get committed.
    fsx::write(&path::join2(&dir, ".gitignore"), b"*\n")?;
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
