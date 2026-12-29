#!/bin/sh
# Records the demos as GIFs with VHS (https://github.com/charmbracelet/vhs), each in a fresh
# world of throwaway machines.
#
#   sh demos/record.sh                 every demo, into target/demos/
#   sh demos/record.sh intro tour      just these
#   sh demos/record.sh -o <dir> intro  into another folder
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
OUT="$ROOT/target/demos"
# A tape's `Note "# ..."` lines are its captions: typed at NOTE_SPEED, then held for NOTE_HOLD
# so there's time to read them. Override for one run: NOTE_HOLD=4s sh demos/record.sh intro
NOTE_SPEED=${NOTE_SPEED:-15ms}
NOTE_HOLD=${NOTE_HOLD:-2.5s}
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

for demo in "$@"; do
  dir="$ROOT/demos/$demo"
  [ -f "$dir/demo.tape" ] || { echo "no demo named $demo" >&2; exit 1; }
  world
  . "$dir/setup.sh"
  {
    echo "Output $demo.gif"
    cat "$ROOT/demos/settings.tape"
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
  cp "$SANDBOX/$demo.gif" "$OUT/$demo.gif"
  echo "$OUT/$demo.gif"
  rm -rf "$SANDBOX"
done
