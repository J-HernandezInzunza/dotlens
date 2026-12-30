//! How states and diffs read on the terminal. Diffs come from the engine with secrets already
//! masked; this only lays them out.

use std::collections::BTreeSet;
use std::io::Write;

use dotlens_core::{FileDiff, FileStatus, HomePath, LineKind, Side, State};

/// A file's state in words.
pub(crate) fn state(file: &FileStatus) -> String {
    let there = || {
        file.changed_by
            .as_deref()
            .map_or("in the data repo".to_string(), |machine| {
                format!("on {machine}")
            })
    };
    let mode = |mode_only: bool| if mode_only { "mode " } else { "" };
    match file.state {
        State::Clean { .. } => "in sync".into(),
        State::MissingHere => "not on this machine yet".into(),
        State::Untracked => match &file.also_in {
            Some(profile) => format!("new here; {profile} has it too"),
            None => "new here, not captured yet".into(),
        },
        State::ChangedHere { mode_only } => format!("{}changed here", mode(mode_only)),
        State::DeletedHere => "deleted here".into(),
        State::ChangedThere { mode_only } => format!("{}changed {}", mode(mode_only), there()),
        State::DeletedThere => format!("deleted {}", there()),
        State::Conflict {
            first_sync: true,
            mode_only,
            ..
        } => format!(
            "{}differs from the data repo, and dotlens can't tell which is newer",
            mode(mode_only)
        ),
        State::Conflict { mode_only, .. } => {
            format!("{}changed here and {}", mode(mode_only), there())
        }
    }
}

/// "every machine that uses work": whose files change when this machine's version of `files` is
/// kept.
pub(crate) fn everywhere<'a>(files: impl IntoIterator<Item = &'a FileStatus>) -> String {
    let profiles: BTreeSet<&str> = files.into_iter().map(|f| f.profile.as_str()).collect();
    let profiles: Vec<&str> = profiles.into_iter().collect();
    format!("every machine that uses {}", profiles.join(" or "))
}

/// `count` and the noun, pluralized: "1 file", "3 files".
pub(crate) fn count(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

/// "~/.zshrc, ~/.claude, ~/.pi/agent and 2 more".
pub(crate) fn short_list(paths: &[HomePath]) -> String {
    match paths {
        [a, b, c, _, _, ..] => format!("{a}, {b}, {c} and {} more", paths.len() - 3),
        few => joined(few),
    }
}

pub(crate) fn joined<T: ToString>(names: &[T]) -> String {
    let names: Vec<String> = names.iter().map(ToString::to_string).collect();
    names.join(", ")
}

/// Rows of a path and a note, the notes lined up.
pub(crate) fn rows(out: &mut dyn Write, rows: &[(String, String)]) -> std::io::Result<()> {
    let width = rows
        .iter()
        .map(|(path, _)| path.chars().count())
        .max()
        .unwrap_or(0);
    for (path, note) in rows {
        let row = format!("  {path:<width$}  {note}");
        writeln!(out, "{}", row.trim_end())?;
    }
    Ok(())
}

/// A diff, indented under its file's row.
pub(crate) fn diff(out: &mut dyn Write, diff: &FileDiff) -> std::io::Result<()> {
    match (&diff.old, &diff.new) {
        (Side::Text { mode: old }, Side::Text { mode: new }) if old != new => {
            writeln!(
                out,
                "    mode {} → {}",
                String::from(*old),
                String::from(*new)
            )?;
        }
        (Side::Text { .. } | Side::Absent, Side::Text { .. } | Side::Absent) => {}
        (old, new) => {
            writeln!(out, "    before: {}", side(old))?;
            writeln!(out, "    after:  {}", side(new))?;
        }
    }
    for hunk in &diff.hunks {
        writeln!(
            out,
            "    @@ -{} +{} @@",
            range(hunk.old_start, hunk.old_len),
            range(hunk.new_start, hunk.new_len)
        )?;
        for line in &hunk.lines {
            let mark = match line.kind {
                LineKind::Context => ' ',
                LineKind::Removed => '-',
                LineKind::Added => '+',
            };
            writeln!(out, "    {mark}{}", line.text)?;
        }
    }
    Ok(())
}

/// The change to `dotlens.toml`, under its own heading.
pub(crate) fn manifest(out: &mut dyn Write, diff: &FileDiff) -> std::io::Result<()> {
    if diff.hunks.is_empty() {
        return Ok(());
    }
    writeln!(out, "\nIn the data repo's dotlens.toml:")?;
    self::diff(out, diff)
}

/// A hunk range as git writes it: the length only when it isn't 1.
fn range(start: usize, len: usize) -> String {
    if len == 1 {
        start.to_string()
    } else {
        format!("{start},{len}")
    }
}

fn side(side: &Side) -> String {
    match side {
        Side::Absent => "nothing".into(),
        Side::Text { mode } => format!("a text file, mode {}", String::from(*mode)),
        Side::Binary { mode, bytes } => format!(
            "a binary file of {}, mode {} (no diff shown)",
            count(*bytes as usize, "byte"),
            String::from(*mode)
        ),
        Side::Link { target } => format!("a link to {target}"),
    }
}
