//! This machine's config, `<config dir>/config.toml`: which data repo, a display
//! name, the profiles this machine uses, and its settings.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fs_util::{self, FileWrite};
use crate::manifest::{Entry, Manifest, edited_text, nesting};
use crate::paths::{HomePath, ProfileName};
use crate::state::StateLock;
use crate::{Env, Error, Problem, Result};

pub const MACHINE_CONFIG_FILE: &str = "config.toml";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineConfig {
    /// `~/…` or an absolute path.
    pub repo: RepoPath,
    /// Cosmetic; the machine's identity is the id in the sync state.
    pub machine: MachineName,
    pub profiles: Vec<ProfileName>,
    /// Tracking a file also captures it, in the same commit. A config written before the
    /// setting existed reads as `true`; saving writes it out.
    #[serde(default = "capture_on_track_default")]
    pub capture_on_track: bool,
    #[serde(default)]
    pub theme: Theme,
}

fn capture_on_track_default() -> bool {
    true
}

/// The TUI's colors; both use the terminal's 16 named colors.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Dark,
    Light,
}

/// A machine's display name. It ends up in commit trailers (`Machine: <name>`), so it's one
/// line of printable text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct MachineName(String);

impl TryFrom<String> for MachineName {
    type Error = String;

    fn try_from(name: String) -> std::result::Result<Self, String> {
        let printable = name.chars().all(|c| !c.is_control());
        let length = name.chars().count();
        if printable && !name.trim().is_empty() && length <= 64 {
            Ok(MachineName(name))
        } else {
            Err(format!(
                "machine name {name:?} must be 1 to 64 printable characters on one line"
            ))
        }
    }
}

impl From<MachineName> for String {
    fn from(name: MachineName) -> String {
        name.0
    }
}

impl std::ops::Deref for MachineName {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

/// Where the data repo is: `~/…` (resolved against home) or an absolute path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RepoPath(String);

impl RepoPath {
    pub fn resolve(&self, home: &Path) -> PathBuf {
        match HomePath::try_from(self.0.clone()) {
            Ok(path) => path.under(home),
            Err(_) => PathBuf::from(&self.0),
        }
    }
}

impl TryFrom<String> for RepoPath {
    type Error = String;

    fn try_from(path: String) -> std::result::Result<Self, String> {
        if path.starts_with('~') {
            HomePath::try_from(path.clone())?;
        } else if !Path::new(&path).is_absolute() {
            return Err(format!(
                "repo `{path}` must be an absolute path or start with `~/`"
            ));
        }
        Ok(RepoPath(path))
    }
}

impl From<RepoPath> for String {
    fn from(path: RepoPath) -> String {
        path.0
    }
}

impl MachineConfig {
    /// A config with every setting at its default.
    pub fn new(repo: RepoPath, machine: MachineName, profiles: Vec<ProfileName>) -> MachineConfig {
        MachineConfig {
            repo,
            machine,
            profiles,
            capture_on_track: capture_on_track_default(),
            theme: Theme::default(),
        }
    }

    pub fn path(env: &Env) -> PathBuf {
        env.config_dir.join(MACHINE_CONFIG_FILE)
    }

    pub fn load(env: &Env) -> Result<MachineConfig> {
        let path = MachineConfig::path(env);
        let text = fs_util::read(&path)?;
        toml::from_str(&text).map_err(|source| Error::Parse { path, source })
    }

    /// Writes the config atomically, creating the config dir if needed.
    pub fn save(&self, env: &Env) -> Result<()> {
        let path = MachineConfig::path(env);
        let text = toml::to_string(self).map_err(|source| Error::Serialize {
            path: path.clone(),
            source,
        })?;
        fs_util::write_atomic(&path, &text)
    }

    /// Makes `name` the only one of `profiles` in the config file and changes nothing else: the
    /// comments around it, the other keys and the file's permissions stay, and a link stays a link
    /// to the changed file. `_lock` is the state lock, so a change made by another run isn't lost.
    pub(crate) fn save_profile(env: &Env, _lock: &StateLock, name: &ProfileName) -> Result<()> {
        let path = MachineConfig::path(env);
        let text = edited_text(&path, &fs_util::read(&path)?, |doc| {
            let profiles = doc.get_mut("profiles").and_then(|item| item.as_array_mut());
            let profiles = profiles.ok_or("`profiles` isn't a list")?;
            profiles.clear();
            profiles.push(name.as_str());
            profiles.set_trailing("");
            profiles.set_trailing_comma(false);
            Ok(())
        })?;
        let read_error = |source| Error::Read {
            path: path.clone(),
            source,
        };
        let real = fs::canonicalize(&path).map_err(read_error)?;
        let mode = fs::metadata(&real).map_err(read_error)?.permissions();
        let file = FileWrite {
            path: real,
            contents: text.as_bytes(),
            mode: Some(mode.mode() & 0o777),
        };
        fs_util::write_all_atomic(&[file], &mut || Ok(()))
    }

    /// Checks the chosen profiles against the manifest: each must exist, and no two may hold the
    /// same target or one inside the other, so which version a machine gets is never
    /// ambiguous. Every clash is named.
    pub fn check_profiles(&self, manifest: &Manifest, env: &Env) -> Result<()> {
        let problems = self.profile_problems(manifest);
        if problems.is_empty() {
            Ok(())
        } else {
            Err(Error::InvalidMachineConfig {
                path: MachineConfig::path(env),
                problems,
            })
        }
    }

    pub(crate) fn profile_problems(&self, manifest: &Manifest) -> Vec<Problem> {
        let mut problems = Vec::new();
        for (i, profile) in self.profiles.iter().enumerate() {
            if self.profiles[..i].contains(profile) {
                problems.push(Problem::ProfileListedTwice(profile.clone()));
            } else if !manifest.profiles.contains_key(profile) {
                problems.push(Problem::UnknownProfile(profile.clone()));
            }
        }

        let chosen: Vec<&Entry> = manifest
            .entries
            .iter()
            .filter(|entry| self.profiles.contains(&entry.profile))
            .collect();
        for (i, entry) in chosen.iter().enumerate() {
            for earlier in chosen[..i].iter().filter(|e| e.profile != entry.profile) {
                if earlier.target == entry.target {
                    problems.push(Problem::SameTarget {
                        first: earlier.profile.clone(),
                        second: entry.profile.clone(),
                        target: entry.target.clone(),
                    });
                } else if let Some((outer, inner)) = nesting(earlier, entry) {
                    problems.push(Problem::TargetInside {
                        outer_profile: outer.profile.clone(),
                        outer: outer.target.clone(),
                        inner_profile: inner.profile.clone(),
                        inner: inner.target.clone(),
                    });
                }
            }
        }
        problems
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use tempfile::TempDir;

    use super::*;

    struct Fixture {
        _dir: TempDir,
        env: Env,
    }

    fn fixture() -> Fixture {
        let dir = TempDir::new().unwrap();
        let home = dir.path().join("home");
        let env = Env::from_vars(|name| (name == "HOME").then(|| OsString::from(&home))).unwrap();
        Fixture { _dir: dir, env }
    }

    fn manifest(text: &str) -> Manifest {
        let repo = TempDir::new().unwrap();
        fs::write(Manifest::path(repo.path()), text).unwrap();
        Manifest::load(repo.path()).unwrap()
    }

    fn config(profiles: &[&str]) -> MachineConfig {
        MachineConfig::new(
            RepoPath::try_from("~/dotfiles".to_string()).unwrap(),
            MachineName::try_from("work-mac".to_string()).unwrap(),
            profiles
                .iter()
                .map(|p| ProfileName::try_from(p.to_string()).unwrap())
                .collect(),
        )
    }

    fn clashes(config: &MachineConfig, manifest: &Manifest) -> Vec<String> {
        let f = fixture();
        match config.check_profiles(manifest, &f.env) {
            Err(Error::InvalidMachineConfig { problems, .. }) => {
                problems.iter().map(ToString::to_string).collect()
            }
            other => panic!("expected InvalidMachineConfig, got {other:?}"),
        }
    }

    const GIT_PROFILES: &str = r#"
version = 1
[profiles.base]
[profiles.work]
[profiles.personal]
[[entry]]
profile = "base"
target = "~/.zshrc"
[[entry]]
profile = "work"
target = "~/.config/git/profile"
[[entry]]
profile = "personal"
target = "~/.config/git/profile"
"#;

    #[test]
    fn save_then_load_round_trips() {
        let f = fixture();
        let config = config(&["base", "work", "pi"]);

        config.save(&f.env).unwrap();

        assert!(MachineConfig::path(&f.env).starts_with(&f.env.config_dir));
        assert_eq!(MachineConfig::load(&f.env).unwrap(), config);
    }

    #[test]
    fn loads_a_full_config() {
        let f = fixture();
        fs::create_dir_all(&f.env.config_dir).unwrap();
        fs::write(
            MachineConfig::path(&f.env),
            "repo = \"~/dotfiles\"\nmachine = \"work-mac\"\nprofiles = [\"base\", \"work\", \"pi\"]\n",
        )
        .unwrap();

        let config = MachineConfig::load(&f.env).unwrap();

        assert_eq!(
            config.repo.resolve(&f.env.home),
            f.env.home.join("dotfiles")
        );
        assert_eq!(config.profiles.len(), 3);
    }

    #[test]
    fn a_config_without_the_settings_loads_with_their_defaults() {
        let f = fixture();
        fs::create_dir_all(&f.env.config_dir).unwrap();
        fs::write(
            MachineConfig::path(&f.env),
            "repo = \"~/dotfiles\"\nmachine = \"work-mac\"\nprofiles = [\"base\"]\n",
        )
        .unwrap();

        let config = MachineConfig::load(&f.env).unwrap();

        assert!(config.capture_on_track);
        assert_eq!(config.theme, Theme::Dark);
    }

    #[test]
    fn saving_writes_every_setting_with_its_value() {
        let f = fixture();

        config(&["base"]).save(&f.env).unwrap();

        let text = fs::read_to_string(MachineConfig::path(&f.env)).unwrap();
        assert!(text.contains("capture_on_track = true\n"), "{text}");
        assert!(text.contains("theme = \"dark\"\n"), "{text}");
    }

    #[test]
    fn settings_round_trip() {
        let f = fixture();
        let config = MachineConfig {
            capture_on_track: false,
            theme: Theme::Light,
            ..config(&["base"])
        };

        config.save(&f.env).unwrap();

        assert_eq!(MachineConfig::load(&f.env).unwrap(), config);
    }

    #[test]
    fn a_bad_setting_is_a_parse_error_naming_the_path() {
        let f = fixture();
        fs::create_dir_all(&f.env.config_dir).unwrap();
        let path = MachineConfig::path(&f.env);
        let base = "repo = \"~/dotfiles\"\nmachine = \"work-mac\"\nprofiles = [\"base\"]\n";
        for (setting, expected) in [
            ("theme = \"blue\"", "dark"),
            ("capture_on_track = \"yes\"", "capture_on_track"),
        ] {
            fs::write(&path, format!("{base}{setting}\n")).unwrap();

            let err = MachineConfig::load(&f.env).unwrap_err();

            assert!(
                matches!(&err, Error::Parse { path: p, .. } if *p == path),
                "{err:?}"
            );
            let message = match &err {
                Error::Parse { source, .. } => source.to_string(),
                _ => unreachable!(),
            };
            assert!(message.contains(expected), "{setting}: {message}");
        }
    }

    #[test]
    fn missing_config_is_a_read_error_naming_the_path() {
        let f = fixture();

        let err = MachineConfig::load(&f.env).unwrap_err();

        assert!(matches!(&err, Error::Read { path, .. } if path.ends_with(MACHINE_CONFIG_FILE)));
    }

    // The name goes into a commit trailer; a newline would add lines to the commit message.
    #[test]
    fn machine_names_are_one_printable_line() {
        for good in ["work-mac", "Jose's MacBook Pro", "café"] {
            assert!(MachineName::try_from(good.to_string()).is_ok(), "{good}");
        }
        for bad in [
            "",
            "   ",
            "work\nMachine: other",
            "tab\there",
            "x".repeat(65).as_str(),
        ] {
            let err = MachineName::try_from(bad.to_string()).unwrap_err();
            assert!(err.contains("machine name"), "{bad:?}: {err}");
        }
    }

    #[test]
    fn repo_may_be_absolute_but_not_relative() {
        let home = Path::new("/h");
        let absolute = RepoPath::try_from("/srv/dotfiles".to_string()).unwrap();

        assert_eq!(absolute.resolve(home), Path::new("/srv/dotfiles"));
        for bad in ["dotfiles", "", "~", "~/../x"] {
            assert!(RepoPath::try_from(bad.to_string()).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn non_overlapping_profiles_pass() {
        let manifest = manifest(GIT_PROFILES);

        let result = config(&["base", "work"]).check_profiles(&manifest, &fixture().env);

        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn unknown_chosen_profile_is_named() {
        let manifest = manifest(GIT_PROFILES);

        assert_eq!(
            clashes(&config(&["base", "laptop"]), &manifest),
            ["profile `laptop` isn't in dotlens.toml"]
        );
    }

    #[test]
    fn same_target_in_two_chosen_profiles_is_named() {
        let manifest = manifest(GIT_PROFILES);

        assert_eq!(
            clashes(&config(&["base", "work", "personal"]), &manifest),
            ["`work` and `personal` both hold `~/.config/git/profile`"]
        );
    }

    #[test]
    fn a_target_inside_another_profiles_folder_is_named() {
        let manifest = manifest(
            r#"
version = 1
[profiles.base]
[profiles.work]
[[entry]]
profile = "base"
target = "~/.config"
[[entry]]
profile = "work"
target = "~/.config/git/profile"
"#,
        );

        assert_eq!(
            clashes(&config(&["base", "work"]), &manifest),
            ["`base` holds `~/.config`, which contains `work`'s `~/.config/git/profile`"]
        );
    }

    #[test]
    fn every_clash_is_named() {
        let manifest = manifest(
            r#"
version = 1
[profiles.a]
[profiles.b]
[[entry]]
profile = "a"
target = "~/.zshrc"
[[entry]]
profile = "a"
target = "~/.gitconfig"
[[entry]]
profile = "b"
target = "~/.zshrc"
[[entry]]
profile = "b"
target = "~/.gitconfig"
"#,
        );

        assert_eq!(
            clashes(&config(&["a", "b"]), &manifest),
            [
                "`a` and `b` both hold `~/.zshrc`",
                "`a` and `b` both hold `~/.gitconfig`",
            ]
        );
    }

    #[test]
    fn a_profile_chosen_twice_is_named() {
        let manifest = manifest(GIT_PROFILES);

        assert_eq!(
            clashes(&config(&["base", "base"]), &manifest),
            ["profile `base` is listed twice"]
        );
    }
}
