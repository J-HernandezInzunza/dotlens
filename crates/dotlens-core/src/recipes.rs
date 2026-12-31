//! Built-in recipes: for app folders dotlens knows, the files worth tracking, so app state and
//! caches stay out without asking about every new file. Tracking exactly one of these folders
//! copies the recipe's lists and version into the manifest entry; a newer version is only ever
//! offered, never applied, so machines on different dotlens versions track the same files.
//!
//! The recipes are data in `recipes/` (see its README), compiled in. `recipes.lock` records each
//! version's lists, so a change without a version bump fails the tests.

use std::sync::LazyLock;

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::paths::HomePath;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    pub name: String,
    /// Bumped with every change to the lists, so pinned entries get an offer.
    pub version: u32,
    /// The folder the recipe is for, home-relative.
    pub target: String,
    /// Where the folder lives on Linux, when it differs. Not used until Linux support.
    #[serde(default)]
    pub target_linux: Option<String>,
    /// Allowlist, anchored at the folder's top. A trailing `/` takes the whole folder.
    pub include: Vec<String>,
    /// Left out even when `include` matches.
    #[serde(default)]
    pub ignore: Vec<String>,
    /// Folders worth offering but not tracked by default; tracking one opts in to it. Not part
    /// of the fingerprint: it changes what's suggested, not what's tracked.
    #[serde(default)]
    pub optional: Vec<String>,
}

impl Recipe {
    /// A hash of what the version stands for: paths and lists, not comments or formatting.
    pub fn fingerprint(&self) -> String {
        let canonical = [
            self.target.as_str(),
            self.target_linux.as_deref().unwrap_or(""),
            &self.include.join("\n"),
            &self.ignore.join("\n"),
        ]
        .join("\n--\n");
        let digest = Sha256::digest(canonical.as_bytes());
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        format!("sha256:{}", &hex[..16])
    }
}

/// A file that holds config and secrets together. Patterns can't split a file, so tracking one
/// warns and says how to keep the secret out.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MixedFile {
    /// Home-relative; a trailing `/` is a whole folder.
    pub path: String,
    pub holds: String,
    pub safe_setup: String,
}

/// Config that's a single file, not an app's folder: setup offers to track the ones that exist.
/// Mixed ones warn when tracked. Each is kept by about one in seven public dotfiles repos or more,
/// except gh's and npm's.
pub const SUGGESTED_FILES: &[&str] = &[
    ".zshrc",
    ".zshenv",
    ".zprofile",
    ".bashrc",
    ".bash_profile",
    ".config/fish/config.fish",
    ".config/starship.toml",
    ".gitconfig",
    ".config/git/config",
    ".config/git/ignore",
    ".gitignore_global",
    ".config/gh/config.yml",
    ".config/lazygit/config.yml",
    "Library/Application Support/lazygit/config.yml",
    ".vimrc",
    ".tmux.conf",
    ".config/tmux/tmux.conf",
    ".config/ghostty/config",
    // Its name since Ghostty 1.2.3.
    ".config/ghostty/config.ghostty",
    ".config/kitty/kitty.conf",
    ".config/alacritty/alacritty.toml",
    ".npmrc",
];

/// Folders that hold only config, so setup offers all of them. Neovim keeps its plugins and state
/// elsewhere, and its `init.lua` loads the files beside it.
pub const SUGGESTED_FOLDERS: &[&str] = &[".config/nvim"];

/// Every recipe file, by name. A new recipe is added here.
const SOURCES: &[(&str, &str)] = &[
    ("claude.toml", include_str!("../recipes/claude.toml")),
    ("pi.toml", include_str!("../recipes/pi.toml")),
    ("vscode.toml", include_str!("../recipes/vscode.toml")),
];

static RECIPES: LazyLock<Vec<Recipe>> = LazyLock::new(|| {
    SOURCES
        .iter()
        .map(|(file, text)| {
            toml::from_str(text).unwrap_or_else(|err| panic!("recipes/{file} is invalid: {err}"))
        })
        .collect()
});

static MIXED_FILES: LazyLock<Vec<MixedFile>> = LazyLock::new(|| {
    #[derive(Deserialize)]
    struct File {
        file: Vec<MixedFile>,
    }
    let text = include_str!("../recipes/mixed-files.toml");
    let parsed: File =
        toml::from_str(text).unwrap_or_else(|err| panic!("recipes/mixed-files.toml: {err}"));
    parsed.file
});

/// The built-in recipes. Their files are checked by the tests, so loading can't fail in a build
/// that passed them.
pub fn recipes() -> &'static [Recipe] {
    &RECIPES
}

pub fn mixed_files() -> &'static [MixedFile] {
    &MIXED_FILES
}

/// The built-in recipe for exactly this folder, if there is one.
pub fn recipe_for(target: &HomePath) -> Option<&'static Recipe> {
    recipes()
        .iter()
        .find(|recipe| recipe.target == target.relative())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::rules::Rules;

    #[test]
    fn recipes_are_found_by_their_exact_folder() {
        let at = |path: &str| recipe_for(&HomePath::try_from(path.to_string()).unwrap());

        assert_eq!(at("~/.pi/agent").map(|r| r.name.as_str()), Some("pi"));
        assert_eq!(at("~/.claude").map(|r| r.name.as_str()), Some("claude"));
        assert_eq!(at("~/.claude/skills"), None);
        assert_eq!(at("~/.pi"), None);
    }

    #[test]
    fn every_recipe_path_and_pattern_is_well_formed() {
        for (file, _) in SOURCES {
            let recipe = recipes()
                .iter()
                .find(|r| format!("{}.toml", r.name) == *file)
                .unwrap_or_else(|| panic!("recipes/{file}: `name` must match the file name"));
            HomePath::try_from(format!("~/{}", recipe.target)).unwrap();
            if let Some(linux) = &recipe.target_linux {
                HomePath::try_from(format!("~/{linux}")).unwrap();
            }
            assert!(!recipe.include.is_empty(), "{file}");
            // A leading `/` or `!/` marks the user's own ignores, which recipe offers leave alone.
            for pattern in &recipe.ignore {
                assert!(
                    !pattern.starts_with('/') && !pattern.starts_with("!/"),
                    "{file}: ignore `{pattern}`"
                );
            }
            assert!(recipe.version >= 1, "{file}");
        }
        for mixed in mixed_files() {
            let path = mixed.path.trim_end_matches('/');
            HomePath::try_from(format!("~/{path}")).unwrap();
        }
    }

    #[test]
    fn nothing_suggested_is_left_out_by_the_built_in_lists() {
        let home = Path::new("/home/sam");
        let rules = Rules::for_home(home).unwrap();
        let files = SUGGESTED_FILES.iter().map(|path| (path, false));
        let folders = SUGGESTED_FOLDERS.iter().map(|path| (path, true));
        for (path, is_dir) in files.chain(folders) {
            let target = HomePath::try_from(format!("~/{path}")).unwrap();
            let live = target.under(home);
            assert_eq!(rules.built_in_reason(&live, is_dir), None, "{path}");
        }
    }

    // Recipes start small: the config files at the folder's top. Subfolders are offered as
    // `optional` and tracked only when the user opts in.
    #[test]
    fn every_recipe_tracks_only_top_level_files_by_default() {
        for recipe in recipes() {
            for pattern in &recipe.include {
                assert!(
                    !pattern.contains('/'),
                    "{}: `{pattern}` isn't top level",
                    recipe.name
                );
            }
            for folder in &recipe.optional {
                assert!(
                    folder.ends_with('/'),
                    "{}: optional `{folder}`",
                    recipe.name
                );
            }
        }
    }

    // Only folders of plain config are offered. Folders that can hold scripts, binaries or
    // downloaded code (skills, hooks, extensions) are left for people to opt in to themselves.
    #[test]
    fn recipes_offer_only_folders_of_plain_config() {
        let offered = |name: &str| {
            recipes()
                .iter()
                .find(|recipe| recipe.name == name)
                .unwrap()
                .optional
                .clone()
        };
        assert_eq!(offered("claude"), ["commands/"]);
        assert_eq!(offered("pi"), ["prompts/", "themes/"]);
        assert_eq!(offered("vscode"), ["snippets/", "prompts/"]);
    }

    #[test]
    fn every_recipe_file_is_registered() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("recipes");
        for entry in std::fs::read_dir(dir).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            if name.ends_with(".toml") && name != "mixed-files.toml" {
                assert!(
                    SOURCES.iter().any(|(file, _)| *file == name),
                    "recipes/{name} isn't in SOURCES in src/recipes.rs"
                );
            }
        }
    }

    // A list change without a version bump would reach new users but never be offered to people
    // who tracked the folder already, so machines would disagree about what's tracked.
    #[test]
    fn every_recipe_version_is_in_the_lock() {
        let lock = include_str!("../recipes/recipes.lock");
        let recorded: Vec<Vec<&str>> = lock
            .lines()
            .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
            .map(|line| line.split_whitespace().collect())
            .collect();

        let mut problems = Vec::new();
        for recipe in recipes() {
            let version = recipe.version.to_string();
            let fingerprint = recipe.fingerprint();
            let line = format!("{} {version} {fingerprint}", recipe.name);
            match recorded
                .iter()
                .find(|fields| fields[..2] == [recipe.name.as_str(), version.as_str()])
            {
                Some(fields) if fields[2] == fingerprint => {}
                Some(_) => problems.push(format!(
                    "recipes/{}.toml changed without a version bump: set `version = {}` and add \
                     the line the test prints then",
                    recipe.name,
                    recipe.version + 1
                )),
                None => problems.push(format!("add to recipes/recipes.lock: {line}")),
            }
        }
        assert!(problems.is_empty(), "\n{}", problems.join("\n"));
    }
}
