# laptop uses personal; work is ready in the data repo, with another git email and shell.
personal='[user]\n    name = Sam\n    email = sam@example.com\n'
work='[user]\n    name = Sam\n    email = sam@work.example.com\n'
put laptop .gitconfig "$personal"
put laptop .zshrc 'export EDITOR=nvim\nalias dev="cd ~/code/blog"\n'
laptop capture --yes
laptop profile add work --copy
laptop profile use work --yes
put laptop .gitconfig "$work"
put laptop .zshrc 'export EDITOR=nvim\nalias dev="cd ~/work/api"\n'
laptop capture --yes
laptop push --yes
laptop profile use personal --yes
laptop apply --yes
