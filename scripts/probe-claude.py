#!/usr/bin/env python3
"""Paid smoke test. Run from a checkout with Python 3.11+, a built Prism and signed-in Claude."""
import json
import os
from pathlib import Path
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
DEFAULTS = ROOT / "crates/prism-core/src/defaults"
TOML = (DEFAULTS / "prism.toml").read_text()
CONFIG = tomllib.loads(TOML)
CLI = CONFIG["claude"]
MODEL = os.getenv("PROBE_MODEL", "haiku")
failures = []


def check(label, ok, detail):
    print("PASS" if ok else "FAIL", label, detail, flush=True)
    if not ok:
        failures.append(label)


def environment(live):
    env = os.environ.copy()
    env.update(PRISM_STATE_DIR=".state", PRISM_PREFS_DIR=".prefs")
    for key in ("DISABLE_AUTO_COMPACT", "CLAUDE_CODE_MAX_TURNS",
                "CLAUDE_AUTOCOMPACT_PCT_OVERRIDE", "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
                "FORCE_PROMPT_CACHING_5M"):
        env.pop(key, None)
    env.update(CLAUDE_CODE_DISABLE_AUTO_MEMORY="1",
               CLAUDE_AGENT_SDK_DISABLE_BUILTIN_AGENTS=str(int(CLI["disable_builtin_agents"])),
               CLAUDE_CODE_PROMPT_CACHE_TTL=CLI["chat_ttl" if live else "headless_ttl"])
    if live:
        pct = max(1, min(99, CONFIG["compaction"]["default"] // 1000))
        env.update(CLAUDE_CODE_AUTO_COMPACT_WINDOW="100000",
                   CLAUDE_AUTOCOMPACT_PCT_OVERRIDE=str(pct))
    else:
        env.update(DISABLE_AUTO_COMPACT=str(int(CLI["disable_auto_compact"])),
                   BASH_MAX_OUTPUT_LENGTH=str(CLI["bash_max_output_length"]),
                   CLAUDE_CODE_FILE_READ_MAX_OUTPUT_TOKENS=str(CLI["file_read_max_output_tokens"]),
                   CLAUDE_CODE_MAX_TURNS=str(max(CLI["max_turns"], CONFIG["guard"]["max_turns"] + 1)))
    return env


def headless(base, prism, cwd):
    # The path is unpredictable and never included in the prompt. The marker distinguishes
    # a disabled hook from an unrecognized result shape or an ignored rewrite.
    spool = cwd / ".prism/tmp/probe"
    spool.mkdir(parents=True)
    (cwd / "fixture.txt").write_text(("abcdefghij " * 8 + "\n") * 130)
    command = f"touch post-fired && exec {prism} hook post_tool"
    settings = {"hooks": {"PostToolUse": [{"matcher": "Bash|Read|Grep",
                "hooks": [{"type": "command", "command": command}]}]}}
    schema = {"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}
    args = base + ["--output-format", "json", "--json-schema", json.dumps(schema),
                   "--tools", "Read", "--allowedTools", "Read", "--settings", json.dumps(settings)]
    prompt = (DEFAULTS / "prompts/probe-offload.md").read_text()
    result = subprocess.run(args, cwd=cwd, env=dict(environment(False), PRISM_OFFLOAD_DIR=str(spool)),
                            input=prompt, text=True, stdout=subprocess.PIPE, timeout=150)
    fired = (cwd / "post-fired").exists()
    check("PostToolUse", fired, "marker present" if fired else "NO HOOK MARKER. Check CLI version, --bare and tool permissions.")
    data = json.loads(result.stdout)
    ok = result.returncode == 0 and data.get("type") == "result" and not data.get("is_error")
    writes = data.get("usage", {}).get("cache_creation") or {}
    short = writes.get("ephemeral_5m_input_tokens", 0)
    long = writes.get("ephemeral_1h_input_tokens", 0)
    ttl = f"5m={short} 1h={long}" if short or long else "TTL unverified (no cache write breakdown)"
    check("headless environment", ok and not long, f"exit={result.returncode} {ttl}")
    path = (data.get("structured_output") or {}).get("path")
    files = list(spool.glob("output-*.txt"))
    seen = any(str(file) == path and file.stat().st_size > CLI["offload_chars"] for file in files)
    check("model saw updatedToolOutput", ok and fired and seen,
          f"{len(files)} spool file(s), exact reported path match={seen}")


def chat(base, prism, cwd):
    hooks = {"PreCompact": [{"hooks": [{"type": "command",
              "command": f"touch pre-fired && exec {prism} hook pre_compact"}]}],
             "SessionStart": [{"matcher": "compact", "hooks": [{"type": "command",
              "command": f"{prism} hook repin"}]}]}
    system = (DEFAULTS / "prompts/probe.md").read_text().split("---")[-1].strip()
    args = base + ["--input-format", "stream-json", "--output-format", "stream-json",
                   "--verbose", "--system-prompt", system, "--tools", "",
                   "--settings", json.dumps({"hooks": hooks})]
    peak = pre = requests = 0
    with subprocess.Popen(args, cwd=cwd, env=environment(True), text=True,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
        try:
            signal.alarm(300)
            for _ in range(5):
                # Await each result before sending more, so the CLI cannot merge the turns.
                if pre or peak >= 82000:
                    break
                message = {"role": "user", "content": " blue" * 18000}
                print(json.dumps({"type": "user", "message": message}), file=proc.stdin, flush=True)
                for line in proc.stdout:
                    event = json.loads(line)
                    if event["type"] == "assistant":
                        usage = event["message"].get("usage") or {}
                        total = sum(usage.get(k, 0) for k in
                                    ("input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"))
                        requests += int(total > 0)
                        peak = max(peak, total)
                    if event.get("subtype") == "compact_boundary":
                        meta = event["compact_metadata"]
                        if meta["trigger"] == "auto":
                            pre = meta["pre_tokens"]
                            peak = max(peak, pre)
                    if event["type"] == "result":
                        if event.get("is_error"):
                            raise RuntimeError(event.get("subtype", "chat error"))
                        break
                else:
                    raise RuntimeError("stream ended before result")
            proc.stdin.close()
            proc.wait(timeout=30)
        finally:
            signal.alarm(0)
            if proc.poll() is None:
                proc.kill()
    fired = (cwd / "pre-fired").exists()
    check("chat compaction", proc.returncode == 0 and fired and requests and 0 < pre <= peak < 100000,
          f"PreCompact={fired} auto pre_tokens={pre} peak={peak} requests={requests}")


def timeout(*_):
    raise TimeoutError("live chat timed out")


def main():
    target = Path(os.getenv("CARGO_TARGET_DIR", ROOT / "target"))
    prism = Path(os.getenv("PRISM_BIN", target / "debug/prism")).resolve(strict=True)
    binary = shutil.which(os.getenv("CLAUDE_BIN", "claude"))
    if not binary:
        raise RuntimeError("claude missing from PATH")
    binary = str(Path(binary).absolute())
    print(subprocess.check_output([binary, "--version"], text=True, timeout=15).strip(), MODEL, flush=True)
    base = [binary, "-p", "--model", MODEL, "--setting-sources", "", "--strict-mcp-config",
            "--disable-slash-commands", "--no-session-persistence", "--max-budget-usd", "1"]
    signal.signal(signal.SIGALRM, timeout)
    with tempfile.TemporaryDirectory(prefix="prism-probe-") as tmp:
        cwd = Path(tmp).resolve()
        (cwd / ".prism").mkdir()
        (cwd / ".prism/prism.toml").write_text(TOML)
        for probe in (headless, chat):
            try:
                probe(base, shlex.quote(str(prism)), cwd)
            except Exception as error:
                check(probe.__name__, False, str(error))


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        check("setup", False, str(error))
    sys.exit(int(bool(failures)))
