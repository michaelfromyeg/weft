//! The published JSON Schemas, as zod's `toJSONSchema` wrote them for weft 1.6.0.

#[test]
fn matches_the_published_schemas() {
    for (name, schema) in weft::schema::jsonschema::all() {
        let file = format!(
            "{}/tests/data/schemas/{}.schema.json",
            env!("CARGO_MANIFEST_DIR"),
            name.replace('.', "-")
        );
        let expected = std::fs::read_to_string(&file).unwrap();
        assert_eq!(weft::json::to_pretty_file(&schema), expected, "{name}");
    }
}
