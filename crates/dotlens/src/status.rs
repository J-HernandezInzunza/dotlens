//! `dotlens status`: every tracked file grouped by what to do next, in words.

use dotlens_core::{Context, FileStatus, State};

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

    let group = |wanted: fn(&State) -> bool| -> Vec<(String, String)> {
        status
            .files
            .iter()
            .filter(|file| wanted(&file.state))
            .map(|file| (file.path.to_string(), state(file)))
            .collect()
    };
    let to_capture = group(|s| {
        matches!(
            s,
            State::ChangedHere { .. } | State::DeletedHere | State::Untracked
        )
    });
    let to_restore = group(|s| {
        matches!(
            s,
            State::ChangedThere { .. } | State::DeletedThere | State::MissingHere
        )
    });
    let to_choose = group(|s| matches!(s, State::Conflict { .. }));
    let clean: Vec<&FileStatus> = status
        .files
        .iter()
        .filter(|file| matches!(file.state, State::Clean { .. }))
        .collect();

    for (title, rows_) in [
        ("To capture, with `dotlens capture`:", &to_capture),
        ("To restore, with `dotlens restore`:", &to_restore),
    ] {
        if !rows_.is_empty() {
            writeln!(out, "\n{title}")?;
            rows(out, rows_)?;
        }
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
        let clean_rows: Vec<(String, String)> = clean
            .iter()
            .map(|file| (file.path.to_string(), state(file)))
            .collect();
        rows(out, &clean_rows)?;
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
    if pending == 0 {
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
