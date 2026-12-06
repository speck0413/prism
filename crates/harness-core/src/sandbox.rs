//! Claude Code's built-in sandbox (bubblewrap on Linux and WSL2, Seatbelt on macOS): what the
//! harness asks of it, and whether it can run on this machine. The sandbox is what makes the
//! open command permissions safe: commands may write only in the workspace and its scratch folder,
//! and reach only the listed network domains.
//!
//! Setting names verified against claude 2.1.333 (see DESIGN.md, "Sandbox").

use crate::config::SandboxConfig;
use crate::workspace::Workspace;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// The shown name of the warning chip in every front end.
pub const NO_SANDBOX: &str = "No sandbox";

/// What this machine can do.
#[derive(Debug, Clone, PartialEq)]
pub enum Availability {
    /// The sandbox runs. `all_unix_sockets`: the machine forbids the nested user namespace
    /// Claude's socket filter needs (Ubuntu's AppArmor), so that filter is turned off; files and
    /// network stay isolated.
    Active { all_unix_sockets: bool },
    /// It cannot run; the text is one plain sentence on why.
    Unavailable(String),
}

impl Availability {
    pub fn is_active(&self) -> bool {
        matches!(self, Availability::Active { .. })
    }
}

/// Facts about the machine, collected once (see [`probe`]) and judged by [`judge`].
#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub windows: bool,
    pub macos: bool,
    pub bwrap: bool,
    pub socat: bool,
    /// `bwrap` can start a user namespace here.
    pub bwrap_runs: bool,
    /// A user namespace can be made inside `bwrap`'s.
    pub nested_userns: bool,
}

/// The one sentence a person is given when commands run without a sandbox, with what to do.
const ADVICE: &str = "Use WSL2.";

/// Decide from the facts.
pub fn judge(f: &Facts) -> Availability {
    let off = |why: &str| Availability::Unavailable(format!("{why} {ADVICE}"));
    if f.windows {
        return off("Commands run without a sandbox here (native Windows has none).");
    }
    if f.macos {
        return Availability::Active {
            all_unix_sockets: false,
        };
    }
    if !f.bwrap || !f.socat {
        let missing = match (f.bwrap, f.socat) {
            (false, false) => "bubblewrap and socat are",
            (false, true) => "bubblewrap is",
            _ => "socat is",
        };
        return off(&format!(
            "Commands run without a sandbox here ({missing} not installed)."
        ));
    }
    if !f.bwrap_runs {
        return off("Commands run without a sandbox here (the system blocks it, often AppArmor).");
    }
    Availability::Active {
        all_unix_sockets: !f.nested_userns,
    }
}

fn on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|d| d.join(name).is_file())
}

fn runs(args: &[&str]) -> bool {
    Command::new("bwrap")
        .args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Look at this machine. Runs `bwrap` twice (a few milliseconds).
pub fn probe() -> Facts {
    let mut f = Facts {
        windows: cfg!(windows),
        macos: cfg!(target_os = "macos"),
        ..Facts::default()
    };
    if f.windows || f.macos {
        return f;
    }
    f.bwrap = on_path("bwrap");
    f.socat = on_path("socat");
    if f.bwrap {
        f.bwrap_runs = runs(&["--unshare-user", "--unshare-pid", "true"]);
        f.nested_userns =
            f.bwrap_runs && runs(&["--unshare-user", "--unshare-pid", "unshare", "-Ur", "true"]);
    }
    f
}

/// [`judge`] of [`probe`], looked at once per process.
pub fn detect() -> Availability {
    static A: OnceLock<Availability> = OnceLock::new();
    A.get_or_init(|| judge(&probe())).clone()
}

/// The warning to show next to the status: the sandbox is off or cannot run while commands run
/// freely. `None` when nothing needs saying.
pub fn warning(cfg: &SandboxConfig, avail: &Availability) -> Option<String> {
    (!(cfg.enabled && avail.is_active())).then(|| NO_SANDBOX.to_string())
}

/// What `harness doctor` prints.
pub fn doctor_line(cfg: &SandboxConfig, avail: &Availability) -> String {
    match (cfg.enabled, avail) {
        (false, _) => "sandbox: off. Commands run without a sandbox. Turn it on in Settings.".into(),
        (true, Availability::Active { all_unix_sockets: false }) => {
            "sandbox: active (files limited to the project, network limited to listed sites)".into()
        }
        (true, Availability::Active { .. }) => "sandbox: active (files limited to the project, network limited to listed sites; this machine does not allow the socket filter, so it is off)".into(),
        (true, Availability::Unavailable(why)) => format!(
            "sandbox: not available. {why}{}",
            if cfg.fail_if_unavailable {
                " Calls will stop, as fail_if_unavailable asks."
            } else {
                ""
            }
        ),
    }
}

/// The folder commands may use for scratch files, inside the workspace.
pub fn tmp_dir(ws: &Workspace) -> PathBuf {
    ws.dir().join("tmp")
}

/// Longest scratch path (bytes) used as `TMPDIR` as it is. Claude's sandbox binds unix sockets
/// named `<TMPDIR>/claude-host-<uid>/<id>.sock` and a unix socket path holds at most 107 bytes
/// (`sun_path`), so a deep run folder made the sandbox fail to start ("Failed to create bridge
/// sockets") and the CLI went on without it.
#[cfg(unix)]
const MAX_TMP_PATH: usize = 40;

/// The `TMPDIR` a call gets: [`tmp_dir`] itself when it is short, else a short link to it (in
/// `$XDG_RUNTIME_DIR` or `/tmp`) so socket paths stay under the limit. Writes through the link
/// land in [`tmp_dir`], which the sandbox plan allows. Falls back to the real folder if the link
/// cannot be made.
pub fn tmp_env(ws: &Workspace) -> PathBuf {
    let real = ensure_tmp(ws);
    #[cfg(unix)]
    {
        if real.as_os_str().len() > MAX_TMP_PATH {
            if let Some(link) = short_link(&real) {
                return link;
            }
        }
    }
    real
}

#[cfg(unix)]
fn short_link(real: &Path) -> Option<PathBuf> {
    // FNV-1a: the same name for the same folder in every process.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in real.as_os_str().as_encoded_bytes() {
        h = (h ^ u64::from(*b)).wrapping_mul(0x100000001b3);
    }
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    let link = base.join(format!("hx{:08x}", h as u32));
    if std::fs::read_link(&link).is_ok_and(|t| t == real) {
        return Some(link);
    }
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(real, &link).ok()?;
    (link.as_os_str().len() <= MAX_TMP_PATH).then_some(link)
}

/// Create the scratch folder on demand, ignored by git (it holds its own `.gitignore`).
pub fn ensure_tmp(ws: &Workspace) -> PathBuf {
    let dir = tmp_dir(ws);
    if std::fs::create_dir_all(&dir).is_ok() {
        let ignore = dir.join(".gitignore");
        if !ignore.exists() {
            let _ = std::fs::write(ignore, "*\n");
        }
    }
    dir
}

/// What Claude's sandbox leaves in the working directory (Linux/WSL2): it holds a write denial on
/// protected files that do not exist by making 0-byte read-only placeholders while a command
/// runs, and removes them afterwards; a killed call leaves them. `.claude/.cc-writes` stays too.
const PLACEHOLDERS: [&str; 12] = [
    "/.bashrc",
    "/.bash_profile",
    "/.gitconfig",
    "/.gitmodules",
    "/.idea",
    "/.mcp.json",
    "/.profile",
    "/.ripgreprc",
    "/.vscode",
    "/.zprofile",
    "/.zshrc",
    "/.claude/.cc-writes",
];

/// Keep those placeholders out of `git status` and `git add -A` through the repository's own
/// `.git/info/exclude`: not tracked, not shared, and the user's `.gitignore` is not touched.
/// A workspace that is not a plain git checkout (no `.git` folder) is left alone. Idempotent.
pub fn hide_placeholders(ws: &Workspace) {
    let file = ws.root.join(".git/info/exclude");
    if !ws.root.join(".git").is_dir() {
        return;
    }
    let old = std::fs::read_to_string(&file).unwrap_or_default();
    let missing: Vec<&str> = PLACEHOLDERS
        .iter()
        .copied()
        .filter(|p| !old.lines().any(|l| l.trim() == *p))
        .collect();
    if missing.is_empty() {
        return;
    }
    let mut text = old;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    if !text.contains(PLACEHOLDER_NOTE) {
        text.push_str(PLACEHOLDER_NOTE);
        text.push('\n');
    }
    for p in missing {
        text.push_str(p);
        text.push('\n');
    }
    let _ = std::fs::create_dir_all(file.parent().unwrap());
    let _ = std::fs::write(file, text);
}

const PLACEHOLDER_NOTE: &str = "# harness: placeholders Claude's sandbox leaves in the project";

/// Registries the project's own tooling needs, by the files it has.
pub fn toolchain_domains(root: &Path) -> Vec<String> {
    let has = |f: &str| root.join(f).exists();
    let mut d: Vec<&str> = Vec::new();
    if has("package.json") {
        d.extend(["registry.npmjs.org", "*.npmjs.org", "registry.yarnpkg.com"]);
    }
    if has("Cargo.toml") {
        d.extend(["crates.io", "index.crates.io", "static.crates.io"]);
    }
    if has("pyproject.toml") || has("requirements.txt") || has("setup.py") || has("Pipfile") {
        d.extend(["pypi.org", "files.pythonhosted.org"]);
    }
    if has("go.mod") {
        d.extend(["proxy.golang.org", "sum.golang.org"]);
    }
    d.into_iter().map(String::from).collect()
}

/// What one call asks of the sandbox, resolved for a workspace.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub fail_if_unavailable: bool,
    pub allow_write: Vec<String>,
    pub deny_write: Vec<String>,
    pub domains: Vec<String>,
    pub all_unix_sockets: bool,
}

impl Plan {
    /// `None` when the sandbox is off in the config.
    pub fn resolve(cfg: &SandboxConfig, ws: &Workspace, avail: &Availability) -> Option<Plan> {
        if !cfg.enabled {
            return None;
        }
        let mut allow_write = vec![
            ws.root.display().to_string(),
            tmp_dir(ws).display().to_string(),
        ];
        allow_write.extend(cfg.allow_write.iter().cloned());
        let mut domains = toolchain_domains(&ws.root);
        for d in &cfg.allow_network {
            if !domains.contains(d) {
                domains.push(d.clone());
            }
        }
        Some(Plan {
            // Where the sandbox is expected to work, a failed start is a fault, never a reason to
            // run commands freely: the CLI must refuse them.
            fail_if_unavailable: (cfg.fail_if_unavailable && !cfg!(windows))
                || matches!(avail, Availability::Active { .. }),
            allow_write,
            deny_write: cfg.deny_write.clone(),
            domains,
            all_unix_sockets: matches!(
                avail,
                Availability::Active {
                    all_unix_sockets: true
                }
            ),
        })
    }

    /// The `sandbox` object of Claude's `--settings` JSON. Bash is not auto-allowed: the command
    /// policy alone says what may run; the sandbox says what it can touch. A
    /// command cannot ask to leave the sandbox.
    pub fn settings(&self) -> Value {
        let mut network = json!({"allowedDomains": self.domains});
        if self.all_unix_sockets {
            network["allowAllUnixSockets"] = json!(true);
        }
        json!({
            "enabled": true,
            "failIfUnavailable": self.fail_if_unavailable,
            "autoAllowBashIfSandboxed": false,
            "allowUnsandboxedCommands": false,
            "filesystem": {"allowWrite": self.allow_write, "denyWrite": self.deny_write},
            "network": network,
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn placeholders_are_excluded_in_the_repo_not_in_the_users_gitignore() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        // No git checkout: nothing is written.
        hide_placeholders(&ws);
        assert!(!tmp.path().join(".git").exists());
        std::fs::create_dir_all(tmp.path().join(".git/info")).unwrap();
        std::fs::write(tmp.path().join(".git/info/exclude"), "mine").unwrap();
        std::fs::write(tmp.path().join(".gitignore"), "x\n").unwrap();
        hide_placeholders(&ws);
        hide_placeholders(&ws);
        let ex = std::fs::read_to_string(tmp.path().join(".git/info/exclude")).unwrap();
        assert!(ex.starts_with("mine\n"), "{ex}");
        assert_eq!(ex.matches("/.bashrc\n").count(), 1, "{ex}");
        assert!(ex.contains("/.claude/.cc-writes\n"), "{ex}");
        assert_eq!(
            std::fs::read_to_string(tmp.path().join(".gitignore")).unwrap(),
            "x\n"
        );
    }

    use super::*;

    fn facts() -> Facts {
        Facts {
            bwrap: true,
            socat: true,
            bwrap_runs: true,
            nested_userns: true,
            ..Facts::default()
        }
    }

    #[test]
    fn a_full_linux_machine_is_active() {
        assert_eq!(
            judge(&facts()),
            Availability::Active {
                all_unix_sockets: false
            }
        );
    }

    #[test]
    fn blocked_nested_namespaces_turn_only_the_socket_filter_off() {
        let f = Facts {
            nested_userns: false,
            ..facts()
        };
        assert_eq!(
            judge(&f),
            Availability::Active {
                all_unix_sockets: true
            }
        );
    }

    #[test]
    fn windows_missing_tools_and_blocked_bwrap_say_one_plain_sentence_with_advice() {
        let cases = [
            Facts {
                windows: true,
                ..Facts::default()
            },
            Facts {
                socat: false,
                ..facts()
            },
            Facts {
                bwrap: false,
                socat: false,
                ..facts()
            },
            Facts {
                bwrap_runs: false,
                ..facts()
            },
        ];
        for f in cases {
            let Availability::Unavailable(why) = judge(&f) else {
                panic!("{f:?} should be unavailable");
            };
            assert!(
                why.starts_with("Commands run without a sandbox here"),
                "{why}"
            );
            assert!(why.ends_with("Use WSL2."), "{why}");
        }
    }

    #[test]
    fn the_chip_shows_only_when_commands_run_freely_without_a_working_sandbox() {
        let on = SandboxConfig::default();
        let off = SandboxConfig {
            enabled: false,
            ..on.clone()
        };
        let active = judge(&facts());
        let gone = Availability::Unavailable("x".into());
        assert_eq!(warning(&on, &active), None);
        assert_eq!(warning(&off, &active).as_deref(), Some("No sandbox"));
        assert_eq!(warning(&on, &gone).as_deref(), Some("No sandbox"));
    }

    #[test]
    fn doctor_says_what_is_going_on() {
        let on = SandboxConfig::default();
        let gone = Availability::Unavailable("Commands run without a sandbox here.".into());
        assert!(doctor_line(&on, &judge(&facts())).starts_with("sandbox: active"));
        assert!(doctor_line(&on, &gone).starts_with("sandbox: not available."));
        let off = SandboxConfig {
            enabled: false,
            ..on
        };
        assert!(doctor_line(&off, &gone).contains("Commands run without a sandbox"));
    }

    #[test]
    fn the_plan_limits_writes_to_the_workspace_scratch_and_caches_and_lists_registries() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "").unwrap();
        std::fs::write(dir.path().join("package.json"), "").unwrap();
        let ws = Workspace::at(dir.path());
        let cfg = SandboxConfig {
            allow_network: vec!["example.org".into()],
            ..SandboxConfig::default()
        };
        let plan = Plan::resolve(&cfg, &ws, &judge(&facts())).unwrap();
        let s = plan.settings();
        assert_eq!(s["enabled"], true);
        assert_eq!(s["failIfUnavailable"], true);
        assert_eq!(s["allowUnsandboxedCommands"], false);
        assert_eq!(s["autoAllowBashIfSandboxed"], false);
        let w = s["filesystem"]["allowWrite"].as_array().unwrap();
        assert_eq!(w[0], dir.path().display().to_string());
        assert_eq!(
            w[1],
            dir.path()
                .join(".harness")
                .join("tmp")
                .display()
                .to_string()
        );
        assert!(w.contains(&json!("~/.cargo")));
        assert!(s["filesystem"]["denyWrite"]
            .as_array()
            .unwrap()
            .contains(&json!("~/.cargo/bin")));
        let d = s["network"]["allowedDomains"].as_array().unwrap();
        for want in ["crates.io", "registry.npmjs.org", "example.org"] {
            assert!(d.contains(&json!(want)), "{want}");
        }
        assert!(!d.contains(&json!("pypi.org")));
        assert!(s["network"].get("allowAllUnixSockets").is_none());
    }

    #[test]
    fn the_socket_filter_is_turned_off_only_where_the_machine_forbids_it() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::at(dir.path());
        let a = Availability::Active {
            all_unix_sockets: true,
        };
        let plan = Plan::resolve(&SandboxConfig::default(), &ws, &a).unwrap();
        assert_eq!(plan.settings()["network"]["allowAllUnixSockets"], true);
    }

    #[cfg(unix)]
    #[test]
    fn a_deep_workspace_gets_a_short_tmpdir_that_leads_to_its_scratch_folder() {
        let dir = tempfile::tempdir().unwrap();
        let deep = dir.path().join("a".repeat(30)).join("b".repeat(30));
        std::fs::create_dir_all(&deep).unwrap();
        let ws = Workspace::at(&deep);
        let t = tmp_env(&ws);
        assert!(t.as_os_str().len() <= MAX_TMP_PATH, "{t:?}");
        std::fs::write(t.join("f"), "x").unwrap();
        assert!(tmp_dir(&ws).join("f").exists());
        assert_eq!(tmp_env(&ws), t, "stable");
        let short = Workspace::at("/w");
        assert_eq!(tmp_env(&short), tmp_dir(&short));
    }

    #[test]
    fn off_in_the_config_means_no_plan() {
        let ws = Workspace::at("/w");
        let cfg = SandboxConfig {
            enabled: false,
            ..SandboxConfig::default()
        };
        assert_eq!(Plan::resolve(&cfg, &ws, &judge(&facts())), None);
    }

    #[test]
    fn the_scratch_folder_is_made_on_demand_and_ignored_by_git() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::at(dir.path());
        let t = ensure_tmp(&ws);
        assert_eq!(t, dir.path().join(".harness").join("tmp"));
        assert_eq!(
            std::fs::read_to_string(t.join(".gitignore")).unwrap(),
            "*\n"
        );
    }
}
