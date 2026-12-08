//! YAML parsed by the `yaml` package (v2.9, `version: "1.2", schema: "core", strict:
//! true`) for generated and hand-written documents, compared as JavaScript would
//! serialize them, plus which documents are rejected.

#[test]
fn matches_the_yaml_package() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/yaml-parse.json"
    ))
    .unwrap();
    let cases: Vec<serde_json::Value> = serde_json::from_str(&text).unwrap();
    let mut failures = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let input = case["input"].as_str().unwrap();
        let actual = weft::yaml::parse(input);
        let expected_error = case.get("error").is_some();
        let ok = match (&actual, expected_error) {
            (Err(_), true) => true,
            (Ok(v), false) => weft::json::to_js_string(v) == weft::json::to_js_string(&case["ok"]),
            _ => false,
        };
        if !ok {
            failures.push(format!(
                "case {i}: {input:?}\n  expected: {}\n  actual: {:?}",
                if expected_error {
                    "an error".to_string()
                } else {
                    weft::json::to_js_string(&case["ok"])
                },
                actual.map(|v| weft::json::to_js_string(&v))
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} differ:\n{}",
        failures.len(),
        cases.len(),
        failures
            .iter()
            .take(15)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
