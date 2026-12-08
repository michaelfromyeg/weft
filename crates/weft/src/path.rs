//! POSIX path strings with Node's `path` semantics. weft prints and records paths
//! (in lockfiles, ledgers, messages), so they are joined and normalized exactly as
//! Node's `path.join`, `path.resolve` and `path.relative` would.

/// `path.normalize`.
pub fn normalize(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let absolute = p.starts_with('/');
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
    if trailing && !out.is_empty() && out != "/" {
        out.push('/');
    }
    if absolute { format!("/{out}") } else { out }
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
    p.starts_with('/')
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

/// The process's working directory, as Node's `process.cwd()` reports it.
pub fn cwd() -> String {
    std::env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "/".into())
}

/// `path.relative(from, to)`.
pub fn relative(from: &str, to: &str) -> String {
    let from = resolve1(from);
    let to = resolve1(to);
    if from == to {
        return String::new();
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
    if p.is_empty() {
        return ".".into();
    }
    let trimmed = p.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/".into();
    }
    match trimmed.rfind('/') {
        None => ".".into(),
        Some(0) => "/".into(),
        Some(i) => match trimmed[..i].trim_end_matches('/') {
            "" => "/".into(),
            dir => dir.to_string(),
        },
    }
}

/// `path.basename`.
pub fn basename(p: &str) -> String {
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
    fn extname_ignores_dotfiles() {
        assert_eq!(extname(".env"), "");
    }
}
