#!/bin/sh
# Retakes the images from the demos' throwaway machines, light and dark, with VHS and Chrome.
#
#   sh demos/shots.sh                 the README's images and the icon, into assets/
#   sh demos/shots.sh --site <dir>    every image at twice the size, for the tools site
#
# Each demos/<demo>/<name>.shots is a tape that starts with dotlens open on mini, in that demo's
# world. A `Shot <name>` line saves the screen as <name>-light.png and <name>-dark.png.
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
README_SHOTS="overview merge"

case "${1:-}" in
  "") SITE= SCALE=1 OUT="$ROOT/assets"
    # A little wider: the columns come out narrower at this size, and "changed on laptop" gets cut.
    WIDTH=1160 ;;
  --site)
    [ $# -eq 2 ] || { echo "usage: shots.sh [--site <dir>]" >&2; exit 1; }
    SITE=1 SCALE=2 WIDTH=2280
    mkdir -p "$2"
    OUT=$(cd "$2" && pwd) ;;
  *) echo "usage: shots.sh [--site <dir>]" >&2; exit 1 ;;
esac
command -v vhs > /dev/null || { echo "shots.sh needs vhs: brew install vhs" >&2; exit 1; }
cargo build -q -p dotlens --manifest-path "$ROOT/Cargo.toml"
. "$ROOT/demos/lib.sh"

# A timezone in which it's 9:41 now, so "Backup from today 9:41" is the same in every run.
clock() {
  now=$(date -u +'%H %M %S')
  set -- $now
  secs=$(( (9 * 3600 + 41 * 60) - (${1#0} * 3600 + ${2#0} * 60 + ${3#0}) ))
  # POSIX writes the zones ahead of UTC with a minus.
  sign=-
  [ $secs -ge 0 ] || { sign=+; secs=$((-secs)); }
  printf 'DEMO%s%02d:%02d:%02d' "$sign" $((secs / 3600)) $((secs % 3600 / 60)) $((secs % 60))
}

# take <tape> <light|dark>, in a subshell: the two themes run side by side, each in its own world.
take() (
  dir=$(dirname "$1")
  trap 'rm -rf "${SANDBOX:-}"' EXIT
  world
  . "$dir/setup.sh"
  [ "$2" = light ] && theme="Catppuccin Latte" || theme="Catppuccin Mocha"
  {
    echo 'Output shots.gif'
    cat "$ROOT/demos/settings.tape"
    echo "Set Theme \"$theme\""
    echo "Set FontSize $((16 * SCALE))"
    echo "Set Width $WIDTH"
    echo "Set Height $((787 * SCALE))"
    echo "Set Padding $((12 * SCALE))"
    grep '^Set ' "$1" || true
    echo "Type \"source $SANDBOX/demo.bashrc\""
    echo 'Enter'
    echo 'Type "on mini"'
    echo 'Enter'
    echo "Type \"dotlens --theme $2\""
    echo 'Enter'
    echo 'Wait+Screen /files in sync|4 Tracked/'
    echo 'Sleep 1s'
    # The screen settles before a shot, and VHS saves it with the next frame.
    grep -v '^Set ' "$1" |
      sed "s/^Shot \(.*\)/Sleep 1s\nScreenshot \1-$2.png\nSleep 500ms/"
  } > "$SANDBOX/shots.tape"
  (cd "$SANDBOX" && TZ=$(clock) vhs -q shots.tape)
  for name in $(sed -n 's/^Shot //p' "$1"); do
    case " $README_SHOTS " in *" $name "*) ;; *) [ "$SITE" ] || continue ;; esac
    cp "$SANDBOX/$name-$2.png" "$OUT/"
    echo "$OUT/$name-$2.png"
  done
)

for tape in "$ROOT"/demos/*/*.shots; do
  # Only the tapes with a README image, unless it's the site's set.
  wanted=$SITE
  for name in $README_SHOTS; do
    if grep -qx "Shot $name" "$tape"; then wanted=1; fi
  done
  [ "$wanted" ] || continue
  take "$tape" light &
  light=$!
  take "$tape" dark &
  dark=$!
  wait $light
  wait $dark
done
[ -z "$SITE" ] || exit 0

# The icon, from its SVG.
CHROME=${CHROME_PATH:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}
[ -x "$CHROME" ] || { echo "no Chrome for the icon: set CHROME_PATH" >&2; exit 1; }
SANDBOX=$(mktemp -d "${TMPDIR:-/tmp}/dotlens-icon.XXXXXX")
trap 'rm -rf "$SANDBOX"' EXIT
printf '<style>body{margin:0}svg{display:block;width:512px}</style>%s' \
  "$(cat "$ROOT/assets/icon.svg")" > "$SANDBOX/icon.html"
"$CHROME" --headless=new --disable-gpu --hide-scrollbars --no-first-run \
  --user-data-dir="$SANDBOX/chrome" --force-device-scale-factor=1 --window-size=512,512 \
  --default-background-color=00000000 --screenshot="$OUT/icon.png" \
  "file://$SANDBOX/icon.html" 2> /dev/null
echo "$OUT/icon.png"
