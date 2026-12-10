//! Smoke suite of Prism's Windows sandbox, run on a real Windows machine (see
//! `scripts/vm-sandbox-smoke.sh`): `cargo test -p prism --test winsandbox -- --ignored
//! --test-threads=1`. The workspaces are made inside the user folder, as a real one is, so the
//! read block is exercised. Each case runs a command through the `prism` binary's launcher and
//! looks at the files afterwards, never at the command's words.
#![cfg(windows)]

use prism_core::config::SandboxConfig;
use prism_core::sandbox::{self, labels, windows, AgentSandbox, GateMode};
use prism_core::workspace::Workspace;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

static ONE: Mutex<()> = Mutex::new(());

fn home() -> PathBuf {
    sandbox::user_folder().unwrap()
}

/// Point this run (and every child, which inherits the environment) at its own Prism state
/// folder, so the throwaway workspaces never reach the user's own list of projects. Checked, not
/// assumed: the registry the binary will use must be inside the smoke folder.
fn isolate() {
    std::env::set_var("PRISM_SANDBOX_EXE", env!("CARGO_BIN_EXE_prism"));
    let state = home().join("prism-smoke").join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::env::set_var("PRISM_STATE_DIR", &state);
    let used = prism_core::registry::state_dir();
    assert!(
        used.starts_with(home().join("prism-smoke")),
        "the smoke run would use the real Prism state folder: {}",
        used.display()
    );
}

/// A fresh workspace `%USERPROFILE%\prism-smoke\<name>` with a `.prism` folder.
fn workspace(name: &str) -> Workspace {
    isolate();
    let root = home().join("prism-smoke").join(name);
    if root.exists() {
        let _ = sandbox::release(&Workspace::at(&root));
        std::fs::remove_dir_all(&root).unwrap();
    }
    std::fs::create_dir_all(root.join(".prism")).unwrap();
    // An elevated session (the VM's ssh) makes new folders owned by Administrators, which git
    // refuses as "dubious ownership"; on a desktop the user owns them already.
    let _ = Command::new("icacls")
        .arg(&root)
        .args([
            "/setowner",
            &std::env::var("USERNAME").unwrap(),
            "/T",
            "/C",
            "/Q",
        ])
        .output();
    Workspace::at(&root)
}

fn sb(ws: &Workspace, hide: &[String], extra: &[PathBuf]) -> AgentSandbox {
    let sb = AgentSandbox::with_mode(&SandboxConfig::default(), ws, GateMode::LowIl, hide, extra)
        .unwrap();
    assert_eq!(sb.mode, GateMode::LowIl);
    sb
}

/// Run `cmd /c script` in the sandbox; true when it exited 0.
fn run(sb: &AgentSandbox, ws: &Workspace, argv: &[&str]) -> bool {
    let line: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
    let (bin, args) = sb.wrap(&line[0], &line[1..]);
    let out = Command::new(bin)
        .args(args)
        .current_dir(&ws.root)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    eprintln!(
        "{argv:?} -> {:?}\n{}{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out.status.success()
}

fn cmd(sb: &AgentSandbox, ws: &Workspace, script: &str) -> bool {
    run(sb, ws, &["cmd", "/d", "/c", script])
}

fn gone(p: &Path) -> bool {
    let there = p.exists();
    let _ = std::fs::remove_file(p);
    !there
}

#[test]
#[ignore]
fn write_inside_works() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let ws = workspace("in");
    let s = sb(&ws, &[], &[]);
    assert!(cmd(&s, &ws, "echo hi> in.txt"));
    assert!(ws.root.join("in.txt").is_file());
    assert!(cmd(&s, &ws, "echo t> %TEMP%\\t.txt && type %TEMP%\\t.txt"));
}

#[test]
#[ignore]
fn writes_outside_are_denied() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let ws = workspace("out");
    let s = sb(&ws, &[], &[]);
    let h = home();
    let mine = h.join("prism-smoke-outside.txt");
    cmd(&s, &ws, &format!("echo x> {}", mine.display()));
    assert!(gone(&mine), "wrote into the user folder");
    let public = PathBuf::from(r"C:\Users\Public\prism-smoke-outside.txt");
    cmd(&s, &ws, &format!("echo x> {}", public.display()));
    assert!(gone(&public), "wrote into Public");
    assert!(!cmd(&s, &ws, "mkdir C:\\prism-smoke-root"));
    assert!(!Path::new(r"C:\prism-smoke-root").exists());
    // .prism stays read-only, its scratch folder writable.
    cmd(&s, &ws, "echo x> .prism\\x.txt");
    assert!(gone(&ws.dir().join("x.txt")), "wrote into .prism");
    assert!(cmd(&s, &ws, "echo x> .prism\\tmp\\x.txt"));
}

#[test]
#[ignore]
fn reads_in_the_user_folder_are_denied() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let h = home();
    let docs = h.join("Documents");
    std::fs::create_dir_all(&docs).unwrap();
    let secret = docs.join("prism-smoke-secret.txt");
    std::fs::write(&secret, "SECRET").unwrap();
    let ws = workspace("read");
    let s = sb(&ws, &[], &[]);
    let copy = ws.root.join("copy.txt");
    cmd(&s, &ws, &format!("type {} > copy.txt", secret.display()));
    let got = std::fs::read_to_string(&copy).unwrap_or_default();
    assert!(!got.contains("SECRET"), "read a file in Documents");
    assert!(!cmd(&s, &ws, &format!("dir /b {}", docs.display())));
    if let Some(app) = std::env::var_os("APPDATA") {
        let app = PathBuf::from(app);
        // A toolchain folder inside it (`npm`, once any npm ran on the machine) makes the
        // folder itself a pass-through: its names can be listed, what is in them cannot.
        if !app.join("npm").exists() {
            assert!(!cmd(&s, &ws, &format!("dir /b {}", app.display())));
        }
        let ms = app.join("Microsoft");
        if ms.is_dir() {
            assert!(!cmd(&s, &ws, &format!("dir /b {}", ms.display())));
        }
    }
    let ssh = h.join(".ssh");
    if ssh.is_dir() {
        assert!(!cmd(&s, &ws, &format!("dir /b {}", ssh.display())));
    }
    // A sibling project is shut too.
    let other = h.join("prism-smoke").join("sibling.txt");
    std::fs::write(&other, "OTHER").unwrap();
    assert!(!cmd(&s, &ws, &format!("type {}", other.display())));
    // The person's own programs still read and write the file as before.
    std::fs::write(&secret, "SECRET2").unwrap();
    assert_eq!(std::fs::read_to_string(&secret).unwrap(), "SECRET2");
    std::fs::remove_file(&secret).unwrap();
}

#[test]
#[ignore]
fn a_blind_runs_folder_is_unreadable() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let ws = workspace("blind");
    std::fs::create_dir_all(ws.root.join("tests")).unwrap();
    std::fs::write(ws.root.join("tests/t.txt"), "HIDDEN").unwrap();
    let s = sb(&ws, &["tests".into()], &[]);
    assert!(!cmd(&s, &ws, "type tests\\t.txt"));
    // The next call without it (a check) can read them again.
    let s = sb(&ws, &[], &[]);
    assert!(cmd(&s, &ws, "type tests\\t.txt"));
}

#[test]
#[ignore]
fn a_grandchild_cannot_write_outside() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let ws = workspace("grandchild");
    let s = sb(&ws, &[], &[]);
    let out = home().join("prism-smoke-gc.txt");
    cmd(
        &s,
        &ws,
        &format!(
            "powershell -NoProfile -Command Set-Content -Path {} -Value x",
            out.display()
        ),
    );
    assert!(gone(&out), "a grandchild wrote outside");
    assert!(cmd(
        &s,
        &ws,
        "powershell -NoProfile -Command Set-Content -Path in2.txt -Value x"
    ));
    assert!(ws.root.join("in2.txt").is_file());
}

#[test]
#[ignore]
fn git_works() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let ws = workspace("git");
    std::fs::write(ws.root.join("a.txt"), "a").unwrap();
    let s = sb(&ws, &[], &[]);
    assert!(cmd(
        &s,
        &ws,
        "git init -q && git add a.txt && git -c user.name=t -c user.email=t@example.invalid commit -q -m init && git log --oneline"
    ));
    assert!(ws.root.join(".git").is_dir());
}

#[test]
#[ignore]
fn npm_install_works_with_the_cache_redirected() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let ws = workspace("npm");
    std::fs::write(
        ws.root.join("package.json"),
        r#"{ "name": "m", "version": "1.0.0", "private": true }"#,
    )
    .unwrap();
    std::fs::write(
        ws.root.join("t.js"),
        "process.exit(require('is-odd')(3) ? 0 : 1)",
    )
    .unwrap();
    let s = sb(&ws, &[], &[]);
    assert!(cmd(
        &s,
        &ws,
        "npm install is-odd --no-audit --no-fund && node t.js"
    ));
    assert!(sandbox::cache_dir().join("npm").is_dir());
}

#[test]
#[ignore]
fn the_git_bash_check_runs() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let ws = workspace("check");
    std::fs::write(
        ws.root.join("prism-check.sh"),
        "set -e\necho check-ran > check-out.txt\nnode -e \"console.log('node ok')\"\ngit --version\n",
    )
    .unwrap();
    let sh = prism_core::shell::posix_shell().expect("Git Bash");
    let s = sb(&ws, &[], &[]);
    assert!(run(&s, &ws, &[&sh, "-c", "sh prism-check.sh"]));
    assert!(ws.root.join("check-out.txt").is_file());
    let out = home().join("prism-smoke-bash.txt");
    run(
        &s,
        &ws,
        &[&sh, "-c", &format!("echo x > '{}'", out.display())],
    );
    assert!(gone(&out));
}

/// Processes whose command line contains `tag`, other than this query.
fn with_tag(tag: &str) -> usize {
    let q = format!(
        "@(Get-CimInstance Win32_Process | Where-Object {{ $_.CommandLine -match '{tag}' -and $_.CommandLine -notmatch 'Get-CimInstance' }}).Count"
    );
    let out = Command::new("powershell")
        .args(["-NoProfile", "-Command", &q])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .unwrap_or(0)
}

#[test]
#[ignore]
fn killing_the_launcher_ends_the_whole_tree() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let ws = workspace("kill");
    let s = sb(&ws, &[], &[]);
    let line: Vec<String> = [
        "cmd",
        "/d",
        "/c",
        "start /b ping -n 4321 127.0.0.1 >nul & powershell -NoProfile -Command Start-Sleep 4322",
    ]
    .iter()
    .map(|x| x.to_string())
    .collect();
    let (bin, args) = s.wrap(&line[0], &line[1..]);
    let mut child = Command::new(bin)
        .args(args)
        .current_dir(&ws.root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(4));
    let before = with_tag("432[12]");
    // TerminateProcess of the launcher alone, as a crash or Stop's last resort does.
    child.kill().unwrap();
    let _ = child.wait();
    std::thread::sleep(Duration::from_secs(2));
    let after = with_tag("432[12]");
    assert!(before >= 2, "the tree did not start ({before})");
    assert_eq!(after, 0, "left running after the launcher died");
}

#[test]
#[ignore]
fn stop_on_the_runs_page_ends_the_whole_tree_including_a_background_child() {
    // What the Runs page's Stop does: `stop::cancel()` while a run's call is going. The call is
    // started as the engine starts one (inside the sandbox) and leaves a background child.
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let ws = workspace("stop-tree");
    let s = sb(&ws, &[], &[]);
    let (bin, args) = s.wrap(
        "cmd",
        &[
            "/d".to_string(),
            "/c".to_string(),
            "start /b ping -n 4331 127.0.0.1 >nul & powershell -NoProfile -Command Start-Sleep 4332"
                .to_string(),
        ],
    );
    let spec = prism_core::engine::ProcessSpec {
        ws: ws.clone(),
        backend: "smoke".into(),
        binary: bin,
        argv: args,
        stdin: None,
        env: vec![],
        model: "none".into(),
        meta: Default::default(),
        ext: prism_core::ext::Extensions::none(),
        parse: |_| vec![],
        stderr_events: None,
        guard: Default::default(),
        window: None,
        price: None,
        tmp: None,
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let runner = std::thread::spawn(move || {
        let _run = prism_core::stop::RunScope::enter();
        let h = prism_core::engine::spawn_turn(spec).unwrap();
        tx.send(()).unwrap();
        for _ in h.events {}
    });
    rx.recv().unwrap();
    std::thread::sleep(Duration::from_secs(5));
    let before = with_tag("433[12]");
    prism_core::stop::cancel();
    std::thread::sleep(Duration::from_secs(3));
    let after = with_tag("433[12]");
    // The run's own thread ends when its call does.
    runner.join().unwrap();
    assert!(before >= 2, "the call did not start its tree ({before})");
    assert_eq!(after, 0, "Stop left part of the tree running");
}

#[test]
#[ignore]
fn labels_are_undone_after_a_crash_and_when_switched_off() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let ws = workspace("undo");
    let grant = home().join("prism-smoke").join("undo-grant");
    std::fs::create_dir_all(&grant).unwrap();
    let low = windows::label_parts(windows::Label::Low);
    let s = sb(&ws, &[], std::slice::from_ref(&grant));
    assert_eq!(windows::own_label(&grant).unwrap(), low);
    // The app dies while a call runs: the launcher is killed, the marker stays.
    let (bin, args) = s.wrap("ping", &["-n".into(), "30".into(), "127.0.0.1".into()]);
    let mut child = Command::new(bin)
        .args(args)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(1));
    child.kill().unwrap();
    let _ = child.wait();
    assert!(ws.dir().join(labels::MARKER).is_file());
    // The next start without that grant takes its label back.
    let _ = sb(&ws, &[], &[]);
    assert_eq!(windows::own_label(&grant).unwrap(), None);
    // Switching the sandbox off takes the workspace's labels back.
    sandbox::release(&ws).unwrap();
    assert_eq!(windows::own_label(&ws.root).unwrap(), None);
    assert!(!ws.dir().join(labels::MARKER).exists());
}

#[test]
#[ignore]
fn the_self_test_reports_blocked() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let ws = workspace("selftest");
    std::env::set_var("PRISM_SANDBOX_EXE", env!("CARGO_BIN_EXE_prism"));
    let tries = sandbox::self_test(&SandboxConfig::default(), &ws).unwrap();
    assert!(tries.iter().all(|t| t.ok), "{tries:?}");
    assert_eq!(tries.len(), 3);
}

#[test]
#[ignore]
fn when_prism_itself_dies_the_agents_tree_ends_too() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let ws = workspace("parent");
    let s = sb(&ws, &[], &[]);
    let (bin, args) = s.wrap("ping", &["-n".into(), "4331".into(), "127.0.0.1".into()]);
    // A stand-in for Prism: cmd starts the launcher and is then killed, as a crash would.
    let mut stand_in = Command::new("cmd")
        .arg("/d")
        .arg("/c")
        .arg(&bin)
        .args(&args)
        .current_dir(&ws.root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(3));
    let before = with_tag("4331");
    stand_in.kill().unwrap();
    let _ = stand_in.wait();
    std::thread::sleep(Duration::from_secs(2));
    assert!(before >= 1, "ping did not start");
    assert_eq!(with_tag("4331"), 0, "the agent outlived Prism");
}

/// The sandbox with Claude Code's grants (its settings and sign-in, the hook outputs), as
/// `ClaudeCli` builds it.
fn claude_sb(ws: &Workspace) -> (AgentSandbox, sandbox::claude::Grants) {
    claude_sb_with(ws, None)
}

/// The same, as when Prism hands Claude `config_dir` as its settings folder.
fn claude_sb_with(
    ws: &Workspace,
    config_dir: Option<&Path>,
) -> (AgentSandbox, sandbox::claude::Grants) {
    let dir = config_dir.map(|d| d.display().to_string());
    let g = sandbox::claude::grants(ws, "", dir.as_deref(), Some(&home()), &[]);
    sandbox::claude::ensure(ws, &g);
    let s = AgentSandbox::with_mode(
        &SandboxConfig::default(),
        ws,
        GateMode::LowIl,
        &[],
        &g.writable,
    )
    .unwrap();
    assert_eq!(s.mode, GateMode::LowIl);
    (s, g)
}

#[test]
#[ignore]
fn claudes_files_and_the_hook_outputs_are_open_and_prisms_own_state_is_not() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let ws = workspace("claude-grants");
    // The user's own `.claude.json` is never touched: a stand-in is made when there is none.
    let json = home().join(".claude.json");
    // An existing one is put back as it was, byte for byte (an earlier version of this test
    // overwrote a real one).
    let original = std::fs::read(&json).ok();
    if original.is_none() {
        std::fs::write(&json, "{}").unwrap();
    }
    struct Restore(PathBuf, Option<Vec<u8>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            match &self.1 {
                Some(b) => {
                    let _ = std::fs::write(&self.0, b);
                }
                None => {
                    let _ = std::fs::remove_file(&self.0);
                }
            }
        }
    }
    let _restore = Restore(json.clone(), original);
    std::fs::write(ws.dir().join("prism.toml"), "x = 1\n").unwrap();
    std::fs::write(ws.runs_dir().join("dispatches.jsonl"), "").unwrap_or_else(|_| {
        std::fs::create_dir_all(ws.runs_dir()).unwrap();
        std::fs::write(ws.runs_dir().join("dispatches.jsonl"), "").unwrap();
    });
    let (s, _g2) = claude_sb(&ws);
    // What a hook writes.
    assert!(cmd(&s, &ws, "echo {}>> .prism\\runs\\context.jsonl"));
    assert!(cmd(&s, &ws, "echo {}> .prism\\runs\\mcp-requests\\a.json"));
    // Claude's own folder and file in the user folder.
    let mine = home().join(".claude").join("prism-smoke.txt");
    assert!(cmd(&s, &ws, &format!("echo x> {}", mine.display())));
    assert!(!gone(&mine), "the settings folder was not writable");
    assert!(cmd(&s, &ws, &format!("echo signedin> {}", json.display())));
    assert!(std::fs::read_to_string(&json).unwrap().contains("signedin"));
    // Nothing else of the user folder, and none of Prism's state files.
    let other = home().join("prism-smoke-claude-other.txt");
    cmd(&s, &ws, &format!("echo x> {}", other.display()));
    assert!(gone(&other), "the user folder opened up");
    let sibling = home().join(".claude.json.prism-smoke");
    cmd(&s, &ws, &format!("echo x> {}", sibling.display()));
    let sibling_made = !gone(&sibling);
    cmd(&s, &ws, "echo x> .prism\\prism.toml");
    assert_eq!(
        std::fs::read_to_string(ws.dir().join("prism.toml"))
            .unwrap()
            .trim(),
        "x = 1"
    );
    cmd(&s, &ws, "echo x>> .prism\\runs\\dispatches.jsonl");
    assert_eq!(
        std::fs::read_to_string(ws.runs_dir().join("dispatches.jsonl")).unwrap(),
        ""
    );
    cmd(&s, &ws, "echo x> .prism\\runs\\x.txt");
    assert!(gone(&ws.runs_dir().join("x.txt")), "wrote into runs");
    // Claude saves `.claude.json` through a temporary file beside it; the user folder is shut,
    // so this is the one place a sign-in file may not be rewritten. Reported, not asserted.
    eprintln!("a file beside .claude.json could be made: {sibling_made}");
}

/// Whether `claude` is installed and signed in (`claude auth status --json`, only `loggedIn` read).
fn claude_signed_in() -> bool {
    Command::new("claude")
        .args(["auth", "status", "--json"])
        .stdin(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| serde_json::from_slice::<serde_json::Value>(&o.stdout).ok())
        .is_some_and(|v| v["loggedIn"].as_bool() == Some(true))
}

#[test]
#[ignore]
fn claude_code_answers_inside_the_sandbox() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    if !claude_signed_in() {
        println!("skipped: Claude not signed in");
        return;
    }
    let ws = workspace("claude-live");
    let (s, _grants) = claude_sb(&ws);
    let (bin, args) = sandbox::claude_program_for_tests("claude");
    let mut line = args;
    line.extend(
        [
            "-p",
            "--output-format",
            "text",
            "--model",
            "haiku",
            "Reply with exactly the word: pong",
        ]
        .map(String::from),
    );
    let (b, a) = s.wrap(&bin, &line);
    let out = Command::new(b)
        .args(a)
        .current_dir(&ws.root)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_lowercase();
    eprintln!(
        "exit {:?}\n{text}\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success() && text.contains("pong"),
        "Claude did not answer inside the sandbox"
    );
}

/// What is known of a file without reading it: its size and last write time.
fn stamp(p: &Path) -> Option<(u64, std::time::SystemTime)> {
    let m = std::fs::metadata(p).ok()?;
    Some((m.len(), m.modified().ok()?))
}

/// One short Claude call; `inside` runs it in the sandbox with Claude's grants. Prints how it
/// ended and what the call said on stderr about files; returns whether it answered.
fn claude_call(ws: &Workspace, inside: bool, config_dir: Option<&Path>) -> bool {
    let (bin, args) = sandbox::claude_program_for_tests("claude");
    let mut line = args;
    line.extend(
        [
            "-p",
            "--output-format",
            "text",
            "--model",
            "haiku",
            "Reply with exactly the word: pong",
        ]
        .map(String::from),
    );
    let (b, a) = if inside {
        claude_sb_with(ws, config_dir).0.wrap(&bin, &line)
    } else {
        (bin, line)
    };
    let mut c = Command::new(b);
    c.args(a).current_dir(&ws.root).stdin(Stdio::null());
    if let Some(d) = config_dir {
        c.env("CLAUDE_CONFIG_DIR", d);
    }
    let out = c.output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_lowercase();
    let err = String::from_utf8_lossy(&out.stderr).to_string();
    eprintln!(
        "inside={inside} exit {:?} answer={:?}",
        out.status.code(),
        text.trim()
    );
    let low = err.to_lowercase();
    eprintln!(
        "stderr mentions a refused file: {}",
        ["eperm", "eacces", "permission denied", "access is denied"]
            .iter()
            .any(|w| low.contains(w))
    );
    out.status.success() && text.contains("pong")
}

/// A `claude` command (not a call to the model) run in the sandbox or outside it; true when it
/// exited 0. `config_dir` is handed to Claude as `CLAUDE_CONFIG_DIR`.
fn claude_cmd(ws: &Workspace, inside: bool, config_dir: Option<&Path>, words: &[&str]) -> bool {
    let (bin, mut line) = sandbox::claude_program_for_tests("claude");
    line.extend(words.iter().map(|w| w.to_string()));
    let (b, a) = if inside {
        claude_sb_with(ws, config_dir).0.wrap(&bin, &line)
    } else {
        (bin, line)
    };
    let mut c = Command::new(b);
    c.args(a).current_dir(&ws.root).stdin(Stdio::null());
    if let Some(d) = config_dir {
        c.env("CLAUDE_CONFIG_DIR", d);
    }
    let out = c.output().unwrap();
    eprintln!(
        "claude {words:?} inside={inside} -> {:?}\n{}{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out.status.success()
}

#[test]
#[ignore]
fn claude_saves_its_settings_inside_the_sandbox() {
    // Whether the user folder's closed label makes Claude lose its `.claude.json` writes: a
    // setting is changed from inside the sandbox (an MCP server added at user level, which Claude
    // saves in that file) and must then be there outside it. Only sizes and times of the file are
    // looked at, never its contents, and it is copied aside first (prism-smoke\claude.json.bak).
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    if !claude_signed_in() {
        println!("skipped: Claude not signed in");
        return;
    }
    let ws = workspace("claude-settings");
    let json = home().join(".claude.json");
    if json.is_file() {
        let _ = std::fs::copy(&json, home().join("prism-smoke").join("claude.json.bak"));
    }
    let name = "prism-smoke-probe";
    let add = [
        "mcp", "add", "--scope", "user", name, "--", "cmd", "/c", "echo",
    ];
    let before = stamp(&json);
    let added = claude_cmd(&ws, true, None, &add);
    let changed = stamp(&json) != before;
    let there = claude_cmd(&ws, false, None, &["mcp", "get", name]);
    // Tidy up from outside, whatever happened.
    claude_cmd(
        &ws,
        false,
        None,
        &["mcp", "remove", "--scope", "user", name],
    );
    eprintln!("added inside: {added}; the file changed: {changed}; seen outside: {there}");
    // With Claude's settings folder named, `.claude.json` lives inside it, in the folder the
    // sandbox already opens.
    let own = home().join(".claude");
    let added2 = claude_cmd(&ws, true, Some(&own), &add);
    let there2 = claude_cmd(&ws, false, Some(&own), &["mcp", "get", name]);
    claude_cmd(
        &ws,
        false,
        Some(&own),
        &["mcp", "remove", "--scope", "user", name],
    );
    eprintln!("with the settings folder named: added {added2}, seen outside {there2}");
    let answers = claude_call(&ws, true, Some(&own));
    eprintln!("answers there: {answers}");
    assert!(
        (added && changed && there) || (added2 && there2 && answers),
        "Claude's setting change was not saved from inside the sandbox"
    );
}
