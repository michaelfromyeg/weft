//! JSON Schemas (draft 2020-12) for the canonical manifests, written exactly as zod 4's
//! `z.toJSONSchema` wrote them, so the published `$schema` targets don't change.

use serde_json::{Map, Value, json};

use super::defs;
use super::zod::{EMAIL_PATTERN, NumCheck, Presence, Schema, StrCheck, Unknown};

/// The manifests with a published schema, by file name, in publishing order.
pub fn all() -> Vec<(&'static str, Value)> {
    [
        ("weft.yaml", &*defs::PLUGIN),
        ("marketplace.yaml", &*defs::MARKETPLACE),
        ("weft.lock", &*defs::LOCKFILE),
        ("cases.yaml", &*defs::EVAL_FILE),
        ("hooks.json", &*defs::HOOKS_FILE),
        ("settings.yaml", &*defs::SETTINGS),
    ]
    .into_iter()
    .map(|(name, schema)| (name, document(schema)))
    .collect()
}

fn document(schema: &Schema) -> Value {
    let mut root = Map::new();
    root.insert(
        "$schema".into(),
        "https://json-schema.org/draft/2020-12/schema".into(),
    );
    if let Value::Object(body) = emit(schema) {
        root.extend(body);
    }
    Value::Object(root)
}

fn emit(schema: &Schema) -> Value {
    match schema {
        Schema::Any => json!({}),
        Schema::Bool => json!({ "type": "boolean" }),
        Schema::Str(checks) => {
            let mut o = Map::new();
            o.insert("type".into(), "string".into());
            for check in checks {
                match check {
                    StrCheck::Regex(_, _, source) => {
                        o.insert("pattern".into(), (*source).into());
                    }
                    StrCheck::MinLen(n) => {
                        o.insert("minLength".into(), json!(n));
                    }
                    StrCheck::Email => {
                        o.insert("format".into(), "email".into());
                        o.insert("pattern".into(), EMAIL_PATTERN.into());
                    }
                }
            }
            Value::Object(o)
        }
        Schema::Num(checks) => {
            let mut o = Map::new();
            o.insert("type".into(), "number".into());
            for check in checks {
                let (k, v) = match check {
                    NumCheck::Min(m) => ("minimum", *m),
                    NumCheck::Max(m) => ("maximum", *m),
                    NumCheck::Positive => ("exclusiveMinimum", 0.0),
                };
                o.insert(k.into(), crate::json::number(v));
            }
            Value::Object(o)
        }
        Schema::Literal(v) => {
            let kind = match v {
                Value::Bool(_) => "boolean",
                Value::Number(_) => "number",
                _ => "string",
            };
            json!({ "type": kind, "const": v })
        }
        Schema::Enum(options) => json!({ "type": "string", "enum": options }),
        Schema::Array(item, min) => {
            let mut o = Map::new();
            if let Some(min) = min {
                o.insert("minItems".into(), json!(min));
            }
            o.insert("type".into(), "array".into());
            o.insert("items".into(), emit(item));
            Value::Object(o)
        }
        Schema::Object(fields, unknown) => {
            let mut properties = Map::new();
            let mut required = Vec::new();
            for f in fields {
                let inner = emit(&f.schema);
                let property = match &f.presence {
                    Presence::Default(d) => {
                        let mut o = Map::new();
                        o.insert("default".into(), d.clone());
                        if let Value::Object(body) = inner {
                            o.extend(body);
                        }
                        Value::Object(o)
                    }
                    _ => inner,
                };
                if !matches!(f.presence, Presence::Optional) {
                    required.push(f.name);
                }
                properties.insert(f.name.into(), property);
            }
            let mut o = Map::new();
            o.insert("type".into(), "object".into());
            o.insert("properties".into(), Value::Object(properties));
            if !required.is_empty() {
                o.insert("required".into(), json!(required));
            }
            let additional = match unknown {
                Unknown::Loose => json!({}),
                Unknown::Strip | Unknown::Strict => json!(false),
            };
            o.insert("additionalProperties".into(), additional);
            Value::Object(o)
        }
        Schema::Record(key, value) => json!({
            "type": "object",
            "propertyNames": emit(key),
            "additionalProperties": emit(value),
        }),
        Schema::Union(options) => json!({ "anyOf": options.iter().map(emit).collect::<Vec<_>>() }),
        Schema::Discriminated(_, options) => {
            json!({ "oneOf": options.iter().map(emit).collect::<Vec<_>>() })
        }
    }
}
