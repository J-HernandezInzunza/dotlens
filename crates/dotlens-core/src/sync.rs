//! Sharing the data repo: push scans every outgoing commit for secrets before anything leaves
//! this machine, and pull fast-forwards, or when asked puts this machine's commits after the
//! remote's, so a pull never makes a merge for the user to sort out inside their config.

use std::path::PathBuf;

use jiff::Timestamp;
use serde::Serialize;

use crate::context::Context;
use crate::env::Env;
use crate::git::RepoState;
use crate::secrets::{Finding, scan_text};
use crate::state::StateLock;
use crate::{Error, Result, git};

/// What a push will send, for the frontend to show first. Read-only outside the engine, so what's
/// pushed is what was scanned.
#[derive(Debug, Clone)]
pub struct PushPlan {
    head: String,
    remote: String,
    branch: String,
    first: bool,
    behind: usize,
    commits: Vec<CommitInfo>,
    findings: Vec<PushFinding>,
}

impl PushPlan {
    pub fn remote(&self) -> &str {
        &self.remote
    }

    pub fn branch(&self) -> &str {
        &self.branch
    }

    /// The branch has no upstream yet: nothing from it has been pushed before.
    pub fn is_first(&self) -> bool {
        self.first
    }

    /// Commits the remote doesn't have, oldest first.
    pub fn commits(&self) -> &[CommitInfo] {
        &self.commits
    }

    /// Commits the remote has that this machine doesn't, as of a fetch during the plan. A push
    /// is refused until they're pulled.
    pub fn behind(&self) -> usize {
        self.behind
    }

    /// Secrets in lines the outgoing commits add, not allowed in `[[secrets.allow]]`. Any
    /// finding blocks the push.
    pub fn findings(&self) -> &[PushFinding] {
        &self.findings
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommitInfo {
    pub id: String,
    pub subject: String,
    /// The machine that made it, as it's called now; `None` for a commit dotlens didn't make.
    pub machine: Option<String>,
    /// When the change was made (the author date).
    pub time: Timestamp,
    /// Paths in the data repo the commit changes; a merge's against its first parent.
    pub files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PushFinding {
    pub commit: String,
    /// The path in the data repo.
    pub path: String,
    /// `line` is the line in that commit's version of the file.
    pub finding: Finding,
}

/// A fetch of the upstream, made by [`Context::fetcher`]; it can run on another thread.
pub struct Fetcher {
    env: Env,
    repo: PathBuf,
    remote: String,
}

impl Fetcher {
    /// Brings the remote's commits into its tracking branch; changes nothing else.
    pub fn run(&self) -> Result<()> {
        git::run(&self.env, &self.repo, &["fetch", "-q", &self.remote]).map(|_| ())
    }
}

#[derive(Debug)]
pub struct PullOutcome {
    /// Commits brought in, oldest first; empty when already up to date.
    pub commits: Vec<CommitInfo>,
    /// Why files that already match couldn't be recorded as synced. The pull itself worked, and
    /// the next one tries again.
    pub unrecorded: Option<Error>,
}

impl Context {
    /// Lists the commits the remote doesn't have and scans every line they add. Reads only.
    pub fn plan_push(&self) -> Result<PushPlan> {
        let branch = self.branch()?;
        let upstream = self.upstream_remote(&branch)?;
        let first = upstream.is_none();
        let remote = match upstream {
            Some(remote) => remote,
            None => self.push_remote()?,
        };
        git::run(&self.env, &self.repo, &["fetch", "-q", &remote])?;
        let behind = self.behind_remote(&remote, &branch)?;
        let head = self.head()?;
        let not_on_remote = format!("--remotes={remote}");
        let commits = self.commits(&[&head, "--not", &not_on_remote])?;
        let mut findings = Vec::new();
        for commit in &commits {
            findings.extend(self.scan_commit(&commit.id)?);
        }
        Ok(PushPlan {
            head,
            remote,
            branch,
            first,
            behind,
            commits,
            findings,
        })
    }

    /// Pushes exactly the planned commit. Refuses if the plan has findings or HEAD moved since.
    /// A first push sets the upstream.
    pub fn push(&self, plan: &PushPlan) -> Result<()> {
        if !plan.findings.is_empty() {
            return Err(Error::SecretsInOutgoing(plan.findings.len()));
        }
        if plan.behind > 0 {
            return Err(Error::RemoteAhead {
                behind: plan.behind,
            });
        }
        let now = self.head()?;
        if now != plan.head {
            return Err(Error::RepoMovedSincePlan {
                planned: plan.head.clone(),
                now,
            });
        }
        // The planned commit itself, not whatever the branch points at by now.
        let refspec = format!("{}:refs/heads/{}", plan.head, plan.branch);
        git::run(
            &self.env,
            &self.repo,
            &["push", "-q", &plan.remote, &refspec],
        )?;
        if plan.first {
            let upstream = format!("{}/{}", plan.remote, plan.branch);
            git::run(
                &self.env,
                &self.repo,
                &["branch", "-q", "--set-upstream-to", &upstream, &plan.branch],
            )?;
        }
        Ok(())
    }

    /// Fetches and fast-forwards to the upstream. Refuses a diverged history, changing nothing.
    pub fn pull(&mut self) -> Result<PullOutcome> {
        self.pull_with(false)
    }

    /// Fetches, then puts this machine's commits the remote doesn't have after the remote's
    /// (a fast-forward when there are none). A conflict undoes the rebase, changing nothing.
    pub fn pull_rebase(&mut self) -> Result<PullOutcome> {
        self.pull_with(true)
    }

    fn pull_with(&mut self, rebase: bool) -> Result<PullOutcome> {
        let state = git::repo_state(&self.env, &self.repo)?;
        if state != RepoState::Ready {
            return Err(Error::RepoBusy(state));
        }
        // No capture, restore or undo may run while the repo moves under it.
        let lock = StateLock::acquire(&self.env, &self.state.repo.root_commit)?;
        let branch = self.branch()?;
        let remote = self
            .upstream_remote(&branch)?
            .ok_or_else(|| Error::NoUpstream(branch.clone()))?;
        git::run(&self.env, &self.repo, &["fetch", "-q", &remote])?;
        // Before the repo moves, for a match made since the last pull; after it, for a new one.
        let unrecorded = self.record_matches(&lock).err();
        let counts = git::run(
            &self.env,
            &self.repo,
            &["rev-list", "--left-right", "--count", "HEAD...@{u}"],
        )?;
        let mut counts = counts.split_whitespace().map(|n| n.parse().unwrap_or(0));
        let (ahead, behind) = (counts.next().unwrap_or(0), counts.next().unwrap_or(0));
        if behind == 0 {
            return Ok(PullOutcome {
                commits: Vec::new(),
                unrecorded,
            });
        }
        if ahead > 0 && !rebase {
            return Err(Error::Diverged { ahead, behind });
        }
        let commits = self.commits(&["HEAD..@{u}"])?;
        if ahead == 0 {
            git::run(&self.env, &self.repo, &["merge", "-q", "--ff-only", "@{u}"])?;
        } else if let Err(err) = git::run(
            &self.env,
            &self.repo,
            // Git would take a file deleted there and a similar one added for a rename, and move
            // this machine's edit into a file it never touched, with no conflict. `recursive` is
            // for git 2.34 to 2.49: their default, `ort`, ignores `no-renames`.
            &[
                "rebase",
                "-q",
                "-s",
                "recursive",
                "-X",
                "no-renames",
                "@{u}",
            ],
        ) {
            // Stopped on a conflict: name the files, then put everything back as it was.
            if git::repo_state(&self.env, &self.repo)? != RepoState::Rebasing {
                return Err(err);
            }
            let files = git::run(
                &self.env,
                &self.repo,
                &["diff", "--name-only", "--diff-filter=U"],
            )?
            .lines()
            .map(String::from)
            .collect();
            git::run(&self.env, &self.repo, &["rebase", "--abort"])?;
            return Err(Error::RebaseConflict(files));
        }
        self.refresh()?;
        let unrecorded = unrecorded.or(self.record_matches(&lock).err());
        Ok(PullOutcome {
            commits,
            unrecorded,
        })
    }

    /// Commits the upstream has that this machine doesn't, oldest first, as of the last fetch
    /// (no network); empty with no upstream.
    pub fn incoming(&self) -> Result<Vec<CommitInfo>> {
        let branch = self.branch()?;
        if self.upstream_remote(&branch)?.is_none() {
            return Ok(Vec::new());
        }
        self.commits(&["HEAD..@{u}"])
    }

    /// What fetching the upstream takes, to run away from the context (a thread); `None` with
    /// no upstream.
    pub fn fetcher(&self) -> Result<Option<Fetcher>> {
        let branch = self.branch()?;
        Ok(self.upstream_remote(&branch)?.map(|remote| Fetcher {
            env: self.env.clone(),
            repo: self.repo.clone(),
            remote,
        }))
    }

    fn branch(&self) -> Result<String> {
        let state = git::repo_state(&self.env, &self.repo)?;
        if state != RepoState::Ready {
            return Err(Error::RepoBusy(state));
        }
        Ok(
            git::run(&self.env, &self.repo, &["symbolic-ref", "--short", "HEAD"])?
                .trim()
                .to_string(),
        )
    }

    /// The remote `branch` tracks, if it has an upstream.
    fn upstream_remote(&self, branch: &str) -> Result<Option<String>> {
        let key = format!("branch.{branch}.remote");
        match git::run(&self.env, &self.repo, &["config", "--get", &key]) {
            Ok(remote) if !remote.trim().is_empty() => Ok(Some(remote.trim().to_string())),
            Ok(_) => Ok(None),
            // `git config --get` exits 1 when the key isn't set.
            Err(Error::Git { .. }) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// How many commits `<remote>/<branch>` has that HEAD doesn't; 0 when it doesn't exist yet.
    fn behind_remote(&self, remote: &str, branch: &str) -> Result<usize> {
        let tracking = format!("refs/remotes/{remote}/{branch}");
        if git::run(
            &self.env,
            &self.repo,
            &["rev-parse", "--verify", "-q", &tracking],
        )
        .is_err()
        {
            return Ok(0);
        }
        let range = format!("HEAD..{tracking}");
        let count = git::run(&self.env, &self.repo, &["rev-list", "--count", &range])?;
        Ok(count.trim().parse().unwrap_or(0))
    }

    /// Where a first push goes: `origin`, or the only remote there is.
    fn push_remote(&self) -> Result<String> {
        let remotes: Vec<String> = git::run(&self.env, &self.repo, &["remote"])?
            .lines()
            .map(String::from)
            .collect();
        match remotes.as_slice() {
            [] => Err(Error::NoRemote(self.repo.clone())),
            [only] => Ok(only.clone()),
            several if several.iter().any(|r| r == "origin") => Ok("origin".into()),
            several => Err(Error::ChooseRemote(several.to_vec())),
        }
    }

    /// Commits selected by `range` (rev-list arguments), oldest first.
    fn commits(&self, range: &[&str]) -> Result<Vec<CommitInfo>> {
        // Each record: a separator, the fields, then the changed paths one per line.
        let format = "--format=%x1e%H%x1f%at%x1f%s%x1f";
        let mut args = vec![
            "-c",
            "core.quotePath=false",
            "log",
            "--reverse",
            "--name-only",
            "--diff-merges=first-parent",
            format,
        ];
        args.extend(range);
        let output = git::run(&self.env, &self.repo, &args)?;
        let mut commits = parse_log(&output)?;
        let ids: Vec<&str> = commits.iter().map(|commit| commit.id.as_str()).collect();
        let makers = self.makers(&ids)?;
        for (commit, maker) in commits.iter_mut().zip(makers) {
            commit.machine = maker.name;
        }
        Ok(commits)
    }

    /// Findings in the lines `commit` adds, against its first parent (a merge's resolution
    /// included). Allowed fingerprints are the current manifest's.
    fn scan_commit(&self, commit: &str) -> Result<Vec<PushFinding>> {
        let patch = git::run(
            &self.env,
            &self.repo,
            &[
                "-c",
                "core.quotePath=false",
                "show",
                "--format=",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                // What git calls binary too, or marks `-diff`: it would only say they differ.
                "--text",
                "--no-prefix",
                "--unified=0",
                "--diff-merges=first-parent",
                commit,
            ],
        )?;
        let allow = &self.manifest.secrets.allow;
        let mut findings = Vec::new();
        let mut path: Option<&str> = None;
        let mut in_header = false;
        let mut line_number = 0;
        for line in patch.lines() {
            if line.starts_with("diff --git ") {
                in_header = true;
                path = None;
            } else if in_header {
                if let Some(new_path) = line.strip_prefix("+++ ") {
                    // Git ends the line with a tab when the path holds a space.
                    let new_path = new_path.strip_suffix('\t').unwrap_or(new_path);
                    // A deleted file's new side is /dev/null; it adds nothing.
                    path = (new_path != "/dev/null").then_some(new_path);
                } else if line.starts_with("@@") {
                    in_header = false;
                    line_number = hunk_start(line);
                }
            } else if line.starts_with("@@") {
                line_number = hunk_start(line);
            } else if let Some(added) = line.strip_prefix('+') {
                if let Some(path) = path {
                    for mut finding in scan_text(added) {
                        if !finding.is_allowed(path, allow) {
                            finding.line = line_number;
                            findings.push(PushFinding {
                                commit: commit.to_string(),
                                path: path.to_string(),
                                finding,
                            });
                        }
                    }
                }
                line_number += 1;
            }
        }
        Ok(findings)
    }
}

/// Commits from `git log` in the format `commits` asks for: per record a 0x1e, then id, author
/// time and subject each ended by 0x1f, then the changed paths one per line. The machine isn't in it.
fn parse_log(output: &str) -> Result<Vec<CommitInfo>> {
    let mut commits = Vec::new();
    for record in output.split('\x1e') {
        let mut fields = record.split('\x1f');
        let Some(id) = fields.next().filter(|id| !id.is_empty()) else {
            continue;
        };
        let seconds = fields.next().unwrap_or_default();
        let time = seconds
            .parse()
            .ok()
            .and_then(|seconds| Timestamp::from_second(seconds).ok())
            .ok_or_else(|| Error::GitOutput(format!("{id} {seconds}")))?;
        let subject = fields.next().unwrap_or_default().to_string();
        let files = fields
            .next()
            .unwrap_or_default()
            .lines()
            .filter(|line| !line.is_empty())
            .map(String::from)
            .collect();
        commits.push(CommitInfo {
            id: id.to_string(),
            subject,
            machine: None,
            time,
            files,
        });
    }
    Ok(commits)
}

/// The new side's first line from `@@ -a,b +c,d @@`.
fn hunk_start(header: &str) -> usize {
    header
        .split_whitespace()
        .find_map(|part| part.strip_prefix('+'))
        .and_then(|range| range.split(',').next())
        .and_then(|start| start.parse().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::compare::State;
    use crate::context::tests::{Fixture, chmod};
    use crate::git::tests::git;

    const MANIFEST: &str =
        "version = 1\n[profiles.base]\n[[entry]]\nprofile = \"base\"\ntarget = \"~/.zshrc\"\n";

    /// A fixture whose repo has `origin`, a bare hub, and nothing pushed yet.
    fn with_hub() -> (Fixture, PathBuf) {
        let fx = Fixture::new(MANIFEST, &["base"]);
        let hub = fx.dir.path().join("hub.git");
        git(
            fx.dir.path(),
            &["init", "-q", "--bare", "-b", "main", hub.to_str().unwrap()],
        );
        git(
            &fx.repo,
            &["remote", "add", "origin", hub.to_str().unwrap()],
        );
        (fx, hub)
    }

    /// Commits a file by hand, the way a user might edit the data repo outside dotlens.
    fn commit_file(repo: &Path, path: &str, contents: &str, message: &str) {
        let full = repo.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, contents).unwrap();
        git(repo, &["add", "-A"]);
        git(repo, &["commit", "-q", "-m", message]);
    }

    fn token() -> String {
        format!("ghp_{}", "a1B2".repeat(9))
    }

    fn pushed(fx: &Fixture) -> Context {
        let ctx = Context::load(fx.env.clone()).unwrap();
        let plan = ctx.plan_push().unwrap();
        ctx.push(&plan).unwrap();
        ctx
    }

    #[test]
    fn outgoing_commits_carry_their_time_and_a_merges_files_against_its_first_parent() {
        let (fx, _hub) = with_hub();
        pushed(&fx);
        git(&fx.repo, &["switch", "-q", "-c", "side"]);
        commit_file(&fx.repo, "base/.zshrc", "from side\n", "Side");
        git(&fx.repo, &["switch", "-q", "main"]);
        commit_file(&fx.repo, "base/.bashrc", "on main\n", "Main");
        git(&fx.repo, &["merge", "-q", "--no-ff", "--no-commit", "side"]);
        git(
            &fx.repo,
            &[
                "commit",
                "-q",
                "--date=2026-12-17T14:32:00Z",
                "-m",
                "Merge side",
            ],
        );
        let ctx = Context::load(fx.env.clone()).unwrap();

        let plan = ctx.plan_push().unwrap();

        let commits: Vec<(&str, Vec<&str>)> = plan
            .commits()
            .iter()
            .map(|c| {
                (
                    c.subject.as_str(),
                    c.files.iter().map(String::as_str).collect(),
                )
            })
            .collect();
        assert_eq!(
            commits,
            [
                ("Side", vec!["base/.zshrc"]),
                ("Main", vec!["base/.bashrc"]),
                ("Merge side", vec!["base/.zshrc"]),
            ]
        );
        let merge = &plan.commits()[2];
        assert_eq!(merge.time.to_string(), "2026-12-17T14:32:00Z");
    }

    #[test]
    fn a_log_record_with_an_unreadable_time_is_an_error() {
        let record = "\x1eabc123\x1fnot-a-time\x1fSubject\x1f\nbase/.zshrc\n";

        assert!(matches!(parse_log(record), Err(Error::GitOutput(_))));
        let good = record.replace("not-a-time", "1797517920");
        let commits = parse_log(&good).unwrap();
        assert_eq!(commits[0].time.to_string(), "2026-12-17T14:32:00Z");
        assert_eq!(commits[0].files, ["base/.zshrc"]);
    }

    #[test]
    fn a_first_push_lists_every_commit_and_says_its_the_first() {
        let (fx, _hub) = with_hub();
        let ctx = Context::load(fx.env.clone()).unwrap();

        let plan = ctx.plan_push().unwrap();

        assert!(plan.is_first());
        assert_eq!((plan.remote(), plan.branch()), ("origin", "main"));
        let subjects: Vec<&str> = plan.commits().iter().map(|c| c.subject.as_str()).collect();
        assert_eq!(subjects, ["root", "manifest"]);
        assert!(plan.findings().is_empty());
    }

    #[test]
    fn push_sends_the_planned_commit_and_sets_the_upstream() {
        let (fx, hub) = with_hub();

        let ctx = pushed(&fx);

        let head = git(&fx.repo, &["rev-parse", "HEAD"]);
        assert_eq!(git(&hub, &["rev-parse", "main"]), head);
        let upstream = git(&fx.repo, &["rev-parse", "--abbrev-ref", "@{u}"]);
        assert_eq!(upstream.trim(), "origin/main");
        let again = ctx.plan_push().unwrap();
        assert!(!again.is_first());
        assert!(again.commits().is_empty());
    }

    #[test]
    fn a_secret_in_a_hand_made_outgoing_commit_blocks_the_push() {
        let (fx, hub) = with_hub();
        pushed(&fx);
        commit_file(
            &fx.repo,
            "base/.zshrc",
            &format!("a=1\nexport GITHUB_TOKEN={}\n", token()),
            "Hand edit\n\nMachine: mini",
        );
        let ctx = Context::load(fx.env.clone()).unwrap();

        let plan = ctx.plan_push().unwrap();

        assert_eq!(plan.findings().len(), 1);
        let found = &plan.findings()[0];
        assert_eq!(found.path, "base/.zshrc");
        assert_eq!(found.finding.line, 2);
        assert_eq!(found.finding.rule, "github-token");
        assert_eq!(plan.commits()[0].machine.as_deref(), Some("mini"));
        assert!(!format!("{plan:?}").contains(&token()));
        let hub_before = git(&hub, &["rev-parse", "main"]);
        assert!(matches!(ctx.push(&plan), Err(Error::SecretsInOutgoing(1))));
        assert_eq!(git(&hub, &["rev-parse", "main"]), hub_before);
    }

    // VS Code keeps its settings under `Library/Application Support`.
    #[test]
    fn an_allowed_secret_in_a_path_with_a_space_doesnt_block() {
        let (fx, _hub) = with_hub();
        let path = "base/Application Support/settings.json";
        let line = format!("token = {}", token());
        commit_file(&fx.repo, path, &line, "Capture");
        let plan = Context::load(fx.env.clone()).unwrap().plan_push().unwrap();
        assert_eq!(plan.findings()[0].path, path);

        let finding = &plan.findings()[0].finding;
        let allow = format!(
            "{MANIFEST}[[secrets.allow]]\nfile = \"{path}\"\nrule = \"{}\"\nfingerprint = \"{}\"\n",
            finding.rule, finding.fingerprint
        );
        commit_file(&fx.repo, "dotlens.toml", &allow, "Allow it");

        let plan = Context::load(fx.env.clone()).unwrap().plan_push().unwrap();
        assert_eq!(plan.findings(), []);
    }

    #[test]
    fn a_secret_in_a_file_git_shows_as_binary_blocks() {
        let (fx, _hub) = with_hub();
        let secret = format!("token = {}\n", token());
        commit_file(
            &fx.repo,
            "base/.gitattributes",
            "*.json -diff\n",
            "Attributes",
        );
        commit_file(&fx.repo, "base/a.json", &secret, "Marked");
        commit_file(&fx.repo, "base/b.plist", &format!("\0\n{secret}"), "Binary");

        let plan = Context::load(fx.env.clone()).unwrap().plan_push().unwrap();

        let found: Vec<(&str, usize)> = plan
            .findings()
            .iter()
            .map(|f| (f.path.as_str(), f.finding.line))
            .collect();
        assert_eq!(found, [("base/a.json", 1), ("base/b.plist", 2)]);
    }

    #[test]
    fn a_finding_names_its_line_in_the_file_not_in_the_change() {
        let (fx, _hub) = with_hub();
        let lines = |last: &str| format!("{}{last}\n", "a=1\n".repeat(20));
        commit_file(&fx.repo, "base/.zshrc", &lines("b=1"), "Capture");
        pushed(&fx);
        let first = format!("export GITHUB_TOKEN={}\n", token());
        let both = format!("{first}{}", lines(&format!("NPM_TOKEN={}", token())));
        commit_file(&fx.repo, "base/.zshrc", &both, "Hand edit");

        let plan = Context::load(fx.env.clone()).unwrap().plan_push().unwrap();

        let found: Vec<usize> = plan.findings().iter().map(|f| f.finding.line).collect();
        assert_eq!(found, [1, 22]);
    }

    #[test]
    fn a_secret_added_then_removed_still_blocks_because_history_keeps_it() {
        let (fx, _hub) = with_hub();
        commit_file(&fx.repo, "base/.zshrc", &format!("t={}\n", token()), "oops");
        commit_file(&fx.repo, "base/.zshrc", "t=\n", "remove it");
        let ctx = Context::load(fx.env.clone()).unwrap();

        let plan = ctx.plan_push().unwrap();

        assert_eq!(plan.findings().len(), 1);
        let oops = &plan.commits()[2];
        assert_eq!(oops.subject, "oops");
        assert_eq!(plan.findings()[0].commit, oops.id);
    }

    #[test]
    fn a_secret_added_while_resolving_a_merge_blocks() {
        let (fx, _hub) = with_hub();
        git(&fx.repo, &["checkout", "-q", "-b", "side"]);
        commit_file(&fx.repo, "base/a", "side\n", "side");
        git(&fx.repo, &["checkout", "-q", "main"]);
        commit_file(&fx.repo, "base/b", "main\n", "main");
        git(&fx.repo, &["merge", "-q", "--no-commit", "side"]);
        std::fs::write(fx.repo.join("base/a"), format!("side\nt={}\n", token())).unwrap();
        git(&fx.repo, &["add", "-A"]);
        git(&fx.repo, &["commit", "-q", "-m", "merge"]);
        let ctx = Context::load(fx.env.clone()).unwrap();

        let plan = ctx.plan_push().unwrap();

        let merge = plan
            .commits()
            .iter()
            .find(|c| c.subject == "merge")
            .unwrap();
        assert!(
            plan.findings().iter().any(|f| f.commit == merge.id),
            "{plan:?}"
        );
    }

    #[test]
    fn an_allowed_fingerprint_doesnt_block() {
        let (fx, _hub) = with_hub();
        let line = format!("export GITHUB_TOKEN={}", token());
        let fingerprint = scan_text(&line)[0].fingerprint.clone();
        let manifest = format!(
            "{MANIFEST}[[secrets.allow]]\nfile = \"base/.zshrc\"\nrule = \"github-token\"\nfingerprint = \"{fingerprint}\"\n"
        );
        commit_file(&fx.repo, "dotlens.toml", &manifest, "allow");
        commit_file(&fx.repo, "base/.zshrc", &format!("{line}\n"), "capture");
        let ctx = Context::load(fx.env.clone()).unwrap();

        assert!(ctx.plan_push().unwrap().findings().is_empty());
    }

    #[test]
    fn push_refuses_when_head_moved_since_the_plan() {
        let (fx, hub) = with_hub();
        let ctx = Context::load(fx.env.clone()).unwrap();
        let plan = ctx.plan_push().unwrap();
        commit_file(&fx.repo, "base/.zshrc", "late\n", "late");

        let err = ctx.push(&plan).unwrap_err();

        assert!(matches!(err, Error::RepoMovedSincePlan { .. }), "{err}");
        assert!(git(&hub, &["branch"]).trim().is_empty());
    }

    #[test]
    fn push_without_a_remote_says_how_to_add_one() {
        let fx = Fixture::new(MANIFEST, &["base"]);
        let ctx = Context::load(fx.env.clone()).unwrap();

        assert!(matches!(ctx.plan_push(), Err(Error::NoRemote(_))));
    }

    #[test]
    fn a_first_push_goes_to_origin_the_only_remote_or_asks_which() {
        let (fx, hub) = with_hub();
        let hub = hub.to_str().unwrap();
        let remote = || {
            let plan = Context::load(fx.env.clone()).unwrap().plan_push();
            plan.map(|plan| plan.remote().to_string())
        };
        git(&fx.repo, &["remote", "add", "backup", hub]);
        assert_eq!(remote().unwrap(), "origin");

        git(&fx.repo, &["remote", "rename", "origin", "work"]);
        let err = remote().unwrap_err();
        assert!(
            matches!(&err, Error::ChooseRemote(names) if names == &["backup", "work"]),
            "{err:?}"
        );

        git(&fx.repo, &["remote", "remove", "backup"]);
        assert_eq!(remote().unwrap(), "work");
    }

    /// A second machine's clone of the hub, committing and pushing by hand.
    fn other_machine(fx: &Fixture, hub: &Path) -> PathBuf {
        let other = fx.dir.path().join("other");
        git(
            fx.dir.path(),
            &[
                "clone",
                "-q",
                hub.to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        );
        other
    }

    #[test]
    fn pull_fast_forwards_and_lists_what_came_in() {
        let (fx, hub) = with_hub();
        let mut ctx = pushed(&fx);
        let other = other_machine(&fx, &hub);
        commit_file(
            &other,
            "base/.zshrc",
            "from laptop\n",
            "Capture 1 file from laptop\n\nMachine: laptop",
        );
        git(&other, &["push", "-q"]);

        let outcome = ctx.pull().unwrap();

        assert_eq!(outcome.commits.len(), 1);
        assert_eq!(outcome.commits[0].machine.as_deref(), Some("laptop"));
        assert_eq!(
            git(&fx.repo, &["rev-parse", "HEAD"]),
            git(&hub, &["rev-parse", "main"])
        );
        assert_eq!(
            std::fs::read_to_string(fx.repo.join("base/.zshrc")).unwrap(),
            "from laptop\n"
        );
        assert!(ctx.pull().unwrap().commits.is_empty());
    }

    #[test]
    fn push_refuses_when_the_remote_has_commits_this_machine_doesnt() {
        let (fx, hub) = with_hub();
        let ctx = pushed(&fx);
        let other = other_machine(&fx, &hub);
        commit_file(&other, "base/.zshrc", "theirs\n", "theirs");
        git(&other, &["push", "-q"]);
        commit_file(&fx.repo, "base/.zshrc", "mine\n", "mine");

        let plan = ctx.plan_push().unwrap();

        assert_eq!(plan.behind(), 1);
        let err = ctx.push(&plan).unwrap_err();
        assert!(matches!(err, Error::RemoteAhead { behind: 1 }), "{err}");
    }

    #[test]
    fn pull_refuses_a_diverged_history_and_changes_nothing() {
        let (fx, hub) = with_hub();
        let mut ctx = pushed(&fx);
        let other = other_machine(&fx, &hub);
        commit_file(&other, "base/.zshrc", "theirs\n", "theirs");
        git(&other, &["push", "-q"]);
        commit_file(&fx.repo, "base/.zshrc", "mine\n", "mine");
        let head = git(&fx.repo, &["rev-parse", "HEAD"]);

        let err = ctx.pull().unwrap_err();

        assert!(
            matches!(
                err,
                Error::Diverged {
                    ahead: 1,
                    behind: 1
                }
            ),
            "{err}"
        );
        assert_eq!(git(&fx.repo, &["rev-parse", "HEAD"]), head);
    }

    #[test]
    fn pull_without_an_upstream_says_to_push_first() {
        let (fx, _hub) = with_hub();
        let mut ctx = Context::load(fx.env.clone()).unwrap();

        assert!(matches!(ctx.pull(), Err(Error::NoUpstream(branch)) if branch == "main"));
    }

    #[test]
    fn pull_refuses_while_the_repo_is_mid_merge() {
        let (fx, _hub) = with_hub();
        let mut ctx = pushed(&fx);
        let merge_head = git(&fx.repo, &["rev-parse", "--git-path", "MERGE_HEAD"]);
        std::fs::write(fx.repo.join(merge_head.trim()), "x").unwrap();

        assert!(matches!(
            ctx.pull(),
            Err(Error::RepoBusy(RepoState::Merging))
        ));
    }

    #[test]
    fn pull_holds_the_state_lock() {
        let (fx, _hub) = with_hub();
        let mut ctx = pushed(&fx);
        let _held = StateLock::acquire(&fx.env, &ctx.state().repo.root_commit).unwrap();

        assert!(matches!(ctx.pull(), Err(Error::Locked { .. })));
    }

    #[test]
    fn pull_rebase_puts_this_machines_commits_after_the_remotes() {
        let (fx, hub) = with_hub();
        let mut ctx = pushed(&fx);
        let other = other_machine(&fx, &hub);
        commit_file(
            &other,
            "base/.zshrc",
            "theirs\n",
            "Capture 1 file from laptop\n\nMachine: laptop",
        );
        git(&other, &["push", "-q"]);
        commit_file(
            &fx.repo,
            "base/.gitconfig",
            "mine\n",
            "Capture 1 file from mini\n\nMachine: mini",
        );

        let outcome = ctx.pull_rebase().unwrap();

        assert_eq!(outcome.commits.len(), 1, "what came in");
        assert_eq!(outcome.commits[0].machine.as_deref(), Some("laptop"));
        let log = git(&fx.repo, &["log", "--format=%s", "-2"]);
        assert_eq!(
            log,
            "Capture 1 file from mini\nCapture 1 file from laptop\n"
        );
        let message = git(&fx.repo, &["log", "--format=%B", "-1"]);
        assert!(
            message.contains("Machine: mini"),
            "the trailer stays: {message}"
        );
        let counts = git(
            &fx.repo,
            &["rev-list", "--left-right", "--count", "HEAD...@{u}"],
        );
        assert_eq!(counts.split_whitespace().collect::<Vec<_>>(), ["1", "0"]);
        assert_eq!(
            std::fs::read_to_string(fx.repo.join("base/.zshrc")).unwrap(),
            "theirs\n"
        );
    }

    #[test]
    fn pull_rebase_with_nothing_of_its_own_fast_forwards() {
        let (fx, hub) = with_hub();
        let mut ctx = pushed(&fx);
        let other = other_machine(&fx, &hub);
        commit_file(&other, "base/.zshrc", "theirs\n", "theirs");
        git(&other, &["push", "-q"]);

        let outcome = ctx.pull_rebase().unwrap();

        assert_eq!(outcome.commits.len(), 1);
        assert_eq!(
            git(&fx.repo, &["rev-parse", "HEAD"]),
            git(&hub, &["rev-parse", "main"])
        );
    }

    #[test]
    fn pull_rebase_that_conflicts_is_undone_and_names_the_files() {
        let (fx, hub) = with_hub();
        let mut ctx = pushed(&fx);
        let other = other_machine(&fx, &hub);
        commit_file(&other, "base/.zshrc", "theirs\n", "theirs");
        git(&other, &["push", "-q"]);
        commit_file(&fx.repo, "base/.zshrc", "mine\n", "mine");
        let head = git(&fx.repo, &["rev-parse", "HEAD"]);

        let err = ctx.pull_rebase().unwrap_err();

        assert!(
            matches!(&err, Error::RebaseConflict(files) if files == &["base/.zshrc".to_string()]),
            "{err}"
        );
        assert_eq!(git(&fx.repo, &["rev-parse", "HEAD"]), head);
        assert_eq!(
            git::repo_state(&fx.env, &fx.repo).unwrap(),
            RepoState::Ready
        );
        assert_eq!(
            std::fs::read_to_string(fx.repo.join("base/.zshrc")).unwrap(),
            "mine\n"
        );
    }

    const WORK: &str = "host = example.com\nport = 8080\nuser = me\ntheme = dark\n";

    /// This machine changed the port in `work` and committed it, while the other one replaced
    /// `work` with `home`, a file much like it. The person's git config asks for renames.
    fn edited_here_and_replaced_there() -> (Fixture, Context) {
        let (fx, hub) = with_hub();
        commit_file(&fx.repo, "base/work", WORK, "Capture");
        commit_file(&fx.repo, "base/other", "old\n", "Capture");
        let ctx = pushed(&fx);
        let other = other_machine(&fx, &hub);
        std::fs::remove_file(other.join("base/work")).unwrap();
        std::fs::write(other.join("base/other"), "theirs\n").unwrap();
        commit_file(&other, "base/home", &WORK.replace("dark", "light"), "Home");
        git(&other, &["push", "-q"]);
        for key in ["merge.renames", "diff.renames", "merge.directoryRenames"] {
            git(&fx.repo, &["config", key, "true"]);
        }
        (fx, ctx)
    }

    #[test]
    fn pull_rebase_never_moves_an_edit_into_a_file_that_looks_like_the_one_edited() {
        let (fx, mut ctx) = edited_here_and_replaced_there();
        let edited = WORK.replace("8080", "9999");
        commit_file(&fx.repo, "base/work", &edited, "Port");
        let head = git(&fx.repo, &["rev-parse", "HEAD"]);

        let err = ctx.pull_rebase().unwrap_err();

        assert!(
            matches!(&err, Error::RebaseConflict(files) if files == &["base/work".to_string()]),
            "{err}"
        );
        assert_eq!(git(&fx.repo, &["rev-parse", "HEAD"]), head);
        assert_eq!(git(&fx.repo, &["status", "--porcelain"]), "");
        let work = std::fs::read_to_string(fx.repo.join("base/work")).unwrap();
        assert_eq!(work, edited);
        assert!(!fx.repo.join("base/home").exists());
    }

    /// Runs the command the error gives, as the person would, through one conflict and on to the
    /// next: a setting git forgets at `--continue` would move the edit there.
    #[test]
    fn the_command_a_rebase_conflict_gives_doesnt_move_the_edit_either() {
        let (fx, mut ctx) = edited_here_and_replaced_there();
        commit_file(&fx.repo, "base/other", "mine\n", "Other");
        let edited = WORK.replace("8080", "9999");
        commit_file(&fx.repo, "base/work", &edited, "Port");
        let message = ctx.pull_rebase().unwrap_err().to_string();
        let command = message.split('`').nth(1).unwrap();
        let args: Vec<&str> = command.split(' ').skip(1).collect();
        let stops_at = |args: &[&str], file: &str| {
            let git = std::process::Command::new("git")
                .arg("-C")
                .arg(&fx.repo)
                .args(args)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_EDITOR", "true")
                .output()
                .unwrap();
            assert!(!git.status.success(), "{args:?} went through: {git:?}");
            let unmerged = super::git::run(
                &fx.env,
                &fx.repo,
                &["diff", "--name-only", "--diff-filter=U"],
            );
            assert_eq!(unmerged.unwrap().trim(), file);
        };

        stops_at(&args, "base/other");
        std::fs::write(fx.repo.join("base/other"), "both\n").unwrap();
        git(&fx.repo, &["add", "base/other"]);
        stops_at(&["rebase", "--continue"], "base/work");
    }

    #[test]
    fn pull_rebase_leaves_a_new_file_in_the_folder_it_was_made_in() {
        let (fx, hub) = with_hub();
        for name in ["a", "b", "c"] {
            let text = format!("{name}\n{WORK}");
            commit_file(&fx.repo, &format!("base/app/{name}"), &text, "Capture");
        }
        let mut ctx = pushed(&fx);
        let other = other_machine(&fx, &hub);
        git(&other, &["mv", "base/app", "base/app-old"]);
        git(&other, &["commit", "-q", "-m", "Move the folder"]);
        git(&other, &["push", "-q"]);
        commit_file(&fx.repo, "base/app/new", "new\n", "New");
        git(&fx.repo, &["config", "merge.directoryRenames", "true"]);

        ctx.pull_rebase().unwrap();

        assert!(fx.repo.join("base/app/new").exists());
        assert!(!fx.repo.join("base/app-old/new").exists());
    }

    const ZSHRC: &str = "base/.zshrc";
    const HERE: State = State::ChangedHere { mode_only: false };
    const THERE: State = State::ChangedThere { mode_only: false };

    /// `~/.zshrc` last synced as "old" here and on a second machine, whose clone comes too.
    fn both_synced() -> (Fixture, PathBuf, Context) {
        let (fx, hub) = with_hub();
        fx.snapshot(ZSHRC, "old\n").live(".zshrc", "old\n");
        fx.base(ZSHRC, Some("old\n"));
        let ctx = pushed(&fx);
        let other = other_machine(&fx, &hub);
        (fx, other, ctx)
    }

    fn push_from(other: &Path, contents: &str) {
        commit_file(other, ZSHRC, contents, "Capture\n\nMachine: laptop");
        git(other, &["push", "-q"]);
    }

    #[test]
    fn after_a_pull_that_matches_this_machines_own_edit_the_next_change_has_one_side() {
        for (here, there, expected) in [
            (Some("newer\n"), None, HERE),
            (None, Some("newer\n"), THERE),
            (None, Some("old\n"), THERE),
        ] {
            let (fx, other, mut ctx) = both_synced();
            fx.live(".zshrc", "same\n");
            push_from(&other, "same\n");
            ctx.pull().unwrap();

            if let Some(contents) = here {
                fx.live(".zshrc", contents);
            }
            if let Some(contents) = there {
                push_from(&other, contents);
                ctx.pull().unwrap();
            }

            assert_eq!(fx.status()[".zshrc"], expected, "{here:?} {there:?}");
        }
    }

    // Edited here to match only after the pull: the next pull is the last to see them agree.
    #[test]
    fn a_match_made_between_pulls_is_recorded_before_the_repo_moves() {
        let (fx, other, mut ctx) = both_synced();
        push_from(&other, "same\n");
        ctx.pull().unwrap();
        fx.live(".zshrc", "same\n");
        push_from(&other, "newer\n");

        ctx.pull().unwrap();

        assert_eq!(fx.status()[".zshrc"], THERE);
    }

    // The commits came in without a record: a pull with git, or one that stopped right after.
    #[test]
    fn a_pull_with_nothing_new_records_a_match_too() {
        let (fx, other, mut ctx) = both_synced();
        fx.live(".zshrc", "same\n");
        push_from(&other, "same\n");
        git(&fx.repo, &["pull", "-q", "--ff-only"]);

        assert!(ctx.pull().unwrap().commits.is_empty());

        fx.live(".zshrc", "newer\n");
        assert_eq!(fx.status()[".zshrc"], HERE);
    }

    #[test]
    fn a_pull_rebase_records_a_match() {
        let (fx, other, mut ctx) = both_synced();
        fx.live(".zshrc", "same\n");
        push_from(&other, "same\n");
        commit_file(&fx.repo, "base/.gitconfig", "mine\n", "mine");

        ctx.pull_rebase().unwrap();

        fx.live(".zshrc", "newer\n");
        assert_eq!(fx.status()[".zshrc"], HERE);
    }

    #[test]
    fn a_file_made_the_same_on_both_is_recorded_by_the_pull() {
        let (fx, hub) = with_hub();
        let mut ctx = pushed(&fx);
        let other = other_machine(&fx, &hub);
        fx.live(".zshrc", "same\n");
        push_from(&other, "same\n");

        ctx.pull().unwrap();

        fx.live(".zshrc", "newer\n");
        assert_eq!(fx.status()[".zshrc"], HERE);
    }

    #[test]
    fn a_file_deleted_on_both_then_made_again_there_is_no_conflict() {
        let (fx, other, mut ctx) = both_synced();
        std::fs::remove_file(fx.env.home.join(".zshrc")).unwrap();
        git(&other, &["rm", "-q", ZSHRC]);
        git(&other, &["commit", "-q", "-m", "Capture"]);
        git(&other, &["push", "-q"]);
        ctx.pull().unwrap();

        push_from(&other, "again\n");
        ctx.pull().unwrap();

        assert_eq!(fx.status()[".zshrc"], THERE);
    }

    #[test]
    fn the_same_mode_change_on_both_is_recorded_by_the_pull() {
        let (fx, other, mut ctx) = both_synced();
        let live = fx.env.home.join(".zshrc");
        chmod(&live, 0o755);
        chmod(&other.join(ZSHRC), 0o755);
        push_from(&other, "old\n");
        ctx.pull().unwrap();

        chmod(&live, 0o644);

        assert_eq!(
            fx.status()[".zshrc"],
            State::ChangedHere { mode_only: true }
        );
    }

    const MODE_0600: &str = "[modes]\n\"base/.zshrc\" = \"0600\"\n";

    // Two edits by hand, to the file's mode and to the manifest, then the manifest's undone.
    #[test]
    fn a_match_with_an_uncommitted_manifest_isnt_recorded() {
        let after = [false, true].map(|refused| {
            let (fx, other, _) = both_synced();
            let live = fx.env.home.join(".zshrc");
            chmod(&live, 0o600);
            std::fs::write(
                fx.repo.join("dotlens.toml"),
                format!("{MANIFEST}{MODE_0600}"),
            )
            .unwrap();
            if refused {
                let manifest = format!("{MANIFEST}# theirs\n");
                commit_file(&other, "dotlens.toml", &manifest, "manifest");
                git(&other, &["push", "-q"]);
            }

            let pulled = Context::load(fx.env.clone()).unwrap().pull();

            assert_eq!(pulled.is_err(), refused, "{pulled:?}");
            git(&fx.repo, &["checkout", "-q", "dotlens.toml"]);
            fx.status()[".zshrc"]
        });
        assert_eq!(
            after,
            [(); 2].map(|_| State::ChangedHere { mode_only: true })
        );
    }

    // Editing `dotlens.toml` by hand is fine: only the modes it holds are part of a match.
    #[test]
    fn an_uncommitted_manifest_doesnt_stop_a_real_match_being_recorded() {
        let (fx, other, mut ctx) = both_synced();
        fx.live(".zshrc", "same\n");
        push_from(&other, "same\n");
        let modes = "[modes]\n\"base/.gitconfig\" = \"0600\"\n";
        let edited = format!("{MANIFEST}# a comment\n{modes}");
        std::fs::write(fx.repo.join("dotlens.toml"), edited).unwrap();

        ctx.pull().unwrap();

        fx.live(".zshrc", "newer\n");
        assert_eq!(fx.status()[".zshrc"], HERE);
    }

    // The full-screen view keeps a context open while another run captures.
    #[test]
    fn a_match_is_with_the_manifest_as_it_is_now() {
        let (fx, _other, mut open) = both_synced();
        let live = fx.env.home.join(".zshrc");
        chmod(&live, 0o600);
        let mut run = Context::load(fx.env.clone()).unwrap();
        let pick = crate::Pick {
            repo_path: ZSHRC.into(),
            action: crate::Action::Capture,
        };
        let plan = run.plan_capture(&[pick]).unwrap();
        run.apply_capture(plan).unwrap();
        chmod(&live, 0o644);

        open.pull().unwrap();

        assert_eq!(
            fx.status()[".zshrc"],
            State::ChangedHere { mode_only: true }
        );
    }

    #[test]
    fn a_pull_keeps_records_another_run_saved_since_the_context_loaded() {
        let (fx, other, _) = both_synced();
        let entry = "\n[[entry]]\nprofile = \"base\"\ntarget = \"~/.gitconfig\"\n";
        let manifest = std::fs::read_to_string(fx.repo.join("dotlens.toml")).unwrap() + entry;
        commit_file(&fx.repo, "dotlens.toml", &manifest, "Track");
        commit_file(&fx.repo, "base/.gitconfig", "x\n", "Capture");
        fx.live(".gitconfig", "x\n").live(".zshrc", "same\n");
        let mut open = pushed(&fx);
        git(&other, &["pull", "-q"]);
        push_from(&other, "same\n");
        git(&fx.repo, &["pull", "-q", "--ff-only"]);
        fx.base("base/.gitconfig", Some("x\n"));

        open.pull().unwrap();

        let saved = Context::load(fx.env.clone()).unwrap();
        let base =
            |path: &str| matches!(saved.state().base(path), crate::compare::Base::Present(_));
        assert!(base("base/.gitconfig"), "the other run's");
        fx.live(".zshrc", "newer\n");
        assert_eq!(fx.status()[".zshrc"], HERE, "this pull's");
    }

    const FOLDER: &str =
        "version = 1\n[profiles.base]\n[[entry]]\nprofile = \"base\"\ntarget = \"~/.config/app\"\n";

    // An edit that isn't committed can be taken back, and the records have to be there then.
    #[test]
    fn a_pull_keeps_the_records_of_what_only_an_uncommitted_edit_stops_tracking() {
        let ignored = FOLDER.to_string() + "ignore = [\"/*\"]\n";
        for edited in ["version = 1\n[profiles.base]\n", &ignored] {
            let (fx, _hub) = with_hub();
            commit_file(&fx.repo, "dotlens.toml", FOLDER, "manifest");
            for (name, here, there) in [
                ("deleted-here", None, Some("a")),
                ("deleted-there", Some("a"), None),
                ("changed-here", Some("b"), Some("a")),
                ("changed-there", Some("a"), Some("b")),
            ] {
                let path = format!(".config/app/{name}");
                if let Some(contents) = here {
                    fx.live(&path, contents);
                }
                if let Some(contents) = there {
                    fx.snapshot(&format!("base/{path}"), contents);
                }
                fx.base(&format!("base/{path}"), Some("a"));
            }
            let states = || fx.status().into_values().collect::<Vec<_>>();
            assert_eq!(
                states(),
                [HERE, THERE, State::DeletedHere, State::DeletedThere]
            );
            pushed(&fx);

            fx.snapshot_uncommitted("dotlens.toml", edited);
            Context::load(fx.env.clone()).unwrap().pull().unwrap();
            fx.snapshot_uncommitted("dotlens.toml", FOLDER);

            assert_eq!(
                states(),
                [HERE, THERE, State::DeletedHere, State::DeletedThere],
                "{edited}"
            );
        }
    }

    // Put in the data repo's folder by hand, where git doesn't have it.
    #[test]
    fn a_match_with_a_file_git_doesnt_have_isnt_recorded() {
        let after = ["ignored", "nested/file", "cafe\u{301}"].map(|name| {
            let (fx, _hub) = with_hub();
            commit_file(&fx.repo, "dotlens.toml", FOLDER, "manifest");
            commit_file(&fx.repo, ".gitignore", "ignored\n", "ignore");
            let mut ctx = pushed(&fx);
            let live = format!(".config/app/{name}");
            let copy = format!("base/{live}");
            fx.live(&live, "x\n").snapshot_uncommitted(&copy, "x\n");
            if name.starts_with("nested") {
                git(&fx.repo.join("base/.config/app/nested"), &["init", "-q"]);
            }

            ctx.pull().unwrap();

            std::fs::remove_dir_all(fx.repo.join("base")).unwrap();
            fx.status()[&live]
        });
        assert_eq!(after, [(); 3].map(|_| State::Untracked));
    }

    // Git on macOS spells the accent its own way, unlike the file's name in the folder.
    #[test]
    fn a_match_of_a_name_with_an_accent_is_recorded() {
        let (fx, _hub) = with_hub();
        commit_file(&fx.repo, "dotlens.toml", FOLDER, "manifest");
        let live = ".config/app/cafe\u{301}";
        let copy = format!("base/{live}");
        commit_file(&fx.repo, &copy, "x\n", "Capture");
        fx.live(live, "x\n");
        let mut ctx = pushed(&fx);

        ctx.pull().unwrap();

        fx.live(live, "newer\n");
        assert_eq!(fx.status()[live], HERE);
    }

    // The sync state is named after the root commit, and the lock with it.
    #[test]
    fn a_pull_that_changes_the_root_commit_goes_through() {
        let (fx, other, mut ctx) = both_synced();
        fx.live(".zshrc", "same\n");
        push_from(&other, "same\n");
        let root = ctx.state().repo.root_commit.clone();
        // Of several roots the smallest hash counts.
        git(&other, &["checkout", "-q", "--orphan", "side"]);
        git(&other, &["rm", "-rfq", "."]);
        for n in 0.. {
            let message = format!("root {n}");
            git(&other, &["commit", "-q", "--allow-empty", "-m", &message]);
            if git(&other, &["rev-parse", "HEAD"]).trim() < root.as_str() {
                break;
            }
            git(&other, &["update-ref", "-d", "HEAD"]);
        }
        git(&other, &["checkout", "-q", "main"]);
        let merge = ["merge", "-q", "--allow-unrelated-histories", "side"];
        git(&other, &merge);
        git(&other, &["push", "-q"]);

        ctx.pull().unwrap();

        assert_ne!(ctx.state().repo.root_commit, root);
        ctx.pull().unwrap();
        fx.live(".zshrc", "newer\n");
        assert_eq!(fx.status()[".zshrc"], HERE);
    }

    // The compare can't run on a pattern it can't read, and the pull may bring the fix.
    #[test]
    fn a_bad_pattern_in_the_manifest_doesnt_stop_the_pull_that_fixes_it() {
        let (fx, hub) = with_hub();
        fx.live(".config/app/a", "a\n");
        let folder = |ignore: &str| {
            format!(
                "version = 1\n[profiles.base]\n[[entry]]\nprofile = \"base\"\ntarget = \"~/.config/app\"\nignore = [\"{ignore}\"]\n"
            )
        };
        commit_file(&fx.repo, "dotlens.toml", &folder("{a"), "bad");
        let mut ctx = pushed(&fx);
        assert!(ctx.status().is_err());
        let other = other_machine(&fx, &hub);
        commit_file(&other, "dotlens.toml", &folder("b"), "fixed");
        git(&other, &["push", "-q"]);

        ctx.pull().unwrap();

        assert!(ctx.status().is_ok());
    }

    #[test]
    fn incoming_lists_what_the_last_fetch_brought_and_never_fetches() {
        let (fx, hub) = with_hub();
        let ctx = pushed(&fx);
        let other = other_machine(&fx, &hub);
        commit_file(&other, "base/.zshrc", "theirs\n", "theirs");
        git(&other, &["push", "-q"]);
        assert!(ctx.incoming().unwrap().is_empty(), "not fetched yet");

        git(&fx.repo, &["fetch", "-q"]);

        let incoming = ctx.incoming().unwrap();
        assert_eq!(incoming.len(), 1);
        assert_eq!(incoming[0].subject, "theirs");
    }

    #[test]
    fn a_fetcher_brings_the_remotes_commits_without_the_context() {
        let (fx, hub) = with_hub();
        let ctx = pushed(&fx);
        let other = other_machine(&fx, &hub);
        commit_file(&other, "base/.zshrc", "theirs\n", "theirs");
        git(&other, &["push", "-q"]);

        let fetcher = ctx.fetcher().unwrap().expect("an upstream");
        std::thread::spawn(move || fetcher.run())
            .join()
            .unwrap()
            .unwrap();

        assert_eq!(ctx.incoming().unwrap().len(), 1);
    }

    #[test]
    fn with_no_upstream_there_is_nothing_to_fetch() {
        let (fx, _hub) = with_hub();
        let ctx = Context::load(fx.env.clone()).unwrap();
        assert!(ctx.fetcher().unwrap().is_none());
    }

    // Only what's coming in has the new name: nothing on this machine's branch says it yet.
    #[test]
    fn commits_coming_in_have_their_machines_newest_name() {
        let (fx, hub) = with_hub();
        let mini = |name: &str| format!("Capture\n\nMachine: {name}\nMachine-Id: ID1");
        commit_file(&fx.repo, ZSHRC, "1\n", &mini("mini"));
        let mut ctx = pushed(&fx);
        let other = other_machine(&fx, &hub);
        commit_file(&other, ZSHRC, "2\n", &mini("mini"));
        commit_file(&other, ZSHRC, "3\n", &mini("studio"));
        commit_file(&other, ZSHRC, "4\n", "By hand");
        git(&other, &["push", "-q"]);
        ctx.fetcher().unwrap().unwrap().run().unwrap();
        let names = |commits: Vec<CommitInfo>| -> Vec<Option<String>> {
            commits.into_iter().map(|commit| commit.machine).collect()
        };
        let studio = Some("studio".to_string());
        let expected = [studio.clone(), studio.clone(), None];

        assert_eq!(names(ctx.incoming().unwrap()), expected);
        let before = ctx.status().unwrap().files[0].changed_by.clone();
        assert_eq!(before, studio, "the same name on every screen");
        assert_eq!(names(ctx.pull().unwrap().commits), expected);
    }
}
