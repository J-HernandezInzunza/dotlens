//! Capture: copy chosen live files into the data repo and commit them with a `Machine:`
//! trailer, after a secret scan and a size check. Pushing is a separate step. Plan first, then
//! apply.

use std::fs;
use std::path::Path;

use std::time::SystemTime;

use crate::compare::{Action, Base, FileState, State};
use crate::content::{Content, read_live, write_content};
use crate::context::{Context, Status};
use crate::git::RepoState;
use crate::manifest::{MANIFEST_FILE, Manifest, edited_modes};
use crate::paths::{HomePath, Mode};
use crate::secrets::{Finding, scan_text};
use crate::state::{Op, StateLock, SyncState};
use crate::{Error, Result, fs_util, git};

/// Warn above this; the plan shows the size.
pub const WARN_BYTES: u64 = 256 * 1024;
/// Leave out above this unless `[limits] max_file_kib` raises it.
pub const DEFAULT_MAX_BYTES: u64 = 2 * 1024 * 1024;
/// Git's binary check: a NUL byte in the first 8,000 bytes.
const BINARY_CHECK_BYTES: usize = 8000;

/// Points capture's apply stops at in tests, to show a crash leaves a recoverable repo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CaptureStage {
    AfterCommit,
}

/// One path the user chose and what to do with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub repo_path: String,
    pub action: Action,
}

#[derive(Debug, Clone)]
pub struct CapturePlan {
    /// The repo's HEAD when planned; apply refuses if it moved.
    head: String,
    pub items: Vec<CaptureItem>,
    /// Chosen paths that won't be captured, and why.
    pub left_out: Vec<LeftOut>,
    /// Clean paths whose base gets recorded on apply: adopt on first sync, or self-heal when live
    /// and snapshot agree but the base is stale.
    pub adopt: Vec<Adopt>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureItem {
    pub path: HomePath,
    pub repo_path: String,
    pub action: Action,
    /// What gets written; `None` records a deletion. Apply refuses if live no longer matches.
    pub live: Option<FileState>,
    /// A change to the `[modes]` entry: `Some(Some(mode))` sets it, `Some(None)` removes it.
    pub mode_edit: Option<Option<Mode>>,
    pub warnings: Vec<Warning>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Warning {
    Large {
        bytes: u64,
    },
    /// No diff can be shown.
    Binary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOut {
    pub repo_path: String,
    pub reason: LeftOutReason,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeftOutReason {
    /// Findings not allowed in `[[secrets.allow]]`.
    Secrets(Vec<Finding>),
    TooLarge {
        bytes: u64,
        limit: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adopt {
    pub repo_path: String,
    pub state: Option<FileState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureOutcome {
    /// `None` when nothing was left to commit.
    pub commit: Option<String>,
    pub captured: Vec<String>,
}

impl Context {
    /// Checks each pick against status and builds what apply will do. Reads only.
    pub fn plan_capture(&self, picks: &[Pick]) -> Result<CapturePlan> {
        let picked: Vec<&str> = picks.iter().map(|pick| pick.repo_path.as_str()).collect();
        self.check_repo_ready(&picked)?;
        let status = self.status()?;
        let head = self.head()?;
        let limit = self
            .manifest
            .limits
            .max_file_kib
            .map_or(DEFAULT_MAX_BYTES, |kib| kib * 1024);

        let mut items = Vec::new();
        let mut left_out = Vec::new();
        for pick in picks {
            let file = status
                .files
                .iter()
                .find(|file| file.repo_path == pick.repo_path)
                .ok_or_else(|| Error::NotInStatus(pick.repo_path.clone()))?;
            if !file.state.actions().contains(&pick.action) {
                return Err(Error::NotOffered {
                    repo_path: pick.repo_path.clone(),
                    action: pick.action,
                    state: file.state,
                });
            }
            if !CAPTURE_ACTIONS.contains(&pick.action) {
                return Err(Error::NotACaptureAction {
                    repo_path: pick.repo_path.clone(),
                    action: pick.action,
                });
            }

            let path = file.path.under(&self.env.home);
            let mut warnings = Vec::new();
            // Read now rather than trust status, so the scan and the plan see the same bytes.
            let live = match fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.is_file() && metadata.len() > limit => {
                    left_out.push(LeftOut {
                        repo_path: pick.repo_path.clone(),
                        reason: LeftOutReason::TooLarge {
                            bytes: metadata.len(),
                            limit,
                        },
                    });
                    continue;
                }
                _ => read_live(&path)?,
            };
            if let Content::File(bytes, _) = &live {
                let head_bytes = &bytes[..bytes.len().min(BINARY_CHECK_BYTES)];
                if head_bytes.contains(&0) {
                    warnings.push(Warning::Binary);
                }
                if bytes.len() as u64 > WARN_BYTES {
                    warnings.push(Warning::Large {
                        bytes: bytes.len() as u64,
                    });
                }
                let findings: Vec<Finding> = scan_text(&String::from_utf8_lossy(bytes))
                    .into_iter()
                    .filter(|f| !f.is_allowed(&pick.repo_path, &self.manifest.secrets.allow))
                    .collect();
                if !findings.is_empty() {
                    left_out.push(LeftOut {
                        repo_path: pick.repo_path.clone(),
                        reason: LeftOutReason::Secrets(findings),
                    });
                    continue;
                }
            }

            let live = live.state();
            items.push(CaptureItem {
                path: file.path.clone(),
                repo_path: pick.repo_path.clone(),
                action: pick.action,
                mode_edit: self.mode_edit(&pick.repo_path, live.as_ref()),
                live,
                warnings,
            });
        }
        items.sort_by(|a, b| a.repo_path.cmp(&b.repo_path));

        let adopt = adopts(&status);
        let message = commit_message(&items, &self.config.machine);
        Ok(CapturePlan {
            head,
            items,
            left_out,
            adopt,
            message,
        })
    }

    /// Writes the plan's files into the repo and commits them, then records the sync state.
    /// Refuses before writing anything if a live file, the repo's HEAD, or a target path in the
    /// repo changed since the plan. If git fails, the repo is put back as it was.
    pub fn apply_capture(&mut self, plan: CapturePlan) -> Result<CaptureOutcome> {
        self.apply_capture_with(plan, &|_| Ok(()))
    }

    pub(crate) fn apply_capture_with(
        &mut self,
        plan: CapturePlan,
        fault: &dyn Fn(CaptureStage) -> Result<()>,
    ) -> Result<CaptureOutcome> {
        let lock = StateLock::acquire(&self.env, &self.state.repo.root_commit)?;
        let now = self.head()?;
        if now != plan.head {
            return Err(Error::RepoMovedSincePlan {
                planned: plan.head,
                now,
            });
        }

        let mut contents = Vec::new();
        let mut moved = Vec::new();
        for item in &plan.items {
            let content = read_live(&item.path.under(&self.env.home))?;
            if content.state() != item.live {
                moved.push(item.repo_path.clone());
            }
            contents.push(content);
        }
        if !moved.is_empty() {
            return Err(Error::ChangedSincePlan(moved));
        }

        let mut commit = None;
        if !plan.items.is_empty() {
            let mut paths: Vec<&str> = plan.items.iter().map(|i| i.repo_path.as_str()).collect();
            if plan.items.iter().any(|item| item.mode_edit.is_some()) {
                paths.push(MANIFEST_FILE);
            }
            self.check_repo_ready(&paths)?;
            commit = Some(self.commit_then_write(&plan, &contents, &paths, fault)?);
        }

        // Onto the state as saved now, under the lock, not the one this context loaded.
        let mut state = self.reload_state()?;
        let at = self.env.clock.now();
        let recorded_at = commit.as_deref().unwrap_or(&plan.head);
        for item in &plan.items {
            state.record(
                &item.repo_path,
                item.live.clone(),
                recorded_at,
                Op::Capture,
                at,
            );
        }
        record_adopts(&mut state, &plan.adopt, recorded_at, at);
        state.save(&self.env, &lock)?;
        self.state = state;
        self.manifest = Manifest::load(&self.repo)?;

        Ok(CaptureOutcome {
            commit,
            captured: plan.items.into_iter().map(|item| item.repo_path).collect(),
        })
    }

    pub(crate) fn head(&self) -> Result<String> {
        git::head(&self.env, &self.repo)
    }

    /// The `[modes]` change capturing `live` needs: an entry only where the mode differs from
    /// what git implies.
    fn mode_edit(&self, repo_path: &str, live: Option<&FileState>) -> Option<Option<Mode>> {
        let wanted = match live {
            Some(FileState::File { mode, .. }) if *mode != mode.git_implied() => Some(*mode),
            _ => None,
        };
        let current = self.manifest.modes.get(repo_path).copied();
        (wanted != current).then_some(wanted)
    }

    /// Refuses while the repo is mid-merge, mid-rebase or detached, or if any of `paths` has
    /// uncommitted changes, untracked files included.
    pub(crate) fn check_repo_ready(&self, paths: &[&str]) -> Result<()> {
        let state = git::repo_state(&self.env, &self.repo)?;
        if state != RepoState::Ready {
            return Err(Error::RepoBusy(state));
        }
        let dirty = git::dirty_paths(&self.env, &self.repo, paths)?;
        if !dirty.is_empty() {
            return Err(Error::RepoDirty(dirty));
        }
        Ok(())
    }

    /// Commits through a temporary index, then writes the repo folder. Before the commit
    /// nothing outside the temporary index has changed; the user's hooks and signing run as for
    /// any commit. Returns the new commit.
    fn commit_then_write(
        &self,
        plan: &CapturePlan,
        contents: &[Content],
        paths: &[&str],
        fault: &dyn Fn(CaptureStage) -> Result<()>,
    ) -> Result<String> {
        let edits: Vec<(&str, Option<Mode>)> = plan
            .items
            .iter()
            .filter_map(|item| Some((item.repo_path.as_str(), item.mode_edit?)))
            .collect();
        let manifest = if edits.is_empty() {
            None
        } else {
            Some(edited_modes(&self.repo, &edits)?)
        };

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
        for (item, content) in plan.items.iter().zip(contents) {
            match content {
                Content::File(bytes, mode) => {
                    let git_mode = match mode.git_implied().bits() {
                        0o755 => "100755",
                        _ => "100644",
                    };
                    stage(&item.repo_path, bytes, git_mode)?;
                }
                Content::Link(target) => stage(&item.repo_path, target.as_bytes(), "120000")?,
                Content::Absent => {
                    git(&["update-index", "--force-remove", "--", &item.repo_path])?;
                }
            }
        }
        if let Some(text) = &manifest {
            stage(MANIFEST_FILE, text.as_bytes(), "100644")?;
        }
        git(&["commit", "-q", "-m", &plan.message])?;
        let commit = self.head()?;
        fault(CaptureStage::AfterCommit)?;

        for (item, content) in plan.items.iter().zip(contents) {
            write_snapshot(&self.repo.join(&item.repo_path), content)?;
        }
        if let Some(text) = &manifest {
            fs_util::write_atomic(&Manifest::path(&self.repo), text)?;
        }
        // The real index still has the old entries for these paths; bring them up to HEAD.
        let mut reset = vec!["reset", "-q", "--"];
        reset.extend(paths);
        git::run(&self.env, &self.repo, &reset)?;
        Ok(commit)
    }
}

/// Clean paths whose base should be recorded on the next apply: adopt on first sync, or self-heal
/// when live and snapshot agree but the base is stale.
pub(crate) fn adopts(status: &Status) -> Vec<Adopt> {
    status
        .files
        .iter()
        .filter(|file| file.state == State::Clean { record_base: true })
        .map(|file| Adopt {
            repo_path: file.repo_path.clone(),
            state: file.live.clone(),
        })
        .collect()
}

/// Records each adopt whose base isn't already what it would record. Another run may have
/// recorded a capture or restore of the same content since the plan; that record stays.
pub(crate) fn record_adopts(state: &mut SyncState, adopts: &[Adopt], commit: &str, at: SystemTime) {
    for adopt in adopts {
        let already = match (state.base(&adopt.repo_path), &adopt.state) {
            (Base::Present(base), Some(adopt)) => base == adopt,
            (Base::Missing, None) => true,
            _ => false,
        };
        if !already {
            state.record(&adopt.repo_path, adopt.state.clone(), commit, Op::Adopt, at);
        }
    }
}

const CAPTURE_ACTIONS: [Action; 5] = [
    Action::Capture,
    Action::CaptureDeletion,
    Action::Track,
    Action::KeepLive,
    Action::Recapture,
];

/// Writes one snapshot path. The repo copy gets the mode git keeps; the real mode lives in
/// `[modes]`.
fn write_snapshot(target: &Path, content: &Content) -> Result<()> {
    let mode = match content {
        Content::File(_, mode) => Some(mode.git_implied()),
        _ => None,
    };
    write_content(target, content, mode)
}

fn commit_message(items: &[CaptureItem], machine: &str) -> String {
    let count = match items.len() {
        1 => "1 file".to_string(),
        n => format!("{n} files"),
    };
    let lines: String = items
        .iter()
        .map(|item| match item.live {
            Some(_) => format!("- {}\n", item.repo_path),
            None => format!("- {} (deleted)\n", item.repo_path),
        })
        .collect();
    format!("Capture {count} from {machine}\n\n{lines}\nMachine: {machine}\n")
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::LeftOutReason as Reason;
    use super::*;
    use crate::context::tests::{Fixture, chmod, file, write};
    use crate::git::tests::git;
    use crate::state::Op;
    use crate::{Base, Error};

    const MANIFEST: &str = r#"version = 1

[profiles.base]

# App config, tracked whole.
[[entry]]
profile = "base"
target = "~/.config/app"
"#;

    fn setup() -> Fixture {
        Fixture::new(MANIFEST, &["base"])
    }

    fn pick(name: &str, action: Action) -> Pick {
        Pick {
            repo_path: format!("base/.config/app/{name}"),
            action,
        }
    }

    fn ctx(f: &Fixture) -> Context {
        Context::load(f.env.clone()).unwrap()
    }

    fn capture(f: &Fixture, picks: &[Pick]) -> CaptureOutcome {
        let mut ctx = ctx(f);
        let plan = ctx.plan_capture(picks).unwrap();
        ctx.apply_capture(plan).unwrap()
    }

    fn head(f: &Fixture) -> String {
        git(&f.repo, &["rev-parse", "HEAD"]).trim().to_string()
    }

    fn repo_file(f: &Fixture, name: &str) -> Option<String> {
        fs::read_to_string(f.repo.join("base/.config/app").join(name)).ok()
    }

    fn commit_snapshot(f: &Fixture, name: &str, contents: &str) {
        f.snapshot_uncommitted(&format!("base/.config/app/{name}"), contents);
        git(&f.repo, &["add", "-A"]);
        git(&f.repo, &["commit", "-q", "-m", "snapshot"]);
    }

    fn state_of(f: &Fixture, name: &str) -> State {
        f.status()[&format!(".config/app/{name}")]
    }

    // Built from parts so the source never holds a whole token.
    fn github_token(seed: &str) -> String {
        format!("ghp_{}", &seed.repeat(36)[..36])
    }

    #[test]
    fn track_then_capture_end_to_end() {
        let f = setup();
        f.live(".config/app/a.toml", "one");
        assert_eq!(state_of(&f, "a.toml"), State::Untracked);

        let first = capture(&f, &[pick("a.toml", Action::Track)]);

        let commit = first.commit.clone().unwrap();
        assert_eq!(commit, head(&f));
        assert_eq!(first.captured, ["base/.config/app/a.toml"]);
        assert_eq!(repo_file(&f, "a.toml").as_deref(), Some("one"));
        let trailer = git(
            &f.repo,
            &["log", "-1", "--format=%(trailers:key=Machine,valueonly)"],
        );
        assert_eq!(trailer.trim(), "test-mac");
        let record = &ctx(&f).state.entries["base/.config/app/a.toml"];
        assert_eq!(
            (record.commit.as_str(), record.op),
            (commit.as_str(), Op::Capture)
        );
        assert_eq!(state_of(&f, "a.toml"), State::Clean { record_base: false });

        f.live(".config/app/a.toml", "two");
        assert_eq!(
            state_of(&f, "a.toml"),
            State::ChangedHere { mode_only: false }
        );
        let second = capture(&f, &[pick("a.toml", Action::Capture)]);

        assert_ne!(second.commit, first.commit);
        assert_eq!(repo_file(&f, "a.toml").as_deref(), Some("two"));
        assert_eq!(state_of(&f, "a.toml"), State::Clean { record_base: false });
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
    }

    #[test]
    fn the_commit_message_lists_the_files_and_ends_with_the_trailer() {
        let f = setup();
        f.live(".config/app/a", "a").live(".config/app/b", "b");

        let plan = ctx(&f)
            .plan_capture(&[pick("a", Action::Track), pick("b", Action::Track)])
            .unwrap();

        assert_eq!(
            plan.message,
            "Capture 2 files from test-mac\n\n- base/.config/app/a\n- base/.config/app/b\n\nMachine: test-mac\n"
        );
    }

    #[test]
    fn a_captured_deletion_removes_the_snapshot() {
        let f = setup();
        f.live(".config/app/a", "one");
        capture(&f, &[pick("a", Action::Track)]);
        fs::remove_file(f.env.home.join(".config/app/a")).unwrap();
        assert_eq!(state_of(&f, "a"), State::DeletedHere);

        capture(&f, &[pick("a", Action::CaptureDeletion)]);

        assert_eq!(repo_file(&f, "a"), None);
        assert_eq!(git(&f.repo, &["ls-files", "base"]), "");
        assert_eq!(ctx(&f).state.base("base/.config/app/a"), Base::Missing);
        assert!(f.status().is_empty());
    }

    #[test]
    fn keep_live_resolves_a_conflict_with_the_live_file() {
        let f = setup();
        commit_snapshot(&f, "a", "theirs");
        f.base("base/.config/app/a", Some("base"))
            .live(".config/app/a", "mine");

        capture(&f, &[pick("a", Action::KeepLive)]);

        assert_eq!(repo_file(&f, "a").as_deref(), Some("mine"));
        assert_eq!(state_of(&f, "a"), State::Clean { record_base: false });
    }

    #[test]
    fn a_symlink_is_captured_as_a_link() {
        let f = setup();
        fs::create_dir_all(f.env.home.join(".config/app")).unwrap();
        symlink(
            "../shared/theme.json",
            f.env.home.join(".config/app/theme.json"),
        )
        .unwrap();

        capture(&f, &[pick("theme.json", Action::Track)]);

        let link = fs::read_link(f.repo.join("base/.config/app/theme.json")).unwrap();
        assert_eq!(link.to_str(), Some("../shared/theme.json"));
        assert_eq!(
            state_of(&f, "theme.json"),
            State::Clean { record_base: false }
        );
    }

    #[test]
    fn actions_the_state_doesnt_offer_are_refused() {
        let f = setup();
        commit_snapshot(&f, "first", "theirs");
        f.live(".config/app/first", "mine");
        commit_snapshot(&f, "there", "new");
        f.base("base/.config/app/there", Some("old"))
            .live(".config/app/there", "old");
        let ctx = ctx(&f);

        // No base: capture would overwrite the snapshot blindly, so it's refused.
        let err = ctx
            .plan_capture(&[pick("first", Action::Capture)])
            .unwrap_err();
        assert!(matches!(err, Error::NotOffered { .. }), "{err:?}");
        // Offered, but not something capture does.
        let err = ctx
            .plan_capture(&[pick("there", Action::Restore)])
            .unwrap_err();
        assert!(matches!(err, Error::NotACaptureAction { .. }), "{err:?}");
        let err = ctx
            .plan_capture(&[pick("nope", Action::Track)])
            .unwrap_err();
        assert!(matches!(err, Error::NotInStatus(_)), "{err:?}");
    }

    #[test]
    fn a_secret_is_left_out_until_allowed_and_blocks_again_when_the_line_changes() {
        let f = setup();
        let line = format!("token = {}\n", github_token("a1"));
        f.live(".config/app/rc", &line)
            .live(".config/app/ok", "fine");

        let mut first = ctx(&f);
        let plan = first
            .plan_capture(&[pick("rc", Action::Track), pick("ok", Action::Track)])
            .unwrap();
        let [left_out] = &plan.left_out[..] else {
            panic!("{:?}", plan.left_out)
        };
        let Reason::Secrets(findings) = &left_out.reason else {
            panic!("{left_out:?}")
        };
        assert_eq!(findings[0].rule, "github-token");
        assert_eq!(plan.items.len(), 1);
        let fingerprint = findings[0].fingerprint.clone();
        first.apply_capture(plan).unwrap();
        assert_eq!(
            repo_file(&f, "rc"),
            None,
            "the secret never reaches the repo"
        );
        assert_eq!(repo_file(&f, "ok").as_deref(), Some("fine"));

        let manifest = fs::read_to_string(f.repo.join("dotlens.toml")).unwrap();
        let allow = format!(
            "{manifest}\n[[secrets.allow]]\nfile = \"base/.config/app/rc\"\nrule = \"github-token\"\nfingerprint = \"{fingerprint}\"\n"
        );
        fs::write(f.repo.join("dotlens.toml"), allow).unwrap();
        git(&f.repo, &["commit", "-q", "-am", "allow"]);
        let plan = ctx(&f).plan_capture(&[pick("rc", Action::Track)]).unwrap();
        assert!(plan.left_out.is_empty(), "{:?}", plan.left_out);
        assert_eq!(plan.items.len(), 1);

        f.live(
            ".config/app/rc",
            &format!("token = {}\n", github_token("b2")),
        );
        let plan = ctx(&f).plan_capture(&[pick("rc", Action::Track)]).unwrap();
        assert_eq!(plan.left_out.len(), 1);
    }

    #[test]
    fn apply_refuses_when_a_live_file_changed_after_the_plan() {
        let f = setup();
        f.live(".config/app/a", "one");
        let mut ctx = ctx(&f);
        let plan = ctx.plan_capture(&[pick("a", Action::Track)]).unwrap();
        let before = head(&f);
        f.live(".config/app/a", "edited during review");

        let err = ctx.apply_capture(plan).unwrap_err();

        assert!(
            matches!(&err, Error::ChangedSincePlan(paths) if paths == &["base/.config/app/a"]),
            "{err:?}"
        );
        assert_eq!(head(&f), before);
        assert_eq!(repo_file(&f, "a"), None);
        assert!(ctx.state.entries.is_empty());
    }

    #[test]
    fn apply_refuses_when_the_repo_moved_after_the_plan() {
        let f = setup();
        f.live(".config/app/a", "one");
        let mut ctx = ctx(&f);
        let plan = ctx.plan_capture(&[pick("a", Action::Track)]).unwrap();
        git(&f.repo, &["commit", "-q", "--allow-empty", "-m", "pulled"]);

        let err = ctx.apply_capture(plan).unwrap_err();

        assert!(matches!(err, Error::RepoMovedSincePlan { .. }), "{err:?}");
        assert_eq!(repo_file(&f, "a"), None);
    }

    #[test]
    fn apply_refuses_to_overwrite_uncommitted_repo_changes() {
        let f = setup();
        f.live(".config/app/a", "one");
        let mut ctx = ctx(&f);
        let plan = ctx.plan_capture(&[pick("a", Action::Track)]).unwrap();
        f.snapshot_uncommitted("base/.config/app/a", "hand edit in the repo");

        let err = ctx.apply_capture(plan).unwrap_err();

        assert!(
            matches!(&err, Error::RepoDirty(paths) if paths == &["base/.config/app/a"]),
            "{err:?}"
        );
        assert_eq!(repo_file(&f, "a").as_deref(), Some("hand edit in the repo"));
    }

    #[test]
    fn capture_refuses_while_the_repo_is_mid_merge_or_detached() {
        let f = setup();
        f.live(".config/app/a", "one");
        git(&f.repo, &["checkout", "-q", "--detach", "HEAD"]);

        let err = ctx(&f)
            .plan_capture(&[pick("a", Action::Track)])
            .unwrap_err();

        assert!(
            matches!(err, Error::RepoBusy(crate::RepoState::Detached)),
            "{err:?}"
        );
    }

    // A tracked .gitattributes must not change what the data repo stores or checks out
    #[test]
    fn tracked_gitattributes_dont_change_stored_bytes() {
        let f = setup();
        f.live(".config/app/.gitattributes", "* text eol=crlf\n")
            .live(".config/app/notes.txt", "one\ntwo\n");
        capture(&f, &[pick(".gitattributes", Action::Track)]);
        capture(&f, &[pick("notes.txt", Action::Track)]);

        let copy = f.repo.join("base/.config/app/notes.txt");
        fs::remove_file(&copy).unwrap();
        git(
            &f.repo,
            &["checkout", "-q", "HEAD", "--", "base/.config/app/notes.txt"],
        );

        assert_eq!(fs::read_to_string(&copy).unwrap(), "one\ntwo\n");
        assert_eq!(
            state_of(&f, "notes.txt"),
            State::Clean { record_base: false }
        );
    }

    // A ~/.claude/.gitignore that ignores everything but a few folders; stored in the
    // repo, it must not stop later captures.
    #[test]
    fn a_tracked_gitignore_doesnt_block_capture() {
        let f = setup();
        f.live(".config/app/.gitignore", "*\n!.gitignore\n")
            .live(".config/app/settings.json", "{}");
        capture(&f, &[pick(".gitignore", Action::Track)]);

        capture(&f, &[pick("settings.json", Action::Track)]);

        assert_eq!(repo_file(&f, "settings.json").as_deref(), Some("{}"));
        assert_eq!(
            state_of(&f, "settings.json"),
            State::Clean { record_base: false }
        );
    }

    // Hooks run and see exactly what's being committed.
    #[test]
    fn hooks_see_the_staged_files() {
        let f = setup();
        let hooks = f.dir.path().join("hooks");
        let seen = f.dir.path().join("seen.txt");
        let script = format!(
            "#!/bin/sh\ngit diff --cached --name-only > '{}'\n",
            seen.display()
        );
        write(&hooks.join("pre-commit"), &script);
        chmod(&hooks.join("pre-commit"), 0o755);
        git(
            &f.repo,
            &["config", "core.hooksPath", hooks.to_str().unwrap()],
        );
        f.live(".config/app/a", "one");

        capture(&f, &[pick("a", Action::Track)]);

        assert_eq!(fs::read_to_string(seen).unwrap(), "base/.config/app/a\n");
    }

    // A crash after the commit leaves the repo folder behind HEAD; status flags it and a
    // checkout recovers.
    #[test]
    fn a_crash_after_the_commit_is_flagged_and_recoverable() {
        let f = setup();
        f.live(".config/app/a", "one");
        let mut ctx = ctx(&f);
        let plan = ctx.plan_capture(&[pick("a", Action::Track)]).unwrap();

        let crash = |stage| match stage {
            CaptureStage::AfterCommit => Err(Error::HomeNotSet),
        };
        assert!(ctx.apply_capture_with(plan, &crash).is_err());

        let committed = git(&f.repo, &["show", "HEAD:base/.config/app/a"]);
        assert_eq!(committed, "one");
        let status = self::ctx(&f).status().unwrap();
        assert!(status.files.is_empty(), "{:?}", status.files);
        assert!(matches!(
            status.issues[..],
            [crate::Issue::UncommittedInRepo(_)]
        ));

        git(
            &f.repo,
            &["checkout", "-q", "HEAD", "--", "base/.config/app/a"],
        );
        assert!(matches!(state_of(&f, "a"), State::Clean { .. }));
    }

    #[test]
    fn a_failed_commit_leaves_the_repo_untouched() {
        let f = setup();
        commit_snapshot(&f, "a", "old");
        f.base("base/.config/app/a", Some("old"))
            .live(".config/app/a", "new")
            .live(".config/app/b", "added");
        let hooks = f.dir.path().join("hooks");
        write(
            &hooks.join("pre-commit"),
            "#!/bin/sh\necho rejected by hook >&2\nexit 1\n",
        );
        chmod(&hooks.join("pre-commit"), 0o755);
        git(
            &f.repo,
            &["config", "core.hooksPath", hooks.to_str().unwrap()],
        );
        let before = head(&f);
        let mut ctx = ctx(&f);
        let plan = ctx
            .plan_capture(&[pick("a", Action::Capture), pick("b", Action::Track)])
            .unwrap();

        let err = ctx.apply_capture(plan).unwrap_err();

        assert!(
            matches!(&err, Error::Git { stderr, .. } if stderr.contains("rejected by hook")),
            "{err:?}"
        );
        assert_eq!(head(&f), before);
        assert_eq!(repo_file(&f, "a").as_deref(), Some("old"));
        assert_eq!(repo_file(&f, "b"), None);
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
        assert_eq!(
            ctx.state.entries["base/.config/app/a"].state,
            Some(file("old", 0o644))
        );
    }

    #[test]
    fn modes_are_recorded_in_the_manifest_keeping_its_comments() {
        let f = setup();
        f.live(".config/app/key", "k");
        chmod(&f.env.home.join(".config/app/key"), 0o600);

        let outcome = capture(&f, &[pick("key", Action::Track)]);

        let manifest = fs::read_to_string(f.repo.join("dotlens.toml")).unwrap();
        assert!(
            manifest.contains("# App config, tracked whole."),
            "{manifest}"
        );
        assert!(
            manifest.contains("\"base/.config/app/key\" = \"0600\""),
            "{manifest}"
        );
        let changed = git(
            &f.repo,
            &["show", "--name-only", "--format=", &outcome.commit.unwrap()],
        );
        assert!(changed.contains("dotlens.toml"), "{changed}");
        assert_eq!(state_of(&f, "key"), State::Clean { record_base: false });

        chmod(&f.env.home.join(".config/app/key"), 0o644);
        assert_eq!(state_of(&f, "key"), State::ChangedHere { mode_only: true });
        capture(&f, &[pick("key", Action::Capture)]);

        let manifest = fs::read_to_string(f.repo.join("dotlens.toml")).unwrap();
        assert!(!manifest.contains("base/.config/app/key"), "{manifest}");
        assert_eq!(state_of(&f, "key"), State::Clean { record_base: false });
    }

    #[test]
    fn large_files_warn_and_files_over_the_limit_are_left_out() {
        let f = setup();
        f.live(".config/app/large", &"x".repeat(300 * 1024))
            .live(".config/app/huge", &"x".repeat(3 * 1024 * 1024))
            .live(".config/app/blob", "PNG\0binary");

        let plan = ctx(&f)
            .plan_capture(&[
                pick("large", Action::Track),
                pick("huge", Action::Track),
                pick("blob", Action::Track),
            ])
            .unwrap();

        let warnings: Vec<_> = plan
            .items
            .iter()
            .map(|i| (i.repo_path.as_str(), i.warnings.clone()))
            .collect();
        assert_eq!(
            warnings,
            [
                ("base/.config/app/blob", vec![Warning::Binary]),
                (
                    "base/.config/app/large",
                    vec![Warning::Large { bytes: 300 * 1024 }]
                ),
            ]
        );
        assert_eq!(
            plan.left_out,
            [LeftOut {
                repo_path: "base/.config/app/huge".into(),
                reason: Reason::TooLarge {
                    bytes: 3 * 1024 * 1024,
                    limit: DEFAULT_MAX_BYTES
                },
            }]
        );
    }

    #[test]
    fn the_manifest_can_raise_the_limit() {
        let f = Fixture::new(
            &format!("{MANIFEST}\n[limits]\nmax_file_kib = 4096\n"),
            &["base"],
        );
        f.live(".config/app/huge", &"x".repeat(3 * 1024 * 1024));

        let plan = ctx(&f)
            .plan_capture(&[pick("huge", Action::Track)])
            .unwrap();

        assert!(plan.left_out.is_empty());
        assert_eq!(plan.items.len(), 1);
    }

    // Two dotlens runs: one loads, another restores, then the first captures. The restore's
    // records must survive.
    #[test]
    fn a_capture_keeps_records_saved_by_another_run_since_it_loaded() {
        let f = setup();
        commit_snapshot(&f, "restored", "theirs");
        f.live(".config/app/captured", "mine");
        let mut early = ctx(&f);

        let mut other = ctx(&f);
        let plan = other
            .plan_restore(&[pick("restored", Action::Restore)], &[])
            .unwrap();
        other.apply_restore(plan).unwrap();
        // Edited after the restore, so the early run's stale view has nothing to adopt there.
        f.live(".config/app/restored", "edited");
        let plan = early
            .plan_capture(&[pick("captured", Action::Track)])
            .unwrap();
        early.apply_capture(plan).unwrap();

        let entries = &ctx(&f).state.entries;
        let restored = entries.get("base/.config/app/restored");
        assert_eq!(restored.map(|r| r.op), Some(Op::Restore), "{entries:?}");
        assert!(entries.contains_key("base/.config/app/captured"));
    }

    #[test]
    fn apply_records_bases_that_clean_files_ask_for() {
        let f = setup();
        commit_snapshot(&f, "same", "S");
        f.live(".config/app/same", "S");
        assert_eq!(state_of(&f, "same"), State::Clean { record_base: true });

        let outcome = capture(&f, &[]);

        assert_eq!(outcome.commit, None);
        let record = &ctx(&f).state.entries["base/.config/app/same"];
        assert_eq!(record.op, Op::Adopt);
        assert_eq!(state_of(&f, "same"), State::Clean { record_base: false });
    }

    #[test]
    fn status_names_the_machine_that_changed_a_file_there() {
        let f = setup();
        commit_snapshot(&f, "a", "old");
        f.base("base/.config/app/a", Some("old"))
            .live(".config/app/a", "old");
        f.snapshot_uncommitted("base/.config/app/a", "new");
        git(
            &f.repo,
            &["commit", "-q", "-am", "Capture a\n\nMachine: other-mac"],
        );

        let status = ctx(&f).status().unwrap();

        let a = &status.files[0];
        assert_eq!(a.state, State::ChangedThere { mode_only: false });
        assert_eq!(a.changed_by.as_deref(), Some("other-mac"));
    }
}
