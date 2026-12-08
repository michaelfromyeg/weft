//! YAML output recorded from the `yaml` package (v2.9) for 1500 generated values,
//! including strings that need quoting, folding and block scalars.

#[test]
fn matches_the_yaml_package() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/yaml-stringify.json"
    ))
    .unwrap();
    let cases: Vec<serde_json::Value> = serde_json::from_str(&text).unwrap();
    let mut failures = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let expected = case["output"].as_str().unwrap();
        let actual = weft::yaml::stringify(&case["input"]);
        if actual != expected {
            failures.push(format!(
                "case {i}: {}\n--- expected\n{expected}--- actual\n{actual}",
                serde_json::to_string(&case["input"]).unwrap()
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} differ; first:\n{}",
        failures.len(),
        cases.len(),
        failures.first().map_or("", |s| s.as_str())
    );
}
