//! YAML text from the document model, byte for byte what the `yaml` package writes
//! (v2.9, `stringify/*`, default options): `doc.toString()` for an edited document and
//! `YAML.stringify(value, { version: "1.2" })` for plain values. Weft re-emits
//! frontmatter, writes imported manifests and edits config files this way, and those
//! bytes are hashed, so this is a line-by-line port: string lengths and fold positions
//! are in UTF-16 code units, as in JavaScript.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::doc::{Document, Kind, Node, NumberFormat, Pair, Scalar, ScalarType, ScalarValue};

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

// --- collections ------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Item<'a> {
    Node(&'a Node),
    Pair(&'a Pair),
}

impl<'a> Item<'a> {
    /// The node whose `spaceBefore` and `commentBefore` go before the item.
    fn lead(&self) -> Option<&'a Node> {
        match self {
            Item::Node(n) => Some(n),
            Item::Pair(p) => (!p.bare_key).then_some(&p.key),
        }
    }

    fn stringify(&self, ctx: &mut Ctx, flags: &mut Flags) -> String {
        match self {
            Item::Node(n) => stringify_node(n, ctx, flags),
            Item::Pair(p) => stringify_pair(p, ctx, flags),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn collection(
    items: &[Item],
    comment: &str,
    flow: bool,
    ctx: &Ctx,
    flow_chars: (&str, &str),
    block_item_prefix: &str,
    item_indent: String,
    flags: &mut Flags,
) -> String {
    if ctx.in_flow.unwrap_or(flow) {
        flow_collection(items, ctx, flow_chars, item_indent)
    } else {
        block_collection(
            items,
            comment,
            ctx,
            flow_chars,
            block_item_prefix,
            item_indent,
            flags,
        )
    }
}

fn add_comment_before(indent: &str, lines: &mut Vec<String>, comment: &str, chomp_keep: bool) {
    let comment = if chomp_keep {
        strip_leading_newlines(comment)
    } else {
        comment
    };
    if !comment.is_empty() {
        let ic = indent_comment(&comment_string(comment), indent);
        lines.push(ic.trim_start().to_string());
    }
}

fn block_collection(
    items: &[Item],
    comment: &str,
    ctx: &Ctx,
    flow_chars: (&str, &str),
    block_item_prefix: &str,
    item_indent: String,
    flags: &mut Flags,
) -> String {
    let indent = &ctx.indent;
    // One context for all items, as in the package: an item's anchor moves
    // `indentAtStart` for the items after it.
    let mut item_ctx = Ctx {
        indent: item_indent.clone(),
        ..ctx.clone()
    };
    let mut chomp_keep = false;
    let mut lines: Vec<String> = Vec::new();
    for item in items {
        let mut item_comment = String::new();
        if let Some(lead) = item.lead() {
            if !chomp_keep && lead.space_before {
                lines.push(String::new());
            }
            add_comment_before(indent, &mut lines, &lead.comment_before, chomp_keep);
            if let Item::Node(n) = item {
                item_comment = n.comment.clone();
            }
        }
        let mut item_flags = Flags::default();
        let mut s = item.stringify(&mut item_ctx, &mut item_flags);
        if item_flags.comment {
            item_comment.clear();
        }
        chomp_keep = item_flags.chomp_keep;
        if !item_comment.is_empty() {
            s.push_str(&line_comment(
                &s,
                &item_indent,
                &comment_string(&item_comment),
            ));
        }
        if chomp_keep && !item_comment.is_empty() {
            chomp_keep = false;
        }
        lines.push(format!("{block_item_prefix}{s}"));
    }
    let mut out = if lines.is_empty() {
        format!("{}{}", flow_chars.0, flow_chars.1)
    } else {
        let mut out = lines[0].clone();
        for line in &lines[1..] {
            if line.is_empty() {
                out.push('\n');
            } else {
                out.push('\n');
                out.push_str(indent);
                out.push_str(line);
            }
        }
        out
    };
    if !comment.is_empty() {
        out.push('\n');
        out.push_str(&indent_comment(&comment_string(comment), indent));
        flags.comment = true;
    } else if chomp_keep {
        flags.chomp_keep = true;
    }
    out
}

fn flow_collection(
    items: &[Item],
    ctx: &Ctx,
    flow_chars: (&str, &str),
    item_indent: String,
) -> String {
    let indent = &ctx.indent;
    let item_indent = format!("{item_indent}{INDENT_STEP}");
    let mut item_ctx = Ctx {
        indent: item_indent.clone(),
        in_flow: Some(true),
        ..ctx.clone()
    };
    let mut req_newline = false;
    let mut lines_at_value = 0;
    let mut lines: Vec<String> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let mut comment = String::new();
        match item {
            Item::Node(n) => {
                if n.space_before {
                    lines.push(String::new());
                }
                add_comment_before(indent, &mut lines, &n.comment_before, false);
                comment = n.comment.clone();
            }
            Item::Pair(p) => {
                let ik = (!p.bare_key).then_some(&p.key);
                if let Some(ik) = ik {
                    if ik.space_before {
                        lines.push(String::new());
                    }
                    add_comment_before(indent, &mut lines, &ik.comment_before, false);
                    if !ik.comment.is_empty() {
                        req_newline = true;
                    }
                }
                match &p.value {
                    Some(iv) => {
                        comment = iv.comment.clone();
                        if !iv.comment_before.is_empty() {
                            req_newline = true;
                        }
                    }
                    None => {
                        if let Some(ik) = ik.filter(|k| !k.comment.is_empty()) {
                            comment = ik.comment.clone();
                        }
                    }
                }
            }
        }
        if !comment.is_empty() {
            req_newline = true;
        }
        let mut item_flags = Flags::default();
        let mut s = item.stringify(&mut item_ctx, &mut item_flags);
        if item_flags.comment {
            comment.clear();
        }
        req_newline = req_newline || lines.len() > lines_at_value || s.contains('\n');
        if i < items.len() - 1 {
            s.push(',');
        }
        if !comment.is_empty() {
            s.push_str(&line_comment(&s, &item_indent, &comment_string(&comment)));
        }
        lines.push(s);
        lines_at_value = lines.len();
    }
    let (start, end) = flow_chars;
    if lines.is_empty() {
        return format!("{start}{end}");
    }
    if !req_newline {
        let len = lines.iter().map(|l| utf16_len(l) + 2).sum::<usize>() + 2;
        req_newline = len > LINE_WIDTH;
    }
    if req_newline {
        let mut out = start.to_string();
        for line in &lines {
            if line.is_empty() {
                out.push('\n');
            } else {
                out.push_str(&format!("\n{INDENT_STEP}{indent}{line}"));
            }
        }
        format!("{out}\n{indent}{end}")
    } else {
        format!("{start} {} {end}", lines.join(" "))
    }
}

/// `stringifyPair`.
fn stringify_pair(pair: &Pair, parent: &Ctx, flags: &mut Flags) -> String {
    let key = &pair.key;
    let value = pair.value.as_ref();
    let mut key_comment = if pair.bare_key {
        ""
    } else {
        key.comment.as_str()
    };
    let key_is_empty_bare = pair.bare_key
        && matches!(&key.kind, Kind::Scalar(Scalar { value: ScalarValue::String(s), .. }) if s.is_empty());
    let mut explicit_key = key_is_empty_bare
        || (!key_comment.is_empty() && value.is_none() && !parent.in_flow())
        || key.is_collection()
        || match &key.kind {
            Kind::Scalar(s) => matches!(
                s.ty,
                Some(ScalarType::BlockFolded | ScalarType::BlockLiteral)
            ),
            _ => !pair.bare_key,
        };
    let mut ctx = Ctx {
        all_null_values: false,
        implicit_key: !explicit_key && !parent.all_null_values,
        indent: format!("{}{INDENT_STEP}", parent.indent),
        ..parent.clone()
    };
    let mut key_flags = Flags::default();
    let mut s = if pair.bare_key {
        // A plain string key is stringified as a fresh node.
        let fresh = Node::from_value(&match &key.kind {
            Kind::Scalar(Scalar {
                value: ScalarValue::String(s),
                ..
            }) => Value::String(s.clone()),
            _ => Value::Null,
        });
        stringify_node(&fresh, &mut ctx, &mut key_flags)
    } else {
        stringify_node(key, &mut ctx, &mut key_flags)
    };
    let key_comment_done = key_flags.comment;
    if !explicit_key && !ctx.in_flow() && utf16_len(&s) > 1024 {
        explicit_key = true;
    }
    if ctx.in_flow() {
        if parent.all_null_values || value.is_none() {
            if key_comment_done {
                flags.comment = true;
            }
            return if s.is_empty() {
                "?".into()
            } else if explicit_key {
                format!("? {s}")
            } else {
                s
            };
        }
    } else if parent.all_null_values || (value.is_none() && explicit_key) {
        s = format!("? {s}");
        if !key_comment.is_empty() && !key_comment_done {
            s.push_str(&line_comment(&s, &ctx.indent, &comment_string(key_comment)));
        } else if key_flags.chomp_keep {
            flags.chomp_keep = true;
        }
        return s;
    }
    if key_comment_done {
        key_comment = "";
    }
    if explicit_key {
        if !key_comment.is_empty() {
            s.push_str(&line_comment(&s, &ctx.indent, &comment_string(key_comment)));
        }
        s = format!("? {s}\n{}:", parent.indent);
    } else {
        s.push(':');
        if !key_comment.is_empty() {
            s.push_str(&line_comment(&s, &ctx.indent, &comment_string(key_comment)));
        }
    }
    let (vsb, vcb, value_comment) = match value {
        Some(v) => (
            v.space_before,
            v.comment_before.as_str(),
            v.comment.as_str(),
        ),
        None => (false, "", ""),
    };
    ctx.implicit_key = false;
    let value_is_scalar = match value {
        Some(v) => matches!(v.kind, Kind::Scalar(_)),
        None => false,
    };
    if !explicit_key && key_comment.is_empty() && value_is_scalar {
        ctx.indent_at_start = Some(utf16_len(&s) + 1);
    }
    let null = Node::from_value(&Value::Null);
    let value_node = value.unwrap_or(&null);
    let mut value_flags = Flags::default();
    let value_str = stringify_node(value_node, &mut ctx, &mut value_flags);
    let mut ws = " ".to_string();
    if !key_comment.is_empty() || vsb || !vcb.is_empty() {
        ws = if vsb { "\n".into() } else { String::new() };
        if !vcb.is_empty() {
            ws.push('\n');
            ws.push_str(&indent_comment(&comment_string(vcb), &ctx.indent));
        }
        if value_str.is_empty() && !ctx.in_flow() {
            if ws == "\n" && !value_comment.is_empty() {
                ws = "\n\n".into();
            }
        } else {
            ws.push('\n');
            ws.push_str(&ctx.indent);
        }
    } else if !explicit_key && value_node.is_collection() {
        let empty = match &value_node.kind {
            Kind::Map(m) => m.items.is_empty(),
            Kind::Seq(q) => q.items.is_empty(),
            _ => false,
        };
        let value_flow = match &value_node.kind {
            Kind::Map(m) => m.flow,
            Kind::Seq(q) => q.flow,
            _ => false,
        };
        let nl0 = value_str.find('\n');
        let flow = ctx.in_flow.unwrap_or(value_flow || empty);
        if nl0.is_some() || !flow {
            let mut has_props_line = false;
            if let Some(nl0) = nl0
                && (value_str.starts_with('&') || value_str.starts_with('!'))
            {
                let mut sp0 = value_str.find(' ');
                if value_str.starts_with('&')
                    && let Some(sp) = sp0
                    && sp < nl0
                    && value_str[sp + 1..].starts_with('!')
                {
                    sp0 = value_str[sp + 1..].find(' ').map(|i| i + sp + 1);
                }
                if sp0.is_none_or(|sp| nl0 < sp) {
                    has_props_line = true;
                }
            }
            if !has_props_line {
                ws = format!("\n{}", ctx.indent);
            }
        }
    } else if value_str.is_empty() || value_str.starts_with('\n') {
        ws = String::new();
    }
    s.push_str(&ws);
    s.push_str(&value_str);
    if ctx.in_flow() {
        if value_flags.comment {
            flags.comment = true;
        }
    } else if !value_comment.is_empty() && !value_flags.comment {
        s.push_str(&line_comment(
            &s,
            &ctx.indent,
            &comment_string(value_comment),
        ));
    } else if value_flags.chomp_keep {
        flags.chomp_keep = true;
    }
    s
}

// --- strings ---------------------------------------------------------------------

static CONTROL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\x00-\x08\x0b-\x1f\x7f-\u{9f}]").unwrap());
static PLAIN_FORBIDDEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"^[\n\t ,\[\]{}#&*!|>'"%@`]|^[?-]$|^[?-][ \t]|[\n:][ \t]|[ \t]\n|[\n\t ]#|[\n\t :]$"#,
    )
    .unwrap()
});
static DOCUMENT_MARKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^(%|---|\.\.\.)").unwrap());
/// The core schema's non-string tags: a plain scalar matching one would not read back
/// as a string.
static CORE_TAGS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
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
    .iter()
    .map(|r| Regex::new(r).unwrap())
    .collect()
});

fn contains_document_marker(s: &str) -> bool {
    DOCUMENT_MARKER.is_match(s)
}

/// `stringifyString` with the string tag's `actualString`.
fn stringify_string(
    value: &str,
    ty: Option<ScalarType>,
    comment: &str,
    ctx: &mut Ctx,
    flags: &mut Flags,
) -> String {
    let mut ty = ty;
    if ty != Some(ScalarType::QuoteDouble) && CONTROL.is_match(value) {
        ty = Some(ScalarType::QuoteDouble);
    }
    match ty {
        Some(ScalarType::BlockFolded | ScalarType::BlockLiteral) => {
            if ctx.implicit_key || ctx.in_flow() {
                quoted(value, ctx)
            } else {
                block(value, ty, comment, ctx, flags)
            }
        }
        Some(ScalarType::QuoteDouble) => double_quoted(value, ctx),
        Some(ScalarType::QuoteSingle) => single_quoted(value, ctx),
        Some(ScalarType::Plain) | None => plain(value, ty, comment, ctx, flags),
    }
}

fn plain(
    value: &str,
    ty: Option<ScalarType>,
    comment: &str,
    ctx: &mut Ctx,
    flags: &mut Flags,
) -> String {
    static FLOW_INDICATOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\[\]{},]").unwrap());
    let implicit_key = ctx.implicit_key;
    let in_flow = ctx.in_flow();
    if (implicit_key && value.contains('\n')) || (in_flow && FLOW_INDICATOR.is_match(value)) {
        return quoted(value, ctx);
    }
    if PLAIN_FORBIDDEN.is_match(value) {
        return if implicit_key || in_flow || !value.contains('\n') {
            quoted(value, ctx)
        } else {
            block(value, ty, comment, ctx, flags)
        };
    }
    if !implicit_key && !in_flow && ty != Some(ScalarType::Plain) && value.contains('\n') {
        // Prefer block style for multi-line strings where allowed and the style isn't
        // set.
        return block(value, ty, comment, ctx, flags);
    }
    if contains_document_marker(value) {
        if ctx.indent.is_empty() {
            ctx.force_block_indent = true;
            return block(value, ty, comment, ctx, flags);
        } else if implicit_key && ctx.indent == INDENT_STEP {
            return quoted(value, ctx);
        }
    }
    let s = replace_newline_runs(value, &format!("\n{}", ctx.indent));
    if CORE_TAGS.iter().any(|re| re.is_match(&s)) {
        return quoted(value, ctx);
    }
    if implicit_key {
        s
    } else {
        fold_flow_lines(&s, &ctx.indent, Fold::Flow, fold_options(ctx, false))
    }
}

fn quoted(value: &str, ctx: &Ctx) -> String {
    let has_double = value.contains('"');
    let has_single = value.contains('\'');
    if has_double && !has_single {
        single_quoted(value, ctx)
    } else {
        double_quoted(value, ctx)
    }
}

fn single_quoted(value: &str, ctx: &Ctx) -> String {
    static WS_AROUND_NEWLINE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[ \t]\n|\n[ \t]").unwrap());
    if (ctx.implicit_key && value.contains('\n')) || WS_AROUND_NEWLINE.is_match(value) {
        return double_quoted(value, ctx);
    }
    let indent = if ctx.indent.is_empty() && contains_document_marker(value) {
        "  ".to_string()
    } else {
        ctx.indent.clone()
    };
    let res = format!(
        "'{}'",
        replace_newline_runs(&value.replace('\'', "''"), &format!("\n{indent}"))
    );
    if ctx.implicit_key {
        res
    } else {
        fold_flow_lines(&res, &indent, Fold::Flow, fold_options(ctx, false))
    }
}

fn double_quoted(value: &str, ctx: &Ctx) -> String {
    let json: Vec<u16> = {
        let mut s = String::new();
        crate::json::write_string(&mut s, value);
        s.encode_utf16().collect()
    };
    let implicit_key = ctx.implicit_key;
    let indent = if ctx.indent.is_empty() && contains_document_marker(value) {
        "  ".to_string()
    } else {
        ctx.indent.clone()
    };
    let indent16: Vec<u16> = indent.encode_utf16().collect();
    let at = |i: usize| json.get(i).copied();
    let c = |ch: char| Some(ch as u16);
    let mut out: Vec<u16> = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while let Some(mut ch) = at(i) {
        if ch == b' ' as u16 && at(i + 1) == c('\\') && at(i + 2) == c('n') {
            // A space before a newline is escaped so folding doesn't eat it.
            out.extend_from_slice(&json[start..i]);
            out.extend("\\ ".encode_utf16());
            i += 1;
            start = i;
            ch = b'\\' as u16;
        }
        if ch == b'\\' as u16 {
            match at(i + 1).map(|u| u as u8 as char) {
                Some('u') => {
                    out.extend_from_slice(&json[start..i]);
                    let code = String::from_utf16_lossy(&json[i + 2..i + 6]);
                    let replacement = match code.as_str() {
                        "0000" => "\\0".to_string(),
                        "0007" => "\\a".to_string(),
                        "000b" => "\\v".to_string(),
                        "001b" => "\\e".to_string(),
                        "0085" => "\\N".to_string(),
                        "00a0" => "\\_".to_string(),
                        "2028" => "\\L".to_string(),
                        "2029" => "\\P".to_string(),
                        _ if code.starts_with("00") => format!("\\x{}", &code[2..]),
                        _ => String::from_utf16_lossy(&json[i..i + 6]),
                    };
                    out.extend(replacement.encode_utf16());
                    i += 5;
                    start = i + 1;
                }
                Some('n') => {
                    if implicit_key
                        || at(i + 2) == c('"')
                        || json.len() < DOUBLE_QUOTED_MIN_MULTI_LINE_LENGTH
                    {
                        i += 1;
                    } else {
                        // Folding eats the first newline.
                        out.extend_from_slice(&json[start..i]);
                        out.extend("\n\n".encode_utf16());
                        while at(i + 2) == c('\\') && at(i + 3) == c('n') && at(i + 4) != c('"') {
                            out.push(b'\n' as u16);
                            i += 2;
                        }
                        out.extend_from_slice(&indent16);
                        if at(i + 2) == c(' ') {
                            out.push(b'\\' as u16);
                        }
                        i += 1;
                        start = i + 1;
                    }
                }
                _ => i += 1,
            }
        }
        i += 1;
    }
    let s = if start > 0 {
        out.extend_from_slice(&json[start..]);
        String::from_utf16_lossy(&out)
    } else {
        String::from_utf16_lossy(&json)
    };
    if implicit_key {
        s
    } else {
        fold_flow_lines(&s, &indent, Fold::Quoted, fold_options(ctx, false))
    }
}

/// `blockString`: a literal (`|`) or folded (`>`) block scalar.
fn block(
    value: &str,
    ty: Option<ScalarType>,
    comment: &str,
    ctx: &Ctx,
    flags: &mut Flags,
) -> String {
    static TRAILING_INDENTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n[\t ]+$").unwrap());
    if TRAILING_INDENTED.is_match(value) {
        return quoted(value, ctx);
    }
    let indent = if !ctx.indent.is_empty() {
        ctx.indent.clone()
    } else if ctx.force_block_indent || contains_document_marker(value) {
        "  ".to_string()
    } else {
        String::new()
    };
    let indent16 = utf16_len(&indent);
    let literal = match ty {
        Some(ScalarType::BlockFolded) => false,
        Some(ScalarType::BlockLiteral) => true,
        _ => !line_length_over_limit(value, LINE_WIDTH, indent16),
    };
    if value.is_empty() {
        return if literal { "|\n" } else { ">\n" }.into();
    }

    // Chomping from the whitespace at the end.
    let v: Vec<u16> = value.encode_utf16().collect();
    let mut end_start = v.len();
    while end_start > 0 {
        let ch = v[end_start - 1];
        if ch != b'\n' as u16 && ch != b'\t' as u16 && ch != b' ' as u16 {
            break;
        }
        end_start -= 1;
    }
    let mut end = String::from_utf16_lossy(&v[end_start..]);
    let chomp = match end.find('\n') {
        None => "-",
        Some(pos) if value == end || pos != end.len() - 1 => {
            flags.chomp_keep = true;
            "+"
        }
        Some(_) => "",
    };
    let mut body = String::from_utf16_lossy(&v[..end_start]);
    if !end.is_empty() {
        if end.ends_with('\n') {
            end.pop();
        }
        end = block_end_newlines(&end, &indent);
    }

    // Indentation indicator from the whitespace at the start.
    let b: Vec<char> = body.chars().collect();
    let mut start_with_space = false;
    let mut start_nl_pos: isize = -1;
    let mut start_end = 0usize;
    while start_end < b.len() {
        match b[start_end] {
            ' ' => start_with_space = true,
            '\n' => start_nl_pos = start_end as isize,
            _ => break,
        }
        start_end += 1;
    }
    let start_len = if start_nl_pos < start_end as isize {
        (start_nl_pos + 1) as usize
    } else {
        start_end
    };
    let mut start: String = b[..start_len].iter().collect();
    if !start.is_empty() {
        body = b[start_len..].iter().collect();
        start = replace_newline_runs(&start, &indent);
    }
    let indent_size = if indent.is_empty() { "1" } else { "2" };
    let mut header = format!("{}{chomp}", if start_with_space { indent_size } else { "" });
    if !comment.is_empty() {
        static LINE_BREAKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" ?[\r\n]+").unwrap());
        header.push(' ');
        header.push_str(&comment_string(&LINE_BREAKS.replace_all(comment, " ")));
        flags.comment = true;
    }

    if !literal {
        let folded = fold_block_value(&body, &indent);
        let mut overflow = false;
        let opts = FoldOptions {
            // A folded scalar stays folded; others fall back to literal on overflow.
            on_overflow: (ty != Some(ScalarType::BlockFolded)).then_some(&mut overflow),
            ..fold_options(ctx, true)
        };
        let text = format!("{start}{folded}{end}");
        let folded_body = fold_flow_lines(&text, &indent, Fold::Block, opts);
        if !overflow {
            return format!(">{header}\n{indent}{folded_body}");
        }
    }
    let body = replace_newline_runs(&body, &indent);
    format!("|{header}\n{indent}{start}{body}{end}")
}

/// `value.replace(/\n+/g, '\n$&').replace(/(?:^|\n)([\t ].*)(?:([\n\t ]*)\n(?![\n\t ]))?/g,
/// '$1$2').replace(/\n+/g, '$&' + indent)`: double the newlines so folding keeps them,
/// except around more-indented lines, which aren't folded.
fn fold_block_value(value: &str, indent: &str) -> String {
    static MORE_INDENTED: LazyLock<fancy_regex::Regex> = LazyLock::new(|| {
        fancy_regex::Regex::new(r"(?:^|\n)([\t ][^\n\r  ]*)(?:([\n\t ]*)\n(?![\n\t ]))?").unwrap()
    });
    static NEWLINES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n+").unwrap());
    let doubled = NEWLINES.replace_all(value, "\n$0");
    let unfolded = MORE_INDENTED.replace_all(&doubled, "$1$2");
    replace_newline_runs(&unfolded, indent)
}

/// `end.replace(/(^|(?<!\n))\n+(?!\n|$)/g, '$&' + indent)`.
fn block_end_newlines(end: &str, indent: &str) -> String {
    static RE: LazyLock<fancy_regex::Regex> =
        LazyLock::new(|| fancy_regex::Regex::new(r"(^|(?<!\n))\n+(?!\n|$)").unwrap());
    // `indent` is only spaces, so it is safe in a replacement template.
    RE.replace_all(end, format!("${{0}}{indent}").as_str())
        .into_owned()
}

/// `s.replace(/\n+/g, '$&' + suffix)`.
fn replace_newline_runs(s: &str, suffix: &str) -> String {
    static NEWLINES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n+").unwrap());
    NEWLINES
        .replace_all(s, |caps: &regex::Captures| format!("{}{suffix}", &caps[0]))
        .into_owned()
}

fn line_length_over_limit(s: &str, line_width: usize, indent_length: usize) -> bool {
    let s: Vec<u16> = s.encode_utf16().collect();
    let limit = line_width as isize - indent_length as isize;
    let len = s.len() as isize;
    if len <= limit {
        return false;
    }
    let mut start = 0isize;
    for (i, &ch) in s.iter().enumerate() {
        if ch == b'\n' as u16 {
            let i = i as isize;
            if i - start > limit {
                return true;
            }
            start = i + 1;
            if len - start <= limit {
                return false;
            }
        }
    }
    true
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

// --- folding -----------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Fold {
    Flow,
    Block,
    Quoted,
}

struct FoldOptions<'a> {
    indent_at_start: Option<usize>,
    on_overflow: Option<&'a mut bool>,
}

fn fold_options<'a>(ctx: &Ctx, is_block: bool) -> FoldOptions<'a> {
    FoldOptions {
        indent_at_start: if is_block {
            Some(utf16_len(&ctx.indent))
        } else {
            ctx.indent_at_start
        },
        on_overflow: None,
    }
}

/// Keep lines within the line width by splitting on single spaces (or, in quoted
/// strings, anywhere, with an escape). A port of the `yaml` package's foldFlowLines.
fn fold_flow_lines(text: &str, indent: &str, mode: Fold, opts: FoldOptions) -> String {
    let t: Vec<u16> = text.encode_utf16().collect();
    let indent_len = utf16_len(indent) as isize;
    let line_width = LINE_WIDTH as isize;
    let min_content_width = MIN_CONTENT_WIDTH as isize;
    let end_step = (1 + min_content_width).max(1 + line_width - indent_len);
    if t.len() as isize <= end_step {
        return text.to_string();
    }
    let ch_at = |i: isize| -> Option<u16> {
        if i < 0 {
            None
        } else {
            t.get(i as usize).copied()
        }
    };
    let is = |ch: Option<u16>, c: char| ch == Some(c as u16);
    let mut folds: Vec<isize> = Vec::new();
    let mut escaped_folds: Vec<isize> = Vec::new();
    let mut end = line_width - indent_len;
    if let Some(at_start) = opts.indent_at_start {
        if at_start as isize > line_width - 2.max(min_content_width) {
            folds.push(0);
        } else {
            end = line_width - at_start as isize;
        }
    }
    let mut split: Option<isize> = None;
    let mut prev: Option<u16> = None;
    let mut overflow = false;
    let mut i: isize = -1;
    let mut esc_start: isize = -1;
    let mut esc_end: isize = -1;
    if mode == Fold::Block {
        i = consume_more_indented_lines(&t, i, indent_len);
        if i != -1 {
            end = i + end_step;
        }
    }
    loop {
        i += 1;
        let Some(mut ch) = ch_at(i) else { break };
        if mode == Fold::Quoted && ch == b'\\' as u16 {
            esc_start = i;
            match ch_at(i + 1).map(|u| u as u8 as char) {
                Some('x') => i += 3,
                Some('u') => i += 5,
                Some('U') => i += 9,
                _ => i += 1,
            }
            esc_end = i;
        }
        if ch == b'\n' as u16 {
            if mode == Fold::Block {
                i = consume_more_indented_lines(&t, i, indent_len);
            }
            end = i + indent_len + end_step;
            split = None;
        } else {
            if ch == b' ' as u16
                && prev.is_some()
                && !is(prev, ' ')
                && !is(prev, '\n')
                && !is(prev, '\t')
            {
                // A space between non-spaces can become a newline + indent.
                let next = ch_at(i + 1);
                if next.is_some() && !is(next, ' ') && !is(next, '\n') && !is(next, '\t') {
                    split = Some(i);
                }
            }
            if i >= end {
                if let Some(s) = split.filter(|s| *s != 0) {
                    folds.push(s);
                    end = s + end_step;
                    split = None;
                } else if mode == Fold::Quoted {
                    // White-space collected at the end may stretch past the width.
                    while is(prev, ' ') || is(prev, '\t') {
                        prev = Some(ch);
                        i += 1;
                        ch = ch_at(i).unwrap_or(0);
                        overflow = true;
                    }
                    // Account for a newline escape, but don't break a preceding escape.
                    let j = if i > esc_end + 1 {
                        i - 2
                    } else {
                        esc_start - 1
                    };
                    if escaped_folds.contains(&j) {
                        return text.to_string();
                    }
                    folds.push(j);
                    escaped_folds.push(j);
                    end = j + end_step;
                    split = None;
                } else {
                    overflow = true;
                }
            }
        }
        prev = Some(ch);
    }
    if overflow && let Some(flag) = opts.on_overflow {
        *flag = true;
    }
    if folds.is_empty() {
        return text.to_string();
    }
    let indent16: Vec<u16> = indent.encode_utf16().collect();
    let slice = |a: isize, b: isize| &t[a as usize..(b as usize).min(t.len())];
    let mut res: Vec<u16> = slice(0, folds[0]).to_vec();
    for (k, &fold) in folds.iter().enumerate() {
        let end = folds
            .get(k + 1)
            .copied()
            .filter(|e| *e != 0)
            .unwrap_or(t.len() as isize);
        if fold == 0 {
            res = vec![b'\n' as u16];
            res.extend_from_slice(&indent16);
            res.extend_from_slice(slice(0, end));
        } else {
            if mode == Fold::Quoted && escaped_folds.contains(&fold) {
                res.push(t[fold as usize]);
                res.push(b'\\' as u16);
            }
            res.push(b'\n' as u16);
            res.extend_from_slice(&indent16);
            res.extend_from_slice(slice(fold + 1, end));
        }
    }
    String::from_utf16_lossy(&res)
}

/// Presumes `i + 1` is at the start of a line; returns the index of the last newline
/// in a run of more-indented lines.
fn consume_more_indented_lines(t: &[u16], mut i: isize, indent: isize) -> isize {
    let at = |i: isize| t.get(i as usize).copied();
    let mut end = i;
    let mut start = i + 1;
    let mut ch = at(start);
    while ch == Some(b' ' as u16) || ch == Some(b'\t' as u16) {
        if i < start + indent {
            i += 1;
            ch = at(i);
        } else {
            loop {
                i += 1;
                ch = at(i);
                if ch.is_none() || ch == Some(b'\n' as u16) {
                    break;
                }
            }
            end = i;
            start = i + 1;
            ch = at(start);
        }
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn writes_a_block_mapping() {
        assert_eq!(
            stringify(&json!({ "name": "greet", "tags": ["a", "b"], "owner": { "name": "Me" } })),
            "name: greet\ntags:\n  - a\n  - b\nowner:\n  name: Me\n"
        );
    }

    #[test]
    fn writes_empty_collections_in_flow_style() {
        assert_eq!(stringify(&json!({ "a": [], "b": {} })), "a: []\nb: {}\n");
    }

    #[test]
    fn quotes_strings_that_would_read_back_as_other_types() {
        assert_eq!(
            stringify(&json!({ "version": "1.0", "on": "true", "n": "null", "x": "0x1f" })),
            "version: \"1.0\"\non: \"true\"\nn: \"null\"\nx: \"0x1f\"\n"
        );
    }

    #[test]
    fn quotes_strings_with_indicators() {
        assert_eq!(
            stringify(
                &json!({ "a": "- dash", "b": "key: value", "c": "#hash", "d": "say \"hi\"" })
            ),
            "a: \"- dash\"\nb: \"key: value\"\nc: \"#hash\"\nd: say \"hi\"\n"
        );
    }

    #[test]
    fn folds_long_plain_strings_at_80_columns() {
        let long = "word ".repeat(30).trim_end().to_string();
        assert_eq!(
            stringify(&json!({ "description": long })),
            "description: word word word word word word word word word word word word word\n  word word word word word word word word word word word word word word word\n  word word\n"
        );
    }

    #[test]
    fn writes_multiline_strings_as_literal_blocks() {
        assert_eq!(
            stringify(&json!({ "body": "line one\nline two\n" })),
            "body: |\n  line one\n  line two\n"
        );
    }

    #[test]
    fn strips_the_final_newline_with_a_chomping_indicator() {
        assert_eq!(
            stringify(&json!({ "body": "a\nb" })),
            "body: |-\n  a\n  b\n"
        );
    }

    #[test]
    fn a_map_of_only_nulls_keeps_its_values() {
        assert_eq!(
            stringify(&json!({ "a": null, "b": null })),
            "a: null\nb: null\n"
        );
    }

    #[test]
    fn numbers_and_booleans_print_plainly() {
        assert_eq!(
            stringify(&json!({ "n": 1.5, "i": 3, "t": true, "z": null, "k": "v" })),
            "n: 1.5\ni: 3\nt: true\nz: null\nk: v\n"
        );
    }
}
