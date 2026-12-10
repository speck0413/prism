#!/usr/bin/env bash
# Phone-size end-to-end test of `prism web` against the fake claude used by the rpc tests.
# Needs node and the `playwright` package on NODE_PATH (browsers already installed). Not part of
# `cargo test`. Usage: crates/prism/tests/web-e2e/run.sh   (builds prism first)
#   PRISM_BIN=...      prism binary (default: cargo build, then target/debug/prism)
#   WEB_SHOTS=DIR      where screenshots go (default: target/web-shots)
#   WEB_E2E_TMP=DIR    parent of the work folder (default: $TMPDIR or /tmp)
#   WEB_BROWSER=chromium|webkit (default chromium; webkit needs its system libraries)
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../../.." && pwd)
if [ -z "${PRISM_BIN:-}" ]; then
  (cd "$repo" && cargo build -q -p prism)
  PRISM_BIN="${CARGO_TARGET_DIR:-$repo/target}/debug/prism"
fi
work=$(mktemp -d "${WEB_E2E_TMP:-${TMPDIR:-/tmp}}/prism-web-e2e.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir -p "$work"/{bin,t,state,cache/prism,root/demo,root/other}
cp "$repo/crates/prism-core/tests/fixtures/remote/claude" "$work/bin/claude"
chmod +x "$work/bin/claude"
echo '{}' > "$work/catalogue.json"
echo '{"label":"Claude Code","cli_version":"9.9.9","model":"seed","input_total":1,"ts":"t"}' > "$work/cache/prism/cli-fingerprints.jsonl"
# The browsers stay where Playwright put them (the test moves XDG_CACHE_HOME).
export PLAYWRIGHT_BROWSERS_PATH="${PLAYWRIGHT_BROWSERS_PATH:-${XDG_CACHE_HOME:-$HOME/.cache}/ms-playwright}"
export PRISM_CLAUDE_BIN="$work/bin/claude" PRISM_TEST_DIR="$work/t" PRISM_NO_TMUX=1 \
  PRISM_STATE_DIR="$work/state" PRISM_LINK_DIR="$work/links" PRISM_TRUST_DIR="$work/trust" \
  PRISM_CATALOGUE_URL="file://$work/catalogue.json" XDG_CACHE_HOME="$work/cache" \
  PRISM_CLAUDE_VERSIONS="$work/versions"
# Never let a real claude on PATH take part.
PATH=$(printf '%s' "$PATH" | tr ':' '\n' | while read -r d; do [ -e "$d/claude" ] || printf '%s:' "$d"; done)
export PATH="${PATH%:}"
for p in demo other; do (cd "$work/root/$p" && "$PRISM_BIN" init >/dev/null); done
export PRISM_BIN WEB_ROOT="$work/root" WEB_SHOTS="${WEB_SHOTS:-${CARGO_TARGET_DIR:-$repo/target}/web-shots}"
mkdir -p "$WEB_SHOTS"
node "$here/e2e.cjs"
echo "screenshots: $WEB_SHOTS"
