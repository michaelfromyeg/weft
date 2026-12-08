//! Codex subagents, which are TOML files rather than Markdown.

fn toml_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Render a Codex subagent TOML. Multi-line instructions use a basic string.
pub fn render_agent_toml(name: &str, description: &str, instructions: &str) -> String {
    let mut lines = vec![format!("name = {}", toml_string(name))];
    if !description.is_empty() {
        lines.push(format!("description = {}", toml_string(description)));
    }
    let body = crate::js::trim(instructions);
    if !body.is_empty() {
        let escaped = body.replace('\\', "\\\\").replace("\"\"\"", "\\\"\\\"\\\"");
        lines.push(format!(
            "developer_instructions = \"\"\"\n{escaped}\n\"\"\""
        ));
    }
    format!("{}\n", lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_and_backslashes_in_the_name_are_escaped() {
        assert_eq!(
            render_agent_toml(r#"a "b" \c"#, "", ""),
            "name = \"a \\\"b\\\" \\\\c\"\n"
        );
    }

    #[test]
    fn instructions_are_trimmed_into_a_multiline_string() {
        assert_eq!(
            render_agent_toml("r", "Reviews.", "\n  Review it.\n\n"),
            "name = \"r\"\ndescription = \"Reviews.\"\ndeveloper_instructions = \"\"\"\nReview it.\n\"\"\"\n"
        );
    }

    #[test]
    fn triple_quotes_in_instructions_are_escaped() {
        assert_eq!(
            render_agent_toml("r", "", "say \"\"\" here"),
            "name = \"r\"\ndeveloper_instructions = \"\"\"\nsay \\\"\\\"\\\" here\n\"\"\"\n"
        );
    }
}
