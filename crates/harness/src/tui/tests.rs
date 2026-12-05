//! End-to-end tests: the real `App` driven with key and mouse events, a fake `claude`, a temp
//! workspace, and assertions on rendered frames (ratatui's `TestBackend`). Each asserted frame is
//! also written as an SVG to `target/tui-shots/` (see `svg.rs`).
//!
//! Nothing here sleeps: tests block on the app's own message channel until the state they wait
//! for has arrived.

use super::app::{App, Effect, Section, View};
use super::svg;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use harness_core::workspace::Workspace;
use harness_core::{actions, detached, flow, init, setup, tasks, thread};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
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
    _guard: MutexGuard<'static, ()>,
}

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
        let app = App::new(ws.clone()).unwrap();
        T {
            app,
            term: Terminal::new(TestBackend::new(110, 32)).unwrap(),
            last: Buffer::empty(ratatui::layout::Rect::new(0, 0, 110, 32)),
            dir,
            ws,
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
        self.key(KeyCode::Enter);
        self.assert_frame("Show model choices (advanced): on");
    }

    fn shot(&self, name: &str) {
        svg::write(name, &self.last);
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
    // Models are hidden by default: the status line says only "auto".
    let frame = t.assert_frame("model auto");
    assert!(!frame.contains("claude-"), "{frame}");
    assert!(frame.contains("signed in"), "{frame}");
    // The first message goes to the router (the first one-shot call), which picks haiku.
    std::fs::write(t.path("t/reply.1"), "MODEL: haiku").unwrap();

    t.type_text("slow");
    t.key(KeyCode::Enter);
    let frame = t.wait_frame("Bash");
    assert!(frame.contains("slow"), "{frame}");
    assert!(
        !frame.contains("\"command\""),
        "tool calls start collapsed\n{frame}"
    );

    // Typing is possible while the agent works; the message is queued.
    t.type_text("second");
    t.key(KeyCode::Enter);
    let frame = t.assert_frame("[queued]");
    assert!(frame.contains("second"), "{frame}");
    t.shot("chat-queued");

    // The agent answers both in one turn, so the tag goes away.
    let frame = t.wait_frame("handled slow and second");
    assert!(!frame.contains("[queued]"), "{frame}");
    let order = std::fs::read_to_string(t.path("t/order.log")).unwrap();
    assert_eq!(
        order.lines().collect::<Vec<_>>(),
        ["recv:slow", "recv:second", "result"]
    );
    // Cost and context are in the status line.
    t.wait("the turn to end", |a| !a.chat_busy());
    let frame = t.assert_frame("$0.01");
    assert!(
        frame.contains("ctx 1.0%"),
        "context percent of haiku's 200000 (the router picked haiku)\n{frame}"
    );
    t.shot("chat-answered");
    // With models shown, the status line names what the router picked.
    t.show_models();
    t.assert_frame("claude-haiku-9-1");
    t.key(KeyCode::F(1));

    // Enter on an empty input expands the selected tool call.
    t.key(KeyCode::Enter);
    let frame = t.assert_frame("\"command\"");
    assert!(frame.contains("sleep"), "{frame}");
    t.shot("chat-tool-expanded");
    t.key(KeyCode::Enter);
    t.assert_not_frame("\"command\"");
}

#[test]
fn esc_never_interrupts_and_ctrl_c_asks_first() {
    let mut t = T::new();
    t.type_text("slow");
    t.key(KeyCode::Enter);
    t.wait_frame("Bash");
    t.key(KeyCode::Esc);
    assert!(t.app.chat_busy(), "Esc must not interrupt");
    t.assert_not_frame("[interrupted]");

    t.ctrl('c');
    t.assert_frame("Interrupt the running turn? (y/n)");
    t.shot("chat-confirm-interrupt");
    t.key(KeyCode::Char('n'));
    t.assert_not_frame("Interrupt the running turn?");
    assert!(t.app.chat_busy());

    t.ctrl('c');
    t.key(KeyCode::Char('y'));
    t.assert_frame("[interrupted]");
}

#[test]
fn slash_commands_remember_model_reload_and_unknown() {
    let mut t = T::new();
    t.type_text("/remember the build uses cargo");
    t.key(KeyCode::Enter);
    t.assert_frame("remembered");
    assert!(std::fs::read_to_string(t.ws.memory_path())
        .unwrap()
        .contains("the build uses cargo"));
    t.type_text("/model");
    t.key(KeyCode::Enter);
    t.assert_frame("model: auto");
    t.type_text("/model auto");
    t.key(KeyCode::Enter);
    t.assert_frame("the router picks the model for your next message");
    t.type_text("/reload");
    t.key(KeyCode::Enter);
    t.assert_frame("reloaded memory");
    t.type_text("/nonsense");
    t.key(KeyCode::Enter);
    t.assert_frame("unknown command /nonsense");
    t.type_text("/skill:nothing");
    t.key(KeyCode::Enter);
    t.assert_frame("error:");
}

// ---------------------------------------------------------------- tabs

#[test]
fn views_switch_with_tabs_number_keys_and_function_keys() {
    let mut t = T::new();
    let frame = t.assert_frame("Chat");
    for name in ["Board", "Runs", "Context", "Setup"] {
        assert!(frame.contains(name), "{frame}");
    }
    t.key(KeyCode::F(2));
    assert_eq!(t.app.view(), View::Board);
    t.key(KeyCode::F(3));
    assert_eq!(t.app.view(), View::Runs);
    t.key(KeyCode::Tab);
    assert_eq!(t.app.view(), View::Context);
    t.key(KeyCode::BackTab);
    assert_eq!(t.app.view(), View::Runs);
    t.click(MouseButton::Left, "Setup");
    assert_eq!(t.app.view(), View::Setup);
    t.key(KeyCode::F(1));
    assert_eq!(t.app.view(), View::Chat);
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
        .find(|l| l.contains(header) && l.contains("todo"))
        .and_then(|l| cell(l, header))
        .unwrap_or_else(|| panic!("no header row with {header}\n{frame}"));
    frame
        .lines()
        .find_map(|l| cell(l, card))
        .is_some_and(|c| c + 3 >= hx && c < hx + 18)
}

#[test]
fn the_board_moves_a_card_live_when_a_flow_run_advances() {
    let mut t = T::new();
    let id = add_task(&t, "Login");
    t.key(KeyCode::F(2));
    t.wait_frame("0001");
    let frame = t.assert_frame("queued");
    assert!(card_is_under(&mut t, "todo", "0001"), "{frame}");
    t.shot("board-before-run");

    let run = t.start_flow(id);
    t.wait("the card to reach approve", |a| {
        a.card_state(id).as_deref() == Some("approve")
    });
    run.join().unwrap();
    let frame = t.assert_frame("waiting for you");
    assert!(card_is_under(&mut t, "approve", "0001"), "{frame}");
    assert!(
        frame.contains("in progress"),
        "waiting for a human counts as in progress\n{frame}"
    );
    t.shot("board-after-run");
    // Colour follows the convention, and the status word is shown as well.
    let (x, y) = t.find("in progress");
    assert_eq!(t.last[(x, y)].fg, ratatui::style::Color::Yellow);

    // Reject sends it back; approve finishes it (done = green).
    actions::approve(&t.ws, &harness_core::ext::Extensions::none(), id, "").unwrap();
    t.wait("done", |a| a.card_state(id).as_deref() == Some("done"));
    let frame = t.assert_frame("0001");
    assert!(!frame.contains("waiting for you"), "{frame}");
    // The status word of the card in the done column is green.
    let (sx, sy) = t.find_status("done");
    assert_eq!(t.last[(sx, sy)].fg, ratatui::style::Color::Green);
    t.shot("board-done");
}

impl T {
    /// Position of the status word `word` on a card (not the column header, which is the first
    /// row it appears on).
    fn find_status(&mut self, word: &str) -> (u16, u16) {
        let frame = self.draw();
        for (y, line) in frame.lines().enumerate().skip(2) {
            if let Some(i) = line.find(word) {
                return (line[..i].chars().count() as u16, y as u16);
            }
        }
        panic!("no card status {word:?} in\n{frame}");
    }
}

#[test]
fn right_click_menu_give_feedback_then_the_thread_shows_it() {
    let mut t = T::new();
    let id = add_task(&t, "Login");
    t.key(KeyCode::F(2));
    t.wait_frame("0001");
    t.click(MouseButton::Right, "0001");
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
    t.click(MouseButton::Left, "Give feedback");
    t.assert_frame("Feedback for task 0001");
    t.type_text("please use sqlite");
    t.key(KeyCode::Enter);
    t.assert_frame("feedback queued for the next run");
    t.shot("board-feedback-queued");

    // Status & history is the thread as a message board and follows new entries live.
    t.key(KeyCode::Enter); // the menu again, on the same card
    t.click(MouseButton::Left, "Status & history");
    let frame = t.assert_frame("please use sqlite");
    assert!(frame.contains("owner"), "{frame}");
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
    t.key(KeyCode::F(2));
    t.wait_frame("0001");
    t.key(KeyCode::Enter);
    t.click(MouseButton::Left, "Give feedback");
    t.type_text("check the edge case");
    t.key(KeyCode::Enter);
    let frame = t.assert_frame("delivered to live session");
    assert!(frame.contains(&sid), "{frame}");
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
    t.key(KeyCode::F(2));
    t.wait_frame("0001");
    t.key(KeyCode::Enter);
    t.click(MouseButton::Left, "View conversation");
    let frame = t.assert_frame("Conversation of task 0001");
    assert!(
        frame.contains("red") && frame.contains("green") && frame.contains("redteam"),
        "{frame}"
    );
    assert!(
        !frame.contains("SIGNAL: done ok"),
        "turns start collapsed\n{frame}"
    );
    t.key(KeyCode::Enter);
    t.assert_frame("SIGNAL: done ok");
    t.shot("board-conversation");
    t.key(KeyCode::Enter);
    t.assert_not_frame("SIGNAL: done ok");
    t.key(KeyCode::Esc);
    assert_eq!(t.app.view(), View::Board);
}

#[test]
fn menu_actions_move_reject_retry_and_open_the_check_log() {
    let mut t = T::new();
    let id = add_task(&t, "Login");
    t.key(KeyCode::F(2));
    t.wait_frame("0001");
    // Move… to blocked.
    t.key(KeyCode::Enter);
    t.click(MouseButton::Left, "Move…");
    t.assert_frame("Move task 0001 to");
    t.type_text("blocked");
    t.key(KeyCode::Enter);
    t.wait("blocked", |a| {
        a.card_state(id).as_deref() == Some("blocked")
    });
    let frame = t.assert_frame("blocked");
    assert!(frame.contains("0001"), "{frame}");
    // Retry puts it back.
    t.key(KeyCode::Enter);
    t.click(MouseButton::Left, "Retry");
    t.wait("retried", |a| a.card_state(id).as_deref() == Some("todo"));
    // Approving a task that waits for nobody reports the core's error.
    t.key(KeyCode::Enter);
    t.click(MouseButton::Left, "Approve");
    t.assert_frame("error:");
    // Open check log with no log yet says so.
    t.key(KeyCode::Enter);
    t.click(MouseButton::Left, "Open check log");
    t.assert_frame("no check log");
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
    t.key(KeyCode::F(3));
    let frame = t.wait_frame("tdd-red");
    for needle in [
        "implementer",
        "red-team",
        "redteam",
        "Totals by model",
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
    t.key(KeyCode::F(4));
    let frame = t.wait_frame("6000 / 200000");
    for needle in [
        "3.0%",
        "Auto-compact",
        "Messages",
        "≈2001",
        "Free space",
        "194000",
        "last compaction: none",
        "Loaded items",
        "MCP servers",
        "Memory",
    ] {
        assert!(frame.contains(needle), "{needle} missing\n{frame}");
    }
    t.shot("context");
    // The lists are collapsed; Enter expands the selected one.
    t.key(KeyCode::Enter);
    t.assert_frame("[-]");
    t.shot("context-expanded");
}

#[test]
fn context_view_says_why_there_are_no_numbers() {
    let mut t = T::new();
    t.key(KeyCode::F(4));
    t.wait_frame("no sessions yet");
}

// ---------------------------------------------------------------- setup

#[test]
fn setup_adds_and_removes_mcp_servers_agents_skills_and_workflows() {
    let mut t = T::new();
    t.key(KeyCode::F(5));
    t.assert_frame("MCP servers");
    t.key(KeyCode::Char('a'));
    t.type_text("fs echo hello");
    t.key(KeyCode::Enter);
    t.assert_frame("added fs");
    assert!(std::fs::read_to_string(t.ws.mcp_path())
        .unwrap()
        .contains("\"fs\""));
    t.shot("setup-mcp");
    t.key(KeyCode::Char('d'));
    t.assert_frame("Remove fs? (y/n)");
    t.key(KeyCode::Char('y'));
    t.assert_frame("removed fs");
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
    t.assert_frame("added scout");
    t.key(KeyCode::Char('d'));
    t.key(KeyCode::Char('y'));
    t.assert_frame("removed scout");

    t.app.select_section(Section::Skills);
    t.key(KeyCode::Char('a'));
    t.type_text("review | reviews code");
    t.key(KeyCode::Enter);
    t.assert_frame("added review");

    t.app.select_section(Section::Workflows);
    t.assert_frame("standard");
    t.key(KeyCode::Char('a'));
    t.type_text("mine | one step");
    t.key(KeyCode::Enter);
    t.assert_frame("added mine");

    t.app.select_section(Section::Extensions);
    t.key(KeyCode::Char('a'));
    t.type_text("hello");
    t.key(KeyCode::Enter);
    t.assert_frame("added hello");
    t.assert_frame("untrusted");
    t.shot("setup-extensions-untrusted");
    t.key(KeyCode::Char('t'));
    let frame = t.assert_frame("trusted hello");
    assert!(!frame.contains("untrusted"), "{frame}");
    t.shot("setup-extensions-trusted");
}

#[test]
fn setup_models_pin_unpin_memory_and_reload_all() {
    let mut t = T::new();
    t.show_models();
    t.app.select_section(Section::Models);
    let frame = t.assert_frame("claude-sonnet-9-1");
    assert!(frame.contains("latest"), "{frame}");
    t.key(KeyCode::Down); // haiku is cheaper, so it is listed first
    t.key(KeyCode::Char('p'));
    t.assert_frame("pinned sonnet to claude-sonnet-9-1");
    assert!(std::fs::read_to_string(t.ws.config_path())
        .unwrap()
        .contains("model = \"claude-sonnet-9-1\""));
    t.shot("setup-models-pinned");
    t.key(KeyCode::Char('u'));
    t.assert_frame("unpinned");
    t.app.select_section(Section::Memory);
    t.key(KeyCode::Char('a'));
    t.type_text("tabs not spaces");
    t.key(KeyCode::Enter);
    t.assert_frame("tabs not spaces");
    t.key(KeyCode::Char('R'));
    t.assert_frame("reloaded");
}

// ---------------------------------------------------------------- status line

#[test]
fn the_status_line_shows_the_reload_indicator_when_files_change() {
    let mut t = T::new();
    t.assert_frame("reload: ok");
    std::fs::write(t.ws.memory_path(), "- a new fact\n").unwrap();
    t.wait_frame("reload pending: memory");
    t.type_text("/reload");
    t.key(KeyCode::Enter);
    t.wait_frame("reload: ok");
}

// ---------------------------------------------------------------- sign-in

#[test]
fn not_signed_in_shows_a_prompt_and_s_runs_the_login_then_checks_again() {
    let mut t = T::build(false);
    t.wait("sign-in check", |a| a.auth_known());
    let frame = t.assert_frame("Not signed in to Claude. Press S to sign in.");
    assert!(frame.contains("NOT signed in"), "{frame}");
    t.shot("signin-prompt");
    // The prompt is on every view.
    t.key(KeyCode::F(2));
    t.assert_frame("Not signed in to Claude. Press S to sign in.");

    t.key(KeyCode::Char('S'));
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
    t.assert_not_frame("Press S to sign in");
    let frame = t.assert_frame("signed in");
    assert!(!frame.contains("NOT signed in"), "{frame}");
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
    let frame = t.assert_frame("model auto");
    assert!(!frame.contains("claude-"), "{frame}");
    t.key(KeyCode::F(3));
    let frame = t.wait_frame("tdd-red");
    assert!(
        !frame.contains("claude-") && !frame.contains("fake"),
        "{frame}"
    );
    let header = frame.lines().find(|l| l.contains("tokens in/out")).unwrap();
    assert!(!header.contains("model"), "no model column\n{frame}");
    assert!(!frame.contains("by model"), "no totals by model\n{frame}");
    assert!(frame.contains("Totals"), "{frame}");
    t.shot("runs-models-hidden");
    t.key(KeyCode::F(2));
    let frame = t.wait_frame("0001");
    assert!(!frame.contains("claude-"), "{frame}");
    t.key(KeyCode::F(5));
    let frame = t.assert_frame("Options");
    assert!(!frame.contains("Models"), "no Models list\n{frame}");
    t.app.select_section(Section::Options);
    let frame = t.assert_frame("Show model choices (advanced): off");
    t.shot("setup-options-models-hidden");
    assert!(!frame.contains("claude-"), "{frame}");

    // The toggle writes [ui] show_models through core and everything shows models at once.
    t.key(KeyCode::Enter);
    let frame = t.assert_frame("Show model choices (advanced): on");
    assert!(frame.contains("Models"), "the Models list is back\n{frame}");
    assert!(
        frame.contains("auto (router picks)"),
        "status line says the router has not picked yet\n{frame}"
    );
    assert!(std::fs::read_to_string(t.ws.config_path())
        .unwrap()
        .contains("show_models = true"));
    t.shot("setup-options-models-shown");
    t.key(KeyCode::F(3));
    let frame = t.assert_frame("model");
    assert!(frame.contains("Totals by model"), "{frame}");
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
    t.key(KeyCode::F(2));
    let frame = t.wait_frame("todo");
    for hidden in ["redteam", "approve"] {
        assert!(!frame.contains(hidden), "{hidden} column\n{frame}");
    }
    assert!(frame.contains("red") && frame.contains("green"), "{frame}");
    t.shot("board-standard-columns");

    // A task added the way `harness task add` does (standard) sits in the todo column.
    tasks::add(&t.ws, "Standard task", "", "standard").unwrap();
    t.key(KeyCode::Char('r'));
    let frame = t.assert_frame("0001");
    assert!(card_is_under(&mut t, "todo", "0001"), "{frame}");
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
    t.key(KeyCode::F(2));
    t.key(KeyCode::Char('r'));
    // Models hidden: the mark says an escalation happened, not which model.
    let frame = t.assert_frame("↑ escalated");
    assert!(frame.contains("audit:light"), "{frame}");
    assert!(!frame.contains("↑sonnet"), "{frame}");
    t.show_models();
    t.key(KeyCode::F(2));
    let frame = t.assert_frame("↑sonnet");
    assert!(frame.contains("audit:light"), "{frame}");
    t.shot("board-escalated");
}
