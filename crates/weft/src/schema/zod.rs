//! A small validator with zod 4's semantics, so manifests are checked, defaulted and
//! reported exactly as weft's TypeScript did: the same issue paths and order, the same
//! union resolution, defaults applied and unknown keys stripped (or rejected) in
//! schema key order. Messages are a schema's own message, else "Invalid input", which
//! is what the shipped (Bun-compiled, locale-free) zod printed.

use regex::Regex;
use serde_json::{Map, Value};

/// One step of an issue's path into the input.
#[derive(Debug, Clone, PartialEq)]
pub enum Seg {
    Key(String),
    Index(usize),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Issue {
    pub path: Vec<Seg>,
    pub message: String,
    /// zod's `continue`: a failed refinement on a value of the right type doesn't stop
    /// later checks, and leaves the value usable by a union.
    pub continues: bool,
}

impl Issue {
    /// The path joined zod-style with dots (`a.0.b`), as `issue.path.join(".")`.
    pub fn dotted_path(&self) -> String {
        self.path
            .iter()
            .map(|s| match s {
                Seg::Key(k) => k.clone(),
                Seg::Index(i) => i.to_string(),
            })
            .collect::<Vec<_>>()
            .join(".")
    }

    /// The path the way weft's parse helpers print it: `a.b[0].c`.
    pub fn bracket_path(&self) -> String {
        let mut out = String::new();
        for seg in &self.path {
            match seg {
                Seg::Index(i) => out.push_str(&format!("[{i}]")),
                Seg::Key(k) => {
                    if !out.is_empty() {
                        out.push('.');
                    }
                    out.push_str(k);
                }
            }
        }
        out
    }
}

pub enum StrCheck {
    /// The compiled pattern, its message, and its JavaScript source (for JSON Schema).
    Regex(Regex, Option<&'static str>, &'static str),
    MinLen(usize),
    Email,
}

pub enum NumCheck {
    Min(f64),
    Max(f64),
    Positive,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Unknown {
    Strip,
    Strict,
    Loose,
}

pub enum Presence {
    Required,
    Optional,
    Default(Value),
}

pub struct Field {
    pub name: &'static str,
    pub schema: Schema,
    pub presence: Presence,
}

pub enum Schema {
    Str(Vec<StrCheck>),
    Num(Vec<NumCheck>),
    Bool,
    Literal(Value),
    Enum(Vec<&'static str>),
    Array(Box<Schema>, Option<usize>),
    Object(Vec<Field>, Unknown),
    /// `z.record(key, value)`; `partial` for `z.partialRecord`.
    Record(Box<Schema>, Box<Schema>),
    Union(Vec<Schema>),
    Discriminated(&'static str, Vec<Schema>),
    Any,
}

type Outcome = (Value, Vec<Issue>);

fn issue(message: Option<&str>, continues: bool) -> Issue {
    Issue {
        path: Vec::new(),
        message: message.unwrap_or("Invalid input").to_string(),
        continues,
    }
}

fn prefixed(mut issues: Vec<Issue>, seg: Seg) -> Vec<Issue> {
    for i in &mut issues {
        i.path.insert(0, seg.clone());
    }
    issues
}

fn aborted(issues: &[Issue]) -> bool {
    issues.iter().any(|i| !i.continues)
}

impl Schema {
    /// Validate `input`, returning the parsed value (defaults applied, unknown keys
    /// handled) or every issue.
    pub fn parse(&self, input: &Value) -> Result<Value, Vec<Issue>> {
        let (value, issues) = self.run(input);
        if issues.is_empty() {
            Ok(value)
        } else {
            Err(issues)
        }
    }

    fn run(&self, input: &Value) -> Outcome {
        match self {
            Schema::Any => (input.clone(), Vec::new()),
            Schema::Str(checks) => {
                let Value::String(s) = input else {
                    return (input.clone(), vec![issue(None, false)]);
                };
                let mut issues = Vec::new();
                for check in checks {
                    let failed = match check {
                        StrCheck::Regex(re, msg, _) => (!re.is_match(s)).then(|| issue(*msg, true)),
                        StrCheck::MinLen(n) => {
                            (s.encode_utf16().count() < *n).then(|| issue(None, true))
                        }
                        StrCheck::Email => (!is_email(s)).then(|| issue(None, true)),
                    };
                    issues.extend(failed);
                }
                (input.clone(), issues)
            }
            Schema::Num(checks) => {
                let Some(n) = input.as_f64().filter(|n| n.is_finite()) else {
                    return (input.clone(), vec![issue(None, false)]);
                };
                let issues = checks
                    .iter()
                    .filter(|c| match c {
                        NumCheck::Min(m) => n < *m,
                        NumCheck::Max(m) => n > *m,
                        NumCheck::Positive => n <= 0.0,
                    })
                    .map(|_| issue(None, true))
                    .collect();
                (input.clone(), issues)
            }
            Schema::Bool => match input {
                Value::Bool(_) => (input.clone(), Vec::new()),
                _ => (input.clone(), vec![issue(None, false)]),
            },
            Schema::Literal(expected) => {
                if input == expected {
                    (input.clone(), Vec::new())
                } else {
                    (input.clone(), vec![issue(None, false)])
                }
            }
            Schema::Enum(options) => match input {
                Value::String(s) if options.contains(&s.as_str()) => (input.clone(), Vec::new()),
                _ => (input.clone(), vec![issue(None, false)]),
            },
            Schema::Array(item, min) => {
                let Value::Array(items) = input else {
                    return (input.clone(), vec![issue(None, false)]);
                };
                let mut out = Vec::with_capacity(items.len());
                let mut issues = Vec::new();
                for (i, v) in items.iter().enumerate() {
                    let (value, item_issues) = item.run(v);
                    out.push(value);
                    issues.extend(prefixed(item_issues, Seg::Index(i)));
                }
                // A length check runs even after an item failed.
                if let Some(min) = min
                    && items.len() < *min
                {
                    issues.push(issue(None, true));
                }
                (Value::Array(out), issues)
            }
            Schema::Object(fields, unknown) => {
                let Value::Object(map) = input else {
                    return (input.clone(), vec![issue(None, false)]);
                };
                let mut out = Map::new();
                let mut issues = Vec::new();
                for field in fields {
                    match (map.get(field.name), &field.presence) {
                        (None, Presence::Optional) => {}
                        (None, Presence::Default(d)) => {
                            out.insert(field.name.to_string(), d.clone());
                        }
                        (None, Presence::Required) => {
                            issues.push(Issue {
                                path: vec![Seg::Key(field.name.to_string())],
                                ..issue(None, false)
                            });
                        }
                        (Some(v), _) => {
                            let (value, field_issues) = field.schema.run(v);
                            out.insert(field.name.to_string(), value);
                            issues.extend(prefixed(field_issues, Seg::Key(field.name.to_string())));
                        }
                    }
                }
                let extra = map
                    .iter()
                    .filter(|(k, _)| !fields.iter().any(|f| f.name == k.as_str()));
                match unknown {
                    Unknown::Strip => {}
                    Unknown::Loose => {
                        for (k, v) in extra {
                            out.insert(k.clone(), v.clone());
                        }
                    }
                    Unknown::Strict => {
                        if extra.count() > 0 {
                            issues.push(issue(None, false));
                        }
                    }
                }
                (Value::Object(out), issues)
            }
            Schema::Record(key, value) => {
                let Value::Object(map) = input else {
                    return (input.clone(), vec![issue(None, false)]);
                };
                let mut out = Map::new();
                let mut issues = Vec::new();
                for (k, v) in map {
                    let (_, key_issues) = key.run(&Value::String(k.clone()));
                    if !key_issues.is_empty() {
                        issues.push(Issue {
                            path: vec![Seg::Key(k.clone())],
                            ..issue(None, false)
                        });
                        continue;
                    }
                    let (parsed, value_issues) = value.run(v);
                    out.insert(k.clone(), parsed);
                    issues.extend(prefixed(value_issues, Seg::Key(k.clone())));
                }
                (Value::Object(out), issues)
            }
            Schema::Union(options) => {
                let results: Vec<Outcome> = options.iter().map(|o| o.run(input)).collect();
                if let Some((value, _)) = results.iter().find(|(_, issues)| issues.is_empty()) {
                    return (value.clone(), Vec::new());
                }
                let mut live = results.into_iter().filter(|(_, issues)| !aborted(issues));
                match (live.next(), live.next()) {
                    (Some(only), None) => only,
                    _ => (input.clone(), vec![issue(None, false)]),
                }
            }
            Schema::Discriminated(key, options) => {
                let Value::Object(map) = input else {
                    return (input.clone(), vec![issue(None, false)]);
                };
                let tag = map.get(*key);
                let option = options.iter().find(|o| match o {
                    Schema::Object(fields, _) => fields.iter().any(|f| {
                        f.name == *key && matches!(&f.schema, Schema::Literal(l) if Some(l) == tag)
                    }),
                    _ => false,
                });
                match option {
                    Some(option) => option.run(input),
                    None => (
                        input.clone(),
                        vec![Issue {
                            path: vec![Seg::Key(key.to_string())],
                            ..issue(None, false)
                        }],
                    ),
                }
            }
        }
    }
}

/// zod 4's default email pattern (as its JSON Schema output shows it).
pub const EMAIL_PATTERN: &str = r"^(?!\.)(?!.*\.\.)([A-Za-z0-9_'+\-\.]*)[A-Za-z0-9_+-]@([A-Za-z0-9][A-Za-z0-9\-]*\.)+[A-Za-z]{2,}$";

fn is_email(s: &str) -> bool {
    static EMAIL: std::sync::LazyLock<fancy_regex::Regex> =
        std::sync::LazyLock::new(|| fancy_regex::Regex::new(EMAIL_PATTERN).unwrap());
    EMAIL.is_match(s).unwrap_or(false)
}

// --- builders ----------------------------------------------------------------------

pub fn string() -> Schema {
    Schema::Str(Vec::new())
}

pub fn string_min(n: usize) -> Schema {
    Schema::Str(vec![StrCheck::MinLen(n)])
}

/// A string matching a pattern, given as its JavaScript source.
pub fn regex(js_source: &'static str, message: Option<&'static str>) -> Schema {
    regex_flags(js_source, "", message)
}

/// A case-insensitive pattern (JavaScript's `/.../i`).
pub fn regex_ci(js_source: &'static str, message: Option<&'static str>) -> Schema {
    regex_flags(js_source, "(?i)", message)
}

fn regex_flags(js_source: &'static str, flags: &str, message: Option<&'static str>) -> Schema {
    let rust = format!("{flags}{}", js_source.replace("\\/", "/"));
    Schema::Str(vec![StrCheck::Regex(
        Regex::new(&rust).unwrap(),
        message,
        js_source,
    )])
}

pub fn email() -> Schema {
    Schema::Str(vec![StrCheck::Email])
}

pub fn number(checks: Vec<NumCheck>) -> Schema {
    Schema::Num(checks)
}

pub fn literal(v: Value) -> Schema {
    Schema::Literal(v)
}

pub fn enumeration(options: &[&'static str]) -> Schema {
    Schema::Enum(options.to_vec())
}

pub fn array(item: Schema) -> Schema {
    Schema::Array(Box::new(item), None)
}

pub fn array_min(item: Schema, min: usize) -> Schema {
    Schema::Array(Box::new(item), Some(min))
}

pub fn record(key: Schema, value: Schema) -> Schema {
    Schema::Record(Box::new(key), Box::new(value))
}

pub fn object(fields: Vec<Field>) -> Schema {
    Schema::Object(fields, Unknown::Strip)
}

pub fn strict(fields: Vec<Field>) -> Schema {
    Schema::Object(fields, Unknown::Strict)
}

pub fn loose(fields: Vec<Field>) -> Schema {
    Schema::Object(fields, Unknown::Loose)
}

pub fn req(name: &'static str, schema: Schema) -> Field {
    Field {
        name,
        schema,
        presence: Presence::Required,
    }
}

pub fn opt(name: &'static str, schema: Schema) -> Field {
    Field {
        name,
        schema,
        presence: Presence::Optional,
    }
}

pub fn default(name: &'static str, schema: Schema, value: Value) -> Field {
    Field {
        name,
        schema,
        presence: Presence::Default(value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn paths_and_messages(schema: &Schema, input: Value) -> Vec<(String, String)> {
        schema
            .parse(&input)
            .unwrap_err()
            .into_iter()
            .map(|i| (i.dotted_path(), i.message))
            .collect()
    }

    #[test]
    fn a_loose_object_keeps_unknown_keys_after_its_own() {
        let schema = loose(vec![
            req("type", literal(json!("command"))),
            req("command", string()),
        ]);
        let parsed = schema
            .parse(&json!({ "extra": 1, "command": "x", "type": "command" }))
            .unwrap();
        assert_eq!(
            serde_json::to_string(&parsed).unwrap(),
            r#"{"type":"command","command":"x","extra":1}"#
        );
    }

    #[test]
    fn a_plain_object_strips_unknown_keys_and_applies_defaults_in_schema_order() {
        let schema = object(vec![
            opt("a", string()),
            default("b", Schema::Bool, json!(false)),
            req("c", string()),
        ]);
        let parsed = schema
            .parse(&json!({ "c": "x", "z": 1, "a": "y" }))
            .unwrap();
        assert_eq!(
            serde_json::to_string(&parsed).unwrap(),
            r#"{"a":"y","b":false,"c":"x"}"#
        );
    }

    #[test]
    fn a_strict_object_reports_its_fields_then_unknown_keys() {
        let schema = strict(vec![req("a", string()), req("n", number(vec![]))]);
        assert_eq!(
            paths_and_messages(&schema, json!({ "b": 1, "n": "x" })),
            [
                ("a".into(), "Invalid input".into()),
                ("n".into(), "Invalid input".into()),
                ("".into(), "Invalid input".into())
            ]
        );
    }

    #[test]
    fn a_union_reports_the_one_option_that_got_past_its_types() {
        let schema = Schema::Union(vec![
            strict(vec![req("shell", regex("^a$", Some("msg-a")))]),
            strict(vec![req("read", string())]),
        ]);
        assert_eq!(
            paths_and_messages(&schema, json!({ "shell": "b" })),
            [("shell".into(), "msg-a".into())]
        );
    }

    #[test]
    fn a_union_with_two_near_misses_is_one_issue() {
        let schema = Schema::Union(vec![
            strict(vec![req("shell", regex("^a$", Some("msg-a")))]),
            strict(vec![req("shell", regex("^b$", Some("msg-b")))]),
        ]);
        assert_eq!(
            paths_and_messages(&schema, json!({ "shell": "c" })),
            [("".into(), "Invalid input".into())]
        );
    }

    #[test]
    fn a_record_rejects_bad_keys_at_the_key() {
        let schema = record(regex("^[A-Z]+$", None), string());
        assert_eq!(
            paths_and_messages(&schema, json!({ "ab": "x", "AB": 1 })),
            [
                ("ab".into(), "Invalid input".into()),
                ("AB".into(), "Invalid input".into())
            ]
        );
    }

    #[test]
    fn a_discriminated_union_without_a_match_points_at_the_discriminator() {
        let schema = Schema::Discriminated(
            "kind",
            vec![
                object(vec![req("kind", literal(json!("a")))]),
                object(vec![req("kind", literal(json!("b")))]),
            ],
        );
        assert_eq!(
            paths_and_messages(&schema, json!({ "kind": "c" })),
            [("kind".into(), "Invalid input".into())]
        );
    }

    #[test]
    fn bracket_paths_index_arrays() {
        let schema = object(vec![req(
            "components",
            array(object(vec![req("skill", string())])),
        )]);
        let issues = schema
            .parse(&json!({ "components": [{ "skill": 1 }] }))
            .unwrap_err();
        assert_eq!(issues[0].bracket_path(), "components[0].skill");
    }

    #[test]
    fn checks_on_one_string_all_run() {
        let schema = Schema::Str(vec![
            StrCheck::MinLen(5),
            StrCheck::Regex(Regex::new("^x").unwrap(), Some("starts with x"), "^x"),
        ]);
        assert_eq!(
            paths_and_messages(&schema, json!("ab")),
            [
                ("".into(), "Invalid input".into()),
                ("".into(), "starts with x".into())
            ]
        );
    }
}
