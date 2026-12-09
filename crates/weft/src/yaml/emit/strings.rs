//! Strings: choosing a plain, quoted or block style, and writing it.

use std::sync::LazyLock;

use regex::Regex;

use super::fold::{Fold, FoldOptions, fold_flow_lines, fold_options};
use super::{
    Ctx, DOUBLE_QUOTED_MIN_MULTI_LINE_LENGTH, Flags, INDENT_STEP, LINE_WIDTH, comment_string,
    utf16_len,
};
use crate::yaml::doc::ScalarType;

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
pub(super) fn stringify_string(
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
