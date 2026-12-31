# Contributing to dotlens

For anything bigger than a small fix, [open an issue](https://github.com/J-HernandezInzunza/dotlens/issues)
first, so we agree on it before you write it.

## Setup

You need a recent stable Rust and `git` 2.31 or newer.

```sh
git clone https://github.com/J-HernandezInzunza/dotlens
cd dotlens
cargo build
```

`target/debug/dotlens` reads and writes your real home folder. To try a change, use the two throwaway
machines the [demos](demos/README.md) run on, `mini` and `laptop`:

```sh
ROOT=$PWD && . demos/lib.sh && world
"$SANDBOX/bin/mini" status --all
```

## Before you open a pull request

CI runs these on macOS and Linux:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

- **Test first.** A test fails before the code that makes it pass. Tests run in temp folders, never in a
  real home.
- **Changing how machines sync?** CI tries the same few random two-machine sequences every time. Try many new
  ones: `TWO_MACHINES_SEQUENCES=1000 cargo test -p dotlens-core --test two_machines`,
  about 15 minutes.
- **Made-up config only.** No real config files, tokens or usernames in tests, screenshots or examples.
- **One change per pull request**, on a branch from `main`. Say what you checked and what you didn't.
  It's merged with a merge commit once CI is green and it's been reviewed.
- **Start the title with the kind of change** (`feat:`, `fix:`, `docs:`, `chore:`), and word the rest for
  someone who uses dotlens: the release notes list the titles.
- **If the full-screen view looks different**, say so in the pull request: the README's [pictures and videos](demos/README.md#the-readmes-pictures-and-videos)
  need making again.

## Where things are

| Folder | What it holds |
| --- | --- |
| `crates/dotlens-core` | The engine: it scans, compares, captures and applies |
| `crates/dotlens-tui` | The full-screen view |
| `crates/dotlens` | The command line |
| [`crates/dotlens-core/recipes`](crates/dotlens-core/recipes/README.md) | The recipes, and how to add or change one |
| [`demos`](demos/README.md) | Recordings of the view, and how to make one |

Maintainers release by following [RELEASING.md](RELEASING.md).
