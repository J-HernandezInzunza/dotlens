//! `dotlens track` and `dotlens ignore`.

use std::collections::BTreeSet;
use std::io::Write;

use dotlens_core::{
    Context, Entry, HomePath, LinkPlan, ProfileName, RepoLink, Track, TrackPlan, TrackWarning,
};

use crate::capture::{render_items, render_left_out};
use crate::render::{self, count};
use crate::{CliError, Terminal};

/// How to track a path, as the command line says.
pub(crate) struct How {
    pub(crate) profile: Option<String>,
    pub(crate) all: bool,
    pub(crate) keep_link: bool,
}

pub(crate) fn track(
    ctx: &mut Context,
    term: &mut Terminal,
    target: &HomePath,
    how: How,
    yes: bool,
) -> Result<(), CliError> {
    let How {
        profile,
        all,
        keep_link,
    } = how;
    let tracked =
        ctx.manifest().entries.iter().find(|entry| {
            &entry.target == target && ctx.config().profiles.contains(&entry.profile)
        });
    let own = tracked.map(|entry| entry.profile.clone());
    if let Some(entry) = tracked.filter(|_| !all) {
        let profile = entry.profile.clone();
        return match ctx
            .recipe_offers()
            .into_iter()
            .find(|o| &o.target == target)
        {
            Some(offer) => {
                let out = &mut *term.out;
                writeln!(
                    out,
                    "A newer {} recipe (version {} → {}) for {target}:",
                    offer.recipe, offer.from, offer.to
                )?;
                for (label, list) in [
                    ("Track too", &offer.add_include),
                    ("Stop tracking", &offer.remove_include),
                    ("Ignore too", &offer.add_ignore),
                    ("Stop ignoring", &offer.remove_ignore),
                ] {
                    if !list.is_empty() {
                        writeln!(out, "  {label}: {}", list.join(", "))?;
                    }
                }
                if term.confirm("Update to the newer recipe?", yes)? {
                    ctx.accept_recipe_offer(&offer)?;
                    writeln!(
                        term.out,
                        "Updated the {} recipe for {target}.",
                        offer.recipe
                    )?;
                } else {
                    writeln!(term.out, "Nothing changed.")?;
                }
                Ok(())
            }
            None => Err(CliError::Message(format!(
                "{target} is already tracked in {profile}"
            ))),
        };
    }

    // A path inside a tracked folder opts in to it, in that folder's profile; so does the rest
    // of the folder itself.
    let containing = own.or_else(|| {
        ctx.entry_containing(target)
            .map(|entry| entry.profile.clone())
    });
    let profile = match (profile, containing) {
        (Some(name), _) => ProfileName::try_from(name).map_err(CliError::Message)?,
        (None, Some(profile)) => profile,
        (None, None) => match ctx.config().profiles.as_slice() {
            [only] => only.clone(),
            several => {
                let names: Vec<&str> = several.iter().map(|p| p.as_str()).collect();
                return Err(CliError::Message(format!(
                    "this machine uses profiles {}; choose one with --profile",
                    names.join(", ")
                )));
            }
        },
    };

    let track = Track {
        whole: all,
        keep_links: keep_link,
        ..Track::new(target.clone(), profile.clone())
    };
    let capture = ctx.config().capture_on_track;
    if let Some(plan) = ctx.plan_track_links(&track, capture)? {
        return track_links(ctx, term, target, plan, yes);
    }
    let plan = ctx.plan_track_as(&track)?;
    let is_dir = target.under(&ctx.env().home).is_dir();
    print_tracked(
        term.out,
        target,
        &profile,
        plan.entry(),
        plan.warnings(),
        plan.available(),
        is_dir,
    )?;
    let Some(view) = plan.capture().cloned() else {
        // capture_on_track is off: the files wait in Capture.
        ctx.apply_track(plan)?;
        writeln!(term.out, "Capture its files with `dotlens capture`.")?;
        return Ok(());
    };
    if view.items.is_empty() && view.left_out.is_empty() {
        ctx.apply_track(plan)?;
        return Ok(());
    }

    writeln!(term.out)?;
    render_items(term.out, &view)?;
    render::manifest(term.out, plan.manifest())?;
    render_left_out(term.out, "Left out:", &view.left_out)?;
    writeln!(term.out)?;
    let question = match view.items.len() {
        0 => format!("Track {target}?"),
        files => format!("Track {target} and capture {}?", count(files, "file")),
    };
    if !term.confirm(&question, yes)? {
        writeln!(term.out, "Nothing changed.")?;
        return Ok(());
    }
    let outcome = ctx.apply_track(plan)?;
    match outcome.captured.len() {
        0 => writeln!(term.out, "Tracked {target}.")?,
        files => writeln!(
            term.out,
            "Tracked {target} and captured {}.",
            count(files, "file")
        )?,
    }
    Ok(())
}

/// Tracks a link into another git repo, or a folder with some in it: copies take their place.
fn track_links(
    ctx: &mut Context,
    term: &mut Terminal,
    target: &HomePath,
    plan: LinkPlan,
    yes: bool,
) -> Result<(), CliError> {
    let is_dir = target.under(&ctx.env().home).is_dir();
    print_plan(term.out, target, plan.track(), is_dir)?;
    writeln!(term.out)?;
    print_links(term.out, plan.links())?;
    let mut files = 0;
    if let Some(view) = plan.track().capture() {
        files = view.items.len();
        if files > 0 {
            writeln!(term.out)?;
        }
        render_items(term.out, view)?;
        render::manifest(term.out, plan.track().manifest())?;
        render_left_out(term.out, "Left out:", &view.left_out)?;
    }
    writeln!(term.out)?;
    let links = plan.links().len();
    let copies = if links == 1 {
        "a real copy"
    } else {
        "real copies"
    };
    let replace = format!("Replace {} with {copies}", count(links, "link"));
    let question = match files {
        0 => format!("{replace} and track {target}?"),
        files => format!(
            "{replace}, track {target} and capture {}?",
            count(files, "file")
        ),
    };
    if !term.confirm(&question, yes)? {
        writeln!(term.out, "Nothing changed.")?;
        return Ok(());
    }
    let outcome = ctx.apply_track_links(plan)?;
    match outcome.track.captured.len() {
        0 => writeln!(term.out, "Tracked {target}.")?,
        files => writeln!(
            term.out,
            "Tracked {target} and captured {}.",
            count(files, "file")
        )?,
    }
    writeln!(
        term.out,
        "Backup {}; put {} back with `dotlens undo`.",
        outcome.backup,
        if links == 1 { "the link" } else { "the links" }
    )?;
    Ok(())
}

/// The links real copies replace, here in home, and what that means for the repos they lead into.
fn print_links(out: &mut dyn Write, links: &[RepoLink]) -> Result<(), CliError> {
    let what = match links {
        [_] => "this link in your home with a real copy",
        _ => "these links in your home with real copies",
    };
    writeln!(out, "Replace {what}, after a backup:")?;
    let rows: Vec<(String, String)> = links
        .iter()
        .map(|link| {
            let mut leads_to = format!("currently links to {}", link.shown);
            if link.folder {
                let size = link.bytes.div_ceil(1024);
                leads_to += &format!(" ({}, {size} KiB)", count(link.files, "file"));
            }
            let slash = if link.folder { "/" } else { "" };
            (format!("{}{slash}", link.path), leads_to)
        })
        .collect();
    render::rows(out, &rows)?;
    let repos: BTreeSet<&str> = links.iter().map(|link| link.repo.as_str()).collect();
    let repos: Vec<&str> = repos.into_iter().collect();
    let edited = match links {
        [link] => link.path.to_string(),
        _ => "these files".to_string(),
    };
    let repos = repos.join(" or ");
    writeln!(
        out,
        "  Nothing changes in {repos}, and later edits to {edited} won't show up in it."
    )?;
    Ok(())
}

/// [`print_tracked`], from the plan.
fn print_plan(
    out: &mut dyn Write,
    target: &HomePath,
    plan: &TrackPlan,
    is_dir: bool,
) -> Result<(), CliError> {
    print_tracked(
        out,
        target,
        &plan.entry().profile,
        plan.entry(),
        plan.warnings(),
        plan.available(),
        is_dir,
    )
}

/// What tracking `target` pinned, and its warnings.
pub(crate) fn print_tracked(
    out: &mut dyn Write,
    target: &HomePath,
    profile: &ProfileName,
    entry: &Entry,
    warnings: &[TrackWarning],
    available: &[HomePath],
    is_dir: bool,
) -> Result<(), CliError> {
    if &entry.target != target {
        // Opted in to a path inside a tracked folder.
        writeln!(
            out,
            "Tracking {target} in {profile}, as part of {}.",
            entry.target
        )?;
    } else {
        match &entry.recipe {
            Some(recipe) => writeln!(
                out,
                "Tracking {target} in {profile} with the {} recipe (version {}).",
                recipe.name, recipe.version
            )?,
            None => writeln!(out, "Tracking {target} in {profile}.")?,
        }
        if !entry.include.is_empty() {
            writeln!(out, "  Tracks:  {}", entry.include.join(", "))?;
        }
        if !entry.ignore.is_empty() {
            writeln!(out, "  Ignores: {}", entry.ignore.join(", "))?;
        }
        if is_dir {
            writeln!(
                out,
                "  Always left out: secrets, logs, caches, node_modules/ and state files (see `dotlens rules`)."
            )?;
        }
    }
    for warning in warnings {
        match warning {
            TrackWarning::MixedFile {
                path,
                holds,
                safe_setup,
            } => writeln!(out, "Warning: {path} can hold {holds}; {safe_setup}.")?,
            TrackWarning::LinkOutsideHome { path, target } => writeln!(
                out,
                "Warning: {path} links to {target}, outside home; it may not mean the same on another machine."
            )?,
            TrackWarning::HiddenNames { path, files } => {
                let below = |file: &HomePath| {
                    file.relative()
                        .strip_prefix(path.relative())
                        .map_or(file.relative(), |rest| rest.trim_start_matches('/'))
                        .to_string()
                };
                match files.as_slice() {
                    [(file, what)] => writeln!(
                        out,
                        "Note: {path} holds a {what}: {}. It's tracked with the rest unless you ignore it.",
                        below(file)
                    )?,
                    files => {
                        let names: Vec<String> = files
                            .iter()
                            .map(|(file, what)| format!("{} ({what})", below(file)))
                            .collect();
                        writeln!(
                            out,
                            "Note: {path} holds {} files rarely meant as config: {}. They're tracked with the rest unless you ignore them.",
                            files.len(),
                            names.join(", ")
                        )?
                    }
                }
            }
            TrackWarning::Scripts { path, scripts } => {
                let names: Vec<&str> = scripts
                    .iter()
                    .map(|script| {
                        script
                            .relative()
                            .strip_prefix(path.relative())
                            .map_or(script.relative(), |rest| rest.trim_start_matches('/'))
                    })
                    .map(|name| {
                        if name.is_empty() {
                            script_name(path)
                        } else {
                            name
                        }
                    })
                    .collect();
                writeln!(
                    out,
                    "Note: {path} holds {}: {}. Scripts sync as they are to every machine that uses {profile}. Read them first.",
                    count(scripts.len(), "script"),
                    names.join(", ")
                )?;
            }
        }
    }
    if !available.is_empty() {
        writeln!(
            out,
            "  Not tracked, but available here (add with `dotlens track <path>`):"
        )?;
        for path in available {
            writeln!(out, "    {path}")?;
        }
    }
    Ok(())
}

pub(crate) fn ignore(
    ctx: &mut Context,
    term: &mut Terminal,
    paths: &[HomePath],
) -> Result<(), CliError> {
    for path in paths {
        let outcome = ctx.ignore(path)?;
        writeln!(term.out, "Ignoring {path} from now on.")?;
        if !outcome.removed.is_empty() {
            writeln!(
                term.out,
                "Removed from the data repo, left on this machine ({}):",
                count(outcome.removed.len(), "file")
            )?;
            for removed in &outcome.removed {
                writeln!(term.out, "  {removed}")?;
            }
        }
    }
    Ok(())
}

pub(crate) fn untrack(
    ctx: &mut Context,
    term: &mut Terminal,
    path: &HomePath,
    yes: bool,
) -> Result<(), CliError> {
    let plan = ctx.plan_untrack(path)?;
    let out = &mut *term.out;
    writeln!(
        out,
        "Stop tracking {path} in {}. The files here stay; other machines stop syncing it and keep their copies.",
        plan.entry().profile
    )?;
    if !plan.removed().is_empty() {
        writeln!(
            out,
            "\nRemoved from the data repo ({}):",
            count(plan.removed().len(), "file")
        )?;
        for removed in plan.removed() {
            writeln!(out, "  {removed}")?;
        }
    }
    render::manifest(out, plan.manifest())?;
    writeln!(out)?;
    if !term.confirm(&format!("Stop tracking {path}?"), yes)? {
        writeln!(term.out, "Nothing changed.")?;
        return Ok(());
    }
    ctx.apply_untrack(plan)?;
    writeln!(term.out, "Stopped tracking {path}.")?;
    Ok(())
}

/// A tracked file's own name, when it is the script.
fn script_name(path: &HomePath) -> &str {
    path.relative().rsplit('/').next().unwrap_or_default()
}
