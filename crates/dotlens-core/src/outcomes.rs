//! What saving a tree's choices does to each path it shows, before it's saved: worked out from
//! the manifest the save would write, so a mark never says more, or less, than saving does.

use serde::Serialize;

use crate::Result;
use crate::context::Context;
use crate::listing::{Membership, Node, NodeKind, NodeStatus};
use crate::paths::HomePath;
use crate::track::Track;

/// Choices waiting to be saved together, by path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathChoices {
    pub tracks: Vec<HomePath>,
    /// Folders to track all of; see [`Track::whole`].
    pub wholes: Vec<HomePath>,
    pub ignores: Vec<HomePath>,
    /// Entries, and paths inside one.
    pub untracks: Vec<HomePath>,
}

/// What saving does to a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Track,
    Ignore,
    StopTracking,
}

impl Context {
    /// What `choices` track, each in the profile of the tracked folder around it, else this
    /// machine's first.
    pub fn tracks_of(&self, choices: &PathChoices) -> Vec<Track> {
        let track = |path: &HomePath| Track::new(path.clone(), self.profile_for(path));
        let whole = |path: &HomePath| Track::whole(path.clone(), self.profile_for(path));
        let tracks = choices.tracks.iter().map(track);
        tracks.chain(choices.wholes.iter().map(whole)).collect()
    }

    /// What saving `choices` does to each of `nodes`, in their order; `None` when nothing
    /// changes for it. Reads only. Fails as saving would.
    pub fn outcomes(&self, choices: &PathChoices, nodes: &[Node]) -> Result<Vec<Option<Outcome>>> {
        let tracks = self.tracks_of(choices);
        let after = self
            .after(&tracks, &choices.ignores, &choices.untracks, false)?
            .ctx
            .lister()?;
        nodes
            .iter()
            .map(|node| {
                let is_dir = node.kind == NodeKind::Folder;
                let after = after.membership(&node.path, is_dir)?;
                let covered = tracks
                    .iter()
                    .any(|track| track.path == node.path || track.path.contains(&node.path));
                Ok(outcome(node, after, covered))
            })
            .collect()
    }
}

/// What changes for `node` when the lists do `after` with it. `covered`: it's at or under a
/// path tracked in the same save, which captures its new files.
fn outcome(node: &Node, after: Membership, covered: bool) -> Option<Outcome> {
    use Membership::{Entry, HoldsTaken, Ignored, Outside, Taken};
    let has_tracked = matches!(node.status, NodeStatus::Tracked | NodeStatus::HasTracked);
    match (node.membership, after) {
        _ if matches!(node.status, NodeStatus::LeftOut { .. }) => None,
        (_, Entry | Taken) => {
            let taken_already = matches!(node.membership, Entry | Taken);
            // Nothing is added to a folder that's empty, or tracked but for what's ignored in it.
            let folder = node.kind == NodeKind::Folder;
            let nothing_to_add =
                node.status == NodeStatus::Tracked || (folder && taken_already && !node.rest);
            let held_back = node.too_large.is_some() || node.leads_into.is_some();
            let track = !nothing_to_add && !held_back && (!taken_already || covered);
            track.then_some(Outcome::Track)
        }
        // Something in it stays; its own rows say what.
        (_, HoldsTaken) => None,
        (Entry | Taken | HoldsTaken, Ignored | Outside) if has_tracked => {
            Some(Outcome::StopTracking)
        }
        (Ignored, Ignored) | (_, Outside) => None,
        (_, Ignored) => Some(Outcome::Ignore),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::tests::Fixture;

    const MANIFEST: &str = r#"version = 1
[profiles.base]

[[entry]]
profile = "base"
target = "~/.npmrc"

[[entry]]
profile = "base"
target = "~/.tool"
ignore = ["/scratch.md"]

[[entry]]
profile = "base"
target = "~/.picked"
include = ["config", "deep/one"]
"#;

    fn home(path: &str) -> HomePath {
        HomePath::try_from(path.to_string()).unwrap()
    }

    fn fixture() -> Fixture {
        let f = Fixture::new(
            &format!("{MANIFEST}\n[limits]\nmax_file_kib = 1\n"),
            &["base"],
        );
        for path in [
            ".npmrc",
            ".tool/keys.toml",
            ".tool/themes/a",
            ".picked/config",
            ".picked/deep/one",
        ] {
            f.live(path, "x").snapshot(&format!("base/{path}"), "x");
        }
        for path in [
            ".tool/NEW.md",
            ".tool/scratch.md",
            ".picked/other",
            ".picked/deep/two",
            ".new/a",
            ".new/sub/b",
            ".new/auth.json",
            ".claude/CLAUDE.md",
            ".claude/settings.json",
            ".claude/commands/c.md",
            ".claude/other.json",
        ] {
            f.live(path, "x");
        }
        f.live(".new/huge.txt", &"a".repeat(1500));
        f
    }

    /// What saving does to everything in `dir`, by name, leaving out what doesn't change.
    fn marks(f: &Fixture, choices: &PathChoices, dir: Option<&str>) -> Vec<(String, Outcome)> {
        let ctx = Context::load(f.env.clone()).unwrap();
        let nodes = ctx.list_home(dir.map(home).as_ref()).unwrap().nodes;
        let outcomes = ctx.outcomes(choices, &nodes).unwrap();
        nodes
            .iter()
            .zip(outcomes)
            .filter_map(|(node, outcome)| {
                let name = node.path.relative().rsplit('/').next()?;
                Some((name.to_string(), outcome?))
            })
            .collect()
    }

    fn paths(list: &[&str]) -> Vec<HomePath> {
        list.iter().map(|path| home(path)).collect()
    }

    fn track(list: &[&str]) -> PathChoices {
        PathChoices {
            tracks: paths(list),
            ..PathChoices::default()
        }
    }

    fn whole(list: &[&str]) -> PathChoices {
        PathChoices {
            wholes: paths(list),
            ..PathChoices::default()
        }
    }

    fn ignore(list: &[&str]) -> PathChoices {
        PathChoices {
            ignores: paths(list),
            ..PathChoices::default()
        }
    }

    fn stop(list: &[&str]) -> PathChoices {
        PathChoices {
            untracks: paths(list),
            ..PathChoices::default()
        }
    }

    fn named(list: &[(&str, Outcome)]) -> Vec<(String, Outcome)> {
        list.iter()
            .map(|(name, outcome)| (name.to_string(), *outcome))
            .collect()
    }

    #[test]
    fn nothing_changes_without_a_choice() {
        let f = fixture();
        for dir in [None, Some("~/.tool"), Some("~/.picked"), Some("~/.claude")] {
            assert_eq!(marks(&f, &PathChoices::default(), dir), [], "{dir:?}");
        }
    }

    #[test]
    fn tracking_a_recipes_folder_marks_only_what_the_recipe_takes() {
        let f = fixture();
        let choices = track(&["~/.claude"]);
        assert_eq!(
            marks(&f, &choices, None),
            named(&[(".claude", Outcome::Track)])
        );
        assert_eq!(
            marks(&f, &choices, Some("~/.claude")),
            named(&[
                ("CLAUDE.md", Outcome::Track),
                ("settings.json", Outcome::Track)
            ])
        );
    }

    #[test]
    fn tracking_a_folder_marks_all_but_what_cant_be_tracked() {
        let f = fixture();
        assert_eq!(
            marks(&f, &track(&["~/.new"]), Some("~/.new")),
            named(&[("a", Outcome::Track), ("sub", Outcome::Track)]),
            "not the secret, nor the file too large"
        );
    }

    #[test]
    fn a_file_tracked_already_isnt_marked_with_its_folder() {
        let f = fixture();
        let choices = track(&["~/.picked/deep"]);
        assert_eq!(
            marks(&f, &choices, Some("~/.picked/deep")),
            named(&[("two", Outcome::Track)])
        );
    }

    #[test]
    fn a_file_ignored_in_a_folder_tracked_and_one_kept_in_a_folder_ignored() {
        let f = fixture();
        let choices = PathChoices {
            tracks: paths(&["~/.new"]),
            ignores: paths(&["~/.new/a"]),
            ..PathChoices::default()
        };
        assert_eq!(
            marks(&f, &choices, Some("~/.new")),
            named(&[("a", Outcome::Ignore), ("sub", Outcome::Track)])
        );
        let choices = PathChoices {
            tracks: paths(&["~/.picked/deep/two"]),
            ignores: paths(&["~/.picked/deep"]),
            ..PathChoices::default()
        };
        assert_eq!(
            marks(&f, &choices, Some("~/.picked/deep")),
            named(&[("one", Outcome::StopTracking), ("two", Outcome::Track)])
        );
    }

    #[test]
    fn an_ignored_file_can_be_tracked_and_a_new_one_ignored() {
        let f = fixture();
        assert_eq!(
            marks(&f, &track(&["~/.tool/scratch.md"]), Some("~/.tool")),
            named(&[("scratch.md", Outcome::Track)])
        );
        assert_eq!(
            marks(&f, &ignore(&["~/.tool/NEW.md"]), Some("~/.tool")),
            named(&[("NEW.md", Outcome::Ignore)])
        );
    }

    #[test]
    fn stopping_an_entry_or_a_path_in_one_marks_what_was_tracked() {
        let f = fixture();
        assert_eq!(
            marks(&f, &stop(&["~/.npmrc"]), None),
            named(&[(".npmrc", Outcome::StopTracking)])
        );
        assert_eq!(
            marks(&f, &stop(&["~/.tool"]), Some("~/.tool")),
            named(&[
                ("keys.toml", Outcome::StopTracking),
                ("themes", Outcome::StopTracking)
            ]),
            "a new file was never tracked"
        );
        assert_eq!(
            marks(&f, &stop(&["~/.picked/config"]), Some("~/.picked")),
            named(&[("config", Outcome::StopTracking)])
        );
    }

    #[test]
    fn all_of_a_folder_marks_what_isnt_tracked_yet() {
        let f = fixture();
        assert_eq!(
            marks(&f, &whole(&["~/.claude"]), Some("~/.claude")),
            named(&[
                ("CLAUDE.md", Outcome::Track),
                ("commands", Outcome::Track),
                ("other.json", Outcome::Track),
                ("settings.json", Outcome::Track)
            ])
        );
        assert_eq!(
            marks(&f, &whole(&["~/.picked"]), Some("~/.picked")),
            named(&[("deep", Outcome::Track), ("other", Outcome::Track)])
        );
        assert_eq!(
            marks(&f, &whole(&["~/.tool"]), Some("~/.tool")),
            named(&[("NEW.md", Outcome::Track)]),
            "what the user ignores stays ignored"
        );
    }

    #[test]
    fn a_folder_nothing_is_added_to_isnt_marked_with_the_one_above() {
        let f = Fixture::new(
            "version = 1\n[profiles.base]\n[[entry]]\nprofile = \"base\"\ntarget = \"~/.tool\"\nignore = [\"/sub/mine\"]\n",
            &["base"],
        );
        f.live(".tool/sub/a", "x").snapshot("base/.tool/sub/a", "x");
        f.live(".tool/sub/mine", "x").live(".tool/new", "x");
        std::fs::create_dir_all(f.env.home.join(".tool/empty")).unwrap();
        assert_eq!(
            marks(&f, &whole(&["~/.tool"]), Some("~/.tool")),
            named(&[("new", Outcome::Track)])
        );
    }

    #[test]
    fn stopping_a_folder_with_picks_marks_them() {
        let f = fixture();
        assert_eq!(
            marks(&f, &stop(&["~/.picked/deep"]), Some("~/.picked")),
            named(&[("deep", Outcome::StopTracking)])
        );
        assert_eq!(
            marks(&f, &stop(&["~/.picked/deep"]), Some("~/.picked/deep")),
            named(&[("one", Outcome::StopTracking)])
        );
    }

    #[test]
    fn every_mark_is_what_saving_does() {
        for choices in [
            PathChoices {
                tracks: paths(&["~/.claude", "~/.new", "~/.tool/scratch.md"]),
                ignores: paths(&["~/.new/a", "~/.tool/NEW.md"]),
                untracks: paths(&["~/.npmrc", "~/.tool/keys.toml", "~/.picked/config"]),
                ..PathChoices::default()
            },
            whole(&["~/.claude", "~/.tool", "~/.picked"]),
            whole(&["~/.picked/deep"]),
            PathChoices {
                wholes: paths(&["~/.claude", "~/.picked"]),
                ignores: paths(&["~/.claude/other.json"]),
                untracks: paths(&["~/.picked/deep"]),
                ..PathChoices::default()
            },
        ] {
            each_mark_is_what_saving_does(&choices);
        }
    }

    fn each_mark_is_what_saving_does(choices: &PathChoices) {
        let f = fixture();
        let mut ctx = Context::load(f.env.clone()).unwrap();
        let listed = |ctx: &Context| {
            let mut nodes = Vec::new();
            for dir in [None, Some("~/.claude"), Some("~/.new"), Some("~/.new/sub")] {
                nodes.extend(ctx.list_home(dir.map(home).as_ref()).unwrap().nodes);
            }
            for dir in ["~/.tool", "~/.tool/themes", "~/.picked", "~/.picked/deep"] {
                nodes.extend(ctx.list_home(Some(&home(dir))).unwrap().nodes);
            }
            nodes.retain(|node| node.kind == NodeKind::File);
            nodes
        };
        let before = listed(&ctx);
        let outcomes = ctx.outcomes(choices, &before).unwrap();

        let tracks = ctx.tracks_of(choices);
        let planned = ctx
            .plan_choices(&tracks, &[], &choices.ignores, &choices.untracks)
            .unwrap();
        ctx.apply_capture(planned.plan).unwrap();

        let after = listed(&ctx);
        assert_eq!(before.len(), after.len());
        for ((was, now), outcome) in before.iter().zip(&after).zip(outcomes) {
            let changed = was.status != now.status;
            let path = &was.path;
            match outcome {
                None => assert!(!changed, "{path}: {:?}, unmarked", now.status),
                Some(Outcome::Track) => assert_eq!(now.status, NodeStatus::Tracked, "{path}"),
                Some(Outcome::Ignore) => assert_eq!(now.status, NodeStatus::Ignored, "{path}"),
                Some(Outcome::StopTracking) => assert!(
                    was.status == NodeStatus::Tracked && changed,
                    "{path}: {:?}",
                    now.status
                ),
            }
        }
    }
}
