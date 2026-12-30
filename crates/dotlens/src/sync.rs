//! `dotlens push` and `dotlens pull`.

use std::collections::BTreeSet;

use dotlens_core::{Context, Error, PushView, view};

use crate::render::count;
use crate::{CliError, Terminal, status};

pub(crate) fn push(ctx: &mut Context, term: &mut Terminal, yes: bool) -> Result<(), CliError> {
    let plan = ctx.plan_push()?;
    let view = PushView::new(&plan);
    let target = format!("{}/{}", view.remote, view.branch);
    if view.commits.is_empty() {
        writeln!(term.out, "Nothing to push; {target} has every commit.")?;
        return Ok(());
    }
    if view.behind > 0 {
        // The engine refuses until the remote's commits are pulled.
        return ctx.push(&plan).map_err(CliError::from);
    }
    writeln!(term.out, "To push to {target}:")?;
    for commit in &view.commits {
        writeln!(term.out, "  {}  {}", short(&commit.id), commit.subject)?;
    }

    if !view.findings.is_empty() {
        writeln!(term.out, "\nSecrets in lines these commits add:")?;
        let mut allow = BTreeSet::new();
        for found in &view.findings {
            writeln!(
                term.out,
                "  {}  {}, line {} ({}):\n    {}",
                short(&found.commit),
                found.path,
                found.finding.line,
                found.finding.rule,
                found.finding.masked.trim()
            )?;
            allow.insert((&found.path, found.finding.rule, &found.finding.fingerprint));
        }
        writeln!(
            term.out,
            "\nIf it is a secret, take it out of those commits with git before pushing. If it isn't, allow it in dotlens.toml:"
        )?;
        for (path, rule, fingerprint) in allow {
            writeln!(
                term.out,
                "  [[secrets.allow]]\n  file = \"{path}\"\n  rule = \"{rule}\"\n  fingerprint = \"{fingerprint}\""
            )?;
        }
        // The engine refuses a plan with findings.
        return ctx.push(&plan).map_err(CliError::from);
    }

    if view.first {
        writeln!(
            term.out,
            "\nThis is the first push to {}. Your config will be stored there: make sure that repository is private.\n",
            view.remote
        )?;
        let question = format!("Push {} to {target}?", count(view.commits.len(), "commit"));
        if !term.confirm(&question, yes)? {
            writeln!(term.out, "Nothing pushed.")?;
            return Ok(());
        }
    }
    ctx.push(&plan)?;
    writeln!(
        term.out,
        "Pushed {} to {target}.",
        count(view.commits.len(), "commit")
    )?;
    Ok(())
}

pub(crate) fn pull(ctx: &mut Context, term: &mut Terminal, rebase: bool) -> Result<(), CliError> {
    let outcome = if rebase {
        ctx.pull_rebase()?
    } else {
        ctx.pull()?
    };
    if outcome.commits.is_empty() {
        writeln!(term.out, "Already up to date.")?;
        return unrecorded(term, outcome.unrecorded);
    }
    writeln!(
        term.out,
        "Pulled {}:",
        count(outcome.commits.len(), "commit")
    )?;
    for commit in &outcome.commits {
        writeln!(term.out, "  {}  {}", short(&commit.id), commit.subject)?;
    }
    let ahead = view::upstream(ctx)?.map_or(0, |up| up.ahead);
    if rebase && ahead > 0 {
        writeln!(
            term.out,
            "This machine's {} after them; share with `dotlens push`.",
            if ahead == 1 {
                "commit now comes".to_string()
            } else {
                format!("{ahead} commits now come")
            }
        )?;
    }
    unrecorded(term, outcome.unrecorded)?;
    writeln!(term.out)?;
    status::status(ctx, term, false)
}

/// Says when files that already match couldn't be recorded as synced, and what may come of it.
pub(crate) fn unrecorded(term: &mut Terminal, err: Option<Error>) -> Result<(), CliError> {
    if let Some(err) = err {
        writeln!(
            term.out,
            "Couldn't record which files already match: {}\nUntil a pull can, a change to one of them may show on the wrong side, or on both.",
            CliError::from(err)
        )?;
    }
    Ok(())
}

fn short(id: &str) -> &str {
    &id[..id.len().min(7)]
}
