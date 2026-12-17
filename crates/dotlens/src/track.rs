//! `dotlens track` and `dotlens ignore`.

use std::io::Write;

use dotlens_core::{Context, HomePath, ProfileName, TrackOutcome, TrackWarning};

use crate::render::count;
use crate::{CliError, Terminal};

pub(crate) fn track(
    ctx: &mut Context,
    term: &mut Terminal,
    target: &HomePath,
    profile: Option<String>,
    yes: bool,
) -> Result<(), CliError> {
    let tracked =
        ctx.manifest().entries.iter().find(|entry| {
            &entry.target == target && ctx.config().profiles.contains(&entry.profile)
        });
    if let Some(entry) = tracked {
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

    // A path inside a tracked folder opts in to it, in that folder's profile.
    let containing = ctx
        .entry_containing(target)
        .map(|entry| entry.profile.clone());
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

    let outcome = ctx.track(target, &profile)?;
    let is_dir = target.under(&ctx.env().home).is_dir();
    print_tracked(term.out, target, &profile, &outcome, is_dir)?;
    writeln!(term.out, "Capture its files with `dotlens capture`.")?;
    Ok(())
}

/// What tracking `target` pinned, and its warnings.
pub(crate) fn print_tracked(
    out: &mut dyn Write,
    target: &HomePath,
    profile: &ProfileName,
    outcome: &TrackOutcome,
    is_dir: bool,
) -> Result<(), CliError> {
    let entry = &outcome.entry;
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
    for warning in &outcome.warnings {
        match warning {
            TrackWarning::MixedFile {
                path,
                holds,
                safe_setup,
            } => writeln!(out, "Warning: {path} holds {holds}; {safe_setup}.")?,
            TrackWarning::LinkOutsideHome { path, target } => writeln!(
                out,
                "Warning: {path} links to {target}, outside home; it may not mean the same on another machine."
            )?,
        }
    }
    if !outcome.available.is_empty() {
        writeln!(
            out,
            "  Not tracked, but available here (add with `dotlens track <path>`):"
        )?;
        for path in &outcome.available {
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
