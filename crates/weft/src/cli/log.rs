//! The CLI's single output funnel. Verbosity comes from flags anywhere on the command
//! line: `--quiet`/`-q` (errors only), `--verbose`/`-v` (debug lines too) and `--json`
//! (machine-readable results through `data`, human lines suppressed).

use std::sync::OnceLock;

use serde_json::Value;

#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Level {
    Error,
    Warn,
    Info,
    Debug,
}

struct Config {
    json: bool,
    threshold: Level,
}

static CONFIG: OnceLock<Config> = OnceLock::new();

fn config() -> &'static Config {
    CONFIG.get_or_init(|| {
        let args: Vec<String> = std::env::args().collect();
        let has = |flag: &str| args.iter().any(|a| a == flag);
        let json = has("--json");
        let threshold = if json || has("--quiet") || has("-q") {
            Level::Error
        } else if has("--verbose") || has("-v") {
            Level::Debug
        } else {
            Level::Info
        };
        Config { json, threshold }
    })
}

fn emit(level: Level, message: &str) {
    if level > config().threshold {
        return;
    }
    if level <= Level::Warn {
        eprintln!("{message}");
    } else {
        println!("{message}");
    }
}

pub fn error(message: &str) {
    emit(Level::Error, message);
}

pub fn warn(message: &str) {
    emit(Level::Warn, message);
}

pub fn info(message: &str) {
    emit(Level::Info, message);
}

pub fn debug(message: &str) {
    emit(Level::Debug, message);
}

/// A structured result, printed only with `--json`.
pub fn data(value: &Value) {
    if config().json {
        println!("{}", crate::json::to_js_string(value));
    }
}
