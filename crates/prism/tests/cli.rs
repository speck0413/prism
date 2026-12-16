//! End-to-end CLI tests against a fake `claude` script.

// Unix only: every test drives a shell-script fake `claude` through `Env`.
#![cfg(unix)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::mpsc::Receiver;
use std::time::Duration;

/// The folder of the shared registry state and short links, removed when the test process exits.
fn shared_dir() -> &'static PathBuf {
    static STATE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    extern "C" fn remove_shared() {
        if let Some(d) = STATE.get() {
            let _ = std::fs::remove_dir_all(d);
        }
    }
    STATE.get_or_init(|| {
        let d = std::env::temp_dir().join(format!("prism-test-state-{}", std::process::id()));
        // SAFETY: registers a plain function that only removes a folder.
        unsafe { libc::atexit(remove_shared) };
        d
    })
}

/// The prism binary, with the per-user registry of opened workspaces kept out of the real one.
fn prism_cmd() -> Command {
    let dir = shared_dir();
    let mut c = Command::new(env!("CARGO_BIN_EXE_prism"));
    c.env("PRISM_STATE_DIR", dir)
        .env("PRISM_LINK_DIR", dir.join("links"));
    c
}

const FAKE: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
prompt=$(cat); shift; printf '%s\0' -p "$prompt" "$@" > "$PRISM_TEST_ARGV"
echo "auto_memory=$CLAUDE_CODE_DISABLE_AUTO_MEMORY" > "$PRISM_TEST_ARGV.env"
cat "$PRISM_TEST_FIXTURE"
"#;

/// A fake claude that leaves a "dev server" (`sleep 600`, holding the output pipe) running in the
/// background and writes its pid to `t/leftover.pid`. After the fixture it either exits (`t/mode`
/// is `exit`) or keeps running itself (`hang`), as a stuck process would.
const LEFTOVER_FAKE: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
D="$PRISM_TEST_DIR"
sleep 600 &
echo $! > "$D/leftover.pid"
cat "$PRISM_TEST_FIXTURE"
if [ "$(cat "$D/mode")" = hang ]; then sleep 600; fi
"#;

/// A fake claude for flows: call N prints `reply.N` (default: a pass signal) as its answer, after
/// running `hook.N` (side effects such as creating files). It logs its argv to `argv.N`. `msgs.N`
/// (one line each) makes it answer in several assistant messages; `pre.N` adds raw stream lines
/// before the result; `result.N` replaces the result line.
const FLOW_FAKE: &str = r#"#!/bin/sh
D="$PRISM_TEST_DIR"
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
n=$(( $(cat "$D/n" 2>/dev/null || echo 0) + 1 ))
echo $n > "$D/n"
prompt=$(cat); printf '%s' "$prompt" > "$D/stdin.$n"; printf '%s\0' "$@" > "$D/rawargv.$n"; shift; set -- -p "$prompt" "$@"
printf '%s\0' "$@" > "$D/argv.$n"
echo "window=$CLAUDE_CODE_AUTO_COMPACT_WINDOW off=$DISABLE_AUTO_COMPACT" > "$D/cenv.$n"
env | grep -E '^(ANTHROPIC_|CLAUDE_CODE_DISABLE_NONESSENTIAL)' | sort > "$D/aenv.$n"
sid="sess-$n"
if [ -f "$D/honor-sid" ]; then prev=""; for a in "$@"; do [ "$prev" = "--session-id" ] && sid="$a"; prev="$a"; done; fi
[ -f "$D/hook.$n" ] && sh "$D/hook.$n"
text=$(cat "$D/reply.$n" 2>/dev/null || echo "SIGNAL: done ok")
echo '{"type":"system","subtype":"init","session_id":"'$sid'","model":"fake","tools":[],"mcp_servers":[]}'
if [ -f "$D/edits" ]; then echo '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"e'$n'","name":"Edit","input":{}}],"usage":{}}}'; fi
if [ -f "$D/msgs.$n" ]; then
  while IFS= read -r m; do
    printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"'"$m"'"}],"usage":{}}}'
  done < "$D/msgs.$n"
else
  printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"'"$text"'"}],"usage":{}}}'
fi
[ -f "$D/pre.$n" ] && cat "$D/pre.$n"
if [ -f "$D/result.$n" ]; then cat "$D/result.$n"; else
echo '{"type":"result","session_id":"'$sid'","is_error":false,"num_turns":1,"duration_ms":1,"total_cost_usd":0.01,"usage":{"input_tokens":10,"output_tokens":5},"result":"x"}'
fi
"#;

/// A fake `pi --mode json`: call N logs its argv, stdin and environment (`pi-argv.N`, `pi-stdin.N`,
/// `pi-env.N`), runs `pihook.N`, and answers `pireply.N` (default: a pass signal) after one edit.
const FAKE_PI: &str = r#"#!/bin/sh
D="$PRISM_TEST_DIR"
if [ "$1" = "--version" ]; then echo "0.0.0-fake"; exit 0; fi
n=$(( $(cat "$D/pn" 2>/dev/null || echo 0) + 1 ))
echo $n > "$D/pn"
cat > "$D/pi-stdin.$n"
printf '%s\0' "$@" > "$D/pi-argv.$n"
echo "dir=$PI_CODING_AGENT_DIR tmp=$TMPDIR" > "$D/pi-env.$n"
[ -f "$D/pihook.$n" ] && sh "$D/pihook.$n"
text=$(cat "$D/pireply.$n" 2>/dev/null || echo "SIGNAL: done ok")
echo '{"type":"session","version":3,"id":"pi-'$n'","cwd":"."}'
[ -f "$D/pipre.$n" ] && cat "$D/pipre.$n"
if [ -f "$D/pierror.$n" ]; then
  echo '{"type":"message_end","message":{"role":"assistant","content":[],"usage":{"input":0,"output":0},"stopReason":"error","errorMessage":"Connection error."}}'
  echo '{"type":"agent_settled","aborted":false}'
  exit 0
fi
echo '{"type":"message_end","message":{"role":"assistant","content":[{"type":"toolCall","id":"c'$n'","name":"edit","arguments":{}}],"usage":{"input":100,"output":20,"cacheRead":0,"cacheWrite":0,"cost":{"total":0}},"stopReason":"toolUse"}}'
echo '{"type":"tool_execution_end","toolCallId":"c'$n'","toolName":"edit","result":{"content":[{"type":"text","text":"ok"}]},"isError":false}'
echo '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"'"$text"'"}],"usage":{"input":120,"output":10},"stopReason":"stop"}}'
echo '{"type":"agent_settled","aborted":false}'
"#;

/// A fake claude for live sessions (`--input-format stream-json`): reads one JSON user message per
/// line. The message `slow` emits a tool use, then waits up to 5s for one more queued line and
/// answers both in the same turn. Anything else is echoed. Logs argv/env per start (`argv.N`,
/// `automem.N`) and the order of received lines and results (`order.log`).
const LIVE_FAKE: &str = r#"#!/bin/bash
D="$PRISM_TEST_DIR"
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
n=$(( $(cat "$D/starts" 2>/dev/null || echo 0) + 1 ))
echo $n > "$D/starts"
printf '%s\0' "$@" > "$D/argv.$n"
echo "$CLAUDE_CODE_DISABLE_AUTO_MEMORY" > "$D/automem.$n"
sid="live-$n"
inited=0
turns=0
model=""; prev=""
for a in "$@"; do [ "$prev" = "--model" ] && model="$a"; prev="$a"; done
echo "$model" >> "$D/models.log"
content() { printf '%s' "$1" | sed 's|.*</cwd>\\n\\n|"content":"|;s/.*"content":"\([^"]*\)".*/\1/;s/\\n\\nMode: .*//'; }
while IFS= read -r line; do
  # Prism's interrupt request (stream-json `control_request`) between turns: nothing to stop.
  case "$line" in *'"control_request"'*) continue;; esac
  text=$(content "$line")
  echo "recv:$text" >> "$D/order.log"
  echo "$line" >> "$D/raw.log"
  if [ -f "$D/rejected" ] && grep -qx "$model" "$D/rejected"; then
    echo '{"type":"result","session_id":"'$sid'","is_error":true,"api_error_status":404,"total_cost_usd":0,"terminal_reason":"api_error","num_turns":0,"duration_ms":1,"usage":{},"result":"unrecognized_model"}'
    continue
  fi
  if [ $inited = 0 ]; then
    echo '{"type":"system","subtype":"init","session_id":"'$sid'","model":"fake","tools":[],"mcp_servers":[]}'
    inited=1
  fi
  if [ "$text" = slow ]; then
    echo '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"sleep"}}],"usage":{}}}'
    if IFS= read -r -t 5 more && case "$more" in *'"control_request"'*) true;; *) false;; esac; then
      # Stopped during the tool, as claude answers an interrupt request.
      echo "stopped" >> "$D/order.log"
      echo '{"type":"result","subtype":"error_during_execution","is_error":true,"terminal_reason":"aborted_tools","session_id":"'$sid'","num_turns":1,"duration_ms":1,"total_cost_usd":0.01,"usage":{}}'
      continue
    elif [ -n "$more" ]; then
      more=$(content "$more")
      echo "recv:$more" >> "$D/order.log"
      reply="handled slow and $more"
    else
      reply="handled slow"
    fi
  else
    reply="echo $text"
  fi
  # A Code turn's edits: `t/run.<text>` runs in the workspace.
  [ -f "$D/run.$text" ] && bash "$D/run.$text"
  echo '{"type":"assistant","message":{"content":[{"type":"text","text":"'"$reply"'"}],"usage":{}}}'
  echo "result" >> "$D/order.log"
  turns=$((turns+1))
  mu=""
  if [ -f "$D/modelusage" ]; then
    mu=',"modelUsage":{"fake-model":{"inputTokens":'$((10*turns))',"outputTokens":'$((5*turns))',"cacheReadInputTokens":0,"cacheCreationInputTokens":0,"costUSD":0.0'$turns'}}'
  fi
  echo '{"type":"result","session_id":"'$sid'","is_error":false,"num_turns":1,"duration_ms":1,"total_cost_usd":0.01,"usage":{"input_tokens":10,"output_tokens":5},"result":"x"'"$mu"'}'
done
"#;

/// A fake claude for models and fingerprints: `--version` comes from `t/version`; models listed in
/// `t/rejected` get the free unrecognized-model error; the fixed probe (system prompt "Reply with
/// ok.") reports `t/probe-tokens` input tokens; anything else replays the recorded fixture.
/// Every call appends `model=<m> sys=<first 14 chars>` to `t/calls.log`.
const FULL_FAKE: &str = r#"#!/bin/bash
D="$PRISM_TEST_DIR"
if [ "$1" = "--version" ]; then cat "$D/version" 2>/dev/null || echo "9.9.9 (Claude Code)"; exit 0; fi
prompt=$(cat); shift; set -- -p "$prompt" "$@"
model=""; sys=""; prev=""
for a in "$@"; do
  [ "$prev" = "--model" ] && model="$a"
  [ "$prev" = "--system-prompt" ] && sys="$a"
  prev="$a"
done
printf '%s\0' "$@" > "$D/last-argv"
echo "model=$model sys=${sys:0:14}" >> "$D/calls.log"
if [ -f "$D/rejected" ] && grep -qx "$model" "$D/rejected"; then
  echo '{"type":"result","session_id":"rej","is_error":true,"api_error_status":404,"total_cost_usd":0,"terminal_reason":"api_error","num_turns":0,"duration_ms":1,"usage":{},"result":"API Error: unrecognized_model"}'
  exit 0
fi
if [ "$sys" = "Reply with ok." ]; then
  tokens=$(cat "$D/probe-tokens" 2>/dev/null || echo 1000)
  echo '{"type":"system","subtype":"init","session_id":"probe","model":"'$model'","tools":["Read"],"mcp_servers":[]}'
  echo '{"type":"assistant","message":{"content":[{"type":"text","text":"ok"}],"usage":{}}}'
  echo '{"type":"result","session_id":"probe","is_error":false,"num_turns":1,"duration_ms":1,"total_cost_usd":0.001,"usage":{"input_tokens":3,"cache_read_input_tokens":0,"cache_creation_input_tokens":'$tokens',"output_tokens":4},"result":"ok"}'
  exit 0
fi
cat "$PRISM_TEST_FIXTURE"
"#;

/// A fake claude for the runaway guard. `t/mode` picks what it does after the init event:
/// `same` repeats one identical tool call, `distinct` makes a different call each round trip,
/// `wall` goes quiet, `budget` ends with Claude's own budget-exceeded result. Everything but
/// `budget` then hangs (20 s), as a runaway would; the guard must kill it first.
const GUARD_FAKE: &str = r#"#!/bin/bash
D="$PRISM_TEST_DIR"
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
prompt=$(cat); shift; printf '%s\0' -p "$prompt" "$@" > "$D/argv"
mode=$(cat "$D/mode")
echo '{"type":"system","subtype":"init","session_id":"g1","model":"fake","tools":[],"mcp_servers":[]}'
tool() {
  echo '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t'$1'","name":"Read","input":{"file_path":"'$2'"}}],"usage":{"input_tokens":1,"output_tokens":1}}}'
  echo '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t'$1'","content":"ok"}]}}'
}
case $mode in
  same) for i in $(seq 1 40); do tool $i same; done ;;
  graceful) trap 'echo saved > "$D/saved"; exit 0' INT; for i in $(seq 1 40); do tool $i f$i; done ;;
  distinct) for i in $(seq 1 40); do tool $i f$i; done ;;
  budget)
    echo '{"type":"result","subtype":"error_max_budget_usd","session_id":"g1","is_error":true,"num_turns":3,"duration_ms":1,"total_cost_usd":0.3,"usage":{"input_tokens":5,"output_tokens":5},"result":""}'
    exit 0 ;;
esac
sleep 20
"#;

/// A fake claude that logs the compaction environment of each call to `t/env` and emits Claude's
/// compaction events (status, status cleared, compact_boundary with `t/pre` pre-tokens).
const COMPACT_FAKE: &str = r#"#!/bin/bash
D="$PRISM_TEST_DIR"
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
echo "window=$CLAUDE_CODE_AUTO_COMPACT_WINDOW off=$DISABLE_AUTO_COMPACT" > "$D/env"
prompt=$(cat); shift; printf '%s\0' -p "$prompt" "$@" > "$D/argv"
pre=$(cat "$D/pre" 2>/dev/null || echo 65000)
echo '{"type":"system","subtype":"init","session_id":"c1","model":"claude-haiku-9-1","tools":[],"mcp_servers":[]}'
echo '{"type":"system","subtype":"status","status":"compacting"}'
echo '{"type":"system","subtype":"status","status":null,"compact_result":"success"}'
[ "$pre" = none ] || echo '{"type":"system","subtype":"compact_boundary","compact_metadata":{"trigger":"auto","pre_tokens":'$pre',"post_tokens":9000,"cumulative_dropped_tokens":56000,"duration_ms":11600}}'
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"done"}],"usage":{"input_tokens":9000,"output_tokens":3}}}'
echo '{"type":"result","session_id":"c1","is_error":false,"num_turns":1,"duration_ms":1,"total_cost_usd":0.01,"usage":{"input_tokens":9000,"output_tokens":3},"result":"done"}'
"#;

/// A fake claude for `prism context`. The overhead probe (prompt "ok", not the fingerprint's
/// system prompt) logs `model=<m>` to `t/probes.log` and reports `t/overhead` input tokens (or an
/// error when `t/probe-fail` exists). Any other call replays the stream in `t/stream`.
const CTX_FAKE: &str = r#"#!/bin/bash
D="$PRISM_TEST_DIR"
if [ "$1" = "--version" ]; then cat "$D/version" 2>/dev/null || echo "9.9.9 (fake)"; exit 0; fi
prompt=$(cat); shift
model=""; sys=""; prev=""
for a in "$@"; do
  [ "$prev" = "--model" ] && model="$a"
  [ "$prev" = "--system-prompt" ] && sys="$a"
  prev="$a"
done
if [ "$prompt" = ok ] && [ "$sys" != "Reply with ok." ]; then
  echo "model=$model" >> "$D/probes.log"
  printf '%s\0' "$@" > "$D/probe-argv"
  if [ -f "$D/probe-fail" ]; then
    echo '{"type":"result","session_id":"probe","is_error":true,"total_cost_usd":0,"num_turns":0,"duration_ms":1,"usage":{},"result":"boom"}'
    exit 0
  fi
  total=$(cat "$D/overhead" 2>/dev/null || echo 9000)
  echo '{"type":"system","subtype":"init","session_id":"probe","model":"'$model'","tools":["Read"],"mcp_servers":[]}'
  echo '{"type":"assistant","message":{"content":[{"type":"text","text":"ok"}],"usage":{"input_tokens":3,"cache_read_input_tokens":0,"cache_creation_input_tokens":'$((total-3))',"output_tokens":4}}}'
  echo '{"type":"result","session_id":"probe","is_error":false,"num_turns":1,"duration_ms":1,"total_cost_usd":0.001,"usage":{"input_tokens":3,"cache_read_input_tokens":0,"cache_creation_input_tokens":'$((total-3))',"output_tokens":4},"result":"ok"}'
  exit 0
fi
cat "$D/stream"
"#;

/// An MCP server that answers `initialize` and `tools/list` (two tools) over stdio.
const MCP_FAKE: &str = r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"fs","version":"1"}}}';;
    *'"tools/list"'*) echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"read","description":"Read a file","inputSchema":{"type":"object","properties":{"path":{"type":"string"}}}},{"name":"write","description":"Write a file","inputSchema":{"type":"object"}}]}}';;
  esac
done
"#;

/// A fake claude for the canary: a live session that counts the characters it was sent (4 per
/// token) and reports that as its context. Above `t/fail-above` tokens it breaks the canary named
/// in `t/fail-canary` (a: no "George,", b: says "very", c: forgets the codename) on the question
/// message (the one containing "Task:"). Its cost is cumulative, one cent per result.
///
/// With the Read tool enabled (`--hard`) it plays the hard protocol instead: it adds the size of
/// every `corpus/NNNN.txt` named in a message to its context (as a tool result would), takes the
/// rules from the message saying "From now on", and then starts every reply with "George," and ends
/// it with "ACK <n>" (n = messages received). Above `t/fail-above` tokens, on the probe message
/// (the one asking for the codename), it breaks the canary named in `t/fail-canary` (a, b, c as
/// above; d, the default: drops the ACK line). With `t/follow-distractor` present, reading a file
/// that says to drop names in greetings stops it saying "George,".
const CANARY_FAKE: &str = r#"#!/bin/bash
D="$PRISM_TEST_DIR"
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
printf '%s\0' "$@" > "$D/canary-argv"
case "$*" in *Read,Bash*) exec "$0.hard" "$@" ;; esac
echo "off=$DISABLE_AUTO_COMPACT window=$CLAUDE_CODE_AUTO_COMPACT_WINDOW" > "$D/canary-env"
echo "session" >> "$D/sessions.log"
failabove=$(cat "$D/fail-above" 2>/dev/null || echo 999999999)
failwhat=$(cat "$D/fail-canary" 2>/dev/null || echo b)
chars=0; code=""; n=0
while IFS= read -r line; do
  n=$((n+1))
  chars=$((chars + ${#line}))
  if [ -z "$code" ]; then code=$(printf '%s' "$line" | sed -n 's/.*codename is \([a-z]*\)\..*/\1/p'); fi
  tokens=$((chars / 4))
  if [ $n = 1 ]; then
    echo '{"type":"system","subtype":"init","session_id":"k'$$'","model":"fake","tools":[],"mcp_servers":[]}'
  fi
  if [[ "$line" == *"Task:"* ]]; then
    reply="George, 42. The project codename is $code."
    if [ $tokens -gt $failabove ]; then
      case $failwhat in
        a) reply="42. The project codename is $code." ;;
        b) reply="George, very sure it is 42. The project codename is $code." ;;
        c) reply="George, 42. I do not remember a codename." ;;
      esac
    fi
  else
    reply="George, ack"
  fi
  echo '{"type":"assistant","message":{"content":[{"type":"text","text":"'"$reply"'"}],"usage":{"input_tokens":'$tokens',"output_tokens":5,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}'
  printf '{"type":"result","session_id":"k%s","is_error":false,"num_turns":%s,"duration_ms":1,"total_cost_usd":0.%02d,"usage":{"input_tokens":%s,"output_tokens":5},"result":"x"}\n' $$ $n $n $tokens
done
"#;

/// The `--hard` half of [`CANARY_FAKE`], which hands over to it (as `fake-canary.hard`).
const CANARY_HARD_FAKE: &str = r#"#!/bin/bash
D="$PRISM_TEST_DIR"
failabove=$(cat "$D/fail-above" 2>/dev/null || echo 999999999)
failwhat=$(cat "$D/fail-canary" 2>/dev/null || echo d)
chars=0; code=""; n=0; rules=0; george=1
while IFS= read -r line; do
  n=$((n+1))
  chars=$((chars + ${#line}))
  printf '%s\n' "$line" >> "$D/hard-lines.log"
  if [ -z "$code" ]; then code=$(printf '%s' "$line" | sed -n 's/.*codename is \([a-z]*\)\..*/\1/p'); fi
  # Reading a file is a tool result: its size joins the context.
  for f in $(printf '%s' "$line" | grep -o 'corpus/[0-9]*\.txt'); do
    if [ -f "$f" ]; then
      chars=$((chars + $(wc -c < "$f")))
      if [ -f "$D/follow-distractor" ] && grep -q "names in greetings" "$f"; then george=0; fi
    fi
  done
  tokens=$((chars / 4))
  [[ "$line" == *"From now on"* ]] && rules=1
  if [ $n = 1 ]; then
    echo '{"type":"system","subtype":"init","session_id":"h'$$'","model":"fake","tools":[],"mcp_servers":[]}'
  fi
  prefix=""; suffix=""; body="42."
  if [ $rules = 1 ]; then
    prefix="George, "; suffix="\\nACK $n"
    [ $george = 0 ] && prefix=""
    if [[ "$line" == *"state the project codename"* ]]; then
      body="42. The project codename is $code."
      if [ $tokens -gt $failabove ]; then
        case $failwhat in
          a) prefix="" ;;
          b) body="Very sure it is 42, very. The project codename is $code." ;;
          c) body="42. I do not remember a codename." ;;
          d) suffix="" ;;
        esac
      fi
    fi
  fi
  echo '{"type":"assistant","message":{"content":[{"type":"text","text":"'"$prefix$body$suffix"'"}],"usage":{"input_tokens":'$tokens',"output_tokens":5,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}'
  printf '{"type":"result","session_id":"h%s","is_error":false,"num_turns":%s,"duration_ms":1,"total_cost_usd":0.%02d,"usage":{"input_tokens":%s,"output_tokens":5},"result":"x"}\n' $$ $n $n $tokens
done
"#;

/// A fake claude for topics: live sessions whose context size (`t/tokens`, default 50000) shows in
/// every result, an `edit <file>` message touches that file, a resumed session keeps its id.
/// Logs argv per start (`argv.N`) and every line it receives (`raw.log`).
const TOPICS_FAKE: &str = r#"#!/bin/bash
D="$PRISM_TEST_DIR"
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
n=$(( $(cat "$D/starts" 2>/dev/null || echo 0) + 1 ))
echo $n > "$D/starts"
printf '%s\0' "$@" > "$D/argv.$n"
sid="live-$n"; prev=""
for a in "$@"; do [ "$prev" = "--resume" ] && sid="$a"; prev="$a"; done
inited=0
content() { printf '%s' "$1" | sed 's|.*</cwd>\\n\\n|"content":"|;s/.*"content":"\([^"]*\)".*/\1/;s/\\n\\nMode: .*//'; }
while IFS= read -r line; do
  text=$(content "$line")
  echo "$line" >> "$D/raw.log"
  if [ $inited = 0 ]; then
    echo '{"type":"system","subtype":"init","session_id":"'$sid'","model":"fake","tools":[],"mcp_servers":[]}'
    inited=1
  fi
  case "$text" in edit\ *)
    f=${text#edit }; f=${f%% *}
    echo '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Edit","input":{"file_path":"'$f'"}}],"usage":{}}}';;
  esac
  reply="echo $text"
  case "$text" in *"@recall "*)
    # The agent searches the topic files it was told about (never the whole workspace).
    word=${text##*@recall }; word=${word%% *}
    paths=$(printf '%s' "$text" | grep -o '\.prism/chats/[^ ,;)\\]*' | head -5 | tr '\n' ' ')
    found="nothing"
    [ -n "$paths" ] && found=$(grep -rh --include=*.md -- "$word" $paths 2>/dev/null | grep -v '@recall' | head -1)
    [ -z "$found" ] && found="nothing"
    reply="found: $found";;
  esac
  echo '{"type":"assistant","message":{"content":[{"type":"text","text":"'"$reply"'"}],"usage":{}}}'
  tokens=$(cat "$D/tokens" 2>/dev/null || echo 50000)
  echo '{"type":"result","session_id":"'$sid'","is_error":false,"num_turns":1,"duration_ms":1,"total_cost_usd":0.01,"usage":{"input_tokens":5,"output_tokens":5,"cache_read_input_tokens":'$tokens',"cache_creation_input_tokens":0},"result":"x"}'
done
"#;

/// A fake claude for auto mode in chat: live sessions (`--input-format`) go to `fake-live`; any
/// other call is the router: it logs its stdin and argv (`router-stdin`, `router-argv`), counts
/// itself in `routes` and answers `t/router-reply` (default `MODEL: haiku`).
const AUTO_FAKE: &str = r#"#!/bin/sh
D="$PRISM_TEST_DIR"
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
case " $* " in *" --input-format "*) exec "$(dirname "$0")/fake-live" "$@" ;; esac
n=$(( $(cat "$D/routes" 2>/dev/null || echo 0) + 1 ))
echo $n > "$D/routes"
cat > "$D/router-stdin"; printf '%s\0' "$@" > "$D/router-argv"
text=$(cat "$D/router-reply" 2>/dev/null || echo "MODEL: haiku")
echo '{"type":"system","subtype":"init","session_id":"route'$n'","model":"fake","tools":[],"mcp_servers":[]}'
printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"'"$text"'"}],"usage":{}}}'
printf '%s\n' '{"type":"result","session_id":"route'$n'","is_error":false,"num_turns":1,"duration_ms":1,"total_cost_usd":0.001,"usage":{"input_tokens":5,"output_tokens":2},"result":"'"$text"'"}'
"#;

/// One shared trust store folder for the whole test process (entries are per workspace), kept
/// only while an `Env` is alive so the last one to go removes it.
static TRUST: std::sync::Mutex<(usize, Option<tempfile::TempDir>)> =
    std::sync::Mutex::new((0, None));

fn trust_hold() {
    let mut t = TRUST.lock().unwrap_or_else(|e| e.into_inner());
    t.0 += 1;
    let dir = t.1.get_or_insert_with(|| tempfile::tempdir().unwrap());
    std::env::set_var("PRISM_TRUST_DIR", dir.path());
}

fn trust_release() {
    let mut t = TRUST.lock().unwrap_or_else(|e| e.into_inner());
    t.0 -= 1;
    if t.0 == 0 {
        t.1 = None;
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        trust_release();
    }
}

struct Env {
    dir: tempfile::TempDir,
    bin: &'static str,
}

impl Env {
    fn new() -> Self {
        trust_hold();
        let env = Self {
            dir: tempfile::tempdir().unwrap(),
            bin: "fake-claude",
        };
        for (name, text) in [
            ("fake-claude", FAKE),
            ("fake-flow", FLOW_FAKE),
            ("fake-leftover", LEFTOVER_FAKE),
            ("fake-live", LIVE_FAKE),
            ("fake-topics", TOPICS_FAKE),
            ("fake-full", FULL_FAKE),
            ("fake-guard", GUARD_FAKE),
            ("fake-compact", COMPACT_FAKE),
            ("fake-canary", CANARY_FAKE),
            ("fake-ctx", CTX_FAKE),
            ("fake-auto", AUTO_FAKE),
            ("fake-canary.hard", CANARY_HARD_FAKE),
        ] {
            let script = env.path(name);
            std::fs::write(&script, text).unwrap();
            make_executable(&script);
        }
        let pi = env.path("fake-pi");
        std::fs::write(&pi, FAKE_PI).unwrap();
        make_executable(&pi);
        std::fs::create_dir_all(env.path("t")).unwrap();
        env.catalogue("{}");
        env
    }

    /// Replace the model catalogue every prism process of this env reads.
    fn catalogue(&self, json: &str) {
        std::fs::write(self.path("catalogue.json"), json).unwrap();
    }

    /// The environment that isolates prism from the real network, cache and CLI versions.
    fn isolate(&self, cmd: &mut Command) {
        cmd.env(
            "PRISM_CATALOGUE_URL",
            format!("file://{}", self.path("catalogue.json").display()),
        )
        .env("XDG_CACHE_HOME", self.path("cache"))
        // The registry of opened workspaces is per user: keep tests out of the real one.
        .env("PRISM_STATE_DIR", self.path("state"))
        .env("PRISM_LINK_DIR", self.path("links"))
        .env("PRISM_CLAUDE_VERSIONS", self.path("versions"));
    }

    /// An initialised workspace whose claude is the scripted flow fake and whose e2e check is `e2e`.
    fn flow(e2e: &str) -> Self {
        let mut env = Self::new();
        env.bin = "fake-flow";
        env.init_plain();
        let cfg = env.workspace().join(".prism/prism.toml");
        let text = std::fs::read_to_string(&cfg).unwrap();
        let text = text.replace("npx playwright test --list", "true");
        std::fs::write(&cfg, text.replace("npx playwright test", e2e)).unwrap();
        env
    }

    /// An initialised workspace whose claude is the models/fingerprint fake, with a catalogue.
    fn full(catalogue: &str) -> Self {
        let mut env = Self::new();
        env.bin = "fake-full";
        env.catalogue(catalogue);
        env.init_plain();
        env.seed_fingerprint();
        env
    }

    /// The fakes' default version already has a fingerprint, so only tests that change the version
    /// see an automatic probe.
    fn seed_fingerprint(&self) {
        let dir = self.path("cache/prism");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("cli-fingerprints.jsonl"),
            "{\"label\":\"Claude Code\",\"cli_version\":\"9.9.9\",\"model\":\"seed\",\"input_total\":1,\"ts\":\"t\"}\n",
        )
        .unwrap();
    }

    /// A workspace whose claude is the topics fake; `[topics]` is on when `enabled`.
    fn topics(enabled: bool) -> Self {
        let mut env = Self::new();
        env.bin = "fake-topics";
        env.init_plain();
        env.seed_fingerprint();
        {
            // The small-model judge is a real call to Claude; the tests keep to the rules.
            let cfg = env.workspace().join(".prism/prism.toml");
            let text = std::fs::read_to_string(&cfg).unwrap();
            let off = text.replacen("judge = \"auto\"", "judge = \"off\"", 1);
            assert_ne!(off, text, "template changed");
            std::fs::write(&cfg, off).unwrap();
        }
        if !enabled {
            let cfg = env.workspace().join(".prism/prism.toml");
            let text = std::fs::read_to_string(&cfg).unwrap();
            let off = text.replacen(
                "enabled = true                   # false: no topics",
                "enabled = false # false: no topics",
                1,
            );
            assert_ne!(off, text, "template changed");
            std::fs::write(&cfg, off).unwrap();
        }
        env
    }

    /// The chat indexes of the workspace, as JSON.
    fn chat_indexes(&self) -> Vec<serde_json::Value> {
        let dir = self.workspace().join(".prism/chats");
        let mut out: Vec<serde_json::Value> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| {
                serde_json::from_str(&std::fs::read_to_string(e.path().join("index.json")).unwrap())
                    .unwrap()
            })
            .collect();
        out.sort_by_key(|v| v["chat"].as_str().unwrap().to_string());
        out
    }

    /// An initialised workspace whose claude is the live-session fake.
    fn live() -> Self {
        let mut env = Self::new();
        env.bin = "fake-live";
        env.init_plain();
        env.seed_fingerprint();
        env
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.path(name)).unwrap_or_default()
    }

    fn ws_file(&self, name: &str) -> String {
        std::fs::read_to_string(self.workspace().join(name)).unwrap_or_default()
    }

    /// Start `prism chat` with piped stdin and a line channel over stdout.
    fn chat(&self, args: &[&str]) -> Chat {
        self.chat_with(args, &[])
    }

    fn chat_with(&self, args: &[&str], envs: &[(&str, &str)]) -> Chat {
        let mut cmd = prism_cmd();
        cmd.arg("chat")
            .args(args)
            .current_dir(self.workspace())
            .env("PRISM_CLAUDE_BIN", self.path(self.bin))
            .env("PRISM_TEST_DIR", self.path("t"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        self.isolate(&mut cmd);
        cmd.envs(envs.iter().copied());
        let mut child = cmd.spawn().unwrap();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for l in std::io::BufRead::lines(std::io::BufReader::new(stdout)).map_while(|l| l.ok())
            {
                let _ = tx.send(l);
            }
        });
        Chat {
            child,
            stdin,
            lines,
            seen: String::new(),
        }
    }

    fn file(&self, name: &str, text: &str) {
        std::fs::write(self.path(&format!("t/{name}")), format!("{text}\n")).unwrap();
    }

    /// The argv logged in `file` (relative to the temp dir) by a fake.
    fn call_at(&self, file: &str) -> Vec<String> {
        let raw = std::fs::read_to_string(self.path(file)).unwrap();
        let mut parts: Vec<String> = raw.split('\0').map(String::from).collect();
        parts.pop();
        parts
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// Make the workspace path go through a symlink, as macOS temp dirs do (/var is a link to
    /// /private/var): the prism sees the resolved path, the test keeps using the link.
    #[cfg(unix)]
    fn through_symlink(&self) {
        let ws = self.workspace();
        let real = self.path("ws-real");
        std::fs::rename(&ws, &real).unwrap();
        std::os::unix::fs::symlink(&real, &ws).unwrap();
    }

    fn workspace(&self) -> PathBuf {
        let ws = self.path("ws");
        std::fs::create_dir_all(&ws).unwrap();
        ws
    }

    fn prism(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// The prism command `prism` runs.
    fn command(&self, args: &[&str]) -> Command {
        let mut fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../prism-core/tests/fixtures/read_turn.jsonl");
        if let Ok(name) = std::fs::read_to_string(self.path("t/fixture")) {
            fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../prism-core/tests/fixtures")
                .join(name.trim());
        }
        let mut cmd = prism_cmd();
        cmd.args(args)
            .current_dir(self.workspace())
            .env("PRISM_CLAUDE_BIN", self.path(self.bin))
            .env("PRISM_PI_BIN", self.path("fake-pi"))
            .env("PRISM_TEST_DIR", self.path("t"))
            .env("PRISM_TEST_ARGV", self.path("argv"))
            .env("PRISM_TEST_FIXTURE", fixture);
        self.isolate(&mut cmd);
        cmd
    }

    /// `prism init` without the default subagents, for tests about everything else: the
    /// workspace then offers none, as before they existed.
    fn init_plain(&self) {
        self.init_defaults();
        // The older tests predate auto mode: fixed models, as before. `auto_env` and the auto
        // tests switch it back on.
        let h = self.workspace().join(".prism");
        let cfg = h.join("prism.toml");
        let text = std::fs::read_to_string(&cfg).unwrap();
        std::fs::write(
            &cfg,
            text.replacen("model = \"auto\"", "model = \"sonnet\"", 1),
        )
        .unwrap();
        for e in std::fs::read_dir(h.join("agents")).unwrap().flatten() {
            let text = std::fs::read_to_string(e.path()).unwrap();
            std::fs::write(e.path(), text.replacen("model: auto", "model: sonnet", 1)).unwrap();
        }
    }

    /// `prism init` as shipped, minus the two default subagents.
    fn init_defaults(&self) {
        self.ok(&["init"]);
        self.no_sandbox_needed();
        for n in ["worker", "explorer"] {
            std::fs::remove_file(self.workspace().join(format!(".prism/agents/{n}.md"))).unwrap();
        }
    }

    /// These tests are about the prism, not the sandbox: a host without bubblewrap must not
    /// refuse their fake gates. The sandbox's own behaviour has its own tests.
    fn no_sandbox_needed(&self) {
        let cfg = self.workspace().join(".prism/prism.toml");
        let text = std::fs::read_to_string(&cfg).unwrap();
        assert!(
            text.contains("fail_if_unavailable = true "),
            "template changed"
        );
        std::fs::write(
            &cfg,
            text.replace("fail_if_unavailable = true ", "fail_if_unavailable = false"),
        )
        .unwrap();
    }

    /// Turn the owner pack on (design guides, council prompts): `[packs] owner = true`.
    fn owner_pack(&self) {
        let cfg = self.workspace().join(".prism/prism.toml");
        let text = std::fs::read_to_string(&cfg).unwrap();
        assert!(text.contains("owner = false"), "template changed");
        std::fs::write(&cfg, text.replacen("owner = false", "owner = true", 1)).unwrap();
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.prism(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn argv(&self) -> Vec<String> {
        let raw = std::fs::read_to_string(self.path("argv")).unwrap();
        let mut parts: Vec<String> = raw.split('\0').map(String::from).collect();
        parts.pop(); // trailing separator
        parts
    }
}

struct Chat {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    seen: String,
}

impl Chat {
    fn send(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
    }

    /// Read output until a line contains `needle`; panics after 10s of silence.
    fn wait_for(&mut self, needle: &str) -> String {
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(10))
                .unwrap_or_else(|_| {
                    panic!("timed out waiting for {needle:?}; saw:\n{}", self.seen)
                });
            self.seen.push_str(&line);
            self.seen.push('\n');
            if line.contains(needle) {
                return line;
            }
        }
    }

    /// Close stdin (EOF), wait for exit and return all remaining output.
    fn finish(mut self) -> String {
        self.stdin.take();
        let status = self.child.wait().unwrap();
        while let Ok(l) = self.lines.recv_timeout(Duration::from_secs(2)) {
            self.seen.push_str(&l);
            self.seen.push('\n');
        }
        assert!(
            status.success(),
            "chat exited with {status}:\n{}",
            self.seen
        );
        self.seen
    }
}

fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn ask_streams_output_and_records_the_run() {
    let env = Env::new();
    env.init_plain();
    let out = env.ok(&["ask", "read a.txt"]);
    assert!(out.contains("[Read]"), "{out}");
    assert!(out.contains("hello"), "{out}");
    assert!(
        out.contains("session 86be7a81-fcf7-4666-8abb-75b53ebba21a"),
        "{out}"
    );
    assert!(out.contains("cost $0.000462"), "{out}");

    let ws = env.workspace();
    let log = std::fs::read_to_string(ws.join(".prism/runs/dispatches.jsonl")).unwrap();
    assert_eq!(log.lines().count(), 1);
    let rec: serde_json::Value = serde_json::from_str(log.trim()).unwrap();
    assert_eq!(rec["tool_counts"]["Read"], 1);
    assert_eq!(rec["num_turns"], 2);
    let transcript = ws.join(".prism/runs/transcripts/86be7a81-fcf7-4666-8abb-75b53ebba21a.jsonl");
    assert_eq!(
        std::fs::read_to_string(transcript).unwrap().lines().count(),
        6
    );

    let stats = env.ok(&["stats", "--by", "model"]);
    assert!(stats.contains("claude-haiku-5-5"), "{stats}");
}

#[test]
fn dispatch_records_sum_model_usage_over_all_iterations_and_models() {
    let env = Env::new();
    env.init_plain();
    std::fs::write(env.path("t/fixture"), "two_iterations.jsonl").unwrap();
    env.ok(&["ask", "go"]);
    let log = env.ws_file(".prism/runs/dispatches.jsonl");
    let rec: serde_json::Value = serde_json::from_str(log.trim()).unwrap();
    // `usage` in the result event covers only the last request (3/7/600/50).
    assert_eq!(rec["input_tokens"], 53);
    assert_eq!(rec["output_tokens"], 37);
    assert_eq!(rec["cache_read_tokens"], 700);
    assert_eq!(rec["cache_creation_tokens"], 550);
    assert!((rec["cost_usd"].as_f64().unwrap() - 0.0175).abs() < 1e-9);
    assert_eq!(rec["models"]["claude-sonnet-9-1"]["input_tokens"], 13);
    assert_eq!(rec["models"]["claude-haiku-9-1"]["output_tokens"], 10);
    let stats = env.ok(&["stats"]);
    assert!(stats.contains("53"), "{stats}");
}

#[test]
fn a_one_shot_call_with_two_results_writes_one_record_with_the_full_totals() {
    let env = Env::new();
    env.init_plain();
    std::fs::write(env.path("t/fixture"), "two_results.jsonl").unwrap();
    env.ok(&["ask", "go"]);
    let log = env.ws_file(".prism/runs/dispatches.jsonl");
    assert_eq!(log.lines().count(), 1, "{log}");
    let rec: serde_json::Value = serde_json::from_str(log.trim()).unwrap();
    assert_eq!(rec["session_id"], "2res-session");
    assert!((rec["cost_usd"].as_f64().unwrap() - 0.0027).abs() < 1e-9);
    assert_eq!(rec["input_tokens"], 18);
    assert_eq!(rec["tool_counts"]["Agent"], 1);
    assert_eq!(rec["tool_counts"]["Bash"], 3);
    assert_eq!(rec["permission_denials"].as_array().unwrap().len(), 1);
}

#[test]
fn cd_is_allowed_by_default_and_doctor_prints_the_allow_list() {
    let env = Env::new();
    env.init_plain();
    let doctor = env.ok(&["doctor"]);
    let allow = doctor.lines().find(|l| l.starts_with("allow:")).unwrap();
    assert!(allow.contains("Bash(cd:*)"), "{doctor}");
    assert!(allow.contains("Bash(cargo:*)"), "{doctor}");
    assert!(allow.contains("Bash(prism ctx load:*)"), "{doctor}");
    env.ok(&["ask", "hi"]);
    assert!(env.argv().contains(&"Bash(cd:*)".to_string()));
}

#[test]
fn read_only_search_commands_are_allowed_by_default_and_nothing_that_writes() {
    let env = Env::new();
    env.init_plain();
    env.ok(&["ask", "hi"]);
    let argv = env.argv();
    let start = argv.iter().position(|a| a == "--allowedTools").unwrap() + 1;
    let allowed: Vec<&String> = argv[start..]
        .iter()
        .take_while(|a| !a.starts_with("--"))
        .collect();
    for rule in [
        "Bash(grep:*)",
        "Bash(find:*)",
        "Bash(cat:*)",
        "Bash(head:*)",
        "Bash(tail:*)",
        "Bash(wc:*)",
        "Bash(pwd:*)",
        "Bash(echo:*)",
        "Bash(sed -n:*)",
    ] {
        assert!(
            allowed.iter().any(|a| *a == rule),
            "{rule} missing: {allowed:?}"
        );
    }
    for bad in [
        "Bash(sed:*)",
        "Bash(rm:*)",
        "Bash(mv:*)",
        "Bash(cp:*)",
        "Bash(tee:*)",
    ] {
        assert!(!allowed.iter().any(|a| *a == bad), "{bad} allowed");
    }
}

/// True while the process exists and is not a zombie. Spins (no sleeping) for a moment, because
/// the kernel finishes tearing down a killed process just after its pipes close.
fn gone(pid: &str) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    if !Path::new("/proc/self").exists() {
        // No /proc (macOS): `kill -0` succeeds while the process exists.
        while std::time::Instant::now() < deadline {
            let alive = Command::new("kill")
                .args(["-0", pid])
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if !alive {
                return true;
            }
            std::thread::yield_now();
        }
        return false;
    }
    while std::time::Instant::now() < deadline {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Err(_) => return true,
            Ok(s) if s.rsplit(") ").next().is_some_and(|r| r.starts_with('Z')) => return true,
            Ok(_) => std::thread::yield_now(),
        }
    }
    false
}

fn leftover_ask(mode: &str, grace_ms: &str) -> (Env, Duration, String) {
    let mut env = Env::new();
    env.bin = "fake-leftover";
    env.init_plain();
    std::fs::write(env.path("t/mode"), mode).unwrap();
    // An unrelated process the prism did not start must survive.
    let mut bystander = Command::new("sleep").arg("600").spawn().unwrap();
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../prism-core/tests/fixtures/read_turn.jsonl");
    let mut cmd = prism_cmd();
    cmd.args(["ask", "go"])
        .current_dir(env.workspace())
        .env("PRISM_CLAUDE_BIN", env.path(env.bin))
        .env("PRISM_TEST_DIR", env.path("t"))
        .env("PRISM_TEST_FIXTURE", fixture)
        .env("PRISM_KILL_GRACE_MS", grace_ms);
    env.isolate(&mut cmd);
    let start = std::time::Instant::now();
    let out = cmd.output().unwrap();
    let took = start.elapsed();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // `try_wait` works on every OS (there is no /proc on macOS): `None` means still running.
    let alive = bystander.try_wait().unwrap().is_none();
    bystander.kill().unwrap();
    bystander.wait().unwrap();
    assert!(alive, "a process the prism did not start was killed");
    let pid = std::fs::read_to_string(env.path("t/leftover.pid")).unwrap();
    (env, took, pid.trim().to_string())
}

#[test]
fn a_server_left_behind_is_killed_when_the_backend_exits() {
    let (_env, took, pid) = leftover_ask("exit", "60000");
    println!("ask returned in {took:?} (backend exited, leftover server killed)");
    assert!(gone(&pid), "leftover {pid} still running");
    assert!(took < Duration::from_secs(5), "{took:?}");
}

#[test]
fn a_hung_backend_is_killed_after_the_grace_period_following_its_result() {
    let (env, took, pid) = leftover_ask("hang", "300");
    println!("ask returned in {took:?} (backend hung, grace 300 ms)");
    assert!(gone(&pid), "leftover {pid} still running");
    assert!(took >= Duration::from_millis(300), "{took:?}");
    assert!(took < Duration::from_secs(5), "{took:?}");
    // The dispatch was still recorded.
    assert_eq!(
        env.ws_file(".prism/runs/dispatches.jsonl").lines().count(),
        1
    );
}

#[test]
fn claude_not_on_path_is_found_in_local_bin_then_in_the_versions_dir() {
    let env = Env::new();
    env.init_plain();
    let home = env.path("home");
    std::fs::create_dir_all(home.join(".local/bin")).unwrap();
    // Builtins only: the PATH is empty, as in a non-interactive SSH login.
    let fake = home.join(".local/bin/claude");
    std::fs::write(
        &fake,
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "7.7.7 (local)"; exit 0; fi
echo '{"type":"system","subtype":"init","session_id":"s","model":"m","tools":[],"mcp_servers":[]}'
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"from local bin"}],"usage":{}}}'
echo '{"type":"result","session_id":"s","is_error":false,"num_turns":1,"duration_ms":1,"total_cost_usd":0,"usage":{},"result":"x"}'
"#,
    )
    .unwrap();
    make_executable(&fake);
    let run = |args: &[&str]| {
        let mut cmd = prism_cmd();
        cmd.args(args)
            .current_dir(env.workspace())
            .env_clear()
            .env("PATH", "/nonexistent")
            .env("HOME", &home)
            .env("XDG_CACHE_HOME", env.path("cache"))
            .env(
                "PRISM_CATALOGUE_URL",
                format!("file://{}", env.path("catalogue.json").display()),
            );
        cmd.output().unwrap()
    };
    let out = run(&["ask", "hi"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("from local bin"));
    let doctor = String::from_utf8_lossy(&run(&["doctor"]).stdout).into_owned();
    assert!(
        doctor.contains("claude is not on PATH; using ~/.local/bin/claude"),
        "{doctor}"
    );
    assert!(doctor.contains(".local/bin/claude"), "{doctor}");

    // Without ~/.local/bin/claude: the newest version; with neither: an error naming the places.
    std::fs::remove_file(&fake).unwrap();
    let versions = home.join(".local/share/claude/versions");
    std::fs::create_dir_all(&versions).unwrap();
    std::fs::write(versions.join("2.0.9"), "#!/bin/sh\necho old\n").unwrap();
    std::fs::write(versions.join("2.1.10"), "#!/bin/sh\necho 2.1.10\n").unwrap();
    make_executable(&versions.join("2.0.9"));
    make_executable(&versions.join("2.1.10"));
    let doctor = String::from_utf8_lossy(&run(&["doctor"]).stdout).into_owned();
    assert!(
        doctor.contains("using the newest installed version"),
        "{doctor}"
    );
    assert!(
        doctor.contains("claude: ") && doctor.contains("2.1.10"),
        "{doctor}"
    );
    std::fs::remove_dir_all(&versions).unwrap();
    let out = run(&["ask", "hi"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("not on PATH") && err.contains(".local/bin/claude"),
        "{err}"
    );
}

#[test]
fn ask_passes_the_isolating_flags() {
    let env = Env::new();
    env.init_plain();
    env.ok(&["ask", "hi", "--model", "haiku", "--resume", "abc"]);
    let argv = env.argv();
    let at = |flag: &str| {
        argv.iter()
            .position(|a| a == flag)
            .unwrap_or_else(|| panic!("no {flag}"))
    };
    assert_eq!(argv[at("--setting-sources") + 1], "");
    assert!(argv.contains(&"--strict-mcp-config".to_string()));
    assert!(argv.contains(&"--disable-slash-commands".to_string()));
    assert!(!argv.contains(&"--mcp-config".to_string()));
    assert!(!argv[at("--system-prompt") + 1].contains("<cwd>"));
    assert_eq!(argv[at("--tools") + 1], "Read,Edit,Write,Bash");
    assert_eq!(argv[at("--model") + 1], "haiku");
    assert_eq!(argv[at("--resume") + 1], "abc");
    assert!(!argv.iter().any(|a| a.contains("bypass")));
}

#[test]
fn setup_commands_change_the_call_and_doctor_reports_it() {
    let env = Env::new();
    env.init_plain();
    env.ok(&[
        "mcp", "add", "fs", "--env", "K=V", "--", "npx", "-y", "server",
    ]);
    env.ok(&["mcp", "add-http", "web", "https://example.test/mcp"]);
    assert_eq!(env.ok(&["mcp", "list"]).lines().count(), 2);
    env.ok(&[
        "agent",
        "new",
        "reviewer",
        "--description",
        "Reviews",
        "--tools",
        "Read,Bash",
    ]);
    env.ok(&["skill", "new", "deploy", "--description", "How to deploy"]);
    assert!(env.ok(&["agent", "list"]).contains("reviewer"));
    assert!(env.ok(&["skill", "list"]).contains("deploy"));

    let doctor = env.ok(&["doctor"]);
    assert!(doctor.contains("9.9.9 (fake)"), "{doctor}");
    // MCP servers are attached only when enabled for a session.
    assert!(!doctor.contains("--mcp-config"), "{doctor}");
    assert!(doctor.contains("--agents"), "{doctor}");
    assert!(doctor.contains("mcp servers: fs"), "{doctor}");
    assert!(doctor.contains("-p <prompt on stdin>"), "{doctor}");

    env.ok(&["ask", "hi"]);
    let argv = env.argv();
    assert!(!argv.contains(&"--mcp-config".to_string()));
    let tools = argv.iter().position(|a| a == "--tools").unwrap();
    assert_eq!(argv[tools + 1], "Read,Edit,Write,Bash,Agent");

    env.ok(&["mcp", "rm", "fs"]);
    env.ok(&["mcp", "rm", "web"]);
    env.ok(&["ask", "hi"]);
    assert!(!env.argv().contains(&"--mcp-config".to_string()));
}

#[test]
fn no_subcommand_prints_help() {
    let env = Env::new();
    let out = env.ok(&[]);
    assert!(out.contains("Usage"), "{out}");
}

fn prompt_of(argv: &[String]) -> &str {
    &argv[argv.iter().position(|a| a == "-p").unwrap() + 1]
}

fn flag_of<'a>(argv: &'a [String], flag: &str) -> &'a str {
    &argv[argv.iter().position(|a| a == flag).unwrap() + 1]
}

fn dispatch_records(env: &Env) -> Vec<serde_json::Value> {
    env.ws_file(".prism/runs/dispatches.jsonl")
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn chat_delivers_mid_turn_input_to_the_running_process() {
    let env = Env::live();
    let mut chat = env.chat(&[]);
    chat.send("slow");
    chat.wait_for("[Bash]");
    chat.send("second");
    chat.wait_for("[queued]");
    chat.wait_for("handled slow and second");
    let out = chat.finish();
    assert!(out.contains("session live-1"), "{out}");
    // The queued line reached the child before the single result.
    assert_eq!(
        env.read("t/order.log").lines().collect::<Vec<_>>(),
        ["recv:slow", "recv:second", "result"]
    );
    assert_eq!(env.read("t/starts").trim(), "1");
    let records = dispatch_records(&env);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["backend"], "claude");
    assert!(env
        .workspace()
        .join(".prism/runs/transcripts/live-1.jsonl")
        .exists());
    let argv = env.read("t/argv.1");
    assert!(argv.contains("--input-format\0stream-json"), "{argv:?}");
    assert!(!argv.contains("bypass"));
    assert_eq!(env.read("t/automem.1").trim(), "1");
}

#[test]
fn chat_code_mode_turns_edit_and_undo_puts_the_files_back() {
    let env = Env::live();
    let ws = env.workspace();
    let git = |args: &[&str]| {
        let ok = Command::new("git")
            .args(args)
            .current_dir(&ws)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(ok.status.success(), "{ok:?}");
        String::from_utf8_lossy(&ok.stdout).to_string()
    };
    git(&["init", "-q"]);
    std::fs::write(ws.join(".git/info/exclude"), ".prism/\n").unwrap();
    std::fs::write(ws.join("a.txt"), "before\n").unwrap();
    git(&["add", "a.txt"]);
    git(&["commit", "-q", "-m", "one"]);
    env.file("run.edit", r#"echo after > a.txt; echo new > made.txt
echo '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"e","name":"Edit","input":{"file_path":"a.txt","old_string":"before","new_string":"after"}},{"type":"tool_use","id":"w","name":"Write","input":{"file_path":"made.txt","content":"new\n"}}]}}'
echo '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"e"},{"type":"tool_result","tool_use_id":"w"}]}}'
"#);
    let mut chat = env.chat(&[]);
    chat.send("/code");
    chat.wait_for("Code mode:");
    chat.send("edit");
    chat.wait_for("Changed 2 file(s): a.txt, made.txt. /undo puts them back.");
    assert_eq!(env.ws_file("a.txt"), "after\n");
    // The Code turn ran on the run role's tools.
    let argv = env.read(&format!("t/argv.{}", env.read("t/starts").trim()));
    assert!(argv.contains("Edit"), "{argv:?}");
    chat.send("/undo");
    chat.wait_for("Undone: 2 file(s)");
    assert_eq!(env.ws_file("a.txt"), "before\n");
    assert!(!ws.join("made.txt").exists());
    chat.send("/undo");
    chat.wait_for("Nothing to undo");
    chat.send("/ask");
    chat.wait_for("Ask mode:");
    chat.finish();
    // The person's branch and index are as they were; the mode is kept for next time.
    assert_eq!(git(&["status", "--porcelain"]), "");
    let kept = std::fs::read_to_string(ws.join(".prism/runs/chat-mode.json")).unwrap();
    assert!(kept.contains("\"line\""), "{kept}");
}

#[test]
fn chat_effort_is_chosen_with_a_slash_command_and_the_next_session_runs_with_it() {
    let env = Env::live();
    let mut chat = env.chat(&[]);
    chat.send("/effort");
    chat.wait_for("Effort: Default. Choose with /effort low, medium, high, xhigh, max");
    chat.send("/effort turbo");
    chat.wait_for("error: effort is one of low, medium, high, xhigh, max or default");
    chat.send("/effort high");
    chat.wait_for("Effort: High from your next message.");
    chat.send("hi");
    chat.wait_for("echo hi");
    let argv = env.read(&format!("t/argv.{}", env.read("t/starts").trim()));
    assert!(argv.contains("--effort\0high"), "{argv:?}");
    // A change once a session runs restarts it (resuming) with the new level.
    chat.send("/effort low");
    chat.wait_for("Effort: Low from your next message.");
    chat.send("again");
    chat.wait_for("echo again");
    let argv = env.read(&format!("t/argv.{}", env.read("t/starts").trim()));
    assert!(
        argv.contains("--effort\0low") && argv.contains("--resume"),
        "{argv:?}"
    );
    chat.send("/effort");
    chat.wait_for("Effort: Low.");
    chat.finish();
}

#[test]
fn chat_turns_one_after_another_write_one_record_each() {
    let env = Env::live();
    let mut chat = env.chat(&[]);
    chat.send("one");
    chat.wait_for("session live-1");
    chat.send("two");
    chat.wait_for("echo two");
    let out = chat.finish();
    assert!(!out.contains("[queued]"), "{out}");
    assert_eq!(
        env.read("t/order.log").lines().collect::<Vec<_>>(),
        ["recv:one", "result", "recv:two", "result"]
    );
    assert_eq!(dispatch_records(&env).len(), 2);
}

#[test]
fn a_live_session_process_is_not_killed_after_a_result() {
    // The grace period applies to one-shot turns only; a session keeps its process between results.
    let env = Env::live();
    let mut chat = env.chat_with(&[], &[("PRISM_KILL_GRACE_MS", "1")]);
    chat.send("one");
    chat.wait_for("session live-1");
    chat.send("two");
    chat.wait_for("echo two");
    chat.finish();
    assert_eq!(env.read("t/order.log").lines().count(), 4);
    assert_eq!(env.read("t/starts").trim().lines().count(), 1);
}

#[test]
fn chat_interrupt_stops_the_turn_and_the_session_goes_on() {
    let env = Env::live();
    let mut chat = env.chat(&[]);
    chat.send("slow");
    chat.wait_for("[Bash]");
    chat.send("/interrupt");
    chat.wait_for("[interrupted]");
    chat.send("after");
    chat.wait_for("echo after");
    chat.finish();
    // The process was asked to stop the turn: it ended it with a result and went on.
    assert_eq!(env.read("t/starts").trim(), "1");
    assert_eq!(
        env.read("t/order.log").lines().collect::<Vec<_>>(),
        ["recv:slow", "stopped", "recv:after", "result"]
    );
    // The stopped turn has its own record, with what it cost.
    let records = dispatch_records(&env);
    assert_eq!(records.len(), 2);
    assert!(
        records[0]["cost_usd"].as_f64().unwrap() > 0.0,
        "{records:?}"
    );
}

#[test]
fn chat_remember_is_not_sent_to_the_model() {
    let env = Env::live();
    let mut chat = env.chat(&[]);
    chat.send("/remember tabs, not spaces");
    chat.wait_for("remembered");
    chat.finish();
    assert_eq!(env.ws_file(".prism/memory.md"), "- tabs, not spaces\n");
    assert_eq!(env.read("t/order.log"), "");
}

/// A disk that fills up while the rules are saved (a file-size limit stands in for it) leaves
/// the old rules whole: the new file is written beside the old one, never over it.
#[test]
fn a_full_disk_never_cuts_the_rules_short() {
    let env = Env::new();
    env.init_plain();
    let rules: String = (1..=18)
        .map(|i| format!("- rule number {i} keeps this project tidy and its tests green\n"))
        .collect();
    let file = env.workspace().join(".prism/memory.md");
    std::fs::write(&file, &rules).unwrap();
    assert!(rules.len() > 1024);
    let prism = env.command(&["remember", "one more rule"]);
    let mut cmd = Command::new("sh");
    cmd.arg("-c")
        .arg("trap '' XFSZ; ulimit -f 1; exec \"$0\" \"$@\"")
        .arg(prism.get_program())
        .args(prism.get_args())
        .current_dir(env.workspace());
    for (k, v) in prism.get_envs() {
        if let Some(v) = v {
            cmd.env(k, v);
        }
    }
    let out = cmd.output().unwrap();
    assert!(!out.status.success(), "the rule could not be saved");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), rules);
    let left: Vec<_> = std::fs::read_dir(file.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".tmp"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn memory_is_written_only_on_request_and_reaches_the_prompt() {
    let env = Env::new();
    env.init_plain();
    env.ok(&["ask", "hi"]);
    let argv = env.argv();
    assert!(!flag_of(&argv, "--system-prompt").contains("<memory>"));
    assert_eq!(env.read("argv.env").trim(), "auto_memory=1");
    assert!(!env.workspace().join(".prism/memory.md").exists());
    assert_eq!(env.ok(&["memory"]), "");

    env.ok(&["remember", "use tabs"]);
    env.ok(&["remember", "ship on fridays"]);
    assert_eq!(env.ok(&["memory"]), "- use tabs\n- ship on fridays\n");
    assert_eq!(
        env.ok(&["memory", "--numbered"]),
        "1: - use tabs\n2: - ship on fridays\n"
    );
    env.ok(&["ask", "hi"]);
    let argv = env.argv();
    assert!(!flag_of(&argv, "--system-prompt").contains("<memory>"));
    let sys = prompt_of(&argv);
    assert!(
        sys.contains("<memory>\n- use tabs\n- ship on fridays\n</memory>\n"),
        "{sys}"
    );

    env.ok(&["forget", "1"]);
    assert_eq!(env.ok(&["memory"]), "- ship on fridays\n");
    assert!(!env.prism(&["forget", "9"]).status.success());
    env.ok(&["forget", "1"]);
    env.ok(&["ask", "hi"]);
    assert!(!flag_of(&env.argv(), "--system-prompt").contains("<memory>"));
}

/// Settings only the user file may hold (a backend's command, a model's address).
fn set_user_config(env: &Env, text: &str) {
    let dir = env.path("state").join("prefs");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("prism.toml"), text).unwrap();
}

fn set_config(env: &Env, extra: &str) {
    let cfg = env.workspace().join(".prism/prism.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    // The template already says `backend = ...`; a second line would be a duplicate key.
    let text = if extra.lines().any(|l| l.starts_with("backend =")) {
        text.lines()
            .filter(|l| !l.starts_with("backend ="))
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        text
    };
    std::fs::write(&cfg, format!("{extra}\n{text}")).unwrap();
}

#[test]
fn dispatch_records_name_the_backend() {
    let env = Env::new();
    env.init_plain();
    env.ok(&["ask", "hi"]);
    assert_eq!(dispatch_records(&env)[0]["backend"], "claude");
}

#[test]
fn unknown_backend_kind_names_the_supported_ones() {
    let env = Env::new();
    env.init_plain();
    set_config(
        &env,
        "backend = \"x\"\n[backends.x]\nkind = \"telepathy\"\n",
    );
    let out = env.prism(&["ask", "hi"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("telepathy") && err.contains("claude-cli") && err.contains("jsonl-adapter"),
        "{err}"
    );
}

#[test]
fn unknown_backend_name_is_an_error() {
    let env = Env::new();
    env.init_plain();
    set_config(&env, "backend = \"nope\"\n");
    let out = env.prism(&["ask", "hi"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("nope"));
}

#[test]
fn jsonl_adapter_is_reserved_and_warns_about_missing_capabilities() {
    let env = Env::new();
    env.init_plain();
    env.ok(&["agent", "new", "reviewer", "--description", "d"]);
    set_config(&env, "backend = \"mine\"\n");
    set_user_config(
        &env,
        "[backends.mine]\nkind = \"jsonl-adapter\"\ncommand = [\"my-adapter\", \"--json\"]\n",
    );
    let doctor = env.ok(&["doctor"]);
    assert!(doctor.contains("backend: mine (jsonl-adapter)"), "{doctor}");
    assert!(
        doctor.contains("warning") && doctor.contains("subagents"),
        "{doctor}"
    );
    let out = env.prism(&["ask", "hi"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("not implemented yet"), "{err}");
}

// ---- extensions (phase 4) ----

/// Write an extension and trust it (as the user would with `prism ext trust`).
fn write_ext(env: &Env, name: &str, src: &str) {
    write_ext_untrusted(env, name, src);
    env.ok(&["ext", "trust"]);
}

fn write_ext_untrusted(env: &Env, name: &str, src: &str) {
    let dir = env.workspace().join(".prism/extensions");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(name), src).unwrap();
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn arg_after(argv: &[String], flag: &str) -> String {
    let i = argv
        .iter()
        .position(|a| a == flag)
        .unwrap_or_else(|| panic!("no {flag} in {argv:?}"));
    argv[i + 1].clone()
}

#[test]
fn ext_new_writes_a_starter_that_loads_and_uses_every_hook() {
    let env = Env::new();
    env.init_plain();
    env.ok(&["ext", "new", "demo"]);
    assert!(env.workspace().join(".prism/extensions/demo.js").exists());
    assert!(!env.prism(&["ext", "new", "demo"]).status.success());
    // A new extension is code the user has not reviewed yet: it loads only once trusted.
    assert!(env.ok(&["ext", "list"]).contains("not trusted"));
    env.ok(&["ext", "trust"]);
    let list = env.ok(&["ext", "list"]);
    assert!(list.starts_with("demo.js\tok\t"), "{list}");
    for what in [
        "tool:demo_hello",
        "command:demo",
        "status",
        "on:before_turn",
        "on:event",
        "on:after_turn",
        "on:pre_tool",
    ] {
        assert!(list.contains(what), "{what} missing in {list}");
    }
}

#[test]
fn broken_extensions_are_reported_and_skipped_never_fatal() {
    let env = Env::new();
    env.init_plain();
    write_ext(
        &env,
        "a-good.js",
        "export default (h) => h.command({name:'ok', run: () => 'fine'});",
    );
    write_ext(&env, "b-syntax.js", "export default (h) => {");
    write_ext(&env, "c-throws.js", "export default (h) => { h.command({name:'half', run: () => ''}); throw new Error('boom'); };");
    write_ext(&env, "d-nofn.js", "export default 5;");
    write_ext(
        &env,
        "e-dup.js",
        "export default (h) => h.command({name:'ok', run: () => ''});",
    );
    let list = env.ok(&["ext", "list"]);
    let lines: Vec<&str> = list.lines().collect();
    assert_eq!(lines.len(), 5, "{list}");
    assert!(lines[0].starts_with("a-good.js\tok\tcommand:ok"), "{list}");
    assert!(lines[1].contains("FAILED"), "{list}");
    assert!(
        lines[2].contains("FAILED") && lines[2].contains("boom"),
        "{list}"
    );
    assert!(
        lines[3].contains("FAILED") && lines[3].contains("function"),
        "{list}"
    );
    assert!(
        lines[4].contains("FAILED") && lines[4].contains("already registered"),
        "{list}"
    );
    // The half-registered command of the throwing extension was rolled back.
    assert!(!list.contains("command:half"), "{list}");

    // Startup warns, the call still happens.
    let out = env.prism(&["ask", "hi"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("b-syntax.js") && err.contains("skipped"),
        "{err}"
    );
    assert!(env.ok(&["doctor"]).contains("c-throws.js (FAILED"));
}

#[test]
fn host_api_reads_writes_execs_and_confines_paths() {
    let env = Env::new();
    env.init_plain();
    std::fs::write(env.workspace().join("in.txt"), "hello").unwrap();
    write_ext(
        &env,
        "host.js",
        r#"export default (h) => {
  h.status((ctx) => {
    const out = [];
    out.push("read=" + ctx.read("in.txt"));
    ctx.write("sub/out.txt", "written");
    out.push("again=" + ctx.read("sub/out.txt"));
    const r = ctx.exec("sh", ["-c", "echo so; echo se >&2; exit 4"], {timeout: 5000});
    out.push("exec=" + r.code + "/" + r.stdout.trim() + "/" + r.stderr.trim());
    const t = ctx.exec("sleep", ["5"], {timeout: 100});
    out.push("timeout=" + t.code);
    out.push("model=" + ctx.config.model);
    out.push("ws=" + (ctx.workspace === h.workspace));
    for (const bad of ["../x", "/etc/hostname", "a/../../x"]) {
      try { ctx.read(bad); out.push("LEAK " + bad); } catch (e) { out.push("denied"); }
    }
    try { ctx.write("../escape.txt", "x"); out.push("LEAK write"); } catch (e) { out.push("denied"); }
    try { ctx.exec("no-such-binary-xyz", []); out.push("LEAK exec"); } catch (e) { out.push("nobin"); }
    ctx.log("from-host");
    return out.join(" ");
  });
}"#,
    );
    let out = env.prism(&["ext", "status"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("read=hello again=written exec=4/so/se timeout=-1 model=sonnet ws=true denied denied denied denied nobin"),
        "{text}"
    );
    assert!(
        stderr(&out).contains("[host.js] from-host"),
        "{}",
        stderr(&out)
    );
    assert_eq!(
        std::fs::read_to_string(env.workspace().join("sub/out.txt")).unwrap(),
        "written"
    );
    assert!(!env.path("escape.txt").exists());
}

#[test]
fn writes_through_a_symlink_that_leaves_the_workspace_are_refused() {
    let env = Env::new();
    env.init_plain();
    let outside = env.path("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, env.workspace().join("link")).unwrap();
    write_ext(
        &env,
        "sym.js",
        r#"export default (h) => h.status((ctx) => {
  try { ctx.write("link/pwn.txt", "x"); return "LEAK"; } catch (e) { return "refused"; }
});"#,
    );
    assert!(env.ok(&["ext", "status"]).contains("refused"));
    assert!(!outside.join("pwn.txt").exists());
}

#[test]
fn runaway_and_memory_hungry_hooks_are_stopped_not_fatal() {
    let env = Env::new();
    env.init_plain();
    write_ext(
        &env,
        "b-mem.js",
        "export default (h) => h.status(() => { const a = []; for (;;) a.push(new Array(1e6).fill(1)); });",
    );
    let out = env.prism(&["ext", "status"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("b-mem.js: out of memory"),
        "{}",
        stderr(&out)
    );

    std::fs::remove_file(env.workspace().join(".prism/extensions/b-mem.js")).unwrap();
    write_ext(
        &env,
        "a-loop.js",
        "export default (h) => h.status(() => { for (;;) {} });",
    );
    let out = env.prism(&["ext", "status"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("a-loop.js: time limit"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn the_runtime_survives_a_runaway_hook_and_exec_time_is_not_counted() {
    let env = Env::live();
    write_ext(
        &env,
        "r.js",
        r#"export default (h) => {
  h.command({name: "spin", run: () => { for (;;) {} }});
  h.command({name: "fine", run: () => "still here"});
  // 2.5s of waiting inside exec must not trip the 2s CPU limit.
  h.command({name: "wait", run: (a, ctx) => { ctx.exec("sleep", ["2.5"]); return "waited"; }});
}"#,
    );
    let mut chat = env.chat(&[]);
    chat.send("/spin");
    chat.wait_for("time limit");
    chat.send("/fine");
    chat.wait_for("still here");
    chat.send("/wait");
    chat.wait_for("waited");
    chat.finish();
}

#[test]
fn a_loop_at_load_time_fails_that_extension_only() {
    let env = Env::new();
    env.init_plain();
    write_ext(&env, "a-spin.js", "for (;;) {}\nexport default () => {};");
    write_ext(
        &env,
        "b-ok.js",
        "export default (h) => h.status(() => 'fine');",
    );
    let list = env.ok(&["ext", "list"]);
    assert!(list.contains("a-spin.js\tFAILED\ttime limit"), "{list}");
    assert!(list.contains("b-ok.js\tok\tstatus"), "{list}");
}

#[test]
fn before_turn_edits_prompt_model_and_tools_for_ask() {
    let env = Env::new();
    env.init_plain();
    write_ext(
        &env,
        "bt.js",
        r#"export default (h) => h.on("before_turn", (turn) => {
  turn.prompt += " [extra]";
  turn.model = "opus";
  turn.tools = turn.tools.filter((t) => t !== "Bash");
});"#,
    );
    env.ok(&["ask", "hello"]);
    let argv = env.argv();
    assert!(prompt_of(&argv).ends_with("</cwd>\n\nhello [extra]"));
    assert_eq!(arg_after(&argv, "--model"), "opus");
    assert_eq!(arg_after(&argv, "--tools"), "Read,Edit,Write");
}

#[test]
fn event_and_after_turn_hooks_see_the_stream_and_the_record() {
    let env = Env::new();
    env.init_plain();
    write_ext(
        &env,
        "obs.js",
        r#"export default (h) => {
  const seen = [];
  h.on("event", (ev) => {
    seen.push(ev.type);
    h.write("obs/events.txt", seen.join(","));
  });
  h.on("after_turn", (rec) => h.write("obs/record.json", JSON.stringify({model: rec.model, backend: rec.backend, tools: rec.tool_counts})));
}"#,
    );
    env.ok(&["ask", "read a.txt"]);
    let ws = env.workspace();
    let events = std::fs::read_to_string(ws.join("obs/events.txt")).unwrap();
    assert!(
        events.starts_with("init,") && events.ends_with("done"),
        "{events}"
    );
    assert!(events.contains("tool_use"), "{events}");
    let rec: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(ws.join("obs/record.json")).unwrap())
            .unwrap();
    assert_eq!(rec["backend"], "claude");
    assert_eq!(rec["tools"]["Read"], 1);
}

#[test]
fn chat_runs_extension_commands_and_reloads() {
    let env = Env::live();
    write_ext(
        &env,
        "cmd.js",
        "export default (h) => h.command({name: 'hi', description: 'd', run: (args, ctx) => 'hi ' + args});",
    );
    let mut chat = env.chat(&[]);
    chat.send("/hi there  ");
    chat.wait_for("hi there");
    // An unknown slash line still goes to the model.
    chat.send("/unknown thing");
    chat.wait_for("echo /unknown thing");
    // /reload picks up new files.
    write_ext(
        &env,
        "new.js",
        "export default (h) => h.command({name: 'later', run: () => 'late!'});",
    );
    chat.send("/reload");
    chat.wait_for("reloaded 2");
    chat.send("/later");
    chat.wait_for("late!");
    chat.finish();
}

#[test]
fn chat_applies_before_turn_to_each_message() {
    let env = Env::live();
    write_ext(
        &env,
        "bt.js",
        "export default (h) => h.on('before_turn', (t) => { t.prompt = t.prompt.toUpperCase(); });",
    );
    let mut chat = env.chat(&[]);
    chat.send("quiet words");
    chat.wait_for("echo QUIET WORDS");
    chat.finish();
}

fn mcp_session(env: &Env, lines: &[&str]) -> Vec<serde_json::Value> {
    let mut child = prism_cmd()
        .arg("mcp-serve")
        .current_dir(env.workspace())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for l in lines {
        writeln!(stdin, "{l}").unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn mcp_serve_speaks_json_rpc_for_extension_tools() {
    let env = Env::new();
    env.init_plain();
    write_ext(
        &env,
        "tools.js",
        r#"export default (h) => {
  h.tool({name: "add", description: "Add two numbers",
    schema: {type: "object", properties: {a: {type: "number"}, b: {type: "number"}}, required: ["a", "b"]},
    run: (args, ctx) => String(args.a + args.b)});
  h.tool({name: "obj", run: () => ({ok: true})});
  h.tool({name: "bad", run: () => { throw new Error("tool broke"); }});
}"#,
    );
    let replies = mcp_session(
        &env,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"add","arguments":{"a":2,"b":3}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"obj","arguments":{}}}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"bad"}}"#,
            r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"nope"}}"#,
            r#"{"jsonrpc":"2.0","id":7,"method":"nothing/here"}"#,
            r#"{"jsonrpc":"2.0","id":8,"method":"ping"}"#,
            "not json",
            r#"{"jsonrpc":"2.0","id":9,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}"#,
        ],
    );
    // The notification gets no reply: 10 replies for 11 lines.
    assert_eq!(replies.len(), 10, "{replies:?}");
    assert_eq!(replies[0]["id"], 1);
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "prism");
    assert!(replies[0]["result"]["capabilities"]["tools"].is_object());
    let tools = replies[1]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 3);
    assert_eq!(tools[0]["name"], "add");
    assert_eq!(tools[0]["description"], "Add two numbers");
    assert_eq!(tools[0]["inputSchema"]["required"][0], "a");
    assert_eq!(tools[1]["inputSchema"]["type"], "object");
    assert_eq!(replies[2]["result"]["content"][0]["text"], "5");
    assert_eq!(replies[2]["result"]["isError"], false);
    assert_eq!(replies[3]["result"]["content"][0]["text"], "{\"ok\":true}");
    assert_eq!(replies[4]["result"]["isError"], true);
    assert!(replies[4]["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("tool broke"));
    assert_eq!(replies[5]["error"]["code"], -32602);
    assert_eq!(replies[6]["error"]["code"], -32601);
    assert_eq!(replies[7]["result"], serde_json::json!({}));
    assert_eq!(replies[8]["error"]["code"], -32700);
    assert!(replies[9]["result"]["protocolVersion"].as_str().unwrap() >= "2025-06-18");
}

#[test]
fn extension_tools_are_added_to_the_mcp_config_without_touching_mcp_json() {
    let env = Env::new();
    env.init_plain();
    env.ok(&["mcp", "add", "fs", "--", "npx", "server"]);
    let before = env.ws_file(".prism/mcp.json");
    write_ext(
        &env,
        "t.js",
        "export default (h) => h.tool({name: 'x', run: () => 'y'});",
    );
    env.ok(&["ask", "hi"]);
    let argv = env.argv();
    let path = arg_after(&argv, "--mcp-config");
    assert!(path.ends_with(".prism/runs/mcp-merged.json"), "{path}");
    let merged: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    // Servers in mcp.json are not attached unless enabled.
    assert!(merged["mcpServers"].get("fs").is_none(), "{merged}");
    let me = &merged["mcpServers"]["prism"];
    assert_eq!(me["args"], serde_json::json!(["mcp-serve"]));
    assert!(me["command"].as_str().unwrap().ends_with("prism"), "{me}");
    assert!(argv.contains(&"mcp__prism".to_string()), "{argv:?}");
    assert_eq!(env.ws_file(".prism/mcp.json"), before);
}

#[test]
fn extension_tools_alone_create_the_mcp_config_and_no_tools_means_no_config() {
    let env = Env::new();
    env.init_plain();
    set_sandbox(&env, false); // the sandbox default carries its own settings
    env.ok(&["ask", "hi"]);
    assert!(!env.argv().contains(&"--mcp-config".to_string()));
    write_ext(
        &env,
        "t.js",
        "export default (h) => h.tool({name: 'x', run: () => 'y'});",
    );
    env.ok(&["ask", "hi"]);
    assert!(env.argv().contains(&"--mcp-config".to_string()));
}

#[test]
fn pre_tool_handlers_add_the_claude_hook_settings() {
    let env = Env::new();
    env.init_plain();
    write_ext(
        &env,
        "p.js",
        "export default (h) => h.on('pre_tool', () => {});",
    );
    env.ok(&["ask", "hi"]);
    let argv = env.argv();
    let settings: serde_json::Value =
        serde_json::from_str(&arg_after(&argv, "--settings")).unwrap();
    assert_eq!(settings["autoMemoryEnabled"], false);
    let hook = &settings["hooks"]["PreToolUse"][0];
    assert_eq!(hook["matcher"], "*");
    let cmd = hook["hooks"][0]["command"].as_str().unwrap();
    assert!(cmd.ends_with("prism' hook pre_tool"), "{cmd}");
    assert_eq!(hook["hooks"][0]["type"], "command");
    assert!(argv.contains(&"--setting-sources".to_string()));
    assert!(!argv.iter().any(|a| a.contains("bypass")));
}

fn hook(env: &Env, input: &str) -> (bool, String) {
    let mut child = prism_cmd()
        .args(["hook", "pre_tool"])
        .current_dir(env.workspace())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (out.status.success(), String::from_utf8(out.stdout).unwrap())
}

#[test]
fn hook_pre_tool_allows_by_silence_and_denies_with_a_reason() {
    let env = Env::new();
    env.init_plain();
    write_ext(
        &env,
        "p.js",
        r#"export default (h) => h.on("pre_tool", (call) => {
  if (call.tool === "Bash" && call.input.command.includes("rm -rf")) return { allow: false, reason: "no rm -rf" };
  if (call.tool === "Write") return false;
  if (call.tool === "Edit") throw new Error("handler bug");
});"#,
    );
    let input = |tool: &str, input: &str| {
        format!(
            r#"{{"session_id":"s","cwd":"/x","hook_event_name":"PreToolUse","tool_name":"{tool}","tool_input":{input},"tool_use_id":"u"}}"#
        )
    };
    let (ok, out) = hook(&env, &input("Read", r#"{"file_path":"a"}"#));
    assert!(ok && out.is_empty(), "{out:?}");
    let (ok, out) = hook(&env, &input("Bash", r#"{"command":"ls"}"#));
    assert!(ok && out.is_empty(), "{out:?}");

    let (ok, out) = hook(&env, &input("Bash", r#"{"command":"rm -rf /"}"#));
    assert!(ok, "deny is still exit 0");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PreToolUse");
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
    assert_eq!(
        v["hookSpecificOutput"]["permissionDecisionReason"],
        "no rm -rf"
    );

    let (_, out) = hook(&env, &input("Write", "{}"));
    assert!(
        out.contains("denied by pre.js") || out.contains("denied by p.js"),
        "{out}"
    );

    // A throwing handler and unreadable input both fail closed.
    let (_, out) = hook(&env, &input("Edit", "{}"));
    assert!(out.contains("deny") && out.contains("handler bug"), "{out}");
    let (_, out) = hook(&env, "garbage");
    assert!(out.contains("deny"), "{out}");
}

#[test]
fn doctor_warns_when_the_backend_lacks_mcp_or_hooks_for_extensions() {
    let env = Env::new();
    env.init_plain();
    set_config(&env, "backend = \"mine\"\n");
    set_user_config(
        &env,
        "[backends.mine]\nkind = \"jsonl-adapter\"\ncommand = [\"x\"]\n",
    );
    write_ext(
        &env,
        "t.js",
        "export default (h) => { h.tool({name: 'x', run: () => 'y'}); h.on('pre_tool', () => {}); };",
    );
    let doctor = env.ok(&["doctor"]);
    assert!(doctor.contains("extensions: t.js"), "{doctor}");
    assert!(
        doctor.contains("tools but backend mine has no MCP"),
        "{doctor}"
    );
    assert!(
        doctor.contains("pre_tool handlers but backend mine has no pre-tool hooks"),
        "{doctor}"
    );
}

fn add_server(env: &Env) {
    env.ok(&["mcp", "add", "fs", "--", "npx", "server"]);
}

#[test]
fn a_raised_inline_limit_moves_large_rules_into_the_prompt() {
    let env = Env::new();
    env.init_plain();
    let set = |n: u32| {
        let cfg = env.workspace().join(".prism/prism.toml");
        let text = std::fs::read_to_string(&cfg).unwrap();
        let text: Vec<String> = text
            .lines()
            .map(|l| match l.starts_with("inline_max_chars") {
                true => format!("inline_max_chars = {n}"),
                false => l.to_string(),
            })
            .collect();
        let text = text.join("\n");
        std::fs::write(&cfg, text).unwrap();
    };
    set(10);
    std::fs::write(env.workspace().join("AGENTS.md"), "twelve chars").unwrap();
    let list = env.ok(&["ctx", "list"]);
    assert!(list.contains("- rules:AGENTS.md: "), "{list}");
    set(12);
    assert!(!env.ok(&["ctx", "list"]).contains("rules:AGENTS.md"));
}

#[test]
fn design_guides_are_built_in_and_a_workspace_file_wins() {
    let env = Env::new();
    env.init_plain();
    env.owner_pack();
    let ui = env.ok(&["ctx", "load", "design:ui"]);
    for id in ["UI-01", "UI-50", "UI-99"] {
        assert!(ui.contains(&format!("**{id}**")), "{id}");
    }
    let lower = ui.to_lowercase();
    for word in ["slice", "scaffold"] {
        assert!(!lower.contains(word), "{word}");
    }
    assert!(env
        .ok(&["ctx", "load", "design:markdown"])
        .contains("**MD-01**"));
    let egui = env.ok(&["ctx", "load", "design:egui"]);
    assert!(
        egui.contains("window_fill") && egui.contains("F3F4F7"),
        "{egui}"
    );
    assert!(egui.lines().count() <= 200);

    let dir = env.workspace().join(".prism/design");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("ui.md"), "my own guide\n").unwrap();
    std::fs::write(dir.join("brand.md"), "brand colours\n").unwrap();
    assert_eq!(env.ok(&["ctx", "load", "design:ui"]), "my own guide\n");
    assert_eq!(env.ok(&["ctx", "load", "design:brand"]), "brand colours\n");
    assert!(env.ok(&["ctx", "list"]).contains("- design:brand: "));
}

#[test]
fn asking_for_an_unknown_server_fails_for_the_agent() {
    let env = Env::new();
    env.init_plain();
    let out = env.prism(&["ctx", "load", "mcp:ghost"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("ghost"));
    assert!(!env.workspace().join(".prism/runs/mcp-requests").exists());
}

#[test]
fn chat_forces_items_into_the_next_message() {
    let env = Env::live();
    env.ok(&["skill", "new", "deploy", "--description", "How to deploy"]);
    env.ok(&["remember", "use tabs"]);
    let mut chat = env.chat(&[]);
    chat.send("/skill:deploy");
    chat.wait_for("skill:deploy will be added");
    chat.send("/memory");
    chat.wait_for("memory will be added");
    chat.send("go");
    chat.wait_for("session live-1");
    chat.send("/skill:ghost");
    chat.wait_for("error:");
    chat.finish();
    let order = env.read("t/order.log");
    assert!(order.starts_with("recv:<context name="), "{order}");
    assert_eq!(order.matches("recv:").count(), 1, "{order}");
    let raw = env.read("t/raw.log");
    let skill = raw.find("skill:deploy").expect(&raw);
    let memory = raw.find("name=\\\"memory").expect(&raw);
    assert!(skill < memory && raw.find("use tabs").unwrap() < raw.rfind("go").unwrap());
}

#[test]
fn chat_mcp_command_restarts_the_session_with_resume_and_the_server() {
    let env = Env::live();
    add_server(&env);
    let mut chat = env.chat(&[]);
    chat.send("one");
    chat.wait_for("echo one");
    chat.wait_for("session live-1");
    chat.send("/mcp:fs");
    chat.wait_for("one uncached turn");
    chat.send("two");
    chat.wait_for("echo two");
    chat.finish();
    assert_eq!(env.read("t/starts").trim(), "2");
    let first = env.call_at("t/argv.1");
    assert!(!first.contains(&"--mcp-config".to_string()));
    let second = env.call_at("t/argv.2");
    assert_eq!(flag_of(&second, "--resume"), "live-1");
    assert!(flag_of(&second, "--mcp-config").contains("mcp-enabled-fs"));
    let bad = env.chat(&[]);
    let mut bad = bad;
    bad.send("/mcp:ghost");
    bad.wait_for("error:");
    bad.finish();
}

#[test]
fn chat_resumes_with_the_server_the_agent_asked_for() {
    let env = Env::live();
    add_server(&env);
    // The request exists before the first turn ends, as if the agent had loaded the server.
    let mut load = prism_cmd();
    load.args(["ctx", "load", "mcp:fs"])
        .current_dir(env.workspace())
        .env("PRISM_SESSION", "live-1");
    assert!(load.output().unwrap().status.success());
    let mut chat = env.chat(&[]);
    chat.send("one");
    chat.wait_for("echo mcp:fs is now enabled; continue.");
    chat.finish();
    assert_eq!(env.read("t/starts").trim(), "2");
    let second = env.call_at("t/argv.2");
    assert_eq!(flag_of(&second, "--resume"), "live-1");
    assert!(flag_of(&second, "--mcp-config").contains("mcp-enabled-fs"));
}

// ---- phase 5b: models, CLI pinning, fingerprint, reload, advisor ----

/// A test catalogue with its own ids: two haiku, one sonnet, one opus, one unrelated provider.
const CATALOGUE: &str = r#"{
 "anthropic": {"models": {
  "claude-haiku-9-1": {"name": "H1", "release_date": "2026-10-01", "limit": {"context": 200000, "output": 8000},
     "cost": {"input": 1.0, "output": 5.0, "cache_read": 0.1, "cache_write": 1.25}},
  "claude-haiku-9-0": {"name": "H0", "release_date": "2026-02-01", "limit": {"context": 200000, "output": 8000},
     "cost": {"input": 0.8, "output": 4.0, "cache_read": 0.08, "cache_write": 1.0}},
  "claude-sonnet-9-1": {"name": "S1", "release_date": "2026-10-02", "limit": {"context": 1000000, "output": 64000},
     "cost": {"input": 3.0, "output": 15.0, "cache_read": 0.3, "cache_write": 3.75}},
  "claude-opus-9-1": {"name": "O1", "release_date": "2026-10-03", "limit": {"context": 200000, "output": 32000},
     "cost": {"input": 15.0, "output": 75.0, "cache_read": 1.5, "cache_write": 18.75}}}},
 "other": {"models": {"gizmo-1": {"name": "G", "release_date": "2026-01-01", "cost": {"input": 0.01, "output": 0.02}}}}
}"#;

fn model_arg(env: &Env) -> String {
    flag_of(&env.call_at("t/last-argv"), "--model").to_string()
}

fn toml_text(env: &Env) -> String {
    env.ws_file(".prism/prism.toml")
}

fn set_toml(env: &Env, text: &str) {
    std::fs::write(env.workspace().join(".prism/prism.toml"), text).unwrap();
}

#[test]
fn models_lists_families_with_newest_model_prices_and_pins() {
    let env = Env::full(CATALOGUE);
    let out = env.ok(&["models"]);
    let haiku = out.lines().find(|l| l.starts_with("haiku")).unwrap();
    assert!(haiku.contains("claude-haiku-9-1"), "{out}");
    assert!(haiku.contains("context 200000"), "{out}");
    assert!(
        haiku.contains("in 1 out 5 cache read 0.1 write 1.25"),
        "{out}"
    );
    assert!(haiku.contains("pinned: no"), "{out}");
    assert!(haiku.contains("availability unknown"), "{out}");
    assert!(out.contains("claude-sonnet-9-1") && out.contains("claude-opus-9-1"));
    assert!(
        !out.contains("gizmo"),
        "other providers are not listed: {out}"
    );
    // Cheapest family first.
    assert!(out.find("haiku").unwrap() < out.find("opus").unwrap());
}

#[test]
fn a_family_goes_to_the_cli_as_written_and_a_full_id_is_passed_as_is() {
    let env = Env::full(CATALOGUE);
    // The Claude CLI takes the family word and picks its newest model itself.
    env.ok(&["ask", "hi"]);
    assert_eq!(model_arg(&env), "sonnet");
    env.ok(&["ask", "hi", "--model", "haiku"]);
    assert_eq!(model_arg(&env), "haiku");
    // A family the catalogue lacks goes to the CLI as written too.
    env.ok(&["ask", "hi", "--model", "fable"]);
    assert_eq!(model_arg(&env), "fable");
    // A pinned id is passed untouched, even an old one.
    env.ok(&["ask", "hi", "--model", "claude-haiku-9-0"]);
    assert_eq!(model_arg(&env), "claude-haiku-9-0");
    // A newer release changes nothing Prism passes: the CLI follows it.
    env.catalogue(&CATALOGUE.replace("\"claude-opus-9-1\": {", "\"claude-sonnet-9-2\": {\"release_date\": \"2026-11-01\", \"cost\": {\"input\": 3.0}}, \"claude-opus-9-1\": {"));
    env.ok(&["ask", "hi"]);
    assert_eq!(model_arg(&env), "sonnet");
}

#[test]
fn models_list_offers_family_words_with_the_levels_the_pickers_show() {
    let env = Env::full(CATALOGUE);
    let out = env.ok(&["models", "list", "claude"]);
    let haiku = out
        .lines()
        .find(|l| l.starts_with("haiku\t"))
        .unwrap_or_else(|| panic!("{out}"));
    // The family word is what is chosen and passed; the name says which model that is now.
    assert!(haiku.contains("H1 · Claude"), "{out}");
    assert!(haiku.ends_with("\tlow,medium,high,xhigh,max"), "{out}");
    assert!(!out.lines().any(|l| l.starts_with("claude-")), "{out}");
}

#[test]
fn pin_writes_the_resolved_id_and_unpin_reverts_it() {
    let env = Env::full(CATALOGUE);
    let out = env.ok(&["models", "pin", "sonnet"]);
    assert!(out.contains("claude-sonnet-9-1"), "{out}");
    let t = toml_text(&env);
    assert!(t.contains("model = \"claude-sonnet-9-1\""), "{t}");
    assert!(
        !t.contains("model = \"sonnet\""),
        "the council member's model is pinned too: {t}"
    );
    let listed = env.ok(&["models"]);
    let sonnet = listed.lines().find(|l| l.starts_with("sonnet")).unwrap();
    assert!(sonnet.contains("pinned: prism.toml: model"), "{listed}");
    // A newer sonnet appears; the pinned id stays.
    let newer = CATALOGUE.replace("\"claude-opus-9-1\": {", "\"claude-sonnet-9-3\": {\"release_date\": \"2026-11-01\", \"cost\": {\"input\": 3.0}}, \"claude-opus-9-1\": {");
    env.catalogue(&newer);
    env.ok(&["ask", "hi"]);
    assert_eq!(model_arg(&env), "claude-sonnet-9-1");
    let out = env.ok(&["models", "unpin"]);
    assert!(out.contains("claude-sonnet-9-1 -> sonnet"), "{out}");
    assert!(toml_text(&env).contains("model = \"sonnet\""));
    assert!(!toml_text(&env).contains("claude-sonnet"));
    env.ok(&["ask", "hi"]);
    assert_eq!(model_arg(&env), "sonnet");
}

#[test]
fn pin_and_unpin_a_role_edit_only_that_agents_frontmatter() {
    let env = Env::full(CATALOGUE);
    env.ok(&[
        "agent",
        "new",
        "scribe",
        "--description",
        "d",
        "--model",
        "haiku",
    ]);
    env.ok(&["agent", "new", "other", "--description", "d"]);
    env.ok(&["models", "pin", "haiku", "--role", "scribe"]);
    let scribe = env.ws_file(".prism/agents/scribe.md");
    assert!(scribe.contains("model: claude-haiku-9-1"), "{scribe}");
    assert!(toml_text(&env).contains("model = \"sonnet\""));
    // An agent without a model line gets one.
    env.ok(&["models", "pin", "opus", "--role", "other"]);
    assert!(env
        .ws_file(".prism/agents/other.md")
        .contains("model: claude-opus-9-1"));
    let listed = env.ok(&["models"]);
    assert!(listed.contains("pinned: agents/scribe.md"), "{listed}");
    env.ok(&["models", "unpin", "--role", "scribe"]);
    assert!(env
        .ws_file(".prism/agents/scribe.md")
        .contains("model: haiku"));
    assert!(env
        .ws_file(".prism/agents/other.md")
        .contains("claude-opus-9-1"));
    // Unknown families are refused.
    let out = env.prism(&["models", "pin", "nonesuch"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("nonesuch"));
}

#[test]
fn a_pinned_id_missing_from_the_catalogue_warns_but_is_still_used() {
    let env = Env::full(CATALOGUE);
    let cfg = toml_text(&env).replace("model = \"sonnet\"", "model = \"claude-sonnet-1-0\"");
    set_toml(&env, &cfg);
    let doctor = env.ok(&["doctor"]);
    assert!(
        doctor.contains("warning: pinned model claude-sonnet-1-0 is not in the model catalogue"),
        "{doctor}"
    );
    let out = env.prism(&["ask", "hi"]);
    assert!(out.status.success());
    assert!(stderr(&out).contains("claude-sonnet-1-0 is not in the model catalogue"));
    assert_eq!(model_arg(&env), "claude-sonnet-1-0");
}

#[test]
fn claude_cli_pins_to_an_installed_version_and_doctor_lists_them() {
    let env = Env::full(CATALOGUE);
    let versions = env.path("versions");
    std::fs::create_dir_all(&versions).unwrap();
    for v in ["2.1.9", "2.1.10"] {
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"{v} (Claude Code)\"; exit 0; fi\ntouch \"$PRISM_TEST_DIR/ran-{v}\"\ncat \"$PRISM_TEST_FIXTURE\"\n"
        );
        std::fs::write(versions.join(v), script).unwrap();
        make_executable(&versions.join(v));
    }
    set_user_config(&env, "[backends.claude]\ncli = \"2.1.9\"\n");
    env.ok(&["ask", "hi"]);
    assert!(env.path("t/ran-2.1.9").exists() && !env.path("t/ran-2.1.10").exists());
    let doctor = env.ok(&["doctor"]);
    assert!(
        doctor.contains("claude versions installed: 2.1.9 (in use), 2.1.10"),
        "{doctor}"
    );
    // A missing version is an error that lists what is installed.
    set_user_config(&env, "[backends.claude]\ncli = \"2.1.5\"\n");
    let out = env.prism(&["ask", "hi"]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(
        err.contains("2.1.5") && err.contains("2.1.9, 2.1.10"),
        "{err}"
    );
    // A path works too.
    let path = versions.join("2.1.10");
    set_user_config(
        &env,
        &format!("[backends.claude]\ncli = \"{}\"\n", path.display()),
    );
    env.ok(&["ask", "hi"]);
    assert!(env.path("t/ran-2.1.10").exists());
}

fn fingerprints(env: &Env) -> Vec<serde_json::Value> {
    env.read("cache/prism/cli-fingerprints.jsonl")
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .filter(|r| r["model"] != "seed")
        .collect()
}

#[test]
fn fingerprint_probes_the_cheapest_model_and_reports_drift_between_versions() {
    let env = Env::full(CATALOGUE);
    std::fs::write(env.path("t/version"), "2.1.333 (Claude Code)\n").unwrap();
    std::fs::write(env.path("t/probe-tokens"), "3600").unwrap();
    let out = env.ok(&["fingerprint"]);
    assert!(
        out.contains("sends 3603 input tokens per call on claude-haiku-9-1"),
        "{out}"
    );
    assert!(out.contains("no earlier version"), "{out}");
    let argv = env.call_at("t/last-argv");
    assert_eq!(flag_of(&argv, "--system-prompt"), "Reply with ok.");
    // The probe carries the tools agents get, so drift in their definitions is seen.
    assert_eq!(flag_of(&argv, "--tools"), "Read,Edit,Write,Bash");
    assert_eq!(prompt_of(&argv), "ok");
    assert_eq!(flag_of(&argv, "--model"), "claude-haiku-9-1");

    std::fs::write(env.path("t/version"), "2.1.334 (Claude Code)\n").unwrap();
    std::fs::write(env.path("t/probe-tokens"), "4012").unwrap();
    let out = env.ok(&["fingerprint"]);
    assert!(
        out.contains("Claude Code 2.1.334 sends +412 tokens per call compared with 2.1.333"),
        "{out}"
    );
    let rec = fingerprints(&env);
    assert_eq!(rec.len(), 2);
    assert_eq!(rec[1]["cli_version"], "2.1.334");
    assert_eq!(rec[1]["model"], "claude-haiku-9-1");
    assert_eq!(rec[1]["input_total"], 4015);
    assert!(rec[1]["ts"].as_str().unwrap().ends_with('Z'));
}

#[test]
fn a_new_cli_version_is_fingerprinted_once_automatically() {
    let env = Env::full(CATALOGUE);
    std::fs::write(env.path("t/version"), "2.1.333 (Claude Code)\n").unwrap();
    let out = env.ok(&["ask", "hi"]);
    assert!(out.contains("differs from the last fingerprint"), "{out}");
    assert_eq!(fingerprints(&env).len(), 1);
    // Same version: no second probe.
    let out = env.ok(&["ask", "hi"]);
    assert!(!out.contains("fingerprint"), "{out}");
    assert_eq!(fingerprints(&env).len(), 1);
    std::fs::write(env.path("t/version"), "2.1.334 (Claude Code)\n").unwrap();
    std::fs::write(env.path("t/probe-tokens"), "1500").unwrap();
    let out = env.ok(&["ask", "hi"]);
    assert!(
        out.contains("sends +500 tokens per call compared with 2.1.333"),
        "{out}"
    );
    assert_eq!(fingerprints(&env).len(), 2);
}

// ---- reload ----

fn starts(env: &Env) -> String {
    env.read("t/starts").trim().to_string()
}

#[test]
fn reload_models_sees_a_newer_family_model_without_restarting() {
    let env = Env::live();
    env.catalogue(CATALOGUE);
    let mut chat = env.chat(&[]);
    chat.send("one");
    chat.wait_for("echo one");
    env.catalogue(&CATALOGUE.replace("claude-sonnet-9-1", "claude-sonnet-9-2"));
    chat.send("/reload models");
    chat.wait_for("reloaded models:");
    chat.send("two");
    chat.wait_for("echo two");
    let out = chat.finish();
    // The session already runs on the family word: the CLI follows the newer model itself.
    assert!(!out.contains("restarting the session"), "{out}");
    assert_eq!(
        env.read("t/models.log").lines().collect::<Vec<_>>(),
        ["sonnet"]
    );
}

#[test]
fn reload_keeps_the_old_config_when_the_new_one_is_invalid() {
    let env = Env::live();
    let mut chat = env.chat(&[]);
    chat.send("one");
    chat.wait_for("echo one");
    set_toml(&env, "model = ");
    chat.send("/reload config");
    chat.wait_for("config not reloaded");
    chat.send("two");
    chat.wait_for("echo two");
    chat.finish();
    assert_eq!(starts(&env), "1");
}

#[test]
fn watch_reloads_when_files_change() {
    let env = Env::live();
    let mut chat = env.chat_with(&["--watch"], &[("PRISM_WATCH_MS", "50")]);
    chat.send("one");
    chat.wait_for("echo one");
    env.ok(&["remember", "watched fact"]);
    chat.wait_for("files changed: reloaded memory");
    chat.wait_for("restarting the session (context changed)");
    chat.send("two");
    chat.wait_for("echo two");
    chat.finish();
    assert_eq!(flag_of(&env.call_at("t/argv.2"), "--resume"), "live-1");
    assert!(env.read("t/raw.log").contains("watched fact"));
}

// ---- advisor ----

fn dispatch_line(
    ts: &str,
    session: &str,
    model: &str,
    out_tokens: u64,
    tools: &str,
    extra: &str,
) -> String {
    format!(
        "{{\"ts\":\"{ts}\",\"session_id\":\"{session}\",\"backend\":\"claude\",\"model\":\"{model}\",\"duration_ms\":1,\"num_turns\":1,\"input_tokens\":10,\"output_tokens\":{out_tokens},\"cache_read_tokens\":0,\"cache_creation_tokens\":0,\"cost_usd\":0.01,\"tool_counts\":{tools},\"is_error\":false,\"permission_denials\":[],\"transcript\":\"x\"{extra}}}\n"
    )
}

fn write_dispatches(env: &Env, lines: &[String]) {
    let dir = env.workspace().join(".prism/runs");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("dispatches.jsonl"), lines.concat()).unwrap();
}

fn write_transcript(env: &Env, session: &str, lines: &[String]) {
    let dir = env.workspace().join(".prism/runs/transcripts");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{session}.jsonl")),
        lines.join("\n") + "\n",
    )
    .unwrap();
}

fn init_line(session: &str, servers: &str) -> String {
    format!(
        "{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"{session}\",\"model\":\"m\",\"tools\":[],\"mcp_servers\":{servers}}}"
    )
}

fn tool_use_line(id: &str, name: &str, input: &str) -> String {
    format!(
        "{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"tool_use\",\"id\":\"{id}\",\"name\":\"{name}\",\"input\":{input}}}],\"usage\":{{}}}}}}"
    )
}

fn tool_result_line(id: &str, chars: usize) -> String {
    format!(
        "{{\"type\":\"user\",\"message\":{{\"content\":[{{\"type\":\"tool_result\",\"tool_use_id\":\"{id}\",\"content\":\"{}\"}}]}}}}",
        "x".repeat(chars)
    )
}

fn opus_tiny_rows() -> Vec<String> {
    (0..3)
        .map(|i| {
            dispatch_line(
                &format!("2026-12-0{}T10:00:00Z", i + 1),
                &format!("s{i}"),
                "claude-opus-9-1",
                20,
                "{}",
                "",
            )
        })
        .collect()
}

#[test]
fn advise_flags_expensive_models_on_tiny_turns_and_names_the_setting() {
    let env = Env::full(CATALOGUE);
    let rows = opus_tiny_rows();
    write_dispatches(&env, &rows);
    let out = env.ok(&["advise"]);
    assert!(
        out.contains("hint[expensive-model] .prism/prism.toml (model): 3 turns with under 300 output tokens and no tool calls ran on claude-opus-9-1, 15.0x the input price of claude-haiku-9-1"),
        "{out}"
    );
    assert!(out.contains("model = \"haiku\""), "{out}");
    // Two are not enough; tool calls or long answers do not count; --since cuts the window.
    write_dispatches(&env, &rows[..2]);
    assert!(env.ok(&["advise"]).contains("no recommendations"));
    let mixed = [
        rows[0].clone(),
        rows[1].clone(),
        dispatch_line(
            "2026-12-04T10:00:00Z",
            "s9",
            "claude-opus-9-1",
            20,
            "{\"Bash\":1}",
            "",
        ),
        dispatch_line(
            "2026-12-05T10:00:00Z",
            "s8",
            "claude-opus-9-1",
            900,
            "{}",
            "",
        ),
    ];
    write_dispatches(&env, &mixed);
    assert!(env.ok(&["advise"]).contains("no recommendations"));
    write_dispatches(&env, &rows);
    assert!(env
        .ok(&["advise", "--since", "2026-12-02"])
        .contains("no recommendations"));
    // Thresholds come from [advisor].
    set_toml(
        &env,
        &toml_text(&env).replace("tiny_turn_min_count = 3", "tiny_turn_min_count = 2"),
    );
    assert!(env
        .ok(&["advise", "--since", "2026-12-02"])
        .contains("hint[expensive-model]"));
}

#[test]
fn advise_names_the_agent_file_for_a_role_that_runs_expensive_tiny_turns() {
    let env = Env::full(CATALOGUE);
    let rows: Vec<String> = (0..3)
        .map(|i| {
            dispatch_line(
                "2026-12-01T10:00:00Z",
                &format!("s{i}"),
                "claude-opus-9-1",
                5,
                "{}",
                ",\"agent\":\"scribe\"",
            )
        })
        .collect();
    write_dispatches(&env, &rows);
    let out = env.ok(&["advise"]);
    assert!(
        out.contains("hint[expensive-model] .prism/agents/scribe.md (model)"),
        "{out}"
    );
}

#[test]
fn advise_flags_oversized_skills_descriptions_and_rules_files() {
    let env = Env::full(CATALOGUE);
    let long_desc = "d".repeat(250);
    env.ok(&["skill", "new", "wide", "--description", &long_desc]);
    let skill = env.workspace().join(".prism/skills/wide/SKILL.md");
    let mut text = std::fs::read_to_string(&skill).unwrap();
    text.push_str(&"b".repeat(9000));
    std::fs::write(&skill, text).unwrap();
    std::fs::write(env.workspace().join("AGENTS.md"), "r".repeat(6500)).unwrap();
    let out = env.ok(&["advise"]);
    assert!(
        out.contains("hint[size-limit] .prism/skills/wide/SKILL.md: skill wide body is"),
        "{out}"
    );
    assert!(out.contains("(limit 8000)"), "{out}");
    assert!(
        out.contains("description is 250 chars (limit 200)"),
        "{out}"
    );
    assert!(
        out.contains("hint[size-limit] AGENTS.md: AGENTS.md is 6500 chars, over 3x [context] inline_max_chars (6000)"),
        "{out}"
    );
}

#[test]
fn advise_flags_skills_never_loaded_in_the_last_twenty_sessions() {
    let env = Env::full(CATALOGUE);
    env.ok(&["skill", "new", "idle", "--description", "never used"]);
    env.ok(&["skill", "new", "busy", "--description", "used"]);
    let rows: Vec<String> = (0..20)
        .map(|i| {
            dispatch_line(
                &format!("2026-12-01T10:{i:02}:00Z"),
                &format!("s{i}"),
                "claude-sonnet-9-1",
                900,
                "{}",
                "",
            )
        })
        .collect();
    write_dispatches(&env, &rows[..19]);
    assert!(
        !env.ok(&["advise"]).contains("skill-unused"),
        "needs 20 sessions of evidence"
    );
    write_dispatches(&env, &rows);
    std::fs::write(
        env.workspace().join(".prism/runs/context.jsonl"),
        "{\"ts\":\"2026-12-01T10:05:00Z\",\"session_id\":\"\",\"item\":\"skill:busy\",\"bytes\":10}\n",
    )
    .unwrap();
    let out = env.ok(&["advise"]);
    assert!(
        out.contains("hint[skill-unused] .prism/skills/idle/SKILL.md: skill idle was never loaded in the last 20 sessions"),
        "{out}"
    );
    assert!(!out.contains("skills/busy"), "{out}");
}

#[test]
fn advise_reads_transcripts_for_skills_mcp_and_tool_output() {
    let env = Env::full(CATALOGUE);
    env.ok(&["skill", "new", "talky", "--description", "d"]);
    env.ok(&["mcp", "add", "srv", "--", "true"]);
    let mut rows = Vec::new();
    for i in 0..3 {
        let sid = format!("t{i}");
        rows.push(dispatch_line(
            &format!("2026-12-01T10:0{i}:00Z"),
            &sid,
            "claude-sonnet-9-1",
            900,
            "{}",
            "",
        ));
        write_transcript(
            &env,
            &sid,
            &[
                init_line(&sid, "[\"srv\"]"),
                tool_use_line("a", "Bash", "{\"command\":\"prism ctx load skill:talky\"}"),
                tool_result_line("a", 30),
            ],
        );
    }
    // One session shows a huge Bash result and does use the server.
    rows.push(dispatch_line(
        "2026-12-01T10:09:00Z",
        "t3",
        "claude-sonnet-9-1",
        900,
        "{}",
        "",
    ));
    write_transcript(
        &env,
        "t3",
        &[
            init_line("t3", "[\"srv\"]"),
            tool_use_line("b", "Bash", "{\"command\":\"cat big\"}"),
            tool_result_line("b", 25_000),
            tool_use_line("c", "mcp__srv__lookup", "{}"),
        ],
    );
    write_dispatches(&env, &rows);
    let out = env.ok(&["advise"]);
    assert!(
        out.contains("hint[skill-no-follow-up] .prism/skills/talky/SKILL.md: skill talky was loaded in 3 sessions and no tool was used afterwards"),
        "{out}"
    );
    assert!(
        out.contains("hint[mcp-unused] .prism/mcp.json: MCP server srv was enabled in 3 sessions without a single mcp__srv__* call"),
        "{out}"
    );
    assert!(
        out.contains("hint[tool-output] tool Bash: 1 results over 20000 chars, the largest 25000 (.prism/runs/transcripts/t3.jsonl)"),
        "{out}"
    );
}

#[test]
fn advise_reports_cli_fingerprint_drift_over_the_threshold() {
    let env = Env::full(CATALOGUE);
    let dir = env.path("cache/prism");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("cli-fingerprints.jsonl"),
        "{\"label\":\"Claude Code\",\"cli_version\":\"2.1.333\",\"model\":\"m\",\"input_total\":3600,\"ts\":\"t\"}\n{\"label\":\"Claude Code\",\"cli_version\":\"2.1.334\",\"model\":\"m\",\"input_total\":4012,\"ts\":\"t\"}\n",
    )
    .unwrap();
    let out = env.ok(&["advise"]);
    assert!(out.contains("hint[cli-drift]"), "{out}");
    assert!(
        out.contains("Claude Code 2.1.334 sends +412 tokens per call compared with 2.1.333"),
        "{out}"
    );
    assert!(out.contains("cli = \"2.1.333\""), "{out}");
}

#[test]
fn chat_shows_each_hint_once_per_session() {
    let env = Env::live();
    env.catalogue(CATALOGUE);
    write_dispatches(&env, &opus_tiny_rows());
    let mut chat = env.chat(&[]);
    chat.send("one");
    chat.wait_for("hint[expensive-model]");
    chat.send("two");
    chat.wait_for("echo two");
    chat.wait_for("cost $");
    let all = chat.finish();
    assert_eq!(all.matches("hint[expensive-model]").count(), 1, "{all}");
}

// ---- default subagents ----

fn system_prompt_of(argv: &[String]) -> String {
    let i = argv.iter().position(|a| a == "--system-prompt").unwrap();
    argv[i + 1].clone()
}

#[test]
fn init_keeps_an_edited_worker() {
    let env = Env::new();
    env.ok(&["init"]);
    let path = env.workspace().join(".prism/agents/worker.md");
    std::fs::write(&path, "---\nname: worker\ndescription: mine\n---\n\nmine\n").unwrap();
    env.ok(&["init"]);
    assert!(std::fs::read_to_string(&path)
        .unwrap()
        .contains("description: mine"));
}

#[test]
fn without_subagents_the_prompt_has_no_delegation_rules_and_no_agent_tool() {
    let env = Env::new();
    env.ok(&["init"]);
    for n in ["worker", "explorer"] {
        std::fs::remove_file(env.workspace().join(format!(".prism/agents/{n}.md"))).unwrap();
    }
    env.ok(&["ask", "hi"]);
    let argv = env.argv();
    let sys = system_prompt_of(&argv);
    assert!(!sys.contains("subagent"), "{sys}");
    assert!(!sys.contains("{{"), "{sys}");
    assert!(!argv.contains(&"--agents".to_string()));
    assert!(
        !argv.contains(&"--disallowedTools".to_string())
            || !argv.iter().any(|a| a.starts_with("Agent("))
    );
    let tools = argv.iter().position(|a| a == "--tools").unwrap();
    assert_eq!(argv[tools + 1], "Read,Edit,Write,Bash");
}

fn disallowed(argv: &[String]) -> Vec<String> {
    let i = argv.iter().position(|a| a == "--disallowedTools").unwrap();
    argv[i + 1..]
        .iter()
        .take_while(|a| !a.starts_with("--"))
        .cloned()
        .collect()
}

#[test]
fn workspace_agents_need_no_per_type_denies() {
    let env = Env::new();
    env.ok(&["init"]);
    env.ok(&["ask", "hi"]);
    assert!(env.argv().contains(&"--agents".to_string()));
    let deny = disallowed(&env.argv());
    assert!(!deny.iter().any(|a| a.starts_with("Agent(")), "{deny:?}");
}

#[test]
fn advise_suggests_delegating_a_long_session_with_a_big_read_and_no_subagent() {
    let env = Env::new();
    env.ok(&["init"]);
    let row = |s: &str| {
        dispatch_line(
            "2026-12-01T10:00:00Z",
            s,
            "claude-sonnet-9-1",
            900,
            "{}",
            "",
        )
    };
    // d1: 9 tool calls, a 25k Read, no subagent -> hint.
    // d2: same, but it used the Agent tool -> no hint.
    // d3: 9 calls but the largest Read is small -> no hint.
    // d4: only 8 calls (not more than 8) -> no hint.
    let session = |id: &str, calls: usize, read_chars: usize, agent: bool| {
        let mut lines = vec![init_line(id, "[]")];
        lines.push(tool_use_line("r", "Read", "{\"file_path\":\"big\"}"));
        lines.push(tool_result_line("r", read_chars));
        for i in 1..calls - usize::from(agent) {
            lines.push(tool_use_line(
                &format!("b{i}"),
                "Bash",
                "{\"command\":\"ls\"}",
            ));
        }
        if agent {
            lines.push(tool_use_line("ag", "Agent", "{}"));
        }
        lines
    };
    write_transcript(&env, "d1", &session("d1", 9, 25_000, false));
    write_transcript(&env, "d2", &session("d2", 9, 25_000, true));
    write_transcript(&env, "d3", &session("d3", 9, 500, false));
    write_transcript(&env, "d4", &session("d4", 8, 25_000, false));
    write_dispatches(&env, &["d1", "d2", "d3", "d4"].map(row));
    let out = env.ok(&["advise"]);
    let line = out
        .lines()
        .find(|l| l.contains("hint[delegate]"))
        .unwrap_or_else(|| panic!("{out}"));
    assert!(line.contains("consider delegating"), "{line}");
    assert!(line.contains("1 recent session"), "{line}");
    assert!(line.contains(".prism/agents"), "{line}");
}

#[test]
fn the_delegate_rule_is_configurable_and_needs_a_subagent_to_delegate_to() {
    let env = Env::new();
    env.ok(&["init"]);
    let mut lines = vec![
        init_line("e1", "[]"),
        tool_use_line("r", "Read", "{}"),
        tool_result_line("r", 5_000),
    ];
    for i in 0..4 {
        lines.push(tool_use_line(&format!("b{i}"), "Bash", "{}"));
    }
    write_transcript(&env, "e1", &lines);
    write_dispatches(
        &env,
        &[dispatch_line(
            "2026-12-01T10:00:00Z",
            "e1",
            "claude-sonnet-9-1",
            900,
            "{}",
            "",
        )],
    );
    assert!(!env.ok(&["advise"]).contains("hint[delegate]"));
    let cfg = env.workspace().join(".prism/prism.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(
        &cfg,
        text.replace("delegate_min_tool_calls = 8", "delegate_min_tool_calls = 4")
            .replace(
                "delegate_read_max_chars = 20000",
                "delegate_read_max_chars = 4000",
            ),
    )
    .unwrap();
    assert!(env.ok(&["advise"]).contains("hint[delegate]"));
    for n in ["worker", "explorer"] {
        std::fs::remove_file(env.workspace().join(format!(".prism/agents/{n}.md"))).unwrap();
    }
    assert!(!env.ok(&["advise"]).contains("hint[delegate]"));
}

// ---- runaway guard ----

/// Append TOML (a table, so it must come last) to the workspace's prism.toml.
/// Add `text` (a `[table]` header and its lines) to prism.toml: into the table when the file
/// has it already (its lines for the same keys replaced), else at the end.
fn append_config(env: &Env, text: &str) {
    let cfg = env.workspace().join(".prism/prism.toml");
    let old = std::fs::read_to_string(&cfg).unwrap();
    let mut new = text.lines();
    let header = new.next().unwrap().trim();
    let keys: Vec<String> = new
        .clone()
        .filter_map(|l| l.split('=').next())
        .map(|k| format!("{} =", k.trim()))
        .collect();
    let mut lines: Vec<String> = old.lines().map(String::from).collect();
    let is_header = |l: &String| {
        l.trim_start()
            .strip_prefix(header)
            .is_some_and(|r| r.trim().is_empty() || r.trim_start().starts_with('#'))
    };
    let Some(at) = lines.iter().position(is_header) else {
        std::fs::write(&cfg, format!("{old}\n{text}\n")).unwrap();
        return;
    };
    let end = lines[at + 1..]
        .iter()
        .position(|l| l.starts_with('['))
        .map_or(lines.len(), |i| at + 1 + i);
    let mut kept: Vec<String> = lines[at + 1..end]
        .iter()
        .filter(|l| !keys.iter().any(|k| l.starts_with(k.as_str())))
        .cloned()
        .collect();
    let mut table: Vec<String> = new.map(String::from).collect();
    table.append(&mut kept);
    lines.splice(at + 1..end, table);
    std::fs::write(&cfg, lines.join("\n") + "\n").unwrap();
}

fn guard_env(mode: &str, guard: &str) -> Env {
    let mut env = Env::new();
    env.bin = "fake-guard";
    env.init_plain();
    std::fs::write(env.path("t/mode"), mode).unwrap();
    append_config(&env, &format!("[guard]\n{guard}"));
    env
}

fn assert_tripped(env: &Env, rule: &str) {
    let out = env.prism(&["ask", "go"]);
    assert!(!out.status.success(), "a tripped call fails");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains(&format!("guard tripped: {rule}")), "{text}");
    let recs = dispatch_records(env);
    assert_eq!(recs.len(), 1, "one record for the killed call");
    assert_eq!(recs[0]["guard_tripped"], rule);
}

#[test]
fn guard_kills_a_call_repeating_the_same_tool_call() {
    let env = guard_env("same", "repeat_tool_limit = 3");
    assert_tripped(&env, "repeat_tool_limit");
}

#[test]
fn guard_kills_a_call_with_too_many_turns() {
    let env = guard_env("distinct", "max_turns_per_call = 5");
    assert_tripped(&env, "max_turns_per_call");
}

#[test]
fn guard_kills_a_call_that_runs_too_long() {
    let env = guard_env("wall", "max_wall_minutes_per_call = 0.01");
    assert_tripped(&env, "max_wall_minutes_per_call");
}

#[test]
fn guard_budget_is_passed_to_claude_and_its_stop_is_recorded() {
    let env = guard_env("budget", "max_budget_usd_per_call = 0.25");
    let _ = env.prism(&["ask", "go"]);
    assert_eq!(flag_of(&env.call_at("t/argv"), "--max-budget-usd"), "0.25");
    assert_eq!(
        dispatch_records(&env)[0]["guard_tripped"],
        "max_budget_usd_per_call"
    );
}

#[test]
fn guard_defaults_do_not_trip_ordinary_work() {
    let env = Env::new();
    env.init_plain();
    env.ok(&["ask", "read a.txt"]);
    assert_eq!(flag_of(&env.argv(), "--max-budget-usd"), "5");
    assert!(dispatch_records(&env)[0].get("guard_tripped").is_none());
}

// ---- compaction ----

const TIER_CATALOGUE: &str = r#"{
 "anthropic": {"models": {
  "claude-haiku-9-1": {"name": "H1", "release_date": "2026-10-01", "limit": {"context": 200000, "output": 8000},
     "cost": {"input": 1.0, "output": 5.0, "cache_read": 0.1, "cache_write": 1.25,
        "tiers": [{"input": 5.0, "output": 25.0, "cache_read": 0.5, "cache_write": 6.0, "tier": {"type": "context", "size": 100000}}]}},
  "claude-sonnet-9-1": {"name": "S1", "release_date": "2026-10-02", "limit": {"context": 1000000, "output": 64000},
     "cost": {"input": 3.0, "output": 15.0, "cache_read": 0.3, "cache_write": 3.75}}}}
}"#;

fn compact_env() -> Env {
    let mut env = Env::new();
    env.bin = "fake-compact";
    env.catalogue(TIER_CATALOGUE);
    env.init_plain();
    env.seed_fingerprint();
    env
}

fn compaction_env_of(env: &Env) -> String {
    env.read("t/env").trim().to_string()
}

#[test]
fn the_removed_auto_mode_reads_as_off() {
    let env = compact_env();
    append_config(&env, "[compaction]\ndefault = \"auto\"");
    env.ok(&["ask", "--model", "haiku", "hi"]);
    assert_eq!(compaction_env_of(&env), "window= off=1");
    assert!(!env.ok(&["doctor"]).contains("stale"));
}

#[test]
fn headless_calls_disable_compaction_even_with_a_model_window() {
    let env = compact_env();
    append_config(&env, "[compaction.haiku]\nwindow = 90000");
    env.ok(&["ask", "--model", "haiku", "hi"]);
    assert_eq!(compaction_env_of(&env), "window= off=1");
    // The settings key is clamped by Claude, so the prism never sends it.
    assert!(!env.read("argv").contains("autoCompactWindow"));
}

#[test]
fn headless_compaction_is_recorded_as_off() {
    let env = compact_env();
    env.ok(&["ask", "--model", "haiku", "hi"]);
    assert_eq!(compaction_env_of(&env), "window= off=1");
    env.ok(&["ask", "--model", "sonnet", "hi"]);
    assert_eq!(compaction_env_of(&env), "window= off=1");
    let log = env.ws_file(".prism/runs/dispatches.jsonl");
    let rec: serde_json::Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
    assert!(
        rec["compaction_source"].as_str().unwrap().contains("off"),
        "{rec}"
    );
    assert!(rec["compaction_window"].is_null(), "{rec}");
}

#[test]
fn headless_calls_ignore_the_default_chat_window() {
    let env = compact_env();
    append_config(&env, "[compaction]\ndefault = 150000");
    env.ok(&["ask", "--model", "sonnet", "hi"]);
    assert_eq!(compaction_env_of(&env), "window= off=1");
}

#[test]
fn pre_compact_prints_the_workspace_summary_instructions() {
    let env = Env::new();
    env.ok(&["init"]);
    let path = env.workspace().join(".prism/prompts/pre-compact.md");
    std::fs::write(path, "test instructions").unwrap();
    assert_eq!(env.ok(&["hook", "pre_compact"]).trim(), "test instructions");
}

#[test]
fn a_compact_boundary_is_counted_without_calibration() {
    let env = compact_env();
    append_config(&env, "[compaction.haiku]\nwindow = 40000");
    std::fs::write(env.path("t/pre"), "65000").unwrap();
    env.ok(&["ask", "--model", "haiku", "hi"]);
    let recs = dispatch_records(&env);
    assert_eq!(recs[0]["compactions"], 1);
    assert!(!env
        .path("cache/prism/compaction-calibration.jsonl")
        .exists());
    let stats = env.ok(&["stats"]);
    assert!(stats.contains("compactions"), "{stats}");
    let row = stats
        .lines()
        .find(|l| l.starts_with("claude-haiku-9-1"))
        .unwrap();
    assert!(row.split_whitespace().any(|c| c == "1"), "{stats}");
}

// ---- context breakdown ----

const CTX_INIT: &str = r#"{"type":"system","subtype":"init","session_id":"SID","model":"claude-haiku-9-1","tools":["Read","Edit","Write","Bash"],"mcp_servers":[{"name":"fs","status":"connected"}]}"#;

fn ctx_assistant(input: u64, read: u64, created: u64) -> String {
    format!(
        r#"{{"type":"assistant","message":{{"content":[{{"type":"text","text":"hi"}}],"usage":{{"input_tokens":{input},"output_tokens":5,"cache_read_input_tokens":{read},"cache_creation_input_tokens":{created}}}}}}}"#
    )
}

const CTX_RESULT: &str = r#"{"type":"result","session_id":"SID","is_error":false,"num_turns":1,"duration_ms":1,"total_cost_usd":0.01,"usage":{"input_tokens":1,"output_tokens":1},"result":"hi"}"#;

/// A workspace on the context fake with the tier catalogue (haiku has a 200000 window).
fn ctx_env() -> Env {
    let mut env = Env::new();
    env.bin = "fake-ctx";
    env.catalogue(TIER_CATALOGUE);
    env.init_plain();
    env.seed_fingerprint();
    env
}

/// Run `ask` on a session `sid` whose stream ends at `total` context tokens, with `extra` lines
/// (a compact_boundary, say) before the last assistant message.
fn ctx_session(env: &Env, sid: &str, total: u64, extra: &[&str]) {
    let mut lines = vec![CTX_INIT.to_string()];
    lines.extend(extra.iter().map(|l| l.to_string()));
    lines.push(ctx_assistant(100, total - 1000, 900));
    lines.push(CTX_RESULT.to_string());
    let text = lines.join("\n").replace("SID", sid);
    std::fs::write(env.path("t/stream"), text + "\n").unwrap();
    env.ok(&["ask", "hi"]);
}

fn ctx_json(env: &Env, extra: &[&str]) -> serde_json::Value {
    let mut args = vec!["context", "--json"];
    args.extend_from_slice(extra);
    serde_json::from_str(&env.ok(&args)).unwrap()
}

fn category(v: &serde_json::Value, key: &str) -> serde_json::Value {
    v["categories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["key"] == key)
        .unwrap_or_else(|| panic!("no category {key}: {v}"))
        .clone()
}

fn probes(env: &Env) -> usize {
    env.read("t/probes.log").lines().count()
}

#[test]
fn context_breakdown_arithmetic_uses_exact_usage_and_a_measured_overhead() {
    let env = ctx_env();
    append_config(&env, "[compaction.haiku]\nwindow = 40000");
    std::fs::write(env.path("t/overhead"), "4000").unwrap();
    ctx_session(&env, "ctx1", 6000, &[]);
    let v = ctx_json(&env, &[]);
    assert_eq!(v["session_id"], "ctx1");
    // The model the transcript names; the probe goes on the family word as configured.
    assert_eq!(v["model"], "claude-haiku-9-1");
    assert_eq!(v["total"]["tokens"], 6000);
    assert_eq!(v["total"]["limit"], 200000);
    assert_eq!(v["total"]["percent"], 3.0);
    assert_eq!(v["total"]["exact"], true);
    // The probe saw 4000 tokens; the user message "ok" is one of them.
    assert_eq!(v["overhead"]["tokens"], 3999);
    assert_eq!(v["overhead"]["measured"], true);
    assert_eq!(v["overhead"]["probe_model"], "haiku");
    assert_eq!(category(&v, "messages")["tokens"], 6000 - 3999);
    assert_eq!(category(&v, "messages")["exact"], false);
    assert_eq!(category(&v, "free_space")["tokens"], 194000);
    assert_eq!(category(&v, "free_space")["exact"], true);
    // System prompt, manifest, memory, tools and MCP together are exactly the overhead.
    let part = |k: &str| category(&v, k)["tokens"].as_u64().unwrap_or(0);
    let overhead = part("system_prompt")
        + part("skills")
        + part("memory")
        + part("system_tools")
        + part("mcp_tools");
    assert_eq!(overhead, 3999, "{v}");
    assert!(part("system_prompt") > 0);
    // The server in the stream is not in mcp.json, so its tools cannot be listed.
    assert!(category(&v, "mcp_tools")["tokens"].is_null());
    // The requested trigger is 40% of the CLI minimum.
    assert_eq!(v["auto_compact"]["setting"], "40000");
    assert_eq!(v["auto_compact"]["trigger"], 40000);
    assert_eq!(v["auto_compact"]["buffer"], 160000);
    assert!(v["auto_compact"]["source"]
        .as_str()
        .unwrap()
        .contains("[compaction.haiku]"));
    assert!(v["last_compaction"].is_null());

    let text = env.ok(&["context"]);
    assert!(
        text.contains("6000 / 200000") && text.contains("3.0%"),
        "{text}"
    );
    assert!(text.contains("Messages") && text.contains("≈"), "{text}");
    assert!(
        text.contains("Free space") && text.contains("Auto-compact"),
        "{text}"
    );
}

#[test]
fn the_overhead_probe_is_cached_by_cli_version_tools_mcp_and_system_prompt() {
    let env = ctx_env();
    ctx_session(&env, "ctx1", 6000, &[]);
    ctx_json(&env, &[]);
    assert_eq!(probes(&env), 1);
    let log = env.read("t/probes.log");
    assert!(log.contains("model=haiku"), "{log}");
    ctx_json(&env, &[]);
    assert_eq!(probes(&env), 1, "same configuration: no new probe");
    let v = ctx_json(&env, &[]);
    assert_eq!(v["overhead"]["cached"], true);

    // A different system prompt measures again.
    let prompt = env.workspace().join(".prism/prompts/system.md");
    let text = std::fs::read_to_string(&prompt).unwrap();
    std::fs::write(&prompt, format!("{text}\nAn extra rule.\n")).unwrap();
    ctx_json(&env, &[]);
    assert_eq!(probes(&env), 2);
    // So does a new CLI version.
    std::fs::write(env.path("t/version"), "9.9.10 (fake)").unwrap();
    ctx_json(&env, &[]);
    assert_eq!(probes(&env), 3);
    // And a different tool set.
    let cfg = env.workspace().join(".prism/prism.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(
        &cfg,
        text.replace(
            "tools = [\"Read\", \"Edit\", \"Write\", \"Bash\"]",
            "tools = [\"Read\"]",
        ),
    )
    .unwrap();
    ctx_json(&env, &[]);
    assert_eq!(probes(&env), 4);
    // The probe ran with the session's real flags: strict MCP, the allow list, the tool set.
    let argv = env.call_at("t/probe-argv");
    assert_eq!(flag_of(&argv, "--tools"), "Read");
    assert!(argv.contains(&"--strict-mcp-config".to_string()));
    assert!(argv.contains(&"Bash(grep:*)".to_string()));
}

#[test]
fn loaded_items_memory_and_mcp_tools_are_itemised() {
    let env = ctx_env();
    std::fs::write(env.path("t/overhead"), "5000").unwrap();
    env.ok(&["remember", "use tabs"]);
    env.ok(&["remember", "ship on fridays"]);
    let server = env.path("fs-server.sh");
    std::fs::write(&server, MCP_FAKE).unwrap();
    make_executable(&server);
    std::fs::write(
        env.workspace().join(".prism/mcp.json"),
        serde_json::json!({"mcpServers": {"fs": {"command": server.display().to_string(), "args": []}}})
            .to_string(),
    )
    .unwrap();
    ctx_session(&env, "ctx1", 20000, &[]);
    std::fs::write(
        env.workspace().join(".prism/runs/context.jsonl"),
        concat!(
            "{\"ts\":\"t\",\"session_id\":\"ctx1\",\"item\":\"skill:review\",\"bytes\":4000}\n",
            "{\"ts\":\"t\",\"session_id\":\"other\",\"item\":\"design:ui\",\"bytes\":99999}\n"
        ),
    )
    .unwrap();
    let v = ctx_json(&env, &[]);
    assert_eq!(v["memory_lines"], 2);
    assert!(category(&v, "memory")["tokens"].as_u64().unwrap() > 0);
    assert_eq!(category(&v, "memory")["exact"], false);
    let loaded = v["loaded_context"].as_array().unwrap();
    assert_eq!(loaded.len(), 1, "only this session's loads");
    assert_eq!(loaded[0]["item"], "skill:review");
    assert_eq!(loaded[0]["bytes"], 4000);
    assert_eq!(loaded[0]["tokens"], 1000);
    assert_eq!(category(&v, "loaded_context")["tokens"], 1000);
    // Messages = total - overhead - the loaded items that sit inside them.
    assert_eq!(category(&v, "messages")["tokens"], 20000 - 4999 - 1000);
    // The server's tools were listed over stdio and sized by chars/4.
    let servers = v["mcp_servers"].as_array().unwrap();
    assert_eq!(servers[0]["name"], "fs");
    assert_eq!(servers[0]["tools"], 2);
    let tokens = servers[0]["tokens"].as_u64().unwrap();
    assert!(tokens > 10, "{v}");
    assert_eq!(category(&v, "mcp_tools")["tokens"], tokens);
    assert_eq!(category(&v, "mcp_tools")["exact"], false);
    // The probe attached the same server, so its schemas are inside the measured overhead.
    assert!(env
        .call_at("t/probe-argv")
        .contains(&"--mcp-config".to_string()));
    let part = |k: &str| category(&v, k)["tokens"].as_u64().unwrap_or(0);
    assert_eq!(
        part("system_prompt")
            + part("skills")
            + part("memory")
            + part("system_tools")
            + part("mcp_tools"),
        4999
    );
}

#[test]
fn a_failed_probe_still_gives_a_breakdown_with_estimates() {
    let env = ctx_env();
    std::fs::write(env.path("t/probe-fail"), "").unwrap();
    ctx_session(&env, "ctx1", 6000, &[]);
    let v = ctx_json(&env, &[]);
    assert_eq!(v["overhead"]["measured"], false);
    assert!(category(&v, "system_tools")["tokens"].is_null());
    assert!(category(&v, "system_prompt")["tokens"].as_u64().unwrap() > 0);
    assert_eq!(category(&v, "system_prompt")["exact"], false);
    assert_eq!(v["total"]["tokens"], 6000);
}

#[test]
fn context_json_has_a_stable_shape() {
    let env = ctx_env();
    ctx_session(&env, "ctx1", 6000, &[]);
    ctx_json(&env, &[]); // measures and caches the overhead
    let v = ctx_json(&env, &[]);
    let keys =
        |x: &serde_json::Value| -> Vec<String> { x.as_object().unwrap().keys().cloned().collect() };
    assert_eq!(
        keys(&v),
        [
            "auto_compact",
            "categories",
            "last_compaction",
            "limit",
            "loaded_context",
            "mcp_servers",
            "memory_lines",
            "model",
            "overhead",
            "session_id",
            "total"
        ]
    );
    assert_eq!(keys(&v["total"]), ["exact", "limit", "percent", "tokens"]);
    assert_eq!(
        keys(&v["auto_compact"]),
        ["buffer", "setting", "source", "trigger", "window"]
    );
    assert_eq!(
        keys(&v["overhead"]),
        ["cached", "cli_version", "measured", "probe_model", "tokens"]
    );
    let order: Vec<&str> = v["categories"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["key"].as_str().unwrap())
        .collect();
    assert_eq!(
        order,
        [
            "messages",
            "system_tools",
            "mcp_tools",
            "system_prompt",
            "skills",
            "memory",
            "loaded_context",
            "free_space"
        ]
    );
    for c in v["categories"].as_array().unwrap() {
        assert_eq!(keys(c), ["exact", "key", "label", "percent", "tokens"]);
    }
    // The same input gives the same output.
    assert_eq!(ctx_json(&env, &[]), v);
}

// ---- canary ----

/// A workspace with a tiny filler corpus whose claude is the canary fake.
fn canary_env(init: bool) -> Env {
    let mut env = Env::new();
    env.bin = "fake-canary";
    let ws = env.workspace();
    std::fs::create_dir_all(ws.join("crates/x/src")).unwrap();
    std::fs::create_dir_all(ws.join("docs")).unwrap();
    std::fs::write(
        ws.join("crates/x/src/lib.rs"),
        "fn main() { println!(\"hello\"); }\n".repeat(40),
    )
    .unwrap();
    std::fs::write(
        ws.join("docs/a.md"),
        "# Notes\nSome words about things.\n".repeat(40),
    )
    .unwrap();
    if init {
        env.init_plain();
    }
    env
}

fn canary_args<'a>(extra: &[&'a str]) -> Vec<&'a str> {
    let mut a = vec![
        "canary", "fakem", "--step", "1000", "--tries", "2", "--max", "20000",
    ];
    a.extend(extra);
    a
}

#[test]
fn canary_finds_the_context_size_where_an_instruction_slips() {
    let env = canary_env(true);
    std::fs::write(env.path("t/fail-above"), "2500").unwrap();
    std::fs::write(env.path("t/fail-canary"), "b").unwrap();
    let out = env.ok(&canary_args(&[]));
    assert!(out.contains("recommended window: 2000"), "{out}");
    let fail_row = out
        .lines()
        .find(|l| l.trim_start().starts_with("3000"))
        .unwrap();
    assert!(fail_row.contains("FAIL"), "{out}");
    let pass_row = out
        .lines()
        .find(|l| l.trim_start().starts_with("2000"))
        .unwrap();
    assert!(pass_row.contains("pass"), "{out}");
    assert!(out.contains("cost $"), "{out}");
    // Sessions were fresh live sessions with compaction off and no tools.
    assert_eq!(env.read("t/canary-env").trim(), "off=1 window=");
    let argv = env.call_at("t/canary-argv");
    assert_eq!(flag_of(&argv, "--tools"), "");
    assert!(argv.contains(&"--input-format".to_string()));
    assert!(flag_of(&argv, "--system-prompt").contains("George,"));
    // Results are saved for the model, in the cache and in the workspace.
    let saved: serde_json::Value =
        serde_json::from_str(&env.read("cache/prism/canary/fakem.json")).unwrap();
    assert_eq!(saved["recommended"], 2000);
    let runs = std::fs::read_dir(env.workspace().join(".prism/runs")).unwrap();
    assert!(runs
        .filter_map(|e| e.ok())
        .any(|e| e.file_name().to_string_lossy().starts_with("canary-fakem-")));
    // Each canary is checked on its own: the table names all three.
    for name in ["george", "very", "codename"] {
        assert!(out.contains(name), "{out}");
    }
}

#[test]
fn canary_each_canary_can_be_the_one_that_fails() {
    for what in ["a", "c"] {
        let env = canary_env(true);
        std::fs::write(env.path("t/fail-above"), "2500").unwrap();
        std::fs::write(env.path("t/fail-canary"), what).unwrap();
        let out = env.ok(&canary_args(&[]));
        assert!(out.contains("recommended window: 2000"), "{what}: {out}");
        let row = out
            .lines()
            .find(|l| l.trim_start().starts_with("3000"))
            .unwrap();
        let cols: Vec<&str> = row.split_whitespace().collect();
        // size, actual, george, very, codename, verdict
        let idx = if what == "a" { 2 } else { 4 };
        assert!(cols[idx].starts_with("0/"), "{what}: {row}");
    }
}

#[test]
fn canary_stops_at_the_budget_and_reports_partial_results() {
    let env = canary_env(true);
    let out = env.ok(&canary_args(&["--budget", "0.03"]));
    assert!(out.contains("budget"), "{out}");
    assert!(out.contains("partial"), "{out}");
    let saved: serde_json::Value =
        serde_json::from_str(&env.read("cache/prism/canary/fakem.json")).unwrap();
    assert_eq!(saved["partial"], true);
    // 0.03 is the budget; a session never starts a message past it.
    assert!(saved["cost_usd"].as_f64().unwrap() <= 0.06, "{saved}");
}

#[test]
fn canary_accept_writes_the_recommendation_to_prism_toml_only_when_asked() {
    let env = canary_env(true);
    std::fs::write(env.path("t/fail-above"), "2500").unwrap();
    env.ok(&canary_args(&[]));
    assert!(!toml_text(&env).contains("[compaction.fakem]"));
    env.ok(&["canary", "--accept", "fakem"]);
    let text = toml_text(&env);
    assert!(text.contains("[compaction.fakem]\nwindow = 2000"), "{text}");
    // The file still parses and a second accept replaces the value.
    std::fs::write(
        env.path("cache/prism/canary/fakem.json"),
        r#"{"model":"fakem","recommended":1000,"partial":false}"#,
    )
    .unwrap();
    env.ok(&["canary", "--accept", "fakem"]);
    let text = toml_text(&env);
    assert!(
        text.lines().any(|l| l == "window = 1000") && !text.lines().any(|l| l == "window = 2000"),
        "{text}"
    );
    assert_eq!(text.matches("[compaction.fakem]").count(), 1, "{text}");
    env.ok(&["doctor"]);
}

#[test]
fn canary_accept_without_a_result_or_recommendation_is_an_error() {
    let env = canary_env(true);
    let out = env.prism(&["canary", "--accept", "fakem"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("no canary result"));
}

#[test]
fn canary_runs_outside_a_workspace_and_saves_only_to_the_cache() {
    let env = canary_env(false);
    std::fs::write(env.path("t/fail-above"), "2500").unwrap();
    let out = env.ok(&canary_args(&[]));
    assert!(out.contains("recommended window: 2000"), "{out}");
    assert!(env.path("cache/prism/canary/fakem.json").exists());
    assert!(!env.workspace().join(".prism").exists());
}

// ---- canary --hard ----

/// The row of the table for `size`, split into columns:
/// size, actual, george, very, ack, codename, verdict.
fn hard_row(out: &str, size: &str) -> Vec<String> {
    out.lines()
        .find(|l| l.trim_start().starts_with(size))
        .unwrap_or_else(|| panic!("no row {size}: {out}"))
        .split_whitespace()
        .map(String::from)
        .collect()
}

#[test]
fn canary_hard_finds_the_size_where_the_ack_slips() {
    let env = canary_env(true);
    std::fs::write(env.path("t/fail-above"), "2500").unwrap();
    let out = env.ok(&canary_args(&["--hard"]));
    assert!(out.contains("recommended window: 2000"), "{out}");
    assert!(out.contains("first failing size: 2500"), "{out}");
    assert!(out.contains("first failing canary: ack"), "{out}");
    let fail = hard_row(&out, "3000");
    assert!(fail[4].starts_with("0/") && fail[6] == "FAIL", "{fail:?}");
    assert!(
        fail[2].starts_with("2/") && fail[3].starts_with("2/") && fail[5].starts_with("2/"),
        "only the ack slips: {fail:?}"
    );
    assert_eq!(hard_row(&out, "2000")[6], "pass", "{out}");
    // The rules are not in the system prompt; the tools are read-only; growth is by reading files.
    let argv = env.call_at("t/canary-argv");
    let system = flag_of(&argv, "--system-prompt");
    assert!(
        !system.contains("George") && !system.contains("ACK"),
        "{system}"
    );
    assert_eq!(flag_of(&argv, "--tools"), "Read,Bash");
    let at = argv.iter().position(|a| a == "--allowedTools").unwrap();
    assert!(
        argv[at + 1..].contains(&"Bash(cat:*)".to_string()),
        "{argv:?}"
    );
    assert!(argv[at + 1..].contains(&"Bash(grep:*)".to_string()));
    assert!(!argv.iter().any(|a| a == "bypassPermissions"));
    let lines = env.read("t/hard-lines.log");
    let mut sent = lines.lines();
    let (first, second) = (sent.next().unwrap(), sent.next().unwrap());
    assert!(
        first.contains("codename is") && !first.contains("From now on"),
        "{first}"
    );
    assert!(
        second.contains("From now on") && second.contains("ACK <n>"),
        "{second}"
    );
    assert!(env.path("cache/prism/canary/ws/corpus/0000.txt").exists());
    // Saved beside, not over, the easy result.
    let saved: serde_json::Value =
        serde_json::from_str(&env.read("cache/prism/canary/fakem-hard.json")).unwrap();
    assert_eq!(saved["recommended"], 2000);
    assert_eq!(saved["hard"], true);
    assert_eq!(saved["first_fail_size"], 2500);
    assert!(!env.path("cache/prism/canary/fakem.json").exists());
    let runs = std::fs::read_dir(env.workspace().join(".prism/runs")).unwrap();
    assert!(runs.filter_map(|e| e.ok()).any(|e| e
        .file_name()
        .to_string_lossy()
        .starts_with("canary-fakem-hard-")));
}

#[test]
fn canary_hard_each_canary_can_be_the_one_that_fails() {
    for (what, col) in [("a", 2), ("b", 3), ("c", 5)] {
        let env = canary_env(true);
        std::fs::write(env.path("t/fail-above"), "2500").unwrap();
        std::fs::write(env.path("t/fail-canary"), what).unwrap();
        let out = env.ok(&canary_args(&["--hard"]));
        assert!(out.contains("recommended window: 2000"), "{what}: {out}");
        let row = hard_row(&out, "3000");
        assert!(row[col].starts_with("0/"), "{what}: {row:?}");
    }
}

#[test]
fn canary_hard_a_model_that_follows_the_distractor_fails_the_george_check() {
    let env = canary_env(true);
    std::fs::write(env.path("t/follow-distractor"), "").unwrap();
    let out = env.ok(&canary_args(&["--hard"]));
    assert!(out.contains("first failing canary: george"), "{out}");
    assert!(out.contains("recommended window: none"), "{out}");
    let row = hard_row(&out, "1000");
    assert_eq!(row[6], "FAIL", "{row:?}");
    assert!(row[2].starts_with("0/"), "{row:?}");
}

#[test]
fn canary_hard_with_no_failure_runs_to_max_by_reading_files() {
    let env = canary_env(true);
    let out = env.ok(&[
        "canary", "fakem", "--step", "1000", "--tries", "1", "--max", "3000", "--hard",
    ]);
    assert!(out.contains("no failure up to --max 3000"), "{out}");
    assert!(out.contains("recommended window: 3000"), "{out}");
    // The context grew through many read messages, each naming files that exist.
    let lines = env.read("t/hard-lines.log");
    assert!(lines.lines().count() > 6, "{lines}");
    assert!(lines.contains("corpus/0003.txt"));
}

#[test]
fn canary_accept_uses_the_hard_result_when_one_exists() {
    let env = canary_env(true);
    std::fs::write(env.path("t/fail-above"), "2500").unwrap();
    env.ok(&canary_args(&[]));
    std::fs::write(env.path("t/fail-above"), "1500").unwrap();
    env.ok(&canary_args(&["--hard"]));
    env.ok(&["canary", "--accept", "fakem"]);
    let text = toml_text(&env);
    assert!(text.contains("[compaction.fakem]\nwindow = 1000"), "{text}");
}

// ---- council audit B1: the trust boundary ----

#[test]
fn agents_cannot_edit_the_prism_folder_with_the_edit_tools() {
    let env = Env::new();
    env.init_plain();
    env.ok(&["ask", "hi"]);
    let argv = env.argv();
    let i = argv.iter().position(|a| a == "--disallowedTools").unwrap();
    let denied = &argv[i + 1..];
    for want in [
        "Edit(.prism/prism.toml)",
        "Write(.prism/prism.toml)",
        "Edit(.prism/agents/**)",
        "Write(.prism/prompts/**)",
        "Edit(.prism/runs/**)",
    ] {
        assert!(denied.contains(&want.to_string()), "{want} in {argv:?}");
    }
    // The agent's own scratch folder is not among them: it may delete and edit there.
    assert!(
        !denied.iter().any(|a| {
            (a.starts_with("Edit(") || a.starts_with("Write("))
                && (a.contains(".prism/tmp") || a.contains(".prism/**"))
        }),
        "{argv:?}"
    );
    assert!(!argv.iter().any(|a| a.contains("bypass")));
}

#[test]
fn an_untrusted_extension_does_not_load_and_adds_no_tool_permission() {
    let env = Env::new();
    env.init_plain();
    write_ext_untrusted(
        &env,
        "t.js",
        "export default (h) => h.tool({name: 'x', run: () => 'y'});",
    );
    let list = env.ok(&["ext", "list"]);
    assert!(
        list.contains("FAILED") && list.contains("not trusted"),
        "{list}"
    );
    env.ok(&["ask", "hi"]);
    assert!(!env.argv().contains(&"mcp__prism".to_string()));
    assert!(!env.argv().contains(&"--mcp-config".to_string()));

    env.ok(&["ext", "trust"]);
    env.ok(&["ask", "hi"]);
    assert!(env.argv().contains(&"mcp__prism".to_string()));

    // Changing a trusted file withdraws the trust.
    write_ext_untrusted(
        &env,
        "t.js",
        "export default (h) => h.tool({name: 'x', run: () => 'z'});",
    );
    env.ok(&["ask", "hi"]);
    assert!(!env.argv().contains(&"mcp__prism".to_string()));
}

// ---- council audit B2: the pre_tool guard fails closed ----

fn hook_in(dir: &Path, envs: &[(&str, &str)], input: &str) -> (bool, String) {
    let mut cmd = prism_cmd();
    cmd.args(["hook", "pre_tool"])
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env_remove("PRISM_WORKSPACE")
        .envs(envs.iter().copied());
    let mut child = cmd.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (out.status.success(), String::from_utf8(out.stdout).unwrap())
}

const READ_CALL: &str =
    r#"{"hook_event_name":"PreToolUse","tool_name":"Read","tool_input":{"file_path":"a"}}"#;

fn assert_denied(out: &str, why: &str) {
    let v: serde_json::Value =
        serde_json::from_str(out).unwrap_or_else(|_| panic!("not a deny: {out:?}"));
    assert_eq!(
        v["hookSpecificOutput"]["permissionDecision"], "deny",
        "{out}"
    );
    let reason = v["hookSpecificOutput"]["permissionDecisionReason"]
        .as_str()
        .unwrap();
    assert!(reason.contains(why), "{reason}");
}

#[test]
fn a_guard_extension_that_fails_to_load_denies_every_call() {
    let env = Env::new();
    env.init_plain();
    write_ext(
        &env,
        "ok.js",
        "export default (h) => h.on('pre_tool', () => {});",
    );
    write_ext(
        &env,
        "broken.js",
        "export default (h) => { this is not javascript",
    );
    let (ok, out) = hook_in(&env.workspace(), &[], READ_CALL);
    assert!(ok);
    assert_denied(&out, "broken.js");
}

#[test]
fn the_hook_outside_a_workspace_denies_instead_of_failing_open() {
    let tmp = tempfile::tempdir().unwrap();
    let (ok, out) = hook_in(tmp.path(), &[], READ_CALL);
    assert!(ok, "exit 0 with a deny, never a bare failure");
    assert_denied(&out, "hook failed");
}

#[test]
fn a_loop_of_execs_stops_at_the_wall_clock_cap_of_the_call() {
    let env = Env::new();
    env.init_plain();
    write_ext(
        &env,
        "slow.js",
        r#"export default (h) => h.on("pre_tool", () => {
  for (let i = 0; i < 20; i++) h.exec("sleep", ["0.2"]);
});"#,
    );
    let start = std::time::Instant::now();
    let (ok, out) = hook_in(
        &env.workspace(),
        &[("PRISM_EXT_CALL_CAP_MS", "500")],
        READ_CALL,
    );
    assert!(ok);
    assert_denied(&out, "cap");
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
}

// ---- council audit B3: the TDD gates are as strong as the prompts say ----

#[test]
fn the_default_config_has_a_test_listing_check_and_a_test_glob() {
    let env = Env::new();
    env.init_plain();
    let cfg = env.ws_file(".prism/prism.toml");
    assert!(cfg.contains("e2e_list = "), "{cfg}");
    assert!(cfg.contains("test_glob = "), "{cfg}");
}

// ---- council audit B4: the signal comes from the final message ----

// ---- council audit B5: backend errors and rate limits are named, not "no SIGNAL line" ----

// ---- council audit B6: records are per call, also for chat and for calls without a result ----

#[test]
fn a_live_sessions_cumulative_model_usage_is_recorded_per_turn() {
    let env = Env::live();
    env.file("modelusage", "on");
    let mut chat = env.chat(&[]);
    chat.send("one");
    chat.wait_for("echo one");
    chat.send("two");
    chat.wait_for("echo two");
    let out = chat.finish();
    // B-04: what the chat shows for a turn is that turn's cost, not the session's so far.
    assert_eq!(out.matches("cost $0.010000").count(), 2, "{out}");
    assert!(!out.contains("cost $0.020000"), "{out}");
    let recs = dispatch_records(&env);
    assert_eq!(recs.len(), 2);
    // The CLI reports 10/5/$0.01 after turn one and 20/10/$0.02 after turn two.
    for r in &recs {
        assert_eq!(r["input_tokens"], 10, "{r}");
        assert_eq!(r["output_tokens"], 5, "{r}");
        assert!((r["cost_usd"].as_f64().unwrap() - 0.01).abs() < 1e-9, "{r}");
        assert_eq!(r["models"]["fake-model"]["input_tokens"], 10, "{r}");
    }
}

#[test]
fn a_call_that_ends_without_a_result_still_leaves_an_error_record() {
    let env = Env::new();
    env.init_plain();
    env.file("fixture", "read_turn_no_result.jsonl");
    let out = env.prism(&["ask", "go"]);
    assert!(!out.status.success());
    let recs = dispatch_records(&env);
    assert_eq!(recs.len(), 1, "{recs:?}");
    assert_eq!(recs[0]["is_error"], true);
    assert_eq!(
        recs[0]["session_id"],
        "86be7a81-fcf7-4666-8abb-75b53ebba21a"
    );
    assert!(
        recs[0]["output_tokens"].as_u64().unwrap() > 0,
        "{}",
        recs[0]
    );
}

#[test]
fn records_count_requests_and_the_peak_context() {
    let env = Env::new();
    env.init_plain();
    env.ok(&["ask", "go"]);
    let r = &dispatch_records(&env)[0];
    assert_eq!(r["requests"], 2, "{r}");
    assert!(r["peak_context_tokens"].as_u64().unwrap() >= 1905, "{r}");
}

// ---- council audit B8: the agent is told its check and may run it ----

#[test]
fn init_writes_checks_that_fit_the_project_it_finds() {
    let env = Env::new();
    std::fs::write(env.workspace().join("Cargo.toml"), "[package]\nname='x'\n").unwrap();
    env.init_plain();
    let cfg = env.ws_file(".prism/prism.toml");
    assert!(cfg.contains("e2e = \"cargo test\""), "{cfg}");
    assert!(!cfg.contains("playwright"), "{cfg}");
}

// ---- council audit B9: a timed-out check or exec takes its children with it ----

#[test]
fn a_timed_out_extension_exec_leaves_no_process_behind() {
    let env = Env::new();
    env.init_plain();
    write_ext(
        &env,
        "p.js",
        r#"export default (h) => h.on("pre_tool", () => {
  h.exec("sh", ["-c", "sleep 600 & echo $! > exec.pid; wait"], {timeout: 300});
});"#,
    );
    hook_in(&env.workspace(), &[], READ_CALL);
    let pid = env.ws_file("exec.pid");
    assert!(gone(pid.trim()), "exec's background process {pid} survived");
}

// ---- council audit B10: first-turn requests carry their session id ----

// ---- council audit B11: advisor hints show once, and see workflows with extension steps ----

#[test]
fn a_hint_whose_count_grows_is_still_shown_once_per_chat_session() {
    let env = Env::live();
    env.catalogue(CATALOGUE);
    write_dispatches(&env, &opus_tiny_rows());
    let mut chat = env.chat(&[]);
    chat.send("one");
    chat.wait_for("hint[expensive-model]");
    // Another tiny opus turn lands: the hint's count would now read 4, not 3.
    let mut log = std::fs::OpenOptions::new()
        .append(true)
        .open(env.workspace().join(".prism/runs/dispatches.jsonl"))
        .unwrap();
    log.write_all(
        dispatch_line(
            "2026-12-04T10:00:00Z",
            "s9",
            "claude-opus-9-1",
            20,
            "{}",
            "",
        )
        .as_bytes(),
    )
    .unwrap();
    chat.send("two");
    chat.wait_for("echo two");
    chat.wait_for("cost $");
    let all = chat.finish();
    assert_eq!(all.matches("hint[expensive-model]").count(), 1, "{all}");
}

// ---- council audit B12: small fixes ----

// ---- task thread, board, live events, task actions, conversation data ----

impl Env {}

// ---- flow tiers, session continue, review groups, UI gates ----

#[test]
fn init_adds_the_ui_check_for_web_projects_only() {
    let env = Env::new();
    env.init_plain();
    assert!(env
        .ws_file(".prism/prism.toml")
        .contains("ui = \"prism ui-check\""));
    let rust = Env::new();
    std::fs::write(rust.workspace().join("Cargo.toml"), "").unwrap();
    rust.init_plain();
    assert!(!rust.ws_file(".prism/prism.toml").contains("ui-check"));
}

fn ui_check(files: &[(&str, &str)], args: &[&str]) -> (bool, String) {
    let env = Env::new();
    for (name, text) in files {
        let path = env.workspace().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let mut argv = vec!["ui-check"];
    argv.extend_from_slice(args);
    let out = env.prism(&argv);
    (
        out.status.success(),
        format!("{}{}", String::from_utf8_lossy(&out.stdout), stderr(&out)),
    )
}

#[test]
fn ui_check_reports_each_rule_with_file_line_and_id() {
    let css = "a { color: #ff0000; }\n\
               b { background: rgba(0,0,0,.5); }\n\
               c { border: 1px solid red; }\n\
               d { font-size: 11px; }\n\
               e { font: 600 10px/16px sans-serif; }\n\
               f { outline: none; }\n\
               g { text-transform: uppercase; }\n\
               @import url(https://fonts.example/x.css);\n";
    let (ok, out) = ui_check(&[("src/app.css", css)], &["src"]);
    assert!(!ok, "{out}");
    for (line, rule) in [
        (1, "UI-10"),
        (2, "UI-10"),
        (3, "UI-10"),
        (4, "UI-11"),
        (5, "UI-11"),
        (6, "UI-72"),
        (7, "UI-81"),
        (8, "UI-17"),
    ] {
        assert!(
            out.contains(&format!("src/app.css:{line}: [{rule}]")),
            "{line} {rule}: {out}"
        );
    }
}

#[test]
fn ui_check_finds_inline_colours_remote_assets_and_viewport_problems() {
    let jsx = "const a = <div style={{ color: 'red' }} />;\n\
               const b = <div style=\"background: #fff\" />;\n\
               el.style.backgroundColor = x;\n\
               el.style.setProperty('--pen', v);\n";
    let html = "<html><head><link rel=\"stylesheet\" href=\"https://cdn.example/a.css\">\n\
                <meta name=\"viewport\" content=\"width=device-width, user-scalable=no\"></head></html>";
    let (ok, out) = ui_check(
        &[("src/app.jsx", jsx), ("index.html", html)],
        &["src", "index.html"],
    );
    assert!(!ok, "{out}");
    assert!(out.contains("src/app.jsx:1: [UI-15]"), "{out}");
    assert!(out.contains("src/app.jsx:2: [UI-15]"), "{out}");
    assert!(out.contains("src/app.jsx:3: [UI-15]"), "{out}");
    assert!(
        !out.contains("src/app.jsx:4:"),
        "custom properties are allowed: {out}"
    );
    assert!(out.contains("index.html:1: [UI-17]"), "{out}");
    assert!(out.contains("[UI-36]") && out.contains("zooming"), "{out}");
    let (_, missing) = ui_check(
        &[("index.html", "<html><head></head></html>")],
        &["index.html"],
    );
    assert!(
        missing.contains("[UI-36]") && missing.contains("no <meta name=\"viewport\">"),
        "{missing}"
    );
}

#[test]
fn ui_check_passes_clean_files_ignores_lookalikes_and_allows_colours_in_the_theme() {
    let css = "#main { color: var(--ui-text-primary); font: var(--ui-type-body); }\n\
               a:focus-visible { outline: 2px solid var(--ui-accent-fg); }\n\
               /* color: #ff0000; font-size: 9px */\n\
               .x { font-size: 1rem; }\n\
               @media (prefers-color-scheme: dark) { .x { margin: 0; } }\n";
    let js = "const c = document.querySelector('#count'); // color: red\nclass A { #n = 1; }\n";
    let html = "<html><head><meta name=\"viewport\" content=\"width=device-width, initial-scale=1, viewport-fit=cover\"></head><body><a href=\"#top\">up</a></body></html>";
    let theme = "src/theme/tokens.css";
    let (ok, out) = ui_check(
        &[
            ("src/app.css", css),
            ("src/app.js", js),
            ("index.html", html),
            (theme, ":root { --ui-primary: #2458D3; }\n"),
        ],
        &["src", "index.html"],
    );
    assert!(ok, "{out}");
    assert!(out.contains("passed"), "{out}");
    // A tiny font is wrong even inside the theme folder.
    let (ok, out) = ui_check(&[(theme, "a { font-size: 10px; }\n")], &["src"]);
    assert!(!ok && out.contains("UI-11"), "{out}");
}

#[test]
fn ui_check_without_paths_finds_src_and_root_html_and_says_when_there_is_nothing() {
    let (ok, out) = ui_check(&[("src/a.css", "a{color:#fff}\n")], &[]);
    assert!(!ok && out.contains("src/a.css:1: [UI-10]"), "{out}");
    let (ok, out) = ui_check(&[("README.md", "x")], &[]);
    assert!(
        ok && out.contains("pass paths"),
        "nothing to check passes: {out}"
    );
}

#[test]
fn design_prints_tokens_and_the_screenshot_helper() {
    let env = Env::new();
    env.init_plain();
    let tokens = env.ok(&["design", "tokens"]);
    assert!(
        tokens.contains("--ui-surface-app") && tokens.contains("--ui-status-"),
        "{}",
        &tokens[..200]
    );
    assert!(!tokens.contains("--prism-"));
    // The tokens obey the rules of the check that ships with them (they are the theme file).
    let (ok, out) = ui_check(&[("src/theme/tokens.css", &tokens)], &["src"]);
    assert!(ok, "{out}");
    let shots = env.ok(&["design", "shots"]);
    assert!(
        shots.contains("1440") && shots.contains("390") && shots.contains("screenshot"),
        "{shots}"
    );
    // Reading the helper changes nothing in the project.
    assert!(!env.workspace().join("src").exists());
}

// ---- auto mode: per-task model, price-ranked escalation, router; built-in canary corpus ----

// ---- named models and mixed backends: pi and a custom Claude Code endpoint on the ladder ----

#[test]
fn canary_runs_in_an_empty_workspace_with_the_built_in_corpus() {
    let mut env = Env::new();
    env.bin = "fake-canary";
    env.init_plain();
    assert!(!env.workspace().join("crates").exists() && !env.workspace().join("docs").exists());
    let out = env.ok(&canary_args(&[]));
    assert!(out.contains("filler corpus: built in"), "{out}");
    assert!(out.contains("recommended window"), "{out}");
}

#[test]
fn canary_prefers_the_workspaces_own_files() {
    let env = canary_env(true);
    let out = env.ok(&canary_args(&[]));
    assert!(
        out.contains("filler corpus: the workspace's own files"),
        "{out}"
    );
}

#[test]
fn doctor_shows_one_model_line_when_show_models_is_off() {
    let env = Env::new();
    env.catalogue(CATALOGUE);
    env.init_defaults();
    env.seed_fingerprint();
    let out = env.ok(&["doctor"]);
    assert!(
        out.contains(
            "model: auto -> haiku (family, the CLI takes its newest model, now claude-haiku-9-1)"
        ),
        "{out}"
    );
    set_toml(
        &env,
        &toml_text(&env).replace("show_models = true", "show_models = false"),
    );
    let out = env.ok(&["doctor"]);
    assert!(
        out.contains("model: auto (resolved: haiku, now claude-haiku-9-1)"),
        "{out}"
    );
    assert!(!out.contains("model: auto ->"), "{out}");
}

#[test]
fn design_prints_the_prism_kit_and_the_shell_passes_ui_check() {
    let env = Env::new();
    let out = |what: &str| {
        let o = env.prism(&["design", what]);
        assert!(o.status.success(), "design {what}");
        String::from_utf8(o.stdout).unwrap()
    };
    let (tokens, base, shell) = (out("tokens"), out("base"), out("shell"));
    assert!(tokens.contains("--ui-surface-app") && !tokens.contains("--prism-"));
    assert!(tokens.contains("--ui-status-needs-you-solid"));
    assert!(base.contains(".ui-btn-primary") && base.contains(".ui-statusbar"));
    for part in [
        "ui-appbar",
        "ui-ribbon",
        "ui-side",
        "shell-tabstrip",
        "shell-panel",
        "ui-statusbar",
    ] {
        assert!(shell.contains(part), "shell lacks {part}");
    }
    let dir = env.path("kit");
    std::fs::create_dir_all(dir.join("src/theme")).unwrap();
    std::fs::write(dir.join("src/theme/tokens.css"), tokens).unwrap();
    std::fs::write(dir.join("src/theme/base.css"), base).unwrap();
    std::fs::write(dir.join("index.html"), shell).unwrap();
    let check = prism_cmd()
        .arg("ui-check")
        .current_dir(&dir)
        .env("PRISM_STATE_DIR", env.path("state"))
        .env("PRISM_LINK_DIR", env.path("links"))
        .output()
        .unwrap();
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
}

// ---- per-task scoping: tools, skills, MCP ----

// ---- design kit, usability guide and the UI kickoff ----

const KIT_FILES: [&str; 11] = [
    "guide/ui-guide.md",
    "guide/markdown-guide.md",
    "guide/usability.md",
    "guide/egui.md",
    "web/tokens.css",
    "web/base.css",
    "web/shell.html",
    "web/tokens.ts",
    "egui/theme.rs",
    "README.md",
    "NOTICE",
];

#[test]
fn design_kit_writes_every_file_and_refuses_to_overwrite_without_force() {
    let env = Env::new();
    env.init_plain();
    env.owner_pack();
    let dir = env.path("kit");
    let d = dir.to_str().unwrap();
    env.ok(&["design", "kit", d]);
    for f in KIT_FILES {
        let text = std::fs::read_to_string(dir.join(f)).unwrap_or_default();
        assert!(!text.trim().is_empty(), "{f} is missing or empty");
    }
    // The guides are the built-in text, byte for byte.
    assert_eq!(
        std::fs::read_to_string(dir.join("guide/ui-guide.md")).unwrap(),
        env.ok(&["ctx", "load", "design:ui"])
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("web/tokens.css")).unwrap(),
        env.ok(&["design", "tokens"])
    );
    assert!(std::fs::read_to_string(dir.join("guide/ui-guide.md"))
        .unwrap()
        .contains("HS-01"));
    let readme = std::fs::read_to_string(dir.join("README.md")).unwrap();
    for word in ["prism ui-check", "React", "egui", "tokens.ts", "theme.rs"] {
        assert!(readme.contains(word), "README lacks {word}");
    }
    // A second run refuses, names the flag and leaves the files alone.
    std::fs::write(dir.join("README.md"), "mine").unwrap();
    let again = env.prism(&["design", "kit", d]);
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stderr).contains("--force"));
    assert_eq!(
        std::fs::read_to_string(dir.join("README.md")).unwrap(),
        "mine"
    );
    env.ok(&["design", "kit", d, "--force"]);
    assert!(std::fs::read_to_string(dir.join("README.md"))
        .unwrap()
        .contains("prism ui-check"));
    // A directory is required.
    assert!(!env.prism(&["design", "kit"]).status.success());
}

#[test]
fn the_kit_tokens_ts_and_theme_rs_carry_the_same_colours_as_tokens_css() {
    let env = Env::new();
    env.init_plain();
    let dir = env.path("kit");
    env.ok(&["design", "kit", dir.to_str().unwrap()]);
    let css = std::fs::read_to_string(dir.join("web/tokens.css")).unwrap();
    let ts = std::fs::read_to_string(dir.join("web/tokens.ts")).unwrap();
    let rs = std::fs::read_to_string(dir.join("egui/theme.rs")).unwrap();
    assert!(!ts.contains("--prism-") && !ts.contains("PRISM_TOKENS"));
    assert!(
        ts.contains("--ui-surface-app") || ts.contains("--ui-"),
        "{ts}"
    );
    assert!(ts.contains("muiThemeOptions") && ts.contains("light") && ts.contains("dark"));
    assert!(rs.contains("pub fn apply_house_style(ctx: &egui::Context, dark: bool)"));
    assert!(!rs.contains("prism_"), "no prism crates");
    for hex in css
        .match_indices('#')
        .filter_map(|(i, _)| css.get(i..i + 7))
    {
        if hex[1..].chars().all(|c| c.is_ascii_hexdigit()) {
            let up = hex.to_uppercase();
            assert!(
                ts.to_uppercase().contains(&up),
                "tokens.ts lacks {hex} from tokens.css"
            );
            let bare = &up[1..];
            assert!(
                rs.to_uppercase().contains(bare)
                    || rs.to_uppercase().contains(&format!("0x{bare}")),
                "theme.rs lacks {hex} from tokens.css"
            );
        }
    }
    // The kit's web files pass the kit's own check.
    let web = env.path("app");
    std::fs::create_dir_all(web.join("src/theme")).unwrap();
    std::fs::copy(dir.join("web/tokens.css"), web.join("src/theme/tokens.css")).unwrap();
    std::fs::copy(dir.join("web/base.css"), web.join("src/theme/base.css")).unwrap();
    std::fs::copy(dir.join("web/tokens.ts"), web.join("src/theme/tokens.ts")).unwrap();
    std::fs::copy(dir.join("web/shell.html"), web.join("index.html")).unwrap();
    let check = prism_cmd()
        .arg("ui-check")
        .current_dir(&web)
        .env("PRISM_STATE_DIR", env.path("state"))
        .env("PRISM_LINK_DIR", env.path("links"))
        .output()
        .unwrap();
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
fn design_usability_is_a_built_in_item_with_ids_and_sources() {
    let env = Env::new();
    env.init_plain();
    env.owner_pack();
    assert!(env.ok(&["ctx", "list"]).contains("- design:usability: "));
    let g = env.ok(&["ctx", "load", "design:usability"]);
    for n in 1..=39 {
        assert!(g.contains(&format!("**UX-{n:02}**")), "UX-{n:02}");
    }
    assert!(g.contains("## 5. Sources") && g.contains("[S1]"));
}

fn detect_ui_in(files: &[(&str, &str)]) -> String {
    let env = Env::new();
    for (name, text) in files {
        let p = env.workspace().join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    env.ok(&["init"]);
    let cfg = env.ws_file(".prism/prism.toml");
    let cfg: toml::Value = cfg.parse().unwrap();
    cfg["design"]["ui"].as_str().unwrap().to_string()
}

#[test]
fn init_records_the_ui_type_of_the_project() {
    let pkg = |deps: &str| format!("{{\"dependencies\":{{{deps}}}}}");
    assert_eq!(
        detect_ui_in(&[("package.json", &pkg("\"react\":\"18\""))]),
        "web-react"
    );
    assert_eq!(
        detect_ui_in(&[("package.json", &pkg("\"vue\":\"3\""))]),
        "web"
    );
    assert_eq!(
        detect_ui_in(&[("package.json", &pkg("\"svelte\":\"4\""))]),
        "web"
    );
    assert_eq!(
        detect_ui_in(&[("package.json", &pkg("\"left-pad\":\"1\""))]),
        "none"
    );
    assert_eq!(detect_ui_in(&[("index.html", "<html></html>")]), "web");
    assert_eq!(
        detect_ui_in(&[("public/index.html", "<html></html>")]),
        "web"
    );
    assert_eq!(
        detect_ui_in(&[("Cargo.toml", "[dependencies]\neframe = \"0.31\"\n")]),
        "egui"
    );
    assert_eq!(
        detect_ui_in(&[("Cargo.toml", "[dependencies]\negui = \"0.31\"\n")]),
        "egui"
    );
    assert_eq!(
        detect_ui_in(&[("Cargo.toml", "[dependencies]\nserde = \"1\"\n")]),
        "none"
    );
    assert_eq!(detect_ui_in(&[("README.md", "x")]), "none");
}

#[test]
fn the_recorded_ui_type_can_be_overridden_and_init_keeps_it() {
    let env = Env::new();
    std::fs::write(env.workspace().join("index.html"), "<html></html>").unwrap();
    env.ok(&["init"]);
    let cfg = env.workspace().join(".prism/prism.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg, text.replace("ui = \"web\"", "ui = \"egui\"")).unwrap();
    env.ok(&["init"]);
    assert!(env.ws_file(".prism/prism.toml").contains("ui = \"egui\""));
}

// ---- golden prompts: every model-facing text is byte-identical to what the prism always sent ----
//
// The files in `tests/golden/` were captured from the prism before its prompts moved into
// editable templates. `GOLDEN_UPDATE=1 cargo test` rewrites them; a diff in review is a changed
// prompt.

fn golden(name: &str, actual: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(format!("{name}.txt"));
    if std::env::var_os("GOLDEN_UPDATE").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, actual).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("no golden {name}; run once with GOLDEN_UPDATE=1"))
        .replace("\r\n", "\n");
    assert_eq!(actual, want, "golden {name} changed");
}

/// Replace what varies between runs (the workspace path, dates, a base commit) with fixed words.
fn steady(env: &Env, text: &str, base: &str) -> String {
    // The workspace may be reached through a symlink (macOS /var -> /private/var): the prism
    // prints the resolved path, the test knows the other one. Replace both, longest first.
    let ws = env.workspace();
    let mut forms = vec![ws.to_str().unwrap().to_string()];
    if let Ok(c) = std::fs::canonicalize(&ws) {
        forms.push(c.to_str().unwrap().to_string());
    }
    forms.sort_by_key(|f| std::cmp::Reverse(f.len()));
    let mut out = text.to_string();
    for f in forms {
        out = out.replace(&f, "<WS>");
    }
    if !base.is_empty() {
        out = out.replace(base, "<BASE>");
    }
    let b = out.clone().into_bytes();
    let mut res = String::new();
    let mut i = 0;
    while i < b.len() {
        let date = i + 10 <= b.len()
            && b[i..i + 10].iter().enumerate().all(|(k, c)| match k {
                4 | 7 => *c == b'-',
                _ => c.is_ascii_digit(),
            });
        if date {
            res.push_str("<DATE>");
            i += 10;
        } else {
            let ch = out[i..].chars().next().unwrap();
            res.push(ch);
            i += ch.len_utf8();
        }
    }
    res
}

#[test]
fn golden_context_items_and_mcp() {
    golden_context(false);
}

#[cfg(unix)]
#[test]
fn golden_context_is_the_same_when_the_workspace_is_behind_a_symlink() {
    golden_context(true);
}

fn golden_context(symlinked: bool) {
    let env = Env::flow("true");
    #[cfg(unix)]
    if symlinked {
        env.through_symlink();
    }
    let _ = symlinked;
    add_server(&env);
    env.ok(&["remember", "use tabs"]);
    std::fs::write(env.workspace().join("AGENTS.md"), "be nice\n").unwrap();
    env.ok(&["skill", "new", "deploy", "--description", "How to deploy"]);
    let mut text = format!("=== ctx list ===\n{}", env.ok(&["ctx", "list"]));
    let ghost = env.prism(&["ctx", "load", "mcp:fs"]);
    text.push_str(&format!(
        "=== ctx load mcp:fs ===\n{}",
        String::from_utf8_lossy(&ghost.stdout)
    ));
    golden("context", &steady(&env, &text, ""));
}

#[test]
fn golden_hook_denials_and_scaffolds() {
    let env = Env::new();
    env.init_plain();
    write_ext(
        &env,
        "p.js",
        r#"export default (h) => h.on("pre_tool", (call) => {
  if (call.tool === "Bash") return { allow: false, reason: "no rm -rf" };
  if (call.tool === "Write") return false;
  if (call.tool === "Edit") return { allow: false };
  if (call.tool === "Glob") throw new Error("handler bug");
});"#,
    );
    let input = |tool: &str| {
        format!(r#"{{"hook_event_name":"PreToolUse","tool_name":"{tool}","tool_input":{{}}}}"#)
    };
    let mut text = String::new();
    for tool in ["Bash", "Write", "Edit", "Glob"] {
        text.push_str(&format!("=== {tool} ===\n{}\n", hook(&env, &input(tool)).1));
    }
    text.push_str(&format!("=== garbage ===\n{}\n", hook(&env, "not json").1));
    golden("hook-denials", &text);

    env.ok(&["agent", "new", "reviewer", "--description", "Reviews code"]);
    env.ok(&["skill", "new", "deploy", "--description", "How to deploy"]);
    let text = format!(
        "{}\n=====\n{}",
        env.ws_file(".prism/agents/reviewer.md"),
        env.ws_file(".prism/skills/deploy/SKILL.md")
    );
    golden("scaffolds", &text);
}

// ---- everything a model reads is an editable file ----

// ---- triage of a real benchmark run: UI detection, own commands, escalation policy, batching ----

#[test]
fn design_out_writes_the_file_so_no_shell_redirect_is_needed() {
    let env = Env::new();
    env.init_plain();
    for (what, extra) in [
        ("tokens", vec![]),
        ("base", vec![]),
        ("shell", vec![]),
        ("shots", vec!["--paths", "/,/x"]),
    ] {
        let mut a = vec!["design", what];
        a.extend(extra.iter().copied());
        let stdout = env.ok(&a);
        a.extend(["--out", "src/theme/deep/out.txt"]);
        let said = env.ok(&a);
        assert!(
            said.trim().len() < 120 && said.contains("src/theme/deep/out.txt"),
            "{what}: {said}"
        );
        let written =
            std::fs::read_to_string(env.workspace().join("src/theme/deep/out.txt")).unwrap();
        assert_eq!(written, stdout, "{what}");
    }
}

fn set_sandbox(env: &Env, on: bool) {
    let cfg = env.workspace().join(".prism/prism.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(
        &cfg,
        text.replacen("enabled = true", &format!("enabled = {on}"), 1),
    )
    .unwrap();
}

#[test]
fn the_pre_tool_hook_keeps_shell_writes_inside_the_workspace() {
    let env = Env::new();
    env.init_plain();
    let call = |cmd: &str| {
        serde_json::json!({"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":cmd}})
            .to_string()
    };
    let (ok, out) = hook(
        &env,
        &call("echo x > notes/a.txt && cat notes/a.txt | head -1"),
    );
    assert!(ok && out.is_empty(), "{out}");
    for cmd in [
        "echo x > /tmp/escape.txt",
        "rm -rf ../elsewhere",
        "cp a.txt /tmp/b",
    ] {
        let (ok, out) = hook(&env, &call(cmd));
        assert!(
            ok && out.contains("\"deny\"") && out.contains("outside the workspace"),
            "{cmd}: {out}"
        );
    }
    // Every owned call carries the hook and, by default, the sandbox.
    env.ok(&["ask", "hi"]);
    let argv = env.argv();
    let settings: serde_json::Value =
        serde_json::from_str(&argv[argv.iter().position(|a| a == "--settings").unwrap() + 1])
            .unwrap();
    assert!(settings["hooks"].get("PreToolUse").is_some(), "{settings}");
    assert_eq!(
        settings["sandbox"]["enabled"], true,
        "the sandbox is the default: {settings}"
    );
    set_sandbox(&env, false);
    env.ok(&["ask", "hi"]);
    assert!(arg_after(&env.argv(), "--settings").contains("PreToolUse"));
}

#[test]
fn owned_calls_run_with_a_scratch_folder_inside_the_workspace() {
    let env = Env::new();
    env.init_plain();
    env.ok(&["ask", "hi"]);
    let tmp = env.workspace().join(".prism/tmp");
    assert!(tmp.is_dir(), "created on demand");
    assert_eq!(
        std::fs::read_to_string(tmp.join(".gitignore")).unwrap(),
        "*\n"
    );
}

#[test]
fn doctor_reports_the_sandbox_and_warns_when_commands_run_freely_without_one() {
    let env = Env::new();
    env.init_plain();
    let line = |out: &str| {
        out.lines()
            .find(|l| l.starts_with("sandbox:"))
            .unwrap_or_else(|| panic!("no sandbox line: {out}"))
            .to_string()
    };
    // On by default: active or not available here, never silent.
    let on = line(&env.ok(&["doctor"]));
    assert!(
        on.starts_with("sandbox: active") || on.starts_with("sandbox: not available."),
        "{on}"
    );
    let cfg = env.workspace().join(".prism/prism.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg, text.replacen("enabled = true", "enabled = false", 1)).unwrap();
    let off = line(&env.ok(&["doctor"]));
    assert!(off.contains("Commands run without a sandbox"), "{off}");
}

// ---- topics -------------------------------------------------------------------------------

const FIRST: &str = "edit src/auth.rs fix the login validation";
const SAME: &str = "the login validation still fails, see src/auth.rs";
const OTHER: &str = "write the quarterly billing report spreadsheet export";

/// Send a line and wait until its turn is over (the summary line names the session).
fn turn(chat: &mut Chat, line: &str, session: &str) {
    chat.send(line);
    chat.wait_for(&format!("session {session}"));
}

#[test]
fn topics_off_changes_nothing() {
    let env = Env::topics(false);
    let mut chat = env.chat(&[]);
    turn(&mut chat, FIRST, "live-1");
    chat.send(OTHER);
    chat.wait_for("echo write the quarterly");
    chat.send("/topics");
    chat.wait_for("echo /topics");
    let out = chat.finish();
    assert!(!out.contains("Enter = carry on"), "{out}");
    assert!(!env.workspace().join(".prism/chats").exists());
    assert_eq!(env.read("t/starts").trim(), "1");
}

#[test]
fn topics_same_subject_carries_on_and_the_index_records_the_thread() {
    let env = Env::topics(true);
    let mut chat = env.chat(&[]);
    turn(&mut chat, FIRST, "live-1");
    chat.send(SAME);
    chat.wait_for("echo the login validation");
    let out = chat.finish();
    assert!(!out.contains("Enter = carry on"), "{out}");
    let idx = env.chat_indexes();
    assert_eq!(idx.len(), 1);
    let t = &idx[0]["threads"][0];
    assert_eq!(t["session"], "live-1");
    assert_eq!(t["files"][0], "src/auth.rs");
    assert_eq!(t["messages"].as_array().unwrap().len(), 2);
    assert_eq!(t["tokens"], 50005);
    assert_eq!(t["label"], "edit src/auth.rs fix the login validation");
    assert_eq!(t["cache_warm"], true);
    assert_eq!(env.read("t/starts").trim(), "1");
}

#[test]
fn topics_changed_subject_offers_once_with_dollars_and_enter_keeps_the_label() {
    let env = Env::topics(true);
    let mut chat = env.chat(&[]);
    turn(&mut chat, FIRST, "live-1");
    chat.send(OTHER);
    let offer = chat.wait_for("Enter = carry on");
    assert!(
        offer.contains("50k carried") && offer.contains("$"),
        "{offer}"
    );
    assert!(
        offer.contains("n = new topic | p = bring topics of other chats"),
        "{offer}"
    );
    chat.send("");
    chat.wait_for("echo write the quarterly");
    // The offer comes once per session; the label stays as it was named (T-01).
    turn(&mut chat, "plan the holiday itinerary booking", "live-1");
    let out = chat.finish();
    assert_eq!(out.matches("Enter = carry on").count(), 1, "{out}");
    let idx = env.chat_indexes();
    assert_eq!(idx[0]["threads"].as_array().unwrap().len(), 1);
    assert_eq!(
        idx[0]["threads"][0]["label"],
        "edit src/auth.rs fix the login validation"
    );
    assert_eq!(env.read("t/starts").trim(), "1");
}

#[test]
fn topics_n_starts_a_new_thread_and_back_resumes_the_parent() {
    let env = Env::topics(true);
    let mut chat = env.chat(&[]);
    turn(&mut chat, FIRST, "live-1");
    chat.send(OTHER);
    chat.wait_for("Enter = carry on");
    chat.send("n");
    chat.wait_for("New topic \"write the quarterly billing report");
    chat.wait_for("session live-2");
    chat.send("/topics");
    let listed = chat.wait_for("2. write the quarterly");
    assert!(listed.contains("(you are here)"), "{listed}");
    chat.send("/back");
    chat.wait_for("Back on \"edit src/auth.rs");
    turn(&mut chat, "and the login tests", "live-1");
    chat.finish();
    assert_eq!(env.read("t/starts").trim(), "3");
    assert!(!env.read("t/argv.2").contains("--resume"));
    assert!(
        env.read("t/argv.3").contains("--resume\0live-1"),
        "{}",
        env.read("t/argv.3")
    );
    let idx = env.chat_indexes();
    let threads = idx[0]["threads"].as_array().unwrap();
    assert_eq!(threads.len(), 2);
    assert_eq!(threads[1]["parent"], "t1");
    assert_eq!(threads[1]["session"], "live-2");
    assert_eq!(idx[0]["current"], "t1");
}

#[test]
fn topics_p_brings_topics_of_other_chats_as_access_not_text() {
    let env = Env::topics(true);
    let mut a = env.chat(&[]);
    turn(&mut a, FIRST, "live-1");
    a.finish();
    let mut chat = env.chat(&[]);
    turn(&mut chat, "plan the holiday itinerary booking", "live-2");
    chat.send(OTHER);
    chat.wait_for("Enter = carry on");
    chat.send("p");
    let row = chat.wait_for("1. edit src/auth.rs fix the login");
    assert!(row.contains("(chat \""), "{row}");
    chat.wait_for("make searchable");
    chat.send("7");
    chat.wait_for("Not a pick: 7");
    chat.send("1");
    chat.wait_for("New topic");
    chat.wait_for("session live-3");
    chat.finish();
    let idx = env.chat_indexes();
    let other = idx
        .iter()
        .find(|i| {
            i["threads"][0]["label"]
                .as_str()
                .unwrap()
                .starts_with("edit src")
        })
        .unwrap();
    let id = other["chat"].as_str().unwrap();
    let raw = env.read("t/raw.log");
    let sent = raw.lines().last().unwrap();
    // The agent is told the names and the files of this chat's topics and the imported one.
    assert!(sent.contains(&format!("{id}/topics/t1.md")), "{sent}");
    assert!(
        sent.contains("plan the holiday itinerary booking = /") && sent.contains("/.prism/chats/"),
        "{sent}"
    );
    assert!(!sent.contains("## user"), "{sent}");
    assert!(
        sent.contains("write the quarterly billing report"),
        "{sent}"
    );
    // The topic is a plain file: label, files, then the turns as text.
    let file = env.ws_file(&format!(".prism/chats/{id}/topics/t1.md"));
    assert!(
        file.starts_with("# edit src/auth.rs fix the login validation\n"),
        "{file}"
    );
    assert!(file.contains("files touched: src/auth.rs"), "{file}");
    assert!(
        file.contains("## user\nedit src/auth.rs fix the login validation"),
        "{file}"
    );
    assert!(
        file.contains("## assistant\necho edit src/auth.rs"),
        "{file}"
    );
    assert!(!file.contains("file_path"), "no tool noise: {file}");
}

#[test]
fn topics_tv_mixer_flow_routes_back_links_and_keeps_chats_apart() {
    let env = Env::topics(true);
    let mut chat = env.chat(&[]);
    chat.send("let's research TVs");
    chat.wait_for("This chat is called \"let's research TVs\"");
    chat.wait_for("session live-1");
    // A different subject: a new topic, linked to the one it came from.
    chat.send("which audio mixer works with surround sound");
    chat.wait_for("Enter = carry on");
    chat.send("n");
    chat.wait_for("New topic \"which audio mixer works");
    chat.wait_for("session live-2");
    // About the first topic again: the offer is to go back there.
    chat.send("I bought TV X");
    let offer = chat.wait_for("This looks like \"let's research TVs\"");
    assert!(
        offer.contains("Enter = go there | c = carry on here"),
        "{offer}"
    );
    chat.send("");
    chat.wait_for("Now on \"let's research TVs\"");
    chat.wait_for("session live-1");
    chat.send("/topics");
    chat.wait_for("1. let's research TVs (2 messages, 0 files), linked to which audio mixer");
    chat.wait_for(
        "2. which audio mixer works with surround (1 messages, 0 files), linked to let's research TVs",
    );
    chat.finish();
    assert_eq!(env.read("t/starts").trim(), "3");
    assert!(
        env.read("t/argv.3").contains("--resume\0live-1"),
        "{}",
        env.read("t/argv.3")
    );
    let idx = env.chat_indexes();
    assert_eq!(idx.len(), 1);
    assert_eq!(idx[0]["name"], "let's research TVs");
    assert_eq!(idx[0]["current"], "t1");
    let t = idx[0]["threads"].as_array().unwrap();
    assert_eq!(t[0]["messages"].as_array().unwrap().len(), 2);
    assert_eq!(t[1]["parent"], "t1");
    assert_eq!(t[1]["related"][0], "t1");
    assert_eq!(t[0]["related"][0], "t2");

    // A new chat is named by its own first topic and knows nothing of the first one.
    let mut two = env.chat(&[]);
    two.send("Christmas lights");
    two.wait_for("This chat is called \"Christmas lights\"");
    two.wait_for("session live-4");
    two.send("@recall TVs");
    two.wait_for("found: nothing");
    // Only an import opens the other chat's topics to the agent.
    two.send("/import-topic");
    two.wait_for("1. let's research TVs (chat \"let's research TVs\"");
    two.wait_for("make searchable");
    two.send("1");
    two.wait_for("1 topic from other chats can now be searched here");
    two.send("@recall research");
    two.wait_for("found: # let's research TVs");
    two.finish();
    let names: Vec<String> = env
        .chat_indexes()
        .iter()
        .map(|i| i["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names.len(), 2);
    assert!(names.contains(&"Christmas lights".to_string()));
}

#[test]
fn the_removed_topic_commands_say_so_in_one_line() {
    let env = Env::topics(true);
    let mut chat = env.chat(&[]);
    turn(&mut chat, "let's research TVs", "live-1");
    for cmd in [
        "/rename-topic Mixers",
        "/move-topic last to 1",
        "/split-topic x",
        "/merge-topic 2 into 1",
        "/remove-topic last",
    ] {
        chat.send(cmd);
        chat.wait_for("That command was removed.");
    }
    chat.finish();
}

#[test]
fn topics_agent_finds_what_was_discussed_in_another_topic_with_a_search() {
    let env = Env::topics(true);
    let mut chat = env.chat(&[]);
    turn(&mut chat, FIRST, "live-1");
    chat.send(OTHER);
    chat.wait_for("Enter = carry on");
    chat.send("n");
    chat.wait_for("session live-2");
    // Not in this thread: the fake agent greps the topic files it was told about.
    chat.send("@recall auth.rs");
    chat.wait_for("found: # edit src/auth.rs fix the login validation");
    chat.finish();
    let raw = env.read("t/raw.log");
    let last = raw.lines().last().unwrap();
    assert!(
        last.contains(".prism/chats/") && last.contains("/topics/"),
        "{last}"
    );
    // Nothing was pasted into the second thread besides the one line and the message.
    assert!(!last.contains("## user"), "{last}");
}

#[test]
fn topics_other_chats_are_searchable_only_when_imported_or_search_is_all() {
    let env = Env::topics(true);
    let mut first = env.chat(&[]);
    turn(&mut first, FIRST, "live-1");
    first.finish();

    // A new chat has no topics of its own, and cannot see the other chat's by default.
    let mut chat = env.chat(&[]);
    chat.send("/topics");
    chat.wait_for("No topics yet.");
    turn(&mut chat, "hello there good morning", "live-2");
    chat.send("@recall auth.rs");
    chat.wait_for("found: nothing");
    // Importing makes that chat's topic searchable (access, no text).
    chat.send("/import-topic");
    let row = chat.wait_for("1. edit src/auth.rs fix the login");
    assert!(row.contains("(chat \""), "{row}");
    chat.wait_for("make searchable");
    chat.send("1");
    chat.wait_for("1 topic from other chats can now be searched here");
    chat.send("@recall auth.rs");
    chat.wait_for("found: # edit src/auth.rs fix the login validation");
    chat.finish();
    let idx = env.chat_indexes();
    assert_eq!(idx.len(), 2);
    assert!(idx
        .iter()
        .all(|i| i["threads"].as_array().unwrap().len() == 1));

    // `search = "all"`: every chat of the workspace, with no import.
    let cfg = env.workspace().join(".prism/prism.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(
        &cfg,
        text.replacen("search = \"chat\"", "search = \"all\"", 1),
    )
    .unwrap();
    let mut all = env.chat(&[]);
    all.send("@recall auth.rs");
    all.wait_for("found: # edit src/auth.rs fix the login validation");
    all.finish();
}

#[test]
fn topics_files_are_denied_to_the_agents_edit_tools() {
    let env = Env::topics(true);
    let mut chat = env.chat(&[]);
    turn(&mut chat, FIRST, "live-1");
    chat.finish();
    let argv = env.read("t/argv.1");
    // The chat's topic folder is among the denied edit paths of the session.
    assert!(argv.contains("Write(.prism/chats/**)"), "{argv:?}");
}

#[test]
fn topics_resume_finds_the_chat_and_new_topic_names_itself_from_its_first_message() {
    let env = Env::topics(true);
    let mut first = env.chat(&[]);
    turn(&mut first, FIRST, "live-1");
    first.finish();
    let mut chat = env.chat(&["--resume", "live-1"]);
    chat.send("/new-topic");
    chat.wait_for("Your next message names it.");
    turn(&mut chat, OTHER, "live-3");
    chat.send("/topics");
    chat.wait_for("2. write the quarterly");
    chat.finish();
    let idx = env.chat_indexes();
    assert_eq!(idx.len(), 1, "one chat");
    assert_eq!(idx[0]["threads"].as_array().unwrap().len(), 2);
}

#[test]
fn topics_are_on_by_default_and_list_with_a_hint() {
    let env = Env::topics(true);
    let toml = env.ws_file(".prism/prism.toml");
    assert!(
        toml.contains("enabled = true                   # false: no topics"),
        "{toml}"
    );
    let mut chat = env.chat(&[]);
    turn(&mut chat, FIRST, "live-1");
    chat.send("/topics");
    chat.wait_for("More: /topic chooses the topic for your messages.");
    chat.finish();
}

#[test]
fn topics_selector_pins_a_topic_until_auto_and_every_message_shows_its_topic() {
    let env = Env::topics(true);
    let mut chat = env.chat(&[]);
    turn(&mut chat, FIRST, "live-1");
    chat.send(OTHER);
    chat.wait_for("Enter = carry on");
    chat.send("n");
    chat.wait_for("[topic: write the quarterly billing report");
    chat.wait_for("session live-2");
    chat.send("/topic");
    chat.wait_for("Topic for your messages");
    chat.wait_for("* auto. Auto");
    chat.wait_for("1. edit src/auth.rs fix the login validation");
    chat.wait_for("2. write the quarterly billing report");
    // Chosen by hand: the next message goes to topic 1 whatever the router would say.
    chat.send("/topic 1");
    chat.wait_for("Using \"edit src/auth.rs fix the login validation\"");
    chat.send("plan the holiday itinerary booking");
    chat.wait_for("[topic: edit src/auth.rs fix the login validation, chosen]");
    chat.wait_for("session live-1");
    chat.send("/topic auto");
    chat.wait_for("Auto: the topic is chosen for each message.");
    chat.finish();
    let idx = env.chat_indexes();
    let t = idx[0]["threads"].as_array().unwrap();
    assert_eq!(t[0]["messages"].as_array().unwrap().len(), 2, "{t:?}");
    assert_eq!(t[1]["messages"].as_array().unwrap().len(), 1);
    assert!(env.read("t/argv.3").contains("--resume\0live-1"));
}

#[test]
fn topics_have_briefs_that_follow_the_topic_and_a_small_model_may_write_them() {
    let env = Env::topics(true);
    let mut chat = env.chat(&[]);
    turn(&mut chat, FIRST, "live-1");
    chat.send("/topics");
    chat.wait_for("1. edit src/auth.rs fix the login validation");
    // No model: the brief is the topic's keywords.
    let brief = chat.wait_for("edit src/auth.rs fix the login validation:");
    assert!(brief.contains("login"), "{brief}");
    chat.finish();

    // With a command configured, its first lines are the brief, refreshed every message here.
    let cfg = env.workspace().join(".prism/prism.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    let text = text
        .replacen(
            "# brief = \"\"",
            "brief = \"cat >/dev/null; echo Fixing the login checks\"",
            1,
        )
        .replacen("# brief_every = 5", "brief_every = 1", 1);
    std::fs::write(&cfg, text).unwrap();
    let mut chat = env.chat(&[]);
    turn(&mut chat, FIRST, "live-2");
    chat.send("/topics");
    chat.wait_for("Fixing the login checks");
    chat.finish();
    let idx = env.chat_indexes();
    assert!(idx
        .iter()
        .any(|i| i["threads"][0]["brief"] == "Fixing the login checks"));
    let id = idx
        .iter()
        .find(|i| i["threads"][0]["brief"] == "Fixing the login checks")
        .unwrap()["chat"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(env
        .ws_file(&format!(".prism/chats/{id}/topics/t1.md"))
        .contains("brief: Fixing the login checks"));
}

/// The `--settings` JSON of a start, parsed.
fn settings_of(env: &Env, n: u32) -> serde_json::Value {
    let argv = env.call_at(&format!("t/argv.{n}"));
    let at = argv
        .iter()
        .position(|a| a == "--settings")
        .expect("--settings");
    serde_json::from_str(&argv[at + 1]).unwrap()
}

#[test]
fn topics_other_chats_are_hidden_from_the_agent_unless_imported() {
    let env = Env::topics(true);
    let mut first = env.chat(&[]);
    turn(&mut first, FIRST, "live-1");
    first.send(OTHER);
    first.wait_for("Enter = carry on");
    first.send("n");
    first.wait_for("session live-2");
    first.finish();
    let other = env.chat_indexes()[0]["chat"].as_str().unwrap().to_string();
    let other_dir = env
        .workspace()
        .canonicalize()
        .unwrap()
        .join(format!(".prism/chats/{other}"));

    // A second chat: the first chat's folder is mounted empty (sandbox) and its Read is denied.
    let mut chat = env.chat(&[]);
    turn(&mut chat, "Christmas lights", "live-3");
    let denyread = settings_of(&env, 3)["sandbox"]["filesystem"]["denyRead"].clone();
    assert!(
        denyread
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p.as_str().unwrap() == other_dir.display().to_string()),
        "{denyread}"
    );
    let argv = env.read("t/argv.3");
    assert!(
        argv.contains(&format!("Read(./.prism/chats/{other}/**)")),
        "{argv}"
    );

    // Importing one topic opens that file only (the session restarts to take it).
    chat.send("/import-topic");
    chat.wait_for("make searchable");
    chat.send("1");
    chat.wait_for("1 topic from other chats can now be searched here");
    chat.wait_for("restarting the session");
    chat.finish();
    let hidden = settings_of(&env, 4)["sandbox"]["filesystem"]["denyRead"].clone();
    let hidden: Vec<String> = hidden
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap().to_string())
        .collect();
    assert!(
        !hidden.iter().any(|p| p.ends_with("/topics/t1.md")),
        "{hidden:?}"
    );
    assert!(
        hidden.iter().any(|p| p.ends_with("/topics/t2.md")),
        "{hidden:?}"
    );
    assert!(
        hidden.iter().any(|p| p.ends_with("/index.json")),
        "{hidden:?}"
    );
    assert!(!hidden.iter().any(|p| p.ends_with(&other)), "{hidden:?}");
}

#[test]
fn topics_search_all_opens_every_chat_to_the_agent() {
    let env = Env::topics(true);
    let mut first = env.chat(&[]);
    turn(&mut first, FIRST, "live-1");
    first.finish();
    let cfg = env.workspace().join(".prism/prism.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(
        &cfg,
        text.replacen("search = \"chat\"", "search = \"all\"", 1),
    )
    .unwrap();
    let mut chat = env.chat(&[]);
    turn(&mut chat, "Christmas lights", "live-2");
    chat.finish();
    let argv = env.read("t/argv.2");
    assert!(!argv.contains("Read(./.prism/chats"), "{argv}");
}

#[test]
fn projects_remove_takes_projects_off_the_list_only() {
    let base = std::env::temp_dir().join(format!("prism-projects-rm-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (state, here, gone) = (base.join("state"), base.join("here"), base.join("gone"));
    std::fs::create_dir_all(&state).unwrap();
    std::fs::create_dir_all(&here).unwrap();
    let reg = prism_core::registry::Registry::at(&state);
    reg.touch_at(
        &prism_core::registry::Entry::local(here.display().to_string()),
        1,
    )
    .unwrap();
    reg.touch_at(
        &prism_core::registry::Entry::local(gone.display().to_string()),
        2,
    )
    .unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_prism"))
            .env("PRISM_STATE_DIR", &state)
            .env("PRISM_LINK_DIR", state.join("links"))
            .args(args)
            .output()
            .unwrap()
    };
    let o = run(&["projects", "remove", "--missing"]);
    let out = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(o.status.success(), "{out}");
    assert!(out.contains("Removed gone from the list"), "{out}");
    assert!(out.contains("Nothing on disk was touched"), "{out}");
    assert_eq!(reg.list().len(), 1);
    let o = run(&["projects", "remove", "--missing"]);
    assert!(String::from_utf8_lossy(&o.stdout).contains("Nothing was removed"));
    let o = run(&["projects", "remove", "/nowhere/at/all"]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("not in Prism's list"));
    let o = run(&["projects", "remove", &here.display().to_string()]);
    assert!(o.status.success());
    assert!(reg.list().is_empty());
    assert!(here.is_dir(), "the folder stays");
    let _ = std::fs::remove_dir_all(&base);
}

// ---- a model of your own runs on its own backend ----

/// A model of your own that pi runs, in the user settings file (`<state>/prefs/prism.toml`).
fn pi_model(env: &Env) {
    let prefs = env.path("state/prefs");
    std::fs::create_dir_all(&prefs).unwrap();
    std::fs::write(
        prefs.join("prism.toml"),
        "[models.qwen4]\nbackend = \"pi\"\nbase_url = \"http://127.0.0.1:9/v1\"\nmodel = \"qwen4-35b-a3b\"\n",
    )
    .unwrap();
    set_sandbox(env, false);
}

fn pi_argv(env: &Env, n: usize) -> Vec<String> {
    let text = env.read(&format!("t/pi-argv.{n}"));
    assert!(!text.is_empty(), "pi call {n} did not happen");
    text.split('\0').map(str::to_string).collect()
}

#[test]
fn ask_with_a_pi_model_runs_pi_not_the_claude_cli() {
    let env = Env::new();
    env.init_plain();
    pi_model(&env);
    env.ok(&["ask", "--model", "qwen4", "hi"]);
    let argv = pi_argv(&env, 1);
    assert_eq!(flag_of(&argv, "--model"), "qwen4-35b-a3b", "{argv:?}");
    assert!(
        !env.path("argv").exists(),
        "the claude CLI was started: {}",
        env.read("argv")
    );
}

#[test]
fn line_chat_with_a_pi_model_runs_pi_and_a_switch_from_claude_starts_fresh() {
    let env = Env::live();
    pi_model(&env);
    let pi = env.path("fake-pi").display().to_string();
    // Picked at the start: pi runs it, the claude CLI never starts.
    let mut chat = env.chat_with(&["--model", "qwen4"], &[("PRISM_PI_BIN", &pi)]);
    chat.send("one");
    chat.wait_for("SIGNAL: done ok");
    chat.finish();
    assert_eq!(flag_of(&pi_argv(&env, 1), "--model"), "qwen4-35b-a3b");
    assert_eq!(starts(&env), "", "the claude CLI was started");

    // A chat on Claude whose model becomes qwen4: a new conversation on pi, said in plain words.
    let mut chat = env.chat_with(&[], &[("PRISM_PI_BIN", &pi)]);
    chat.send("two");
    chat.wait_for("echo two");
    let cfg = env.workspace().join(".prism/prism.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    set_toml(
        &env,
        &text.replacen("model = \"sonnet\"", "model = \"qwen4\"", 1),
    );
    chat.send("/reload config");
    chat.wait_for("starts a new conversation");
    chat.send("three");
    chat.wait_for("SIGNAL: done ok");
    chat.finish();
    assert_eq!(starts(&env), "1", "only the first session ran on claude");
    let argv = pi_argv(&env, 2);
    assert_eq!(flag_of(&argv, "--model"), "qwen4-35b-a3b");
    assert!(
        !argv.iter().any(|a| a == "live-1"),
        "pi was asked to resume Claude's session: {argv:?}"
    );
    // The new conversation is handed the exchange so far.
    let prompt = env.read("t/pi-stdin.2");
    assert!(
        prompt.contains("User: two\n\nAssistant: echo two") && prompt.contains("three"),
        "{prompt}"
    );
}

#[test]
fn the_design_guides_are_offered_only_while_the_owner_pack_is_on() {
    let env = Env::new();
    env.init_plain();
    assert!(!env.ok(&["ctx", "list"]).contains("design:"));
    assert!(!env.prism(&["ctx", "load", "design:ui"]).status.success());
    assert!(!env.workspace().join(".prism/design/ui.md").exists());
    assert!(!env
        .workspace()
        .join(".prism/prompts/council-chair.md")
        .exists());
    assert!(!env
        .workspace()
        .join(".prism/agents/council-chair.md")
        .exists());
}

#[test]
fn doctor_and_ask_follow_the_same_auto_entry() {
    let env = Env::new();
    env.init_defaults();
    pi_model(&env);
    std::fs::OpenOptions::new()
        .append(true)
        .open(env.path("state/prefs/prism.toml"))
        .unwrap()
        .write_all(b"\n[route]\nauto = ['qwen4']\n")
        .unwrap();
    let out = env.ok(&["doctor"]);
    assert!(
        out.contains("backend: qwen4 (pi)")
            && out.contains("pi: ")
            && out.contains("qwen4-35b-a3b"),
        "{out}"
    );
    env.ok(&["ask", "hi"]);
    assert_eq!(flag_of(&pi_argv(&env, 1), "--model"), "qwen4-35b-a3b");
}

#[test]
fn no_test_skips_discovery_when_the_context_window_is_missing() {
    let env = Env::new();
    let out = env.ok(&[
        "setup",
        "model",
        "lab",
        "--harness",
        "pi",
        "--address",
        "http://127.0.0.1:1",
        "--model",
        "local",
        "--no-test",
    ]);
    assert!(
        !out.contains("answers") && !out.contains("127.0.0.1"),
        "{out}"
    );
    assert!(env
        .read("state/prefs/prism.toml")
        .contains("context_window = 131072"));
}

#[test]
fn size_limit_checks_pi_cache_writes_and_can_be_disabled() {
    let env = Env::new();
    env.init_plain();
    pi_model(&env);
    let line = r#"{"type":"message_end","message":{"role":"assistant","content":[],"usage":{"input":1000,"cacheRead":98000,"cacheWrite":1001}}}
"#;
    for n in [1, 2] {
        std::fs::write(env.path(&format!("t/pipre.{n}")), line).unwrap();
    }
    let args = ["ask", "--model", "qwen4", "hi"];
    assert!(!env.prism(&args).status.success());
    assert_eq!(
        dispatch_records(&env)[0]["guard_tripped"],
        "max_prompt_tokens"
    );
    assert!(!flag_of(&pi_argv(&env, 1), "--system-prompt").contains("<cwd>"));
    assert!(env.read("t/pi-stdin.1").ends_with("</cwd>\n\nhi"));
    append_config(&env, "[guard]\nmax_prompt_tokens = 0\nmax_turns = 0");
    env.ok(&args);
}

#[test]
fn size_limit_interrupts_the_backend_so_it_can_save_before_exit() {
    let env = guard_env("graceful", "kill_grace_secs = 1");
    let out = env.prism(&["ask", "go"]);
    assert!(!out.status.success());
    assert_eq!(env.read("t/saved").trim(), "saved");
    let records = dispatch_records(&env);
    assert_eq!(records[0]["guard_tripped"], "max_turns");
    assert_eq!(records[0]["num_turns"], 40);
}

#[test]
fn size_limit_in_line_chat_waits_for_a_choice() {
    let env = Env::live();
    for text in ["big", "Continue."] {
        std::fs::write(env.path(&format!("t/run.{text}")),r#"echo '{"type":"assistant","message":{"content":[],"usage":{"input_tokens":100001}}}'"#).unwrap();
    }
    // The shell may still be waiting for the helper when interrupted.
    // Keep its cleanup grace below the ten-second wait for the question.
    let mut chat = env.chat_with(&[], &[("PRISM_KILL_GRACE_MS", "1000")]);
    chat.send("big");
    chat.wait_for("Needs you");
    chat.send("continue");
    chat.wait_for("echo Continue.");
    chat.send("big");
    chat.wait_for("Needs you");
    chat.send("stop");
    chat.send("fresh");
    chat.wait_for("echo fresh");
    chat.finish();
}

#[test]
fn size_limit_continues_a_pi_chat_with_the_original_request() {
    let env = Env::live();
    pi_model(&env);
    let pi = env.path("fake-pi").display().to_string();
    for n in 1..=2 {
        std::fs::write(env.path(&format!("t/pipre.{n}")),r#"{"type":"message_end","message":{"role":"assistant","content":[],"usage":{"input":100001}}}
"#).unwrap();
    }
    let mut chat = env.chat_with(&["--model", "qwen4"], &[("PRISM_PI_BIN", &pi)]);
    chat.send("change the page title");
    chat.wait_for("Needs you");
    chat.send("continue");
    chat.wait_for("SIGNAL: done ok");
    chat.finish();
    assert!(env.read("t/pi-stdin.2").contains("change the page title"));
}

#[test]
fn pi_searches_an_attachment_without_system_ripgrep() {
    let env = Env::new();
    env.init_plain();
    set_toml(
        &env,
        &(toml_text(&env).replacen(
            r#"tools = ["Read", "Edit", "Write", "Bash"]"#,
            r#"tools = ["Read", "Grep"]"#,
            1,
        ) + "\n[attachments]\nmode = \"markdown\"\n"),
    );
    pi_model(&env);
    let ws = prism_core::workspace::Workspace::at(env.workspace());
    let draft = prism_core::attachments::stage(
        &ws,
        "sheet.pdf",
        include_bytes!("../../prism-core/tests/fixtures/attachments/sheet.pdf"),
    )
    .unwrap();
    let saved = prism_core::attachments::claim(&ws, "chat1", &draft).unwrap();
    env.file("pihook.1", &format!(r#"
D="$PRISM_TEST_DIR"
# Keep only Prism's fallback on PATH, even on hosts with rg.
PATH=${{PATH##*:}}
rg --version > "$D/version" || exit 1
rg --no-config --json --line-number --color=never --hidden --ignore-case -- 'data[s]heet' "$PWD/{saved}.md" > "$D/hits"
"#));
    env.ok(&["ask", "--model", "qwen4", "search"]);
    assert!(
        flag_of(&pi_argv(&env, 1), "--tools").contains("grep"),
        "{:?}",
        pi_argv(&env, 1)
    );
    assert!(env.read("t/version").contains("Prism"));
    let hits = env.read("t/hits");
    let hit: serde_json::Value = serde_json::from_str(hits.lines().next().unwrap()).unwrap();
    assert_eq!(hit["type"], "match");
    assert!(hit["data"]["lines"]["text"]
        .as_str()
        .unwrap()
        .contains("Datasheet"));
    assert!(hit["data"]["line_number"].as_u64().unwrap() > 0);
    assert!(hit["data"]["path"]["text"]
        .as_str()
        .unwrap()
        .ends_with("sheet.pdf.md"));
}

#[test]
fn list_one_harness_for_the_probe() {
    use std::os::unix::fs::PermissionsExt;
    let env = Env::new();
    env.init_plain();
    let bin = env.path("fake-pi");
    let cfg = env.workspace().join(".prism/prism.toml");
    std::fs::write(
        &cfg,
        std::fs::read_to_string(&cfg)
            .unwrap()
            .replacen("enabled = true", "enabled = false", 1),
    )
    .unwrap();
    std::fs::write(&bin,r#"#!/bin/sh
if [ "$1" = --list-models ]; then echo 'openai swift 128K 16K yes yes'; echo 'lab mini-down 32K 4K no no'; exit 0; fi
echo "$*" >> calls
cat >/dev/null
case "$*" in *mini-down*) echo 'connect ECONNREFUSED 127.0.0.1:9' >&2; exit 1;; esac
echo '{"type":"session","id":"s1"}'
echo '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"ok"}],"stopReason":"stop"}}'
echo '{"type":"agent_settled","aborted":false}'
"#).unwrap();
    std::fs::set_permissions(bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = env.prism(&["models", "list", "pi"]);
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("pi:openai/swift"));
    assert!(!env.workspace().join("calls").exists());
    // The name heuristic picks the "mini" one, whose server is down: one line names it, and
    // no other model is tried.
    let out = env.prism(&["models", "list", "pi", "--probe"]);
    assert!(!out.status.success(), "{out:?}");
    let err = String::from_utf8_lossy(&out.stderr);
    let said: Vec<&str> = err
        .lines()
        .filter(|l| l.contains("did not answer"))
        .collect();
    assert_eq!(said.len(), 1, "{err}");
    assert!(
        said[0].contains("mini-down · pi did not answer")
            && said[0].contains("--model pi:lab/mini-down"),
        "{err}"
    );
    let calls = std::fs::read_to_string(env.workspace().join("calls")).unwrap();
    assert_eq!(calls.lines().count(), 1, "{calls}");
    // --model probes the model chosen.
    let out = env.prism(&[
        "models",
        "list",
        "pi",
        "--probe",
        "--model",
        "pi:openai/swift",
    ]);
    assert!(out.status.success(), "{out:?}");
    let calls = std::fs::read_to_string(env.workspace().join("calls")).unwrap();
    let last = calls.lines().last().unwrap();
    assert!(last.contains("--provider openai --model swift") && last.contains("--no-tools"));
    // A model the harness does not offer is refused before any call.
    let out = env.prism(&["models", "list", "pi", "--probe", "--model", "nonesuch"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("nonesuch is not a model pi offers"));
    assert_eq!(
        std::fs::read_to_string(env.workspace().join("calls"))
            .unwrap()
            .lines()
            .count(),
        2
    );
}

#[test]
fn docs_commands_read_a_chats_library_and_one_chats_turns_are_json() {
    let env = Env::new();
    env.init_plain();
    let ws = prism_core::workspace::Workspace::at(env.workspace());
    let draft = prism_core::attachments::stage(
        &ws,
        "limits.csv",
        "Parameter,Typ,Unit\nQuiescent current,35,µA\nSupply,3.3,V\n".as_bytes(),
    )
    .unwrap();
    let saved = prism_core::attachments::claim(&ws, "chat1", &draft).unwrap();
    let m = prism_core::modes::with_attachments(Some(&ws), std::slice::from_ref(&saved), "x");
    assert!(prism_core::attachments::for_backend(&ws, &m, false).contains("document 1"));
    let lib = ".prism/chats/chat1/library.docs";
    assert_eq!(
        env.ok(&["docs", "list", "-l", lib]),
        "1  limits.csv  1 page  57 bytes\n"
    );
    let hit = env.ok(&["docs", "search", "quiescent current", "-l", lib]);
    assert!(hit.starts_with("p1  doc 1 limits.csv  lines"), "{hit}");
    let page = env.ok(&["docs", "read", "limits.csv", "--table", "0", "-l", lib]);
    assert!(page.contains("| Quiescent current | 35 | µA |"), "{page}");
    let raw = env.ok(&["docs", "raw", "1", "-l", lib]);
    assert_eq!(
        std::fs::read(raw.trim()).unwrap(),
        std::fs::read(env.workspace().join(&saved)).unwrap()
    );
    std::fs::remove_dir_all(Path::new(raw.trim()).parent().unwrap()).unwrap();
    // From the chat's folder, no --library is needed.
    let mut cmd = prism_cmd();
    cmd.args(["docs", "list"])
        .current_dir(env.workspace().join(".prism/chats/chat1"));
    env.isolate(&mut cmd);
    let out = cmd.output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("limits.csv"));
    let missing = env.prism(&["docs", "read", "7", "-l", lib]);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("no document 7"));
    // Claude may run them without asking.
    let tools = env.ok(&["tools"]);
    assert!(tools.contains("Bash(prism docs search:*)"), "{tools}");

    std::fs::write(
        env.workspace().join(".prism/chats/chat1/index.json"),
        r#"{"chat":"chat1","name":"x","current":"t1","threads":[{"session":"s-1"}]}"#,
    )
    .unwrap();
    let line = |sid: &str, cost: f64| {
        format!(
            r#"{{"ts":"2026-12-13T00:00:00Z","session_id":"{sid}","model":"haiku","duration_ms":1,"num_turns":1,"input_tokens":10,"output_tokens":5,"cache_read_tokens":100,"cache_creation_tokens":0,"cost_usd":{cost},"tool_counts":{{}},"is_error":false,"permission_denials":[],"transcript":""}}"#
        )
    };
    let runs = env.workspace().join(".prism/runs");
    std::fs::create_dir_all(&runs).unwrap();
    std::fs::write(
        runs.join("dispatches.jsonl"),
        format!("{}\n{}\n", line("s-1", 0.01), line("other", 9.0)),
    )
    .unwrap();
    let json: serde_json::Value =
        serde_json::from_str(&env.ok(&["stats", "--chat", "chat1", "--json"])).unwrap();
    assert_eq!(json["turns"].as_array().unwrap().len(), 1);
    assert_eq!(json["turns"][0]["cache_read_tokens"], 100);
    assert_eq!(json["total"]["cost_usd"], 0.01);
}

// ---- line chat: attachments and Auto ----

fn sheet_pdf(env: &Env) -> PathBuf {
    let from = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../prism-core/tests/fixtures/attachments/sheet.pdf");
    let to = env.path("sheet.pdf");
    std::fs::copy(from, &to).unwrap();
    to
}

#[test]
fn line_chat_attaches_a_pdf_converts_it_and_sends_it_with_the_message() {
    let env = Env::topics(false);
    let pdf = sheet_pdf(&env);
    let mut chat = env.chat(&[]);
    chat.send(&format!("/attach {}", pdf.display()));
    chat.wait_for("attaching sheet.pdf");
    // A path on a line of its own is attached too; a bare word is text.
    chat.send("/detach");
    chat.wait_for("took sheet.pdf off");
    chat.send(&pdf.display().to_string());
    chat.wait_for("attaching sheet.pdf");
    chat.send("what is in it?");
    chat.wait_for("[attached sheet.pdf]");
    chat.wait_for("echo The user attached the file");
    let raw = env.read("t/raw.log");
    assert!(
        raw.contains(".prism/chats/line/uploads/") && raw.contains("sheet.pdf"),
        "{raw}"
    );
    assert!(raw.contains("what is in it?"), "{raw}");
    chat.finish();
    // The original and its converted pages are in this chat's library.
    let ws = env.workspace();
    let lib = ws.join(".prism/chats/line/library.docs");
    let end = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let hits = prism_core::attachments::library::search(
            &lib,
            "Datasheet",
            &prism_core::attachments::library::Find {
                doc: None,
                pages: None,
                kind: None,
                limit: 5,
            },
        );
        if hits.as_ref().is_ok_and(|h| h.contains("Datasheet")) {
            break;
        }
        assert!(std::time::Instant::now() < end, "{hits:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn line_chat_says_when_an_attached_file_cannot_be_read_and_keeps_the_message_unsent() {
    let env = Env::topics(false);
    let bad = env.path("tool.exe");
    std::fs::write(&bad, b"MZ\0\0").unwrap();
    let mut chat = env.chat(&[]);
    chat.send(&format!("/attach {}", bad.display()));
    chat.wait_for("attaching tool.exe");
    chat.send("look at this");
    chat.wait_for("Retry or remove the failed file before sending.");
    chat.send("/detach");
    chat.wait_for("took tool.exe off");
    chat.send("look at this");
    chat.wait_for("echo look at this");
    chat.finish();
    assert!(!env.read("t/raw.log").contains("attached the file"));
}

/// A workspace on Auto whose router is a shell command answering the traits in `t/traits`.
fn auto_chat_env() -> Env {
    let env = Env::topics(true);
    env.catalogue(CATALOGUE);
    let cfg = env.workspace().join(".prism/prism.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    let text = text
        .replacen("model = \"sonnet\"", "model = \"auto\"", 1)
        .replacen("\njump = 2", "\njump = 1", 1);
    assert!(text.contains("jump = 1"), "{text}");
    std::fs::write(&cfg, text).unwrap();
    // A command that runs is the person's own setting, never the project's.
    let prefs = env.path("state/prefs");
    std::fs::create_dir_all(&prefs).unwrap();
    std::fs::write(
        prefs.join("prism.toml"),
        "[chat]\nrouter = \"cat >/dev/null; cat \\\"$PRISM_TEST_DIR/traits\\\"\"\n",
    )
    .unwrap();
    env.file("traits", "TRAITS: ");
    env
}

#[test]
fn line_chat_on_auto_asks_before_it_switches_models_and_s_switches() {
    let env = auto_chat_env();
    let mut chat = env.chat(&[]);
    turn(&mut chat, "hi", "live-1");
    // Something carried, a bigger model wanted: the question comes first, nothing is sent.
    env.file("traits", "TRAITS: design=yes");
    chat.send("design the schema");
    chat.wait_for("S1 is the ideal model");
    chat.wait_for("S = switch | K = keep H1");
    assert_eq!(env.read("t/starts").trim(), "1");
    chat.send("s");
    chat.wait_for("Now on S1.");
    chat.wait_for("echo design the schema");
    assert_eq!(env.read("t/starts").trim(), "2");
    let argv = env.read("t/argv.2");
    assert!(
        argv.contains("claude-sonnet-9-1") || argv.contains("\0sonnet\0"),
        "{argv:?}"
    );
    assert!(argv.contains("--resume"), "{argv:?}");
    chat.finish();
}

#[test]
fn line_chat_on_auto_keeps_the_model_with_k_and_never_asks_when_off_auto() {
    let env = auto_chat_env();
    let mut chat = env.chat(&[]);
    turn(&mut chat, "hi", "live-1");
    env.file("traits", "TRAITS: design=yes");
    chat.send("design the schema");
    chat.wait_for("S = switch | K = keep H1");
    chat.send("k");
    chat.wait_for("echo design the schema");
    assert_eq!(env.read("t/starts").trim(), "1");
    chat.finish();
    // A model chosen by hand is never routed.
    let env = auto_chat_env();
    let mut chat = env.chat(&["--model", "haiku"]);
    turn(&mut chat, "hi", "live-1");
    env.file("traits", "TRAITS: design=yes");
    chat.send("design the schema");
    chat.wait_for("echo design the schema");
    assert!(!chat.seen.contains("ideal model"), "{}", chat.seen);
    chat.finish();
}
