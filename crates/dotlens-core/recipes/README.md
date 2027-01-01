# Recipes

A recipe tells dotlens which files in an app's folder are worth keeping, so nobody has to work it out alone.

<p>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../../../assets/recipe-dark.png">
  <img alt="dotlens browsing ~/.claude before it's tracked. The claude recipe marks CLAUDE.md, settings.json, keybindings.json and the commands folder as recommended. The credentials file is left out as a secret. History, projects, shell snapshots and the stats cache are left out as app data." src="../../../assets/recipe-light.png">
</picture>
</p>

- **Recommended** files come from the recipe.
- **Left out** files are never tracked: logins, history, caches.

## Suggest one

**You don't need to write any code.** [Open an issue](https://github.com/J-HernandezInzunza/dotlens/issues/new)
and tell us what you know about the app. If Claude Code had no recipe, this would be enough:

> - **App:** Claude Code
> - **Folder:** `~/.claude`
> - **Keep:** `CLAUDE.md`, `settings.json`, `keybindings.json`
> - **Some people would want:** `commands/`, which holds prompts
> - **Never share:** `.credentials.json` (login), `history.jsonl` and `projects/` (conversations)

Please list names only. Don't paste what's in the files.

### What it turns into

**Before**, `~/.claude` is a folder like any other. Tracking it takes everything except known secrets, logs and
caches, so your conversations would come along too.

**After**, the suggestion is a short file, [`claude.toml`](claude.toml):

```toml
name = "claude"
version = 1
target = ".claude"
include = [
    "CLAUDE.md",
    "settings.json",
    "keybindings.json",
]
ignore = ["skills/synced/"]
optional = ["commands/"]
```

And this is all that reaches the repo:

```
personal/.claude/CLAUDE.md
personal/.claude/keybindings.json
personal/.claude/settings.json
```

## What makes a good recipe

- **Start small.** Keep the few files someone clearly wants on every machine. They can add more.
- **Only what a person wrote.** Leave out what the app writes for itself.
- **No code by default.** Folders of scripts, extensions or downloads are for each person to add.
- **Nothing secret.** If a file mixes settings with keys, say so. dotlens warns about it when it's tracked.

## Write one yourself

1. **Add `<name>.toml`** in this folder, with `version = 1`:

   | Field | What goes in it |
   | --- | --- |
   | `name` | The same as the file's name |
   | `target` | The app's folder, from home |
   | `target_linux` | Where it is on Linux, if that's different |
   | `include` | Files at the top of the folder to track. No subfolders |
   | `optional` | Folders to recommend. Only plain config: prompts, themes, snippets |
   | `ignore` | What to leave out, even inside a folder someone adds |

2. **Register it** in `SOURCES`, in [`recipes.rs`](../src/recipes.rs).
3. **List what's never tracked** (logins, history, caches) in `TOOL_DENY`, in [`rules.rs`](../src/rules.rs).
4. **Run the tests:** `cargo test -p dotlens-core recipes`. They print a line to add to `recipes.lock`.
5. **Open a pull request.** Say what each file is, and why it belongs.

Patterns work as they do in `.gitignore`, from the top of the app's folder: `skills/` takes the whole folder.
Don't start one in `ignore` with `/` or `!/`: those mark a person's own choices.

**Is its config a single file?** Then it needs no recipe. Add its path to `SUGGESTED_FILES` in
[`recipes.rs`](../src/recipes.rs), and setup offers it to people who have it.

## Change one

Say the claude recipe should also take a file called `example.json`:

```diff
-version = 1
+version = 2
 include = [
     "CLAUDE.md",
     "settings.json",
     "keybindings.json",
+    "example.json",
 ]
```

1. **Raise `version` by one** when `include`, `ignore` or the folder changes. `optional` doesn't need it.
2. **Run the tests**, and add the line they print to `recipes.lock`. Never edit the lines already there.

**What people see:** the recipe's lists are copied into their `dotlens.toml` when they track the folder. A newer
version is offered, and nothing changes until they take it.

## Files that mix settings and secrets

[`mixed-files.toml`](mixed-files.toml) lists files like `~/.npmrc`, which can hold both. Tracking one shows a warning
and how to keep the secret out. To add one, give its path, what it can hold, and the safer setup. It has no version.
