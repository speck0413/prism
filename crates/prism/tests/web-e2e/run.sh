#!/usr/bin/env bash
# Phone-size end-to-end test of `prism web` against the fake claude used by the rpc tests.
# Needs node and the `playwright` package on NODE_PATH (browsers already installed). Not part of
# `cargo test`. Usage: crates/prism/tests/web-e2e/run.sh   (builds prism first)
#   PRISM_BIN=...      prism binary (default: cargo build, then target/debug/prism)
#   WEB_SHOTS=DIR      where screenshots go (default: target/web-shots)
#   WEB_E2E_TMP=DIR    parent of the work folder (default: $TMPDIR or /tmp)
#   WEB_BROWSER=chromium|webkit (default chromium; webkit needs its system libraries)
#   REMOTE_SHOTS=DIR   screenshots of Settings > Remote access (default: $WEB_SHOTS/remote)
#   PUSH_SHOTS=DIR     screenshots of Settings > Notifications (default: $WEB_SHOTS/push)
#   VIEWER_SHOTS=DIR   screenshots of the in-app viewer (default: $WEB_SHOTS/viewer)
#   ACTS_SHOTS=DIR     screenshots of the message actions (default: $WEB_SHOTS/actions)
#   MS_SHOTS=DIR       screenshots of Settings > Models > Model servers (default: $WEB_SHOTS/modelserver)
#   DM_SHOTS=DIR       screenshots of Settings > Document models (default: $WEB_SHOTS/docmodels)
#   FOLDERS_SHOTS=DIR  screenshots of Add a project on an iPhone (default: $WEB_SHOTS/folders)
#   WEB_E2E_ONLY=clean-install|main|remote|push|viewer|actions|modelserver|actions-ios|docmodels|folders  run one of the scripts
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../../.." && pwd)
if [ -z "${PRISM_BIN:-}" ]; then
  (cd "$repo" && cargo build -q -p prism)
  PRISM_BIN="${CARGO_TARGET_DIR:-$repo/target}/debug/prism"
fi
work=$(mktemp -d "${WEB_E2E_TMP:-${TMPDIR:-/tmp}}/prism-web-e2e.XXXXXX")
# Chats and runs started from the page outlive the server (they are detached on purpose): ask each
# session holder to stop, then end what is still running from this work folder, and only that.
cleanup() {
  for c in "$work"/*/*/.prism/runs/live/*/control; do [ -e "$c" ] && echo stop >> "$c"; done
  sleep 1
  for pid in $(ls /proc 2>/dev/null | grep -E '^[0-9]+$'); do
    [ "$pid" = "$$" ] && continue
    cwd=$(readlink "/proc/$pid/cwd" 2>/dev/null) || continue
    case "$cwd" in "$work"|"$work"/*) ;; *) continue ;; esac
    tr '\0' ' ' < "/proc/$pid/cmdline" 2>/dev/null | grep -qE "^($PRISM_BIN (session serve|run|flow)|/bin/(ba)?sh $work/bin/(claude|pi))" && kill "$pid" 2>/dev/null || true
  done
  rm -rf "$work"
}
trap cleanup EXIT
mkdir -p "$work"/{bin,t,state,cache/prism,aroot/acts,aroot/garden,mroot/ms,iroot/acts,root/demo,root/other,root/build,root/stuck,outside/faraway,proot/notify,home/shop,home/.hidden}
cp "$repo/crates/prism-core/tests/fixtures/remote/claude" "$work/bin/claude"
chmod +x "$work/bin/claude"
# A fake pi for models of your own: it notes its arguments in the project's scratch folder
# (.prism/tmp, the only place its sandbox lets a chat turn write) and answers in one line.
cat > "$work/bin/pi" <<'SH'
#!/bin/sh
if [ "$1" = "--list-models" ] && [ -e "$(dirname "$0")/pi-list-fails" ]; then echo "the model cache is locked" >&2; exit 1; fi
if [ "$1" = "--list-models" ]; then printf "%s\n" "openai swift 128K 16K yes yes" "anthropic hidden 128K 16K yes yes"; exit 0; fi
if [ "$1" = "--version" ]; then echo "0.0.0-fake"; exit 0; fi
n=$(( $(cat .prism/tmp/.pi-n 2>/dev/null || echo 0) + 1 )); echo $n > .prism/tmp/.pi-n
printf '%s\0' "$@" > ".prism/tmp/.pi-argv.$n"
cat > /dev/null
for lib in .prism/chats/*/library.docs; do
  [ -f "$lib" ] && "$PRISM_DOCS_BIN" docs search Datasheet -l "$lib" > ".prism/tmp/.pi-search.$n"
done
echo '{"type":"session","version":3,"id":"pi-'$n'","cwd":"."}'
echo '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"pi says hi"}],"usage":{"input":120,"output":10},"stopReason":"stop"}}'
echo '{"type":"agent_settled","aborted":false}'
SH
chmod +x "$work/bin/pi"
# Its search goes through the prism under test, named in full (the sandbox keeps a short PATH).
sed -i "s|\"\$PRISM_DOCS_BIN\"|\"$PRISM_BIN\"|" "$work/bin/pi"
# Real model names, so the model chip and the picker can be checked for them.
cat > "$work/catalogue.json" <<'JSON'
{"anthropic": {"models": {
 "claude-haiku-5-5": {"name": "Haiku 5.5", "release_date": "2026-10-01", "limit": {"context": 200000, "output": 8000}, "cost": {"input": 1.0, "output": 5.0, "cache_read": 0.1, "cache_write": 1.25}},
 "claude-sonnet-5-5": {"name": "Sonnet 5.5", "release_date": "2026-10-02", "limit": {"context": 1000000, "output": 64000}, "cost": {"input": 3.0, "output": 15.0, "cache_read": 0.3, "cache_write": 3.75}},
 "claude-opus-5-5": {"name": "Opus 5.5", "release_date": "2026-10-03", "limit": {"context": 1000000, "output": 64000}, "cost": {"input": 5.0, "output": 25.0, "cache_read": 0.5, "cache_write": 6.25}}}}}
JSON
echo '{"label":"Claude Code","cli_version":"9.9.9","model":"seed","input_total":1,"ts":"t"}' > "$work/cache/prism/cli-fingerprints.jsonl"
# The browsers stay where Playwright put them (the test moves XDG_CACHE_HOME).
export PLAYWRIGHT_BROWSERS_PATH="${PLAYWRIGHT_BROWSERS_PATH:-${XDG_CACHE_HOME:-$HOME/.cache}/ms-playwright}"
# This run's own config and state, so projects registered by an earlier run (or another suite)
# never show up in it.
export XDG_CONFIG_HOME="$work/xdg-config" XDG_STATE_HOME="$work/xdg-state"
mkdir -p "$XDG_CONFIG_HOME" "$XDG_STATE_HOME"
export PRISM_CLAUDE_BIN="$work/bin/claude" PRISM_PI_BIN="$work/bin/pi" PRISM_TEST_DIR="$work/t" PRISM_NO_TMUX=1 \
  PRISM_STATE_DIR="$work/state" PRISM_LINK_DIR="$work/links" PRISM_TRUST_DIR="$work/trust" \
  PRISM_CATALOGUE_URL="file://$work/catalogue.json" XDG_CACHE_HOME="$work/cache" \
  PRISM_CLAUDE_VERSIONS="$work/versions" FAKE_HOOK_TOOL=1
# Never a real tailscale or a real password prompt: fakes that say who this computer is, log
# what they were asked, and run nothing.
cat > "$work/bin/tailscale" <<SH
#!/bin/sh
if [ "\$1" = status ]; then echo '{"BackendState":"Running","Self":{"DNSName":"devai.tail1.ts.net.","TailscaleIPs":["127.0.0.1"]}}'; exit 0; fi
echo "\$*" >> "$work/tailscale.log"
SH
cat > "$work/bin/fake-prompt" <<SH
#!/bin/sh
echo "\$*" >> "$work/prompt.log"
echo "fake prompt ran: \$3"
SH
chmod +x "$work/bin/tailscale" "$work/bin/fake-prompt"
export PRISM_TAILSCALE="$work/bin/tailscale" PRISM_ELEVATE_WITH="$work/bin/fake-prompt" \
  FAKE_TS_LOG="$work/tailscale.log" FAKE_PROMPT_LOG="$work/prompt.log"
# A fake codex for the sign-in check: `codex login status` answers from a file the test flips and
# notes each call, so a Claude-only setup can be shown to run nothing.
cat > "$work/bin/codex" <<'SH'
#!/bin/sh
echo "$@" >> "$FAKE_CODEX_LOG"
if [ "$1 $2" = "login status" ]; then
  [ "$(cat "$FAKE_CODEX_STATE" 2>/dev/null)" = out ] && { echo "Not logged in"; exit 1; }
  echo "Logged in using ChatGPT"; exit 0
fi
exit 0
SH
chmod +x "$work/bin/codex"
export PRISM_CODEX_BIN="$work/bin/codex" FAKE_CODEX_LOG="$work/codex.log" FAKE_CODEX_STATE="$work/codex.state"
echo in > "$FAKE_CODEX_STATE"; : > "$FAKE_CODEX_LOG"
# Never let a real claude on PATH take part.
PATH=$(printf '%s' "$PATH" | tr ':' '\n' | while read -r d; do [ -e "$d/claude" ] || printf '%s:' "$d"; done)
export PATH="${PATH%:}"
for p in demo other build stuck; do (cd "$work/root/$p" && "$PRISM_BIN" init >/dev/null); done
(cd "$work/outside/faraway" && "$PRISM_BIN" init >/dev/null)
(cd "$work/proot/notify" && "$PRISM_BIN" init >/dev/null)
(cd "$work/aroot/acts" && "$PRISM_BIN" init >/dev/null)
(cd "$work/aroot/garden" && "$PRISM_BIN" init >/dev/null)
(cd "$work/mroot/ms" && "$PRISM_BIN" init >/dev/null)
(cd "$work/iroot/acts" && "$PRISM_BIN" init >/dev/null)
# `build` passes its check once the agent made the file; `stuck` never does and asks the person.
python3 - "$work/root" "$work/proot" <<'PY'
import sys, re
root = sys.argv[1]
rules = "# Rules\nThe parser rejects ids over 255. Keep the public API stable.\n"
def edit(name, check, ask):
    cfg = f"{root}/{name}/.prism/prism.toml"
    t = open(cfg).read().replace("fail_if_unavailable = true ", "fail_if_unavailable = false")
    t = re.sub(r'(?m)^test = "cargo test"', f'test = "{check}"', t)
    if ask:
        t = t.replace("auto = true", "auto = false")
    open(cfg, "w").write(t)
    open(f"{root}/{name}/CLAUDE.md", "w").write(rules)
edit("build", "test -f built", False)
edit("stuck", "false", True)
# `other` has a model of your own that pi runs (a provider of pi's, so no address is needed).
with open(f"{root}/other/.prism/prism.toml", "a") as f:
    f.write('\n[models.qwen4]\nbackend = "pi"\nprovider = "lab"\nmodel = "qwen4-35b-a3b"\n')
# The push run (push.cjs) has its own root, so the main run's dashboard counts stay as they are.
root = sys.argv[2]
edit("notify", "false", True)
PY
# The server's home folder, which the folder browser shows (never the real one).
export PRISM_BIN WEB_HOME="$work/home" WEB_ROOT="$work/root" WEB_SHOTS="${WEB_SHOTS:-${CARGO_TARGET_DIR:-$repo/target}/web-shots}"
export REMOTE_SHOTS="${REMOTE_SHOTS:-$WEB_SHOTS/remote}" PUSH_SHOTS="${PUSH_SHOTS:-$WEB_SHOTS/push}" PUSH_ROOT="$work/proot"
export VIEWER_SHOTS="${VIEWER_SHOTS:-$WEB_SHOTS/viewer}" ACTS_SHOTS="${ACTS_SHOTS:-$WEB_SHOTS/actions}" ACTS_ROOT="$work/aroot"
export MS_SHOTS="${MS_SHOTS:-$WEB_SHOTS/modelserver}" MS_ROOT="$work/mroot" IOS_ROOT="$work/iroot"
export DM_SHOTS="${DM_SHOTS:-$WEB_SHOTS/docmodels}" DM_ROOT="$work/root" DM_WORK="$work"
export FOLDERS_SHOTS="${FOLDERS_SHOTS:-$WEB_SHOTS/folders}" FOLDERS_HOME="$work/fhome"
mkdir -p "$WEB_SHOTS" "$REMOTE_SHOTS" "$PUSH_SHOTS" "$VIEWER_SHOTS" "$ACTS_SHOTS" "$MS_SHOTS" "$DM_SHOTS"
only="${WEB_E2E_ONLY:-}"
if [ -z "$only" ] || [ "$only" = clean-install ]; then node "$here/clean-install.cjs"; fi
if [ -z "$only" ] || [ "$only" = main ]; then node "$here/e2e.cjs"; fi
if [ -z "$only" ] || [ "$only" = remote ]; then HOME="$work/home" node "$here/remote.cjs"; fi
if [ -z "$only" ] || [ "$only" = push ]; then node "$here/push.cjs"; fi
if [ -z "$only" ] || [ "$only" = viewer ]; then node "$here/viewer.cjs"; fi
if [ -z "$only" ] || [ "$only" = actions ]; then node "$here/actions.cjs"; fi
# The iPhone (WebKit) runs need WebKit's system libraries (`npx playwright install-deps webkit`).
# Without them it says so and is skipped, unless WEB_E2E_WEBKIT=1 makes it required.
for ios in actions-ios folders; do
  if [ -z "$only" ] || [ "$only" = "$ios" ]; then
    if node -e "require('playwright').webkit.launch().then(b=>b.close()).catch(()=>process.exit(1))" 2>/dev/null; then
      node "$here/$ios.cjs"
    elif [ "${WEB_E2E_WEBKIT:-}" = 1 ] || [ "$only" = "$ios" ]; then
      echo "$ios: WebKit cannot start here (missing system libraries: npx playwright install-deps webkit)" >&2; exit 1
    else
      echo "SKIPPED $ios: WebKit cannot start here (npx playwright install-deps webkit); set WEB_E2E_WEBKIT=1 to require it"
    fi
  fi
done
if [ -z "$only" ] || [ "$only" = modelserver ]; then node "$here/modelserver.cjs"; fi
if [ -z "$only" ] || [ "$only" = docmodels ]; then node "$here/docmodels.cjs"; fi
echo "screenshots: $WEB_SHOTS $REMOTE_SHOTS $PUSH_SHOTS $VIEWER_SHOTS"
