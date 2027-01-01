//! `dotlens init` and `dotlens clone`: set this machine up, then show what's next.

use std::path::Path;
use std::process::Command;

use dotlens_core::view::{self, ProfileRow};
use dotlens_core::{
    Env, HomePath, MachineName, Manifest, RepoLink, SUGGESTED_FILES, StartProfile, Track,
    check_new_repo, clone_repo, recipes,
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
    let cloned = clone_repo(&env, url, repo)?;
    let profile = choose_profile(term, cloned.manifest(), profile)?;
    let mut ctx = cloned.set_up(env, machine.clone(), profile)?;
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
) -> Result<StartProfile, CliError> {
    if let Some(name) = given {
        return Ok(StartProfile::Existing(parse(name)?));
    }
    let profiles = view::profile_rows(manifest, &[]);
    match profiles.as_slice() {
        [] => Err(CliError::Message(
            "the data repo has no profiles in dotlens.toml".into(),
        )),
        some if term.interactive => ask_profile(term, manifest, some),
        [only] => Ok(StartProfile::Existing(only.name.clone())),
        several => {
            let names: Vec<&str> = several.iter().map(|row| row.name.as_str()).collect();
            Err(CliError::Message(format!(
                "the data repo has profiles {}; choose this machine's with --profile",
                names.join(", ")
            )))
        }
    }
}

/// Asks until the answer is a profile in the data repo, or a new one the person wants created.
fn ask_profile(
    term: &mut Terminal,
    manifest: &Manifest,
    profiles: &[ProfileRow],
) -> Result<StartProfile, CliError> {
    let (question, default) = match profiles {
        [only] => (
            format!("Profile for this machine [{}]:", only.name),
            Some(&only.name),
        ),
        _ => ("Profile for this machine:".to_string(), None),
    };
    writeln!(
        term.out,
        "This machine has no profile yet.\n\nProfiles in this data repo, and the files they track:"
    )?;
    rows(term.out, &tracked(profiles))?;
    writeln!(
        term.out,
        "\nChoose one to keep this machine in sync with the others that use it.\nOr type a new name to give this machine its own setup.\nEither way, no file in your home changes yet.\n"
    )?;
    loop {
        let answer = match (term.ask_line(&question)?, default) {
            (Some(answer), _) if !answer.is_empty() => answer,
            (Some(_), Some(only)) => only.to_string(),
            // The end of input isn't a yes to the default.
            _ => {
                return Err(CliError::Message(
                    "no profile chosen; nothing set up".into(),
                ));
            }
        };
        let name = match parse(answer) {
            Ok(name) => name,
            Err(err) => {
                writeln!(term.out, "{err}")?;
                continue;
            }
        };
        if manifest.profiles.contains_key(&name) {
            return Ok(StartProfile::Existing(name));
        }
        if let Err(err) = manifest.check_new_profile(&name) {
            writeln!(term.out, "{err}")?;
            continue;
        }
        let create = format!(
            "{name} is new. Create it, empty? Your files stay as they are, and you choose what to track. [y/N]"
        );
        if term.ask_yes(&create)? {
            return Ok(StartProfile::New(name));
        }
    }
}

/// The recipe folders and suggested files that exist here, with a label for recipes.
fn suggestions(home: &Path) -> Vec<(HomePath, String)> {
    let folders = recipes()
        .iter()
        .filter(|recipe| home.join(&recipe.target).is_dir())
        .map(|recipe| (recipe.target.as_str(), format!("{} recipe", recipe.name)));
    let files = SUGGESTED_FILES
        .iter()
        .filter(|file| home.join(file).is_file())
        .map(|file| (*file, String::new()));
    folders
        .chain(files)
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
