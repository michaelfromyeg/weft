//! Placed files and links: writing, linking and removing them on disk, with backups of
//! what weft didn't place. Every effect goes through `Io`, a no-op in a dry run.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use super::ledger::ignore_local_state;
use super::{ApplyAction, io};
use crate::core::diagnostics::Result;
use crate::core::place::sha256;
use crate::path;

/// A link's text: its source relative to the link's directory, so a committed link
/// works in any checkout.
pub(super) fn link_target(p: &str, source: &str) -> String {
    path::relative(&path::dirname(p), source)
}

/// Disk effects, no-ops in a dry run so both share the planning logic.
pub(super) struct Io {
    pub(super) dry_run: bool,
}

impl Io {
    /// `executable` none keeps an existing file's mode (shared config files).
    pub(super) fn write(&self, p: &str, contents: &[u8], executable: Option<bool>) -> Result<()> {
        if self.dry_run {
            return Ok(());
        }
        crate::core::fsx::write(p, contents).map_err(io)?;
        if let Some(exec) = executable {
            fs::set_permissions(
                p,
                fs::Permissions::from_mode(if exec { 0o755 } else { 0o644 }),
            )
            .map_err(io)?;
        }
        Ok(())
    }

    fn link(&self, p: &str, target: &str) -> Result<()> {
        if self.dry_run {
            return Ok(());
        }
        remove_any(p);
        fs::create_dir_all(path::dirname(p)).map_err(io)?;
        std::os::unix::fs::symlink(target, p).map_err(io)
    }

    pub(super) fn remove(&self, p: &str, base: &str) -> Result<()> {
        if self.dry_run {
            return Ok(());
        }
        let _ = fs::remove_file(p);
        prune_empty_dirs(&path::dirname(p), base);
        Ok(())
    }

    /// Copy a file or directory under `.weft/backup` before it is replaced.
    fn backup(&self, p: &str, base: &str) -> Result<()> {
        if self.dry_run {
            return Ok(());
        }
        ignore_local_state(base)?;
        let dest = path::join(&[base, ".weft", "backup", &path::relative(base, p)]);
        crate::core::fsx::copy_tree(p, &dest, &|_| true).map_err(io)
    }
}

fn remove_any(p: &str) {
    match fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => {
            let _ = fs::remove_dir_all(p);
        }
        Ok(_) => {
            let _ = fs::remove_file(p);
        }
        Err(_) => {}
    }
}

/// Remove directories left empty by a removal, up to (not including) `base`.
fn prune_empty_dirs(dir: &str, base: &str) {
    let mut current = dir.to_string();
    while current != base
        && current.starts_with(&format!("{base}/"))
        && fs::read_dir(&current).is_ok_and(|mut e| e.next().is_none())
    {
        if fs::remove_dir(&current).is_err() {
            return;
        }
        current = path::dirname(&current);
    }
}

fn is_executable(p: &str) -> bool {
    fs::metadata(p).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

pub(super) fn write_file(
    p: &str,
    contents: &[u8],
    executable: bool,
    owned: bool,
    base: &str,
    io: &Io,
) -> Result<Vec<ApplyAction>> {
    if std::path::Path::new(p).exists() {
        let same_bytes = fs::read(p).ok().as_deref() == Some(contents);
        let same_mode = is_executable(p) == executable;
        if same_bytes && same_mode {
            return Ok(Vec::new());
        }
        if !(owned || same_bytes) {
            io.backup(p, base)?;
            io.write(p, contents, Some(executable))?;
            return Ok(vec![ApplyAction::new("write", p).noted(
                "replaced a file weft didn't place (backed up under .weft/backup)",
            )]);
        }
    }
    io.write(p, contents, Some(executable))?;
    Ok(vec![ApplyAction::new("write", p)])
}

/// The text of the symlink at `p`, or none when nothing or something else is there.
fn read_link(p: &str) -> Option<String> {
    let meta = fs::symlink_metadata(p).ok()?;
    if !meta.file_type().is_symlink() {
        return None;
    }
    fs::read_link(p).ok().map(|t| t.display().to_string())
}

fn exists_or_dangling(p: &str) -> bool {
    fs::symlink_metadata(p).is_ok()
}

pub(super) fn write_link(p: &str, source: &str, base: &str, io: &Io) -> Result<Vec<ApplyAction>> {
    let target = link_target(p, source);
    if read_link(p).as_deref() == Some(target.as_str()) {
        return Ok(Vec::new());
    }
    // Anything else there (a copy an earlier apply or script made) is saved first.
    let replacing = exists_or_dangling(p) && read_link(p).is_none();
    if replacing {
        io.backup(p, base)?;
    }
    io.link(p, &target)?;
    let action = ApplyAction::new("link", p);
    Ok(vec![if replacing {
        action.noted("replaced what was there (backed up under .weft/backup)")
    } else {
        action
    }])
}

pub(super) fn remove_link(p: &str, target: &str, base: &str, io: &Io) -> Result<Vec<ApplyAction>> {
    if read_link(p).as_deref() == Some(target) {
        io.remove(p, base)?;
        return Ok(vec![ApplyAction::new("delete", p)]);
    }
    if !exists_or_dangling(p) {
        return Ok(Vec::new());
    }
    Ok(vec![ApplyAction::new("keep", p).noted(
        "no longer declared, but changed since weft linked it",
    )])
}

pub(super) fn remove_file(p: &str, hash: &str, base: &str, io: &Io) -> Result<Vec<ApplyAction>> {
    if !std::path::Path::new(p).exists() {
        return Ok(Vec::new());
    }
    if fs::read(p).map(|b| sha256(&b)).ok().as_deref() != Some(hash) {
        return Ok(vec![
            ApplyAction::new("keep", p)
                .noted("no longer declared, but changed since weft wrote it"),
        ]);
    }
    io.remove(p, base)?;
    Ok(vec![ApplyAction::new("delete", p)])
}
