//! Capture: copy chosen live files into the data repo and commit them with a `Machine:`
//! trailer, after a secret scan and a size check. Pushing is a separate step. Plan first, then
//! apply.

use std::fs;

use serde::Serialize;

use crate::commit::{Change, CommitStage};
use crate::compare::{Action, FileState, State};
use crate::content::{Content, read_live};
use crate::context::{Context, Status, UncommittedMode, UncommittedModes};
use crate::fs_util;
use crate::manifest::{MANIFEST_FILE, Manifest, edited_modes, with_modes};
use crate::paths::{HomePath, Mode};
use crate::secrets::{Finding, scan_text};
use crate::state::Op;
use crate::{Error, Result};

/// Warn above this; the plan shows the size.
pub const WARN_BYTES: u64 = 256 * 1024;
/// Leave out above this unless `[limits] max_file_kib` raises it.
pub const DEFAULT_MAX_BYTES: u64 = 2 * 1024 * 1024;
/// Git's binary check: a NUL byte in the first 8,000 bytes.
const BINARY_CHECK_BYTES: usize = 8000;

/// One path the user chose and what to do with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub repo_path: String,
    pub action: Action,
}

/// What a capture will do, for the frontend to show before applying. Read-only outside the
/// engine, so what's applied is what was scanned.
#[derive(Debug, Clone)]
pub struct CapturePlan {
    /// The repo's HEAD when planned; apply refuses if it moved.
    head: String,
    items: Vec<CaptureItem>,
    left_out: Vec<LeftOut>,
    adopt: Vec<Adopt>,
    ignores: Vec<IgnoreItem>,
    /// Entries, and paths inside one, no longer tracked, with their snapshots removed in the
    /// same commit.
    untracks: Vec<IgnoreItem>,
    /// The manifest's text with the ignores in place; `None` when they change no list.
    manifest: Option<String>,
    message: String,
}

impl CapturePlan {
    pub fn items(&self) -> &[CaptureItem] {
        &self.items
    }

    /// Chosen paths that won't be captured, and why.
    pub fn left_out(&self) -> &[LeftOut] {
        &self.left_out
    }

    /// Clean paths whose base gets recorded on apply: adopt on first sync, or self-heal when live
    /// and snapshot agree but the base is stale.
    pub fn adopt(&self) -> &[Adopt] {
        &self.adopt
    }

    /// Entries, and paths inside one, the commit stops tracking; `removed` are their snapshots.
    pub fn untracks(&self) -> &[IgnoreItem] {
        &self.untracks
    }

    /// Paths ignored from now on, in the same commit.
    pub fn ignores(&self) -> &[IgnoreItem] {
        &self.ignores
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

/// A path a capture ignores from now on, on every machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IgnoreItem {
    pub path: HomePath,
    /// Snapshots committed at or under the path, removed from the data repo in the same commit;
    /// the files here stay.
    pub removed: Vec<String>,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LeftOutReason {
    /// Findings not allowed in `[[secrets.allow]]`.
    Secrets {
        findings: Vec<Finding>,
    },
    TooLarge {
        bytes: u64,
        limit: u64,
    },
    /// A new link into another git repo: tracking it replaces it with a real copy; see
    /// [`Context::plan_track_links`].
    RepoLink {
        repo: String,
    },
    /// Its permission in the manifest isn't known to be committed.
    Mode {
        why: UncommittedMode,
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
        self.plan_capture_and_ignore(picks, &[])
    }

    /// [`Context::plan_capture`], and ignoring `ignores` from now on in the same commit, as
    /// [`Context::ignore`] would. A pick inside a path to ignore is refused.
    pub fn plan_capture_and_ignore(
        &self,
        picks: &[Pick],
        ignores: &[HomePath],
    ) -> Result<CapturePlan> {
        let text = match ignores {
            [] => fs_util::read(&Manifest::path(&self.repo))?,
            _ => self.manifest_text()?,
        };
        self.plan_capture_on(
            &self.status()?,
            picks,
            ignores,
            StartFrom {
                text,
                subjects: &[],
                untracks: Vec::new(),
                ignored: Vec::new(),
                keep_links: false,
                modes: self.uncommitted_modes(),
            },
        )
    }

    /// [`Context::plan_capture_and_ignore`] against `status`, starting from `base`: the manifest
    /// text as `self.manifest` stands, and the tracks that already edited it, named in the
    /// commit message.
    pub(crate) fn plan_capture_on(
        &self,
        status: &Status,
        picks: &[Pick],
        ignores: &[HomePath],
        base: StartFrom,
    ) -> Result<CapturePlan> {
        let picked: Vec<&str> = picks.iter().map(|pick| pick.repo_path.as_str()).collect();
        self.check_repo_ready(&picked)?;
        let head = self.head()?;
        let limit = self.capture_limit();

        let mut items = Vec::new();
        let mut left_out = Vec::new();
        for pick in picks {
            let file = status
                .files
                .iter()
                .find(|file| file.repo_path == pick.repo_path)
                .ok_or_else(|| Error::NotInStatus(pick.repo_path.clone()))?;
            if ignores
                .iter()
                .any(|ignore| *ignore == file.path || ignore.contains(&file.path))
            {
                return Err(Error::PickedAndIgnored(file.path.to_string()));
            }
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

            if let Some(why) = base.modes.why(&pick.repo_path) {
                left_out.push(LeftOut {
                    repo_path: pick.repo_path.clone(),
                    reason: LeftOutReason::Mode { why },
                });
                continue;
            }
            let path = file.path.under(&self.env.home);
            if pick.action == Action::Track
                && !base.keep_links
                && let Some((_, repo)) = self.repo_link(&path)
            {
                left_out.push(LeftOut {
                    repo_path: pick.repo_path.clone(),
                    reason: LeftOutReason::RepoLink { repo },
                });
                continue;
            }
            let mut warnings = Vec::new();
            // Read now rather than trust status, so the scan and the plan see the same bytes.
            // A file over the limit isn't read at all.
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
                match self.check_bytes(&pick.repo_path, bytes) {
                    Ok(found) => warnings = found,
                    Err(reason) => {
                        left_out.push(LeftOut {
                            repo_path: pick.repo_path.clone(),
                            reason,
                        });
                        continue;
                    }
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

        // Each ignore edits the manifest as the ones before it (and the tracks) left it.
        let saved = fs_util::read(&Manifest::path(&self.repo))?;
        let mut manifest = self.manifest.clone();
        let mut text = base.text;
        let mut edited = !base.subjects.is_empty() || !base.ignored.is_empty();
        let mut removing: Vec<String> = base
            .ignored
            .iter()
            .flat_map(|ignore| ignore.removed.clone())
            .collect();
        let mut planned = base.ignored;
        for path in ignores {
            let change = self.ignore_change(&manifest, &text, path)?;
            if let Some(new) = change.text {
                text = new;
                edited = true;
            }
            manifest = change.manifest;
            let removed: Vec<String> = change
                .removed
                .into_iter()
                .filter(|repo_path| !removing.contains(repo_path))
                .collect();
            removing.extend(removed.iter().cloned());
            planned.push(IgnoreItem {
                path: path.clone(),
                removed,
            });
        }

        // Choosing a folder that's tracked already may have nothing to write in it.
        let manifest = (edited && text != saved).then_some(text);
        // It starts from what the file says now. A hand edit in it could be discarded before the
        // apply, which would then commit it.
        if manifest.is_some() {
            self.check_repo_ready(&[MANIFEST_FILE])?;
        }
        let adopt = adopts(status);
        let message = commit_message(base.subjects, &items, &planned, &self.config.machine);
        Ok(CapturePlan {
            head,
            items,
            left_out,
            adopt,
            ignores: planned,
            untracks: base.untracks,
            manifest,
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
        fault: &dyn Fn(CommitStage) -> Result<()>,
    ) -> Result<CaptureOutcome> {
        let mut txn = self.begin(Some(&plan.head))?;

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
        self.check_modes_committed(plan.items.iter().map(|item| (&item.path, &*item.repo_path)))?;

        let removed: Vec<&str> = plan
            .ignores
            .iter()
            .chain(&plan.untracks)
            .flat_map(|ignore| ignore.removed.iter().map(String::as_str))
            .collect();
        let mut commit = None;
        if !plan.items.is_empty() || plan.manifest.is_some() || !removed.is_empty() {
            let mut paths: Vec<&str> = plan.items.iter().map(|i| i.repo_path.as_str()).collect();
            paths.extend(&removed);
            if plan.manifest.is_some() || plan.items.iter().any(|item| item.mode_edit.is_some()) {
                paths.push(MANIFEST_FILE);
            }
            self.check_repo_ready(&paths)?;
            commit = Some(self.commit_then_write(&plan, &contents, fault)?);
        }

        let at = self.env.clock.now();
        let recorded_at = commit.as_deref().unwrap_or(&txn.head).to_string();
        for item in &plan.items {
            let live = item.live.clone();
            txn.state
                .record(&item.repo_path, live, &recorded_at, Op::Capture, at);
        }
        // Ignoring means not sharing: the removed snapshots' records go too.
        for repo_path in &removed {
            txn.state.entries.remove(*repo_path);
        }
        self.finish_recording(txn, &plan.adopt)?;

        Ok(CaptureOutcome {
            commit,
            captured: plan.items.into_iter().map(|item| item.repo_path).collect(),
        })
    }

    /// `dotlens.toml` as the capture commits it, with its ignores and `[modes]` edits; `None`
    /// when it doesn't change.
    pub(crate) fn capture_manifest(&self, plan: &CapturePlan) -> Result<Option<String>> {
        let edits: Vec<(&str, Option<Mode>)> = plan
            .items
            .iter()
            .filter_map(|item| Some((item.repo_path.as_str(), item.mode_edit?)))
            .collect();
        Ok(match (&plan.manifest, edits.is_empty()) {
            (None, true) => None,
            (None, false) => Some(edited_modes(&self.repo, &edits)?),
            (Some(text), true) => Some(text.clone()),
            (Some(text), false) => Some(with_modes(&Manifest::path(&self.repo), text, &edits)?),
        })
    }

    /// The largest file a capture takes: 2 MiB unless `[limits] max_file_kib` says otherwise.
    pub(crate) fn capture_limit(&self) -> u64 {
        self.manifest
            .limits
            .max_file_kib
            .map_or(DEFAULT_MAX_BYTES, |kib| kib * 1024)
    }

    /// Checks bytes about to be captured at `repo_path`: their warnings (binary, large), or why
    /// they're left out (over the limit, or secret findings `[[secrets.allow]]` doesn't allow).
    pub(crate) fn check_bytes(
        &self,
        repo_path: &str,
        bytes: &[u8],
    ) -> std::result::Result<Vec<Warning>, LeftOutReason> {
        let size = bytes.len() as u64;
        let limit = self.capture_limit();
        if size > limit {
            return Err(LeftOutReason::TooLarge { bytes: size, limit });
        }
        let findings: Vec<Finding> = scan_text(&String::from_utf8_lossy(bytes))
            .into_iter()
            .filter(|f| !f.is_allowed(repo_path, &self.manifest.secrets.allow))
            .collect();
        if !findings.is_empty() {
            return Err(LeftOutReason::Secrets { findings });
        }
        let mut warnings = Vec::new();
        if bytes[..bytes.len().min(BINARY_CHECK_BYTES)].contains(&0) {
            warnings.push(Warning::Binary);
        }
        if size > WARN_BYTES {
            warnings.push(Warning::Large { bytes: size });
        }
        Ok(warnings)
    }

    /// The `[modes]` change capturing `live` needs: an entry only where the mode differs from
    /// what git implies.
    pub(crate) fn mode_edit(
        &self,
        repo_path: &str,
        live: Option<&FileState>,
    ) -> Option<Option<Mode>> {
        let wanted = match live {
            Some(FileState::File { mode, .. }) if *mode != mode.git_implied() => Some(*mode),
            _ => None,
        };
        let current = self.manifest.modes.get(repo_path).copied();
        (wanted != current).then_some(wanted)
    }

    /// The plan's files and `[modes]` edit, committed through a temporary index so the user's
    /// hooks see exactly what's staged.
    fn commit_then_write(
        &self,
        plan: &CapturePlan,
        contents: &[Content],
        fault: &dyn Fn(CommitStage) -> Result<()>,
    ) -> Result<String> {
        let manifest = self.capture_manifest(plan)?;
        let absent = Content::Absent;
        let mut changes: Vec<(&str, Change)> = plan
            .items
            .iter()
            .zip(contents)
            .map(|(item, content)| (item.repo_path.as_str(), Change::Snapshot(content)))
            .collect();
        for ignore in plan.ignores.iter().chain(&plan.untracks) {
            for repo_path in &ignore.removed {
                changes.push((repo_path.as_str(), Change::Snapshot(&absent)));
            }
        }
        if let Some(text) = &manifest {
            changes.push((MANIFEST_FILE, Change::Manifest(text)));
        }
        self.commit_changes(&changes, &plan.message, fault)
    }
}

/// Clean paths whose base [`Context::record_adopts`] should record: adopt on first sync, or self-heal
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

const CAPTURE_ACTIONS: [Action; 4] = [
    Action::Capture,
    Action::CaptureDeletion,
    Action::Track,
    Action::KeepLive,
];

/// Names every decision: "Track ~/a in base; capture 2 files from mini; keep mini's version of
/// `~/d`; ignore ~/b, ~/c". `tracks`
/// are the subjects of manifest changes made first ("Track ~/a in base", "Stop tracking ~/b
/// in base").
fn commit_message(
    tracks: &[String],
    items: &[CaptureItem],
    ignores: &[IgnoreItem],
    machine: &str,
) -> String {
    let mut parts: Vec<String> = tracks.to_vec();
    // Keeping this machine's version over another machine's change is its own decision.
    let (kept, captured): (Vec<&CaptureItem>, Vec<&CaptureItem>) = items
        .iter()
        .partition(|item| item.action == Action::KeepLive);
    // One file is named, in backticks; more are counted (the body lists them).
    match captured.as_slice() {
        [] => {}
        [one] => parts.push(format!("capture `{}` from {machine}", one.path)),
        all => parts.push(format!("capture {} from {machine}", file_count(all.len()))),
    }
    match kept.as_slice() {
        [] => {}
        [one] => parts.push(format!("keep {machine}'s version of `{}`", one.path)),
        all => parts.push(format!(
            "keep {machine}'s version of {}",
            file_count(all.len())
        )),
    }
    if !ignores.is_empty() {
        let ignored: Vec<String> = ignores
            .iter()
            .map(|ignore| ignore.path.to_string())
            .collect();
        parts.push(format!("ignore {}", ignored.join(", ")));
    }
    let subject = parts
        .iter()
        .enumerate()
        .map(|(i, part)| {
            if i == 0 {
                capitalized(part)
            } else {
                lowercased(part)
            }
        })
        .collect::<Vec<_>>()
        .join("; ");
    let lines = file_lines(items);
    let body = if lines.is_empty() {
        String::new()
    } else {
        format!("{lines}\n")
    };
    format!("{subject}\n\n{body}Machine: {machine}\n")
}

/// What a capture plan builds on: the manifest's text, the subjects of the changes that already
/// edited it (tracks, untracks), and the entries it stops tracking.
pub(crate) struct StartFrom<'a> {
    pub(crate) text: String,
    pub(crate) subjects: &'a [String],
    pub(crate) untracks: Vec<IgnoreItem>,
    /// Ignores already in `text`, listed first.
    pub(crate) ignored: Vec<IgnoreItem>,
    /// Capture new links into another repo as links.
    pub(crate) keep_links: bool,
    /// Files to leave out, their permission in the manifest not being committed.
    pub(crate) modes: UncommittedModes,
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or(String::new(), |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

fn lowercased(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or(String::new(), |first| {
        first.to_lowercase().chain(chars).collect()
    })
}

/// "1 file", "3 files".
pub(crate) fn file_count(count: usize) -> String {
    match count {
        1 => "1 file".to_string(),
        n => format!("{n} files"),
    }
}

/// One line per item for a commit message's body, deletions marked.
pub(crate) fn file_lines(items: &[CaptureItem]) -> String {
    items
        .iter()
        .map(|item| match item.live {
            Some(_) => format!("- {}\n", item.repo_path),
            None => format!("- {} (deleted)\n", item.repo_path),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::LeftOutReason as Reason;
    use super::*;
    use crate::context::tests::{Fixture, chmod, file};
    use crate::git::tests::{git, write_script};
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

    fn home(path: &str) -> HomePath {
        HomePath::try_from(path.to_string()).unwrap()
    }

    #[test]
    fn a_capture_and_its_ignores_make_one_commit_that_names_them() {
        let f = setup();
        f.live(".config/app/a", "B")
            .snapshot("base/.config/app/a", "A")
            .base("base/.config/app/a", Some("A"));
        f.live(".config/app/new/x", "x")
            .live(".config/app/new/y", "y")
            .live(".config/app/scratch.toml", "s");
        let before = head(&f);
        let mut ctx = ctx(&f);

        let plan = ctx
            .plan_capture_and_ignore(
                &[pick("a", Action::Capture)],
                &[
                    home("~/.config/app/new"),
                    home("~/.config/app/scratch.toml"),
                ],
            )
            .unwrap();
        let ignored: Vec<String> = plan.ignores().iter().map(|i| i.path.to_string()).collect();
        assert_eq!(ignored, ["~/.config/app/new", "~/.config/app/scratch.toml"]);
        ctx.apply_capture(plan).unwrap();

        assert_eq!(
            git(&f.repo, &["rev-parse", "HEAD~1"]).trim(),
            before,
            "one commit"
        );
        assert_eq!(
            git(&f.repo, &["show", "--name-only", "--format=", "HEAD"]),
            "base/.config/app/a\ndotlens.toml\n"
        );
        assert_eq!(
            git(&f.repo, &["log", "-1", "--format=%B"]),
            "Capture `~/.config/app/a` from test-mac; ignore ~/.config/app/new, ~/.config/app/scratch.toml\n\n- base/.config/app/a\n\nMachine: test-mac\n\n"
        );
        let entry = crate::Manifest::load(&f.repo).unwrap().entries.remove(0);
        assert_eq!(entry.ignore, ["/new/", "/scratch.toml"]);
        let status = f.status();
        assert_eq!(status.len(), 1, "{status:?}");
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
    }

    #[test]
    fn ignores_alone_make_one_commit_and_remove_their_snapshots() {
        let f = setup();
        f.live(".config/app/logs2/x", "x")
            .snapshot("base/.config/app/logs2/x", "x")
            .base("base/.config/app/logs2/x", Some("x"));
        f.live(".config/app/scratch.toml", "s");
        let mut ctx = ctx(&f);

        let plan = ctx
            .plan_capture_and_ignore(
                &[],
                &[
                    home("~/.config/app/logs2"),
                    home("~/.config/app/scratch.toml"),
                ],
            )
            .unwrap();
        assert_eq!(plan.ignores()[0].removed, ["base/.config/app/logs2/x"]);
        ctx.apply_capture(plan).unwrap();

        assert_eq!(
            git(&f.repo, &["log", "-1", "--format=%s"]).trim(),
            "Ignore ~/.config/app/logs2, ~/.config/app/scratch.toml"
        );
        assert_eq!(
            git(&f.repo, &["show", "--name-only", "--format=", "HEAD"]),
            "base/.config/app/logs2/x\ndotlens.toml\n"
        );
        assert!(!f.repo.join("base/.config/app/logs2/x").exists());
        assert!(
            f.env.home.join(".config/app/logs2/x").exists(),
            "live stays"
        );
        assert!(!ctx.state().entries.contains_key("base/.config/app/logs2/x"));
        assert!(f.status().is_empty());
    }

    #[test]
    fn a_path_both_picked_and_ignored_is_refused() {
        let f = setup();
        f.live(".config/app/new/x", "x");

        let err = ctx(&f)
            .plan_capture_and_ignore(
                &[pick("new/x", Action::Track)],
                &[home("~/.config/app/new")],
            )
            .unwrap_err();

        assert!(matches!(err, Error::PickedAndIgnored(_)), "{err}");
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
    fn a_commit_of_one_file_names_it_in_backticks() {
        let f = setup();
        f.live(".config/app/a", "a");

        let plan = ctx(&f).plan_capture(&[pick("a", Action::Track)]).unwrap();

        assert_eq!(
            plan.message,
            "Capture `~/.config/app/a` from test-mac\n\n- base/.config/app/a\n\nMachine: test-mac\n"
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
    fn keep_live_on_a_change_there_writes_this_machines_version_over_it() {
        let f = setup();
        commit_snapshot(&f, "a", "theirs");
        f.base("base/.config/app/a", Some("mine"))
            .live(".config/app/a", "mine");
        assert_eq!(state_of(&f, "a"), State::ChangedThere { mode_only: false });

        capture(&f, &[pick("a", Action::KeepLive)]);

        assert_eq!(repo_file(&f, "a").as_deref(), Some("mine"));
        assert_eq!(f.read_live(".config/app/a").as_deref(), Some("mine"));
        assert_eq!(state_of(&f, "a"), State::Clean { record_base: false });
        // The other machine still has its version, recorded as its base: it's offered this one.
        f.live(".config/app/a", "theirs")
            .base("base/.config/app/a", Some("theirs"));
        assert_eq!(state_of(&f, "a"), State::ChangedThere { mode_only: false });
    }

    #[test]
    fn a_keep_live_commit_says_whose_version_it_keeps() {
        let subject = |f: &Fixture| {
            git(&f.repo, &["log", "-1", "--format=%s"])
                .trim()
                .to_string()
        };
        let f = setup();
        commit_snapshot(&f, "a", "theirs");
        f.base("base/.config/app/a", Some("mine"))
            .live(".config/app/a", "mine");
        capture(&f, &[pick("a", Action::KeepLive)]);
        assert_eq!(subject(&f), "Keep test-mac's version of `~/.config/app/a`");

        let f = setup();
        commit_snapshot(&f, "a", "theirs");
        commit_snapshot(&f, "b", "theirs");
        f.base("base/.config/app/a", Some("mine"))
            .live(".config/app/a", "mine")
            .base("base/.config/app/b", Some("mine"))
            .live(".config/app/b", "mine")
            .live(".config/app/c", "new");
        capture(
            &f,
            &[
                pick("a", Action::KeepLive),
                pick("b", Action::KeepLive),
                pick("c", Action::Track),
            ],
        );
        assert_eq!(
            subject(&f),
            "Capture `~/.config/app/c` from test-mac; keep test-mac's version of 2 files"
        );
    }

    #[test]
    fn keep_live_on_a_deletion_there_puts_the_file_back() {
        let f = setup();
        f.base("base/.config/app/a", Some("mine"))
            .live(".config/app/a", "mine");
        assert_eq!(state_of(&f, "a"), State::DeletedThere);

        capture(&f, &[pick("a", Action::KeepLive)]);

        assert_eq!(repo_file(&f, "a").as_deref(), Some("mine"));
        assert_eq!(state_of(&f, "a"), State::Clean { record_base: false });
        // The machine that deleted it recorded the deletion: it gets the file back.
        fs::remove_file(f.env.home.join(".config/app/a")).unwrap();
        f.base("base/.config/app/a", None);
        assert_eq!(state_of(&f, "a"), State::ChangedThere { mode_only: false });
    }

    #[test]
    fn keep_live_on_a_file_new_there_removes_it_from_the_repo() {
        let f = setup();
        commit_snapshot(&f, "a", "theirs");
        assert_eq!(state_of(&f, "a"), State::MissingHere);

        let outcome = capture(&f, &[pick("a", Action::KeepLive)]);

        assert_eq!(outcome.captured, ["base/.config/app/a"]);
        assert_eq!(repo_file(&f, "a"), None);
        assert_eq!(f.read_live(".config/app/a"), None);
        assert_eq!(git(&f.repo, &["ls-files", "base"]), "");
        let message = git(&f.repo, &["log", "-1", "--format=%B"]);
        assert!(
            message.contains("- base/.config/app/a (deleted)"),
            "{message}"
        );
        assert_eq!(ctx(&f).state.base("base/.config/app/a"), Base::Missing);
        assert!(f.status().is_empty());
        // The machine it was new on recorded it: it sees the file deleted here.
        f.live(".config/app/a", "theirs")
            .base("base/.config/app/a", Some("theirs"));
        assert_eq!(state_of(&f, "a"), State::DeletedThere);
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
        let Reason::Secrets { findings } = &left_out.reason else {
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

    // A capture that edits `dotlens.toml` writes the whole file.
    #[test]
    fn apply_refuses_to_overwrite_a_hand_edit_of_the_manifest_only_when_it_changes_it() {
        let f = setup();
        f.live(".config/app/plain", "one")
            .live(".config/app/private", "two");
        chmod(&f.env.home.join(".config/app/private"), 0o600);
        let edited = format!("{MANIFEST}\n# Not committed yet.\n");
        let edit = || f.snapshot_uncommitted("dotlens.toml", &edited);

        let mut ctx = ctx(&f);
        let with_a_mode = ctx.plan_capture(&[pick("private", Action::Track)]).unwrap();
        let with_an_ignore = ctx
            .plan_capture_and_ignore(
                &[],
                &[HomePath::try_from("~/.config/app/plain".to_string()).unwrap()],
            )
            .unwrap();
        let without = ctx.plan_capture(&[pick("plain", Action::Track)]).unwrap();
        edit();
        for plan in [with_a_mode, with_an_ignore] {
            let err = ctx.apply_capture(plan).unwrap_err();
            assert!(
                matches!(&err, Error::RepoDirty(paths) if paths == &["dotlens.toml"]),
                "{err:?}"
            );
        }

        ctx.apply_capture(without).unwrap();

        let manifest = fs::read_to_string(f.repo.join("dotlens.toml")).unwrap();
        assert_eq!(manifest, edited);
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
        write_script(&hooks.join("pre-commit"), &script);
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
            CommitStage::AfterCommit => Err(Error::HomeNotSet),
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
        write_script(
            &hooks.join("pre-commit"),
            "#!/bin/sh\necho rejected by hook >&2\nexit 1\n",
        );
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
    fn a_file_of_exactly_the_limit_is_captured() {
        let manifest = format!("{MANIFEST}\n[limits]\nmax_file_kib = 1\n");
        let f = Fixture::new(&manifest, &["base"]);
        f.live(".config/app/at", &"x".repeat(1024))
            .live(".config/app/over", &"x".repeat(1025));

        let plan = ctx(&f)
            .plan_capture(&[pick("at", Action::Track), pick("over", Action::Track)])
            .unwrap();

        let taken: Vec<_> = plan.items.iter().map(|i| i.repo_path.as_str()).collect();
        assert_eq!(taken, ["base/.config/app/at"]);
        assert_eq!(
            plan.left_out,
            [LeftOut {
                repo_path: "base/.config/app/over".into(),
                reason: Reason::TooLarge {
                    bytes: 1025,
                    limit: 1024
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
            .plan_restore(&[pick("restored", Action::Restore)])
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
    fn a_base_another_run_recorded_since_the_plan_stays() {
        let f = setup();
        commit_snapshot(&f, "same", "S");
        f.live(".config/app/same", "S");
        let mut ctx = ctx(&f);
        let plan = ctx.plan_capture(&[]).unwrap();
        assert_eq!(plan.adopt().len(), 1);
        f.base("base/.config/app/same", Some("S"));

        ctx.apply_capture(plan).unwrap();

        let record = &self::ctx(&f).state.entries["base/.config/app/same"];
        assert_eq!(record.op, Op::Capture);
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

    #[test]
    fn status_names_the_machine_a_file_missing_here_came_from() {
        let f = setup();
        f.snapshot_uncommitted("base/.config/app/a", "new");
        git(&f.repo, &["add", "-A"]);
        git(
            &f.repo,
            &["commit", "-q", "-m", "Capture a\n\nMachine: other-mac"],
        );

        let status = ctx(&f).status().unwrap();

        let a = &status.files[0];
        assert_eq!(a.state, State::MissingHere);
        assert_eq!(a.changed_by.as_deref(), Some("other-mac"));
    }
}
