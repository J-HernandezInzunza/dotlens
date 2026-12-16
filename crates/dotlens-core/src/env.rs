use std::ffi::OsString;
use std::fmt::Debug;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

use crate::{Error, Result};

/// Everything the engine needs from the outside world. The engine never reads `$HOME`, the
/// environment or the clock directly, so tests can point it at temp folders.
#[derive(Debug, Clone)]
pub struct Env {
    pub home: PathBuf,
    /// `<XDG_CONFIG_HOME or ~/.config>/dotlens`: machine config.
    pub config_dir: PathBuf,
    /// `<XDG_STATE_HOME or ~/.local/state>/dotlens`: sync state, backups, lock.
    pub state_dir: PathBuf,
    /// The user's git executable; all git work shells out to it.
    pub git: PathBuf,
    pub clock: Arc<dyn Clock>,
}

impl Env {
    /// Builds the environment from this process's variables and the system clock.
    pub fn from_process() -> Result<Env> {
        Env::from_vars(|name| std::env::var_os(name))
    }

    /// Builds the environment from a variable lookup. XDG directories are honored on every OS,
    /// macOS included.
    pub fn from_vars(var: impl Fn(&str) -> Option<OsString>) -> Result<Env> {
        let home = var("HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .ok_or(Error::HomeNotSet)?;
        if !home.is_absolute() {
            return Err(Error::HomeNotAbsolute(home));
        }

        let xdg_dir = |name: &str, fallback: &str| {
            var(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .unwrap_or_else(|| home.join(fallback))
                .join("dotlens")
        };

        Ok(Env {
            config_dir: xdg_dir("XDG_CONFIG_HOME", ".config"),
            state_dir: xdg_dir("XDG_STATE_HOME", ".local/state"),
            git: PathBuf::from("git"),
            clock: Arc::new(SystemClock),
            home,
        })
    }
}

pub trait Clock: Debug + Send + Sync {
    fn now(&self) -> SystemTime;
}

#[derive(Debug)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }
}

/// A clock that always returns the same time, for tests.
#[derive(Debug)]
pub struct FixedClock(pub SystemTime);

impl Clock for FixedClock {
    fn now(&self) -> SystemTime {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::Path;
    use std::time::Duration;

    use super::*;

    fn env_with(vars: &[(&str, &str)]) -> Result<Env> {
        let vars: HashMap<String, OsString> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), OsString::from(v)))
            .collect();
        Env::from_vars(|name| vars.get(name).cloned())
    }

    #[test]
    fn defaults_derive_from_home() {
        let env = env_with(&[("HOME", "/h")]).unwrap();

        assert_eq!(env.home, Path::new("/h"));
        assert_eq!(env.config_dir, Path::new("/h/.config/dotlens"));
        assert_eq!(env.state_dir, Path::new("/h/.local/state/dotlens"));
    }

    #[test]
    fn absolute_xdg_dirs_override_defaults() {
        let env = env_with(&[
            ("HOME", "/h"),
            ("XDG_CONFIG_HOME", "/cfg"),
            ("XDG_STATE_HOME", "/st"),
        ])
        .unwrap();

        assert_eq!(env.config_dir, Path::new("/cfg/dotlens"));
        assert_eq!(env.state_dir, Path::new("/st/dotlens"));
    }

    // The XDG spec says relative or empty values are invalid and must be ignored.
    #[test]
    fn relative_or_empty_xdg_dirs_are_ignored() {
        let env = env_with(&[
            ("HOME", "/h"),
            ("XDG_CONFIG_HOME", "relative/cfg"),
            ("XDG_STATE_HOME", ""),
        ])
        .unwrap();

        assert_eq!(env.config_dir, Path::new("/h/.config/dotlens"));
        assert_eq!(env.state_dir, Path::new("/h/.local/state/dotlens"));
    }

    #[test]
    fn missing_or_empty_home_is_an_error() {
        assert!(matches!(env_with(&[]), Err(Error::HomeNotSet)));
        assert!(matches!(env_with(&[("HOME", "")]), Err(Error::HomeNotSet)));
    }

    #[test]
    fn relative_home_is_an_error() {
        let err = env_with(&[("HOME", "h")]).unwrap_err();

        assert!(matches!(err, Error::HomeNotAbsolute(path) if path == Path::new("h")));
    }

    #[test]
    fn git_is_looked_up_on_path() {
        let env = env_with(&[("HOME", "/h")]).unwrap();

        assert_eq!(env.git, Path::new("git"));
    }

    #[test]
    fn clock_can_be_replaced() {
        let fixed = SystemTime::UNIX_EPOCH + Duration::from_secs(1_765_000_000);
        let env = Env {
            clock: Arc::new(FixedClock(fixed)),
            ..env_with(&[("HOME", "/h")]).unwrap()
        };

        assert_eq!(env.clock.now(), fixed);
    }
}
