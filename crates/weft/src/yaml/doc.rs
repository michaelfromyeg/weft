//! A YAML document model that keeps comments, blank lines and scalar styles, as the
//! `yaml` package's `parseDocument()` does (v2.9, `compose/*` and `nodes/*`), so a
//! config file can be edited with `set_in`/`delete_in` and written back with only the
//! edited parts changed. Not supported, and refused when parsing: tags, directives,
//! several documents, and keys that are collections or aliases.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use super::cst::{self, SourceToken, Token, Tt};

/// A YAML document: its contents and the comments around them.
#[derive(Clone, Debug, Default)]
pub struct Document {
    /// The comment before the contents, separated from them by a blank line.
    pub comment_before: String,
    /// The comment after the contents.
    pub comment: String,
    pub contents: Option<Node>,
    /// Whether the document starts with `---`.
    pub doc_start: bool,
    /// Whether the document ends with `...`.
    pub doc_end: bool,
}

/// A value in the document, with the comments and blank line attached to it.
#[derive(Clone, Debug)]
pub struct Node {
    pub kind: Kind,
    pub anchor: String,
    pub comment_before: String,
    /// A comment on the same line, after the node (or after a collection).
    pub comment: String,
    pub space_before: bool,
}

#[derive(Clone, Debug)]
pub enum Kind {
    Scalar(Scalar),
    Map(YamlMap),
    Seq(YamlSeq),
    Alias(String),
}

#[derive(Clone, Debug)]
pub struct Scalar {
    pub value: ScalarValue,
    /// How a string is written; `None` for created nodes, which pick a style.
    pub ty: Option<ScalarType>,
    /// The source text of a parsed scalar, which keeps `True`, `~` and the like.
    pub source: Option<String>,
    pub format: Option<NumberFormat>,
    /// Trailing zeros of a float written as `1.50`.
    pub min_fraction_digits: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ScalarValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScalarType {
    Plain,
    QuoteSingle,
    QuoteDouble,
    BlockLiteral,
    BlockFolded,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NumberFormat {
    Oct,
    Hex,
    Exp,
}

#[derive(Clone, Debug, Default)]
pub struct YamlMap {
    pub items: Vec<Pair>,
    pub flow: bool,
}

#[derive(Clone, Debug, Default)]
pub struct YamlSeq {
    pub items: Vec<Node>,
    pub flow: bool,
}

#[derive(Clone, Debug)]
pub struct Pair {
    pub key: Node,
    pub value: Option<Node>,
    /// The key was set by `set_in` as a plain string rather than a node, which only
    /// changes how an empty key is written.
    pub bare_key: bool,
}

impl Node {
    fn new(kind: Kind) -> Self {
        Node {
            kind,
            anchor: String::new(),
            comment_before: String::new(),
            comment: String::new(),
            space_before: false,
        }
    }

    fn scalar(value: ScalarValue) -> Self {
        Node::new(Kind::Scalar(Scalar {
            value,
            ty: None,
            source: None,
            format: None,
            min_fraction_digits: 0,
        }))
    }

    pub fn is_collection(&self) -> bool {
        matches!(self.kind, Kind::Map(_) | Kind::Seq(_))
    }

    /// A node for a plain value, as `doc.createNode(value)` builds it.
    pub fn from_value(value: &Value) -> Node {
        match value {
            Value::Null => Node::scalar(ScalarValue::Null),
            Value::Bool(b) => Node::scalar(ScalarValue::Bool(*b)),
            Value::Number(n) => Node::scalar(ScalarValue::Number(n.as_f64().unwrap_or(f64::NAN))),
            Value::String(s) => Node::scalar(ScalarValue::String(s.clone())),
            Value::Array(items) => Node::new(Kind::Seq(YamlSeq {
                items: items.iter().map(Node::from_value).collect(),
                flow: false,
            })),
            Value::Object(map) => Node::new(Kind::Map(YamlMap {
                items: map
                    .iter()
                    .map(|(k, v)| Pair {
                        key: Node::scalar(ScalarValue::String(k.clone())),
                        value: Some(Node::from_value(v)),
                        bare_key: false,
                    })
                    .collect(),
                flow: false,
            })),
        }
    }
}

// --- edits -----------------------------------------------------------------------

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

// --- compose ----------------------------------------------------------------------

/// The document can't be edited faithfully (or isn't YAML the package accepts).
#[derive(Debug, Clone, PartialEq)]
pub struct Unsupported(pub String);

type Res<T> = Result<T, Unsupported>;

fn unsupported<T>(what: &str) -> Res<T> {
    Err(Unsupported(what.to_string()))
}

/// `parseDocument(src)`: the document model of one YAML document.
pub fn parse_document(src: &str) -> Res<Document> {
    let tokens = cst::parse(src).map_err(|e| Unsupported(e.0))?;
    let mut prelude: Vec<&str> = Vec::new();
    let mut doc: Option<Document> = None;
    for token in &tokens {
        match token {
            Token::Directive => return unsupported("directives"),
            Token::Document { .. } => {
                if doc.is_some() {
                    return unsupported("several documents");
                }
                let mut d = compose_doc(token)?;
                decorate(&mut d, &prelude, false);
                prelude.clear();
                doc = Some(d);
            }
            Token::Stream(t) => match t.ty {
                Tt::ByteOrderMark | Tt::Space => {}
                Tt::Comment | Tt::Newline => prelude.push(t.source),
                _ => return unsupported("an unexpected token"),
            },
            Token::DocEnd { end } => {
                let Some(d) = doc.as_mut() else {
                    return unsupported("a document end without a document");
                };
                d.doc_end = true;
                let comment = resolve_end(end.as_deref())?;
                decorate(d, &prelude, true);
                prelude.clear();
                if !comment.is_empty() {
                    d.comment = if d.comment.is_empty() {
                        comment
                    } else {
                        format!("{}\n{comment}", d.comment)
                    };
                }
            }
            _ => return unsupported("an unexpected token"),
        }
    }
    Ok(match doc {
        Some(mut d) => {
            decorate(&mut d, &prelude, true);
            d
        }
        None => {
            let mut d = Document::default();
            decorate(&mut d, &prelude, false);
            d
        }
    })
}

/// `parsePrelude`: the comment lines before (or after) a document, and whether a blank
/// line follows them.
fn parse_prelude(prelude: &[&str]) -> (String, bool) {
    let mut comment = String::new();
    let mut at_comment = false;
    let mut after_empty_line = false;
    for source in prelude {
        if let Some(text) = source.strip_prefix('#') {
            if !comment.is_empty() {
                comment.push_str(if after_empty_line { "\n\n" } else { "\n" });
            }
            comment.push_str(if text.is_empty() { " " } else { text });
            at_comment = true;
            after_empty_line = false;
        } else {
            if !at_comment {
                after_empty_line = true;
            }
            at_comment = false;
        }
    }
    (comment, after_empty_line)
}

fn prepend(comment: &str, before: &mut String) {
    *before = if before.is_empty() {
        comment.to_string()
    } else {
        format!("{comment}\n{before}")
    };
}

fn decorate(doc: &mut Document, prelude: &[&str], after_doc: bool) {
    let (comment, after_empty_line) = parse_prelude(prelude);
    if comment.is_empty() {
        return;
    }
    if after_doc {
        doc.comment = if doc.comment.is_empty() {
            comment
        } else {
            format!("{}\n{comment}", doc.comment)
        };
        return;
    }
    let to_document = after_empty_line || doc.doc_start;
    let Some(dc) = doc.contents.as_mut().filter(|_| !to_document) else {
        doc.comment_before = comment;
        return;
    };
    match &mut dc.kind {
        Kind::Map(map) if !map.flow && !map.items.is_empty() => {
            prepend(&comment, &mut map.items[0].key.comment_before)
        }
        Kind::Seq(seq) if !seq.flow && !seq.items.is_empty() => {
            prepend(&comment, &mut seq.items[0].comment_before)
        }
        _ => prepend(&comment, &mut dc.comment_before),
    }
}

fn compose_doc(token: &Token) -> Res<Document> {
    let Token::Document { start, value, end } = token else {
        unreachable!()
    };
    let props = resolve_props(start, Tt::DocStart, true, false)?;
    let mut doc = Document {
        doc_start: props.found,
        ..Default::default()
    };
    doc.contents = Some(match value {
        Some(v) => compose_node(v, &props)?,
        None => compose_empty_node(&props),
    });
    doc.comment = resolve_end(end.as_deref())?;
    Ok(doc)
}

/// What `resolveProps` finds in the tokens before a node.
#[derive(Default)]
struct Props {
    found: bool,
    space_before: bool,
    comment: String,
    anchor: Option<String>,
}

fn resolve_props(
    tokens: &[SourceToken],
    indicator: Tt,
    start_on_newline: bool,
    flow: bool,
) -> Res<Props> {
    let mut props = Props::default();
    let mut at_newline = start_on_newline;
    let mut comment_sep = String::new();
    for token in tokens {
        match token.ty {
            Tt::Space => {}
            Tt::Comment => {
                let cb = match &token.source[1..] {
                    "" => " ",
                    text => text,
                };
                if props.comment.is_empty() {
                    props.comment = cb.to_string();
                } else {
                    props.comment.push_str(&comment_sep);
                    props.comment.push_str(cb);
                }
                comment_sep.clear();
                at_newline = false;
            }
            Tt::Newline => {
                if at_newline {
                    if !props.comment.is_empty() {
                        props.comment.push_str(token.source);
                    } else if !props.found || indicator != Tt::SeqItemInd {
                        props.space_before = true;
                    }
                } else {
                    comment_sep.push_str(token.source);
                }
                at_newline = true;
            }
            Tt::Anchor => {
                props.anchor = Some(token.source[1..].to_string());
                at_newline = false;
            }
            Tt::Tag => return unsupported("tags"),
            ty if ty == indicator => {
                props.found = true;
                at_newline = indicator == Tt::SeqItemInd || indicator == Tt::ExplicitKeyInd;
            }
            Tt::Comma if flow => at_newline = false,
            _ => return unsupported("an unexpected token"),
        }
    }
    Ok(props)
}

/// `resolveEnd`: the comment after a node on its line (and the lines that follow).
fn resolve_end(end: Option<&[SourceToken]>) -> Res<String> {
    let mut comment = String::new();
    let mut sep = String::new();
    for token in end.unwrap_or_default() {
        match token.ty {
            Tt::Space => {}
            Tt::Comment => {
                let cb = match &token.source[1..] {
                    "" => " ",
                    text => text,
                };
                if comment.is_empty() {
                    comment = cb.to_string();
                } else {
                    comment.push_str(&sep);
                    comment.push_str(cb);
                }
                sep.clear();
            }
            Tt::Newline => {
                if !comment.is_empty() {
                    sep.push_str(token.source);
                }
            }
            _ => return unsupported("an unexpected token at a node's end"),
        }
    }
    Ok(comment)
}

fn compose_node(token: &Token, props: &Props) -> Res<Node> {
    let mut node = match token {
        Token::FlowScalar {
            ty: Tt::Alias,
            source,
            end,
            ..
        } => {
            if props.anchor.is_some() {
                return unsupported("an alias with an anchor");
            }
            let mut node = Node::new(Kind::Alias(source[1..].to_string()));
            node.comment = resolve_end(end.as_deref())?;
            node
        }
        Token::FlowScalar { .. } | Token::BlockScalar { .. } => compose_scalar(token)?,
        Token::BlockMap { items, .. } => resolve_block_map(items)?,
        Token::BlockSeq { items, .. } => resolve_block_seq(items)?,
        Token::FlowCollection {
            start, items, end, ..
        } => resolve_flow_collection(start.ty == Tt::FlowMapStart, items, end)?,
        _ => return unsupported("an unexpected token"),
    };
    if let Some(anchor) = &props.anchor {
        node.anchor = anchor.clone();
    }
    if props.space_before {
        node.space_before = true;
    }
    if !props.comment.is_empty() {
        let empty_plain = matches!(
            token,
            Token::FlowScalar {
                ty: Tt::Scalar,
                source: "",
                ..
            }
        );
        if empty_plain {
            node.comment = props.comment.clone();
        } else {
            node.comment_before = props.comment.clone();
        }
    }
    Ok(node)
}

fn compose_empty_node(props: &Props) -> Node {
    let mut node = plain_scalar("");
    if let Some(anchor) = &props.anchor {
        node.anchor = anchor.clone();
    }
    if props.space_before {
        node.space_before = true;
    }
    if !props.comment.is_empty() {
        node.comment = props.comment.clone();
    }
    node
}

fn is_key_token_supported(key: &Token) -> bool {
    matches!(key, Token::FlowScalar { ty, .. } if *ty != Tt::Alias)
        || matches!(key, Token::BlockScalar { .. })
}

fn resolve_block_map(items: &[cst::Item]) -> Res<Node> {
    let mut map = YamlMap::default();
    let mut map_comment = String::new();
    for item in items {
        let key_props = resolve_props(&item.start, Tt::ExplicitKeyInd, true, false)?;
        let implicit_key = !key_props.found;
        if implicit_key && key_props.anchor.is_none() && item.sep.is_none() {
            if !key_props.comment.is_empty() {
                if map_comment.is_empty() {
                    map_comment = key_props.comment;
                } else {
                    map_comment.push('\n');
                    map_comment.push_str(&key_props.comment);
                }
            }
            continue;
        }
        let key_node = match item.key.as_deref() {
            Some(key) if is_key_token_supported(key) => compose_node(key, &key_props)?,
            Some(_) => return unsupported("a key that is a collection or an alias"),
            None => compose_empty_node(&key_props),
        };
        let starts_on_newline =
            matches!(item.key.as_deref(), None | Some(Token::BlockScalar { .. }));
        let sep = item.sep.as_deref().unwrap_or_default();
        let value_props = resolve_props(sep, Tt::MapValueInd, starts_on_newline, false)?;
        let mut key_node = key_node;
        let value = if value_props.found {
            Some(match item.value.as_deref() {
                Some(v) => compose_node(v, &value_props)?,
                None => compose_empty_node(&value_props),
            })
        } else {
            if !value_props.comment.is_empty() {
                append_line(&mut key_node.comment, &value_props.comment);
            }
            None
        };
        map.items.push(Pair {
            key: key_node,
            value,
            bare_key: false,
        });
    }
    let mut node = Node::new(Kind::Map(map));
    node.comment = map_comment;
    Ok(node)
}

fn append_line(target: &mut String, line: &str) {
    if target.is_empty() {
        *target = line.to_string();
    } else {
        target.push('\n');
        target.push_str(line);
    }
}

fn resolve_block_seq(items: &[cst::Item]) -> Res<Node> {
    let mut seq = YamlSeq::default();
    let mut seq_comment = String::new();
    for item in items {
        let props = resolve_props(&item.start, Tt::SeqItemInd, true, false)?;
        if !props.found {
            if props.anchor.is_some() || item.value.is_some() {
                return unsupported("a sequence item without -");
            }
            if !props.comment.is_empty() {
                seq_comment = props.comment;
            }
            continue;
        }
        seq.items.push(match item.value.as_deref() {
            Some(v) => compose_node(v, &props)?,
            None => compose_empty_node(&props),
        });
    }
    let mut node = Node::new(Kind::Seq(seq));
    node.comment = seq_comment;
    Ok(node)
}

fn resolve_flow_collection(is_map: bool, items: &[cst::Item], end: &[SourceToken]) -> Res<Node> {
    let mut map_items: Vec<Pair> = Vec::new();
    let mut seq_items: Vec<Node> = Vec::new();
    let mut coll_comment = String::new();
    for (i, item) in items.iter().enumerate() {
        let mut props = resolve_props(&item.start, Tt::ExplicitKeyInd, false, true)?;
        if !props.found && props.anchor.is_none() && item.sep.is_none() && item.value.is_none() {
            if !props.comment.is_empty() {
                append_line(&mut coll_comment, &props.comment);
            }
            continue;
        }
        if i > 0 && !props.comment.is_empty() {
            // A comment right after the comma belongs to the previous item.
            let mut prev_item_comment = "";
            for st in &item.start {
                match st.ty {
                    Tt::Comma | Tt::Space => {}
                    Tt::Comment => {
                        prev_item_comment = &st.source[1..];
                        break;
                    }
                    _ => break,
                }
            }
            if !prev_item_comment.is_empty() {
                let prev = if is_map {
                    map_items
                        .last_mut()
                        .map(|p| p.value.as_mut().unwrap_or(&mut p.key))
                } else {
                    seq_items.last_mut()
                };
                if let Some(prev) = prev {
                    append_line(&mut prev.comment, prev_item_comment);
                }
                props.comment = props
                    .comment
                    .get(prev_item_comment.len() + 1..)
                    .unwrap_or("")
                    .to_string();
            }
        }
        if !is_map && item.sep.is_none() && !props.found {
            let node = match item.value.as_deref() {
                Some(v) => compose_node(v, &props)?,
                None => compose_empty_node(&props),
            };
            seq_items.push(node);
            continue;
        }
        let mut key_node = match item.key.as_deref() {
            Some(key) if is_key_token_supported(key) => compose_node(key, &props)?,
            Some(_) => return unsupported("a key that is a collection or an alias"),
            None => compose_empty_node(&props),
        };
        let sep = item.sep.as_deref().unwrap_or_default();
        let value_props = resolve_props(sep, Tt::MapValueInd, false, true)?;
        let value = match item.value.as_deref() {
            Some(v) => Some(compose_node(v, &value_props)?),
            None if value_props.found => Some(compose_empty_node(&value_props)),
            None => {
                if !value_props.comment.is_empty() {
                    append_line(&mut key_node.comment, &value_props.comment);
                }
                None
            }
        };
        let pair = Pair {
            key: key_node,
            value,
            bare_key: false,
        };
        if is_map {
            map_items.push(pair);
        } else {
            seq_items.push(Node::new(Kind::Map(YamlMap {
                items: vec![pair],
                flow: true,
            })));
        }
    }
    let close = if is_map { "}" } else { "]" };
    let (ce, ee) = match end.split_first() {
        Some((ce, ee)) if ce.source == close => (Some(ce), ee),
        _ => return unsupported("an unterminated flow collection"),
    };
    debug_assert!(ce.is_some());
    if !ee.is_empty() {
        let comment = resolve_end(Some(ee))?;
        if !comment.is_empty() {
            append_line(&mut coll_comment, &comment);
        }
    }
    let kind = if is_map {
        Kind::Map(YamlMap {
            items: map_items,
            flow: true,
        })
    } else {
        Kind::Seq(YamlSeq {
            items: seq_items,
            flow: true,
        })
    };
    let mut node = Node::new(kind);
    node.comment = coll_comment;
    Ok(node)
}

// --- scalars ---------------------------------------------------------------------

fn compose_scalar(token: &Token) -> Res<Node> {
    let (value, ty, comment) = match token {
        Token::BlockScalar {
            indent,
            props,
            source,
        } => resolve_block_scalar(*indent, props, source)?,
        Token::FlowScalar {
            ty, source, end, ..
        } => {
            let (value, ty) = match ty {
                Tt::Scalar => (fold_lines(source), ScalarType::Plain),
                Tt::SingleQuotedScalar => (
                    fold_lines(source.get(1..source.len() - 1).unwrap_or("")).replace("''", "'"),
                    ScalarType::QuoteSingle,
                ),
                _ => (double_quoted_value(source)?, ScalarType::QuoteDouble),
            };
            (value, ty, resolve_end(end.as_deref())?)
        }
        _ => unreachable!(),
    };
    let mut node = if ty == ScalarType::Plain {
        plain_scalar(&value)
    } else {
        Node::new(Kind::Scalar(Scalar {
            value: ScalarValue::String(value.clone()),
            ty: Some(ty),
            source: Some(value),
            format: None,
            min_fraction_digits: 0,
        }))
    };
    node.comment = comment;
    Ok(node)
}

/// A plain scalar resolved with the core schema's tags, in the schema's order.
fn plain_scalar(text: &str) -> Node {
    static TESTS: LazyLock<[Regex; 8]> = LazyLock::new(|| {
        [
            r"^(?:~|[Nn]ull|NULL)?$",
            r"^(?:[Tt]rue|TRUE|[Ff]alse|FALSE)$",
            r"^0o[0-7]+$",
            r"^[-+]?[0-9]+$",
            r"^0x[0-9a-fA-F]+$",
            r"^(?:[-+]?\.(?:inf|Inf|INF)|\.nan|\.NaN|\.NAN)$",
            r"^[-+]?(?:\.[0-9]+|[0-9]+(?:\.[0-9]*)?)[eE][-+]?[0-9]+$",
            r"^[-+]?(?:\.[0-9]+|[0-9]+\.[0-9]*)$",
        ]
        .map(|r| Regex::new(r).unwrap())
    });
    let tag = TESTS.iter().position(|re| re.is_match(text));
    let radix = |digits: &str, radix: u32| {
        u128::from_str_radix(digits, radix).map_or(f64::INFINITY, |n| n as f64)
    };
    let parse_float = |s: &str| s.parse::<f64>().unwrap_or(f64::NAN);
    let mut format = None;
    let mut min_fraction_digits = 0;
    let value = match tag {
        Some(0) => ScalarValue::Null,
        Some(1) => ScalarValue::Bool(text.starts_with(['t', 'T'])),
        Some(2) => {
            format = Some(NumberFormat::Oct);
            ScalarValue::Number(radix(&text[2..], 8))
        }
        Some(3) => ScalarValue::Number(parse_float(text)),
        Some(4) => {
            format = Some(NumberFormat::Hex);
            ScalarValue::Number(radix(&text[2..], 16))
        }
        Some(5) => ScalarValue::Number(if text.to_lowercase().ends_with("nan") {
            f64::NAN
        } else if text.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        }),
        Some(6) => {
            format = Some(NumberFormat::Exp);
            ScalarValue::Number(parse_float(text))
        }
        Some(7) => {
            if let Some(dot) = text.find('.')
                && text.ends_with('0')
            {
                min_fraction_digits = text.len() - dot - 1;
            }
            ScalarValue::Number(parse_float(text))
        }
        _ => ScalarValue::String(text.to_string()),
    };
    Node::new(Kind::Scalar(Scalar {
        value,
        ty: Some(ScalarType::Plain),
        source: Some(text.to_string()),
        format,
        min_fraction_digits,
    }))
}

/// `foldLines`: a plain or single-quoted scalar's lines, folded to one value.
fn fold_lines(source: &str) -> String {
    let ws = [' ', '\t'];
    let mut lines = source.split('\n');
    let first = lines.next().unwrap_or_default();
    let Some(mut line) = lines.next() else {
        return source.to_string();
    };
    let trim_end = |l: &str| -> String {
        let l = l.strip_suffix('\r').unwrap_or(l);
        l.trim_end_matches(ws).to_string()
    };
    let mut res = trim_end(first);
    let mut sep = " ";
    loop {
        match lines.next() {
            Some(next) => {
                let content = trim_end(line.trim_start_matches(ws));
                if content.is_empty() {
                    if sep == "\n" {
                        res.push_str(sep);
                    } else {
                        sep = "\n";
                    }
                } else {
                    res.push_str(sep);
                    res.push_str(&content);
                    sep = " ";
                }
                line = next;
            }
            None => {
                res.push_str(sep);
                res.push_str(line.trim_start_matches(ws));
                return res;
            }
        }
    }
}

fn double_quoted_value(source: &str) -> Res<String> {
    let s: Vec<char> = source.chars().collect();
    let mut res = String::new();
    let mut i = 1;
    while i + 1 < s.len() {
        let ch = s[i];
        if ch == '\r' && s.get(i + 1) == Some(&'\n') {
            i += 1;
            continue;
        }
        if ch == '\n' {
            // Fold a single newline into a space, several into one fewer newlines.
            let mut fold = String::new();
            while let Some(&next) = s.get(i + 1) {
                if !matches!(next, ' ' | '\t' | '\n' | '\r') {
                    break;
                }
                if next == '\r' && s.get(i + 2) != Some(&'\n') {
                    break;
                }
                if next == '\n' {
                    fold.push('\n');
                }
                i += 1;
            }
            res.push_str(if fold.is_empty() { " " } else { &fold });
        } else if ch == '\\' {
            i += 1;
            let next = s.get(i).copied().unwrap_or('\0');
            let escaped = match next {
                '0' => Some('\0'),
                'a' => Some('\x07'),
                'b' => Some('\x08'),
                'e' => Some('\x1b'),
                'f' => Some('\x0c'),
                'n' => Some('\n'),
                'r' => Some('\r'),
                't' | '\t' => Some('\t'),
                'v' => Some('\x0b'),
                'N' => Some('\u{85}'),
                '_' => Some('\u{a0}'),
                'L' => Some('\u{2028}'),
                'P' => Some('\u{2029}'),
                ' ' | '"' | '/' | '\\' => Some(next),
                _ => None,
            };
            if let Some(c) = escaped {
                res.push(c);
            } else if next == '\n' || (next == '\r' && s.get(i + 1) == Some(&'\n')) {
                // Skip escaped newlines, but still trim the following line.
                if next == '\r' {
                    i += 1;
                }
                while matches!(s.get(i + 1), Some(' ' | '\t')) {
                    i += 1;
                }
            } else if matches!(next, 'x' | 'u' | 'U') {
                let len = match next {
                    'x' => 2,
                    'u' => 4,
                    _ => 8,
                };
                let code: String = s[i + 1..(i + 1 + len).min(s.len())].iter().collect();
                let c = (code.len() == len)
                    .then(|| u32::from_str_radix(&code, 16).ok())
                    .flatten()
                    .and_then(char::from_u32);
                match c {
                    Some(c) => res.push(c),
                    None => return unsupported("an escape that isn't a Unicode scalar"),
                }
                i += len;
            } else {
                return unsupported("an invalid escape");
            }
        } else if ch == ' ' || ch == '\t' {
            // Trim trailing white space before a newline.
            let ws_start = i;
            while matches!(s.get(i + 1), Some(' ' | '\t')) {
                i += 1;
            }
            let next = s.get(i + 1).copied();
            if next != Some('\n') && !(next == Some('\r') && s.get(i + 2) == Some(&'\n')) {
                res.extend(&s[ws_start..=i]);
            }
        } else {
            res.push(ch);
        }
        i += 1;
    }
    Ok(res)
}

/// `resolveBlockScalar`: a literal or folded block scalar's value, style and header
/// comment.
fn resolve_block_scalar(
    scalar_indent: i64,
    props: &[SourceToken],
    source: &str,
) -> Res<(String, ScalarType, String)> {
    let header = props
        .first()
        .filter(|t| t.ty == Tt::BlockScalarHeader)
        .map(|t| t.source)
        .ok_or_else(|| Unsupported("a block scalar without a header".into()))?;
    let ty = if header.starts_with('>') {
        ScalarType::BlockFolded
    } else {
        ScalarType::BlockLiteral
    };
    let mut indent_ind: usize = 0;
    let mut chomp = ' ';
    for ch in header[1..].chars() {
        if chomp == ' ' && (ch == '-' || ch == '+') {
            chomp = ch;
        } else {
            match ch.to_digit(10) {
                Some(n) if indent_ind == 0 && n != 0 => indent_ind = n as usize,
                _ => return unsupported("a block scalar header with extra characters"),
            }
        }
    }
    let mut comment = String::new();
    for token in &props[1..] {
        match token.ty {
            Tt::Space | Tt::Newline => {}
            Tt::Comment => comment = token.source[1..].to_string(),
            _ => return unsupported("an unexpected token in a block scalar header"),
        }
    }
    let lines = if source.is_empty() {
        Vec::new()
    } else {
        split_lines(source)
    };
    // The end of the content and the start of chomping.
    let mut chomp_start = lines.len();
    for i in (0..lines.len()).rev() {
        let content = lines[i].1;
        if content.is_empty() || content == "\r" {
            chomp_start = i;
        } else {
            break;
        }
    }
    if chomp_start == 0 {
        let value = if chomp == '+' && !lines.is_empty() {
            "\n".repeat(1.max(lines.len() - 1))
        } else {
            String::new()
        };
        return Ok((value, ty, comment));
    }
    let mut trim_indent = (scalar_indent.max(0) as usize) + indent_ind;
    let mut content_start = 0;
    for (i, (indent, content)) in lines.iter().enumerate().take(chomp_start) {
        if content.is_empty() || *content == "\r" {
            if indent_ind == 0 && indent.len() > trim_indent {
                trim_indent = indent.len();
            }
        } else {
            if indent_ind == 0 {
                trim_indent = indent.len();
            }
            content_start = i;
            break;
        }
    }
    // Include trailing more-indented empty lines in the content.
    for i in (chomp_start..lines.len()).rev() {
        if lines[i].0.len() > trim_indent {
            chomp_start = i + 1;
        }
    }
    let slice = |s: &str| s.get(trim_indent..).unwrap_or("").to_string();
    let mut value = String::new();
    let mut sep = "";
    let mut prev_more_indented = false;
    // Leading white space is kept intact.
    for (indent, _) in &lines[..content_start] {
        value.push_str(&slice(indent));
        value.push('\n');
    }
    for (indent, content) in &lines[content_start..chomp_start] {
        let content = content.strip_suffix('\r').unwrap_or(content);
        let indent = if !content.is_empty() && indent.len() < trim_indent {
            return unsupported("a block scalar line that is less indented");
        } else {
            *indent
        };
        if ty == ScalarType::BlockLiteral {
            value.push_str(sep);
            value.push_str(&slice(indent));
            value.push_str(content);
            sep = "\n";
        } else if indent.len() > trim_indent || content.starts_with('\t') {
            // More-indented content within a folded block.
            if sep == " " {
                sep = "\n";
            } else if !prev_more_indented && sep == "\n" {
                sep = "\n\n";
            }
            value.push_str(sep);
            value.push_str(&slice(indent));
            value.push_str(content);
            sep = "\n";
            prev_more_indented = true;
        } else if content.is_empty() {
            if sep == "\n" {
                value.push('\n');
            } else {
                sep = "\n";
            }
        } else {
            value.push_str(sep);
            value.push_str(content);
            sep = " ";
            prev_more_indented = false;
        }
    }
    match chomp {
        '-' => {}
        '+' => {
            for (indent, _) in &lines[chomp_start..] {
                value.push('\n');
                value.push_str(&slice(indent));
            }
            if !value.ends_with('\n') {
                value.push('\n');
            }
        }
        _ => value.push('\n'),
    }
    Ok((value, ty, comment))
}

/// `splitLines`: `[indent, content]` for each line.
fn split_lines(source: &str) -> Vec<(&str, &str)> {
    source
        .split('\n')
        .map(|line| {
            let content = line.trim_start_matches(' ');
            (&line[..line.len() - content.len()], content)
        })
        .collect()
}
