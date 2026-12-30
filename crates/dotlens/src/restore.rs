//! `dotlens apply` and `dotlens undo`: show what lands on this machine, ask once, back up,
//! write.

use std::io::Write;

use dotlens_core::{
    Action, BackupKind, Context, FileDiff, FileStatus, HomePath, LeftOutEntry, LeftOutReason,
    MergeTool, MergeView, Merged, Overview, Pick, RestoreView, State, UndoView,
};

use crate::capture::{covers, needs_a_choice, render_left_out};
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
    // Naming any path, with or without a flag, limits the apply to what's named.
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

    let overview = Overview::new(ctx, &status);

    let mut picks: Vec<(&FileStatus, Action)> = Vec::new();
    let mut needs_choice = 0;
    let mut to_capture = 0;
    // In path order, so the first named file needing a choice is the one named.
    for row in overview.rows() {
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

    // A merge is planned once it's done, so what can't be written is left out before that.
    let modes = ctx.uncommitted_modes();
    let mut left_out: Vec<LeftOutEntry> = Vec::new();
    picks.retain(|(file, action)| {
        let why = modes
            .why(&file.repo_path)
            .filter(|_| *action == Action::Merge);
        left_out.extend(why.map(|why| LeftOutEntry {
            file: (*file).clone(),
            reason: LeftOutReason::Mode { why },
            allow: Vec::new(),
        }));
        why.is_none()
    });
    let merges = picks.iter().any(|(_, action)| *action == Action::Merge);

    if picks.is_empty() {
        render_left_out(&mut *term.out, "Left out:", &left_out)?;
        not_now(term, needs_choice, to_capture)?;
        writeln!(term.out, "\nNothing to apply.")?;
        return Ok(());
    }
    if merges && !term.interactive && !yes {
        return Err(CliError::Message(
            "nothing written: a merge may need a merge tool, and there's no terminal; run again on a terminal or with --yes".into(),
        ));
    }

    if merges && ctx.merge_tool()?.is_none() {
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
    // A merge writes here and captures, in its own plan; everything else restores.
    let pick_list: Vec<Pick> = picks
        .iter()
        .filter(|(_, action)| *action != Action::Merge)
        .map(|(file, action)| Pick {
            repo_path: file.repo_path.clone(),
            action: *action,
        })
        .collect();
    let restore = match pick_list.is_empty() {
        true => None,
        false => {
            let plan = ctx.plan_restore(&pick_list)?;
            let view = RestoreView::new(ctx, &plan, &status)?;
            Some((plan, view))
        }
    };
    let merge = match merged.is_empty() {
        true => None,
        false => {
            let plan = ctx.plan_merge(&merged)?;
            let view = MergeView::new(ctx, &plan, &status)?;
            Some((plan, view))
        }
    };

    if let Some((_, view)) = &restore {
        left_out.extend(view.left_out.iter().cloned());
        left_out.sort_by(|a, b| a.file.path.cmp(&b.file.path));
    }
    // One with nothing to write only had files to leave out.
    let restore = restore.filter(|(_, view)| !view.items.is_empty());

    let out = &mut *term.out;
    if let Some((_, view)) = &restore {
        writeln!(out, "Write onto this machine, after a backup:")?;
        for item in &view.items {
            let file = &item.file;
            let note = match item.action {
                Action::DeleteHere => format!("{}; deletes it here", render::state(file)),
                Action::TakeSnapshot => "takes the data repo's version".into(),
                _ if file.state == State::DeletedHere => "deleted here; brings it back".into(),
                _ => render::state(file),
            };
            writeln!(out, "\n  {}  {note}", file.path)?;
            render::diff(out, &item.diff)?;
        }
    }
    if let Some((_, view)) = &merge {
        if restore.is_some() {
            writeln!(out)?;
        }
        render_merge(out, view)?;
    }
    render_left_out(out, "Left out:", &left_out)?;
    not_now(term, needs_choice, to_capture)?;
    if restore.is_none() && merge.is_none() {
        writeln!(term.out, "\nNothing to apply.")?;
        return Ok(());
    }

    writeln!(term.out)?;
    // Deletions are named apart, as the plan shows them.
    let (written, deleting) = restore.as_ref().map_or((0, 0), |(_, view)| {
        let deleting = view.items.iter().filter(|item| item.deletes).count();
        (view.items.len() - deleting, deleting)
    });
    let merging = merged.len();
    let mut parts = Vec::new();
    match (written, deleting) {
        (0, 0) => {}
        (w, 0) => parts.push(format!("apply {}", count(w, "file"))),
        (0, d) => parts.push(format!("delete {}", count(d, "file"))),
        (w, d) => parts.push(format!("apply {} and delete {d}", count(w, "file"))),
    }
    if merging > 0 {
        parts.push(format!("merge {}", count(merging, "file")));
    }
    let question = parts.join(", and ");
    let question = format!("{}{}?", question[..1].to_uppercase(), &question[1..]);
    if !term.confirm(&question, yes)? {
        writeln!(term.out, "Nothing changed.")?;
        return Ok(());
    }
    if let Some((plan, _)) = restore {
        let outcome = ctx.apply_restore(plan)?;
        let done = match (written, deleting) {
            (w, 0) => format!("Applied {}.", count(w, "file")),
            (0, d) => format!("Deleted {}.", count(d, "file")),
            (w, d) => format!("Applied {} and deleted {d}.", count(w, "file")),
        };
        write!(term.out, "{done}")?;
        match outcome.backup {
            Some(id) => writeln!(term.out, " Backup {id}; put it back with `dotlens undo`.")?,
            None => writeln!(term.out)?,
        }
    }
    if let Some((plan, _)) = merge {
        let outcome = ctx.apply_merge(plan)?;
        let done = match outcome.commit {
            Some(_) => "Merged and captured",
            None => "Merged",
        };
        writeln!(
            term.out,
            "{done} {}. Backup {}; put it back with `dotlens undo`.",
            count(outcome.merged.len(), "file"),
            outcome.backup
        )?;
    }
    Ok(())
}

/// Each merge: what lands here, what the other machines get, and the lines no side keeps.
fn render_merge(out: &mut dyn Write, view: &MergeView) -> Result<(), CliError> {
    writeln!(
        out,
        "Merge: write onto this machine, after a backup, and capture into the data repo:"
    )?;
    for item in &view.items {
        let file = &item.file;
        let there = file
            .changed_by
            .as_deref()
            .map_or("the data repo".to_string(), |machine| machine.to_string());
        writeln!(out, "\n  {}  {}", file.path, render::state(file))?;
        writeln!(out, "    This machine's file → the merge:")?;
        merge_diff(out, &item.here)?;
        writeln!(out, "    {there}'s version → the merge:")?;
        merge_diff(out, &item.there)?;
        if !item.dropped_here.is_empty() || !item.dropped_there.is_empty() {
            writeln!(out, "    Not in the merge:")?;
            for line in &item.dropped_here {
                writeln!(out, "      {line}  (from this machine)")?;
            }
            for line in &item.dropped_there {
                writeln!(out, "      {line}  (from {there})")?;
            }
        }
    }
    if let Some(manifest) = &view.manifest {
        render::manifest(out, manifest)?;
    }
    render_left_out(
        out,
        "Written here but left out of the data repo (it waits in `dotlens capture`):",
        &view.left_out,
    )?;
    Ok(())
}

fn merge_diff(out: &mut dyn Write, diff: &FileDiff) -> Result<(), CliError> {
    if diff.hunks.is_empty() && diff.old == diff.new {
        writeln!(out, "    (no change)")?;
        return Ok(());
    }
    render::diff(out, diff)?;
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
        writeln!(term.out, "\nNot part of this apply:")?;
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
        writeln!(term.out, "No backups yet; an apply or merge makes one.")?;
    }
    for backup in backups {
        writeln!(
            term.out,
            "{}  {}  {}",
            backup.id,
            kind(backup.kind),
            count(backup.entries.len(), "file")
        )?;
    }
    Ok(())
}

fn kind(kind: BackupKind) -> &'static str {
    match kind {
        BackupKind::Restore => "apply",
        BackupKind::Merge => "merge",
        BackupKind::Track => "track",
    }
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
            None => "there's nothing to undo: no apply or merge has made a backup yet".into(),
        }));
    };
    let plan = ctx.plan_undo(&backup.id)?;
    let view = UndoView::new(ctx, &plan)?;
    let what = kind(view.kind);
    if view.items.is_empty() {
        writeln!(
            term.out,
            "Nothing to undo: what {what} {} wrote is already gone.",
            view.id
        )?;
        return Ok(());
    }

    let out = &mut *term.out;
    writeln!(
        out,
        "Put back what the {what} in backup {} replaced:",
        view.id
    )?;
    for item in &view.items {
        let note = if item.copies > 0 {
            format!(
                "puts the link back; removes the real copy ({})",
                count(item.copies, "file")
            )
        } else if item.deletes {
            format!("didn't exist before the {what}; removes it")
        } else {
            format!("the version from before the {what}")
        };
        writeln!(out, "\n  {}  {note}", item.path)?;
        render::diff(out, &item.diff)?;
        if let Some(since) = &item.since {
            let who = match since.machine.as_deref() {
                Some(machine) if machine == &*ctx.config().machine => "captured here".to_string(),
                Some(machine) => format!("from {machine}"),
                None => format!("commit {}", &since.commit[..since.commit.len().min(7)]),
            };
            let pushed = if since.pushed {
                "pushed"
            } else {
                "not pushed yet"
            };
            writeln!(
                out,
                "    The data repo has a newer version since the {what} ({who}, {pushed}); after this, this machine differs from it."
            )?;
        }
    }
    writeln!(out)?;
    let question = format!("Undo {}?", count(view.items.len(), "file"));
    if !term.confirm(&question, yes)? {
        writeln!(term.out, "Nothing changed.")?;
        return Ok(());
    }
    let undone = ctx.undo_restore(&plan.id)?;
    writeln!(term.out, "Put back {}.", count(undone.len(), "file"))?;
    Ok(())
}
