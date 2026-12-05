# Remote development

Run a workspace on another machine over SSH and talk to a live session from here. The session lives
on the remote, so closing the laptop, losing Wi-Fi or quitting the terminal does not stop it.

Any OS can be the host (Linux, macOS or Windows) and any OS can be the client. The transport is the
system OpenSSH client, and the client runs exactly one thing on the host: `harness rpc`. Everything
else is JSON sent to that process, never shell text, so it does not matter whether the host's shell
is sh, zsh, cmd or PowerShell.

## Requirements on the host
- An SSH server (see "Setting up a host" below), key-based login. Every ssh call uses
  `BatchMode=yes`: a host that needs a password fails with a message instead of hanging. Harness
  never reads, stores or sends passwords. Host names, keys and jump hosts come from `~/.ssh/config`.
- `harness` for that host's OS and architecture (`harness remote install HOST` copies this binary
  when the platform matches).
- `claude` installed and already signed in on the host. Harness never signs in for you.

## Commands
    harness remote check HOST[:PATH]             harness path and version, OS and architecture, claude (path and version), signed in
    harness remote install HOST [--yes]          scp this binary to the host's per-OS install path (asks y/N)
    harness remote init HOST:PATH                harness init in PATH (the directory must exist)
    harness remote chat HOST:PATH [--model M]    start or reuse a detached session there, attach
    harness remote attach HOST:PATH [ID]         reattach; default: the newest session still running
    harness remote sessions HOST:PATH            list sessions
    harness remote run HOST:PATH -- ARGS...      run a harness command detached, e.g. -- flow run --all
    harness remote logs HOST:PATH [--follow]     newest .harness/runs/remote-<ts>.log; --follow ends with the run
    harness remote stop HOST:PATH [ID]           stop a session (default: newest not stopped); prints its final status

`PATH` is absolute on the host (`/srv/app`, `C:\work\app`) or starts with `~/`. `remote check
HOST:PATH` also uses that workspace's `[backends.claude] cli` to resolve claude. Claude is resolved
by the backend's own rules: `$HARNESS_CLAUDE_BIN`, the workspace `cli`, `claude` on PATH, then
`~/.local/bin/claude` (`claude.exe` on Windows), then the newest file in
`~/.local/share/claude/versions` (a non-interactive ssh PATH lacks `~/.local/bin`). The hidden
`harness which-claude` prints the same resolution locally.

`remote run` starts the command detached with `.harness/runs/remote-<ts>.exit` holding its exit code
when it ends. `remote logs --follow` prints new text until that file appears, then prints
`exit code: N` and exits with N.

Locally the same sessions exist without ssh: `harness session start|list|attach|stop` and
`harness chat --detached`. In an attached session type a line to send it; `/interrupt` aborts the
running turn, `/stop` ends the session, `/detach` (or end of input) leaves it running.

A host with a harness older than this protocol prints one message: `harness on HOST is too old for
remote use ... Upgrade it with: harness remote install HOST`. A remote command that finds no harness
prints `harness remote install HOST`. `remote install` is never run implicitly, and a platform
mismatch is refused: harness never cross-compiles, so build or download the matching one.

## Finding harness on the host
The client tries these ssh commands in order, each a plain string with nothing to quote:

1. `harness rpc` (harness is on the host's PATH)
2. `~/.local/bin/harness rpc` (the Unix install path: Linux, macOS)
3. `%LOCALAPPDATA%\harness\harness.exe rpc` (the Windows install path)

The first that answers `hello` wins. A connection failure (ssh exit 255: no route, refused, no key)
stops the search with that error. The first successful `hello` records the host's OS, architecture
and which command worked in `remote-hosts.json` in the per-user state directory (see below); later
calls go straight to that command, and a known OS never tries the other OS's install path. Set
`HARNESS_REMOTE_BIN` to the harness path on the host (no spaces) to have it tried first.

`remote install` has to ask a host without harness what it runs, once, with fixed commands:
`uname -sm` (Linux, macOS), else `cmd /c echo %PROCESSOR_ARCHITECTURE%` (Windows; works in cmd and
PowerShell). It then copies the binary with `scp` to `.local/bin/harness.new` (Unix) or
`AppData/Local/harness/harness.exe.new` (Windows; relative to the login directory, which is the
home) and moves it into place, so a running copy is never overwritten in place. The install paths
assume the default `%LOCALAPPDATA%` (`C:\Users\NAME\AppData\Local`).

## The protocol
`harness rpc` reads requests from stdin and writes responses and notifications to stdout, one JSON
object per line, JSON-RPC 2.0. Nothing else is written to stdout. Each request is answered on its own
thread, so a streaming call does not block the next request; match responses by `id`. When stdin
closes, streams end and the process exits (detached sessions keep running). Lines the client reads
that are not JSON objects (a login banner) are ignored.

    -> {"jsonrpc":"2.0","id":1,"method":"hello","params":{"protocol":1}}
    <- {"jsonrpc":"2.0","id":1,"result":{"protocol":1,"version":"0.1.0","os":"linux",...}}

All methods except `hello` take `path`: the workspace directory on the host (absolute, or `~/...`).
The workspace is the nearest directory at or above it that has `.harness/`.

| method | params | result |
|---|---|---|
| `hello` | `protocol`?, `path`?, `signin`? (default true) | `{protocol, version, os, arch, harness_path, claude:{path,version,error}, loggedIn}` |
| `init` | `path` | `{created:[...], already_initialised}` |
| `status` | `path` | the dashboard `Summary` of that workspace (name, state, needs_you_reason, task, tasks_done/total, cost_today_usd, context_pct, colour, ...) |
| `sessions` | `path` | `{sessions:[{id,status,stale,heartbeat_age,started,model,task,viewers}]}`, newest first; `viewers` is how many attach streams look at the session now |
| `session.start` | `path`, `model`?, `task`? | `{id}` (a detached holder; needs claude installed and signed in) |
| `session.attach` | `path`, `id`, `from_seq`? (default 0) | streams `session.event` notifications; ends with `{end}` |
| `session.detach` | `id` | `{detached: n}`: ends that session's attach streams (`end` is `detached`) |
| `session.send` | `path`, `id`, `text`, `cid`? | `{ok}`; a `cid` (the sender's id for the message) already in the inbox is not added again, so a client may resend after a dropped connection |
| `session.control` | `path`, `id`, `cmd`: `interrupt` or `stop` | `{ok}`; `stop` waits for the session and adds `message` |
| `run` | `path`, `args`: [string] | `{log_id, log}`: a detached harness command |
| `logs` | `path`, `log_id`? (default newest), `follow`? | streams `log` notifications; ends with `{log_id, exit_code}` |
| `board` | `path` | the board snapshot (columns and cards) |
| `context` | `path`, `session`?, `probe`? (default true) | the context breakdown (what fills the window); `probe: false` never runs the small call to Claude |
| `thread` | `path`, `id` | `{entries}`: the task's thread |
| `conversation` | `path`, `id` | `{turns}`: the task's dispatches as conversation turns |
| `runs` | `path`, `since`? (`YYYY-MM-DD`) | `{records}`: the dispatch records, oldest first |
| `workflows` | `path` | `{names}` |
| `tasks.add` | `path`, `title`, `workflow`? (default `standard`) | `{id,title,state}` |
| `actions.approve`, `actions.reject`, `actions.retry` | `path`, `id`, `note`? | `{state}`: the task's state afterwards |
| `actions.move` | `path`, `id`, `to`, `note`? | `{state}` |
| `actions.note` | `path`, `id`, `text` | `{delivery}`: `{delivery:"session",session}` (sent to the running agent) or `{delivery:"pending"}` (read at the next run) |
| `actions.run` | `path`, `id` | `{log}`: starts `flow run <id>` detached |
| `check_log` | `path`, `id` | `{log}`: `{path,text}` of the task's newest check log, or `null` |
| `ws.watch` | `path` | streams `ws.event` notifications (`{stream, event}`, the same events the local UIs get from `events::watch`: `task_changed`, `thread_appended`, `dispatch_recorded`, `reload_needed`, `context_changed`); ends when the connection closes |

`hello` runs `claude --version` to resolve claude and, unless `signin` is false, `claude auth
status` for `loggedIn`: `true`, `false`, or `null` when it could not be asked. Only that flag is read
from the account. A `protocol` other than this build's is refused with `version`.

### Streaming
A streaming request gets notifications that carry `stream`, the request's `id`, and then its normal
response when the stream ends.

    <- {"jsonrpc":"2.0","method":"session.event","params":{"stream":2,"id":"s1767...","seq":7,"event":{...}}}
    <- {"jsonrpc":"2.0","method":"log","params":{"stream":3,"log_id":"remote-1767...","text":"..."}}
    <- {"jsonrpc":"2.0","method":"session.viewers","params":{"stream":2,"id":"s1767...","viewers":2}}
    <- {"jsonrpc":"2.0","method":"ws.event","params":{"stream":4,"event":{"type":"task_changed","id":1}}}
    <- {"jsonrpc":"2.0","id":2,"result":{"end":"stopped"}}

`session.attach` sends every event with `seq` greater than `from_seq`, then follows. It also sends
`session.viewers` whenever the number of people attached changes (at least 1: the stream itself).
Every attached stream is a viewer: it touches a file under `.harness/runs/live/<id>/viewers/` every
2 s, the holder counts the files touched in the last 6 s once a second and writes `viewers` into
`state.json`. When the holder takes a line from the inbox it logs a `user` event
(`{"type":"user","text":...,"cid":...}`), so every viewer sees every sender's messages in order,
and a viewer recognises its own by the `cid` it sent. It ends with
`end`: `stopped` (the session is over and everything was sent), `detached` (`session.detach`), or
`closed`. Closing the connection does not stop the session. To reconnect, attach again with the last
`seq` seen. `logs` sends whole lines as they are written; with `follow` it ends when the run's exit
file appears, with its `exit_code` (`null` for a log that has none yet).

### Errors
A failed request has `error: {code, message, data:{type}}`; `type` is one of:

| type | meaning |
|---|---|
| `not_initialised` | the folder has no `.harness/` (use `init`) |
| `claude_missing` | claude was not found or does not run on the host |
| `not_signed_in` | claude is not signed in; sign in on the host yourself |
| `bad_path` | the path is empty, relative, or not a directory on the host |
| `not_found` | no such session or log |
| `session_ended` | the session already stopped; nothing can be sent |
| `bad_params` | a parameter is missing or has the wrong type (also: a line that is not JSON, answered with `id: null`) |
| `unknown_method` | no such method |
| `version` | the client asked for another protocol version |
| `internal` | anything else; the message says what |

`code` is -32602 for `bad_params`, -32601 for `unknown_method` and -32000 for the rest.

## Using it from a UI
The terminal UI and the desktop app open `host:path` through one trait, `harness_core::api::Workspace`,
that a folder on this machine (`LocalWorkspace`) and one over rpc (`remote::RemoteWorkspace`) both
implement: board, thread, conversation, runs, context, workflows, add task, actions, check log,
status, live `watch`, sessions, chat, stop session, logs. View code never asks where the folder is.

How the bytes travel is one more seam, `harness_core::client::Transport` (`launch(host, command)`
returns a `Link`: a writer, a reader, and a handle on the far end). `SshTransport` is the system
`ssh`; another transport (TLS) only has to give back a `Link`. One connection is shared by all
callers; a reader thread routes each answer to the request waiting for it and each notification to
the stream named in `stream`.

A supervisor thread keeps the connection up and streams `ws.watch`. When it drops, calls fail at
once with `LinkDown` (the UI says "Reconnecting…" in the status bar and the workspace's dashboard
card shows the red "! Reconnect" badge), and the supervisor retries with a pause that starts at 0.5 s
and doubles up to 8 s. When the connection is back the UI says "Reconnected" once and reloads what
it shows. An attached chat session is attached again from the last `seq` it saw; what the person
typed meanwhile is held in the client, sent with a `cid` once the inbox is reachable, and never sent
twice.

## Files (all under `.harness/runs/live/<id>/` on the machine that runs the session)
| file | written by | content |
|---|---|---|
| `inbox.jsonl` | anyone | one user message per line: `{"text":"...","cid":"..."}` (`cid` is optional; a bare line is taken as text); the holder tails it by byte offset, logs a `user` event and sends each line, queued mid-turn |
| `viewers/` | rpc attach streams | one file per attached viewer, touched every 2 s; stale ones are removed by the holder |
| `events.jsonl` | holder | `{"seq":N,"event":{...}}` for every normalized event; `seq` rises from 1 |
| `state.json` | holder | pid, session_id, status (starting, idle, working, stopped, error), model, started, updated, heartbeat (unix seconds), viewers |
| `control` | anyone | `interrupt` or `stop`, one per line, tailed by offset |
| `holder.log` | holder | the holder's stderr |

The holder (`harness session serve ID`) refreshes the heartbeat every 2 s; a session is `stale` after
10 s without one (the holder died or the machine slept). One-shot runs (`run`) log to
`.harness/runs/remote-<ts>.log`.

## How reconnection works
`remote chat` and `remote attach` open one rpc connection and send `session.attach` with the last
sequence number they saved. Every event carries its `seq`; the last one shown is saved per user in
`$HARNESS_STATE_DIR`, else `$XDG_STATE_HOME/harness`, `%LOCALAPPDATA%\harness` or
`~/.local/state/harness` (file `remote-seq.json`, keyed by host, path and id). A reattach replays
exactly what was missed, then follows. The seq is written (temp file, then rename) at most once a
second while events arrive, and on exit, so even a killed client loses at most the last second. When
the connection drops, harness prints
`connection lost; the remote session keeps running. Reattach with: harness remote attach HOST:PATH ID`
and exits non-zero; it never stops the remote session. If `session.start` fails with `claude_missing`
or `not_signed_in`, or the first event of a session is an error, harness reports it, tells you to
log in on the host yourself, and stops. Lines you type while attached are sent with `session.send`.

The same state directory holds `workspaces.json` (the dashboard's list) and `remote-hosts.json`
(what `hello` recorded per host).

## Dashboard
A remote workspace's card is the `status` summary the host computed from its own files, so it shows
real tasks, cost and state. If the connection cannot be made (no route, no key, timeout) the card is
`needs_you` with reason `connection_lost`: the person must reconnect. A host with no harness, an old
one, a folder that is not set up, or a folder that does not exist is `unknown` with the reason in
`detail`.

## Detaching, per OS
The holder is started by `session start`, which returns once `state.json` exists, and survives the
starter exiting.
- Linux and macOS: in tmux session `harness-<id>` when `tmux` is on PATH (the holder's environment
  goes through a private file that is deleted, never a command line), else `setsid nohup`, else a
  separate process group. `HARNESS_NO_TMUX=1` skips tmux.
- Windows: a spawn with `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP`. No tmux, no shell.

One-shot runs (`run`) never use tmux.

## Setting up a host
The host needs an SSH server that accepts your key, then `harness` (see `remote install`) and a
signed-in `claude`. Connect once by hand (`ssh HOST`) to accept the host key.

- **Linux**: install `openssh-server` (`sudo apt install openssh-server`, or `sudo dnf install
  openssh-server`), `sudo systemctl enable --now ssh` (the unit is `sshd` on Fedora and Arch), and
  put your public key in `~/.ssh/authorized_keys`.
- **macOS**: System Settings, General, Sharing, turn on **Remote Login** (or `sudo systemsetup
  -setremotelogin on`), allow your user, and put your key in `~/.ssh/authorized_keys`.
- **Windows 10/11 and Server**: Settings, System, Optional features, add **OpenSSH Server** (or in
  an administrator PowerShell: `Add-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0`), then
  `Start-Service sshd` and `Set-Service -Name sshd -StartupType Automatic`. Put your public key in
  `C:\Users\NAME\.ssh\authorized_keys`; for an administrator account it goes in
  `C:\ProgramData\ssh\administrators_authorized_keys` instead, and that file must be owned by
  Administrators and SYSTEM only. The default shell (cmd) is fine; PowerShell works too, since
  harness sends it only the launch commands above. Install claude there too and sign in once
  at its own console.

## Windows notes
- The client side works on Windows with the built-in OpenSSH (`ssh`, `scp`); `HARNESS_SSH_BIN` and
  `HARNESS_SCP_BIN` select other executables. Arguments are passed as a vector, never through a shell.
- The Windows install path is `%LOCALAPPDATA%\harness\harness.exe`; the host's own `%LOCALAPPDATA%`
  expands it, so a user name with spaces needs no quoting.
- Paths in `HOST:PATH` may carry a drive letter (`win:C:\work\app`); only the first colon splits.
- `remote install` is refused when the host's OS or architecture differs from this build; copy a
  matching binary yourself.

## What is never copied
Passwords, keys, tokens, `~/.claude` or any Claude credentials, and environment secrets. The only
file `harness` sends to a host is its own binary, only after you confirm (or pass `--yes`). The
tmux launch forwards no `ANTHROPIC_*` or other credential variables.
