//! Commits to the data repo: stage into a temporary index read from HEAD, run a normal
//! `git commit` with it (the user's hooks and signing apply), and only then write the repo
//! folder. Before the commit nothing outside the temporary index has changed.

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
        let scratch = tempfile::TempDir::new().map_err(|source| Error::Write {
            path: std::env::temp_dir(),
            source,
        })?;
        let index = scratch.path().join("index");
        let vars = [("GIT_INDEX_FILE", index.as_os_str())];
        let git = |args: &[&str]| git::run_with(&self.env, &self.repo, args, &vars);
        let stage = |path: &str, bytes: &[u8], mode: &str| -> Result<()> {
            let blob = scratch.path().join("blob");
            fs_util::write_atomic_bytes(&blob, bytes)?;
            let blob = blob.to_str().expect("temp paths are UTF-8");
            let sha = git(&["hash-object", "-w", "--no-filters", "--", blob])?;
            let info = format!("{mode},{},{path}", sha.trim());
            git(&["update-index", "--add", "--cacheinfo", &info])?;
            Ok(())
        };

        git(&["read-tree", "HEAD"])?;
        for (path, change) in changes {
            match change {
                Change::Snapshot(Content::File(bytes, mode)) => {
                    let git_mode = match mode.git_implied().bits() {
                        0o755 => "100755",
                        _ => "100644",
                    };
                    stage(path, bytes, git_mode)?;
                }
                Change::Snapshot(Content::Link(target)) => {
                    stage(path, target.as_bytes(), "120000")?
                }
                Change::Snapshot(Content::Absent) => {
                    git(&["update-index", "--force-remove", "--", path])?;
                }
                Change::Manifest(text) => stage(path, text.as_bytes(), "100644")?,
            }
        }
        git(&["commit", "-q", "-m", message])?;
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
        let mut reset = vec!["reset", "-q", "--"];
        reset.extend(changes.iter().map(|(path, _)| *path));
        git::run(&self.env, &self.repo, &reset)?;
        Ok(commit)
    }
}
