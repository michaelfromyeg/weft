mod golden;

use std::process::ExitCode;

const USAGE: &str = "\
usage: cargo xtask schemas
       cargo xtask golden [--update] [--cli <command>] [filter...]

  schemas writes the JSON Schemas into npm/weft-schema/dist/schemas for publishing.

  golden runs the golden corpus (golden/cases/*.yaml) against a weft CLI and compares the
  result with golden/expected/. --update rewrites the expected files instead.
  --cli defaults to $WEFT_GOLDEN_CLI, else target/debug/weft (build it first).
  A filter keeps the cases whose `<group>/<name>` contains it.";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("golden") => golden::run(&args[1..]),
        Some("schemas") => schemas(),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::from(2)
        }
    }
}

/// Write each manifest's JSON Schema where the schemas-only npm package serves them.
fn schemas() -> anyhow::Result<bool> {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../npm/weft-schema/dist/schemas");
    std::fs::create_dir_all(&dir)?;
    for (name, schema) in weft::schema::jsonschema::all() {
        let file = dir.join(format!("{}.schema.json", name.replace('.', "-")));
        std::fs::write(&file, weft::json::to_pretty_file(&schema))?;
        eprintln!("wrote {}", file.display());
    }
    Ok(true)
}
