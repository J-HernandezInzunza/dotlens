//! Drives status and capture against whatever `HOME` and the XDG variables say, for manual checks
//! before the CLI exists. Refuses to run unless `DOTLENS_SANDBOX=1`, so it
//! can't touch a real home by accident.
//!
//! ```text
//! DOTLENS_SANDBOX=1 cargo run -q -p dotlens-core --example sandbox            # status
//! DOTLENS_SANDBOX=1 cargo run -q -p dotlens-core --example sandbox -- capture # capture all
//! DOTLENS_SANDBOX=1 cargo run -q -p dotlens-core --example sandbox -- restore # restore all
//! DOTLENS_SANDBOX=1 cargo run -q -p dotlens-core --example sandbox -- undo    # undo the last
//! DOTLENS_SANDBOX=1 cargo run -q -p dotlens-core --example sandbox -- track ~/.claude base
//! DOTLENS_SANDBOX=1 cargo run -q -p dotlens-core --example sandbox -- ignore ~/.claude/x
//! cargo run -q -p dotlens-core --example sandbox -- recipes                 # print the lists
//! ```
//!
//! Conflicts are left alone: they need a person to choose a side.

use std::error::Error;

use dotlens_core::{
    Action, Context, Env, HomePath, LeftOutReason, Pick, ProfileName, SUGGESTED_FILES, State,
    Status, TrackWarning, mixed_files, recipes,
};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("recipes") {
        print_recipes();
        return Ok(());
    }
    if std::env::var_os("DOTLENS_SANDBOX").as_deref() != Some("1".as_ref()) {
        return Err(
            "set DOTLENS_SANDBOX=1 and point HOME at a sandbox folder, not your real home".into(),
        );
    }
    let mut ctx = Context::load(Env::from_process()?)?;
    print_status(&ctx.status()?);

    match std::env::args().nth(1).as_deref() {
        Some("capture") => {}
        Some("restore") => return restore(&mut ctx),
        Some("undo") => return undo(&mut ctx),
        Some("track") => return track(&mut ctx, &args[1], &args[2]),
        Some("ignore") => return ignore(&mut ctx, &args[1]),
        _ => return Ok(()),
    }
    // Everything with a one-way capture action; conflicts need a person to choose.
    let picks: Vec<Pick> = ctx
        .status()?
        .files
        .into_iter()
        .filter_map(|file| {
            let action = [Action::Capture, Action::Track, Action::CaptureDeletion]
                .into_iter()
                .find(|action| file.state.actions().contains(action))?;
            Some(Pick {
                repo_path: file.repo_path,
                action,
            })
        })
        .collect();

    let plan = ctx.plan_capture(&picks)?;
    println!("\nplan:");
    for item in plan.items() {
        println!("  {:?} {} {:?}", item.action, item.repo_path, item.warnings);
    }
    for left_out in plan.left_out() {
        match &left_out.reason {
            LeftOutReason::Secrets(findings) => {
                for finding in findings {
                    println!(
                        "  left out {}: {} on line {}: {}",
                        left_out.repo_path, finding.rule, finding.line, finding.masked
                    );
                }
            }
            reason => println!("  left out {}: {reason:?}", left_out.repo_path),
        }
    }
    println!("\nmessage:\n{}", plan.message());

    let outcome = ctx.apply_capture(plan)?;
    println!("committed: {:?}\n", outcome.commit);
    print_status(&ctx.status()?);
    Ok(())
}

fn restore(ctx: &mut Context) -> Result<(), Box<dyn Error>> {
    let picks: Vec<Pick> = ctx
        .status()?
        .files
        .into_iter()
        .filter_map(|file| {
            let action = [Action::Restore, Action::DeleteHere]
                .into_iter()
                .find(|action| file.state.actions().contains(action))?;
            Some(Pick {
                repo_path: file.repo_path,
                action,
            })
        })
        .collect();
    let plan = ctx.plan_restore(&picks, &[])?;
    println!("\nplan:");
    for item in plan.items() {
        println!("  {:?} {}", item.action, item.repo_path);
    }
    let outcome = ctx.apply_restore(plan)?;
    println!("backup: {:?}\n", outcome.backup);
    print_status(&ctx.status()?);
    Ok(())
}

fn undo(ctx: &mut Context) -> Result<(), Box<dyn Error>> {
    let Some(last) = ctx.backups()?.into_iter().next() else {
        return Err("no backups".into());
    };
    let undone = ctx.undo_restore(&last.id)?;
    println!("\nundid {}: {undone:?}\n", last.id);
    print_status(&ctx.status()?);
    Ok(())
}

fn track(ctx: &mut Context, target: &str, profile: &str) -> Result<(), Box<dyn Error>> {
    let outcome = ctx.track(
        &HomePath::try_from(target.to_string())?,
        &ProfileName::try_from(profile.to_string())?,
    )?;
    let recipe = outcome.entry.recipe.as_ref().map(|r| r.name.as_str());
    println!("\ntracked {target} in {profile} (recipe: {recipe:?})");
    for warning in &outcome.warnings {
        match warning {
            TrackWarning::MixedFile {
                path,
                holds,
                safe_setup,
            } => println!("  warning: {path} holds {holds}; {safe_setup}"),
            TrackWarning::LinkOutsideHome { path, target } => {
                println!("  warning: {path} links outside home, to {target}")
            }
        }
    }
    println!();
    print_status(&ctx.status()?);
    Ok(())
}

fn ignore(ctx: &mut Context, path: &str) -> Result<(), Box<dyn Error>> {
    ctx.ignore(&HomePath::try_from(path.to_string())?)?;
    println!("\nignored {path}\n");
    print_status(&ctx.status()?);
    Ok(())
}

fn print_recipes() {
    for recipe in recipes() {
        println!(
            "{} (version {}) for ~/{}",
            recipe.name, recipe.version, recipe.target
        );
        if let Some(linux) = &recipe.target_linux {
            println!("  on Linux: ~/{linux}");
        }
        println!("  track:  {}", recipe.include.join(", "));
        if !recipe.ignore.is_empty() {
            println!("  ignore: {}", recipe.ignore.join(", "));
        }
    }
    println!("shell, git, gh, npm (single files; init offers the ones that exist)");
    println!("  ~/{}", SUGGESTED_FILES.join(", ~/"));
    println!("mixed config-and-secret files (warn when tracked)");
    for mixed in mixed_files() {
        println!("  ~/{}: {}; {}", mixed.path, mixed.holds, mixed.safe_setup);
    }
}

fn print_status(status: &Status) {
    println!("status:");
    for file in &status.files {
        let by = file
            .changed_by
            .as_ref()
            .map(|machine| format!(" (by {machine})"))
            .unwrap_or_default();
        let state = match file.state {
            State::Clean { .. } => "clean".to_string(),
            other => format!("{other:?}"),
        };
        println!("  {:<40} {state}{by}", file.path.to_string());
    }
    for issue in &status.issues {
        println!("  issue: {issue}");
    }
}
