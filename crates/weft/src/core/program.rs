//! Starting other programs the same way on every platform: a harness CLI by name, or a
//! command line through the shell.

use std::process::Command;

/// A command for `name`. On Windows a bare name is looked up on PATH with PATHEXT, so
/// an npm-installed CLI (`codex.cmd`) is found the way a shell would find it.
pub fn command(name: &str) -> Command {
    Command::new(resolve(name))
}

/// A command running `line` through the shell: `/bin/sh -c`, or `cmd /C` on Windows.
pub fn shell(line: &str) -> Command {
    if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.args(["/C", line]);
        c
    } else {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", line]);
        c
    }
}

fn resolve(name: &str) -> String {
    if !cfg!(windows) {
        return name.to_string();
    }
    let has_dir = name.contains(['/', '\\']);
    let has_ext = std::path::Path::new(name).extension().is_some();
    if has_dir || has_ext {
        return name.to_string();
    }
    let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    let path = std::env::var_os("PATH").unwrap_or_default();
    find_on(name, std::env::split_paths(&path), &exts)
        .map_or_else(|| name.to_string(), |p| p.display().to_string())
}

/// The first `dir/name<ext>` that exists, trying each of `exts` (`;`-separated) in turn.
fn find_on(
    name: &str,
    dirs: impl Iterator<Item = std::path::PathBuf>,
    exts: &str,
) -> Option<std::path::PathBuf> {
    for dir in dirs {
        for ext in exts.split(';').filter(|e| !e.is_empty()) {
            let candidate = dir.join(format!("{name}{}", ext.to_ascii_lowercase()));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_found_with_the_first_matching_extension() {
        let dir = crate::core::fsx::mkdtemp(&crate::path::join2(
            &crate::core::fsx::tmpdir(),
            "weft-program-",
        ))
        .unwrap();
        std::fs::write(crate::path::join2(&dir, "codex.cmd"), "").unwrap();

        let found = find_on(
            "codex",
            [std::path::PathBuf::from(&dir)].into_iter(),
            ".EXE;.CMD",
        );
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(
            found.map(|p| p.file_name().unwrap().to_string_lossy().into_owned()),
            Some("codex.cmd".to_string())
        );
    }
}
