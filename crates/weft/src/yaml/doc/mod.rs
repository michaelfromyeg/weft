//! A YAML document model that keeps comments, blank lines and scalar styles, as the
//! `yaml` package's `parseDocument()` does (v2.9, `compose/*` and `nodes/*`), so a
//! config file can be edited with `set_in`/`delete_in` and written back with only the
//! edited parts changed. Not supported, and refused when parsing: tags, directives,
//! several documents, and keys that are collections or aliases.

mod compose;
mod edit;
mod scalar;

use serde_json::Value;

pub use compose::parse_document;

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

/// The document can't be edited faithfully (or isn't YAML the package accepts).
#[derive(Debug, Clone, PartialEq)]
pub struct Unsupported(pub String);

type Res<T> = Result<T, Unsupported>;

fn unsupported<T>(what: &str) -> Res<T> {
    Err(Unsupported(what.to_string()))
}
