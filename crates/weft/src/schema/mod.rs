//! weft's data model: `weft.yaml`, `marketplace.yaml`, `weft.lock`, `cases.yaml`,
//! `hooks.json` and settings files, read from YAML 1.2 or JSON5 and validated with
//! zod's semantics.

pub mod defs;
pub mod jsonschema;
pub mod zod;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub use defs::{COMPONENT_KINDS, TARGETS};
use zod::{Issue, Schema};

/// A validation problem: where (`components[1].mcp`, `owner.namespace`) and what.
#[derive(Debug, Clone, PartialEq)]
pub struct ParseIssue {
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Owner {
    pub name: String,
    pub namespace: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigVar {
    pub env: String,
    pub secret: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Dependency {
    pub plugin: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub components: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Trust {
    pub sign: bool,
    pub scan: Vec<String>,
}

/// `weft.yaml`, the one file an author writes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Plugin {
    pub name: String,
    pub version: String,
    pub owner: Owner,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weft_min_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub targets: Option<Vec<String>>,
    pub components: Vec<Component>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depends: Option<Vec<Dependency>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trust: Option<Trust>,
    /// A harness's own manifest fields, by target, passed through for that harness.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native: Option<serde_json::Map<String, serde_json::Value>>,
}

impl Plugin {
    /// The manifest fields passed through for `target`.
    pub fn native_fields(&self, target: &str) -> serde_json::Map<String, serde_json::Value> {
        self.native
            .as_ref()
            .and_then(|n| n.get(target))
            .and_then(serde_json::Value::as_object)
            .cloned()
            .unwrap_or_default()
    }

    /// The version `target`'s catalog lists: the one its plugin manifest carries once
    /// `native` is merged in. A harness reads the catalog's when the manifest has none,
    /// so a version `native` removes has to be gone from both.
    pub fn catalog_version(&self, target: &str) -> Option<String> {
        match self.native_fields(target).get("version") {
            Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(version)) => Some(version.clone()),
            _ => Some(self.version.clone()),
        }
    }

    /// `{namespace}/{name}`.
    pub fn id(&self) -> String {
        format!("{}/{}", self.owner.namespace, self.name)
    }
}

/// One component, kept as the validated object (in its key order) since every kind
/// has a different shape; the accessors read what a caller needs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Component(pub Map<String, Value>);

impl Component {
    /// The component kind, named by the one kind key present.
    pub fn kind(&self) -> &'static str {
        COMPONENT_KINDS
            .iter()
            .find(|k| self.0.contains_key(**k))
            .expect("a validated component has a kind key")
    }

    /// The path (skill dir, mcp dir, hook file, ...) this component points at.
    pub fn reference(&self) -> &str {
        self.str(self.kind()).unwrap_or_default()
    }

    /// A copy pointing at `reference` instead (e.g. after vendoring a dependency).
    pub fn with_ref(&self, reference: &str) -> Component {
        let mut map = self.0.clone();
        map.insert(
            self.kind().to_string(),
            Value::String(reference.to_string()),
        );
        Component(map)
    }

    pub fn str(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(Value::as_str)
    }

    pub fn bool(&self, key: &str) -> Option<bool> {
        self.0.get(key).and_then(Value::as_bool)
    }

    /// The keys this component sets natively for `target` (`native.<target>`), if any.
    pub fn native_for(&self, target: &str) -> Option<&Map<String, Value>> {
        self.0
            .get("native")?
            .get(target)?
            .as_object()
            .filter(|m| !m.is_empty())
    }

    /// The projects this component is limited to (`projects`), as written.
    pub fn projects(&self) -> Option<Vec<String>> {
        let list = self.0.get("projects")?.as_array()?;
        Some(
            list.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect(),
        )
    }

    /// Whether this component is for `target`: a passthrough's `target` (one or a list)
    /// names it, or its own `targets` do. Without either, it is for every harness.
    pub fn is_for(&self, target: &str) -> bool {
        if self.kind() == "passthrough" {
            match self.0.get("target") {
                Some(Value::String(only)) => return only == target,
                Some(Value::Array(list)) => return list.iter().any(|t| t == target),
                _ => {}
            }
        }
        match self.0.get("targets").and_then(Value::as_array) {
            Some(list) if !list.is_empty() => list.iter().any(|t| t == target),
            _ => true,
        }
    }

    /// The leaf name in `{namespace}/{plugin}:{leaf}`: the basename of the path, minus
    /// a known extension. Nested instructions keep their directory, since many share a
    /// file name; so do plugin files and the files hooks run (`hooks/guard.sh`), which
    /// are placed at their own path and often share a name with the hooks file or each
    /// other.
    pub fn leaf_name(&self) -> String {
        let reference = self.reference();
        if !self.instructions_dir().is_empty() {
            return strip_suffix_ci(reference, ".md").to_string();
        }
        if self.kind() == "file" || (self.kind() == "hook" && !reference.ends_with(".json")) {
            return crate::path::normalize(reference.trim_end_matches('/'));
        }
        let base = reference
            .split('/')
            .rfind(|s| !s.is_empty())
            .unwrap_or(reference);
        for ext in [
            ".md", ".json", ".toml", ".yaml", ".yml", ".ts", ".js", ".sh",
        ] {
            let stripped = strip_suffix_ci(base, ext);
            if stripped.len() != base.len() {
                return stripped.to_string();
            }
        }
        base.to_string()
    }

    /// The project directory a nested instructions file applies to, or "".
    pub fn instructions_dir(&self) -> String {
        if self.kind() != "instructions" || self.bool("nested") != Some(true) {
            return String::new();
        }
        let reference = self.reference();
        match reference.rfind('/') {
            Some(i) => reference[..i].to_string(),
            None => String::new(),
        }
    }

    /// Declared config values (MCP servers only).
    pub fn config(&self) -> Vec<ConfigVar> {
        self.0
            .get("config")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default()
    }
}

fn strip_suffix_ci<'a>(s: &'a str, suffix: &str) -> &'a str {
    if s.len() >= suffix.len() && s[s.len() - suffix.len()..].eq_ignore_ascii_case(suffix) {
        &s[..s.len() - suffix.len()]
    } else {
        s
    }
}

/// `{namespace}/{plugin}:{leaf}`.
pub fn fqid(namespace: &str, plugin: &str, leaf: &str) -> String {
    format!("{namespace}/{plugin}:{leaf}")
}

/// Which kind a raw component is, from the one kind key it has.
pub fn detect_component_kind(raw: &Value) -> Result<&'static str, String> {
    let Some(map) = raw.as_object() else {
        // Arrays are objects to JavaScript, so they have no kind key rather than not
        // being an object.
        if raw.is_array() {
            return Err(no_kind_key());
        }
        return Err("component must be an object".into());
    };
    let present: Vec<&'static str> = COMPONENT_KINDS
        .iter()
        .copied()
        .filter(|k| map.contains_key(*k))
        .collect();
    match present.as_slice() {
        [] => Err(no_kind_key()),
        [one] => Ok(one),
        many => Err(format!(
            "component has conflicting kind keys: {}",
            many.join(", ")
        )),
    }
}

fn no_kind_key() -> String {
    format!(
        "component has no kind key (one of: {})",
        COMPONENT_KINDS.join(", ")
    )
}

/// Read manifest text into a plain value: JSON5 for `*.json5`, otherwise YAML 1.2
/// (core schema, duplicate keys rejected).
pub fn parse_document(text: &str, filename: &str) -> Result<Value, String> {
    if filename.to_ascii_lowercase().ends_with(".json5") {
        json5::from_str::<Value>(text)
            .map(crate::js::with_js_key_order)
            .map_err(|e| e.to_string())
    } else {
        crate::yaml::parse(text).map_err(|e| e.0)
    }
}

fn to_parse_issues(issues: Vec<Issue>) -> Vec<ParseIssue> {
    issues
        .into_iter()
        .map(|i| ParseIssue {
            path: i.bracket_path(),
            message: i.message,
        })
        .collect()
}

/// Validate an already-parsed value against a schema.
pub fn validate(schema: &Schema, raw: &Value) -> Result<Value, Vec<ParseIssue>> {
    schema.parse(raw).map_err(to_parse_issues)
}

/// Read manifest text and validate it against a schema.
pub fn load_manifest(
    schema: &Schema,
    text: &str,
    filename: &str,
) -> Result<Value, Vec<ParseIssue>> {
    let raw = parse_document(text, filename).map_err(parse_error)?;
    validate(schema, &raw)
}

fn parse_error(message: String) -> Vec<ParseIssue> {
    vec![ParseIssue {
        path: String::new(),
        message: format!("parse error: {message}"),
    }]
}

/// Read and validate a plugin. Each component is first checked against its own kind,
/// so a malformed one reports `components[2].mcp` rather than a vague union error.
pub fn load_plugin(text: &str, filename: &str) -> Result<Plugin, Vec<ParseIssue>> {
    let raw = parse_document(text, filename).map_err(parse_error)?;
    parse_plugin(&raw)
}

pub fn parse_plugin(raw: &Value) -> Result<Plugin, Vec<ParseIssue>> {
    let mut issues = Vec::new();
    if let Some(components) = raw.get("components").and_then(Value::as_array)
        && raw.is_object()
    {
        for (i, c) in components.iter().enumerate() {
            match detect_component_kind(c) {
                Err(message) => issues.push(ParseIssue {
                    path: format!("components[{i}]"),
                    message,
                }),
                Ok(kind) => {
                    if let Err(errs) = defs::component_kind(kind).parse(c) {
                        for e in errs {
                            issues.push(ParseIssue {
                                path: match e.bracket_path() {
                                    p if p.is_empty() => format!("components[{i}]"),
                                    p => format!("components[{i}].{p}"),
                                },
                                message: e.message,
                            });
                        }
                    }
                }
            }
        }
    }
    match defs::PLUGIN.parse(raw) {
        Ok(value) if issues.is_empty() => {
            Ok(serde_json::from_value(value).expect("a validated plugin deserializes"))
        }
        Ok(_) => Err(issues),
        Err(errs) => {
            for e in errs {
                // The per-component pass already said precisely what is wrong.
                let in_components =
                    matches!(e.path.first(), Some(zod::Seg::Key(k)) if k == "components");
                if !issues.is_empty() && in_components {
                    continue;
                }
                issues.push(ParseIssue {
                    path: e.bracket_path(),
                    message: e.message,
                });
            }
            Err(issues)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn plugin_issues(yaml: &str) -> Vec<String> {
        load_plugin(yaml, "weft.yaml")
            .unwrap_err()
            .into_iter()
            .map(|i| format!("{}: {}", i.path, i.message))
            .collect()
    }

    #[test]
    fn reports_component_problems_by_kind_then_plugin_problems() {
        assert_eq!(
            plugin_issues(
                "name: Not_Kebab\nversion: 1.10\nowner: { name: Me, namespace: acme }\ncomponents:\n  - skill: a\n    mcp: b\n  - widget: x\n  - skill: c\n    unknown: true\n"
            ),
            [
                "components[0]: component has conflicting kind keys: skill, mcp",
                "components[1]: component has no kind key (one of: skill, mcp, agent, hook, command, instructions, settings, passthrough, file)",
                "components[2]: Unrecognized key: \"unknown\"",
                "name: plugin name must be kebab-case",
                "version: Invalid input: expected string, received number",
                "owner.namespace: namespace must be reverse-DNS, e.g. com.acme",
            ]
        );
    }

    #[test]
    fn applies_defaults_to_config_vars() {
        let plugin = load_plugin(
            "name: p\nversion: '1'\nowner: { name: Me, namespace: com.me }\ncomponents:\n  - mcp: mcp/x\n    config: [{ env: KEY }]\n",
            "weft.yaml",
        )
        .unwrap();
        assert_eq!(
            plugin.components[0].config(),
            [ConfigVar {
                env: "KEY".into(),
                secret: false,
                prompt: None,
                default: None,
                required: true
            }]
        );
    }

    #[test]
    fn reads_json5_manifests() {
        let plugin = load_plugin(
            "{ name: 'p', version: '1', owner: { name: 'Me', namespace: 'com.me' }, components: [], }",
            "weft.json5",
        )
        .unwrap();
        assert_eq!(plugin.id(), "com.me/p");
    }

    #[test]
    fn a_component_with_targets_is_for_only_those() {
        let c = Component(
            json!({ "skill": "s", "targets": ["claude"] })
                .as_object()
                .unwrap()
                .clone(),
        );
        assert_eq!((c.is_for("claude"), c.is_for("codex")), (true, false));
    }

    #[test]
    fn a_component_with_empty_targets_is_for_every_harness() {
        let c = Component(
            json!({ "skill": "s", "targets": [] })
                .as_object()
                .unwrap()
                .clone(),
        );
        assert!(c.is_for("codex"));
    }

    #[test]
    fn a_passthrough_is_for_the_targets_it_lists() {
        let c = Component(
            json!({ "passthrough": "p", "target": ["claude", "cursor"] })
                .as_object()
                .unwrap()
                .clone(),
        );
        assert_eq!((c.is_for("cursor"), c.is_for("codex")), (true, false));
    }

    #[test]
    fn a_hook_script_keeps_its_path_as_its_leaf() {
        let c = Component(
            json!({ "hook": "hooks/hooks.sh" })
                .as_object()
                .unwrap()
                .clone(),
        );
        assert_eq!(c.leaf_name(), "hooks/hooks.sh");
    }

    #[test]
    fn leaf_names_drop_known_extensions() {
        let c = Component(
            json!({ "agent": "agents/reviewer.MD" })
                .as_object()
                .unwrap()
                .clone(),
        );
        assert_eq!(c.leaf_name(), "reviewer");
    }

    #[test]
    fn nested_instructions_keep_their_directory_in_the_leaf() {
        let c = Component(
            json!({ "instructions": "frontend/AGENTS.md", "nested": true })
                .as_object()
                .unwrap()
                .clone(),
        );
        assert_eq!(c.leaf_name(), "frontend/AGENTS");
    }

    #[test]
    fn a_parse_error_is_one_issue() {
        assert_eq!(
            plugin_issues("name: dup\nname: dup2\n"),
            [
                ": parse error: Map keys must be unique at line 2, column 1:\n\nname: dup\nname: dup2\n^\n"
            ]
        );
    }
}
