use super::*;
use serde_json::json;

#[test]
fn writes_a_block_mapping() {
    assert_eq!(
        stringify(&json!({ "name": "greet", "tags": ["a", "b"], "owner": { "name": "Me" } })),
        "name: greet\ntags:\n  - a\n  - b\nowner:\n  name: Me\n"
    );
}

#[test]
fn writes_empty_collections_in_flow_style() {
    assert_eq!(stringify(&json!({ "a": [], "b": {} })), "a: []\nb: {}\n");
}

#[test]
fn quotes_strings_that_would_read_back_as_other_types() {
    assert_eq!(
        stringify(&json!({ "version": "1.0", "on": "true", "n": "null", "x": "0x1f" })),
        "version: \"1.0\"\non: \"true\"\nn: \"null\"\nx: \"0x1f\"\n"
    );
}

#[test]
fn quotes_strings_with_indicators() {
    assert_eq!(
        stringify(&json!({ "a": "- dash", "b": "key: value", "c": "#hash", "d": "say \"hi\"" })),
        "a: \"- dash\"\nb: \"key: value\"\nc: \"#hash\"\nd: say \"hi\"\n"
    );
}

#[test]
fn folds_long_plain_strings_at_80_columns() {
    let long = "word ".repeat(30).trim_end().to_string();
    assert_eq!(
        stringify(&json!({ "description": long })),
        "description: word word word word word word word word word word word word word\n  word word word word word word word word word word word word word word word\n  word word\n"
    );
}

#[test]
fn writes_multiline_strings_as_literal_blocks() {
    assert_eq!(
        stringify(&json!({ "body": "line one\nline two\n" })),
        "body: |\n  line one\n  line two\n"
    );
}

#[test]
fn strips_the_final_newline_with_a_chomping_indicator() {
    assert_eq!(
        stringify(&json!({ "body": "a\nb" })),
        "body: |-\n  a\n  b\n"
    );
}

#[test]
fn a_map_of_only_nulls_keeps_its_values() {
    assert_eq!(
        stringify(&json!({ "a": null, "b": null })),
        "a: null\nb: null\n"
    );
}

#[test]
fn numbers_and_booleans_print_plainly() {
    assert_eq!(
        stringify(&json!({ "n": 1.5, "i": 3, "t": true, "z": null, "k": "v" })),
        "n: 1.5\ni: 3\nt: true\nz: null\nk: v\n"
    );
}
