# laptop uses work; personal, which mini uses, has another git email and shell.
personal='[user]\n    name = Sam\n    email = sam@example.com\n[github]\n    user = sam\n'
work='[user]\n    name = Sam\n    email = sam@work.example.com\n[commit]\n    gpgsign = true\n'
put laptop .gitconfig "$personal"
put laptop .zshrc 'export EDITOR=nvim\nalias dev="cd ~/code/blog"\n'
laptop capture --yes
laptop profile add work --copy
laptop profile use work --yes
put laptop .gitconfig "$work"
put laptop .zshrc 'export EDITOR=nvim\nalias dev="cd ~/work/api"\nalias vpn="work-vpn up"\n'
laptop capture --yes
laptop push --yes
