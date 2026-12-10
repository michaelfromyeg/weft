//! Path strings with Node's POSIX `path` semantics. weft prints and records paths (in
//! lockfiles, ledgers, messages), so they are joined and normalized exactly as Node's
//! `path.join`, `path.resolve` and `path.relative` would.
//!
//! On Windows, paths are kept with forward slashes (`C:/Users/me/x`): a backslash is
//! read as `/`, and a path's root is a drive (`C:/`) or `/`. Each function's `*_as`
//! variant takes the platform, so the Windows rules are tested everywhere.

const WINDOWS: bool = cfg!(windows);

/// The length of `p`'s root: `/`, or on Windows also a drive (`C:/`); 0 when relative.
fn root_len(p: &str, windows: bool) -> usize {
    let b = p.as_bytes();
    if windows && b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/' {
        return 3;
    }
    usize::from(p.starts_with('/'))
}

/// `p` with Windows separators as `/`.
fn slashes(p: &str, windows: bool) -> std::borrow::Cow<'_, str> {
    if windows && p.contains('\\') {
        p.replace('\\', "/").into()
    } else {
        p.into()
    }
}

/// `path.normalize`.
pub fn normalize(p: &str) -> String {
    normalize_as(p, WINDOWS)
}

fn normalize_as(p: &str, windows: bool) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let p = slashes(p, windows);
    let root = &p[..root_len(&p, windows)];
    let p = &p[root.len()..];
    let absolute = !root.is_empty();
    let trailing = p.ends_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|l| *l != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            s => parts.push(s),
        }
    }
    let mut out = parts.join("/");
    if out.is_empty() && !absolute {
        out.push('.');
    }
    if trailing && !out.is_empty() {
        out.push('/');
    }
    if absolute {
        let root = root.trim_end_matches('/');
        format!("{root}/{out}")
    } else {
        out
    }
}

/// `path.join(...parts)`.
pub fn join<S: AsRef<str>>(parts: &[S]) -> String {
    let joined: Vec<&str> = parts
        .iter()
        .map(|p| p.as_ref())
        .filter(|p| !p.is_empty())
        .collect();
    if joined.is_empty() {
        return ".".into();
    }
    normalize(&joined.join("/"))
}

/// Shorthand for joining two paths.
pub fn join2(a: &str, b: &str) -> String {
    join(&[a, b])
}

pub fn is_absolute(p: &str) -> bool {
    root_len(&slashes(p, WINDOWS), WINDOWS) > 0
}

/// `path.resolve(...parts)` against the process's working directory.
pub fn resolve<S: AsRef<str>>(parts: &[S]) -> String {
    let mut acc = String::new();
    for p in parts.iter().rev() {
        let p = p.as_ref();
        if p.is_empty() {
            continue;
        }
        acc = if acc.is_empty() {
            p.to_string()
        } else {
            format!("{p}/{acc}")
        };
        if is_absolute(p) {
            break;
        }
    }
    if !is_absolute(&acc) {
        let cwd = cwd();
        acc = if acc.is_empty() {
            cwd
        } else {
            format!("{cwd}/{acc}")
        };
    }
    let n = normalize(&acc);
    if n.len() > 1 && n.ends_with('/') {
        n[..n.len() - 1].to_string()
    } else {
        n
    }
}

/// Shorthand for resolving one path.
pub fn resolve1(p: &str) -> String {
    resolve(&[p])
}

/// The process's working directory, as Node's `process.cwd()` reports it (with `/`
/// separators on Windows).
pub fn cwd() -> String {
    std::env::current_dir()
        .map(|p| from_os(&p.display().to_string()))
        .unwrap_or_else(|_| "/".into())
}

/// A path the OS gave weft (a working directory, a home, a temp dir) in weft's form.
pub fn from_os(p: &str) -> String {
    slashes(p, WINDOWS).into_owned()
}

/// `path.relative(from, to)`.
pub fn relative(from: &str, to: &str) -> String {
    let from = resolve1(from);
    let to = resolve1(to);
    if from == to {
        return String::new();
    }
    // On different drives there's no relative path, as in Node's win32 `relative`.
    if from[..root_len(&from, WINDOWS)] != to[..root_len(&to, WINDOWS)] {
        return to;
    }
    let f: Vec<&str> = from.split('/').filter(|s| !s.is_empty()).collect();
    let t: Vec<&str> = to.split('/').filter(|s| !s.is_empty()).collect();
    let common = f.iter().zip(&t).take_while(|(a, b)| a == b).count();
    let mut out: Vec<&str> = vec![".."; f.len() - common];
    out.extend(&t[common..]);
    out.join("/")
}

/// `path.dirname`.
pub fn dirname(p: &str) -> String {
    dirname_as(p, WINDOWS)
}

fn dirname_as(p: &str, windows: bool) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let p = slashes(p, windows);
    let root = &p[..root_len(&p, windows)];
    let trimmed = p.trim_end_matches('/');
    if trimmed.len() <= root.trim_end_matches('/').len() {
        return root.to_string();
    }
    match trimmed.rfind('/') {
        None => ".".into(),
        Some(i) if i < root.len() => root.to_string(),
        Some(i) => match trimmed[..i].trim_end_matches('/') {
            "" => "/".into(),
            dir => dir.to_string(),
        },
    }
}

/// `path.basename`.
pub fn basename(p: &str) -> String {
    let p = slashes(p, WINDOWS);
    let trimmed = p.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(i) => trimmed[i + 1..].to_string(),
        None => trimmed.to_string(),
    }
}

/// `path.extname`.
pub fn extname(p: &str) -> String {
    let base = basename(p);
    match base.rfind('.') {
        Some(0) | None => String::new(),
        Some(i) => base[i..].to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_normalizes() {
        assert_eq!(join(&["a/", "./b", "../c", "d/"]), "a/c/d/");
    }

    #[test]
    fn join_keeps_leading_parent_segments() {
        assert_eq!(join(&["..", "x"]), "../x");
    }

    #[test]
    fn join_of_nothing_is_dot() {
        assert_eq!(join::<&str>(&[]), ".");
    }

    #[test]
    fn resolve_stops_at_the_last_absolute_part() {
        assert_eq!(resolve(&["/a", "/b", "c/"]), "/b/c");
    }

    #[test]
    fn relative_walks_up_then_down() {
        assert_eq!(relative("/a/b/c", "/a/d"), "../../d");
    }

    #[test]
    fn dirname_of_a_top_level_file_is_dot() {
        assert_eq!(dirname("weft.yaml"), ".");
    }

    #[test]
    fn dirname_of_an_absolute_file() {
        assert_eq!(dirname("/x/y.md"), "/x");
    }

    #[test]
    fn a_windows_path_normalizes_with_forward_slashes() {
        assert_eq!(
            normalize_as("C:\\Users\\me\\..\\x\\y", true),
            "C:/Users/x/y"
        );
    }

    #[test]
    fn a_windows_drive_root_keeps_its_slash() {
        assert_eq!(normalize_as("C:/a/..", true), "C:/");
    }

    #[test]
    fn dot_dot_stops_at_a_windows_drive() {
        assert_eq!(normalize_as("C:/../x", true), "C:/x");
    }

    #[test]
    fn a_drive_is_just_a_relative_name_off_windows() {
        assert_eq!(normalize_as("C:/a/..", false), "C:");
    }

    #[test]
    fn dirname_of_a_file_at_a_windows_drive_root() {
        assert_eq!(dirname_as("C:/x.md", true), "C:/");
    }

    #[test]
    fn dirname_of_a_windows_drive_root() {
        assert_eq!(dirname_as("C:/", true), "C:/");
    }

    #[test]
    fn dirname_of_a_nested_windows_file() {
        assert_eq!(dirname_as("C:\\x\\y.md", true), "C:/x");
    }

    #[test]
    fn dirname_of_the_root() {
        assert_eq!(dirname_as("/", false), "/");
    }

    #[test]
    fn extname_ignores_dotfiles() {
        assert_eq!(extname(".env"), "");
    }
}
