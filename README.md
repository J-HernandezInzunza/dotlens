# <img src="assets/icon.svg" alt="" width="36" height="36" align="top"> dotlens

Your dotfiles, in plain sight.

[![CI](https://github.com/J-HernandezInzunza/dotlens/actions/workflows/ci.yml/badge.svg)](https://github.com/J-HernandezInzunza/dotlens/actions/workflows/ci.yml)
[![Platform: macOS](https://img.shields.io/badge/platform-macOS-lightgrey)](#install)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
[![Sponsor](https://img.shields.io/badge/sponsor-%E2%99%A5-ea4aaa)](https://github.com/sponsors/J-HernandezInzunza)

dotlens keeps your config files in sync across your machines, and shows you what's going on: what
you track, what changed and on which machine, and exactly what's about to be written. It leaves out
caches and known secret files, and backs up whatever it replaces on your machine. Your files stay
ordinary files, under their own names, in a git repo you own. There's no template language to learn
and no symlinks to manage.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/overview-dark.png">
  <img alt="dotlens on a machine named mini. Four panels: two files to capture, Claude Code's settings.json to apply because it changed on laptop, a .zshrc in conflict because it changed on both machines, and all four tracked files. Beside them, the selected .gitconfig's diff: two added lines that turn on pull.rebase." src="assets/overview-light.png">
</picture>

- **It offers what's worth sharing.** Setup suggests the config it recognizes, such as your shell,
  git, VS Code and Claude Code settings. For those apps it takes the settings and leaves the caches
  and history. Anything else you pick from a view of your home folder.
- **One screen shows everything.** Run `dotlens` to see what's waiting on this machine, what's
  coming from the others, and the diff of each file.
- **It knows which machine changed what.** Each one remembers what it last synced, so a file is
  "changed here", "changed on laptop" or changed on both, not just "different".
- **Nothing is written unseen.** Every write shows its plan and asks once. What an apply replaces
  is backed up first, and `dotlens undo` puts it back.
- **Secrets are held back.** Capture and push scan for keys and tokens and stop on a finding.
  Known secret files (`auth.json`, private keys) are always left out. No scan catches everything,
  so keep the repo private.
- **Plain files, in your repo.** The repo holds `base/.zshrc`, not an encoded name or a template.
  You can open it and read your config.

It's for people who want their config on every machine without learning a dotfiles system first. If
you need templates or encrypted files, [chezmoi and yadm](#compared-with) do that well.

dotlens is early: a command-line tool and a full-screen view, used daily on macOS. It builds and
tests on Linux, but per-OS paths (VS Code's settings folder, say) come later.

## The full-screen view

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/merge-dark.png">
  <img alt="The plan for merging a .zshrc that mini and laptop both changed, before anything is written: mini's file gets laptop's pager, laptop's version gets mini's editor, and the result is captured in one commit. Enter writes it, esc cancels." src="assets/merge-light.png">
</picture>

Run `dotlens` with no arguments, on a machine that's set up, to open it. Three panels hold what
needs you, a fourth everything you track, and the selected file's diff sits beside them:

- **Capture**: changed, deleted or new here. `c` copies it into the data repo; `i` ignores a new
  file. New files that only came with a tracked folder fold into one line, and choosing
  everything leaves them out, since a tool may have written them.
- **Apply**: changed, deleted or new on another machine. `a` writes it here after a backup; `c`
  keeps this machine's version instead.
- **Conflicts**: changed on both sides. `c` keeps this machine's version, `a` takes the other
  machine's, `m` merges the two.
- **Tracked**: every file this machine tracks, by folder, and whether it's in sync. Select one to
  see when it was last captured, from which machine, and what it holds. App folders dotlens has
  a recipe for and you don't track yet come last, then what other machines' profiles hold.

`P` pushes, after showing each outgoing commit and the secret scan; `p` pulls. When both machines
moved on, either one offers to put this machine's commits after the remote's, and changes nothing
if they touch the same file. The header counts what's waiting on the remote, checked when the view
opens and on `R`.

`u` undoes an apply or a merge, `+` browses your home folder's config to track more, and `?` lists
every key. Every write shows its plan and asks once, as the commands do. The view refreshes on its
own when a tracked file changes on disk, so it stays current while your apps rewrite their
settings. `--theme light` suits a light terminal, and the mouse works too.

## Install

dotlens is not on crates.io yet. Build it from source with a recent stable Rust:

```sh
git clone https://github.com/J-HernandezInzunza/dotlens
cargo install --path dotlens/crates/dotlens
```

It needs `git` 2.31 or newer on your `PATH`. To update it later, from inside the clone:

```sh
git pull && cargo install --path crates/dotlens
```

## Quick start

On your first machine:

```sh
dotlens init                 # creates ~/dotfiles and offers the config files it finds
dotlens capture              # copies them into the data repo and commits
git -C ~/dotfiles remote add origin git@github.com:you/dotfiles.git   # a private repo
dotlens push                 # scans what's outgoing, then pushes
```

On every other machine:

```sh
dotlens clone git@github.com:you/dotfiles.git
dotlens apply                # shows what lands here, backs up, writes
```

## Day to day

Run `dotlens` and work from the screen. Everything it does is also a command, for scripts and for a
quick look:

```
$ dotlens status
Data repo ~/dotfiles · machine mini · profiles base

To capture, with `dotlens capture`:
  ~/.gitconfig  changed here

To apply, with `dotlens apply`:
  ~/.claude/settings.json  changed on laptop
  Or keep this machine's: dotlens capture --keep-live <path>

Changed on both sides; choose for each:
  ~/.zshrc  changed here and on laptop
  Keep this machine's:  dotlens capture --keep-live <path>
  Take the data repo's: dotlens apply --take-snapshot <path>
  Merge the two:        dotlens apply --merge <path>

1 file in sync.
```

| Command | What it does |
| --- | --- |
| `dotlens status` | Every tracked file that differs, grouped by what to do about it. `--all` lists clean ones too |
| `dotlens capture [paths]` | Copy this machine's changes into the data repo and commit them |
| `dotlens apply [paths]` | Write the data repo's changes onto this machine, after a backup |
| `dotlens push` / `pull` | Share commits with the remote. Push scans every outgoing commit; pull fast-forwards, and `pull --rebase` puts this machine's commits after the remote's when both moved on |
| `dotlens track <path>` | Start tracking a file or folder, or one more path inside a tracked one, and capture it in the same commit (`capture_on_track = false` in the machine config tracks only). `--all` takes all of a folder: more than its recipe's files, or the rest of one that's partly tracked. A link into another git repo is replaced with a real copy of what it leads to; `--keep-link` tracks the link |
| `dotlens ignore <path>` | Leave a path inside a tracked folder out from now on, and remove its copy from the repo |
| `dotlens untrack <path>` | Stop tracking a whole file or folder: its copies leave the repo, the files here stay |
| `dotlens undo` | Put back what the last apply or merge replaced, or the links the last `track` did (`--list` shows the backups) |
| `dotlens rules [recipe]` | Show what dotlens always leaves out, and the recipes |

Writes show their plan and ask once. Pass `--yes` in scripts; without a terminal and without
`--yes`, nothing is written.

When a file changed on both sides, dotlens never picks for you. Keep this machine's version, take
the repo's, or merge the two: `apply --merge` runs a real three-way merge against the version
both machines last agreed on, and opens your git `merge.tool` only if git can't merge on its own.
It shows what changes here and what the other machines get, names any line the merge drops, then
writes the result here (after a backup) and captures it in one commit.

## Already have a dotfiles repo?

Keep it: dotlens doesn't read it, and doesn't change it. It tracks files where they are in your home
folder, whatever put them there, and keeps its copies in a repo of its own.

1. Start with a new folder: `dotlens init ~/dotlens-data` (`~/dotfiles` may be your old repo).
2. Track each file or folder: `dotlens track ~/.zshrc`, `dotlens track ~/.config/nvim`.
3. Stop the old tool from writing the same files, so the two don't undo each other's changes:

| You use | What to do |
| --- | --- |
| GNU Stow, or a script that makes links | Your home has links; the real files are in the old repo. `dotlens track` replaces the link in your home with a real copy of the file, after a backup, and saves its own copy in your dotlens repo. Nothing changes in the old repo, and `dotlens undo` puts the link back. Then take those files out of their Stow package: Stow refuses a whole package when a file it would link is a real one |
| chezmoi | Track the files, then `chezmoi forget ~/.zshrc`. dotlens has no templates or encryption: it syncs each file as it is on this machine |
| yadm, or a bare repo with home as its work tree | Track the files, then `yadm rm --cached ~/.zshrc` |
| A repo and a copy script | Track the files, then take them out of the script |

If you want the link itself on every machine, because the repo it leads to is at the same place on
each, use `dotlens track --keep-link`.

## How it works

- **The data repo** is an ordinary git repo with `dotlens.toml` at the top and one folder per
  profile. A machine picks the profiles it uses: `base` everywhere, `work` on the work laptop.

  ```
  ~/dotfiles/
    dotlens.toml
    base/.zshrc
    base/.gitconfig
    base/.claude/CLAUDE.md
    base/.claude/settings.json
    work/.config/git/profile
  ```

- **`dotlens.toml`** lists what's tracked, and you can edit it by hand: dotlens keeps your
  comments. Every list a folder entry uses is written out, even when it's empty.

  ```toml
  version = 1

  [profiles.base]

  [[entry]]
  profile = "base"
  target = "~/.zshrc"

  [[entry]]
  profile = "base"
  target = "~/.claude"
  recipe = { name = "claude", version = 1 } # lists from the claude recipe; see it with `dotlens rules claude`
  include = ["CLAUDE.md", "settings.json", "keybindings.json"]
  added = ["skills/"]
  ignore = ["skills/synced/"]
  ```

- **Sync state** stays on each machine (`~/.local/state/dotlens/`): the hash of every file as of
  its last capture or apply, or of a pull that found it already the same. That's the base of the
  three-way compare, and it never goes in the repo.
- **Copies, not links.** Apps that save by replacing a file break symlinks, and links let app
  caches leak into the repo. Live files stay real files.

## Recipes

Folders that apps rewrite as you use them (`~/.claude`, `~/.pi/agent`, VS Code's `User` folder)
get a recipe: a short list of the config files worth sharing. Recipes start small. Tracking
`~/.claude` takes `CLAUDE.md`, `settings.json` and `keybindings.json`,
and never `.credentials.json`, `projects/` or `history.jsonl`. Then it lists the folders you
could add, such as `skills/` or `agents/`. Add one with `dotlens track ~/.claude/skills`; take it
back with `dotlens ignore`. `dotlens track ~/.claude --all` takes the whole folder instead, without
the recipe: new files in it then wait in Capture.

`dotlens rules claude` shows a recipe in full, and `dotlens rules` shows the lists every folder gets
(secrets, logs, caches, `node_modules/`, state files).

## Compared with

| | dotlens | chezmoi | GNU Stow | yadm |
| --- | --- | --- | --- | --- |
| Files under their real names in the repo | Yes | No (`dot_zshrc`, `private_…`) | Yes | Yes |
| Live files are real files, not symlinks | Yes | Yes | No | Yes (home is the work tree) |
| Merge against the version both machines last synced | Yes | No (merges against the source) | No | Yes (it's git) |
| Suggests config to track when you set up | Yes | No | No | No |
| Full-screen view built in | Yes | No | No | No |
| Secret scan | On capture and push | Warns when you add a file | No | No |
| Undo what it wrote to your home | `dotlens undo` | No command for it | `stow -D` removes the links | Through git |
| Templates and encryption | No | Yes | No | Yes |

## Support dotlens

dotlens is free and open source. If it saves you time, you can
[leave a one-time tip or sponsor it monthly](https://github.com/sponsors/J-HernandezInzunza) on
GitHub (the **Sponsor** button at the top of this page). A few dollars helps.

## License

[MIT](LICENSE)
