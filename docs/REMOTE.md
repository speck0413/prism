# Remote development

Run a workspace on another machine over SSH and talk to a live session from here. The session lives
on the remote, so closing the laptop, losing Wi-Fi or quitting the terminal does not stop it.

Prism has no transport of its own (owner decision 2026-12-10). Remote control is ssh: every
`remote` command takes `HOST:PATH`. Over a tailnet, use the machine's tailnet name with plain ssh or
Tailscale SSH. The web app (your phone's Prism) is reached over Tailscale, where `tailscale serve`
gives it HTTPS (see "Remote access" below). The direct TLS transport Prism once had is removed (see
"Control this computer from another one").

Any OS can be the host (Linux, macOS or Windows) and any OS can be the client. The transport is the
system OpenSSH client, and the client runs exactly one thing on the host: `prism rpc`. Everything
else is JSON sent to that process, never shell text, so it does not matter whether the host's shell
is sh, zsh, cmd or PowerShell.

## Requirements on the host
- An SSH server (see "Setting up a host" below), key-based login. Every ssh call uses
  `BatchMode=yes`: a host that needs a password fails with a message instead of hanging. Prism
  never reads, stores or sends passwords. Host names, keys and jump hosts come from `~/.ssh/config`.
- `prism` for that host's OS and architecture (`prism remote install HOST` copies this binary
  when the platform matches).
- `claude` installed and already signed in on the host. Prism never signs in for you.

## Commands
    prism remote check HOST[:PATH]             prism path and version, OS and architecture, claude (path and version), signed in
    prism remote install HOST [--yes]          scp this binary to the host's per-OS install path (asks y/N)
    prism remote add HOST:PATH                 check the host, then add the project to this computer's project list
    prism remote init HOST:PATH                prism init in PATH (the directory must exist)
    prism remote chat HOST:PATH [--model M]    start or reuse a detached session there, attach
    prism remote attach HOST:PATH [ID]         reattach; default: the newest session still running
    prism remote sessions HOST:PATH            list sessions
    prism remote run HOST:PATH -- ARGS...      run a prism command detached, e.g. -- run
    prism remote logs HOST:PATH [--follow]     newest .prism/runs/remote-<ts>.log; --follow ends with the run
    prism remote stop HOST:PATH [ID]           stop a session (default: newest not stopped); prints its final status

`PATH` is absolute on the host (`/srv/app`, `C:\work\app`) or starts with `~/`. `remote check
HOST:PATH` also uses that workspace's `[backends.claude] cli` to resolve claude. Claude is resolved
by the backend's own rules: `$PRISM_CLAUDE_BIN`, the workspace `cli`, `claude` on PATH, then
`~/.local/bin/claude` (`claude.exe` on Windows), then the newest file in
`~/.local/share/claude/versions` (a non-interactive ssh PATH lacks `~/.local/bin`). The hidden
`prism which-claude` prints the same resolution locally.

`remote run` starts the command detached with `.prism/runs/remote-<ts>.exit` holding its exit code
when it ends. `remote logs --follow` prints new text until that file appears, then prints
`exit code: N` and exits with N.

Locally the same sessions exist without ssh: `prism session start|list|attach|stop` and
`prism chat --detached`. In an attached session type a line to send it; `/interrupt` aborts the
running turn, `/stop` ends the session, `/detach` (or end of input) leaves it running.

A host with a prism older than this protocol prints one message: `prism on HOST is too old for
remote use ... Upgrade it with: prism remote install HOST`. A remote command that finds no prism
prints `prism remote install HOST`. `remote install` is never run implicitly, and a platform
mismatch is refused: prism never cross-compiles, so build or download the matching one.

## Finding prism on the host
The client tries these ssh commands in order, each a plain string with nothing to quote:

1. `prism rpc` (prism is on the host's PATH)
2. `~/.local/bin/prism rpc` (the Unix install path: Linux, macOS)
3. `%LOCALAPPDATA%\prism\prism.exe rpc` (the Windows install path)

The first that answers `hello` wins. A connection failure (ssh exit 255: no route, refused, no key)
stops the search with that error. The first successful `hello` records the host's OS, architecture
and which command worked in `remote-hosts.json` in the per-user state directory (see below); later
calls go straight to that command, and a known OS never tries the other OS's install path. Set
`PRISM_REMOTE_BIN` to the prism path on the host (no spaces) to have it tried first.

`remote install` has to ask a host without prism what it runs, once, with fixed commands:
`uname -sm` (Linux, macOS), else `cmd /c echo %PROCESSOR_ARCHITECTURE%` (Windows; works in cmd and
PowerShell). It then copies the binary with `scp` to `.local/bin/prism.new` (Unix) or
`AppData/Local/prism/prism.exe.new` (Windows; relative to the login directory, which is the
home) and moves it into place, so a running copy is never overwritten in place. The install paths
assume the default `%LOCALAPPDATA%` (`C:\Users\NAME\AppData\Local`).

## The protocol
`prism rpc` reads requests from stdin and writes responses and notifications to stdout, one JSON
object per line, JSON-RPC 2.0. Nothing else is written to stdout. Each request is answered on its own
thread, so a streaming call does not block the next request; match responses by `id`. When stdin
closes, streams end and the process exits (detached sessions keep running). Lines the client reads
that are not JSON objects (a login banner) are ignored.

    -> {"jsonrpc":"2.0","id":1,"method":"hello","params":{"protocol":1}}
    <- {"jsonrpc":"2.0","id":1,"result":{"protocol":1,"version":"0.1.0","os":"linux",...}}

All methods except `hello` take `path`: the workspace directory on the host (absolute, or `~/...`).
The workspace is the nearest directory at or above it that has `.prism/`.

| method | params | result |
|---|---|---|
| `hello` | `protocol`?, `path`?, `signin`? (default true) | `{protocol, version, os, arch, prism_path, claude:{path,version,error}, loggedIn}` |
| `init` | `path` | `{created:[...], already_initialised}` |
| `status` | `path` | the dashboard `Summary` of that workspace (name, state, needs_you_reason, task, tasks_done/total, cost_today_usd, context_pct, colour, ...), plus `kind` and `setup` (true when the folder has `.prism/`; false with `setup_error`, a plain sentence, when it is not set up and could not be) |
| `sessions` | `path` | `{sessions:[{id,status,stale,heartbeat_age,started,model,task,viewers,chat}]}`, newest first; `viewers` is how many attach streams look at the session now |
| `session.start` | `path`, `model`?, `effort`?, `task`?, `mode`? (`auto`, `chat`, `code`), `routed`?, `chat`? (`new` or a saved chat's id) | `{id}` (a detached holder; needs claude installed and signed in). With a `mode` the holder routes every message like a chat on this machine does. With `chat` it is that saved chat: its topics and slash commands work as in the chat windows (`note` and `topics` events), and on reopening it replays the current topic |
| `session.model` | `path`, `id`, `model` (`auto`, a family or a model of your own), `effort`? | `{ok}`: from the next message on; `session_ended` when the holder is gone |
| `upload.stage` | `path`, `name`, `data` (base64, up to 20 MB) | `{path, name, size}`: the file kept as the web's upload keeps it; send `path` in `session.send`'s `files`. `bad_params` says in words why a file is refused |
| `upload.discard` | `path`, `file` (a staged `path`) | `{ok}`: removes a staged file that will not be sent; `not_found` when it is not a staged file |
| `chats` | `path` | `{chats:[{id,title,last_used,cost_usd,topics,session}]}`, newest first; `session` is a live holder's id or null |
| `chat.delete` | `path`, `chat` | `{ok}`: stops the chat's holders and deletes it; `not_found` when there is no such chat |
| `chat.info` | `path`, `chat` | `{changed:[file], shared:[file], refs:[{ref,label,chat}]}` across the chat's topics: files its edit and write tool calls changed and files sent with its messages (project-relative), and topics of other chats it points to; empty for a chat that is not saved |
| `client.note` | `kind`, `method`, `age_ms`, `idle_ms`, `ready`, `outbox`, `visible`, `standalone`, `up` | `{ok}`: the web page reports a stall (a call that timed out, a link that did not answer) as one line in `web-client.log` of the state folder; numbers and flags only, never text; at most one a second, 256 KiB in all |
| `chat.choices` | `path` | `{show,model,effort,models:[{value,label,name,id,own,efforts,on_off}]}`: Auto (named by its router model), the families and your own models (`name` is the model id the entry runs), each with its effort levels (pi's thinking levels for a model pi runs; `on_off` when its server only turns thinking on or off) |
| `slash.list` | `path`, `filter`? | `{commands:[{name,category,args,about,completion}]}` from commands.md, best match first |
| `session.attach` | `path`, `id`, `from_seq`? (default 0) | streams `session.event` notifications; ends with `{end}`: `stopped` (the session ended), `gone` (its holder process died; the session is marked stopped), `detached`, `closed` |
| `session.detach` | `id` | `{detached: n}`: ends that session's attach streams (`end` is `detached`) |
| `session.send` | `path`, `id`, `text`, `cid`?, `profile`? (`ask`, `research`), `web`?, `mcp`?, `refs`?, `files`? | `{ok}`; `files` are project-relative paths of attached files (`bad_path` when one is not a file of the project), each named to the agent in one line before the message (`text` may be empty when there are files); a `cid` (the sender's id for the message) already in the inbox is not added again, so a client may resend after a dropped connection; `session_ended` also when the session's holder process is gone (the message is not taken; open the chat again and resend) |
| `session.control` | `path`, `id`, `cmd`: `interrupt`, `stop`, `choose` (with `ask`, the id of an `ask` event, and `key`: `switch`, `keep` or `restore`), `mode` (with `mode`: `ask`, `code` or `plan`, and for plan an optional `kind`: `new`, `feature` or `bug`) `effort` (with `level`: an effort level, or empty for the model's default; from the next message on, the chat keeps its model), `model` (with `model`: `auto`, a family or a model of the host's own, and an optional `effort`; from the next message on) or `undo` (with `checkpoint`, the id of a `checkpoint` event) | `{ok}`; `stop` waits for the session and adds `message` |
| `run` | `path`, `args`: [string] | `{log_id, log}`: a detached prism command |
| `logs` | `path`, `log_id`? (default newest), `follow`? | streams `log` notifications; ends with `{log_id, exit_code}` |
| `context` | `path`, `session`?, `probe`? (default true) | the context breakdown (what fills the window); `probe: false` never runs the small call to Claude |
| `runs` | `path`, `since`? (`YYYY-MM-DD`) | `{records, earlier?}` returns dispatches oldest first. For each successful retry, `earlier` maps its zero-based record index to `{calls, label}`. The indices in `calls` are earlier failures to fold under this answer. Include their cost, and exclude them from the failure count. |
| `run.state` | `path` | `{running, request, needs_you, check}`: whether a run holds the folder, the words of a run that stopped, its choices (`why`, `tried`, `tail`, `options`, `default`; null when none waits) and the check command that judges runs |
| `run.record` | `path`, `ts`, `session_id` (as in `runs`) | `{text, cut}`: the start of that call's record (up to 2 MB, whole lines) |
| `files.list` | `path`, `dir`? (project-relative, default the top), `ignored`? | `{dir, entries:[{name,kind: dir/file/link,size,ignored}]}`, folders first; `.git` is never listed and git-ignored entries only with `ignored`. Read-only; a path that is absolute, climbs out with `..` or leads through a link out is `bad_path` |
| `files.read` | `path`, `file` | `{kind: text/image/binary/large, size, text?, mime?, data?}`: text up to 512 KB, an image up to 6 MB as base64 |
| `files.search` | `path`, `query`, `ignored`? | `{hits:[path], cut}`: files whose name or path holds the query (up to 200), ignored files left out |
| `git.status` | `path` | `{branch, changed, new, deleted, counts}`: the working tree's files by group against the last commit, `counts` the lines added and removed per file (`{file: [added, removed]}`); `not_found` when the folder is not a git repository |
| `git.diff` | `path`, `file`?, `full`? | `{diff, cut}`: unified diff of the working tree against the last commit (HEAD) of one file or of everything, untracked files included (a new file reads as added lines); `full` gives the whole file as context |
| `git.log` | `path` | `{commits:[{hash,short,author,time,subject}]}`: the last 30 |
| `git.show` | `path`, `commit` | `{hash,author,time,subject,body,diff,cut}` |
| `checkup` | `path`, `model`? (the chat's pick: the lines name its harness) | `{lines:[{level: ok/warn/problem, text, fix: {id, label}\|null}]}`: Check setup in plain words with the one action per problem |
| `checkup.selftest` | `path` | the same lines for the sandbox self test (the first time takes up to a minute) |
| `settings.get` | `path` | prism.toml as data (`config`), `show_models`, `model`, and the lists `mcp`, `agents`, `skills`, `extensions` (with each code's sha-256 and `trusted`/`untrusted`/`failed`), `workflows`, `memory`, `models`; `host_signed_in` is the host's claude sign-in |
| `settings.set` | `path`, `key` (`show_models`, `model`, `plan.model`, `plan.effort`, ...), `value` | `{message}` |
| `settings.add`, `settings.remove` | `path`, `section` (`mcp`, `agents`, `skills`, `extensions`, `memory`), `text` / `key` | `{message}` |
| `settings.trust` | `path`, `seen`? (file name to hash) | `{message}`: trusts the extensions, refused if the code is not what `seen` says was shown |
| `settings.pin` | `path`, `family` (or `role:NAME`), `pin` | `{message}` |
| `reload` | `path`, `items`? (none: all) | `{changes:[[item,what]], unchanged, restart, reasons, warnings}` against what this connection last saw; sessions that must restart are told to |
| `context.items`, `context.item` | `path`, `name` | `{items:[{name,description}]}`; `{text}` (wrapped for a message) |
| `ws.watch` | `path` | streams `ws.event` notifications (`{stream, event}`, the same events the local UIs get from `events::watch`: `dispatch_recorded`, `reload_needed`, `context_changed`); ends when the connection closes |
| `plan.list` | `path` | `{plans:[{id,idea,mode,state,done,updated,busy,building}], folder, modes:[{value,label,enabled,why,note,depth}], depths:[{value,label,note}], model, effort}`: the project's plans (Plan it with me), what the folder holds (`empty`, `unplanned`, `planned`), this folder's choices in order (a greyed-out one has `enabled` false and `why`) with their default depth, and the interviewer's model and effort (`settings.set` keys `plan.model`, `plan.effort`; empty is the chat's) |
| `plan.get` | `path`, `plan` | the plan as the desktop app shows it: `{id, idea, mode, mode_label, depth, progress:{text,stage,unsettled_assumed}, cost, busy, phase, items, last_lines, lines:[{id,area,area_name,text,assumed,state,answer,unsent}], messages:[{agent,text,blocks}], finished, cards, build}`; `blocks` are the agent's message split into `area`, `line`, `prose` (each line with the question number it starts, or null) and `done`; `cards` holds the areas and cards with their state and what may be done to them; `build` says whether a build runs and how the last one ended |
| `plan.start` | `path`, `idea` (optional for `import`: a note for the agent), `mode` (`new`, `feature`, `bug`, `import`), `depth`? (`thorough`, `quick`), `app`? (an app-sized feature), `issues`? (an import reads the open GitHub issues with `gh`; default true) | `{plan, error}` after the interviewer's first turn; streams `plan.text` `{text}` notifications while it writes. The folder's rules apply: a greyed-out mode is refused with its reason, `new` where there is a plan is an app-sized feature, and a feature or a fix in a folder with no plan runs a quick import first. An import's `plan` has `import` (`listed`, `skipped`, `docs`, `issues`, `no_issues`) and, once drafted, `draft` (`reason`, `built`, `todo`, `cards`) |
| `plan.accept` | `path`, `plan` | the plan (as `plan.get`): an import's draft accepted; its cards are saved, the built ones done. Refused while an answer that changes a line is not sent |
| `board.get` | `path` | `{summary:{plan,title,about,lines,areas:[{name,lines}]}, groups:[{plan,label,mode,app,total,done,building}], columns:[{key,label,cards:[{plan,id,title,area,held,next,reason}]}], building, text}`: the Board, every card of the finished plans by stage (`todo`, `planned`, `building`, `checking`, `needs_you`, `done`); `text` is the compact column list of `prism board` |
| `plan.send` | `path`, `plan`, `text` | `{plan, error}`: the typed answers (`4. words`, `Q2. words`, the words `Confirm`, `Agent's call`) and the lines answered with `plan.answer`, as one turn; streams `plan.text` |
| `plan.answer` | `path`, `plan`, `line`?, `state` (`confirmed`, `changed`, `agents_call`), `text`? | the plan (as `plan.get`): one line answered, sent with the next `plan.send`; no `line` with `confirmed` confirms every open line of the last message |
| `cards.act` | `path`, `plan`, `act`, and per act `card`, `area`, `on`, `step`, `before`, `text`, `title`, `acceptance`, `spec`, `cards` | `{plan, notice}`: one of the card actions of the desktop app: `do_next`, `build_card` (this card next and the build starts), `move` (`step` -1 or 1), `move_to` (`area`, `before`), `hold`, `drop`, `mark_done`, `archive`, `archive_area`, `retry`, `stop_card`, `edit`, `comment`, `reopen`, `add` (`cards` from `cards.ask`), `split` (`cards` from `cards.ask`), `stop_now`; `notice` is the sentence the app shows |
| `cards.ask` | `path`, `plan`, `kind` (`why`, `add`, `split`), `card`?, `area`?, `text`? | `{text, cards}`: the interviewer's answer and, for `add` and `split`, the cards it proposes; nothing in the plan changes |
| `build.start` | `path`, `plan` | `{started}`: builds the finished plan card by card on the host; it goes on when the client goes; follow it with `plan.get` |
| `build.stop` | `path`, `plan`, `now`? | `{stopping}`: after the card that runs, or (`now`) at once |
| `projects.add` | `path` (a folder in the host's home folder or the server's root) | `{path, name, initialised, setup_error}`: the folder is on the web app's list (and in the registry) and set up for Prism (as `init`); `initialised` false with `setup_error` when it could not be |
| `projects.remove` | `path`, `folder?` (`keep` default, `trash`, `delete`) | `{removed, folder}`: off the list; `keep` leaves the folder alone, `trash` moves it to the home trash (freedesktop.org spec, `~/.Trash` on macOS, refused on Windows), `delete` removes it. Trash and delete stop the project's chats first and refuse the home folder, a shared root and a folder that holds another listed project |
| `projects.likely` | | `{projects:[{name,path,git,prism,plan}], root}`: folders right under the server's roots (else `~/projects`, `~/Documents/projects`, `~/src`, `~/code` and the home folder) that hold `.git` or `.prism` |
| `projects.clone` | `url` (`https://`, `ssh://` or `git@host:path`) | as `projects.add`: the repository is cloned into the first of those folders and put on the list |
| `fs.dirs` | `path`? (default the home folder) | `{path, name, parent, prism, dirs:[{name,path,prism}], cut, roots:[{name,path}]}`: the folders in a folder (no files, no hidden folders), for a folder browser; only inside the home folder and the server's root, else `bad_path` |

`hello` runs `claude --version` to resolve claude and, unless `signin` is false, `claude auth
status` for `loggedIn`: `true`, `false`, or `null` when it could not be asked. Only that flag is read
from the account. A `protocol` other than this build's is refused with `version`.

### Modes, tasks and settings on a host
A remote workspace works like a local one. `session.send` carries the chat mode and, when the
client already knows it, a profile; the holder routes on the host (its router, catalogue and
auth), starts or restarts the session on the profile with `--resume` only when the profile
differs, and says what it did with `routed` events (`ask`, `research`, `plan`, `suggest`) and,
for the planner, a `planned` event. `plan` is also a call of its own ("Make this a task"). Both UIs'
Settings, Reload and Add context use `settings.*`, `reload` and `context.*` through the same
`Workspace` trait a local folder implements. Only sign-in is per host: it is shown, never asked
for, from a remote workspace.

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
Every attached stream is a viewer: it touches a file under `.prism/runs/live/<id>/viewers/` every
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
| `not_initialised` | the folder has no `.prism/` (use `init`). A listed project is set up the first time a method needs it; this error then says why that failed |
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
The terminal UI and the desktop app open `host:path` through one trait, `prism_core::api::Workspace`,
that a folder on this machine (`LocalWorkspace`) and one over rpc (`remote::RemoteWorkspace`) both
implement: runs, context,
status, live `watch`, sessions, chat, stop session, logs. View code never asks where the folder is.

How the bytes travel is one more seam, `prism_core::client::Transport` (`launch(host, command)`
returns a `Link`: a writer, a reader, and a handle on the far end). `SshTransport` is the system
`ssh`, the one transport in the spec; another transport only has to give back a `Link`. Both UIs and
the `remote` commands go through it, so reconnect, several viewers and live events work the same
everywhere. One connection is shared by all
callers; a reader thread routes each answer to the request waiting for it and each notification to
the stream named in `stream`.

A supervisor thread keeps the connection up and streams `ws.watch`. When it drops, calls fail at
once with `LinkDown` (the UI says "Reconnecting…" in the status bar and the workspace's dashboard
card shows the red "! Reconnect" badge), and the supervisor retries with a pause that starts at 0.5 s
and doubles up to 8 s. When the connection is back the UI says "Reconnected" once and reloads what
it shows. An attached chat session is attached again from the last `seq` it saw; what the person
typed meanwhile is held in the client, sent with a `cid` once the inbox is reachable, and never sent
twice.

## Files (all under `.prism/runs/live/<id>/` on the machine that runs the session)
| file | written by | content |
|---|---|---|
| `inbox.jsonl` | anyone | one user message per line: `{"text":"...","cid":"..."}` (`cid` is optional; a bare line is taken as text); the holder tails it by byte offset, logs a `user` event and sends each line, queued mid-turn |
| `viewers/` | rpc attach streams | one file per attached viewer, touched every 2 s; stale ones are removed by the holder |
| `events.jsonl` | holder | `{"seq":N,"event":{...}}` for every normalized event; `seq` rises from 1 |
| `state.json` | holder | pid, session_id, status (starting, idle, working, stopped, error), model, started, updated, heartbeat (unix seconds), viewers |
| `control` | anyone | `interrupt` or `stop`, one per line, tailed by offset |
| `holder.log` | holder | the holder's stderr |

The holder (`prism session serve ID`) refreshes the heartbeat every 2 s; a session is `stale` after
10 s without one (the holder died or the machine slept). One-shot runs (`run`) log to
`.prism/runs/remote-<ts>.log`.

## How reconnection works
`remote chat` and `remote attach` open one rpc connection and send `session.attach` with the last
sequence number they saved. Every event carries its `seq`; the last one shown is saved per user in
`$PRISM_STATE_DIR`, else `$XDG_STATE_HOME/prism`, `%LOCALAPPDATA%\prism` or
`~/.local/state/prism` (file `remote-seq.json`, keyed by host, path and id). A reattach replays
exactly what was missed, then follows. The seq is written (temp file, then rename) at most once a
second while events arrive, and on exit, so even a killed client loses at most the last second. When
the connection drops, prism prints
`connection lost; the remote session keeps running. Reattach with: prism remote attach HOST:PATH ID`
and exits non-zero; it never stops the remote session. If `session.start` fails with `claude_missing`
or `not_signed_in`, or the first event of a session is an error, prism reports it, tells you to
log in on the host yourself, and stops. Lines you type while attached are sent with `session.send`.

The same state directory holds `workspaces.json` (the dashboard's list) and `remote-hosts.json`
(what `hello` recorded per host).

## Dashboard
A remote workspace's card is the `status` summary the host computed from its own files, so it shows
real tasks, cost and state. If the connection cannot be made (no route, no key, timeout) the card is
`needs_you` with reason `connection_lost`: the person must reconnect. A host with no prism, an old
one, a folder that is not set up, or a folder that does not exist is `unknown` with the reason in
`detail`.

## Detaching, per OS
The holder is started by `session start`, which returns once `state.json` exists, and survives the
starter exiting.
- Linux and macOS: in tmux session `prism-<id>` when `tmux` is on PATH (the holder's environment
  goes through a private file that is deleted, never a command line), else `setsid nohup`, else a
  separate process group. `PRISM_NO_TMUX=1` skips tmux.
- Windows: a spawn with `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP`. No tmux, no shell.

One-shot runs (`run`) never use tmux.

## Setting up a host
The host needs an SSH server that accepts your key, then `prism` (see `remote install`) and a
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
  prism sends it only the launch commands above. Install claude there too and sign in once
  at its own console.

## Windows notes
- The client side works on Windows with the built-in OpenSSH (`ssh`, `scp`); `PRISM_SSH_BIN` and
  `PRISM_SCP_BIN` select other executables. Arguments are passed as a vector, never through a shell.
- The Windows install path is `%LOCALAPPDATA%\prism\prism.exe`; the host's own `%LOCALAPPDATA%`
  expands it, so a user name with spaces needs no quoting.
- Paths in `HOST:PATH` may carry a drive letter (`win:C:\work\app`); only the first colon splits.
- `remote install` is refused when the host's OS or architecture differs from this build; copy a
  matching binary yourself.

## What is never copied
Passwords, keys, tokens, `~/.claude` or any Claude credentials, and environment secrets. The only
file `prism` sends to a host is its own binary, only after you confirm (or pass `--yes`). The
tmux launch forwards no `ANTHROPIC_*` or other credential variables.

## Control this computer from another one
Settings > Remote access (web app, desktop app and terminal app alike) has a section **Control
this computer from another one**. Prism listens on nothing for this: the other computer's Prism
logs in over ssh and runs `prism rpc` here (see "Commands" above). The section offers two ways,
each with what this computer needs once (Copy, and Run through the system's own password prompt;
Prism never runs `sudo`) and what to type on the other computer, with this computer's address and
the open project filled in (Copy only: those run there):

- **Over Tailscale SSH**: `tailscale set --ssh` here (Linux, and macOS with the open-source
  tailscaled; Tailscale SSH cannot serve a Windows computer). Your tailnet's access rules decide
  who may log in; no keys to copy. On the other computer:

      prism remote check you@this-computer.your-tailnet.ts.net
      prism remote add you@this-computer.your-tailnet.ts.net:~/project

- **Over ssh**: turn on the ssh server here (Linux: install `openssh-server` if missing, then
  `systemctl enable --now ssh` (or `sshd`), and open port 22 in `ufw`/`firewalld` if one is on;
  macOS: `systemsetup -setremotelogin on`, or System Settings > General > Sharing > Remote Login;
  Windows: add the OpenSSH Server capability and start `sshd`). On the other computer, once:
  `ssh-copy-id you@ADDRESS` (Prism never uses passwords), then the same `prism remote check` and
  `prism remote add` with this computer's address.

`prism remote add HOST:PATH` checks the host like `remote check` and then puts the project in that
computer's project list, where the desktop, terminal and web apps show it.

Prism's own TLS transport (`prism serve`, `tls://` addresses, `prism remote pair`, and the
`[remote] control` / `control_port` settings) was removed (owner decision 2026-12-10). Old
settings files that still have `control` or `control_port` are read without complaint; the keys do
nothing.

## Remote access (the web app, hosted by any Prism)

Settings > Remote access (web app, desktop app and terminal app alike) turns on this computer's
web app (your phone's Prism). Remote control from another computer is `prism remote` over ssh
(above). These are settings of this computer, kept in your user file only:

    [remote]
    web = true
    web_recipe = "tailscale"   # or "ip" or "hostname"
    web_port = 6080
    # web_address = "192.168.1.20"   # By IP: which address (default: the first IPv4 one that is not loopback)
    # web_hostname = "devai.local"   # By hostname: which name

A project's `.prism/prism.toml` cannot set them.

**Who hosts.** Whichever Prism is open hosts what is on: the terminal app, the desktop app (through
a helper that ends with the window), or `prism web start` in a terminal or a
service. Only one can hold the port; the others show "Running in another Prism (pid N)". Every
Prism checks once an hour and starts what is on but not running (after a crash, say). Stop pauses
it until you press Start again, wherever you press it.

    prism web start            # hosts it here, in the foreground; prints the address and a code
    prism web status           # who hosts it, the address, the pairing code, paired browsers
    prism web restart          # picks up changed settings
    prism web stop             # stops it, wherever it runs, and pauses it

`prism web --listen ADDRESS:PORT` still works as before (no pairing) and also takes the host lock,
so `prism web stop` stops it too.

**How the phone reaches it (recipes).**
- **Over Tailscale** (default): Prism listens on `127.0.0.1:PORT` only and runs
  `tailscale serve --bg --https=PORT http://127.0.0.1:PORT`; open
  `https://NAME.TAILNET.ts.net:PORT/` on a device in your tailnet. No code: your tailnet is the
  login. Stopping runs `tailscale serve --https=PORT off`. If Tailscale says serve needs root,
  Settings offers the one-time `sudo tailscale set --operator=$USER` (Run asks for your password
  in the system prompt).
- **By IP**: listens on one address of this computer (Settings lists them: Wi-Fi, wired,
  Tailscale, ...). Each browser pairs once with a code.
- **By hostname**: the same, opened by this computer's name (`http://NAME:PORT/`).

**Pairing (By IP and By hostname).** The first visit shows a pair page. Type the 6-digit code that
Settings shows (`123-456`; a new one with New code or `prism web status`). A code lasts 10 minutes,
works once and ends after 5 wrong tries. The browser keeps a cookie (HttpOnly, SameSite=Strict);
Settings lists paired browsers with Remove. Every request without it is refused.

**Commands you may need.** Settings lists the ones that apply to this computer, each with Copy and
Run: opening the port in the firewall (`ufw` or `firewalld` on Linux, the application firewall on
macOS, `netsh advfirewall` on Windows) and the Tailscale operator. Run shows the command first and
then asks for your password in the system's own prompt (pkexec, the macOS administrator dialog, or
Windows' User Account Control); Prism never runs `sudo` itself. Without a graphical prompt it says
to run the command in a terminal.

**Notifications.** The phone can get a notification when Prism needs you (a question, a run or
cards that stopped for you), when a run or build finishes or a chat answers while you are away,
and when something fails. Turn them on in the web app on the phone: Settings > Notifications >
Turn on notifications (the phone asks once). This needs HTTPS, so use the **Over Tailscale**
address; on an iPhone (iOS 16.4 or later) first add Prism to the Home Screen (Share, Add to Home
Screen) and turn them on from the Home Screen app. Each kind has a switch; Send test sends one to
every browser that turned them on. They are this computer's settings:

    [notify]
    needs_you = true
    finished = true
    failed = true

The key pair that signs them and the list of browsers stay in your user settings folder
(`push/` beside `prism.toml`). Messages are end-to-end encrypted for the phone and go through its
push service (Apple, Google, Mozilla), so this computer needs outbound internet. Removing a paired
browser stops its notifications too.
