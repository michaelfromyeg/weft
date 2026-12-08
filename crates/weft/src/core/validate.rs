//! Static validation (spec §9.1 step 3, the `valid` badge): every referenced file
//! exists, skill and agent frontmatter is well-formed, `server.json` parses, hooks and
//! settings files match their schemas, and descriptions clear a quality bar.

use std::path::Path;

use serde_json::Value;

use crate::core::diagnostics::{Diagnostics, Error, Result};
use crate::core::loader::FetchedPlugin;
use crate::js;
use crate::kit::frontmatter;
use crate::path;
use crate::schema::defs;

pub fn validate_plugin(fb: &FetchedPlugin, diags: &mut Diagnostics) -> Result<()> {
    for (i, component) in fb.plugin.components.iter().enumerate() {
        let location = format!("components[{i}]");
        let reference = component.reference();
        let abs = path::join2(&fb.root, reference);
        let abs = Path::new(&abs);
        if !abs.exists() {
            diags.error(
                &location,
                format!("referenced path \"{reference}\" does not exist"),
            );
            continue;
        }
        match component.kind() {
            "skill" => validate_skill(fb, reference, abs, &location, diags)?,
            "mcp" => validate_mcp(fb, reference, abs, &location, diags),
            "agent" => validate_markdown(fb, reference, abs, &location, diags)?,
            "instructions" if abs.is_dir() => diags.error(
                &location,
                format!("instructions \"{reference}\" must be a Markdown file, not a directory"),
            ),
            "hook" if reference.ends_with(".json") => {
                validate_hooks_file(fb, reference, &location, diags)
            }
            "settings" => validate_settings_file(fb, reference, &location, diags),
            // command / passthrough: existence is the only static gate.
            _ => {}
        }
    }
    Ok(())
}

/// Where a file's issue is: `<component>.<kind>.<path in the file>`, or just
/// `<component>.<kind>` for an issue at the file's top level.
fn issue_location(location: &str, kind: &str, issue: &crate::schema::zod::Issue) -> String {
    match issue.dotted_path() {
        p if p.is_empty() => format!("{location}.{kind}"),
        p => format!("{location}.{kind}.{p}"),
    }
}

fn read(fb: &FetchedPlugin, rel: &str) -> Result<String> {
    fb.read_string(rel)
        .map_err(|e| Error::msg(format!("{}: {e}", path::join2(&fb.root, rel))))
}

fn validate_skill(
    fb: &FetchedPlugin,
    reference: &str,
    abs: &Path,
    location: &str,
    diags: &mut Diagnostics,
) -> Result<()> {
    if !abs.is_dir() {
        diags.error(
            location,
            format!("skill \"{reference}\" must be a directory containing SKILL.md"),
        );
        return Ok(());
    }
    if !abs.join("SKILL.md").exists() {
        diags.error(
            location,
            format!("skill \"{reference}\" is missing SKILL.md"),
        );
        return Ok(());
    }
    let skill_md = path::join2(reference, "SKILL.md");
    let at = format!("{location}.skill");
    let fm = match frontmatter::parse(&read(fb, &skill_md)?) {
        Ok(fm) => fm,
        Err(e) => {
            diags.error(
                &at,
                format!("{skill_md}: frontmatter isn't valid YAML: {}", e.0),
            );
            return Ok(());
        }
    };
    if !js::truthy(fm.get("name")) {
        diags.error(&at, "SKILL.md frontmatter is missing `name`");
    }
    check_description(&at, fm.get("description"), diags);
    Ok(())
}

fn validate_mcp(
    fb: &FetchedPlugin,
    reference: &str,
    abs: &Path,
    location: &str,
    diags: &mut Diagnostics,
) {
    if !abs.is_dir() {
        diags.error(
            location,
            format!("mcp \"{reference}\" must be a directory containing server.json"),
        );
        return;
    }
    if !abs.join("server.json").exists() {
        diags.error(
            location,
            format!("mcp \"{reference}\" is missing server.json"),
        );
        return;
    }
    let at = format!("{location}.mcp");
    let text = fb
        .read_string(&path::join2(reference, "server.json"))
        .unwrap_or_default();
    let server: Value = match crate::json::parse(&text) {
        Ok(v) => v,
        Err(e) => {
            diags.error(&at, format!("server.json is not valid JSON: {e}"));
            return;
        }
    };
    let field = |k: &str| server.as_object().and_then(|m| m.get(k));
    if !js::truthy(field("name")) {
        diags.error(&at, "server.json is missing `name`");
    }
    if !["packages", "remotes", "command"]
        .iter()
        .any(|k| js::truthy(field(k)))
    {
        diags.warn(
            &at,
            "server.json declares no `packages`, `remotes`, or `command`",
        );
    }
    if let Some(args) = field("args")
        && !args
            .as_array()
            .is_some_and(|a| a.iter().all(Value::is_string))
    {
        diags.warn(
            &at,
            "server.json `args` should be an array of strings; harnesses may ignore it",
        );
    }
    check_description(&at, field("description"), diags);
}

/// A `.json` hook is the canonical hooks format; any other hook file is copied
/// verbatim (plugin mode only).
fn validate_hooks_file(
    fb: &FetchedPlugin,
    reference: &str,
    location: &str,
    diags: &mut Diagnostics,
) {
    let text = fb.read_string(reference).unwrap_or_default();
    let raw: Value = match crate::json::parse(&text) {
        Ok(v) => v,
        Err(e) => {
            diags.error(
                &format!("{location}.hook"),
                format!("hooks file is not valid JSON: {e}"),
            );
            return;
        }
    };
    if let Err(issues) = defs::HOOKS_FILE.parse(&raw) {
        for issue in issues {
            diags.error(&issue_location(location, "hook", &issue), issue.message);
        }
    } else if raw.get("hooks").is_none() && raw.get("modules").is_none() {
        diags.error(
            &format!("{location}.hook"),
            "a hooks file declares `hooks`, `modules` (Claude Code mods), or both",
        );
    }
}

fn validate_settings_file(
    fb: &FetchedPlugin,
    reference: &str,
    location: &str,
    diags: &mut Diagnostics,
) {
    let text = fb.read_string(reference).unwrap_or_default();
    let raw = match crate::yaml::parse(&text) {
        Ok(Value::Null) => Value::Object(Default::default()),
        Ok(v) => v,
        Err(e) => {
            diags.error(
                &format!("{location}.settings"),
                format!("settings file is not valid YAML or JSON: {}", e.0),
            );
            return;
        }
    };
    if let Err(issues) = defs::SETTINGS.parse(&raw) {
        for issue in issues {
            diags.error(&issue_location(location, "settings", &issue), issue.message);
        }
    }
}

fn validate_markdown(
    fb: &FetchedPlugin,
    reference: &str,
    abs: &Path,
    location: &str,
    diags: &mut Diagnostics,
) -> Result<()> {
    if abs.is_dir() {
        // An agent as a directory: detailed checks are deferred.
        return Ok(());
    }
    let at = format!("{location}.agent");
    let fm = match frontmatter::parse(&read(fb, reference)?) {
        Ok(fm) => fm,
        Err(e) => {
            diags.error(&at, format!("frontmatter isn't valid YAML: {}", e.0));
            return Ok(());
        }
    };
    if !js::truthy(fm.get("name")) {
        diags.warn(&at, "agent frontmatter is missing `name`");
    }
    check_description(&at, fm.get("description"), diags);
    Ok(())
}

fn check_description(location: &str, description: Option<&Value>, diags: &mut Diagnostics) {
    if !js::truthy(description) {
        diags.error(
            location,
            "missing `description` (required for discovery + the tested badge)",
        );
        return;
    }
    let text = js::to_string(description.unwrap());
    if text.trim().encode_utf16().count() < 16 {
        diags.warn(
            location,
            "description is very short; harnesses route on it -- make it specific",
        );
    }
}
