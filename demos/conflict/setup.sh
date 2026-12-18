# Both machines changed ~/.zshrc: mini shared its editor, laptop changed its pager.
put mini .zshrc 'export EDITOR=nvim\nalias ll="ls -l"\n\nexport PAGER=less\n'
mini capture --yes
mini push --yes
put laptop .zshrc 'export EDITOR=vim\nalias ll="ls -l"\n\nexport PAGER=most\n'
