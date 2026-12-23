//! YAML frontmatter on Markdown files (SKILL.md, agents, commands).

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use crate::yaml::{self, YamlError};

static FM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^---\r?\n([\s\S]*?)\r?\n---\r?\n?").unwrap());

/// A Markdown document split into its frontmatter and body.
#[derive(Debug, Clone, PartialEq)]
pub struct Frontmatter {
    /// The frontmatter's value: an object for well-formed frontmatter, possibly another
    /// value for odd YAML, and an empty object when there is none.
    pub data: Value,
    pub body: String,
}

impl Frontmatter {
    /// A frontmatter field, if the frontmatter is a mapping that has it.
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.data.as_object().and_then(|m| m.get(key))
    }

    /// A field's value, if it is a non-empty string (JavaScript truthiness).
    pub fn str(&self, key: &str) -> Option<&str> {
        self.get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    }
}

pub fn parse(md: &str) -> Result<Frontmatter, YamlError> {
    let Some(caps) = FM.captures(md) else {
        return Ok(Frontmatter {
            data: Value::Object(Map::new()),
            body: md.to_string(),
        });
    };
    let parsed = yaml::parse(&caps[1])
        .or_else(|e| yaml::parse(&quote_colon_values(&caps[1])).map_err(|_| e))?;
    let data = match parsed {
        Value::Null => Value::Object(Map::new()),
        other => other,
    };
    Ok(Frontmatter {
        data,
        body: md[caps[0].len()..].to_string(),
    })
}

/// `parse`, reading frontmatter that isn't YAML as Claude Code does: it accepts
/// `argument-hint: [name] [--flag <x>]`, so the top-level `key: value` lines are taken as
/// plain strings instead of failing.
pub fn parse_lenient(md: &str) -> Frontmatter {
    if let Ok(fm) = parse(md) {
        return fm;
    }
    let caps = FM
        .captures(md)
        .expect("only a document with frontmatter fails to parse");
    let data = caps[1]
        .lines()
        .filter(|line| !line.starts_with(' '))
        .filter_map(|line| line.split_once(':'))
        .filter(|(k, _)| !k.is_empty())
        .map(|(k, v)| {
            (
                k.trim().to_string(),
                Value::from(v.trim().trim_matches('"')),
            )
        })
        .collect();
    Frontmatter {
        data: Value::Object(data),
        body: md[caps[0].len()..].to_string(),
    }
}

/// Frontmatter with each top-level plain value that holds `": "` quoted, as Claude Code
/// reads it: a description like `Use when: X, Y` loads there (its CHANGELOG, 2.1.69),
/// though strict YAML rejects it as a nested mapping.
fn quote_colon_values(text: &str) -> String {
    static PLAIN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^([A-Za-z0-9_-]+):[ \t]+([^'\x22\[{|>&*!#].*)$").unwrap());
    text.lines()
        .map(|line| match PLAIN.captures(line) {
            Some(caps) if caps[2].contains(": ") => {
                format!("{}: '{}'", &caps[1], caps[2].trim_end().replace('\'', "''"))
            }
            _ => line.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Re-emit a Markdown document with the given frontmatter and body.
pub fn render(data: &Value, body: &str) -> String {
    let text = yaml::stringify(data);
    let text = text.trim_end();
    let body = body.strip_prefix('\n').unwrap_or(body);
    format!("---\n{text}\n---\n{body}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn splits_frontmatter_from_the_body() {
        let fm = parse("---\nname: greet\ndescription: Says hi.\n---\nBody.\n").unwrap();
        assert_eq!(
            fm,
            Frontmatter {
                data: json!({ "name": "greet", "description": "Says hi." }),
                body: "Body.\n".into()
            }
        );
    }

    #[test]
    fn a_plain_value_with_a_colon_reads_as_text() {
        let fm =
            parse("---\nname: reader\ndescription: Reads books: claims, arguments\n---\nBody.\n")
                .unwrap();
        assert_eq!(
            fm.data,
            json!({ "name": "reader", "description": "Reads books: claims, arguments" })
        );
    }

    #[test]
    fn frontmatter_that_is_not_yaml_reads_as_its_key_value_lines() {
        let fm = parse_lenient(
            "---\ndescription: \"Ships it.\"\nargument-hint: [name] [--flag <x>]\n---\nBody.\n",
        );
        assert_eq!(
            fm,
            Frontmatter {
                data: json!({ "description": "Ships it.", "argument-hint": "[name] [--flag <x>]" }),
                body: "Body.\n".into()
            }
        );
    }

    #[test]
    fn a_document_without_frontmatter_has_empty_data() {
        assert_eq!(parse("Just text.\n").unwrap().data, json!({}));
    }

    #[test]
    fn renders_frontmatter_and_drops_one_leading_newline_of_the_body() {
        assert_eq!(
            render(&json!({ "name": "x" }), "\nBody.\n"),
            "---\nname: x\n---\nBody.\n"
        );
    }
}
