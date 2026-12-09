//! The `yaml` package's lexer and concrete syntax tree parser (v2.9, `parse/lexer.js`
//! and `parse/parser.js`), ported line by line: comments and blank lines end up in the
//! same places as in the package, which is what decides where the document model
//! attaches them. Input is complete (never streamed), and positions are byte offsets.

mod lexer;
mod parser;

pub use parser::parse;

/// A document starts with the next token.
const DOCUMENT: &str = "\x02";
/// Unexpected end of a flow collection.
const FLOW_END: &str = "\x18";
/// The next token is a scalar value.
const SCALAR: &str = "\x1f";
const BOM: &str = "\u{feff}";

/// The kind of a lexical token, from `tokenType()`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tt {
    ByteOrderMark,
    DocMode,
    FlowErrorEnd,
    Scalar,
    DocStart,
    DocEnd,
    Newline,
    SeqItemInd,
    ExplicitKeyInd,
    MapValueInd,
    FlowMapStart,
    FlowMapEnd,
    FlowSeqStart,
    FlowSeqEnd,
    Comma,
    Space,
    Comment,
    DirectiveLine,
    Alias,
    Anchor,
    Tag,
    SingleQuotedScalar,
    DoubleQuotedScalar,
    BlockScalarHeader,
}

fn token_type(source: &str) -> Option<Tt> {
    Some(match source {
        BOM => Tt::ByteOrderMark,
        DOCUMENT => Tt::DocMode,
        FLOW_END => Tt::FlowErrorEnd,
        SCALAR => Tt::Scalar,
        "---" => Tt::DocStart,
        "..." => Tt::DocEnd,
        "" | "\n" | "\r\n" => Tt::Newline,
        "-" => Tt::SeqItemInd,
        "?" => Tt::ExplicitKeyInd,
        ":" => Tt::MapValueInd,
        "{" => Tt::FlowMapStart,
        "}" => Tt::FlowMapEnd,
        "[" => Tt::FlowSeqStart,
        "]" => Tt::FlowSeqEnd,
        "," => Tt::Comma,
        _ => match source.as_bytes()[0] {
            b' ' | b'\t' => Tt::Space,
            b'#' => Tt::Comment,
            b'%' => Tt::DirectiveLine,
            b'*' => Tt::Alias,
            b'&' => Tt::Anchor,
            b'!' => Tt::Tag,
            b'\'' => Tt::SingleQuotedScalar,
            b'"' => Tt::DoubleQuotedScalar,
            b'|' | b'>' => Tt::BlockScalarHeader,
            _ => return None,
        },
    })
}

/// A single lexical token with its position.
#[derive(Clone, Debug)]
pub struct SourceToken<'a> {
    pub ty: Tt,
    pub indent: i64,
    pub source: &'a str,
}

/// An item of a collection: properties and comments before it, then a key and a
/// separator (maps), then a value.
#[derive(Debug, Default)]
pub struct Item<'a> {
    pub start: Vec<SourceToken<'a>>,
    pub key: Option<Box<Token<'a>>>,
    pub sep: Option<Vec<SourceToken<'a>>>,
    pub value: Option<Box<Token<'a>>>,
    pub explicit_key: bool,
}

impl<'a> Item<'a> {
    fn start(start: Vec<SourceToken<'a>>) -> Self {
        Item {
            start,
            ..Default::default()
        }
    }

    fn key(start: Vec<SourceToken<'a>>, key: Option<Token<'a>>, sep: Vec<SourceToken<'a>>) -> Self {
        Item {
            start,
            key: key.map(Box::new),
            sep: Some(sep),
            ..Default::default()
        }
    }
}

/// A node of the concrete syntax tree.
#[derive(Debug)]
pub enum Token<'a> {
    /// Space, comments and newlines outside documents.
    Stream(SourceToken<'a>),
    Directive,
    Document {
        start: Vec<SourceToken<'a>>,
        value: Option<Box<Token<'a>>>,
        end: Option<Vec<SourceToken<'a>>>,
    },
    DocEnd {
        end: Option<Vec<SourceToken<'a>>>,
    },
    /// An alias, plain or quoted scalar.
    FlowScalar {
        ty: Tt,
        indent: i64,
        source: &'a str,
        end: Option<Vec<SourceToken<'a>>>,
    },
    BlockScalar {
        indent: i64,
        props: Vec<SourceToken<'a>>,
        source: &'a str,
    },
    BlockMap {
        indent: i64,
        items: Vec<Item<'a>>,
    },
    BlockSeq {
        indent: i64,
        items: Vec<Item<'a>>,
    },
    FlowCollection {
        indent: i64,
        start: SourceToken<'a>,
        items: Vec<Item<'a>>,
        end: Vec<SourceToken<'a>>,
    },
}

impl<'a> Token<'a> {
    fn is_flow_token(&self) -> bool {
        matches!(
            self,
            Token::FlowScalar { .. } | Token::FlowCollection { .. }
        )
    }

    fn is_block_collection(&self) -> bool {
        matches!(self, Token::BlockMap { .. } | Token::BlockSeq { .. })
    }

    fn items_mut(&mut self) -> Option<&mut Vec<Item<'a>>> {
        match self {
            Token::BlockMap { items, .. }
            | Token::BlockSeq { items, .. }
            | Token::FlowCollection { items, .. } => Some(items),
            _ => None,
        }
    }

    fn indent(&self) -> Option<i64> {
        match self {
            Token::FlowScalar { indent, .. }
            | Token::BlockScalar { indent, .. }
            | Token::BlockMap { indent, .. }
            | Token::BlockSeq { indent, .. }
            | Token::FlowCollection { indent, .. } => Some(*indent),
            _ => None,
        }
    }

    fn set_indent(&mut self, value: i64) {
        if let Token::FlowScalar { indent, .. }
        | Token::BlockScalar { indent, .. }
        | Token::BlockMap { indent, .. }
        | Token::BlockSeq { indent, .. }
        | Token::FlowCollection { indent, .. } = self
        {
            *indent = value;
        }
    }

    /// The `end` array, for a token that has one (`Array.isArray(token.end)`).
    fn end_array(&mut self) -> Option<&mut Vec<SourceToken<'a>>> {
        match self {
            Token::FlowScalar { end, .. } => end.as_mut(),
            Token::FlowCollection { end, .. } => Some(end),
            _ => None,
        }
    }
}

/// A CST parse failed; the input is valid YAML only in ways weft doesn't edit.
#[derive(Debug)]
pub struct CstError(pub String);
