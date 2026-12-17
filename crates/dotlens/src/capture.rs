//! `dotlens capture`: choose what to capture, show the plan with diffs, ask once, apply.

use dotlens_core::{
    Action, Context, Direction, FileStatus, HomePath, LeftOutReason, Pick, State, Warning,
};

use crate::render::{self, count};
use crate::{CliError, Terminal};

/// What the command line named.
pub(crate) struct Choice {
    /// Only these (each a file or a folder holding files); empty for everything.
    pub(crate) paths: Vec<HomePath>,
    /// Conflicts and deletions elsewhere to settle by keeping this machine's version.
    pub(crate) keep_live: Vec<HomePath>,
}

/// True when `file` is `path` or inside it.
pub(crate) fn covers(path: &HomePath, file: &HomePath) -> bool {
    path == file || path.contains(file)
}

pub(crate) fn capture(
    ctx: &mut Context,
    term: &mut Terminal,
    choice: &Choice,
    yes: bool,
) -> Result<(), CliError> {
    let status = ctx.status()?;
    check_named(ctx, &status.files, choice)?;
    // Naming any path, with or without a flag, limits the capture to what's named.
    let scope: Vec<&HomePath> = choice.paths.iter().chain(&choice.keep_live).collect();
    let in_scope =
        |file: &FileStatus| scope.is_empty() || scope.iter().any(|path| covers(path, &file.path));
    let named = |file: &FileStatus| choice.paths.contains(&file.path);
    let kept = |file: &FileStatus| choice.keep_live.iter().any(|path| covers(path, &file.path));

    let mut picks: Vec<(&FileStatus, Action)> = Vec::new();
    let mut new_files: Vec<&FileStatus> = Vec::new();
    let mut needs_choice = 0;
    let mut to_restore = 0;
    for file in &status.files {
        match file.state {
            State::Conflict { .. } | State::DeletedThere if kept(file) => {
                let action = if file.state == State::DeletedThere {
                    Action::Recapture
                } else {
                    Action::KeepLive
                };
                picks.push((file, action));
            }
            _ if !in_scope(file) => {}
            State::ChangedHere { .. } => picks.push((file, Action::Capture)),
            State::DeletedHere => picks.push((file, Action::CaptureDeletion)),
            // A single file was chosen when it was tracked, and a recipe's list chose the files in
            // its folder; a new file in a plain folder is asked about, unless named outright.
            State::Untracked if named(file) || chosen_by_entry(ctx, file) => {
                picks.push((file, Action::Track));
            }
            State::Untracked => new_files.push(file),
            State::Conflict { .. } | State::DeletedThere if named(file) => {
                return Err(needs_a_choice(file));
            }
            State::Conflict { .. } | State::DeletedThere => needs_choice += 1,
            State::ChangedThere { .. } | State::MissingHere => to_restore += 1,
            State::Clean { .. } => {}
        }
    }

    let mut ignores: Vec<HomePath> = Vec::new();
    let mut skipped_new = 0;
    if !term.interactive {
        skipped_new = new_files.len();
    } else {
        for group in by_folder(ctx, &new_files) {
            let files = match &group.folder {
                Some(folder) => {
                    let question = format!(
                        "New folder {folder} ({}): [t]rack all, [i]gnore the folder, [s]kip, or [a]sk about each?",
                        count(group.files.len(), "file")
                    );
                    match ask_until(term, &question, &["t", "i", "s", "a"])?.as_str() {
                        "t" => {
                            picks.extend(group.files.iter().map(|f| (*f, Action::Track)));
                            continue;
                        }
                        "i" => {
                            ignores.push(folder.clone());
                            continue;
                        }
                        "s" => {
                            skipped_new += group.files.len();
                            continue;
                        }
                        _ => group.files,
                    }
                }
                None => group.files,
            };
            for file in files {
                let question = format!("New file {}: [t]rack, [i]gnore or [s]kip?", file.path);
                match ask_until(term, &question, &["t", "i", "s"])?.as_str() {
                    "t" => picks.push((file, Action::Track)),
                    "i" => ignores.push(file.path.clone()),
                    _ => skipped_new += 1,
                }
            }
        }
    }

    let plan = if picks.is_empty() {
        None
    } else {
        let pick_list: Vec<Pick> = picks
            .iter()
            .map(|(file, action)| Pick {
                repo_path: file.repo_path.clone(),
                action: *action,
            })
            .collect();
        Some(ctx.plan_capture(&pick_list)?)
    };
    let items = plan.as_ref().map_or(0, |plan| plan.items().len());
    let find = |repo_path: &str| {
        status
            .files
            .iter()
            .find(|file| file.repo_path == repo_path)
            .expect("planned paths come from status")
    };

    let out = &mut *term.out;
    if let Some(plan) = &plan
        && items > 0
    {
        writeln!(out, "Capture into the data repo:")?;
        for item in plan.items() {
            let file = find(&item.repo_path);
            let mut note = match item.action {
                Action::Track => "new".to_string(),
                Action::CaptureDeletion => "deleted here; removes it from the data repo".into(),
                Action::KeepLive => "keeps this machine's version".into(),
                Action::Recapture => format!("{}; keeps it", render::state(file)),
                _ => render::state(file),
            };
            for warning in &item.warnings {
                match warning {
                    Warning::Large { bytes } => {
                        note.push_str(&format!(", large ({} KiB)", bytes.div_ceil(1024)));
                    }
                    Warning::Binary => note.push_str(", binary"),
                }
            }
            writeln!(out, "\n  {}  {note}", item.path)?;
            render::diff(out, &ctx.diff(file, Direction::ToRepo)?)?;
        }
    }
    if !ignores.is_empty() {
        writeln!(out, "\nIgnore from now on:")?;
        for path in &ignores {
            writeln!(out, "  {path}")?;
        }
    }
    if let Some(plan) = &plan
        && !plan.left_out().is_empty()
    {
        writeln!(out, "\nLeft out:")?;
        for left_out in plan.left_out() {
            let path = &find(&left_out.repo_path).path;
            match &left_out.reason {
                LeftOutReason::Secrets(findings) => {
                    for finding in findings {
                        writeln!(
                            out,
                            "  {path}, line {}, looks like a secret ({}):\n    {}",
                            finding.line,
                            finding.rule,
                            finding.masked.trim()
                        )?;
                        writeln!(
                            out,
                            "    If it isn't one, allow it in dotlens.toml:\n      [[secrets.allow]]\n      file = \"{}\"\n      rule = \"{}\"\n      fingerprint = \"{}\"",
                            left_out.repo_path, finding.rule, finding.fingerprint
                        )?;
                    }
                }
                LeftOutReason::TooLarge { bytes, limit } => writeln!(
                    out,
                    "  {path}: {} KiB, over the {} KiB limit; raise `max_file_kib` under [limits] in dotlens.toml to capture it",
                    bytes.div_ceil(1024),
                    limit / 1024
                )?,
            }
        }
    }

    let mut not_now = Vec::new();
    if skipped_new > 0 {
        let hint = if term.interactive {
            "skipped"
        } else {
            "name them, or run on a terminal to choose"
        };
        not_now.push(format!(
            "{} in tracked folders ({hint})",
            count(skipped_new, "new file")
        ));
    }
    if needs_choice > 0 {
        not_now.push(format!(
            "{} changed on both sides or deleted elsewhere (see `dotlens status`)",
            count(needs_choice, "file")
        ));
    }
    if to_restore > 0 {
        not_now.push(format!(
            "{} to restore (`dotlens restore`)",
            count(to_restore, "file")
        ));
    }
    if !not_now.is_empty() {
        writeln!(out, "\nNot part of this capture:")?;
        for line in &not_now {
            writeln!(out, "  {line}")?;
        }
    }

    if items == 0 && ignores.is_empty() {
        writeln!(out, "\nNothing to capture.")?;
        return Ok(());
    }
    let question = match (items, ignores.len()) {
        (0, ignored) => format!("Ignore {}?", count(ignored, "path")),
        (captured, 0) => format!("Capture {}?", count(captured, "file")),
        (captured, ignored) => format!(
            "Capture {} and ignore {}?",
            count(captured, "file"),
            count(ignored, "path")
        ),
    };
    writeln!(out)?;
    if !term.confirm(&question, yes)? {
        writeln!(term.out, "Nothing changed.")?;
        return Ok(());
    }

    if let Some(plan) = plan
        && items > 0
    {
        let outcome = ctx.apply_capture(plan)?;
        writeln!(
            term.out,
            "Captured {}.",
            count(outcome.captured.len(), "file")
        )?;
    }
    // After the capture: each ignore is its own commit, which would void the plan's HEAD.
    for path in &ignores {
        ctx.ignore(path)?;
        writeln!(term.out, "Ignoring {path} from now on.")?;
    }
    Ok(())
}

/// New files sharing a first folder below their tracked folder. `folder` is `None` for a file
/// at the top, or the only new file in its folder; those are asked about one by one.
struct Group<'a> {
    folder: Option<HomePath>,
    files: Vec<&'a FileStatus>,
}

fn by_folder<'a>(ctx: &Context, files: &[&'a FileStatus]) -> Vec<Group<'a>> {
    let mut groups: Vec<Group<'a>> = Vec::new();
    for file in files {
        let folder = ctx.entry_containing(&file.path).and_then(|entry| {
            let inside = &file.path.relative()[entry.target.relative().len() + 1..];
            let (first, _) = inside.split_once('/')?;
            HomePath::try_from(format!("{}/{first}", entry.target)).ok()
        });
        match groups
            .iter_mut()
            .find(|g| folder.is_some() && g.folder == folder)
        {
            Some(group) => group.files.push(file),
            None => groups.push(Group {
                folder,
                files: vec![file],
            }),
        }
    }
    // A folder with one new file reads better as that file.
    for group in &mut groups {
        if group.files.len() == 1 {
            group.folder = None;
        }
    }
    groups
}

/// Asks until the answer's first letter is one of `choices`; an empty answer or the end of
/// input means skip.
fn ask_until(term: &mut Terminal, question: &str, choices: &[&str]) -> Result<String, CliError> {
    loop {
        let answer = term.ask(question)?.to_lowercase();
        let first = answer
            .chars()
            .next()
            .map(String::from)
            .unwrap_or_else(|| "s".into());
        if choices.contains(&first.as_str()) {
            return Ok(first);
        }
    }
}

/// Every named path must be tracked on this machine, and every `--keep-live` path must have
/// something to keep.
fn check_named(ctx: &Context, files: &[FileStatus], choice: &Choice) -> Result<(), CliError> {
    for path in &choice.paths {
        let tracked = ctx.manifest().entries.iter().any(|entry| {
            ctx.config().profiles.contains(&entry.profile) && covers(&entry.target, path)
        });
        if !tracked {
            return Err(CliError::Message(format!(
                "{path} isn't tracked on this machine; track it first with `dotlens track {path}`"
            )));
        }
    }
    for path in &choice.keep_live {
        let any = files.iter().any(|file| {
            covers(path, &file.path)
                && matches!(file.state, State::Conflict { .. } | State::DeletedThere)
        });
        if !any {
            return Err(CliError::Message(format!(
                "--keep-live {path}: nothing there is changed on both sides or deleted elsewhere"
            )));
        }
    }
    Ok(())
}

/// The file is its entry's whole target, or its entry follows a recipe.
fn chosen_by_entry(ctx: &Context, file: &FileStatus) -> bool {
    ctx.manifest().entries.iter().any(|entry| {
        entry.profile == file.profile
            && (entry.target == file.path
                || entry.recipe.is_some() && entry.target.contains(&file.path))
    })
}

pub(crate) fn needs_a_choice(file: &FileStatus) -> CliError {
    let path = &file.path;
    let choices = match file.state {
        State::DeletedThere => format!(
            "delete it here with `dotlens restore {path}`, or keep it with `dotlens capture --keep-live {path}`"
        ),
        State::DeletedHere => format!(
            "remove it from the data repo with `dotlens capture {path}`, or bring it back with `dotlens restore --take-snapshot {path}`"
        ),
        State::Conflict {
            mergeable: true, ..
        } => format!(
            "choose with `dotlens capture --keep-live {path}`, `dotlens restore --take-snapshot {path}` or `dotlens restore --merge {path}`"
        ),
        _ => format!(
            "choose with `dotlens capture --keep-live {path}` or `dotlens restore --take-snapshot {path}`"
        ),
    };
    CliError::Message(format!("{path}: {}; {choices}", render::state(file)))
}
