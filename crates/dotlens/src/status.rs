//! `dotlens status`: every tracked file grouped by what to do next, in words.

use dotlens_core::{Context, Overview, RepoState, Row, git};

use crate::render::{count, rows, state};
use crate::{CliError, Terminal};

pub(crate) fn status(ctx: &Context, term: &mut Terminal, all: bool) -> Result<(), CliError> {
    let status = ctx.status()?;
    let config = ctx.config();
    let profiles: Vec<&str> = config.profiles.iter().map(|p| p.as_str()).collect();
    let out = &mut *term.out;
    writeln!(
        out,
        "Data repo {} · machine {} · profiles {}",
        String::from(config.repo.clone()),
        &*config.machine,
        profiles.join(", ")
    )?;

    let repo_state = git::repo_state(ctx.env(), ctx.repo())?;
    if repo_state != RepoState::Ready {
        writeln!(
            out,
            "\nThe data repo is {}; finish or abort that with git before capturing or restoring.",
            match repo_state {
                RepoState::Merging => "in the middle of a merge",
                RepoState::Rebasing => "in the middle of a rebase",
                RepoState::CherryPicking => "in the middle of a cherry-pick",
                RepoState::Reverting => "in the middle of a revert",
                RepoState::Detached => "not on a branch (detached HEAD)",
                RepoState::Ready => unreachable!(),
            }
        )?;
    }

    let tracking_anything = ctx
        .manifest()
        .entries
        .iter()
        .any(|entry| config.profiles.contains(&entry.profile));
    if !tracking_anything {
        writeln!(
            out,
            "\nNothing tracked yet. Start with `dotlens track <path>`."
        )?;
        return Ok(());
    }

    let overview = Overview::new(ctx, &status);
    let rows_of = |rows: Vec<&Row>| -> Vec<(String, String)> {
        rows.iter()
            .map(|row| (row.file.path.to_string(), state(&row.file)))
            .collect()
    };
    // Status lists every new file to capture, decided or not, in path order.
    let mut capture: Vec<&Row> = overview
        .capture
        .iter()
        .chain(overview.undecided.iter().flat_map(|g| &g.files))
        .collect();
    capture.sort_by(|a, b| a.file.path.relative().cmp(b.file.path.relative()));
    let to_capture = rows_of(capture);
    let to_restore = rows_of(overview.restore.iter().collect());
    let to_choose = rows_of(overview.conflicts.iter().collect());
    let clean = &overview.in_sync;

    for (title, rows_) in [
        ("To capture, with `dotlens capture`:", &to_capture),
        ("To restore, with `dotlens restore`:", &to_restore),
    ] {
        if !rows_.is_empty() {
            writeln!(out, "\n{title}")?;
            rows(out, rows_)?;
        }
    }
    if !to_restore.is_empty() {
        writeln!(
            out,
            "  Or keep this machine's: dotlens capture --keep-live <path>"
        )?;
    }
    if !to_choose.is_empty() {
        writeln!(out, "\nChanged on both sides; choose for each:")?;
        rows(out, &to_choose)?;
        writeln!(
            out,
            "  Keep this machine's:  dotlens capture --keep-live <path>"
        )?;
        writeln!(
            out,
            "  Take the data repo's: dotlens restore --take-snapshot <path>"
        )?;
        writeln!(
            out,
            "  Merge the two:        dotlens restore --merge <path>"
        )?;
    }

    if all && !clean.is_empty() {
        writeln!(out, "\nIn sync:")?;
        rows(out, &rows_of(clean.iter().collect()))?;
    }

    if !status.issues.is_empty() {
        writeln!(out, "\nCan't compare:")?;
        for issue in &status.issues {
            writeln!(out, "  {issue}")?;
        }
    }

    for offer in ctx.recipe_offers() {
        writeln!(
            out,
            "\nA newer {} recipe (version {} → {}) is available for {}; review it with `dotlens track {}`.",
            offer.recipe, offer.from, offer.to, offer.target, offer.target
        )?;
    }

    let pending = to_capture.len() + to_restore.len() + to_choose.len();
    if pending == 0 && status.issues.is_empty() {
        writeln!(
            out,
            "\nEverything is in sync ({}).",
            count(clean.len(), "file")
        )?;
    } else if !all && !clean.is_empty() {
        writeln!(out, "\n{} in sync.", count(clean.len(), "file"))?;
    }
    Ok(())
}
