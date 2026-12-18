# mini shared a git config change; laptop changed its terminal font and hasn't captured it.
put mini .gitconfig '[core]\n    pager = less\n[pull]\n    rebase = true\n'
mini capture --yes
mini push --yes
put laptop .config/ghostty/config 'theme = catppuccin-mocha\nfont-size = 16\n'
