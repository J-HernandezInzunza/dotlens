//! Path arguments: `~/…`, absolute, or relative to the working folder, all turned into paths
//! under home.

use std::path::{Component, Path, PathBuf};

use dotlens_core::HomePath;

use crate::CliError;

pub(crate) fn home_paths(
    args: &[String],
    home: &Path,
    cwd: &Path,
) -> Result<Vec<HomePath>, CliError> {
    args.iter().map(|arg| home_path(arg, home, cwd)).collect()
}

pub(crate) fn home_path(arg: &str, home: &Path, cwd: &Path) -> Result<HomePath, CliError> {
    let outside = || {
        CliError::Message(format!(
            "`{arg}` isn't inside your home folder; dotlens only tracks files under home"
        ))
    };
    let path = match arg.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => cwd.join(arg),
    };
    let path = normalize(&path);
    // The working folder comes back resolved (`/private/var/…` on macOS) while HOME may go
    // through a link (`/var/…`), so a relative path is also tried against resolved home.
    let resolved_home = std::fs::canonicalize(home).ok();
    let relative = std::iter::once(home)
        .chain(resolved_home.as_deref())
        .find_map(|home| path.strip_prefix(home).ok())
        .ok_or_else(outside)?
        .to_str()
        .ok_or_else(outside)?
        .to_string();
    if relative.is_empty() {
        return Err(outside());
    }
    HomePath::try_from(format!("~/{relative}")).map_err(CliError::Message)
}

/// A folder anywhere: `~/…`, absolute, or relative to the working folder.
pub(crate) fn folder(arg: &str, home: &Path, cwd: &Path) -> PathBuf {
    match arg.strip_prefix("~/") {
        Some(rest) => normalize(&home.join(rest)),
        None => normalize(&cwd.join(arg)),
    }
}

/// Resolves `.` and `..` without touching the disk, so links aren't followed.
fn normalize(path: &Path) -> PathBuf {
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normal.pop();
            }
            other => normal.push(other),
        }
    }
    normal
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(arg: &str) -> Result<String, String> {
        home_path(arg, Path::new("/h"), Path::new("/h/projects"))
            .map(|path| path.to_string())
            .map_err(|err| err.to_string())
    }

    #[test]
    fn tilde_absolute_and_relative_paths_all_land_under_home() {
        assert_eq!(parse("~/.zshrc").unwrap(), "~/.zshrc");
        assert_eq!(parse("/h/.zshrc").unwrap(), "~/.zshrc");
        assert_eq!(parse("notes.md").unwrap(), "~/projects/notes.md");
        assert_eq!(parse("../.pi/agent/").unwrap(), "~/.pi/agent");
        assert_eq!(parse("~/.pi/./agent/x/..").unwrap(), "~/.pi/agent");
    }

    #[test]
    fn a_relative_path_from_a_resolved_working_folder_is_under_a_linked_home() {
        let dir = tempfile::TempDir::new().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir_all(real.join("projects")).unwrap();
        let linked = dir.path().join("linked");
        std::os::unix::fs::symlink(&real, &linked).unwrap();
        let cwd = std::fs::canonicalize(real.join("projects")).unwrap();

        let path = home_path("notes.md", &linked, &cwd).unwrap();

        assert_eq!(path.to_string(), "~/projects/notes.md");
    }

    #[test]
    fn home_itself_and_paths_outside_it_are_refused() {
        for arg in ["/etc/hosts", "~/", "/h", "../..", "/home/other/.zshrc"] {
            let err = parse(arg).unwrap_err();
            assert!(
                err.contains("isn't inside your home folder"),
                "{arg}: {err}"
            );
        }
    }
}
