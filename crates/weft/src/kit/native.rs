//! `native`: a harness's own keys, merged over what weft writes for that harness when
//! weft has no portable way to say them (a plugin manifest field, an agent's model, an
//! MCP server's extra settings).

use serde_json::{Map, Value};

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

    #[test]
    fn null_inside_a_new_object_is_dropped() {
        assert_eq!(
            merged(json!({}), json!({ "interface": { "a": 1, "b": null } })),
            json!({ "interface": { "a": 1 } })
        );
    }
}
