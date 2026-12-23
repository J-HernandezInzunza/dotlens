# dotlens

See your dotfiles before you sync them.

dotlens keeps config files in sync across your machines through a git repo you own. It copies
files, it doesn't link them, and it shows you every change as a diff before it writes anything,
on this machine or in the repo.

```sh
cargo install dotlens
dotlens init
```

It needs `git` 2.31 or newer. The guide, with the full-screen view and the comparison with other
tools, is in the [repository](https://github.com/J-HernandezInzunza/dotlens).
