# Something in every panel on mini: its own changes, laptop's, a conflict, a new file.
put laptop .claude/settings.json '{\n  "model": "opus",\n  "theme": "dark"\n}\n'
put laptop .zshrc 'export EDITOR=vim\nalias ll="ls -l"\n\nexport PAGER=most\n'
laptop capture --yes
laptop push --yes
put mini .gitconfig '[core]\n    pager = less\n[pull]\n    rebase = true\n'
put mini .zshrc 'export EDITOR=nvim\nalias ll="ls -l"\n\nexport PAGER=less\n'
put mini .config/ghostty/themes/dusk 'background = 1d1b26\n'
