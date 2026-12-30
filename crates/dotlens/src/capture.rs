//! `dotlens capture`: choose what to capture, show the plan with diffs, ask once, apply.

use std::io::Write;

use dotlens_core::{
    Action, CaptureView, Context, FileStatus, HomePath, LeftOutEntry, LeftOutReason, Overview,
    Pick, Row, State, Warning,
};

use crate::render::{self, count, everywhere, short_list};
use crate::{CliError, Terminal};

/// What the command line named.
pub(crate) struct Choice {
    /// Only these (each a file or a folder holding files); empty for everything.
    pub(crate) paths: Vec<HomePath>,
    /// Conflicts and changes from elsewhere to settle by keeping this machine's version.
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
    let kept = |file: &FileStatus| choice.keep_live.iter().any(|path| keeps(path, file));

    let overview = Overview::new(ctx, &status);

    let mut picks: Vec<(&FileStatus, Action)> = Vec::new();
    let mut needs_choice = 0;
    let mut to_restore = 0;
    // In path order, so the first named file needing a choice is the one named.
    for row in overview.rows() {
        let file = &row.file;
        match file.state {
            _ if kept(file) && file.state.actions().contains(&Action::KeepLive) => {
                picks.push((file, Action::KeepLive));
            }
            _ if !in_scope(file) => {}
            // A new file waiting for a decision is asked about below, unless named outright.
            State::Untracked if row.capture.is_none() && named(file) => {
                picks.push((file, Action::Track));
            }
            State::Conflict { .. } | State::DeletedThere if named(file) => {
                return Err(needs_a_choice(file));
            }
            State::Conflict { .. } | State::DeletedThere => needs_choice += 1,
            State::ChangedThere { .. } | State::MissingHere => to_restore += 1,
            _ => {
                if let Some(action) = row.capture {
                    picks.push((file, action));
                }
            }
        }
    }

    let mut ignores: Vec<HomePath> = Vec::new();
    let mut skipped: Vec<&Row> = Vec::new();
    // Without a terminal, or with --yes, nothing is asked: new files that came with a folder, or
    // that another profile has too, are left for later.
    let ask = term.interactive && !yes;
    for (folder, new) in new_files(&overview) {
        let new: Vec<&Row> = new
            .into_iter()
            .filter(|row| in_scope(&row.file) && !named(&row.file))
            .collect();
        if !ask {
            skipped.extend(new);
            continue;
        }
        // A folder with one new file left reads better as that file.
        let new = match folder {
            Some(folder) if new.len() > 1 => {
                let shared = match new.iter().filter(|row| row.file.also_in.is_some()).count() {
                    0 => String::new(),
                    shared => format!(", {shared} in another profile too"),
                };
                let question = format!(
                    "New folder {folder} ({}{shared}): [t]rack all, [i]gnore the folder, [s]kip, or [a]sk about each?",
                    count(new.len(), "file")
                );
                match ask_until(term, &question, &["t", "i", "s", "a"])?.as_str() {
                    "t" => {
                        picks.extend(new.iter().map(|row| (&row.file, Action::Track)));
                        continue;
                    }
                    "i" => {
                        ignores.push(folder.clone());
                        continue;
                    }
                    "s" => {
                        skipped.extend(new);
                        continue;
                    }
                    _ => new,
                }
            }
            _ => new,
        };
        for row in new {
            let path = &row.file.path;
            let shared = match &row.file.also_in {
                Some(profile) => format!(", which {profile} has too"),
                None => String::new(),
            };
            // Only what's in a tracked folder can be ignored; a file tracked by itself can't.
            let (offer, choices) = match ctx.entry_containing(path) {
                Some(_) => ("[t]rack, [i]gnore or [s]kip", &["t", "i", "s"][..]),
                None => ("[t]rack or [s]kip", &["t", "s"][..]),
            };
            let question = format!("New file {path}{shared}: {offer}?");
            match ask_until(term, &question, choices)?.as_str() {
                "t" => picks.push((&row.file, Action::Track)),
                "i" => ignores.push(path.clone()),
                _ => skipped.push(row),
            }
        }
    }

    let (plan, view) = if picks.is_empty() && ignores.is_empty() {
        (None, None)
    } else {
        let pick_list: Vec<Pick> = picks
            .iter()
            .map(|(file, action)| Pick {
                repo_path: file.repo_path.clone(),
                action: *action,
            })
            .collect();
        // The ignores go in the capture's commit.
        let plan = ctx.plan_capture_and_ignore(&pick_list, &ignores)?;
        let view = CaptureView::new(ctx, &plan, &status)?;
        (Some(plan), Some(view))
    };
    let items = view.as_ref().map_or(0, |view| view.items.len());

    let out = &mut *term.out;
    if let Some(view) = &view {
        render_items(out, view)?;
    }
    if !ignores.is_empty() {
        writeln!(out, "\nIgnore from now on:")?;
        for path in &ignores {
            writeln!(out, "  {path}")?;
        }
    }
    if let Some(view) = &view {
        if let Some(manifest) = &view.manifest {
            render::manifest(out, manifest)?;
        }
        render_left_out(out, "Left out:", &view.left_out)?;
    }

    let mut not_now = Vec::new();
    let hint = if ask {
        "skipped"
    } else if term.interactive {
        "name each file, or leave out --yes to choose"
    } else {
        "name each file, or run on a terminal to choose"
    };
    let (shared, came_along): (Vec<&Row>, Vec<&Row>) = skipped
        .into_iter()
        .partition(|row| row.file.also_in.is_some());
    if !came_along.is_empty() {
        not_now.push(format!(
            "{} in tracked folders ({hint})",
            count(came_along.len(), "new file")
        ));
    }
    if !shared.is_empty() {
        let paths: Vec<HomePath> = shared.iter().map(|row| row.file.path.clone()).collect();
        let who = shared[0].file.also_in.as_ref();
        let who = match who.filter(|_| shared.iter().all(|row| row.file.also_in.as_ref() == who)) {
            Some(profile) => profile.to_string(),
            None => "another profile".into(),
        };
        not_now.push(format!(
            "{} that {who} has too: {} ({hint})",
            count(paths.len(), "new file"),
            short_list(&paths)
        ));
    }
    if needs_choice > 0 {
        not_now.push(format!(
            "{} waiting for your choice (see `dotlens status`)",
            count(needs_choice, "file")
        ));
    }
    if to_restore > 0 {
        not_now.push(format!(
            "{} to apply (`dotlens apply`)",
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

    if let Some(plan) = plan {
        let outcome = ctx.apply_capture(plan)?;
        if items > 0 {
            writeln!(
                term.out,
                "Captured {}.",
                count(outcome.captured.len(), "file")
            )?;
        }
    }
    for path in &ignores {
        writeln!(term.out, "Ignoring {path} from now on.")?;
    }
    Ok(())
}

/// The new files a capture of everything leaves out, grouped by the first folder below the tracked
/// one. A file directly in the tracked folder, or tracked by itself, is a group of its own.
fn new_files(overview: &Overview) -> Vec<(Option<&HomePath>, Vec<&Row>)> {
    let mut groups: Vec<(Option<&HomePath>, Vec<&Row>)> = Vec::new();
    let new = overview
        .capture
        .iter()
        .filter(|row| row.file.state == State::Untracked && row.capture.is_none());
    for row in new {
        let folder = row.folder.as_ref();
        match groups
            .iter_mut()
            .find(|(of, _)| folder.is_some() && *of == folder)
        {
            Some((_, new)) => new.push(row),
            None => groups.push((folder, vec![row])),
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

/// Whether `--keep-live path` reaches `file`. Removing a file another machine added takes its
/// exact path; naming a folder doesn't remove them.
fn keeps(path: &HomePath, file: &FileStatus) -> bool {
    path == &file.path || (file.state != State::MissingHere && path.contains(&file.path))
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
        let any = files
            .iter()
            .any(|file| keeps(path, file) && file.state.actions().contains(&Action::KeepLive));
        if !any {
            return Err(CliError::Message(format!(
                "--keep-live {path}: nothing there is changed elsewhere or on both sides"
            )));
        }
    }
    Ok(())
}

pub(crate) fn needs_a_choice(file: &FileStatus) -> CliError {
    let path = &file.path;
    let whose = everywhere([file]);
    let choices = match file.state {
        State::DeletedThere => format!(
            "delete it here with `dotlens apply {path}`, or keep it, for {whose}, with `dotlens capture --keep-live {path}`"
        ),
        State::DeletedHere => format!(
            "remove it from the data repo with `dotlens capture {path}`, or bring it back with `dotlens apply --take-snapshot {path}`"
        ),
        State::Conflict {
            mergeable: true, ..
        } => format!(
            "choose with `dotlens capture --keep-live {path}` (this machine's version, for {whose}), `dotlens apply --take-snapshot {path}` or `dotlens apply --merge {path}`"
        ),
        _ => format!(
            "choose with `dotlens capture --keep-live {path}` (this machine's version, for {whose}) or `dotlens apply --take-snapshot {path}`"
        ),
    };
    CliError::Message(format!("{path}: {}; {choices}", render::state(file)))
}

/// The files a capture writes, each with its diff; nothing when there are none.
pub(crate) fn render_items(out: &mut dyn Write, view: &CaptureView) -> Result<(), CliError> {
    if view.items.is_empty() {
        return Ok(());
    }
    writeln!(out, "Capture into the data repo:")?;
    for item in &view.items {
        let file = &item.file;
        let mut note = match item.action {
            Action::Track => "new".to_string(),
            Action::CaptureDeletion => "deleted here; removes it from the data repo".into(),
            Action::KeepLive if file.live.is_none() => {
                format!("{}; removes it from the data repo", render::state(file))
            }
            Action::KeepLive => format!("{}; keeps this machine's version", render::state(file)),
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
        writeln!(out, "\n  {}  {note}", file.path)?;
        render::diff(out, &item.diff)?;
    }
    Ok(())
}

/// Files a capture leaves out and how to let each in, under `title`; nothing when there are
/// none.
pub(crate) fn render_left_out(
    out: &mut dyn Write,
    title: &str,
    left_out: &[LeftOutEntry],
) -> Result<(), CliError> {
    if left_out.is_empty() {
        return Ok(());
    }
    writeln!(out, "\n{title}")?;
    for left_out in left_out {
        let path = &left_out.file.path;
        match &left_out.reason {
            LeftOutReason::Secrets { findings } => {
                for (finding, allow) in findings.iter().zip(&left_out.allow) {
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
                        allow.file, allow.rule, allow.fingerprint
                    )?;
                }
            }
            LeftOutReason::RepoLink { repo } => writeln!(
                out,
                "  {path}: a link into {repo}, another git repo; `dotlens track {path}` replaces the link with a real copy, and captures it"
            )?,
            LeftOutReason::TooLarge { bytes, limit } => writeln!(
                out,
                "  {path}: {} KiB, over the {} KiB limit; raise `max_file_kib` under [limits] in dotlens.toml to capture it",
                bytes.div_ceil(1024),
                limit / 1024
            )?,
        }
    }
    Ok(())
}
