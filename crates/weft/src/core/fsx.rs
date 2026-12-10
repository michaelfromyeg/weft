//! Filesystem helpers with Node's behavior where weft depended on it.

use std::fs;
use std::io;
use std::path::Path;

use crate::path;

/// `os.tmpdir()`: `$TMPDIR` without a trailing slash, else `/tmp`.
pub fn tmpdir() -> String {
    match std::env::var("TMPDIR") {
        Ok(t) if !t.is_empty() => {
            let trimmed = t.trim_end_matches('/');
            if trimmed.is_empty() { "/" } else { trimmed }.to_string()
        }
        // Windows has no /tmp; its temp dir comes from TEMP.
        _ if cfg!(windows) => crate::path::from_os(&std::env::temp_dir().display().to_string())
            .trim_end_matches('/')
            .to_string(),
        _ => "/tmp".into(),
    }
}

/// Temporary directories to remove when the process is done with them.
static SCRATCH: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// A temporary directory that lives until `remove_scratch` (the CLI calls it on every
/// exit), for trees that are read after the function creating them returns.
pub fn scratch_dir(prefix: &str) -> io::Result<String> {
    let dir = mkdtemp(prefix)?;
    SCRATCH
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(dir.clone());
    Ok(dir)
}

/// Remove every scratch directory made so far.
pub fn remove_scratch() {
    for dir in SCRATCH.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
        let _ = fs::remove_dir_all(dir);
    }
}

/// `fs.mkdtempSync(prefix)`: a new directory named `prefix` plus six random characters.
pub fn mkdtemp(prefix: &str) -> io::Result<String> {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    for _ in 0..100 {
        let mut seed = random_u64();
        let suffix: String = (0..6)
            .map(|_| {
                let c = CHARS[(seed % CHARS.len() as u64) as usize] as char;
                seed /= CHARS.len() as u64;
                c
            })
            .collect();
        let dir = format!("{prefix}{suffix}");
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("could not create a temporary directory"))
}

fn random_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()),
    );
    h.finish()
}

/// `fs.cpSync(src, dest, { recursive: true, filter })`: copies files (keeping their
/// mode) and symlinks (as symlinks), skipping any path `keep` rejects.
pub fn copy_tree(src: &str, dest: &str, keep: &dyn Fn(&str) -> bool) -> io::Result<()> {
    if !keep(src) {
        return Ok(());
    }
    let meta = fs::symlink_metadata(src)?;
    if meta.file_type().is_symlink() {
        if let Some(parent) = Path::new(dest).parent() {
            fs::create_dir_all(parent)?;
        }
        let _ = fs::remove_file(dest);
        symlink(&fs::read_link(src)?.to_string_lossy(), dest)?;
    } else if meta.is_dir() {
        fs::create_dir_all(dest)?;
        let mut names: Vec<String> = fs::read_dir(src)?
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        for name in names {
            copy_tree(&path::join2(src, &name), &path::join2(dest, &name), keep)?;
        }
    } else {
        if let Some(parent) = Path::new(dest).parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(src, dest)?;
    }
    Ok(())
}

/// Write a file, creating its directory.
pub fn write(path: &str, contents: &[u8]) -> io::Result<()> {
    if let Some(parent) = Path::new(path).parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, contents)
}

/// Write a file with its executable bit set or cleared (0755 or 0644).
pub fn write_mode(path: &str, contents: &[u8], executable: bool) -> io::Result<()> {
    write(path, contents)?;
    set_executable(path, executable)
}

/// Set or clear a file's executable bits (0755 or 0644). Windows has no executable
/// bit, so there it does nothing.
pub fn set_executable(path: &str, executable: bool) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            path,
            fs::Permissions::from_mode(if executable { 0o755 } else { 0o644 }),
        )
    }
    #[cfg(not(unix))]
    {
        let _ = (path, executable);
        Ok(())
    }
}

/// Whether a file has any executable bit set; always false on Windows.
pub fn is_executable(path: &str) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

/// Whether placements may be symlinks. Creating one on Windows takes Developer Mode or
/// an administrator, so weft copies there instead.
pub const SYMLINKS: bool = cfg!(unix);

/// A symlink at `link` pointing at `target` (relative to the link's directory, or
/// absolute). On Windows it is a directory or file link, by what `target` is.
pub fn symlink(target: &str, link: &str) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(windows)]
    {
        let resolved = Path::new(link)
            .parent()
            .unwrap_or(Path::new("."))
            .join(target);
        if resolved.is_dir() {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        }
    }
}

pub fn exists(path: &str) -> bool {
    Path::new(path).exists()
}

/// An I/O error as Node's `fs` words it (`ENOENT: no such file or directory, open
/// 'p'`), since weft prints those messages.
pub fn node_error(e: &io::Error, syscall: &str, path: &str) -> String {
    match e.kind() {
        io::ErrorKind::NotFound => format!("ENOENT: no such file or directory, {syscall} '{path}'"),
        io::ErrorKind::PermissionDenied => format!("EACCES: permission denied, {syscall} '{path}'"),
        io::ErrorKind::IsADirectory => "EISDIR: illegal operation on a directory, read".into(),
        io::ErrorKind::NotADirectory => format!("ENOTDIR: not a directory, {syscall} '{path}'"),
        _ => e.to_string(),
    }
}
