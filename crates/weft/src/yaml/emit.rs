//! JSON values as YAML text, byte for byte what the `yaml` package's
//! `YAML.stringify(value, { version: "1.2" })` writes (v2.9, default options). Weft
//! re-emits frontmatter and writes imported manifests this way, and those bytes are
//! hashed, so this is a line-by-line port: string lengths and fold positions are in
//! UTF-16 code units, as in JavaScript.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

const LINE_WIDTH: usize = 80;
const MIN_CONTENT_WIDTH: usize = 20;
const DOUBLE_QUOTED_MIN_MULTI_LINE_LENGTH: usize = 40;
const INDENT_STEP: &str = "  ";

/// `YAML.stringify(value, { version: "1.2" })`: the document, ending in a newline.
pub fn stringify(value: &Value) -> String {
    let mut ctx = Ctx::default();
    let mut body = node(value, &mut ctx);
    body.push('\n');
    body
}

#[derive(Clone, Default)]
struct Ctx {
    indent: String,
    indent_at_start: Option<usize>,
    implicit_key: bool,
    force_block_indent: bool,
}

fn node(value: &Value, ctx: &mut Ctx) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(b) => if *b { "true" } else { "false" }.into(),
        Value::Number(_) => crate::json::to_js_string(value),
        Value::String(s) => string(s, ctx),
        Value::Array(items) => seq(items, ctx),
        Value::Object(map) => mapping(map, ctx),
    }
}

fn seq(items: &[Value], ctx: &Ctx) -> String {
    let item_indent = format!("{}{INDENT_STEP}", ctx.indent);
    let lines = items
        .iter()
        .map(|item| {
            let mut item_ctx = Ctx {
                indent: item_indent.clone(),
                ..ctx.clone()
            };
            format!("- {}", node(item, &mut item_ctx))
        })
        .collect();
    block_collection(lines, &ctx.indent, "[]")
}

// The `yaml` package writes `? key` when every value in a map is null, but only for
// values with no node at all, which a map built from plain data never has.
fn mapping(map: &Map<String, Value>, ctx: &Ctx) -> String {
    let lines = map
        .iter()
        .map(|(key, value)| pair(key, value, ctx))
        .collect();
    block_collection(lines, &ctx.indent, "{}")
}

fn block_collection(lines: Vec<String>, indent: &str, empty: &str) -> String {
    if lines.is_empty() {
        return empty.into();
    }
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        if i == 0 {
            out.push_str(line);
        } else if line.is_empty() {
            out.push('\n');
        } else {
            out.push('\n');
            out.push_str(indent);
            out.push_str(line);
        }
    }
    out
}

fn pair(key: &str, value: &Value, parent: &Ctx) -> String {
    let mut ctx = Ctx {
        implicit_key: true,
        indent: format!("{}{INDENT_STEP}", parent.indent),
        ..parent.clone()
    };
    let mut key_str = string(key, &mut ctx.clone());
    let mut explicit_key = false;
    if utf16_len(&key_str) > 1024 {
        explicit_key = true;
    }
    if explicit_key {
        key_str = format!("? {key_str}\n{}:", parent.indent);
    } else {
        key_str.push(':');
    }
    ctx.implicit_key = false;
    let is_scalar = !matches!(value, Value::Array(_) | Value::Object(_));
    if !explicit_key && is_scalar {
        ctx.indent_at_start = Some(utf16_len(&key_str) + 1);
    }
    let value_str = node(value, &mut ctx);
    let ws = match value {
        Value::Array(a) if !explicit_key => collection_ws(&value_str, a.is_empty(), &ctx),
        Value::Object(o) if !explicit_key => collection_ws(&value_str, o.is_empty(), &ctx),
        _ if value_str.is_empty() || value_str.starts_with('\n') => String::new(),
        _ => " ".into(),
    };
    format!("{key_str}{ws}{value_str}")
}

fn collection_ws(value_str: &str, empty: bool, ctx: &Ctx) -> String {
    // An empty collection is written in flow style (`[]`, `{}`) on the key's line.
    if value_str.contains('\n') || !empty {
        format!("\n{}", ctx.indent)
    } else {
        " ".into()
    }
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

fn string(value: &str, ctx: &mut Ctx) -> String {
    if CONTROL.is_match(value) {
        return double_quoted(value, ctx);
    }
    plain(value, ctx)
}

fn plain(value: &str, ctx: &mut Ctx) -> String {
    let implicit_key = ctx.implicit_key;
    if implicit_key && value.contains('\n') {
        return quoted(value, ctx);
    }
    if PLAIN_FORBIDDEN.is_match(value) {
        return if implicit_key || !value.contains('\n') {
            quoted(value, ctx)
        } else {
            block(value, ctx)
        };
    }
    if !implicit_key && value.contains('\n') {
        return block(value, ctx);
    }
    if contains_document_marker(value) {
        if ctx.indent.is_empty() {
            ctx.force_block_indent = true;
            return block(value, ctx);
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

fn block(value: &str, ctx: &Ctx) -> String {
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
    let literal = !line_length_over_limit(value, LINE_WIDTH, indent16);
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
        Some(pos) if value == end || pos != end.len() - 1 => "+",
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
    let header = format!("{}{chomp}", if start_with_space { indent_size } else { "" });

    if !literal {
        let folded = fold_block_value(&body, &indent);
        let mut overflow = false;
        let opts = FoldOptions {
            on_overflow: Some(&mut overflow),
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
