//! Shared helpers for the end-to-end tests: a fake `claude`, a temp workspace, an App under
//! egui_kittest, screenshots. Tests share process-wide environment variables (the fake's
//! location), so each one holds `serial()` for its whole run.
#![allow(dead_code)]

use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use prism_egui::{App, AppConfig};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub const FAKE: &str = r##"#!/bin/bash
D="$PRISM_TEST_DIR"
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
if [ "$1" = "auth" ]; then
  case "$2" in
    status)
      if [ -f "$D/signed-in" ]; then echo '{"loggedIn":true,"authMethod":"claude.ai"}'; exit 0; fi
      echo '{"loggedIn":false}'; exit 1;;
    login)
      echo "login" >> "$D/login.log"
      echo "Opening browser to sign in…"
      if [ ! -f "$D/no-url" ]; then echo "https://claude.example/oauth/authorize?code_challenge=abc123"; fi
      printf 'Paste code here if prompted > '
      IFS= read -r code
      echo "$code" > "$D/code.received"
      touch "$D/signed-in"
      exit 0;;
  esac
  exit 2
fi
case " $* " in
  *" --input-format "*) ;;
  *)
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
        exit 0;;
    esac
    total=$(cat "$D/overhead" 2>/dev/null || echo 9000)
    text=ok
    if [ "$prompt" != ok ]; then
      # A router or planner call: logged, answered from reply.N, and side effects from hook.N.
      n=$(( $(cat "$D/n" 2>/dev/null || echo 0) + 1 )); echo $n > "$D/n"
      printf '%s' "$prompt" > "$D/prompt.$n"; printf '%s\0' "$@" > "$D/argv.$n"
      [ -f "$D/hook.$n" ] && sh "$D/hook.$n"
      text=$(cat "$D/reply.$n" 2>/dev/null || echo ok)
    fi
    echo '{"type":"system","subtype":"init","session_id":"probe","model":"claude-haiku-9-1","tools":["Read"],"mcp_servers":[]}'
    echo '{"type":"assistant","message":{"content":[{"type":"text","text":"'"$text"'"}],"usage":{"input_tokens":3,"cache_read_input_tokens":0,"cache_creation_input_tokens":'$((total-3))',"output_tokens":4}}}'
    echo '{"type":"result","session_id":"probe","is_error":false,"total_cost_usd":0.001,"num_turns":1,"duration_ms":1,"usage":{"input_tokens":3,"cache_read_input_tokens":0,"cache_creation_input_tokens":'$((total-3))',"output_tokens":4},"result":"ok"}'
    exit 0;;
esac
n=$(( $(cat "$D/starts" 2>/dev/null || echo 0) + 1 )); echo $n > "$D/starts"
printf '%s\0' "$@" > "$D/argv.live.$n"
while [ -f "$D/hold.$n" ]; do sleep 0.01; done
sid="live-$n"; inited=0; turns=0
content() { printf '%s' "$1" | sed 's|.*</cwd>\\n\\n|"content":"|;s/.*"content":"\([^"]*\)".*/\1/;s/\\n\\nMode: .*//;s/^The person undid[^\\]*\\n\\n//'; }
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$D/live-input"
  text=$(content "$line")
  echo "recv:$text" >> "$D/order.log"
  if [ $inited = 0 ]; then
    echo '{"type":"system","subtype":"init","session_id":"'$sid'","model":"claude-haiku-9-1","tools":[],"mcp_servers":[]}'
    inited=1
  fi
  if [ -f "$D/fail-next" ]; then
    rm "$D/fail-next"
    echo '{"type":"result","session_id":"'$sid'","is_error":true,"num_turns":1,"duration_ms":1,"usage":{},"result":"offline"}'
    continue
  fi
  if [ "$text" = stream ]; then
    # A piece of the answer first (asked for with --include-partial-messages), the rest once
    # the test has looked (it creates "$D/go-on").
    echo '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Half an answer"}}}'
    while [ ! -f "$D/go-on" ]; do sleep 0.05; done
    reply="Half an answer, and the rest."
  elif [ "$text" = slow ]; then
    echo '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}],"usage":{"input_tokens":2000,"output_tokens":5}}}'
    echo '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"file-a file-b"}]}}'
    if IFS= read -r -t 20 more; then
      more=$(content "$more"); echo "recv:$more" >> "$D/order.log"
      # A gate (a FIFO the test writes to) keeps the turn open until the test has looked.
      if [ -p "$D/gate" ]; then read -r _ < "$D/gate"; fi
      reply="handled slow and $more"
    else
      reply="handled slow"
    fi
  elif [ "$text" = think ]; then
    # Thinking in pieces, then the whole block.
    echo '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Weighing the "}}}'
    echo '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"two options."}}}'
    echo '{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"Weighing the two options."}],"usage":{}}}'
    reply="thought it over"
  elif [ -f "$D/run.$text" ]; then
    # Two edits to one file. The script writes the final bytes.
    echo '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"e1","name":"Edit","input":{"file_path":"a.txt","old_string":"before","new_string":"middle"}},{"type":"tool_use","id":"e2","name":"Edit","input":{"file_path":"a.txt","old_string":"middle","new_string":"after"}}],"usage":{}}}'
    bash "$D/run.$text"
    echo '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"e1","content":"ok"},{"type":"tool_result","tool_use_id":"e2","content":"ok"}]}}'
    reply="edited it"
  else
    reply="echo $text"
  fi
  cr=$(cat "$D/tokens" 2>/dev/null || echo 0)
  echo '{"type":"assistant","message":{"content":[{"type":"text","text":"'"$reply"'"}],"usage":{"input_tokens":2000,"cache_read_input_tokens":'$cr',"output_tokens":5}}}'
  turns=$((turns+1))
  echo '{"type":"result","session_id":"'$sid'","is_error":false,"num_turns":1,"duration_ms":1,"total_cost_usd":0.0'$turns',"usage":{"input_tokens":2000,"output_tokens":5},"result":"x"}'
done
"##;

pub const CATALOGUE: &str = r#"{
 "anthropic": {"models": {
  "claude-haiku-9-1": {"name": "Haiku 9.1", "release_date": "2026-10-01", "limit": {"context": 200000, "output": 8000},
     "cost": {"input": 1.0, "output": 5.0, "cache_read": 0.1, "cache_write": 1.25}},
  "claude-sonnet-9-1": {"name": "Sonnet 9.1", "release_date": "2026-10-02", "limit": {"context": 1000000, "output": 64000},
     "cost": {"input": 3.0, "output": 15.0, "cache_read": 0.3, "cache_write": 3.75}}}}
}"#;

static LOCK: Mutex<()> = Mutex::new(());

/// Opened URLs and opened paths, as the App's injected openers saw them.
#[derive(Default)]
pub struct Seen {
    pub urls: Mutex<Vec<String>>,
    pub paths: Mutex<Vec<PathBuf>>,
}

pub struct Env {
    _guard: MutexGuard<'static, ()>,
    pub dir: tempfile::TempDir,
    pub seen: Arc<Seen>,
    /// What the folder picker returns.
    pub pick: Arc<Mutex<Option<PathBuf>>>,
}

/// Stop every process whose working directory is under `dir`: the detached chat holders a
/// test started outlive it by design, so the test stops them itself (panics included, as
/// this runs from `Drop`).
pub fn stop_holders_under(dir: &Path) {
    for _ in 0..3 {
        let mut found = false;
        if let Ok(rd) = std::fs::read_dir("/proc") {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if !name.bytes().all(|b| b.is_ascii_digit())
                    || name == std::process::id().to_string()
                {
                    continue;
                }
                if let Ok(cwd) = std::fs::read_link(e.path().join("cwd")) {
                    if cwd.starts_with(dir) {
                        found = true;
                        let _ = std::process::Command::new("kill")
                            .args(["-KILL", &name])
                            .status();
                    }
                }
            }
        }
        if !found {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        stop_holders_under(self.dir.path());
    }
}

pub fn serial() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

impl Env {
    pub fn new() -> Self {
        let guard = serial();
        let dir = tempfile::tempdir().unwrap();
        let p = |n: &str| dir.path().join(n);
        for d in ["t", "ws", "config", "cache", "trust"] {
            std::fs::create_dir_all(p(d)).unwrap();
        }
        let script = p("fake-claude");
        std::fs::write(&script, FAKE).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(p("catalogue.json"), CATALOGUE).unwrap();
        std::env::set_var("PRISM_NO_TMUX", "1");
        std::env::set_var("PRISM_CLAUDE_BIN", &script);
        std::env::set_var("PRISM_TEST_DIR", p("t"));
        std::env::set_var("PRISM_TRUST_DIR", p("trust"));
        // Nothing a test opens reaches the user's own list of projects.
        std::fs::create_dir_all(p("state")).unwrap();
        std::env::set_var("PRISM_STATE_DIR", p("state"));
        std::env::set_var("XDG_CACHE_HOME", p("cache"));
        std::env::set_var("PRISM_CLAUDE_VERSIONS", p("versions"));
        std::env::set_var(
            "PRISM_CATALOGUE_URL",
            format!("file://{}", p("catalogue.json").display()),
        );
        // One fingerprint for the fake's version, so no probe runs behind the tests' backs.
        let fp = p("cache/prism");
        std::fs::create_dir_all(&fp).unwrap();
        std::fs::write(
            fp.join("cli-fingerprints.jsonl"),
            "{\"label\":\"Claude Code\",\"cli_version\":\"9.9.9\",\"model\":\"seed\",\"input_total\":1,\"ts\":\"t\"}\n",
        )
        .unwrap();
        // Animations off: kittest frames do not advance the clock, so a sliding card would
        // be caught mid-slide in every shot.
        std::fs::write(p("config/settings.json"), "{\"reduced_motion\": true}").unwrap();
        Self {
            _guard: guard,
            dir,
            seen: Arc::new(Seen::default()),
            pick: Arc::new(Mutex::new(None)),
        }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    pub fn ws_root(&self) -> PathBuf {
        self.path("ws")
    }

    pub fn ws(&self) -> prism_core::workspace::Workspace {
        prism_core::workspace::Workspace::at(self.ws_root())
    }

    pub fn init_workspace(&self) {
        prism_core::init::init(&self.ws_root()).unwrap();
        // The topic judge is a real Haiku call; the tests keep to the rules.
        let cfg = self.ws_root().join(".prism/prism.toml");
        let text = std::fs::read_to_string(&cfg).unwrap();
        // Auto's router is asked only by the tests about it (`router_on`).
        let text = text
            .replace("judge = \"auto\"", "judge = \"off\"")
            .replace("router = \"auto\"", "router = \"off\"");
        std::fs::write(&cfg, text).unwrap();
    }

    /// Turn Auto's router back on (the fake answers the traits of the size in `t/size`).
    pub fn router_on(&self) {
        let cfg = self.ws_root().join(".prism/prism.toml");
        let text = std::fs::read_to_string(&cfg).unwrap();
        std::fs::write(&cfg, text.replace("router = \"off\"", "router = \"auto\"")).unwrap();
    }

    pub fn sign_in(&self) {
        std::fs::write(self.path("t/signed-in"), "").unwrap();
    }

    pub fn t(&self, name: &str) -> String {
        std::fs::read_to_string(self.path("t").join(name)).unwrap_or_default()
    }

    pub fn config(&self, open_workspace: bool) -> AppConfig {
        let mut c = AppConfig::production();
        c.registry = prism_core::registry::Registry::at(&self.path("state"));
        c.host_remote = false;
        c.cli = Some(prism_bin());
        c.config_dir = self.path("config");
        c.workspace = open_workspace.then(|| self.ws_root());
        let pick = self.pick.clone();
        c.pick_folder = Arc::new(move || pick.lock().unwrap().clone());
        let seen = self.seen.clone();
        c.open_url = Arc::new({
            let seen = seen.clone();
            move |u| seen.urls.lock().unwrap().push(u.to_string())
        });
        c.open_path = Arc::new(move |p| seen.paths.lock().unwrap().push(p.to_path_buf()));
        c.auth_poll = Duration::from_millis(20);
        c.url_wait = Duration::from_secs(10);
        c.toast_time = Duration::from_secs(30);
        c
    }

    pub fn prism(&self, cfg: AppConfig) -> Harness<'static, App> {
        self.sized(cfg, (1280.0, 800.0))
    }

    pub fn sized(&self, cfg: AppConfig, size: (f32, f32)) -> Harness<'static, App> {
        Harness::builder()
            .with_size(egui::Vec2::new(size.0, size.1))
            .wgpu()
            .build_eframe(move |cc| App::new(&cc.egui_ctx, cfg))
    }
}

/// Step the app until `cond` holds (background threads deliver messages between frames).
pub fn wait_until(
    h: &mut Harness<'static, App>,
    what: &str,
    cond: impl Fn(&Harness<'static, App>) -> bool,
) {
    let end = Instant::now() + Duration::from_secs(40);
    loop {
        h.step();
        if cond(h) {
            return;
        }
        if Instant::now() > end {
            let _ = save_shot(h, "timeout");
            panic!("timed out waiting for: {what}");
        }
        std::thread::yield_now();
    }
}

pub fn shots_dir() -> PathBuf {
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"));
    target.join("egui-shots")
}

fn save_shot(h: &mut Harness<'static, App>, name: &str) -> Result<PathBuf, String> {
    let img = h.render()?;
    let dir = shots_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{name}.png"));
    img.save(&path).map_err(|e| e.to_string())?;
    Ok(path)
}

/// One PNG per test step in `target/egui-shots/`.
pub fn shot(h: &mut Harness<'static, App>, name: &str) {
    h.run_ok();
    // Let card slides and fades finish.
    for _ in 0..6 {
        h.step();
    }
    save_shot(h, name).unwrap_or_else(|e| panic!("screenshot {name}: {e}"));
}

pub fn has(h: &Harness<'static, App>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

/// The node to act on: a control (button, field), not the label text that happens to match.
fn control<'a>(h: &'a Harness<'static, App>, label: &'a str) -> egui_kittest::Node<'a> {
    use egui::accesskit::Role;
    let all: Vec<_> = h.query_all_by_label(label).collect();
    assert!(!all.is_empty(), "nothing is labelled {label:?}");
    all.iter()
        .find(|n| {
            !matches!(
                n.accesskit_node().role(),
                Role::Label | Role::GenericContainer
            )
        })
        .cloned()
        .unwrap_or(all[0])
}

/// Where a control sits on screen.
pub fn rect_of(h: &Harness<'static, App>, label: &str) -> egui::Rect {
    control(h, label).rect()
}

pub fn click(h: &mut Harness<'static, App>, label: &str) {
    control(h, label).scroll_to_me();
    h.run_ok();
    control(h, label).click();
    h.run_ok();
}

pub fn click_secondary(h: &mut Harness<'static, App>, label: &str) {
    control(h, label).scroll_to_me();
    h.run_ok();
    control(h, label).hover();
    h.run_ok();
    control(h, label).click_secondary();
    h.run_ok();
}

/// A shot in the theme the app is in, then one in the other theme, then back.
pub fn shot_both(h: &mut Harness<'static, App>, name: &str) {
    let first = h.ctx.theme();
    let tag = |t: egui::Theme| {
        if t == egui::Theme::Dark {
            "dark"
        } else {
            "light"
        }
    };
    shot(h, &format!("{name}-{}", tag(first)));
    let other = if first == egui::Theme::Dark {
        egui::Theme::Light
    } else {
        egui::Theme::Dark
    };
    h.ctx.set_theme(other);
    h.run_ok();
    shot(h, &format!("{name}-{}", tag(other)));
    h.ctx.set_theme(first);
    h.run_ok();
}

pub fn type_into(h: &mut Harness<'static, App>, label: &str, text: &str) {
    control(h, label).scroll_to_me();
    h.run_ok();
    control(h, label).click();
    h.run_ok();
    control(h, label).type_text(text);
    h.run_ok();
}

/// Seed one dispatch record (the Runs table and the board cost read these).
pub fn dispatch_line(model: &str, cost: f64, task: Option<u32>) -> String {
    let task = task.map_or(String::new(), |t| format!(",\"task\":\"{t}\""));
    format!(
        "{{\"ts\":\"2026-12-05T10:00:00.000Z\",\"session_id\":\"s-{model}\",\"backend\":\"claude\"{task},\"model\":\"{model}\",\"duration_ms\":1500,\"num_turns\":1,\"input_tokens\":100,\"output_tokens\":50,\"cache_read_tokens\":0,\"cache_creation_tokens\":0,\"cost_usd\":{cost},\"tool_counts\":{{}},\"is_error\":false,\"permission_denials\":[],\"transcript\":\"\"}}\n"
    )
}

/// Type into whatever has focus now.
pub fn type_into_focused(h: &mut Harness<'static, App>, text: &str) {
    h.event(egui::Event::Text(text.to_string()));
    h.run_ok();
}

/// The `prism` binary the pretend host runs for `prism rpc`: built here when it is missing.
pub fn prism_bin() -> PathBuf {
    static BUILT: std::sync::Once = std::sync::Once::new();
    let target = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned();
    BUILT.call_once(|| {
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let ok = std::process::Command::new(cargo)
            .args(["build", "--quiet", "-p", "prism"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(ok, "cargo build -p prism failed");
    });
    let bin = target.join("prism");
    assert!(bin.is_file(), "no prism binary at {bin:?}");
    bin
}
