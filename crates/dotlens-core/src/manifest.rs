//! `dotlens.toml` at the data repo root: profiles, tracked entries, mode
//! exceptions and allowed secret findings.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::paths::{HomePath, Mode, ProfileName};
use crate::{Env, Error, Problem, Result};
use crate::{fs_util, git};

pub const MANIFEST_FILE: &str = "dotlens.toml";
pub const MANIFEST_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: u32,
    #[serde(default)]
    pub profiles: BTreeMap<ProfileName, Profile>,
    #[serde(default, rename = "entry", skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<Entry>,
    /// Keyed by repo path (`base/.ssh/config`), only where the mode differs from what git
    /// implies (0644, or 0755 with the exec bit).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub modes: BTreeMap<String, Mode>,
    #[serde(default, skip_serializing_if = "Secrets::is_empty")]
    pub secrets: Secrets,
    #[serde(default, skip_serializing_if = "Limits::is_default")]
    pub limits: Limits,
}

/// Overrides for capture's checks (the size limits).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    /// Files above this many KiB are left out of a capture. Default 2048.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_file_kib: Option<u64>,
}

impl Limits {
    fn is_default(&self) -> bool {
        *self == Limits::default()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub profile: ProfileName,
    pub target: HomePath,
    /// Reserved for per-OS targets (VS Code's folder differs on Linux): parsed and checked, not
    /// used yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_linux: Option<HomePath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe: Option<RecipePin>,
    /// The recipe's allowlist, pinned at track time, so a newer dotlens never silently changes
    /// what's captured.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub include: Vec<String>,
    /// Paths the user opted in to beyond `include`, kept apart so a newer recipe's lists never
    /// replace them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignore: Vec<String>,
}

impl Entry {
    /// Where this entry's snapshot lives in the data repo: `<profile>/<target without ~/>`.
    pub fn snapshot_path(&self) -> String {
        format!("{}/{}", self.profile, self.target.relative())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecipePin {
    pub name: String,
    pub version: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Secrets {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<AllowedSecret>,
}

impl Secrets {
    fn is_empty(&self) -> bool {
        self.allow.is_empty()
    }
}

/// One secret-scan finding the user accepted, by fingerprint; never the value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllowedSecret {
    pub file: String,
    pub rule: String,
    pub fingerprint: String,
}

impl Manifest {
    pub fn new() -> Manifest {
        Manifest {
            version: MANIFEST_VERSION,
            profiles: BTreeMap::new(),
            entries: Vec::new(),
            modes: BTreeMap::new(),
            secrets: Secrets::default(),
            limits: Limits::default(),
        }
    }

    pub fn path(repo: &Path) -> PathBuf {
        repo.join(MANIFEST_FILE)
    }

    /// Reads and validates `<repo>/dotlens.toml`.
    pub fn load(repo: &Path) -> Result<Manifest> {
        let path = Manifest::path(repo);
        let text = fs_util::read(&path)?;
        Manifest::parse(&text, path)
    }

    /// [`Manifest::load`] as of the last commit, whatever the file says now.
    pub(crate) fn committed(env: &Env, repo: &Path) -> Result<Manifest> {
        let text = git::run(env, repo, &["show", &format!("HEAD:{MANIFEST_FILE}")])?;
        Manifest::parse(&text, Manifest::path(repo))
    }

    /// `path` is where the text belongs, for the errors.
    pub(crate) fn parse(text: &str, path: PathBuf) -> Result<Manifest> {
        let parse_error = |source| Error::Parse {
            path: path.clone(),
            source,
        };

        let VersionOnly { version } = toml::from_str(text).map_err(parse_error)?;
        if version != MANIFEST_VERSION {
            return Err(Error::UnsupportedVersion {
                path,
                found: version,
                supported: MANIFEST_VERSION,
            });
        }

        let manifest: Manifest = toml::from_str(text).map_err(parse_error)?;
        let problems = manifest.problems();
        if problems.is_empty() {
            Ok(manifest)
        } else {
            Err(Error::InvalidManifest { path, problems })
        }
    }

    /// Writes `<repo>/dotlens.toml` atomically. This rewrites the whole file, so comments are lost;
    /// it's meant for creating the manifest.
    pub fn save(&self, repo: &Path) -> Result<()> {
        let path = Manifest::path(repo);
        let text = toml::to_string(self).map_err(|source| Error::Serialize {
            path: path.clone(),
            source,
        })?;
        fs_util::write_atomic(&path, &text)
    }

    /// The files and folders `profile` tracks, in the file's order.
    pub(crate) fn targets(&self, profile: &ProfileName) -> Vec<HomePath> {
        let entries = self.entries.iter().filter(|e| e.profile == *profile);
        entries.map(|entry| entry.target.clone()).collect()
    }

    /// Refuses a name another profile has, or one that differs from it only in case.
    pub fn check_new_profile(&self, name: &ProfileName) -> Result<()> {
        let mut names = self.profiles.keys();
        match names.find(|p| p.as_str().eq_ignore_ascii_case(name.as_str())) {
            None => Ok(()),
            Some(existing) if existing == name => Err(Error::ProfileExists(name.clone())),
            Some(existing) => Err(Error::ProfileNameTooClose {
                name: name.clone(),
                existing: existing.clone(),
            }),
        }
    }

    /// Refuses a profile that isn't here, naming the ones that are.
    pub(crate) fn check_has(&self, profile: &ProfileName) -> Result<()> {
        if self.profiles.contains_key(profile) {
            return Ok(());
        }
        Err(Error::NoSuchProfile {
            profile: profile.clone(),
            known: self.profiles.keys().cloned().collect(),
        })
    }

    /// Checks what parsing can't: every problem at once, so a hand-edited file is fixed in one go.
    pub fn problems(&self) -> Vec<Problem> {
        let mut problems = Vec::new();
        for (i, entry) in self.entries.iter().enumerate() {
            if !self.profiles.contains_key(&entry.profile) {
                problems.push(Problem::UndeclaredProfile {
                    profile: entry.profile.clone(),
                    target: entry.target.clone(),
                });
            }
            for earlier in self.entries[..i]
                .iter()
                .filter(|e| e.profile == entry.profile)
            {
                if earlier.target == entry.target {
                    problems.push(Problem::DuplicateEntry {
                        profile: entry.profile.clone(),
                        target: entry.target.clone(),
                    });
                } else if let Some((outer, inner)) = nesting(earlier, entry) {
                    problems.push(Problem::NestedEntries {
                        profile: entry.profile.clone(),
                        outer: outer.target.clone(),
                        inner: inner.target.clone(),
                    });
                }
            }
        }
        problems
    }
}

/// `<repo>/dotlens.toml` changed by `edit` in place, keeping the rest of the file, comments
/// included. Doesn't write.
pub(crate) fn edited(
    repo: &Path,
    edit: impl FnOnce(&mut toml_edit::DocumentMut) -> std::result::Result<(), String>,
) -> Result<String> {
    let path = Manifest::path(repo);
    let text = fs_util::read(&path)?;
    edited_text(&path, &text, edit)
}

/// `text`, the manifest at `path`, changed by `edit`, keeping the rest. Doesn't write.
pub(crate) fn edited_text(
    path: &Path,
    text: &str,
    edit: impl FnOnce(&mut toml_edit::DocumentMut) -> std::result::Result<(), String>,
) -> Result<String> {
    let edit_error = |message: String| Error::EditManifest {
        path: path.to_path_buf(),
        message,
    };
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|err: toml_edit::TomlError| edit_error(err.to_string()))?;
    edit(&mut doc).map_err(edit_error)?;
    Ok(doc.to_string())
}

/// The manifest with `[modes]` entries set or removed; `[modes]` is dropped when it ends up
/// empty.
pub(crate) fn edited_modes(repo: &Path, edits: &[(&str, Option<Mode>)]) -> Result<String> {
    let path = Manifest::path(repo);
    let text = fs_util::read(&path)?;
    with_modes(&path, &text, edits)
}

/// [`edited_modes`] on `text`, the manifest at `path`.
pub(crate) fn with_modes(
    path: &Path,
    text: &str,
    edits: &[(&str, Option<Mode>)],
) -> Result<String> {
    if edits.is_empty() {
        return Ok(text.to_string());
    }
    edited_text(path, text, |doc| {
        let modes = doc
            .entry("modes")
            .or_insert_with(toml_edit::table)
            .as_table_mut()
            .ok_or("`modes` isn't a table")?;
        for (repo_path, mode) in edits {
            match mode {
                Some(mode) => modes[*repo_path] = toml_edit::value(String::from(*mode)),
                None => {
                    modes.remove(repo_path);
                }
            }
        }
        if modes.is_empty() {
            doc.remove("modes");
        }
        Ok(())
    })
}

/// Appends `entry` as a new `[[entry]]` table.
/// Appends `entry`; a folder's entry shows all its lists (see [`show_lists`]).
pub(crate) fn push_entry(
    doc: &mut toml_edit::DocumentMut,
    entry: &Entry,
    is_dir: bool,
) -> std::result::Result<(), String> {
    let mut table = toml_edit::Table::new();
    table["profile"] = toml_edit::value(entry.profile.as_str());
    table["target"] = toml_edit::value(entry.target.to_string());
    if let Some(linux) = &entry.target_linux {
        table["target_linux"] = toml_edit::value(linux.to_string());
    }
    if let Some(pin) = &entry.recipe {
        let mut recipe = toml_edit::InlineTable::new();
        recipe.insert("name", pin.name.as_str().into());
        recipe.insert("version", i64::from(pin.version).into());
        table["recipe"] = toml_edit::value(recipe);
    }
    if is_dir {
        set_list(&mut table, "include", &entry.include);
        set_list(&mut table, "added", &entry.added);
        set_list(&mut table, "ignore", &entry.ignore);
        show_lists(&mut table);
    }
    match doc.get_mut("entry") {
        Some(item) => item
            .as_array_of_tables_mut()
            .ok_or("`entry` isn't a list of [[entry]] tables")?
            .push(table),
        None => {
            let mut entries = toml_edit::ArrayOfTables::new();
            entries.push(table);
            doc.insert("entry", toml_edit::Item::ArrayOfTables(entries));
        }
    }
    Ok(())
}

/// Adds `[profiles.<name>]` after the other profiles.
pub(crate) fn push_profile(
    doc: &mut toml_edit::DocumentMut,
    name: &ProfileName,
) -> std::result::Result<(), String> {
    doc.entry("profiles")
        .or_insert_with(toml_edit::table)
        .as_table_like_mut()
        .ok_or("`profiles` isn't a table")?
        .insert(name.as_str(), toml_edit::table());
    Ok(())
}

/// Removes a profile's table and all the comments between it and the table before it, also ones a
/// blank line sets apart. The rest of the file stays.
pub(crate) fn remove_profile(
    doc: &mut toml_edit::DocumentMut,
    name: &ProfileName,
) -> std::result::Result<(), String> {
    doc.get_mut("profiles")
        .and_then(|item| item.as_table_like_mut())
        .and_then(|profiles| profiles.remove(name.as_str()))
        .map(|_| ())
        .ok_or_else(|| format!("no profile `{name}`"))
}

/// Adds a `[[secrets.allow]]` entry after the others.
pub(crate) fn push_allowed(
    doc: &mut toml_edit::DocumentMut,
    allowed: &AllowedSecret,
) -> std::result::Result<(), String> {
    let mut table = toml_edit::Table::new();
    table["file"] = toml_edit::value(&allowed.file);
    table["rule"] = toml_edit::value(&allowed.rule);
    table["fingerprint"] = toml_edit::value(&allowed.fingerprint);
    if let Some(list) = allowed_secrets(doc)? {
        list.push(table);
    }
    Ok(())
}

/// Removes the `[[secrets.allow]]` entries of files in `folder`, a profile's.
pub(crate) fn remove_allowed(
    doc: &mut toml_edit::DocumentMut,
    folder: &str,
) -> std::result::Result<(), String> {
    let of = |table: &toml_edit::Table| {
        let file = table.get("file").and_then(|file| file.as_str());
        file.is_some_and(|file| file.starts_with(folder))
    };
    if let Some(list) = allowed_secrets(doc)? {
        list.retain(|table| !of(table));
        if list.is_empty() {
            doc.remove("secrets");
        }
    }
    Ok(())
}

/// The `[[secrets.allow]]` list, if there's one.
fn allowed_secrets(
    doc: &mut toml_edit::DocumentMut,
) -> std::result::Result<Option<&mut toml_edit::ArrayOfTables>, String> {
    let secrets = doc.get_mut("secrets");
    let secrets = secrets.and_then(|item| item.as_table_like_mut());
    let Some(allow) = secrets.and_then(|secrets| secrets.get_mut("allow")) else {
        return Ok(None);
    };
    let list = allow.as_array_of_tables_mut();
    list.map(Some)
        .ok_or_else(|| "`secrets.allow` isn't a list of [[secrets.allow]] tables".into())
}

/// The `[[entry]]` table for `profile` and `target`.
/// Removes the `[[entry]]` table for `profile` and `target`; the rest of the file stays.
pub(crate) fn remove_entry(
    doc: &mut toml_edit::DocumentMut,
    profile: &ProfileName,
    target: &HomePath,
) -> std::result::Result<(), String> {
    let target = target.to_string();
    let entries = doc
        .get_mut("entry")
        .and_then(|item| item.as_array_of_tables_mut())
        .ok_or_else(|| format!("no [[entry]] for `{target}` in `{profile}`"))?;
    let index = entries
        .iter()
        .position(|table| {
            table.get("profile").and_then(|v| v.as_str()) == Some(profile.as_str())
                && table.get("target").and_then(|v| v.as_str()) == Some(target.as_str())
        })
        .ok_or_else(|| format!("no [[entry]] for `{target}` in `{profile}`"))?;
    entries.remove(index);
    if entries.is_empty() {
        doc.remove("entry");
    }
    Ok(())
}

pub(crate) fn entry_table<'a>(
    doc: &'a mut toml_edit::DocumentMut,
    profile: &ProfileName,
    target: &HomePath,
) -> std::result::Result<&'a mut toml_edit::Table, String> {
    let target = target.to_string();
    doc.get_mut("entry")
        .and_then(|item| item.as_array_of_tables_mut())
        .and_then(|entries| {
            entries.iter_mut().find(|table| {
                table.get("profile").and_then(|v| v.as_str()) == Some(profile.as_str())
                    && table.get("target").and_then(|v| v.as_str()) == Some(target.as_str())
            })
        })
        .ok_or_else(|| format!("no [[entry]] for `{target}` in `{profile}`"))
}

/// Sets a list key, or removes it when the list is empty.
pub(crate) fn set_list(table: &mut toml_edit::Table, key: &str, list: &[String]) {
    let array: toml_edit::Array = list.iter().map(String::as_str).collect();
    table[key] = toml_edit::value(array);
}

/// Writes every list a folder entry can hold, empty ones too, so a reader sees each place they
/// can put a path: `include`, then `added` (only with an allowlist, where it does something),
/// then `ignore`. An empty `include` means the whole folder, which a comment says.
pub(crate) fn show_lists(table: &mut toml_edit::Table) {
    let mut take = |key: &str| table.remove(key).and_then(|item| item.into_value().ok());
    let include = take("include");
    let added = take("added");
    let ignore = take("ignore");
    let empty = || toml_edit::Value::Array(toml_edit::Array::new());

    let mut include = include.unwrap_or_else(empty);
    let allowlist = include.as_array().is_some_and(|array| !array.is_empty());
    if !allowlist {
        include
            .decor_mut()
            .set_suffix(" # empty: everything in the folder");
    }
    table.insert("include", toml_edit::Item::Value(include));
    // Opt-ins beyond a recipe's list go in `added`; a plain allowlist grows its own `include`.
    let recipe = table.contains_key("recipe");
    if allowlist && recipe
        || added
            .as_ref()
            .is_some_and(|v| v.as_array().is_some_and(|a| !a.is_empty()))
    {
        table.insert("added", toml_edit::Item::Value(added.unwrap_or_else(empty)));
    }
    table.insert(
        "ignore",
        toml_edit::Item::Value(ignore.unwrap_or_else(empty)),
    );

    // A recipe's lists say where they came from.
    if let Some(recipe) = table.get_mut("recipe").and_then(|item| item.as_value_mut()) {
        let name = recipe
            .as_inline_table()
            .and_then(|pin| pin.get("name"))
            .and_then(|name| name.as_str())
            .map(String::from);
        if let Some(name) = name {
            recipe.decor_mut().set_suffix(format!(
                " # lists from the {name} recipe; see it with `dotlens rules {name}`"
            ));
        }
    }
}

/// `(outer, inner)` when one entry's target holds the other's.
pub(crate) fn nesting<'a>(a: &'a Entry, b: &'a Entry) -> Option<(&'a Entry, &'a Entry)> {
    if a.target.contains(&b.target) {
        Some((a, b))
    } else if b.target.contains(&a.target) {
        Some((b, a))
    } else {
        None
    }
}

/// Read first, so a newer manifest is refused before its unknown fields are.
#[derive(Deserialize)]
struct VersionOnly {
    version: u32,
}

impl Default for Manifest {
    fn default() -> Self {
        Manifest::new()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    const FULL: &str = r#"
version = 1

[profiles.base]
description = "Every machine"

[profiles.pi]

# A single file.
[[entry]]
profile = "base"
target = "~/.zshrc"

[[entry]]
profile = "pi"
target = "~/.pi/agent"
recipe = { name = "pi", version = 1 }
include = ["settings.json", "extensions/"]
ignore = ["extensions/**/node_modules/"]

[[entry]]
profile = "base"
target = "~/Library/Application Support/Code/User"
target_linux = "~/.config/Code/User"

[modes]
"base/.ssh/config" = "0600"

[[secrets.allow]]
file = "base/.zshrc"
rule = "generic-api-key"
fingerprint = "sha256:9f2c"
"#;

    #[test]
    fn a_removed_profile_leaves_the_rest_as_it_is() {
        let work = ProfileName::try_from("work".to_string()).unwrap();
        let rest = "version = 1 # ours\n\n# Everywhere.\n[profiles.base]\n\n# Shell\n[[entry]]\n";
        let table = "\n# Mine.\n[profiles.work] # laptop\ndescription = \"x\" # y\n";
        let before = rest.replace("\n\n# Shell", &format!("\n{table}\n# Shell"));

        let text = edited_text(Path::new("dotlens.toml"), &before, |doc| {
            remove_profile(doc, &work)
        });

        assert_eq!(text.unwrap(), rest);
    }

    fn repo_with(manifest: &str) -> TempDir {
        let repo = TempDir::new().unwrap();
        fs::write(repo.path().join(MANIFEST_FILE), manifest).unwrap();
        repo
    }

    fn load(manifest: &str) -> Result<Manifest> {
        Manifest::load(repo_with(manifest).path())
    }

    fn problems_of(manifest: &str) -> Vec<String> {
        match load(manifest) {
            Err(Error::InvalidManifest { problems, .. }) => {
                problems.iter().map(ToString::to_string).collect()
            }
            other => panic!("expected InvalidManifest, got {other:?}"),
        }
    }

    fn parse_error_of(manifest: &str) -> String {
        match load(manifest) {
            Err(err @ Error::Parse { .. }) => err.to_string(),
            other => panic!("expected Parse, got {other:?}"),
        }
    }

    #[test]
    fn loads_a_full_manifest() {
        let manifest = load(FULL).unwrap();

        assert_eq!(manifest.profiles.len(), 2);
        assert_eq!(manifest.entries.len(), 3);
        let pi = &manifest.entries[1];
        assert_eq!(pi.snapshot_path(), "pi/.pi/agent");
        assert_eq!(
            pi.recipe,
            Some(RecipePin {
                name: "pi".into(),
                version: 1
            })
        );
        assert_eq!(pi.include, ["settings.json", "extensions/"]);
        assert_eq!(manifest.modes["base/.ssh/config"].bits(), 0o600);
        assert_eq!(manifest.secrets.allow[0].rule, "generic-api-key");
        assert_eq!(
            manifest.entries[2]
                .target_linux
                .as_ref()
                .unwrap()
                .relative(),
            ".config/Code/User"
        );
    }

    #[test]
    fn save_then_load_round_trips() {
        let manifest = load(FULL).unwrap();
        let repo = TempDir::new().unwrap();

        manifest.save(repo.path()).unwrap();

        assert_eq!(Manifest::load(repo.path()).unwrap(), manifest);
    }

    #[test]
    fn an_empty_manifest_round_trips() {
        let repo = TempDir::new().unwrap();

        Manifest::new().save(repo.path()).unwrap();

        assert_eq!(Manifest::load(repo.path()).unwrap(), Manifest::new());
    }

    #[test]
    fn save_replaces_an_existing_manifest() {
        let repo = repo_with(FULL);

        Manifest::new().save(repo.path()).unwrap();

        assert_eq!(Manifest::load(repo.path()).unwrap(), Manifest::new());
    }

    #[test]
    fn missing_manifest_is_a_read_error_naming_the_path() {
        let repo = TempDir::new().unwrap();

        let err = Manifest::load(repo.path()).unwrap_err();

        assert!(matches!(&err, Error::Read { path, .. } if path.ends_with(MANIFEST_FILE)));
    }

    #[test]
    fn unknown_profile_is_named() {
        let problems = problems_of(
            r#"
version = 1
[profiles.base]
[[entry]]
profile = "work"
target = "~/.gitconfig"
"#,
        );

        assert_eq!(
            problems,
            ["`~/.gitconfig` uses profile `work`, which isn't under [profiles]"]
        );
    }

    #[test]
    fn duplicate_entry_is_named() {
        let problems = problems_of(
            r#"
version = 1
[profiles.base]
[[entry]]
profile = "base"
target = "~/.zshrc"
[[entry]]
profile = "base"
target = "~/.zshrc"
"#,
        );

        assert_eq!(problems, ["`base` tracks `~/.zshrc` twice"]);
    }

    #[test]
    fn same_target_in_two_profiles_is_allowed() {
        let manifest = load(
            r#"
version = 1
[profiles.work]
[profiles.personal]
[[entry]]
profile = "work"
target = "~/.gitconfig"
[[entry]]
profile = "personal"
target = "~/.gitconfig"
"#,
        );

        assert!(manifest.is_ok(), "{manifest:?}");
    }

    #[test]
    fn nested_entries_in_one_profile_are_named() {
        let problems = problems_of(
            r#"
version = 1
[profiles.pi]
[[entry]]
profile = "pi"
target = "~/.pi/agent"
[[entry]]
profile = "pi"
target = "~/.pi"
"#,
        );

        assert_eq!(
            problems,
            ["`pi` tracks `~/.pi/agent` inside `~/.pi`; track one or the other"]
        );
    }

    #[test]
    fn every_problem_is_reported_at_once() {
        let problems = problems_of(
            r#"
version = 1
[profiles.base]
[[entry]]
profile = "work"
target = "~/.gitconfig"
[[entry]]
profile = "base"
target = "~/.zshrc"
[[entry]]
profile = "base"
target = "~/.zshrc"
"#,
        );

        assert_eq!(problems.len(), 2, "{problems:?}");
    }

    // Checked before the rest, so a newer manifest says "upgrade" rather than listing fields
    // this version doesn't know.
    #[test]
    fn newer_version_is_refused_before_its_fields() {
        let err = load("version = 2\n[future]\nthing = true\n").unwrap_err();

        assert!(
            matches!(err, Error::UnsupportedVersion { found: 2, .. }),
            "{err:?}"
        );
    }

    #[test]
    fn target_outside_home_fails_with_its_line() {
        let err = parse_error_of(
            r#"
version = 1
[profiles.base]
[[entry]]
profile = "base"
target = "/etc/hosts"
"#,
        );

        assert!(err.contains("/etc/hosts"), "{err}");
        assert!(err.contains("line 6"), "{err}");
    }

    #[test]
    fn bad_mode_fails_with_its_line() {
        let err = parse_error_of(
            r#"
version = 1
[modes]
"base/.ssh/config" = "rw-------"
"#,
        );

        assert!(err.contains("rw-------"), "{err}");
        assert!(err.contains("line 4"), "{err}");
    }

    #[test]
    fn unsafe_profile_name_fails_to_parse() {
        let err = parse_error_of("version = 1\n[profiles.\"..\"]\n");

        assert!(err.contains(".."), "{err}");
    }

    #[test]
    fn unknown_fields_fail_so_typos_surface() {
        let err = parse_error_of(
            r#"
version = 1
[profiles.base]
[[entry]]
profile = "base"
taget = "~/.zshrc"
"#,
        );

        assert!(err.contains("taget"), "{err}");
    }
}
