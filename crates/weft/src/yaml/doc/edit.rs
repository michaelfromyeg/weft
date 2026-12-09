//! `setIn`, `deleteIn` and `toJS` on the document model.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use super::{Document, Kind, Node, Pair, ScalarValue, YamlMap};

/// `Collection.setIn` / `deleteIn` failures, worded as the package words them.
fn not_a_collection(key: &str, rest: &[String]) -> String {
    format!(
        "Expected YAML collection at {key}. Remaining path: {}",
        rest.join(",")
    )
}

const NOT_A_COLLECTION_DOC: &str = "Expected a YAML collection as document contents";

/// `asItemIndex`: a sequence index from a key, as JavaScript's `Number()` reads it.
fn item_index(key: &str) -> Option<usize> {
    static DECIMAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[+-]?(?:[0-9]+\.?[0-9]*|\.[0-9]+)(?:[eE][+-]?[0-9]+)?$").unwrap()
    });
    let t = key.trim();
    if key.is_empty() {
        return None;
    }
    let n = if t.is_empty() {
        0.0
    } else if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()? as f64
    } else if DECIMAL.is_match(t) {
        t.parse::<f64>().ok()?
    } else {
        return None;
    };
    (n.fract() == 0.0 && (0.0..1e15).contains(&n)).then_some(n as usize)
}

impl YamlMap {
    fn find(&self, key: &str) -> Option<usize> {
        self.items.iter().position(|p| match &p.key.kind {
            Kind::Scalar(s) => s.value == ScalarValue::String(key.to_string()),
            _ => false,
        })
    }
}

impl Node {
    /// `get(key, true)`: the child node at `key`; `None` when it's absent (or a pair
    /// without a value).
    fn child_mut(&mut self, key: &str) -> Option<&mut Node> {
        match &mut self.kind {
            Kind::Map(map) => {
                let i = map.find(key)?;
                map.items[i].value.as_mut()
            }
            Kind::Seq(seq) => seq.items.get_mut(item_index(key)?),
            _ => None,
        }
    }

    fn set(&mut self, key: &str, value: Node) -> Result<(), String> {
        match &mut self.kind {
            Kind::Map(map) => {
                match map.find(key) {
                    Some(i) => map.items[i].value = Some(value),
                    None => map.items.push(Pair {
                        key: Node::scalar(ScalarValue::String(key.to_string())),
                        value: Some(value),
                        bare_key: true,
                    }),
                }
                Ok(())
            }
            Kind::Seq(seq) => {
                let idx =
                    item_index(key).ok_or_else(|| format!("Expected a valid index, not {key}."))?;
                if idx < seq.items.len() {
                    seq.items[idx] = value;
                } else if idx == seq.items.len() {
                    seq.items.push(value);
                } else {
                    return Err(format!("{key} is past the end of the sequence"));
                }
                Ok(())
            }
            _ => Err(NOT_A_COLLECTION_DOC.into()),
        }
    }

    fn set_in(&mut self, path: &[String], value: Node) -> Result<(), String> {
        let (key, rest) = path.split_first().expect("a non-empty path");
        if rest.is_empty() {
            return self.set(key, value);
        }
        match self.child_mut(key) {
            Some(node) if node.is_collection() => node.set_in(rest, value),
            Some(_) => Err(not_a_collection(key, rest)),
            None => self.set(key, collection_from_path(rest, value)),
        }
    }

    fn delete(&mut self, key: &str) {
        match &mut self.kind {
            Kind::Map(map) => {
                if let Some(i) = map.find(key) {
                    map.items.remove(i);
                }
            }
            Kind::Seq(seq) => {
                if let Some(i) = item_index(key).filter(|&i| i < seq.items.len()) {
                    seq.items.remove(i);
                }
            }
            _ => {}
        }
    }

    fn delete_in(&mut self, path: &[String]) -> Result<(), String> {
        let (key, rest) = path.split_first().expect("a non-empty path");
        if rest.is_empty() {
            self.delete(key);
            return Ok(());
        }
        match self.child_mut(key) {
            Some(node) if node.is_collection() => node.delete_in(rest),
            _ => Err(not_a_collection(key, rest)),
        }
    }
}

/// `collectionFromPath`: nested maps leading to `value`.
fn collection_from_path(path: &[String], value: Node) -> Node {
    path.iter().rev().fold(value, |v, k| {
        Node::new(Kind::Map(YamlMap {
            items: vec![Pair {
                key: Node::scalar(ScalarValue::String(k.clone())),
                value: Some(v),
                bare_key: false,
            }],
            flow: false,
        }))
    })
}

impl Document {
    /// `doc.setIn(path, doc.createNode(value))`.
    pub fn set_in(&mut self, path: &[String], value: &Value) -> Result<(), String> {
        let node = Node::from_value(value);
        if path.is_empty() {
            self.contents = Some(node);
            return Ok(());
        }
        match &mut self.contents {
            None => {
                self.contents = Some(collection_from_path(path, node));
                Ok(())
            }
            Some(c) if c.is_collection() => c.set_in(path, node),
            Some(_) => Err(NOT_A_COLLECTION_DOC.into()),
        }
    }

    /// `doc.deleteIn(path)`.
    pub fn delete_in(&mut self, path: &[String]) -> Result<(), String> {
        if path.is_empty() {
            self.contents = None;
            return Ok(());
        }
        match &mut self.contents {
            Some(c) if c.is_collection() => c.delete_in(path),
            _ => Err(NOT_A_COLLECTION_DOC.into()),
        }
    }

    /// Fails as the package's `toString()` does when an alias comes before its anchor
    /// (as after deleting the anchored node).
    pub fn check_aliases(&self) -> Result<(), String> {
        fn walk(node: &Node, seen: &mut Vec<String>) -> Result<(), String> {
            if !node.anchor.is_empty() {
                seen.push(node.anchor.clone());
            }
            match &node.kind {
                Kind::Alias(name) if !seen.contains(name) => Err(format!(
                    "Unresolved alias (the anchor must be set before the alias): {name}"
                )),
                Kind::Map(map) => map.items.iter().try_for_each(|p| {
                    walk(&p.key, seen)?;
                    p.value.as_ref().map_or(Ok(()), |v| walk(v, seen))
                }),
                Kind::Seq(seq) => seq.items.iter().try_for_each(|n| walk(n, seen)),
                _ => Ok(()),
            }
        }
        self.contents
            .as_ref()
            .map_or(Ok(()), |c| walk(c, &mut Vec::new()))
    }

    /// `doc.toJS()` as JSON: the document's value, with aliases resolved.
    pub fn to_js(&self) -> Value {
        let mut anchors = Vec::new();
        match &self.contents {
            Some(node) => to_js(node, &mut anchors),
            None => Value::Null,
        }
    }
}

fn to_js(node: &Node, anchors: &mut Vec<(String, Value)>) -> Value {
    let value = match &node.kind {
        Kind::Scalar(s) => match &s.value {
            ScalarValue::Null => Value::Null,
            ScalarValue::Bool(b) => Value::Bool(*b),
            ScalarValue::Number(n) => crate::json::number(*n),
            ScalarValue::String(s) => Value::String(s.clone()),
        },
        Kind::Alias(name) => {
            return anchors
                .iter()
                .rev()
                .find(|(a, _)| a == name)
                .map_or(Value::Null, |(_, v)| v.clone());
        }
        Kind::Seq(seq) => Value::Array(seq.items.iter().map(|n| to_js(n, anchors)).collect()),
        Kind::Map(map) => {
            let mut out = Map::new();
            for pair in &map.items {
                let key = match to_js(&pair.key, anchors) {
                    Value::Null => String::new(),
                    Value::String(s) => s,
                    other => crate::json::to_js_string(&other),
                };
                let value = pair
                    .value
                    .as_ref()
                    .map_or(Value::Null, |v| to_js(v, anchors));
                out.insert(key, value);
            }
            Value::Object(out)
        }
    };
    if !node.anchor.is_empty() {
        anchors.push((node.anchor.clone(), value.clone()));
    }
    value
}
