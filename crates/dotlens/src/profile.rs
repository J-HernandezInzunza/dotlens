//! `dotlens profile`: the profiles in the data repo, and which one this machine uses.

use dotlens_core::view::{self, ProfileRow, UseProfileView};
use dotlens_core::{Context, Env, HomePath, ProfileName, State};

use crate::render::{count, rows, state};
use crate::{CliError, ProfileCommand, Terminal, status};

pub(crate) fn profile(
    env: Env,
    term: &mut Terminal,
    change: Option<ProfileCommand>,
) -> Result<(), CliError> {
    // Listing and switching work while the config names a profile that's gone: they're how a
    // person repairs it.
    match change {
        None | Some(ProfileCommand::List) => list(&Context::load_unchecked(env)?, term),
        Some(ProfileCommand::Use { name, yes }) => {
            switch(Context::load_unchecked(env)?, term, &parse(name)?, yes)
        }
        Some(ProfileCommand::Add { name, copy }) => {
            add(Context::load(env)?, term, &parse(name)?, copy)
        }
        Some(ProfileCommand::Remove { name, yes }) => {
            remove(Context::load(env)?, term, &parse(name)?, yes)
        }
    }
}

pub(crate) fn parse(name: String) -> Result<ProfileName, CliError> {
    ProfileName::try_from(name).map_err(CliError::Message)
}

fn list(ctx: &Context, term: &mut Terminal) -> Result<(), CliError> {
    let list = view::profiles(ctx);
    let (used, others): (Vec<_>, Vec<_>) = list.profiles.iter().partition(|row| row.used);
    let mut used = tracked(used);
    used.extend(list.missing.iter().map(|name| {
        let gone = "isn't in dotlens.toml; choose another with `dotlens profile use <name>`";
        (name.to_string(), gone.to_string())
    }));
    let mut others = tracked(others);
    // One column in both lists.
    let width = used.iter().chain(&others).map(|(name, _)| name.len()).max();
    for (name, _) in used.iter_mut().chain(&mut others) {
        *name = format!("{name:<0$}", width.unwrap_or(0));
    }
    writeln!(term.out, "This machine uses:")?;
    rows(term.out, &used)?;
    if !others.is_empty() {
        writeln!(term.out, "\nOther profiles:")?;
        rows(term.out, &others)?;
    }
    Ok(())
}

/// Each profile with what it tracks, for [`rows`].
pub(crate) fn tracked<'a>(
    profiles: impl IntoIterator<Item = &'a ProfileRow>,
) -> Vec<(String, String)> {
    let row = |row: &ProfileRow| (row.name.to_string(), some(&row.targets));
    profiles.into_iter().map(row).collect()
}

/// "~/.zshrc, ~/.claude, ~/.pi/agent and 2 more".
pub(crate) fn some(targets: &[HomePath]) -> String {
    match targets {
        [] => "nothing tracked yet".into(),
        [a, b, c, _, _, ..] => format!("{a}, {b}, {c} and {} more", targets.len() - 3),
        few => joined(few),
    }
}

fn joined<T: ToString>(names: &[T]) -> String {
    let names: Vec<String> = names.iter().map(ToString::to_string).collect();
    names.join(", ")
}

fn add(
    mut ctx: Context,
    term: &mut Terminal,
    name: &ProfileName,
    copy: bool,
) -> Result<(), CliError> {
    ctx.check_new_profile(name)?;
    let current = joined(&ctx.config().profiles);
    let used = view::profiles(&ctx).profiles.into_iter();
    let targets: Vec<HomePath> = used
        .filter(|row| row.used)
        .flat_map(|row| row.targets)
        .collect();
    let what = some(&targets);
    let copy = !targets.is_empty()
        && (copy
            || term.interactive
                && term.ask_yes(&format!(
                    "Copy {current}'s files into {name} ({what})? Otherwise it starts empty. [y/N]"
                ))?);
    ctx.add_profile(name, copy)?;
    let (start, switch) = match copy {
        true => (
            format!("a copy of {current} ({what})"),
            format!("Switch first, then make the changes for {name}"),
        ),
        false => ("empty".into(), "To switch".into()),
    };
    writeln!(
        term.out,
        "Added profile {name}, {start}.\nThis machine still uses {current}. {switch}: `dotlens profile use {name}`"
    )?;
    Ok(())
}

fn remove(
    mut ctx: Context,
    term: &mut Terminal,
    name: &ProfileName,
    yes: bool,
) -> Result<(), CliError> {
    let plan = ctx.plan_remove_profile(name)?;
    let view = plan.view().clone();
    if view.targets.is_empty() {
        writeln!(term.out, "Profile {name} tracks nothing.")?;
    } else {
        writeln!(
            term.out,
            "Profile {name} tracks:\n  {}\n\nRemoving it takes its {} out of the data repo. The files in home stay, on every machine.",
            joined(&view.targets),
            count(view.files, "file")
        )?;
    }
    if !view.left.is_empty() {
        writeln!(
            term.out,
            "\nNot tracked, so they stay in the data repo:\n  {}",
            view.left.join(", ")
        )?;
    }
    writeln!(term.out)?;
    if !term.confirm(&format!("Remove profile {name}?"), yes)? {
        writeln!(term.out, "Nothing removed.")?;
        return Ok(());
    }
    ctx.apply_remove_profile(plan)?;
    writeln!(
        term.out,
        "Removed profile {name}. A machine that still uses it needs another: `dotlens profile use <name>`"
    )?;
    Ok(())
}

fn switch(
    mut ctx: Context,
    term: &mut Terminal,
    name: &ProfileName,
    yes: bool,
) -> Result<(), CliError> {
    let plan = ctx.plan_use_profile(name)?;
    show_switch(term, plan.view())?;
    let question = format!("Switch to {name}? Nothing in your home changes.");
    if !term.confirm(&question, yes)? {
        writeln!(term.out, "Nothing changed.")?;
        return Ok(());
    }
    let unrecorded = ctx.apply_use_profile(plan)?;
    writeln!(term.out, "This machine now uses {name}.")?;
    if let Some(err) = unrecorded {
        writeln!(
            term.out,
            "Couldn't record the switch: {}\nYou may have to choose for files that `dotlens apply` would have replaced.",
            CliError::from(err)
        )?;
    }
    writeln!(term.out)?;
    status::status(&ctx, term, false)
}

fn show_switch(term: &mut Terminal, view: &UseProfileView) -> Result<(), CliError> {
    let (out, name) = (&mut *term.out, &view.profile);
    let stops = joined(&view.stops);
    match stops.as_str() {
        "" => writeln!(out, "Switching to {name}.")?,
        _ => writeln!(out, "Switching from {stops} to {name}.")?,
    }
    if !view.no_longer_synced.is_empty() {
        let items: Vec<String> = view
            .no_longer_synced
            .iter()
            .map(|item| match item.files.as_slice() {
                [] => item.target.to_string(),
                [one] => one.to_string(),
                some => format!("{} files in {}", some.len(), item.target),
            })
            .collect();
        writeln!(
            out,
            "\nNo longer synced here; the files stay as they are:\n  {}",
            items.join(", ")
        )?;
    }
    if !view.uncaptured.is_empty() {
        writeln!(out, "\nNot captured in {stops}:")?;
        let files = view.uncaptured.iter();
        let files: Vec<_> = files.map(|f| (f.path.to_string(), state(f))).collect();
        rows(out, &files)?;
        writeln!(
            out,
            "To keep these in {stops}, capture them before you switch."
        )?;
    }
    if !view.unchecked.is_empty() {
        writeln!(out, "\nCouldn't check for changes that aren't captured:")?;
        for why in &view.unchecked {
            writeln!(out, "  {why}")?;
        }
    }
    if let Some(why) = &view.to_apply_unknown {
        writeln!(
            out,
            "\nCan't tell what `dotlens apply` will then write here: {why}"
        )?;
    }
    if !view.left_behind.is_empty() {
        let left = some(&view.left_behind);
        writeln!(out, "\nLeft from {stops}; {name} doesn't have it: {left}")?;
    }
    if !view.to_choose.is_empty() {
        writeln!(
            out,
            "\nAfter the switch, `dotlens status` asks you to choose for each: {}",
            some(&view.to_choose)
        )?;
    }
    let will = |verb: &str, wanted: fn(&State) -> bool| {
        let files = view.to_apply.iter().filter(|file| wanted(&file.state));
        let files: Vec<HomePath> = files.map(|file| file.path.clone()).collect();
        (!files.is_empty()).then(|| format!("{verb} {}", some(&files)))
    };
    let will = [
        will("replaces", |s| matches!(s, State::ChangedThere { .. })),
        will("adds", |s| matches!(s, State::MissingHere)),
        will("deletes", |s| matches!(s, State::DeletedThere)),
    ];
    let will: Vec<String> = will.into_iter().flatten().collect();
    if !will.is_empty() {
        writeln!(out, "\nThen `dotlens apply` {}.", will.join(" and "))?;
    }
    writeln!(out)?;
    Ok(())
}
