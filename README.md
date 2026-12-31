# <img src="assets/icon.svg" alt="" width="36" height="36" align="top"> dotlens

**Your dotfiles, in plain sight.** See what changed, on which machine, before anything is written.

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

You fix an alias on one machine and miss it on the other. You copy everything across, and the work laptop
commits with your personal email. dotlens keeps your config files in sync through a git repo you own, and
lets a machine have a setup of its own.

- **Which machine changed what.** Each machine remembers what it last synced, so a file is "changed here", "changed on laptop" or changed on both, not just "different".
- **One profile for work, another for home.** Each is a complete setup. Switch a machine with one command, then look over the changes and apply them.
- **Only what's worth sharing.** Setup suggests the shell, git, VS Code and Claude Code settings it finds, and leaves out their caches and history. You pick the rest from a view of your home folder.
- **Plain files in your repo.** It holds `personal/.zshrc`, not an encoded name. There's no template language to learn and no symlinks to manage.

Good to know first:

- **It's early.** It's used daily on macOS. On Linux it's only built and tested, and doesn't know yet where every app keeps its settings.
- **There are no templates or encryption.** If you need them, [chezmoi and yadm](#compared-with) do that well.

**[Profiles](#profiles)** · **[Install](#install)** · **[Quick start](#quick-start)** · **[A closer look](#a-closer-look)** · **[Safety](#safe-with-your-files)** · **[Commands](#day-to-day)**

## Profiles

A work laptop and a personal one, each with its own complete setup. Switch a machine to `work`,
apply the changes, and its commits use your work email.

<p>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/profile-switch-dark.gif">
  <img alt="Recording on a machine named laptop. On the profile personal, git config user.email answers sam@example.com. dotlens profile use work asks, then switches. The full-screen view, now on the profile work, lists .gitconfig and .zshrc to apply, with the email change as a colored diff. Both are applied, and git config user.email answers sam@work.example.com." src="assets/profile-switch-light.gif">
</picture>
</p>

- **One profile per machine.** Machines that use the same profile stay in sync.
- **Nothing carries over between profiles.** A change you want in two of them is made in both.
- **Switching doesn't touch your files.** `dotlens apply` writes them, after showing each change and making a backup.

<a id="the-setups-differ"></a>
### Give a machine its own profile

Start from the setup it has now, then change what should differ.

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

<details>
<summary><a id="only-a-few-lines-differ"></a>When only a few lines differ</summary>

Keep one profile. Have the shared file read a second one that you don't track, and put these lines at the
end, since the last value counts.

In `~/.gitconfig`:

```ini
[include]
    path = ~/.gitconfig.local
```

In `~/.zshrc`:

```sh
if [ -f ~/.zshrc.local ]; then source ~/.zshrc.local; fi
```

A machine without the second file skips it.

</details>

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

## Install

```sh
brew install j-hernandezinzunza/tap/dotlens
```

Or with a recent stable Rust: `cargo install dotlens`. Either way, it needs `git` 2.31 or newer.

## Quick start

On your first machine, with an empty **private** repo to share through:

```sh
dotlens init
dotlens capture
git -C ~/dotfiles remote add origin git@github.com:you/dotfiles.git
dotlens push
```

- `dotlens init` asks for a [profile](#profiles) name, creates `~/dotfiles` and offers the config files it finds.
- `dotlens capture` copies them into that repo and commits.
- `git remote add` points it at your private repo.
- `dotlens push` scans what's outgoing, then pushes.

On every other machine:

```sh
dotlens clone git@github.com:you/dotfiles.git
dotlens apply
```

- `dotlens clone` gets your data repo and sets this machine up.
- `dotlens apply` shows what lands here, backs up, then writes.

After that, run `dotlens` to open the full-screen view.

## A closer look

### Changed on both machines

See the merge before it's written: what lands here, and what the other machine gets.

<p>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/merge-dark.png">
  <img alt="The plan for merging a .zshrc that mini and laptop both changed, before anything is written: mini's file gets laptop's pager, laptop's version gets mini's editor, and the result is captured in one commit. Enter writes it, esc cancels." src="assets/merge-light.png">
</picture>
</p>

### A token in a config file

It stays on your machine. dotlens leaves that file out, and says how to allow it if it isn't a secret.

<p>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/secret-dark.png">
  <img alt="Capture leaves out a .gitconfig because line 12 looks like a GitHub token. The token is masked in the diff and in the dialog, which shows the lines to add to dotlens.toml if it isn't a secret." src="assets/secret-light.png">
</picture>
</p>

## Safe with your files

- **You see it first.** dotlens shows what it's about to change in your config files, and asks.
- **You can undo it.** What an apply or a merge replaces is backed up first, and `dotlens undo` puts it back.
- **Secrets are held back.** Known secret files, such as `auth.json` and private keys, are always left out. Capture leaves out a file with a key or token in it, and push stops on one. No scan catches everything, so keep the repo private.

To report a vulnerability, see [SECURITY.md](SECURITY.md).

## More

<details>
<summary><a id="the-full-screen-view"></a>The full-screen view</summary>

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
machine uses one of them; [Profiles](#profiles) says when you need a second.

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
<summary><a id="recipes"></a>Recipes for app folders</summary>

Claude Code (`~/.claude`), pi (`~/.pi/agent`) and VS Code (its `User` folder) keep config, caches and
history together. A recipe is a short list of the config files worth sharing.

Tracking `~/.claude` takes `CLAUDE.md`, `settings.json` and `keybindings.json`, and never
`.credentials.json`, `projects/` or `history.jsonl`. To change that:

- `dotlens track ~/.claude/skills` adds a folder.
- `dotlens ignore ~/.claude/skills` takes it back.
- `dotlens track ~/.claude --all` takes the whole folder, without the recipe.
  New files in it then wait in Capture.

To see the lists:

- `dotlens rules claude` shows a recipe in full.
- `dotlens rules` shows what's left out of every folder: secrets, logs, caches, `node_modules/` and state files.

To propose a recipe, see [its guide](crates/dotlens-core/recipes/README.md).

</details>

<details>
<summary><a id="compared-with"></a>Compared with chezmoi, GNU Stow and yadm</summary>

What dotlens does, and whether the others do too:

| What it does | chezmoi | Stow | yadm |
| --- | --- | --- | --- |
| Keeps files under their real names in the repo | No | Yes | Yes |
| Leaves real files in your home, not links | Yes | No | Yes |
| Merges against the version both sides last synced | No | No | Yes |
| Offers config to track when you set up | No | No | No |
| Has a full-screen view built in | No | No | No |
| Scans for secrets before they're shared | On add | No | No |
| Can undo what it wrote to your home | No | Links | In git |

- **chezmoi** has templates and encryption, which dotlens doesn't. It names files `dot_zshrc` or
  `private_…`, merges against its source, warns about a secret when you add a file, and has no undo command.
- **GNU Stow** links files into your home, and `stow -D` removes the links.
- **yadm** has templates and encryption too. Your home is its git work tree, so merging and undoing are git's.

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
