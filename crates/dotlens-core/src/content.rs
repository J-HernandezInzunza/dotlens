//! What's at a path, read once so its hash and the bytes copied from it can't disagree.

use std::fs;
use std::io;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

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

pub(crate) fn read_live(path: &Path) -> Result<Content> {
    let read_error = |source| Error::Read {
        path: path.to_path_buf(),
        source,
    };
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Content::Absent),
        Err(err) => return Err(read_error(err)),
    };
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
/// (removes what's there). Creates missing parent folders.
pub(crate) fn write_content(target: &Path, content: &Content, mode: Option<Mode>) -> Result<()> {
    let write_error = |source| Error::Write {
        path: target.to_path_buf(),
        source,
    };
    match content {
        Content::File(bytes, own) => {
            let mode = mode.unwrap_or(*own);
            fs_util::write_atomic_with_mode(target, bytes, Some(mode.bits()))
        }
        Content::Link(link) => {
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
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}
