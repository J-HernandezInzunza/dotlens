//! `dotlens status`: every tracked file grouped by what to do next, in words.

use dotlens_core::{Context, Overview, RepoState, Row, State, git};

use crate::render::{count, everywhere, rows, state};
use crate::{CliError, Terminal};

pub(crate) fn status(ctx: &Context, term: &mut Terminal, all: bool) -> Result<(), CliError> {
    let status = ctx.status()?;
    let config = ctx.config();
    let profiles: Vec<&str> = config.profiles.iter().map(|p| p.as_str()).collect();
    let out = &mut *term.out;
    writeln!(
        out,
        "Data repo {} · machine {} · {} {}",
        String::from(config.repo.clone()),
        &*config.machine,
        if profiles.len() == 1 {
            "profile"
        } else {
            "profiles"
        },
        profiles.join(", ")
    )?;

    let repo_state = git::repo_state(ctx.env(), ctx.repo())?;
    if repo_state != RepoState::Ready {
        writeln!(
            out,
            "\nThe data repo is {}; finish or abort that with git before capturing or applying.",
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
            .map(|row| {
                let note = match row.file.state {
                    // Under a heading that says it differs.
                    State::Conflict {
                        first_sync: true,
                        mode_only,
                        ..
                    } => match mode_only {
                        true => "only its mode; can't tell which is newer".into(),
                        false => "can't tell which is newer".into(),
                    },
                    _ => state(&row.file),
                };
                (row.file.path.to_string(), note)
            })
            .collect()
    };
    let to_capture = rows_of(overview.capture.iter().collect());
    let to_restore = rows_of(overview.restore.iter().collect());
    let first_sync = |row: &&Row| {
        matches!(
            row.file.state,
            State::Conflict {
                first_sync: true,
                ..
            }
        )
    };
    let (differs, both_sides): (Vec<&Row>, Vec<&Row>) =
        overview.conflicts.iter().partition(first_sync);
    let clean = &overview.in_sync;

    for (title, rows_) in [
        ("To capture, with `dotlens capture`:", &to_capture),
        ("To apply, with `dotlens apply`:", &to_restore),
    ] {
        if !rows_.is_empty() {
            writeln!(out, "\n{title}")?;
            rows(out, rows_)?;
        }
    }
    if !to_restore.is_empty() {
        writeln!(
            out,
            "  Or keep this machine's version, for {}: dotlens capture --keep-live <path>",
            everywhere(overview.restore.iter().map(|row| &row.file))
        )?;
    }
    for (title, group) in [
        ("Differs from the data repo", differs),
        ("Changed on both sides", both_sides),
    ] {
        if group.is_empty() {
            continue;
        }
        let whose = everywhere(group.iter().map(|row| &row.file));
        writeln!(out, "\n{title}; choose for each:")?;
        rows(out, &rows_of(group))?;
        writeln!(
            out,
            "  Keep this machine's:  dotlens capture --keep-live <path>  (for {whose})"
        )?;
        writeln!(
            out,
            "  Take the data repo's: dotlens apply --take-snapshot <path>"
        )?;
        writeln!(out, "  Merge the two:        dotlens apply --merge <path>")?;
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

    let pending = to_capture.len() + to_restore.len() + overview.conflicts.len();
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
