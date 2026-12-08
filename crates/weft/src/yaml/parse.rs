//! YAML 1.2 (core schema) into JSON values, the way weft's TypeScript read it with
//! the `yaml` package: `no`/`yes`/`on`/`off` stay strings, duplicate keys are an
//! error, and mapping order is kept.

use saphyr_parser::{Event, Parser, ScalarStyle, Span, Tag};
use serde_json::{Map, Value};

/// A YAML syntax or structure error, already formatted with its position and the
/// offending line.
#[derive(Debug, Clone, PartialEq)]
pub struct YamlError(pub String);

impl std::fmt::Display for YamlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for YamlError {}

/// Parse one YAML document. An empty document is `null`.
///
/// Like the `yaml` package, a flow collection may close at its key's indentation:
///
/// ```yaml
/// args: [
///   'x'
/// ]
/// ```
///
/// saphyr requires the `]` indented past the key, so a line of only closing brackets
/// that it rejects for its indentation is indented until it parses.
pub fn parse(src: &str) -> Result<Value, YamlError> {
    let first = match parse_once(src) {
        Ok(value) => return Ok(value),
        Err(error) => error,
    };
    let closes_only = |l: &str| {
        let t = l.trim();
        !t.is_empty() && t.chars().all(|c| matches!(c, ']' | '}' | ',' | ' '))
    };
    let mut lines: Vec<String> = src.split('\n').map(String::from).collect();
    let mut error = first.clone();
    for _ in 0..64 {
        match indentation_error_line(&error) {
            Some(i) if lines.get(i).is_some_and(|l| closes_only(l)) => lines[i].insert(0, ' '),
            _ => return Err(first),
        }
        match parse_once(&lines.join("\n")) {
            Ok(value) => return Ok(value),
            Err(next) => error = next,
        }
    }
    Err(first)
}

/// The (0-based) line of an "Invalid indentation at line N" error.
fn indentation_error_line(error: &YamlError) -> Option<usize> {
    let rest = error.0.strip_prefix("Invalid indentation at line ")?;
    let line: usize = rest.split(',').next()?.parse().ok()?;
    line.checked_sub(1)
}

fn parse_once(src: &str) -> Result<Value, YamlError> {
    let mut builder = Builder {
        src,
        anchors: Vec::new(),
    };
    let mut parser = Parser::new_from_str(src);
    let mut docs = 0;
    let mut root = Value::Null;
    loop {
        let (event, span) = next(&mut parser, src)?;
        match event {
            Event::StreamStart | Event::DocumentEnd | Event::Nothing => {}
            Event::StreamEnd => break,
            Event::DocumentStart(_) => {
                docs += 1;
                if docs > 1 {
                    return Err(builder.error(
                        span,
                        "Source contains multiple documents; please use YAML.parseAllDocuments()",
                    ));
                }
                let (event, span) = next(&mut parser, src)?;
                root = builder.node(&mut parser, event, span)?;
            }
            other => root = builder.node(&mut parser, other, span)?,
        }
    }
    // JavaScript objects list integer-like keys first, whatever the document order.
    Ok(crate::js::with_js_key_order(root))
}

fn next<'a>(
    parser: &mut Parser<'a, saphyr_parser::StrInput<'a>>,
    src: &str,
) -> Result<(Event<'a>, Span), YamlError> {
    match parser.next() {
        Some(Ok(item)) => Ok(item),
        Some(Err(err)) => {
            let offset = char_to_byte(src, err.marker().index());
            Err(YamlError(prettify(src, offset, &capitalize(err.info()))))
        }
        None => Ok((Event::StreamEnd, Span::default())),
    }
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

struct Builder<'a> {
    src: &'a str,
    anchors: Vec<(usize, Value)>,
}

impl Builder<'_> {
    fn error(&self, span: Span, message: &str) -> YamlError {
        YamlError(prettify(
            self.src,
            char_to_byte(self.src, span.start.index()),
            message,
        ))
    }

    fn node<'a>(
        &mut self,
        parser: &mut Parser<'a, saphyr_parser::StrInput<'a>>,
        event: Event<'a>,
        span: Span,
    ) -> Result<Value, YamlError> {
        let (value, anchor) = match event {
            Event::Scalar(text, style, anchor, tag) => {
                (self.scalar(&text, style, tag.as_deref(), span)?, anchor)
            }
            Event::Alias(id) => {
                let value = self
                    .anchors
                    .iter()
                    .rev()
                    .find(|(a, _)| *a == id)
                    .map(|(_, v)| v.clone())
                    .ok_or_else(|| self.error(span, "Unresolved alias"))?;
                return Ok(value);
            }
            Event::SequenceStart(anchor, _) => {
                let mut items = Vec::new();
                loop {
                    let (event, span) = next(parser, self.src)?;
                    if matches!(event, Event::SequenceEnd) {
                        break;
                    }
                    items.push(self.node(parser, event, span)?);
                }
                (Value::Array(items), anchor)
            }
            Event::MappingStart(anchor, _) => {
                let mut map = Map::new();
                loop {
                    let (event, key_span) = next(parser, self.src)?;
                    if matches!(event, Event::MappingEnd) {
                        break;
                    }
                    let key = key_string(self.node(parser, event, key_span)?);
                    let (event, span) = next(parser, self.src)?;
                    let value = self.node(parser, event, span)?;
                    if map.contains_key(&key) {
                        return Err(self.error(key_span, "Map keys must be unique"));
                    }
                    map.insert(key, value);
                }
                (Value::Object(map), anchor)
            }
            _ => return Err(self.error(span, "Unexpected YAML event")),
        };
        if anchor != 0 {
            self.anchors.push((anchor, value.clone()));
        }
        Ok(value)
    }

    fn scalar(
        &self,
        text: &str,
        style: ScalarStyle,
        tag: Option<&Tag>,
        span: Span,
    ) -> Result<Value, YamlError> {
        if let Some(tag) = tag {
            if tag.handle == "!!" || tag.handle == "tag:yaml.org,2002:" {
                return match tag.suffix.as_str() {
                    "str" => Ok(Value::String(text.to_string())),
                    "null" => Ok(Value::Null),
                    "bool" | "int" | "float" => Ok(resolve_plain(text)),
                    _ => Err(self.error(span, &format!("Unresolved tag: !!{}", tag.suffix))),
                };
            }
            if tag.handle == "!" && tag.suffix.is_empty() {
                return Ok(Value::String(text.to_string()));
            }
            return Err(self.error(
                span,
                &format!("Unresolved tag: {}{}", tag.handle, tag.suffix),
            ));
        }
        Ok(match style {
            ScalarStyle::Plain => resolve_plain(text),
            _ => Value::String(text.to_string()),
        })
    }
}

/// Resolve a plain scalar with the YAML 1.2 core schema, as the `yaml` package does.
pub fn resolve_plain(text: &str) -> Value {
    if matches!(text, "" | "~" | "null" | "Null" | "NULL") {
        return Value::Null;
    }
    if matches!(text, "true" | "True" | "TRUE") {
        return Value::Bool(true);
    }
    if matches!(text, "false" | "False" | "FALSE") {
        return Value::Bool(false);
    }
    if let Some(oct) = text.strip_prefix("0o")
        && !oct.is_empty()
        && oct.bytes().all(|b| (b'0'..=b'7').contains(&b))
    {
        return int_value(i128::from_str_radix(oct, 8).ok(), text);
    }
    if let Some(hex) = text.strip_prefix("0x")
        && !hex.is_empty()
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return int_value(i128::from_str_radix(hex, 16).ok(), text);
    }
    let unsigned = text.strip_prefix(['-', '+']).unwrap_or(text);
    if !unsigned.is_empty() && unsigned.bytes().all(|b| b.is_ascii_digit()) {
        return int_value(text.parse::<i128>().ok(), text);
    }
    match unsigned {
        ".inf" | ".Inf" | ".INF" => return float_value(f64::INFINITY, text),
        _ => {}
    }
    if matches!(text, ".nan" | ".NaN" | ".NAN") {
        return float_value(f64::NAN, text);
    }
    if is_float(unsigned) {
        return float_value(text.parse::<f64>().unwrap_or(f64::NAN), text);
    }
    Value::String(text.to_string())
}

/// `[-+]?(\.[0-9]+|[0-9]+(\.[0-9]*)?)([eE][-+]?[0-9]+)?`, minus the plain integers.
fn is_float(s: &str) -> bool {
    let (mantissa, exponent) = match s.find(['e', 'E']) {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    };
    let mantissa_ok = match mantissa.split_once('.') {
        Some((int, frac)) => {
            int.bytes().all(|b| b.is_ascii_digit())
                && frac.bytes().all(|b| b.is_ascii_digit())
                && (!int.is_empty() || !frac.is_empty())
                && (!frac.is_empty() || !int.is_empty())
        }
        None => !mantissa.is_empty() && mantissa.bytes().all(|b| b.is_ascii_digit()),
    };
    if !mantissa_ok {
        return false;
    }
    // `.` alone, or `5.` needs digits somewhere before the dot or after it.
    if mantissa.starts_with('.') && mantissa.len() == 1 {
        return false;
    }
    match exponent {
        None => mantissa.contains('.'),
        Some(exp) => {
            let digits = exp.strip_prefix(['-', '+']).unwrap_or(exp);
            !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
        }
    }
}

fn int_value(n: Option<i128>, text: &str) -> Value {
    match n {
        Some(n) => match i64::try_from(n) {
            Ok(i) if i.unsigned_abs() <= (1 << 53) => Value::Number(i.into()),
            _ => float_value(n as f64, text),
        },
        None => float_value(text.parse::<f64>().unwrap_or(f64::NAN), text),
    }
}

/// A JS number: integral values stay integers so they print without `.0`.
fn float_value(f: f64, _text: &str) -> Value {
    crate::json::number(f)
}

/// Mapping keys become strings, as JS object keys do.
fn key_string(key: Value) -> String {
    match key {
        Value::String(s) => s,
        Value::Null => String::new(),
        other => crate::json::to_js_string(&other),
    }
}

fn char_to_byte(src: &str, char_index: usize) -> usize {
    src.char_indices()
        .nth(char_index)
        .map_or(src.len(), |(i, _)| i)
}

/// Append ` at line L, column C` and the offending line with a caret, as the `yaml`
/// package's prettifyError does.
pub fn prettify(src: &str, offset: usize, message: &str) -> String {
    let line_starts: Vec<usize> = std::iter::once(0)
        .chain(src.match_indices('\n').map(|(i, _)| i + 1))
        .collect();
    let line_idx = match line_starts.binary_search(&offset) {
        Ok(i) => i,
        Err(i) => i - 1,
    };
    let line = line_idx + 1;
    let col = src[line_starts[line_idx]..offset].encode_utf16().count() + 1;
    let mut out = format!("{message} at line {line}, column {col}");
    let line_end = line_starts.get(line_idx + 1).copied().unwrap_or(src.len());
    let mut line_str: Vec<u16> = src[line_starts[line_idx]..line_end]
        .trim_end_matches(['\n', '\r'])
        .encode_utf16()
        .collect();
    let mut ci = col - 1;
    let ellipsis = '…' as u16;
    if ci >= 60 && line_str.len() > 80 {
        let trim_start = (ci - 39).min(line_str.len() - 79);
        let mut trimmed = vec![ellipsis];
        trimmed.extend_from_slice(&line_str[trim_start..]);
        line_str = trimmed;
        ci -= trim_start - 1;
    }
    if line_str.len() > 80 {
        line_str.truncate(79);
        line_str.push(ellipsis);
    }
    if line > 1 && line_str.iter().take(ci).all(|&c| c == b' ' as u16) {
        let prev_start = line_starts[line_idx - 1];
        let mut prev: Vec<u16> = src[prev_start..line_starts[line_idx]]
            .encode_utf16()
            .collect();
        if prev.len() > 80 {
            prev.truncate(79);
            prev.extend("…\n".encode_utf16());
        }
        prev.extend_from_slice(&line_str);
        line_str = prev;
    }
    let line_text = String::from_utf16_lossy(&line_str);
    if line_text.chars().any(|c| c != ' ') {
        let pointer = format!("{}^", " ".repeat(ci));
        out.push_str(&format!(":\n\n{line_text}\n{pointer}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_flow_sequence_may_close_at_its_keys_indentation() {
        // As the `yaml` package reads it (GitHub's own Copilot agents write this).
        assert_eq!(
            parse("a:\n  b:\n    args: [\n      'x',\n      'y'\n    ]\n    cwd: '~'\n").unwrap(),
            json!({ "a": { "b": { "args": ["x", "y"], "cwd": "~" } } })
        );
    }

    #[test]
    fn a_top_level_flow_sequence_may_close_at_column_zero() {
        assert_eq!(
            parse("args: [\n  'x'\n]\n").unwrap(),
            json!({ "args": ["x"] })
        );
    }

    #[test]
    fn an_underindented_flow_item_is_still_an_error() {
        assert_eq!(
            parse("a: [\n  'x',\n'y']\n").unwrap_err().0.lines().next(),
            Some("Invalid indentation at line 3, column 1:")
        );
    }

    #[test]
    fn norway_stays_a_string() {
        assert_eq!(
            parse("country: no\nok: yes\non: off\n").unwrap(),
            json!({ "country": "no", "ok": "yes", "on": "off" })
        );
    }

    #[test]
    fn core_schema_scalars() {
        assert_eq!(
            parse("a: 1.10\nb: 0x1F\nc: 0o17\nd: ~\ne: True\nf: 1e3\ng: .5\nh: '1'\ni: -7\n")
                .unwrap(),
            json!({ "a": 1.1, "b": 31, "c": 15, "d": null, "e": true, "f": 1000, "g": 0.5, "h": "1", "i": -7 })
        );
    }

    #[test]
    fn keeps_mapping_order() {
        let keys: Vec<String> = parse("z: 1\na: 2\nm: 3\n")
            .unwrap()
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        assert_eq!(keys, ["z", "a", "m"]);
    }

    #[test]
    fn duplicate_keys_are_an_error_with_context() {
        assert_eq!(
            parse("name: dup\nname: dup2\n").unwrap_err().0,
            "Map keys must be unique at line 2, column 1:\n\nname: dup\nname: dup2\n^\n"
        );
    }

    #[test]
    fn empty_document_is_null() {
        assert_eq!(parse("").unwrap(), Value::Null);
    }

    #[test]
    fn aliases_resolve_to_the_anchored_value() {
        assert_eq!(
            parse("a: &x [1, 2]\nb: *x\n").unwrap(),
            json!({ "a": [1, 2], "b": [1, 2] })
        );
    }

    #[test]
    fn number_values_and_strings_that_only_look_like_them() {
        assert_eq!(
            parse("- 1.\n- '.'\n- 1_000\n- 1.5e-3\n- .inf\n- +12\n").unwrap(),
            json!([1, ".", "1_000", 0.0015, null, 12])
        );
    }
}
