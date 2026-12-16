//! End-to-end tests: the real `App` driven with key and mouse events, a fake `claude`, a temp
//! workspace, and assertions on rendered frames (ratatui's `TestBackend`). Each asserted frame is
//! also written as an SVG to `target/tui-shots/` (see `svg.rs`).
//!
//! Nothing here sleeps: tests block on the app's own message channel until the state they wait
//! for has arrived.

use super::app::{App, Effect, Section, View};
use super::svg;
use super::theme::{Depth, Mode, Theme};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use prism_core::init;
use prism_core::registry::{Entry, Registry};
use prism_core::workspace::Workspace;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::Color;
use ratatui::Terminal;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

/// How long the tests wait in silence for the app's next message. Generous because the fake
/// agent is a shell script and a loaded machine can leave it unscheduled for seconds.
const WAIT: Duration = Duration::from_secs(30);

/// One fake `claude` for everything the TUI starts: `auth status|login`, live sessions
/// (`--input-format stream-json`), the context overhead probe (prompt `ok`) and scripted one-shot
/// flow calls (`reply.N`, `hook.N`).
const FAKE: &str = r#"#!/bin/bash
D="$PRISM_TEST_DIR"
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
if [ "$1" = auth ]; then
  case "$2" in
    status) if [ -f "$D/loggedin" ]; then echo '{"loggedIn":true}'; else echo '{"loggedIn":false}'; fi; exit 0 ;;
    login) echo yes > "$D/loggedin"; exit 0 ;;
  esac
fi
case "$*" in
*--input-format*)
  n=$(( $(cat "$D/starts" 2>/dev/null || echo 0) + 1 )); echo $n > "$D/starts"
  printf '%s\0' "$@" > "$D/argv.live.$n"
  sid="live-$n"; inited=0
  content() { printf '%s' "$1" | sed 's|.*</cwd>\\n\\n|"content":"|;s/.*"content":"\([^"]*\)".*/\1/;s/\\n\\nMode: .*//'; }
  while IFS= read -r line; do
    text=$(content "$line")
    echo "recv:$text" >> "$D/order.log"
    if [ $inited = 0 ]; then
      echo '{"type":"system","subtype":"init","session_id":"'$sid'","model":"fake","tools":[],"mcp_servers":[]}'
      inited=1
    fi
    if [ "$text" = slow ]; then
      echo '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"sleep"}}],"usage":{}}}'
      if IFS= read -r -t 5 more; then
        more=$(content "$more"); echo "recv:$more" >> "$D/order.log"
        # A test that wants to look at the queued message first holds the answer back.
        while [ -f "$D/hold" ]; do sleep 0.02; done
        reply="handled slow and $more"
      else
        reply="handled slow"
      fi
    elif printf '%s' "$text" | grep -q -e '\\n\\n@' -e '^@'; then
      # A search of the topic files the agent was told about: a Grep call, then what it found.
      f=$(printf '%s' "$text" | sed 's/.* = \([^);]*\.md\).*/\1/')
      found=$(grep -i -m1 mixer "$f" | tr -d '"')
      echo '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"g1","name":"Grep","input":{"pattern":"mixer","path":"'"$f"'"}}],"usage":{}}}'
      echo '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"g1","content":"'"$found"'"}]}}'
      reply="found: $found"
    elif [ "$text" = think ]; then
      # Thinking in pieces, then the whole block.
      echo '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Weighing the "}}}'
      echo '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"two options."}}}'
      echo '{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"Weighing the two options."}],"usage":{}}}'
      reply="thought it over"
    elif [ -f "$D/run.$text" ]; then
      # A Code turn's edit: an Edit call, and the script makes the change.
      echo '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"e1","name":"Edit","input":{"file_path":"a.txt","old_string":"before","new_string":"after"}}],"usage":{}}}'
      # A second edited file when the test asks for one (`second_file` holds its name).
      if [ -f "$D/second_file" ]; then
        cat "$D/second_file"
      fi
      bash "$D/run.$text"
      echo '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"e1","content":"ok"}]}}'
      if [ -f "$D/second_file" ]; then
        echo '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"e2","content":"ok"}]}}'
      fi
      reply="edited it"
    else
      reply="echo $text"
    fi
    cr=$(cat "$D/tokens" 2>/dev/null || echo 1000)
    k=$(( $(cat "$D/msgs" 2>/dev/null || echo 0) + 1 )); echo $k > "$D/msgs"
    echo '{"type":"assistant","uuid":"m-'$k'","message":{"content":[{"type":"text","text":"'"$reply"'"}],"usage":{"input_tokens":1000,"cache_read_input_tokens":'$cr',"cache_creation_input_tokens":0,"output_tokens":5}}}'
    echo "result" >> "$D/order.log"
    echo '{"type":"result","session_id":"'$sid'","is_error":false,"num_turns":1,"duration_ms":1,"total_cost_usd":0.01,"usage":{"input_tokens":10,"output_tokens":5},"result":"x"}'
  done
  exit 0 ;;
esac
prompt=$(cat)
case "$prompt" in
  *"TRAITS: cross_file="*)
    # Auto's router: answers the traits of the size in "$D/size" (SMALL without one), logged as route.N.
    r=$(( $(cat "$D/routes" 2>/dev/null || echo 0) + 1 )); echo $r > "$D/routes"
    printf '%s' "$prompt" > "$D/route.$r"
    size=$(cat "$D/size" 2>/dev/null || echo SMALL)
    # A one-shot answers in plain text (`--output-format text`).
    # A size word in the file stands for traits the table maps to that size.
    case "$size" in SMALL) echo "TRAITS: ";; MEDIUM) echo "TRAITS: design=yes";; LARGE) echo "TRAITS: multi_defect=yes";; *) echo "$size";; esac
    exit 0 ;;
esac
sys=""; prev=""; model=""
for a in "$@"; do
  [ "$prev" = "--system-prompt" ] && sys="$a"
  [ "$prev" = "--model" ] && model="$a"
  prev="$a"
done
if [ "$prompt" = ok ] && [ "$sys" != "Reply with ok." ]; then
  total=$(cat "$D/overhead" 2>/dev/null || echo 4000)
  echo '{"type":"system","subtype":"init","session_id":"probe","model":"'$model'","tools":["Read"],"mcp_servers":[]}'
  echo '{"type":"result","session_id":"probe","is_error":false,"num_turns":1,"duration_ms":1,"total_cost_usd":0.001,"usage":{"input_tokens":3,"cache_read_input_tokens":0,"cache_creation_input_tokens":'$((total-3))',"output_tokens":4},"result":"ok"}'
  exit 0
fi
n=$(( $(cat "$D/n" 2>/dev/null || echo 0) + 1 )); echo $n > "$D/n"
printf '%s' "$prompt" > "$D/prompt.$n"; printf '%s\0' "$@" > "$D/argv.$n"
sid="sess-$n"
[ -f "$D/hook.$n" ] && sh "$D/hook.$n"
text=$(cat "$D/reply.$n" 2>/dev/null || echo "SIGNAL: done ok")
echo '{"type":"system","subtype":"init","session_id":"'$sid'","model":"fake","tools":[],"mcp_servers":[]}'
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"'"$text"'"}],"usage":{}}}'
echo '{"type":"result","session_id":"'$sid'","is_error":false,"num_turns":1,"duration_ms":1,"total_cost_usd":0.01,"usage":{"input_tokens":10,"output_tokens":5},"result":"x"}'
"#;

const CATALOGUE: &str = r#"{
 "anthropic": {"models": {
  "claude-haiku-9-1": {"name": "H1", "release_date": "2026-10-01", "limit": {"context": 200000, "output": 8000},
     "cost": {"input": 1.0, "output": 5.0, "cache_read": 0.1, "cache_write": 1.25}},
  "claude-sonnet-9-1": {"name": "S1", "release_date": "2026-10-02", "limit": {"context": 1000000, "output": 64000},
     "cost": {"input": 3.0, "output": 15.0, "cache_read": 0.3, "cache_write": 3.75}}}}
}"#;

/// Environment variables are process-wide, so tests that start fakes run one at a time.
static ENV_LOCK: Mutex<()> = Mutex::new(());

struct T {
    app: App,
    term: Terminal<TestBackend>,
    last: Buffer,
    dir: tempfile::TempDir,
    ws: Workspace,
    registry: Registry,
    _guard: MutexGuard<'static, ()>,
}

impl Drop for T {
    /// A detached holder a test opened outlives it by design: stop what runs in this test's
    /// folder before the folder goes, or the holder keeps writing into a recreated `ws`.
    fn drop(&mut self) {
        let me = std::process::id().to_string();
        for _ in 0..3 {
            let mut found = false;
            for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name == me || !name.bytes().all(|b| b.is_ascii_digit()) {
                    continue;
                }
                if std::fs::read_link(e.path().join("cwd"))
                    .is_ok_and(|c| c.starts_with(self.dir.path()))
                {
                    found = true;
                    let _ = std::process::Command::new("kill")
                        .args(["-KILL", &name])
                        .status();
                }
            }
            if !found {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
}

const COLS: u16 = 120;
const ROWS: u16 = 40;

impl T {
    fn new() -> T {
        Self::build(true)
    }

    fn build(logged_in: bool) -> T {
        let guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let p = |n: &str| dir.path().join(n);
        let script = p("fake-claude");
        std::fs::write(&script, FAKE).unwrap();
        make_executable(&script);
        std::fs::create_dir_all(p("t")).unwrap();
        std::fs::write(p("catalogue.json"), CATALOGUE).unwrap();
        std::env::set_var("PRISM_CLAUDE_BIN", &script);
        std::env::set_var("PRISM_TEST_DIR", p("t"));
        std::env::set_var(
            "PRISM_CATALOGUE_URL",
            format!("file://{}", p("catalogue.json").display()),
        );
        std::env::set_var("XDG_CACHE_HOME", p("cache"));
        std::env::set_var("PRISM_STATE_DIR", p("state"));
        std::env::set_var("PRISM_LINK_DIR", p("links"));
        std::env::set_var("PRISM_CLAUDE_VERSIONS", p("versions"));
        std::env::set_var("PRISM_TRUST_DIR", p("trust"));
        // Never the real tailscale.
        std::env::set_var("PRISM_TAILSCALE", p("no-tailscale"));
        if logged_in {
            std::fs::write(p("t/loggedin"), "yes").unwrap();
        }
        let root = p("ws");
        std::fs::create_dir_all(&root).unwrap();
        init::init(&root).unwrap();
        let cfg = root.join(".prism/prism.toml");
        let text = std::fs::read_to_string(&cfg).unwrap();
        let text = text.replace("npx playwright test --list", "true");
        let text = text.replace("npx playwright test", "test -f built");
        // These tests are about the screens, not the sandbox: a CI host without bubblewrap must not
        // refuse the fake gates (the sandbox's own behaviour is covered in the CLI tests).
        let text = text.replace("fail_if_unavailable = true ", "fail_if_unavailable = false");
        // The topic judge is a real Haiku call; the tests keep to the rules.
        let text = text.replace("judge = \"auto\"", "judge = \"off\"");
        // Auto's router is asked only by the test about it.
        let text = text.replace("router = \"auto\"", "router = \"off\"");
        std::fs::write(&cfg, text).unwrap();
        let ws = Workspace::find(&root).unwrap();
        // The dashboard reads a registry of this test, never the user's.
        let registry = Registry::at(&p("state"));
        let mut app = App::with_registry(ws.clone(), registry.clone()).unwrap();
        app.theme = Theme::new(Depth::True, Mode::Dark);
        T {
            app,
            term: Terminal::new(TestBackend::new(COLS, ROWS)).unwrap(),
            last: Buffer::empty(ratatui::layout::Rect::new(0, 0, COLS, ROWS)),
            dir,
            ws,
            registry,
            _guard: guard,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// Render the app and return the frame as text, one line per row.
    fn draw(&mut self) -> String {
        self.app.drain();
        self.term.draw(|f| self.app.draw(f)).unwrap();
        self.last = self.term.backend().buffer().clone();
        text_of(&self.last)
    }

    /// Block on the app's messages until `done` holds, redrawing after each one.
    fn wait(&mut self, what: &str, done: impl Fn(&App) -> bool) {
        loop {
            self.app.drain();
            if done(&self.app) {
                return;
            }
            if !self.app.wait_msg(WAIT) {
                let frame = self.draw();
                panic!("timed out waiting for {what}\n{frame}");
            }
        }
    }

    /// Block until the rendered frame contains `needle`.
    fn wait_frame(&mut self, needle: &str) -> String {
        loop {
            let frame = self.draw();
            if frame.contains(needle) {
                return frame;
            }
            if !self.app.wait_msg(WAIT) {
                panic!("timed out waiting for {needle:?} on screen\n{frame}");
            }
        }
    }

    /// Draw until the frame contains `needle` (state that changes without a message, such as the
    /// number of viewers, is only seen by drawing again, as the terminal loop does every tick).
    fn poll_frame(&mut self, needle: &str) -> String {
        let end = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            let frame = self.draw();
            if frame.contains(needle) {
                return frame;
            }
            assert!(
                std::time::Instant::now() < end,
                "timed out waiting for {needle:?} on screen\n{frame}"
            );
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    /// Draw until `done` holds: for state that changes on a thread without a message (a file
    /// being saved).
    fn wait_poll(&mut self, what: &str, done: impl Fn(&App) -> bool) {
        let end = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            self.draw();
            if done(&self.app) {
                return;
            }
            assert!(
                std::time::Instant::now() < end,
                "timed out waiting for {what}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn assert_frame(&mut self, needle: &str) -> String {
        let frame = self.draw();
        assert!(frame.contains(needle), "no {needle:?} in\n{frame}");
        frame
    }

    fn assert_not_frame(&mut self, needle: &str) {
        let frame = self.draw();
        assert!(!frame.contains(needle), "unexpected {needle:?} in\n{frame}");
    }

    fn key(&mut self, code: KeyCode) {
        self.app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    fn ctrl(&mut self, c: char) {
        self.app
            .on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
    }

    fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            self.key(KeyCode::Char(c));
        }
    }

    /// Where `needle` first appears on the last drawn frame (column, row).
    fn find(&mut self, needle: &str) -> (u16, u16) {
        let frame = self.draw();
        for (y, line) in frame.lines().enumerate() {
            if let Some(i) = line.find(needle) {
                return (line[..i].chars().count() as u16, y as u16);
            }
        }
        panic!("no {needle:?} in\n{frame}");
    }

    /// "Show models" is on by default; the Setup view says so, and a user can turn it off.
    fn show_models(&mut self) {
        self.key(KeyCode::F(4));
        self.app.select_section(Section::Options);
        self.assert_frame("Show models: on");
    }

    fn shot(&self, name: &str) {
        svg::write(name, &self.last);
    }

    fn key_mod(&mut self, code: KeyCode, m: KeyModifiers) {
        self.app.on_key(KeyEvent::new(code, m));
    }

    /// Make another workspace the dashboard knows: `setup` shapes its board.
    fn other_workspace(&self, name: &str, at: u64, setup: impl FnOnce(&Workspace)) -> String {
        let root = self.path(name);
        std::fs::create_dir_all(&root).unwrap();
        init::init(&root).unwrap();
        setup(&Workspace::at(&root));
        let path = root.display().to_string();
        self.registry
            .touch_at(&Entry::local(path.clone()), at)
            .unwrap();
        path
    }
}

fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mut perm = std::fs::metadata(path).unwrap().permissions();
    perm.set_mode(0o755);
    std::fs::set_permissions(path, perm).unwrap();
}

fn text_of(buf: &Buffer) -> String {
    let w = buf.area.width as usize;
    buf.content()
        .chunks(w)
        .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
        .map(|l| l.trim_end().to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------------------------------------------------------------- chat

#[test]
fn esc_never_interrupts_and_ctrl_c_asks_first() {
    let mut t = T::new();
    t.type_text("slow");
    t.key(KeyCode::Enter);
    t.wait_frame("Command  Running");
    t.key(KeyCode::Esc);
    assert!(t.app.chat_busy(), "Esc must not interrupt");
    t.assert_not_frame("Stopped. Changes");

    t.ctrl('c');
    t.assert_frame(
        "Stop Claude? It stops now; changes made so far stay. (y = stop, n = keep going)",
    );
    t.shot("chat-confirm-interrupt");
    t.key(KeyCode::Char('n'));
    t.assert_not_frame("Stop Claude?");
    assert!(t.app.chat_busy());

    t.ctrl('c');
    t.key(KeyCode::Char('y'));
    t.wait_frame("Stopped. Changes made so far stay.");
}

#[test]
fn slash_commands_remember_model_reload_and_unknown() {
    let mut t = T::new();
    t.type_text("/remember the build uses cargo");
    t.key(KeyCode::Enter);
    t.wait_frame("Remembered.");
    assert!(std::fs::read_to_string(t.ws.memory_path())
        .unwrap()
        .contains("the build uses cargo"));
    t.type_text("/model");
    t.key(KeyCode::Enter);
    t.wait_frame("model: Auto · Default");
    t.type_text("/model auto");
    t.key(KeyCode::Enter);
    t.wait_frame("Back to Auto: Prism picks the model.");
    t.type_text("/reload");
    t.key(KeyCode::Enter);
    // The reload summary is a message in the status bar; the details are in Logs, not the chat.
    let frame = t.wait_frame("Reloaded 1 setting.");
    assert!(!frame.contains("reloaded memory"), "{frame}");
    t.key(KeyCode::F(7));
    t.wait_frame("reloaded memory");
    t.key(KeyCode::Esc);
    t.type_text("/nonsense");
    t.key(KeyCode::Enter);
    t.wait_frame("unknown command /nonsense");
    t.type_text("/skill:nothing");
    t.key(KeyCode::Enter);
    t.wait_frame("✗ ");
}

// ---------------------------------------------------------------- message actions

/// The user messages of the chat's newest topic file.
fn topic_users(t: &T) -> Vec<String> {
    let chats = t.ws.root.join(".prism/chats");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&chats)
        .unwrap()
        .flatten()
        .flat_map(|c| {
            std::fs::read_dir(c.path().join("topics"))
                .into_iter()
                .flatten()
                .flatten()
        })
        .map(|f| f.path())
        .collect();
    files.sort_by_key(|f| std::fs::metadata(f).unwrap().modified().unwrap());
    let text = std::fs::read_to_string(files.last().unwrap()).unwrap();
    text.split("## user\n")
        .skip(1)
        .map(|b| b.split("\n## ").next().unwrap_or("").trim().to_string())
        .collect()
}

#[test]
fn a_message_menu_edits_with_delete_or_replay_and_branches() {
    let mut t = T::new();
    for w in ["one", "two", "three"] {
        t.type_text(w);
        t.key(KeyCode::Enter);
        t.wait(w, |a| !a.chat.busy());
    }
    // Alt+Up walks the messages back to the first; Enter opens its actions.
    for _ in 0..6 {
        t.key_mod(KeyCode::Up, KeyModifiers::ALT);
    }
    t.assert_frame("› You");
    t.key(KeyCode::Enter);
    t.wait_frame("c Copy · e Edit · r Resend · b Branch from here");
    t.type_text("e");
    t.wait_frame("Editing message 1.");
    for _ in 0..3 {
        t.key(KeyCode::Backspace);
    }
    t.type_text("uno");
    t.key(KeyCode::Enter);
    t.wait_frame("You sent 2 more messages after this one.");
    t.shot("chat-rewind-card");
    t.type_text("d");
    t.wait("the edited message", |a| !a.chat.busy());
    t.wait_frame("echo");
    let users = topic_users(&t);
    assert_eq!(users.len(), 1, "{users:?}");
    assert!(users[0].ends_with("uno"), "{users:?}");
    t.assert_not_frame("three");
    // Two more, then Resend the first with Replay: they come back in order.
    for w in ["dos", "tres"] {
        t.type_text(w);
        t.key(KeyCode::Enter);
        t.wait(w, |a| !a.chat.busy());
    }
    t.type_text("/msg:resend 1");
    t.key(KeyCode::Enter);
    t.wait_frame("Replay them");
    t.type_text("r");
    t.wait("the replay", |a| {
        !a.chat.busy() && a.chat.acts.replay.is_empty()
    });
    t.wait("the replay", |a| !a.chat.busy());
    let users = topic_users(&t);
    assert_eq!(users.len(), 3, "{users:?}");
    assert!(
        users[1].ends_with("dos") && users[2].ends_with("tres"),
        "{users:?}"
    );
    // The resent message forks nothing (it was the first); a Branch from message 2 makes a chat.
    t.type_text("/msg:branch 2");
    t.key(KeyCode::Enter);
    t.wait_frame("Branched into a new chat");
    let chats = std::fs::read_dir(t.ws.root.join(".prism/chats"))
        .unwrap()
        .count();
    assert_eq!(chats, 2);
    let users = topic_users(&t);
    assert_eq!(users.len(), 2, "the branch: {users:?}");
    // The handoff note is written, shown in the composer, and used with Enter.
    t.type_text("/chat:summarize-clear");
    t.key(KeyCode::Enter);
    t.wait_frame("Handoff note for a fresh start in this chat");
    t.shot("chat-handoff-note");
    t.type_text(" plus mango");
    t.key(KeyCode::Enter);
    t.wait_frame("Handed off: a fresh conversation starts here from this note.");
}

// ---------------------------------------------------------------- modes

#[test]
fn code_mode_turns_fold_into_a_row_and_undo_puts_the_files_back() {
    let mut t = T::new();
    let root = t.ws.root.clone();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&root)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    git(&["init", "-q"]);
    std::fs::write(root.join(".git/info/exclude"), ".prism/\n").unwrap();
    std::fs::write(root.join("a.txt"), "before\n").unwrap();
    git(&["add", "a.txt"]);
    git(&["commit", "-q", "-m", "one"]);
    std::fs::write(t.path("t/run.edit"), "echo after > a.txt\n").unwrap();
    t.type_text("/code");
    t.key(KeyCode::Enter);
    t.wait_frame("Code mode: it can edit files");
    t.assert_frame("Code mode  ");
    t.type_text("edit");
    t.key(KeyCode::Enter);
    t.wait_frame("Changed 1 file(s): a.txt.");
    let frame = t.wait_frame("Edited 1 file  · /undo 1 puts it back");
    assert!(frame.contains("edited it"), "{frame}");
    assert_eq!(
        std::fs::read_to_string(root.join("a.txt")).unwrap(),
        "after\n"
    );
    // The Code turn ran on the run role's tools.
    let argv = std::fs::read_to_string(t.path("t/argv.live.1")).unwrap();
    assert!(argv.contains("Edit"), "{argv:?}");
    t.shot("chat-code-turn-row");
    t.type_text("/undo");
    t.key(KeyCode::Enter);
    t.wait_frame("Undone: 1 file(s)");
    t.assert_not_frame("/undo 1 puts it back");
    assert_eq!(
        std::fs::read_to_string(root.join("a.txt")).unwrap(),
        "before\n"
    );
    // Thinking shows, and folds into the turn's row when it is done.
    t.type_text("think");
    t.key(KeyCode::Enter);
    // The row gets its tick when the turn is done, which can be a frame after the answer.
    let frame = t.wait_frame("▸ ✓ Thought");
    assert!(frame.contains("thought it over"), "{frame}");
    assert!(!frame.contains("Weighing the two options."), "{frame}");
    t.type_text("/ask");
    t.key(KeyCode::Enter);
    t.wait_frame("Ask mode: answers only");
    t.assert_frame("Ask mode  ");
}

// ---------------------------------------------------------------- tabs

// ---------------------------------------------------------------- runs

// ---------------------------------------------------------------- context

fn write_transcript(t: &T, sid: &str, total: u64) {
    std::fs::create_dir_all(t.ws.transcripts_dir()).unwrap();
    let init = r#"{"type":"system","subtype":"init","session_id":"ctx1","model":"claude-haiku-9-1","tools":["Read"],"mcp_servers":[]}"#;
    let usage = format!(
        r#"{{"type":"assistant","message":{{"content":[{{"type":"text","text":"hi"}}],"usage":{{"input_tokens":100,"output_tokens":5,"cache_read_input_tokens":{},"cache_creation_input_tokens":900}}}}}}"#,
        total - 1000
    );
    let text = format!("{init}\n{usage}\n");
    std::fs::write(t.ws.transcripts_dir().join(format!("{sid}.jsonl")), text).unwrap();
}

#[test]
fn context_view_shows_the_breakdown_numbers() {
    let mut t = T::new();
    write_transcript(&t, "ctx1", 6000);
    t.key(KeyCode::F(6));
    let frame = t.wait_frame("6,000 of 200,000 (3%)");
    // One summary line, the model by name and the bar: no formula, no id, no category table.
    assert!(frame.contains("Model: H1"), "{frame}");
    for hidden in [
        "Auto-compact",
        "Messages",
        "claude-haiku",
        "194000",
        "Session on",
    ] {
        assert!(!frame.contains(hidden), "{hidden} is a detail\n{frame}");
    }
    assert!(frame.contains("█") && frame.contains("░"), "{frame}");
    t.shot("context");
    // The status bar says the same number.
    t.assert_frame("Context 3%");
    t.key(KeyCode::Char('d'));
    let frame = t.assert_frame("Auto-compact");
    for needle in [
        "Messages",
        "≈2,001",
        "Free space",
        "194,000",
        "Last compaction: none",
    ] {
        assert!(frame.contains(needle), "{needle} missing\n{frame}");
    }
    for line in frame.lines() {
        assert!(
            line.chars().count() <= 120,
            "a line runs past the edge: {line}"
        );
    }
    t.assert_frame("Context use");
    // The panel is short: scroll for the lists.
    t.key(KeyCode::PageDown);
    let frame = t.draw();
    for needle in ["Loaded items", "MCP servers", "Rules we keep ("] {
        assert!(frame.contains(needle), "{needle} missing\n{frame}");
    }
    // The lists are collapsed; 1 expands the first.
    t.key(KeyCode::Char('1'));
    t.assert_frame("[-]");
    t.shot("context-expanded");
}

#[test]
fn context_view_says_why_there_are_no_numbers() {
    let mut t = T::new();
    t.key(KeyCode::F(6));
    t.wait_frame("no sessions yet");
}

// ---------------------------------------------------------------- setup

#[test]
fn setup_adds_and_removes_mcp_servers_agents_skills_and_workflows() {
    let mut t = T::new();
    t.key(KeyCode::F(4));
    let frame = t.assert_frame("MCP servers");
    // The list order is the ribbon's: Memory first.
    assert!(
        frame.find("Rules we keep").unwrap() < frame.find("MCP servers").unwrap(),
        "{frame}"
    );
    t.app.select_section(Section::Mcp);
    t.key(KeyCode::Char('a'));
    t.type_text("fs echo hello");
    t.key(KeyCode::Enter);
    let frame = t.assert_frame("Added fs.");
    assert!(
        frame.contains("runs a program") && !frame.contains("stdio"),
        "{frame}"
    );
    assert!(!frame.contains("prism.toml"), "{frame}");
    assert!(std::fs::read_to_string(t.ws.mcp_path())
        .unwrap()
        .contains("\"fs\""));
    t.shot("setup-mcp");
    t.key(KeyCode::Char('d'));
    t.assert_frame("Remove fs? (y/n)");
    t.key(KeyCode::Char('y'));
    t.assert_frame("Removed fs.");
    assert!(!std::fs::read_to_string(t.ws.mcp_path())
        .unwrap()
        .contains("\"fs\""));
}

#[test]
fn setup_models_pin_unpin_memory_and_reload_all() {
    let mut t = T::new();
    t.show_models();
    t.app.select_section(Section::Models);
    let frame = t.assert_frame("claude-sonnet-9-1");
    assert!(
        frame.contains("Follows the latest") && !frame.contains("ctx 1"),
        "{frame}"
    );
    t.key(KeyCode::Down); // haiku is cheaper, so it is listed first
    t.key(KeyCode::Char('p'));
    let frame = t.assert_frame("Pinned sonnet to claude-sonnet-9-1.");
    assert!(!frame.contains("prism.toml"), "{frame}");
    assert!(std::fs::read_to_string(t.ws.config_path())
        .unwrap()
        .contains("model = \"claude-sonnet-9-1\""));
    t.shot("setup-models-pinned");
    t.key(KeyCode::Char('u'));
    t.assert_frame("Stopped pinning");
    t.app.select_section(Section::Memory);
    t.key(KeyCode::Char('a'));
    t.type_text("tabs not spaces");
    t.key(KeyCode::Enter);
    t.assert_frame("tabs not spaces");
    t.key(KeyCode::Char('R'));
    t.wait_frame("Reloaded");
}

// ---------------------------------------------------------------- status line

#[test]
fn an_open_card_counts_as_needs_you_in_the_status_line_and_the_tab_row() {
    let mut t = T::new();
    t.assert_frame("Nothing needs you");
    t.app.chat.sandbox_card = Some("The sandbox could not start".to_string());
    let frame = t.assert_frame("! 1 needs you");
    assert!(frame.contains("● 1"), "{frame}");
    assert!(!frame.contains("Nothing needs you"), "{frame}");
}

#[test]
fn the_status_line_shows_the_reload_indicator_when_files_change() {
    let mut t = T::new();
    // Reload is shown only when something needs it; "tips" and "reload: ok" are gone.
    let frame = t.assert_frame("Nothing needs you");
    assert!(
        !frame.contains("reload: ok") && !frame.contains("tips"),
        "{frame}"
    );
    std::fs::write(t.ws.memory_path(), "- a new fact\n").unwrap();
    t.wait_frame("Settings changed: press R in Settings to reload");
    t.type_text("/reload");
    t.key(KeyCode::Enter);
    t.wait("the reload", |a| a.pending_reload.is_empty());
    t.assert_not_frame("Settings changed");
}

#[test]
fn the_apps_own_remember_is_not_a_change_made_outside() {
    // B-14: /remember wrote the memory file and the status line then asked for a reload.
    let mut t = T::new();
    t.type_text("/remember we use tabs");
    t.key(KeyCode::Enter);
    t.wait_frame("Remembered.");
    // A change made outside right after: only that one asks for a reload.
    std::fs::write(t.ws.dir().join("prism.toml"), {
        let c = std::fs::read_to_string(t.ws.dir().join("prism.toml")).unwrap();
        c + "\n"
    })
    .unwrap();
    t.wait("the outside change", |a| !a.pending_reload.is_empty());
    assert!(
        !t.app.pending_reload.contains("memory"),
        "{:?}",
        t.app.pending_reload
    );
}

// ---------------------------------------------------------------- sign-in

#[test]
fn not_signed_in_shows_a_prompt_and_s_runs_the_login_then_checks_again() {
    let mut t = T::build(false);
    t.wait("sign-in check", |a| a.auth_known());
    let frame = t.assert_frame("Claude needs you to sign in. Press Ctrl+S.");
    assert!(frame.contains("! Not signed in"), "{frame}");
    assert!(
        !frame.contains("NOT signed in") && !frame.contains("NEEDS YOU"),
        "{frame}"
    );
    t.shot("signin-prompt");
    // The prompt is on every view.
    t.key(KeyCode::F(3));
    t.assert_frame("Claude needs you to sign in. Press Ctrl+S.");
    // A bare letter never signs in: the composer may have the focus.
    t.key(KeyCode::F(2));
    t.key(KeyCode::Char('S'));
    assert_eq!(t.app.take_effect(), None);
    assert_eq!(t.app.chat_input(), "S");
    t.key(KeyCode::Backspace);

    t.ctrl('s');
    assert_eq!(t.app.take_effect(), Some(Effect::SignIn));
    struct Screen(std::cell::Cell<u32>);
    impl super::Screen for Screen {
        fn suspend(&self) -> anyhow::Result<()> {
            self.0.set(self.0.get() + 1);
            Ok(())
        }
        fn resume(&self) -> anyhow::Result<()> {
            self.0.set(self.0.get() + 10);
            Ok(())
        }
    }
    let screen = Screen(std::cell::Cell::new(0));
    super::sign_in(&mut t.app, &screen);
    assert_eq!(screen.0.get(), 11, "leaves the screen, then restores it");
    t.wait("signed in", |a| a.signed_in() == Some(true));
    t.assert_not_frame("Press Ctrl+S");
    let frame = t.assert_frame("✓ You're signed in");
    assert!(!frame.contains("Not signed in"), "{frame}");
    t.shot("signin-done");
}

#[test]
fn only_logged_in_is_read_from_the_auth_status() {
    assert_eq!(
        super::parse_logged_in(r#"{"loggedIn":true,"email":"a@b"}"#),
        Some(true)
    );
    assert_eq!(super::parse_logged_in(r#"{"loggedIn":false}"#), Some(false));
    assert_eq!(super::parse_logged_in("not json"), None);
}

// ---------------------------------------------------------------- auto mode and tiers

// ---------------------------------------------------------------- frame

// ---------------------------------------------------------------- chat input

#[test]
fn shift_enter_alt_enter_and_ctrl_j_add_lines_and_enter_sends() {
    let mut t = T::new();
    t.type_text("a");
    t.key_mod(KeyCode::Enter, KeyModifiers::SHIFT);
    t.type_text("b");
    t.key_mod(KeyCode::Enter, KeyModifiers::ALT);
    t.type_text("c");
    t.key_mod(KeyCode::Char('j'), KeyModifiers::CONTROL);
    t.type_text("d");
    assert_eq!(t.app.chat_input(), "a\nb\nc\nd");
    let frame = t.draw();
    let rows: Vec<&str> = frame.lines().collect();
    let first = rows
        .iter()
        .position(|l| l.contains("› a"))
        .expect("first row");
    assert!(rows[first + 3].contains("d"), "four rows\n{frame}");
    t.shot("chat-multiline-input");
    // Up and Down move between the lines; Backspace joins them.
    t.key(KeyCode::Up);
    t.key(KeyCode::Up);
    t.key(KeyCode::Home);
    t.key(KeyCode::Backspace);
    assert_eq!(t.app.chat_input(), "ab\nc\nd");
    // Pasted text keeps its line breaks.
    t.app.on_paste("x\r\ny");
    assert!(
        t.app.chat_input().contains("x\ny"),
        "{}",
        t.app.chat_input()
    );
    // Enter sends: here a command, so it clears the input at once.
    for _ in 0..60 {
        t.key(KeyCode::Delete);
        t.key(KeyCode::Backspace);
    }
    assert_eq!(t.app.chat_input(), "");
    t.type_text("/model");
    t.key(KeyCode::Enter);
    assert_eq!(t.app.chat_input(), "");
    t.wait_frame("model: Auto · Default");
}

#[test]
fn the_input_grows_to_six_rows_and_then_scrolls() {
    let mut t = T::new();
    let input_rows = |t: &mut T| {
        let frame = t.draw();
        let rows: Vec<&str> = frame.lines().collect();
        let line = rows.iter().position(|l| l.contains("─ Message")).unwrap();
        // The input rows run from the hairline to the bottom panel or status bar.
        rows[line + 1..]
            .iter()
            .take_while(|l| !l.contains("Nothing needs you") && !l.contains("Context use"))
            .count()
    };
    assert_eq!(input_rows(&mut t), 1);
    for (n, word) in [
        "one", "two", "three", "four", "five", "six", "seven", "eight",
    ]
    .iter()
    .enumerate()
    {
        t.type_text(word);
        t.key_mod(KeyCode::Enter, KeyModifiers::SHIFT);
        assert_eq!(input_rows(&mut t), (n + 2).min(6), "after {word}");
    }
    t.type_text("nine");
    let frame = t.draw();
    assert!(
        frame.contains("nine"),
        "the cursor row stays visible\n{frame}"
    );
    assert!(
        !frame.contains("› one"),
        "the oldest rows scroll away\n{frame}"
    );
    assert!(frame.contains("↑ 3 more lines"), "{frame}");
    t.shot("chat-input-six-rows");
}

#[test]
fn esc_does_not_clear_or_send_the_input() {
    let mut t = T::new();
    t.type_text("draft");
    t.key(KeyCode::Esc);
    assert_eq!(t.app.chat_input(), "draft");
}

// ---------------------------------------------------------------- dashboard

#[test]
fn the_app_starts_on_the_dashboard_when_other_workspaces_are_known() {
    {
        let alone = T::new();
        assert_eq!(alone.app.view(), View::Chat);
    }
    let t = T::new();
    t.other_workspace("other", 10, |_| {});
    let app = App::with_registry(t.ws.clone(), t.registry.clone()).unwrap();
    assert_eq!(app.view(), View::Dashboard);
}

#[test]
fn a_project_whose_folder_is_gone_can_be_removed_from_the_list_with_x() {
    let mut t = T::new();
    let gone = t.path("vanished");
    t.registry
        .touch_at(&Entry::local(gone.display().to_string()), 900)
        .unwrap();
    let kept = t.other_workspace("kept", 10, |_| {});
    t.key(KeyCode::F(1));
    t.assert_frame("Folder not found");
    t.assert_frame("Not found 1");
    // Select the missing line (listed last) and read the help line.
    t.key(KeyCode::End);
    t.assert_frame("x remove from list");
    t.key(KeyCode::Char('x'));
    let frame = t.assert_frame("Removed from the list");
    assert!(!frame.contains("Folder not found"), "{frame}");
    assert!(frame.contains("Not found 0"), "{frame}");
    let left: Vec<String> = t.registry.list().into_iter().map(|e| e.path).collect();
    assert!(!left.contains(&gone.display().to_string()), "{left:?}");
    assert!(left.contains(&kept), "{left:?}");
    // A project that is there is not removed by the same key.
    t.key(KeyCode::Char('x'));
    assert!(t.registry.list().iter().any(|e| e.path == kept));
}

#[test]
fn an_unreachable_remote_is_a_solid_red_reconnect_badge() {
    let mut t = T::new();
    t.registry
        .touch_at(&Entry::remote("buildbox", "~/shop"), 500)
        .unwrap();
    t.key(KeyCode::F(1));
    t.assert_frame("! Reconnect");
    let (x, y) = t.find("! Reconnect");
    assert_eq!(t.last[(x, y)].bg, Color::Rgb(0xE5, 0x59, 0x4B));
}

// ---------------------------------------------------------------- remote workspaces

#[path = "../../../prism-core/tests/fixtures/remote/host.rs"]
mod host;

use prism_core::api::Workspace as _;
use prism_core::client::SshTransport;
use prism_core::remote::{Remote, Retry};
use std::sync::Arc;

/// The `prism` binary next to the test binary: what the pretend host runs for `prism rpc`.
fn prism_bin() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let bin = exe.parent().unwrap().parent().unwrap().join("prism");
    assert!(bin.is_file(), "build the prism binary first: {bin:?}");
    bin
}

fn fast() -> Remote {
    Remote {
        transport: Arc::new(SshTransport),
        retry: Retry {
            first: Duration::from_millis(40),
            max: Duration::from_millis(160),
        },
    }
}

/// A pretend host with a project, and the app opened on it through the real client code.
fn remote_t() -> (T, host::FakeHost) {
    let mut t = T::new();
    let h = host::FakeHost::new(&prism_bin());
    // The pretend host's own state directory is not the app's.
    let app_state = t.path("state");
    h.set_env();
    std::env::set_var("PRISM_STATE_DIR", &app_state);
    std::env::set_var("PRISM_LINK_DIR", t.path("links"));
    t.app.remote = fast();
    super::reopen_remote(
        &mut t.app,
        "fakehost",
        &h.proj().display().to_string(),
        false,
    );
    assert!(t.app.api.is_remote(), "the remote workspace opened");
    (t, h)
}

#[test]
fn two_terminals_and_a_window_share_one_remote_session() {
    let (mut t, h) = remote_t();
    t.key(KeyCode::F(2));
    t.type_text("one");
    t.key(KeyCode::Enter);
    t.wait_frame("echo one");

    // Another viewer (here the core client, as a second UI would use it) joins and speaks.
    let other = prism_core::remote::RemoteWorkspace::open(
        Arc::new(SshTransport),
        fast().retry,
        "fakehost",
        &h.proj().display().to_string(),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let b = other.attach_active().unwrap().expect("the running session");
    b.control.send("from the other window").unwrap();
    // This terminal shows what the other viewer said, and that two are looking.
    t.wait_frame("from the other window");
    t.poll_frame("2 viewing");
    t.shot("remote-two-viewing");
    // And the other viewer sees this terminal's message.
    let end = std::time::Instant::now() + Duration::from_secs(10);
    let mut saw = false;
    while !saw && std::time::Instant::now() < end {
        if let Ok(prism_core::stream::Event::User { text, .. }) =
            b.events.recv_timeout(Duration::from_millis(100))
        {
            saw |= text == "one";
        }
    }
    assert!(saw, "the other viewer sees this terminal's message");
    // The other viewer's message shows as soon as it is sent; its answer comes a moment later.
    let end = std::time::Instant::now() + Duration::from_secs(15);
    let mut texts = h.texts(&h.session_id().unwrap());
    while texts.len() < 2 && std::time::Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
        texts = h.texts(&h.session_id().unwrap());
    }
    assert_eq!(texts, ["echo one", "echo from the other window"]);
    h.stop_all();
}

// ---------------------------------------------------------------- parity: a remote workspace

// ---------------------------------------------------------------- topics

fn send(t: &mut T, line: &str) {
    t.type_text(line);
    t.key(KeyCode::Enter);
}

#[test]
fn the_message_line_shows_the_topic_and_the_selector_lists_auto_first() {
    let mut t = T::new();
    send(&mut t, "let us research TVs");
    t.wait_frame("echo let us research TVs");
    t.wait_frame("Topic: Auto (let us research TVs) · Ctrl+O");
    send(&mut t, "/topic");
    t.wait_frame("Topic for your messages");
    let frame = t.wait_frame("1. let us research TVs");
    assert!(frame.contains("* auto. Auto"), "{frame}");
    // Ctrl+O picks the first topic by hand; again goes back to Auto.
    t.ctrl('o');
    t.wait_frame("Topic: let us research TVs (chosen)");
    t.ctrl('o');
    t.wait_frame("Topic: Auto (");
    t.shot("chat-topic-selector");
}

#[test]
fn auto_asks_before_it_switches_the_model_s_switches_and_k_keeps() {
    let mut t = T::new();
    let cfg = t.ws.root.join(".prism/prism.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    // One step up is enough for a card mid-chat (the default waits for two).
    let text = text
        .replace("router = \"off\"", "router = \"auto\"")
        .replacen("\njump = 2", "\njump = 1", 1);
    assert!(text.contains("jump = 1"));
    std::fs::write(&cfg, text).unwrap();
    t.app.reload(&prism_core::reload::Item::ALL);
    send(&mut t, "hi");
    t.wait_frame("echo hi");
    t.wait("the first turn's end", |a| !a.chat_busy());
    // Medium with a conversation carried: the card asks, nothing is sent yet.
    std::fs::write(t.path("t/size"), "MEDIUM").unwrap();
    send(&mut t, "design the schema");
    let frame = t.wait_frame("S1 is the ideal model");
    assert!(frame.contains("S = switch | K = keep H1"), "{frame}");
    assert!(frame.contains("Your message: design the schema"), "{frame}");
    assert_eq!(
        std::fs::read_to_string(t.path("t/starts")).unwrap().trim(),
        "1"
    );
    t.shot("chat-auto-switch-card");
    t.key(KeyCode::Char('s'));
    t.wait_frame("echo design the schema");
    let argv = std::fs::read_to_string(t.path("t/argv.live.2")).unwrap();
    assert!(
        argv.contains("claude-sonnet-9-1") || argv.contains("\0sonnet\0"),
        "{argv:?}"
    );
    assert!(argv.contains("--resume"), "{argv:?}");
    t.assert_frame("Now on S1.");
    t.wait("turn end", |a| !a.chat_busy());
    // Small mid-chat: a step down waits for a free point, no card.
    std::fs::write(t.path("t/size"), "SMALL").unwrap();
    send(&mut t, "thanks");
    t.wait_frame("echo thanks");
    t.assert_not_frame("H1 is the ideal model");
    assert_eq!(
        std::fs::read_to_string(t.path("t/starts")).unwrap().trim(),
        "2"
    );
}

/// A big chat about TVs, then another subject: the topic card waits.
fn card_t() -> T {
    let mut t = T::new();
    std::fs::write(t.path("t/tokens"), "50000").unwrap();
    send(&mut t, "let us research TVs");
    t.wait_frame("echo let us research TVs");
    t.wait("the first turn's end", |a| !a.chat_busy());
    // The session is idle as soon as its reader sees the result; the window keeps the turn's
    // tokens (which decide the card) only when it handles that result, shown by its cost line.
    t.wait_frame("— Cost");
    send(&mut t, "which audio mixer works with surround sound");
    t.wait_frame("This looks like a different subject from \"let us research TVs\"");
    t
}

#[test]
fn the_topic_card_is_numbered_and_esc_keeps_the_message_here() {
    let mut t = card_t();
    let frame = t.assert_frame("› 1. Keep it in \"let us research TVs\"");
    assert!(
        frame.contains("2. Start a new topic: [which audio mixer works with surround]"),
        "{frame}"
    );
    assert!(frame.contains("[x] let us research TVs"), "{frame}");
    t.shot("chat-topic-card");
    t.key(KeyCode::Esc);
    t.wait_frame("echo which audio mixer works with surround sound");
    t.assert_not_frame("This looks like");
    assert_eq!(
        std::fs::read_to_string(t.path("t/starts")).unwrap().trim(),
        "1"
    );
}

#[test]
fn the_topic_card_names_a_new_topic_and_then_moves_back() {
    let mut t = card_t();
    // 2 = new topic; Right types its name; Enter starts it, bringing the ticked topic.
    t.key(KeyCode::Char('2'));
    t.key(KeyCode::Right);
    for _ in 0..8 {
        t.key(KeyCode::Backspace);
    }
    t.type_text("gear");
    t.key(KeyCode::Enter);
    t.wait_frame("New topic \"which audio mixer works with gear\"");
    t.wait_frame("Brought along from earlier topics");
    t.wait("the turn's end", |a| !a.chat_busy());
    // About the TVs again: the card suggests moving there; Enter takes it.
    send(&mut t, "I bought TV X");
    t.wait_frame("This looks like your earlier topic \"let us research TVs\"");
    t.assert_frame("› 2. Move it to \"let us research TVs\"");
    t.key(KeyCode::Enter);
    t.wait_frame("Now on \"let us research TVs\"");
    // The third session writes its arguments when it starts.
    let argv = t.path("t/argv.live.3");
    t.wait("the third start", |_| {
        std::fs::read_to_string(&argv).is_ok_and(|a| a.contains("--resume\0live-1"))
    });
}

#[test]
fn a_message_typed_while_the_card_waits_keeps_the_first_here() {
    let mut t = card_t();
    // Typing goes to the message line (letters are never the card's keys).
    t.type_text("and soundbars too");
    t.key(KeyCode::Enter);
    t.wait_frame("echo and soundbars too");
    t.assert_not_frame("This looks like");
    let log = std::fs::read_to_string(t.path("t/order.log")).unwrap();
    assert!(log.contains("recv:which audio mixer"), "{log}");
}

#[test]
fn a_stopped_run_is_answered_on_the_runs_view() {
    // B-10: the options of a run that waits for the person can be picked in the app.
    let mut t = T::new();
    let rec = prism_core::runstate::Recommendation {
        why: "The agent gave up: need the discount rates.".into(),
        tried: "need the discount rates".into(),
        options: ["add-fact", "split", "stop"]
            .iter()
            .map(|id| prism_core::runstate::EscalateOption {
                id: id.to_string(),
                title: format!("title {id}"),
                needs_text: *id != "stop",
                ..Default::default()
            })
            .collect(),
        default: "add-fact".into(),
        ..Default::default()
    };
    prism_core::runstate::RunState {
        state: "run".into(),
        request: "price the basket".into(),
        needs_you: Some(rec),
        ..Default::default()
    }
    .save(&t.ws);
    std::fs::write(t.path("t/hook.1"), "touch built").unwrap();
    t.key(KeyCode::F(3));
    t.assert_frame("Needs you");
    t.assert_frame("need the discount rates");
    t.assert_frame("f  title add-fact (Enter)");
    t.assert_frame("x  title stop");
    t.key(KeyCode::Char('f'));
    t.assert_frame("The fact the agent was missing");
    t.type_text("SAVE10 is ten percent");
    t.key(KeyCode::Enter);
    t.wait_frame("The run finished and its check passed");
    let rules = std::fs::read_to_string(t.ws.root.join("CLAUDE.md")).unwrap_or_default()
        + &std::fs::read_to_string(t.ws.root.join("AGENTS.md")).unwrap_or_default();
    assert!(rules.contains("SAVE10 is ten percent"), "{rules}");
    t.assert_not_frame("Needs you");
}

#[test]
fn a_turn_with_nothing_back_for_long_says_so_with_the_way_out() {
    // B-03: a turn sat in Working for 100 s with nothing shown.
    let mut t = T::new();
    t.type_text("slow");
    t.key(KeyCode::Enter);
    t.wait_frame("Command  Running");
    t.assert_not_frame("Nothing back for");
    t.app.chat.last_event = Some(std::time::Instant::now() - Duration::from_secs(60));
    t.assert_frame("Nothing back for 60 s; Ctrl+C stops this answer");
    t.ctrl('c');
    t.key(KeyCode::Char('y'));
    t.wait_frame("Stopped. Changes made so far stay.");
}

#[test]
fn filter_steps_forward_and_back_and_search_finds_the_workspace() {
    // B-12 (TUI): f three times, F three times, then / ws.
    let mut t = T::new();
    t.other_workspace("shop-ws", 10, |_| {});
    t.app = App::with_registry(t.ws.clone(), t.registry.clone()).unwrap();
    t.key(KeyCode::F(1));
    for _ in 0..3 {
        t.key(KeyCode::Char('f'));
    }
    assert_eq!(t.app.dash.filter, super::dashboard::Filter::Running);
    for _ in 0..3 {
        t.app
            .on_key(KeyEvent::new(KeyCode::Char('F'), KeyModifiers::SHIFT));
    }
    assert_eq!(t.app.dash.filter, super::dashboard::Filter::All);
    t.key(KeyCode::Char('/'));
    t.type_text("shop");
    let frame = t.draw();
    assert!(frame.contains("shop-ws"), "{frame}");
    assert!(!frame.contains("No workspace matches"), "{frame}");
}

#[test]
fn a_plain_turn_can_search_the_topics_of_this_chat() {
    // B-03, owner's decision: read-only tools are on in chat, so `@...` finds an earlier topic.
    let mut t = T::new();
    send(&mut t, "which audio mixer for a studio");
    t.wait_frame("echo which audio mixer for a studio");
    send(&mut t, "/new-topic soup");
    t.wait_frame("New topic");
    send(&mut t, "tomato soup");
    t.wait_frame("echo");
    send(&mut t, "@we discussed the mixer, what was it?");
    t.wait_frame("found: # which audio mixer for a studio");
    let args = std::fs::read_to_string(t.path("t/argv.live.2")).unwrap();
    assert!(args.contains("--tools\0Read,Grep,Glob,Bash\0"), "{args:?}");
}

#[test]
fn a_run_starts_from_the_runs_view() {
    let mut t = T::new();
    std::fs::write(t.path("t/hook.1"), "touch built").unwrap();
    t.key(KeyCode::F(3));
    t.assert_frame("n starts a run");
    t.key(KeyCode::Char('n'));
    t.type_text("make it build");
    t.key(KeyCode::Tab);
    t.type_text("test -f built");
    t.assert_frame("Check: test -f built");
    t.key(KeyCode::Enter);
    t.wait_frame("The run finished and its check passed.");
    let prompt = std::fs::read_to_string(t.path("t/prompt.1")).unwrap();
    assert!(prompt.contains("make it build"), "{prompt}");
}

#[test]
fn a_run_on_uncommitted_changes_asks_to_commit_them_first() {
    let mut t = T::new();
    let root = t.ws.root.clone();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    git(&["init", "-q"]);
    git(&["config", "user.name", "Person"]);
    git(&["config", "user.email", "person@example.com"]);
    std::fs::write(root.join(".git/info/exclude"), ".prism/\n").unwrap();
    std::fs::write(root.join("a.txt"), "before\n").unwrap();
    git(&["add", "a.txt"]);
    git(&["commit", "-q", "-m", "one"]);
    std::fs::write(root.join("a.txt"), "my edit\n").unwrap();
    std::fs::write(root.join("notes.md"), "mine\n").unwrap();
    std::fs::write(t.path("t/hook.1"), "touch built").unwrap();
    t.key(KeyCode::F(3));
    t.key(KeyCode::Char('n'));
    t.type_text("make it build");
    t.key(KeyCode::Tab);
    t.type_text("test -f built");
    t.key(KeyCode::Enter);
    let frame = t.wait_frame("Commit first");
    assert!(frame.contains("The run did not start"), "{frame}");
    assert!(
        frame.contains("a.txt") && frame.contains("notes.md"),
        "{frame}"
    );
    assert!(
        frame.contains("Changes to 2 files: a.txt, notes.md"),
        "the message is offered from the file list: {frame}"
    );
    assert!(
        frame.contains("Enter Commit and run · Esc Cancel"),
        "{frame}"
    );
    assert!(!t.path("t/prompt.1").exists(), "no agent was called");
    t.shot("runs-commit-first");
    // Esc cancels and starts nothing; the files stay as they are.
    t.key(KeyCode::Esc);
    t.wait_frame("Cancelled; the run did not start.");
    assert!(!t.path("t/prompt.1").exists());
    assert_eq!(
        std::fs::read_to_string(root.join("a.txt")).unwrap(),
        "my edit\n"
    );
    // Again, with a message of the person's: one commit of exactly those files, then the run.
    t.key(KeyCode::Char('n'));
    t.type_text("make it build");
    t.key(KeyCode::Tab);
    t.type_text("test -f built");
    t.key(KeyCode::Enter);
    t.wait_frame("Commit first");
    for _ in 0.."Changes to 2 files: a.txt, notes.md".chars().count() {
        t.key(KeyCode::Backspace);
    }
    t.type_text("My edits");
    t.key(KeyCode::Enter);
    t.wait_frame("The run finished and its check passed.");
    assert_eq!(
        // The person's commit (the run then makes its own on top).
        git(&[
            "log",
            "-1",
            "--format=%s",
            "--name-only",
            "-F",
            "--grep=My edits"
        ])
        .split_whitespace()
        .collect::<Vec<_>>(),
        ["My", "edits", "a.txt", "notes.md"]
    );
}

#[test]
fn check_setup_lists_the_folder_and_sets_a_check() {
    let mut t = T::new();
    // No check of the project's own: the placeholder again.
    let cfg = t.ws.config_path();
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(
        &cfg,
        text.replace("\"test -f built\"", "\"npx playwright test\""),
    )
    .unwrap();
    t.key(KeyCode::F(4));
    t.app.select_section(Section::Checkup);
    let frame = t.assert_frame("This folder is set up for Prism.");
    assert!(frame.contains("No check is set"), "{frame}");
    // The problem lines come first; the first one here is the missing check.
    let at = frame.find("No check is set").unwrap();
    assert!(at < frame.find("This folder is set up").unwrap(), "{frame}");
    // Move to the missing-check line (a machine without socat lists a sandbox note above it),
    // then Enter takes its action (a field for the command).
    let rows: Vec<&str> = frame
        .lines()
        .skip_while(|l| !l.contains("Check setup ·"))
        .skip(2)
        .collect();
    let i = rows
        .iter()
        .position(|l| l.contains("No check is set"))
        .unwrap();
    for _ in 0..i {
        t.key(KeyCode::Down);
    }
    t.key(KeyCode::Enter);
    t.type_text("npm test");
    t.key(KeyCode::Enter);
    t.wait_frame("Runs are checked with: npm test");
}

#[test]
fn slash_opens_the_command_popup_which_filters_and_completes() {
    let mut t = T::new();
    t.type_text("/");
    let frame = t.assert_frame("/topic:new [name]");
    assert!(
        frame.contains("topic") && frame.contains("/topic:merge A into B"),
        "{frame}"
    );
    t.shot("chat-slash-popup");
    t.type_text("tnew");
    let frame = t.assert_frame("› /topic:new");
    assert!(!frame.contains("/memory:add"), "{frame}");
    t.key(KeyCode::Tab);
    assert_eq!(t.app.chat_input(), "/topic:new ");
    t.type_text("gear");
    t.key(KeyCode::Enter);
    t.wait_frame("New topic \"gear\"");
    send(&mut t, "/back");
    t.wait_frame("/back is now called /topic:back.");
    send(&mut t, "/help");
    t.wait_frame("/chat:summarize-clear  Start fresh in this chat");
}

#[test]
fn the_chat_list_is_a_tree_of_topics_and_a_topic_opens_on_its_own() {
    let mut t = T::new();
    // A saved chat with two topics.
    let cfg = prism_core::config::Config::load(&t.ws).unwrap();
    let mut tp = prism_core::topics::Topics::open(&t.ws, &cfg.topics, "claude", None).unwrap();
    let now = prism_core::topics::now();
    let cur = tp.index.current.clone();
    tp.pin(Some(&cur));
    tp.message("let us plan the garden", now - 60);
    tp.turn_done("live-old", 500, &[], "Plant tulips in autumn.", now - 59);
    tp.command("/new-topic Mixers").unwrap();
    let cur = tp.index.current.clone();
    tp.pin(Some(&cur));
    tp.message("mixers with eight channels", now - 40);
    tp.turn_done("live-mix", 500, &[], "Eight is plenty.", now - 39);
    let chat = tp.index.chat.clone();
    drop(tp);
    t.ctrl('l');
    let frame = t.assert_frame("▸ let us plan the garden");
    assert!(!frame.contains("Mixers  (1)"), "{frame}");
    t.key(KeyCode::Right);
    t.assert_frame("Mixers  (1)");
    t.shot("chat-list-tree");
    t.key(KeyCode::Down);
    t.key(KeyCode::Down);
    t.key(KeyCode::Enter);
    let frame = t.assert_frame("Eight is plenty.");
    assert!(!frame.contains("Plant tulips"), "{frame}");
    assert!(frame.contains("Topic: Mixers (chosen)"), "{frame}");
    // ← on a topic goes up to its chat; ← again closes it.
    t.ctrl('l');
    t.key(KeyCode::Left);
    t.key(KeyCode::Left);
    t.assert_frame("▸ let us plan the garden");
    t.key(KeyCode::Esc);
    // The edits are commands.
    send(&mut t, "/topic:merge 2 into 1");
    t.wait_frame("\"Mixers\" is now part of \"let us plan the garden\".");
    let idx = prism_core::topics::Index::load(&t.ws, &chat).unwrap();
    assert_eq!(idx.threads.len(), 1);
}

#[test]
fn a_sandbox_that_cannot_start_shows_a_red_card_and_r_runs_it_without_once() {
    // W11: the message is not run; R runs it without the sandbox once, C or Esc cancels.
    let mut t = T::new();
    // The screens' tests let a missing sandbox pass; this one is about it stopping the call.
    t.app.rl.setup.config.sandbox.fail_if_unavailable = true;
    std::env::set_var(
        prism_core::sandbox::FORCE_UNAVAILABLE_ENV,
        "Windows gave no token.",
    );
    // The chat started when the app opened; start it again under the new conditions.
    t.app.chat_restart();
    t.type_text("first try");
    t.key(KeyCode::Enter);
    t.wait_frame("The sandbox could not start: Windows gave no token.");
    t.assert_frame("Needs you");
    t.assert_frame("R Run without it this once");
    t.assert_frame("C Cancel");
    t.assert_frame("Your message was not run.");
    assert!(!t.app.chat_busy());
    t.shot("chat-sandbox-card");
    t.key(KeyCode::Char('c'));
    t.assert_not_frame("Run without it this once");
    t.assert_frame("Cancelled. The message was not run.");
    t.type_text("second try");
    t.key(KeyCode::Enter);
    t.wait_frame("Run without it this once");
    // Typing is never blocked: with text in the line, r is a letter, not the card's key.
    t.type_text("xr");
    t.assert_frame("Run without it this once");
    t.key(KeyCode::Backspace);
    t.key(KeyCode::Backspace);
    t.key(KeyCode::Char('r'));
    t.assert_not_frame("R Run without it this once");
    t.wait_frame("echo second try");
    std::env::remove_var(prism_core::sandbox::FORCE_UNAVAILABLE_ENV);
}

// ---------------------------------------------------------------- remote access

#[test]
fn document_models_show_each_role_and_take_your_own_file() {
    let mut t = T::new();
    let mine = t.path("my-layout.safetensors");
    std::fs::write(&mine, b"mine").unwrap();
    t.key(KeyCode::F(4));
    t.app.select_section(Section::DocModels);
    t.assert_frame("Text detection (OCR): Missing");
    t.assert_frame("Page layout: Missing");
    t.assert_frame("Table structure: Missing");
    t.assert_frame("Download all missing");
    t.assert_frame("348 MB · Enter");
    t.assert_frame("Enter download  c your own model");
    t.shot("document-models");
    t.app.setup.focus("layout");
    t.key(KeyCode::Char('c'));
    t.type_text(&mine.display().to_string());
    t.key(KeyCode::Enter);
    t.assert_frame("Page layout: Your model");
    t.assert_frame("no checksum");
    let prefs = std::fs::read_to_string(t.path("state/prefs/prism.toml")).unwrap();
    assert!(prefs.contains("[documents]"), "{prefs}");
    t.app.setup.focus("layout");
    t.key(KeyCode::Char('u'));
    t.assert_frame("Page layout: Missing");
}

#[test]
fn remote_access_starts_stops_and_changes_the_recipe_here() {
    let mut t = T::new();
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    std::fs::create_dir_all(t.path("state/prefs")).unwrap();
    std::fs::write(
        t.path("state/prefs/prism.toml"),
        format!("[remote]\nweb = true\nweb_recipe = \"ip\"\nweb_address = \"127.0.0.1\"\nweb_port = {port}\n"),
    )
    .unwrap();
    t.key(KeyCode::F(4));
    t.app.select_section(Section::Remote);
    t.assert_frame("Web app: On");
    t.assert_frame("Reached: By IP");
    t.assert_frame("Status: Stopped");
    t.assert_frame(&format!("Open: http://127.0.0.1:{port}/"));
    t.assert_frame("s start  x stop  r restart");
    // Start hosts it in this window, with a pairing code to type on the phone.
    t.key(KeyCode::Char('s'));
    t.assert_frame("Status: Running in this window");
    let frame = t.assert_frame("Pairing code: ");
    assert!(
        frame
            .lines()
            .any(|l| l.contains("Pairing code: ") && l.contains('-')),
        "{frame}"
    );
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());
    t.shot("remote-access");
    // A new code; then the recipe: Enter on "Reached" moves to By hostname.
    t.key(KeyCode::Char('n'));
    t.assert_frame("New pairing code");
    t.app.setup.focus("recipe");
    t.key(KeyCode::Enter);
    t.assert_frame("Reached: By hostname");
    t.assert_frame("Name: ");
    t.assert_frame("The settings changed since it started");
    // Stop: paused, and the port is free again.
    t.key(KeyCode::Char('x'));
    t.assert_frame("Status: Paused");
    assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_ok());
    // A port is typed at the prompt.
    t.app.setup.focus("web_port");
    t.key(KeyCode::Enter);
    t.type_text("7123");
    t.key(KeyCode::Enter);
    t.assert_frame("Port: 7123");
    t.shot("remote-access-stopped");
    let text = std::fs::read_to_string(t.path("state/prefs/prism.toml")).unwrap();
    assert!(
        text.contains("web_recipe = \"hostname\"") && text.contains("web_port = 7123"),
        "{text}"
    );
}

fn reopened_local_chat() -> T {
    let mut t = T::new();
    let cfg = t.ws.root.join(".prism/prism.toml");
    let mut text = std::fs::read_to_string(&cfg).unwrap();
    text = text.replacen("enabled = true", "enabled = false", 1);
    text.push_str("\n[models.lab]\nbackend = \"pi\"\nprovider = \"lab\"\nmodel = \"local\"\n");
    std::fs::write(cfg, text).unwrap();
    t.app.reload(&prism_core::reload::Item::ALL);
    let cfg = prism_core::config::Config::load(&t.ws).unwrap();
    let mut tp = prism_core::topics::Topics::open(&t.ws, &cfg.topics, "lab", None).unwrap();
    tp.pin(Some(&tp.index.current.clone()));
    tp.message("earlier", 10);
    tp.turn_done("old-id", 500, &[], "earlier answer", 11);
    t.app.chat.topics = Some(tp);
    t.app.chat.resume_with("old-id".into());
    t
}

#[test]
fn a_reopened_topic_cannot_pass_another_backends_id_to_the_next_model() {
    let mut t = reopened_local_chat();
    send(&mut t, "/model haiku");
    send(&mut t, "continue");
    t.wait("the answer", |a| !a.chat_busy());
    let args = std::fs::read_to_string(t.path("t/argv.live.1")).unwrap();
    assert!(!args.contains("--resume"), "{args:?}");
    let log = std::fs::read_to_string(t.path("t/order.log")).unwrap();
    // The new model is handed the exchange so far, said to come from another model.
    assert!(
        log.contains("[Earlier in this conversation, with another model]")
            && log.contains("User: earlier")
            && log.contains("Assistant: earlier answer"),
        "{log}"
    );
}

#[test]
fn a_reopened_topic_points_to_history_on_the_first_input_only() {
    let mut t = reopened_local_chat();
    let fake = t.path("pi");
    std::fs::write(&fake, r#"#!/bin/sh
cat >> "$PRISM_TEST_DIR/history"
echo '{"type":"session","version":3,"id":"new","cwd":"."}'
echo '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"local reply"}],"usage":{"input":120,"output":10},"stopReason":"stop"}}'
echo '{"type":"agent_settled","aborted":false}'
"#).unwrap();
    make_executable(&fake);
    let old = std::env::var_os("PRISM_PI_BIN");
    std::env::set_var("PRISM_PI_BIN", &fake);
    send(&mut t, "/model lab");
    send(&mut t, "first");
    t.wait_frame("local reply");
    t.wait("first turn", |a| !a.chat_busy());
    let first = std::fs::read_to_string(t.path("t/history")).unwrap();
    send(&mut t, "second");
    t.wait("second turn", |a| !a.chat_busy());
    if let Some(v) = old {
        std::env::set_var("PRISM_PI_BIN", v);
    } else {
        std::env::remove_var("PRISM_PI_BIN");
    }
    let both = std::fs::read_to_string(t.path("t/history")).unwrap();
    assert!(
        first.contains("[Earlier in this conversation]")
            && first.contains("User: earlier\n\nAssistant: earlier answer"),
        "{first}"
    );
    assert!(both.contains("second"));
    assert_eq!(both.matches("[Earlier in this conversation]").count(), 1);
}

fn try_switch_while_waiting(mode: &str) {
    let mut t = T::new();
    let cfg = &mut t.app.rl.setup.config;
    cfg.chat.router = "auto".into();
    let other = prism_core::topics::Topics::open(&t.ws, &cfg.topics, &cfg.backend, None).unwrap();
    send(&mut t, mode);
    send(&mut t, "design the schema");
    // Don't pump the router or planner reply until after the open attempt.
    assert!(!t.app.chat.busy());
    let original = t.app.chat.topics.as_ref().unwrap().index.chat.clone();
    assert_ne!(original, other.index.chat);
    t.app.chat_open_saved(&other.index.chat, None);
    assert_eq!(t.app.chat.topics.as_ref().unwrap().index.chat, original);
    if mode == "/code" {
        t.wait_frame("echo design the schema");
    }
    t.wait("the original answer", |a| {
        !a.chat.waiting_to_switch() && !a.chat.busy()
    });
    t.app.chat_open_saved(&other.index.chat, None);
    assert_eq!(
        t.app.chat.topics.as_ref().unwrap().index.chat,
        other.index.chat
    );
}

#[test]
fn switching_chats_waits_for_auto_in_code_mode() {
    try_switch_while_waiting("/code");
}

#[test]
fn switching_chats_waits_for_the_planner() {
    try_switch_while_waiting("/plan");
}

#[test]
fn size_limit_card_can_continue_once_or_stop() {
    let mut t = T::new();
    std::fs::write(t.path("t/tokens"), "100001").unwrap();
    t.type_text("first");
    t.key(KeyCode::Enter);
    t.wait_frame("Needs you");
    t.assert_frame("grown very large");
    t.assert_frame("Continue");
    t.assert_frame("Stop here");
    t.key(KeyCode::Char('c'));
    t.wait_frame("echo Continue.");
    t.wait_frame("Cost");
    t.assert_not_frame("Needs you");
    t.type_text("next");
    t.key(KeyCode::Enter);
    t.wait_frame("Needs you");
    t.key(KeyCode::Char('s'));
    t.assert_not_frame("Needs you");
}

#[test]
fn remote_size_limit_uses_the_holders_choices() {
    let (mut t, _host) = remote_t();
    t.key(KeyCode::F(2));
    std::fs::write(t.path("t/tokens"), "100001").unwrap();
    t.type_text("large");
    t.key(KeyCode::Enter);
    t.wait_frame("Stop here");
    t.assert_frame("C Continue");
    std::fs::write(t.path("t/tokens"), "200001").unwrap();
    t.key(KeyCode::Char('c'));
    // The holder sends the stopped request again, not a bare "Continue.".
    t.wait_frame(
        "echo Check what is already done before continuing this interrupted request. large",
    );
    t.wait_frame("Stop here");
    t.assert_not_frame("C Continue");
    t.key(KeyCode::Char('s'));
    while t.draw().contains("Stop here") {
        assert!(t.app.wait_msg(WAIT));
    }
    std::fs::write(t.path("t/tokens"), "1").unwrap();
    t.type_text("next");
    t.key(KeyCode::Enter);
    t.wait_frame("echo next");
    t.assert_not_frame("Stop here");
}

#[test]
fn remote_holder_questions_show_their_choices_and_send_the_answer() {
    use prism_core::session::{new_session, Cmd};
    use prism_core::stream::{Event, TopicChoice};
    let (mut t, _host) = remote_t();
    t.key(KeyCode::F(2));
    let (handle, wiring) = new_session();
    t.app.chat.live = Some(handle.control());
    let gen = t.app.chat.gen;
    let choice = |key: &str, label: &str| TopicChoice {
        key: key.into(),
        label: label.into(),
        on: false,
    };
    t.app.chat_event(
        gen,
        Event::Ask {
            id: "auto-1".into(),
            text: "Switch to the large model for this message?".into(),
            choices: vec![choice("switch", "Switch"), choice("keep", "Keep")],
            option: Some(choice("undo", "Also undo their file changes")),
        },
    );
    t.assert_frame("Switch to the large model");
    t.assert_frame("1 Switch");
    t.assert_frame("2 Keep");
    assert_eq!(t.app.chat.open_cards(), 1);
    t.key(KeyCode::Char('o'));
    t.assert_frame("[x] Also undo");
    t.key(KeyCode::Char('1'));
    match wiring.cmds.try_recv() {
        Ok(Cmd::Choose(ask, key)) => {
            assert_eq!((ask.as_str(), key.as_str()), ("auto-1", "switch-undo"))
        }
        other => panic!("{other:?}"),
    }
    t.assert_not_frame("Switch to the large model");
    // Answered on another screen: the card goes.
    t.app.chat_event(
        gen,
        Event::Ask {
            id: "auto-2".into(),
            text: "Use another model?".into(),
            choices: vec![choice("continue", "Yes"), choice("stop", "No")],
            option: None,
        },
    );
    t.assert_frame("Use another model?");
    t.app.chat_event(
        gen,
        Event::Answered {
            id: "auto-2".into(),
            key: "stop".into(),
        },
    );
    t.assert_not_frame("Use another model?");
}

// ---------------------------------------------------------------- tool rows

#[test]
fn keys_on_a_selected_tool_row_copy_its_input_and_output_in_full() {
    use super::chat::{Entry as Row, ToolResult};
    use super::remote_view::COPIED;
    let mut t = T::new();
    t.key(KeyCode::F(2));
    let long = "y".repeat(900);
    t.app.chat.items.push(Row::Tool {
        id: "t1".into(),
        name: "Bash".into(),
        input: r#"{"command":"ls -la\necho done"}"#.into(),
        result: Some(ToolResult {
            preview: long.clone(),
            chars: 5000,
            is_error: false,
        }),
        expanded: true,
    });
    // Nothing is selected yet: a plain message, nothing copied.
    COPIED.with(|c| *c.borrow_mut() = None);
    t.ctrl('y');
    assert_eq!(COPIED.with(|c| c.borrow().clone()), None);
    t.key(KeyCode::Up);
    t.assert_frame("Ctrl+Y copies the input");
    t.ctrl('y');
    assert_eq!(
        COPIED.with(|c| c.borrow().clone()).as_deref(),
        Some("ls -la\necho done")
    );
    t.assert_frame("Copied the input.");
    t.ctrl('r');
    assert_eq!(COPIED.with(|c| c.borrow().clone()), Some(long.clone()));
    t.ctrl('b');
    assert_eq!(
        COPIED.with(|c| c.borrow().clone()),
        Some(format!("ls -la\necho done\n\n{long}"))
    );
}

#[test]
fn the_opener_command_is_the_systems_own_and_gets_the_target_whole() {
    let c = super::chat::opener("https://example.com/a b?x=1");
    let program = c.get_program().to_string_lossy().into_owned();
    let args: Vec<String> = c
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if cfg!(target_os = "macos") {
        assert_eq!(program, "open");
        assert_eq!(args, ["https://example.com/a b?x=1"]);
    } else if cfg!(windows) {
        assert_eq!(program, "cmd");
        assert_eq!(args, ["/C", "start", "", "https://example.com/a b?x=1"]);
    } else {
        assert_eq!(program, "xdg-open");
        assert_eq!(args, ["https://example.com/a b?x=1"]);
    }
}

#[test]
fn ctrl_g_opens_the_selected_rows_link_or_html_file_outside_and_says_when_there_is_none() {
    use super::chat::Entry as Row;
    let mut t = T::new();
    t.key(KeyCode::F(2));
    std::fs::write(t.ws.root.join("page.html"), "<p>hi</p>").unwrap();
    let tool = |id: &str, name: &str, input: &str| Row::Tool {
        id: id.into(),
        name: name.into(),
        input: input.into(),
        result: Some(super::chat::ToolResult {
            preview: "ok".into(),
            chars: 2,
            is_error: false,
        }),
        expanded: true,
    };
    t.app.chat.items.push(tool(
        "a",
        "WebFetch",
        r#"{"url":"https://example.com/docs"}"#,
    ));
    t.app
        .chat
        .items
        .push(tool("b", "Read", r#"{"file_path":"page.html"}"#));
    t.app
        .chat
        .items
        .push(tool("c", "Bash", r#"{"command":"ls"}"#));
    // Nothing selected yet.
    t.ctrl('g');
    t.assert_frame("Select a tool row");
    // The first Up selects the row before the newest: the HTML file.
    t.key(KeyCode::Up);
    t.assert_frame("Ctrl+G opens it");
    t.ctrl('g');
    t.assert_frame("Opening page.html in your browser.");
    // The newest row is a command: nothing to open.
    t.key(KeyCode::Down);
    t.ctrl('g');
    t.assert_frame("no link or file to open");
    t.key(KeyCode::Up);
    t.key(KeyCode::Up);
    t.ctrl('g');
    t.assert_frame("Opening https://example.com/docs in your browser.");
}

// ---------------------------------------------------------------- the @ topic picker

#[test]
fn typing_at_lists_topics_and_the_chosen_one_goes_with_the_next_message() {
    use prism_core::topics::{Index, Thread};
    let mut t = T::new();
    Index {
        chat: "older".into(),
        threads: vec![Thread {
            id: "t1".into(),
            label: "garden plan".into(),
            messages: vec!["what to plant".into()],
            ..Thread::default()
        }],
        ..Index::default()
    }
    .save(&t.ws)
    .unwrap();
    t.key(KeyCode::F(2));
    t.type_text("see @gar");
    t.wait_frame("Point to a topic");
    t.assert_frame("@garden plan");
    t.key(KeyCode::Enter);
    // The word is gone from the box; the topic is a chip on the message line.
    assert_eq!(t.app.chat_input(), "see ");
    let frame = t.assert_frame("Message · @garden plan");
    assert!(!frame.contains("Point to a topic"), "{frame}");
    t.type_text("now");
    t.key(KeyCode::Enter);
    t.wait("the answer", |a| !a.chat.busy());
    let log = std::fs::read_to_string(t.path("t/order.log")).unwrap();
    assert!(
        log.contains("garden plan") && log.contains("older/topics/t1.md"),
        "the agent is told where the topic is: {log}"
    );
    t.assert_not_frame("Message · @garden plan");
    // Your own message shows as you typed it.
    t.assert_frame("› see now");
    // A word that matches nothing says so, and Enter still sends.
    t.type_text("@zzzz");
    t.wait_frame("No topic matches");
}

// ---------------------------------------------------------------- runs list

#[test]
fn a_failed_call_that_was_sent_again_reads_resolved_and_a_plain_failure_reads_failed() {
    let mut t = T::new();
    let line = |ts: &str, session: &str, error: bool| {
        serde_json::json!({
            "ts": ts, "session_id": session, "model": "m", "duration_ms": 1000, "num_turns": 1,
            "input_tokens": 1, "output_tokens": 1, "cache_read_tokens": 0,
            "cache_creation_tokens": 0, "cost_usd": 0.01, "tool_counts": {}, "is_error": error,
            "permission_denials": [], "transcript": ""
        })
        .to_string()
    };
    let text = [
        line("2026-01-01T10:00:00Z", "a", true),
        line("2026-01-01T10:05:00Z", "a", false),
        line("2026-01-01T10:10:00Z", "b", true),
    ]
    .join("\n");
    std::fs::create_dir_all(t.ws.dispatches_path().parent().unwrap()).unwrap();
    std::fs::write(t.ws.dispatches_path(), text + "\n").unwrap();
    t.key(KeyCode::F(3));
    let frame = t.assert_frame("Runs · 3");
    assert_eq!(frame.matches("Failed").count(), 2, "{frame}");
    // The first failure was answered by the retry after it: its row says so, the other stays red.
    t.app.runs.resolved.insert(0);
    t.app.runs.resolved_label = prism_core::templates::message(None, "run_resolved", &[]);
    let frame = t.draw();
    assert_eq!(frame.matches("Failed").count(), 1, "{frame}");
    assert_eq!(frame.matches("Resolved").count(), 1, "{frame}");
}

// ---------------------------------------------------------------- chat commands

#[test]
fn board_lists_the_cards_in_columns_and_says_so_when_there_is_no_plan() {
    use prism_core::plan::{Finished, Mode, Plan, Ticket};
    let mut t = T::new();
    t.key(KeyCode::F(2));
    t.type_text("/board");
    t.key(KeyCode::Enter);
    t.wait_frame("the board is empty");
    let mut p = Plan::with_mode("Notes app", Mode::Import);
    p.id = "plan-1".into();
    p.created = 1;
    p.finished = Some(Finished::default());
    for i in 1..=2 {
        p.tickets.push(Ticket {
            id: format!("T0{i}"),
            title: format!("Card {i}"),
            ..Ticket::default()
        });
    }
    p.save(&t.ws).unwrap();
    t.type_text("/board");
    t.key(KeyCode::Enter);
    t.wait_frame("Board · 2 cards · 0 done");
    t.assert_frame("T01 Card 1");
    t.assert_frame("T02 Card 2");
}

#[test]
fn import_starts_in_a_folder_without_a_plan_and_is_refused_in_one_that_has_a_plan() {
    use prism_core::plan::{Finished, Mode, Plan};
    let mut t = T::new();
    // A folder with files and no plan: the next message starts an import.
    std::fs::write(t.ws.root.join("main.rs"), "fn main() {}\n").unwrap();
    t.key(KeyCode::F(2));
    t.type_text("/import");
    t.key(KeyCode::Enter);
    t.wait_frame("your next message starts an import");
    // Once the folder has a plan there is nothing to import, and the chat says so.
    let mut p = Plan::with_mode("Notes app", Mode::Import);
    p.id = "plan-1".into();
    p.finished = Some(Finished::default());
    p.save(&t.ws).unwrap();
    t.type_text("/ask");
    t.key(KeyCode::Enter);
    t.wait_frame("Ask mode");
    t.type_text("/import");
    t.key(KeyCode::Enter);
    let frame = t.wait_frame("already has a plan");
    assert!(
        !frame.contains("your next message starts an import\n"),
        "{frame}"
    );
    assert_eq!(
        t.app.chat.mode.mode,
        prism_core::modes::Mode::Ask,
        "the mode did not change"
    );
}

#[test]
fn past_sixty_percent_of_the_window_a_handoff_is_suggested_once_and_its_keys_answer_it() {
    let mut t = T::new();
    t.key(KeyCode::F(2));
    t.type_text("hello");
    t.key(KeyCode::Enter);
    t.wait("the answer", |a| !a.chat.busy());
    let set_tokens = |t: &mut T, n: u64| {
        let idx = &mut t.app.chat.topics.as_mut().unwrap().index;
        let cur = idx.current.clone();
        idx.threads.iter_mut().find(|x| x.id == cur).unwrap().tokens = n;
    };
    // 50%: nothing. 62%: the card, with its four answers.
    set_tokens(&mut t, 100_000);
    t.app.act_after_turn(false);
    t.assert_not_frame("This conversation is long");
    set_tokens(&mut t, 125_000);
    t.app.act_after_turn(false);
    let frame = t.assert_frame("This conversation is long: 62%");
    for key in [
        "c Compact",
        "h Hand off here",
        "n Hand off to a new chat",
        "l Not now",
    ] {
        assert!(frame.contains(key), "{key} missing\n{frame}");
    }
    // Not now closes it, and it is not offered again.
    t.key(KeyCode::Char('l'));
    t.assert_not_frame("This conversation is long");
    t.app.act_after_turn(false);
    t.assert_not_frame("This conversation is long");
}

/// The next one-shot calls of the fake (the note writer among them) answer `text`.
fn next_replies(t: &T, text: &str) {
    let n = std::fs::read_to_string(t.path("t/n"))
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(0);
    for k in n + 1..n + 6 {
        std::fs::write(t.path(&format!("t/reply.{k}")), text).unwrap();
    }
}

/// The one-shot calls that wrote a handoff note or a compaction's summary.
fn note_calls(t: &T) -> usize {
    (1..50)
        .filter(|k| {
            std::fs::read_to_string(t.path(&format!("t/prompt.{k}")))
                .is_ok_and(|p| p.contains("Write a handoff note"))
        })
        .count()
}

#[test]
fn the_handoff_card_compact_key_summarizes_and_the_next_message_starts_fresh() {
    let mut t = T::new();
    t.key(KeyCode::F(2));
    t.type_text("hello");
    t.key(KeyCode::Enter);
    t.wait("the answer", |a| !a.chat.busy());
    {
        let idx = &mut t.app.chat.topics.as_mut().unwrap().index;
        let cur = idx.current.clone();
        idx.threads.iter_mut().find(|x| x.id == cur).unwrap().tokens = 130_000;
    }
    next_replies(&t, "SUMMARY-NOTE");
    t.app.act_after_turn(false);
    t.assert_frame("This conversation is long");
    t.key(KeyCode::Char('c'));
    t.assert_not_frame("This conversation is long");
    t.wait_frame("Compacted");
    t.assert_frame("SUMMARY-NOTE");
    assert_eq!(note_calls(&t), 1);
    // The next message starts a fresh session from the summary and the latest messages.
    t.type_text("next");
    t.key(KeyCode::Enter);
    let second = t.path("t/argv.live.2");
    t.wait("the answer", |a| !a.chat.busy() && second.exists());
    t.wait_frame("[New message]");
    let args = std::fs::read_to_string(t.path("t/argv.live.2")).unwrap();
    assert!(!args.contains("--resume"), "{args:?}");
    let log = std::fs::read_to_string(t.path("t/order.log")).unwrap();
    assert!(!log.contains("recv:/compact"), "{log}");
    let first = log.lines().rev().find(|l| l.contains("next")).unwrap();
    assert!(
        first.contains("SUMMARY-NOTE") && first.contains("User: hello"),
        "{log}"
    );
}

#[test]
fn a_chat_held_by_a_usage_limit_says_so_with_its_reset_and_the_next_message_clears_it() {
    let mut t = T::new();
    t.key(KeyCode::F(2));
    let gen = t.app.chat.gen;
    t.app.chat_event(
        gen,
        prism_core::stream::Event::Unavailable {
            reason: "usage_limit".into(),
            resets_at: None,
            resets: "Resets tomorrow at noon".into(),
            detail: String::new(),
        },
    );
    let frame = t.draw();
    assert!(frame.contains("Held by a usage limit"), "{frame}");
    assert!(frame.contains("Resets tomorrow at noon"), "{frame}");
    // Its colour is the kit's purple, never the red or yellow of other states.
    let held = t
        .last
        .content()
        .iter()
        .find(|c| c.symbol() == "‖")
        .expect("the held glyph is drawn");
    assert_eq!(held.fg, t.app.theme.c(super::theme::Tok::Usage));
    // Another harness being unreachable is not a usage limit.
    t.app.chat.held_limit = None;
    t.app.chat_event(
        gen,
        prism_core::stream::Event::Unavailable {
            reason: "unreachable".into(),
            resets_at: None,
            resets: String::new(),
            detail: String::new(),
        },
    );
    t.assert_not_frame("Held by a usage limit");
    t.app.chat.held_limit = Some(String::new());
    t.type_text("hello");
    t.key(KeyCode::Enter);
    assert!(t.app.chat.held_limit.is_none());
}

#[test]
fn the_dashboard_lists_a_project_held_by_a_usage_limit() {
    let mut t = T::new();
    t.other_workspace("held-ws", 10, |ws| {
        let (_id, paths) = prism_core::detached::create(ws).unwrap();
        let mut st = prism_core::detached::State::new("x", "m");
        st.status = prism_core::detached::Status::Idle;
        st.limit = Some("until 6:50".into());
        paths.write_state(&st).unwrap();
    });
    t.app = App::with_registry(t.ws.clone(), t.registry.clone()).unwrap();
    t.key(KeyCode::F(1));
    let frame = t.draw();
    assert!(frame.contains("Held by a usage limit"), "{frame}");
    assert!(frame.contains("until 6:50"), "{frame}");
}

// ---------------------------------------------------------------- attachments

/// The tiny text PDF the core's attachment tests use.
fn sheet_pdf(t: &T) -> PathBuf {
    let from = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../prism-core/tests/fixtures/attachments/sheet.pdf");
    let to = t.path("sheet.pdf");
    std::fs::copy(from, &to).unwrap();
    to
}

/// The chat libraries of the workspace (`.prism/chats/<chat>/library.docs`).
fn libraries(t: &T) -> Vec<PathBuf> {
    std::fs::read_dir(t.ws.root.join(".prism/chats"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path().join("library.docs"))
        .filter(|p| p.exists())
        .collect()
}

fn user_files(t: &T) -> Vec<Vec<String>> {
    t.app
        .chat
        .items
        .iter()
        .filter_map(|i| match i {
            super::chat::Entry::User { files, .. } => Some(files.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn attach_sends_a_converted_pdf_with_the_message_and_it_lands_in_the_chat_library() {
    let mut t = T::new();
    let pdf = sheet_pdf(&t);
    send(&mut t, &format!("/attach {}", pdf.display()));
    t.wait_frame("▣ sheet.pdf");
    // The chip says what is happening, then the size, once it is saved and converted.
    t.wait_poll("the file to be ready", |a| {
        a.chat.files.iter().all(|d| d.path_ready())
    });
    t.poll_frame("sheet.pdf ·");
    t.shot("chat-attach-chip");
    send(&mut t, "what is in it?");
    t.poll_frame("echo The user attached the file");
    // The message shows the file, the agent was told where the original is, and the file is in
    // the chat's own library (found by `prism docs`).
    assert_eq!(user_files(&t), [["sheet.pdf"]]);
    t.assert_not_frame("▣ sheet.pdf ·");
    let order = std::fs::read_to_string(t.path("t/order.log")).unwrap();
    assert!(
        order.contains(".prism/chats/")
            && order.contains("/uploads/")
            && order.contains("sheet.pdf"),
        "{order}"
    );
    assert!(order.contains("what is in it?"), "{order}");
    t.wait("the turn", |a| !a.chat_busy());
    let libs = libraries(&t);
    assert_eq!(libs.len(), 1, "{libs:?}");
    let end = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let hits = prism_core::attachments::library::search(
            &libs[0],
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
        assert!(
            std::time::Instant::now() < end,
            "not in the library: {hits:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    // The staging folder was emptied into the chat.
    let drafts = std::fs::read_dir(t.ws.root.join(".prism/uploads"))
        .map(|d| d.count())
        .unwrap_or(0);
    assert_eq!(drafts, 0);
}

#[test]
fn a_pasted_path_becomes_a_chip_backspace_takes_it_off_and_a_file_can_go_alone() {
    let mut t = T::new();
    let pdf = sheet_pdf(&t);
    t.app.on_paste(&pdf.display().to_string());
    t.wait_frame("▣ sheet.pdf");
    t.assert_not_frame("› /");
    assert!(t.app.chat.input.is_empty());
    // Backspace on the empty line takes the last file off.
    t.key(KeyCode::Backspace);
    t.assert_not_frame("▣ sheet.pdf");
    assert!(t.app.chat.files.is_empty());
    // A pasted sentence is typed as always.
    t.app.on_paste("not a path at all");
    t.assert_frame("not a path at all");
    for _ in 0.."not a path at all".len() {
        t.key(KeyCode::Backspace);
    }
    // A file with no words goes alone.
    t.app.on_paste(&pdf.display().to_string());
    t.wait_poll("the file to be ready", |a| {
        a.chat.files.iter().all(|d| d.path_ready())
    });
    t.key(KeyCode::Enter);
    t.poll_frame("echo The user attached the file");
    let order = std::fs::read_to_string(t.path("t/order.log")).unwrap();
    assert!(
        order.contains("sent the attached files without a message"),
        "{order}"
    );
    assert_eq!(user_files(&t), [["sheet.pdf"]]);
}

#[test]
fn detach_and_a_file_that_cannot_be_read_keep_the_words_in_the_line() {
    let mut t = T::new();
    let bad = t.path("tool.exe");
    std::fs::write(&bad, b"MZ\0\0").unwrap();
    send(&mut t, &format!("/attach {}", bad.display()));
    t.wait_poll("the failure", |a| {
        a.chat.files.iter().any(|d| d.failed_now())
    });
    t.wait_frame("tool.exe ·");
    t.type_text("look at this");
    t.key(KeyCode::Enter);
    // Not sent: the words are back, and the way out is said.
    t.wait_frame("Retry or remove the failed file before sending.");
    t.assert_frame("look at this");
    assert!(!std::path::Path::new(&t.path("t/order.log")).exists());
    // `/detach` takes it off by number; then the message goes plainly.
    t.key(KeyCode::Home);
    for _ in 0.."look at this".len() {
        t.key(KeyCode::Delete);
    }
    send(&mut t, "/detach 1");
    t.wait_frame("Took tool.exe off.");
    send(&mut t, "look at this");
    t.wait_frame("echo look at this");
    assert_eq!(user_files(&t), [Vec::<String>::new()]);
}

#[test]
fn a_message_waits_for_a_file_that_is_still_saving_and_esc_gives_it_back() {
    let mut t = T::new();
    let (draft, finish) = crate::attach::Draft::held("big.txt");
    t.app.chat.files.push(draft);
    t.type_text("read it");
    t.key(KeyCode::Enter);
    // Held: the chip says the message goes when the file is done; nothing was sent.
    t.wait_frame("Saving… · sends when done");
    assert!(t.app.chat.send_waiting.is_some());
    assert!(!t.path("t/order.log").exists());
    // Esc stops waiting and the words come back.
    t.key(KeyCode::Esc);
    t.assert_frame("read it");
    assert!(t.app.chat.send_waiting.is_none());
    t.key(KeyCode::Enter);
    t.wait_frame("Saving… · sends when done");
    // The file is saved: the message goes by itself, with the file.
    let path = prism_core::attachments::stage(&t.ws, "big.txt", b"hello there").unwrap();
    finish(Ok(path));
    t.poll_frame("echo The user attached the file");
    assert_eq!(user_files(&t), [["big.txt"]]);
}

#[test]
fn tab_completes_the_path_after_attach_and_lists_what_is_there() {
    let mut t = T::new();
    let dir = t.path("docs");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("report-a.md"), "a").unwrap();
    std::fs::write(dir.join("report-b.md"), "b").unwrap();
    t.type_text(&format!("/attach {}/rep", dir.display()));
    t.assert_frame("Files here");
    t.assert_frame("report-a.md");
    t.assert_frame("report-b.md");
    t.key(KeyCode::Tab);
    assert_eq!(
        t.app.chat.input.text(),
        format!("/attach {}/report-", dir.display())
    );
    t.type_text("a");
    t.key(KeyCode::Tab);
    assert_eq!(
        t.app.chat.input.text(),
        format!("/attach {}/report-a.md", dir.display())
    );
    t.key(KeyCode::Enter);
    t.wait_frame("▣ report-a.md");
}

#[test]
fn a_remote_chat_sends_the_file_to_the_host_which_names_it_in_the_message() {
    let (mut t, h) = remote_t();
    t.key(KeyCode::F(2));
    let pdf = sheet_pdf(&t);
    send(&mut t, &format!("/attach {}", pdf.display()));
    t.wait_frame("▣ sheet.pdf");
    t.wait_poll("the file to be saved on the host", |a| {
        !a.chat.files.is_empty() && a.chat.files.iter().all(|d| d.path_ready())
    });
    send(&mut t, "what is in it?");
    t.poll_frame("echo The user attached the file");
    assert_eq!(user_files(&t), [["sheet.pdf"]]);
    let said = h.texts(&h.session_id().unwrap()).join("\n");
    assert!(
        said.contains(".prism/chats/") && said.contains("sheet.pdf"),
        "{said}"
    );
    // The original is on the host, inside the chat, never on this computer's project.
    assert!(!t.ws.root.join(".prism/uploads").exists());
    h.stop_all();
}

// ---------------------------------------------------------------- the pre-turn probe, idle compaction

/// A model of the project's own whose server is at `port` (nothing listens unless a test binds it).
fn own_model(t: &mut T, port: u16) {
    // A server address is the person's own setting, never the project's.
    let prefs = t.path("state/prefs");
    std::fs::create_dir_all(&prefs).unwrap();
    std::fs::write(
        prefs.join("prism.toml"),
        format!(
            "[models.shed]\nbackend = \"claude\"\nbase_url = \"http://127.0.0.1:{port}\"\nmodel = \"shed\"\n"
        ),
    )
    .unwrap();
    t.app.reload(&prism_core::reload::Item::ALL);
}

fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

#[test]
fn a_model_that_cannot_be_reached_asks_before_the_turn_and_retry_sends_when_it_is_back() {
    let mut t = T::new();
    let port = free_port();
    own_model(&mut t, port);
    send(&mut t, "/model shed");
    send(&mut t, "hello shed");
    let frame = t.wait_frame("can't be reached");
    assert!(frame.contains("Nothing was sent."), "{frame}");
    assert!(frame.contains("R = Try again | S = Stop here"), "{frame}");
    assert!(frame.contains("Your message: hello shed"), "{frame}");
    t.shot("chat-model-unreachable-card");
    // The card counts as something that needs the person; no session was started.
    assert_eq!(t.app.chat.open_cards(), 1);
    assert!(!t.path("t/starts").exists());
    // R while it is still down asks again.
    t.key(KeyCode::Char('r'));
    t.wait_frame("can't be reached");
    // S stops: the message is not sent and the card is gone.
    t.key(KeyCode::Char('s'));
    t.wait_frame("Not sent.");
    t.assert_not_frame("Needs you");
    assert!(!t.path("t/starts").exists());
    // Back up: sending again goes through, and so would R on the card.
    let _up = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    send(&mut t, "hello again");
    // The fake answers a model with its own server without a live session.
    t.wait_frame("SIGNAL: done ok");
    t.assert_not_frame("can't be reached");
}

#[test]
fn a_reachable_model_is_never_asked_about() {
    let mut t = T::new();
    send(&mut t, "hi");
    t.wait_frame("echo hi");
    assert!(t.app.chat.probe_card.is_none());
}

#[test]
fn an_idle_long_chat_is_compacted_in_the_background_inside_its_cache_window() {
    let mut t = T::new();
    // A long conversation: the fake reports 50k cached tokens.
    std::fs::write(t.path("t/tokens"), "50000").unwrap();
    send(&mut t, "first");
    t.wait_frame("echo first");
    t.wait("the turn's end", |a| !a.chat_busy());
    let done = t.app.chat.last_done;
    assert!(done > 0, "the end of the turn was noted");
    let looks = |t: &mut T, idle_min: u64| {
        t.app.chat.idle_checked = None;
        t.app.idle_tick(done + idle_min * 60);
    };
    // Not quiet long enough, or past the cache window: nothing happens.
    looks(&mut t, 10);
    assert!(!t.app.chat.idle_done && !t.app.chat.acts.writing);
    looks(&mut t, 600);
    assert!(!t.app.chat.idle_done && !t.app.chat.acts.writing);
    // Quiet for the configured minutes, cache still warm: compacted, once.
    next_replies(&t, "SUMMARY-NOTE");
    looks(&mut t, 46);
    t.assert_frame("This conversation was idle, so it is being shortened");
    assert!(t.app.chat.idle_done);
    t.wait_frame("Compacted");
    t.wait("the compaction", |a| !a.chat_busy() && !a.chat.acts.writing);
    assert_eq!(note_calls(&t), 1);
    looks(&mut t, 47);
    assert_eq!(note_calls(&t), 1);
    let order = std::fs::read_to_string(t.path("t/order.log")).unwrap();
    assert!(!order.contains("recv:/compact"), "{order}");
}

#[test]
fn a_short_chat_or_one_that_is_working_is_not_compacted() {
    let mut t = T::new();
    send(&mut t, "first");
    t.wait_frame("echo first");
    t.wait("the turn's end", |a| !a.chat_busy());
    // The fake's default 2k tokens are not worth a compaction.
    let done = t.app.chat.last_done;
    t.app.chat.idle_checked = None;
    t.app.idle_tick(done + 46 * 60);
    assert!(!t.app.chat.idle_done);
    // The check itself waits between looks.
    std::fs::write(t.path("t/tokens"), "50000").unwrap();
    send(&mut t, "second");
    t.wait_frame("echo second");
    t.wait("the turn's end", |a| !a.chat_busy());
    let done = t.app.chat.last_done;
    t.app.chat.idle_checked = Some(std::time::Instant::now());
    t.app.idle_tick(done + 46 * 60);
    assert!(!t.app.chat.idle_done, "looked a moment ago");
}

#[test]
fn effort_is_chosen_with_a_slash_command_and_the_next_session_runs_with_it() {
    let mut t = T::new();
    send(&mut t, "/effort");
    t.wait_frame("Effort: Default. Choose with /effort low, medium, high, xhigh, max");
    send(&mut t, "/effort turbo");
    t.wait_frame("Effort is one of low, medium, high, xhigh, max or default.");
    send(&mut t, "/effort high");
    t.wait_frame("Effort: High from your next message.");
    send(&mut t, "hi");
    t.wait_frame("echo hi");
    let argv = std::fs::read_to_string(t.path("t/argv.live.1")).unwrap();
    assert!(argv.contains("--effort\0high"), "{argv:?}");
    t.wait("the turn", |a| !a.chat_busy());
    t.assert_frame("Auto · High");
    // A change mid-chat restarts the session (resuming) when it is idle.
    send(&mut t, "/effort low");
    t.wait_frame("Effort: Low from your next message.");
    send(&mut t, "again");
    t.wait_frame("echo again");
    let argv = std::fs::read_to_string(t.path("t/argv.live.2")).unwrap();
    assert!(
        argv.contains("--effort\0low") && argv.contains("--resume"),
        "{argv:?}"
    );
}

// ---------------------------------------------------------------- the model of a host's chat, the fallback card, the diff pager

/// Lines of the inbox of the host's one live session.
fn host_inbox(h: &host::FakeHost) -> String {
    let id = h.session_id().unwrap();
    std::fs::read_to_string(h.live_dir(&id).join("inbox.jsonl")).unwrap_or_default()
}

#[test]
fn a_remote_chat_picks_its_model_on_the_host_in_order_with_its_messages() {
    let (mut t, h) = remote_t();
    t.key(KeyCode::F(2));
    send(&mut t, "first");
    t.poll_frame("echo first");
    // A name that is not one of the host's choices is refused in words.
    send(&mut t, "/model nonesuch");
    t.poll_frame("The host has no model called nonesuch");
    // The bare command opens the picker with Auto first and the host's models after it.
    send(&mut t, "/model");
    let frame = t.poll_frame("┌ Model");
    assert!(frame.contains("1 Auto"), "{frame}");
    assert!(frame.contains("(now)"), "{frame}");
    t.shot("chat-remote-model-card");
    let haiku = t
        .app
        .chat
        .model_card
        .as_ref()
        .unwrap()
        .iter()
        .position(|(m, _)| m == "haiku")
        .expect("the host offers haiku");
    t.key(KeyCode::Char(
        char::from_digit(haiku as u32 + 1, 10).unwrap(),
    ));
    t.poll_frame("from your next message.");
    t.assert_not_frame("┌ Model");
    send(&mut t, "second");
    t.poll_frame("echo second");
    // The host got the choice as a line of its inbox, between the two messages.
    let inbox = host_inbox(&h);
    let at = |needle: &str| {
        inbox
            .find(needle)
            .unwrap_or_else(|| panic!("{needle}: {inbox}"))
    };
    assert!(
        at("first") < at("\"model\":\"haiku\"") && at("\"model\":\"haiku\"") < at("second"),
        "{inbox}"
    );
    // Esc closes the picker without a choice.
    send(&mut t, "/model");
    t.poll_frame("┌ Model");
    t.key(KeyCode::Esc);
    t.assert_not_frame("┌ Model");
    h.stop_all();
}

#[test]
fn a_remote_chat_sets_its_effort_on_the_host_in_order_with_its_messages() {
    let (mut t, h) = remote_t();
    t.key(KeyCode::F(2));
    send(&mut t, "first");
    t.poll_frame("echo first");
    // The levels are the ones the host lists for the chat's model.
    send(&mut t, "/effort");
    let frame = t.poll_frame("Choose with /effort");
    assert!(!frame.contains("unknown command"), "{frame}");
    send(&mut t, "/effort turbo");
    t.poll_frame("Effort is one of");
    send(&mut t, "/effort high");
    t.poll_frame("Effort: High from your next message.");
    send(&mut t, "second");
    t.poll_frame("echo second");
    let inbox = host_inbox(&h);
    let at = |needle: &str| {
        inbox
            .find(needle)
            .unwrap_or_else(|| panic!("{needle}: {inbox}"))
    };
    assert!(
        at("first") < at("\"effort\"") && at("\"effort\"") < at("second"),
        "{inbox}"
    );
    assert!(inbox.contains("high"), "{inbox}");
    h.stop_all();
}

/// A second model of the project's own whose server is down, and a fallback list that ends on Claude.
fn fallback_list(t: &mut T, port: u16) {
    let prefs = t.path("state/prefs");
    std::fs::create_dir_all(&prefs).unwrap();
    std::fs::write(
        prefs.join("prism.toml"),
        format!(
            "[fallback]\norder = [\"shed\", \"claude\"]\n\n[models.shed]\nbackend = \"claude\"\nbase_url = \"http://127.0.0.1:{port}\"\nmodel = \"shed\"\n"
        ),
    )
    .unwrap();
    t.app.reload(&prism_core::reload::Item::ALL);
}

#[test]
fn the_unreachable_card_offers_the_fallback_list_and_f_moves_the_chat_and_sends() {
    let mut t = T::new();
    fallback_list(&mut t, free_port());
    send(&mut t, "/model shed");
    send(&mut t, "hello shed");
    let frame = t.wait_frame("can't be reached");
    assert!(frame.contains("R = Try again"), "{frame}");
    assert!(frame.contains("F = Continue on "), "{frame}");
    assert!(frame.contains("S = Stop here"), "{frame}");
    t.shot("chat-model-unreachable-fallback");
    assert!(!t.path("t/starts").exists());
    t.key(KeyCode::Char('f'));
    // Counted like the other apps do, said in words, and the held message went to the next entry.
    t.wait_frame("Fallback 1:");
    t.wait_frame("echo hello shed");
    assert_eq!(prism_core::fallback::count(&t.app.ws), 1);
    assert_eq!(t.app.chat.model_override.as_deref(), Some("sonnet"));
    t.assert_not_frame("F = Continue on");
}

#[test]
fn without_a_fallback_list_the_card_has_only_retry_and_stop() {
    let mut t = T::new();
    own_model(&mut t, free_port());
    send(&mut t, "/model shed");
    send(&mut t, "hello");
    let frame = t.wait_frame("can't be reached");
    assert!(!frame.contains("F = "), "{frame}");
    // F is not a key of this card: the card stays.
    t.key(KeyCode::Char('f'));
    t.assert_frame("R = Try again | S = Stop here");
}

#[test]
fn diff_lists_the_files_of_the_last_code_turn_and_pages_a_coloured_patch() {
    let mut t = T::new();
    let root = t.ws.root.clone();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&root)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    git(&["init", "-q"]);
    std::fs::write(root.join(".git/info/exclude"), ".prism/\n").unwrap();
    let long: String = (1..=60).map(|n| format!("line {n}\n")).collect();
    std::fs::write(root.join("a.txt"), "before\n").unwrap();
    std::fs::write(root.join("b.txt"), &long).unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "one"]);
    // No turn yet: nothing to review.
    send(&mut t, "/diff");
    t.wait_frame("Nothing to undo");
    let edited: String = (1..=60)
        .map(|n| match n {
            1 => "line one\n".to_string(),
            10..=50 => format!("changed {n}\n"),
            _ => format!("line {n}\n"),
        })
        .collect();
    std::fs::write(t.path("t/edited.txt"), &edited).unwrap();
    std::fs::write(
        t.path("t/run.edit"),
        format!(
            "echo after > a.txt; cp {} b.txt\n",
            t.path("t/edited.txt").display()
        ),
    )
    .unwrap();
    let write = serde_json::json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"e2","name":"Write","input":{"file_path":"b.txt","content":edited}}],"usage":{}}});
    std::fs::write(t.path("t/second_file"), format!("{write}\n")).unwrap();
    send(&mut t, "/code");
    t.wait_frame("Code mode: it can edit files");
    send(&mut t, "edit");
    t.wait_frame("Changed 2 file(s): a.txt, b.txt.");
    t.wait("the turn", |a| !a.chat_busy());
    send(&mut t, "/diff");
    let frame = t.wait_frame("changed 2 files");
    assert!(
        frame.contains("a.txt") && frame.contains("b.txt"),
        "{frame}"
    );
    assert!(frame.contains("+1") && frame.contains("-1"), "{frame}");
    t.shot("chat-diff-files");
    // Down, Enter: b.txt's patch, with its added and removed lines coloured.
    t.key(KeyCode::Down);
    t.key(KeyCode::Enter);
    let frame = t.wait_frame("┌ b.txt");
    assert!(
        frame.contains("+line one") && frame.contains("-line 1"),
        "{frame}"
    );
    let (x, y) = t.find("+line one");
    assert_eq!(
        t.last[(x, y)].fg,
        t.app.theme.fg(super::theme::Tok::Ok).fg.unwrap_or_default()
    );
    let (x, y) = t.find("-line 1");
    assert_eq!(
        t.last[(x, y)].fg,
        t.app
            .theme
            .fg(super::theme::Tok::Error)
            .fg
            .unwrap_or_default()
    );
    t.shot("chat-diff-patch");
    // The second change is below the first screen: paging reaches it, Home goes back.
    t.assert_not_frame("+changed 50");
    t.key(KeyCode::PageDown);
    t.key(KeyCode::PageDown);
    t.wait_frame("+changed 50");
    t.key(KeyCode::Home);
    t.wait_frame("+line one");
    // p goes to the previous file (a.txt), Esc to the list, Esc closes.
    t.key(KeyCode::Char('p'));
    t.wait_frame("┌ a.txt");
    t.assert_frame("+after");
    t.key(KeyCode::Esc);
    t.wait_frame("changed 2 files");
    t.key(KeyCode::Esc);
    t.assert_not_frame("changed 2 files");
    t.assert_frame("Message");
}
