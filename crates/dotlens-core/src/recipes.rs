//! Built-in recipes: for app folders dotlens knows, the files worth tracking. Tracking one of
//! these folders pins the recipe's lists and version into the manifest entry, so a newer
//! dotlens never silently changes what's tracked; a newer built-in recipe is only ever offered.
//! Under every recipe, the built-in deny lists in rules.rs still apply.

use crate::paths::HomePath;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipe {
    pub name: &'static str,
    /// Bump when `include` or `ignore` change, so pinned entries get an offer.
    pub version: u32,
    /// The folder the recipe is for, home-relative.
    pub target: &'static str,
    /// Where the folder lives on Linux, when it differs. Not used until Linux support.
    pub target_linux: Option<&'static str>,
    /// Allowlist, anchored at the folder's top. A trailing `/` takes the whole folder.
    pub include: &'static [&'static str],
    /// Left out even when `include` matches.
    pub ignore: &'static [&'static str],
}

pub const RECIPES: &[Recipe] = &[
    Recipe {
        name: "claude",
        version: 1,
        target: ".claude",
        target_linux: None,
        include: &[
            "CLAUDE.md",
            "settings.json",
            "keybindings.json",
            "agents/",
            "commands/",
            "skills/",
            "rules/",
            "hooks/",
            "output-styles/",
            "themes/",
            "workflows/",
            "agent-memory/",
            "statusline*.sh",
        ],
        // Skills Claude syncs down from claude.ai, with its staging copies: Claude manages
        // them, they aren't the user's own config.
        ignore: &["skills/synced/"],
    },
    Recipe {
        name: "pi",
        version: 1,
        target: ".pi/agent",
        target_linux: None,
        include: &[
            "settings.json",
            "keybindings.json",
            "AGENTS.md",
            "AGENTS.override.md",
            "CLAUDE.md",
            "SYSTEM.md",
            "APPEND_SYSTEM.md",
            "models.json",
            "mcp.json",
            "extensions/",
            "skills/",
            "prompts/",
            "themes/",
        ],
        ignore: &["extensions/**/node_modules/"],
    },
    Recipe {
        name: "vscode",
        version: 1,
        target: "Library/Application Support/Code/User",
        target_linux: Some(".config/Code/User"),
        include: &[
            "settings.json",
            "keybindings.json",
            "tasks.json",
            "snippets/",
            "prompts/",
            "profiles/*/settings.json",
            "profiles/*/keybindings.json",
            "profiles/*/tasks.json",
            "profiles/*/snippets/",
        ],
        ignore: &[],
    },
];

/// Shell, git, gh and npm config are single files, not a folder: setup offers to track the ones
/// that exist. Mixed ones warn when tracked (below).
pub const SUGGESTED_FILES: &[&str] = &[
    ".zshrc",
    ".zshenv",
    ".gitconfig",
    ".config/gh/config.yml",
    ".npmrc",
];

/// A file that holds config and secrets together. Patterns can't split a file, so tracking one
/// warns and says how to keep the secret out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MixedFile {
    /// Home-relative; a trailing `/` is a whole folder.
    pub path: &'static str,
    pub holds: &'static str,
    pub safe_setup: &'static str,
}

pub const MIXED_FILES: &[MixedFile] = &[
    MixedFile {
        path: ".claude.json",
        holds: "MCP server env and headers, and the OAuth account; it also churns constantly",
        safe_setup: "don't track it",
    },
    MixedFile {
        path: ".claude/settings.json",
        holds: "API keys in its `env` block",
        safe_setup: "use `apiKeyHelper` instead of a literal key",
    },
    MixedFile {
        path: ".pi/agent/models.json",
        holds: "`apiKey` and `headers` values",
        safe_setup: "use `$NAME` or `!command` values",
    },
    MixedFile {
        path: ".pi/agent/mcp.json",
        holds: "`apiKey` and `headers` values",
        safe_setup: "use `$NAME` or `!command` values",
    },
    MixedFile {
        path: "Library/Application Support/Code/User/mcp.json",
        holds: "`apiKey` values",
        safe_setup: "use `${input:…}` or `${env:…}`",
    },
    MixedFile {
        path: "Library/Application Support/Code/User/chatLanguageModels.json",
        holds: "`apiKey` values",
        safe_setup: "use `${input:…}` or `${env:…}`",
    },
    MixedFile {
        path: ".npmrc",
        holds: "`_authToken`",
        safe_setup: "write `_authToken=${NPM_TOKEN}`",
    },
    MixedFile {
        path: ".gitconfig",
        holds: "tokens in `insteadOf` URLs, or `credential.helper store`",
        safe_setup: "use the Keychain credential helper",
    },
    MixedFile {
        path: ".zshrc",
        holds: "`export *_TOKEN=` lines",
        safe_setup: "move secrets to an untracked `~/.zshrc.local` and source it",
    },
    MixedFile {
        path: ".zshenv",
        holds: "`export *_TOKEN=` lines",
        safe_setup: "move secrets to an untracked `~/.zshenv.local` and source it",
    },
    MixedFile {
        path: ".docker/config.json",
        holds: "registry `auths`",
        safe_setup: "use a credential helper (`credsStore`)",
    },
    MixedFile {
        path: ".kube/config",
        holds: "cluster tokens and client keys",
        safe_setup: "use an exec credential plugin",
    },
    MixedFile {
        path: ".aws/",
        holds: "access keys in `credentials`",
        safe_setup: "use SSO or `credential_process`",
    },
    MixedFile {
        path: ".pypirc",
        holds: "upload passwords and tokens",
        safe_setup: "use keyring",
    },
];

/// The built-in recipe for exactly this folder, if there is one.
pub fn recipe_for(target: &HomePath) -> Option<&'static Recipe> {
    RECIPES
        .iter()
        .find(|recipe| recipe.target == target.relative())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::HomePath;

    #[test]
    fn recipes_are_found_by_their_exact_folder() {
        let at = |path: &str| recipe_for(&HomePath::try_from(path.to_string()).unwrap());

        assert_eq!(at("~/.pi/agent").map(|r| r.name), Some("pi"));
        assert_eq!(at("~/.claude").map(|r| r.name), Some("claude"));
        assert_eq!(at("~/.claude/skills"), None);
        assert_eq!(at("~/.pi"), None);
    }

    #[test]
    fn every_recipe_path_and_pattern_is_well_formed() {
        for recipe in RECIPES {
            HomePath::try_from(format!("~/{}", recipe.target)).unwrap();
            if let Some(linux) = recipe.target_linux {
                HomePath::try_from(format!("~/{linux}")).unwrap();
            }
            assert!(!recipe.include.is_empty(), "{}", recipe.name);
        }
        for mixed in MIXED_FILES {
            let path = mixed.path.trim_end_matches('/');
            HomePath::try_from(format!("~/{path}")).unwrap();
        }
    }
}
