//! YAML text from the document model, byte for byte what the `yaml` package writes
//! (v2.9, `stringify/*`, default options): `doc.toString()` for an edited document and
//! `YAML.stringify(value, { version: "1.2" })` for plain values. Weft re-emits
//! frontmatter, writes imported manifests and edits config files this way, and those
//! bytes are hashed, so this is a line-by-line port: string lengths and fold positions
//! are in UTF-16 code units, as in JavaScript.

mod collections;
mod fold;
mod strings;
#[cfg(test)]
mod tests;

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::doc::{Document, Kind, Node, NumberFormat, Scalar, ScalarValue};
use collections::{Item, collection};
use strings::stringify_string;

const LINE_WIDTH: usize = 80;
const MIN_CONTENT_WIDTH: usize = 20;
const DOUBLE_QUOTED_MIN_MULTI_LINE_LENGTH: usize = 40;
const INDENT_STEP: &str = "  ";

/// `YAML.stringify(value, { version: "1.2" })`: the document, ending in a newline.
pub fn stringify(value: &Value) -> String {
    let doc = Document {
        contents: Some(Node::from_value(value)),
        ..Default::default()
    };
    stringify_document(&doc)
}

/// The stringify context; cloned where the package copies it with `Object.assign`.
#[derive(Clone, Default)]
struct Ctx {
    indent: String,
    indent_at_start: Option<usize>,
    implicit_key: bool,
    /// `null` outside flow collections (`ctx.inFlow ?? collection.flow`).
    in_flow: Option<bool>,
    force_block_indent: bool,
    all_null_values: bool,
}

impl Ctx {
    fn in_flow(&self) -> bool {
        self.in_flow == Some(true)
    }
}

/// What the `onComment` and `onChompKeep` callbacks report: the node wrote its own
/// comment, or ends in a kept (`|+`) block scalar.
#[derive(Default)]
struct Flags {
    comment: bool,
    chomp_keep: bool,
}

// --- comments ---------------------------------------------------------------------

fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// Apply `f` to every line, as a JavaScript `/^.../gm` replacement would see them.
fn map_lines(s: &str, mut f: impl FnMut(&str, &mut String)) -> String {
    let mut out = String::new();
    let mut line_start = 0;
    for (i, c) in s.char_indices() {
        if is_line_terminator(c) {
            f(&s[line_start..i], &mut out);
            out.push(c);
            line_start = i + c.len_utf8();
        }
    }
    f(&s[line_start..], &mut out);
    out
}

/// `stringifyComment`: `#` before each line; empty lines stay empty and a line of a
/// single space becomes `#`.
fn comment_string(s: &str) -> String {
    map_lines(s, |line, out| match line {
        "" => {}
        " " => out.push('#'),
        _ => {
            out.push('#');
            out.push_str(line);
        }
    })
}

fn indent_comment(comment: &str, indent: &str) -> String {
    if !comment.is_empty() && comment.chars().all(|c| c == '\n') {
        return comment[1..].to_string();
    }
    if indent.is_empty() {
        return comment.to_string();
    }
    map_lines(comment, |line, out| {
        if !line.chars().all(|c| c == ' ') {
            out.push_str(indent);
        }
        out.push_str(line);
    })
}

fn line_comment(s: &str, indent: &str, comment: &str) -> String {
    if s.ends_with('\n') {
        indent_comment(comment, indent)
    } else if comment.contains('\n') {
        format!("\n{}", indent_comment(comment, indent))
    } else {
        format!("{}{comment}", if s.ends_with(' ') { "" } else { " " })
    }
}

fn strip_leading_newlines(s: &str) -> &str {
    s.trim_start_matches('\n')
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

// --- documents and nodes ----------------------------------------------------------

/// `doc.toString()`.
pub fn stringify_document(doc: &Document) -> String {
    let mut lines: Vec<String> = Vec::new();
    if doc.doc_start {
        lines.push("---".into());
    }
    let mut ctx = Ctx::default();
    if !doc.comment_before.is_empty() {
        if lines.len() != 1 {
            lines.insert(0, String::new());
        }
        lines.insert(0, indent_comment(&comment_string(&doc.comment_before), ""));
    }
    let mut chomp_keep = false;
    let mut content_comment = String::new();
    match &doc.contents {
        Some(contents) => {
            if contents.space_before && doc.doc_start {
                lines.push(String::new());
            }
            if !contents.comment_before.is_empty() {
                lines.push(indent_comment(
                    &comment_string(&contents.comment_before),
                    "",
                ));
            }
            // Top-level block scalars need to be indented if followed by a comment.
            ctx.force_block_indent = !doc.comment.is_empty();
            content_comment = contents.comment.clone();
            let mut flags = Flags::default();
            let mut body = stringify_node(contents, &mut ctx, &mut flags);
            if flags.comment {
                content_comment.clear();
            }
            if contents.comment.is_empty() && flags.chomp_keep {
                chomp_keep = true;
            }
            if !content_comment.is_empty() {
                body.push_str(&line_comment(&body, "", &comment_string(&content_comment)));
            }
            if (body.starts_with('|') || body.starts_with('>'))
                && lines.last().is_some_and(|l| l == "---")
            {
                // A top-level block scalar after `---` starts on its line.
                let last = lines.len() - 1;
                lines[last] = format!("--- {body}");
            } else {
                lines.push(body);
            }
        }
        None => lines.push("null".into()),
    }
    if doc.doc_end {
        if doc.comment.is_empty() {
            lines.push("...".into());
        } else {
            let cs = comment_string(&doc.comment);
            if cs.contains('\n') {
                lines.push("...".into());
                lines.push(indent_comment(&cs, ""));
            } else {
                lines.push(format!("... {cs}"));
            }
        }
    } else {
        let dc = if chomp_keep {
            strip_leading_newlines(&doc.comment)
        } else {
            &doc.comment
        };
        if !dc.is_empty() {
            if (!chomp_keep || !content_comment.is_empty())
                && lines.last().is_some_and(|l| !l.is_empty())
            {
                lines.push(String::new());
            }
            lines.push(indent_comment(&comment_string(dc), ""));
        }
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// `stringify(node, ctx)`: a node with its anchor.
fn stringify_node(node: &Node, ctx: &mut Ctx, flags: &mut Flags) -> String {
    if let Kind::Alias(source) = &node.kind {
        return if ctx.implicit_key {
            format!("*{source} ")
        } else {
            format!("*{source}")
        };
    }
    let props = if node.anchor.is_empty() {
        String::new()
    } else {
        format!("&{}", node.anchor)
    };
    if !props.is_empty() {
        ctx.indent_at_start = Some(ctx.indent_at_start.unwrap_or(0) + utf16_len(&props) + 1);
    }
    let s = match &node.kind {
        Kind::Scalar(scalar) => stringify_scalar(scalar, &node.comment, ctx, flags),
        Kind::Map(map) => {
            let mut map_ctx = ctx.clone();
            let all_null = map.items.iter().all(|p| p.value.is_none());
            if !ctx.all_null_values && all_null {
                map_ctx.all_null_values = true;
            }
            let items: Vec<Item> = map.items.iter().map(Item::Pair).collect();
            let item_indent = ctx.indent.clone();
            collection(
                &items,
                &node.comment,
                map.flow,
                &map_ctx,
                ("{", "}"),
                "",
                item_indent,
                flags,
            )
        }
        Kind::Seq(seq) => {
            let items: Vec<Item> = seq.items.iter().map(Item::Node).collect();
            let item_indent = format!("{}  ", ctx.indent);
            collection(
                &items,
                &node.comment,
                seq.flow,
                ctx,
                ("[", "]"),
                "- ",
                item_indent,
                flags,
            )
        }
        Kind::Alias(_) => unreachable!(),
    };
    if props.is_empty() {
        s
    } else if matches!(node.kind, Kind::Scalar(_)) || s.starts_with('{') || s.starts_with('[') {
        format!("{props} {s}")
    } else {
        format!("{props}\n{}{s}", ctx.indent)
    }
}

fn stringify_scalar(scalar: &Scalar, comment: &str, ctx: &Ctx, flags: &mut Flags) -> String {
    static NULL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:~|[Nn]ull|NULL)?$").unwrap());
    static BOOL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:[Tt]rue|TRUE|[Ff]alse|FALSE)$").unwrap());
    let source = scalar.source.as_deref();
    match &scalar.value {
        ScalarValue::Null => match source {
            Some(s) if NULL.is_match(s) => s.to_string(),
            _ => "null".into(),
        },
        ScalarValue::Bool(b) => match source {
            Some(s) if BOOL.is_match(s) && s.starts_with(['t', 'T']) == *b => s.to_string(),
            _ => b.to_string(),
        },
        ScalarValue::Number(n) => {
            stringify_number_with_format(*n, scalar.format, scalar.min_fraction_digits)
        }
        ScalarValue::String(s) => {
            let mut ctx = ctx.clone();
            stringify_string(s, scalar.ty, comment, &mut ctx, flags)
        }
    }
}

fn stringify_number_with_format(
    n: f64,
    format: Option<NumberFormat>,
    min_fraction_digits: usize,
) -> String {
    let is_int = n.is_finite() && n.fract() == 0.0;
    match format {
        Some(NumberFormat::Oct) if is_int && n >= 0.0 => format!("0o{}", to_radix(n, 8)),
        Some(NumberFormat::Hex) if is_int && n >= 0.0 => format!("0x{}", to_radix(n, 16)),
        Some(NumberFormat::Exp) if n.is_finite() => to_exponential(n),
        Some(_) => stringify_number(n, 0),
        None => stringify_number(n, min_fraction_digits),
    }
}

/// `Number.prototype.toString(radix)` for a non-negative integer.
fn to_radix(n: f64, radix: u32) -> String {
    let mut v = n as u128;
    if v == 0 {
        return "0".into();
    }
    let mut digits = Vec::new();
    while v > 0 {
        digits.push(std::char::from_digit((v % radix as u128) as u32, radix).unwrap());
        v /= radix as u128;
    }
    digits.iter().rev().collect()
}

/// `Number.prototype.toExponential()`: the shortest digits, as `1.5e+3`.
fn to_exponential(n: f64) -> String {
    let s = format!("{n:e}");
    match s.split_once('e') {
        Some((mantissa, exp)) if !exp.starts_with('-') => format!("{mantissa}e+{exp}"),
        _ => s,
    }
}

/// `stringifyNumber`.
fn stringify_number(n: f64, min_fraction_digits: usize) -> String {
    if !n.is_finite() {
        return if n.is_nan() {
            ".nan"
        } else if n < 0.0 {
            "-.inf"
        } else {
            ".inf"
        }
        .into();
    }
    let mut s = if n == 0.0 && n.is_sign_negative() {
        "-0".to_string()
    } else {
        crate::json::js_number(n)
    };
    if min_fraction_digits > 0
        && s.trim_start_matches('-')
            .starts_with(|c: char| c.is_ascii_digit())
        && !s.contains('e')
    {
        let i = match s.find('.') {
            Some(i) => i,
            None => {
                s.push('.');
                s.len() - 1
            }
        };
        let have = s.len() - i - 1;
        for _ in have..min_fraction_digits {
            s.push('0');
        }
    }
    s
}
