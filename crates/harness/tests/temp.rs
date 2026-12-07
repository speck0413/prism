//! The harness's temp hygiene, end to end against a fake `claude`: a call's temp lives in the
//! workspace and goes when the call ends (also on Ctrl+C), a crashed run's leftovers are swept
//! at the next start, `harness clean` removes only what the harness made, `doctor` warns about a
//! big in-memory temp folder, and nothing is left in the system temp folder or the link folder.

#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

const FAKE: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
if [ -n "$HARNESS_PROBE" ]; then
  echo '{"type":"system","subtype":"init","session_id":"probe","model":"m","tools":["Task"],"agents":[],"mcp_servers":[]}'
  exit 0
fi
cat >/dev/null
echo "$TMPDIR" > "$HARNESS_TEST_DIR/tmpdir"
echo "$TMP.$TEMP" > "$HARNESS_TEST_DIR/others"
echo scratch > "$TMPDIR/scratch.txt"
if [ -e "$HARNESS_TEST_DIR/hang" ]; then touch "$HARNESS_TEST_DIR/started"; sleep 600; fi
cat "$HARNESS_TEST_FIXTURE"
"#;

struct T {
    dir: tempfile::TempDir,
}

impl T {
    fn new() -> Self {
        let t = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        for d in ["sys", "links", "state", "t", "ws"] {
            std::fs::create_dir_all(t.path(d)).unwrap();
        }
        std::fs::write(t.path("catalogue.json"), "{}").unwrap();
        let bin = t.path("claude");
        std::fs::write(&bin, FAKE).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(t.run(&["init"]).status.success());
        let cfg = t.path("ws/.harness/harness.toml");
        let text = std::fs::read_to_string(&cfg).unwrap();
        std::fs::write(
            &cfg,
            text.replace("fail_if_unavailable = true ", "fail_if_unavailable = false"),
        )
        .unwrap();
        t
    }

    fn path(&self, n: &str) -> PathBuf {
        self.dir.path().join(n)
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../harness-core/tests/fixtures/read_turn.jsonl");
        let mut c = Command::new(env!("CARGO_BIN_EXE_harness"));
        c.args(args)
            .current_dir(self.path("ws"))
            .env("HARNESS_CLAUDE_BIN", self.path("claude"))
            .env("HARNESS_TEST_DIR", self.path("t"))
            .env("HARNESS_TEST_FIXTURE", fixture)
            .env("HARNESS_TRUST_DIR", self.path("trust"))
            .env("HARNESS_STATE_DIR", self.path("state"))
            .env("HARNESS_LINK_DIR", self.path("links"))
            .env("XDG_RUNTIME_DIR", self.path("xdg"))
            .env("XDG_CACHE_HOME", self.path("cache"))
            .env("HARNESS_CLAUDE_VERSIONS", self.path("versions"))
            .env(
                "HARNESS_CATALOGUE_URL",
                format!("file://{}", self.path("catalogue.json").display()),
            )
            // The system temp folder of the child: nothing may be left in it.
            .env("TMPDIR", self.path("sys"));
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd(args).output().unwrap()
    }

    fn calls(&self) -> Vec<String> {
        names(&self.path("ws/.harness/tmp"))
            .into_iter()
            .filter(|n| !n.starts_with('.'))
            .collect()
    }

    /// Everything outside the workspace's own temp that a run could leave behind.
    fn outside(&self) -> Vec<String> {
        let mut v = names(&self.path("sys"));
        v.extend(names(&self.path("links")));
        v.extend(names(&self.path("xdg")));
        v
    }

    /// A folder the harness made for a run that was killed: marker with a dead pid.
    fn plant_crashed(&self, id: &str) -> PathBuf {
        let d = self.path("ws/.harness/tmp").join(id);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(".harness-call"), "4294967290").unwrap();
        std::fs::write(d.join("big.bin"), vec![0u8; 3000]).unwrap();
        std::os::unix::fs::symlink(&d, self.path("links").join(id)).unwrap();
        d
    }
}

fn names(d: &Path) -> Vec<String> {
    std::fs::read_dir(d)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn a_calls_temp_is_in_the_workspace_and_removed_when_the_call_ends() {
    let t = T::new();
    let before = t.outside().len();
    let out = t.run(&["ask", "go"]);
    assert!(out.status.success(), "{}", text(&out));
    let tmpdir = std::fs::read_to_string(t.path("t/tmpdir")).unwrap();
    let tmpdir = tmpdir.trim();
    assert!(
        tmpdir.starts_with(t.path("links").to_str().unwrap())
            || tmpdir.starts_with(t.path("ws/.harness/tmp").to_str().unwrap()),
        "TMPDIR was {tmpdir}"
    );
    assert!(!tmpdir.starts_with(t.path("sys").to_str().unwrap()));
    assert!(t.calls().is_empty(), "left: {:?}", t.calls());
    assert_eq!(t.outside().len(), before, "left: {:?}", t.outside());
}

#[test]
fn ctrl_c_in_the_middle_of_a_call_removes_the_calls_temp() {
    let t = T::new();
    std::fs::write(t.path("t/hang"), "").unwrap();
    let mut child: Child = t.cmd(&["ask", "go"]).stdout(Stdio::null()).spawn().unwrap();
    let end = std::time::Instant::now() + Duration::from_secs(15);
    while !t.path("t/started").exists() {
        assert!(std::time::Instant::now() < end, "the call never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(t.calls().len(), 1, "the call folder exists while it runs");
    assert!(Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap()
        .success());
    child.wait().unwrap();
    assert!(t.calls().is_empty(), "left: {:?}", t.calls());
    // The short link goes with the next start's sweep at the latest; the folder it led to is gone.
    for l in names(&t.path("links")) {
        assert!(!t.path("links").join(l).exists(), "a live link is left");
    }
}

#[test]
fn a_crashed_runs_temp_is_swept_at_the_next_start() {
    let t = T::new();
    let d = t.plant_crashed("deadbeef");
    // Too young for the default 24 hours: kept. Then the config allows no age: swept.
    assert!(t.run(&["doctor"]).status.success());
    assert!(
        d.exists(),
        "a fresh leftover was swept before max_age_hours"
    );
    let cfg = t.path("ws/.harness/harness.toml");
    let s = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg, s.replace("max_age_hours = 24", "max_age_hours = 0")).unwrap();
    let out = t.run(&["doctor"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(!d.exists(), "the crashed run's folder survived the sweep");
    assert!(t.outside().is_empty(), "left: {:?}", t.outside());
}

#[test]
fn clean_lists_then_removes_only_what_the_harness_made() {
    let t = T::new();
    let d = t.plant_crashed("cafe0001");
    // Decoys: not made by the harness.
    let decoy_dir = t.path("ws/.harness/tmp/mine");
    std::fs::create_dir_all(&decoy_dir).unwrap();
    std::fs::write(decoy_dir.join("keep.txt"), "x").unwrap();
    std::fs::write(t.path("links/notes.txt"), "keep").unwrap();
    std::fs::create_dir_all(t.path("links/realdir")).unwrap();
    // A folder with a marker of a process that is still running is not stale.
    let live = t.path("ws/.harness/tmp/alive000");
    std::fs::create_dir_all(&live).unwrap();
    let mut sleeper = Command::new("sleep").arg("600").spawn().unwrap();
    std::fs::write(live.join(".harness-call"), sleeper.id().to_string()).unwrap();

    let dry = t.run(&["clean", "--dry-run"]);
    let said = text(&dry);
    assert!(
        dry.status.success() && said.contains("would remove"),
        "{said}"
    );
    assert!(said.contains("cafe0001") && said.contains("KB"), "{said}");
    assert!(d.exists(), "--dry-run removed something");

    let out = t.run(&["clean"]);
    let said = text(&out);
    assert!(out.status.success() && said.contains("Removed"), "{said}");
    assert!(!d.exists());
    assert!(std::fs::symlink_metadata(t.path("links/cafe0001")).is_err());
    assert!(
        decoy_dir.join("keep.txt").exists(),
        "a non-harness folder was removed"
    );
    assert!(t.path("links/notes.txt").exists() && t.path("links/realdir").exists());
    assert!(live.exists(), "a running call's folder was removed");
    sleeper.kill().unwrap();
    sleeper.wait().unwrap();
    std::fs::remove_dir_all(&live).unwrap();

    let again = text(&t.run(&["clean"]));
    assert!(again.contains("Nothing to clean"), "{again}");
}

#[test]
fn doctor_warns_when_the_system_temp_is_in_memory_and_big() {
    // /dev/shm is RAM on Linux; the warning is about the folder TMPDIR names.
    let shm = Path::new("/dev/shm");
    if !shm.is_dir() {
        return;
    }
    let t = T::new();
    let dir = tempfile::tempdir_in(shm).unwrap();
    std::fs::write(dir.path().join("big"), vec![1u8; 3 << 20]).unwrap();
    let cfg = t.path("ws/.harness/harness.toml");
    let s = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg, s.replace("warn_mb = 5120", "warn_mb = 1")).unwrap();
    let out = t
        .cmd(&["doctor"])
        .env("TMPDIR", dir.path())
        .output()
        .unwrap();
    let said = text(&out);
    assert!(
        said.contains("kept in memory") && said.contains("harness clean"),
        "{said}"
    );
    // Disk-backed temp: no warning.
    let out = t.run(&["doctor"]);
    assert!(!text(&out).contains("kept in memory") || is_tmpfs(&t.path("sys")));
}

fn is_tmpfs(p: &Path) -> bool {
    let mounts = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    let p = p.to_string_lossy();
    mounts
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            (f.len() > 2
                && (p == f[1] || p.starts_with(&format!("{}/", f[1].trim_end_matches('/')))))
            .then(|| (f[1].len(), f[2] == "tmpfs"))
        })
        .max()
        .is_some_and(|(_, t)| t)
}
