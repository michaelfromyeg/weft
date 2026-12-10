//! Manifests (valid ones and random mutations of them) validated by weft 1.x's zod
//! schemas in TypeScript (zod 4.4.3, English messages): the parsed value, or every
//! issue with its path and message, must match. 1.x printed a component's top-level
//! issue as `components[0].: ...`; the recording is normalized to `components[0]: ...`.
//! A hooks file's `hooks` became optional (a mod's hooks file may list only `modules`),
//! so the recording no longer expects an issue for a missing `hooks`; likewise a
//! marketplace entry's `plugin` (a `native` entry has none; loading checks for one).
//! The `file` component kind is newer than the recording, so it joins the kind list.
//! A passthrough's `target` may also be a list, so a `target` that is neither a string
//! nor a list is the union's "Invalid input" (a string still lists the harnesses).
//! A record keyed by harness (`model`, `passthrough`, `native`) names the harnesses for
//! an unknown key, where zod said "Invalid key in record".

use weft::schema::{self, defs};

#[test]
fn matches_the_zod_schemas() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/zod.json"))
        .unwrap();
    let cases: Vec<serde_json::Value> = serde_json::from_str(&text).unwrap();
    let mut failures = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let input = &case["input"];
        let result: Result<serde_json::Value, Vec<schema::ParseIssue>> =
            match case["schema"].as_str().unwrap() {
                "plugin" => schema::parse_plugin(input).map(|p| serde_json::to_value(p).unwrap()),
                "settings" => schema::validate(&defs::SETTINGS, input),
                "hooks" => schema::validate(&defs::HOOKS_FILE, input),
                "marketplace" => schema::validate(&defs::MARKETPLACE, input),
                "lockfile" => schema::validate(&defs::LOCKFILE, input),
                "evals" => schema::validate(&defs::EVAL_FILE, input),
                "index" => schema::validate(&defs::INDEX_FILE, input),
                other => panic!("unknown schema {other}"),
            };
        let actual = match result {
            Ok(v) => format!("ok {}", weft::json::to_js_string(&v)),
            Err(issues) => format!(
                "issues {:?}",
                issues
                    .iter()
                    .map(|i| format!("{}: {}", i.path, i.message))
                    .collect::<Vec<_>>()
            ),
        };
        let expected = match case.get("ok") {
            Some(v) => format!("ok {}", weft::json::to_js_string(v)),
            None => format!(
                "issues {:?}",
                case["issues"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_string())
                    .collect::<Vec<_>>()
            ),
        };
        if actual != expected {
            failures.push(format!(
                "case {i} ({}): {}\n  expected: {expected}\n  actual:   {actual}",
                case["schema"],
                weft::json::to_js_string(input)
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
            .take(12)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
