//! `dotlens push` and `dotlens pull`.

use std::collections::BTreeSet;

use dotlens_core::Context;

use crate::render::count;
use crate::{CliError, Terminal, status};

pub(crate) fn push(ctx: &Context, term: &mut Terminal, yes: bool) -> Result<(), CliError> {
    let plan = ctx.plan_push()?;
    let target = format!("{}/{}", plan.remote(), plan.branch());
    if plan.commits().is_empty() {
        writeln!(term.out, "Nothing to push; {target} has every commit.")?;
        return Ok(());
    }
    if plan.behind() > 0 {
        // The engine refuses until the remote's commits are pulled.
        return ctx.push(&plan).map_err(CliError::from);
    }
    writeln!(term.out, "To push to {target}:")?;
    for commit in plan.commits() {
        writeln!(term.out, "  {}  {}", short(&commit.id), commit.subject)?;
    }

    if !plan.findings().is_empty() {
        writeln!(term.out, "\nSecrets in lines these commits add:")?;
        let mut allow = BTreeSet::new();
        for found in plan.findings() {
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

    if plan.is_first() {
        writeln!(
            term.out,
            "\nThis is the first push to {}. Your config will be stored there: make sure that repository is private.\n",
            plan.remote()
        )?;
        let question = format!(
            "Push {} to {target}?",
            count(plan.commits().len(), "commit")
        );
        if !term.confirm(&question, yes)? {
            writeln!(term.out, "Nothing pushed.")?;
            return Ok(());
        }
    }
    ctx.push(&plan)?;
    writeln!(
        term.out,
        "Pushed {} to {target}.",
        count(plan.commits().len(), "commit")
    )?;
    Ok(())
}

pub(crate) fn pull(ctx: &mut Context, term: &mut Terminal) -> Result<(), CliError> {
    let outcome = ctx.pull()?;
    if outcome.commits.is_empty() {
        writeln!(term.out, "Already up to date.")?;
        return Ok(());
    }
    writeln!(
        term.out,
        "Pulled {}:",
        count(outcome.commits.len(), "commit")
    )?;
    for commit in &outcome.commits {
        writeln!(term.out, "  {}  {}", short(&commit.id), commit.subject)?;
    }
    writeln!(term.out)?;
    status::status(ctx, term, false)
}

fn short(id: &str) -> &str {
    &id[..id.len().min(7)]
}
