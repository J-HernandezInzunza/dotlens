//! What's at a path, read once so its hash and the bytes copied from it can't disagree.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

use walkdir::WalkDir;

use crate::compare::FileState;
use crate::paths::Mode;
use crate::scan::sha256_hex;
use crate::{Error, Result, fs_util};

/// What's at a live path, read once so the hash and the copy can't disagree.
pub(crate) enum Content {
    File(Vec<u8>, Mode),
    Link(String),
    Absent,
}

impl Content {
    pub(crate) fn state(&self) -> Option<FileState> {
        match self {
            Content::File(bytes, mode) => Some(FileState::File {
                sha256: sha256_hex(bytes),
                mode: *mode,
            }),
            Content::Link(target) => Some(FileState::Symlink {
                sha256: sha256_hex(target.as_bytes()),
            }),
            Content::Absent => None,
        }
    }
}

/// A folder counts as nothing there: only files and links are tracked. So does a path below a file.
pub(crate) fn read_live(path: &Path) -> Result<Content> {
    let read_error = |source| Error::Read {
        path: path.to_path_buf(),
        source,
    };
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(err) if is_missing(&err) => return Ok(Content::Absent),
        Err(err) => return Err(read_error(err)),
    };
    if metadata.is_dir() {
        return Ok(Content::Absent);
    }
    if metadata.file_type().is_symlink() {
        let target = fs::read_link(path).map_err(read_error)?;
        return Ok(Content::Link(target.to_string_lossy().into_owned()));
    }
    let bytes = fs::read(path).map_err(read_error)?;
    Ok(Content::File(
        bytes,
        Mode::from_bits(metadata.permissions().mode()),
    ))
}

/// Writes `content` at `target` atomically: a file with `mode` (or its own), a link, or nothing
/// (removes what's there). Creates missing parent folders, and removes an empty folder in its place.
pub(crate) fn write_content(target: &Path, content: &Content, mode: Option<Mode>) -> Result<()> {
    let write_error = |source| Error::Write {
        path: target.to_path_buf(),
        source,
    };
    match content {
        Content::File(bytes, own) => {
            let mode = mode.unwrap_or(*own);
            clear_empty_folder(target).map_err(write_error)?;
            fs_util::write_atomic_with_mode(target, bytes, Some(mode.bits()))
        }
        Content::Link(link) => {
            clear_empty_folder(target).map_err(write_error)?;
            remove_if_present(target).map_err(write_error)?;
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(write_error)?;
            }
            symlink(link, target).map_err(write_error)
        }
        Content::Absent => remove_if_present(target).map_err(write_error),
    }
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(err) if is_missing(&err) => Ok(()),
        other => other,
    }
}

/// Removes the folder at `path` and the folders in it, when they hold no files.
fn clear_empty_folder(path: &Path) -> io::Result<()> {
    if path.is_symlink() || !path.is_dir() {
        return Ok(());
    }
    for folder in WalkDir::new(path).contents_first(true) {
        fs::remove_dir(folder?.path())?;
    }
    Ok(())
}

fn is_missing(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// Refuses, before anything is written, `writes` whose place under `root` is taken: by a file
/// above them, or by a folder that holds something `deletes` don't take away. A linked folder
/// above a write counts as a folder only with `follow`.
pub(crate) fn check_room(
    root: &Path,
    writes: &[&str],
    deletes: &HashSet<&Path>,
    follow: bool,
) -> Result<()> {
    let in_the_way = |write: &str, by: &Path| {
        Err(Error::InTheWay {
            path: root.join(write),
            by: by.to_path_buf(),
        })
    };
    for write in writes {
        for above in Path::new(write).ancestors().skip(1) {
            let full = root.join(above);
            let folder = full.is_dir() && (follow || !full.is_symlink());
            let taken = !folder && fs::symlink_metadata(&full).is_ok();
            if taken && !above.as_os_str().is_empty() && !deletes.contains(above) {
                return in_the_way(write, &full);
            }
        }
        let place = root.join(write);
        if place.is_symlink() || !place.is_dir() {
            continue;
        }
        for inside in WalkDir::new(&place) {
            let Ok(inside) = inside else {
                return in_the_way(write, &place);
            };
            let relative = inside.path().strip_prefix(root).unwrap_or(inside.path());
            if !inside.file_type().is_dir() && !deletes.contains(relative) {
                return in_the_way(write, inside.path());
            }
        }
    }
    Ok(())
}
