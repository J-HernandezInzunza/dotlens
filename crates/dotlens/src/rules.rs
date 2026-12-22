//! `dotlens rules`: what dotlens always leaves out, and the recipes, so nothing that decides
//! what's tracked is hidden.

use dotlens_core::rules::{GENERIC_DENY, HIDDEN_PATTERNS, TOOL_DENY, TOOLCHAINS};
use dotlens_core::{mixed_files, recipes};

use crate::{CliError, Terminal};

pub(crate) fn rules(term: &mut Terminal, recipe: Option<String>) -> Result<(), CliError> {
    match recipe {
        Some(name) => one_recipe(term, &name),
        None => everything(term),
    }
}

fn everything(term: &mut Terminal) -> Result<(), CliError> {
    let out = &mut *term.out;
    writeln!(out, "NEVER TRACKED, IN ANY FOLDER")?;
    writeln!(out, "Nothing in dotlens.toml brings these back.")?;
    for group in GENERIC_DENY {
        section(out, "  ", group.what, &patterns(group.patterns))?;
    }

    writeln!(out, "\nNEVER TRACKED, BY APP")?;
    writeln!(out, "Paths are from the top of the app's folder.")?;
    for list in TOOL_DENY {
        let roots: Vec<String> = list.roots.iter().map(|root| folder(root)).collect();
        let heading = format!("{} ({})", list.tool, roots.join(", "));
        section(out, "  ", &heading, &patterns(list.patterns))?;
    }

    writeln!(out, "\nHIDDEN WHEN YOU BROWSE FOR MORE TO TRACK")?;
    writeln!(out, "Press . there to show them. You can still track them.")?;
    let toolchains: Vec<String> = TOOLCHAINS.iter().map(|name| folder(name)).collect();
    section(out, "  ", "toolchain", &toolchains)?;
    for group in HIDDEN_PATTERNS {
        section(out, "  ", group.what, &patterns(group.patterns))?;
    }

    writeln!(out, "\nHOLDS CONFIG AND SECRETS TOGETHER")?;
    writeln!(out, "Tracking one of these warns first.")?;
    for mixed in mixed_files() {
        section(
            out,
            "  ",
            &format!("~/{}", mixed.path),
            std::slice::from_ref(&mixed.holds),
        )?;
    }

    writeln!(out, "\nRECIPES")?;
    writeln!(
        out,
        "What dotlens takes when you track one of these folders.\n"
    )?;
    let width = recipes().iter().map(|r| r.name.len()).max().unwrap_or(0);
    for recipe in recipes() {
        writeln!(out, "  {:<width$}  {}", recipe.name, folder(&recipe.target))?;
    }
    writeln!(out, "\nSee one in full with `dotlens rules <name>`.")?;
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
    writeln!(
        out,
        "The {} recipe, version {}",
        recipe.name, recipe.version
    )?;
    if let Some(linux) = &recipe.target_linux {
        writeln!(out, "On Linux its folder is {}.", folder(linux))?;
    }
    section(
        out,
        "",
        &format!("Tracking {target} takes:"),
        &recipe.include,
    )?;
    // Each with the command that adds it.
    let width = recipe.optional.iter().map(|f| f.len()).max().unwrap_or(0);
    let recommended: Vec<String> = recipe
        .optional
        .iter()
        .map(|path| {
            let whole = shell_path(&format!("{target}/{}", path.trim_end_matches('/')));
            format!("{path:<width$}   dotlens track {whole}")
        })
        .collect();
    section(
        out,
        "",
        "Also recommended, tracked only if you add it:",
        &recommended,
    )?;
    section(
        out,
        "",
        "Ignored, unless you change it in dotlens.toml:",
        &recipe.ignore,
    )?;
    if let Some(list) = TOOL_DENY
        .iter()
        .find(|list| list.roots.contains(&recipe.target.as_str()))
    {
        section(out, "", "Never tracked:", &patterns(list.patterns))?;
        writeln!(
            out,
            "\nSecrets, logs and caches are never tracked in any folder: `dotlens rules`."
        )?;
    }
    Ok(())
}

/// A blank line, a heading, then each item on a line of its own; nothing when there are none.
fn section(
    out: &mut dyn std::io::Write,
    indent: &str,
    heading: &str,
    items: &[String],
) -> Result<(), CliError> {
    if items.is_empty() {
        return Ok(());
    }
    writeln!(out, "\n{indent}{heading}")?;
    for item in items {
        writeln!(out, "{indent}  {item}")?;
    }
    Ok(())
}

/// A home path as a shell takes it: quoted after the `~/` when it holds a space.
fn shell_path(path: &str) -> String {
    match path.strip_prefix("~/") {
        Some(rest) if rest.contains(' ') => format!("~/'{rest}'"),
        _ => path.to_string(),
    }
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
