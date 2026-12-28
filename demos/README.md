# Demos

Short recordings of dotlens, made with [VHS](https://github.com/charmbracelet/vhs). Each one runs
in a fresh world of two throwaway machines, `mini` and `laptop`, in sync through a local repo
that stands in for the remote. Nothing touches your own config.

```sh
brew install vhs
sh demos/record.sh                   # every demo, into target/demos/
sh demos/record.sh intro             # one
```

| Demo | Shows |
| --- | --- |
| `intro` | A change captured and pushed on mini, then pulled and applied on laptop |
| `daily` | laptop brings in mini's change and shares its own |
| `conflict` | A file changed on both machines, merged in one step |
| `live` | The view refreshing while an app rewrites its config |
| `secret` | A token held back from the data repo, with how to allow it |
| `tour` | The whole loop on one machine: capture, push past the other machine's commit, apply, merge |

## Images

After a change to the screen, retake the README's images and the icon, then look at them:

```sh
sh demos/shots.sh                          # into assets/, light and dark
sh demos/shots.sh --site target/site-shots # every image at twice the size, for the tools site
```

They come from the demos' worlds: `demos/<demo>/<name>.shots` has the keys, and each `Shot` line
saves one image in both themes. The icon is drawn from `assets/icon.svg` with Chrome (or
`CHROME_PATH`). The text uses the fonts on your machine, so retake them all on the same one.

## Adding one

Make a folder with two files:

- `setup.sh`: what's changed where, on top of the shared world (`lib.sh`). `put <machine> <path>
  <contents>` writes a file in a machine's home; `mini …` and `laptop …` run dotlens there.
- `demo.tape`: the keys, in VHS's tape language. It starts hidden: type `on mini` (or `on
  laptop`), press `Enter`, then `Show`. Switch machines the same way, inside `Hide` and `Show`.
  `@SANDBOX@` stands for the world's folder. A caption is one line, `Note "# what happens
  next"`: it's typed quickly, then held so there's time to read it.

## Tweaking

- Captions: `NOTE_SPEED` (how fast they type) and `NOTE_HOLD` (how long they stay before the next
  key) at the top of `record.sh`, or for one run: `NOTE_HOLD=4s sh demos/record.sh intro`.
- Everything else typed (`dotlens`, keys): `TypingSpeed` in `settings.tape`, with the window
  size, font and theme.
- One demo's pauses: the `Sleep` lines in its `demo.tape`.
