use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use tempfile::{NamedTempFile, TempPath};

use crate::{Error, Result};

/// Reads a file to a string, naming the path on failure.
pub(crate) fn read(path: &Path) -> Result<String> {
    fs::read_to_string(path).map_err(|source| Error::Read {
        path: path.to_path_buf(),
        source,
    })
}

/// One file for [`write_all_atomic`].
pub(crate) struct FileWrite<'a> {
    pub(crate) path: PathBuf,
    pub(crate) contents: &'a [u8],
    /// Set before the file takes the place of `path`; `None` leaves it private to the user.
    pub(crate) mode: Option<u32>,
}

/// How many files are staged before they're put in place. More at a time gains little, and a
/// crash can leave this many temp files behind.
const BATCH: usize = 250;

/// Temp files' names start like this, which the built-in lists leave out (`*.tmp.*`): one a crash
/// left behind never shows as a new file.
pub(crate) const TEMP_PREFIX: &str = ".dotlens.tmp.";

/// Writes `files`, a batch at a time: each to a temp file in its folder, then one full flush of
/// the disk, then all of them renamed into place, then their folders flushed. No rename happens
/// before the contents it points to are safe, so a crash leaves each file old or new, never half.
/// If a file can't be staged, none of its batch is put in place. Creates missing parent folders.
/// Calls `placed` after each file.
pub(crate) fn write_all_atomic(
    files: &[FileWrite],
    placed: &mut dyn FnMut() -> Result<()>,
) -> Result<()> {
    for batch in files.chunks(BATCH) {
        let mut staged = Vec::new();
        let mut flush = FullFlush::default();
        for file in batch {
            staged.push(stage(file, &mut flush).map_err(cant_write(&file.path))?);
        }
        flush.run()?;

        let mut folders = BTreeSet::new();
        for (file, temp) in batch.iter().zip(staged) {
            temp.persist(&file.path)
                .map_err(|err| cant_write(&file.path)(err.error))?;
            folders.insert(folder_of(&file.path));
            placed()?;
        }
        let mut flush = FullFlush::default();
        for folder in folders {
            File::open(folder)
                .and_then(|open| flush.add(folder, &open))
                .map_err(cant_write(folder))?;
        }
        flush.run()?;
    }
    Ok(())
}

/// Writes `file` to a temp file beside it and hands it to the disk. The temp file is closed: a
/// batch would pass the 256 files macOS lets a process keep open.
fn stage(file: &FileWrite, flush: &mut FullFlush) -> std::io::Result<TempPath> {
    let folder = folder_of(&file.path);
    fs::create_dir_all(folder)?;
    let mut temp = temp_file_in(folder)?;
    temp.write_all(file.contents)?;
    if let Some(mode) = file.mode {
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(mode))?;
    }
    flush.add(temp.path(), temp.as_file())?;
    Ok(temp.into_temp_path())
}

/// What was handed to each disk and still sits in its cache. macOS flushes that only when asked
/// (`sync_all`), which takes milliseconds and covers everything handed to the disk before; on
/// Linux a plain `fsync` does it already.
#[derive(Default)]
struct FullFlush {
    /// One file or folder on each disk, kept open: its mode may not let it be opened again.
    disks: BTreeMap<u64, (PathBuf, File)>,
}

impl FullFlush {
    fn add(&mut self, path: &Path, open: &File) -> std::io::Result<()> {
        rustix::fs::fsync(open)?;
        if let Entry::Vacant(first) = self.disks.entry(open.metadata()?.dev()) {
            first.insert((path.to_path_buf(), open.try_clone()?));
        }
        Ok(())
    }

    fn run(self) -> Result<()> {
        for (path, open) in self.disks.values() {
            open.sync_all().map_err(cant_write(path))?;
        }
        Ok(())
    }
}

fn temp_file_in(folder: &Path) -> std::io::Result<NamedTempFile> {
    tempfile::Builder::new()
        .prefix(TEMP_PREFIX)
        .tempfile_in(folder)
}

fn folder_of(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new("."))
}

pub(crate) fn cant_write(path: &Path) -> impl FnOnce(std::io::Error) -> Error {
    let path = path.to_path_buf();
    move |source| Error::Write { path, source }
}

/// [`write_all_atomic`] for one file, kept private to the user.
pub(crate) fn write_atomic(path: &Path, contents: &str) -> Result<()> {
    write_atomic_bytes(path, contents.as_bytes())
}

/// [`write_atomic`] for bytes.
pub(crate) fn write_atomic_bytes(path: &Path, contents: &[u8]) -> Result<()> {
    let file = FileWrite {
        path: path.to_path_buf(),
        contents,
        mode: None,
    };
    write_all_atomic(&[file], &mut || Ok(()))
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::rules::Rules;

    fn names_in(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn more_files_than_a_batch_are_written_with_their_modes() {
        let dir = TempDir::new().unwrap();
        let files: Vec<(PathBuf, String, u32)> = (0..BATCH * 2 + 3)
            .map(|i| {
                let path = dir.path().join(format!("folder-{}/file-{i:04}", i % 3));
                (path, format!("contents {i}"), [0o200, 0o755, 0o644][i % 3])
            })
            .collect();
        fs::create_dir_all(dir.path().join("folder-0")).unwrap();
        fs::write(&files[0].0, "old").unwrap();
        let writes: Vec<FileWrite> = files
            .iter()
            .map(|(path, contents, mode)| FileWrite {
                path: path.clone(),
                contents: contents.as_bytes(),
                mode: Some(*mode),
            })
            .collect();

        let mut placed = 0;
        write_all_atomic(&writes, &mut || {
            placed += 1;
            Ok(())
        })
        .unwrap();

        assert_eq!(placed, files.len());
        for (path, contents, mode) in &files {
            let bits = fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(bits, *mode, "{}", path.display());
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
            assert_eq!(&fs::read_to_string(path).unwrap(), contents);
        }
        let left: usize = (0..3)
            .map(|i| names_in(&dir.path().join(format!("folder-{i}"))).len())
            .sum();
        assert_eq!(left, files.len(), "no temp files stay");
    }

    // The first file is ready by then; put in place, it would be half of a batch.
    #[test]
    fn a_file_that_cant_be_written_leaves_every_file_of_its_batch_as_it_was() {
        let dir = TempDir::new().unwrap();
        let [first, last] = ["first", "last"].map(|name| dir.path().join(name));
        for path in [&first, &last] {
            fs::write(path, "old").unwrap();
        }
        let closed = dir.path().join("closed");
        fs::create_dir(&closed).unwrap();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o555)).unwrap();
        let refused = closed.join("refused");
        let writes = [&first, &refused, &last].map(|path| FileWrite {
            path: path.clone(),
            contents: b"new",
            mode: None,
        });

        let err = write_all_atomic(&writes, &mut || Ok(())).unwrap_err();

        fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            matches!(&err, Error::Write { path, .. } if *path == refused),
            "{err:?}"
        );
        for path in [&first, &last] {
            assert_eq!(fs::read_to_string(path).unwrap(), "old");
        }
        assert_eq!(names_in(dir.path()), ["closed", "first", "last"]);
        assert!(names_in(&closed).is_empty());
    }

    // A crash can leave some beside the files they were for.
    #[test]
    fn a_temp_file_left_behind_never_shows_as_a_new_file() {
        let dir = TempDir::new().unwrap();
        let temp = temp_file_in(dir.path()).unwrap();

        let rules = Rules::for_home(dir.path()).unwrap();

        assert!(rules.excludes(temp.path(), false), "{:?}", temp.path());
    }
}
