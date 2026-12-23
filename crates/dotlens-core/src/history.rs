//! Which commit last touched each of many paths, from a few git calls however many paths.
//!
//! The answer is `git log -1 -- <path>`'s, which one log over many paths doesn't give: at a merge,
//! git follows only the parent that already had the path as it is, so a change the merge left out
//! isn't an answer. That's done here for each path, over the commits and what each one changed.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::{Env, Error, Result, git};

/// The commit that last touched a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Touch {
    pub(crate) commit: String,
    /// Its `Machine:` trailer.
    pub(crate) machine: Option<String>,
}

struct Commit {
    id: String,
    tree: String,
    parents: Vec<String>,
    machine: Option<String>,
    /// Not in the range asked about, only next to it: a parent of one that is.
    outside: bool,
}

/// How many commits are compared with their parents at first; each further step takes four times
/// as many. Most answers are near the top.
const FIRST_STEP: usize = 64;

/// The newest commit that touched each of `paths`, in their order; `None` where none did. With
/// `since`, a commit's full id, only what HEAD has and it doesn't is looked at.
pub(crate) fn last_touches(
    env: &Env,
    repo: &Path,
    paths: &[&str],
    since: Option<&str>,
) -> Result<Vec<Option<Touch>>> {
    let mut touches = vec![None; paths.len()];
    if paths.is_empty() {
        return Ok(touches);
    }
    let names = git::stored_names(env, repo, paths)?;
    let range = since.map_or("HEAD".to_string(), |since| format!("{since}..HEAD"));
    let commits = commits(env, repo, &range)?;
    // Which parents git follows out of a range depends on the order it comes across them, so
    // only git can say.
    let merges = |commit: &Commit| !commit.outside && commit.parents.len() > 1;
    if since.is_some() && commits.iter().any(merges) {
        return one_by_one(env, repo, paths, &range);
    }
    let at: HashMap<&str, usize> = commits
        .iter()
        .enumerate()
        .map(|(index, commit)| (commit.id.as_str(), index))
        .collect();

    // The paths each commit still has to answer for, starting with all of them at the newest.
    let mut waiting: Vec<Vec<usize>> = vec![Vec::new(); commits.len()];
    let Some(first) = commits.iter().position(|commit| !commit.outside) else {
        return Ok(touches);
    };
    waiting[first] = (0..paths.len()).collect();
    let mut left = paths.len();
    let mut from = 0;
    let mut step = FIRST_STEP;
    while from < commits.len() && left > 0 {
        let to = commits.len().min(from + step);
        let changed = changes(env, repo, &commits[from..to], &commits, &at)?;
        for index in from..to {
            let commit = &commits[index];
            let asked = std::mem::take(&mut waiting[index]);
            if asked.is_empty() {
                continue;
            }
            let first_files = match commit.parents.is_empty() {
                true => Some(files(env, repo, &commit.id)?),
                false => None,
            };
            for path in asked {
                let name = names[path].as_str();
                let step = match &first_files {
                    Some(files) if files.contains(name) => Step::Touched,
                    Some(_) => Step::Never,
                    None => next(commit, name, &commits, &at, &changed),
                };
                match step {
                    Step::Touched => {
                        touches[path] = Some(Touch {
                            commit: commit.id.clone(),
                            machine: commit.machine.clone(),
                        });
                        left -= 1;
                    }
                    Step::Never => left -= 1,
                    Step::Follow(parent) => waiting[parent].push(path),
                }
            }
        }
        from = to;
        step *= 4;
    }
    Ok(touches)
}

/// Where a path's history goes from a commit.
enum Step {
    /// The commit touched it.
    Touched,
    /// Nothing in the range did.
    Never,
    /// To this parent, which had it as it is.
    Follow(usize),
}

/// Git's rule: a parent that has the path as the commit does is the only one followed, the first
/// if there are several. With none, the commit touched it.
fn next(
    commit: &Commit,
    name: &str,
    commits: &[Commit],
    at: &HashMap<&str, usize>,
    changed: &Changes,
) -> Step {
    for parent in &commit.parents {
        let differs = changed
            .get(&(commit.id.as_str(), parent.as_str()))
            .is_some_and(|names| names.contains(name));
        if differs {
            continue;
        }
        // Outside the range, there's nothing more to look at.
        let inside = at.get(parent.as_str()).copied();
        return match inside.filter(|index| !commits[*index].outside) {
            Some(index) => Step::Follow(index),
            None => Step::Never,
        };
    }
    Step::Touched
}

/// The same, asking git about each path.
fn one_by_one(env: &Env, repo: &Path, paths: &[&str], range: &str) -> Result<Vec<Option<Touch>>> {
    let format = "--format=%H%x1f%(trailers:key=Machine,valueonly)";
    let ask = |path: &&str| {
        let args = [
            "--literal-pathspecs",
            "log",
            "-1",
            format,
            range,
            "--",
            path,
        ];
        let output = git::run(env, repo, &args)?;
        let touch = output.split_once('\x1f').map(|(commit, machine)| Touch {
            commit: commit.to_string(),
            machine: Some(machine.trim().to_string()).filter(|machine| !machine.is_empty()),
        });
        Ok(touch)
    };
    paths.iter().map(ask).collect()
}

/// Every file a commit holds.
fn files(env: &Env, repo: &Path, commit: &str) -> Result<HashSet<String>> {
    let args = ["ls-tree", "-r", "-z", "--name-only", commit];
    let output = git::run(env, repo, &args)?;
    Ok(output.split_terminator('\0').map(String::from).collect())
}

/// The commits in `range`, each before its parents, with the ones next to it.
fn commits(env: &Env, repo: &Path, range: &str) -> Result<Vec<Commit>> {
    let format = "--format=%x1e%m%x1f%H%x1f%T%x1f%P%x1f%(trailers:key=Machine,valueonly)";
    let args = ["log", "--topo-order", "--boundary", format, range];
    let output = git::run(env, repo, &args)?;
    output
        .split('\x1e')
        .skip(1)
        .map(|record| {
            let fields: Vec<&str> = record.split('\x1f').map(str::trim).collect();
            let [mark, id, tree, parents, machine] = fields[..] else {
                return Err(Error::GitOutput(record.to_string()));
            };
            Ok(Commit {
                id: id.to_string(),
                tree: tree.to_string(),
                parents: parents.split_whitespace().map(String::from).collect(),
                machine: (!machine.is_empty()).then(|| machine.to_string()),
                outside: mark == "-",
            })
        })
        .collect()
}

/// The paths that differ between each of `some` and each of its parents, by both ids.
type Changes<'a> = HashMap<(&'a str, &'a str), HashSet<String>>;

fn changes<'a>(
    env: &Env,
    repo: &Path,
    some: &'a [Commit],
    all: &'a [Commit],
    at: &HashMap<&str, usize>,
) -> Result<Changes<'a>> {
    let mut pairs = Vec::new();
    for commit in some.iter().filter(|commit| !commit.outside) {
        for parent in &commit.parents {
            let Some(before) = at.get(parent.as_str()).map(|index| &all[*index]) else {
                continue;
            };
            if before.tree != commit.tree {
                pairs.push((commit, before));
            }
        }
    }
    if pairs.is_empty() {
        return Ok(Changes::new());
    }
    // Git answers each pair of trees with the same line, then the names, each ended by a NUL.
    let heads: Vec<String> = pairs
        .iter()
        .map(|(commit, before)| format!("{} {}\n", before.tree, commit.tree))
        .collect();
    let args = [
        "diff-tree",
        "--stdin",
        "-r",
        "-z",
        "--no-renames",
        "--name-only",
    ];
    let output = git::run_input(env, repo, &args, &[], heads.concat().as_bytes())?;
    let mut rest = output.as_str();
    let mut changes = Changes::new();
    for (k, (commit, before)) in pairs.iter().enumerate() {
        rest = rest
            .strip_prefix(heads[k].as_str())
            .ok_or_else(|| Error::GitOutput(rest.chars().take(200).collect()))?;
        let mut names = HashSet::new();
        while !rest.is_empty() && !heads.get(k + 1).is_some_and(|next| rest.starts_with(next)) {
            let (name, after) = rest
                .split_once('\0')
                .ok_or_else(|| Error::GitOutput(rest.chars().take(200).collect()))?;
            names.insert(name.to_string());
            rest = after;
        }
        changes.insert((commit.id.as_str(), before.id.as_str()), names);
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::fmt::Write;
    use std::fs;

    use tempfile::TempDir;

    use super::*;
    use crate::git::tests::{git, init_repo, logging_git};

    /// Numbers that look random and are the same in every run.
    struct Dice(u64);

    impl Dice {
        fn roll(&mut self, sides: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 33) as usize % sides
        }
    }

    const NAMES: [&str; 5] = ["a", "b [1]", "b 1", "dir/é", "dir/two\nlines"];

    /// A repo whose commits branch off, merge (two or three at once) and undo each other's
    /// changes at random. Few contents, so both sides of a merge often agree.
    fn random_history(repo: &Path, seed: u64) {
        fs::create_dir_all(repo).unwrap();
        git(repo, &["init", "-q", "-b", "main"]);
        let mut dice = Dice(seed);
        let mut stream = String::new();
        const COMMITS: usize = 30;
        for commit in 1..=COMMITS {
            let mut parents = Vec::new();
            if commit > 1 {
                // Every third history has no merges, so a range of it has a rule too.
                let straight = seed.is_multiple_of(3);
                let count = if straight {
                    1
                } else {
                    [1, 1, 2, 2, 3][dice.roll(5)]
                };
                for _ in 0..count {
                    let back = if straight {
                        0
                    } else {
                        dice.roll(4.min(commit - 1))
                    };
                    let parent = commit - 1 - back;
                    if !parents.contains(&parent) {
                        parents.push(parent);
                    }
                }
                // The newest leads to every other one.
                if commit == COMMITS && !parents.contains(&(commit - 1)) {
                    parents.push(commit - 1);
                }
            }
            let message = format!("{commit}\n\nMachine: m{commit}\n");
            // Times that run backwards now and then, as on machines whose clocks differ.
            let time = 1_000_000 + commit * 10 - dice.roll(40);
            write!(
                stream,
                "commit refs/heads/main\nmark :{commit}\ncommitter T <t@e> {time} +0000\ndata {}\n{message}",
                message.len()
            )
            .unwrap();
            for (k, parent) in parents.iter().enumerate() {
                let word = if k == 0 { "from" } else { "merge" };
                writeln!(stream, "{word} :{parent}").unwrap();
            }
            for name in NAMES {
                let quoted = name.replace('\n', "\\n");
                match dice.roll(6) {
                    0 | 1 => {
                        let contents = dice.roll(3);
                        writeln!(stream, "M 100644 inline \"{quoted}\"\ndata 1\n{contents}")
                            .unwrap()
                    }
                    2 if commit > 1 => writeln!(stream, "D \"{quoted}\"").unwrap(),
                    _ => {}
                }
            }
            stream.push('\n');
        }
        let file = repo.join("../stream");
        fs::write(&file, stream).unwrap();
        let import = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["fast-import", "--quiet", "--force"])
            .stdin(fs::File::open(&file).unwrap())
            .output()
            .unwrap();
        assert!(import.status.success(), "{import:?}");
    }

    fn env_in(dir: &Path) -> Env {
        let home = dir.join("home");
        Env::from_vars(|name| (name == "HOME").then(|| OsString::from(&home))).unwrap()
    }

    #[test]
    fn the_answers_are_gits_own_on_random_histories_with_merges() {
        for seed in 0..12 {
            let dir = TempDir::new().unwrap();
            let repo = dir.path().join("repo");
            random_history(&repo, seed);
            let env = env_in(dir.path());
            let mut starts = vec![None];
            for back in ["HEAD~2", "HEAD^2", "HEAD~5", "HEAD^2~3"] {
                let known = std::process::Command::new("git")
                    .arg("-C")
                    .arg(&repo)
                    .args(["rev-parse", "-q", "--verify", back])
                    .output()
                    .unwrap();
                if known.status.success() {
                    starts.push(Some(
                        String::from_utf8(known.stdout).unwrap().trim().to_string(),
                    ));
                }
            }
            for since in starts {
                let range = since
                    .as_ref()
                    .map_or("HEAD".into(), |id| format!("{id}..HEAD"));
                let names = [&NAMES[..], &["never"]].concat();

                let touches = last_touches(&env, &repo, &names, since.as_deref()).unwrap();

                for (name, touch) in names.iter().zip(touches) {
                    let args = [
                        "--literal-pathspecs",
                        "log",
                        "-1",
                        "--format=%H %(trailers:key=Machine,valueonly)",
                        &range,
                        "--",
                        name,
                    ];
                    let expected = git(&repo, &args);
                    let found = touch.map_or(String::new(), |touch| {
                        format!("{} {}", touch.commit, touch.machine.unwrap())
                    });
                    assert_eq!(found, expected.trim(), "seed {seed}, {range}, {name:?}");
                }
            }
        }
    }

    // On a Mac git spells é as one character, whichever way the path here does.
    #[test]
    fn a_decomposed_accent_finds_its_commit() {
        let dir = TempDir::new().unwrap();
        let repo = dir.path().join("repo");
        init_repo(&repo);
        fs::write(repo.join("cafe\u{301}"), "x").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "Capture\n\nMachine: laptop"]);

        let touches = last_touches(&env_in(dir.path()), &repo, &["cafe\u{301}"], None).unwrap();

        assert_eq!(
            touches[0].as_ref().and_then(|t| t.machine.as_deref()),
            Some("laptop")
        );
    }

    #[test]
    fn a_long_history_takes_a_few_calls() {
        let dir = TempDir::new().unwrap();
        let repo = dir.path().join("repo");
        init_repo(&repo);
        fs::write(repo.join("old"), "x").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "old"]);
        let old = git(&repo, &["rev-parse", "HEAD"]);
        let mut stream = String::new();
        for k in 0..FIRST_STEP * 6 {
            let from = if k == 0 {
                "from refs/heads/main^0\n"
            } else {
                ""
            };
            write!(
                stream,
                "commit refs/heads/main\ncommitter T <t@e> {} +0000\ndata 1\nx\n{from}M 100644 inline new\ndata 4\n{k:04}\n",
                2_000_000_000 + k
            )
            .unwrap();
        }
        let file = dir.path().join("stream");
        fs::write(&file, stream).unwrap();
        let import = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["fast-import", "--quiet"])
            .stdin(fs::File::open(&file).unwrap())
            .output()
            .unwrap();
        assert!(import.status.success(), "{import:?}");
        let log = dir.path().join("calls");
        let env = Env {
            git: logging_git(dir.path(), &log),
            ..env_in(dir.path())
        };

        let touches = last_touches(&env, &repo, &["old", "new"], None).unwrap();

        assert_eq!(touches[0].as_ref().unwrap().commit, old.trim());
        assert_eq!(
            touches[1].as_ref().unwrap().commit,
            git(&repo, &["rev-parse", "main"]).trim()
        );
        assert!(fs::read_to_string(log).unwrap().lines().count() <= 5);
    }
}
