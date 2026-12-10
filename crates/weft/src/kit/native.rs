//! `native`: a harness's own keys, merged over what weft writes for that harness when
//! weft has no portable way to say them (a plugin manifest field, an agent's model, an
//! MCP server's extra settings).

use serde_json::{Map, Value};

use crate::core::config_doc::ConfigDoc;
use crate::core::diagnostics::{Error, Result};
use crate::kit::config::ConfigFormat;
use crate::kit::frontmatter;

/// Merge `overrides` into `base`: objects merge key by key, `null` removes the key, and
/// anything else (arrays included) replaces it.
pub fn merge(base: &mut Map<String, Value>, overrides: &Map<String, Value>) {
    for (key, value) in overrides {
        match (base.get_mut(key), value) {
            (_, Value::Null) => {
                base.remove(key);
            }
            (Some(Value::Object(inner)), Value::Object(more)) => merge(inner, more),
            _ => {
                let mut value = value.clone();
                if let Value::Object(map) = &mut value {
                    strip_nulls(map);
                }
                base.insert(key.clone(), value);
            }
        }
    }
}

/// A file weft rendered for a harness (`path` names its format), with `overrides`
/// merged in: a Markdown file's frontmatter, or a TOML or JSON file's top level. Other
/// files are returned as they are.
pub fn merge_into_file(
    path: &str,
    contents: &[u8],
    overrides: &Map<String, Value>,
) -> Result<Vec<u8>> {
    let text = String::from_utf8_lossy(contents);
    let ext = crate::path::extname(path).to_ascii_lowercase();
    let merged = match ext.as_str() {
        ".md" => {
            let fm =
                frontmatter::parse(&text).map_err(|e| Error::msg(format!("{path}: {}", e.0)))?;
            let mut data = fm.data.as_object().cloned().unwrap_or_default();
            merge(&mut data, overrides);
            frontmatter::render(&Value::Object(data), &fm.body)
        }
        ".toml" => {
            let mut doc = ConfigDoc::open(ConfigFormat::Toml, Some(&text), path)?;
            for (key, value) in overrides {
                let key = vec![key.clone()];
                let mut top = Map::new();
                if let Some(current) = doc.get(&key) {
                    top.insert(key[0].clone(), current);
                }
                merge(&mut top, &Map::from_iter([(key[0].clone(), value.clone())]));
                match top.remove(&key[0]) {
                    Some(v) => doc.set(&key, v)?,
                    None => doc.unset(&key)?,
                }
            }
            doc.serialize()
        }
        ".json" => {
            let mut data = crate::json::parse(&text)
                .map_err(|e| Error::msg(format!("{path}: {e}")))?
                .as_object()
                .cloned()
                .unwrap_or_default();
            merge(&mut data, overrides);
            String::from_utf8(crate::kit::json_file(&Value::Object(data))).unwrap()
        }
        _ => return Ok(contents.to_vec()),
    };
    Ok(merged.into_bytes())
}

/// A new object can't remove anything, so its `null`s are dropped rather than written.
fn strip_nulls(map: &mut Map<String, Value>) {
    map.retain(|_, v| !v.is_null());
    for v in map.values_mut() {
        if let Value::Object(inner) = v {
            strip_nulls(inner);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn merged(base: Value, overrides: Value) -> Value {
        let mut base = base.as_object().unwrap().clone();
        merge(&mut base, overrides.as_object().unwrap());
        Value::Object(base)
    }

    #[test]
    fn a_new_key_is_added() {
        assert_eq!(
            merged(json!({ "name": "p" }), json!({ "homepage": "https://x" })),
            json!({ "name": "p", "homepage": "https://x" })
        );
    }

    #[test]
    fn a_scalar_replaces_what_weft_generated() {
        assert_eq!(
            merged(json!({ "model": "opus" }), json!({ "model": "gpt-6" })),
            json!({ "model": "gpt-6" })
        );
    }

    #[test]
    fn objects_merge_key_by_key() {
        assert_eq!(
            merged(
                json!({ "env": { "A": "1", "B": "2" } }),
                json!({ "env": { "B": "3", "C": "4" } })
            ),
            json!({ "env": { "A": "1", "B": "3", "C": "4" } })
        );
    }

    #[test]
    fn an_array_replaces_the_whole_array() {
        assert_eq!(
            merged(json!({ "args": ["-y", "x"] }), json!({ "args": ["z"] })),
            json!({ "args": ["z"] })
        );
    }

    #[test]
    fn null_removes_a_key() {
        assert_eq!(
            merged(
                json!({ "tools": ["Read"], "name": "r" }),
                json!({ "tools": null })
            ),
            json!({ "name": "r" })
        );
    }

    fn merged_file(path: &str, text: &str, overrides: Value) -> String {
        String::from_utf8(
            merge_into_file(path, text.as_bytes(), overrides.as_object().unwrap()).unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn markdown_overrides_go_into_the_frontmatter() {
        assert_eq!(
            merged_file(
                "agents/r.md",
                "---\nname: r\nmodel: opus\ntools: Read, Grep\n---\nReview it.\n",
                json!({ "model": "gpt-6", "tools": null })
            ),
            "---\nname: r\nmodel: gpt-6\n---\nReview it.\n"
        );
    }

    #[test]
    fn toml_overrides_set_top_level_keys() {
        assert_eq!(
            merged_file(
                "agents/r.toml",
                "name = \"r\"\ndeveloper_instructions = \"\"\"\nReview it.\n\"\"\"\n",
                json!({ "model": "gpt-6", "model_reasoning_effort": "high" })
            ),
            "name = \"r\"\ndeveloper_instructions = \"\"\"\nReview it.\n\"\"\"\nmodel = \"gpt-6\"\nmodel_reasoning_effort = \"high\"\n"
        );
    }

    #[test]
    fn another_file_is_left_as_it_is() {
        assert_eq!(merged_file("a.sh", "echo\n", json!({ "x": 1 })), "echo\n");
    }

    #[test]
    fn null_inside_a_new_object_is_dropped() {
        assert_eq!(
            merged(json!({}), json!({ "interface": { "a": 1, "b": null } })),
            json!({ "interface": { "a": 1 } })
        );
    }
}
