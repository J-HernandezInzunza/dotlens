//! `dotlens init` and `dotlens clone`: set this machine up, then show what's next.

use std::path::Path;
use std::process::Command;

use dotlens_core::{
    Env, HomePath, MachineName, Manifest, ProfileName, RepoLink, SUGGESTED_FILES,
    SUGGESTED_FOLDERS, Track, check_new_repo, clone_repo, recipes, set_up_machine, view,
};

use crate::profile::{parse, tracked};
use crate::render::{count, rows};
use crate::track::print_tracked;
use crate::{CliError, Terminal, status, sync};

pub(crate) fn init(
    env: Env,
    term: &mut Terminal,
    repo: &Path,
    machine: Option<String>,
    profile: Option<String>,
    yes: bool,
) -> Result<(), CliError> {
    let machine = machine_name(machine)?;
    check_new_repo(&env, repo)?;
    let profile = parse(match profile {
        Some(name) => name,
        None if term.interactive && !yes => first_profile(term)?,
        None => "base".into(),
    })?;
    let home = env.home.clone();
    let mut ctx = dotlens_core::init(env, repo, machine.clone(), profile.clone())?;
    writeln!(
        term.out,
        "Created a data repo at {} for machine {}, with profile {profile}.",
        shown(repo, &home),
        &*machine
    )?;

    let found = suggestions(&home);
    let mut tracked = 0;
    if !found.is_empty() && !term.interactive && !yes {
        writeln!(
            term.out,
            "\nFound config dotlens can track; track any of it with:"
        )?;
        let commands: Vec<(String, String)> = found
            .iter()
            .map(|(path, label)| {
                let label = parenthesized(label).trim_start().to_string();
                (format!("dotlens track {path}"), label)
            })
            .collect();
        rows(term.out, &commands)?;
    }
    if term.interactive || yes {
        for (path, label) in &found {
            // Without capturing, as every track here.
            let track = Track::new(path.clone(), profile.clone());
            let links = ctx.plan_track_links(&track, false)?;
            let what = links.as_ref().map(|plan| said(plan.links(), path));
            if let Some(what) = what.as_ref().filter(|_| yes) {
                // Replacing files wasn't asked for.
                writeln!(
                    term.out,
                    "Not tracking {path}: {what}. `dotlens track {path}` replaces the link with a real copy."
                )?;
                continue;
            }
            let label = what.map_or(parenthesized(label), |what| {
                format!(" ({what}; replaces the link with a real copy)")
            });
            let question = format!("Track {path}{label}? [y/N]");
            if yes || term.ask_yes(&question)? {
                let outcome = match links {
                    Some(plan) => ctx.apply_track_links(plan)?.track,
                    None => ctx.track(path, &profile)?,
                };
                let is_dir = path.under(&home).is_dir();
                print_tracked(
                    term.out,
                    path,
                    &profile,
                    &outcome.entry,
                    &outcome.warnings,
                    &outcome.available,
                    is_dir,
                )?;
                tracked += 1;
            }
        }
    }

    writeln!(term.out)?;
    if tracked > 0 {
        writeln!(term.out, "Capture what's tracked with `dotlens capture`.")?;
    }
    writeln!(
        term.out,
        "To share it, add a private remote (`git -C {} remote add origin <url>`) and run `dotlens push`.",
        shown(repo, &home)
    )?;
    Ok(())
}

fn first_profile(term: &mut Terminal) -> Result<String, CliError> {
    writeln!(
        term.out,
        "A profile is a complete set of config files. Machines that use the same profile stay in sync.\nName it for how you'll use it, like personal or work."
    )?;
    let name = term.ask("This machine's profile [personal]:")?;
    Ok(match name.is_empty() {
        true => "personal".into(),
        false => name,
    })
}

pub(crate) fn clone(
    env: Env,
    term: &mut Terminal,
    url: &str,
    repo: &Path,
    machine: Option<String>,
    profile: Option<String>,
) -> Result<(), CliError> {
    let machine = machine_name(machine)?;
    let home = env.home.clone();
    let manifest = clone_repo(&env, url, repo)?;
    let set_up = choose_profile(term, &manifest, profile)
        .and_then(|profile| Ok(set_up_machine(env, repo, machine.clone(), profile)?));
    let mut ctx = match set_up {
        Ok(ctx) => ctx,
        Err(err) => {
            // The clone is this run's own; leave nothing behind so the next try starts clean.
            let _ = std::fs::remove_dir_all(repo);
            return Err(err);
        }
    };
    writeln!(
        term.out,
        "Cloned {url} into {} for machine {}.",
        shown(repo, &home),
        &*machine
    )?;
    sync::unrecorded(term, ctx.record_matching().err())?;
    writeln!(term.out)?;
    status::status(&ctx, term, false)
}

fn choose_profile(
    term: &mut Terminal,
    manifest: &Manifest,
    given: Option<String>,
) -> Result<ProfileName, CliError> {
    if let Some(name) = given {
        return parse(name);
    }
    let profiles = view::profile_rows(manifest, &[]);
    match profiles.as_slice() {
        [] => Err(CliError::Message(
            "the data repo has no profiles in dotlens.toml".into(),
        )),
        [only] => Ok(only.name.clone()),
        several if term.interactive => {
            writeln!(term.out, "This data repo has several profiles:")?;
            rows(term.out, &tracked(several))?;
            let answer = term.ask("Which one does this machine use?")?;
            if answer.is_empty() {
                return Err(CliError::Message(
                    "no profile chosen; nothing set up".into(),
                ));
            }
            parse(answer)
        }
        several => {
            let names: Vec<&str> = several.iter().map(|row| row.name.as_str()).collect();
            Err(CliError::Message(format!(
                "the data repo has profiles {}; choose this machine's with --profile",
                names.join(", ")
            )))
        }
    }
}

/// The recipe folders, suggested files and suggested folders that exist here, with a label for
/// the folders.
fn suggestions(home: &Path) -> Vec<(HomePath, String)> {
    let folders = recipes()
        .iter()
        .filter(|recipe| home.join(&recipe.target).is_dir())
        .map(|recipe| (recipe.target.as_str(), format!("{} recipe", recipe.name)));
    let files = SUGGESTED_FILES
        .iter()
        .filter(|file| home.join(file).is_file())
        .map(|file| (*file, String::new()));
    let whole = SUGGESTED_FOLDERS
        .iter()
        .filter(|folder| home.join(folder).is_dir())
        .map(|folder| (*folder, "the whole folder".to_string()));
    folders
        .chain(files)
        .chain(whole)
        .filter_map(|(relative, label)| {
            HomePath::try_from(format!("~/{relative}"))
                .ok()
                .map(|path| (path, label))
        })
        .collect()
}

/// "a link into ~/old-dotfiles", "holds 3 links into ~/old-dotfiles".
fn said(links: &[RepoLink], path: &HomePath) -> String {
    let repo = &links[0].repo;
    match links {
        [one] if one.path == *path => format!("a link into {repo}"),
        some => format!("holds {} into {repo}", count(some.len(), "link")),
    }
}

fn parenthesized(label: &str) -> String {
    if label.is_empty() {
        String::new()
    } else {
        format!(" ({label})")
    }
}

/// The name given, or this machine's host name.
fn machine_name(given: Option<String>) -> Result<MachineName, CliError> {
    let name = match given {
        Some(name) => name,
        None => Command::new("hostname")
            .arg("-s")
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
            .filter(|name| !name.is_empty())
            .ok_or_else(|| {
                CliError::Message(
                    "can't read this machine's host name; name it with --machine".into(),
                )
            })?,
    };
    MachineName::try_from(name).map_err(CliError::Message)
}

/// `~/…` for a path under home.
fn shown(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(relative) => format!("~/{}", relative.display()),
        Err(_) => path.display().to_string(),
    }
}
