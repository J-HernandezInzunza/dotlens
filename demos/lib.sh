# The demos' world: two throwaway machines, mini and laptop, in sync through a bare "hub" repo
# in one temp folder. Nothing here touches your own config: every machine has its own home.
#
#   . demos/lib.sh
#   world                  # builds it; sets $SANDBOX
#   mini capture --yes     # dotlens on a machine, as a command
#   at mini .zshrc         # a file's path in a machine's home

: "${ROOT:?set ROOT to the dotlens checkout}"

# `dotlens` on one machine: its home, its config, run from its home folder.
machine_command() {
  name=$1
  cat > "$SANDBOX/bin/$name" <<SH
#!/bin/sh
H="$SANDBOX/$name"
export HOME="\$H" XDG_CONFIG_HOME="\$H/.config" XDG_STATE_HOME="\$H/.local/state"
export GIT_CONFIG_GLOBAL="$SANDBOX/gitconfig" GIT_CONFIG_NOSYSTEM=1
export GIT_AUTHOR_NAME=Demo GIT_AUTHOR_EMAIL=demo@example.com
export GIT_COMMITTER_NAME=Demo GIT_COMMITTER_EMAIL=demo@example.com
cd "\$H"
exec "$ROOT/target/debug/dotlens" "\$@"
SH
  chmod +x "$SANDBOX/bin/$name"
  # The same, named `dotlens`, for the recordings' prompt.
  mkdir -p "$SANDBOX/on/$name"
  ln -s "$SANDBOX/bin/$name" "$SANDBOX/on/$name/dotlens"
}

mini() { "$SANDBOX/bin/mini" "$@" < /dev/null > /dev/null; }
laptop() { "$SANDBOX/bin/laptop" "$@" < /dev/null > /dev/null; }
at() { printf '%s/%s/%s' "$SANDBOX" "$1" "$2"; }
# put <machine> <path> <contents>: contents with \n for line breaks.
put() { mkdir -p "$(dirname "$(at "$1" "$2")")"; printf '%b' "$3" > "$(at "$1" "$2")"; }

world() {
  SANDBOX=$(mktemp -d "${TMPDIR:-/tmp}/dotlens-demo.XXXXXX")
  # Its real path: macOS's temp folder is a link, and home wouldn't show as ~ through it.
  SANDBOX=$(cd "$SANDBOX" && pwd -P)
  mkdir -p "$SANDBOX/bin" "$SANDBOX/mini" "$SANDBOX/laptop"
  : > "$SANDBOX/gitconfig"
  git init -q --bare -b main "$SANDBOX/hub.git"
  machine_command mini
  machine_command laptop

  put mini .zshrc 'export EDITOR=vim\nalias ll="ls -l"\n\nexport PAGER=less\n'
  put mini .gitconfig '[core]\n    pager = less\n'
  put mini .claude/settings.json '{\n  "model": "sonnet",\n  "theme": "dark"\n}\n'
  put mini .config/ghostty/config 'theme = catppuccin-mocha\nfont-size = 14\n'
  mini init dotfiles --machine mini --profile personal --yes
  mini track .config/ghostty --yes
  mini capture --yes
  git -C "$(at mini dotfiles)" remote add origin "$SANDBOX/hub.git"
  mini push --yes

  laptop clone "$SANDBOX/hub.git" --machine laptop
  laptop apply --yes

  # The recordings' shell: `on mini` / `on laptop` switches machine, home and prompt.
  cat > "$SANDBOX/demo.bashrc" <<SH
on() {
  export PATH="$SANDBOX/on/\$1:\$BASE_PATH" HOME="$SANDBOX/\$1" GIT_CONFIG_NOSYSTEM=1
  unset XDG_CONFIG_HOME GIT_CONFIG_GLOBAL
  cd
  PS1="\\[\\e[1;34m\\]\$1\\[\\e[0m\\] \\\$ "
  clear
}
BASE_PATH=\$PATH
set +m
SH
}
