use std::fs;
use std::io::Write;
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

/// Writes through a temp file in the same folder, fsyncs it, then renames it over `path`, so a
/// crash leaves either the old file or the new one. Creates missing parent folders.
pub(crate) fn write_atomic(path: &Path, contents: &str) -> Result<()> {
    let write = || -> std::io::Result<()> {
        let parent = path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        let mut temp = NamedTempFile::new_in(parent)?;
        temp.write_all(contents.as_bytes())?;
        temp.as_file().sync_all()?;
        temp.persist(path)?;
        Ok(())
    };
    write().map_err(|source| Error::Write {
        path: path.to_path_buf(),
        source,
    })
}
