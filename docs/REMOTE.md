# Remote development

Run a workspace on another machine over SSH and talk to a live session from here. The session lives
on the remote, so closing the laptop, losing Wi-Fi or quitting the terminal does not stop it.

## Requirements on the remote
- A Unix host reachable with the system OpenSSH client (`ssh` and `scp`; built into Windows 10+).
  Host names, keys, jump hosts and options come from your `~/.ssh/config`.
- `harness` for that host's OS and architecture, on PATH or at `~/.local/bin/harness`
  (`harness remote install HOST` copies this binary when the platform matches).
- `claude` installed and already logged in on the remote. Harness never logs in for you.
- Optional: `tmux` (the session holder then runs in tmux session `harness-<id>`).
- Key-based login. Every ssh call uses `BatchMode=yes`: a host that needs a password fails with a
  message instead of hanging. Harness never reads, stores or sends passwords.

## Commands
    harness remote check HOST[:PATH]             harness and version, uname -sm, claude (path and version), tmux
    harness remote install HOST [--yes]          scp this binary to ~/.local/bin/harness (asks y/N)
    harness remote init HOST:PATH                harness init in PATH (the directory must exist)
    harness remote chat HOST:PATH [--model M]    start or reuse a detached session there, attach
    harness remote attach HOST:PATH [ID]         reattach; default: the newest session still running
    harness remote sessions HOST:PATH            list sessions
    harness remote run HOST:PATH -- ARGS...      run a harness command detached, e.g. -- flow run --all
    harness remote logs HOST:PATH [--follow]     newest .harness/runs/remote-<ts>.log; --follow ends with the run
    harness remote stop HOST:PATH [ID]           stop a session (default: newest not stopped); prints its final status

`remote check` resolves claude with the backend's own rules by running the hidden
`harness which-claude` on the host: `$HARNESS_CLAUDE_BIN`, `[backends.claude] cli` of the workspace
(give `HOST:PATH` to use it), `claude` on PATH, then `~/.local/bin/claude`, then the newest file in
`~/.local/share/claude/versions` (a non-interactive ssh PATH lacks `~/.local/bin`). It prints the path used.

`remote run` wraps the command so that `.harness/runs/remote-<ts>.exit` holds its exit code when it
ends. `remote logs --follow` prints new lines (flushed per line) until that file appears, then prints
`exit code: N` and exits with N.

Locally the same sessions exist without ssh: `harness session start|list|attach|stop` and
`harness chat --detached`. In an attached session type a line to send it; `/interrupt` aborts the
running turn, `/stop` ends the session, `/detach` (or end of input) leaves it running.

`remote install` is never run implicitly. A remote command that finds no harness prints
`harness remote install HOST`. A platform mismatch is refused: harness never cross-compiles.

## Files (all under `.harness/runs/live/<id>/` on the machine that runs the session)
| file | written by | content |
|---|---|---|
| `inbox.jsonl` | anyone | one user message per line: `{"text":"..."}` (a bare line is taken as text); the holder tails it by byte offset and sends each line, queued mid-turn |
| `events.jsonl` | holder | `{"seq":N,"event":{...}}` for every normalized event; `seq` rises from 1 |
| `state.json` | holder | pid, session_id, status (starting, idle, working, stopped, error), model, started, updated, heartbeat (unix seconds) |
| `control` | anyone | `interrupt` or `stop`, one per line, tailed by offset |
| `holder.log` | holder | the holder's stderr |

The holder (`harness session serve ID`) refreshes the heartbeat every 2 s; `session list` marks a
session `stale` after 10 s without one (the holder died or the machine slept). Remote one-shot runs
log to `.harness/runs/remote-<ts>.log`.

## How reconnection works
`remote chat` and `remote attach` run `ssh -tt HOST harness session attach ID --from SEQ --json`.
Every event carries its sequence number; the last one shown is saved per user in
`$HARNESS_STATE_DIR`, else `$XDG_STATE_HOME/harness`, `%LOCALAPPDATA%\harness` or
`~/.local/state/harness` (file `remote-seq.json`, keyed by host, path and id). `--from SEQ` skips
events up to and including SEQ, so a reattach replays exactly what was missed, then follows. The seq is written (temp file, then rename) at most once a second while events arrive, and on exit, so even a killed attach loses at most the last second. When the
connection drops, harness prints
`connection lost; the remote session keeps running. Reattach with: harness remote attach HOST:PATH ID`
and exits non-zero; it never stops the remote session. If the first event of a session is an error
(`claude` missing or not logged in) harness reports it, tells you to log in on the host yourself, and
stops.

## Detaching, per OS
The holder is started by `session start`, which returns once `state.json` exists, and survives the
starter exiting. With `tmux` on PATH it runs in tmux session `harness-<id>` (the holder's environment
is passed explicitly: `PATH`, `HOME`, `TMPDIR`, `HARNESS_*`, `XDG_*`). Otherwise Linux and macOS use
`setsid nohup` (a detached process group when those are missing) and Windows a spawn with
`DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP`. Set `HARNESS_NO_TMUX=1` to skip tmux. Detached
one-shot runs (`remote run`) never use tmux.

## Windows notes
- The client side works on Windows with the built-in OpenSSH (`ssh`, `scp`); `HARNESS_SSH_BIN` and
  `HARNESS_SCP_BIN` select other executables. Arguments are passed as a vector, never through a shell.
- The remote must be Unix; running a holder on a Windows host is supported locally only
  (`session start`), without tmux.
- `remote install` from Windows is refused for Linux and macOS hosts (platform mismatch); copy a
  matching binary yourself.
- `ssh -tt` needs a console; run from Windows Terminal or PowerShell, not from a pipe.

## What is never copied
Passwords, keys, tokens, `~/.claude` or any Claude credentials, and environment secrets. The only
file `harness` sends to a host is its own binary, only after you confirm (or pass `--yes`). The
tmux launch forwards no `ANTHROPIC_*` or other credential variables.
