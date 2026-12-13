#!/usr/bin/env bash
# One paid turn per installed harness. Run after cargo build -p prism.
set -eu
repo=$(cd "$(dirname "$0")/.." && pwd)
bin=${PRISM_BIN:-${CARGO_TARGET_DIR:-$repo/target}/debug/prism}
case $bin in /*) ;; *) bin=$PWD/$bin ;; esac
test -x "$bin" || { echo "Build Prism first or set PRISM_BIN." >&2; exit 1; }
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export PRISM_PREFS_DIR="$work/prefs" PRISM_STATE_DIR="$work/state" PRISM_NO_TMUX=1
status=0
for harness in claude opencode codex pi agy; do
  mkdir "$work/$harness"
  cd "$work/$harness"
  echo "=== $harness ==="
  if "$bin" init >/dev/null && "$bin" models list "$harness" --probe; then
    echo "PASS $harness"
  else
    echo "FAIL $harness"
    status=1
  fi
done
exit "$status"
