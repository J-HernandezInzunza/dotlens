# Demos

Short recordings of dotlens, made with [VHS](https://github.com/charmbracelet/vhs). Each one runs
in a fresh world of two throwaway machines, `mini` and `laptop`, in sync through a local repo
that stands in for the remote. Nothing touches your own config.

```sh
brew install vhs
sh demos/record.sh                   # every demo, into target/demos/
sh demos/record.sh intro             # one
THEMES=dark sh demos/record.sh intro # in one theme
```

Each is recorded twice, for dark and light pages: `intro-dark.gif` and `intro-light.gif`.

| Demo | Shows |
| --- | --- |
| `intro` | A change captured and pushed on mini, then pulled and applied on laptop |
| `daily` | laptop brings in mini's change and shares its own |
| `conflict` | A file changed on both machines, merged in one step |
| `live` | The view refreshing while an app rewrites its config |
| `secret` | A token held back from the data repo, with how to allow it |
| `profile-switch` | A laptop switched from `work` to `personal`, and its git email with it |
| `profile-add` | A profile of its own for a laptop, started as a copy |
| `recipe` | What a recipe takes from an app's folder, and what's left out. A picture, for the README and the recipe guide |
| `tour` | The whole loop on one machine: capture, push past the other machine's commit, apply, merge |

## The README's pictures and videos

`profile-switch` and `profile-add` are its videos. `pictures` takes its three stills (`overview`, `merge` and
`secret`) instead of making a recording, and `recipe` takes one more. When the view or a command's words change, make them again:

```sh
sh demos/record.sh -o assets pictures recipe profile-switch profile-add
```

Then look at each one before you commit it.

## Adding one

Make a folder with these files:

- `setup.sh`: what's changed where, on top of the shared world (`lib.sh`). `put <machine> <path>
  <contents>` writes a file in a machine's home; `mini …` and `laptop …` run dotlens there.
- `demo.tape`: the keys, in VHS's tape language. It starts hidden: type `on mini` (or `on
  laptop`), press `Enter`, then `Show`. Switch machines the same way, inside `Hide` and `Show`.
  `@SANDBOX@` stands for the world's folder, quoted for the shell. A caption is one
  line, `Note "# what happens next"`: it's typed quickly, then held so there's time to read it.
  `Screenshot name.png` takes a picture; a tape with one gives its pictures and no recording.
- `settings.tape`, if it needs a size of its own: it goes over the shared `settings.tape`. Leave a demo that
  opens the TUI at the shared width, so it looks the same everywhere.

## Tweaking

- Captions: `NOTE_SPEED` (how fast they type) and `NOTE_HOLD` (how long they stay before the next
  key) at the top of `record.sh`, or for one run: `NOTE_HOLD=4s sh demos/record.sh intro`.
- Everything else typed (`dotlens`, keys): `TypingSpeed` in `settings.tape`, with the window
  size and font. The colors are in `dark.tape` and `light.tape`.
- One demo's pauses: the `Sleep` lines in its `demo.tape`.
