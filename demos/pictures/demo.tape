# The README's pictures: every panel, a merge before it's written, and a token held back.
Type "on mini"
Enter
Show

Type "dotlens"
Enter
Sleep 3.5s
Type "j"
Sleep 1s
Screenshot overview.png
Sleep 1s

Type "3"
Sleep 1s
Type "m"
Sleep 2s
Screenshot merge.png
Sleep 1s
Escape
Sleep 1s
Type "qq"
Sleep 1s

# The git config as it's shared, plus a token.
Type "cp ~/dotfiles/personal/.gitconfig ~/.gitconfig"
Enter
Type "printf '[github]\n    token = ghp_a1B2c3D4e5a1B2c3D4e5a1B2c3D4e5a1B2c3\n' >> ~/.gitconfig"
Enter
Type "dotlens"
Enter
Sleep 3s
Type "j"
Sleep 1s
Type " "
Sleep 500ms
Type "c"
Sleep 2s
Screenshot secret.png
Sleep 1s
