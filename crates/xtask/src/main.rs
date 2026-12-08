mod golden;

use std::process::ExitCode;

const USAGE: &str = "\
usage: cargo xtask golden [--update] [--cli <command>] [--variant <name>] [filter...]

  Runs the golden corpus (golden/cases/*.yaml) against a weft CLI and compares the
  result with golden/expected/. --update rewrites the expected files instead.
  --cli defaults to $WEFT_GOLDEN_CLI, else target/weft-ts (`pnpm golden` compiles it from the TypeScript CLI).
  --variant checks against `<case>.<name>.txt` where one exists: a reviewed record of
  where that CLI deliberately differs (`--update --variant` writes only those).
  A filter keeps the cases whose `<group>/<name>` contains it.";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("golden") => golden::run(&args[1..]),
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
