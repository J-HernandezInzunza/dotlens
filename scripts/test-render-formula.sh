#!/bin/sh
# Checks scripts/render-formula.sh: a valid release renders a formula with every placeholder filled
# and valid Ruby; a pre-release version, a bad checksum or a missing target is refused.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fail() { echo "FAIL: $*" >&2; exit 1; }

targets="aarch64-apple-darwin x86_64-apple-darwin aarch64-unknown-linux-gnu x86_64-unknown-linux-gnu"
mkdir "$work/sums"
i=0
for target in $targets; do
  i=$((i + 1))
  sum=$(printf "%064d" "$i")
  echo "$sum  dotlens-1.2.3-$target.tar.gz" > "$work/sums/dotlens-1.2.3-$target.tar.gz.sha256"
done

"$here/render-formula.sh" 1.2.3 "$work/sums" > "$work/dotlens.rb" || fail "a valid release was refused"
grep -q '@' "$work/dotlens.rb" && fail "a placeholder was left: $(grep '@' "$work/dotlens.rb")"
for target in $targets; do
  grep -q "/download/v1.2.3/dotlens-1.2.3-$target.tar.gz\"\$" "$work/dotlens.rb" || fail "no 1.2.3 download for $target"
done
# Homebrew reads the version from the URLs, and its audit fails on a line that repeats it.
grep -q '^  version ' "$work/dotlens.rb" && fail "the formula repeats its version"
grep -q '"0000000000000000000000000000000000000000000000000000000000000003" # aarch64-unknown-linux-gnu$' \
  "$work/dotlens.rb" || fail "a target's checksum isn't next to its own name"
ruby -c "$work/dotlens.rb" > /dev/null || fail "the formula isn't valid Ruby"

"$here/render-formula.sh" 1.2.3-rc.1 "$work/sums" > /dev/null 2>&1 && fail "a pre-release was accepted"
echo "not-a-sum  x" > "$work/sums/dotlens-1.2.3-x86_64-apple-darwin.tar.gz.sha256"
"$here/render-formula.sh" 1.2.3 "$work/sums" > /dev/null 2>&1 && fail "a bad checksum was accepted"
rm "$work/sums/dotlens-1.2.3-x86_64-apple-darwin.tar.gz.sha256"
"$here/render-formula.sh" 1.2.3 "$work/sums" > /dev/null 2>&1 && fail "a missing target was accepted"
echo "render-formula: ok"
