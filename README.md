# <img src="assets/icon.svg" alt="" width="36" height="36" align="top"> dotlens

**Your dotfiles, in plain sight.** A terminal UI (TUI) that shows what changed, on which machine, and leaves your files alone until you say so.

[![Release](https://img.shields.io/github/v/release/J-HernandezInzunza/dotlens)](https://github.com/J-HernandezInzunza/dotlens/releases/latest)
[![CI](https://github.com/J-HernandezInzunza/dotlens/actions/workflows/ci.yml/badge.svg)](https://github.com/J-HernandezInzunza/dotlens/actions/workflows/ci.yml)
[![Platform: macOS](https://img.shields.io/badge/platform-macOS-lightgrey)](#install)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
[![Sponsor](https://img.shields.io/badge/sponsor-%E2%99%A5-ea4aaa)](https://github.com/sponsors/J-HernandezInzunza)

<p>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/overview-dark.png">
  <img alt="dotlens on a machine named mini that uses the profile personal. Four panels: two files to capture, two Claude Code files to apply because they changed on laptop, a .zshrc in conflict because it changed on both machines, and the six tracked files, with six more in the profile work that this machine doesn't use. Beside them, the selected .gitconfig's diff: nvim replaces vim, delta replaces less, pull.rebase replaces pull.ff, and added lines turn on push.autoSetupRemote and fetch.prune and define four aliases." src="assets/overview-light.png">
</picture>
</p>

dotlens keeps your config files in sync between your machines, through a git repo you own.

| Sound familiar? | With dotlens |
| --- | --- |
| **You fix an alias on one machine and miss it on the other.** | One screen shows what changed here, what's waiting from your other machines, and what you haven't pushed. |
| **You copy the wrong way and lose the good version.** | It shows which machine changed each file. You see the diff first, and `dotlens undo` puts back what it replaced. |
| **You changed the same file on both.** | It never picks for you. You see the merged file before it's written. |
| **The work laptop commits with your personal email.** | Work and home each get a [profile](#profiles): a complete setup that stays separate. |
| **A token almost ends up in your repo.** | Capture leaves that file out, and push checks again. |
| **You don't know which files are worth keeping.** | [Recipes](#recipes) pick the config and skip the caches, history and logins. |
| **You come back a month later and forget how it all works.** | Run `dotlens`. The keys are on the screen, and your repo holds plain files: no templates, links or encoded names. |

**[Install](#install)** · **[Quick start](#quick-start)** · **[What changed](#a-closer-look)** · **[Safety](#safe-with-your-files)** · **[Profiles](#profiles)** · **[Recipes](#recipes)** · **[Commands](#day-to-day)** · **[Compared with others](#compared-with)**

## Install

```sh
brew install j-hernandezinzunza/tap/dotlens
```

Or with a recent stable Rust: `cargo install dotlens`. Either way, it needs `git` 2.31 or newer.

- **It's early.** It's used daily on macOS. On Linux it's only built and tested, and doesn't know yet where every app keeps its settings.
- **It has no templates or encryption.** If you need them, [chezmoi and yadm](#compared-with) do that well.

## Quick start

Your config files stay where they are. dotlens keeps a copy of them in a git repo on each machine, `~/dotfiles`.

| Step | What it does |
| --- | --- |
| **Capture** | Copies what changed on this machine into the repo |
| **Push** and **pull** | Share the repo between your machines. The files in your home don't change |
| **Apply** | Writes what changed in the repo to your home, after a backup |

### Your first machine

Create an empty **private** repo on GitHub or anywhere else, then:

```sh
dotlens init
dotlens capture
git -C ~/dotfiles remote add origin git@github.com:you/dotfiles.git
dotlens push
```

- `dotlens init` creates `~/dotfiles` and asks which of the config files it finds to track. It also asks for a
  [profile](#profiles) name, like `work` or `personal`.
- `dotlens capture` shows each file, asks, then copies them into the repo and commits.
- `git remote add` points it at your private repo.
- `dotlens push` scans for secrets, then pushes.

### A machine that should match it

```sh
dotlens clone git@github.com:you/dotfiles.git
dotlens apply
```

- `dotlens clone` gets your repo and sets this machine up. Your files don't change.
- `dotlens apply` shows what's new here, asks, backs up, then writes.

**Already have a different `.zshrc` here?** It's left alone. dotlens lists it, and you choose: keep this machine's,
take the other one, or merge the two.

### A machine with its own setup

Say the first machine is `work`, and this one is `personal`:

```sh
dotlens clone git@github.com:you/dotfiles.git
dotlens profile add personal
dotlens profile use personal
dotlens track ~/.zshrc
dotlens track ~/.gitconfig
dotlens push
```

- `dotlens clone` gets your repo. Your files don't change, and you don't need to apply.
- `dotlens profile add` asks whether to copy the other profile. Answer `n` to start empty.
- `dotlens profile use` switches this machine to it.
- `dotlens track` adds a file as it is on this machine. To browse for more, run `dotlens` and press `+`.
- `dotlens push` shares the new profile. The first machine keeps using `work`.

### Day to day

Run `dotlens` to open the TUI. Everything is one key away, and each is a command too:

| When | Key | Command |
| --- | --- | --- |
| You sit down at a machine | `p` | `dotlens pull` |
| Another machine changed something | `a` | `dotlens apply` |
| You changed something here | `c` | `dotlens capture` |
| You're done | `P` | `dotlens push` |

<a id="a-closer-look"></a>
## See what changed, and where

The TUI sorts your files by what they need from you, with the diff beside them:

- **Capture:** changed on this machine. Copy it into your repo.
- **Apply:** changed on another machine. Write it here.
- **Conflicts:** changed on both. Keep one, or merge the two.
- **Tracked:** every file you sync, and whether it's in sync.

See [every panel and key](#the-full-screen-view).

### Changed on both machines

See the merge before it's written: what lands here, and what the other machine gets.

<p>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/merge-dark.png">
  <img alt="The plan for merging a .zshrc that mini and laptop both changed, before anything is written: mini's file gets laptop's pager, laptop's version gets mini's editor, and the result is captured in one commit. Enter writes it, esc cancels." src="assets/merge-light.png">
</picture>
</p>

<a id="safe-with-your-files"></a>
## Hard to break by accident

- **You see it first.** dotlens shows what it's about to change in your config files, and asks.
- **You can undo it.** What an apply or a merge replaces is backed up first, and `dotlens undo` puts it back.
- **You choose.** When two machines changed a file, dotlens never decides which one wins.
- **Your files stay yours.** They're ordinary files in your home, so they keep working if you uninstall dotlens.
- **Secrets are held back.** Known secret files, such as `auth.json` and private keys, are always left out. Capture leaves out a file with a key or token in it, and push stops on one. No scan catches everything, so keep the repo private.

### A token in a config file

It stays on your machine. dotlens leaves that file out, and says how to allow it if it isn't a secret.

<p>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/secret-dark.png">
  <img alt="Capture leaves out a .gitconfig because line 12 looks like a GitHub token. The token is masked in the diff and in the dialog, which shows the lines to add to dotlens.toml if it isn't a secret." src="assets/secret-light.png">
</picture>
</p>

To report a vulnerability, see [SECURITY.md](SECURITY.md).

## Profiles

A profile is a complete setup, in a folder of its own. Each machine uses one.

<a id="only-a-few-lines-differ"></a>
### One profile or multiple?

- **One,** if your machines should be the same. A change on one reaches the others.
- **Multiple,** if they should be different, like work and home. A change in one never reaches another, so if you want
  it in both, make it in both.

Start with one if you're not sure. You can add another later.

**You always know what's in each.** `dotlens profile` lists them, and your repo has a folder for each one.

<a id="the-setups-differ"></a>
### Give a machine its own profile

Start from a copy of the profile it uses now, then change what should differ. If the machine already has its own
files, follow [A machine with its own setup](#a-machine-with-its-own-setup) instead.

<p>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/profile-add-dark.gif">
  <img alt="Recording on a machine named laptop. dotlens profile lists one profile, personal, which this machine uses. dotlens profile add work --copy answers that work is a copy of personal. dotlens profile use work asks, then switches, with every file in sync. dotlens profile now lists work as the one this machine uses, and personal as the other." src="assets/profile-add-light.gif">
</picture>
</p>

```sh
dotlens profile add work --copy
dotlens profile use work
dotlens push
```

- `profile add work --copy` creates `work` as a copy.
- `profile use work` shows what changes, asks, and switches this machine.
- `push` shares the new profile with your other machines.

Make your changes for `work` after the switch, then capture them.

### Switch a machine

When a work laptop becomes your own:

1. `dotlens profile use personal` switches it. Your files don't change yet.
2. `dotlens apply` shows each change, makes a backup, then writes your personal files.

<p>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/profile-switch-dark.gif">
  <img alt="Recording on a machine named laptop. On the profile work, git config user.email answers sam@work.example.com. dotlens profile use personal asks, then switches. The TUI, now on the profile personal, lists .gitconfig and .zshrc to apply, with the email change as a colored diff. Both are applied, and git config user.email answers sam@example.com." src="assets/profile-switch-light.gif">
</picture>
</p>

<details>
<summary><a id="more-about-profiles"></a>More about profiles</summary>

### Switch another machine

```sh
dotlens pull
dotlens profile use work
dotlens apply
```

- `profile use` doesn't change any file in your home.
- `apply` writes the files of `work`, after a backup.
- A file you changed and didn't capture isn't replaced. `dotlens status` lists it for you to choose.

### Good to know

- **New files:** `capture --yes` leaves out a new file that another profile has too. To take it, name it:
  `dotlens capture ~/.npmrc`
- **New machines:** `dotlens clone` asks which profile to use.
- **The first profile:** `dotlens init` asks what to call it. Name it for how you'll use it, like `personal` or `work`.
- **Renaming:** run `dotlens profile add <new> --copy` and push. On each machine, pull and run
  `dotlens profile use <new>`. Then run `dotlens profile remove <old>`.

</details>

## Recipes

New to dotfiles? You don't start from a blank page: `dotlens init` looks for the config people keep most and offers it.

- It only asks about what exists on your machine.
- It tracks nothing without a yes.

| | What it looks for |
| --- | --- |
| **Shell** | `.zshrc`, `.zshenv`, `.zprofile`, `.bashrc`, `.bash_profile`, fish, Starship |
| **Git** | `.gitconfig`, your global ignore file, lazygit, GitHub CLI |
| **Editors** | Neovim's whole folder, `.vimrc` |
| **Terminal** | tmux, Ghostty, kitty, Alacritty |
| **Packages** | `.npmrc` |

Some apps keep their settings in the same folder as caches, history and logins. For those, `dotlens init` offers a
recipe: a short list of the files worth keeping.

<p>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/recipe-dark.png">
  <img alt="Browsing ~/.claude before it's tracked. The claude recipe marks CLAUDE.md, settings.json, keybindings.json and the commands folder as recommended. The credentials file is left out as a secret; history, projects, shell snapshots and the stats cache are left out as app data." src="assets/recipe-light.png">
</picture>
</p>

| App | Its recipe tracks | Also recommended, tracked only if you add it |
| --- | --- | --- |
| Claude Code | `CLAUDE.md`, `settings.json`, `keybindings.json` | `commands/` |
| VS Code | `settings.json`, `keybindings.json`, `tasks.json` | `snippets/`, `prompts/` |
| pi, a terminal coding agent | `settings.json`, `keybindings.json`, `AGENTS.md` and the other config files at the top of its folder | `prompts/`, `themes/` |

To add a recommended folder, track it: `dotlens track ~/.claude/commands`.

To track anything else:

- In the TUI, press `+` to browse your home folder.
- On the command line, run `dotlens track <path>`.

### Help the list grow

It's short, and you know your tools better than we do.

- **An app is missing, or a recipe is wrong?** [Open an issue](https://github.com/J-HernandezInzunza/dotlens/issues/new)
  with the files you'd keep, and any that should never be shared. No code needed.
- **Want to add it yourself?** The [recipe guide](crates/dotlens-core/recipes/README.md) shows what a suggestion
  turns into, and how to write one.

<details>
<summary><a id="more-about-recipes"></a>Change what a recipe tracks</summary>

Tracking `~/.claude` never takes `.credentials.json`, `projects/` or `history.jsonl`. To change the rest:

- `dotlens track ~/.claude/skills` adds a folder.
- `dotlens ignore ~/.claude/skills` takes it back.
- `dotlens track ~/.claude --all` takes the whole folder, without the recipe.
  New files in it then wait in Capture.

To see the lists:

- `dotlens rules claude` shows a recipe in full.
- `dotlens rules` shows what's left out of every folder: secrets, logs, caches, `node_modules/` and state files.

</details>

## More

<details>
<summary><a id="the-full-screen-view"></a>The TUI: every panel and key</summary>

Run `dotlens` on a machine that's set up. Three panels hold what needs you, a fourth everything you
track, and the selected file's diff sits beside them.

- **Capture**: changed, deleted or new here. `c` copies it into the data repo; `i` ignores a new file.
  New files that only came with a tracked folder fold into one line, and choosing everything leaves
  them out, since a tool may have written them. It also leaves out a new file another
  [profile](#profiles) has too, since it may be that one's.
- **Apply**: changed, deleted or new on another machine. `a` writes it here after a backup; `c` keeps
  this machine's version instead.
- **Conflicts**: changed on both sides, or different with nothing to say which is newer. `c` keeps this
  machine's version, `a` takes the other machine's, `m` merges the two.
- **Tracked**: every file this machine tracks, by folder, and whether it's in sync. Select one to see when it was
  last captured, from which machine, and what it holds. Below them are app folders dotlens has a
  recipe for and you don't track yet, then what the profiles this machine doesn't use hold.

| Key | What it does |
| --- | --- |
| `P` | Push, after showing each outgoing commit and the secret scan |
| `p` | Pull |
| `u` | Undo an apply or a merge |
| `+` | Browse your home folder's config to track more |
| `R` | Read everything again, and check the remote |
| `?` | List every key |

- **When both machines moved on**, `P` and `p` offer to put this machine's commits after the remote's, and
  change nothing if they touch the same file.
- **It keeps up.** The view refreshes when a tracked file changes on disk, and checks the remote when it opens.
- **The mouse** works too.
- **On a light terminal**, run `dotlens --theme light`. To keep it, set `theme` in `~/.config/dotlens/config.toml`.
- **Without colors:** set `NO_COLOR`.

</details>

<details>
<summary><a id="day-to-day"></a>Commands</summary>

What the view does is also a command, for scripts and for a quick look.

| Command | What it does |
| --- | --- |
| `dotlens status` | List every tracked file that differs, by what to do about it. `--all` lists the ones in sync too |
| `dotlens capture [paths]` | Copy this machine's changes into the data repo and commit them |
| `dotlens apply [paths]` | Write the data repo's changes onto this machine, after a backup |
| `dotlens push` | Send your commits to the remote, after a secret scan of each one |
| `dotlens pull` | Bring in other machines' commits. If both moved on, `--rebase` puts this machine's after the remote's |
| `dotlens track <path>` | Track a file or folder, or one more path inside a tracked folder, and capture it in the same commit. `--all` takes a whole folder, not only its [recipe](#recipes)'s files |
| `dotlens ignore <path>` | Leave a path inside a tracked folder out from now on, and remove its copy from the repo |
| `dotlens untrack <path>` | Stop tracking a whole file or folder. Its copies leave the repo; the files here stay |
| `dotlens undo` | Put back what the last apply or merge replaced, or the links the last `track` did. `--list` shows the backups |
| `dotlens profile` | List the [profiles](#profiles), and which one this machine uses |
| `dotlens profile use <name>` | Switch this machine to another profile. Nothing in your home changes until you apply |
| `dotlens profile add <name>` | Create a profile. `--copy` starts it as a copy of the one this machine uses |
| `dotlens profile remove <name>` | Take a profile and its files out of the repo. The files in home stay |
| `dotlens rules [recipe]` | Show what's always left out, and the recipes |

- **Ask before they write:** `capture`, `apply`, `track`, `untrack`, `undo`, `profile use`, `profile remove`
  and the first `push`.
- **Don't ask:** later pushes, `pull` and `ignore`. `profile add` only asks whether to copy.
- **In scripts**, pass `--yes` to the ones that ask. Without it and without a terminal, they stop.

To track without capturing, set `capture_on_track = false` in `~/.config/dotlens/config.toml`.

</details>

<details>
<summary><a id="conflicts"></a>When a file changed on both machines</summary>

dotlens never picks for you. `dotlens status` lists the file with your three choices:

```
Changed on both sides; choose for each:
  ~/.zshrc  changed here and on laptop
  Keep this machine's:  dotlens capture --keep-live <path>  (for every machine that uses personal)
  Take the data repo's: dotlens apply --take-snapshot <path>
  Merge the two:        dotlens apply --merge <path>
```

When you merge:

1. dotlens does a three-way merge, against the version both machines last agreed on. It opens your git
   `merge.tool` only if git can't merge on its own.
2. The plan shows what changes here, what the other machines get, and the lines the merge drops.
3. Once you agree, dotlens writes the result here, after a backup, and captures it in one commit.

</details>

<details>
<summary><a id="already-have-a-dotfiles-repo"></a>Coming from Stow, chezmoi, yadm or a script</summary>

Keep your old repo: dotlens doesn't read it or change it. It tracks files where they are in your home
folder, and keeps its copies in a repo of its own.

1. Start with a new folder, since `~/dotfiles` may be your old repo: `dotlens init ~/dotlens-data`
2. Track each file or folder: `dotlens track ~/.zshrc`, `dotlens track ~/.config/nvim`
3. Stop the old tool from writing the same files, so the two don't undo each other's changes:
   - **chezmoi**: `chezmoi forget ~/.zshrc`. dotlens syncs each file as it is on this machine, with no
     templates or encryption.
   - **yadm, or a bare repo with home as its work tree**: `yadm rm --cached ~/.zshrc`
   - **A repo and a copy script**: take the files out of the script.
   - **GNU Stow, or a script that makes links**: take the files out of their Stow package. Stow refuses a
     whole package when a file it would link is a real one.

With Stow, your home has links and the real files are in the old repo:

- `dotlens track` replaces the link in your home with a real copy, after a backup, and saves its own copy
  in your dotlens repo.
- Nothing changes in the old repo.
- `dotlens undo` puts the link back.
- `dotlens track --keep-link` tracks the link itself. Use it if the old repo is at the same place on every
  machine.

</details>

<details>
<summary><a id="how-it-works"></a>How it works</summary>

**The data repo** is an ordinary git repo with `dotlens.toml` at the top and one folder per profile. Each
machine uses one of them; [One profile or multiple?](#only-a-few-lines-differ) helps you choose.

```
~/dotfiles/
  dotlens.toml
  personal/.zshrc
  personal/.gitconfig
  personal/.claude/CLAUDE.md
  personal/.claude/settings.json
  work/.zshrc
  work/.gitconfig
```

**`dotlens.toml`** lists what's tracked. You can edit it by hand, and dotlens keeps your comments.
To change a file's permission, use `chmod` and then `dotlens capture`, rather than editing `[modes]`:
capture writes that part and commits it with the file.

```toml
version = 1

[profiles.personal]

[[entry]]
profile = "personal"
target = "~/.zshrc"

[[entry]]
profile = "personal"
target = "~/.claude"
recipe = { name = "claude", version = 1 } # lists from the claude recipe; see it with `dotlens rules claude`
include = ["CLAUDE.md", "settings.json", "keybindings.json"]
added = ["skills/"]
ignore = ["skills/synced/"]
```

**Sync state** stays on each machine, in `~/.local/state/dotlens/`, and never goes in the repo. It holds
the hash of every file as this machine last captured or applied it, or as it was found to match what's
committed. That's the base of the three-way compare.

**Copies, not links.** Apps that save by replacing a file break symlinks, and links let app caches leak
into the repo.

</details>

<details>
<summary><a id="compared-with"></a>Compared with chezmoi, GNU Stow and yadm</summary>

| | dotlens | chezmoi | Stow | yadm |
| --- | --- | --- | --- | --- |
| Keeps files under their real names in the repo | **Yes** | No | Yes | Yes |
| Leaves real files in your home, not links | **Yes** | Yes | No | Yes |
| Merges against the version both sides last synced | **Yes** | No | No | Yes |
| Has a TUI built in | **Yes** | No | No | No |
| Scans for secrets before they're shared | **On capture and push** | On add | No | No |
| Can undo what it wrote to your home | **Yes** | No | Links | In git |
| Handles work and home differing | **Profiles** | Templates | Packages | Alternate files, templates |
| Has [recipes](#recipes): finds common config when you set up, and knows which files to keep | **Yes** | No | No | No |
| Has templates: one file that's filled in per machine | No | Yes | No | Yes |
| Encrypts files | No | Yes | No | Yes |

- **chezmoi** names files `dot_zshrc` or `private_…`, merges against its source, warns about a secret when
  you add a file, and has no undo command.
- **GNU Stow** links files into your home, and `stow -D` removes the links.
- **yadm** makes your home its git work tree, so merging and undoing are git's.

</details>

<details>
<summary><a id="updating"></a>Updating, or building from source</summary>

- Installed with Homebrew: `brew upgrade dotlens`
- Installed with cargo: `cargo install dotlens`

To build it from source, with a recent stable Rust:

```sh
git clone https://github.com/J-HernandezInzunza/dotlens
cargo install --path dotlens/crates/dotlens
```

To update that build, from inside the clone: `git pull && cargo install --path crates/dotlens`

</details>

<details>
<summary><a id="uninstall"></a>Uninstall</summary>

```sh
brew uninstall dotlens
rm -r ~/.config/dotlens ~/.local/state/dotlens
```

- The first line removes dotlens. If you installed it with cargo, use `cargo uninstall dotlens`.
- The second removes this machine's settings, sync state and backups. `dotlens undo` can't put anything back
  after it.
- If you set `XDG_CONFIG_HOME` or `XDG_STATE_HOME`, they're in `dotlens` folders there.

Your config files stay as they are. So does the data repo (`~/dotfiles`, unless you chose another
folder): it's yours, to keep or delete.

</details>

<details>
<summary><a id="development"></a>Development</summary>

[CONTRIBUTING.md](CONTRIBUTING.md) has how to build, test and send a change. What changed in each version
is in the [releases](https://github.com/J-HernandezInzunza/dotlens/releases).

</details>

## Support dotlens

dotlens is free and open source. If it saves you time, you can
[leave a one-time tip or sponsor it monthly](https://github.com/sponsors/J-HernandezInzunza) on GitHub
(the **Sponsor** button at the top of this page).

## License

[MIT](LICENSE).
