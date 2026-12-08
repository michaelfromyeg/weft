//! `weft init`: a minimal, valid plugin (weft.yaml and one sample skill).

use std::fs;
use std::sync::LazyLock;

use regex::Regex;

use crate::core::diagnostics::{Error, Result};
use crate::path;

pub struct Scaffolded {
    pub dir: String,
    pub name: String,
    pub files: Vec<String>,
}

fn kebab(s: &str) -> String {
    static NON_KEBAB: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9-]+").unwrap());
    let lower = s.to_lowercase();
    let replaced = NON_KEBAB.replace_all(&lower, "-");
    let trimmed = replaced.trim_matches('-');
    if trimmed.is_empty() {
        "my-plugin".into()
    } else {
        trimmed.into()
    }
}

/// Never clobbers an existing plugin.
pub fn scaffold(dir: &str, name: Option<&str>, namespace: Option<&str>) -> Result<Scaffolded> {
    let dir = path::resolve1(dir);
    let io = |e: std::io::Error| Error::msg(e.to_string());
    fs::create_dir_all(&dir).map_err(io)?;
    let manifest_path = path::join2(&dir, "weft.yaml");
    if std::path::Path::new(&manifest_path).exists() {
        return Err(Error::msg(format!(
            "a plugin already exists at {manifest_path}"
        )));
    }
    let name = kebab(
        name.map_or_else(|| path::basename(&dir), String::from)
            .as_str(),
    );
    let namespace = namespace.unwrap_or("com.example");
    let weft_yaml = format!(
        "name: {name}\nversion: 0.1.0\nowner:\n  name: Your Name\n  namespace: {namespace}\ndescription: A Weft plugin.\ncomponents:\n  - skill: skills/hello\n"
    );
    fs::write(&manifest_path, weft_yaml).map_err(io)?;
    let skill_dir = path::join(&[&dir, "skills", "hello"]);
    fs::create_dir_all(&skill_dir).map_err(io)?;
    let skill_path = path::join2(&skill_dir, "SKILL.md");
    fs::write(
        &skill_path,
        "---\nname: hello\ndescription: Greet the user and explain what this skill does.\n---\n\nWhen invoked, greet the user warmly and summarize the task at hand.\n",
    )
    .map_err(io)?;
    let files = vec![
        path::relative(&dir, &manifest_path),
        path::relative(&dir, &skill_path),
    ];
    Ok(Scaffolded { dir, name, files })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kebab_cases_a_display_name() {
        assert_eq!(kebab("My Plugin!"), "my-plugin");
    }

    #[test]
    fn kebab_falls_back_when_nothing_is_left() {
        assert_eq!(kebab("!!!"), "my-plugin");
    }
}
