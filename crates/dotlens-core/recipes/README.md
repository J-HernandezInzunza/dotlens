# Recipes

A recipe describes one app's config folder: which files in it are worth syncing (`include`) and
what to leave out even when included (`ignore`). When someone tracks exactly that folder, dotlens
copies the recipe's lists and version into their `dotlens.toml`. From then on their manifest
decides; a newer version of the recipe is only ever offered to them, never applied silently.

Patterns follow `.gitignore` syntax, anchored at the folder's top: `settings.json` is the one at
the top, `skills/` takes the whole folder, `profiles/*/settings.json` matches one level down.
dotlens's built-in deny lists (secrets, caches, state databases) apply on top of every recipe.

## Proposing a change

1. Edit `<name>.toml` and bump its `version` by one. Every change needs a new version, so people
   who tracked the folder with the old lists get offered the difference.
2. Run `cargo test -p dotlens-core recipes`. It fails and prints the line to add to
   `recipes.lock` for the new version. Add it; never edit existing lines.
3. In the pull request, say what the files are and why they belong (or don't).

## Adding a recipe

Add `<name>.toml` (version 1), register it in `src/recipes.rs` next to the others, and run the
tests: they print the `recipes.lock` line to add, and fail if a file here isn't registered.

`mixed-files.toml` lists files that hold config and secrets together; tracking one warns and says
how to keep the secret out. Additions there need no version.
