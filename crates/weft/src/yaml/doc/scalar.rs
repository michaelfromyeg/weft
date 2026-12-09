//! Scalar values from their source: plain, quoted and block scalars.

use std::sync::LazyLock;

use regex::Regex;

use super::compose::resolve_end;
use super::{
    Kind, Node, NumberFormat, Res, Scalar, ScalarType, ScalarValue, Unsupported, unsupported,
};
use crate::yaml::cst::{SourceToken, Token, Tt};

pub(super) fn compose_scalar(token: &Token) -> Res<Node> {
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
pub(super) fn plain_scalar(text: &str) -> Node {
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
