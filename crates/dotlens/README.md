# dotlens

Your dotfiles, in plain sight.

dotlens keeps your config files in sync across your machines, and shows you what's going on: what
you track, what changed and on which machine, and exactly what's about to be written. It leaves out
caches and known secret files, and backs up whatever it replaces on your machine. Your files stay
ordinary files, under their own names, in a git repo you own. There's no template language to learn
and no symlinks to manage.

```sh
cargo install dotlens
dotlens init
```

It needs `git` 2.31 or newer. The guide, with the full-screen view and the comparison with other
tools, is in the [repository](https://github.com/J-HernandezInzunza/dotlens).
