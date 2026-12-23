//! Links into another git repo, as Stow and symlink scripts leave them: the real file is in an old
//! dotfiles repo, and home has a link to it. Syncing the link would give other machines one that
//! leads nowhere, so tracking such a path puts a copy of the content in the link's place first,
//! after a backup. The old repo is only read.

use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;
use tempfile::TempDir;
use walkdir::WalkDir;

use crate::backup::{self, BackupEntry, BackupKind};
use crate::compare::FileState;
use crate::content::{Content, Write, read_live, write_contents};
use crate::context::Context;
use crate::paths::HomePath;
use crate::rules::Rules;
use crate::track::{Track, TrackOutcome, TrackPlan};
use crate::{Error, Result};

/// A link whose content is in another git repo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RepoLink {
    pub path: HomePath,
    /// The file or folder it leads to, every link on the way resolved.
    pub to: PathBuf,
    /// The same, to show: `~/` for home.
    pub shown: String,
    /// The repo that holds it, to show.
    pub repo: String,
    pub folder: bool,
    /// What the copy holds: 1 for a file, everything in a folder.
    pub files: usize,
    pub bytes: u64,
}

/// Replacing links with copies, and the track that follows, for a frontend to show and confirm as
/// one. Read-only outside the engine, so what's applied is what was planned.
#[derive(Debug)]
pub struct LinkPlan {
    links: Vec<RepoLink>,
    track: TrackPlan,
}

impl LinkPlan {
    /// The links a copy takes the place of: the path itself, or ones in it that get tracked.
    pub fn links(&self) -> &[RepoLink] {
        &self.links
    }

    pub fn track(&self) -> &TrackPlan {
        &self.track
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkOutcome {
    pub track: TrackOutcome,
    /// The backup that puts the links back.
    pub backup: String,
}

impl Context {
    /// What tracking `track` does when it's a link into another git repo, or a folder that holds
    /// some: their content is planned as if it were here already. `None` when nothing it would
    /// track is such a link, or with [`Track::keep_links`]; then it's a plain
    /// [`Context::plan_track`]. `capture` also captures, in the same commit. Reads only.
    pub fn plan_track_links(&self, track: &Track, capture: bool) -> Result<Option<LinkPlan>> {
        let mut links = match track.keep_links {
            true => Vec::new(),
            false => self.repo_links(&track.path)?,
        };
        if links.is_empty() {
            return Ok(None);
        }
        self.refuse_data_repo(&track.path)?;
        // A home that holds only this path, with the content in place of the links. Everything
        // that plans a track reads it as if it were the real one.
        let stage = TempDir::new().map_err(cant_write(&std::env::temp_dir()))?;
        self.fill_stage(&track.path, &links, stage.path())?;
        let staged = self.with_home(stage.path());
        let plan = staged.plan_track_content(track, capture)?;
        let taken = staged.paths_taken(&plan)?;
        links.retain(|link| {
            link.path == track.path
                || taken
                    .iter()
                    .any(|path| *path == link.path || link.path.contains(path))
        });
        if links.is_empty() {
            return Ok(None);
        }
        let plan = plan.in_home(&self.env.home);
        Ok(Some(LinkPlan { links, track: plan }))
    }

    /// Backs up the links, puts the copies in their place, and applies the track. Refuses when a
    /// link or its content changed since the plan. When the track fails, the links are put back.
    pub fn apply_track_links(&mut self, plan: LinkPlan) -> Result<LinkOutcome> {
        let txn = self.begin(None)?;
        let mut moved = Vec::new();
        for link in &plan.links {
            let found = self.repo_link(&link.path.under(&self.env.home));
            if found.is_none_or(|(to, _)| to != link.to) {
                moved.push(link.path.to_string());
            }
        }
        if !moved.is_empty() {
            return Err(Error::ChangedSincePlan(moved));
        }

        // Every copy is ready beside its link before the first link goes.
        let profile = plan.track.entry().profile.clone();
        let mut entries = Vec::new();
        let mut copies = Vec::new();
        for link in &plan.links {
            let at = link.path.under(&self.env.home);
            let (copy, after, inside) = if link.folder {
                let copy = copy_beside(&at, &link.to)?;
                let inside = states(copy.path())?;
                (Copy::Folder(copy), None, inside)
            } else {
                let content = read_live(&link.to)?;
                let after = content.state();
                (Copy::File(content), after, Vec::new())
            };
            let entry = |path: HomePath, before, after| {
                let repo_path = format!("{profile}/{}", path.relative());
                let record = self.state.entries.get(&repo_path).cloned();
                BackupEntry {
                    path,
                    repo_path,
                    before,
                    after,
                    record,
                }
            };
            let was = read_live(&at)?;
            entries.push((entry(link.path.clone(), was.state(), after), was));
            for (inside, state) in inside {
                let path = HomePath::try_from(format!("{}/{inside}", link.path))
                    .map_err(|_| Error::NotCopied(link.to.join(&inside)))?;
                entries.push((entry(path, None, Some(state)), Content::Absent));
            }
            copies.push((at, copy));
        }
        // What was planned is what the copies hold.
        for item in plan.track.capture_items() {
            let copied = entries.iter().find(|(entry, _)| entry.path == item.path);
            if copied.is_some_and(|(entry, _)| entry.after != item.live) {
                moved.push(item.path.to_string());
            }
        }
        if !moved.is_empty() {
            return Err(Error::ChangedSincePlan(moved));
        }
        let backed_up: Vec<(BackupEntry, &Content)> = entries
            .iter()
            .map(|(entry, content)| (entry.clone(), content))
            .collect();
        let backup = backup::create(
            &self.env,
            &self.state.repo.root_commit,
            &txn.head,
            BackupKind::Track,
            &backed_up,
        )?;
        drop(txn);

        let applied = copies
            .into_iter()
            .try_for_each(|(at, copy)| copy.replace(&at))
            .and_then(|()| self.apply_track(plan.track));
        match applied {
            Ok(track) => {
                backup::prune(&self.env)?;
                Ok(LinkOutcome { track, backup })
            }
            Err(err) => {
                // Nothing was tracked, so the links go back, and there's nothing left to undo.
                self.undo_restore(&backup)?;
                backup::discard(&self.env, &backup)?;
                Err(err)
            }
        }
    }

    /// The other git repo `path` leads into when it's a link into one: what it leads to, and the
    /// repo. Links into dotlens's own data repo aren't, nor any link when home itself is in git.
    pub(crate) fn repo_link(&self, path: &Path) -> Option<(PathBuf, String)> {
        repo_link(&self.env.home, &self.repo, path)
    }

    /// `path` when it's a link into another repo, else the ones in the folder. What the built-in
    /// lists leave out isn't looked at.
    fn repo_links(&self, path: &HomePath) -> Result<Vec<RepoLink>> {
        let home = &self.env.home;
        let rules = Rules::for_home(home)?;
        let mut links = Vec::new();
        let walk = WalkDir::new(path.under(home))
            .follow_links(false)
            .follow_root_links(false)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|entry| !rules.prunes(entry.path(), entry.file_type().is_dir()));
        // What can't be read is the scan's to report.
        for entry in walk.filter_map(|entry| entry.ok()) {
            let Some((to, repo)) = self.repo_link(entry.path()) else {
                continue;
            };
            let relative = entry.path().strip_prefix(home).ok().and_then(Path::to_str);
            let Some(path) = relative.and_then(|p| HomePath::try_from(format!("~/{p}")).ok())
            else {
                continue;
            };
            let folder = to.is_dir();
            let (files, bytes) = size(&to);
            links.push(RepoLink {
                path,
                shown: shown(home, &to),
                to,
                repo,
                folder,
                files,
                bytes,
            });
        }
        Ok(links)
    }

    /// Fills `stage`, a home for planning, with what's at `path`: the content in place of `links`,
    /// and without what the built-in lists leave out.
    fn fill_stage(&self, path: &HomePath, links: &[RepoLink], stage: &Path) -> Result<()> {
        let rules = Rules::for_home(&self.env.home)?;
        // Named by where it will be in home, whatever it's read from.
        let copy = |from: &Path, at: &HomePath| {
            let live = at.under(&self.env.home);
            let skip = |inside: &Path, is_dir| rules.prunes(&live.join(inside), is_dir);
            copy_tree(from, &at.under(stage), &skip)
        };
        if !links.iter().any(|link| link.path == *path) {
            copy(&path.under(&self.env.home), path)?;
        }
        for link in links {
            let at = link.path.under(stage);
            if at.is_symlink() {
                fs::remove_file(&at).map_err(cant_write(&at))?;
            }
            copy(&link.to, &link.path)?;
        }
        Ok(())
    }
}

/// See [`Context::repo_link`].
pub(crate) fn repo_link(home: &Path, data_repo: &Path, path: &Path) -> Option<(PathBuf, String)> {
    if !path.is_symlink() {
        return None;
    }
    let to = path.canonicalize().ok()?;
    let repo = to.ancestors().find(|at| at.join(".git").exists())?;
    let home = home.canonicalize().ok()?;
    let data = data_repo.canonicalize().ok();
    if home.starts_with(repo) || data.as_deref() == Some(repo) {
        return None;
    }
    let repo = shown(&home, repo);
    Some((to, repo))
}

/// `path`, every link on it resolved, with `~/` for home.
fn shown(home: &Path, path: &Path) -> String {
    let home = home.canonicalize().unwrap_or(home.to_path_buf());
    match path.strip_prefix(home) {
        Ok(inside) => format!("~/{}", inside.display()),
        Err(_) => path.display().to_string(),
    }
}

/// A copy ready to take a link's place.
enum Copy {
    File(Content),
    /// In a folder of its own beside the link.
    Folder(TempDir),
}

impl Copy {
    fn replace(self, at: &Path) -> Result<()> {
        match self {
            Copy::File(content) => {
                let write = Write {
                    target: at.to_path_buf(),
                    content: &content,
                    mode: None,
                };
                write_contents(&[write], &mut || Ok(()))
            }
            Copy::Folder(copy) => {
                fs::remove_file(at).map_err(cant_write(at))?;
                let from = copy.path().join(COPY);
                fs::rename(from, at).map_err(cant_write(at))
            }
        }
    }
}

/// The copy's name in its own folder.
const COPY: &str = "copy";

/// Everything in the folder `from`, copied to a folder beside `at`, so a rename puts it there.
fn copy_beside(at: &Path, from: &Path) -> Result<TempDir> {
    let folder = at.parent().unwrap_or(Path::new("/"));
    let copy = tempfile::Builder::new()
        .prefix(crate::fs_util::TEMP_PREFIX)
        .tempdir_in(folder)
        .map_err(cant_write(at))?;
    copy_tree(from, &copy.path().join(COPY), &|_, _| false)?;
    Ok(copy)
}

/// Copies a file, or a folder and everything in it but what `skip` says (a path below `from`, and
/// whether it's a folder), with modes. A link that stays inside the folder stays a link; one that
/// leaves it becomes a copy of what it leads to, since it would lead elsewhere from the new place.
fn copy_tree(from: &Path, to: &Path, skip: &dyn Fn(&Path, bool) -> bool) -> Result<()> {
    if let Some(folder) = to.parent() {
        fs::create_dir_all(folder).map_err(cant_write(folder))?;
    }
    if !from.is_dir() {
        return copy_file(from, to);
    }
    let walk = WalkDir::new(from)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            let inside = entry.path().strip_prefix(from).unwrap_or(entry.path());
            entry.depth() == 0 || !skip(inside, entry.file_type().is_dir())
        });
    let mut folders = Vec::new();
    for entry in walk {
        let entry = entry.map_err(|err| Error::Read {
            path: err.path().unwrap_or(from).to_path_buf(),
            source: err.into_io_error().unwrap_or(io::ErrorKind::Other.into()),
        })?;
        let inside = entry.path().strip_prefix(from).unwrap_or(entry.path());
        let target = match inside.as_os_str().is_empty() {
            true => to.to_path_buf(),
            false => to.join(inside),
        };
        let kind = entry.file_type();
        if kind.is_dir() {
            fs::create_dir(&target).map_err(cant_write(&target))?;
            folders.push((entry.path().to_path_buf(), target));
        } else if kind.is_symlink() {
            copy_link(from, entry.path(), &target, skip)?;
        } else if kind.is_file() {
            copy_file(entry.path(), &target)?;
        } else {
            return Err(Error::NotCopied(entry.into_path()));
        }
    }
    // Modes last, the deepest first: a folder may not let anything be put in it.
    for (from, to) in folders.iter().rev() {
        let mode = fs::metadata(from).map_err(cant_read(from))?.permissions();
        fs::set_permissions(to, mode).map_err(cant_write(to))?;
    }
    Ok(())
}

/// Copies a file with its mode. On a Mac's own disk this shares the contents until one changes.
fn copy_file(from: &Path, to: &Path) -> Result<()> {
    fs::copy(from, to).map(|_| ()).map_err(cant_read(from))
}

/// Copies `link`, somewhere in the folder `from`, to `to`; see [`copy_tree`].
fn copy_link(
    from: &Path,
    link: &Path,
    to: &Path,
    skip: &dyn Fn(&Path, bool) -> bool,
) -> Result<()> {
    let text = fs::read_link(link).map_err(cant_read(link))?;
    let leads_to = normal(&link.parent().unwrap_or(from).join(&text));
    let real = link.canonicalize().ok();
    let content = real.filter(|real| !leads_to.starts_with(from) && !from.starts_with(real));
    match content {
        Some(content) => {
            let inside = link.strip_prefix(from).unwrap_or(link).to_path_buf();
            copy_tree(&content, to, &|below, is_dir| {
                skip(&inside.join(below), is_dir)
            })
        }
        // Inside, leading nowhere, or to a folder this one is in.
        None => symlink(text, to).map_err(cant_write(to)),
    }
}

/// `path` without `.` and `..`, by name alone.
fn normal(path: &Path) -> PathBuf {
    let mut normal = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                normal.pop();
            }
            Component::CurDir => {}
            part => normal.push(part),
        }
    }
    normal
}

/// Every file and link in the folder, by its path below it.
fn states(folder: &Path) -> Result<Vec<(String, FileState)>> {
    let copy = folder.join(COPY);
    let mut states = Vec::new();
    for entry in WalkDir::new(&copy).sort_by_file_name() {
        let entry = entry.map_err(|err| Error::Read {
            path: copy.clone(),
            source: err.into_io_error().unwrap_or(io::ErrorKind::Other.into()),
        })?;
        let Some(state) = read_live(entry.path())?.state() else {
            continue;
        };
        let inside = entry.path().strip_prefix(&copy).unwrap_or(entry.path());
        // A backup names its paths in JSON.
        let inside = inside
            .to_str()
            .ok_or_else(|| Error::NotCopied(entry.path().to_path_buf()))?;
        states.push((inside.to_string(), state));
    }
    Ok(states)
}

/// How many files a copy of `path` holds, and their size.
fn size(path: &Path) -> (usize, u64) {
    let files = WalkDir::new(path)
        .into_iter()
        .filter_map(|entry| entry.ok())
        .filter(|entry| !entry.file_type().is_dir());
    files.fold((0, 0), |(files, bytes), entry| {
        let size = entry.metadata().map_or(0, |metadata| metadata.len());
        (files + 1, bytes + size)
    })
}

fn cant_write(path: &Path) -> impl FnOnce(io::Error) -> Error {
    let path = path.to_path_buf();
    move |source| Error::Write { path, source }
}

fn cant_read(path: &Path) -> impl FnOnce(io::Error) -> Error {
    let path = path.to_path_buf();
    move |source| Error::Read { path, source }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::compare::{Action, State};
    use crate::context::tests::{Fixture, chmod};
    use crate::git::tests::{git, init_repo, write_script};
    use crate::{Issue, LeftOutReason, Pick, ProfileName};

    fn home(path: &str) -> HomePath {
        HomePath::try_from(path.to_string()).unwrap()
    }

    fn track(path: &str) -> Track {
        Track::new(
            home(path),
            ProfileName::try_from("base".to_string()).unwrap(),
        )
    }

    fn ctx(f: &Fixture) -> Context {
        Context::load(f.env.clone()).unwrap()
    }

    /// A home as Stow leaves it: `~/old` is a git repo, `~/.zshrc` a link into it, `~/.config/nvim`
    /// a link to a whole folder of it, and `~/.config/app` a real folder with links in it.
    fn stowed() -> Fixture {
        let f = Fixture::new("version = 1\n[profiles.base]\n", &["base"]);
        for (path, contents) in [
            ("old/zsh/.zshrc", "alias ll=ls\n"),
            ("old/nvim/init.lua", "require 'a'\n"),
            ("old/nvim/lua/a.lua", "return 1\n"),
            ("old/nvim/node_modules/x.js", "left out\n"),
            ("old/app/one.toml", "one = 1\n"),
            ("old/shared.lua", "shared\n"),
            (".config/app/own.toml", "own = 1\n"),
        ] {
            f.live(path, contents);
        }
        let old = f.env.home.join("old");
        chmod(&old.join("nvim/lua/a.lua"), 0o755);
        symlink("init.lua", old.join("nvim/vimrc")).unwrap();
        symlink("../shared.lua", old.join("nvim/shared.lua")).unwrap();
        init_repo(&old);
        git(&old, &["add", "-A"]);
        git(&old, &["commit", "-qm", "old dotfiles"]);
        restow(&f);
        f
    }

    /// Links everything again, as running `stow` does when nothing is in the way.
    fn restow(f: &Fixture) {
        for (target, link) in [
            ("old/zsh/.zshrc", ".zshrc"),
            ("../old/nvim", ".config/nvim"),
            ("../../old/app/one.toml", ".config/app/one.toml"),
        ] {
            let link = f.env.home.join(link);
            if fs::symlink_metadata(&link).is_err() {
                symlink(target, link).unwrap();
            }
        }
    }

    fn old_repo_untouched(f: &Fixture) {
        let old = f.env.home.join("old");
        assert_eq!(git(&old, &["status", "--porcelain"]), "", "the old repo");
        assert_eq!(git(&old, &["ls-files"]).lines().count(), 8);
    }

    fn plan(f: &Fixture, path: &str) -> LinkPlan {
        let planned = ctx(f).plan_track_links(&track(path), true).unwrap();
        planned.unwrap_or_else(|| panic!("{path} is or holds a link"))
    }

    fn apply(f: &Fixture, path: &str) -> LinkOutcome {
        let plan = plan(f, path);
        ctx(f).apply_track_links(plan).unwrap()
    }

    fn is_link(f: &Fixture, path: &str) -> bool {
        f.env.home.join(path).is_symlink()
    }

    fn all_clean(f: &Fixture) {
        let status = ctx(f).status().unwrap();
        assert!(status.issues.is_empty(), "{:?}", status.issues);
        for file in &status.files {
            assert!(matches!(file.state, State::Clean { .. }), "{file:?}");
        }
        assert!(!status.files.is_empty());
    }

    #[test]
    fn a_linked_file_becomes_a_copy_and_is_tracked_and_undo_puts_the_link_back() {
        let f = stowed();
        let planned = plan(&f, "~/.zshrc");
        let old = f.env.home.canonicalize().unwrap().join("old");
        assert_eq!(
            planned.links(),
            [RepoLink {
                path: home("~/.zshrc"),
                to: old.join("zsh/.zshrc"),
                shown: "~/old/zsh/.zshrc".into(),
                repo: "~/old".into(),
                folder: false,
                files: 1,
                bytes: 12,
            }]
        );
        let view = planned.track().capture().unwrap();
        assert_eq!(view.items.len(), 1);
        assert!(is_link(&f, ".zshrc"), "planning changes nothing");

        let outcome = ctx(&f).apply_track_links(planned).unwrap();

        assert_eq!(outcome.track.captured, ["base/.zshrc"]);
        assert!(!is_link(&f, ".zshrc"));
        assert_eq!(f.read_live(".zshrc").as_deref(), Some("alias ll=ls\n"));
        assert_eq!(git(&f.repo, &["show", "HEAD:base/.zshrc"]), "alias ll=ls\n");
        all_clean(&f);
        old_repo_untouched(&f);

        ctx(&f).undo_restore(&outcome.backup).unwrap();

        let link = fs::read_link(f.env.home.join(".zshrc")).unwrap();
        assert_eq!(link, Path::new("old/zsh/.zshrc"));
        old_repo_untouched(&f);
    }

    #[test]
    fn a_linked_folder_becomes_a_copy_of_everything_in_it() {
        let f = stowed();
        let planned = plan(&f, "~/.config/nvim");
        let [link] = planned.links() else {
            panic!("{:?}", planned.links());
        };
        assert!(link.folder);
        assert_eq!(link.files, 5, "links and what dotlens leaves out too");

        let outcome = ctx(&f).apply_track_links(planned).unwrap();

        let nvim = f.env.home.join(".config/nvim");
        assert!(!nvim.is_symlink());
        assert_eq!(
            fs::read_to_string(nvim.join("node_modules/x.js")).unwrap(),
            "left out\n",
            "the app keeps what dotlens doesn't track"
        );
        let mode = fs::metadata(nvim.join("lua/a.lua")).unwrap().permissions();
        assert_eq!(mode.mode() & 0o777, 0o755);
        // A link inside stays one; one that leaves the folder becomes what it leads to.
        assert_eq!(
            fs::read_link(nvim.join("vimrc")).unwrap(),
            Path::new("init.lua")
        );
        assert!(!nvim.join("shared.lua").is_symlink());
        assert_eq!(
            fs::read_to_string(nvim.join("shared.lua")).unwrap(),
            "shared\n"
        );
        assert_eq!(
            outcome.track.captured,
            [
                "base/.config/nvim/init.lua",
                "base/.config/nvim/lua/a.lua",
                "base/.config/nvim/shared.lua",
                "base/.config/nvim/vimrc",
            ]
        );
        all_clean(&f);
        old_repo_untouched(&f);

        ctx(&f).undo_restore(&outcome.backup).unwrap();

        assert_eq!(fs::read_link(&nvim).unwrap(), Path::new("../old/nvim"));
        old_repo_untouched(&f);
        let status = ctx(&f).status().unwrap();
        assert!(matches!(status.issues[..], [Issue::LinkedFolder(_)]));
    }

    #[test]
    fn links_in_a_real_folder_are_replaced_where_theyre_tracked() {
        let f = stowed();
        // Claude's recipe takes CLAUDE.md, not notes.md.
        f.live("old/claude/CLAUDE.md", "# Me\n")
            .live("old/claude/notes.md", "x\n");
        fs::create_dir_all(f.env.home.join(".claude")).unwrap();
        for name in ["CLAUDE.md", "notes.md"] {
            let link = f.env.home.join(".claude").join(name);
            symlink(format!("../old/claude/{name}"), link).unwrap();
        }

        let app = apply(&f, "~/.config/app");
        assert_eq!(
            app.track.captured,
            ["base/.config/app/one.toml", "base/.config/app/own.toml"]
        );
        assert!(!is_link(&f, ".config/app/one.toml"));

        let planned = plan(&f, "~/.claude");
        let paths: Vec<String> = planned.links().iter().map(|l| l.path.to_string()).collect();
        assert_eq!(paths, ["~/.claude/CLAUDE.md"]);
        ctx(&f).apply_track_links(planned).unwrap();
        assert!(!is_link(&f, ".claude/CLAUDE.md"));
        assert!(is_link(&f, ".claude/notes.md"), "not tracked, not touched");
        all_clean(&f);
    }

    #[test]
    fn a_new_link_in_a_folder_tracked_already_is_replaced_and_captured() {
        let f = stowed();
        apply(&f, "~/.config/app");
        symlink("../../old/shared.lua", f.env.home.join(".config/app/new")).unwrap();

        let outcome = apply(&f, "~/.config/app/new");

        assert_eq!(outcome.track.captured, ["base/.config/app/new"]);
        assert_eq!(f.read_live(".config/app/new").as_deref(), Some("shared\n"));
        all_clean(&f);
        old_repo_untouched(&f);
    }

    #[test]
    fn other_links_are_tracked_as_links() {
        let f = stowed();
        f.live("elsewhere/plain", "x\n");
        for (link, to) in [
            (".plain", "elsewhere/plain"),
            (".broken", "nowhere"),
            (".data", f.repo.to_str().unwrap()),
        ] {
            symlink(to, f.env.home.join(link)).unwrap();
            let planned = ctx(&f).plan_track_links(&track(&format!("~/{link}")), true);
            assert!(planned.unwrap().is_none(), "{link}");
        }
        assert!(
            ctx(&f)
                .plan_track_links(&track("~/old/zsh"), true)
                .unwrap()
                .is_none()
        );

        // With home itself in git, every link would lead into a repo.
        fs::remove_dir_all(f.env.home.join("old/.git")).unwrap();
        init_repo(&f.env.home);
        assert!(
            ctx(&f)
                .plan_track_links(&track("~/.zshrc"), true)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn keeping_the_link_tracks_it_as_one() {
        let f = stowed();
        let keep = Track {
            keep_links: true,
            ..track("~/.zshrc")
        };
        assert!(ctx(&f).plan_track_links(&keep, true).unwrap().is_none());

        let mut ctx = ctx(&f);
        let plan = ctx.plan_track_as(&keep).unwrap();
        assert_eq!(ctx.apply_track(plan).unwrap().captured, ["base/.zshrc"]);

        assert!(is_link(&f, ".zshrc"));
        assert_eq!(
            git(&f.repo, &["show", "HEAD:base/.zshrc"]),
            "old/zsh/.zshrc"
        );

        // A new one in a folder tracked already.
        apply(&f, "~/.config/app");
        symlink("../../old/shared.lua", f.env.home.join(".config/app/new")).unwrap();
        let keep = Track {
            keep_links: true,
            ..track("~/.config/app/new")
        };
        let mut ctx = self::ctx(&f);
        let plan = ctx.plan_track_as(&keep).unwrap();
        let outcome = ctx.apply_track(plan).unwrap();
        assert_eq!(outcome.captured, ["base/.config/app/new"]);
        assert!(is_link(&f, ".config/app/new"));
    }

    // The frontends ask `plan_track_links` first; whatever doesn't can't sync such a link.
    #[test]
    fn nothing_else_captures_such_a_link() {
        let f = stowed();
        let context = ctx(&f);
        let one = context.plan_track(&home("~/.zshrc"), &track("~/x").profile);
        assert!(
            matches!(&one, Err(Error::RepoLink { path, .. }) if *path == home("~/.zshrc")),
            "{one:?}"
        );
        let inside = context.plan_track(&home("~/.config/nvim/init.lua"), &track("~/x").profile);
        assert!(
            matches!(&inside, Err(Error::RepoLink { path, .. }) if *path == home("~/.config/nvim")),
            "{inside:?}"
        );
        let folder = context
            .plan_choices(&[track("~/.config/app")], &[], &[], &[])
            .unwrap();
        assert_eq!(folder.view.items.len(), 1, "own.toml");
        assert!(matches!(
            folder.view.left_out[0].reason,
            LeftOutReason::RepoLink { .. }
        ));

        apply(&f, "~/.config/app");
        symlink("../../old/shared.lua", f.env.home.join(".config/app/new")).unwrap();
        let pick = Pick {
            repo_path: "base/.config/app/new".into(),
            action: Action::Track,
        };
        let capture = ctx(&f).plan_capture(&[pick]).unwrap();
        assert!(capture.items().is_empty());
    }

    // Undo would lose the edit, so it's refused, like after any apply.
    #[test]
    fn undo_keeps_a_copy_edited_since() {
        for (path, edited) in [
            ("~/.zshrc", ".zshrc"),
            ("~/.config/nvim", ".config/nvim/lua/a.lua"),
        ] {
            let f = stowed();
            let outcome = apply(&f, path);
            f.live(edited, "edited\n");

            let err = ctx(&f).undo_restore(&outcome.backup).unwrap_err();

            assert!(matches!(err, Error::ChangedSinceRestore(_)), "{err:?}");
            assert_eq!(f.read_live(edited).as_deref(), Some("edited\n"));
        }
    }

    #[test]
    fn undo_names_a_file_made_since_in_the_copied_folder() {
        let f = stowed();
        let outcome = apply(&f, "~/.config/nvim");
        f.live(".config/nvim/new.lua", "mine\n");

        let err = ctx(&f).undo_restore(&outcome.backup).unwrap_err();

        assert!(err.to_string().contains("nvim/new.lua"), "{err}");
        assert!(f.env.home.join(".config/nvim/init.lua").exists());
    }

    // The copied paths then lead into the old repo, and their contents are still the same.
    #[test]
    fn undo_after_the_links_are_back_never_reaches_the_old_repo() {
        for path in [".zshrc", ".config/nvim"] {
            let f = stowed();
            let outcome = apply(&f, &format!("~/{path}"));
            let live = f.env.home.join(path);
            if live.is_dir() {
                fs::remove_dir_all(&live).unwrap();
            } else {
                fs::remove_file(&live).unwrap();
            }
            restow(&f);

            let undone = ctx(&f).undo_restore(&outcome.backup);

            assert_eq!(undone.unwrap(), Vec::<String>::new(), "{path}");
            old_repo_untouched(&f);
        }
    }

    #[test]
    fn a_track_that_fails_leaves_the_links_and_no_backup() {
        let f = stowed();
        let hooks = f.dir.path().join("hooks");
        write_script(&hooks.join("pre-commit"), "#!/bin/sh\nexit 1\n");
        git(
            &f.repo,
            &["config", "core.hooksPath", hooks.to_str().unwrap()],
        );
        for path in ["~/.zshrc", "~/.config/nvim", "~/.config/app"] {
            let plan = plan(&f, path);
            assert!(ctx(&f).apply_track_links(plan).is_err(), "{path}");
        }

        for link in [".zshrc", ".config/nvim", ".config/app/one.toml"] {
            assert!(is_link(&f, link), "{link}");
        }
        assert!(ctx(&f).backups().unwrap().is_empty());
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
        old_repo_untouched(&f);
    }

    #[test]
    fn a_link_or_its_content_changed_since_the_plan_is_refused() {
        for change in ["content", "link"] {
            let f = stowed();
            let plan = plan(&f, "~/.zshrc");
            let link = f.env.home.join(".zshrc");
            if change == "content" {
                f.live("old/zsh/.zshrc", "new content\n");
            } else {
                fs::remove_file(&link).unwrap();
                symlink("old/shared.lua", &link).unwrap();
            }

            let err = ctx(&f).apply_track_links(plan).unwrap_err();

            assert!(
                matches!(err, Error::ChangedSincePlan(_)),
                "{change}: {err:?}"
            );
            assert!(is_link(&f, ".zshrc"));
            assert!(ctx(&f).backups().unwrap().is_empty());
        }
    }

    #[test]
    fn the_undo_view_counts_a_folders_copies_instead_of_listing_them() {
        let f = stowed();
        let outcome = apply(&f, "~/.config/nvim");
        let context = ctx(&f);
        let plan = context.plan_undo(&outcome.backup).unwrap();

        let view = crate::UndoView::new(&context, &plan).unwrap();

        assert_eq!(view.kind, BackupKind::Track);
        let items: Vec<(String, usize)> = view
            .items
            .iter()
            .map(|item| (item.path.to_string(), item.copies))
            .collect();
        assert_eq!(items, [("~/.config/nvim".to_string(), 5)]);
    }
}
