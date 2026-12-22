//! Validated names and paths shared by the manifest and the machine config. Each one is checked
//! when it's parsed, so a bad value fails with the line it's on.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// A profile name. It becomes a folder at the data repo root, so it's limited to letters,
/// digits, `-` and `_`, and can't start with `-` or `_`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ProfileName(String);

impl ProfileName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ProfileName {
    type Error = String;

    fn try_from(name: String) -> Result<Self, String> {
        let mut chars = name.chars();
        let starts_well = chars.next().is_some_and(|c| c.is_ascii_alphanumeric());
        if starts_well && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            Ok(ProfileName(name))
        } else {
            Err(format!(
                "profile name `{name}` must be letters, digits, `-` or `_`, starting with a letter or digit"
            ))
        }
    }
}

impl From<ProfileName> for String {
    fn from(name: ProfileName) -> String {
        name.0
    }
}

impl fmt::Display for ProfileName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A path under home, written `~/…` in the files. Never home itself, and no `.`, `..` or empty
/// segments, so it can't point outside home.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct HomePath {
    /// The part after `~/`.
    relative: String,
}

impl HomePath {
    /// The part after `~/`, which is also the snapshot path under a profile folder.
    pub fn relative(&self) -> &str {
        &self.relative
    }

    pub fn under(&self, home: &Path) -> PathBuf {
        home.join(&self.relative)
    }

    /// The folder holding this path; `None` when that's home itself.
    pub fn parent(&self) -> Option<HomePath> {
        let (folder, _) = self.relative().rsplit_once('/')?;
        HomePath::try_from(format!("~/{folder}")).ok()
    }

    /// True when `other` is strictly inside this path (`~/.pi` contains `~/.pi/agent`).
    pub fn contains(&self, other: &HomePath) -> bool {
        other
            .relative
            .strip_prefix(&self.relative)
            .is_some_and(|rest| rest.starts_with('/'))
    }
}

impl TryFrom<String> for HomePath {
    type Error = String;

    fn try_from(path: String) -> Result<Self, String> {
        let relative = path.strip_prefix("~/").unwrap_or("");
        let well_formed = relative
            .split('/')
            .all(|segment| !matches!(segment, "" | "." | ".."));
        if well_formed {
            Ok(HomePath {
                relative: relative.to_string(),
            })
        } else {
            Err(format!(
                "`{path}` must be a path inside home written as `~/…`, without `.`, `..` or empty parts"
            ))
        }
    }
}

impl From<HomePath> for String {
    fn from(path: HomePath) -> String {
        path.to_string()
    }
}

impl fmt::Display for HomePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "~/{}", self.relative)
    }
}

/// A file mode from `[modes]`: permission bits only, written as octal (`"0600"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Mode(u32);

impl Mode {
    pub fn bits(self) -> u32 {
        self.0
    }

    /// What git keeps of this mode: 0755 with any exec bit, else 0644.
    pub fn git_implied(self) -> Mode {
        Mode(if self.0 & 0o111 != 0 { 0o755 } else { 0o644 })
    }

    /// Keeps the permission bits of a file's `st_mode`.
    pub(crate) fn from_bits(bits: u32) -> Mode {
        Mode(bits & 0o777)
    }
}

impl TryFrom<String> for Mode {
    type Error = String;

    fn try_from(mode: String) -> Result<Self, String> {
        let octal_digits = mode.bytes().all(|b| (b'0'..=b'7').contains(&b));
        let bits = u32::from_str_radix(&mode, 8)
            .ok()
            .filter(|bits| *bits <= 0o777);
        match bits {
            Some(bits) if octal_digits && (3..=4).contains(&mode.len()) => Ok(Mode(bits)),
            _ => Err(format!(
                "mode `{mode}` must be octal permission bits such as \"0600\""
            )),
        }
    }
}

impl From<Mode> for String {
    fn from(mode: Mode) -> String {
        format!("{:04o}", mode.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home_path(path: &str) -> Result<HomePath, String> {
        HomePath::try_from(path.to_string())
    }

    #[test]
    fn profile_names_are_folder_safe() {
        for good in ["base", "work-mac", "pi_2", "A1"] {
            assert!(ProfileName::try_from(good.to_string()).is_ok(), "{good}");
        }
        for bad in ["", ".", "..", "a/b", "-x", "_x", "has space", ".hidden"] {
            assert!(ProfileName::try_from(bad.to_string()).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn home_paths_keep_the_part_after_tilde() {
        let path = home_path("~/.pi/agent").unwrap();

        assert_eq!(path.relative(), ".pi/agent");
        assert_eq!(path.to_string(), "~/.pi/agent");
        assert_eq!(path.under(Path::new("/h")), Path::new("/h/.pi/agent"));
    }

    #[test]
    fn paths_outside_home_are_rejected() {
        for bad in [
            "/etc/hosts",
            "~",
            "~/",
            ".zshrc",
            "~user/.zshrc",
            "~/../etc",
            "~/a/../../etc",
            "~/./a",
            "~/a//b",
            "~/a/",
        ] {
            let err = home_path(bad).unwrap_err();
            assert!(err.contains(bad), "{bad:?}: {err}");
        }
    }

    #[test]
    fn contains_is_by_whole_segments() {
        let pi = home_path("~/.pi").unwrap();

        assert!(pi.contains(&home_path("~/.pi/agent").unwrap()));
        assert!(!pi.contains(&home_path("~/.pi").unwrap()));
        assert!(!pi.contains(&home_path("~/.pixel").unwrap()));
        assert!(!home_path("~/.pi/agent").unwrap().contains(&pi));
    }

    #[test]
    fn modes_are_octal_permission_bits() {
        assert_eq!(Mode::try_from("0600".to_string()).unwrap().bits(), 0o600);
        assert_eq!(Mode::try_from("755".to_string()).unwrap().bits(), 0o755);
        assert_eq!(String::from(Mode(0o600)), "0600");

        for bad in ["", "0x600", "0800", "rw-------", "10600", "4755", "60"] {
            let err = Mode::try_from(bad.to_string()).unwrap_err();
            assert!(err.contains(bad), "{bad:?}: {err}");
        }
    }
}
