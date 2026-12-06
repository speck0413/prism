//! End-to-end CLI tests against a fake `claude` script.

// Unix only: every test drives a shell-script fake `claude` through `Env`.
#![cfg(unix)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::mpsc::Receiver;
use std::time::Duration;

/// The harness binary, with the per-user registry of opened workspaces kept out of the real one.
fn harness_cmd() -> Command {
    static STATE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    let dir = STATE.get_or_init(|| {
        std::env::temp_dir().join(format!("harness-test-state-{}", std::process::id()))
    });
    let mut c = Command::new(env!("CARGO_BIN_EXE_harness"));
    c.env("HARNESS_STATE_DIR", dir);
    c
}

const FAKE: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
prompt=$(cat); shift; printf '%s\0' -p "$prompt" "$@" > "$HARNESS_TEST_ARGV"
echo "auto_memory=$CLAUDE_CODE_DISABLE_AUTO_MEMORY" > "$HARNESS_TEST_ARGV.env"
cat "$HARNESS_TEST_FIXTURE"
"#;

/// A fake claude that leaves a "dev server" (`sleep 600`, holding the output pipe) running in the
/// background and writes its pid to `t/leftover.pid`. After the fixture it either exits (`t/mode`
/// is `exit`) or keeps running itself (`hang`), as a stuck process would.
const LEFTOVER_FAKE: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
D="$HARNESS_TEST_DIR"
sleep 600 &
echo $! > "$D/leftover.pid"
cat "$HARNESS_TEST_FIXTURE"
if [ "$(cat "$D/mode")" = hang ]; then sleep 600; fi
"#;

/// A fake claude for flows: call N prints `reply.N` (default: a pass signal) as its answer, after
/// running `hook.N` (side effects such as creating files). It logs its argv to `argv.N`. `msgs.N`
/// (one line each) makes it answer in several assistant messages; `pre.N` adds raw stream lines
/// before the result; `result.N` replaces the result line.
const FLOW_FAKE: &str = r#"#!/bin/sh
D="$HARNESS_TEST_DIR"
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
D="$HARNESS_TEST_DIR"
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
D="$HARNESS_TEST_DIR"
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
content() { printf '%s' "$1" | sed 's/.*"content":"\([^"]*\)".*/\1/'; }
while IFS= read -r line; do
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
    if IFS= read -r -t 5 more; then
      more=$(content "$more")
      echo "recv:$more" >> "$D/order.log"
      reply="handled slow and $more"
    else
      reply="handled slow"
    fi
  else
    reply="echo $text"
  fi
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
D="$HARNESS_TEST_DIR"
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
cat "$HARNESS_TEST_FIXTURE"
"#;

/// A fake claude for the runaway guard. `t/mode` picks what it does after the init event:
/// `same` repeats one identical tool call, `distinct` makes a different call each round trip,
/// `wall` goes quiet, `budget` ends with Claude's own budget-exceeded result. Everything but
/// `budget` then hangs (20 s), as a runaway would; the guard must kill it first.
const GUARD_FAKE: &str = r#"#!/bin/bash
D="$HARNESS_TEST_DIR"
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
D="$HARNESS_TEST_DIR"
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

/// A fake claude for `harness context`. The overhead probe (prompt "ok", not the fingerprint's
/// system prompt) logs `model=<m>` to `t/probes.log` and reports `t/overhead` input tokens (or an
/// error when `t/probe-fail` exists). Any other call replays the stream in `t/stream`.
const CTX_FAKE: &str = r#"#!/bin/bash
D="$HARNESS_TEST_DIR"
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
D="$HARNESS_TEST_DIR"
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
D="$HARNESS_TEST_DIR"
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

/// A fake claude for auto mode in chat: live sessions (`--input-format`) go to `fake-live`; any
/// other call is the router: it logs its stdin and argv (`router-stdin`, `router-argv`), counts
/// itself in `routes` and answers `t/router-reply` (default `MODEL: haiku`).
const AUTO_FAKE: &str = r#"#!/bin/sh
D="$HARNESS_TEST_DIR"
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

/// Every fake answers harness's built-in-agents probe (`$HARNESS_PROBE`) with a fixed init event,
/// without touching its own logs or counters, and notes the probe in `t/probes.log`.
const PROBE_SNIPPET: &str = r#"if [ -n "$HARNESS_PROBE" ]; then
  echo "$HARNESS_PROBE" >> "${HARNESS_TEST_DIR:-/dev/null}/probes.log"
  echo '{"type":"system","subtype":"init","session_id":"probe","model":"m","tools":["Task"],"agents":["Explore","general-purpose","Plan","statusline-setup"],"mcp_servers":[]}'
  exit 0
fi"#;

struct Env {
    dir: tempfile::TempDir,
    bin: &'static str,
}

impl Env {
    fn new() -> Self {
        // One shared trust store folder for the whole test process; entries are per workspace.
        static TRUST: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
        let trust = TRUST.get_or_init(|| tempfile::tempdir().unwrap());
        std::env::set_var("HARNESS_TRUST_DIR", trust.path());
        let env = Self {
            dir: tempfile::tempdir().unwrap(),
            bin: "fake-claude",
        };
        for (name, text) in [
            ("fake-claude", FAKE),
            ("fake-flow", FLOW_FAKE),
            ("fake-leftover", LEFTOVER_FAKE),
            ("fake-live", LIVE_FAKE),
            ("fake-full", FULL_FAKE),
            ("fake-guard", GUARD_FAKE),
            ("fake-compact", COMPACT_FAKE),
            ("fake-canary", CANARY_FAKE),
            ("fake-ctx", CTX_FAKE),
            ("fake-auto", AUTO_FAKE),
            ("fake-canary.hard", CANARY_HARD_FAKE),
        ] {
            let script = env.path(name);
            let text = text.replacen('\n', &format!("\n{PROBE_SNIPPET}\n"), 1);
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

    /// Replace the model catalogue every harness process of this env reads.
    fn catalogue(&self, json: &str) {
        std::fs::write(self.path("catalogue.json"), json).unwrap();
    }

    /// The environment that isolates harness from the real network, cache and CLI versions.
    fn isolate(&self, cmd: &mut Command) {
        cmd.env(
            "HARNESS_CATALOGUE_URL",
            format!("file://{}", self.path("catalogue.json").display()),
        )
        .env("XDG_CACHE_HOME", self.path("cache"))
        // The registry of opened workspaces is per user: keep tests out of the real one.
        .env("HARNESS_STATE_DIR", self.path("state"))
        .env("HARNESS_CLAUDE_VERSIONS", self.path("versions"));
    }

    /// An initialised workspace whose claude is the scripted flow fake and whose e2e check is `e2e`.
    fn flow(e2e: &str) -> Self {
        let mut env = Self::new();
        env.bin = "fake-flow";
        env.init_plain();
        let cfg = env.workspace().join(".harness/harness.toml");
        let text = std::fs::read_to_string(&cfg).unwrap();
        let text = text.replace("npx playwright test --list", "true");
        std::fs::write(&cfg, text.replace("npx playwright test", e2e)).unwrap();
        // The older flow tests drive the per-task red team and the approval gate: that is `full`.
        let wfs = env.workspace().join(".harness/workflows");
        std::fs::copy(wfs.join("full.toml"), wfs.join("standard.toml")).unwrap();
        env
    }

    /// Like `flow`, but with the shipped tiers untouched (quick, standard, full).
    fn tiers(e2e: &str) -> Self {
        let mut env = Self::new();
        env.bin = "fake-flow";
        env.init_plain();
        let cfg = env.workspace().join(".harness/harness.toml");
        let text = std::fs::read_to_string(&cfg).unwrap();
        let text = text.replace("npx playwright test --list", "true");
        std::fs::write(&cfg, text.replace("npx playwright test", e2e)).unwrap();
        env
    }

    /// A git repository in the workspace with one commit; returns its HEAD.
    fn git_init(&self) -> String {
        let ws = self.workspace();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .args(["-c", "user.email=t@t", "-c", "user.name=t"])
                .args(args)
                .current_dir(&ws)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git(&["init", "-q"]);
        git(&["commit", "-q", "--allow-empty", "-m", "base"]);
        git(&["rev-parse", "HEAD"])
    }

    /// Set `key` under `[checks]` in the workspace's harness.toml (replacing the default).
    fn set_check(&self, key: &str, value: &str) {
        let cfg = self.workspace().join(".harness/harness.toml");
        let text = std::fs::read_to_string(&cfg).unwrap();
        let mut out = Vec::new();
        for line in text.lines() {
            if line.starts_with(&format!("{key} ")) || line.starts_with(&format!("{key}=")) {
                continue;
            }
            out.push(line.to_string());
            if line.trim() == "[checks]" {
                out.push(format!("{key} = {}", serde_json::to_string(value).unwrap()));
            }
        }
        std::fs::write(&cfg, out.join("\n") + "\n").unwrap();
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
        let dir = self.path("cache/harness");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("cli-fingerprints.jsonl"),
            "{\"label\":\"Claude Code\",\"cli_version\":\"9.9.9\",\"model\":\"seed\",\"input_total\":1,\"ts\":\"t\"}\n",
        )
        .unwrap();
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

    /// Start `harness chat` with piped stdin and a line channel over stdout.
    fn chat(&self, args: &[&str]) -> Chat {
        self.chat_with(args, &[])
    }

    fn chat_with(&self, args: &[&str], envs: &[(&str, &str)]) -> Chat {
        let mut cmd = harness_cmd();
        cmd.arg("chat")
            .args(args)
            .current_dir(self.workspace())
            .env("HARNESS_CLAUDE_BIN", self.path(self.bin))
            .env("HARNESS_TEST_DIR", self.path("t"))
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

    /// Make call `n` answer in several assistant messages, one per line of `lines`.
    fn msgs(&self, n: u32, lines: &[&str]) {
        std::fs::write(self.path(&format!("t/msgs.{n}")), lines.join("\n") + "\n").unwrap();
    }

    fn file(&self, name: &str, text: &str) {
        std::fs::write(self.path(&format!("t/{name}")), format!("{text}\n")).unwrap();
    }

    fn reply(&self, n: u32, text: &str) {
        std::fs::write(self.path(&format!("t/reply.{n}")), text).unwrap();
    }

    fn hook(&self, n: u32, script: &str) {
        std::fs::write(self.path(&format!("t/hook.{n}")), script).unwrap();
    }

    /// What the Nth fake pi call runs (`pihook.N`).
    fn hook_pi(&self, n: u32, script: &str) {
        std::fs::write(self.path(&format!("t/pihook.{n}")), script).unwrap();
    }

    fn calls(&self) -> usize {
        std::fs::read_to_string(self.path("t/n")).map_or(0, |n| n.trim().parse().unwrap())
    }

    /// The argv of the Nth fake call.
    fn call(&self, n: u32) -> Vec<String> {
        let raw = std::fs::read_to_string(self.path(&format!("t/argv.{n}"))).unwrap();
        let mut parts: Vec<String> = raw.split('\0').map(String::from).collect();
        parts.pop();
        parts
    }

    /// The argv logged in `file` (relative to the temp dir) by a fake.
    fn call_at(&self, file: &str) -> Vec<String> {
        let raw = std::fs::read_to_string(self.path(file)).unwrap();
        let mut parts: Vec<String> = raw.split('\0').map(String::from).collect();
        parts.pop();
        parts
    }

    fn task_state(&self, id: &str) -> String {
        let out = self.ok(&["task", "list"]);
        out.lines()
            .find(|l| l.starts_with(id))
            .and_then(|l| l.split('\t').nth(1))
            .unwrap_or("missing")
            .to_string()
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// Make the workspace path go through a symlink, as macOS temp dirs do (/var is a link to
    /// /private/var): the harness sees the resolved path, the test keeps using the link.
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

    fn harness(&self, args: &[&str]) -> Output {
        let mut fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../harness-core/tests/fixtures/read_turn.jsonl");
        if let Ok(name) = std::fs::read_to_string(self.path("t/fixture")) {
            fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../harness-core/tests/fixtures")
                .join(name.trim());
        }
        let mut cmd = harness_cmd();
        cmd.args(args)
            .current_dir(self.workspace())
            .env("HARNESS_CLAUDE_BIN", self.path(self.bin))
            .env("HARNESS_PI_BIN", self.path("fake-pi"))
            .env("HARNESS_TEST_DIR", self.path("t"))
            .env("HARNESS_TEST_ARGV", self.path("argv"))
            .env("HARNESS_TEST_FIXTURE", fixture);
        self.isolate(&mut cmd);
        cmd.output().unwrap()
    }

    /// `harness init` without the default subagents, for tests about everything else: the
    /// workspace then offers none, as before they existed.
    fn init_plain(&self) {
        self.init_defaults();
        // The older tests predate auto mode: fixed models, as before. `auto_env` and the auto
        // tests switch it back on.
        let h = self.workspace().join(".harness");
        let cfg = h.join("harness.toml");
        let text = std::fs::read_to_string(&cfg).unwrap();
        std::fs::write(
            &cfg,
            text.replacen("model = \"auto\"", "model = \"sonnet\"", 1),
        )
        .unwrap();
        for n in [
            "planner",
            "tdd-red",
            "implementer",
            "red-team",
            "milestone-red-team",
        ] {
            let f = h.join(format!("agents/{n}.md"));
            let text = std::fs::read_to_string(&f).unwrap();
            std::fs::write(&f, text.replacen("model: auto", "model: sonnet", 1)).unwrap();
        }
    }

    /// `harness init` as shipped, minus the two default subagents.
    fn init_defaults(&self) {
        self.ok(&["init"]);
        self.no_sandbox_needed();
        for n in ["worker", "explorer"] {
            std::fs::remove_file(self.workspace().join(format!(".harness/agents/{n}.md"))).unwrap();
        }
    }

    /// These tests are about the harness, not the sandbox: a host without bubblewrap must not
    /// refuse their fake gates. The sandbox's own behaviour has its own tests.
    fn no_sandbox_needed(&self) {
        let cfg = self.workspace().join(".harness/harness.toml");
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

    fn ok(&self, args: &[&str]) -> String {
        let out = self.harness(args);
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
    let log = std::fs::read_to_string(ws.join(".harness/runs/dispatches.jsonl")).unwrap();
    assert_eq!(log.lines().count(), 1);
    let rec: serde_json::Value = serde_json::from_str(log.trim()).unwrap();
    assert_eq!(rec["tool_counts"]["Read"], 1);
    assert_eq!(rec["num_turns"], 2);
    let transcript =
        ws.join(".harness/runs/transcripts/86be7a81-fcf7-4666-8abb-75b53ebba21a.jsonl");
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
    let log = env.ws_file(".harness/runs/dispatches.jsonl");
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
    let log = env.ws_file(".harness/runs/dispatches.jsonl");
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
    assert!(allow.contains("Bash(harness ctx load:*)"), "{doctor}");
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
    // An unrelated process the harness did not start must survive.
    let mut bystander = Command::new("sleep").arg("600").spawn().unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../harness-core/tests/fixtures/read_turn.jsonl");
    let mut cmd = harness_cmd();
    cmd.args(["ask", "go"])
        .current_dir(env.workspace())
        .env("HARNESS_CLAUDE_BIN", env.path(env.bin))
        .env("HARNESS_TEST_DIR", env.path("t"))
        .env("HARNESS_TEST_FIXTURE", fixture)
        .env("HARNESS_KILL_GRACE_MS", grace_ms);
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
    assert!(alive, "a process the harness did not start was killed");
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
        env.ws_file(".harness/runs/dispatches.jsonl")
            .lines()
            .count(),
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
        let mut cmd = harness_cmd();
        cmd.args(args)
            .current_dir(env.workspace())
            .env_clear()
            .env("PATH", "/nonexistent")
            .env("HOME", &home)
            .env("XDG_CACHE_HOME", env.path("cache"))
            .env(
                "HARNESS_CATALOGUE_URL",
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
    assert!(argv[at("--system-prompt") + 1].contains("<cwd>"));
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

#[test]
fn task_commands_keep_markdown_files_with_history() {
    let env = Env::new();
    env.init_plain();
    env.ok(&[
        "task",
        "add",
        "Add a login: form",
        "--body",
        "User can sign in.",
    ]);
    env.ok(&["task", "add", "Second"]);
    let file = env
        .workspace()
        .join(".harness/tasks/0001-add-a-login-form.md");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("id: 0001\ntitle: Add a login: form\nstate: todo\nworkflow: standard"));
    assert!(text.contains("User can sign in."));

    env.ok(&["task", "move", "1", "red", "--note", "go"]);
    assert!(
        env.harness(&["task", "move", "1", "nonsense"])
            .status
            .code()
            != Some(0)
    );
    let shown = env.ok(&["task", "show", "0001"]);
    assert!(shown.contains("state: red"), "{shown}");
    assert!(shown.contains("## History"), "{shown}");
    assert!(shown.contains("todo -> red: go"), "{shown}");

    assert_eq!(env.ok(&["task", "list"]).lines().count(), 2);
    assert_eq!(
        env.ok(&["task", "list", "--state", "red"]).lines().count(),
        1
    );
    env.ok(&["task", "rm", "2"]);
    assert_eq!(env.ok(&["task", "list"]).lines().count(), 1);
}

#[test]
fn init_writes_default_workflow_agents_and_e2e_check() {
    let env = Env::new();
    env.init_plain();
    let h = env.workspace().join(".harness");
    assert!(std::fs::read_to_string(h.join("harness.toml"))
        .unwrap()
        .contains("e2e = \"npx playwright test\""));
    assert!(std::fs::read_to_string(h.join("workflows/tdd.toml"))
        .unwrap()
        .contains("{{checks.e2e}}"));
    for name in [
        "planner",
        "tdd-red",
        "implementer",
        "red-team",
        "council-economist",
        "council-skeptic",
        "council-chair",
    ] {
        let text = std::fs::read_to_string(h.join(format!("agents/{name}.md"))).unwrap();
        let body = text.split("---\n").nth(2).unwrap().trim();
        assert!(
            body.lines().count() <= if name == "planner" { 12 } else { 8 },
            "{name} is too long"
        );
        let last = if ["tdd-red", "implementer", "red-team"].contains(&name) {
            assert!(body.contains("Block only when a requirement is too ambiguous to test."));
            "End your reply with one line: SIGNAL: done|changes_needed|blocked <short note; list assumptions you made>"
        } else if name == "planner" {
            "End your reply with one line: SIGNAL: done|changes_needed|blocked <short note>"
        } else {
            // Council members only reply; nothing reads a signal from them.
            assert!(!body.contains("SIGNAL"), "{name}");
            continue;
        };
        assert!(body.ends_with(last), "{name}");
    }
    // Workflow roles are not offered to Claude as subagents.
    assert!(env.ok(&["doctor"]).contains("agents: none"));
    env.ok(&["ask", "hi"]);
    assert!(!env.argv().contains(&"--agents".to_string()));
}

#[test]
fn tdd_flow_runs_red_green_redteam_then_waits_for_approval() {
    let env = Env::flow("test -f built");
    env.ok(&["task", "add", "Login", "--body", "User can sign in."]);
    env.hook(2, "touch built");
    let out = env.ok(&["flow", "run", "1"]);
    assert!(out.contains("waiting for approval"), "{out}");
    assert_eq!(env.task_state("0001"), "approve");
    assert_eq!(env.calls(), 3);

    let red = env.call(1);
    assert_eq!(flag_of(&red, "--model"), "sonnet");
    assert_eq!(flag_of(&red, "--tools"), "Read,Edit,Write,Bash");
    let p = prompt_of(&red);
    assert!(p.contains("smallest failing end-to-end test"), "{p}");
    assert!(p.contains("Task 0001: Login"), "{p}");
    assert!(p.contains("User can sign in."), "{p}");
    assert!(p.contains("State: red"), "{p}");
    assert!(!red.contains(&"--resume".to_string()));

    let log =
        std::fs::read_to_string(env.workspace().join(".harness/runs/dispatches.jsonl")).unwrap();
    let recs: Vec<serde_json::Value> = log
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let tags: Vec<String> = recs
        .iter()
        .map(|r| format!("{}/{}/{}", r["task"], r["state"], r["agent"]))
        .collect();
    assert_eq!(
        tags,
        [
            "\"0001\"/\"red\"/\"tdd-red\"",
            "\"0001\"/\"green\"/\"implementer\"",
            "\"0001\"/\"redteam\"/\"red-team\""
        ]
    );
    assert!(env
        .workspace()
        .join(".harness/runs/checks/0001-red-1.log")
        .exists());

    env.ok(&["task", "approve", "1"]);
    assert_eq!(env.task_state("0001"), "done");
    let shown = env.ok(&["task", "show", "1"]);
    assert!(shown.contains("approve -> done"), "{shown}");
    assert!(shown.contains("todo -> red"), "{shown}");
}

#[test]
fn failed_check_retries_the_same_session_with_exit_code_log_and_tail() {
    let env = Env::flow("test -f built || { seq 1 60; echo boom; exit 3; }");
    env.ok(&["task", "add", "Login"]);
    env.hook(3, "touch built");
    env.ok(&["flow", "run", "1"]);
    // red (fails as expected), green (check fails), green again (passes), redteam
    assert_eq!(env.calls(), 4);
    let retry = env.call(3);
    assert_eq!(flag_of(&retry, "--resume"), "sess-2");
    let p = prompt_of(&retry);
    assert!(p.contains("exited 3"), "{p}");
    assert!(p.contains(".harness/runs/checks/0001-green-1.log"), "{p}");
    assert!(p.contains("boom"), "{p}");
    assert!(!p.contains("\n21\n"), "only the last 40 lines: {p}");
    assert!(p.contains("\n22\n"), "{p}");
    let log = std::fs::read_to_string(
        env.workspace()
            .join(".harness/runs/checks/0001-green-1.log"),
    )
    .unwrap();
    assert!(log.starts_with("1\n2\n"));
    assert_eq!(env.task_state("0001"), "approve");
}

#[test]
fn redteam_fail_goes_back_to_green_with_its_note_then_blocks_at_max_attempts() {
    let env = Env::flow("test -f built");
    env.ok(&["task", "add", "Login"]);
    env.hook(2, "touch built");
    env.reply(3, "found it\\nSIGNAL: changes_needed empty name crashes");
    env.reply(5, "SIGNAL: changes_needed still crashes");
    let out = env.ok(&["flow", "run", "1"]);
    // red, green, redteam(fail) -> green, redteam(fail again) -> blocked
    assert_eq!(env.calls(), 5, "{out}");
    let back = env.call(4);
    assert!(prompt_of(&back).contains("empty name crashes"));
    assert!(prompt_of(&back).contains("State: green"));
    assert_eq!(flag_of(&back, "--resume"), "sess-2");
    assert_eq!(env.task_state("0001"), "blocked");
    assert!(out.contains("blocked"), "{out}");
}

#[test]
fn a_fail_signal_from_a_step_with_a_check_does_not_decide_the_check_does() {
    // The benchmark bug: red wrote a correctly failing test and said "fail"; the check (expect
    // fail) must still run and pass the step.
    for word in ["fail", "changes_needed", "done", "pass"] {
        let env = Env::flow("test -f built");
        env.ok(&["task", "add", "Login"]);
        env.reply(
            1,
            &format!("SIGNAL: {word} server.js missing; e2e test cannot start the server"),
        );
        env.hook(2, "touch built");
        let out = env.ok(&["flow", "run", "1"]);
        assert!(out.contains("waiting for approval"), "{word}: {out}");
        assert_eq!(env.task_state("0001"), "approve", "{word}");
        assert_eq!(env.calls(), 3, "{word}");
    }
}

#[test]
fn a_done_signal_does_not_beat_a_check_that_disagrees() {
    let env = Env::flow("true"); // red expects a failure, the check passes
    env.ok(&["task", "add", "Login"]);
    env.reply(1, "SIGNAL: done the test exists");
    env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "blocked");
}

#[test]
fn a_blocked_task_needs_you_and_run_all_goes_on_with_the_rest() {
    let env = Env::flow("test -f built");
    env.ok(&["task", "add", "One"]);
    env.ok(&["task", "add", "Two"]);
    env.reply(1, "I forgot the signal");
    env.hook(3, "touch built");
    let out = env.ok(&["flow", "run", "--all"]);
    assert_eq!(env.task_state("0001"), "blocked");
    // Two ran: red, green, red team, then the human gate.
    assert_eq!(env.task_state("0002"), "approve", "{out}");
    assert_eq!(env.calls(), 4, "{out}");
    assert!(out.contains("task 1 needs you"), "{out}");
    // Running the blocked task again explains how to unblock it.
    assert!(env.harness(&["flow", "run", "1"]).status.code() != Some(0));
}

#[test]
fn run_all_stops_when_every_remaining_task_is_blocked() {
    let env = Env::flow("true");
    env.ok(&["task", "add", "One"]);
    env.reply(1, "I forgot the signal");
    let out = env.ok(&["flow", "run", "--all"]);
    assert_eq!(env.task_state("0001"), "blocked");
    assert_eq!(env.calls(), 1, "{out}");
    assert!(out.contains("task 1 needs you"), "{out}");
    let again = env.ok(&["flow", "run", "--all"]);
    assert_eq!(env.calls(), 1, "{again}");
    assert!(again.contains("task 1 is blocked"), "{again}");
    assert!(again.contains("nothing left to run"), "{again}");
}

#[test]
fn run_all_runs_tasks_in_id_order_and_stops_at_the_human_gate() {
    let env = Env::flow("test -f built");
    env.ok(&["task", "add", "One"]);
    env.ok(&["task", "add", "Two"]);
    env.hook(2, "touch built");
    let out = env.ok(&["flow", "run", "--all"]);
    assert_eq!(env.task_state("0001"), "approve");
    assert_eq!(env.task_state("0002"), "todo");
    assert!(out.contains("waiting for approval"), "{out}");
    assert_eq!(env.calls(), 3);
    env.ok(&["task", "reject", "1", "--note", "wrong colour"]);
    assert_eq!(env.task_state("0001"), "green");
    assert!(env
        .ok(&["task", "show", "1"])
        .contains("approve -> green: wrong colour"));
}

#[test]
fn command_states_run_only_the_check_and_time_out() {
    let env = Env::flow("true");
    let wf = env.workspace().join(".harness/workflows/cmd.toml");
    std::fs::write(
        &wf,
        "name='cmd'\n[[state]]\nid='slow'\nkind='command'\ncheck='exec sleep 5'\ntimeout=1\nmax_attempts=1\n",
    )
    .unwrap();
    env.ok(&["task", "add", "Slow", "--workflow", "cmd"]);
    let out = env.ok(&["flow", "run", "1"]);
    assert_eq!(env.calls(), 0);
    assert_eq!(env.task_state("0001"), "blocked");
    assert!(out.contains("blocked"), "{out}");

    std::fs::write(
        &wf,
        "name='cmd'\n[[state]]\nid='ok'\nkind='command'\ncheck='echo hi'\n",
    )
    .unwrap();
    env.ok(&["task", "move", "1", "todo"]);
    env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "done");
}

#[test]
fn invalid_workflows_are_rejected_before_anything_runs() {
    let env = Env::flow("true");
    let wf = env.workspace().join(".harness/workflows/bad.toml");
    std::fs::write(
        &wf,
        "name='bad'\n[[state]]\nid='a'\nkind='agent'\nagent='planner'\non_fail='b'\n[[state]]\nid='b'\nkind='human'\n",
    )
    .unwrap();
    env.ok(&["task", "add", "X", "--workflow", "bad"]);
    let out = env.harness(&["flow", "run", "1"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("on_fail"));
    assert_eq!(env.calls(), 0);
}

#[test]
fn plan_lets_the_planner_add_tasks_through_the_harness_binary() {
    let env = Env::flow("true");
    env.hook(
        1,
        "harness task add \"Sign in\" --body \"User can sign in.\"",
    );
    let out = env.ok(&["plan", "build a login"]);
    let argv = env.call(1);
    assert_eq!(flag_of(&argv, "--tools"), "Read,Bash");
    assert!(argv.contains(&"Bash(harness task add:*)".to_string()));
    assert!(prompt_of(&argv).contains("build a login"));
    assert!(out.contains("Sign in"), "{out}");
    assert_eq!(env.task_state("0001"), "todo");
}

#[test]
fn the_brief_is_saved_at_plan_time_and_every_task_prompt_points_to_it() {
    let env = Env::flow("true");
    // Before any plan there is no brief, so a hand-made task's prompt has no brief line.
    env.ok(&["task", "add", "Hand made"]);
    env.ok(&["flow", "run", "1"]);
    assert!(!env.read("t/stdin.1").contains("Brief:"));

    let brief = "Use the vendored /vendor/editor.js for the editor; fetch nothing.";
    env.hook(
        env.calls() as u32 + 1,
        "harness task add \"Editor\" --body \"Editor opens a file.\nConstraints:\n- load /vendor/editor.js (vendored), no network\"",
    );
    env.ok(&["plan", brief]);
    let saved = std::fs::read_to_string(env.workspace().join(".harness/brief.md")).unwrap();
    assert!(saved.contains("/vendor/editor.js"), "{saved}");
    // The plan again with the same request does not repeat it; a new request is added below.
    env.ok(&["plan", "Also add a help overlay."]);
    let saved = std::fs::read_to_string(env.workspace().join(".harness/brief.md")).unwrap();
    assert_eq!(saved.matches("vendored").count(), 1, "{saved}");
    assert!(saved.contains("help overlay"), "{saved}");

    let n = env.calls();
    env.ok(&["flow", "run", "2"]);
    let prompt = env.read(&format!("t/stdin.{}", n + 1));
    assert!(prompt.contains("Brief: .harness/brief.md"), "{prompt}");
    assert!(
        prompt.contains("- load /vendor/editor.js (vendored)"),
        "{prompt}"
    );
    // The brief is referenced, never copied into the prompt.
    assert!(!prompt.contains("fetch nothing"), "{prompt}");
}

#[test]
fn retro_writes_evidence_and_a_chair_report() {
    let env = Env::flow("true");
    env.ok(&["ask", "hello"]);
    env.reply(2, "cut the intro\\nSIGNAL: pass e");
    env.reply(3, "keep the intro\\nSIGNAL: pass s");
    env.reply(4, "1. cut the intro, saves 100 tokens\\nSIGNAL: pass done");
    let out = env.ok(&["retro"]);
    assert_eq!(env.calls(), 4);
    assert_eq!(flag_of(&env.call(2), "--model"), "sonnet");
    assert_eq!(flag_of(&env.call(3), "--model"), "opus");
    assert_eq!(flag_of(&env.call(2), "--tools"), "Read,Bash");
    // Every council call carries its role text, and the skeptic sees the economist's reply.
    assert!(prompt_of(&env.call(2)).contains("Find where the tokens and cost went"));
    let skeptic = prompt_of(&env.call(3)).to_string();
    assert!(skeptic.contains("Challenge each proposal"), "{skeptic}");
    assert!(skeptic.contains("cut the intro"), "{skeptic}");
    let chair = env.call(4);
    assert!(prompt_of(&chair).contains("Merge the members' replies"));
    assert!(prompt_of(&chair).contains("cut the intro"));
    assert!(prompt_of(&chair).contains("keep the intro"));
    assert!(prompt_of(&chair).contains("-evidence.md"));

    let retros = env.workspace().join(".harness/retros");
    let files: Vec<String> = std::fs::read_dir(&retros)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(files.len(), 2, "{files:?} {out}");
    let evidence = std::fs::read_to_string(
        retros.join(files.iter().find(|f| f.contains("evidence")).unwrap()),
    )
    .unwrap();
    assert!(evidence.contains("## By model"), "{evidence}");
    assert!(evidence.contains("sess-1.jsonl"), "{evidence}");
    let report = std::fs::read_to_string(
        retros.join(files.iter().find(|f| !f.contains("evidence")).unwrap()),
    )
    .unwrap();
    assert!(
        report.starts_with("1. cut the intro, saves 100 tokens"),
        "{report}"
    );
    assert!(report.contains("### skeptic (opus)"), "{report}");
}

fn dispatch_records(env: &Env) -> Vec<serde_json::Value> {
    env.ws_file(".harness/runs/dispatches.jsonl")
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
        .join(".harness/runs/transcripts/live-1.jsonl")
        .exists());
    let argv = env.read("t/argv.1");
    assert!(argv.contains("--input-format\0stream-json"), "{argv:?}");
    assert!(!argv.contains("bypass"));
    assert_eq!(env.read("t/automem.1").trim(), "1");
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
    let mut chat = env.chat_with(&[], &[("HARNESS_KILL_GRACE_MS", "1")]);
    chat.send("one");
    chat.wait_for("session live-1");
    chat.send("two");
    chat.wait_for("echo two");
    chat.finish();
    assert_eq!(env.read("t/order.log").lines().count(), 4);
    assert_eq!(env.read("t/starts").trim().lines().count(), 1);
}

#[test]
fn chat_interrupt_restarts_with_resume() {
    let env = Env::live();
    let mut chat = env.chat(&[]);
    chat.send("slow");
    chat.wait_for("[Bash]");
    chat.send("/interrupt");
    chat.wait_for("[interrupted]");
    chat.send("after");
    chat.wait_for("echo after");
    chat.finish();
    assert_eq!(env.read("t/starts").trim(), "2");
    let argv: Vec<String> = env.read("t/argv.2").split('\0').map(String::from).collect();
    let at = argv
        .iter()
        .position(|a| a == "--resume")
        .expect("no --resume");
    assert_eq!(argv[at + 1], "live-1");
    // The interrupted turn never produced a result.
    assert_eq!(dispatch_records(&env).len(), 1);
}

#[test]
fn chat_remember_is_not_sent_to_the_model() {
    let env = Env::live();
    let mut chat = env.chat(&[]);
    chat.send("/remember tabs, not spaces");
    chat.wait_for("remembered");
    chat.finish();
    assert_eq!(env.ws_file(".harness/memory.md"), "- tabs, not spaces\n");
    assert_eq!(env.read("t/order.log"), "");
}

#[test]
fn memory_is_written_only_on_request_and_reaches_the_prompt() {
    let env = Env::new();
    env.init_plain();
    env.ok(&["ask", "hi"]);
    let argv = env.argv();
    assert!(!flag_of(&argv, "--system-prompt").contains("<memory>"));
    assert_eq!(env.read("argv.env").trim(), "auto_memory=1");
    assert!(!env.workspace().join(".harness/memory.md").exists());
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
    let sys = flag_of(&argv, "--system-prompt");
    assert!(
        sys.contains("<memory>\n- use tabs\n- ship on fridays\n</memory>\n"),
        "{sys}"
    );

    env.ok(&["forget", "1"]);
    assert_eq!(env.ok(&["memory"]), "- ship on fridays\n");
    assert!(!env.harness(&["forget", "9"]).status.success());
    env.ok(&["forget", "1"]);
    env.ok(&["ask", "hi"]);
    assert!(!flag_of(&env.argv(), "--system-prompt").contains("<memory>"));
}

fn set_config(env: &Env, extra: &str) {
    let cfg = env.workspace().join(".harness/harness.toml");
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
    let out = env.harness(&["ask", "hi"]);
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
    let out = env.harness(&["ask", "hi"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("nope"));
}

#[test]
fn jsonl_adapter_is_reserved_and_warns_about_missing_capabilities() {
    let env = Env::new();
    env.init_plain();
    env.ok(&["agent", "new", "reviewer", "--description", "d"]);
    set_config(
        &env,
        "backend = \"mine\"\n[backends.mine]\nkind = \"jsonl-adapter\"\ncommand = [\"my-adapter\", \"--json\"]\n",
    );
    let doctor = env.ok(&["doctor"]);
    assert!(doctor.contains("backend: mine (jsonl-adapter)"), "{doctor}");
    assert!(
        doctor.contains("warning") && doctor.contains("subagents"),
        "{doctor}"
    );
    let out = env.harness(&["ask", "hi"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("not implemented yet"), "{err}");
}

#[test]
fn agent_frontmatter_picks_the_backend() {
    let env = Env::new();
    env.init_plain();
    env.ok(&["agent", "new", "alt", "--description", "d"]);
    let path = env.workspace().join(".harness/agents/alt.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replacen("---\n", "---\nbackend: gone\n", 1)).unwrap();
    env.ok(&["task", "add", "t"]);
    // A workflow role naming an unconfigured backend must fail loudly, not fall back.
    std::fs::write(
        env.workspace().join(".harness/workflows/alt.toml"),
        "name = \"alt\"\n[[state]]\nid = \"go\"\nkind = \"agent\"\nagent = \"alt\"\n",
    )
    .unwrap();
    env.ok(&["task", "add", "u", "--workflow", "alt"]);
    let out = env.harness(&["flow", "run", "2"]);
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(all.contains("gone"), "{all}");
}

// ---- extensions (phase 4) ----

/// Write an extension and trust it (as the user would with `harness ext trust`).
fn write_ext(env: &Env, name: &str, src: &str) {
    write_ext_untrusted(env, name, src);
    env.ok(&["ext", "trust"]);
}

fn write_ext_untrusted(env: &Env, name: &str, src: &str) {
    let dir = env.workspace().join(".harness/extensions");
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
    assert!(env.workspace().join(".harness/extensions/demo.js").exists());
    assert!(!env.harness(&["ext", "new", "demo"]).status.success());
    // A new extension is code the user has not reviewed yet: it loads only once trusted.
    assert!(env.ok(&["ext", "list"]).contains("not trusted"));
    env.ok(&["ext", "trust"]);
    let list = env.ok(&["ext", "list"]);
    assert!(list.starts_with("demo.js\tok\t"), "{list}");
    for what in [
        "tool:demo_hello",
        "command:demo",
        "step:demo-step",
        "status",
        "on:before_turn",
        "on:event",
        "on:after_turn",
        "on:pre_tool",
        "on:transition",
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
    let out = env.harness(&["ask", "hi"]);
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
    let out = env.harness(&["ext", "status"]);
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
    let out = env.harness(&["ext", "status"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("b-mem.js: out of memory"),
        "{}",
        stderr(&out)
    );

    std::fs::remove_file(env.workspace().join(".harness/extensions/b-mem.js")).unwrap();
    write_ext(
        &env,
        "a-loop.js",
        "export default (h) => h.status(() => { for (;;) {} });",
    );
    let out = env.harness(&["ext", "status"]);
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
    assert_eq!(
        argv[argv.iter().position(|a| a == "-p").unwrap() + 1],
        "hello [extra]"
    );
    assert_eq!(arg_after(&argv, "--model"), "opus");
    assert_eq!(arg_after(&argv, "--tools"), "Read,Edit,Write");
}

#[test]
fn before_turn_applies_to_workflow_dispatches_and_a_throwing_handler_is_ignored() {
    let env = Env::flow("true");
    write_ext(
        &env,
        "a-bad.js",
        "export default (h) => h.on('before_turn', () => { throw new Error('nope'); });",
    );
    write_ext(
        &env,
        "b-ok.js",
        "export default (h) => h.on('before_turn', (t) => { t.prompt += ' FLOWHOOK'; });",
    );
    env.ok(&["task", "add", "t"]);
    let out = env.harness(&["flow", "run", "1"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stderr(&out).contains("a-bad.js: nope"), "{}", stderr(&out));
    let argv = env.call(1);
    assert!(argv.iter().any(|a| a.contains("FLOWHOOK")), "{argv:?}");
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
fn transition_handlers_see_every_workflow_move() {
    let env = Env::flow("true");
    write_ext(
        &env,
        "tr.js",
        r#"export default (h) => h.on("transition", (task, from, to) => {
  let log = "";
  try { log = h.read("transitions.log"); } catch (e) {}
  h.write("transitions.log", log + task.id + ":" + from + ">" + to + "\n");
});"#,
    );
    env.ok(&["task", "add", "t"]);
    env.ok(&["task", "move", "1", "blocked"]);
    env.ok(&["task", "move", "1", "todo"]);
    env.ok(&["flow", "run", "1"]);
    let log = env.ws_file("transitions.log");
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines[0], "1:todo>blocked", "{log}");
    assert_eq!(lines[1], "1:blocked>todo", "{log}");
    assert_eq!(lines[2], "1:todo>red", "{log}");
    assert_eq!(lines[3], "1:red>blocked", "{log}"); // the fake's check passes where red wants a failure
}

#[test]
fn extension_step_kinds_run_in_workflows_and_unknown_kinds_still_fail() {
    let env = Env::new();
    env.init_plain();
    std::fs::write(
        env.workspace().join(".harness/workflows/lint.toml"),
        "name = \"lint\"\n[[state]]\nid = \"first\"\nkind = \"lintish\"\n[[state]]\nid = \"second\"\nkind = \"lintish\"\n",
    )
    .unwrap();
    env.ok(&["task", "add", "t", "--workflow", "lint"]);
    // Nobody registered "lintish": the workflow is rejected.
    let out = env.harness(&["flow", "run", "1"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("lintish"), "{}", stderr(&out));

    write_ext(
        &env,
        "lint.js",
        r#"export default (h) => h.step({kind: "lintish", run: (task, ctx) => {
  ctx.write("step.log", "ran " + task.title);
  return ctx.exec("true", []).code === 0 ? "pass" : "fail";
}});"#,
    );
    let out = env.ok(&["flow", "run", "1"]);
    assert!(out.contains("second passed"), "{out}");
    assert_eq!(env.task_state("0001"), "done");
    assert_eq!(env.ws_file("step.log"), "ran t");
}

#[test]
fn extension_step_results_fail_and_block_tasks() {
    let env = Env::new();
    env.init_plain();
    std::fs::write(
        env.workspace().join(".harness/workflows/s.toml"),
        "name = \"s\"\n[[state]]\nid = \"go\"\nkind = \"flaky\"\nmax_attempts = 2\n",
    )
    .unwrap();
    write_ext(
        &env,
        "s.js",
        "export default (h) => h.step({kind: 'flaky', run: () => 'fail'});",
    );
    env.ok(&["task", "add", "t", "--workflow", "s"]);
    let out = env.ok(&["flow", "run", "1"]);
    assert!(out.contains("failed 2 times"), "{out}");
    assert_eq!(env.task_state("0001"), "blocked");

    write_ext(
        &env,
        "s.js",
        "export default (h) => h.step({kind: 'flaky', run: () => { throw new Error('kaboom'); }});",
    );
    env.ok(&["task", "move", "1", "todo"]);
    let out = env.ok(&["flow", "run", "1"]);
    assert!(out.contains("kaboom"), "{out}");
    assert_eq!(env.task_state("0001"), "blocked");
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
    let mut child = harness_cmd()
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
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "harness");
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
    let before = env.ws_file(".harness/mcp.json");
    write_ext(
        &env,
        "t.js",
        "export default (h) => h.tool({name: 'x', run: () => 'y'});",
    );
    env.ok(&["ask", "hi"]);
    let argv = env.argv();
    let path = arg_after(&argv, "--mcp-config");
    assert!(path.ends_with(".harness/runs/mcp-merged.json"), "{path}");
    let merged: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    // Servers in mcp.json are not attached unless enabled.
    assert!(merged["mcpServers"].get("fs").is_none(), "{merged}");
    let me = &merged["mcpServers"]["harness"];
    assert_eq!(me["args"], serde_json::json!(["mcp-serve"]));
    assert!(me["command"].as_str().unwrap().ends_with("harness"), "{me}");
    assert!(argv.contains(&"mcp__harness".to_string()), "{argv:?}");
    assert_eq!(env.ws_file(".harness/mcp.json"), before);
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
    assert!(cmd.ends_with("harness' hook pre_tool"), "{cmd}");
    assert_eq!(hook["hooks"][0]["type"], "command");
    assert!(argv.contains(&"--setting-sources".to_string()));
    assert!(!argv.iter().any(|a| a.contains("bypass")));
}

fn hook(env: &Env, input: &str) -> (bool, String) {
    let mut child = harness_cmd()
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
    set_config(
        &env,
        "backend = \"mine\"\n[backends.mine]\nkind = \"jsonl-adapter\"\ncommand = [\"x\"]\n",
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

fn system_prompt(env: &Env) -> String {
    flag_of(&env.argv(), "--system-prompt").to_string()
}

fn add_server(env: &Env) {
    env.ok(&["mcp", "add", "fs", "--", "npx", "server"]);
}

#[test]
fn the_default_prompt_lists_design_guides_and_loads_nothing_else() {
    let env = Env::new();
    env.init_plain();
    env.ok(&["ask", "hi"]);
    let sys = system_prompt(&env);
    assert!(
        sys.contains(
            "Load an item with `harness ctx load <name>` when the task needs it.\n- design:ui: "
        ),
        "{sys}"
    );
    assert!(sys.contains("\n- design:markdown: "), "{sys}");
    assert!(sys.contains("\n- design:egui: "), "{sys}");
    assert!(sys.contains("- Never claim something works unless you checked it."));
    assert!(!sys.contains("{{"));
    // The call may load items through Bash.
    assert!(env.argv().contains(&"Bash(harness ctx load:*)".to_string()));
}

#[test]
fn skills_rules_memory_and_servers_are_listed_and_loaded_on_demand() {
    let env = Env::new();
    env.init_plain();
    env.ok(&["skill", "new", "deploy", "--description", "How to deploy"]);
    add_server(&env);
    let ws = env.workspace();
    std::fs::write(ws.join("AGENTS.md"), "x".repeat(2001)).unwrap();
    std::fs::write(ws.join("CLAUDE.md"), "short claude rules").unwrap();
    env.ok(&["remember", "use tabs"]);

    let list = env.ok(&["ctx", "list"]);
    assert!(
        list.starts_with("Load an item with `harness ctx load <name>` when the task needs it.\n"),
        "{list}"
    );
    assert!(list.contains("- skill:deploy: How to deploy\n"), "{list}");
    assert!(list.contains("- rules:AGENTS.md: "), "{list}");
    assert!(list.contains("- mcp:fs: "), "{list}");
    // Small rules and memory stay inline, so they are not in the manifest.
    assert!(
        !list.contains("rules:CLAUDE.md") && !list.contains("- memory:"),
        "{list}"
    );

    env.ok(&["ask", "hi"]);
    let sys = system_prompt(&env);
    assert!(
        sys.contains("<file path=\"CLAUDE.md\">\nshort claude rules\n</file>"),
        "{sys}"
    );
    assert!(sys.contains("<memory>\n- use tabs\n</memory>"), "{sys}");
    assert!(!sys.contains(&"x".repeat(2001)));
    assert!(sys.contains("- rules:AGENTS.md: "), "{sys}");

    assert!(env
        .ok(&["ctx", "load", "skill:deploy"])
        .contains("description: How to deploy"));
    assert_eq!(
        env.ok(&["ctx", "load", "rules:CLAUDE.md"]),
        "short claude rules"
    );
    assert_eq!(env.ok(&["ctx", "load", "memory"]), "- use tabs\n");
    let out = env.harness(&["ctx", "load", "skill:nope"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("skill:deploy"));
}

#[test]
fn a_raised_inline_limit_moves_large_rules_into_the_prompt() {
    let env = Env::new();
    env.init_plain();
    let set = |n: u32| {
        let cfg = env.workspace().join(".harness/harness.toml");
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
fn every_load_is_logged_with_the_session_id() {
    let env = Env::new();
    env.init_plain();
    env.ok(&["ctx", "load", "design:ui"]);
    let log = env.ws_file(".harness/runs/context.jsonl");
    let rec: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    assert_eq!(rec["item"], "design:ui");
    assert_eq!(rec["session_id"], "");
    assert!(rec["bytes"].as_u64().unwrap() > 1000);
    assert!(rec["ts"].as_str().unwrap().ends_with('Z'));

    // A resumed call tells its children which session they run under.
    let env = Env::flow("true");
    env.hook(1, "harness ctx load design:egui > /dev/null");
    env.ok(&["ask", "hi", "--resume", "sess-0"]);
    let log = env.ws_file(".harness/runs/context.jsonl");
    let rec: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    assert_eq!(rec["item"], "design:egui");
    assert_eq!(rec["session_id"], "sess-0");
}

#[test]
fn design_guides_are_built_in_and_a_workspace_file_wins() {
    let env = Env::new();
    env.init_plain();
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

    let dir = env.workspace().join(".harness/design");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("ui.md"), "my own guide\n").unwrap();
    std::fs::write(dir.join("brand.md"), "brand colours\n").unwrap();
    assert_eq!(env.ok(&["ctx", "load", "design:ui"]), "my own guide\n");
    assert_eq!(env.ok(&["ctx", "load", "design:brand"]), "brand colours\n");
    assert!(env.ok(&["ctx", "list"]).contains("- design:brand: "));
}

#[test]
fn no_mcp_server_is_attached_until_the_agent_asks_and_ask_resumes_once() {
    let env = Env::flow("true");
    add_server(&env);
    env.ok(&["mcp", "add-http", "web", "https://x.test/mcp"]);
    env.file("honor-sid", "on");
    // The agent loads the server through Bash during its first turn.
    env.hook(1, "harness ctx load mcp:fs > \"$HARNESS_TEST_DIR/answer\"");
    env.ok(&["ask", "hi"]);
    assert_eq!(env.calls(), 2);
    assert!(!env.call(1).contains(&"--mcp-config".to_string()));
    assert_eq!(
        env.read("t/answer"),
        "mcp:fs will be enabled; end your turn and you will be resumed with it.\n"
    );
    let second = env.call(2);
    assert_eq!(
        flag_of(&second, "--resume"),
        flag_of(&env.call(1), "--session-id")
    );
    assert_eq!(prompt_of(&second), "mcp:fs is now enabled; continue.");
    let cfg: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(flag_of(&second, "--mcp-config")).unwrap())
            .unwrap();
    let servers = cfg["mcpServers"].as_object().unwrap();
    assert_eq!(servers.keys().collect::<Vec<_>>(), ["fs"]);
    assert!(env
        .ws_file(".harness/runs/context.jsonl")
        .contains("mcp:fs"));
    // The request was consumed: the next ask does not resume.
    env.ok(&["ask", "again"]);
    assert_eq!(env.calls(), 3);
}

#[test]
fn asking_for_an_unknown_server_fails_for_the_agent() {
    let env = Env::new();
    env.init_plain();
    let out = env.harness(&["ctx", "load", "mcp:ghost"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("ghost"));
    assert!(!env.workspace().join(".harness/runs/mcp-requests").exists());
}

#[test]
fn workflow_dispatches_resume_with_a_requested_server() {
    let env = Env::flow("true");
    add_server(&env);
    env.file("honor-sid", "on");
    env.hook(1, "harness ctx load mcp:fs > /dev/null");
    env.reply(1, "ok");
    env.ok(&["plan", "do it"]);
    assert_eq!(env.calls(), 2);
    let second = env.call(2);
    assert_eq!(prompt_of(&second), "mcp:fs is now enabled; continue.");
    assert_eq!(
        flag_of(&second, "--resume"),
        flag_of(&env.call(1), "--session-id")
    );
    assert!(flag_of(&second, "--mcp-config").contains("mcp-enabled-fs"));
    assert!(second.contains(&"Bash(harness task add:*)".to_string()));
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
    let mut load = harness_cmd();
    load.args(["ctx", "load", "mcp:fs"])
        .current_dir(env.workspace())
        .env("HARNESS_SESSION", "live-1");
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
    env.ws_file(".harness/harness.toml")
}

fn set_toml(env: &Env, text: &str) {
    std::fs::write(env.workspace().join(".harness/harness.toml"), text).unwrap();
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
fn family_floats_to_the_newest_and_a_full_id_is_passed_as_is() {
    let env = Env::full(CATALOGUE);
    env.ok(&["ask", "hi"]);
    assert_eq!(model_arg(&env), "claude-sonnet-9-1");
    env.ok(&["ask", "hi", "--model", "haiku"]);
    assert_eq!(model_arg(&env), "claude-haiku-9-1");
    // A family the catalogue lacks goes to the CLI as written (it accepts aliases).
    env.ok(&["ask", "hi", "--model", "fable"]);
    assert_eq!(model_arg(&env), "fable");
    // A pinned id is passed untouched, even an old one.
    env.ok(&["ask", "hi", "--model", "claude-haiku-9-0"]);
    assert_eq!(model_arg(&env), "claude-haiku-9-0");
    // A newer release moves the family on its own.
    env.catalogue(&CATALOGUE.replace("\"claude-opus-9-1\": {", "\"claude-sonnet-9-2\": {\"release_date\": \"2026-11-01\", \"cost\": {\"input\": 3.0}}, \"claude-opus-9-1\": {"));
    env.ok(&["ask", "hi"]);
    assert_eq!(model_arg(&env), "claude-sonnet-9-2");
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
    assert!(sonnet.contains("pinned: harness.toml: model"), "{listed}");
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
    assert_eq!(model_arg(&env), "claude-sonnet-9-3");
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
    let scribe = env.ws_file(".harness/agents/scribe.md");
    assert!(scribe.contains("model: claude-haiku-9-1"), "{scribe}");
    assert!(toml_text(&env).contains("model = \"sonnet\""));
    // An agent without a model line gets one.
    env.ok(&["models", "pin", "opus", "--role", "other"]);
    assert!(env
        .ws_file(".harness/agents/other.md")
        .contains("model: claude-opus-9-1"));
    let listed = env.ok(&["models"]);
    assert!(listed.contains("pinned: agents/scribe.md"), "{listed}");
    env.ok(&["models", "unpin", "--role", "scribe"]);
    assert!(env
        .ws_file(".harness/agents/scribe.md")
        .contains("model: haiku"));
    assert!(env
        .ws_file(".harness/agents/other.md")
        .contains("claude-opus-9-1"));
    // Unknown families are refused.
    let out = env.harness(&["models", "pin", "nonesuch"]);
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
    let out = env.harness(&["ask", "hi"]);
    assert!(out.status.success());
    assert!(stderr(&out).contains("claude-sonnet-1-0 is not in the model catalogue"));
    assert_eq!(model_arg(&env), "claude-sonnet-1-0");
}

#[test]
fn a_refused_family_model_retries_once_with_the_next_cheapest_and_is_remembered() {
    let env = Env::full(CATALOGUE);
    std::fs::write(env.path("t/rejected"), "claude-haiku-9-1\n").unwrap();
    let out = env.ok(&["ask", "hi", "--model", "haiku"]);
    assert!(
        out.contains("model claude-haiku-9-1 is not available to this account; retrying once with claude-haiku-9-0"),
        "{out}"
    );
    assert!(out.contains("hello"), "{out}");
    assert_eq!(env.read("t/calls.log").lines().count(), 2);
    // Learned: the next call goes straight to the available one.
    env.ok(&["ask", "hi", "--model", "haiku"]);
    assert_eq!(model_arg(&env), "claude-haiku-9-0");
    assert_eq!(env.read("t/calls.log").lines().count(), 3);
    let listed = env.ok(&["models"]);
    assert!(listed.contains("unavailable: claude-haiku-9-1"), "{listed}");
    let cache = env.read("cache/harness/availability.json");
    assert!(
        cache.contains("claude-haiku-9-0") && cache.contains("\"unavailable\""),
        "{cache}"
    );
}

#[test]
fn a_refused_only_model_of_a_family_moves_up_to_the_next_family_by_price() {
    let env = Env::full(CATALOGUE);
    std::fs::write(env.path("t/rejected"), "claude-sonnet-9-1\n").unwrap();
    let out = env.ok(&["ask", "hi"]);
    assert!(out.contains("retrying once with claude-opus-9-1"), "{out}");
    assert_eq!(model_arg(&env), "claude-opus-9-1");
}

#[test]
fn a_refused_pinned_model_fails_loudly_without_a_substitute() {
    let env = Env::full(CATALOGUE);
    std::fs::write(env.path("t/rejected"), "claude-sonnet-9-1\n").unwrap();
    let out = env.harness(&["ask", "hi", "--model", "claude-sonnet-9-1"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("pinned"), "{}", stderr(&out));
    assert_eq!(env.read("t/calls.log").lines().count(), 1, "no retry");
}

#[test]
fn chat_retries_a_refused_family_model_with_the_fallback_and_resends() {
    let env = Env::live();
    env.catalogue(CATALOGUE);
    std::fs::write(env.path("t/rejected"), "claude-haiku-9-1\n").unwrap();
    let mut chat = env.chat(&["--model", "haiku"]);
    chat.send("hello");
    chat.wait_for("retrying once with claude-haiku-9-0");
    chat.wait_for("echo hello");
    chat.finish();
    assert_eq!(
        env.read("t/models.log").lines().collect::<Vec<_>>(),
        ["claude-haiku-9-1", "claude-haiku-9-0"]
    );
}

#[test]
fn claude_cli_pins_to_an_installed_version_and_doctor_lists_them() {
    let env = Env::full(CATALOGUE);
    let versions = env.path("versions");
    std::fs::create_dir_all(&versions).unwrap();
    for v in ["2.1.9", "2.1.10"] {
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"{v} (Claude Code)\"; exit 0; fi\ntouch \"$HARNESS_TEST_DIR/ran-{v}\"\ncat \"$HARNESS_TEST_FIXTURE\"\n"
        );
        std::fs::write(versions.join(v), script).unwrap();
        make_executable(&versions.join(v));
    }
    set_toml(
        &env,
        &toml_text(&env).replace("cli = \"latest\"", "cli = \"2.1.9\""),
    );
    env.ok(&["ask", "hi"]);
    assert!(env.path("t/ran-2.1.9").exists() && !env.path("t/ran-2.1.10").exists());
    let doctor = env.ok(&["doctor"]);
    assert!(
        doctor.contains("claude versions installed: 2.1.9 (in use), 2.1.10"),
        "{doctor}"
    );
    // A missing version is an error that lists what is installed.
    set_toml(
        &env,
        &toml_text(&env).replace("cli = \"2.1.9\"", "cli = \"2.1.5\""),
    );
    let out = env.harness(&["ask", "hi"]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(
        err.contains("2.1.5") && err.contains("2.1.9, 2.1.10"),
        "{err}"
    );
    // A path works too.
    let path = versions.join("2.1.10");
    set_toml(
        &env,
        &toml_text(&env).replace("cli = \"2.1.5\"", &format!("cli = \"{}\"", path.display())),
    );
    env.ok(&["ask", "hi"]);
    assert!(env.path("t/ran-2.1.10").exists());
}

fn fingerprints(env: &Env) -> Vec<serde_json::Value> {
    env.read("cache/harness/cli-fingerprints.jsonl")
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

#[test]
fn the_probe_skips_a_refused_model_and_marks_it() {
    let env = Env::full(CATALOGUE);
    std::fs::write(env.path("t/rejected"), "claude-haiku-9-1\n").unwrap();
    let out = env.ok(&["fingerprint"]);
    assert!(out.contains("on claude-haiku-9-0"), "{out}");
    assert!(env
        .ok(&["models"])
        .contains("unavailable: claude-haiku-9-1"));
}

// ---- reload ----

fn starts(env: &Env) -> String {
    env.read("t/starts").trim().to_string()
}

#[test]
fn reload_restarts_with_resume_only_when_the_session_must() {
    let env = Env::live();
    let mut chat = env.chat(&[]);
    chat.send("one");
    chat.wait_for("echo one");
    // A workflow change needs no new process.
    let wf = env.workspace().join(".harness/workflows/extra.toml");
    std::fs::write(&wf, "name = \"extra\"\n").unwrap();
    chat.send("/reload workflows");
    chat.wait_for("reloaded workflows: added .harness/workflows/extra.toml");
    chat.send("two");
    chat.wait_for("echo two");
    assert_eq!(starts(&env), "1");
    // Memory is part of the system prompt: the session restarts and resumes.
    env.ok(&["remember", "the build uses just"]);
    chat.send("/reload memory");
    chat.wait_for("reloaded memory: added .harness/memory.md");
    chat.wait_for("restarting the session (system prompt changed)");
    chat.send("three");
    chat.wait_for("echo three");
    assert_eq!(starts(&env), "2");
    let second = env.call_at("t/argv.2");
    assert_eq!(flag_of(&second, "--resume"), "live-1");
    assert!(flag_of(&second, "--system-prompt").contains("the build uses just"));
    // Nothing changed: no restart.
    chat.send("/reload all");
    chat.wait_for("nothing changed");
    chat.send("/reload bogus");
    chat.wait_for("unknown item");
    chat.finish();
    assert_eq!(starts(&env), "2");
}

#[test]
fn reload_models_picks_up_a_newer_family_model_and_restarts() {
    let env = Env::live();
    env.catalogue(CATALOGUE);
    let mut chat = env.chat(&[]);
    chat.send("one");
    chat.wait_for("echo one");
    env.catalogue(&CATALOGUE.replace("claude-sonnet-9-1", "claude-sonnet-9-2"));
    chat.send("/reload models");
    chat.wait_for("reloaded models:");
    chat.wait_for("restarting the session (model changed)");
    chat.send("two");
    chat.wait_for("echo two");
    chat.finish();
    assert_eq!(
        env.read("t/models.log").lines().collect::<Vec<_>>(),
        ["claude-sonnet-9-1", "claude-sonnet-9-2"]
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
    let mut chat = env.chat_with(&["--watch"], &[("HARNESS_WATCH_MS", "50")]);
    chat.send("one");
    chat.wait_for("echo one");
    env.ok(&["remember", "watched fact"]);
    chat.wait_for("files changed: reloaded memory");
    chat.wait_for("restarting the session (system prompt changed)");
    chat.send("two");
    chat.wait_for("echo two");
    chat.finish();
    assert_eq!(flag_of(&env.call_at("t/argv.2"), "--resume"), "live-1");
    assert!(flag_of(&env.call_at("t/argv.2"), "--system-prompt").contains("watched fact"));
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
    let dir = env.workspace().join(".harness/runs");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("dispatches.jsonl"), lines.concat()).unwrap();
}

fn write_transcript(env: &Env, session: &str, lines: &[String]) {
    let dir = env.workspace().join(".harness/runs/transcripts");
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
        out.contains("hint[expensive-model] .harness/harness.toml (model): 3 turns with under 300 output tokens and no tool calls ran on claude-opus-9-1, 15.0x the input price of claude-haiku-9-1"),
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
        out.contains("hint[expensive-model] .harness/agents/scribe.md (model)"),
        "{out}"
    );
}

#[test]
fn advise_flags_a_blocked_task_that_retried_on_the_cheapest_model() {
    let env = Env::full(CATALOGUE);
    env.ok(&["task", "add", "Do it"]);
    env.ok(&["task", "move", "1", "blocked"]);
    let rows: Vec<String> = (0..2)
        .map(|i| {
            dispatch_line(
                "2026-12-01T10:00:00Z",
                &format!("s{i}"),
                "claude-haiku-9-1",
                500,
                "{\"Bash\":2}",
                ",\"task\":\"0001\",\"state\":\"red\",\"agent\":\"tdd-red\"",
            )
        })
        .collect();
    write_dispatches(&env, &rows);
    let out = env.ok(&["advise"]);
    assert!(
        out.contains("hint[repeated-retries] .harness/agents/tdd-red.md (model): task 0001 state red used 2 attempts on claude-haiku-9-1, the cheapest model"),
        "{out}"
    );
}

#[test]
fn advise_flags_oversized_skills_descriptions_and_rules_files() {
    let env = Env::full(CATALOGUE);
    let long_desc = "d".repeat(250);
    env.ok(&["skill", "new", "wide", "--description", &long_desc]);
    let skill = env.workspace().join(".harness/skills/wide/SKILL.md");
    let mut text = std::fs::read_to_string(&skill).unwrap();
    text.push_str(&"b".repeat(9000));
    std::fs::write(&skill, text).unwrap();
    std::fs::write(env.workspace().join("AGENTS.md"), "r".repeat(6500)).unwrap();
    let out = env.ok(&["advise"]);
    assert!(
        out.contains("hint[size-limit] .harness/skills/wide/SKILL.md: skill wide body is"),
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
        env.workspace().join(".harness/runs/context.jsonl"),
        "{\"ts\":\"2026-12-01T10:05:00Z\",\"session_id\":\"\",\"item\":\"skill:busy\",\"bytes\":10}\n",
    )
    .unwrap();
    let out = env.ok(&["advise"]);
    assert!(
        out.contains("hint[skill-unused] .harness/skills/idle/SKILL.md: skill idle was never loaded in the last 20 sessions"),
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
                tool_use_line(
                    "a",
                    "Bash",
                    "{\"command\":\"harness ctx load skill:talky\"}",
                ),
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
        out.contains("hint[skill-no-follow-up] .harness/skills/talky/SKILL.md: skill talky was loaded in 3 sessions and no tool was used afterwards"),
        "{out}"
    );
    assert!(
        out.contains("hint[mcp-unused] .harness/mcp.json: MCP server srv was enabled in 3 sessions without a single mcp__srv__* call"),
        "{out}"
    );
    assert!(
        out.contains("hint[tool-output] tool Bash: 1 results over 20000 chars, the largest 25000 (.harness/runs/transcripts/t3.jsonl)"),
        "{out}"
    );
}

#[test]
fn advise_reports_cli_fingerprint_drift_over_the_threshold() {
    let env = Env::full(CATALOGUE);
    let dir = env.path("cache/harness");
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

const DELEGATION_RULES: [&str; 3] = [
    "- For larger work, split it into independent pieces and give each to a subagent with a self-contained brief (goal, files, checks to run).",
    "- Keep your own context for planning, coordinating and checking; do not read whole files a subagent can summarise.",
    "- Trust a subagent's report only after verifying the key claims.",
];

#[test]
fn init_writes_the_worker_and_explorer_subagents_and_offers_them() {
    let env = Env::new();
    env.ok(&["init"]);
    let h = env.workspace().join(".harness");
    for (name, model, tools) in [
        ("worker", "sonnet", "Read,Edit,Write,Bash"),
        ("explorer", "haiku", "Read,Bash"),
    ] {
        let text = std::fs::read_to_string(h.join(format!("agents/{name}.md"))).unwrap();
        assert!(text.contains(&format!("model: {model}\n")), "{text}");
        assert!(text.contains(&format!("tools: {tools}\n")), "{text}");
        assert!(!text.contains("subagent: false"), "{text}");
        let body = text.split("---\n").nth(2).unwrap().trim();
        assert!(body.lines().count() <= 5, "{name} body is too long");
        assert!(!body.contains("SIGNAL"), "{name}");
    }
    assert!(env.ok(&["doctor"]).contains("--agents"));
    env.ok(&["ask", "hi"]);
    let argv = env.argv();
    let agents = argv.iter().position(|a| a == "--agents").unwrap();
    let json: serde_json::Value = serde_json::from_str(&argv[agents + 1]).unwrap();
    assert_eq!(json["worker"]["model"], "sonnet");
    assert_eq!(
        json["explorer"]["tools"],
        serde_json::json!(["Read", "Bash"])
    );
    assert!(json.get("planner").is_none());
    let tools = argv.iter().position(|a| a == "--tools").unwrap();
    assert_eq!(argv[tools + 1], "Read,Edit,Write,Bash,Agent");
    let sys = system_prompt_of(&argv);
    for line in DELEGATION_RULES {
        assert!(sys.contains(line), "{line}\n{sys}");
    }
    // The three lines sit inside the rules section.
    assert!(sys.find(DELEGATION_RULES[2]).unwrap() < sys.find("</rules>").unwrap());
}

#[test]
fn init_keeps_an_edited_worker() {
    let env = Env::new();
    env.ok(&["init"]);
    let path = env.workspace().join(".harness/agents/worker.md");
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
        std::fs::remove_file(env.workspace().join(format!(".harness/agents/{n}.md"))).unwrap();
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
    assert!(
        !env.read("t/probes.log").contains("builtin"),
        "no probe without subagents"
    );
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
fn built_in_agent_types_are_excluded_except_workspace_ones() {
    let env = Env::new();
    env.ok(&["init"]);
    // A workspace agent that shares a built-in's name replaces it, so it is not excluded.
    std::fs::write(
        env.workspace().join(".harness/agents/Plan.md"),
        "---\nname: Plan\ndescription: my planner\n---\n\nPlan it.\n",
    )
    .unwrap();
    env.ok(&["ask", "hi"]);
    let deny = disallowed(&env.argv());
    for want in [
        "Agent(Explore)",
        "Agent(general-purpose)",
        "Agent(statusline-setup)",
        "Edit(.harness/harness.toml)",
        "Write(.harness/agents/**)",
    ] {
        assert!(deny.contains(&want.to_string()), "{want} in {deny:?}");
    }
    for not in ["Agent(Plan)", "Agent(worker)", "Agent(explorer)"] {
        assert!(!deny.contains(&not.to_string()), "{not} in {deny:?}");
    }
    // The probe ran once for this CLI version; the answer is cached.
    env.ok(&["ask", "again"]);
    assert_eq!(env.read("t/probes.log").lines().count(), 1);
    assert!(disallowed(&env.argv()).contains(&"Agent(Explore)".to_string()));
    // A new CLI version is probed again.
    std::fs::write(env.path("t/version"), "9.9.10 (fake)").unwrap();
    std::fs::write(
        env.path("fake-claude"),
        std::fs::read_to_string(env.path("fake-claude"))
            .unwrap()
            .replace(
                "if [ \"$1\" = \"--version\" ]; then echo \"9.9.9 (fake)\"",
                "if [ \"$1\" = \"--version\" ]; then echo \"9.9.10 (fake)\"",
            ),
    )
    .unwrap();
    env.ok(&["ask", "new version"]);
    assert_eq!(env.read("t/probes.log").lines().count(), 2);
}

#[test]
fn a_failed_probe_excludes_nothing_and_does_not_block_the_call() {
    let env = Env::new();
    env.ok(&["init"]);
    let fake = env.path("fake-claude");
    let text = std::fs::read_to_string(&fake).unwrap();
    std::fs::write(&fake, text.replace("\"agents\":[", "\"nope\":[")).unwrap();
    let out = env.ok(&["ask", "hi"]);
    assert!(out.contains("hello") || !out.is_empty());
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
    assert!(line.contains(".harness/agents"), "{line}");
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
    let cfg = env.workspace().join(".harness/harness.toml");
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
        std::fs::remove_file(env.workspace().join(format!(".harness/agents/{n}.md"))).unwrap();
    }
    assert!(!env.ok(&["advise"]).contains("hint[delegate]"));
}

// ---- runaway guard ----

/// Append TOML (a table, so it must come last) to the workspace's harness.toml.
/// Add `text` (a `[table]` header and its lines) to harness.toml: into the table when the file
/// has it already (its lines for the same keys replaced), else at the end.
fn append_config(env: &Env, text: &str) {
    let cfg = env.workspace().join(".harness/harness.toml");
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
    let out = env.harness(&["ask", "go"]);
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
    let _ = env.harness(&["ask", "go"]);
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

#[test]
fn guard_trip_blocks_the_task_in_a_flow_with_the_reason() {
    let env = guard_env("same", "repeat_tool_limit = 3");
    env.ok(&["task", "add", "One"]);
    let out = env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "blocked");
    assert!(out.contains("guard tripped: repeat_tool_limit"), "{out}");
    assert!(env
        .ok(&["task", "show", "1"])
        .contains("guard tripped: repeat_tool_limit"));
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
    assert_eq!(compaction_env_of(&env), "window= off=");
    assert!(!env.ok(&["doctor"]).contains("stale"));
}

#[test]
fn compaction_window_from_config_is_set_on_claude_by_env() {
    let env = compact_env();
    append_config(&env, "[compaction.haiku]\nwindow = 90000");
    env.ok(&["ask", "--model", "haiku", "hi"]);
    assert_eq!(compaction_env_of(&env), "window=90000 off=");
    // The settings key is clamped by Claude, so the harness never sends it.
    assert!(!env.read("argv").contains("autoCompactWindow"));
}

#[test]
fn the_default_sets_no_compaction_environment_and_is_recorded_as_off() {
    let env = compact_env();
    env.ok(&["ask", "--model", "haiku", "hi"]);
    assert_eq!(compaction_env_of(&env), "window= off=");
    env.ok(&["ask", "--model", "sonnet", "hi"]);
    assert_eq!(compaction_env_of(&env), "window= off=");
    let log = env.ws_file(".harness/runs/dispatches.jsonl");
    let rec: serde_json::Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
    assert!(
        rec["compaction_source"].as_str().unwrap().contains("off"),
        "{rec}"
    );
    assert!(rec["compaction_window"].is_null(), "{rec}");
}

#[test]
fn an_explicit_default_window_is_passed_through() {
    let env = compact_env();
    append_config(&env, "[compaction]\ndefault = 150000");
    env.ok(&["ask", "--model", "sonnet", "hi"]);
    assert_eq!(compaction_env_of(&env), "window=150000 off=");
}

#[test]
fn a_compact_boundary_is_recorded_counted_and_calibrates() {
    let env = compact_env();
    append_config(&env, "[compaction.haiku]\nwindow = 40000");
    std::fs::write(env.path("t/pre"), "65000").unwrap();
    env.ok(&["ask", "--model", "haiku", "hi"]);
    let recs = dispatch_records(&env);
    assert_eq!(recs[0]["compactions"], 1);
    let cal = env.read("cache/harness/compaction-calibration.jsonl");
    let point: serde_json::Value = serde_json::from_str(cal.lines().next().unwrap()).unwrap();
    assert_eq!(point["model"], "claude-haiku-9-1");
    assert_eq!(point["setting"], 40000);
    assert_eq!(point["observed_pre_tokens"], 65000);
    let stats = env.ok(&["stats"]);
    assert!(stats.contains("compactions"), "{stats}");
    let row = stats
        .lines()
        .find(|l| l.starts_with("claude-haiku-9-1"))
        .unwrap();
    assert!(row.split_whitespace().any(|c| c == "1"), "{stats}");
}

#[test]
fn models_and_doctor_show_the_effective_compaction_and_its_source() {
    let env = compact_env();
    let models = env.ok(&["models"]);
    let haiku = models.lines().find(|l| l.starts_with("haiku")).unwrap();
    assert!(
        haiku.contains("compaction: default") && haiku.contains("off, the CLI's own window"),
        "{models}"
    );
    append_config(&env, "[compaction.haiku]\nwindow = 90000");
    let models = env.ok(&["models"]);
    let haiku = models.lines().find(|l| l.starts_with("haiku")).unwrap();
    assert!(
        haiku.contains("compaction: 90000") && haiku.contains("config [compaction.haiku]"),
        "{models}"
    );
    put_frontmatter(
        &env.workspace().join(".harness/agents/tdd-red.md"),
        "compaction: 30000",
    );
    let doctor = env.ok(&["doctor"]);
    assert!(doctor.contains("compaction: "), "{doctor}");
    assert!(
        doctor.contains("compaction override: agent tdd-red = 30000"),
        "{doctor}"
    );
}

fn put_frontmatter(path: &Path, line: &str) {
    let text = std::fs::read_to_string(path).unwrap();
    let text = text.replacen("---\n", &format!("---\n{line}\n"), 1);
    std::fs::write(path, text).unwrap();
}

fn cenv(env: &Env, n: u32) -> String {
    env.read(&format!("t/cenv.{n}")).trim().to_string()
}

#[test]
fn compaction_precedence_is_task_then_agent_then_config_then_default() {
    let env = Env::flow("test -f built");
    let agents = env.workspace().join(".harness/agents");
    put_frontmatter(&agents.join("tdd-red.md"), "compaction: 30000");
    append_config(&env, "[compaction.sonnet]\nwindow = 44000");
    env.ok(&["task", "add", "Login"]);
    env.hook(2, "touch built");
    env.ok(&["flow", "run", "1"]);
    // red: agent frontmatter; green and red-team: the config entry for the family.
    assert_eq!(cenv(&env, 1), "window=30000 off=");
    assert_eq!(cenv(&env, 2), "window=44000 off=");
    assert_eq!(cenv(&env, 3), "window=44000 off=");

    // A task's own setting beats the agent's and the config's.
    let env = Env::flow("test -f built");
    put_frontmatter(
        &env.workspace().join(".harness/agents/tdd-red.md"),
        "compaction: 30000",
    );
    env.ok(&["task", "add", "Login"]);
    let task = std::fs::read_dir(env.workspace().join(".harness/tasks"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    put_frontmatter(&task, "compaction: off");
    env.hook(2, "touch built");
    env.ok(&["flow", "run", "1"]);
    for n in 1..=3 {
        assert_eq!(cenv(&env, n), "window= off=", "call {n}");
    }
    // The setting survives the task file being rewritten with its history.
    assert!(std::fs::read_to_string(&task)
        .unwrap()
        .contains("compaction: off"));

    // No override anywhere: the default is off, the CLI's own window.
    let env = Env::flow("test -f built");
    env.ok(&["task", "add", "Login"]);
    env.hook(2, "touch built");
    env.ok(&["flow", "run", "1"]);
    assert_eq!(cenv(&env, 1), "window= off=");
}

#[test]
fn an_invalid_task_or_agent_compaction_setting_is_an_error_not_a_guess() {
    let env = Env::flow("true");
    put_frontmatter(
        &env.workspace().join(".harness/agents/tdd-red.md"),
        "compaction: sometimes",
    );
    env.ok(&["task", "add", "Login"]);
    let out = env.harness(&["flow", "run", "1"]);
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        all.contains("compaction") && all.contains("sometimes"),
        "{all}"
    );
    assert_eq!(env.calls(), 0);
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
fn context_measures_the_call_profile_the_session_last_used_or_the_one_asked_for() {
    let env = ctx_env();
    std::fs::write(env.path("t/overhead"), "4000").unwrap();
    ctx_session(&env, "ctx1", 6000, &[]);
    // A session that never used a chat profile is measured as the default (Code) call.
    assert!(ctx_json(&env, &[]).get("profile").is_none());
    // After an ask turn the chat recorded its profile: that is what the probe measures.
    std::fs::create_dir_all(env.path("ws/.harness/runs")).unwrap();
    std::fs::write(
        env.path("ws/.harness/runs/chat-modes.json"),
        r#"{"ctx1": {"mode": "auto", "profile": "ask"}}"#,
    )
    .unwrap();
    assert_eq!(ctx_json(&env, &[])["profile"], "ask");
    assert!(env.ok(&["context"]).contains("profile: ask"));
    assert_eq!(
        ctx_json(&env, &["--profile", "research"])["profile"],
        "research"
    );
    assert_eq!(ctx_json(&env, &["--profile", "build"])["profile"], "build");
    let bad = env.harness(&["context", "--profile", "poem"]);
    assert!(!bad.status.success());
    let err = String::from_utf8_lossy(&bad.stderr);
    assert!(err.contains("use ask, research or build"), "{err}");
}

#[test]
fn context_breakdown_arithmetic_uses_exact_usage_and_a_measured_overhead() {
    let env = ctx_env();
    append_config(&env, "[compaction.haiku]\nwindow = 40000");
    std::fs::write(env.path("t/overhead"), "4000").unwrap();
    ctx_session(&env, "ctx1", 6000, &[]);
    let v = ctx_json(&env, &[]);
    assert_eq!(v["session_id"], "ctx1");
    assert_eq!(v["model"], "claude-haiku-9-1");
    assert_eq!(v["total"]["tokens"], 6000);
    assert_eq!(v["total"]["limit"], 200000);
    assert_eq!(v["total"]["percent"], 3.0);
    assert_eq!(v["total"]["exact"], true);
    // The probe saw 4000 tokens; the user message "ok" is one of them.
    assert_eq!(v["overhead"]["tokens"], 3999);
    assert_eq!(v["overhead"]["measured"], true);
    assert_eq!(v["overhead"]["probe_model"], "claude-haiku-9-1");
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
    // An explicit window of 40000 is expected to fire at 65000, 135000 below the limit.
    assert_eq!(v["auto_compact"]["setting"], "40000");
    assert_eq!(v["auto_compact"]["trigger"], 65000);
    assert_eq!(v["auto_compact"]["buffer"], 135000);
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
    assert!(log.contains("model=claude-haiku-9-1"), "{log}");
    ctx_json(&env, &[]);
    assert_eq!(probes(&env), 1, "same configuration: no new probe");
    let v = ctx_json(&env, &[]);
    assert_eq!(v["overhead"]["cached"], true);

    // A different system prompt measures again.
    let prompt = env.workspace().join(".harness/prompts/system.md");
    let text = std::fs::read_to_string(&prompt).unwrap();
    std::fs::write(&prompt, format!("{text}\nAn extra rule.\n")).unwrap();
    ctx_json(&env, &[]);
    assert_eq!(probes(&env), 2);
    // So does a new CLI version.
    std::fs::write(env.path("t/version"), "9.9.10 (fake)").unwrap();
    ctx_json(&env, &[]);
    assert_eq!(probes(&env), 3);
    // And a different tool set.
    let cfg = env.workspace().join(".harness/harness.toml");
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
fn a_session_with_a_compaction_reports_it_and_the_latest_session_is_the_default() {
    let env = ctx_env();
    ctx_session(&env, "old1", 9000, &[]);
    let boundary = r#"{"type":"system","subtype":"compact_boundary","compact_metadata":{"trigger":"auto","pre_tokens":150000,"post_tokens":9000,"duration_ms":11600}}"#;
    ctx_session(&env, "new1", 12000, &[boundary]);
    let v = ctx_json(&env, &[]);
    assert_eq!(v["session_id"], "new1");
    assert_eq!(v["total"]["tokens"], 12000);
    assert_eq!(v["last_compaction"]["pre_tokens"], 150000);
    assert_eq!(v["last_compaction"]["post_tokens"], 9000);
    assert_eq!(v["last_compaction"]["trigger"], "auto");
    assert!(!v["last_compaction"]["ts"].as_str().unwrap().is_empty());
    let text = env.ok(&["context"]);
    assert!(text.contains("150000") && text.contains("9000"), "{text}");
    // The older session is still there, without a compaction.
    let old = ctx_json(&env, &["--session", "old1"]);
    assert_eq!(old["session_id"], "old1");
    assert_eq!(old["total"]["tokens"], 9000);
    assert!(old["last_compaction"].is_null());
    let bad = env.harness(&["context", "--session", "nope"]);
    assert!(!bad.status.success());
}

#[test]
fn subagent_messages_do_not_count_as_the_sessions_context() {
    let env = ctx_env();
    let sub = ctx_assistant(1, 1, 1).replace(
        r#"{"type":"assistant","#,
        r#"{"type":"assistant","parent_tool_use_id":"toolu_1","#,
    );
    // The subagent's message comes last, but the main thread's is the one that counts.
    let lines = [
        CTX_INIT.replace("SID", "sub1"),
        ctx_assistant(100, 5000, 900),
        sub,
        CTX_RESULT.replace("SID", "sub1"),
    ];
    std::fs::write(env.path("t/stream"), lines.join("\n") + "\n").unwrap();
    env.ok(&["ask", "hi"]);
    assert_eq!(ctx_json(&env, &[])["total"]["tokens"], 6000);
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
        env.workspace().join(".harness/mcp.json"),
        serde_json::json!({"mcpServers": {"fs": {"command": server.display().to_string(), "args": []}}})
            .to_string(),
    )
    .unwrap();
    ctx_session(&env, "ctx1", 20000, &[]);
    std::fs::write(
        env.workspace().join(".harness/runs/context.jsonl"),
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
        serde_json::from_str(&env.read("cache/harness/canary/fakem.json")).unwrap();
    assert_eq!(saved["recommended"], 2000);
    let runs = std::fs::read_dir(env.workspace().join(".harness/runs")).unwrap();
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
        serde_json::from_str(&env.read("cache/harness/canary/fakem.json")).unwrap();
    assert_eq!(saved["partial"], true);
    // 0.03 is the budget; a session never starts a message past it.
    assert!(saved["cost_usd"].as_f64().unwrap() <= 0.06, "{saved}");
}

#[test]
fn canary_accept_writes_the_recommendation_to_harness_toml_only_when_asked() {
    let env = canary_env(true);
    std::fs::write(env.path("t/fail-above"), "2500").unwrap();
    env.ok(&canary_args(&[]));
    assert!(!toml_text(&env).contains("[compaction.fakem]"));
    env.ok(&["canary", "--accept", "fakem"]);
    let text = toml_text(&env);
    assert!(text.contains("[compaction.fakem]\nwindow = 2000"), "{text}");
    // The file still parses and a second accept replaces the value.
    std::fs::write(
        env.path("cache/harness/canary/fakem.json"),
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
    let out = env.harness(&["canary", "--accept", "fakem"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("no canary result"));
}

#[test]
fn canary_runs_outside_a_workspace_and_saves_only_to_the_cache() {
    let env = canary_env(false);
    std::fs::write(env.path("t/fail-above"), "2500").unwrap();
    let out = env.ok(&canary_args(&[]));
    assert!(out.contains("recommended window: 2000"), "{out}");
    assert!(env.path("cache/harness/canary/fakem.json").exists());
    assert!(!env.workspace().join(".harness").exists());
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
    assert!(env.path("cache/harness/canary/ws/corpus/0000.txt").exists());
    // Saved beside, not over, the easy result.
    let saved: serde_json::Value =
        serde_json::from_str(&env.read("cache/harness/canary/fakem-hard.json")).unwrap();
    assert_eq!(saved["recommended"], 2000);
    assert_eq!(saved["hard"], true);
    assert_eq!(saved["first_fail_size"], 2500);
    assert!(!env.path("cache/harness/canary/fakem.json").exists());
    let runs = std::fs::read_dir(env.workspace().join(".harness/runs")).unwrap();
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
fn a_flow_blocks_when_the_agent_changed_a_gate_file() {
    let env = Env::flow("test -f built");
    env.ok(&["task", "add", "Login"]);
    // The red agent weakens the check; the flow must notice before it trusts any check result.
    env.hook(1, "sed 's/test -f built/true/' .harness/harness.toml > .harness/h.tmp && mv .harness/h.tmp .harness/harness.toml");
    let out = env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "blocked", "{out}");
    assert!(out.contains("gate files changed"), "{out}");
    assert!(out.contains("harness.toml"), "{out}");
    assert_eq!(env.calls(), 1, "no further dispatch after the change");
}

#[cfg(unix)]
#[test]
fn a_flow_blocks_on_a_gate_file_change_when_the_workspace_is_behind_a_symlink() {
    let env = Env::flow("test -f built");
    env.through_symlink();
    env.ok(&["task", "add", "Login"]);
    env.hook(1, "echo '# x' >> .harness/harness.toml");
    let out = env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "blocked", "{out}");
    assert!(out.contains("gate files changed"), "{out}");
    assert_eq!(env.calls(), 1, "no further dispatch after the change");
}

#[test]
fn a_changed_workflow_blocks_the_next_task_of_a_run() {
    let env = Env::flow("test -f built");
    env.ok(&["task", "add", "One"]);
    env.ok(&["task", "add", "Two"]);
    env.hook(2, "touch built; echo '# x' >> .harness/workflows/tdd.toml");
    let out = env.ok(&["flow", "run", "--all"]);
    assert!(out.contains("gate files changed"), "{out}");
    assert_eq!(env.task_state("0002"), "todo");
}

#[test]
fn agents_cannot_edit_the_harness_folder_with_the_edit_tools() {
    let env = Env::new();
    env.init_plain();
    env.ok(&["ask", "hi"]);
    let argv = env.argv();
    let i = argv.iter().position(|a| a == "--disallowedTools").unwrap();
    let denied = &argv[i + 1..];
    for want in [
        "Edit(.harness/harness.toml)",
        "Write(.harness/harness.toml)",
        "Edit(.harness/agents/**)",
        "Write(.harness/prompts/**)",
        "Edit(.harness/runs/**)",
    ] {
        assert!(denied.contains(&want.to_string()), "{want} in {argv:?}");
    }
    // The agent's own scratch folder is not among them: it may delete and edit there.
    assert!(
        !denied.iter().any(|a| {
            (a.starts_with("Edit(") || a.starts_with("Write("))
                && (a.contains(".harness/tmp") || a.contains(".harness/**"))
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
    assert!(!env.argv().contains(&"mcp__harness".to_string()));
    assert!(!env.argv().contains(&"--mcp-config".to_string()));

    env.ok(&["ext", "trust"]);
    env.ok(&["ask", "hi"]);
    assert!(env.argv().contains(&"mcp__harness".to_string()));

    // Changing a trusted file withdraws the trust.
    write_ext_untrusted(
        &env,
        "t.js",
        "export default (h) => h.tool({name: 'x', run: () => 'z'});",
    );
    env.ok(&["ask", "hi"]);
    assert!(!env.argv().contains(&"mcp__harness".to_string()));
}

// ---- council audit B2: the pre_tool guard fails closed ----

fn hook_in(dir: &Path, envs: &[(&str, &str)], input: &str) -> (bool, String) {
    let mut cmd = harness_cmd();
    cmd.args(["hook", "pre_tool"])
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env_remove("HARNESS_WORKSPACE")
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
        &[("HARNESS_EXT_CALL_CAP_MS", "500")],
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
fn red_needs_the_tests_to_be_found_not_just_a_failing_exit() {
    let env = Env::flow("test -f built");
    env.set_check("e2e_list", "echo 'no test runner' >&2; exit 127");
    env.ok(&["task", "add", "Login"]);
    let out = env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "blocked", "{out}");
    assert_eq!(env.calls(), 2, "red is retried once, then blocked: {out}");
    let p = env.call(2);
    assert!(
        prompt_of(&p).contains("no test runner"),
        "{}",
        prompt_of(&p)
    );
    assert!(prompt_of(&p).contains("precheck"), "{}", prompt_of(&p));
}

#[test]
fn a_redteam_that_adds_a_failing_test_sends_the_task_back_to_green() {
    let env = Env::flow("test -f built && test ! -f newtest");
    env.ok(&["task", "add", "Login"]);
    env.hook(2, "touch built");
    env.hook(3, "touch newtest");
    env.hook(4, "rm newtest");
    env.ok(&["flow", "run", "1"]);
    // red, green, redteam (adds a failing test) -> green, redteam
    assert_eq!(env.calls(), 5);
    let back = env.call(4);
    assert!(
        prompt_of(&back).contains("State: green"),
        "{}",
        prompt_of(&back)
    );
    assert_eq!(env.task_state("0001"), "approve");
}

#[test]
fn tests_added_by_a_reviewing_red_team_are_refrozen_for_the_next_green() {
    let env = Env::flow("test -f built");
    env.set_check("test_glob", "tests/**");
    env.ok(&["task", "add", "Login"]);
    env.hook(1, "mkdir -p tests && echo one > tests/a.spec");
    env.hook(2, "touch built");
    env.hook(3, "echo two > tests/b.spec; echo more >> tests/a.spec");
    env.reply(3, "SIGNAL: changes_needed added edge cases");
    let out = env.ok(&["flow", "run", "1"]);
    // red, green, redteam (adds tests) -> green (leaves them alone), redteam
    assert_eq!(env.calls(), 5, "{out}");
    assert_eq!(env.task_state("0001"), "approve", "{out}");
    let thread = env.thread("1");
    assert!(
        thread.iter().any(|e| e["text"]
            .as_str()
            .is_some_and(|t| t.contains("tests updated by review: re-frozen (2 files)"))),
        "{thread:?}"
    );
}

#[test]
fn a_red_team_that_says_done_may_extend_the_tests_it_added_but_not_reds() {
    let env = Env::flow("test -f built");
    env.set_check("test_glob", "tests/**");
    env.ok(&["task", "add", "Login"]);
    env.hook(1, "mkdir -p tests && echo one > tests/a.spec");
    env.hook(2, "touch built");
    env.hook(3, "echo two > tests/b.spec");
    env.reply(3, "SIGNAL: changes_needed added edge cases");
    // the second pass finds nothing wrong and adds one more case to its own file
    env.hook(5, "echo more >> tests/b.spec");
    let out = env.ok(&["flow", "run", "1"]);
    // red, green, redteam (adds) -> green, redteam (done, extends its own file)
    assert_eq!(env.calls(), 5, "{out}");
    assert_eq!(env.task_state("0001"), "approve", "{out}");
}

#[test]
fn a_red_team_that_says_done_still_may_not_edit_the_test_red_wrote() {
    let env = Env::flow("test -f built");
    env.set_check("test_glob", "tests/**");
    env.ok(&["task", "add", "Login"]);
    env.hook(1, "mkdir -p tests && echo one > tests/a.spec");
    env.hook(2, "touch built");
    env.hook(3, "echo weak > tests/a.spec");
    let out = env.ok(&["flow", "run", "1"]);
    assert!(
        env.thread("1").iter().any(|e| e["text"]
            .as_str()
            .is_some_and(|t| t.contains("tests/a.spec"))),
        "{out}"
    );
}

#[test]
fn green_still_may_not_edit_tests_added_by_the_review() {
    let env = Env::flow("test -f built");
    env.set_check("test_glob", "tests/**");
    env.ok(&["task", "add", "Login"]);
    env.hook(1, "mkdir -p tests && echo one > tests/a.spec");
    env.hook(2, "touch built");
    env.hook(3, "echo two > tests/b.spec");
    env.reply(3, "SIGNAL: changes_needed added edge cases");
    env.hook(4, "echo weak > tests/b.spec");
    env.hook(5, "echo two > tests/b.spec");
    env.ok(&["flow", "run", "1"]);
    // the second green edited a re-frozen test: it fails and goes again
    assert_eq!(env.calls(), 6);
    assert!(prompt_of(&env.call(5)).contains("tests/b.spec"));
    assert_eq!(env.task_state("0001"), "approve");
}

#[test]
fn auto_approve_passes_human_states_and_says_so() {
    let env = Env::flow("test -f built");
    let cfg = env.workspace().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    assert!(text.contains("auto_approve = false"), "{text}");
    std::fs::write(
        &cfg,
        text.replace("auto_approve = false", "auto_approve = true"),
    )
    .unwrap();
    env.ok(&["task", "add", "Login"]);
    env.hook(2, "touch built");
    let out = env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "done", "{out}");
    assert!(
        env.thread("1")
            .iter()
            .any(|e| e["text"].as_str() == Some("auto-approved (config)")),
        "{out}"
    );
}

#[test]
fn green_may_not_edit_the_tests_written_in_red() {
    let env = Env::flow("test -f built");
    env.set_check("test_glob", "tests/**");
    env.ok(&["task", "add", "Login"]);
    env.hook(1, "mkdir -p tests && echo original > tests/a.spec");
    env.hook(2, "echo weakened > tests/a.spec; touch built");
    env.hook(3, "echo original > tests/a.spec");
    env.ok(&["flow", "run", "1"]);
    // red, green (edited a red test: fails), green again, redteam
    assert_eq!(env.calls(), 4);
    let retry = env.call(3);
    let p = prompt_of(&retry);
    assert!(
        p.contains("State: green") && p.contains("tests/a.spec"),
        "{p}"
    );
    assert!(p.contains("red"), "{p}");
    assert_eq!(env.task_state("0001"), "approve");
}

#[test]
fn the_default_config_has_a_test_listing_check_and_a_test_glob() {
    let env = Env::new();
    env.init_plain();
    let cfg = env.ws_file(".harness/harness.toml");
    assert!(cfg.contains("e2e_list = "), "{cfg}");
    assert!(cfg.contains("test_glob = "), "{cfg}");
}

// ---- council audit B4: the signal comes from the final message ----

fn blocked_note(env: &Env) -> String {
    env.ok(&["task", "show", "1"])
}

#[test]
fn the_signal_is_read_from_the_final_message_even_after_earlier_messages() {
    let env = Env::flow("test -f built");
    env.ok(&["task", "add", "Login"]);
    env.msgs(1, &["Running the tests.", "SIGNAL: done ok"]);
    env.hook(2, "touch built");
    let out = env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "approve", "{out}");
}

#[test]
fn markdown_and_trailing_punctuation_around_the_signal_are_tolerated() {
    for text in [
        "**SIGNAL: done**",
        "SIGNAL: done.",
        "`SIGNAL: done`",
        "**SIGNAL:** done",
    ] {
        let env = Env::flow("test -f built");
        env.ok(&["task", "add", "Login"]);
        env.msgs(1, &["Working.", text]);
        env.hook(2, "touch built");
        let out = env.ok(&["flow", "run", "1"]);
        assert_eq!(env.task_state("0001"), "approve", "{text}: {out}");
    }
}

#[test]
fn an_old_signal_in_an_earlier_message_does_not_count() {
    let env = Env::flow("true");
    env.ok(&["task", "add", "Login"]);
    env.msgs(1, &["SIGNAL: done earlier", "I ran out of ideas"]);
    let out = env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "blocked", "{out}");
    assert!(out.contains("no SIGNAL line in the final message"), "{out}");
}

#[test]
fn a_garbled_signal_is_reported_as_malformed_not_as_a_block() {
    let env = Env::flow("true");
    env.ok(&["task", "add", "Login"]);
    env.msgs(1, &["Done.", "> SIGNAL: done quoted"]);
    let out = env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "blocked", "{out}");
    assert!(out.contains("malformed signal"), "{out}");
    let shown = blocked_note(&env);
    assert!(shown.contains("malformed signal"), "{shown}");
}

// ---- council audit B5: backend errors and rate limits are named, not "no SIGNAL line" ----

const ERROR_RESULT: &str = r#"{"type":"result","session_id":"sess-1","is_error":true,"num_turns":1,"duration_ms":1,"total_cost_usd":0,"usage":{},"result":"Credit balance is too low"}"#;

#[test]
fn a_backend_error_result_blocks_with_the_backend_error() {
    let env = Env::flow("true");
    env.ok(&["task", "add", "Login"]);
    env.file("result.1", ERROR_RESULT);
    let out = env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "blocked", "{out}");
    assert!(
        out.contains("backend error: Credit balance is too low"),
        "{out}"
    );
    assert!(!out.contains("no SIGNAL"), "{out}");
}

#[test]
fn a_rate_limit_parks_the_task_with_the_reset_time_instead_of_blocking() {
    let env = Env::flow("true");
    env.ok(&["task", "add", "One"]);
    env.ok(&["task", "add", "Two"]);
    env.file(
        "pre.1",
        r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1796900400}}"#,
    );
    env.file("result.1", ERROR_RESULT);
    let out = env.ok(&["flow", "run", "--all"]);
    assert_ne!(env.task_state("0001"), "blocked", "{out}");
    assert_eq!(env.task_state("0001"), "red", "parked where it was: {out}");
    assert!(out.contains("rate limited"), "{out}");
    assert!(out.contains("2026-12-10T11:00:00Z"), "{out}");
    assert_eq!(env.task_state("0002"), "todo");
    assert_eq!(env.calls(), 1);
}

#[test]
fn an_allowed_rate_limit_notice_does_not_park_anything() {
    let env = Env::flow("test -f built");
    env.ok(&["task", "add", "One"]);
    env.file(
        "pre.1",
        r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":1796900400}}"#,
    );
    env.hook(2, "touch built");
    let out = env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "approve", "{out}");
}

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
    chat.finish();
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
    let out = env.harness(&["ask", "go"]);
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

/// The tools after `--allowedTools` up to the next flag.
fn allowed(argv: &[String]) -> Vec<String> {
    let i = argv.iter().position(|a| a == "--allowedTools").unwrap();
    argv[i + 1..]
        .iter()
        .take_while(|a| !a.starts_with("--"))
        .cloned()
        .collect()
}

#[test]
fn a_state_prompt_names_its_check_and_allows_exactly_that_command() {
    let env = Env::flow("make e2e");
    env.ok(&["task", "add", "Login"]);
    env.ok(&["flow", "run", "1"]);
    let red = env.call(1);
    assert!(
        prompt_of(&red).contains("\nCheck: make e2e"),
        "{}",
        prompt_of(&red)
    );
    assert!(
        allowed(&red).contains(&"Bash(make e2e:*)".to_string()),
        "{:?}",
        allowed(&red)
    );
    // Only the command of this state, not a wildcard.
    assert!(
        !allowed(&red).iter().any(|a| a == "Bash"),
        "{:?}",
        allowed(&red)
    );
}

#[test]
fn init_writes_checks_that_fit_the_project_it_finds() {
    let env = Env::new();
    std::fs::write(env.workspace().join("Cargo.toml"), "[package]\nname='x'\n").unwrap();
    env.init_plain();
    let cfg = env.ws_file(".harness/harness.toml");
    assert!(cfg.contains("e2e = \"cargo test\""), "{cfg}");
    assert!(!cfg.contains("playwright"), "{cfg}");
}

// ---- council audit B9: a timed-out check or exec takes its children with it ----

#[test]
fn a_timed_out_check_leaves_no_process_behind() {
    let env = Env::flow("true");
    std::fs::write(
        env.workspace().join(".harness/workflows/srv.toml"),
        "name='srv'\n[[state]]\nid='serve'\nkind='command'\ncheck='sleep 47123 & wait'\ntimeout=1\nmax_attempts=1\n",
    )
    .unwrap();
    env.ok(&["task", "add", "Srv", "--workflow", "srv"]);
    env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "blocked");
    // Looked up by its command line: inside the gate sandbox the pid the shell sees is not the
    // host's.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let alive = || {
        Command::new("pgrep")
            .args(["-f", "[s]leep 47123"])
            .stdout(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    while alive() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive(), "the check's background process survived");
}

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

#[test]
fn a_new_session_is_created_with_an_id_the_agents_children_know() {
    let env = Env::flow("true");
    env.file("honor-sid", "on");
    env.hook(
        1,
        "echo \"$HARNESS_SESSION\" > \"$HARNESS_TEST_DIR/seen-id\"",
    );
    env.ok(&["ask", "hi"]);
    let argv = env.call(1);
    let id = flag_of(&argv, "--session-id").to_string();
    assert_eq!(id.len(), 36, "{id}");
    assert!(!argv.contains(&"--resume".to_string()));
    assert_eq!(env.read("t/seen-id").trim(), id);
    // A resumed session keeps its own id and gets no new one.
    env.ok(&["ask", "again", "--resume", "sess-0"]);
    let argv = env.call(2);
    assert!(!argv.contains(&"--session-id".to_string()), "{argv:?}");
}

#[test]
fn two_sessions_in_one_workspace_each_get_only_their_own_server() {
    let env = Env::flow("true");
    env.ok(&["mcp", "add", "fs", "--", "npx", "fs-server"]);
    env.ok(&["mcp", "add", "db", "--", "npx", "db-server"]);
    let second = env.path("t2");
    std::fs::create_dir_all(&second).unwrap();
    for dir in [env.path("t"), second.clone()] {
        std::fs::write(dir.join("honor-sid"), "on").unwrap();
    }
    // A asks for fs, then waits until B has asked for db; B ends its turn right after asking.
    env.hook(
        1,
        "harness ctx load mcp:fs >/dev/null; touch a.req; while [ ! -f b.req ]; do :; done",
    );
    std::fs::write(
        second.join("hook.1"),
        "while [ ! -f a.req ]; do :; done; harness ctx load mcp:db >/dev/null; touch b.req",
    )
    .unwrap();
    let run = |dir: &Path| {
        let mut cmd = harness_cmd();
        cmd.args(["ask", "hi"])
            .current_dir(env.workspace())
            .env("HARNESS_CLAUDE_BIN", env.path("fake-flow"))
            .env("HARNESS_TEST_DIR", dir);
        env.isolate(&mut cmd);
        cmd.stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    };
    let (mut a, mut b) = (run(&env.path("t")), run(&second));
    assert!(a.wait().unwrap().success() && b.wait().unwrap().success());
    let servers = |dir: &Path| {
        let raw = std::fs::read_to_string(dir.join("argv.2")).unwrap();
        let mut argv: Vec<String> = raw.split('\0').map(String::from).collect();
        argv.pop();
        let cfg: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(flag_of(&argv, "--mcp-config")).unwrap())
                .unwrap();
        cfg["mcpServers"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(servers(&env.path("t")), ["fs"]);
    assert_eq!(servers(&second), ["db"]);
}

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
        .open(env.workspace().join(".harness/runs/dispatches.jsonl"))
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

#[test]
fn the_retry_rule_also_reads_workflows_with_extension_step_kinds() {
    let env = Env::full(CATALOGUE);
    std::fs::write(
        env.workspace().join(".harness/workflows/lint.toml"),
        "name='lint'\n[[state]]\nid='red'\nkind='agent'\nagent='tdd-red'\n[[state]]\nid='lint'\nkind='lint-step'\n",
    )
    .unwrap();
    env.ok(&["task", "add", "Do it", "--workflow", "lint"]);
    env.ok(&["task", "move", "1", "blocked"]);
    let rows: Vec<String> = (0..2)
        .map(|i| {
            dispatch_line(
                "2026-12-01T10:00:00Z",
                &format!("s{i}"),
                "claude-haiku-9-1",
                500,
                "{\"Bash\":2}",
                ",\"task\":\"0001\",\"state\":\"red\",\"agent\":\"tdd-red\"",
            )
        })
        .collect();
    write_dispatches(&env, &rows);
    let out = env.ok(&["advise"]);
    assert!(out.contains("hint[repeated-retries]"), "{out}");
}

// ---- council audit B12: small fixes ----

#[test]
fn a_prompt_that_looks_like_a_flag_is_sent_on_stdin_not_in_the_argument_list() {
    let env = Env::flow("true");
    env.ok(&["ask", "--", "--help me with this"]);
    let argv = env.call(1);
    assert_eq!(prompt_of(&argv), "--help me with this");
    // The fake logs the prompt it read from stdin; the real argument list ends `-p` and flags.
    assert_eq!(env.read("t/stdin.1"), "--help me with this");
    assert!(env
        .read("t/rawargv.1")
        .split('\0')
        .all(|a| a != "--help me with this"));
}

// ---- task thread, board, live events, task actions, conversation data ----

impl Env {
    /// Start `harness args` with its stdout as a channel of lines (for `--watch` and `--follow`).
    fn spawn_lines(&self, args: &[&str]) -> (Child, Receiver<String>) {
        let mut cmd = harness_cmd();
        cmd.args(args)
            .current_dir(self.workspace())
            .env("HARNESS_CLAUDE_BIN", self.path(self.bin))
            .env("HARNESS_TEST_DIR", self.path("t"))
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        self.isolate(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for l in std::io::BufRead::lines(std::io::BufReader::new(stdout)).map_while(|l| l.ok())
            {
                let _ = tx.send(l);
            }
        });
        (child, rx)
    }

    /// The thread of task `id` as parsed JSON lines.
    fn thread(&self, id: &str) -> Vec<serde_json::Value> {
        self.ok(&["task", "thread", id, "--json"])
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn board(&self) -> serde_json::Value {
        serde_json::from_str(self.ok(&["board", "--json"]).trim()).unwrap()
    }
}

fn card(board: &serde_json::Value, id: u64) -> serde_json::Value {
    board["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .unwrap()
        .clone()
}

fn next_line_where(
    rx: &Receiver<String>,
    f: impl Fn(&serde_json::Value) -> bool,
) -> serde_json::Value {
    loop {
        let l = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("no matching line in time");
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&l) {
            if f(&v) {
                return v;
            }
        }
    }
}

#[test]
fn the_thread_records_every_event_of_a_flow() {
    let env = Env::flow("test -f built || { seq 1 60; echo boom; exit 3; }");
    env.ok(&["task", "add", "Login"]);
    env.hook(3, "touch built");
    env.reply(2, "SIGNAL: done wrote it");
    env.ok(&["flow", "run", "1"]);
    let t = env.thread("1");
    let of = |k: &str| -> Vec<&serde_json::Value> { t.iter().filter(|e| e["kind"] == k).collect() };
    for e in &t {
        assert!(
            e["ts"].is_string() && e["from"].is_string() && e["refs"].is_object(),
            "{e}"
        );
    }
    // red, green, green again, redteam
    assert_eq!(of("attempt_started").len(), 4);
    assert_eq!(of("attempt_started")[2]["refs"]["attempt"], 2);
    let signals = of("signal");
    assert_eq!(signals[1]["text"], "wrote it");
    assert_eq!(signals[1]["refs"]["signal"], "done");
    assert_eq!(signals[1]["from"], "implementer");
    let failed = of("check")
        .into_iter()
        .find(|c| c["refs"]["state"] == "green" && c["refs"]["exit_code"] == 3)
        .expect("the failed green check");
    assert_eq!(
        failed["refs"]["log"],
        ".harness/runs/checks/0001-green-1.log"
    );
    assert_eq!(failed["refs"]["passed"], false);
    let tail = failed["text"].as_str().unwrap();
    assert!(
        tail.contains("boom") && tail.starts_with("22\n") && !tail.contains("\n21\n"),
        "{tail}"
    );
    let handoff = of("handoff");
    assert!(
        handoff[0]["text"].as_str().unwrap().contains("exited 3"),
        "{handoff:?}"
    );
    let moves: Vec<String> = of("transition")
        .iter()
        .map(|e| format!("{}>{}", e["refs"]["from"], e["refs"]["to"]))
        .collect();
    assert_eq!(
        moves,
        [
            "\"todo\">\"red\"",
            "\"red\">\"green\"",
            "\"green\">\"redteam\"",
            "\"redteam\">\"approve\""
        ]
    );
    // The text form prints the same entries.
    let text = env.ok(&["task", "thread", "1"]);
    assert!(
        text.contains("[check] flow:") && text.contains("[transition] harness:"),
        "{text}"
    );
}

#[test]
fn an_owner_note_goes_into_the_next_dispatch_prompt_once() {
    let env = Env::flow("true");
    env.ok(&["task", "add", "Login"]);
    let said = env.ok(&["task", "note", "1", "use sqlite, not postgres"]);
    assert!(said.contains("next dispatch"), "{said}");
    env.ok(&["flow", "run", "1"]);
    let first = std::fs::read_to_string(env.path("t/stdin.1")).unwrap();
    assert!(
        first.contains("Owner feedback: use sqlite, not postgres"),
        "{first}"
    );
    assert!(first.contains("harness ctx load thread:0001"), "{first}");
    let second = std::fs::read_to_string(env.path("t/stdin.2")).unwrap();
    assert!(!second.contains("Owner feedback"), "{second}");
    let t = env.thread("1");
    let note = t.iter().find(|e| e["kind"] == "human_note").unwrap();
    assert_eq!(note["from"], "owner");
    assert!(t
        .iter()
        .any(|e| e["kind"] == "handoff" && e["refs"]["delivered"] == note["refs"]["id"]));
    // Notes on a task that does not exist are refused.
    assert!(!env.harness(&["task", "note", "9", "x"]).status.success());
}

#[test]
fn an_owner_note_reaches_the_inbox_of_a_session_working_on_the_task() {
    let env = Env::flow("true");
    env.ok(&["task", "add", "Login"]);
    let ws = harness_core::workspace::Workspace::at(env.workspace());
    let (id, paths) = harness_core::detached::create(&ws).unwrap();
    let mut state = harness_core::detached::State::new(&id, "m");
    state.status = harness_core::detached::Status::Working;
    state.task = Some(1);
    paths.write_state(&state).unwrap();
    let said = env.ok(&["task", "note", "1", "mind the edge case"]);
    assert!(said.contains(&format!("session {id}")), "{said}");
    let inbox = std::fs::read_to_string(paths.inbox()).unwrap();
    assert!(
        inbox.contains("Owner feedback: mind the edge case"),
        "{inbox}"
    );
    // Delivered already: the dispatch prompt does not repeat it.
    env.ok(&["flow", "run", "1"]);
    let first = std::fs::read_to_string(env.path("t/stdin.1")).unwrap();
    assert!(!first.contains("mind the edge case"), "{first}");
}

#[test]
fn the_thread_is_a_context_item_only_while_its_task_is_dispatched() {
    let env = Env::flow("test -f built");
    env.ok(&["task", "add", "Login"]);
    let exe = env!("CARGO_BIN_EXE_harness");
    env.hook(
        2,
        &format!(
            "touch built; {exe} ctx list > \"$HARNESS_TEST_DIR/ctx.during\"; \
             {exe} ctx load thread:0001 > \"$HARNESS_TEST_DIR/thread.during\""
        ),
    );
    env.ok(&["flow", "run", "1"]);
    let during = env.read("t/ctx.during");
    assert!(during.contains("thread:0001"), "{during}");
    let loaded = env.read("t/thread.during");
    assert!(loaded.contains("[attempt_started] flow:"), "{loaded}");
    assert!(!env.ok(&["ctx", "list"]).contains("thread:"));
    // Still loadable on demand afterwards.
    assert!(env
        .ok(&["ctx", "load", "thread:1"])
        .contains("[transition]"));
}

#[test]
fn the_board_has_columns_cards_status_and_colours() {
    let env = Env::flow("test -f built");
    env.ok(&["task", "add", "One"]);
    env.ok(&["task", "add", "Two"]);
    env.ok(&["task", "add", "Three"]);
    env.ok(&["task", "add", "Four"]);
    env.hook(2, "touch built");
    env.reply(1, "SIGNAL: done tests are red");
    env.ok(&["flow", "run", "1"]);
    env.ok(&["task", "move", "3", "blocked", "--note", "stuck"]);
    env.ok(&["task", "move", "4", "done"]);
    let b = env.board();
    let cols: Vec<&str> = b["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        cols,
        ["todo", "red", "green", "redteam", "approve", "blocked", "done"]
    );
    let one = card(&b, 1);
    assert_eq!(one["state"], "approve");
    assert_eq!(one["status"], "in_progress");
    assert_eq!(one["color"], "yellow");
    assert_eq!(one["waiting_for_human"], true);
    assert_eq!(one["last_signal"], "ok");
    assert!(
        (one["cost_usd"].as_f64().unwrap() - 0.03).abs() < 1e-9,
        "{one}"
    );
    let two = card(&b, 2);
    assert_eq!(
        (two["status"].clone(), two["color"].clone()),
        ("queued".into(), "grey".into())
    );
    assert_eq!(card(&b, 3)["color"], "red");
    assert_eq!(card(&b, 4)["color"], "green");
    assert_eq!(card(&b, 4)["status"], "done");
    let text = env.ok(&["board"]);
    assert!(text.contains("== approve ==\n0001 [yellow] One"), "{text}");
    assert!(text.contains("waiting for you"), "{text}");
}

#[test]
fn board_watch_prints_a_new_snapshot_on_every_change() {
    let env = Env::flow("true");
    env.ok(&["task", "add", "One"]);
    let (mut child, rx) = env.spawn_lines(&["board", "--json", "--watch"]);
    let first = next_line_where(&rx, |_| true);
    assert_eq!(card(&first, 1)["state"], "todo");
    env.ok(&["task", "move", "1", "green"]);
    let moved = next_line_where(&rx, |b| card(b, 1)["state"] == "green");
    assert_eq!(card(&moved, 1)["status"], "queued");
    env.ok(&["task", "move", "1", "blocked"]);
    let blocked = next_line_where(&rx, |b| card(b, 1)["state"] == "blocked");
    assert_eq!(card(&blocked, 1)["color"], "red");
    child.kill().unwrap();
    let _ = child.wait();
}

#[test]
fn thread_follow_prints_entries_as_they_are_added() {
    let env = Env::flow("true");
    env.ok(&["task", "add", "One"]);
    let (mut child, rx) = env.spawn_lines(&["task", "thread", "1", "--follow", "--json"]);
    env.ok(&["task", "note", "1", "hello there"]);
    let v = next_line_where(&rx, |e| e["kind"] == "human_note");
    assert_eq!(v["text"], "hello there");
    child.kill().unwrap();
    let _ = child.wait();
}

#[test]
fn the_conversation_of_a_task_is_built_from_its_transcripts() {
    let env = Env::flow("test -f built");
    env.ok(&["task", "add", "Login", "--body", "User can sign in."]);
    env.hook(2, "touch built");
    // Call 2 reads a file before it answers.
    std::fs::write(
        env.path("t/pre.2"),
        concat!(
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"tu1","name":"Read","input":{"file_path":"src/a.rs"}}],"usage":{}}}"#,
            "\n",
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"tu1","content":"line one of the file"}]}}"#,
            "\n"
        ),
    )
    .unwrap();
    env.ok(&["task", "note", "1", "keep it small"]);
    env.ok(&["flow", "run", "1"]);
    let ws = harness_core::workspace::Workspace::at(env.workspace());
    let turns = harness_core::conversation::for_task(&ws, 1).unwrap();
    let states: Vec<(&str, u32)> = turns
        .iter()
        .map(|t| (t.state.as_deref().unwrap(), t.attempt))
        .collect();
    assert_eq!(states, [("red", 1), ("green", 1), ("redteam", 1)]);
    assert!(
        turns[0].user.contains("Task 0001: Login"),
        "{}",
        turns[0].user
    );
    assert!(turns[0].user.contains("Owner feedback: keep it small"));
    assert_eq!(turns[0].assistant, "SIGNAL: done ok");
    assert_eq!(turns[0].agent.as_deref(), Some("tdd-red"));
    assert!((turns[0].cost_usd - 0.01).abs() < 1e-9);
    assert_eq!((turns[0].input_tokens, turns[0].output_tokens), (10, 5));
    let t = &turns[1];
    assert_eq!(t.tools.len(), 1);
    assert_eq!(t.tools[0].name, "Read");
    assert_eq!(t.tools[0].input, "src/a.rs");
    assert_eq!(
        t.tools[0].result_preview.as_deref(),
        Some("line one of the file")
    );
    assert_eq!(t.tools[0].result_chars, Some(20));
    assert!(turns[0].tools.is_empty());
    // Previews are cut when asked.
    let cut = harness_core::conversation::for_task_with(&ws, 1, 4).unwrap();
    assert_eq!(cut[1].tools[0].result_preview.as_deref(), Some("line..."));
}

#[test]
fn run_now_starts_a_flow_run_and_returns_before_it_ends() {
    let env = Env::flow("test -f built");
    env.ok(&["task", "add", "Login"]);
    env.hook(2, "touch built");
    // A wrapper that gives the child the test's fake claude, as the CLI tests do.
    let wrapper = env.path("run-harness.sh");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nexport HARNESS_CLAUDE_BIN='{}' HARNESS_TEST_DIR='{}' HARNESS_CATALOGUE_URL='file://{}' XDG_CACHE_HOME='{}' HARNESS_CLAUDE_VERSIONS='{}' HARNESS_STATE_DIR='{}'\nexec '{}' \"$@\"\n",
            env.path(env.bin).display(),
            env.path("t").display(),
            env.path("catalogue.json").display(),
            env.path("cache").display(),
            env.path("versions").display(),
            env.path("state").display(),
            env!("CARGO_BIN_EXE_harness"),
        ),
    )
    .unwrap();
    make_executable(&wrapper);
    let ws = harness_core::workspace::Workspace::at(env.workspace());
    let events = harness_core::events::watch(&ws);
    let log = harness_core::actions::run_now(&ws, &wrapper, 1).unwrap();
    assert!(log.ends_with(".harness/runs/flow-0001.log"));
    // Wait for the run through the live events, not by sleeping.
    let end = std::time::Instant::now() + Duration::from_secs(20);
    while harness_core::tasks::get(&ws, 1).unwrap().state != "approve" {
        let left = end.saturating_duration_since(std::time::Instant::now());
        events
            .recv_timeout(left)
            .expect("the run did not reach approval");
    }
    assert_eq!(env.calls(), 3);
    let out = std::fs::read_to_string(log).unwrap();
    assert!(out.contains("waiting for approval"), "{out}");
}

// ---- flow tiers, session continue, review groups, UI gates ----

fn dispatch_tags(env: &Env) -> Vec<String> {
    dispatch_records(env)
        .iter()
        .map(|r| {
            format!(
                "{}/{}",
                r["task"].as_str().unwrap(),
                r["agent"].as_str().unwrap()
            )
        })
        .collect()
}

/// A workflow whose per-task state is cheap and whose review state runs once per group.
fn group_workflow(env: &Env) {
    std::fs::write(
        env.workspace().join(".harness/workflows/g.toml"),
        "name='g'\n[[state]]\nid='implement'\nkind='agent'\nagent='implementer'\ncheck='true'\n\
         [[state]]\nid='review'\nkind='agent'\nagent='milestone-red-team'\nscope='milestone'\n\
         check='true'\nsignal_fails=true\nmax_attempts=2\n",
    )
    .unwrap();
}

fn add_g(env: &Env, title: &str, extra: &[&str]) {
    let mut args = vec!["task", "add", title, "--workflow", "g"];
    args.extend_from_slice(extra);
    env.ok(&args);
}

#[test]
fn init_ships_tiers_rubric_planner_prompt_allow_list_and_flow_config() {
    let env = Env::new();
    env.init_plain();
    let h = env.workspace().join(".harness");
    for wf in ["quick", "standard", "full", "tdd"] {
        assert!(h.join(format!("workflows/{wf}.toml")).is_file(), "{wf}");
    }
    let quick = std::fs::read_to_string(h.join("workflows/quick.toml")).unwrap();
    assert_eq!(quick.matches("[[state]]").count(), 1, "{quick}");
    assert!(quick.contains("agent = \"implementer\"") && quick.contains("{{checks.e2e}}"));
    let standard = std::fs::read_to_string(h.join("workflows/standard.toml")).unwrap();
    assert!(standard.contains("session = \"continue\""), "{standard}");
    assert!(
        !standard.contains("agent = \"red-team\""),
        "no per-task red team"
    );
    let full = std::fs::read_to_string(h.join("workflows/full.toml")).unwrap();
    assert!(full.contains("agent = \"red-team\"") && full.contains("kind = \"human\""));

    let planner = std::fs::read_to_string(h.join("agents/planner.md")).unwrap();
    let body = planner.split("---\n").nth(2).unwrap().trim();
    assert!(body.lines().count() <= 12, "{body}");
    assert!(body.contains("rubric:flow"), "{body}");
    assert!(planner.contains("model: sonnet"));

    let rubric = env.ok(&["ctx", "load", "rubric:flow"]);
    assert!(
        rubric.contains("to be tuned by the flow-ladder benchmark"),
        "{rubric}"
    );
    for word in ["quick", "standard", "full", "review_group", "ui"] {
        assert!(rubric.contains(word), "{word}: {rubric}");
    }
    assert!(h.join("prompts/flow-rubric.md").is_file());
    std::fs::write(h.join("prompts/flow-rubric.md"), "mine").unwrap();
    assert_eq!(env.ok(&["ctx", "load", "rubric:flow"]).trim(), "mine");
    env.ok(&["init"]);
    assert_eq!(
        std::fs::read_to_string(h.join("prompts/flow-rubric.md")).unwrap(),
        "mine"
    );

    let cfg = std::fs::read_to_string(h.join("harness.toml")).unwrap();
    assert!(
        cfg.contains("red_model = \"\"") && cfg.contains("redteam_model = \"\""),
        "{cfg}"
    );
    let doctor = env.ok(&["doctor"]);
    let allow = doctor.lines().find(|l| l.starts_with("allow:")).unwrap();
    for rule in [
        "Bash(mkdir:*)",
        "Bash(git add:*)",
        "Bash(git commit:*)",
        "Bash(git log:*)",
    ] {
        assert!(allow.contains(rule), "{rule}: {allow}");
    }
    assert!(
        !allow.contains("python") && !allow.contains("node"),
        "{allow}"
    );
}

#[test]
fn quick_is_one_implement_state_with_no_gate() {
    let env = Env::tiers("test -f built");
    env.ok(&[
        "task",
        "add",
        "Tiny",
        "--workflow",
        "quick",
        "--body",
        "It works.",
    ]);
    env.hook(1, "touch built");
    let out = env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "done", "{out}");
    assert_eq!(env.calls(), 1);
    assert!(prompt_of(&env.call(1)).contains("State: implement"));
    assert_eq!(dispatch_tags(&env), ["0001/implementer"]);
}

#[test]
fn standard_green_resumes_reds_session_and_the_frozen_tests_still_hold() {
    let env = Env::tiers("test -f built");
    env.ok(&["task", "add", "Login"]);
    assert!(env
        .ok(&["task", "show", "1"])
        .contains("workflow: standard"));
    env.hook(1, "mkdir -p e2e; echo a > e2e/a.test.js");
    env.hook(2, "echo changed > e2e/a.test.js; touch built");
    env.hook(3, "echo a > e2e/a.test.js");
    let out = env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "done", "{out}");
    assert_eq!(env.calls(), 3);
    assert!(!env.call(1).contains(&"--resume".to_string()));
    assert_eq!(
        flag_of(&env.call(2), "--resume"),
        "sess-1",
        "green continues red's session"
    );
    assert!(prompt_of(&env.call(3)).contains("tests that the red step wrote"));
    assert_eq!(flag_of(&env.call(3), "--resume"), "sess-2");
    assert_eq!(
        dispatch_tags(&env),
        ["0001/tdd-red", "0001/implementer", "0001/implementer"]
    );
}

#[test]
fn session_continue_is_rejected_where_there_is_nothing_to_continue() {
    let env = Env::tiers("true");
    let wf = env.workspace().join(".harness/workflows/bad.toml");
    std::fs::write(
        &wf,
        "name='bad'\n[[state]]\nid='a'\nkind='agent'\nagent='planner'\nsession='continue'\n",
    )
    .unwrap();
    env.ok(&["task", "add", "X", "--workflow", "bad"]);
    let out = env.harness(&["flow", "run", "1"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("session"), "{}", stderr(&out));
}

#[test]
fn a_group_of_three_tasks_gets_one_review_call_with_the_base_and_the_task_list() {
    let env = Env::tiers("true");
    let base = env.git_init();
    group_workflow(&env);
    for t in ["One", "Two", "Three"] {
        add_g(
            &env,
            t,
            &["--milestone", "m1", "--body", &format!("{t} works.")],
        );
    }
    let out = env.ok(&["flow", "run", "--all"]);
    assert_eq!(env.calls(), 4, "{out}");
    assert_eq!(
        dispatch_tags(&env),
        [
            "0001/implementer",
            "0002/implementer",
            "0003/implementer",
            "0003/milestone-red-team"
        ]
    );
    let p = prompt_of(&env.call(4)).to_string();
    for needle in [
        "m1",
        "0001",
        "0002",
        "0003",
        "Three works.",
        &base,
        "git diff",
        "Review: light",
    ] {
        assert!(p.contains(needle), "{needle}: {p}");
    }
    assert_eq!(env.task_state("0003"), "done");
    let rec = env.ws_file(".harness/runs/milestones/m1.json");
    assert!(
        rec.contains(&base) && rec.contains("\"reviewed\":true"),
        "{rec}"
    );
    // Nothing runs a second time.
    let again = env.ok(&["flow", "run", "--all"]);
    assert_eq!(env.calls(), 4, "{again}");
}

#[test]
fn review_none_skips_the_red_team_and_a_single_task_run_never_reviews() {
    let env = Env::tiers("true");
    group_workflow(&env);
    for t in ["One", "Two"] {
        add_g(&env, t, &["--milestone", "m1", "--review", "none"]);
    }
    env.ok(&["flow", "--help"]);
    env.ok(&["flow", "run", "--all"]);
    assert_eq!(env.calls(), 2);
    assert!(!dispatch_tags(&env).iter().any(|t| t.contains("red-team")));

    let env = Env::tiers("true");
    group_workflow(&env);
    add_g(&env, "One", &["--milestone", "m1"]);
    env.ok(&["flow", "run", "1"]);
    assert_eq!(env.calls(), 1, "only --all runs the review");
}

#[test]
fn review_groups_split_a_milestone_and_the_full_level_reaches_the_prompt() {
    let env = Env::tiers("true");
    group_workflow(&env);
    add_g(
        &env,
        "One",
        &[
            "--milestone",
            "m1",
            "--review-group",
            "a",
            "--review",
            "full",
        ],
    );
    add_g(&env, "Two", &["--milestone", "m1", "--review-group", "a"]);
    add_g(&env, "Three", &["--milestone", "m1", "--review-group", "b"]);
    env.ok(&["flow", "run", "--all"]);
    assert_eq!(
        dispatch_tags(&env),
        [
            "0001/implementer",
            "0002/implementer",
            "0002/milestone-red-team",
            "0003/implementer",
            "0003/milestone-red-team"
        ]
    );
    assert!(prompt_of(&env.call(3)).contains("Review: full"));
    assert!(prompt_of(&env.call(5)).contains("Review: light"));
    assert!(
        !prompt_of(&env.call(3)).contains("Three"),
        "group b is not in group a's review"
    );
}

#[test]
fn changes_needed_with_a_fix_task_reruns_the_review_after_the_fix() {
    let env = Env::tiers("true");
    group_workflow(&env);
    add_g(&env, "One", &["--milestone", "m1"]);
    add_g(&env, "Two", &["--milestone", "m1"]);
    env.hook(3, "harness task add 'Fix empty name' --workflow g --milestone m1 --body 'Empty name crashes.'");
    env.reply(3, "SIGNAL: changes_needed empty name crashes");
    let out = env.ok(&["flow", "run", "--all"]);
    assert_eq!(
        dispatch_tags(&env),
        [
            "0001/implementer",
            "0002/implementer",
            "0002/milestone-red-team",
            "0003/implementer",
            "0003/milestone-red-team"
        ],
        "{out}"
    );
    let p = prompt_of(&env.call(3)).to_string();
    assert!(
        p.contains("--milestone m1"),
        "the agent is told the flags for fix tasks: {p}"
    );
    assert!(env.ok(&["task", "show", "3"]).contains("milestone: m1"));
    assert_eq!(env.task_state("0003"), "done");
    assert!(out.contains("all tasks done"), "{out}");
}

#[test]
fn changes_needed_without_a_fix_task_blocks_the_group_and_stops_the_run() {
    let env = Env::tiers("true");
    group_workflow(&env);
    add_g(&env, "One", &["--milestone", "m1"]);
    add_g(&env, "Other", &[]);
    env.reply(2, "SIGNAL: changes_needed it is broken");
    let out = env.ok(&["flow", "run", "--all"]);
    assert!(out.contains("review of m1 is blocked"), "{out}");
    assert_eq!(env.task_state("0002"), "todo");
    let again = env.ok(&["flow", "run", "--all"]);
    assert!(again.contains("review of m1 is blocked"), "{again}");
    assert_eq!(env.calls(), 2);
}

#[test]
fn task_frontmatter_keeps_milestone_group_review_and_ui_and_rejects_bad_values() {
    let env = Env::tiers("true");
    env.ok(&[
        "task",
        "add",
        "Shown",
        "--milestone",
        "m1",
        "--review-group",
        "g1",
        "--review",
        "full",
        "--ui",
    ]);
    let shown = env.ok(&["task", "show", "1"]);
    for line in [
        "milestone: m1",
        "review_group: g1",
        "review: full",
        "ui: true",
    ] {
        assert!(shown.contains(line), "{line}: {shown}");
    }
    assert!(!env
        .harness(&["task", "add", "Bad", "--review", "sometimes"])
        .status
        .success());
    env.ok(&["task", "add", "Plain"]);
    let plain = env.ok(&["task", "show", "2"]);
    assert!(
        !plain.contains("milestone:") && !plain.contains("ui:"),
        "{plain}"
    );
}

#[test]
fn plan_flow_forces_the_tier_of_the_tasks_the_planner_adds() {
    let env = Env::tiers("true");
    env.hook(
        1,
        "harness task add 'A' --workflow full; harness task add 'B'",
    );
    env.ok(&["plan", "build it", "--flow", "quick"]);
    let list = env.ok(&["task", "list"]);
    assert_eq!(list.lines().count(), 2, "{list}");
    for id in ["1", "2"] {
        assert!(env.ok(&["task", "show", id]).contains("workflow: quick"));
    }
    assert!(prompt_of(&env.call(1)).contains("quick"));

    let env = Env::tiers("true");
    env.hook(1, "harness task add 'A' --workflow full");
    env.ok(&["plan", "build it"]);
    assert!(
        env.ok(&["task", "show", "1"]).contains("workflow: full"),
        "auto keeps the planner's pick"
    );
    assert!(!env
        .harness(&["plan", "x", "--flow", "huge"])
        .status
        .success());
    assert!(env.calls() == 1);
}

#[test]
fn plan_uses_the_configured_flow_tier_and_the_flag_still_wins() {
    let set_tier = |env: &Env, tier: &str| {
        let cfg = env.workspace().join(".harness/harness.toml");
        let text = std::fs::read_to_string(&cfg).unwrap();
        assert!(
            text.contains("tier = \"auto\""),
            "the init template has the default"
        );
        std::fs::write(
            &cfg,
            text.replace("tier = \"auto\"", &format!("tier = \"{tier}\"")),
        )
        .unwrap();
    };
    let env = Env::tiers("true");
    set_tier(&env, "standard");
    env.hook(1, "harness task add 'A' --workflow full");
    env.ok(&["plan", "build it"]);
    assert!(
        env.ok(&["task", "show", "1"])
            .contains("workflow: standard"),
        "the configured tier is forced when no flag is given"
    );
    let env = Env::tiers("true");
    set_tier(&env, "standard");
    env.hook(1, "harness task add 'A'");
    env.ok(&["plan", "build it", "--flow", "quick"]);
    assert!(
        env.ok(&["task", "show", "1"]).contains("workflow: quick"),
        "the flag wins"
    );
    let env = Env::tiers("true");
    set_tier(&env, "sometimes");
    env.hook(1, "harness task add 'A' --workflow full");
    env.ok(&["plan", "build it"]);
    assert!(
        env.ok(&["task", "show", "1"]).contains("workflow: full"),
        "an unknown tier is auto"
    );
}

#[test]
fn flow_models_override_the_red_and_review_roles_only_when_set() {
    let env = Env::tiers("test -f built");
    let cfg = env.workspace().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(
        &cfg,
        text.replace("red_model = \"\"", "red_model = \"haiku\"")
            .replace("redteam_model = \"\"", "redteam_model = \"opus\""),
    )
    .unwrap();
    env.ok(&["task", "add", "Login"]);
    env.hook(2, "touch built");
    env.ok(&["flow", "run", "1"]);
    assert_eq!(flag_of(&env.call(1), "--model"), "haiku");
    assert_eq!(flag_of(&env.call(2), "--model"), "sonnet");

    let env = Env::tiers("true");
    group_workflow(&env);
    let cfg = env.workspace().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(
        &cfg,
        text.replace("redteam_model = \"\"", "redteam_model = \"opus\""),
    )
    .unwrap();
    add_g(&env, "One", &["--milestone", "m1"]);
    env.ok(&["flow", "run", "--all"]);
    assert_eq!(flag_of(&env.call(1), "--model"), "sonnet");
    assert_eq!(flag_of(&env.call(2), "--model"), "opus");
}

#[test]
fn ui_tasks_get_the_quick_card_inline_and_others_do_not() {
    let env = Env::tiers("true");
    env.ok(&["task", "add", "Screen", "--workflow", "quick", "--ui"]);
    env.ok(&["task", "add", "Backend", "--workflow", "quick"]);
    env.ok(&["flow", "run", "--all"]);
    let ui = prompt_of(&env.call(1)).to_string();
    assert!(ui.contains("UI-10") && ui.contains("UI-33"), "{ui}");
    assert!(ui.contains("design:ui"), "points at the full guide: {ui}");
    assert!(ui.lines().count() < 80, "the card is short");
    assert!(
        !ui.contains("UI-11 (must) Set type"),
        "only the card, not the guide"
    );
    assert!(
        !prompt_of(&env.call(2)).contains("UI-10"),
        "{}",
        prompt_of(&env.call(2))
    );
}

#[test]
fn an_egui_project_gets_the_egui_card_and_a_workspace_card_wins() {
    let env = Env::tiers("true");
    std::fs::write(
        env.workspace().join("Cargo.toml"),
        "[dependencies]\neframe = \"0.31\"\n",
    )
    .unwrap();
    env.ok(&["task", "add", "Screen", "--workflow", "quick", "--ui"]);
    env.ok(&["flow", "run", "1"]);
    let p = prompt_of(&env.call(1)).to_string();
    assert!(p.contains("theme.rs") && p.contains("Color32"), "{p}");

    std::fs::create_dir_all(env.workspace().join(".harness/design")).unwrap();
    std::fs::write(
        env.workspace().join(".harness/design/egui-card.md"),
        "MY CARD UI-77",
    )
    .unwrap();
    env.ok(&["task", "move", "1", "todo"]);
    env.ok(&["flow", "run", "1"]);
    assert!(prompt_of(&env.call(2)).contains("MY CARD UI-77"));
}

#[test]
fn the_ui_check_gates_ui_tasks_in_standard_and_full_only_when_configured() {
    let env = Env::tiers("test -f built");
    env.set_check("ui", "echo run >> ui.log; test -f clean");
    env.ok(&["task", "add", "Screen", "--ui"]);
    env.ok(&["task", "add", "Backend", "--workflow", "quick"]);
    env.hook(2, "touch built");
    env.hook(3, "touch clean");
    let out = env.ok(&["flow", "run", "--all"]);
    // red, green (ui check fails), green again (passes); then the plain task is not gated.
    assert_eq!(env.task_state("0001"), "done", "{out}");
    assert_eq!(env.task_state("0002"), "done", "{out}");
    let retry = prompt_of(&env.call(3)).to_string();
    assert!(
        retry.contains("ui check") && retry.contains("exited 1"),
        "{retry}"
    );
    assert_eq!(
        env.ws_file("ui.log").lines().count(),
        2,
        "twice for the ui task, never for the other"
    );

    // Without a [checks] ui entry nothing is gated and the workflow still loads.
    let env = Env::tiers("test -f built");
    let cfg = env.workspace().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(
        &cfg,
        text.lines()
            .filter(|l| !l.starts_with("ui ="))
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    env.ok(&["task", "add", "Screen", "--ui"]);
    env.hook(2, "touch built");
    env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "done");
    let full =
        std::fs::read_to_string(env.workspace().join(".harness/workflows/full.toml")).unwrap();
    assert!(full.contains("ui_check"));
}

#[test]
fn init_adds_the_ui_check_for_web_projects_only() {
    let env = Env::new();
    env.init_plain();
    assert!(env
        .ws_file(".harness/harness.toml")
        .contains("ui = \"harness ui-check\""));
    let rust = Env::new();
    std::fs::write(rust.workspace().join("Cargo.toml"), "").unwrap();
    rust.init_plain();
    assert!(!rust.ws_file(".harness/harness.toml").contains("ui-check"));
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
    let out = env.harness(&argv);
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

#[test]
fn the_review_prompt_of_a_ui_group_carries_the_card_and_the_screenshot_instructions() {
    let env = Env::tiers("true");
    group_workflow(&env);
    add_g(
        &env,
        "Screen",
        &["--milestone", "m1", "--ui", "--review", "full"],
    );
    env.ok(&["flow", "run", "--all"]);
    let p = prompt_of(&env.call(2)).to_string();
    assert!(p.contains("UI: yes") && p.contains("Review: full"), "{p}");
    assert!(
        p.contains("UI-10"),
        "the card rides in the review prompt: {p}"
    );
    let agent = env.ws_file(".harness/agents/milestone-red-team.md");
    for word in ["harness design shots", "1440", "390", "rule id"] {
        assert!(agent.contains(word), "{word}: {agent}");
    }
}

// ---- auto mode: per-task model, price-ranked escalation, router; built-in canary corpus ----

/// Tiers workspace with the test catalogue (haiku 1.0 < sonnet 3.0 < opus 15.0) whose workflow
/// roles all say `model: auto`. Families resolve to claude-{haiku,sonnet,opus}-9-1.
fn auto_env(e2e: &str) -> Env {
    let env = Env::tiers(e2e);
    env.catalogue(CATALOGUE);
    env.seed_fingerprint();
    // These tests exercise the whole ladder; the shipped ceiling is sonnet.
    let cfg = env.workspace().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(
        &cfg,
        text.replace("ceiling = \"sonnet\"", "ceiling = \"opus\""),
    )
    .unwrap();
    // The fake agent edits a file on every call, as a working one does.
    std::fs::write(env.path("t/edits"), "").unwrap();
    for role in ["implementer", "tdd-red", "red-team", "milestone-red-team"] {
        let f = env.workspace().join(format!(".harness/agents/{role}.md"));
        let text = std::fs::read_to_string(&f).unwrap();
        std::fs::write(&f, text.replacen("model: sonnet", "model: auto", 1)).unwrap();
    }
    env
}

fn handoffs(env: &Env, id: &str) -> Vec<String> {
    env.thread(id)
        .iter()
        .filter(|e| e["kind"] == "handoff")
        .map(|e| e["text"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn an_auto_role_runs_on_the_tasks_model_and_task_add_takes_model() {
    let env = auto_env("test -f built");
    env.ok(&[
        "task",
        "add",
        "Tiny",
        "--workflow",
        "quick",
        "--model",
        "haiku",
    ]);
    assert!(env.ok(&["task", "show", "1"]).contains("model: haiku"));
    env.hook(1, "touch built");
    env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "done");
    assert_eq!(flag_of(&env.call(1), "--model"), "claude-haiku-9-1");
    assert!(handoffs(&env, "1").is_empty());
    assert!(dispatch_records(&env)[0].get("escalated_from").is_none());
}

#[test]
fn a_task_without_a_model_starts_on_the_floor() {
    let env = auto_env("true");
    env.ok(&["task", "add", "Tiny", "--workflow", "quick"]);
    env.ok(&["flow", "run", "1"]);
    assert_eq!(flag_of(&env.call(1), "--model"), "claude-haiku-9-1");
}

#[test]
fn a_failed_check_escalates_the_next_attempt_one_rung_by_price_in_a_fresh_session() {
    let env = auto_env("test -f built");
    env.ok(&[
        "task",
        "add",
        "Tiny",
        "--workflow",
        "quick",
        "--model",
        "haiku",
    ]);
    env.hook(3, "touch built");
    env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "done");
    assert_eq!(env.calls(), 3);
    assert_eq!(flag_of(&env.call(1), "--model"), "claude-haiku-9-1");
    // the first capability failure is retried on the same model, with the feedback
    assert_eq!(flag_of(&env.call(2), "--model"), "claude-haiku-9-1");
    let second = env.call(3);
    assert_eq!(flag_of(&second, "--model"), "claude-sonnet-9-1");
    assert!(
        !second.contains(&"--resume".to_string()),
        "a session cannot change model: {second:?}"
    );
    let h = handoffs(&env, "1");
    assert!(
        h.iter()
            .any(|t| t.starts_with("escalated haiku \u{2192} sonnet after: check failed")),
        "{h:?}"
    );
    let recs = dispatch_records(&env);
    assert!(recs[0].get("escalated_from").is_none());
    assert!(recs[1].get("escalated_from").is_none());
    assert_eq!(recs[2]["escalated_from"], "haiku");
    let out = env.ok(&["stats", "--by", "escalation"]);
    let row = |k: &str| out.lines().find(|l| l.starts_with(k)).unwrap().to_string();
    assert!(row("from haiku").contains(" 1 "), "{out}");
    assert!(row("none").contains(" 2 "), "{out}");
}

// ---- named models and mixed backends: pi and a custom Claude Code endpoint on the ladder ----

const QWEN4: &str = "[models.qwen4]
backend = \"pi\"
base_url = \"http://127.0.0.1:18764/v1\"
model = \"qwen4-35b-a3b\"
thinking = \"high\"
thinking_format = \"qwen-chat-template\"
max_tokens = 65536
context_window = 131072
sampling = { temperature = 1.0, top_p = 0.95, top_k = 20 }
";

/// An auto workspace whose ladder starts on `first`; the sandbox is off (the fakes live outside
/// the workspace), which the tests of the sandbox's own rules turn back on.
fn ladder_env(e2e: &str, models: &str, ladder: &str) -> Env {
    let env = auto_env(e2e);
    set_sandbox(&env, false);
    let cfg = env.workspace().join(".harness/harness.toml");
    let old = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg, format!("{old}\n{models}")).unwrap();
    append_config(&env, &format!("[auto]\nladder = {ladder}"));
    env
}

fn pi_argv(env: &Env, n: u32) -> Vec<String> {
    let raw = std::fs::read_to_string(env.path(&format!("t/pi-argv.{n}"))).unwrap();
    let mut parts: Vec<String> = raw.split('\0').map(String::from).collect();
    parts.pop();
    parts
}

#[test]
fn a_pi_model_on_the_floor_fails_twice_and_the_task_goes_up_to_claude() {
    let env = ladder_env("test -f built", QWEN4, "[\"qwen4\", \"haiku\", \"sonnet\"]");
    env.ok(&["task", "add", "Tiny", "--workflow", "quick"]);
    env.hook(1, "touch built");
    env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "done");
    // pi ran the floor twice (the check failed, was retried with the feedback, failed again).
    assert_eq!(
        std::fs::read_to_string(env.path("t/pn")).unwrap().trim(),
        "2"
    );
    let a = pi_argv(&env, 1);
    assert_eq!(flag_of(&a, "--model"), "qwen4-35b-a3b");
    assert_eq!(flag_of(&a, "--provider"), "harness");
    assert_eq!(flag_of(&a, "--thinking"), "high");
    assert_eq!(flag_of(&a, "--tools"), "read,edit,write,bash");
    assert!(a.contains(&"--no-session".to_string()) && a.contains(&"--mode".to_string()));
    // The task text came on stdin, in the task's workspace, with its own provider file.
    assert!(std::fs::read_to_string(env.path("t/pi-stdin.1"))
        .unwrap()
        .contains("Tiny"));
    let e = std::fs::read_to_string(env.path("t/pi-env.1")).unwrap();
    assert!(e.contains("/.harness/tmp/pi/qwen4"), "{e}");
    let models = env.ws_file(".harness/tmp/pi/qwen4/models.json");
    let m: serde_json::Value = serde_json::from_str(&models).unwrap();
    let p = &m["providers"]["harness"];
    assert_eq!(p["baseUrl"], "http://127.0.0.1:18764/v1");
    let model = &p["models"][0];
    assert_eq!(model["maxTokens"], 65536);
    assert_eq!(model["samplingParams"]["top_k"], 20);
    assert_eq!(model["compat"]["thinkingFormat"], "qwen-chat-template");
    // Then Claude's haiku took over, in a session of its own.
    assert_eq!(flag_of(&env.call(1), "--model"), "claude-haiku-9-1");
    assert!(!env.call(1).contains(&"--resume".to_string()));
    let h = handoffs(&env, "1");
    assert!(
        h.iter()
            .any(|t| t.starts_with("escalated qwen4 \u{2192} haiku after: check failed")),
        "{h:?}"
    );
    let recs = dispatch_records(&env);
    assert_eq!(recs[0]["backend"], "qwen4");
    assert_eq!(recs[0]["cost_usd"], 0.0);
    assert_eq!(recs[0]["input_tokens"], 220);
    assert_eq!(recs[0]["output_tokens"], 30);
    assert_eq!(recs[0]["tool_counts"]["Edit"], 1);
    assert_eq!(recs[2]["backend"], "claude");
    assert_eq!(recs[2]["escalated_from"], "qwen4");
}

#[test]
fn a_pi_model_that_cannot_be_reached_hands_the_task_up_at_once() {
    let env = ladder_env("test -f built", QWEN4, "[\"qwen4\", \"haiku\"]");
    env.ok(&["task", "add", "Tiny", "--workflow", "quick"]);
    env.hook(1, "touch built");
    // The server is down: pi settles with an error message and no text.
    std::fs::write(env.path("t/pierror.1"), "").unwrap();
    env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "done");
    assert_eq!(
        std::fs::read_to_string(env.path("t/pn")).unwrap().trim(),
        "1"
    );
    assert_eq!(flag_of(&env.call(1), "--model"), "claude-haiku-9-1");
    let h = handoffs(&env, "1");
    assert!(h.iter().any(|t| t.contains("Connection error.")), "{h:?}");
}

#[test]
fn the_floor_that_only_reads_is_stopped_after_the_set_number_of_tool_calls() {
    let env = ladder_env("test -f built", QWEN4, "[\"qwen4\", \"haiku\"]");
    append_config(&env, "[auto]\nfloor_first_edit_calls = 3");
    env.ok(&["task", "add", "Tiny", "--workflow", "quick"]);
    env.hook(1, "touch built");
    // Haiku (the first claude call) makes its edit; a pi that reads forever is stopped.
    let mut reads = String::new();
    for i in 1..=5 {
        reads.push_str(&format!(
            "{{\"type\":\"message_end\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"toolCall\",\"id\":\"r{i}\",\"name\":\"read\",\"arguments\":{{\"path\":\"f{i}\"}}}}],\"usage\":{{\"input\":1,\"output\":1}}}}}}\n\
             {{\"type\":\"tool_execution_end\",\"toolCallId\":\"r{i}\",\"toolName\":\"read\",\"result\":{{\"content\":[]}},\"isError\":false}}\n"
        ));
    }
    std::fs::write(env.path("t/pipre.1"), reads).unwrap();
    env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "done");
    let h = handoffs(&env, "1");
    assert!(h.iter().any(|t| t.contains("stalled on qwen4")), "{h:?}");
}

#[test]
fn a_claude_model_with_a_base_url_runs_the_same_cli_against_that_server_for_free() {
    let local = "[models.local]
backend = \"claude\"
base_url = \"http://127.0.0.1:18764\"
model = \"qwen4-35b-a3b\"
effort = \"high\"
env = { ANTHROPIC_AUTH_TOKEN = \"real-token\" }
";
    let env = ladder_env("true", local, "[\"local\", \"sonnet\"]");
    env.ok(&["task", "add", "Tiny", "--workflow", "quick"]);
    env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "done");
    let a = env.call(1);
    assert_eq!(flag_of(&a, "--model"), "qwen4-35b-a3b");
    assert_eq!(flag_of(&a, "--effort"), "high");
    // Hooks, the write guard and the sandbox settings are the same; the dollar limit, which
    // counts in Anthropic's prices, is left off.
    assert!(a.contains(&"--disallowedTools".to_string()));
    assert!(!a.contains(&"--max-budget-usd".to_string()), "{a:?}");
    let e = std::fs::read_to_string(env.path("t/aenv.1")).unwrap();
    for want in [
        "ANTHROPIC_BASE_URL=http://127.0.0.1:18764",
        "ANTHROPIC_MODEL=qwen4-35b-a3b",
        "ANTHROPIC_SMALL_FAST_MODEL=qwen4-35b-a3b",
        "ANTHROPIC_DEFAULT_HAIKU_MODEL=qwen4-35b-a3b",
        "ANTHROPIC_AUTH_TOKEN=real-token",
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1",
    ] {
        assert!(e.lines().any(|l| l == want), "{want} in {e}");
    }
    // The fake reports $0.01; the model has no price, so the call costs nothing.
    let recs = dispatch_records(&env);
    assert_eq!(recs[0]["backend"], "local");
    assert_eq!(recs[0]["cost_usd"], 0.0);
    // A built-in model gets none of it.
    let sonnet_env = std::fs::read_to_string(env.path("t/aenv.2")).unwrap_or_default();
    assert!(!sonnet_env.contains("ANTHROPIC_BASE_URL"), "{sonnet_env}");
}

#[test]
fn a_priced_endpoint_model_costs_what_its_tokens_cost() {
    let local = "[models.local]
backend = \"claude\"
base_url = \"http://127.0.0.1:18764\"
price_in = 1000000.0
price_out = 0.0
";
    let env = ladder_env("true", local, "[\"local\", \"sonnet\"]");
    env.ok(&["task", "add", "Tiny", "--workflow", "quick"]);
    env.ok(&["flow", "run", "1"]);
    // The fake's result carries 10 input tokens: one dollar each at this price.
    assert_eq!(dispatch_records(&env)[0]["cost_usd"], 10.0);
    assert_eq!(flag_of(&env.call(1), "--model"), "local");
}

#[cfg(target_os = "linux")]
#[test]
fn pi_is_not_started_when_its_sandbox_cannot_start_and_fail_if_unavailable_is_set() {
    let env = ladder_env("true", QWEN4, "[\"qwen4\", \"haiku\"]");
    let cfg = env.workspace().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    // Sandbox wanted and required; no bubblewrap on this PATH.
    let text = text
        .replacen("enabled = false", "enabled = true", 1)
        .replace("fail_if_unavailable = false", "fail_if_unavailable = true");
    std::fs::write(&cfg, text).unwrap();
    env.ok(&["task", "add", "Tiny", "--workflow", "quick"]);
    let mut cmd = harness_cmd();
    cmd.args(["flow", "run", "1"])
        .current_dir(env.workspace())
        .env("HARNESS_CLAUDE_BIN", env.path("fake-flow"))
        .env("HARNESS_PI_BIN", env.path("fake-pi"))
        .env("HARNESS_TEST_DIR", env.path("t"))
        .env("PATH", env.path("no-such-bin"));
    env.isolate(&mut cmd);
    let out = cmd.output().unwrap();
    let all = format!(
        "{}{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
        env.ws_file(".harness/tasks/0001.thread.jsonl")
    );
    assert!(!env.path("t/pn").exists(), "pi must not have run: {all}");
    assert!(all.contains("bubblewrap is not installed"), "{all}");
    assert!(all.contains("fail_if_unavailable"), "{all}");
}

#[test]
fn the_old_floor_and_ceiling_keys_still_make_the_ladder() {
    let env = auto_env("test -f built");
    env.ok(&["task", "add", "Tiny", "--workflow", "quick"]);
    env.hook(3, "touch built");
    env.ok(&["flow", "run", "1"]);
    // haiku, haiku again, then sonnet: no ladder key anywhere.
    assert!(!env
        .ws_file(".harness/harness.toml")
        .lines()
        .any(|l| l.starts_with("ladder = [\"")));
    assert_eq!(flag_of(&env.call(3), "--model"), "claude-sonnet-9-1");
}

#[test]
fn escalation_never_passes_the_ceiling_and_the_session_is_kept() {
    let env = auto_env("test -f built");
    let cfg = env.workspace().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(
        &cfg,
        text.replace("ceiling = \"opus\"", "ceiling = \"sonnet\""),
    )
    .unwrap();
    env.ok(&[
        "task",
        "add",
        "Tiny",
        "--workflow",
        "quick",
        "--model",
        "sonnet",
    ]);
    env.hook(2, "touch built");
    env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "done");
    assert_eq!(flag_of(&env.call(2), "--model"), "claude-sonnet-9-1");
    assert_eq!(flag_of(&env.call(2), "--resume"), "sess-1");
    assert!(handoffs(&env, "1")
        .iter()
        .all(|t| !t.starts_with("escalated")));
    assert!(dispatch_records(&env)[1].get("escalated_from").is_none());
}

#[test]
fn a_repeated_capability_failure_escalates_one_rung_at_a_time() {
    let env = auto_env("false");
    env.ok(&[
        "task",
        "add",
        "Tiny",
        "--workflow",
        "quick",
        "--model",
        "haiku",
    ]);
    env.ok(&["flow", "run", "1"]);
    // quick allows 3 attempts: a capability failure repeats on haiku, then sonnet; blocked.
    assert_eq!(env.task_state("0001"), "blocked");
    let models: Vec<String> = (1..=3)
        .map(|n| flag_of(&env.call(n), "--model").to_string())
        .collect();
    assert_eq!(
        models,
        ["claude-haiku-9-1", "claude-haiku-9-1", "claude-sonnet-9-1"]
    );
    assert_eq!(
        handoffs(&env, "1")
            .iter()
            .filter(|t| t.starts_with("escalated"))
            .count(),
        1
    );
}

#[test]
fn a_reviewers_first_complaint_is_retried_on_the_same_model_and_reviews_run_on_at_least_sonnet() {
    let env = auto_env("test -f built");
    let wfs = env.workspace().join(".harness/workflows");
    std::fs::copy(wfs.join("full.toml"), wfs.join("standard.toml")).unwrap();
    env.ok(&["task", "add", "Login", "--model", "haiku"]);
    env.hook(2, "touch built");
    env.reply(3, "SIGNAL: changes_needed empty name crashes");
    env.ok(&["flow", "run", "1"]);
    // red, green, redteam (changes needed) -> green, redteam: a reviewer's first complaint is
    // retried on the same model.
    assert_eq!(env.calls(), 5);
    let model = |n| flag_of(&env.call(n), "--model").to_string();
    assert_eq!(model(1), "claude-haiku-9-1");
    assert_eq!(model(2), "claude-haiku-9-1");
    assert_eq!(model(3), "claude-sonnet-9-1", "review: max(task, sonnet)");
    assert_eq!(
        model(4),
        "claude-haiku-9-1",
        "first failure: same-model retry"
    );
    assert_eq!(model(5), "claude-sonnet-9-1");
    let h = handoffs(&env, "1");
    assert!(h.iter().all(|t| !t.starts_with("escalated")), "{h:?}");
    assert!(
        h.iter().any(|t| t.contains("first capability failure")),
        "{h:?}"
    );
    assert_eq!(env.task_state("0001"), "approve");
}

#[test]
fn a_group_review_runs_on_the_higher_of_the_groups_models_and_sonnet() {
    let env = auto_env("true");
    group_workflow(&env);
    add_g(&env, "One", &["--milestone", "m1", "--model", "haiku"]);
    env.ok(&["flow", "run", "--all"]);
    assert_eq!(flag_of(&env.call(1), "--model"), "claude-haiku-9-1");
    assert_eq!(flag_of(&env.call(2), "--model"), "claude-sonnet-9-1");

    let env = auto_env("true");
    group_workflow(&env);
    add_g(&env, "One", &["--milestone", "m1", "--model", "haiku"]);
    add_g(&env, "Two", &["--milestone", "m1", "--model", "opus"]);
    env.ok(&["flow", "run", "--all"]);
    assert_eq!(flag_of(&env.call(3), "--model"), "claude-opus-9-1");
}

#[test]
fn a_role_with_its_own_model_ignores_auto_and_never_escalates_the_task() {
    let env = auto_env("test -f built");
    let f = env.workspace().join(".harness/agents/implementer.md");
    let text = std::fs::read_to_string(&f).unwrap();
    std::fs::write(&f, text.replacen("model: auto", "model: opus", 1)).unwrap();
    env.ok(&[
        "task",
        "add",
        "Tiny",
        "--workflow",
        "quick",
        "--model",
        "haiku",
    ]);
    env.hook(2, "touch built");
    env.ok(&["flow", "run", "1"]);
    assert_eq!(flag_of(&env.call(1), "--model"), "claude-opus-9-1");
    assert_eq!(flag_of(&env.call(2), "--model"), "claude-opus-9-1");
    assert!(handoffs(&env, "1")
        .iter()
        .all(|t| !t.starts_with("escalated")));
}

#[test]
fn auto_without_a_task_uses_the_planner_family() {
    let env = Env::new();
    env.catalogue(CATALOGUE);
    env.init_plain();
    set_toml(
        &env,
        &toml_text(&env).replacen("model = \"sonnet\"", "model = \"auto\"", 1),
    );
    env.ok(&["ask", "hi"]);
    assert_eq!(flag_of(&env.argv(), "--model"), "claude-sonnet-9-1");
}

#[test]
fn the_advisor_says_which_role_escalated_in_how_many_tasks() {
    let env = Env::full(CATALOGUE);
    let rows: Vec<String> = [("0001", true), ("0002", true), ("0003", false)]
        .iter()
        .map(|(t, esc)| {
            dispatch_line(
                "2026-12-01T10:00:00Z",
                &format!("s{t}"),
                "claude-sonnet-9-1",
                500,
                "{\"Bash\":2}",
                &format!(
                    ",\"task\":\"{t}\",\"state\":\"implement\",\"agent\":\"implementer\"{}",
                    if *esc {
                        ",\"escalated_from\":\"haiku\""
                    } else {
                        ""
                    }
                ),
            )
        })
        .collect();
    write_dispatches(&env, &rows);
    let out = env.ok(&["advise"]);
    assert!(
        out.contains("hint[escalation] .harness/agents/implementer.md (model): role implementer escalated in 2 of 3 tasks: consider starting it on sonnet"),
        "{out}"
    );
}

#[test]
fn init_ships_the_router_prompt_and_the_rubric_has_a_model_section() {
    let env = Env::new();
    env.init_plain();
    let router = env.ws_file(".harness/prompts/router.md");
    assert!(router.lines().count() <= 8, "{router}");
    assert!(router.contains("MODEL: <family>"), "{router}");
    assert!(
        router.trim_end().ends_with("KIND: <ask|research|build>"),
        "{router}"
    );
    let rubric = env.ok(&["ctx", "load", "rubric:flow"]);
    let model = rubric
        .split("## Model")
        .nth(1)
        .unwrap()
        .split("\n## ")
        .next()
        .unwrap();
    for w in [
        "haiku",
        "sonnet",
        "opus",
        "to be tuned by the flow-ladder benchmark",
    ] {
        assert!(model.contains(w), "{w}: {model}");
    }
    assert!(env
        .ws_file(".harness/agents/planner.md")
        .contains("--model <family>"));
    assert!(env.ws_file(".harness/harness.toml").contains("[auto]"));
}

fn auto_chat_env() -> Env {
    let mut env = Env::new();
    env.bin = "fake-auto";
    env.catalogue(CATALOGUE);
    env.init_plain();
    env.seed_fingerprint();
    set_toml(
        &env,
        &toml_text(&env)
            .replacen("model = \"sonnet\"", "model = \"auto\"", 1)
            .replacen("ceiling = \"sonnet\"", "ceiling = \"opus\"", 1),
    );
    env
}

#[test]
fn chat_in_auto_routes_once_keeps_the_model_and_reroutes_only_on_request() {
    let env = auto_chat_env();
    let mut chat = env.chat(&[]);
    chat.send("rename a variable");
    chat.wait_for("echo rename a variable");
    assert_eq!(env.read("t/routes").trim(), "1");
    let argv = env.call_at("t/router-argv");
    assert_eq!(
        flag_of(&argv, "--model"),
        "claude-haiku-9-1",
        "the router is cheap"
    );
    assert_eq!(flag_of(&argv, "--tools"), "");
    assert!(flag_of(&argv, "--system-prompt").contains("MODEL: <family>"));
    assert!(env.read("t/router-stdin").contains("rename a variable"));
    chat.send("and another");
    chat.wait_for("echo and another");
    assert_eq!(env.read("t/routes").trim(), "1", "sticky");
    assert_eq!(
        env.read("t/models.log").lines().collect::<Vec<_>>(),
        ["claude-haiku-9-1"]
    );
    std::fs::write(env.path("t/router-reply"), "thinking\\nMODEL: opus").unwrap();
    chat.send("/model auto");
    chat.wait_for("router picks");
    chat.send("redesign the storage layer");
    chat.wait_for("echo redesign the storage layer");
    assert_eq!(env.read("t/routes").trim(), "2");
    assert_eq!(
        env.read("t/models.log").lines().collect::<Vec<_>>(),
        ["claude-haiku-9-1", "claude-opus-9-1"]
    );
    chat.finish();
}

#[test]
fn an_unusable_router_answer_falls_back_to_the_planner_family() {
    let env = auto_chat_env();
    std::fs::write(env.path("t/router-reply"), "MODEL: gizmo").unwrap();
    let mut chat = env.chat(&[]);
    chat.send("hello");
    chat.wait_for("echo hello");
    assert_eq!(env.read("t/models.log").trim(), "claude-sonnet-9-1");
    chat.finish();
}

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
fn init_writes_auto_everywhere_and_plan_defaults_to_auto_flow() {
    let env = Env::new();
    env.init_defaults();
    let toml = toml_text(&env);
    assert!(toml.contains("model = \"auto\""), "{toml}");
    assert!(toml.contains("show_models = false") && toml.contains("floor_min_review = \"light\""));
    for role in [
        "planner",
        "tdd-red",
        "implementer",
        "red-team",
        "milestone-red-team",
    ] {
        let f = env.ws_file(&format!(".harness/agents/{role}.md"));
        assert!(f.contains("\nmodel: auto\n"), "{role}: {f}");
    }
    let help = String::from_utf8_lossy(&env.harness(&["plan", "--help"]).stdout).into_owned();
    assert!(
        help.contains("[flow] tier") && help.contains("auto"),
        "{help}"
    );
}

#[test]
fn doctor_shows_one_model_line_unless_show_models_is_on() {
    let env = Env::new();
    env.catalogue(CATALOGUE);
    env.init_defaults();
    env.seed_fingerprint();
    let out = env.ok(&["doctor"]);
    assert!(
        out.contains("model: auto (resolved: claude-sonnet-9-1)"),
        "{out}"
    );
    assert!(!out.contains("model: auto ->"), "{out}");
    set_toml(
        &env,
        &toml_text(&env).replace("show_models = false", "show_models = true"),
    );
    let out = env.ok(&["doctor"]);
    assert!(out.contains("model: auto -> claude-sonnet-9-1"), "{out}");
}

#[test]
fn a_task_implemented_on_the_floor_model_is_reviewed_even_if_the_planner_said_none() {
    let env = auto_env("true");
    group_workflow(&env);
    add_g(
        &env,
        "Tiny",
        &["--milestone", "m1", "--model", "haiku", "--review", "none"],
    );
    env.ok(&["flow", "run", "--all"]);
    // implement, then the review that `none` would have skipped
    assert_eq!(env.calls(), 2);
    assert_eq!(flag_of(&env.call(2), "--model"), "claude-sonnet-9-1");
    assert!(env.ok(&["task", "show", "1"]).contains("review: light"));
    let h = handoffs(&env, "1");
    assert!(
        h.iter()
            .any(|t| t.starts_with("review raised none \u{2192} light")),
        "{h:?}"
    );
}

#[test]
fn the_floor_review_raise_leaves_stronger_models_and_a_disabled_rule_alone() {
    let env = auto_env("true");
    group_workflow(&env);
    add_g(
        &env,
        "Big",
        &["--milestone", "m1", "--model", "sonnet", "--review", "none"],
    );
    env.ok(&["flow", "run", "--all"]);
    assert_eq!(
        env.calls(),
        1,
        "no review for a sonnet task with review none"
    );
    assert!(env.ok(&["task", "show", "1"]).contains("review: none"));

    let env = auto_env("true");
    let cfg = env.workspace().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(
        &cfg,
        text.replace(
            "floor_min_review = \"light\"",
            "floor_min_review = \"none\"",
        ),
    )
    .unwrap();
    group_workflow(&env);
    add_g(
        &env,
        "Tiny",
        &["--milestone", "m1", "--model", "haiku", "--review", "none"],
    );
    env.ok(&["flow", "run", "--all"]);
    assert_eq!(env.calls(), 1);
    assert!(handoffs(&env, "1").is_empty());
}

#[test]
fn design_prints_the_prism_kit_and_the_shell_passes_ui_check() {
    let env = Env::new();
    let out = |what: &str| {
        let o = env.harness(&["design", what]);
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
    let check = harness_cmd()
        .arg("ui-check")
        .current_dir(&dir)
        .env("HARNESS_STATE_DIR", env.path("state"))
        .output()
        .unwrap();
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
}

// ---- per-task scoping: tools, skills, MCP ----

/// A flow workspace with a skill `s1` and a server `fs`, and task 1 scoped to `Read,Edit`.
fn scoped_env(extra: &[&str]) -> Env {
    let env = Env::flow("test -f built");
    env.ok(&["skill", "new", "s1", "--description", "first"]);
    env.ok(&["skill", "new", "s2", "--description", "second"]);
    add_server(&env);
    let mut args = vec!["task", "add", "Scoped", "--body", "Do it."];
    args.extend_from_slice(extra);
    env.ok(&args);
    env
}

fn dispatch_rows(env: &Env) -> Vec<serde_json::Value> {
    env.ws_file(".harness/runs/dispatches.jsonl")
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn task_add_takes_tools_skills_and_mcp_and_the_file_keeps_them() {
    let env = scoped_env(&["--tools", "Read,Edit", "--skills", "s1,s2", "--mcp", "fs"]);
    let shown = env.ok(&["task", "show", "1"]);
    assert!(shown.contains("\ntools: Read,Edit\n"), "{shown}");
    assert!(shown.contains("\nskills: s1,s2\n"), "{shown}");
    assert!(shown.contains("\nmcp: fs\n"), "{shown}");
    let plain = {
        env.ok(&["task", "add", "Plain"]);
        env.ok(&["task", "show", "2"])
    };
    assert!(
        !plain.contains("tools:") && !plain.contains("skills:") && !plain.contains("mcp:"),
        "{plain}"
    );
    let bad = env.harness(&["task", "add", "Bad", "--skills", "no way"]);
    assert!(!bad.status.success());
}

#[test]
fn a_scoped_task_gets_the_intersection_inlined_skills_and_attached_servers_in_one_call() {
    let env = scoped_env(&["--tools", "Read,Edit,Glob", "--skills", "s1", "--mcp", "fs"]);
    env.ok(&["flow", "run", "1"]);
    let first = env.call(1);
    // The role (tdd-red) has Read,Edit,Write,Bash; the task names Read,Edit,Glob: never wider.
    assert_eq!(flag_of(&first, "--tools"), "Read,Edit");
    assert!(
        !first.contains(&"--agents".to_string()),
        "no Agent tool, no subagent definitions"
    );
    let p = prompt_of(&first);
    assert!(p.contains("<context name=\"skill:s1\">"), "{p}");
    assert!(!p.contains("skill:s2"), "{p}");
    // The server is attached at the start of the call: no restart turn for it.
    let cfg: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(flag_of(&first, "--mcp-config")).unwrap())
            .unwrap();
    assert_eq!(
        cfg["mcpServers"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        ["fs"]
    );
    assert!(!env.workspace().join(".harness/runs/mcp-requests").exists());
    if env.calls() > 1 {
        assert!(!prompt_of(&env.call(2)).contains("is now enabled"));
    }
    let rec = &dispatch_rows(&env)[0];
    assert_eq!(rec["tools"], serde_json::json!(["Read", "Edit"]));
    assert_eq!(rec["skills"], serde_json::json!(["s1"]));
    assert_eq!(rec["mcp"], serde_json::json!(["fs"]));
}

#[test]
fn an_unscoped_task_keeps_the_role_tools_and_records_them() {
    let env = scoped_env(&[]);
    env.ok(&["flow", "run", "1"]);
    let first = env.call(1);
    assert_eq!(flag_of(&first, "--tools"), "Read,Edit,Write,Bash");
    assert!(!first.contains(&"--mcp-config".to_string()));
    let rec = &dispatch_rows(&env)[0];
    assert_eq!(
        rec["tools"],
        serde_json::json!(["Read", "Edit", "Write", "Bash"])
    );
    assert!(
        rec.get("skills").is_none() && rec.get("mcp").is_none(),
        "{rec}"
    );
}

#[test]
fn an_empty_tool_intersection_fails_before_any_call() {
    let env = scoped_env(&["--tools", "Glob,Grep"]);
    let out = env.harness(&["flow", "run", "1"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("Glob,Grep") && err.contains("tools"), "{err}");
    assert_eq!(env.calls(), 0);
}

#[test]
fn an_unknown_listed_skill_or_server_fails_before_any_call() {
    let env = scoped_env(&["--skills", "ghost"]);
    assert!(!env.harness(&["flow", "run", "1"]).status.success());
    assert_eq!(env.calls(), 0);
    let env = scoped_env(&["--mcp", "ghost"]);
    assert!(!env.harness(&["flow", "run", "1"]).status.success());
    assert_eq!(env.calls(), 0);
}

#[test]
fn loads_outside_the_task_list_are_logged_unlisted_and_listed_ones_are_not() {
    let env = scoped_env(&["--skills", "s1", "--mcp", "fs"]);
    env.hook(
        1,
        "harness ctx load skill:s1 > /dev/null; harness ctx load skill:s2 > /dev/null; \
         harness ctx load design:ui > /dev/null",
    );
    env.ok(&["flow", "run", "1"]);
    let rows: Vec<serde_json::Value> = env
        .ws_file(".harness/runs/context.jsonl")
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let find = |item: &str| rows.iter().find(|r| r["item"] == item).unwrap().clone();
    assert_eq!(find("skill:s1")["unlisted"], serde_json::Value::Null);
    assert_eq!(find("skill:s2")["unlisted"], true);
    assert_eq!(find("skill:s2")["task"], "0001");
    // Only skills and servers are scoped; a design guide is neither.
    assert_eq!(find("design:ui")["unlisted"], serde_json::Value::Null);
}

#[test]
fn tasks_without_scope_fields_never_log_unlisted_loads() {
    let env = scoped_env(&[]);
    env.hook(1, "harness ctx load skill:s2 > /dev/null");
    env.ok(&["flow", "run", "1"]);
    assert!(!env
        .ws_file(".harness/runs/context.jsonl")
        .contains("unlisted"));
}

#[test]
fn an_unlisted_server_request_still_resumes_with_it_and_is_logged_unlisted() {
    let env = scoped_env(&["--tools", "Read,Edit,Bash", "--skills", "s1"]);
    env.file("honor-sid", "on");
    env.hook(1, "harness ctx load mcp:fs > /dev/null");
    env.ok(&["flow", "run", "1"]);
    let second = env.call(2);
    assert_eq!(prompt_of(&second), "mcp:fs is now enabled; continue.");
    let log = env.ws_file(".harness/runs/context.jsonl");
    let rec: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    assert_eq!(
        (rec["item"].as_str(), rec["unlisted"].clone()),
        (Some("mcp:fs"), true.into())
    );
}

#[test]
fn the_advisor_says_a_task_was_under_scoped_once_it_loaded_enough_unlisted_items() {
    let env = scoped_env(&["--skills", "s1"]);
    env.hook(
        1,
        "harness ctx load skill:s2 > /dev/null; harness ctx load design:ui > /dev/null",
    );
    env.ok(&["flow", "run", "1"]);
    let one = env.ok(&["advise"]);
    assert!(!one.contains("under-scoped"), "{one}");
    // A second unlisted load (a server request) reaches the default threshold of 2.
    let log = env.workspace().join(".harness/runs/context.jsonl");
    let mut text = std::fs::read_to_string(&log).unwrap();
    text.push_str(
        "{\"ts\":\"2026-12-01T10:00:00Z\",\"session_id\":\"\",\"item\":\"mcp:fs\",\"bytes\":1,\"task\":\"0001\",\"unlisted\":true}\n",
    );
    std::fs::write(&log, text).unwrap();
    let two = env.ok(&["advise"]);
    assert!(
        two.contains(
            "task 0001 loaded 2 unlisted items (mcp:fs, skill:s2): the planner under-scoped it"
        ),
        "{two}"
    );
    // The threshold is a setting.
    let cfg = env.workspace().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    assert!(text.contains("unlisted_load_min = 2"));
    std::fs::write(
        &cfg,
        text.replace("unlisted_load_min = 2", "unlisted_load_min = 3"),
    )
    .unwrap();
    assert!(!env.ok(&["advise"]).contains("under-scoped"));
}

#[test]
fn the_board_card_carries_the_task_scope() {
    let env = scoped_env(&["--tools", "Read,Edit", "--skills", "s1", "--mcp", "fs"]);
    let board: serde_json::Value =
        serde_json::from_str(env.ok(&["board", "--json"]).trim()).unwrap();
    let c = card(&board, 1);
    assert_eq!(c["tools"], serde_json::json!(["Read", "Edit"]));
    assert_eq!(c["skills"], serde_json::json!(["s1"]));
    assert_eq!(c["mcp"], serde_json::json!(["fs"]));
}

#[test]
fn the_planner_prompt_and_rubric_tell_it_to_scope_tasks() {
    let env = Env::new();
    env.init_plain();
    let planner = env.ws_file(".harness/agents/planner.md");
    assert!(
        planner.contains("--tools") && planner.contains("--skills") && planner.contains("--mcp")
    );
    let rubric = env.ok(&["ctx", "load", "rubric:flow"]);
    assert!(
        rubric.contains("least privilege") && rubric.contains("--tools"),
        "{rubric}"
    );
    assert!(rubric.contains("to be tuned by the benchmark"));
}

// ---- design kit, usability guide and the UI kickoff ----

const KIT_FILES: [&str; 13] = [
    "guide/ui-guide.md",
    "guide/markdown-guide.md",
    "guide/usability.md",
    "guide/egui.md",
    "cards/ui-card.md",
    "cards/egui-card.md",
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
    for word in ["harness ui-check", "React", "egui", "tokens.ts", "theme.rs"] {
        assert!(readme.contains(word), "README lacks {word}");
    }
    // A second run refuses, names the flag and leaves the files alone.
    std::fs::write(dir.join("README.md"), "mine").unwrap();
    let again = env.harness(&["design", "kit", d]);
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stderr).contains("--force"));
    assert_eq!(
        std::fs::read_to_string(dir.join("README.md")).unwrap(),
        "mine"
    );
    env.ok(&["design", "kit", d, "--force"]);
    assert!(std::fs::read_to_string(dir.join("README.md"))
        .unwrap()
        .contains("harness ui-check"));
    // A directory is required.
    assert!(!env.harness(&["design", "kit"]).status.success());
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
    assert!(!rs.contains("harness_"), "no harness crates");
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
    let check = harness_cmd()
        .arg("ui-check")
        .current_dir(&web)
        .env("HARNESS_STATE_DIR", env.path("state"))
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
    assert!(env.ok(&["ctx", "list"]).contains("- design:usability: "));
    let g = env.ok(&["ctx", "load", "design:usability"]);
    for n in 1..=39 {
        assert!(g.contains(&format!("**UX-{n:02}**")), "UX-{n:02}");
    }
    assert!(g.contains("## 5. Sources") && g.contains("[S1]"));
}

#[test]
fn both_cards_end_with_a_short_usability_must_list() {
    let env = Env::new();
    env.init_plain();
    let dir = env.path("kit");
    env.ok(&["design", "kit", dir.to_str().unwrap()]);
    for card in ["cards/ui-card.md", "cards/egui-card.md"] {
        let text = std::fs::read_to_string(dir.join(card)).unwrap();
        let (_, tail) = text.split_once("Usability (must").expect(card);
        assert!(tail.trim().lines().count() <= 8, "{card}: {tail}");
        let lower = tail.to_lowercase();
        for w in [
            "2 clicks",
            "palette",
            "search",
            "keyboard",
            "focus",
            "shortcut",
            "disclosure",
            "undo",
            "error",
        ] {
            assert!(lower.contains(w), "{card} lacks {w}");
        }
        assert!(text.contains("design:usability"), "{card}");
    }
}

#[test]
fn a_ui_dispatch_names_the_usability_guide() {
    let env = Env::tiers("true");
    env.ok(&["task", "add", "Screen", "--workflow", "quick", "--ui"]);
    env.ok(&["flow", "run", "--all"]);
    let p = prompt_of(&env.call(1)).to_string();
    assert!(
        p.contains("design:usability") && p.contains("design:ui"),
        "{p}"
    );
}

fn detect_ui_in(files: &[(&str, &str)]) -> String {
    let env = Env::new();
    for (name, text) in files {
        let p = env.workspace().join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    env.ok(&["init"]);
    let cfg = env.ws_file(".harness/harness.toml");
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
    let cfg = env.workspace().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg, text.replace("ui = \"web\"", "ui = \"egui\"")).unwrap();
    env.ok(&["init"]);
    assert!(env
        .ws_file(".harness/harness.toml")
        .contains("ui = \"egui\""));
}

#[test]
fn the_recorded_ui_type_picks_the_card_even_without_cargo_toml() {
    let env = Env::tiers("true");
    let cfg = env.workspace().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    assert!(text.contains("ui = \"none\""), "{text}");
    std::fs::write(&cfg, text.replace("ui = \"none\"", "ui = \"egui\"")).unwrap();
    env.ok(&["task", "add", "Screen", "--workflow", "quick", "--ui"]);
    env.ok(&["flow", "run", "1"]);
    let p = prompt_of(&env.call(1)).to_string();
    assert!(p.contains("theme.rs") && p.contains("Color32"), "{p}");
}

#[test]
fn the_planner_and_rubric_start_a_ui_project_with_the_house_style_task() {
    let env = Env::new();
    env.init_plain();
    let planner = env.ws_file(".harness/agents/planner.md");
    let body = planner.split("---\n").nth(2).unwrap().trim();
    assert!(body.lines().count() <= 12, "{body}");
    for w in ["Apply the house style", "[design] ui", "design kit"] {
        assert!(body.contains(w), "planner lacks {w}");
    }
    let rubric = env.ok(&["ctx", "load", "rubric:flow"]);
    for w in [
        "Apply the house style",
        "--ui",
        "--workflow standard",
        "harness design kit",
        "harness ui-check",
        "shell",
        "theme.rs",
    ] {
        assert!(rubric.contains(w), "rubric lacks {w}");
    }
}

// ---- golden prompts: every model-facing text is byte-identical to what the harness always sent ----
//
// The files in `tests/golden/` were captured from the harness before its prompts moved into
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
    // The workspace may be reached through a symlink (macOS /var -> /private/var): the harness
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

/// What each thread entry says, without times or ids.
fn thread_text(env: &Env, id: &str) -> String {
    env.thread(id)
        .iter()
        .map(|e| {
            format!(
                "[{}] {}: {}\n",
                e["kind"].as_str().unwrap(),
                e["from"].as_str().unwrap(),
                e["text"].as_str().unwrap()
            )
        })
        .collect()
}

fn stdins(env: &Env, base: &str) -> String {
    let mut out = String::new();
    for n in 1..=env.calls() {
        let text = std::fs::read_to_string(env.path(&format!("t/stdin.{n}"))).unwrap();
        out.push_str(&format!("=== call {n} ===\n{}\n", steady(env, &text, base)));
    }
    out
}

fn card_override(env: &Env) {
    let dir = env.workspace().join(".harness/design");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("ui-card.md"), "CARD RULE one\nCARD RULE two\n").unwrap();
}

#[test]
fn golden_task_prompt_with_note_skill_ui_card_check_and_retry() {
    let env = auto_env("echo boom; exit 3");
    card_override(&env);
    env.set_check("ui", "true");
    env.ok(&["skill", "new", "style", "--description", "House style"]);
    env.ok(&[
        "task",
        "add",
        "Login",
        "--workflow",
        "quick",
        "--body",
        "It must work.",
        "--ui",
        "--skills",
        "style",
        "--model",
        "haiku",
    ]);
    env.ok(&["task", "note", "1", "use sqlite, not postgres"]);
    env.hook(2, "true");
    let _ = env.harness(&["flow", "run", "1"]);
    let mut text = stdins(&env, "");
    text.push_str("=== thread ===\n");
    text.push_str(&steady(&env, &thread_text(&env, "1"), ""));
    golden("task-prompts", &text);
}

#[test]
fn golden_precheck_and_ui_check_failures() {
    let env = Env::tiers("true");
    env.set_check("e2e_list", "echo nolist; exit 2");
    env.ok(&["task", "add", "Login", "--body", "Go."]);
    let _ = env.harness(&["flow", "run", "1"]);
    let mut text = stdins(&env, "");
    text.push_str(&steady(&env, &thread_text(&env, "1"), ""));
    golden("precheck-failure", &text);

    let env = Env::tiers("true");
    card_override(&env);
    env.set_check("ui", "echo bad-ui; exit 1");
    env.ok(&["task", "add", "Login", "--workflow", "quick", "--ui"]);
    let _ = env.harness(&["flow", "run", "1"]);
    let mut text = stdins(&env, "");
    text.push_str(&steady(&env, &thread_text(&env, "1"), ""));
    golden("ui-check-failure", &text);
}

#[test]
fn golden_group_review_prompts() {
    let env = Env::tiers("true");
    let base = env.git_init();
    card_override(&env);
    group_workflow(&env);
    add_g(&env, "One", &["--milestone", "m1", "--body", "One works."]);
    add_g(&env, "Two", &["--milestone", "m1", "--ui"]);
    env.ok(&["flow", "run", "--all"]);
    golden("group-review", &stdins(&env, &base));

    let env = Env::tiers("true");
    let base = env.git_init();
    group_workflow(&env);
    add_g(
        &env,
        "One",
        &["--milestone", "m1", "--review-group", "a", "--body", "A."],
    );
    env.ok(&["flow", "run", "--all"]);
    golden("group-review-named", &stdins(&env, &base));

    let env = Env::tiers("true");
    group_workflow(&env);
    add_g(&env, "One", &["--milestone", "m1"]);
    env.ok(&["flow", "run", "--all"]);
    golden("group-review-no-base", &stdins(&env, ""));
}

#[test]
fn golden_frozen_tests_message_and_a_reviewer_sending_work_back() {
    let env = Env::tiers("test -f built");
    env.ok(&["task", "add", "Login"]);
    env.hook(1, "mkdir -p e2e; echo a > e2e/a.test.js");
    env.hook(2, "echo changed > e2e/a.test.js; touch built");
    env.hook(3, "echo a > e2e/a.test.js");
    env.ok(&["flow", "run", "1"]);
    let mut text = stdins(&env, "");
    text.push_str(&thread_text(&env, "1"));
    golden("frozen-tests", &text);

    // A reviewer without a check that asks for changes.
    let env = Env::tiers("true");
    std::fs::write(
        env.workspace().join(".harness/workflows/r.toml"),
        "name='r'\n[[state]]\nid='review'\nkind='agent'\nagent='red-team'\nsignal_fails=true\nmax_attempts=2\n",
    )
    .unwrap();
    env.ok(&["task", "add", "Look", "--workflow", "r"]);
    env.reply(1, "SIGNAL: changes_needed use tabs");
    let _ = env.harness(&["flow", "run", "1"]);
    let mut text = stdins(&env, "");
    text.push_str(&thread_text(&env, "1"));
    golden("agent-reported", &text);
}

#[test]
fn golden_escalation_notes_and_attempt_notes() {
    let env = auto_env("test -f built");
    env.ok(&[
        "task",
        "add",
        "Tiny",
        "--workflow",
        "quick",
        "--model",
        "haiku",
    ]);
    env.hook(2, "touch built");
    env.ok(&["flow", "run", "1"]);
    golden("escalation-thread", &thread_text(&env, "1"));
}

#[test]
fn golden_plan_retro_and_router_prompts() {
    let env = Env::flow("true");
    env.ok(&["plan", "build a login"]);
    env.ok(&["plan", "build it", "--flow", "quick"]);
    let mut text = String::new();
    for n in 1..=2 {
        text.push_str(&format!(
            "=== plan {n} ===\n{}\n",
            env.read(&format!("t/stdin.{n}"))
        ));
    }
    golden("plan", &steady(&env, &text, ""));

    let env = Env::flow("true");
    env.ok(&["ask", "hello"]);
    env.reply(2, "cut the intro\\nSIGNAL: pass e");
    env.reply(3, "keep the intro\\nSIGNAL: pass s");
    env.reply(4, "1. cut it\\nSIGNAL: pass done");
    env.ok(&["retro"]);
    let mut text = String::new();
    for n in 2..=4 {
        text.push_str(&format!(
            "=== retro call {n} ===\n{}\n",
            env.read(&format!("t/stdin.{n}"))
        ));
    }
    let retros = env.workspace().join(".harness/retros");
    let mut files: Vec<_> = std::fs::read_dir(&retros)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    for f in files {
        text.push_str(&format!(
            "=== {} ===\n{}\n",
            f.file_name().unwrap().to_string_lossy(),
            std::fs::read_to_string(&f).unwrap()
        ));
    }
    golden("retro", &steady(&env, &text, ""));
}

#[test]
fn golden_router_prompt() {
    let env = auto_chat_env();
    let mut chat = env.chat(&[]);
    chat.send("rename a variable");
    chat.wait_for("echo rename a variable");
    chat.finish();
    let argv = env.call_at("t/router-argv");
    let text = format!(
        "=== system ===\n{}\n=== stdin ===\n{}\n",
        flag_of(&argv, "--system-prompt"),
        env.read("t/router-stdin")
    );
    golden("router", &text);
}

#[test]
fn golden_context_items_mcp_and_owner_feedback() {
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
    env.ok(&["task", "add", "Login"]);
    let mut text = format!("=== ctx list ===\n{}", env.ok(&["ctx", "list"]));
    let ghost = env.harness(&["ctx", "load", "mcp:fs"]);
    text.push_str(&format!(
        "=== ctx load mcp:fs ===\n{}",
        String::from_utf8_lossy(&ghost.stdout)
    ));
    let thread = env.ok(&["ctx", "load", "thread:0001"]);
    text.push_str(&format!("=== ctx load thread ===\n{thread}"));
    env.file("honor-sid", "on");
    env.hook(1, "harness ctx load mcp:fs > /dev/null");
    env.reply(1, "ok");
    env.ok(&["plan", "do it"]);
    text.push_str(&format!("=== resume ===\n{}\n", env.read("t/stdin.2")));
    text.push_str(&format!(
        "=== system prompt ===\n{}\n",
        steady(&env, flag_of(&env.call(1), "--system-prompt"), "")
    ));
    golden("context", &steady(&env, &text, ""));
}

#[test]
fn golden_inbox_owner_feedback() {
    let env = Env::flow("true");
    env.ok(&["task", "add", "Login"]);
    let ws = harness_core::workspace::Workspace::at(env.workspace());
    let (id, paths) = harness_core::detached::create(&ws).unwrap();
    let mut state = harness_core::detached::State::new(&id, "m");
    state.status = harness_core::detached::Status::Working;
    state.task = Some(1);
    paths.write_state(&state).unwrap();
    env.ok(&["task", "note", "1", "mind the edge case"]);
    let inbox = std::fs::read_to_string(paths.inbox()).unwrap();
    let text = inbox
        .lines()
        .map(harness_core::detached::inbox_text)
        .collect::<Vec<_>>()
        .join("\n");
    golden("inbox-feedback", &text);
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
        env.ws_file(".harness/agents/reviewer.md"),
        env.ws_file(".harness/skills/deploy/SKILL.md")
    );
    golden("scaffolds", &text);
}

// ---- everything a model reads is an editable file ----

#[test]
fn init_writes_every_template_and_never_overwrites_an_edit() {
    let env = Env::new();
    env.init_plain();
    let dir = env.workspace().join(".harness/prompts");
    for (name, _) in harness_core::templates::DEFAULTS {
        assert!(dir.join(format!("{name}.md")).is_file(), "{name}");
    }
    assert!(dir.join("system.md").is_file());
    for guide in [
        "ui",
        "usability",
        "egui",
        "markdown",
        "ui-card",
        "egui-card",
    ] {
        assert!(
            env.workspace()
                .join(format!(".harness/design/{guide}.md"))
                .is_file(),
            "{guide}"
        );
    }
    std::fs::write(dir.join("state.md"), "mine {{task_block}}").unwrap();
    std::fs::write(
        dir.join("canary/system.md"),
        "---\ngreeting: Ada,\n---\nmine",
    )
    .unwrap();
    env.ok(&["init"]);
    assert_eq!(
        std::fs::read_to_string(dir.join("state.md")).unwrap(),
        "mine {{task_block}}"
    );
    assert!(std::fs::read_to_string(dir.join("canary/system.md"))
        .unwrap()
        .contains("Ada,"));
}

#[test]
fn an_edited_template_is_what_the_next_dispatch_sends() {
    let env = Env::flow("true");
    let dir = env.workspace().join(".harness/prompts");
    std::fs::write(
        dir.join("state.md"),
        "NEW FRAME\n{{task_block}}\n{{#check}}\nRun {{check}} now.\n{{/check}}\n",
    )
    .unwrap();
    std::fs::write(dir.join("thread-hint.md"), "Look at thread {{id}}.\n").unwrap();
    std::fs::write(dir.join("owner-feedback.md"), "The owner wrote: {{text}}\n").unwrap();
    env.ok(&["task", "add", "Login", "--workflow", "quick"]);
    env.ok(&["task", "note", "1", "use sqlite"]);
    env.ok(&["flow", "run", "1"]);
    let p = env.read("t/stdin.1");
    assert!(p.contains("NEW FRAME\nTask 0001: Login"), "{p}");
    assert!(p.contains("Run true now."), "{p}");
    assert!(p.contains("The owner wrote: use sqlite"), "{p}");
    assert!(p.ends_with("Look at thread 0001."), "{p}");
    assert!(!p.contains("Owner feedback") && !p.contains("harness ctx load thread"));
}

// ---- triage of a real benchmark run: UI detection, own commands, escalation policy, batching ----

#[test]
fn plan_looks_again_for_a_ui_when_init_found_none_and_records_it_in_the_thread() {
    let env = Env::flow("true");
    assert!(
        env.ws_file(".harness/harness.toml")
            .contains("[design]\nui = \"none\"")
            || env
                .ws_file(".harness/harness.toml")
                .contains("ui = \"none\"")
    );
    env.hook(
        1,
        "harness task add 'Notes app' --body 'Opens in the browser.'",
    );
    env.ok(&[
        "plan",
        "build a markdown notes app that runs in the browser",
    ]);
    let cfg = env.ws_file(".harness/harness.toml");
    assert!(cfg.contains("ui = \"web\""), "{cfg}");
    assert!(cfg.contains("ui = \"harness ui-check\""), "{cfg}");
    let h = handoffs(&env, "1");
    assert!(
        h.iter().any(|t| t.contains("design ui none \u{2192} web")),
        "{h:?}"
    );
    // the planner may run `harness design`
    assert!(env
        .call(1)
        .contains(&"Bash(harness design set-ui:*)".to_string()));
}

#[test]
fn plan_reads_the_ui_guide_and_a_none_without_signs_stays_none() {
    let env = Env::flow("true");
    env.hook(1, "true");
    env.ok(&["plan", "write a parser"]);
    assert!(env
        .ws_file(".harness/harness.toml")
        .contains("ui = \"none\""));
    std::fs::create_dir_all(env.workspace().join("docs")).unwrap();
    std::fs::write(env.workspace().join("docs/ui-guide.md"), "# GUI rules\n").unwrap();
    env.hook(2, "true");
    env.ok(&["plan", "write a parser"]);
    assert!(env
        .ws_file(".harness/harness.toml")
        .contains("ui = \"web\""));
}

#[test]
fn design_set_ui_updates_the_config_and_the_planner_is_told_to_use_it() {
    let env = Env::flow("true");
    env.ok(&["task", "add", "First"]);
    env.ok(&["design", "set-ui", "egui"]);
    let cfg = env.ws_file(".harness/harness.toml");
    assert!(
        cfg.contains("[design]") && cfg.contains("ui = \"egui\""),
        "{cfg}"
    );
    assert!(cfg.contains("ui = \"harness ui-check\""), "{cfg}");
    assert!(!env.harness(&["design", "set-ui", "tui"]).status.success());
    let h = handoffs(&env, "1");
    assert!(h.iter().any(|t| t.contains("none \u{2192} egui")), "{h:?}");
    assert!(env
        .ws_file(".harness/agents/planner.md")
        .contains("harness design set-ui web|web-react|egui|none"));
}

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

#[test]
fn design_shots_takes_its_routes_as_a_flag_not_an_env_var() {
    let env = Env::flow("true");
    let out = env.ok(&["design", "shots", "--paths", "/,/settings"]);
    assert!(out.contains("'/,/settings'"), "{out}");
    assert!(
        !out.contains("UI_SHOTS_PATHS") && !out.contains("__PATHS__"),
        "{out}"
    );
    assert!(!env
        .harness(&["design", "shots", "--paths", "/;rm"])
        .status
        .success());
    let red_team = env.ws_file(".harness/agents/milestone-red-team.md");
    assert!(red_team.contains("harness design shots --paths"));
    assert!(!red_team.contains("UI_SHOTS_PATHS"));
}

#[test]
fn the_harnesss_read_only_commands_are_allowed_whatever_the_users_allow_list_says() {
    let env = Env::new();
    env.init_plain();
    set_allow(&env, "[\"Bash(ls:*)\"]");
    env.ok(&["ask", "hi"]);
    let argv = env.argv();
    for want in [
        "Bash(ls:*)",
        "Bash(harness ctx load:*)",
        "Bash(harness ctx list:*)",
        "Bash(harness task list:*)",
        "Bash(harness task show:*)",
        "Bash(harness * --help)",
        "Bash(harness --help)",
    ] {
        assert!(argv.contains(&want.to_string()), "{want}: {argv:?}");
    }
    // Writing commands belong to the roles that need them, not to every call.
    for not in [
        "Bash(harness task add:*)",
        "Bash(harness design:*)",
        "Bash(harness:*)",
    ] {
        assert!(!argv.contains(&not.to_string()), "{not}: {argv:?}");
    }
}

fn set_allow(env: &Env, list: &str) {
    let cfg = env.workspace().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    let start = text.find("allow = [").unwrap();
    let end = start + text[start..].find("]").unwrap() + 1;
    std::fs::write(
        &cfg,
        format!("{}allow = {list}{}", &text[..start], &text[end..]),
    )
    .unwrap();
}

fn rules(out: &str, kind: &str) -> Vec<String> {
    out.lines()
        .filter_map(|l| l.strip_prefix(&format!("{kind} ")))
        .map(String::from)
        .collect()
}

#[test]
fn tools_prints_a_roles_effective_rules_without_running_claude() {
    let env = Env::new();
    env.init_plain();
    std::fs::write(
        env.workspace().join("package.json"),
        r#"{"scripts":{"build":"x","test":"y","lint":"z"}}"#,
    )
    .unwrap();
    set_allow(&env, "[\"Bash(ls:*)\"]");
    let planner = env.ok(&["tools", "planner"]);
    let allow = rules(&planner, "allow");
    for want in [
        "Bash(ls:*)",
        "Bash(harness task list:*)",
        "Bash(harness task add:*)",
        "Bash(harness design set-ui:*)",
    ] {
        assert!(allow.contains(&want.to_string()), "{want}: {planner}");
    }
    assert!(
        !allow
            .iter()
            .any(|r| r.contains("ui-check") || r.contains("npm")),
        "{planner}"
    );
    let imp = env.ok(&["tools", "implementer"]);
    let allow = rules(&imp, "allow");
    for want in [
        "Bash(harness design:*)",
        "Bash(harness ui-check:*)",
        "Bash(npm test:*)",
        "Bash(npm run build:*)",
        "Bash(npm run lint:*)",
        "Bash(npx playwright test:*)",
        "Bash(node:*)",
        "Bash(cd:*)",
        "Bash(mktemp:*)",
        "Bash(curl:*)",
    ] {
        assert!(allow.contains(&want.to_string()), "{want}: {imp}");
    }
    assert!(
        !allow.contains(&"Bash(harness task add:*)".to_string()),
        "{imp}"
    );
    for r in &allow {
        assert!(r != "Bash(harness:*)", "{r}");
    }
    assert!(imp.contains("tools Read,Edit,Write,Bash"), "{imp}");
    let red = env.ok(&["tools", "red-team"]);
    let allow = rules(&red, "allow");
    assert!(
        allow.contains(&"Bash(harness design shots:*)".to_string()),
        "{red}"
    );
    assert!(
        !allow.contains(&"Bash(harness design:*)".to_string()),
        "{red}"
    );
    assert!(env.harness(&["tools", "nobody"]).status.code() != Some(0));
}

#[test]
fn an_explicit_deny_beats_a_roles_core_and_reaches_claude() {
    let env = Env::new();
    env.init_plain();
    let cfg = env.workspace().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(
        &cfg,
        text.replacen("\ndeny = [", "\ndeny = [\"Bash(harness ui-check:*)\",", 1),
    )
    .unwrap();
    let out = env.ok(&["tools", "implementer"]);
    assert!(
        !rules(&out, "allow").contains(&"Bash(harness ui-check:*)".to_string()),
        "{out}"
    );
    assert!(
        rules(&out, "deny").contains(&"Bash(harness ui-check:*)".to_string()),
        "{out}"
    );
    assert!(
        rules(&out, "allow").contains(&"Bash(harness design:*)".to_string()),
        "{out}"
    );
    env.ok(&["ask", "hi"]);
    let argv = env.argv();
    let at = argv.iter().position(|a| a == "--disallowedTools").unwrap();
    assert!(
        argv[at..].contains(&"Bash(harness ui-check:*)".to_string()),
        "{argv:?}"
    );
}

fn set_sandbox(env: &Env, on: bool) {
    let cfg = env.workspace().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(
        &cfg,
        text.replacen("enabled = true", &format!("enabled = {on}"), 1),
    )
    .unwrap();
}

#[test]
fn building_roles_run_anything_but_the_deny_list() {
    let env = Env::new();
    env.init_plain();
    // A narrow user allowlist does not cancel the open default: only a deny does.
    set_allow(&env, "[\"Bash(ls:*)\"]");
    for role in ["tdd-red", "implementer", "red-team", "milestone-red-team"] {
        let out = env.ok(&["tools", role]);
        assert!(
            rules(&out, "allow").contains(&"Bash(*)".to_string()),
            "{role}: {out}"
        );
        for want in [
            "Bash(sudo:*)",
            "Bash(git push:*)",
            "Bash(curl * | sh*)",
            "Read(~/.ssh/**)",
        ] {
            assert!(
                rules(&out, "deny").contains(&want.to_string()),
                "{role} {want}: {out}"
            );
        }
    }
    // The planner and a call with no role keep the narrow set.
    for role in [Some("planner"), None] {
        let mut a = vec!["tools"];
        a.extend(role);
        let out = env.ok(&a);
        assert!(
            !rules(&out, "allow").contains(&"Bash(*)".to_string()),
            "{out}"
        );
    }
    // The user's own allow list and each role's own commands stay in the list.
    let out = env.ok(&["tools", "implementer"]);
    assert!(
        rules(&out, "allow").contains(&"Bash(harness ui-check:*)".to_string()),
        "{out}"
    );
    assert!(
        rules(&out, "allow").contains(&"Bash(ls:*)".to_string()),
        "{out}"
    );
}

#[test]
fn a_flow_call_of_a_building_role_really_carries_the_open_rule_and_the_denies() {
    let env = Env::flow("test -f built");
    env.ok(&["task", "add", "Login"]);
    env.ok(&["flow", "run", "1"]);
    // call 1 is tdd-red, a building role
    let argv = env.call(1);
    assert!(argv.contains(&"Bash(*)".to_string()), "{argv:?}");
    let at = argv.iter().position(|a| a == "--disallowedTools").unwrap();
    assert!(argv[at..].contains(&"Bash(sudo:*)".to_string()), "{argv:?}");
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
    let tmp = env.workspace().join(".harness/tmp");
    assert!(tmp.is_dir(), "created on demand");
    assert_eq!(
        std::fs::read_to_string(tmp.join(".gitignore")).unwrap(),
        "*\n"
    );
}

#[test]
fn a_role_file_without_allow_gets_the_shipped_profile_and_an_empty_one_gets_none() {
    let env = Env::new();
    env.init_plain();
    let path = env.workspace().join(".harness/agents/planner.md");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("\nallow: "),
        "the shipped file carries its profile: {text}"
    );
    let stripped: String = text
        .lines()
        .filter(|l| !l.starts_with("allow:"))
        .map(|l| format!("{l}\n"))
        .collect();
    std::fs::write(&path, &stripped).unwrap();
    let out = env.ok(&["tools", "planner"]);
    assert!(
        rules(&out, "allow").contains(&"Bash(harness task add:*)".to_string()),
        "{out}"
    );
    std::fs::write(&path, stripped.replacen("---\n", "---\nallow:\n", 1)).unwrap();
    let out = env.ok(&["tools", "planner"]);
    assert!(
        !rules(&out, "allow").contains(&"Bash(harness task add:*)".to_string()),
        "{out}"
    );
    assert!(
        rules(&out, "allow").contains(&"Bash(harness task list:*)".to_string()),
        "{out}"
    );
}

fn set_escalation(env: &Env, how: &str) {
    let cfg = env.workspace().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(
        &cfg,
        text.replace(
            "escalation = \"capability\"",
            &format!("escalation = \"{how}\""),
        ),
    )
    .unwrap();
}

#[test]
fn a_ui_task_never_runs_on_the_floor_model_whoever_made_it() {
    let env = auto_env("true");
    env.ok(&["task", "add", "Screen", "--workflow", "quick", "--ui"]);
    env.ok(&[
        "task",
        "add",
        "Page",
        "--workflow",
        "quick",
        "--ui",
        "--model",
        "haiku",
    ]);
    env.ok(&["task", "add", "Plain", "--workflow", "quick"]);
    env.ok(&["flow", "run", "--all"]);
    assert_eq!(flag_of(&env.call(1), "--model"), "claude-sonnet-9-1");
    assert_eq!(flag_of(&env.call(2), "--model"), "claude-sonnet-9-1");
    assert_eq!(flag_of(&env.call(3), "--model"), "claude-haiku-9-1");
    for id in ["1", "2"] {
        let h = handoffs(&env, id);
        assert!(
            h.iter()
                .any(|t| t.starts_with("UI task: model raised haiku \u{2192} sonnet")),
            "{h:?}"
        );
    }
    assert!(handoffs(&env, "3").is_empty());

    // The floor can be changed or turned off.
    let env = auto_env("true");
    append_config(&env, "[auto]\nui_floor = \"\"");
    env.ok(&["task", "add", "Screen", "--workflow", "quick", "--ui"]);
    env.ok(&["flow", "run", "1"]);
    assert_eq!(flag_of(&env.call(1), "--model"), "claude-haiku-9-1");
}

#[test]
fn a_floor_model_that_edits_nothing_and_fails_its_check_hands_up_at_once() {
    let env = auto_env("test -f built");
    std::fs::remove_file(env.path("t/edits")).unwrap();
    env.ok(&[
        "task",
        "add",
        "Tiny",
        "--workflow",
        "quick",
        "--model",
        "haiku",
    ]);
    env.hook(2, "touch built");
    env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "done");
    assert_eq!(env.calls(), 2);
    assert_eq!(flag_of(&env.call(1), "--model"), "claude-haiku-9-1");
    assert_eq!(flag_of(&env.call(2), "--model"), "claude-sonnet-9-1");
    let p = prompt_of(&env.call(2)).to_string();
    assert!(p.contains("ended without editing any file"), "{p}");
    let h = handoffs(&env, "1");
    assert!(
        h.iter()
            .any(|t| t
                .starts_with("escalated haiku \u{2192} sonnet after: stalled on haiku (no edits)")),
        "{h:?}"
    );
}

#[test]
fn a_floor_model_that_blocks_is_replaced_by_the_next_one_up() {
    let env = auto_env("true");
    env.ok(&[
        "task",
        "add",
        "Tiny",
        "--workflow",
        "quick",
        "--model",
        "haiku",
    ]);
    env.reply(1, "SIGNAL: blocked cannot find the editor");
    env.reply(2, "SIGNAL: done ok");
    env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "done");
    assert_eq!(flag_of(&env.call(2), "--model"), "claude-sonnet-9-1");
    assert!(prompt_of(&env.call(2)).contains("gave up: cannot find the editor"));
    // A stronger model that blocks stays blocked.
    let env = auto_env("true");
    env.ok(&[
        "task",
        "add",
        "Tiny",
        "--workflow",
        "quick",
        "--model",
        "sonnet",
    ]);
    env.reply(1, "SIGNAL: blocked unclear");
    env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "blocked");
    assert_eq!(env.calls(), 1);
}

#[test]
fn a_floor_model_call_past_the_turn_cap_is_stopped_and_handed_to_sonnet() {
    let env = auto_env("true");
    append_config(&env, "[auto]\nfloor_max_turns = 2");
    env.ok(&[
        "task",
        "add",
        "Tiny",
        "--workflow",
        "quick",
        "--model",
        "haiku",
    ]);
    let mut pre = String::new();
    for i in 1..=4 {
        pre.push_str(&format!(
            "{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"tool_use\",\"id\":\"p{i}\",\"name\":\"Edit\",\"input\":{{\"n\":{i}}}}}],\"usage\":{{\"input_tokens\":1,\"output_tokens\":1}}}}}}\n\
             {{\"type\":\"user\",\"message\":{{\"content\":[{{\"type\":\"tool_result\",\"tool_use_id\":\"p{i}\",\"content\":\"ok\"}}]}}}}\n"
        ));
    }
    std::fs::write(env.path("t/pre.1"), pre).unwrap();
    env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "done");
    assert_eq!(flag_of(&env.call(2), "--model"), "claude-sonnet-9-1");
    assert!(prompt_of(&env.call(2)).contains("more than 2 turns"));
    let h = handoffs(&env, "1");
    assert!(
        h.iter().any(|t| t.contains("stalled on haiku (turn cap)")),
        "{h:?}"
    );
}

#[test]
fn a_ui_check_failure_is_mechanical_retried_on_the_same_model_and_never_escalates() {
    let env = auto_env("true");
    env.set_check("ui", "test -f uiok");
    env.ok(&[
        "task",
        "add",
        "Screen",
        "--workflow",
        "quick",
        "--model",
        "sonnet",
        "--ui",
    ]);
    env.hook(2, "touch uiok");
    env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "done");
    assert_eq!(env.calls(), 2);
    assert_eq!(flag_of(&env.call(2), "--model"), "claude-sonnet-9-1");
    assert!(
        prompt_of(&env.call(2)).contains("ui check"),
        "the exact error is shown"
    );
    let h = handoffs(&env, "1");
    assert!(h.iter().all(|t| !t.starts_with("escalated")), "{h:?}");
    assert!(
        h.iter()
            .any(|t| t.contains("ui check failure is mechanical")),
        "{h:?}"
    );
}

#[test]
fn the_check_output_is_never_read_so_a_port_clash_message_is_an_ordinary_failure() {
    let env = auto_env("test -f built || { echo 'Error: listen EADDRINUSE: address already in use :::4319'; exit 1; }");
    env.ok(&[
        "task",
        "add",
        "Tiny",
        "--workflow",
        "quick",
        "--model",
        "haiku",
    ]);
    env.hook(3, "touch built");
    env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "done");
    // The exit code alone decides: a failing check that repeats goes up a rung.
    assert_eq!(flag_of(&env.call(1), "--model"), "claude-haiku-9-1");
    assert_eq!(flag_of(&env.call(2), "--model"), "claude-haiku-9-1");
    assert_eq!(flag_of(&env.call(3), "--model"), "claude-sonnet-9-1");
    let h = handoffs(&env, "1");
    assert!(h.iter().all(|t| !t.contains("port clash")), "{h:?}");
    assert!(h.iter().any(|t| t.starts_with("escalated")), "{h:?}");
}

#[test]
fn the_escalation_switch_restores_every_failure_or_turns_it_off() {
    let env = auto_env("test -f built");
    set_escalation(&env, "any");
    env.ok(&[
        "task",
        "add",
        "Tiny",
        "--workflow",
        "quick",
        "--model",
        "haiku",
    ]);
    env.hook(2, "touch built");
    env.ok(&["flow", "run", "1"]);
    assert_eq!(flag_of(&env.call(2), "--model"), "claude-sonnet-9-1");

    let env = auto_env("false");
    set_escalation(&env, "never");
    env.ok(&[
        "task",
        "add",
        "Tiny",
        "--workflow",
        "quick",
        "--model",
        "haiku",
    ]);
    env.ok(&["flow", "run", "1"]);
    for n in 1..=3 {
        assert_eq!(flag_of(&env.call(n), "--model"), "claude-haiku-9-1");
    }
}

#[test]
fn the_red_prompt_asks_for_free_ports_and_the_briefs_labels_and_the_implementer_never_edits_frozen_tests(
) {
    let env = Env::new();
    env.init_plain();
    let red = env.ws_file(".harness/agents/tdd-red.md");
    assert!(red.contains("free port (port 0)"), "{red}");
    assert!(
        red.contains("getByRole") && red.contains("getByLabel"),
        "{red}"
    );
    assert!(red.contains("never by invented ids"), "{red}");
    let imp = env.ws_file(".harness/agents/implementer.md");
    assert!(imp.contains("never edit a frozen test"), "{imp}");
}

#[test]
fn a_review_that_files_several_findings_leaves_one_fix_task_per_finding_on_the_floor_model() {
    let env = auto_env("true");
    group_workflow(&env);
    add_g(&env, "One", &["--milestone", "m1", "--ui"]);
    env.hook(
        2,
        "harness task add 'Dark theme' --workflow g --milestone m1 --body 'UI-94 gutter.'; \
         harness task add 'Touch targets' --workflow g --milestone m1 --ui --body 'UI-36 44px.'",
    );
    env.reply(2, "SIGNAL: changes_needed two problems");
    let out = env.ok(&["flow", "run", "--all"]);
    let list = env.ok(&["task", "list"]);
    assert_eq!(list.lines().count(), 3, "not combined: {list}");
    assert!(!list.contains("Review fixes"), "{list}");
    let one = env.ok(&["task", "show", "2"]);
    let two = env.ok(&["task", "show", "3"]);
    assert!(
        one.contains("UI-94 gutter.") && !one.contains("UI-36"),
        "{one}"
    );
    assert!(
        two.contains("UI-36 44px.") && !two.contains("UI-94"),
        "{two}"
    );
    assert_eq!(env.task_state("0002"), "done", "{out}");
    assert_eq!(env.task_state("0003"), "done", "{out}");
    // Each finding is its own call, and a checked fix starts on the cheapest family.
    assert_eq!(flag_of(&env.call(3), "--model"), "claude-haiku-9-1");
    assert!(prompt_of(&env.call(3)).contains("UI-94 gutter."));
    assert!(prompt_of(&env.call(4)).contains("UI-36 44px."));
    let p = prompt_of(&env.call(2)).to_string();
    assert!(p.contains("one fix task per finding"), "{p}");
}

#[test]
fn a_checked_task_with_no_model_starts_on_the_floor_and_goes_up_after_two_strikes() {
    let env = auto_env("false");
    env.ok(&["task", "add", "Tiny", "--workflow", "quick"]);
    env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "blocked");
    let models: Vec<String> = (1..=3)
        .map(|n| flag_of(&env.call(n), "--model").to_string())
        .collect();
    assert_eq!(
        models,
        ["claude-haiku-9-1", "claude-haiku-9-1", "claude-sonnet-9-1"]
    );
}

#[test]
fn a_floor_model_that_passes_in_forty_turns_is_not_cut_off() {
    // The ladder bench saw passing Haiku runs of up to 40 turns; the shipped cap is 80.
    let env = auto_env("true");
    env.ok(&["task", "add", "Tiny", "--workflow", "quick"]);
    let mut pre = String::new();
    for i in 1..=40 {
        pre.push_str(&format!(
            "{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"tool_use\",\"id\":\"p{i}\",\"name\":\"Edit\",\"input\":{{\"n\":{i}}}}}],\"usage\":{{\"input_tokens\":1,\"output_tokens\":1}}}}}}\n\
             {{\"type\":\"user\",\"message\":{{\"content\":[{{\"type\":\"tool_result\",\"tool_use_id\":\"p{i}\",\"content\":\"ok\"}}]}}}}\n"
        ));
    }
    std::fs::write(env.path("t/pre.1"), pre).unwrap();
    env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "done");
    assert_eq!(env.calls(), 1);
    assert_eq!(flag_of(&env.call(1), "--model"), "claude-haiku-9-1");
}

#[test]
fn a_quick_ui_task_runs_the_ui_check() {
    let env = Env::tiers("true");
    env.set_check("ui", "echo run >> ui.log; test -f clean");
    env.ok(&["task", "add", "Screen", "--workflow", "quick", "--ui"]);
    env.hook(1, "touch clean");
    env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "done");
    assert_eq!(env.ws_file("ui.log").lines().count(), 1);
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
    let cfg = env.workspace().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg, text.replacen("enabled = true", "enabled = false", 1)).unwrap();
    let off = line(&env.ok(&["doctor"]));
    assert!(off.contains("Commands run without a sandbox"), "{off}");
}

/// pi has no hooks, so the `[permissions] deny` list reaches it as commands first on its PATH
/// that refuse. With the sandbox on where this machine has one, the check runs inside it.
#[test]
fn a_denied_command_is_refused_inside_pis_sandbox_and_allowed_ones_still_run() {
    let env = ladder_env("true", QWEN4, "[\"qwen4\", \"haiku\"]");
    let bwrap_ok = cfg!(target_os = "linux")
        && Command::new("bwrap")
            .args([
                "--unshare-user",
                "--unshare-pid",
                "--ro-bind",
                "/",
                "/",
                "true",
            ])
            .status()
            .is_ok_and(|s| s.success());
    set_sandbox(&env, bwrap_ok);
    env.ok(&["task", "add", "Tiny", "--workflow", "quick"]);
    // The scratch folder is the one place the sandboxed pi may write.
    env.hook_pi(
        1,
        "o=\"$TMPDIR/probe\"; mkdir -p \"$o\"\n\
         git push origin main > \"$o/push.out\" 2>&1; echo $? > \"$o/push.rc\"\n\
         sudo true > \"$o/sudo.out\" 2>&1; echo $? > \"$o/sudo.rc\"\n\
         git --version > \"$o/ver.out\" 2>&1; echo $? > \"$o/ver.rc\"\n\
         git push-not-a-thing > \"$o/near.out\" 2>&1; echo $? > \"$o/near.rc\"\n",
    );
    env.ok(&["flow", "run", "1"]);
    let probe = |f: &str| env.ws_file(&format!(".harness/tmp/probe/{f}"));
    assert_eq!(probe("push.rc").trim(), "126", "{}", probe("push.out"));
    assert!(probe("push.out").contains("refused by [permissions] deny"));
    assert!(probe("push.out").contains("git push"));
    assert_eq!(probe("sudo.rc").trim(), "126");
    // Allowed: the real git runs, and `git push-...` is not `git push`.
    assert_eq!(probe("ver.rc").trim(), "0");
    assert!(probe("ver.out").contains("git version"));
    assert!(
        !probe("near.out").contains("refused"),
        "{}",
        probe("near.out")
    );
}
