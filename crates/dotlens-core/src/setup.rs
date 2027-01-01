//! Setting a machine up: a new data repo (`init`), or a clone of an existing one, then this
//! machine's config pointing at it.

use std::path::{Path, PathBuf};
use std::{fs, io};

use tempfile::TempDir;

use crate::context::Context;
use crate::fs_util::{self, TEMP_PREFIX, cant_write};
use crate::machine::{MachineConfig, MachineName, RepoPath};
use crate::manifest::{MANIFEST_FILE, Manifest, Profile};
use crate::paths::ProfileName;
use crate::{Env, Error, Result, git};

/// Creates a data repo at `repo` with one profile, commits its manifest, and sets this machine up
/// to use it. Refuses, creating nothing, when this machine is already set up or `repo` holds
/// anything; if the commit fails, the new folder is removed again.
pub fn init(env: Env, repo: &Path, machine: MachineName, profile: ProfileName) -> Result<Context> {
    check_new_repo(&env, repo)?;
    let created = create_repo(&env, repo, &machine, &profile);
    if let Err(err) = created {
        // Only remove what this created: the folder was missing or empty before.
        let _ = fs::remove_dir_all(repo);
        return Err(err);
    }
    set_up_machine(env, repo, machine, StartProfile::Existing(profile))
}

/// What [`init`] refuses, for a frontend to check before it asks anything.
pub fn check_new_repo(env: &Env, repo: &Path) -> Result<()> {
    refuse_if_set_up(env)?;
    // Often an old dotfiles repo, at the folder `init` picks by itself.
    if repo.join(".git").exists() {
        return Err(Error::RepoAlready(repo.to_path_buf()));
    }
    refuse_if_not_empty(repo)
}

fn create_repo(env: &Env, repo: &Path, machine: &MachineName, profile: &ProfileName) -> Result<()> {
    fs::create_dir_all(repo).map_err(|source| Error::Write {
        path: repo.to_path_buf(),
        source,
    })?;
    git::run(env, repo, &["init", "-q", "-b", "main"])?;
    let mut manifest = Manifest::new();
    manifest
        .profiles
        .insert(profile.clone(), Profile::default());
    manifest.save(repo)?;
    git::run(env, repo, &["add", "--", MANIFEST_FILE])?;
    let trailer = format!("Machine: {}", &**machine);
    git::run(
        env,
        repo,
        &[
            "commit",
            "-q",
            "-m",
            "Start a dotlens data repo",
            "-m",
            &trailer,
        ],
    )?;
    Ok(())
}

/// The profile a machine starts with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartProfile {
    Existing(ProfileName),
    /// Created empty while the machine is set up.
    New(ProfileName),
}

/// A clone this machine doesn't use yet. It waits in a temporary folder beside its destination, so
/// stopping while the frontend asks for the profile leaves the destination as it was. Dropping it
/// removes the clone.
#[derive(Debug)]
pub struct ClonedRepo {
    waiting: TempDir,
    /// The destination as it was given, for the config and messages.
    repo: PathBuf,
    /// The destination with links resolved: a folder can't be renamed over a link.
    resolved: PathBuf,
    manifest: Manifest,
}

impl ClonedRepo {
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// Puts the clone at its destination and sets this machine up to use it with `profile`. If
    /// that fails, the clone is removed and the destination is as it was.
    pub fn set_up(self, env: Env, machine: MachineName, profile: StartProfile) -> Result<Context> {
        let clone = waiting_clone(&self.waiting);
        let was_there = self.resolved.exists();
        // Fails if something was put at the destination since.
        fs::rename(&clone, &self.resolved).map_err(cant_write(&self.repo))?;
        set_up_machine(env, &self.repo, machine, profile).inspect_err(|_| {
            let _ = fs::rename(&self.resolved, &clone);
            if was_there {
                let _ = fs::create_dir(&self.resolved);
            }
        })
    }
}

/// The clone's place in its temporary folder. Git makes this one, with the person's usual
/// permissions; the temporary folder is private.
fn waiting_clone(waiting: &TempDir) -> PathBuf {
    waiting.path().join("repo")
}

/// Clones the data repo at `url`, to go to `repo` once the frontend has chosen this machine's
/// profile. Refuses when this machine is already set up, `repo` holds anything, or the clone has
/// no manifest.
pub fn clone_repo(env: &Env, url: &str, repo: &Path) -> Result<ClonedRepo> {
    refuse_if_set_up(env)?;
    refuse_if_not_empty(repo)?;
    let parent = repo.parent().unwrap_or(Path::new("/"));
    fs::create_dir_all(parent).map_err(cant_write(parent))?;
    let not_utf8 = || cant_write(repo)(io::Error::other("the path isn't UTF-8"));
    let shown = repo.to_str().ok_or_else(not_utf8)?;
    let resolved = fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf());
    let waiting = tempfile::Builder::new()
        .prefix(TEMP_PREFIX)
        .tempdir_in(resolved.parent().unwrap_or(Path::new("/")))
        .map_err(cant_write(repo))?;
    let clone = waiting_clone(&waiting);
    let destination = clone.to_str().ok_or_else(not_utf8)?;
    // Checked out only once the bytes are kept exact, whatever the person's line ending settings.
    let args = ["clone", "-q", "--no-checkout", "--", url, destination];
    git::run(env, parent, &args).map_err(|err| match err {
        Error::Git { args, stderr } => Error::Git {
            args: args.replace(destination, shown),
            stderr,
        },
        err => err,
    })?;
    check_out(env, url, &clone)?;
    let text = fs_util::read(&Manifest::path(&clone))?;
    Ok(ClonedRepo {
        manifest: Manifest::parse(&text, Manifest::path(repo))?,
        waiting,
        repo: repo.to_path_buf(),
        resolved,
    })
}

/// Fills a fresh clone's folder. Refuses one without a manifest.
fn check_out(env: &Env, url: &str, repo: &Path) -> Result<()> {
    let manifest = format!("HEAD:{MANIFEST_FILE}");
    match git::run(env, repo, &["cat-file", "-e", &manifest]) {
        Ok(_) => {}
        Err(Error::Git { .. }) => return Err(Error::NotADataRepo(url.to_string())),
        Err(err) => return Err(err),
    }
    git::keep_bytes_exact(env, repo)?;
    git::run(env, repo, &["checkout", "-q", "HEAD"])?;
    Ok(())
}

/// Writes this machine's config for the data repo at `repo` and loads it, with a new profile
/// committed first. If this machine was set up before, the old records that don't say what's here
/// now are dropped. Refuses, writing nothing, when an existing profile isn't in the manifest or a
/// new one's name is taken.
fn set_up_machine(
    env: Env,
    repo: &Path,
    machine: MachineName,
    profile: StartProfile,
) -> Result<Context> {
    refuse_if_set_up(&env)?;
    let repo_path = match repo.strip_prefix(&env.home) {
        Ok(relative) => format!("~/{}", relative.display()),
        Err(_) => repo.display().to_string(),
    };
    let stored = RepoPath::try_from(repo_path).map_err(|message| Error::EditManifest {
        path: MachineConfig::path(&env),
        message,
    })?;
    let manifest = Manifest::load(repo)?;
    let (name, new) = match profile {
        StartProfile::Existing(name) => {
            manifest.check_has(&name)?;
            (name, false)
        }
        StartProfile::New(name) => {
            manifest.check_new_profile(&name)?;
            (name, true)
        }
    };
    MachineConfig::new(stored, machine, vec![name.clone()]).save(&env)?;
    let saved = MachineConfig::path(&env);
    let load = || {
        if new {
            Context::load_unchecked(env.clone())?.commit_new_profile(&name, false)?;
        }
        let mut ctx = Context::load(env)?;
        ctx.forget_mismatched_records(&name)?;
        Ok(ctx)
    };
    load().inspect_err(|_| {
        let _ = fs::remove_file(saved);
    })
}

fn refuse_if_set_up(env: &Env) -> Result<()> {
    let config = MachineConfig::path(env);
    if config.exists() {
        return Err(Error::AlreadySetUp(config));
    }
    Ok(())
}

/// A missing or empty folder is fine; anything else might be the user's.
fn refuse_if_not_empty(path: &Path) -> Result<()> {
    match fs::read_dir(path).map(|mut entries| entries.next().is_some()) {
        Ok(true) => Err(Error::FolderNotEmpty(path.to_path_buf())),
        Ok(false) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(Error::Read {
            path: path.to_path_buf(),
            source,
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::*;
    use crate::git::tests::{git, git_with_config, isolated_git, write_script};
    use crate::state::StateLock;

    struct Home {
        dir: TempDir,
        env: Env,
    }

    fn home() -> Home {
        let dir = TempDir::new().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let env = Env::from_vars(|name| (name == "HOME").then(|| OsString::from(&home))).unwrap();
        let env = Env {
            git: isolated_git(dir.path()),
            ..env
        };
        Home { dir, env }
    }

    fn name(machine: &str) -> MachineName {
        MachineName::try_from(machine.to_string()).unwrap()
    }

    fn profile(name: &str) -> ProfileName {
        ProfileName::try_from(name.to_string()).unwrap()
    }

    fn existing(name: &str) -> StartProfile {
        StartProfile::Existing(profile(name))
    }

    /// What's in home, by name, without the folders dotlens keeps its own files in.
    fn in_home(h: &Home) -> Vec<String> {
        let entries = fs::read_dir(&h.env.home).unwrap();
        let mut names: Vec<String> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name != ".config" && name != ".local")
            .collect();
        names.sort();
        names
    }

    #[test]
    fn init_creates_the_repo_commits_the_manifest_and_sets_the_machine_up() {
        let h = home();
        let repo = h.env.home.join("dotfiles");

        let ctx = init(h.env.clone(), &repo, name("mini"), profile("base")).unwrap();

        assert!(ctx.manifest().profiles.contains_key(&profile("base")));
        let log = git(
            &repo,
            &["log", "--format=%s|%(trailers:key=Machine,valueonly)"],
        );
        assert_eq!(log.trim(), "Start a dotlens data repo|mini");
        assert!(git(&repo, &["status", "--porcelain"]).is_empty());
        let config = MachineConfig::load(&h.env).unwrap();
        assert_eq!(String::from(config.repo), "~/dotfiles");
        assert_eq!(config.profiles, [profile("base")]);
        assert!(ctx.status().unwrap().files.is_empty());
    }

    #[test]
    fn init_outside_home_stores_the_absolute_path() {
        let h = home();
        let repo = h.dir.path().join("elsewhere/dotfiles");

        init(h.env.clone(), &repo, name("mini"), profile("base")).unwrap();

        let config = MachineConfig::load(&h.env).unwrap();
        assert_eq!(config.repo.resolve(&h.env.home), repo);
    }

    #[test]
    fn init_refuses_when_the_machine_is_already_set_up() {
        let h = home();
        init(
            h.env.clone(),
            &h.env.home.join("a"),
            name("mini"),
            profile("base"),
        )
        .unwrap();
        let second = h.env.home.join("b");

        let err = init(h.env.clone(), &second, name("mini"), profile("base")).unwrap_err();

        assert!(matches!(err, Error::AlreadySetUp(_)), "{err}");
        assert!(!second.exists());
    }

    #[test]
    fn init_on_an_old_dotfiles_repo_says_how_to_go_on() {
        let h = home();
        let repo = h.env.home.join("dotfiles");
        crate::git::tests::init_repo(&repo);
        let head = git(&repo, &["rev-parse", "HEAD"]);

        let err = init(h.env.clone(), &repo, name("mini"), profile("base")).unwrap_err();

        assert!(matches!(err, Error::RepoAlready(_)), "{err}");
        assert!(err.to_string().contains("dotlens init ~/dotlens-data"));
        assert_eq!(git(&repo, &["rev-parse", "HEAD"]), head);
        assert!(!MachineConfig::path(&h.env).exists());
    }

    #[test]
    fn init_refuses_a_folder_that_isnt_empty() {
        let h = home();
        let repo = h.env.home.join("dotfiles");
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join("notes.txt"), "mine").unwrap();

        let err = init(h.env.clone(), &repo, name("mini"), profile("base")).unwrap_err();

        assert!(matches!(err, Error::FolderNotEmpty(_)), "{err}");
        assert_eq!(fs::read_dir(&repo).unwrap().count(), 1);
        assert!(!MachineConfig::path(&h.env).exists());
    }

    #[test]
    fn init_removes_the_new_repo_when_the_commit_fails() {
        let h = home();
        // A git whose commits fail, like a pre-commit hook rejecting them.
        let failing = h.dir.path().join("failing-git");
        let script = format!(
            "#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = commit ] && {{ echo rejected >&2; exit 1; }}; done\nexec {} \"$@\"\n",
            h.env.git.display()
        );
        write_script(&failing, &script);
        let env = Env {
            git: failing,
            ..h.env.clone()
        };
        let repo = env.home.join("dotfiles");

        let err = init(env.clone(), &repo, name("mini"), profile("base")).unwrap_err();

        assert!(matches!(err, Error::Git { .. }), "{err}");
        assert!(!repo.exists());
        assert!(!MachineConfig::path(&env).exists());
    }

    /// A data repo on "another machine", published as a bare hub.
    fn hub(h: &Home, manifest: Option<&str>) -> PathBuf {
        let source = h.dir.path().join("source");
        crate::git::tests::init_repo(&source);
        if let Some(manifest) = manifest {
            fs::write(source.join(MANIFEST_FILE), manifest).unwrap();
            git(&source, &["add", "-A"]);
            git(&source, &["commit", "-q", "-m", "manifest"]);
        }
        let hub = h.dir.path().join("hub.git");
        git(
            h.dir.path(),
            &[
                "clone",
                "-q",
                "--bare",
                source.to_str().unwrap(),
                hub.to_str().unwrap(),
            ],
        );
        hub
    }

    #[test]
    fn clone_then_set_up_gives_a_working_machine() {
        let h = home();
        let hub = hub(&h, Some("version = 1\n[profiles.base]\n[profiles.work]\n"));
        let repo = h.env.home.join("dotfiles");

        let cloned = clone_repo(&h.env, hub.to_str().unwrap(), &repo).unwrap();
        assert_eq!(cloned.manifest().profiles.len(), 2);
        let ctx = cloned
            .set_up(h.env.clone(), name("laptop"), existing("work"))
            .unwrap();

        assert_eq!(ctx.config().profiles, [profile("work")]);
        assert_eq!(ctx.state().machine.name, "laptop");
    }

    #[test]
    fn a_new_profile_is_committed_and_used() {
        let h = home();
        let hub = hub(&h, Some("version = 1\n# The office.\n[profiles.work]\n"));
        let repo = h.env.home.join("dotfiles");
        let cloned = clone_repo(&h.env, hub.to_str().unwrap(), &repo).unwrap();

        let ctx = cloned
            .set_up(
                h.env.clone(),
                name("laptop"),
                StartProfile::New(profile("personal")),
            )
            .unwrap();

        assert_eq!(ctx.config().profiles, [profile("personal")]);
        assert_eq!(ctx.manifest().profiles.len(), 2);
        let log = git(
            &repo,
            &[
                "log",
                "-1",
                "--format=%s|%(trailers:key=Machine,valueonly,separator=)",
            ],
        );
        assert_eq!(log.trim(), "Add profile personal|laptop");
        assert!(git(&repo, &["status", "--porcelain"]).is_empty());
        let text = fs::read_to_string(repo.join(MANIFEST_FILE)).unwrap();
        assert!(text.contains("# The office."), "{text}");
    }

    #[test]
    fn a_new_profile_that_cant_be_committed_leaves_nothing() {
        let h = home();
        let hub = hub(&h, Some("version = 1\n[profiles.work]\n"));
        let repo = h.env.home.join("dotfiles");
        let set_up = |new: &str| {
            let cloned = clone_repo(&h.env, hub.to_str().unwrap(), &repo).unwrap();
            let new = StartProfile::New(profile(new));
            cloned.set_up(h.env.clone(), name("laptop"), new)
        };
        let root = git::root_commit(&h.env, &hub).unwrap();

        let taken = set_up("Work").unwrap_err();
        let held = StateLock::acquire(&h.env, &root).unwrap();
        let locked = set_up("personal").unwrap_err();
        drop(held);

        assert!(
            matches!(taken, Error::ProfileNameTooClose { .. }),
            "{taken}"
        );
        assert!(matches!(locked, Error::Locked { .. }), "{locked}");
        assert!(!MachineConfig::path(&h.env).exists());
        assert_eq!(in_home(&h), [""; 0]);
        set_up("personal").unwrap();
    }

    // What a clone stopped at the profile question leaves: its folder is still waiting.
    #[test]
    fn a_clone_that_was_stopped_doesnt_block_the_next() {
        let h = home();
        let hub = hub(&h, Some("version = 1\n[profiles.base]\n"));
        let repo = h.env.home.join("dotfiles");
        let stopped = clone_repo(&h.env, hub.to_str().unwrap(), &repo).unwrap();
        assert!(!repo.exists());

        clone_repo(&h.env, hub.to_str().unwrap(), &repo)
            .unwrap()
            .set_up(h.env.clone(), name("laptop"), existing("base"))
            .unwrap();

        drop(stopped);
        assert_eq!(in_home(&h), ["dotfiles"]);
    }

    #[test]
    fn a_folder_made_at_the_destination_meanwhile_is_left_alone() {
        let h = home();
        let hub = hub(&h, Some("version = 1\n[profiles.base]\n"));
        let repo = h.env.home.join("dotfiles");
        let cloned = clone_repo(&h.env, hub.to_str().unwrap(), &repo).unwrap();
        fs::create_dir(&repo).unwrap();
        fs::write(repo.join("notes.txt"), "mine").unwrap();

        let set_up = cloned.set_up(h.env.clone(), name("laptop"), existing("base"));

        assert!(matches!(set_up.unwrap_err(), Error::Write { .. }));
        assert_eq!(fs::read_to_string(repo.join("notes.txt")).unwrap(), "mine");
        assert_eq!(in_home(&h), ["dotfiles"]);
        assert!(!MachineConfig::path(&h.env).exists());
    }

    #[test]
    fn a_clone_can_go_to_a_link_to_an_empty_folder() {
        let h = home();
        let hub = hub(&h, Some("version = 1\n[profiles.base]\n"));
        let real = h.dir.path().join("disk/dotfiles");
        fs::create_dir_all(&real).unwrap();
        let repo = h.env.home.join("dotfiles");
        std::os::unix::fs::symlink(&real, &repo).unwrap();

        clone_repo(&h.env, hub.to_str().unwrap(), &repo)
            .unwrap()
            .set_up(h.env.clone(), name("laptop"), existing("base"))
            .unwrap();

        assert!(repo.is_symlink());
        assert!(real.join(MANIFEST_FILE).exists());
        let config = MachineConfig::load(&h.env).unwrap();
        assert_eq!(String::from(config.repo), "~/dotfiles");
    }

    #[test]
    fn a_clone_that_fails_names_the_folder_asked_for() {
        let h = home();
        let repo = h.env.home.join("dotfiles");

        let err = clone_repo(&h.env, "/no/such/repo", &repo).unwrap_err();

        let said = format!("/no/such/repo {}` failed", repo.display());
        assert!(err.to_string().contains(&said), "{err}");
        assert_eq!(in_home(&h), [""; 0]);
    }

    // With no record of the match, the first edit here would read as a conflict.
    #[test]
    fn the_files_that_already_match_a_clone_can_be_recorded() {
        let h = home();
        let there = h.dir.path().join("there");
        crate::git::tests::init_repo(&there);
        let manifest =
            "version = 1\n[profiles.base]\n[[entry]]\nprofile = \"base\"\ntarget = \"~/.zshrc\"\n";
        fs::write(there.join(MANIFEST_FILE), manifest).unwrap();
        fs::create_dir_all(there.join("base")).unwrap();
        fs::write(there.join("base/.zshrc"), "same\n").unwrap();
        git(&there, &["add", "-A"]);
        git(&there, &["commit", "-qm", "files"]);
        let live = h.env.home.join(".zshrc");
        fs::write(&live, "same\n").unwrap();
        let repo = h.env.home.join("dotfiles");
        let cloned = clone_repo(&h.env, there.to_str().unwrap(), &repo).unwrap();

        let mut ctx = cloned
            .set_up(h.env.clone(), name("laptop"), existing("base"))
            .unwrap();

        ctx.record_matching().unwrap();

        fs::write(&live, "newer\n").unwrap();
        assert_eq!(
            ctx.status().unwrap().files[0].state,
            crate::State::ChangedHere { mode_only: false }
        );
    }

    #[test]
    fn clone_of_a_repo_without_a_manifest_is_refused_and_removed() {
        let h = home();
        let hub = hub(&h, None);
        let repo = h.env.home.join("dotfiles");

        let err = clone_repo(&h.env, hub.to_str().unwrap(), &repo).unwrap_err();

        assert!(matches!(err, Error::NotADataRepo(_)), "{err}");
        assert_eq!(in_home(&h), [""; 0]);
    }

    #[test]
    fn clone_refuses_when_the_machine_is_already_set_up() {
        let h = home();
        init(
            h.env.clone(),
            &h.env.home.join("a"),
            name("mini"),
            profile("base"),
        )
        .unwrap();
        let hub = hub(&h, Some("version = 1\n[profiles.base]\n"));

        let err = clone_repo(&h.env, hub.to_str().unwrap(), &h.env.home.join("b")).unwrap_err();

        assert!(matches!(err, Error::AlreadySetUp(_)), "{err}");
    }

    #[test]
    fn set_up_refuses_a_profile_the_manifest_doesnt_have() {
        let h = home();
        let hub = hub(&h, Some("version = 1\n[profiles.base]\n"));
        let repo = h.env.home.join("dotfiles");
        let cloned = clone_repo(&h.env, hub.to_str().unwrap(), &repo).unwrap();

        let err = cloned
            .set_up(h.env.clone(), name("laptop"), existing("work"))
            .unwrap_err();

        assert_eq!(
            err.to_string(),
            "dotlens.toml has no profile `work`; it has base"
        );
        assert!(!MachineConfig::path(&h.env).exists());
        assert_eq!(in_home(&h), [""; 0]);
    }

    // Checked out with other line endings, every file would read as changed in the data repo.
    #[test]
    fn a_clone_holds_the_bytes_committed_whatever_the_persons_line_ending_settings() {
        let h = home();
        let there = h.dir.path().join("there");
        crate::git::tests::init_repo(&there);
        fs::write(there.join(MANIFEST_FILE), "version = 1\n[profiles.base]\n").unwrap();
        fs::write(there.join("lf"), "a\nb\n").unwrap();
        fs::write(there.join(".gitattributes"), "* text eol=crlf\n").unwrap();
        git(&there, &["-c", "core.safecrlf=false", "add", "-A"]);
        git(&there, &["commit", "-qm", "files"]);
        let env = Env {
            git: git_with_config(h.dir.path(), "[core]\n\tautocrlf = true\n"),
            ..h.env.clone()
        };
        let here = h.env.home.join("dotfiles");

        let cloned = clone_repo(&env, there.to_str().unwrap(), &here).unwrap();
        cloned
            .set_up(env, name("laptop"), existing("base"))
            .unwrap();

        assert_eq!(fs::read_to_string(here.join("lf")).unwrap(), "a\nb\n");
        assert_eq!(git(&here, &["status", "--porcelain"]), "");
    }

    #[test]
    fn a_clone_of_an_empty_repo_is_refused_and_removed() {
        let h = home();
        let there = h.dir.path().join("there");
        fs::create_dir_all(&there).unwrap();
        git(&there, &["init", "-q"]);
        let here = h.env.home.join("dotfiles");

        let err = clone_repo(&h.env, there.to_str().unwrap(), &here).unwrap_err();

        assert!(matches!(err, Error::NotADataRepo(_)), "{err}");
        assert!(!here.exists());
    }

    // With the clone or the config left, the next try would be refused.
    #[test]
    fn a_set_up_that_cant_load_leaves_no_clone_and_no_machine_config() {
        let h = home();
        let hub = hub(&h, Some("version = 1\n[profiles.base]\n"));
        let repo = h.env.home.join("dotfiles");
        // A sync state left by a newer dotlens.
        let root = git::root_commit(&h.env, &hub).unwrap();
        let state = crate::SyncState::path(&h.env, &root).unwrap();
        fs::create_dir_all(state.parent().unwrap()).unwrap();
        fs::write(&state, "{\"version\": 99}").unwrap();

        let set_up = || {
            let cloned = clone_repo(&h.env, hub.to_str().unwrap(), &repo).unwrap();
            cloned.set_up(h.env.clone(), name("mini"), existing("base"))
        };

        assert!(set_up().is_err());
        assert!(!MachineConfig::path(&h.env).exists());
        assert!(!repo.exists());
        // An empty folder that was there before the clone stays.
        fs::create_dir(&repo).unwrap();
        assert!(set_up().is_err());
        assert_eq!(fs::read_dir(&repo).unwrap().count(), 0);
        fs::remove_file(&state).unwrap();
        set_up().unwrap();
    }

    // Another profile may have written a file since this machine used this one. Compared with the
    // old record, that would read as a change made here, for a plain capture to put in this profile.
    #[test]
    fn set_up_again_drops_the_records_that_say_something_else_than_whats_here() {
        let h = home();
        let repo = h.env.home.join("dotfiles");
        let mut ctx = init(h.env.clone(), &repo, name("mini"), profile("base")).unwrap();
        for path in [".zshrc", ".bashrc"] {
            fs::write(h.env.home.join(path), "x").unwrap();
            let path = crate::HomePath::try_from(format!("~/{path}")).unwrap();
            let plan = ctx.plan_track(&path, &profile("base")).unwrap();
            ctx.apply_track(plan).unwrap();
        }
        let moved = h.dir.path().join("moved");
        let again = || {
            fs::rename(&repo, &moved).unwrap();
            fs::remove_file(MachineConfig::path(&h.env)).unwrap();
            let cloned = clone_repo(&h.env, moved.to_str().unwrap(), &repo).unwrap();
            cloned.set_up(h.env.clone(), name("mini"), existing("base"))
        };
        fs::write(h.env.home.join(".zshrc"), "another profile's").unwrap();

        let ctx = again().unwrap();

        let kept: Vec<_> = ctx.state().entries.keys().collect();
        assert_eq!(kept, ["base/.bashrc"]);
        let saved = Context::load(h.env.clone()).unwrap();
        assert_eq!(saved.state(), ctx.state());

        // An old record it can't drop would do that harm, so the machine isn't set up.
        fs::remove_dir_all(&moved).unwrap();
        fs::write(h.env.home.join(".bashrc"), "another profile's").unwrap();
        let _held = StateLock::acquire(&h.env, &saved.state().repo.root_commit).unwrap();
        assert!(matches!(again().unwrap_err(), Error::Locked { .. }));
        assert!(!MachineConfig::path(&h.env).exists());
    }

    /// Tracks `path` in `profile` as a commit of `ctx`'s, and returns the id in its trailer.
    fn track_a_file(ctx: &mut Context, path: &str, profile: &ProfileName) -> String {
        let path = crate::HomePath::try_from(path.to_string()).unwrap();
        fs::write(path.under(&ctx.env().home), "x").unwrap();
        ctx.track(&path, profile).unwrap();
        let format = "--format=%(trailers:key=Machine-Id,valueonly)";
        git(ctx.repo(), &["log", "-1", format]).trim().to_string()
    }

    fn saved_id(ctx: &Context) -> String {
        let path = crate::SyncState::path(ctx.env(), &ctx.state().repo.root_commit).unwrap();
        let state: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        state["machine"]["id"].as_str().unwrap().to_string()
    }

    // Nothing is saved by setting up, and a machine id is made up again until it is.
    #[test]
    fn the_commits_after_init_and_clone_carry_the_id_thats_saved() {
        let h = home();
        let repo = h.env.home.join("dotfiles");
        let mut created = init(h.env.clone(), &repo, name("mini"), profile("base")).unwrap();
        let other = home();
        let there = other.env.home.join("dotfiles");
        let mut cloned = clone_repo(&other.env, repo.to_str().unwrap(), &there)
            .unwrap()
            .set_up(other.env.clone(), name("laptop"), existing("base"))
            .unwrap();

        let mut ids = Vec::new();
        for ctx in [&mut created, &mut cloned] {
            let first = track_a_file(ctx, "~/.zshrc", &profile("base"));
            assert_eq!(first, saved_id(ctx));
            assert_eq!(track_a_file(ctx, "~/.bashrc", &profile("base")), first);
            assert_eq!(saved_id(ctx), first);
            ids.push(first);
        }

        assert_ne!(ids[0], ids[1]);
    }
}
