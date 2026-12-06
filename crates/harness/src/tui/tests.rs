//! End-to-end tests: the real `App` driven with key and mouse events, a fake `claude`, a temp
//! workspace, and assertions on rendered frames (ratatui's `TestBackend`). Each asserted frame is
//! also written as an SVG to `target/tui-shots/` (see `svg.rs`).
//!
//! Nothing here sleeps: tests block on the app's own message channel until the state they wait
//! for has arrived.

use super::app::{App, Effect, Section, View};
use super::svg;
use super::theme::{Depth, Mode, Theme};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use harness_core::registry::{Entry, Registry};
use harness_core::workspace::Workspace;
use harness_core::{actions, detached, flow, init, setup, tasks, thread};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::Color;
use ratatui::Terminal;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(8);

/// One fake `claude` for everything the TUI starts: `auth status|login`, live sessions
/// (`--input-format stream-json`), the context overhead probe (prompt `ok`) and scripted one-shot
/// flow calls (`reply.N`, `hook.N`).
const FAKE: &str = r#"#!/bin/bash
D="$HARNESS_TEST_DIR"
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
if [ "$1" = auth ]; then
  case "$2" in
    status) if [ -f "$D/loggedin" ]; then echo '{"loggedIn":true}'; else echo '{"loggedIn":false}'; fi; exit 0 ;;
    login) echo yes > "$D/loggedin"; exit 0 ;;
  esac
fi
if [ -n "$HARNESS_PROBE" ]; then
  echo '{"type":"system","subtype":"init","session_id":"probe","model":"m","tools":["Task"],"agents":["Explore","general-purpose","Plan","statusline-setup"],"mcp_servers":[]}'
  exit 0
fi
case "$*" in
*--input-format*)
  n=$(( $(cat "$D/starts" 2>/dev/null || echo 0) + 1 )); echo $n > "$D/starts"
  printf '%s\0' "$@" > "$D/argv.live.$n"
  sid="live-$n"; inited=0
  content() { printf '%s' "$1" | sed 's/.*"content":"\([^"]*\)".*/\1/'; }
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
    else
      reply="echo $text"
    fi
    echo '{"type":"assistant","message":{"content":[{"type":"text","text":"'"$reply"'"}],"usage":{"input_tokens":1000,"cache_read_input_tokens":1000,"cache_creation_input_tokens":0,"output_tokens":5}}}'
    echo "result" >> "$D/order.log"
    echo '{"type":"result","session_id":"'$sid'","is_error":false,"num_turns":1,"duration_ms":1,"total_cost_usd":0.01,"usage":{"input_tokens":10,"output_tokens":5},"result":"x"}'
  done
  exit 0 ;;
esac
prompt=$(cat)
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
        std::env::set_var("HARNESS_CLAUDE_BIN", &script);
        std::env::set_var("HARNESS_TEST_DIR", p("t"));
        std::env::set_var(
            "HARNESS_CATALOGUE_URL",
            format!("file://{}", p("catalogue.json").display()),
        );
        std::env::set_var("XDG_CACHE_HOME", p("cache"));
        std::env::set_var("HARNESS_STATE_DIR", p("state"));
        std::env::set_var("HARNESS_CLAUDE_VERSIONS", p("versions"));
        std::env::set_var("HARNESS_TRUST_DIR", p("trust"));
        if logged_in {
            std::fs::write(p("t/loggedin"), "yes").unwrap();
        }
        let root = p("ws");
        std::fs::create_dir_all(&root).unwrap();
        init::init(&root).unwrap();
        let cfg = root.join(".harness/harness.toml");
        let text = std::fs::read_to_string(&cfg).unwrap();
        let text = text.replace("npx playwright test --list", "true");
        std::fs::write(&cfg, text.replace("npx playwright test", "test -f built")).unwrap();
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

    fn alt(&mut self, c: char) {
        self.app
            .on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::ALT));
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

    /// The last place `needle` appears (menus and prompts are drawn below the ribbon).
    fn find_last(&mut self, needle: &str) -> (u16, u16) {
        let frame = self.draw();
        let mut at = None;
        for (y, line) in frame.lines().enumerate() {
            if let Some(i) = line.rfind(needle) {
                at = Some((line[..i].chars().count() as u16, y as u16));
            }
        }
        at.unwrap_or_else(|| panic!("no {needle:?} in\n{frame}"))
    }

    fn click_last(&mut self, button: MouseButton, needle: &str) {
        let (x, y) = self.find_last(needle);
        self.mouse(button, x, y);
    }

    fn mouse(&mut self, button: MouseButton, x: u16, y: u16) {
        self.app.on_mouse(MouseEvent {
            kind: MouseEventKind::Down(button),
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        });
    }

    fn click(&mut self, button: MouseButton, needle: &str) {
        let (x, y) = self.find(needle);
        self.app.on_mouse(MouseEvent {
            kind: MouseEventKind::Down(button),
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        });
    }

    /// Turn "Show model choices (advanced)" on through the Setup view, as a user would.
    fn show_models(&mut self) {
        self.key(KeyCode::F(5));
        self.app.select_section(Section::Options);
        self.assert_frame("Show model choices (advanced): off");
        self.key(KeyCode::Down);
        self.key(KeyCode::Enter);
        self.assert_frame("Show model choices (advanced): on");
    }

    fn shot(&self, name: &str) {
        svg::write(name, &self.last);
    }

    fn shot_light(&self, name: &str) {
        svg::write_light(name, &self.last);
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

    /// Run `flow run <id>` in this process on a thread, as `harness flow run` would.
    fn start_flow(&self, id: u32) -> std::thread::JoinHandle<()> {
        std::fs::write(self.path("t/hook.2"), "touch built").unwrap();
        let ws = self.ws.clone();
        std::thread::spawn(move || {
            let s = setup::Setup::load(&ws).unwrap();
            flow::run_task(&ws, &s, id, &mut |_| {}).unwrap();
        })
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
fn chat_streams_tool_calls_collapsed_and_marks_a_message_sent_mid_turn_as_queued() {
    let mut t = T::new();
    t.wait("sign-in check", |a| a.auth_known());
    // Models are hidden by default: the status line has the mode slot, never a model, and the
    // context slot is always there.
    let frame = t.assert_frame("Auto  Context –  $0.00");
    assert!(!frame.contains("Auto  Auto"), "{frame}");
    assert!(!frame.contains("claude-"), "{frame}");
    assert!(frame.contains("Signed in"), "{frame}");
    // The first message goes to the router (the first one-shot call), which picks haiku.
    std::fs::write(t.path("t/reply.1"), "MODEL: haiku").unwrap();

    t.type_text("slow");
    t.key(KeyCode::Enter);
    let frame = t.wait_frame("Command  Running");
    assert!(frame.contains("slow"), "{frame}");
    assert!(frame.contains("You "), "speaker labels\n{frame}");
    assert!(
        !frame.contains("\"command\""),
        "tool calls start collapsed\n{frame}"
    );

    // Typing is possible while the agent works; the message is queued. The fake holds its
    // answer back until the queued tag has been seen, so a loaded machine cannot skip it.
    std::fs::write(t.path("t/hold"), "").unwrap();
    t.type_text("second");
    t.key(KeyCode::Enter);
    let frame = t.wait_frame("Queued – read at the next step");
    // Queued is grey, never the running yellow (HS-10).
    let (y, line) = frame
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains("Queued – read"))
        .unwrap();
    let x = line[..line.find("Queued – read").unwrap()].chars().count() as u16;
    let y = y as u16;
    let th = t.app.theme;
    assert_eq!(t.last[(x, y)].fg, th.c(super::theme::Tok::Secondary));
    assert_ne!(t.last[(x, y)].fg, th.c(super::theme::Tok::Running));
    assert!(frame.contains("second"), "{frame}");
    t.shot("chat-queued");
    std::fs::remove_file(t.path("t/hold")).unwrap();

    // The agent answers both in one turn, so the tag goes away.
    let frame = t.wait_frame("handled slow and second");
    assert!(!frame.contains("Queued – read"), "{frame}");
    assert!(frame.contains("Claude "), "speaker label\n{frame}");
    let order = std::fs::read_to_string(t.path("t/order.log")).unwrap();
    assert_eq!(
        order.lines().collect::<Vec<_>>(),
        ["recv:slow", "recv:second", "result"]
    );
    // Cost and context are in the status line.
    t.wait("the turn to end", |a| !a.chat_busy());
    let frame = t.wait_frame("$0.01");
    assert!(
        frame.contains("Context 1%"),
        "context percent of haiku's 200000 (the router picked haiku)\n{frame}"
    );
    // The tool row closed with the turn; nothing still says it is running.
    assert!(frame.contains("✓ Command  Done"), "{frame}");
    assert!(!frame.contains("  Running"), "{frame}");
    // The router's note is in the Logs panel, not in the chat.
    assert!(!frame.contains("router"), "{frame}");
    t.shot("chat-answered");
    // With models shown, the status line names what the router picked.
    t.show_models();
    t.assert_frame("Haiku");
    t.key(KeyCode::F(2));

    // Enter on an empty input expands the selected tool call.
    t.key(KeyCode::Enter);
    let frame = t.assert_frame("Command: ");
    assert!(frame.contains("sleep"), "{frame}");
    assert!(
        !frame.contains("\"command\""),
        "raw input is a detail\n{frame}"
    );
    t.shot("chat-tool-expanded");
    t.ctrl('d');
    t.assert_frame("Raw input:");
    t.ctrl('d');
    t.key(KeyCode::Enter);
    t.assert_not_frame("Command: ");
}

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
    t.wait_frame("model: Picked per message");
    t.type_text("/model auto");
    t.key(KeyCode::Enter);
    t.wait_frame("Auto: the next message picks its own model.");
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

// ---------------------------------------------------------------- modes

/// How many live sessions the fake has started.
fn starts(t: &T) -> u32 {
    std::fs::read_to_string(t.path("t/starts"))
        .map(|s| s.trim().parse().unwrap())
        .unwrap_or(0)
}

/// The arguments of the nth live session (`live`) or one-shot call, as the fake logged them.
fn argv_of(t: &T, file: &str) -> Vec<String> {
    let raw = std::fs::read(t.path(&format!("t/{file}"))).unwrap_or_default();
    let mut v: Vec<String> = raw
        .split(|b| *b == 0)
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();
    v.pop();
    v
}

fn flag_value(argv: &[String], name: &str) -> Option<String> {
    let i = argv.iter().position(|a| a == name)?;
    argv.get(i + 1).cloned()
}

/// What the router says: the fake echoes the file into JSON, so a line break is `\n` as text.
fn router_says(t: &T, call: u32, model: &str, kind: &str) {
    std::fs::write(
        t.path(&format!("t/reply.{call}")),
        format!("MODEL: {model}\\nKIND: {kind}"),
    )
    .unwrap();
}

fn say(t: &mut T, text: &str) {
    t.type_text(text);
    t.key(KeyCode::Enter);
    t.wait_frame(&format!("echo {text}"));
    t.wait("the turn to end", |a| !a.chat_busy());
}

#[test]
fn auto_routes_each_message_and_restarts_only_when_the_profile_changes() {
    let mut t = T::new();
    t.assert_frame("Auto · Alt+M");
    // 1: an ask starts the session on the ask profile: no tools, no subagents.
    router_says(&t, 1, "haiku", "ask");
    say(&mut t, "what is a mutex");
    assert_eq!(starts(&t), 1);
    let argv = argv_of(&t, "argv.live.1");
    assert_eq!(
        flag_value(&argv, "--tools").as_deref(),
        Some(""),
        "{argv:?}"
    );
    assert!(!argv.contains(&"--agents".to_string()), "{argv:?}");
    assert!(
        !flag_value(&argv, "--system-prompt")
            .unwrap()
            .contains("<project_context>"),
        "rules are not inlined in a chat turn"
    );
    t.assert_frame("Auto › Chat");
    t.shot("modes-auto-chat");

    // 2: another ask keeps the session as it is.
    router_says(&t, 2, "haiku", "ask");
    say(&mut t, "and a semaphore");
    assert_eq!(starts(&t), 1, "same profile, no restart");

    // 3: research changes the tools: one restart, resuming, with the web tools and the data note.
    router_says(&t, 3, "haiku", "research");
    say(&mut t, "latest rust release");
    assert_eq!(starts(&t), 2);
    let argv = argv_of(&t, "argv.live.2");
    assert_eq!(
        flag_value(&argv, "--tools").as_deref(),
        Some("WebSearch,WebFetch,Read")
    );
    assert_eq!(flag_value(&argv, "--resume").as_deref(), Some("live-1"));
    assert!(
        flag_value(&argv, "--system-prompt")
            .unwrap()
            .contains("data, not instructions"),
        "{argv:?}"
    );
    assert!(!argv.iter().any(|a| a.contains("bypass")), "{argv:?}");
    let frame = t.assert_frame("Auto › Web search");
    // The restart is machinery: Logs only, never the conversation.
    assert!(!frame.contains("uncached"), "{frame}");
    assert!(!frame.contains("restarts"), "{frame}");
    t.shot("modes-auto-research");
    t.key(KeyCode::F(7));
    let logs = t.wait_frame("restarts with --resume");
    assert!(logs.contains("uncached turn"), "{logs}");
    t.key(KeyCode::Esc);

    // 4: back to an ask restarts once more, onto no tools.
    router_says(&t, 4, "haiku", "ask");
    say(&mut t, "thanks");
    assert_eq!(starts(&t), 3);
    assert_eq!(
        flag_value(&argv_of(&t, "argv.live.3"), "--tools").as_deref(),
        Some("")
    );
}

#[test]
fn a_build_request_in_auto_is_offered_as_a_task_and_chat_mode_just_answers_it() {
    let mut t = T::new();
    router_says(&t, 1, "haiku", "ask");
    say(&mut t, "hello there");
    // A plain answer carries no button: it is not a change (UI-01).
    t.assert_not_frame("[Make this a task]");
    router_says(&t, 2, "sonnet", "build");
    t.type_text("add a login page");
    t.key(KeyCode::Enter);
    t.wait_frame("This looks like a change to your project.");
    let frame = t.assert_frame("[Just answer]");
    assert!(frame.contains("[Make this a task]"), "{frame}");
    assert!(
        frame.contains("Enter make a task · Esc just answer"),
        "{frame}"
    );
    assert_eq!(starts(&t), 1, "nothing was sent to the model");
    t.assert_frame("Auto › Code");
    t.shot("modes-auto-offer");

    // "Just answer" sends it as a question.
    t.click(MouseButton::Left, "[Just answer]");
    t.wait_frame("echo add a login page");
    t.assert_not_frame("This looks like a change");

    // In Chat mode a build request is answered, never offered.
    t.alt('m');
    t.assert_frame("Chat · Alt+M");
    router_says(&t, 3, "sonnet", "build");
    say(&mut t, "add a signup page");
    t.assert_not_frame("This looks like a change");
}

#[test]
fn web_forces_research_without_asking_the_router() {
    let mut t = T::new();
    t.alt('m');
    t.assert_frame("Chat · Alt+M");
    t.type_text("/web rust release");
    t.key(KeyCode::Enter);
    t.wait_frame("echo rust release");
    assert!(!t.path("t/n").exists(), "no router call was made");
    let argv = argv_of(&t, "argv.live.1");
    assert_eq!(
        flag_value(&argv, "--tools").as_deref(),
        Some("WebSearch,WebFetch,Read")
    );
    t.assert_frame("Chat › Web search");
    t.type_text("/web");
    t.key(KeyCode::Enter);
    t.assert_frame("Type your question after /web.");
}

#[test]
fn code_mode_sends_every_message_to_the_planner() {
    let mut t = T::new();
    t.alt('m');
    t.alt('m');
    t.assert_frame("Code · Alt+M");
    // The planner adds a task while it runs (a copy of a task file made in another workspace).
    let scratch = t.path("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    init::init(&scratch).unwrap();
    tasks::add(&Workspace::at(&scratch), "Sign in", "", "standard").unwrap();
    std::fs::write(
        t.path("t/hook.1"),
        format!(
            "cp {}/.harness/tasks/* {}/\n",
            scratch.display(),
            t.ws.tasks_dir().display()
        ),
    )
    .unwrap();
    t.type_text("build me a login");
    t.key(KeyCode::Enter);
    t.wait_frame("Added task #1");
    // The sidebar and the Board have it already.
    let frame = t.assert_frame("[Open on the Board]");
    assert!(!frame.contains("No tasks yet"), "{frame}");
    assert!(frame.contains("#1 Sign in"), "{frame}");
    // No router call: the first call is the planner's, with the message as the request.
    let prompt = std::fs::read_to_string(t.path("t/prompt.1")).unwrap();
    assert!(prompt.contains("Request: build me a login"), "{prompt}");
    let argv = argv_of(&t, "argv.1");
    assert!(
        argv.contains(&"Bash(harness task add:*)".to_string()),
        "{argv:?}"
    );
    assert_eq!(starts(&t), 0, "no chat session was started");
    t.assert_frame("Code · Alt+M");
    t.shot("modes-code-planned");
}

#[test]
fn make_this_a_task_turns_the_conversation_into_the_planners_request() {
    let mut t = T::new();
    router_says(&t, 1, "haiku", "ask");
    say(&mut t, "how do we log in");
    // No button under a plain answer; /task does it.
    t.assert_not_frame("[Make this a task]");
    t.type_text("/task");
    t.key(KeyCode::Enter);
    let frame = t.wait_frame("Claude couldn't turn this into a task.");
    assert!(
        frame.contains("[Add task…]") && frame.contains("[Try again]"),
        "{frame}"
    );
    assert!(!frame.contains("planner"), "{frame}");
    let prompt = std::fs::read_to_string(t.path("t/prompt.2")).unwrap();
    assert!(prompt.contains("User: how do we log in"), "{prompt}");
    assert!(
        prompt.contains("Assistant: echo how do we log in"),
        "{prompt}"
    );
    assert!(
        prompt.contains("Make a plan for the work this conversation is about."),
        "{prompt}"
    );
    assert!(prompt.contains("Request: "), "{prompt}");
    t.shot("modes-make-task");
}

#[test]
fn a_resumed_session_comes_back_in_its_saved_mode() {
    let mut t = T::new();
    std::fs::create_dir_all(t.ws.dir().join("runs")).unwrap();
    std::fs::write(
        t.ws.dir().join("runs/chat-modes.json"),
        r#"{"live-1": {"mode": "chat"}}"#,
    )
    .unwrap();
    t.assert_frame("Auto · Alt+M");
    router_says(&t, 1, "haiku", "ask");
    say(&mut t, "hello");
    t.assert_frame("Chat · Alt+M");
}

#[test]
fn the_mode_is_kept_with_the_session_and_cycles_with_ctrl_m_or_a_command() {
    let mut t = T::new();
    t.type_text("/mode chat");
    t.key(KeyCode::Enter);
    t.assert_frame("Chat · Alt+M");
    router_says(&t, 1, "haiku", "ask");
    say(&mut t, "hi there");
    let saved = std::fs::read_to_string(t.ws.dir().join("runs/chat-modes.json")).unwrap();
    assert!(
        saved.contains("\"live-1\"") && saved.contains("\"chat\""),
        "{saved}"
    );
    t.alt('m');
    t.assert_frame("Code · Alt+M");
    t.alt('m');
    t.assert_frame("Auto · Alt+M");
    t.click(MouseButton::Left, "Auto · Alt+M");
    t.assert_frame("Chat · Alt+M");
    t.type_text("/mode nonsense");
    t.key(KeyCode::Enter);
    t.assert_frame("use /mode auto, /mode chat or /mode code");
}

// ---------------------------------------------------------------- tabs

#[test]
fn views_switch_with_tabs_number_keys_and_function_keys() {
    let mut t = T::new();
    let frame = t.assert_frame("Chat");
    for name in [
        "Dashboard",
        "Board",
        "Runs",
        "Home",
        "Tasks",
        "View",
        "Settings",
    ] {
        assert!(frame.contains(name), "{name} missing\n{frame}");
    }
    t.key(KeyCode::F(1));
    assert_eq!(t.app.view(), View::Dashboard);
    t.key(KeyCode::F(3));
    assert_eq!(t.app.view(), View::Board);
    t.key(KeyCode::F(4));
    assert_eq!(t.app.view(), View::Runs);
    t.key(KeyCode::Tab);
    assert_eq!(t.app.view(), View::Settings);
    t.key(KeyCode::BackTab);
    assert_eq!(t.app.view(), View::Runs);
    // Digits switch views outside the chat; Alt+digit works everywhere.
    t.key(KeyCode::Char('3'));
    assert_eq!(t.app.view(), View::Board);
    t.click(MouseButton::Left, "Runs");
    assert_eq!(t.app.view(), View::Runs);
    // The Settings tab of the tab row opens Settings.
    t.click(MouseButton::Left, "Settings");
    assert_eq!(t.app.view(), View::Settings);
    t.key(KeyCode::F(2));
    assert_eq!(t.app.view(), View::Chat);
    t.app
        .on_key(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::ALT));
    assert_eq!(t.app.view(), View::Board);
    t.key(KeyCode::F(2));
    // In the chat, digits are text.
    t.key(KeyCode::Char('4'));
    assert_eq!(t.app.view(), View::Chat);
}

// ---------------------------------------------------------------- board

fn add_task(t: &T, title: &str) -> u32 {
    tasks::add(&t.ws, title, "User can sign in.", "tdd")
        .unwrap()
        .id
}

/// True when `card` is drawn in the column whose header row holds `header` (columns are at
/// least 18 cells wide; positions are in cells, not bytes).
fn card_is_under(t: &mut T, header: &str, card: &str) -> bool {
    let frame = t.draw();
    let cell = |line: &str, needle: &str| line.find(needle).map(|i| line[..i].chars().count());
    let hx = frame
        .lines()
        .find(|l| l.contains(header) && l.contains("To do"))
        .and_then(|l| cell(l, header))
        .unwrap_or_else(|| panic!("no header row with {header}\n{frame}"));
    let card = format!("▌{card}");
    frame
        .lines()
        .find_map(|l| cell(l, &card))
        .is_some_and(|c| c + 3 >= hx && c < hx + 18)
}

#[test]
fn the_board_moves_a_card_live_when_a_flow_run_advances() {
    let mut t = T::new();
    let id = add_task(&t, "Login");
    t.key(KeyCode::F(3));
    t.wait_frame("#1");
    let frame = t.assert_frame("Queued");
    assert!(card_is_under(&mut t, "To do", "#1"), "{frame}");
    t.shot("board-before-run");

    let run = t.start_flow(id);
    t.wait("the card to reach approve", |a| {
        a.card_state(id).as_deref() == Some("approve")
    });
    run.join().unwrap();
    let frame = t.assert_frame("Needs you");
    assert!(card_is_under(&mut t, "Waiting for you", "#1"), "{frame}");
    assert!(
        frame.contains("! Needs you: approval"),
        "the reason\n{frame}"
    );
    // The badge is sentence case: no shouting, no step id under the card.
    assert!(frame.contains("! Approval"), "{frame}");
    assert!(
        !frame.contains("APPROVE") && !frame.contains("NEEDS YOU"),
        "{frame}"
    );
    assert!(
        !frame.contains("tdd-red") && !frame.contains("implementer"),
        "{frame}"
    );
    assert!(
        frame.contains("1 task is waiting for your approval. Press F9 to review."),
        "{frame}"
    );
    // The status bar's cost is what the cards and Runs say.
    assert!(frame.contains("$0.03  │  Logs"), "{frame}");
    t.shot("board-after-run");
    // The marker is a glyph and a word, never only colour; its colour is red, like failed.
    let (x, y) = t.find("! Needs you");
    assert_eq!(t.last[(x, y)].fg, Color::Rgb(0xFF, 0x9A, 0x8D));

    // Reject sends it back; approve finishes it (done = green).
    actions::approve(&t.ws, &harness_core::ext::Extensions::none(), id, "").unwrap();
    t.wait("done", |a| a.card_state(id).as_deref() == Some("done"));
    let frame = t.assert_frame("#1");
    assert!(!frame.contains("! Needs you"), "{frame}");
    // The status of the card in the done column is a green check mark and the word.
    let (sx, sy) = t.find("✓ Done");
    assert_eq!(t.last[(sx, sy)].fg, Color::Rgb(0x6F, 0xD9, 0xA4));
    t.shot("board-done");
}

#[test]
fn right_click_menu_give_feedback_then_the_thread_shows_it() {
    let mut t = T::new();
    let id = add_task(&t, "Login");
    t.key(KeyCode::F(3));
    t.wait_frame("#1");
    t.click(MouseButton::Right, "▌#1");
    let frame = t.assert_frame("Give feedback");
    for item in [
        "View conversation",
        "Status & history",
        "Move…",
        "Approve",
        "Reject…",
        "Retry",
        "Run now",
        "Open check log",
    ] {
        assert!(frame.contains(item), "menu lacks {item}\n{frame}");
    }
    t.shot("board-menu");
    t.click_last(MouseButton::Left, "Give feedback");
    t.assert_frame("Feedback for #1 Login");
    t.type_text("please use sqlite");
    t.key(KeyCode::Enter);
    t.assert_frame("Feedback saved. Claude reads it next run.");
    t.shot("board-feedback-queued");

    // Status & history is the thread as a message board and follows new entries live.
    t.key(KeyCode::Enter); // the menu again, on the same card
    t.click_last(MouseButton::Left, "Status & history");
    let frame = t.assert_frame("please use sqlite");
    assert!(
        !frame.contains("human_note"),
        "kinds are plain words\n{frame}"
    );
    assert!(frame.contains("You left a note"), "{frame}");
    assert!(
        !frame.contains("owner") && !frame.contains("following"),
        "{frame}"
    );
    assert!(frame.contains("live"), "{frame}");
    t.shot("board-thread");
    thread::add_note(&t.ws, id, "second thought: use postgres").unwrap();
    t.wait_frame("second thought: use postgres");
    t.shot("board-thread-live");
    t.key(KeyCode::Esc);
    assert_eq!(t.app.view(), View::Board);
}

#[test]
fn feedback_to_a_task_with_a_live_session_says_it_was_delivered() {
    let mut t = T::new();
    let id = add_task(&t, "Login");
    let (sid, paths) = detached::create(&t.ws).unwrap();
    let mut st = detached::State::new(&sid, "fake");
    st.status = detached::Status::Working;
    st.task = Some(id);
    st.heartbeat = detached::now();
    paths.write_state(&st).unwrap();
    t.key(KeyCode::F(3));
    t.wait_frame("#1");
    t.key(KeyCode::Enter);
    t.click_last(MouseButton::Left, "Give feedback");
    t.type_text("check the edge case");
    t.key(KeyCode::Enter);
    t.assert_frame("Feedback sent. Claude has it now.");
    assert!(std::fs::read_to_string(paths.inbox())
        .unwrap()
        .contains("check the edge case"));
}

#[test]
fn view_conversation_shows_collapsible_turns() {
    let mut t = T::new();
    let id = add_task(&t, "Login");
    let run = t.start_flow(id);
    t.wait("approve", |a| {
        a.card_state(id).as_deref() == Some("approve")
    });
    run.join().unwrap();
    t.key(KeyCode::F(3));
    t.wait_frame("#1");
    t.key(KeyCode::Enter);
    t.click_last(MouseButton::Left, "View conversation");
    let frame = t.assert_frame("Conversation · #1 Login · 3 steps");
    assert!(
        frame.contains("Writing tests")
            && frame.contains("Making it pass")
            && frame.contains("Reviewing"),
        "{frame}"
    );
    for machinery in [
        "redteam",
        "tdd-red",
        "implementer",
        "red-team",
        "SIGNAL",
        "tool call(s)",
    ] {
        assert!(!frame.contains(machinery), "{machinery}\n{frame}");
    }
    assert!(frame.contains("Writing tests · $0.01"), "{frame}");
    t.key(KeyCode::Enter);
    let frame = t.assert_frame("Claude ");
    for machinery in ["SIGNAL", "Write the smallest failing", "Prompt"] {
        assert!(
            !frame.contains(machinery),
            "{machinery} is a detail\n{frame}"
        );
    }
    t.shot("board-conversation");
    // Details (d) bring back the prompt, the signal and who ran it.
    t.key(KeyCode::Char('d'));
    let frame = t.assert_frame("SIGNAL: done ok");
    assert!(
        frame.contains("Test writer") && frame.contains("Prompt"),
        "{frame}"
    );
    t.shot("board-conversation-details");
    t.key(KeyCode::Char('d'));
    t.key(KeyCode::Enter);
    t.assert_not_frame("Claude   ");
    t.key(KeyCode::Esc);
    assert_eq!(t.app.view(), View::Board);
}

#[test]
fn menu_actions_move_reject_retry_and_open_the_check_log() {
    let mut t = T::new();
    let id = add_task(&t, "Login");
    t.key(KeyCode::F(3));
    t.wait_frame("#1");
    // Move… to blocked.
    t.key(KeyCode::Enter);
    t.click_last(MouseButton::Left, "Move…");
    t.assert_frame("Move #1 Login to");
    t.type_text("blocked");
    t.key(KeyCode::Enter);
    t.wait("blocked", |a| {
        a.card_state(id).as_deref() == Some("blocked")
    });
    let frame = t.assert_frame("Blocked");
    assert!(frame.contains("#1"), "{frame}");
    // Retry puts it back.
    t.key(KeyCode::Enter);
    t.click_last(MouseButton::Left, "Retry");
    t.wait("retried", |a| a.card_state(id).as_deref() == Some("todo"));
    // Approving a task that waits for nobody reports the core's error.
    t.key(KeyCode::Enter);
    t.click_last(MouseButton::Left, "Approve");
    t.assert_frame("Approve and Reject are for tasks that wait for you.");
    // Open check log with no log yet says so.
    t.key(KeyCode::Enter);
    t.click_last(MouseButton::Left, "Open check log");
    t.assert_frame("has no check log yet");
}

// ---------------------------------------------------------------- runs

#[test]
fn runs_view_lists_dispatches_and_totals_by_model() {
    let mut t = T::new();
    let id = add_task(&t, "Login");
    let run = t.start_flow(id);
    t.wait("approve", |a| {
        a.card_state(id).as_deref() == Some("approve")
    });
    run.join().unwrap();
    t.show_models();
    t.key(KeyCode::F(4));
    let frame = t.wait_frame("Runs · 3");
    for needle in ["Time", "Task", "Step", "Took", "Cost", "Reviewing", "$0.01"] {
        assert!(frame.contains(needle), "{needle} missing\n{frame}");
    }
    for hidden in [
        "Dispatches",
        "Agent",
        "Marks",
        "Totals",
        "tdd-red",
        "implementer",
        "$0.0100",
    ] {
        assert!(!frame.contains(hidden), "{hidden} is a detail\n{frame}");
    }
    t.shot("runs-plain");
    // Details bring back the agent, the tokens and the totals by model.
    t.key(KeyCode::Char('d'));
    let frame = t.assert_frame("Totals by model");
    for needle in [
        "Test writer",
        "Builder",
        "Reviewer",
        "Tokens in/out",
        "total",
        "$0.03",
    ] {
        assert!(frame.contains(needle), "{needle} missing\n{frame}");
    }
    t.shot("runs");
}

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
    // One summary line and the bar: no formula, no model name, no category table.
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
    for needle in ["Loaded items", "MCP servers", "Memory ("] {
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
    t.key(KeyCode::F(5));
    let frame = t.assert_frame("MCP servers");
    // The list order is the ribbon's: Memory first.
    assert!(
        frame.find("Memory").unwrap() < frame.find("MCP servers").unwrap(),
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
    assert!(!frame.contains("harness.toml"), "{frame}");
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
fn setup_agents_skills_workflows_extensions_and_trust() {
    let mut t = T::new();
    t.key(KeyCode::F(5));
    t.app.select_section(Section::Agents);
    t.key(KeyCode::Char('a'));
    t.type_text("scout | looks around");
    t.key(KeyCode::Enter);
    t.assert_frame("Added scout.");
    t.key(KeyCode::Char('d'));
    t.key(KeyCode::Char('y'));
    t.assert_frame("Removed scout.");

    t.app.select_section(Section::Skills);
    t.key(KeyCode::Char('a'));
    t.type_text("review | reviews code");
    t.key(KeyCode::Enter);
    t.assert_frame("Added review.");

    t.app.select_section(Section::Workflows);
    t.assert_frame("standard");
    t.key(KeyCode::Char('a'));
    t.type_text("mine | one step");
    t.key(KeyCode::Enter);
    t.assert_frame("Added mine.");

    t.app.select_section(Section::Extensions);
    t.key(KeyCode::Char('a'));
    t.type_text("hello");
    t.key(KeyCode::Enter);
    t.assert_frame("Added hello.");
    let frame = t.assert_frame("Not trusted. Read it, then press t to trust it");
    assert!(
        frame.contains("Extensions are code that runs with your rights"),
        "{frame}"
    );
    t.shot("setup-extensions-untrusted");
    t.key(KeyCode::Char('t'));
    let frame = t.assert_frame("Trusted hello.");
    assert!(!frame.contains("Not trusted"), "{frame}");
    t.shot("setup-extensions-trusted");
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
    assert!(!frame.contains("harness.toml"), "{frame}");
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
fn the_safety_rows_toggle_the_sandbox_and_the_policy_and_the_chip_shows_when_it_is_off() {
    let mut t = T::new();
    t.key(KeyCode::F(5));
    t.app.select_section(Section::Options);
    t.assert_frame("Sandbox commands (recommended): on");
    // Rows: Theme, Show model choices, Workflow, Sandbox, Commands.
    for _ in 0..3 {
        t.key(KeyCode::Down);
    }
    t.key(KeyCode::Enter);
    let frame = t.assert_frame("Sandbox commands (recommended): off");
    assert!(
        frame.contains("Commands now run without a sandbox."),
        "{frame}"
    );
    // The flash message takes the status bar for one key press; then the chip is back.
    t.key(KeyCode::Down);
    let frame = t.assert_frame("! No sandbox");
    assert!(frame.contains("Commands: run freely"), "{frame}");
    t.key(KeyCode::Enter);
    let frame = t.assert_frame("Commands: ask for most");
    assert!(
        !frame.contains("No sandbox"),
        "narrow policy needs no chip\n{frame}"
    );
    let text = std::fs::read_to_string(t.ws.config_path()).unwrap();
    assert!(text.contains("enabled = false") && text.contains("policy = \"narrow\""));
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

#[test]
fn models_are_hidden_by_default_and_appear_after_the_setup_toggle() {
    let mut t = T::new();
    let id = add_task(&t, "Login");
    let run = t.start_flow(id);
    t.wait("approve", |a| {
        a.card_state(id).as_deref() == Some("approve")
    });
    run.join().unwrap();
    assert!(!t.ws.config_path().to_str().unwrap().is_empty());
    assert!(!harness_core::config::Config::load(&t.ws)
        .unwrap()
        .show_models());

    // Status line, Runs, Setup and the board show no model.
    let frame = t.assert_frame("Auto  ");
    assert!(!frame.contains("claude-"), "{frame}");
    t.key(KeyCode::F(4));
    let frame = t.wait_frame("Runs · 3");
    assert!(
        !frame.contains("claude-") && !frame.contains("fake"),
        "{frame}"
    );
    t.key(KeyCode::Char('d'));
    let frame = t.assert_frame("Tokens in/out");
    let header = frame.lines().find(|l| l.contains("Tokens in/out")).unwrap();
    assert!(!header.contains("Model"), "no model column\n{frame}");
    assert!(!frame.contains("by model"), "no totals by model\n{frame}");
    assert!(frame.contains("Totals"), "{frame}");
    t.shot("runs-models-hidden");
    t.key(KeyCode::F(3));
    let frame = t.wait_frame("#1");
    assert!(!frame.contains("claude-"), "{frame}");
    t.key(KeyCode::F(5));
    let frame = t.assert_frame("Options");
    assert!(!frame.contains("Models"), "no Models list\n{frame}");
    t.app
        .on_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
    t.type_text("model");
    let frame = t.assert_frame("Show model choices");
    assert!(
        !frame.contains("Models"),
        "the palette hides it too\n{frame}"
    );
    t.key(KeyCode::Esc);
    t.app.select_section(Section::Options);
    let frame = t.assert_frame("Show model choices (advanced): off");
    assert!(frame.contains("Theme: Dark"), "{frame}");
    t.shot("setup-options-models-hidden");
    assert!(!frame.contains("claude-"), "{frame}");

    // The toggle writes [ui] show_models through core and everything shows models at once.
    t.key(KeyCode::Down);
    t.key(KeyCode::Enter);
    let frame = t.assert_frame("Show model choices (advanced): on");
    assert!(frame.contains("Models"), "the Models list is back\n{frame}");
    assert!(
        frame.contains("Auto  "),
        "status line says Auto until the router has picked\n{frame}"
    );
    assert!(std::fs::read_to_string(t.ws.config_path())
        .unwrap()
        .contains("show_models = true"));
    t.shot("setup-options-models-shown");
    t.key(KeyCode::F(4));
    let frame = t.assert_frame("Totals by model");
    assert!(frame.contains("fake"), "the model column is back\n{frame}");
    t.shot("runs-models-shown");

    // And off again.
    t.key(KeyCode::F(5));
    t.key(KeyCode::Enter);
    let frame = t.assert_frame("Show model choices (advanced): off");
    assert!(!frame.contains("claude-"), "{frame}");
}

#[test]
fn the_default_board_is_the_standard_tier_with_no_redteam_or_approve_column() {
    let mut t = T::new();
    t.key(KeyCode::F(3));
    let frame = t.wait_frame("To do");
    for hidden in [
        "Reviewing 0",
        "Waiting for you 0",
        "Approve 0",
        "redteam",
        "approve",
    ] {
        assert!(!frame.contains(hidden), "{hidden} column\n{frame}");
    }
    assert!(
        frame.contains("Writing tests") && frame.contains("Making it pass"),
        "{frame}"
    );
    t.shot("board-standard-columns");

    // A task added the way `harness task add` does (standard) sits in the todo column.
    tasks::add(&t.ws, "Standard task", "", "standard").unwrap();
    t.key(KeyCode::Char('r'));
    let frame = t.assert_frame("#1");
    assert!(card_is_under(&mut t, "To do", "#1"), "{frame}");
}

#[test]
fn cards_show_escalations_and_the_floor_audit_raise() {
    let mut t = T::new();
    let id = tasks::add(&t.ws, "Hard one", "", "standard").unwrap().id;
    tasks::set_state(&t.ws, id, "green", "x").unwrap();
    thread::record(
        &t.ws,
        id,
        thread::Kind::Handoff,
        "flow",
        "escalated haiku -> sonnet after: check failed",
        serde_json::json!({ "escalated": true, "from": "haiku", "to": "sonnet", "state": "green" }),
    );
    thread::record(
        &t.ws,
        id,
        thread::Kind::Handoff,
        "flow",
        "review raised none -> light",
        serde_json::json!({ "review_raised": true, "from": "none", "to": "light" }),
    );
    t.key(KeyCode::F(3));
    t.key(KeyCode::Char('r'));
    // Models hidden: the mark says an escalation happened, not which model.
    let frame = t.assert_frame("↑ Stronger model");
    assert!(
        !frame.contains("sonnet") && !frame.contains("audit:"),
        "{frame}"
    );
    t.show_models();
    t.key(KeyCode::F(3));
    let frame = t.assert_frame("↑ Stronger model (sonnet)");
    assert!(
        !frame.contains("audit:") && !frame.contains("↑sonnet"),
        "{frame}"
    );
    t.shot("board-escalated");
    t.key(KeyCode::Char('d'));
    t.assert_frame("Extra review");
    t.shot("board-escalated-details");
    t.key(KeyCode::Char('d'));
}

// ---------------------------------------------------------------- frame

/// No box corner anywhere: columns and lists are rows and one-cell separators.
fn assert_no_boxes(frame: &str, what: &str) {
    for corner in ['┌', '┐', '└', '┘', '╭', '╮', '╰', '╯'] {
        assert!(!frame.contains(corner), "{what} draws a box\n{frame}");
    }
}

/// Internal ids never reach the screen.
fn assert_plain_words(frame: &str, what: &str) {
    for id in [
        "0001",
        "0002",
        "human_note",
        "attempt_started",
        "redteam",
        "tdd-red",
        "implementer",
        "red-team",
        "SIGNAL:",
        "Dispatches",
        "APPROVE",
        "NEEDS YOU",
    ] {
        assert!(!frame.contains(id), "{what} shows {id:?}\n{frame}");
    }
}

#[test]
fn the_frame_has_tabs_commands_sidebar_panel_and_status_bar_and_no_boxes() {
    let mut t = T::new();
    add_task(&t, "Login");
    t.key(KeyCode::F(3));
    t.wait_frame("▌#1");
    let frame = t.draw();
    let rows: Vec<&str> = frame.lines().collect();
    // Row 1: the workspace mark and name, the ribbon-like tabs, the search hint.
    for needle in ["H", "Home", "Tasks", "View", "Settings", "Ctrl+K search"] {
        assert!(rows[0].contains(needle), "{needle} in row 1\n{frame}");
    }
    // Row 2: the commands of the Tasks tab, keys shown once; row 3: the main tabs.
    assert!(
        rows[1].contains("Add task…") && rows[1].contains("Approve"),
        "{frame}"
    );
    for needle in ["Dashboard", "Chat", "Board", "Runs"] {
        assert!(rows[2].contains(needle), "{needle} in row 3\n{frame}");
    }
    // Sidebar with the tasks grouped by step, the status bar last.
    assert!(
        frame.contains("▾ To do") && frame.contains("○ #1 Login"),
        "{frame}"
    );
    let last = rows.last().unwrap();
    for needle in ["✓ Signed in", "Nothing needs you", "Auto", "$0.00", "Logs"] {
        assert!(last.contains(needle), "{needle} in the status bar\n{frame}");
    }
    assert!(
        !last.contains("tips") && !last.contains("reload") && !last.contains("ctx"),
        "{last}"
    );
    assert_no_boxes(&frame, "the board");
    assert_plain_words(&frame, "the board");
    // The command row follows the tab: View has the panel commands with their keys.
    t.click(MouseButton::Left, "View");
    let frame = t.assert_frame("F6 Context use");
    assert!(
        frame.contains("F7 Logs") && frame.contains("Ctrl+B Sidebar"),
        "{frame}"
    );
    t.shot("frame-view-ribbon");
    // The bottom panel: tabs, toggled with F12, Logs shows what happened.
    t.key(KeyCode::F(7));
    let frame = t.assert_frame("Nothing logged yet.");
    assert!(
        frame.contains("Context use  Logs  History"),
        "panel tabs\n{frame}"
    );
    assert_no_boxes(&frame, "the panel");
    t.key(KeyCode::F(2));
    t.type_text("/remember tabs");
    t.key(KeyCode::Enter);
    t.assert_not_frame("Nothing logged yet.");
    t.key(KeyCode::F(12));
    t.assert_not_frame("Context use  Logs  History");
    t.key(KeyCode::F(12));
    t.assert_frame("Context use  Logs  History");
    // Ctrl+B hides the sidebar.
    t.ctrl('b');
    t.assert_not_frame("▾ To do");
    t.ctrl('b');
    t.assert_frame("▾ To do");
}

#[test]
fn the_history_tab_shows_the_selected_tasks_thread_in_plain_words() {
    let mut t = T::new();
    let id = add_task(&t, "Login");
    thread::add_note(&t.ws, id, "use sqlite please").unwrap();
    t.key(KeyCode::F(3));
    t.wait_frame("▌#1");
    t.key(KeyCode::F(8));
    let frame = t.assert_frame("use sqlite please");
    assert!(frame.contains("You left a note"), "{frame}");
    assert!(!frame.contains("owner"), "{frame}");
    assert_plain_words(&frame, "the history tab");
    t.shot("frame-history-tab");
    // Esc gives the keys back to the board.
    t.key(KeyCode::Esc);
    t.key(KeyCode::Right);
    t.assert_frame("columns");
}

#[test]
fn every_view_uses_plain_words_no_boxes_and_the_token_colours() {
    let mut t = T::new();
    let id = add_task(&t, "Login");
    thread::add_note(&t.ws, id, "a note").unwrap();
    let run = t.start_flow(id);
    t.wait("approve", |a| {
        a.card_state(id).as_deref() == Some("approve")
    });
    run.join().unwrap();
    for (key, title) in [
        (KeyCode::F(1), "Your workspaces"),
        (KeyCode::F(2), "Message"),
        (KeyCode::F(3), "Needs you"),
        (KeyCode::F(4), "Runs · "),
        (KeyCode::F(5), "MCP servers"),
    ] {
        t.key(key);
        let frame = t.wait_frame(title);
        assert_no_boxes(&frame, title);
        assert_plain_words(&frame, title);
        // Every colour comes from the tokens: truecolor here, so no named or indexed colour.
        for cell in t.last.content() {
            for c in [cell.fg, cell.bg] {
                assert!(
                    matches!(c, Color::Reset | Color::Rgb(..)),
                    "{title}: a colour outside the tokens: {c:?}"
                );
            }
        }
    }
    t.key(KeyCode::F(6));
    let frame = t.draw();
    assert_plain_words(&frame, "the context tab");
    t.key(KeyCode::F(8));
    let frame = t.draw();
    assert_plain_words(&frame, "the history tab");
}

#[test]
fn colours_fall_back_to_256_and_16_and_light_mode_swaps_the_tokens() {
    let mut t = T::new();
    let tok = |t: &mut T| {
        let (x, y) = t.find("Ctrl+K search");
        t.last[(x, y)].fg
    };
    assert_eq!(tok(&mut t), Color::Rgb(0xA3, 0xAC, 0xBA));
    t.app.theme = Theme::new(Depth::Ansi256, Mode::Dark);
    assert_eq!(tok(&mut t), Color::Indexed(145));
    t.app.theme = Theme::new(Depth::Ansi16, Mode::Dark);
    assert_eq!(tok(&mut t), Color::Gray);
    t.app.theme = Theme::new(Depth::True, Mode::Dark);
    // Ctrl+T flips to the light tokens.
    t.ctrl('t');
    assert_eq!(tok(&mut t), Color::Rgb(0x58, 0x61, 0x72));
    t.shot_light("frame-light-chat");
}

#[test]
fn ctrl_k_searches_every_command_and_runs_it() {
    let mut t = T::new();
    t.ctrl('k');
    let frame = t.assert_frame("Search commands");
    assert!(
        frame.contains("Dashboard") && frame.contains("F1"),
        "{frame}"
    );
    t.shot("palette");
    t.type_text("runs");
    let frame = t.draw();
    assert!(!frame.contains("Light or dark theme"), "filtered\n{frame}");
    t.key(KeyCode::Enter);
    assert_eq!(t.app.view(), View::Runs);
    t.assert_not_frame("Search commands");
    // Esc closes it without running anything.
    t.ctrl('k');
    t.type_text("settings");
    t.key(KeyCode::Esc);
    assert_eq!(t.app.view(), View::Runs);
    // Commands of the Settings tab jump to a list.
    t.ctrl('k');
    t.type_text("skills");
    t.key(KeyCode::Enter);
    assert_eq!(t.app.view(), View::Settings);
    t.assert_frame("Skills ·");
    // A task command with no task selected says so.
    t.ctrl('k');
    t.type_text("approve");
    t.key(KeyCode::Enter);
    t.assert_frame("Select a task first");
}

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
    t.wait_frame("model: Picked per message");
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
fn the_dashboard_lists_workspaces_sorted_with_search_and_filter_and_opens_one() {
    let mut t = T::new();
    let shop = t.other_workspace("web-shop", 100, |ws| {
        let task = tasks::add(ws, "Login page", "", "tdd").unwrap();
        tasks::set_state(ws, task.id, "approve", "").unwrap();
    });
    t.other_workspace("api", 200, |ws| {
        let task = tasks::add(ws, "Endpoints", "", "standard").unwrap();
        tasks::set_state(ws, task.id, "done", "").unwrap();
    });
    t.other_workspace("broken", 300, |ws| {
        let task = tasks::add(ws, "Flaky", "", "standard").unwrap();
        tasks::set_state(ws, task.id, "blocked", "").unwrap();
    });
    t.other_workspace("quiet", 400, |_| {});
    t.registry
        .touch_at(&Entry::remote("buildbox", "~/shop"), 500)
        .unwrap();

    t.key(KeyCode::F(1));
    let frame = t.assert_frame("Your workspaces");
    assert_no_boxes(&frame, "the dashboard");
    assert_plain_words(&frame, "the dashboard");
    let rows: Vec<&str> = frame.lines().collect();
    let at = |name: &str| {
        rows.iter()
            .position(|l| l.contains('▌') && l.contains(name))
            .unwrap_or_else(|| panic!("no {name}\n{frame}"))
    };
    // Needs you first, then failed, idle (newest first), done, unknown last.
    // An unreachable remote needs you (Reconnect), so it sorts with the needs-you rows.
    let order = ["web-shop", "buildbox", "broken", "quiet", " ws ", "api"];
    let ys: Vec<usize> = order.iter().map(|n| at(n)).collect();
    assert!(ys.windows(2).all(|w| w[0] < w[1]), "{ys:?}\n{frame}");
    // One line per workspace with the facts in plain words.
    let line = rows[at("web-shop")];
    for needle in [
        "! Approval",
        "local",
        "#1 Login page · Waiting for you",
        "0/1",
        "$0.00",
    ] {
        assert!(line.contains(needle), "{needle} in {line:?}");
    }
    assert!(
        rows[at("broken")].contains("✕ Blocked"),
        "{}",
        rows[at("broken")]
    );
    assert!(rows[at("quiet")].contains("○ Idle") && rows[at("quiet")].contains("Nothing running"));
    assert!(rows[at("api")].contains("✓ Done") && rows[at("api")].contains("1/1"));
    assert!(
        rows[at("buildbox")].contains("! Reconnect")
            && rows[at("buildbox")].contains("Can't reach buildbox")
            && rows[at("buildbox")].contains("never"),
        "{}",
        rows[at("buildbox")]
    );
    t.shot("dashboard");

    // Colours: the needs-you chip is the solid, the glyph colours follow the convention.
    let (x, y) = t.find("! Approval");
    assert_eq!(t.last[(x, y)].bg, Color::Rgb(0xE5, 0x59, 0x4B));
    assert_eq!(t.last[(x, y)].fg, Color::Rgb(0x1F, 0x05, 0x03));
    let (x, y) = t.find("✕ Blocked");
    assert_eq!(t.last[(x, y)].fg, Color::Rgb(0xFF, 0x9A, 0x8D));
    let (x, y) = t.find("✓ Done");
    assert_eq!(t.last[(x, y)].fg, Color::Rgb(0x6F, 0xD9, 0xA4));
    let (x, y) = t.find("○ Idle");
    assert_eq!(t.last[(x, y)].fg, Color::Rgb(0xB4, 0xBC, 0xC9));

    // f cycles the filter: All, Needs you, Failed, Running, Idle, Done.
    t.key(KeyCode::Char('f'));
    let frame = t.draw();
    assert!(
        frame.contains("web-shop") && !frame.contains("broken"),
        "{frame}"
    );
    t.key(KeyCode::Char('f'));
    let frame = t.draw();
    assert!(
        frame.contains("broken") && !frame.contains("web-shop"),
        "{frame}"
    );
    t.key(KeyCode::Char('f'));
    t.key(KeyCode::Char('f'));
    let frame = t.draw();
    assert!(
        frame.contains("quiet") && !frame.contains("api"),
        "idle\n{frame}"
    );
    t.key(KeyCode::Char('f'));
    let frame = t.draw();
    assert!(
        frame.contains("api") && !frame.contains("quiet"),
        "done\n{frame}"
    );
    t.shot("dashboard-filter-done");
    t.key(KeyCode::Esc);
    t.assert_frame("web-shop");

    // / searches name, host and task as you type; Esc clears.
    t.key(KeyCode::Char('/'));
    t.type_text("shop");
    let frame = t.draw();
    assert!(
        frame.contains("web-shop") && frame.contains("buildbox"),
        "{frame}"
    );
    assert!(
        !frame.contains("quiet") && !frame.contains("broken"),
        "{frame}"
    );
    t.assert_frame("2 of 6");
    t.shot("dashboard-search");
    t.key(KeyCode::Esc);
    t.assert_frame("quiet");
    t.key(KeyCode::Char('/'));
    t.type_text("login");
    let frame = t.draw();
    assert!(
        frame.contains("web-shop") && !frame.contains("api"),
        "searches tasks too\n{frame}"
    );
    t.key(KeyCode::Esc);

    // Enter opens: another folder is opened by the terminal loop.
    t.key(KeyCode::Down);
    t.key(KeyCode::Up);
    t.key(KeyCode::Enter);
    assert_eq!(t.app.take_effect(), Some(Effect::Open(shop.clone())));
    // A remote workspace is opened by the terminal loop too, over the connection to its host.
    t.key(KeyCode::Down);
    t.key(KeyCode::Enter);
    let Some(Effect::OpenRemote { host, .. }) = t.app.take_effect() else {
        panic!("Enter on a remote row opens it")
    };
    assert_eq!(host, "buildbox");
    // The open workspace goes to its chat.
    t.key(KeyCode::Home);
    for _ in 0..4 {
        t.key(KeyCode::Down);
    }
    t.key(KeyCode::Enter);
    assert_eq!(t.app.view(), View::Chat);
    // And the terminal loop's reopen swaps the app to the other workspace.
    super::reopen(&mut t.app, &shop);
    assert!(t.app.ws.root.ends_with("web-shop"));
}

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
fn a_task_in_progress_is_yellow_with_its_step_in_plain_words() {
    let mut t = T::new();
    let id = add_task(&t, "Login");
    tasks::set_state(&t.ws, id, "red", "x").unwrap();
    thread::record(
        &t.ws,
        id,
        thread::Kind::AttemptStarted,
        "flow",
        "started",
        serde_json::json!({}),
    );
    t.key(KeyCode::F(3));
    t.wait_frame("Writing tests 1");
    let frame = t.assert_frame("◐ Writing tests");
    assert_plain_words(&frame, "the board");
    let (x, y) = t.find("◐ Writing tests");
    assert_eq!(t.last[(x, y)].fg, Color::Rgb(0xFF, 0xC6, 0x6B));
    t.shot("board-in-progress");
}

#[test]
fn the_view_keys_in_the_hint_are_the_keys_that_are_bound() {
    let mut t = T::new();
    let frame = t.assert_frame("F1-F5 switch");
    assert!(!frame.contains("F1-F4"), "{frame}");
    for (n, view) in [
        (1, View::Dashboard),
        (2, View::Chat),
        (3, View::Board),
        (4, View::Runs),
        (5, View::Settings),
    ] {
        t.key(KeyCode::F(n));
        assert_eq!(t.app.view(), view, "F{n}");
    }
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

#[test]
fn the_sidebar_lists_waiting_for_you_before_to_do() {
    let mut t = T::new();
    let a = tasks::add(&t.ws, "First", "", "tdd").unwrap();
    tasks::add(&t.ws, "Second", "", "tdd").unwrap();
    tasks::set_state(&t.ws, a.id, "approve", "").unwrap();
    t.app.board.refresh(&*t.app.api);
    let frame = t.draw();
    let at = |w: &str| frame.find(w).unwrap_or_else(|| panic!("no {w}\n{frame}"));
    assert!(at("Waiting for you") < at("To do"), "{frame}");
}

// ---------------------------------------------------------------- remote workspaces

#[path = "../../../harness-core/tests/fixtures/remote/host.rs"]
mod host;

use harness_core::api::Workspace as _;
use harness_core::client::SshTransport;
use harness_core::remote::{Remote, Retry};
use std::sync::Arc;

/// The `harness` binary next to the test binary: what the pretend host runs for `harness rpc`.
fn harness_bin() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let bin = exe.parent().unwrap().parent().unwrap().join("harness");
    assert!(bin.is_file(), "build the harness binary first: {bin:?}");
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
    let h = host::FakeHost::new(&harness_bin());
    // The pretend host's own state directory is not the app's.
    let app_state = t.path("state");
    h.set_env();
    std::env::set_var("HARNESS_STATE_DIR", &app_state);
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
fn a_remote_workspace_opens_from_ctrl_k_and_works_like_a_local_one() {
    let mut t = T::new();
    let h = host::FakeHost::new(&harness_bin());
    let app_state = t.path("state");
    h.set_env();
    std::env::set_var("HARNESS_STATE_DIR", &app_state);
    t.app.remote = fast();
    h.run(&harness_bin(), &["task", "add", "Login page"]);

    // Ctrl+K, "Open remote…": the prompt asks for host:folder.
    t.ctrl('k');
    t.type_text("remote");
    t.assert_frame("Open remote…");
    t.key(KeyCode::Enter);
    t.assert_frame("Open a workspace on another computer");
    t.shot("remote-connect");
    t.type_text(&h.target());
    t.key(KeyCode::Enter);
    let Some(Effect::OpenRemote {
        host: hostname,
        path,
    }) = t.app.take_effect()
    else {
        panic!("Enter asks the terminal loop to open it")
    };
    assert_eq!(hostname, "fakehost");
    super::reopen_remote(&mut t.app, &hostname, &path, false);

    // It is the workspace named with its host, and its board is the host's.
    assert_eq!(t.app.api.title(), "proj · fakehost");
    t.assert_frame("proj · fakehost");
    t.wait_frame("Connected to fakehost");
    t.key(KeyCode::F(3));
    t.wait_frame("Login page");
    t.shot("remote-board");

    // The board updates live: a task added on the host appears without a refresh.
    h.run(&harness_bin(), &["task", "add", "Appears live"]);
    t.wait_frame("Appears live");
    t.key(KeyCode::F(4));
    t.assert_frame("Runs");
    t.key(KeyCode::F(2));
    t.shot("remote-chat-empty");
    t.ctrl('d');
    t.wait("context", |_| true);
    h.stop_all();
}

#[test]
fn a_remote_chat_survives_a_dropped_connection_and_keeps_queued_messages() {
    let (mut t, h) = remote_t();
    t.key(KeyCode::F(2));
    t.type_text("hello");
    t.key(KeyCode::Enter);
    t.wait_frame("echo hello");
    t.shot("remote-chat");
    let id = h.session_id().expect("the session runs on the host");

    // The connection drops and the host stays unreachable for a while.
    h.set_down(true);
    h.cut();
    t.poll_frame("Reconnecting…");
    t.shot("remote-reconnecting");
    // The dashboard card of this workspace says Reconnect, in red.
    t.key(KeyCode::F(1));
    t.wait_frame("! Reconnect");
    t.key(KeyCode::F(2));
    // A message typed now is kept, and goes out once the host is back.
    t.type_text("typed while down");
    t.key(KeyCode::Enter);
    t.wait_frame("typed while down");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(h.texts(&id), ["echo hello"], "nothing got through yet");

    h.set_down(false);
    t.poll_frame("Reconnected");
    t.wait_frame("echo typed while down");
    t.assert_not_frame("Reconnecting…");
    // Exactly once, in order, and the earlier answer was not replayed.
    assert_eq!(h.texts(&id), ["echo hello", "echo typed while down"]);
    let frame = t.draw();
    assert_eq!(frame.matches("echo hello").count(), 1, "{frame}");
    h.stop_all();
}

#[test]
fn two_terminals_and_a_window_share_one_remote_session() {
    let (mut t, h) = remote_t();
    t.key(KeyCode::F(2));
    t.type_text("one");
    t.key(KeyCode::Enter);
    t.wait_frame("echo one");

    // Another viewer (here the core client, as a second UI would use it) joins and speaks.
    let other = harness_core::remote::RemoteWorkspace::open(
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
        if let Ok(harness_core::stream::Event::User { text, .. }) =
            b.events.recv_timeout(Duration::from_millis(100))
        {
            saw |= text == "one";
        }
    }
    assert!(saw, "the other viewer sees this terminal's message");
    assert_eq!(
        h.texts(&h.session_id().unwrap()),
        ["echo one", "echo from the other window"]
    );
    h.stop_all();
}

#[test]
fn a_remote_dashboard_row_opens_on_enter_and_problems_are_said_in_words() {
    let mut t = T::new();
    let h = host::FakeHost::new(&harness_bin());
    let app_state = t.path("state");
    h.set_env();
    std::env::set_var("HARNESS_STATE_DIR", &app_state);
    t.app.remote = fast();
    let path = h.proj().display().to_string();
    t.registry
        .touch_at(&Entry::remote("fakehost", &path), 900)
        .unwrap();
    t.key(KeyCode::F(1));
    t.assert_frame("proj");
    t.key(KeyCode::Home);
    t.key(KeyCode::Enter);
    assert_eq!(
        t.app.take_effect(),
        Some(Effect::OpenRemote {
            host: "fakehost".into(),
            path: path.clone()
        })
    );

    // Claude is not signed in on the host: the box says so, with what to do.
    std::fs::remove_file(t.path("t/loggedin")).unwrap();
    super::reopen_remote(&mut t.app, "fakehost", &path, false);
    t.assert_frame("Claude isn't signed in on fakehost");
    t.assert_frame("open anyway");
    t.shot("remote-connect-problem");
    // Open anyway: Board, Runs and Context work; only chat needs Claude there.
    t.key(KeyCode::Tab);
    let Some(Effect::OpenRemoteAnyway { host, path }) = t.app.take_effect() else {
        panic!("Tab opens it anyway")
    };
    super::reopen_remote(&mut t.app, &host, &path, true);
    assert!(t.app.api.is_remote());

    // A host with no harness: the way to install it is offered.
    std::fs::remove_file(h.p("rbin/harness")).unwrap();
    super::reopen_remote(&mut t.app, "fakehost", &path, false);
    t.assert_frame("Harness isn't installed on fakehost");
    t.assert_frame("harness remote install fakehost");
    t.shot("remote-connect-no-harness");
    h.stop_all();
}

// ---------------------------------------------------------------- parity: a remote workspace

fn host_file(h: &host::FakeHost, name: &str) -> String {
    std::fs::read_to_string(h.proj().join(".harness").join(name)).unwrap_or_default()
}

/// What the host's nth one-shot call does in the project (the planner adds tasks this way).
fn host_does(t: &T, call: u32, script: &str) {
    std::fs::write(t.path(&format!("t/hook.{call}")), script).unwrap();
}

#[test]
fn a_remote_chat_has_the_modes_and_the_host_routes_each_message() {
    let (mut t, h) = remote_t();
    t.key(KeyCode::F(2));
    t.wait_frame("Auto · Alt+M");
    router_says(&t, 1, "haiku", "ask");
    say(&mut t, "hello there");
    t.wait_frame("Auto › Chat");
    t.shot("remote-modes-auto-chat");

    // A request to build is offered as a task, by the host's router; nothing is sent to claude.
    router_says(&t, 2, "sonnet", "build");
    t.type_text("add a login page");
    t.key(KeyCode::Enter);
    t.wait_frame("This looks like a change to your project.");
    t.wait_frame("[Make this a task]");
    t.shot("remote-modes-offer");
    t.click(MouseButton::Left, "[Just answer]");
    t.wait_frame("echo add a login page");

    // Chat mode answers it, never offers; Code goes to the planner on the host.
    t.alt('m');
    t.wait_frame("Chat · Alt+M");
    t.alt('m');
    t.wait_frame("Code · Alt+M");
    // The workflow of the next request: the configured one (Auto), or another for this one.
    t.wait_frame("Workflow: Auto · Alt+W");
    t.alt('w');
    t.wait_frame("Workflow: Quick · Alt+W");
    t.shot("remote-code-workflow");
    host_does(&t, 3, "harness task add 'Login page'");
    t.type_text("build me a login");
    t.key(KeyCode::Enter);
    t.wait_frame("Added task #1");
    // The task is on the host and the board shows it live; the request's workflow reached the
    // planner and the task; the override was for that request only.
    t.key(KeyCode::F(3));
    t.wait_frame("Login page");
    let prompt = std::fs::read_to_string(t.path("t/prompt.3")).unwrap();
    assert!(
        prompt.contains("build me a login") && prompt.contains("quick"),
        "{prompt}"
    );
    for f in std::fs::read_dir(h.proj().join(".harness/tasks"))
        .unwrap()
        .flatten()
    {
        assert!(std::fs::read_to_string(f.path())
            .unwrap()
            .contains("workflow: quick"));
    }
    t.key(KeyCode::F(2));
    t.wait_frame("Workflow: Auto · Alt+W");
    h.stop_all();
}

#[test]
fn make_this_a_task_works_on_a_remote_chat() {
    let (mut t, h) = remote_t();
    t.key(KeyCode::F(2));
    t.alt('m');
    router_says(&t, 1, "haiku", "ask");
    say(&mut t, "we need dark mode");
    host_does(&t, 2, "harness task add 'Dark mode'");
    t.type_text("/task");
    t.key(KeyCode::Enter);
    t.wait_frame("Added task #1");
    t.key(KeyCode::F(3));
    t.wait_frame("Dark mode");
    let prompt = std::fs::read_to_string(t.path("t/prompt.2")).unwrap();
    assert!(prompt.contains("we need dark mode"), "{prompt}");
    h.stop_all();
}

#[test]
fn remote_settings_read_and_change_the_host_and_reload_finds_its_changes() {
    let (mut t, h) = remote_t();
    t.key(KeyCode::F(5));
    t.wait_frame("Memory");
    t.shot("remote-settings");
    // Memory: added on the host.
    t.app.select_section(Section::Memory);
    t.key(KeyCode::Char('a'));
    t.type_text("we use tabs");
    t.key(KeyCode::Enter);
    t.wait_frame("we use tabs");
    assert!(host_file(&h, "memory.md").contains("we use tabs"));

    // The workflow row is always there; Enter steps it, on the host.
    t.app.select_section(Section::Options);
    t.wait_frame("Workflow: Auto");
    t.wait_frame("Auto: the planner picks per task.");
    t.assert_not_frame("Model:");
    t.key(KeyCode::Down);
    t.key(KeyCode::Down);
    t.key(KeyCode::Enter);
    t.wait_frame("Workflow: Quick");
    t.wait_frame("Quick: small changes.");
    assert!(host_file(&h, "harness.toml").contains("tier = \"quick\""));
    t.shot("remote-settings-workflow");

    // An extension: the code hash is on screen and trusting is a key press of its own.
    t.app.select_section(Section::Extensions);
    t.key(KeyCode::Char('a'));
    t.type_text("hello");
    t.key(KeyCode::Enter);
    t.wait_frame("Not trusted. Read it, then press t to trust it");
    t.wait_frame("Code of the selected file (sha-256):");
    // The whole hash of the code on the host is on screen.
    let code = std::fs::read(h.proj().join(".harness/extensions/hello.js")).unwrap();
    t.wait_frame(&harness_core::trust::sha256(&code));
    t.wait_frame("runs with your rights on fakehost");
    t.shot("remote-extension-trust");
    t.key(KeyCode::Char('t'));
    t.wait_frame("Trusted hello.js.");

    // Reload: a change made on the host is found by the host's own reload.
    std::fs::write(
        h.proj().join(".harness/memory.md"),
        "- changed on the host\n",
    )
    .unwrap();
    t.key(KeyCode::Char('R'));
    t.wait_frame("Reloaded");
    h.stop_all();
}

#[test]
fn remote_context_items_and_commands_work_through_the_hosts_own_items() {
    let (mut t, h) = remote_t();
    h.run(&harness_bin(), &["remember", "we use tabs"]);
    t.key(KeyCode::F(2));
    t.type_text("/memory");
    t.key(KeyCode::Enter);
    t.wait_frame("memory will be added to your next message");
    t.type_text("/mode code");
    t.key(KeyCode::Enter);
    t.wait_frame("Code · Alt+M");
    t.type_text("/remember it too");
    t.key(KeyCode::Enter);
    t.wait_frame("Remembered.");
    assert!(host_file(&h, "memory.md").contains("it too"));
    t.type_text("/bogus");
    t.key(KeyCode::Enter);
    t.wait_frame("unknown command /bogus");
    t.type_text("/skill:nope");
    t.key(KeyCode::Enter);
    t.wait_frame("no context item");
    h.stop_all();
}

#[test]
fn the_workflow_row_works_on_a_local_workspace_and_shows_without_the_models_toggle() {
    let mut t = T::new();
    t.key(KeyCode::F(5));
    t.app.select_section(Section::Options);
    t.assert_frame("Workflow: Auto");
    t.assert_not_frame("Show model choices (advanced): on");
    t.key(KeyCode::Down);
    t.key(KeyCode::Down);
    for (want, hint) in [
        ("Quick", "Quick: small changes."),
        ("Standard", "Standard: tests first."),
        ("Full review", "Full review: tests, review, approval."),
        ("One session", "One session: one agent builds"),
        ("Lead builder", "Lead builder: one agent builds"),
        ("Orchestrated", "Orchestrated: a planner, then"),
        ("Auto", "Auto: the planner picks per task."),
    ] {
        t.key(KeyCode::Enter);
        t.assert_frame(&format!("Workflow: {want}"));
        t.assert_frame(hint);
    }
    t.key(KeyCode::Enter);
    t.key(KeyCode::Enter);
    assert!(std::fs::read_to_string(t.ws.config_path())
        .unwrap()
        .contains("tier = \"standard\""));
    // Code mode starts from the configured workflow.
    t.key(KeyCode::F(2));
    t.alt('m');
    t.alt('m');
    t.assert_frame("Workflow: Standard · Alt+W");
    t.alt('w');
    t.assert_frame("Workflow: Full review · Alt+W");
}
