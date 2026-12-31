#!/bin/sh
# Records the demos with VHS (https://github.com/charmbracelet/vhs), each in a fresh world of
# throwaway machines: a GIF in dark and one in light, or the pictures a tape takes.
#
#   sh demos/record.sh                 every demo, into target/demos/
#   sh demos/record.sh intro tour      just these
#   sh demos/record.sh -o <dir> intro  into another folder
#   THEMES=dark sh demos/record.sh     in one theme
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
OUT="$ROOT/target/demos"
# A tape's `Note "# ..."` lines are its captions: typed at NOTE_SPEED, then held for NOTE_HOLD
# so there's time to read them. Override for one run: NOTE_HOLD=4s sh demos/record.sh intro
NOTE_SPEED=${NOTE_SPEED:-15ms}
NOTE_HOLD=${NOTE_HOLD:-2.5s}
THEMES=${THEMES:-dark light}
if [ "${1:-}" = "-o" ]; then
  OUT=$(cd "$2" && pwd)
  shift 2
fi
if [ $# -eq 0 ]; then
  for dir in "$ROOT"/demos/*/; do
    set -- "$@" "$(basename "$dir")"
  done
fi
command -v vhs > /dev/null || { echo "record.sh needs vhs: brew install vhs" >&2; exit 1; }
mkdir -p "$OUT"
cargo build -q -p dotlens --manifest-path "$ROOT/Cargo.toml"
. "$ROOT/demos/lib.sh"

# record <demo> <theme>
record() {
  demo=$1 theme=$2
  dir="$ROOT/demos/$demo"
  [ -f "$dir/demo.tape" ] || { echo "no demo named $demo" >&2; exit 1; }
  world
  . "$dir/setup.sh"
  # The full-screen view's colors follow the terminal's.
  for machine in mini laptop; do
    config="$(at "$machine" .config/dotlens/config.toml)"
    sed "s/^theme = .*/theme = \"$theme\"/" "$config" > "$config.new"
    mv "$config.new" "$config"
  done
  {
    echo "Output $demo.gif"
    cat "$ROOT/demos/settings.tape" "$ROOT/demos/$theme.tape"
    # A demo's own window, over the shared one.
    [ ! -f "$dir/settings.tape" ] || cat "$dir/settings.tape"
    echo 'Hide'
    echo "Type \"source '$SANDBOX/demo.bashrc'\""
    echo 'Enter'
    sed "s|@SANDBOX@|'$SANDBOX'|g" "$dir/demo.tape" |
      awk -v speed="$NOTE_SPEED" -v hold="$NOTE_HOLD" '
        /^Note / { sub(/^Note /, ""); print "Type@" speed " " $0; print "Enter"; print "Sleep " hold; next }
        { print }'

  } > "$SANDBOX/$demo.tape"
  # The tape's shell starts with mini's `dotlens` and a home of its own, so one that can't load
  # demo.bashrc still never reaches yours. A folder with a colon can't be on the PATH.
  mkdir "$SANDBOX/home"
  (
    cd "$SANDBOX"
    export HOME="$SANDBOX/home" PATH="$SANDBOX/on/mini:$PATH"
    [ "$(command -v dotlens)" = "$SANDBOX/on/mini/dotlens" ] ||
      { echo "can't put $SANDBOX/on/mini on the PATH; try another TMPDIR" >&2; exit 1; }
    vhs -q "$demo.tape"
  )
  # A tape that takes pictures (`Screenshot name.png`) is only for those.
  shots=$(cd "$SANDBOX" && ls -- *.png 2> /dev/null || true)
  for file in ${shots:-"$demo.gif"}; do
    out="$OUT/${file%.*}-$theme.${file##*.}"
    cp "$SANDBOX/$file" "$out"
    echo "$out"
  done
  rm -rf "$SANDBOX"
}

for demo in "$@"; do
  for theme in $THEMES; do
    # On its own, so a world's names don't reach the next one.
    (record "$demo" "$theme")
  done
done
