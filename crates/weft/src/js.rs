//! JavaScript's view of JSON values, where weft's behavior depended on it.

use serde_json::Value;

/// JavaScript truthiness of an optional value (`undefined` is falsy).
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// `String(value)`.
pub fn to_string(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(_) => crate::json::to_js_string(value),
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|v| match v {
                Value::Null => String::new(),
                other => to_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

/// `String(value)` where the value may be `undefined`.
pub fn to_string_or_undefined(value: Option<&Value>) -> String {
    value.map_or_else(|| "undefined".into(), to_string)
}

/// `value?.[key]` on parsed JSON: an object's property, else `undefined`.
pub fn prop<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    value?.as_object()?.get(key)
}

/// The left side of `a ?? b`: the value unless it is `null` or `undefined`.
pub fn non_nullish(value: Option<&Value>) -> Option<&Value> {
    value.filter(|v| !v.is_null())
}

/// `Object.entries(value)` on parsed JSON: an object's properties, an array's
/// indexed items, a string's characters, and nothing for other values.
pub fn entries(value: &Value) -> Vec<(String, Value)> {
    match value {
        Value::Object(map) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v.clone()))
            .collect(),
        Value::String(s) => s
            .chars()
            .enumerate()
            .map(|(i, c)| (i.to_string(), Value::String(c.to_string())))
            .collect(),
        _ => Vec::new(),
    }
}

/// `Array.prototype.sort()` on strings, which compares UTF-16 code units.
pub fn sort_strings(items: &mut [String]) {
    items.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
}

/// An array index as JavaScript defines it: a canonical integer below 2^32 - 1.
fn array_index(key: &str) -> Option<u32> {
    let n: u32 = key.parse().ok()?;
    (n != u32::MAX && n.to_string() == key).then_some(n)
}

/// A parsed value with every object's keys in JavaScript's property order: array
/// indices ascending, then the rest in insertion order. `JSON.parse` builds objects
/// that way, so it decides the order `Object.entries` and `JSON.stringify` see.
pub fn with_js_key_order(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let (mut indexed, named): (Vec<_>, Vec<_>) = map
                .into_iter()
                .map(|(k, v)| (k, with_js_key_order(v)))
                .partition(|(k, _)| array_index(k).is_some());
            indexed.sort_by_key(|(k, _)| array_index(k));
            Value::Object(indexed.into_iter().chain(named).collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(with_js_key_order).collect()),
        other => other,
    }
}

/// `String.prototype.trim()`: JavaScript's whitespace set differs from Rust's
/// `char::is_whitespace` (it includes U+FEFF and excludes U+0085).
pub fn trim(s: &str) -> &str {
    s.trim_matches(|c: char| c == '\u{feff}' || (c != '\u{85}' && c.is_whitespace()))
}

/// Node's `isDeepStrictEqual` for JSON values: objects compare without regard to key
/// order, numbers by value.
pub fn deep_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| deep_equal(a, b))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| deep_equal(v, w)))
        }
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn array_index_keys_come_first_in_numeric_order() {
        let value: Value = serde_json::from_str(r#"{"b":1,"10":2,"a":3,"2":4}"#).unwrap();
        assert_eq!(
            crate::json::to_js_string(&with_js_key_order(value)),
            r#"{"2":4,"10":2,"b":1,"a":3}"#
        );
    }

    #[test]
    fn non_canonical_numeric_keys_keep_their_place() {
        let value: Value = serde_json::from_str(r#"{"b":1,"01":2,"4294967295":3}"#).unwrap();
        assert_eq!(
            crate::json::to_js_string(&with_js_key_order(value)),
            r#"{"b":1,"01":2,"4294967295":3}"#
        );
    }

    #[test]
    fn nested_objects_are_reordered_too() {
        let value: Value = serde_json::from_str(r#"[{"x":{"b":1,"0":2}}]"#).unwrap();
        assert_eq!(
            crate::json::to_js_string(&with_js_key_order(value)),
            r#"[{"x":{"0":2,"b":1}}]"#
        );
    }

    #[test]
    fn entries_of_a_string_are_its_characters() {
        assert_eq!(
            entries(&json!("ab")),
            vec![("0".to_string(), json!("a")), ("1".to_string(), json!("b"))]
        );
    }

    #[test]
    fn sort_strings_compares_utf16_code_units() {
        let mut items = vec!["\u{ff61}".to_string(), "\u{1f600}".to_string()];
        sort_strings(&mut items);
        assert_eq!(items, vec!["\u{1f600}".to_string(), "\u{ff61}".to_string()]);
    }

    #[test]
    fn prop_of_a_non_object_is_undefined() {
        assert_eq!(prop(Some(&json!("str")), "name"), None);
    }
}
