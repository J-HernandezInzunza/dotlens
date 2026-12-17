//! `dotlens restore` and `dotlens undo`: show what lands on this machine, ask once, back up,
//! write.

use dotlens_core::{
    Action, Context, FileStatus, HomePath, MergeTool, Merged, Overview, Pick, RestoreView, Row,
    State,
};

use crate::capture::{covers, needs_a_choice};
use crate::render::{self, count};
use crate::{CliError, Terminal};

/// What the command line named.
pub(crate) struct Choice {
    /// Only these (each a file or a folder holding files); empty for everything.
    pub(crate) paths: Vec<HomePath>,
    /// Conflicts, and deletions here, to settle with the data repo's version.
    pub(crate) take_snapshot: Vec<HomePath>,
    /// Conflicts to merge.
    pub(crate) merge: Vec<HomePath>,
}

pub(crate) fn restore(
    ctx: &mut Context,
    term: &mut Terminal,
    choice: &Choice,
    yes: bool,
) -> Result<(), CliError> {
    let status = ctx.status()?;
    check_named(ctx, &status.files, choice)?;
    // Naming any path, with or without a flag, limits the restore to what's named.
    let scope: Vec<&HomePath> = choice
        .paths
        .iter()
        .chain(&choice.take_snapshot)
        .chain(&choice.merge)
        .collect();
    let in_scope =
        |file: &FileStatus| scope.is_empty() || scope.iter().any(|path| covers(path, &file.path));
    let named = |file: &FileStatus| choice.paths.contains(&file.path);
    let flagged =
        |paths: &[HomePath], file: &FileStatus| paths.iter().any(|path| covers(path, &file.path));

    let overview = Overview::new(ctx, &status)?;
    // Every row once, in path order, so the first named file needing a choice is the one named.
    let mut rows: Vec<&Row> = overview
        .capture
        .iter()
        .chain(&overview.restore)
        .chain(&overview.conflicts)
        .chain(overview.undecided.groups.iter().flat_map(|g| &g.files))
        .collect();
    rows.sort_by(|a, b| a.file.path.relative().cmp(b.file.path.relative()));

    let mut picks: Vec<(&FileStatus, Action)> = Vec::new();
    let mut needs_choice = 0;
    let mut to_capture = 0;
    for row in rows {
        let file = &row.file;
        match file.state {
            State::Conflict { .. } if flagged(&choice.merge, file) => {
                picks.push((file, Action::Merge));
            }
            State::Conflict { .. } if flagged(&choice.take_snapshot, file) => {
                picks.push((file, Action::TakeSnapshot));
            }
            State::DeletedHere if flagged(&choice.take_snapshot, file) => {
                picks.push((file, Action::Restore));
            }
            _ if !in_scope(file) => {}
            State::ChangedThere { .. } | State::MissingHere | State::DeletedThere => {
                if let Some(action) = row.restore {
                    picks.push((file, action));
                }
            }
            State::Conflict { .. } | State::DeletedHere if named(file) => {
                return Err(needs_a_choice(file));
            }
            State::Conflict { .. } => needs_choice += 1,
            State::ChangedHere { .. } | State::DeletedHere | State::Untracked => to_capture += 1,
            State::Clean { .. } => {}
        }
    }

    if picks.is_empty() {
        not_now(term, needs_choice, to_capture)?;
        writeln!(term.out, "\nNothing to restore.")?;
        return Ok(());
    }
    if !choice.merge.is_empty() && !term.interactive && !yes {
        return Err(CliError::Message(
            "nothing written: a merge may need a merge tool, and there's no terminal; run again on a terminal or with --yes".into(),
        ));
    }

    if !choice.merge.is_empty() && !ctx.merge_tool_set()? {
        writeln!(
            term.out,
            "If git can't merge a file on its own, it opens a merge tool. None is set, so git picks one from its own list (opendiff on macOS). To choose: git config --global merge.tool <tool>\n"
        )?;
    }
    let mut merged: Vec<Merged> = Vec::new();
    for (file, action) in &picks {
        if *action == Action::Merge {
            if let Some(commit) = ctx.lost_base(&file.repo_path)? {
                writeln!(
                    term.out,
                    "{}: the version both machines last agreed on (commit {}) is no longer in the data repo, so this merge can only compare the two versions. Check the result.\n",
                    file.path,
                    &commit[..commit.len().min(7)]
                )?;
            }
            match ctx.merge(&file.repo_path, &MergeTool::Configured)? {
                Some(result) => merged.push(result),
                None => {
                    return Err(CliError::Message(format!(
                        "the merge of {} wasn't finished; nothing written",
                        file.path
                    )));
                }
            }
        }
    }
    let pick_list: Vec<Pick> = picks
        .iter()
        .map(|(file, action)| Pick {
            repo_path: file.repo_path.clone(),
            action: *action,
        })
        .collect();
    let plan = ctx.plan_restore(&pick_list, &merged)?;
    let view = RestoreView::new(ctx, &plan, &status, &merged)?;

    let out = &mut *term.out;
    writeln!(out, "Write onto this machine, after a backup:")?;
    for item in &view.items {
        let file = &item.file;
        let note = match item.action {
            Action::DeleteHere => format!("{}; deletes it here", render::state(file)),
            Action::TakeSnapshot => "takes the data repo's version".into(),
            Action::Merge => "merges this machine's and the data repo's versions".into(),
            _ if file.state == State::DeletedHere => "deleted here; brings it back".into(),
            _ => render::state(file),
        };
        writeln!(out, "\n  {}  {note}", file.path)?;
        render::diff(out, &item.diff)?;
    }
    not_now(term, needs_choice, to_capture)?;

    writeln!(term.out)?;
    let question = format!("Restore {}?", count(plan.items().len(), "file"));
    if !term.confirm(&question, yes)? {
        writeln!(term.out, "Nothing changed.")?;
        return Ok(());
    }
    let outcome = ctx.apply_restore(plan)?;
    write!(
        term.out,
        "Restored {}.",
        count(outcome.restored.len(), "file")
    )?;
    match outcome.backup {
        Some(id) => writeln!(term.out, " Backup {id}; put it back with `dotlens undo`.")?,
        None => writeln!(term.out)?,
    }
    Ok(())
}

fn not_now(term: &mut Terminal, needs_choice: usize, to_capture: usize) -> Result<(), CliError> {
    let mut lines = Vec::new();
    if needs_choice > 0 {
        lines.push(format!(
            "{} changed on both sides (see `dotlens status`)",
            count(needs_choice, "file")
        ));
    }
    if to_capture > 0 {
        lines.push(format!(
            "{} to capture (`dotlens capture`)",
            count(to_capture, "file")
        ));
    }
    if !lines.is_empty() {
        writeln!(term.out, "\nNot part of this restore:")?;
        for line in lines {
            writeln!(term.out, "  {line}")?;
        }
    }
    Ok(())
}

/// Every named path must be tracked on this machine, and each flag must name something it
/// applies to.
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
    let applies = |path: &HomePath, wanted: fn(&State) -> bool| {
        files
            .iter()
            .any(|file| covers(path, &file.path) && wanted(&file.state))
    };
    for path in &choice.take_snapshot {
        if !applies(path, |s| {
            matches!(s, State::Conflict { .. } | State::DeletedHere)
        }) {
            return Err(CliError::Message(format!(
                "--take-snapshot {path}: nothing there is changed on both sides or deleted here"
            )));
        }
    }
    for path in &choice.merge {
        if !applies(path, |s| {
            matches!(
                s,
                State::Conflict {
                    mergeable: true,
                    ..
                }
            )
        }) {
            return Err(CliError::Message(format!(
                "--merge {path}: nothing there is a text file changed on both sides"
            )));
        }
    }
    Ok(())
}

pub(crate) fn list_backups(ctx: &Context, term: &mut Terminal) -> Result<(), CliError> {
    let backups = ctx.backups()?;
    if backups.is_empty() {
        writeln!(term.out, "No backups yet; a restore makes one.")?;
    }
    for backup in backups {
        writeln!(
            term.out,
            "{}  {}",
            backup.id,
            count(backup.entries.len(), "file")
        )?;
    }
    Ok(())
}

pub(crate) fn undo(
    ctx: &mut Context,
    term: &mut Terminal,
    id: Option<String>,
    yes: bool,
) -> Result<(), CliError> {
    let backups = ctx.backups()?;
    let backup = match &id {
        Some(id) => backups.iter().find(|backup| &backup.id == id),
        None => backups.first(),
    };
    let Some(backup) = backup else {
        return Err(CliError::Message(match id {
            Some(id) => format!("no backup named {id}; see `dotlens undo --list`"),
            None => "there's nothing to undo: no restore has made a backup yet".into(),
        }));
    };

    writeln!(term.out, "Put back what restore {} replaced:", backup.id)?;
    let rows: Vec<(String, String)> = backup
        .entries
        .iter()
        .map(|entry| {
            let note = if entry.before.is_some() {
                "the version from before the restore"
            } else {
                "didn't exist before the restore; removes it"
            };
            (entry.path.to_string(), note.to_string())
        })
        .collect();
    render::rows(term.out, &rows)?;
    writeln!(term.out)?;
    let question = format!("Undo {}?", count(backup.entries.len(), "file"));
    if !term.confirm(&question, yes)? {
        writeln!(term.out, "Nothing changed.")?;
        return Ok(());
    }
    let id = backup.id.clone();
    let undone = ctx.undo_restore(&id)?;
    writeln!(term.out, "Put back {}.", count(undone.len(), "file"))?;
    Ok(())
}
