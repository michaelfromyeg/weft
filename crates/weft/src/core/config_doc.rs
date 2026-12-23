//! A config file weft edits in place: one the harness or the user also writes, so weft
//! changes only the keys it owns and keeps everything else (TOML comments and layout
//! outside the tables it touches, YAML comments and styles).

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use crate::core::diagnostics::{Error, Result};
use crate::js::deep_equal;
use crate::kit::config::ConfigFormat;

pub enum ConfigDoc {
    Json(JsonDoc),
    Toml(TomlDoc),
    Yaml(YamlDoc),
    Lines(LinesDoc),
}

impl ConfigDoc {
    pub fn open(format: ConfigFormat, text: Option<&str>, path: &str) -> Result<Self> {
        Ok(match format {
            ConfigFormat::Json => ConfigDoc::Json(JsonDoc::new(text, path)?),
            ConfigFormat::Toml => ConfigDoc::Toml(TomlDoc::new(text.unwrap_or(""), path)?),
            ConfigFormat::Yaml => ConfigDoc::Yaml(YamlDoc::new(text.unwrap_or(""), path)?),
            ConfigFormat::Lines => ConfigDoc::Lines(LinesDoc::new(text.unwrap_or(""))),
        })
    }

    pub fn get(&self, key: &[String]) -> Option<Value> {
        match self {
            ConfigDoc::Json(d) => get_root_or_in(&d.root, key),
            ConfigDoc::Toml(d) => d.get(key),
            ConfigDoc::Yaml(d) => d.get(key),
            ConfigDoc::Lines(d) => d.get(key),
        }
    }

    pub fn set(&mut self, key: &[String], value: Value) -> Result<()> {
        match self {
            ConfigDoc::Json(d) => {
                set_in(&mut d.root, key, value);
                Ok(())
            }
            ConfigDoc::Toml(d) => d.set(key, value),
            ConfigDoc::Yaml(d) => d.set(key, &value),
            ConfigDoc::Lines(d) => d.set(key, &value),
        }
    }

    pub fn unset(&mut self, key: &[String]) -> Result<()> {
        match self {
            ConfigDoc::Json(d) => {
                unset_in(&mut d.root, key);
                Ok(())
            }
            ConfigDoc::Toml(d) => d.unset(key),
            ConfigDoc::Yaml(d) => d.unset(key),
            ConfigDoc::Lines(d) => d.set(key, &Value::Array(Vec::new())),
        }
    }

    pub fn serialize(&self) -> String {
        match self {
            ConfigDoc::Json(d) => crate::json::to_pretty_file(&Value::Object(d.root.clone())),
            ConfigDoc::Toml(d) => d.serialize(),
            ConfigDoc::Yaml(d) => d.serialize(),
            ConfigDoc::Lines(d) => d.serialize(),
        }
    }

    /// Whether the array at `key` holds an element deep-equal to `value`.
    pub fn has_element(&self, key: &[String], value: &Value) -> bool {
        matches!(self.get(key), Some(Value::Array(items)) if items.iter().any(|e| deep_equal(e, value)))
    }

    /// Append `value` to the array at `key`, creating the array if absent.
    pub fn add_element(&mut self, key: &[String], value: Value) -> Result<()> {
        let mut items = match self.get(key) {
            Some(Value::Array(items)) => items,
            _ => Vec::new(),
        };
        items.push(value);
        self.set(key, Value::Array(items))
    }

    /// Remove every element deep-equal to `value`; drop the array when it empties.
    pub fn remove_element(&mut self, key: &[String], value: &Value) -> Result<()> {
        let Some(Value::Array(items)) = self.get(key) else {
            return Ok(());
        };
        let kept: Vec<Value> = items
            .into_iter()
            .filter(|e| !deep_equal(e, value))
            .collect();
        if kept.is_empty() {
            self.unset(key)
        } else {
            self.set(key, Value::Array(kept))
        }
    }
}

fn get_in<'a>(root: &'a Map<String, Value>, key: &[String]) -> Option<&'a Value> {
    let (first, rest) = key.split_first()?;
    let mut node = root.get(first)?;
    for k in rest {
        node = node.as_object()?.get(k)?;
    }
    Some(node)
}

/// The whole document for an empty key, else the value at the key.
pub fn get_root_or_in(root: &Map<String, Value>, key: &[String]) -> Option<Value> {
    if key.is_empty() {
        return Some(Value::Object(root.clone()));
    }
    get_in(root, key).cloned()
}

fn set_in(root: &mut Map<String, Value>, key: &[String], value: Value) {
    let Some((last, parents)) = key.split_last() else {
        return;
    };
    let mut node = root;
    for k in parents {
        if !node.get(k).is_some_and(Value::is_object) {
            node.insert(k.clone(), Value::Object(Map::new()));
        }
        node = node
            .get_mut(k)
            .and_then(Value::as_object_mut)
            .expect("just made an object");
    }
    node.insert(last.clone(), value);
}

fn unset_in(root: &mut Map<String, Value>, key: &[String]) {
    let Some((last, parents)) = key.split_last() else {
        return;
    };
    let mut node = root;
    for k in parents {
        match node.get_mut(k).and_then(Value::as_object_mut) {
            Some(next) => node = next,
            None => return,
        }
    }
    node.shift_remove(last);
}

pub struct JsonDoc {
    root: Map<String, Value>,
}

impl JsonDoc {
    fn new(text: Option<&str>, path: &str) -> Result<Self> {
        let Some(text) = text.filter(|t| !t.trim().is_empty()) else {
            return Ok(JsonDoc { root: Map::new() });
        };
        match crate::json::parse(text) {
            Ok(Value::Object(root)) => Ok(JsonDoc { root }),
            Ok(_) => Err(Error::msg(format!(
                "{path}: expected a JSON object at the top level"
            ))),
            Err(e) => Err(Error::msg(e.to_string())),
        }
    }
}

// --- TOML ---------------------------------------------------------------------------

static HEADER: LazyLock<fancy_regex::Regex> =
    LazyLock::new(|| fancy_regex::Regex::new(r"^\s*\[(?!\[)(.+?)\]\s*(#.*)?$").unwrap());
static BARE_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]+$").unwrap());

fn header_of(line: &str) -> Option<String> {
    HEADER
        .captures(line)
        .ok()
        .flatten()
        .and_then(|c| c.get(1).map(|m| m.as_str().to_string()))
}

/// Split a TOML dotted key (`a."b.c".d`) into its parts.
fn split_dotted_key(text: &str) -> Vec<String> {
    static PART: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^\s*(?:"((?:[^"\\]|\\.)*)"|'([^']*)'|([A-Za-z0-9_-]+))\s*(?:\.|$)"#).unwrap()
    });
    let mut parts = Vec::new();
    let mut pos = 0;
    while let Some(caps) = PART.captures(&text[pos..]) {
        let whole = caps.get(0).unwrap();
        if whole.as_str().is_empty() {
            break;
        }
        let part = if let Some(basic) = caps.get(1) {
            serde_json::from_str::<String>(&format!("\"{}\"", basic.as_str())).unwrap_or_default()
        } else if let Some(literal) = caps.get(2) {
            literal.as_str().to_string()
        } else {
            caps.get(3)
                .map_or(String::new(), |m| m.as_str().to_string())
        };
        parts.push(part);
        pos += whole.end();
    }
    parts
}

fn render_key(key: &[String]) -> String {
    key.iter()
        .map(|k| {
            if BARE_KEY.is_match(k) {
                k.clone()
            } else {
                crate::json::to_js_string(&Value::String(k.clone()))
            }
        })
        .collect::<Vec<_>>()
        .join(".")
}

fn starts_with(key: &[String], prefix: &[String]) -> bool {
    prefix.len() <= key.len() && prefix.iter().zip(key).all(|(a, b)| a == b)
}

/// TOML editing by line. An owned table (Codex's `[mcp_servers.<name>]`) is removed
/// with its sub-tables and appended freshly rendered; an owned scalar or array is one
/// `key = value` line in its table's section, replaced in place or added at the
/// section's end. Everything else stays byte for byte; a value defined another way
/// (inline table, dotted key, multi-line) is refused rather than rewritten.
pub struct TomlDoc {
    lines: Vec<String>,
    path: String,
}

fn toml_to_json(v: toml::Value) -> Value {
    match v {
        toml::Value::String(s) => Value::String(s),
        toml::Value::Integer(i) => Value::Number(i.into()),
        toml::Value::Float(f) => crate::json::number(f),
        toml::Value::Boolean(b) => Value::Bool(b),
        toml::Value::Datetime(d) => Value::String(d.to_string()),
        toml::Value::Array(a) => Value::Array(a.into_iter().map(toml_to_json).collect()),
        toml::Value::Table(t) => {
            Value::Object(t.into_iter().map(|(k, v)| (k, toml_to_json(v))).collect())
        }
    }
}

fn parse_toml(text: &str, path: &str) -> Result<Map<String, Value>> {
    let table: toml::Table = text
        .parse()
        .map_err(|e: toml::de::Error| Error::msg(format!("{path}: {}", e.message())))?;
    Ok(table
        .into_iter()
        .map(|(k, v)| (k, toml_to_json(v)))
        .collect())
}

impl TomlDoc {
    fn new(text: &str, path: &str) -> Result<Self> {
        // Fail early on a file that can't be edited safely.
        parse_toml(text, path)?;
        let lines = if text.is_empty() {
            Vec::new()
        } else {
            text.strip_suffix('\n')
                .unwrap_or(text)
                .split('\n')
                .map(String::from)
                .collect()
        };
        Ok(TomlDoc {
            lines,
            path: path.to_string(),
        })
    }

    fn root(&self) -> Map<String, Value> {
        parse_toml(&self.lines.join("\n"), &self.path).unwrap_or_default()
    }

    fn get(&self, key: &[String]) -> Option<Value> {
        get_root_or_in(&self.root(), key)
    }

    fn set(&mut self, key: &[String], value: Value) -> Result<()> {
        let Value::Object(obj) = &value else {
            return self.set_line(key, value);
        };
        self.unset(key)?;
        let mut nested = Value::Object(obj.clone());
        for k in key.iter().rev() {
            let mut m = Map::new();
            m.insert(k.clone(), nested);
            nested = Value::Object(m);
        }
        let block = stringify_toml(nested.as_object().unwrap());
        let block = block.trim_end_matches('\n');
        self.trim_trailing_blank();
        if !self.lines.is_empty() {
            self.lines.push(String::new());
        }
        self.lines.extend(block.split('\n').map(String::from));
        self.check(key, &value)
    }

    fn unset(&mut self, key: &[String]) -> Result<()> {
        let current = self.get(key);
        if let Some(current) = &current
            && !current.is_object()
        {
            if let Some(at) = self.line_of(key) {
                self.lines.remove(at);
            }
            if self.get(key).is_some() {
                return Err(self.not_a_line(key));
            }
            return Ok(());
        }
        let mut kept = Vec::new();
        let mut dropping = false;
        for line in &self.lines {
            if let Some(header) = header_of(line) {
                dropping = starts_with(&split_dotted_key(&header), key);
            }
            if !dropping {
                kept.push(line.clone());
            }
        }
        self.lines = kept;
        self.trim_trailing_blank();
        if self.get(key).is_some() {
            return Err(Error::msg(format!(
                "{}: {} is defined inline, not as a [table]; move it to its own table so weft can manage it",
                self.path,
                render_key(key)
            )));
        }
        Ok(())
    }

    fn serialize(&self) -> String {
        if self.lines.is_empty() {
            String::new()
        } else {
            format!("{}\n", self.lines.join("\n"))
        }
    }

    fn trim_trailing_blank(&mut self) {
        while self.lines.last().is_some_and(|l| l.trim().is_empty()) {
            self.lines.pop();
        }
    }

    fn set_line(&mut self, key: &[String], value: Value) -> Result<()> {
        let (leaf, table) = key.split_last().expect("a key");
        let mut single = Map::new();
        single.insert(leaf.clone(), value.clone());
        let line = stringify_toml(&single).trim_end_matches('\n').to_string();
        if line.contains('\n') {
            return Err(Error::msg(format!(
                "{}: {} doesn't fit on one line",
                self.path,
                render_key(key)
            )));
        }
        match self.line_of(key) {
            Some(at) => self.lines[at] = line,
            None if self.get(key).is_none() => self.add_line(table, line),
            None => return Err(self.not_a_line(key)),
        }
        self.check(key, &value)
    }

    fn add_line(&mut self, table: &[String], line: String) {
        let (start, end) = self.section(table);
        let Some(start) = start else {
            self.trim_trailing_blank();
            if !self.lines.is_empty() {
                self.lines.push(String::new());
            }
            self.lines.push(format!("[{}]", render_key(table)));
            self.lines.push(line);
            return;
        };
        let mut insert = end;
        while insert > start && self.lines[insert - 1].trim().is_empty() {
            insert -= 1;
        }
        self.lines.insert(insert, line);
        // Keep a blank line between the section and the next table's header.
        if self
            .lines
            .get(insert + 1)
            .is_some_and(|l| header_of(l).is_some())
        {
            self.lines.insert(insert + 1, String::new());
        }
    }

    /// The [start, end) line range of a table's own keys; no start when it has no
    /// header. The root is the lines before the first header.
    fn section(&self, table: &[String]) -> (Option<usize>, usize) {
        let mut start = if table.is_empty() { Some(0) } else { None };
        for (i, line) in self.lines.iter().enumerate() {
            let Some(header) = header_of(line) else {
                continue;
            };
            if start.is_some() {
                return (start, i);
            }
            if split_dotted_key(&header) == table {
                start = Some(i + 1);
            }
        }
        (start, self.lines.len())
    }

    /// The line holding `leaf = value` for `key`.
    fn line_of(&self, key: &[String]) -> Option<usize> {
        static ASSIGN: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"^\s*("(?:[^"\\]|\\.)*"|'[^']*'|[A-Za-z0-9_-]+)\s*="#).unwrap()
        });
        let (leaf, table) = key.split_last()?;
        let (start, end) = self.section(table);
        let start = start?;
        (start..end).find(|&i| {
            ASSIGN
                .captures(&self.lines[i])
                .is_some_and(|c| split_dotted_key(&c[1]) == std::slice::from_ref(leaf))
        })
    }

    fn not_a_line(&self, key: &[String]) -> Error {
        Error::msg(format!(
            "{}: {} isn't a plain `key = value` line in its table; rewrite it as one so weft can manage it",
            self.path,
            render_key(key)
        ))
    }

    fn check(&self, key: &[String], value: &Value) -> Result<()> {
        match self.get(key) {
            Some(v) if deep_equal(&v, value) => Ok(()),
            _ => Err(Error::msg(format!(
                "{}: writing {} did not round-trip",
                self.path,
                render_key(key)
            ))),
        }
    }
}

/// smol-toml's `stringify`: plain keys first as `k = v`, then tables as `[a.b]`.
pub fn stringify_toml(obj: &Map<String, Value>) -> String {
    let s = toml_table("", obj, "");
    if s.ends_with('\n') {
        s
    } else {
        format!("{s}\n")
    }
}

fn toml_key(k: &str) -> String {
    static BARE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[a-z0-9\-_]+$").unwrap());
    if BARE.is_match(k) {
        k.to_string()
    } else {
        toml_string(k)
    }
}

/// A TOML basic string, with quotes, newlines and control characters escaped.
pub(crate) fn toml_string(s: &str) -> String {
    crate::json::to_js_string(&Value::String(s.to_string())).replace('\u{7f}', "\\u007f")
}

fn is_array_of_tables(items: &[Value]) -> bool {
    !items.is_empty() && items.iter().all(Value::is_object)
}

fn toml_value(v: &Value) -> String {
    match v {
        Value::Number(_) => crate::json::to_js_string(v),
        Value::Bool(b) => b.to_string(),
        Value::String(s) => toml_string(s),
        Value::Object(o) => {
            if o.is_empty() {
                return "{}".into();
            }
            let parts: Vec<String> = o
                .iter()
                .map(|(k, v)| format!("{} = {}", toml_key(k), toml_value(v)))
                .collect();
            format!("{{ {} }}", parts.join(", "))
        }
        Value::Array(a) => {
            if a.is_empty() {
                return "[]".into();
            }
            let parts: Vec<String> = a.iter().map(toml_value).collect();
            format!("[ {} ]", parts.join(", "))
        }
        Value::Null => String::new(),
    }
}

fn toml_table(table_key: &str, obj: &Map<String, Value>, prefix: &str) -> String {
    let mut preamble = String::new();
    let mut tables = String::new();
    for (k, v) in obj {
        if v.is_null() {
            continue;
        }
        let key = toml_key(k);
        let full = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match v {
            Value::Array(items) if is_array_of_tables(items) => {
                let mut block = String::new();
                for item in items {
                    if !block.is_empty() {
                        block.push('\n');
                    }
                    block.push_str(&format!("[[{full}]]\n"));
                    block.push_str(&toml_table("", item.as_object().unwrap(), &full));
                }
                if !tables.is_empty() {
                    tables.push('\n');
                }
                tables.push_str(&block);
            }
            Value::Object(o) => {
                if !tables.is_empty() {
                    tables.push('\n');
                }
                tables.push_str(&toml_table(&full, o, &full));
            }
            _ => preamble.push_str(&format!("{key} = {}\n", toml_value(v))),
        }
    }
    if !table_key.is_empty() && (!preamble.is_empty() || tables.is_empty()) {
        preamble = if preamble.is_empty() {
            format!("[{table_key}]")
        } else {
            format!("[{table_key}]\n{preamble}")
        };
    }
    match (preamble.is_empty(), tables.is_empty()) {
        (false, false) => format!("{preamble}\n{tables}"),
        (false, true) => preamble,
        _ => tables,
    }
}

// --- YAML ---------------------------------------------------------------------------

/// YAML edited through a port of the `yaml` package's document model, which keeps
/// comments and the layout of everything weft doesn't touch.
pub struct YamlDoc {
    doc: crate::yaml::Document,
}

impl YamlDoc {
    fn new(text: &str, path: &str) -> Result<Self> {
        let value = crate::yaml::parse(text).map_err(|e| Error::msg(format!("{path}: {}", e.0)))?;
        if !matches!(value, Value::Null | Value::Object(_)) {
            return Err(Error::msg(format!(
                "{path}: expected a mapping at the top level"
            )));
        }
        let doc = crate::yaml::parse_document(text)
            .map_err(|e| Error::msg(format!("{path}: weft can't edit YAML that uses {}", e.0)))?;
        // A last guard against rewriting a file the model read differently.
        if doc.to_js() != value {
            return Err(Error::msg(format!(
                "{path}: weft can't edit this YAML without changing its meaning"
            )));
        }
        Ok(YamlDoc { doc })
    }

    fn get(&self, key: &[String]) -> Option<Value> {
        match self.doc.to_js() {
            Value::Object(root) => get_root_or_in(&root, key),
            _ => get_root_or_in(&Map::new(), key),
        }
    }

    fn set(&mut self, key: &[String], value: &Value) -> Result<()> {
        if key.is_empty() {
            return Ok(());
        }
        self.doc.set_in(key, value).map_err(Error::msg)?;
        self.doc.check_aliases().map_err(Error::msg)
    }

    fn unset(&mut self, key: &[String]) -> Result<()> {
        self.doc.delete_in(key).map_err(Error::msg)?;
        self.doc.check_aliases().map_err(Error::msg)
    }

    fn serialize(&self) -> String {
        match self.doc.to_js() {
            Value::Null => String::new(),
            Value::Object(root) if root.is_empty() => String::new(),
            _ => crate::yaml::stringify_document(&self.doc),
        }
    }
}

/// A plain text file of lines. The whole file is the array at the empty key, so a
/// line is owned, added and removed like an array element; every other line stays as
/// it was.
pub struct LinesDoc {
    lines: Vec<String>,
}

impl LinesDoc {
    fn new(text: &str) -> Self {
        let mut lines: Vec<String> = text.split('\n').map(String::from).collect();
        if lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        LinesDoc { lines }
    }

    fn get(&self, key: &[String]) -> Option<Value> {
        if !key.is_empty() {
            return None;
        }
        Some(Value::Array(
            self.lines.iter().cloned().map(Value::String).collect(),
        ))
    }

    fn set(&mut self, key: &[String], value: &Value) -> Result<()> {
        let (true, Value::Array(items)) = (key.is_empty(), value) else {
            return Err(Error::msg(
                "a lines file is edited only as its list of lines".to_string(),
            ));
        };
        self.lines = items
            .iter()
            .map(|v| {
                v.as_str()
                    .map_or_else(|| crate::js::to_string(v), String::from)
            })
            .collect();
        Ok(())
    }

    fn serialize(&self) -> String {
        self.lines.iter().map(|l| format!("{l}\n")).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn k(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn toml_tables_are_appended_after_the_users_content() {
        let mut doc = ConfigDoc::open(
            ConfigFormat::Toml,
            Some("# mine\nmodel = \"gpt-5\"\n\n[tui]\ntheme = \"dark\"\n"),
            "c.toml",
        )
        .unwrap();
        doc.set(&k(&["mcp_servers", "x"]), json!({ "url": "https://x/mcp" }))
            .unwrap();
        assert_eq!(
            doc.serialize(),
            "# mine\nmodel = \"gpt-5\"\n\n[tui]\ntheme = \"dark\"\n\n[mcp_servers.x]\nurl = \"https://x/mcp\"\n"
        );
    }

    #[test]
    fn a_toml_root_key_goes_at_the_end_of_the_root_section() {
        let mut doc = ConfigDoc::open(
            ConfigFormat::Toml,
            Some("model = \"a\"\n\n[tui]\ntheme = \"dark\"\n"),
            "c.toml",
        )
        .unwrap();
        doc.set(&k(&["approval_policy"]), json!("never")).unwrap();
        assert_eq!(
            doc.serialize(),
            "model = \"a\"\napproval_policy = \"never\"\n\n[tui]\ntheme = \"dark\"\n"
        );
    }

    #[test]
    fn a_toml_line_is_replaced_in_place() {
        let mut doc = ConfigDoc::open(
            ConfigFormat::Toml,
            Some("model = \"a\" # mine\nx = 1\n"),
            "c.toml",
        )
        .unwrap();
        doc.set(&k(&["model"]), json!("b")).unwrap();
        assert_eq!(doc.serialize(), "model = \"b\"\nx = 1\n");
    }

    #[test]
    fn removing_a_toml_table_drops_its_sub_tables() {
        let mut doc = ConfigDoc::open(
            ConfigFormat::Toml,
            Some("[a]\nx = 1\n\n[a.b]\ny = 2\n\n[c]\nz = 3\n"),
            "c.toml",
        )
        .unwrap();
        doc.unset(&k(&["a"])).unwrap();
        assert_eq!(doc.serialize(), "[c]\nz = 3\n");
    }

    #[test]
    fn toml_arrays_use_smol_toml_spacing() {
        assert_eq!(
            stringify_toml(json!({ "args": ["-y", "x"] }).as_object().unwrap()),
            "args = [ \"-y\", \"x\" ]\n"
        );
    }

    #[test]
    fn json_unset_keeps_other_keys() {
        let mut doc = ConfigDoc::open(
            ConfigFormat::Json,
            Some("{\"a\": {\"b\": 1, \"c\": 2}}"),
            "x.json",
        )
        .unwrap();
        doc.unset(&k(&["a", "b"])).unwrap();
        assert_eq!(doc.serialize(), "{\n  \"a\": {\n    \"c\": 2\n  }\n}\n");
    }

    #[test]
    fn a_yaml_comment_directly_before_the_content_stays_attached() {
        let mut doc =
            ConfigDoc::open(ConfigFormat::Yaml, Some("# mine\ntheme: dark\n"), "c.yml").unwrap();
        doc.set(&k(&["tools", "approvalMode"]), json!("write"))
            .unwrap();
        assert_eq!(
            doc.serialize(),
            "# mine\ntheme: dark\ntools:\n  approvalMode: write\n"
        );
    }

    #[test]
    fn a_lines_file_keeps_lines_it_does_not_own() {
        let mut doc = ConfigDoc::open(
            ConfigFormat::Lines,
            Some("# git's comment\n/mine\n"),
            "exclude",
        )
        .unwrap();
        doc.add_element(&[], Value::String("/.agents/skills/review".into()))
            .unwrap();
        assert_eq!(
            doc.serialize(),
            "# git's comment\n/mine\n/.agents/skills/review\n"
        );
    }

    #[test]
    fn a_lines_file_drops_only_the_removed_line() {
        let mut doc = ConfigDoc::open(
            ConfigFormat::Lines,
            Some("# git's comment\n/.agents/skills/review\n/mine\n"),
            "exclude",
        )
        .unwrap();
        doc.remove_element(&[], &Value::String("/.agents/skills/review".into()))
            .unwrap();
        assert_eq!(doc.serialize(), "# git's comment\n/mine\n");
    }

    #[test]
    fn a_lines_file_emptied_by_removal_is_empty() {
        let mut doc = ConfigDoc::open(ConfigFormat::Lines, Some("/only\n"), "exclude").unwrap();
        doc.remove_element(&[], &Value::String("/only".into()))
            .unwrap();
        assert_eq!(doc.serialize(), "");
    }
}
