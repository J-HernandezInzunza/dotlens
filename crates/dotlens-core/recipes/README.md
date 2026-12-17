# Recipes

A recipe describes one app's config folder: the config files at its top that are worth syncing
by default (`include`), the folders worth offering that someone can opt in to (`optional`), and
what to leave out even when included (`ignore`). Recipes start small: `include` holds only
top-level files, and a whole folder is always the user's choice. When someone tracks exactly that folder, dotlens
copies the recipe's lists and version into their `dotlens.toml`. From then on their manifest
decides; a newer version of the recipe is only ever offered to them, never applied silently.

Patterns follow `.gitignore` syntax, anchored at the folder's top: `settings.json` is the one at
the top, `skills/` takes the whole folder. Someone opts in with `dotlens track <folder>/skills`,
which dotlens records in the entry's own `added` list, apart from the recipe's.
dotlens's built-in deny lists (secrets, caches, state databases) apply on top of every recipe.
A recipe's `ignore` patterns never start with `/` or `!/`: those mark the user's own ignores and
exceptions (`dotlens ignore`, or `dotlens track` inside an ignored folder), which a newer recipe
leaves alone.

## Proposing a change

1. Edit `<name>.toml` and bump its `version` by one. Every change to `include` or `ignore` needs
   a new version, so people who tracked the folder with the old lists get offered the difference.
   `optional` only changes what's suggested, so it needs none.
2. Run `cargo test -p dotlens-core recipes`. It fails and prints the line to add to
   `recipes.lock` for the new version. Add it; never edit existing lines.
3. In the pull request, say what the files are and why they belong (or don't).

`optional` offers only folders of plain config: prompts, themes, snippets. A folder that can hold
scripts, binaries or downloaded code (skills, hooks, extensions) stays off the list; people opt in
to it themselves with `dotlens track`, knowing what's in it.

## Adding a recipe

Add `<name>.toml` (version 1), register it in `src/recipes.rs` next to the others, and run the
tests: they print the `recipes.lock` line to add, and fail if a file here isn't registered.

`mixed-files.toml` lists files that hold config and secrets together; tracking one warns and says
how to keep the secret out. Additions there need no version.
