//! JSON text exactly as JavaScript's `JSON.stringify` writes it, since every file weft
//! writes (and hashes) was produced that way: two-space indentation, integral numbers
//! without a fraction, and JavaScript's number formatting.

use serde_json::{Number, Value};

/// `JSON.parse`: a JSON value with JavaScript's key order (integer-like keys first,
/// in numeric order), since that's the order weft's TypeScript read and wrote.
pub fn parse(text: &str) -> serde_json::Result<Value> {
    serde_json::from_str::<Value>(text).map(crate::js::with_js_key_order)
}

/// `JSON.stringify(value, null, 2)`.
pub fn to_pretty(value: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, value, Some(""));
    out
}

/// `JSON.stringify(value, null, 2) + "\n"`, the form of every JSON file weft writes.
pub fn to_pretty_file(value: &Value) -> String {
    let mut out = to_pretty(value);
    out.push('\n');
    out
}

/// `JSON.stringify(value)`.
pub fn to_js_string(value: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, value, None);
    out
}

/// A JSON number from an f64, the way JavaScript holds it: integral values become
/// integers (so they print as `1`, not `1.0`), non-finite values become `null`.
pub fn number(f: f64) -> Value {
    if !f.is_finite() {
        return Value::Null;
    }
    if f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
        return Value::Number(Number::from(f as i64));
    }
    Number::from_f64(f).map_or(Value::Null, Value::Number)
}

/// A JSON value's number as JavaScript would see it.
pub fn as_f64(value: &Value) -> Option<f64> {
    value.as_f64()
}

fn write_value(out: &mut String, value: &Value, indent: Option<&str>) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&number_to_string(n)),
        Value::String(s) => write_string(out, s),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            let inner = indent.map(|i| format!("{i}  "));
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if let Some(inner) = &inner {
                    out.push('\n');
                    out.push_str(inner);
                }
                write_value(out, item, inner.as_deref());
            }
            if let Some(indent) = indent {
                out.push('\n');
                out.push_str(indent);
            }
            out.push(']');
        }
        Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            let inner = indent.map(|i| format!("{i}  "));
            for (i, (key, item)) in map.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if let Some(inner) = &inner {
                    out.push('\n');
                    out.push_str(inner);
                }
                write_string(out, key);
                out.push(':');
                if inner.is_some() {
                    out.push(' ');
                }
                write_value(out, item, inner.as_deref());
            }
            if let Some(indent) = indent {
                out.push('\n');
                out.push_str(indent);
            }
            out.push('}');
        }
    }
}

/// A JSON string literal with JavaScript's escaping.
pub fn write_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn number_to_string(n: &Number) -> String {
    if let Some(i) = n.as_i64() {
        return i.to_string();
    }
    if let Some(u) = n.as_u64() {
        return u.to_string();
    }
    js_number(n.as_f64().unwrap_or(f64::NAN))
}

/// ECMAScript `Number.prototype.toString()` for a finite f64.
pub fn js_number(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if f == 0.0 {
        return "0".into();
    }
    let sign = if f < 0.0 { "-" } else { "" };
    // Rust's `{:e}` prints the shortest digits that round-trip, as JS does.
    let sci = format!("{:e}", f.abs());
    let (mantissa, exp) = sci.split_once('e').unwrap();
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let k = digits.len() as i32;
    let n = exp.parse::<i32>().unwrap() + 1;
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let e = n - 1;
        let exp = if e >= 0 {
            format!("e+{e}")
        } else {
            format!("e{e}")
        };
        if k == 1 {
            format!("{digits}{exp}")
        } else {
            format!("{}.{}{exp}", &digits[..1], &digits[1..])
        }
    };
    format!("{sign}{body}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pretty_matches_json_stringify() {
        let value = json!({ "a": [], "b": {}, "c": [1, { "d": "x" }], "e": null });
        assert_eq!(
            to_pretty(&value),
            "{\n  \"a\": [],\n  \"b\": {},\n  \"c\": [\n    1,\n    {\n      \"d\": \"x\"\n    }\n  ],\n  \"e\": null\n}"
        );
    }

    #[test]
    fn compact_matches_json_stringify() {
        assert_eq!(to_js_string(&json!({ "a": [1, "b"] })), "{\"a\":[1,\"b\"]}");
    }

    #[test]
    fn escapes_like_javascript() {
        assert_eq!(
            to_js_string(&json!("q\"\\\n\t\u{1}é\u{2028}")),
            "\"q\\\"\\\\\\n\\t\\u0001é\u{2028}\""
        );
    }

    #[test]
    fn whole_numbers_have_no_fraction() {
        assert_eq!(js_number(1.0), "1");
    }

    #[test]
    fn fractions_print_shortest() {
        assert_eq!(js_number(0.1), "0.1");
    }

    #[test]
    fn tiny_numbers_use_an_exponent() {
        assert_eq!(js_number(1.5e-7), "1.5e-7");
    }

    #[test]
    fn a_millionth_is_still_decimal() {
        assert_eq!(js_number(0.000001), "0.000001");
    }

    #[test]
    fn huge_numbers_use_a_signed_exponent() {
        assert_eq!(js_number(1e21), "1e+21");
    }

    #[test]
    fn large_numbers_below_1e21_print_in_full() {
        assert_eq!(js_number(123456789012345680000.0), "123456789012345680000");
    }

    #[test]
    fn integral_floats_become_integers() {
        assert_eq!(to_js_string(&number(3.0)), "3");
    }
}
