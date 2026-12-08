//! YAML documents parsed, edited and written back by the `yaml` package's document
//! model (v2.9: `parseDocument`, `setIn(path, createNode(value))`, `deleteIn`,
//! `toString`), as weft edits harness config files. Generated documents cover block and
//! flow collections, scalar styles, anchors and comments everywhere; a quarter have no
//! edits and check the plain round trip.

use serde_json::Value;

fn path(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn matches_the_yaml_package() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/yaml-doc.json"
    ))
    .unwrap();
    let cases: Vec<Value> = serde_json::from_str(&text).unwrap();
    let mut failures = Vec::new();
    let mut unsupported = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let input = case["input"].as_str().unwrap();
        let mut doc = match weft::yaml::parse_document(input) {
            Ok(doc) => doc,
            Err(e) => {
                unsupported.push(format!("case {i}: {input:?}: {}", e.0));
                continue;
            }
        };
        let mut results = Vec::new();
        for edit in case["edits"].as_array().unwrap() {
            let result = match edit.get("set") {
                Some(p) => doc.set_in(&path(p), &edit["value"]),
                None => doc.delete_in(&path(&edit["delete"])),
            };
            results.push(result.err().map_or(Value::Null, Value::String));
        }
        let actual = weft::yaml::stringify_document(&doc);
        let expected = case["output"].as_str().unwrap();
        let mut problems = Vec::new();
        if actual != expected {
            problems.push(format!("  expected: {expected:?}\n  actual:   {actual:?}"));
        }
        if let Some(expected) = case.get("results")
            && expected != &Value::Array(results.clone())
        {
            problems.push(format!("  results: expected {expected}, got {results:?}"));
        }
        // JavaScript lists integer-like keys first; key order isn't compared.
        if let Some(expected) = case.get("value") {
            let actual = doc.to_js();
            if &actual != expected {
                problems.push(format!("  value: expected {expected}, got {actual}"));
            }
        }
        if !problems.is_empty() {
            failures.push(format!(
                "case {i}: {input:?}\n  edits: {}\n{}",
                case["edits"],
                problems.join("\n")
            ));
        }
    }
    // Tags are the one construct refused rather than edited.
    let unexpected: Vec<&String> = unsupported.iter().filter(|u| !u.contains("tags")).collect();
    assert!(
        unexpected.is_empty() && failures.is_empty(),
        "{} of {} differ, {} refused:\n{}\n{}",
        failures.len(),
        cases.len(),
        unexpected.len(),
        unexpected
            .iter()
            .take(5)
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        failures
            .iter()
            .take(8)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

mod config_doc {
    use serde_json::json;
    use weft::core::config_doc::ConfigDoc;
    use weft::kit::config::ConfigFormat;

    fn k(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    fn open(text: &str) -> ConfigDoc {
        ConfigDoc::open(ConfigFormat::Yaml, Some(text), "config.yml").unwrap()
    }

    /// The oh-my-pi edits in golden/expected/apply/existing-user-config.txt.
    #[test]
    fn apply_and_unapply_match_the_golden_case() {
        let mut doc = open("# oh-my-pi config\ntheme: dark\ntools:\n  approvalMode: yolo\n");
        let patterns = [
            json!({ "match": "git push", "approval": "prompt" }),
            json!({ "match": "git push *", "approval": "prompt" }),
            json!({ "match": "git diff", "approval": "allow" }),
            json!({ "match": "git diff *", "approval": "allow" }),
        ];
        doc.set(&k(&["tools", "approvalMode"]), json!("write"))
            .unwrap();
        for p in &patterns {
            doc.add_element(&k(&["bash", "patterns"]), p.clone())
                .unwrap();
        }
        doc.set(
            &k(&["tools", "approval", "mcp__github_get_issue"]),
            json!("allow"),
        )
        .unwrap();
        doc.set(
            &k(&["modelRoles", "default"]),
            json!("anthropic/claude-opus-5-5"),
        )
        .unwrap();
        doc.set(&k(&["defaultThinkingLevel"]), json!("high"))
            .unwrap();
        assert_eq!(
            doc.serialize(),
            "# oh-my-pi config\ntheme: dark\ntools:\n  approvalMode: write\n  approval:\n    mcp__github_get_issue: allow\nbash:\n  patterns:\n    - match: git push\n      approval: prompt\n    - match: git push *\n      approval: prompt\n    - match: git diff\n      approval: allow\n    - match: git diff *\n      approval: allow\nmodelRoles:\n  default: anthropic/claude-opus-5-5\ndefaultThinkingLevel: high\n"
        );

        let mut doc = open(&doc.serialize());
        doc.unset(&k(&["tools", "approvalMode"])).unwrap();
        for p in &patterns {
            doc.remove_element(&k(&["bash", "patterns"]), p).unwrap();
        }
        doc.unset(&k(&["tools", "approval", "mcp__github_get_issue"]))
            .unwrap();
        doc.unset(&k(&["modelRoles", "default"])).unwrap();
        doc.unset(&k(&["defaultThinkingLevel"])).unwrap();
        assert_eq!(
            doc.serialize(),
            "# oh-my-pi config\ntheme: dark\ntools:\n  approval: {}\nbash: {}\nmodelRoles: {}\n"
        );
    }

    #[test]
    fn comments_and_styles_outside_the_edit_are_kept() {
        let mut doc = open("a: 'x' # mine\n\n# about b\nb: 0x1F\n");
        doc.set(&k(&["c"]), json!(1.5)).unwrap();
        assert_eq!(
            doc.serialize(),
            "a: 'x' # mine\n\n# about b\nb: 0x1f\nc: 1.5\n"
        );
    }

    #[test]
    fn an_emptied_document_is_written_as_nothing() {
        let mut doc = open("# only\na: 1\n");
        doc.unset(&k(&["a"])).unwrap();
        assert_eq!(doc.serialize(), "");
    }

    #[test]
    fn setting_through_a_scalar_fails_as_the_package_does() {
        let mut doc = open("a: 1\n");
        let err = doc.set(&k(&["a", "b"]), json!(true)).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Expected YAML collection at a. Remaining path: b"
        );
    }

    #[test]
    fn removing_an_anchor_that_an_alias_uses_fails() {
        let mut doc = open("a: &x 1\nb: *x\n");
        let err = doc.unset(&k(&["a"])).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Unresolved alias (the anchor must be set before the alias): x"
        );
    }

    #[test]
    fn a_tagged_file_is_refused_rather_than_rewritten() {
        let err = ConfigDoc::open(ConfigFormat::Yaml, Some("a: !!str 1\n"), "config.yml")
            .err()
            .unwrap();
        assert_eq!(
            err.to_string(),
            "config.yml: weft can't edit YAML that uses tags"
        );
    }
}
