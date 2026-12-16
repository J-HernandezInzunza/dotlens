use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use tempfile::NamedTempFile;

use crate::{Error, Result};

/// Reads a file to a string, naming the path on failure.
pub(crate) fn read(path: &Path) -> Result<String> {
    fs::read_to_string(path).map_err(|source| Error::Read {
        path: path.to_path_buf(),
        source,
    })
}

/// Writes through a temp file in the same folder, fsyncs it, renames it over `path`, then fsyncs
/// the folder so the rename itself is durable. A crash leaves either the old file or the new one.
/// Creates missing parent folders.
pub(crate) fn write_atomic(path: &Path, contents: &str) -> Result<()> {
    write_atomic_bytes(path, contents.as_bytes())
}

/// [`write_atomic`] for bytes.
pub(crate) fn write_atomic_bytes(path: &Path, contents: &[u8]) -> Result<()> {
    write_atomic_with_mode(path, contents, None)
}

/// [`write_atomic`] for bytes, with the file's mode set before it takes the place of `path`, so
/// it never appears with the wrong permissions.
pub(crate) fn write_atomic_with_mode(
    path: &Path,
    contents: &[u8],
    mode: Option<u32>,
) -> Result<()> {
    let write = || -> std::io::Result<()> {
        let parent = path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        let mut temp = NamedTempFile::new_in(parent)?;
        temp.write_all(contents)?;
        if let Some(mode) = mode {
            temp.as_file()
                .set_permissions(fs::Permissions::from_mode(mode))?;
        }
        temp.as_file().sync_all()?;
        temp.persist(path)?;
        File::open(parent)?.sync_all()?;
        Ok(())
    };
    write().map_err(|source| Error::Write {
        path: path.to_path_buf(),
        source,
    })
}
