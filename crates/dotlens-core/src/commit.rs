//! Commits to the data repo: stage into a temporary index read from HEAD, run a normal
//! `git commit` with it (the user's hooks and signing apply), and only then write the repo
//! folder. Before the commit nothing outside the temporary index has changed.

use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::content::{Content, write_content};
use crate::context::Context;
use crate::manifest::Manifest;
use crate::{Error, Result, fs_util, git};

/// One path's new content in a commit.
pub(crate) enum Change<'a> {
    /// A snapshot file, link, or deletion (`Content::Absent`).
    Snapshot(&'a Content),
    /// The manifest's new text.
    Manifest(&'a str),
}

/// Points a commit stops at in tests, to show a crash leaves a recoverable repo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommitStage {
    AfterCommit,
}

impl Context {
    /// Commits `changes` with `message`, then writes them into the repo folder and brings the
    /// real index up to HEAD for those paths. Returns the new commit.
    pub(crate) fn commit_changes(
        &self,
        changes: &[(&str, Change)],
        message: &str,
        fault: &dyn Fn(CommitStage) -> Result<()>,
    ) -> Result<String> {
        self.check_room(changes)?;
        let scratch = tempfile::TempDir::new().map_err(|source| Error::Write {
            path: std::env::temp_dir(),
            source,
        })?;
        let index = scratch.path().join("index");
        let vars = [("GIT_INDEX_FILE", index.as_os_str())];
        let git =
            |args: &[&str], input: &[u8]| git::run_input(&self.env, &self.repo, args, &vars, input);

        let paths: Vec<&str> = changes.iter().map(|(path, _)| *path).collect();
        let names = git::stored_names(&self.env, &self.repo, &paths)?;
        git(&["read-tree", "HEAD"], &[])?;
        let entries = self.store_blobs(changes, &names, scratch.path())?;
        git(
            &["update-index", "-z", "--index-info"],
            entries.concat().as_bytes(),
        )?;
        git(&["commit", "-q", "-F", "-"], message.as_bytes())?;
        let commit = self.head()?;
        fault(CommitStage::AfterCommit)?;

        for (path, change) in changes {
            match change {
                // The repo copy gets the mode git keeps; the real mode lives in `[modes]`.
                Change::Snapshot(content) => {
                    let mode = match content {
                        Content::File(_, mode) => Some(mode.git_implied()),
                        _ => None,
                    };
                    write_content(&self.repo.join(path), content, mode)?;
                }
                Change::Manifest(text) => fs_util::write_atomic(&Manifest::path(&self.repo), text)?,
            }
        }
        // The real index still has the old entries for these paths; bring them up to HEAD.
        let reset = [
            "--literal-pathspecs",
            "reset",
            "-q",
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
        ];
        git::run_input(
            &self.env,
            &self.repo,
            &reset,
            &[],
            names.join("\0").as_bytes(),
        )?;
        Ok(commit)
    }

    /// Refuses a file or link whose place in the repo folder is taken: by a folder, or by a file
    /// above it that isn't deleted first. Git would drop what's there from the commit without a
    /// word, and writing the repo folder would then fail.
    fn check_room(&self, changes: &[(&str, Change)]) -> Result<()> {
        let mut deleted = HashSet::new();
        for (path, change) in changes {
            let path = Path::new(path);
            if matches!(change, Change::Snapshot(Content::Absent)) {
                deleted.insert(path);
                continue;
            }
            for place in path.ancestors().filter(|p| !p.as_os_str().is_empty()) {
                let full = self.repo.join(place);
                let Ok(found) = fs::symlink_metadata(&full) else {
                    continue;
                };
                let taken = match (place == path, found.is_dir()) {
                    (true, true) => ErrorKind::IsADirectory,
                    (false, false) if !deleted.contains(place) => ErrorKind::NotADirectory,
                    _ => continue,
                };
                return Err(Error::Write {
                    path: full,
                    source: taken.into(),
                });
            }
        }
        Ok(())
    }

    /// Stores every new content as a blob, through files in `scratch`, and returns each change's
    /// line for `update-index --index-info`, under its name in `names`. Mode 0 removes a path.
    fn store_blobs(
        &self,
        changes: &[(&str, Change)],
        names: &[String],
        scratch: &Path,
    ) -> Result<Vec<String>> {
        let mut blobs = Vec::new();
        let mut modes = Vec::new();
        for (i, (_, change)) in changes.iter().enumerate() {
            let (mode, bytes) = match change {
                Change::Snapshot(Content::File(bytes, mode)) => match mode.git_implied().bits() {
                    0o755 => ("100755", bytes.as_slice()),
                    _ => ("100644", bytes.as_slice()),
                },
                Change::Snapshot(Content::Link(target)) => ("120000", target.as_bytes()),
                Change::Snapshot(Content::Absent) => {
                    modes.push(None);
                    continue;
                }
                Change::Manifest(text) => ("100644", text.as_bytes()),
            };
            let blob = scratch.join(format!("blob-{i}"));
            fs::write(&blob, bytes).map_err(|source| Error::Write {
                path: blob.clone(),
                source,
            })?;
            blobs.extend_from_slice(blob.as_os_str().as_bytes());
            blobs.push(b'\n');
            modes.push(Some(mode));
        }

        let args = ["hash-object", "-w", "--no-filters", "--stdin-paths"];
        let output = git::run_input(&self.env, &self.repo, &args, &[], &blobs)?;
        // As long as the repo's own ids: SHA-256 ones are longer.
        let no_id = "0".repeat(self.head()?.len());
        let mut ids = output.lines();
        names
            .iter()
            .zip(modes)
            .map(|(name, mode)| match mode {
                Some(mode) => {
                    let id = ids.next().ok_or_else(|| Error::GitOutput(output.clone()))?;
                    Ok(format!("{mode} {id}\t{name}\0"))
                }
                None => Ok(format!("0 {no_id}\t{name}\0")),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::Env;
    use crate::context::tests::Fixture;
    use crate::git::tests::{git, logging_git};
    use crate::paths::Mode;
    use crate::{Action, Pick};

    const MANIFEST: &str = r#"version = 1

[profiles.base]

[[entry]]
profile = "base"
target = "~/.config/app"
"#;

    fn setup() -> Fixture {
        Fixture::new(MANIFEST, &["base"])
    }

    fn file(contents: &str) -> Content {
        Content::File(contents.into(), Mode::from_bits(0o644))
    }

    fn commit(f: &Fixture, changes: &[(&str, &Content)]) -> Result<String> {
        let changes: Vec<(&str, Change)> = changes
            .iter()
            .map(|(path, content)| (*path, Change::Snapshot(content)))
            .collect();
        let ctx = Context::load(f.env.clone()).unwrap();
        ctx.commit_changes(&changes, "Change files", &|_| Ok(()))
    }

    /// What HEAD holds under `base/`: each path with its git mode and contents.
    fn committed(f: &Fixture) -> Vec<(String, String, String)> {
        let listed = git(&f.repo, &["ls-tree", "-r", "-z", "HEAD", "--", "base"]);
        let entries = listed.split('\0').filter(|entry| !entry.is_empty());
        entries
            .map(|entry| {
                let (info, path) = entry.split_once('\t').unwrap();
                let info: Vec<&str> = info.split(' ').collect();
                let contents = git(&f.repo, &["cat-file", "blob", info[2]]);
                (path.to_string(), info[0].to_string(), contents)
            })
            .collect()
    }

    fn row(path: &str, mode: &str, contents: &str) -> (String, String, String) {
        (path.into(), mode.into(), contents.into())
    }

    /// Git's calls to capture `count` new files: load, status, plan and apply.
    fn calls_to_capture(count: usize) -> Vec<String> {
        let f = setup();
        let mut picks = Vec::new();
        for i in 0..count {
            f.live(&format!(".config/app/named-{i}"), &format!("contents {i}"));
            picks.push(Pick {
                repo_path: format!("base/.config/app/named-{i}"),
                action: Action::Track,
            });
        }
        let log = f.dir.path().join("calls.txt");
        let env = Env {
            git: logging_git(f.dir.path(), &log),
            ..f.env.clone()
        };
        let mut ctx = Context::load(env).unwrap();
        let plan = ctx.plan_capture(&picks).unwrap();
        let outcome = ctx.apply_capture(plan).unwrap();
        assert_eq!(outcome.captured.len(), count);
        assert_eq!(committed(&f).len(), count);
        let log = fs::read_to_string(log).unwrap();
        log.lines().map(String::from).collect()
    }

    // An argument list has a limit (128 KB for one argument on Linux), and each process costs a
    // few milliseconds, so neither may grow with the files.
    #[test]
    fn git_calls_dont_grow_with_the_files_and_dont_name_them() {
        let three = calls_to_capture(3);
        let thirty = calls_to_capture(30);

        assert_eq!(three.len(), thirty.len(), "{thirty:#?}");
        let naming: Vec<_> = thirty.iter().filter(|c| c.contains("named-")).collect();
        assert!(naming.is_empty(), "{naming:#?}");
    }

    #[test]
    fn one_commit_adds_changes_links_and_deletes_whatever_the_names() {
        let f = setup();
        f.snapshot("base/changed", "old")
            .snapshot("base/gone [1]", "x")
            .snapshot("base/kept", "kept");
        let script = Content::File("#!/bin/sh\n".into(), Mode::from_bits(0o755));

        let new = commit(
            &f,
            &[
                ("base/changed", &file("new")),
                ("base/empty", &file("")),
                ("base/gone [1]", &Content::Absent),
                ("base/link", &Content::Link("kept".into())),
                ("base/two\nlines", &file("newline in the name")),
                ("base/run.sh", &script),
                ("base/\"quoted\" é", &file("accent")),
            ],
        )
        .unwrap();

        assert_eq!(new, git(&f.repo, &["rev-parse", "HEAD"]).trim());
        assert_eq!(
            committed(&f),
            [
                row("base/\"quoted\" é", "100644", "accent"),
                row("base/changed", "100644", "new"),
                row("base/empty", "100644", ""),
                row("base/kept", "100644", "kept"),
                row("base/link", "120000", "kept"),
                row("base/run.sh", "100755", "#!/bin/sh\n"),
                row("base/two\nlines", "100644", "newline in the name"),
            ]
        );
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
    }

    // Git keeps only the exec bit; the repo folder looks the same here as in a fresh clone.
    #[test]
    fn the_repo_copy_gets_the_mode_git_keeps() {
        let f = setup();
        let with_mode = |bits| Content::File("x".into(), Mode::from_bits(bits));

        commit(
            &f,
            &[
                ("base/private", &with_mode(0o600)),
                ("base/tool", &with_mode(0o700)),
            ],
        )
        .unwrap();

        for (path, mode) in [("base/private", 0o644), ("base/tool", 0o755)] {
            let metadata = fs::metadata(f.repo.join(path)).unwrap();
            assert_eq!(metadata.permissions().mode() & 0o777, mode, "{path}");
        }
    }

    // macOS apps often write é as two characters; git on a Mac stores it as one.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_name_with_accents_is_committed_the_way_git_spells_it() {
        let f = setup();
        let (decomposed, stored) = ("base/cafe\u{301}", "base/caf\u{e9}");
        f.snapshot(decomposed, "old");
        assert_eq!(committed(&f), [row(stored, "100644", "old")]);

        commit(&f, &[(decomposed, &file("new"))]).unwrap();

        assert_eq!(committed(&f), [row(stored, "100644", "new")]);
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");

        commit(&f, &[(decomposed, &Content::Absent)]).unwrap();

        assert_eq!(committed(&f), []);
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
    }

    #[test]
    fn other_staged_files_stay_staged_when_a_name_reads_as_a_pattern() {
        let f = setup();
        f.snapshot_uncommitted("base/a", "staged by hand");
        git(&f.repo, &["add", "base/a"]);

        commit(&f, &[("base/[a]", &file("one"))]).unwrap();

        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "A  base/a\n");
    }

    // Git's ids are longer in a SHA-256 repo, the all-zero one of a deletion included.
    #[test]
    fn a_deletion_commits_in_a_sha256_repo() {
        let f = setup();
        fs::remove_dir_all(f.repo.join(".git")).unwrap();
        git(&f.repo, &["init", "-q", "--object-format=sha256"]);
        git(&f.repo, &["config", "user.name", "Test"]);
        git(&f.repo, &["config", "user.email", "test@example.com"]);
        git(&f.repo, &["config", "commit.gpgsign", "false"]);
        f.snapshot("base/gone", "x").snapshot("base/kept", "kept");

        commit(&f, &[("base/gone", &Content::Absent)]).unwrap();

        assert_eq!(committed(&f), [row("base/kept", "100644", "kept")]);
    }

    /// `commit` refuses `changes`, and neither HEAD nor the repo folder changed.
    fn refuses(f: &Fixture, changes: &[(&str, &Content)]) {
        let before = git(&f.repo, &["rev-parse", "HEAD"]);
        assert!(commit(f, changes).is_err());
        assert_eq!(git(&f.repo, &["rev-parse", "HEAD"]), before);
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
    }

    // Git would drop the folder's files from the commit, and the write after it would fail.
    #[test]
    fn a_file_where_the_repo_has_a_folder_is_refused_before_the_commit() {
        let f = setup();
        f.snapshot("base/tool/inside", "x");

        refuses(&f, &[("base/tool", &file("now a file"))]);
        refuses(
            &f,
            &[
                ("base/tool", &file("now a file")),
                ("base/tool/inside", &Content::Absent),
            ],
        );
    }

    #[test]
    fn a_file_below_one_the_repo_keeps_is_refused_before_the_commit() {
        let f = setup();
        f.snapshot("base/tool", "a file");

        refuses(&f, &[("base/tool/inside", &file("now a folder"))]);
    }

    #[test]
    fn a_folder_takes_the_place_of_a_file_deleted_with_it() {
        let f = setup();
        f.snapshot("base/tool", "a file");

        commit(
            &f,
            &[
                ("base/tool", &Content::Absent),
                ("base/tool/inside", &file("now a folder")),
            ],
        )
        .unwrap();

        assert_eq!(
            committed(&f),
            [row("base/tool/inside", "100644", "now a folder")]
        );
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
    }
}
