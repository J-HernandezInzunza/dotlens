//! The three-way compare: live on this machine, the snapshot in the data repo,
//! and the base recorded at the last sync. Pure: no I/O.

use serde::{Deserialize, Serialize};

use crate::paths::Mode;
use crate::scan::ItemKind;

/// One side of the compare: what a path holds, without its location.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum FileState {
    File {
        sha256: String,
        mode: Mode,
    },
    /// A link's hash is of its target string; links are stored as links, never followed.
    Symlink {
        sha256: String,
    },
}

impl FileState {
    /// Same kind and bytes; the mode may differ.
    pub fn same_content(&self, other: &FileState) -> bool {
        match (self, other) {
            (FileState::File { sha256: a, .. }, FileState::File { sha256: b, .. })
            | (FileState::Symlink { sha256: a }, FileState::Symlink { sha256: b }) => a == b,
            _ => false,
        }
    }
}

impl From<&ItemKind> for FileState {
    fn from(kind: &ItemKind) -> FileState {
        match kind {
            ItemKind::File { sha256, mode } => FileState::File {
                sha256: sha256.clone(),
                mode: *mode,
            },
            ItemKind::Symlink { sha256, .. } => FileState::Symlink {
                sha256: sha256.clone(),
            },
        }
    }
}

/// What this machine recorded at its last sync of a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Base<'a> {
    /// No record: never synced here, or the record is for another repo. First sync rules apply.
    Unknown,
    /// The last sync agreed the path doesn't exist (a deletion was synced).
    Missing,
    Present(&'a FileState),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum State {
    /// Live matches the snapshot. `record_base` when the base should be set to it silently:
    /// adopt on first sync, self-heal otherwise.
    Clean {
        record_base: bool,
    },
    /// No base, nothing live, a snapshot exists.
    MissingHere,
    /// No base, live exists, no snapshot: a new file in a tracked folder.
    Untracked,
    ChangedHere {
        mode_only: bool,
    },
    DeletedHere,
    ChangedThere {
        mode_only: bool,
    },
    DeletedThere,
    /// Both sides differ from the base and from each other, or there's no base and they differ.
    /// Never a suggested direction: the user always chooses.
    Conflict {
        first_sync: bool,
        mode_only: bool,
        /// Both sides are files with different bytes, so a merge tool can help.
        mergeable: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Capture,
    Restore,
    Track,
    Ignore,
    /// Record the deletion in the data repo, so other machines see it as deleted there.
    CaptureDeletion,
    /// Delete the live file, after a backup.
    DeleteHere,
    /// Keep this machine's version over the data repo's: settles a conflict, or declines a
    /// change, deletion or new file from another machine (a file missing here is removed from
    /// the repo). Other machines get this version on their next restore.
    KeepLive,
    TakeSnapshot,
    Merge,
}

impl Action {
    /// The action in words, as a frontend offers it.
    pub fn name(&self) -> &'static str {
        match self {
            Action::Capture => "capture",
            Action::Restore => "apply",
            Action::Track => "track",
            Action::Ignore => "ignore",
            Action::CaptureDeletion => "capture the deletion",
            Action::DeleteHere => "delete here",
            Action::KeepLive => "keep this machine's version",
            Action::TakeSnapshot => "take the data repo's version",
            Action::Merge => "merge",
        }
    }
}

impl State {
    /// The state in words, without naming machines (frontends that know them say more).
    pub fn name(&self) -> &'static str {
        match self {
            State::Clean { .. } => "in sync",
            State::MissingHere => "not here yet",
            State::Untracked => "new here",
            State::ChangedHere { .. } => "changed here",
            State::DeletedHere => "deleted here",
            State::ChangedThere { .. } => "changed in the data repo",
            State::DeletedThere => "deleted in the data repo",
            State::Conflict { .. } => "changed on both sides",
        }
    }

    /// What the frontend offers for this state, in order.
    pub fn actions(&self) -> &'static [Action] {
        use Action::*;
        match self {
            State::Clean { .. } => &[],
            State::MissingHere => &[Restore, KeepLive],
            State::Untracked => &[Track, Ignore],
            State::ChangedHere { .. } => &[Capture],
            State::DeletedHere => &[CaptureDeletion, Restore],
            State::ChangedThere { .. } => &[Restore, KeepLive],
            State::DeletedThere => &[DeleteHere, KeepLive],
            State::Conflict {
                mergeable: true, ..
            } => &[KeepLive, TakeSnapshot, Merge],
            State::Conflict { .. } => &[KeepLive, TakeSnapshot],
        }
    }
}

/// Classifies one path. `None` for live or snapshot means it doesn't exist on that side. Equal
/// means same kind, bytes and mode; `mode_only` flags a difference in the mode alone. A mode both
/// sides have is settled, whatever the base says, so only the contents tell who changed the file.
pub fn classify(live: Option<&FileState>, snapshot: Option<&FileState>, base: Base) -> State {
    if live == snapshot {
        let record_base = match base {
            Base::Unknown => true,
            Base::Missing => live.is_some(),
            Base::Present(base) => live != Some(base),
        };
        return State::Clean { record_base };
    }

    let base = match base {
        Base::Unknown => {
            return match (live, snapshot) {
                (Some(_), None) => State::Untracked,
                (None, _) => State::MissingHere,
                (Some(_), Some(_)) => conflict(true, live, snapshot),
            };
        }
        Base::Missing => None,
        Base::Present(base) => Some(base),
    };
    let settled = match (live, snapshot, base) {
        (
            Some(FileState::File { mode, .. }),
            Some(FileState::File { mode: there, .. }),
            Some(FileState::File { sha256, .. }),
        ) if mode == there => Some(FileState::File {
            sha256: sha256.clone(),
            mode: *mode,
        }),
        _ => None,
    };
    let base = settled.as_ref().or(base);

    match (live != base, snapshot != base) {
        (true, false) if live.is_none() => State::DeletedHere,
        (true, false) => State::ChangedHere {
            mode_only: mode_only(live, base),
        },
        (false, true) if snapshot.is_none() => State::DeletedThere,
        (false, true) => State::ChangedThere {
            mode_only: mode_only(snapshot, base),
        },
        // Both changed; neither unchanged can't happen once live != snapshot.
        _ => conflict(false, live, snapshot),
    }
}

fn conflict(first_sync: bool, live: Option<&FileState>, snapshot: Option<&FileState>) -> State {
    let mode_only = mode_only(live, snapshot);
    let both_files = matches!(
        (live, snapshot),
        (Some(FileState::File { .. }), Some(FileState::File { .. }))
    );
    State::Conflict {
        first_sync,
        mode_only,
        mergeable: both_files && !mode_only,
    }
}

/// Both exist with the same content, so only the mode can differ.
fn mode_only(a: Option<&FileState>, b: Option<&FileState>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if a.same_content(b))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn file(sha: &str, mode: u32) -> FileState {
        FileState::File {
            sha256: sha.into(),
            mode: Mode::from_bits(mode),
        }
    }

    fn side(name: &str) -> Option<FileState> {
        match name {
            "-" => None,
            "A" | "B" | "C" => Some(file(name, 0o644)),
            other => panic!("unknown side {other}"),
        }
    }

    fn state(name: &str) -> State {
        let mode_only = false;
        match name {
            "clean" => State::Clean { record_base: false },
            "clean*" => State::Clean { record_base: true },
            "missing-here" => State::MissingHere,
            "untracked" => State::Untracked,
            "changed-here" => State::ChangedHere { mode_only },
            "deleted-here" => State::DeletedHere,
            "changed-there" => State::ChangedThere { mode_only },
            "deleted-there" => State::DeletedThere,
            "conflict" | "first-conflict" | "conflict~" => State::Conflict {
                first_sync: name == "first-conflict",
                mode_only,
                // Both sides are files with different bytes.
                mergeable: name != "conflict~",
            },
            other => panic!("unknown state {other}"),
        }
    }

    /// Every live / snapshot / base combination in {missing, A, B, C}, all mode 0644.
    /// `-` is missing, `?` is no base. `clean*` records the base; `conflict~` is a conflict where
    /// one side is missing, so there's nothing to merge.
    const TABLE: &str = "
        live snap base  state
        -    -    ?     clean*
        -    A    ?     missing-here
        -    B    ?     missing-here
        -    C    ?     missing-here
        A    -    ?     untracked
        A    A    ?     clean*
        A    B    ?     first-conflict
        A    C    ?     first-conflict
        B    -    ?     untracked
        B    A    ?     first-conflict
        B    B    ?     clean*
        B    C    ?     first-conflict
        C    -    ?     untracked
        C    A    ?     first-conflict
        C    B    ?     first-conflict
        C    C    ?     clean*

        -    -    -     clean
        -    A    -     changed-there
        -    B    -     changed-there
        -    C    -     changed-there
        A    -    -     changed-here
        A    A    -     clean*
        A    B    -     conflict
        A    C    -     conflict
        B    -    -     changed-here
        B    A    -     conflict
        B    B    -     clean*
        B    C    -     conflict
        C    -    -     changed-here
        C    A    -     conflict
        C    B    -     conflict
        C    C    -     clean*

        -    -    A     clean*
        -    A    A     deleted-here
        -    B    A     conflict~
        -    C    A     conflict~
        A    -    A     deleted-there
        A    A    A     clean
        A    B    A     changed-there
        A    C    A     changed-there
        B    -    A     conflict~
        B    A    A     changed-here
        B    B    A     clean*
        B    C    A     conflict
        C    -    A     conflict~
        C    A    A     changed-here
        C    B    A     conflict
        C    C    A     clean*

        -    -    B     clean*
        -    A    B     conflict~
        -    B    B     deleted-here
        -    C    B     conflict~
        A    -    B     conflict~
        A    A    B     clean*
        A    B    B     changed-here
        A    C    B     conflict
        B    -    B     deleted-there
        B    A    B     changed-there
        B    B    B     clean
        B    C    B     changed-there
        C    -    B     conflict~
        C    A    B     conflict
        C    B    B     changed-here
        C    C    B     clean*

        -    -    C     clean*
        -    A    C     conflict~
        -    B    C     conflict~
        -    C    C     deleted-here
        A    -    C     conflict~
        A    A    C     clean*
        A    B    C     conflict
        A    C    C     changed-here
        B    -    C     conflict~
        B    A    C     conflict
        B    B    C     clean*
        B    C    C     changed-here
        C    -    C     deleted-there
        C    A    C     changed-there
        C    B    C     changed-there
        C    C    C     clean
    ";

    #[test]
    fn every_combination_matches_the_table() {
        let rows: Vec<Vec<&str>> = TABLE
            .lines()
            .map(|line| line.split_whitespace().collect::<Vec<_>>())
            .filter(|row| row.len() == 4 && row[0] != "live")
            .collect();
        assert_eq!(rows.len(), 4 * 4 * 5, "the table covers every combination");

        let mut wrong = Vec::new();
        for row in rows {
            let (live, snapshot) = (side(row[0]), side(row[1]));
            let base_state = side(row[2].replace('?', "-").as_str());
            let base = match (row[2], &base_state) {
                ("?", _) => Base::Unknown,
                (_, None) => Base::Missing,
                (_, Some(state)) => Base::Present(state),
            };
            let got = classify(live.as_ref(), snapshot.as_ref(), base);
            if got != state(row[3]) {
                wrong.push(format!("{row:?}: got {got:?}"));
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    }

    #[test]
    fn mode_only_changes_are_flagged_with_their_direction() {
        let (a644, a600, a755) = (file("A", 0o644), file("A", 0o600), file("A", 0o755));

        assert_eq!(
            classify(Some(&a600), Some(&a644), Base::Present(&a644)),
            State::ChangedHere { mode_only: true }
        );
        assert_eq!(
            classify(Some(&a644), Some(&a600), Base::Present(&a644)),
            State::ChangedThere { mode_only: true }
        );
        assert_eq!(
            classify(Some(&a600), Some(&a755), Base::Present(&a644)),
            State::Conflict {
                first_sync: false,
                mode_only: true,
                mergeable: false
            }
        );
        assert_eq!(
            classify(Some(&a600), Some(&a644), Base::Unknown),
            State::Conflict {
                first_sync: true,
                mode_only: true,
                mergeable: false
            }
        );
    }

    #[test]
    fn a_content_change_is_not_mode_only_even_when_the_mode_also_changed() {
        let (a644, b600) = (file("A", 0o644), file("B", 0o600));

        assert_eq!(
            classify(Some(&b600), Some(&a644), Base::Present(&a644)),
            State::ChangedHere { mode_only: false }
        );
    }

    // The mode came from both sides, or from an edit made on one and already in the other.
    #[test]
    fn with_the_same_mode_on_both_sides_only_the_contents_say_who_changed_it() {
        let base = file("A", 0o644);
        let compare = |live: &FileState, snapshot: &FileState| {
            classify(Some(live), Some(snapshot), Base::Present(&base))
        };
        let (a600, b600, c600) = (file("A", 0o600), file("B", 0o600), file("C", 0o600));

        assert_eq!(
            compare(&b600, &a600),
            State::ChangedHere { mode_only: false }
        );
        assert_eq!(
            compare(&a600, &b600),
            State::ChangedThere { mode_only: false }
        );
        assert_eq!(compare(&a600, &a600), State::Clean { record_base: true });
        // Contents changed on both.
        assert_eq!(
            compare(&b600, &c600),
            State::Conflict {
                first_sync: false,
                mode_only: false,
                mergeable: true
            }
        );
    }

    #[test]
    fn different_modes_on_both_sides_stay_a_conflict() {
        let base = file("A", 0o644);
        for (live, snapshot, mode_only) in [
            // Each side has its own mode, with the contents changed on one, or on neither.
            (file("B", 0o600), file("A", 0o640), false),
            (file("A", 0o600), file("B", 0o640), false),
            (file("A", 0o600), file("A", 0o640), true),
            // The mode changed on one side and the contents on the other.
            (file("A", 0o600), file("B", 0o644), false),
            (file("B", 0o644), file("A", 0o600), false),
        ] {
            assert_eq!(
                classify(Some(&live), Some(&snapshot), Base::Present(&base)),
                State::Conflict {
                    first_sync: false,
                    mode_only,
                    mergeable: !mode_only
                },
                "{live:?} {snapshot:?}"
            );
        }
    }

    #[test]
    fn a_link_and_a_file_with_the_same_hash_differ() {
        let link = FileState::Symlink { sha256: "A".into() };
        let a = file("A", 0o644);

        assert!(!link.same_content(&a));
        assert_eq!(
            classify(Some(&link), Some(&a), Base::Present(&a)),
            State::ChangedHere { mode_only: false }
        );
        assert_eq!(
            classify(Some(&link), Some(&a), Base::Unknown),
            State::Conflict {
                first_sync: true,
                mode_only: false,
                mergeable: false
            }
        );
    }

    #[test]
    fn actions_follow_the_design_table() {
        use Action::*;
        let conflict = |mergeable| State::Conflict {
            first_sync: false,
            mode_only: false,
            mergeable,
        };

        assert_eq!(State::Clean { record_base: true }.actions(), []);
        assert_eq!(State::MissingHere.actions(), [Restore, KeepLive]);
        assert_eq!(State::Untracked.actions(), [Track, Ignore]);
        assert_eq!(State::ChangedHere { mode_only: true }.actions(), [Capture]);
        assert_eq!(State::DeletedHere.actions(), [CaptureDeletion, Restore]);
        assert_eq!(
            State::ChangedThere { mode_only: false }.actions(),
            [Restore, KeepLive]
        );
        assert_eq!(State::DeletedThere.actions(), [DeleteHere, KeepLive]);
        assert_eq!(conflict(true).actions(), [KeepLive, TakeSnapshot, Merge]);
        assert_eq!(conflict(false).actions(), [KeepLive, TakeSnapshot]);
    }

    fn any_side() -> impl Strategy<Value = Option<FileState>> {
        let file = (0..3u8, prop::sample::select(vec![0o644, 0o600, 0o755]))
            .prop_map(|(sha, mode)| file(&sha.to_string(), mode));
        let link = (0..3u8).prop_map(|sha| FileState::Symlink {
            sha256: sha.to_string(),
        });
        prop::option::of(prop_oneof![file, link])
    }

    fn any_base() -> impl Strategy<Value = Option<Option<FileState>>> {
        prop::option::of(any_side())
    }

    fn base_of(base: &Option<Option<FileState>>) -> Base<'_> {
        match base {
            None => Base::Unknown,
            Some(None) => Base::Missing,
            Some(Some(state)) => Base::Present(state),
        }
    }

    proptest! {
        #[test]
        fn never_capture_without_a_base(live in any_side(), snapshot in any_side()) {
            let state = classify(live.as_ref(), snapshot.as_ref(), Base::Unknown);

            prop_assert!(!state.actions().contains(&Action::Capture), "{state:?}");
            prop_assert!(!state.actions().contains(&Action::CaptureDeletion), "{state:?}");
        }

        #[test]
        fn never_a_direction_when_both_sides_changed(
            live in any_side(), snapshot in any_side(), base in any_side()
        ) {
            // A mode both sides have is settled, so then it's the contents that count.
            let mode = |side: &Option<FileState>| match side {
                Some(FileState::File { mode, .. }) => Some(*mode),
                _ => None,
            };
            let settled = mode(&live).filter(|_| mode(&live) == mode(&snapshot));
            let changed = |side: &Option<FileState>| match (side, &base) {
                (Some(side), Some(base)) if settled.is_some() => !side.same_content(base),
                _ => *side != base,
            };
            prop_assume!(changed(&live) && changed(&snapshot) && live != snapshot);

            let state = classify(live.as_ref(), snapshot.as_ref(), base_of(&Some(base.clone())));

            prop_assert!(matches!(state, State::Conflict { .. }), "{state:?}");
            prop_assert!(!state.actions().contains(&Action::Capture));
            prop_assert!(!state.actions().contains(&Action::Restore));
        }

        #[test]
        fn clean_exactly_when_live_equals_snapshot(
            live in any_side(), snapshot in any_side(), base in any_base()
        ) {
            let state = classify(live.as_ref(), snapshot.as_ref(), base_of(&base));

            prop_assert_eq!(matches!(state, State::Clean { .. }), live == snapshot);
        }

        #[test]
        fn base_is_recorded_only_when_it_isnt_already_live(
            live in any_side(), base in any_base()
        ) {
            let state = classify(live.as_ref(), live.as_ref(), base_of(&base));

            let already = base.as_ref() == Some(&live);
            prop_assert_eq!(state, State::Clean { record_base: !already });
        }

        #[test]
        fn anything_coming_in_from_elsewhere_can_be_declined(
            live in any_side(), snapshot in any_side(), base in any_base()
        ) {
            let state = classify(live.as_ref(), snapshot.as_ref(), base_of(&base));

            let incoming = state.actions().contains(&Action::Restore)
                || state.actions().contains(&Action::DeleteHere)
                || state.actions().contains(&Action::TakeSnapshot);
            let deleted_here = state == State::DeletedHere;
            if incoming && !deleted_here {
                prop_assert!(state.actions().contains(&Action::KeepLive), "{state:?}");
            }
        }

        #[test]
        fn merge_only_between_two_files_with_different_bytes(
            live in any_side(), snapshot in any_side(), base in any_base()
        ) {
            let state = classify(live.as_ref(), snapshot.as_ref(), base_of(&base));

            if state.actions().contains(&Action::Merge) {
                let both_files = matches!(
                    (&live, &snapshot),
                    (Some(FileState::File { .. }), Some(FileState::File { .. }))
                );
                prop_assert!(both_files);
                prop_assert!(!live.unwrap().same_content(&snapshot.unwrap()));
            }
        }
    }
}
