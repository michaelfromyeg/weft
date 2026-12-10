//! The compile pipeline, placement, the lockfile and the apply engine.

pub mod api;
pub mod apply;
pub mod compile;
pub mod config_doc;
pub mod deps;
pub mod diagnostics;
pub mod fsx;
pub mod globs;
pub mod harness;
pub mod import;
pub mod install;
pub mod loader;
pub mod lockfile;
pub mod marketplace;
pub mod namespace;
pub mod place;
pub mod program;
pub mod resolve;
pub mod secrets;
pub mod sign;
pub mod validate;
pub mod version;

/// The user's home directory (`$HOME`), as Node's `os.homedir()` reads it.
pub fn home() -> String {
    // Windows sets USERPROFILE; HOME is usually unset there.
    let var = if cfg!(windows) && std::env::var_os("HOME").is_none() {
        "USERPROFILE"
    } else {
        "HOME"
    };
    std::env::var(var).map_or_else(|_| "/".into(), |h| crate::path::from_os(&h))
}

/// Expand a leading `~` to the home directory.
pub fn expand_tilde(p: &str) -> String {
    if p == "~" {
        return home();
    }
    match p.strip_prefix("~/") {
        Some(rest) => crate::path::join2(&home(), rest),
        None => p.to_string(),
    }
}
