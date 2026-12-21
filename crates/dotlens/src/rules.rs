//! `dotlens rules`: what dotlens always leaves out, and the recipes, so nothing that decides
//! what's tracked is hidden.

use dotlens_core::rules::{GENERIC_DENY, HIDDEN_PATTERNS, TOOL_DENY, TOOLCHAINS};
use dotlens_core::{mixed_files, recipes};

use crate::{CliError, Terminal};

/// Lines are wrapped to this width.
const WIDTH: usize = 100;

pub(crate) fn rules(term: &mut Terminal, recipe: Option<String>) -> Result<(), CliError> {
    match recipe {
        Some(name) => one_recipe(term, &name),
        None => everything(term),
    }
}

fn everything(term: &mut Terminal) -> Result<(), CliError> {
    let out = &mut *term.out;
    writeln!(
        out,
        "Always left out, at any depth in every tracked folder (an entry's lists can't bring these back):"
    )?;
    for group in GENERIC_DENY {
        writeln!(out, "  {}:", group.what)?;
        wrapped(out, "    ", &patterns(group.patterns))?;
    }

    writeln!(
        out,
        "\nAlso left out of each app's own folder (paths from its top):"
    )?;
    for list in TOOL_DENY {
        let roots: Vec<String> = list.roots.iter().map(|root| folder(root)).collect();
        writeln!(out, "  {} ({}):", list.tool, roots.join(", "))?;
        wrapped(out, "    ", &patterns(list.patterns))?;
    }

    let toolchains: Vec<String> = TOOLCHAINS.iter().map(|name| folder(name)).collect();
    writeln!(
        out,
        "\nToolchains, hidden in the track-more tree until it shows everything (still trackable):\n  {}",
        toolchains.join(", ")
    )?;
    writeln!(out, "Hidden there too, at any depth (still trackable):")?;
    for group in HIDDEN_PATTERNS {
        writeln!(
            out,
            "  {}: {}",
            group.what,
            patterns(group.patterns).join(", ")
        )?;
    }

    writeln!(
        out,
        "\nRecipes, used when you track exactly their folder (see one with `dotlens rules <name>`):"
    )?;
    let width = recipes().iter().map(|r| r.name.len()).max().unwrap_or(0);
    for recipe in recipes() {
        writeln!(
            out,
            "  {:<width$}  version {}  {}",
            recipe.name,
            recipe.version,
            folder(&recipe.target)
        )?;
    }

    writeln!(
        out,
        "\nFiles that hold config and secrets together, which warn when tracked:"
    )?;
    for mixed in mixed_files() {
        writeln!(out, "  ~/{}: {}", mixed.path, mixed.holds)?;
    }
    Ok(())
}

fn one_recipe(term: &mut Terminal, name: &str) -> Result<(), CliError> {
    let Some(recipe) = recipes().iter().find(|recipe| recipe.name == name) else {
        let names: Vec<&str> = recipes().iter().map(|r| r.name.as_str()).collect();
        return Err(CliError::Message(format!(
            "there's no `{name}` recipe; the recipes are {}",
            names.join(", ")
        )));
    };
    let out = &mut *term.out;
    let target = folder(&recipe.target);
    write!(
        out,
        "The {} recipe, version {}, for {target}",
        recipe.name, recipe.version
    )?;
    match &recipe.target_linux {
        Some(linux) => writeln!(out, " ({} on Linux)", folder(linux))?,
        None => writeln!(out)?,
    }
    let none = || vec!["none".to_string()];
    writeln!(out, "  Tracks:")?;
    wrapped(out, "    ", &recipe.include)?;
    writeln!(
        out,
        "  Offered, not tracked (add one with `dotlens track {target}/<folder>`):"
    )?;
    let offered = if recipe.optional.is_empty() {
        none()
    } else {
        recipe.optional.clone()
    };
    wrapped(out, "    ", &offered)?;
    writeln!(out, "  Ignores:")?;
    let ignores = if recipe.ignore.is_empty() {
        none()
    } else {
        recipe.ignore.clone()
    };
    wrapped(out, "    ", &ignores)?;
    if let Some(list) = TOOL_DENY
        .iter()
        .find(|list| list.roots.contains(&recipe.target.as_str()))
    {
        writeln!(
            out,
            "  Always left out of this folder, on top of the lists every folder gets (`dotlens rules`):"
        )?;
        wrapped(out, "    ", &patterns(list.patterns))?;
    }
    Ok(())
}

/// Patterns as a reader sees them: no leading `/`, and `!x` as "except x".
fn patterns(list: &[&str]) -> Vec<String> {
    list.iter()
        .map(|pattern| match pattern.strip_prefix('!') {
            Some(kept) => format!("except {}", kept.trim_start_matches('/')),
            None => pattern.trim_start_matches('/').to_string(),
        })
        .collect()
}

fn folder(relative: &str) -> String {
    if relative.is_empty() {
        "~".to_string()
    } else {
        format!("~/{relative}")
    }
}

/// `items` joined with ", ", wrapped under `indent`.
fn wrapped(out: &mut dyn std::io::Write, indent: &str, items: &[String]) -> Result<(), CliError> {
    let mut line = String::new();
    for (i, item) in items.iter().enumerate() {
        let piece = if i + 1 < items.len() {
            format!("{item},")
        } else {
            item.clone()
        };
        if !line.is_empty() && indent.len() + line.len() + 1 + piece.len() > WIDTH {
            writeln!(out, "{indent}{line}")?;
            line.clear();
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(&piece);
    }
    writeln!(out, "{indent}{line}")?;
    Ok(())
}
