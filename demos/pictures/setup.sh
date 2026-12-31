# mini has something in every panel: a change of its own, two of laptop's, a conflict, a new file.
# laptop also added a work profile.
gitconfig='[user]\n    name = Sam\n    email = sam@example.com\n[init]\n    defaultBranch = main\n[core]\n'
put mini .gitconfig "$gitconfig"'    editor = vim\n    pager = less\n[pull]\n    ff = only\n'
put mini .claude/CLAUDE.md '# How I work\n\n- Run the tests before you say it is done.\n'
put mini .config/nvim/init.lua 'vim.opt.number = true\nvim.opt.expandtab = true\n'
mini track .config/nvim --yes
mini capture .gitconfig .claude/CLAUDE.md --yes
mini push --yes
laptop pull
laptop apply --yes

laptop profile add work --copy
put laptop .claude/settings.json '{\n  "model": "opus",\n  "theme": "dark"\n}\n'
put laptop .claude/CLAUDE.md '# How I work\n\n- Run the tests before you say it is done.\n- Keep commits small.\n'
put laptop .zshrc 'export EDITOR=vim\nalias ll="ls -l"\n\nexport PAGER=most\n'
laptop capture --yes
laptop push --yes

put mini .gitconfig "$gitconfig"'    editor = nvim\n    pager = delta\n[pull]\n    rebase = true\n[push]\n    autoSetupRemote = true\n[fetch]\n    prune = true\n[alias]\n    st = status --short\n    last = log -1 --stat\n    graph = log --oneline --graph\n    amend = commit --amend --no-edit\n'
put mini .zshrc 'export EDITOR=nvim\nalias ll="ls -l"\n\nexport PAGER=less\n'
put mini .config/ghostty/themes/dusk 'background = 1d1b26\n'
mini pull
