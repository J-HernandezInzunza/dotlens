//! Track and Ignore: add entries to `dotlens.toml`, grow an entry's ignore list,
//! and offer newer built-in recipes. Each change is edited into the manifest in place and
//! committed with a `Machine:` trailer, like a capture.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::commit::Change;
use crate::context::Context;
use crate::manifest::{
    Entry, MANIFEST_FILE, Manifest, RecipePin, edited, entry_table, push_entry, set_list,
};
use crate::paths::{HomePath, ProfileName};
use crate::recipes::{Recipe, mixed_files, recipe_for};
use crate::rules::Rules;
use crate::scan::{ItemKind, scan};
use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackOutcome {
    pub entry: Entry,
    pub commit: String,
    pub warnings: Vec<TrackWarning>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackWarning {
    /// A file that holds config and secrets together; the secret scan guards every capture, but
    /// the safe setup keeps the secret out of the file.
    MixedFile {
        path: HomePath,
        holds: &'static str,
        safe_setup: &'static str,
    },
    /// A tracked link that points outside home won't mean the same thing on another machine
    ///.
    LinkOutsideHome { path: HomePath, target: String },
}

/// A built-in recipe newer than the one pinned in an entry. Nothing changes until it's
/// accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipeOffer {
    pub profile: ProfileName,
    pub target: HomePath,
    pub recipe: String,
    pub from: u32,
    pub to: u32,
    pub add_include: Vec<String>,
    pub remove_include: Vec<String>,
    pub add_ignore: Vec<String>,
    pub remove_ignore: Vec<String>,
    /// The newer recipe's full lists, written on accept.
    include: Vec<String>,
    ignore: Vec<String>,
}

impl Context {
    /// Adds `target` to `profile` in the manifest and commits it. A folder with a built-in
    /// recipe gets the recipe's lists pinned. Refuses, changing nothing, when the built-in
    /// lists deny the whole target, it doesn't exist here, this machine doesn't use `profile`,
    /// or the entry would duplicate, nest in, or overlap another.
    pub fn track(&mut self, target: &HomePath, profile: &ProfileName) -> Result<TrackOutcome> {
        if !self.config.profiles.contains(profile) {
            return Err(Error::ProfileNotChosen(profile.clone()));
        }
        let live = target.under(&self.env.home);
        let metadata = match fs::symlink_metadata(&live) {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Err(Error::TargetMissing(target.clone()));
            }
            Err(source) => return Err(Error::Read { path: live, source }),
        };
        let is_dir = metadata.is_dir();
        let recipe = recipe_for(target).filter(|_| is_dir);
        let entry = Entry {
            profile: profile.clone(),
            target: target.clone(),
            target_linux: recipe
                .and_then(|r| r.target_linux.as_ref())
                .and_then(|linux| HomePath::try_from(format!("~/{linux}")).ok()),
            recipe: recipe.map(|r| RecipePin {
                name: r.name.clone(),
                version: r.version,
            }),
            include: recipe.map(|r| r.include.clone()).unwrap_or_default(),
            ignore: recipe.map(|r| r.ignore.clone()).unwrap_or_default(),
        };

        let rules = Rules::for_entry(&entry, &self.env.home, is_dir)?;
        if rules.excludes(&live, is_dir) {
            return Err(Error::TargetDenied(target.clone()));
        }
        let mut manifest = self.manifest.clone();
        manifest.entries.push(entry.clone());
        let problems = manifest.problems();
        if !problems.is_empty() {
            return Err(Error::InvalidManifest {
                path: Manifest::path(&self.repo),
                problems,
            });
        }
        self.config.check_profiles(&manifest, &self.env)?;

        let warnings = self.track_warnings(&entry, &rules)?;
        let text = edited(&self.repo, |doc| push_entry(doc, &entry))?;
        let commit = self.commit_manifest(&text, &format!("Track {target} in {profile}"))?;
        Ok(TrackOutcome {
            entry,
            commit,
            warnings,
        })
    }

    /// Leaves `path` out of the tracked folder it's in, from now on, and commits that.
    pub fn ignore(&mut self, path: &HomePath) -> Result<String> {
        let entry = self
            .manifest
            .entries
            .iter()
            .filter(|entry| self.config.profiles.contains(&entry.profile))
            .find(|entry| entry.target.contains(path))
            .ok_or_else(|| Error::NotInTrackedFolder(path.clone()))?
            .clone();
        let inside = &path.relative()[entry.target.relative().len() + 1..];
        let is_dir = fs::metadata(path.under(&self.env.home)).is_ok_and(|m| m.is_dir());
        let pattern = format!("/{inside}{}", if is_dir { "/" } else { "" });
        if entry.ignore.contains(&pattern) {
            return self.head();
        }

        let mut ignore = entry.ignore.clone();
        ignore.push(pattern);
        let text = edited(&self.repo, |doc| {
            let table = entry_table(doc, &entry.profile, &entry.target)?;
            set_list(table, "ignore", &ignore);
            Ok(())
        })?;
        self.commit_manifest(&text, &format!("Ignore {path}"))
    }

    /// Entries whose pinned recipe has a newer built-in version.
    pub fn recipe_offers(&self) -> Vec<RecipeOffer> {
        self.recipe_offers_from(crate::recipes::recipes())
    }

    pub(crate) fn recipe_offers_from(&self, recipes: &[Recipe]) -> Vec<RecipeOffer> {
        let mut offers = Vec::new();
        let entries = self
            .manifest
            .entries
            .iter()
            .filter(|entry| self.config.profiles.contains(&entry.profile));
        for entry in entries {
            let Some(pin) = &entry.recipe else { continue };
            let Some(recipe) = recipes.iter().find(|r| r.name == pin.name) else {
                continue;
            };
            if recipe.version <= pin.version {
                continue;
            }
            let include = recipe.include.clone();
            let ignore = recipe.ignore.clone();
            offers.push(RecipeOffer {
                profile: entry.profile.clone(),
                target: entry.target.clone(),
                recipe: recipe.name.clone(),
                from: pin.version,
                to: recipe.version,
                add_include: missing_from(&include, &entry.include),
                remove_include: missing_from(&entry.include, &include),
                add_ignore: missing_from(&ignore, &entry.ignore),
                remove_ignore: missing_from(&entry.ignore, &ignore),
                include,
                ignore,
            });
        }
        offers
    }

    /// Writes the offer's lists and version into its entry and commits that.
    pub fn accept_recipe_offer(&mut self, offer: &RecipeOffer) -> Result<String> {
        let text = edited(&self.repo, |doc| {
            let table = entry_table(doc, &offer.profile, &offer.target)?;
            set_list(table, "include", &offer.include);
            set_list(table, "ignore", &offer.ignore);
            let mut recipe = toml_edit::InlineTable::new();
            recipe.insert("name", offer.recipe.as_str().into());
            recipe.insert("version", i64::from(offer.to).into());
            table["recipe"] = toml_edit::value(recipe);
            Ok(())
        })?;
        let subject = format!(
            "Update the {} recipe to version {} for {}",
            offer.recipe, offer.to, offer.target
        );
        self.commit_manifest(&text, &subject)
    }

    /// Mixed config-and-secret files the entry would track, and links in it that point
    /// outside home.
    fn track_warnings(&self, entry: &Entry, rules: &Rules) -> Result<Vec<TrackWarning>> {
        let home = &self.env.home;
        let mut warnings = Vec::new();
        for mixed in mixed_files() {
            let folder = mixed.path.ends_with('/');
            let Ok(path) = HomePath::try_from(format!("~/{}", mixed.path.trim_end_matches('/')))
            else {
                continue;
            };
            let live = path.under(home);
            let tracked = path == entry.target
                || (folder && path.contains(&entry.target))
                || (entry.target.contains(&path)
                    && live.exists()
                    && !rules.excludes(&live, folder)
                    && (folder || rules.includes(&live)));
            if tracked {
                warnings.push(TrackWarning::MixedFile {
                    path,
                    holds: &mixed.holds,
                    safe_setup: &mixed.safe_setup,
                });
            }
        }
        for item in scan(entry, home)?.items {
            let ItemKind::Symlink { target, .. } = &item.kind else {
                continue;
            };
            let link = item.path.under(home);
            let resolved = link.parent().unwrap_or(home).join(target);
            if !lexically_normal(&resolved).starts_with(home) {
                warnings.push(TrackWarning::LinkOutsideHome {
                    path: item.path,
                    target: target.clone(),
                });
            }
        }
        Ok(warnings)
    }

    /// Commits a manifest change with a `Machine:` trailer, under the state lock.
    fn commit_manifest(&mut self, text: &str, subject: &str) -> Result<String> {
        let txn = self.begin(None)?;
        self.check_repo_ready(&[MANIFEST_FILE])?;
        let message = format!("{subject}\n\nMachine: {}\n", &*self.config.machine);
        let changes = [(MANIFEST_FILE, Change::Manifest(text))];
        let commit = self.commit_changes(&changes, &message, &|_| Ok(()))?;
        self.finish(txn)?;
        Ok(commit)
    }
}

/// Items of `list` not in `other`, in `list`'s order.
fn missing_from(list: &[String], other: &[String]) -> Vec<String> {
    list.iter()
        .filter(|item| !other.contains(item))
        .cloned()
        .collect()
}

/// `path` with `.` and `..` resolved without touching the file system.
fn lexically_normal(path: &Path) -> PathBuf {
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                normal.pop();
            }
            Component::CurDir => {}
            other => normal.push(other),
        }
    }
    normal
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::compare::State;
    use crate::context::tests::{Fixture, write};
    use crate::git::tests::git;

    const MANIFEST: &str = r#"version = 1

# Two machines' worth of profiles.
[profiles.base]
[profiles.work]

[[entry]]
profile = "base"
target = "~/.config/app"
"#;

    fn setup() -> Fixture {
        Fixture::new(MANIFEST, &["base"])
    }

    fn home(path: &str) -> HomePath {
        HomePath::try_from(path.to_string()).unwrap()
    }

    fn profile(name: &str) -> ProfileName {
        ProfileName::try_from(name.to_string()).unwrap()
    }

    fn ctx(f: &Fixture) -> Context {
        Context::load(f.env.clone()).unwrap()
    }

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(ToString::to_string).collect()
    }

    fn manifest_text(f: &Fixture) -> String {
        fs::read_to_string(f.repo.join("dotlens.toml")).unwrap()
    }

    #[test]
    fn tracking_a_recipe_folder_pins_the_recipe_and_commits() {
        let f = setup();
        f.live(".pi/agent/settings.json", "{}")
            .live(".pi/agent/sessions/one.jsonl", "chat")
            .live(".pi/agent/unknown.txt", "x");

        let outcome = ctx(&f)
            .track(&home("~/.pi/agent"), &profile("base"))
            .unwrap();

        let pi = crate::recipes::recipe_for(&home("~/.pi/agent")).unwrap();
        assert_eq!(
            outcome.entry.recipe,
            Some(RecipePin {
                name: "pi".into(),
                version: pi.version
            })
        );
        assert_eq!(outcome.entry.include, pi.include);
        assert_eq!(outcome.entry.ignore, pi.ignore);
        let manifest = Manifest::load(&f.repo).unwrap();
        assert_eq!(manifest.entries.last(), Some(&outcome.entry));
        assert!(manifest_text(&f).contains("# Two machines' worth of profiles."));
        assert_eq!(outcome.commit, git(&f.repo, &["rev-parse", "HEAD"]).trim());
        let message = git(&f.repo, &["log", "-1", "--format=%B"]);
        assert!(
            message.starts_with("Track ~/.pi/agent in base"),
            "{message}"
        );
        assert!(message.contains("Machine: test-mac"), "{message}");
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
        let status = f.status();
        assert_eq!(status[".pi/agent/settings.json"], State::Untracked);
        assert!(
            !status.contains_key(".pi/agent/unknown.txt"),
            "not in the recipe"
        );
        assert!(!status.contains_key(".pi/agent/sessions/one.jsonl"));
    }

    #[test]
    fn a_plain_folder_or_file_is_tracked_without_a_recipe() {
        let f = setup();
        f.live(".config/herdr/config.toml", "x")
            .live(".zprofile", "x");

        let folder = ctx(&f)
            .track(&home("~/.config/herdr"), &profile("base"))
            .unwrap();
        let file = ctx(&f)
            .track(&home("~/.zprofile"), &profile("base"))
            .unwrap();

        assert_eq!(folder.entry.recipe, None);
        assert!(folder.entry.include.is_empty() && file.entry.ignore.is_empty());
        assert_eq!(Manifest::load(&f.repo).unwrap().entries.len(), 3);
    }

    #[test]
    fn track_refuses_without_changing_anything() {
        let f = setup();
        f.live(".ssh/id_ed25519", "key")
            .live(".config/app/sub/x", "x")
            .live(".gitconfig", "x");
        let before = manifest_text(&f);
        let head = git(&f.repo, &["rev-parse", "HEAD"]);

        type Expect = fn(&Error) -> bool;
        let cases: Vec<(&str, &str, Expect)> = vec![
            ("~/.ssh/id_ed25519", "base", |e| {
                matches!(e, Error::TargetDenied(_))
            }),
            ("~/.nothing-here", "base", |e| {
                matches!(e, Error::TargetMissing(_))
            }),
            ("~/.gitconfig", "work", |e| {
                matches!(e, Error::ProfileNotChosen(_))
            }),
            ("~/.config/app/sub", "base", |e| {
                matches!(e, Error::InvalidManifest { .. })
            }),
            ("~/.config/app", "base", |e| {
                matches!(e, Error::InvalidManifest { .. })
            }),
        ];
        for (target, profile_name, expected) in cases {
            let err = ctx(&f)
                .track(&home(target), &profile(profile_name))
                .unwrap_err();
            assert!(expected(&err), "{target}: {err:?}");
        }

        assert_eq!(manifest_text(&f), before);
        assert_eq!(git(&f.repo, &["rev-parse", "HEAD"]), head);
    }

    #[test]
    fn track_refuses_an_overlap_with_another_chosen_profile() {
        let f = Fixture::new(MANIFEST, &["base", "work"]);
        f.live(".config/app/sub/x", "x");

        let err = ctx(&f)
            .track(&home("~/.config/app/sub"), &profile("work"))
            .unwrap_err();

        assert!(matches!(err, Error::InvalidMachineConfig { .. }), "{err:?}");
    }

    #[test]
    fn known_mixed_files_warn_at_track_time() {
        let f = setup();
        f.live(".npmrc", "registry=x")
            .live(".pi/agent/models.json", "{}")
            .live(".pi/agent/settings.json", "{}");

        let npmrc = ctx(&f).track(&home("~/.npmrc"), &profile("base")).unwrap();
        let pi = ctx(&f)
            .track(&home("~/.pi/agent"), &profile("base"))
            .unwrap();

        assert!(matches!(
            &npmrc.warnings[..],
            [TrackWarning::MixedFile { path, .. }] if path.relative() == ".npmrc"
        ));
        assert!(matches!(
            &pi.warnings[..],
            [TrackWarning::MixedFile { path, .. }] if path.relative() == ".pi/agent/models.json"
        ));
    }

    #[test]
    fn links_pointing_outside_home_warn() {
        let f = setup();
        fs::create_dir_all(f.env.home.join(".config/links")).unwrap();
        symlink("/etc/hosts", f.env.home.join(".config/links/abs")).unwrap();
        symlink("../../../outside", f.env.home.join(".config/links/rel")).unwrap();
        symlink(
            "../app/settings.json",
            f.env.home.join(".config/links/inside"),
        )
        .unwrap();

        let outcome = ctx(&f)
            .track(&home("~/.config/links"), &profile("base"))
            .unwrap();

        let outside: Vec<_> = outcome
            .warnings
            .iter()
            .map(|w| match w {
                TrackWarning::LinkOutsideHome { path, .. } => path.relative().to_string(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(outside, [".config/links/abs", ".config/links/rel"]);
    }

    #[test]
    fn ignore_persists_in_the_entry_and_is_committed() {
        let f = setup();
        f.live(".config/app/settings.json", "{}")
            .live(".config/app/cache.json", "{}")
            .live(".config/app/logs-old/a.txt", "x");
        assert!(f.status().contains_key(".config/app/cache.json"));

        ctx(&f).ignore(&home("~/.config/app/cache.json")).unwrap();
        ctx(&f).ignore(&home("~/.config/app/logs-old")).unwrap();

        let manifest = Manifest::load(&f.repo).unwrap();
        assert_eq!(manifest.entries[0].ignore, ["/cache.json", "/logs-old/"]);
        assert!(manifest_text(&f).contains("# Two machines' worth of profiles."));
        let message = git(&f.repo, &["log", "-1", "--format=%s"]);
        assert_eq!(message.trim(), "Ignore ~/.config/app/logs-old");
        let status = f.status();
        assert_eq!(
            status.keys().collect::<Vec<_>>(),
            [".config/app/settings.json"]
        );
    }

    #[test]
    fn ignore_needs_a_path_inside_a_tracked_folder() {
        let f = setup();
        f.live(".elsewhere/x", "x");

        let err = ctx(&f).ignore(&home("~/.elsewhere/x")).unwrap_err();
        assert!(matches!(err, Error::NotInTrackedFolder(_)), "{err:?}");
        let err = ctx(&f).ignore(&home("~/.config/app")).unwrap_err();
        assert!(matches!(err, Error::NotInTrackedFolder(_)), "{err:?}");
    }

    #[test]
    fn a_newer_recipe_is_offered_never_applied_silently() {
        let f = setup();
        f.live(".tool/settings.json", "{}")
            .live(".tool/themes/dark.json", "{}");
        let pinned = r#"
[[entry]]
profile = "base"
target = "~/.tool"
recipe = { name = "tool", version = 1 }
include = ["settings.json", "old.json"]
"#;
        write(
            &f.repo.join("dotlens.toml"),
            &format!("{}{pinned}", manifest_text(&f)),
        );
        git(&f.repo, &["commit", "-q", "-am", "pin tool v1"]);
        let newer = [Recipe {
            name: "tool".into(),
            version: 2,
            target: ".tool".into(),
            target_linux: None,
            include: strings(&["settings.json", "themes/"]),
            ignore: strings(&["themes/cache/"]),
        }];

        let offers = ctx(&f).recipe_offers_from(&newer);

        let [offer] = &offers[..] else {
            panic!("{offers:?}")
        };
        assert_eq!((offer.from, offer.to), (1, 2));
        assert_eq!(offer.add_include, ["themes/"]);
        assert_eq!(offer.remove_include, ["old.json"]);
        assert_eq!(offer.add_ignore, ["themes/cache/"]);
        assert!(
            !f.status().contains_key(".tool/themes/dark.json"),
            "the pinned lists still decide until the offer is accepted"
        );

        ctx(&f).accept_recipe_offer(offer).unwrap();

        let entry = Manifest::load(&f.repo).unwrap().entries.pop().unwrap();
        assert_eq!(entry.recipe.unwrap().version, 2);
        assert_eq!(entry.include, ["settings.json", "themes/"]);
        assert_eq!(f.status()[".tool/themes/dark.json"], State::Untracked);
        assert!(ctx(&f).recipe_offers_from(&newer).is_empty());
    }
}
