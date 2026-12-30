//! The engine's plan views as dialog lines: each file with what happens to it and its diff,
//! what's left out and how to let it in, the commit, and what `enter` does.

use std::collections::{BTreeMap, BTreeSet};

use dotlens_core::{
    Action, BackupKind, CaptureEntry, CaptureView, CommitInfo, FileDiff, FileStatus, HomePath,
    LeftOutEntry, LeftOutReason, LineKind, MergeView, PushView, RestoreView, State, TrackWarning,
    UndoView, Warning,
};
use ratatui::text::{Line, Span};

use crate::app::Request;
use crate::dialog::{Confirm, Plan, Then};
use crate::pane::{PaneLine, blank, cut, diff_lines, prose};
use crate::theme::Palette;
use crate::ui::{bold, fg};

/// What a capture plan is for: the panel's own capture, or keeping this machine's version over
/// incoming changes from Apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CaptureKind {
    Capture,
    KeepMine,
}

/// "on laptop", or "in the data repo" when the change was this machine's own commit.
fn on(file: &FileStatus) -> String {
    file.changed_by
        .as_deref()
        .map_or("in the data repo".into(), |machine| format!("on {machine}"))
}

/// "laptop's version", or "the data repo's version" when no other machine made it.
fn version(file: &FileStatus) -> String {
    file.changed_by
        .as_deref()
        .map_or("the data repo's version".into(), |machine| {
            format!("{machine}'s version")
        })
}

/// `n` and the noun, plural when it isn't one.
pub(crate) fn count(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// A file's line in a plan: the path, then what happens to it. A file list line: never wrapped.
fn item(p: &Palette, file: &FileStatus, note: String) -> PaneLine {
    cut(Line::from(vec![
        Span::styled(format!("  {}", file.path), bold()),
        Span::styled(format!("  {note}"), fg(p.muted)),
    ]))
}

fn diff(p: &Palette, diff: &FileDiff) -> Vec<PaneLine> {
    let mut lines = diff_lines(p, diff, "    ");
    lines.push(blank());
    lines
}

pub(crate) fn capture(
    p: &Palette,
    view: &CaptureView,
    kind: CaptureKind,
    machine: &str,
    repo: &str,
) -> Plan {
    let mut lines = Vec::new();
    if !view.items.is_empty() {
        let heading = match kind {
            CaptureKind::Capture => {
                format!("Copy into the data repo and commit, from this machine ({machine}):")
            }
            CaptureKind::KeepMine => {
                "Copy this machine's version into the data repo, over the other machine's change:"
                    .into()
            }
        };
        lines.extend([prose(Line::styled(heading, bold().fg(p.capture))), blank()]);
    }
    for entry in &view.items {
        lines.extend(capture_entry(p, entry, machine));
    }
    if let Some(manifest) = &view.manifest {
        lines.push(prose(Line::styled(
            "In the data repo's dotlens.toml:",
            bold().fg(p.capture),
        )));
        lines.extend(diff(p, manifest));
    }
    if !view.left_out.is_empty() {
        lines.extend(left_out(p, "Left out:", &view.left_out, repo));
        // A box is a poor place to copy from, and a narrow one cuts the fingerprint.
        let secret = |entry: &LeftOutEntry| matches!(entry.reason, LeftOutReason::Secrets { .. });
        if view.left_out.iter().any(secret) {
            lines.push(prose(Line::styled(
                "dotlens capture prints these lines too, to copy them.",
                fg(p.muted),
            )));
        }
    }
    if kind == CaptureKind::KeepMine && !view.items.is_empty() {
        lines.push(prose(Line::styled(
            keep_mine_effect(view, machine),
            fg(p.muted),
        )));
        lines.push(blank());
    }
    let n = view.items.len();
    if n > 0 {
        lines.push(commit(p, &view.message));
    }
    while lines.last() == Some(&blank()) {
        lines.pop();
    }
    let deletes = view.items.iter().filter(|entry| entry.deletes).count();
    let confirm = (n > 0).then(|| match kind {
        CaptureKind::KeepMine if deletes > 0 => Confirm::apply(
            format!("keep {machine}'s · removes {deletes} from the data repo"),
            true,
        ),
        CaptureKind::KeepMine => {
            Confirm::apply(format!("keep {machine}'s for {}", count(n, "file")), false)
        }
        CaptureKind::Capture => Confirm::apply(
            labels(n, deletes, "capture", "from the data repo", || {
                view.items
                    .iter()
                    .find(|entry| entry.deletes)
                    .map(|entry| entry.file.path.to_string())
            }),
            deletes > 0,
        ),
    });
    Plan {
        title: match kind {
            CaptureKind::Capture => "Capture".into(),
            CaptureKind::KeepMine => format!("Keep {machine}'s"),
        },
        lines,
        confirm,
        scroll: 0,
    }
}

/// What keeping this machine's version does elsewhere: the other machine gets it on its next
/// apply, or, for a file this removes from the data repo, deletes it.
fn keep_mine_effect(view: &CaptureView, machine: &str) -> String {
    let others = view
        .items
        .iter()
        .find_map(|entry| entry.file.changed_by.clone());
    let (kept, removed): (Vec<_>, Vec<_>) = view.items.iter().partition(|entry| !entry.deletes);
    let mut text = "Nothing here changes.".to_string();
    let (who, their) = match &others {
        Some(other) => (other.clone(), "its"),
        None => ("Other machines".to_string(), "their"),
    };
    if !kept.is_empty() {
        let gets = if others.is_some() { "gets" } else { "get" };
        text.push_str(&format!(
            " {who} {gets} {machine}'s version on {their} next apply."
        ));
    }
    if !removed.is_empty() {
        let it = if removed.len() == 1 { "it" } else { "them" };
        let deletes = if others.is_some() {
            "deletes"
        } else {
            "delete"
        };
        let who = if kept.is_empty() {
            who
        } else {
            who.to_lowercase()
        };
        let lead = if kept.is_empty() { " " } else { " And " };
        text.push_str(&format!(
            "{lead}{who} {deletes} {it} on {their} next apply, as deleted on {machine}."
        ));
    }
    text
}

/// A file a capture writes: what happens to it, then its diff.
fn capture_entry(p: &Palette, entry: &CaptureEntry, machine: &str) -> Vec<PaneLine> {
    let file = &entry.file;
    let mut note = match (entry.action, &file.state) {
        (Action::Track, _) => "new".to_string(),
        (Action::CaptureDeletion, _) => "deleted here; removes it from the data repo".into(),
        (Action::KeepLive, State::DeletedThere) => format!(
            "deleted {}; puts {machine}'s copy back in the data repo",
            on(file)
        ),
        (Action::KeepLive, State::MissingHere) => {
            format!("new {}; removes it from the data repo", on(file))
        }
        (Action::KeepLive, _) => {
            format!("keeps {machine}'s version over the change {}", on(file))
        }
        (_, State::ChangedHere { mode_only: true }) => "mode changed here".into(),
        _ => "changed here".into(),
    };
    for warning in &entry.warnings {
        match warning {
            Warning::Large { bytes } => {
                note.push_str(&format!(", large ({} KiB)", bytes.div_ceil(1024)));
            }
            Warning::Binary => note.push_str(", binary"),
        }
    }
    let mut lines = vec![item(p, file, note)];
    lines.extend(diff(p, &entry.diff));
    lines
}

/// This machine's name and the data repo as the config names it, for plans that mention them.
pub(crate) struct Here<'a> {
    pub machine: &'a str,
    pub repo: &'a str,
}

/// The tree's choices: what's tracked, captured and ignored, the `dotlens.toml` change, and
/// the one commit.
pub(crate) fn choices(
    p: &Palette,
    view: &CaptureView,
    (tracks, wholes): (&[HomePath], &[HomePath]),
    warnings: &[TrackWarning],
    chosen: usize,
    capture_on_track: bool,
    here: Here,
) -> Plan {
    let Here { machine, repo } = here;
    let mut lines = Vec::new();
    let heading = |text: &str| prose(Line::styled(text.to_string(), bold().fg(p.capture)));
    let tracking = !tracks.is_empty() || !wholes.is_empty();
    if tracking {
        lines.push(heading("Track:"));
        lines.extend(tracks.iter().map(|path| cut(format!("  {path}"))));
        lines.extend(
            wholes
                .iter()
                .map(|path| cut(format!("  {path} (all of it)"))),
        );
        if !capture_on_track {
            lines.push(prose(Line::styled(
                "capture_on_track = false: their files wait in Capture; capture them from there.",
                fg(p.muted),
            )));
        }
        lines.push(blank());
    }
    if !view.untracks.is_empty() {
        lines.push(heading(
            "Stop tracking (the files stay, here and on other machines; dotlens stops syncing them):",
        ));
        for untrack in &view.untracks {
            let mut spans = vec![Span::raw(format!("  {}", untrack.path))];
            if !untrack.removed.is_empty() {
                spans.push(Span::styled(
                    format!(
                        "  removes {} from the data repo",
                        count(untrack.removed.len(), "file")
                    ),
                    fg(p.gone),
                ));
            }
            lines.push(cut(Line::from(spans)));
        }
        lines.push(blank());
    }
    if !view.items.is_empty() {
        lines.push(heading(if !tracking && view.ignores.is_empty() {
            "Capture:"
        } else {
            "Capture, in the same commit:"
        }));
        lines.push(blank());
        for entry in &view.items {
            lines.extend(capture_entry(p, entry, machine));
        }
    }
    if !view.ignores.is_empty() {
        lines.push(heading("Ignore on every machine:"));
        for ignore in &view.ignores {
            let mut spans = vec![Span::raw(format!("  {}", ignore.path))];
            if !ignore.removed.is_empty() {
                spans.push(Span::styled(
                    format!(
                        "  removes {} from the data repo",
                        count(ignore.removed.len(), "file")
                    ),
                    fg(p.gone),
                ));
            }
            lines.push(cut(Line::from(spans)));
        }
        lines.push(blank());
    }
    for warning in warnings {
        lines.push(prose(Line::styled(track_warning(warning), fg(p.conflict))));
        lines.push(blank());
    }
    if let Some(manifest) = &view.manifest {
        lines.push(heading("In the data repo's dotlens.toml:"));
        lines.extend(diff_lines(p, manifest, "    "));
        // The syntax note, only when a pattern it explains was added.
        let patterns = manifest
            .hunks
            .iter()
            .flat_map(|hunk| &hunk.lines)
            .any(|line| {
                line.kind == LineKind::Added
                    && (line.text.contains("\"!") || line.text.contains("\"/"))
            });
        if patterns {
            lines.push(prose(Line::styled(
                "! makes an exception · a leading / means at the folder's top",
                fg(p.muted),
            )));
        }
        lines.push(blank());
    }
    if !view.left_out.is_empty() {
        lines.extend(left_out(p, "Left out:", &view.left_out, repo));
    }
    let removes = view
        .ignores
        .iter()
        .chain(&view.untracks)
        .any(|ignore| !ignore.removed.is_empty());
    // Everything was left out of a folder tracked already.
    let commits = !view.items.is_empty() || view.manifest.is_some() || removes;
    if commits {
        lines.push(commit(p, &view.message));
    }
    Plan {
        title: "Save choices".into(),
        lines,
        confirm: commits
            .then(|| Confirm::apply(format!("save {}", count(chosen, "choice")), removes)),
        scroll: 0,
    }
}

/// Files rarely meant as config that tracking `path` takes: "~/.dots holds a backup copy:
/// rc.toml.orig. It's tracked with the rest unless you ignore it."
fn hidden_names(path: &HomePath, files: &[(HomePath, &'static str)]) -> String {
    let below = |file: &HomePath| {
        file.relative()
            .strip_prefix(path.relative())
            .map_or(file.relative(), |rest| rest.trim_start_matches('/'))
            .to_string()
    };
    match files {
        [(file, what)] => format!(
            "{path} holds a {what}: {}. It's tracked with the rest unless you ignore it.",
            below(file)
        ),
        files => {
            let names: Vec<String> = files
                .iter()
                .map(|(file, what)| format!("{} ({what})", below(file)))
                .collect();
            format!(
                "{path} holds {} files rarely meant as config: {}. They're tracked with the rest unless you ignore them.",
                files.len(),
                names.join(", ")
            )
        }
    }
}

/// A track's warning, as the CLI words it.
fn track_warning(warning: &TrackWarning) -> String {
    match warning {
        TrackWarning::MixedFile {
            path,
            holds,
            safe_setup,
        } => format!("{path} can hold {holds}; {safe_setup}."),
        TrackWarning::LinkOutsideHome { path, target } => format!(
            "{path} links to {target}, outside home; it may not mean the same on another machine."
        ),
        TrackWarning::HiddenNames { path, files } => hidden_names(path, files),
        TrackWarning::Scripts { path, scripts } => {
            let names: Vec<String> = scripts.iter().map(|script| script.to_string()).collect();
            format!(
                "{path} holds {}: {}. Scripts sync as they are to every machine that uses this profile. Read them first.",
                count(scripts.len(), "script"),
                names.join(", ")
            )
        }
    }
}

/// The confirm label for `n` files of which `deletes` delete: "apply 2 files", "apply 2 ·
/// delete 1", "delete ~/.npmrc", "delete 2 files". `where_` follows a deletion-only label.
fn labels(
    n: usize,
    deletes: usize,
    verb: &str,
    where_: &str,
    only: impl Fn() -> Option<String>,
) -> String {
    let where_ = if where_.is_empty() {
        String::new()
    } else {
        format!(" {where_}")
    };
    match (n - deletes, deletes) {
        (kept, 0) => format!("{verb} {}", count(kept, "file")),
        (0, 1) => format!("delete {}{where_}", only().unwrap_or_default()),
        (0, d) => format!("delete {}{where_}", count(d, "file")),
        (kept, d) => format!("{verb} {kept} · delete {d}"),
    }
}

fn commit(p: &Palette, message: &str) -> PaneLine {
    let subject = message.lines().next().unwrap_or_default().to_string();
    prose(Line::from(vec![
        Span::styled("One commit: ", fg(p.muted)),
        Span::raw(subject),
    ]))
}

/// Files a capture leaves out, and how to let each in, under `title`.
fn left_out(p: &Palette, title: &str, left_out: &[LeftOutEntry], repo: &str) -> Vec<PaneLine> {
    let mut lines = vec![prose(Line::styled(title.to_string(), bold().fg(p.gone)))];
    for entry in left_out {
        let path = &entry.file.path;
        match &entry.reason {
            LeftOutReason::Secrets { findings } => {
                for (finding, allow) in findings.iter().zip(&entry.allow) {
                    lines.push(prose(Line::from(vec![
                        Span::styled(format!("  {path}"), bold()),
                        Span::styled(
                            format!(
                                ", line {}, looks like a secret ({}):",
                                finding.line, finding.rule
                            ),
                            fg(p.gone),
                        ),
                    ])));
                    lines.push(cut(Line::styled(
                        format!("    {}", finding.masked.trim()),
                        fg(p.muted),
                    )));
                    lines.push(prose(Line::styled(
                        format!("    If it isn't one, allow it in {repo}/dotlens.toml:"),
                        fg(p.muted),
                    )));
                    for snippet in [
                        "[[secrets.allow]]".to_string(),
                        format!("file = \"{}\"", allow.file),
                        format!("rule = \"{}\"", allow.rule),
                        format!("fingerprint = \"{}\"", allow.fingerprint),
                    ] {
                        lines.push(cut(Line::styled(format!("    {snippet}"), fg(p.hunk))));
                    }
                }
            }
            LeftOutReason::RepoLink { repo } => {
                lines.push(prose(Line::from(vec![
                    Span::styled(format!("  {path}"), bold()),
                    Span::styled(
                        format!(": a link into {repo}, another git repo."),
                        fg(p.muted),
                    ),
                ])));
                lines.push(prose(Line::styled(
                    format!("    dotlens track {path} replaces the link with a real copy, and captures it."),
                    fg(p.muted),
                )));
            }
            LeftOutReason::TooLarge { bytes, limit } => lines.push(prose(Line::from(vec![
                Span::styled(format!("  {path}"), bold()),
                Span::styled(
                    format!(
                        ": {} KiB, over the {} KiB limit; raise max_file_kib under [limits] in dotlens.toml to capture it",
                        bytes.div_ceil(1024),
                        limit / 1024
                    ),
                    fg(p.muted),
                ),
            ]))),
            LeftOutReason::Mode { why } => lines.push(prose(Line::from(vec![
                Span::styled(format!("  {path}"), bold()),
                Span::styled(format!(": {why}"), fg(p.muted)),
            ]))),
        }
    }
    lines.push(blank());
    lines
}

pub(crate) fn apply(p: &Palette, view: &RestoreView, repo: &str) -> Plan {
    // A file new here has nothing to back up.
    let heading = if view.items.iter().all(|entry| entry.file.live.is_none()) {
        "Write onto this machine:"
    } else {
        "Write onto this machine, after a backup:"
    };
    let mut lines = Vec::new();
    if !view.items.is_empty() {
        lines.extend([prose(Line::styled(heading, bold().fg(p.restore))), blank()]);
    }
    for entry in &view.items {
        let file = &entry.file;
        let note = match (entry.action, &file.state) {
            (Action::DeleteHere, _) => format!("deleted {}; deletes it here", on(file)),
            (Action::TakeSnapshot, _) => format!("takes {}", version(file)),
            (_, State::MissingHere) => format!("new {}; nothing here to back up", on(file)),
            (_, State::DeletedHere) => "deleted here; brings it back".into(),
            (_, State::ChangedThere { mode_only: true }) => format!("mode changed {}", on(file)),
            _ => format!("changed {}", on(file)),
        };
        lines.push(item(p, file, note));
        lines.extend(diff(p, &entry.diff));
    }
    if !view.left_out.is_empty() {
        lines.extend(left_out(p, "Left out:", &view.left_out, repo));
    }
    while lines.last() == Some(&blank()) {
        lines.pop();
    }
    let n = view.items.len();
    let deletes = view.items.iter().filter(|entry| entry.deletes).count();
    Plan {
        title: "Apply".into(),
        lines,
        confirm: (n > 0).then(|| {
            Confirm::apply(
                labels(n, deletes, "apply", "", || {
                    view.items
                        .iter()
                        .find(|entry| entry.deletes)
                        .map(|entry| entry.file.path.to_string())
                }),
                deletes > 0,
            )
        }),
        scroll: 0,
    }
}

/// The merge plan: for each file what lands here and what the other machines get, the lines
/// that don't survive, and the one commit.
pub(crate) fn merge(
    p: &Palette,
    view: &MergeView,
    machine: &str,
    lost_base: bool,
    repo: &str,
) -> Plan {
    let mut lines = Vec::new();
    if lost_base {
        lines.extend([
            prose(Line::styled(
                "The version both machines last agreed on is gone from the data repo (its history was rewritten), so git compared only the two versions. Check the result.",
                fg(p.muted),
            )),
            blank(),
        ]);
    }
    let heading = if view.message.is_some() {
        "Write the merged file here, after a backup, and capture it in one commit:"
    } else {
        "Write the merged file here, after a backup:"
    };
    lines.extend([prose(Line::styled(heading, bold().fg(p.conflict))), blank()]);
    for entry in &view.items {
        let file = &entry.file;
        let other = file.changed_by.as_deref().unwrap_or("the data repo");
        lines.push(cut(Line::styled(format!("  {}", file.path), bold())));
        lines.push(cut(Line::styled(
            format!("    {machine}'s file → merged: what lands here"),
            fg(p.capture),
        )));
        lines.extend(diff(p, &entry.here));
        lines.push(cut(Line::styled(
            format!("    {other}'s version → merged: what {other} gets"),
            fg(p.restore),
        )));
        lines.extend(diff(p, &entry.there));
        for (who, dropped) in [
            (machine, &entry.dropped_here),
            (other, &entry.dropped_there),
        ] {
            if dropped.is_empty() {
                continue;
            }
            lines.push(prose(Line::styled(
                format!("    Lines {who} added that the result doesn't keep:"),
                bold().fg(p.gone),
            )));
            lines.extend(
                dropped
                    .iter()
                    .map(|line| cut(Line::styled(format!("      {line}"), fg(p.gone)))),
            );
            lines.push(blank());
        }
    }
    if let Some(manifest) = &view.manifest {
        lines.push(prose(Line::styled(
            "In the data repo's dotlens.toml:",
            bold().fg(p.capture),
        )));
        lines.extend(diff(p, manifest));
    }
    if !view.left_out.is_empty() {
        lines.extend(left_out(
            p,
            "Written here but not captured; it waits in Capture:",
            &view.left_out,
            repo,
        ));
    }
    if let Some(message) = &view.message {
        lines.push(commit(p, message));
    }
    while lines.last() == Some(&blank()) {
        lines.pop();
    }
    let title = match view.items.as_slice() {
        [one] => format!("Merge {}", one.file.path),
        all => format!("Merge {}", count(all.len(), "file")),
    };
    let label = if view.message.is_some() {
        "write here and capture"
    } else {
        "write here"
    };
    Plan {
        title,
        lines,
        confirm: (!view.items.is_empty()).then(|| Confirm::apply(label.into(), false)),
        scroll: 0,
    }
}

/// Git couldn't merge on its own: the question before the merge tool takes the terminal.
pub(crate) fn ask_tool(
    p: &Palette,
    path: &HomePath,
    tool: Option<&str>,
    repo_path: String,
    banner: String,
) -> Plan {
    let open = match tool {
        Some(tool) => format!("Open your merge tool ({tool})?"),
        None => "Open a merge tool? None is set, so git picks one from its own list (opendiff on macOS); to choose one: git config --global merge.tool <tool>.".into(),
    };
    Plan {
        title: format!("Merge {path}"),
        lines: vec![
            prose(Line::styled(
                format!(
                    "git couldn't merge {path} on its own: both machines changed the same lines."
                ),
                bold().fg(p.conflict),
            )),
            blank(),
            prose(open),
            prose(Line::styled(
                "Nothing is written until you confirm the result.",
                fg(p.muted),
            )),
            blank(),
            prose(Line::styled(banner.clone(), fg(p.muted))),
        ],
        confirm: Some(Confirm {
            label: "open the merge tool".into(),
            danger: false,
            then: Then::Ask(Request::MergeTool { repo_path, banner }),
        }),
        scroll: 0,
    }
}

/// "apply" or "merge".
pub(crate) fn kind_word(kind: BackupKind) -> &'static str {
    match kind {
        BackupKind::Restore => "apply",
        BackupKind::Merge => "merge",
        BackupKind::Track => "track",
    }
}

/// What undoing a backup puts back, and where the data repo moved on since.
pub(crate) fn undo(p: &Palette, view: &UndoView, at: &str, machine: &str) -> Plan {
    let what = kind_word(view.kind);
    let mut lines = Vec::new();
    if view.items.is_empty() {
        lines.push(prose(Line::styled(
            format!("Nothing to undo: what the {what} at {at} wrote is already gone."),
            fg(p.muted),
        )));
    } else {
        lines.extend([
            prose(Line::styled(
                format!("Put back what the {what} at {at} replaced here:"),
                bold().fg(p.restore),
            )),
            blank(),
        ]);
    }
    for entry in &view.items {
        let note = if entry.copies > 0 {
            format!(
                "puts the link back; removes the real copy ({})",
                count(entry.copies, "file")
            )
        } else if entry.deletes {
            format!("didn't exist before the {what}; removes it")
        } else {
            format!("the version from before the {what}")
        };
        lines.push(cut(Line::from(vec![
            Span::styled(format!("  {}", entry.path), bold()),
            Span::styled(format!("  {note}"), fg(p.muted)),
        ])));
        lines.extend(diff_lines(p, &entry.diff, "    "));
        if let Some(since) = &entry.since {
            let who = match since.machine.as_deref() {
                Some(m) if m == machine => "captured here".to_string(),
                Some(m) => format!("from {m}"),
                None => format!("commit {}", &since.commit[..since.commit.len().min(7)]),
            };
            let pushed = if since.pushed {
                "pushed"
            } else {
                "not pushed yet"
            };
            lines.push(prose(Line::styled(
                format!(
                    "    The data repo has a newer version since the {what} ({who}, {pushed}); after this, this machine differs from it."
                ),
                bold().fg(p.capture),
            )));
        }
        lines.push(blank());
    }
    while lines.last() == Some(&blank()) {
        lines.pop();
    }
    let n = view.items.len();
    let deletes = view.items.iter().filter(|entry| entry.deletes).count();
    Plan {
        title: match view.kind {
            BackupKind::Track => "Undo a track".into(),
            BackupKind::Restore => "Undo an apply".into(),
            BackupKind::Merge => "Undo a merge".into(),
        },
        lines,
        confirm: (n > 0).then(|| {
            Confirm::apply(
                labels(n, deletes, "put back", "", || {
                    view.items
                        .iter()
                        .find(|entry| entry.deletes)
                        .map(|entry| entry.path.to_string())
                }),
                deletes > 0,
            )
        }),
        scroll: 0,
    }
}

/// Asked before quitting with choices not saved.
/// Asked before quitting: what isn't saved or pushed. `esc` again quits.
pub(crate) fn quit(p: &Palette, unsaved: usize, ahead: usize) -> Plan {
    let mut lines = Vec::new();
    if unsaved > 0 {
        lines.push(prose(Line::styled(
            format!("{} would be lost.", unsaved_choices(unsaved)),
            bold().fg(p.capture),
        )));
    }
    if ahead > 0 {
        let (commits, it) = if ahead == 1 {
            ("1 commit isn't".to_string(), "it")
        } else {
            (format!("{ahead} commits aren't"), "them")
        };
        lines.push(prose(format!(
            "{commits} pushed yet: other machines won't see {it} until you push."
        )));
    }
    if lines.is_empty() {
        lines.push(prose("Nothing unsaved, nothing to push."));
    }
    lines.push(blank());
    lines.push(prose(Line::styled(
        "esc or q again quits; enter goes back.",
        fg(p.muted),
    )));
    Plan {
        title: "Quit".into(),
        lines,
        confirm: Some(Confirm {
            label: "quit".into(),
            danger: unsaved > 0,
            then: Then::Quit,
        }),
        scroll: 0,
    }
}

/// Asked before dropping every unsaved choice.
pub(crate) fn discard(p: &Palette, unsaved: usize) -> Plan {
    drop_choices(
        p,
        "Discard choices",
        unsaved,
        "esc keeps them.",
        "discard",
        Then::DiscardChoices,
    )
}

/// Closing the tree with choices made in it.
pub(crate) fn leave_tree(p: &Palette, unsaved: usize) -> Plan {
    drop_choices(
        p,
        "Leave track more",
        unsaved,
        "esc stays in the tree and keeps them; s there reviews and saves them.",
        "discard them and leave",
        Then::LeaveTree,
    )
}

fn drop_choices(
    p: &Palette,
    title: &str,
    unsaved: usize,
    keep: &str,
    label: &str,
    then: Then,
) -> Plan {
    Plan {
        title: title.into(),
        lines: vec![
            prose(Line::styled(
                format!(
                    "{} will be dropped. Nothing is written.",
                    unsaved_choices(unsaved)
                ),
                bold().fg(p.capture),
            )),
            prose(Line::styled(keep.to_string(), fg(p.muted))),
        ],
        confirm: Some(Confirm {
            label: label.into(),
            danger: true,
            then,
        }),
        scroll: 0,
    }
}

/// "1 unsaved choice", "3 unsaved choices".
fn unsaved_choices(n: usize) -> String {
    if n == 1 {
        "1 unsaved choice".into()
    } else {
        format!("{n} unsaved choices")
    }
}

/// What push and pull plans share: commits coming in, how to name repo paths, this machine,
/// and the data repo as the config names it.
pub(crate) struct Sync<'a> {
    pub incoming: &'a [(CommitInfo, String)],
    pub shown: &'a BTreeMap<String, String>,
    pub machine: &'a str,
    pub repo: &'a str,
}

impl Sync<'_> {
    fn show(&self, path: &str) -> String {
        self.shown
            .get(path)
            .cloned()
            .unwrap_or_else(|| path.to_string())
    }

    /// Each commit with its id, subject and time, then its files.
    fn commits<'c>(
        &self,
        p: &Palette,
        commits: impl IntoIterator<Item = (&'c CommitInfo, &'c String)>,
    ) -> Vec<PaneLine> {
        let mut lines = Vec::new();
        for (commit, time) in commits {
            lines.push(cut(Line::from(vec![
                Span::styled(format!("  {}  ", short(&commit.id)), fg(p.hunk)),
                Span::raw(commit.subject.clone()),
                Span::styled(format!("  {time}"), fg(p.muted)),
            ])));
            for file in &commit.files {
                lines.push(cut(Line::styled(
                    format!("           {}", self.show(file)),
                    fg(p.muted),
                )));
            }
        }
        lines
    }

    /// Whose the incoming commits are: "laptop's", "laptop's and work's", or `None` when
    /// no commit names its machine.
    fn whose(&self) -> Option<String> {
        let mut machines: Vec<&str> = self
            .incoming
            .iter()
            .filter_map(|(commit, _)| commit.machine.as_deref())
            .collect();
        machines.sort_unstable();
        machines.dedup();
        let named: Vec<String> = machines.iter().map(|m| format!("{m}'s")).collect();
        (!named.is_empty()).then(|| named.join(" and "))
    }

    /// The rebase's confirm: "put mini's 1 commit after laptop's".
    fn rebase(&self, ahead: usize, push: bool) -> Confirm {
        Confirm {
            label: format!(
                "put {}'s {} after {}",
                self.machine,
                count(ahead, "commit"),
                self.whose().unwrap_or_else(|| "the remote's".into())
            ),
            danger: false,
            then: Then::Ask(Request::PullRebase { push }),
        }
    }
}

/// What a push sends: each commit with its time and files (as this machine's paths), the
/// secret scan, and what has to happen first: secrets out, or the remote's commits in (the
/// confirm puts this machine's after them, then plans the push again).
pub(crate) fn push(p: &Palette, sync: Sync, view: &PushView, times: &[String]) -> Plan {
    let target = format!("{}/{}", view.remote, view.branch);
    let mut lines = vec![
        prose(Line::styled(
            format!("Send {} to {target}:", sync.repo),
            bold().fg(p.focus),
        )),
        blank(),
    ];
    lines.extend(sync.commits(p, view.commits.iter().zip(times)));
    lines.push(blank());
    if view.first {
        lines.push(prose(Line::styled(
            format!(
                "This is the first push to {}. Your config will be stored there: make sure that repository is private.",
                view.remote
            ),
            bold().fg(p.capture),
        )));
        lines.push(blank());
    }
    if view.behind > 0 {
        let commits = if view.behind == 1 {
            "1 commit".to_string()
        } else {
            format!("{} commits", view.behind)
        };
        let coming = match sync.whose() {
            Some(whose) => format!(": {whose}, coming in first."),
            None => ", coming in first.".into(),
        };
        lines.push(prose(Line::styled(
            format!("{target} has {commits} this machine doesn't{coming}"),
            bold().fg(p.capture),
        )));
        lines.extend(sync.commits(p, sync.incoming.iter().map(|(c, t)| (c, t))));
        lines.push(prose(Line::styled(
            format!(
                "Enter puts {}'s {} after them (a rebase: if both machines changed the same file, it stops and changes nothing), then shows this push again.",
                sync.machine,
                if view.commits.len() == 1 { "commit" } else { "commits" }
            ),
            fg(p.muted),
        )));
        lines.push(blank());
    }
    if view.findings.is_empty() {
        lines.push(prose(Line::from(vec![
            Span::styled("Secret scan of everything outgoing: ", fg(p.muted)),
            Span::styled("no findings", fg(p.ok)),
        ])));
    } else {
        lines.push(prose(Line::styled(
            "Secrets in lines these commits add:",
            bold().fg(p.gone),
        )));
        let mut allow = BTreeSet::new();
        for found in &view.findings {
            lines.push(prose(Line::from(vec![
                Span::styled(format!("  {}  ", short(&found.commit)), fg(p.hunk)),
                Span::styled(sync.show(&found.path), bold()),
                Span::styled(
                    format!(", line {} ({}):", found.finding.line, found.finding.rule),
                    fg(p.gone),
                ),
            ])));
            lines.push(cut(Line::styled(
                format!("    {}", found.finding.masked.trim()),
                fg(p.muted),
            )));
            allow.insert((&found.path, found.finding.rule, &found.finding.fingerprint));
        }
        lines.push(blank());
        lines.push(prose(Line::styled(
            format!(
                "If it is a secret, take it out of those commits with git before pushing. If it isn't, allow it in {}/dotlens.toml:",
                sync.repo
            ),
            fg(p.muted),
        )));
        for (path, rule, fingerprint) in allow {
            for snippet in [
                "[[secrets.allow]]".to_string(),
                format!("file = \"{path}\""),
                format!("rule = \"{rule}\""),
                format!("fingerprint = \"{fingerprint}\""),
            ] {
                lines.push(cut(Line::styled(format!("    {snippet}"), fg(p.hunk))));
            }
        }
    }
    let confirm = if !view.findings.is_empty() {
        None
    } else if view.behind > 0 {
        Some(sync.rebase(view.commits.len(), true))
    } else {
        Some(Confirm::apply(
            format!("push {}", count(view.commits.len(), "commit")),
            false,
        ))
    };
    Plan {
        title: "Push".into(),
        lines,
        confirm,
        scroll: 0,
    }
}

/// A pull that can't fast-forward: both sides have commits the other doesn't. Lists what's
/// coming in; enter puts this machine's commits after them.
pub(crate) fn diverged(p: &Palette, sync: Sync, ahead: usize, behind: usize) -> Plan {
    let mut lines = vec![
        prose(Line::styled(
            format!(
                "{} and the remote have both moved on: {} here, {behind} there.",
                sync.machine,
                count(ahead, "new commit"),
            ),
            bold().fg(p.capture),
        )),
        prose(Line::styled(
            format!(
                "Enter puts {}'s {} after the remote's, as git's rebase does: your config files aren't merged, and if both machines changed the same file it stops and changes nothing.",
                sync.machine,
                if ahead == 1 { "commit" } else { "commits" }
            ),
            fg(p.muted),
        )),
        blank(),
        prose(Line::styled("Coming in:", bold())),
    ];
    lines.extend(sync.commits(p, sync.incoming.iter().map(|(c, t)| (c, t))));
    Plan {
        title: "Pull".into(),
        lines,
        confirm: Some(sync.rebase(ahead, false)),
        scroll: 0,
    }
}

/// A commit id as git shortens it.
fn short(id: &str) -> &str {
    &id[..id.len().min(7)]
}

/// An error too long for the notice line, line by line: prose wraps, a list keeps its indent.
pub(crate) fn error(p: &Palette, text: &str) -> Plan {
    let mut lines = text.lines();
    let first = lines.next().unwrap_or_default().to_string();
    let mut shown = vec![prose(Line::styled(first, bold().fg(p.error)))];
    shown.extend(lines.map(|line| prose(line.to_string())));
    Plan {
        title: "Error".into(),
        lines: shown,
        confirm: None,
        scroll: 0,
    }
}
