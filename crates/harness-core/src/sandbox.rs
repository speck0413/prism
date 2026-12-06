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
    /// `/usr/bin/sandbox-exec` exists (macOS).
    pub sandbox_exec: bool,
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
    if f.macos {
        f.sandbox_exec = Path::new(SANDBOX_EXEC).is_file();
    }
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

/// The sandbox the harness's own gate commands run in (see [`gate_mode`]).
#[derive(Debug, Clone, PartialEq)]
pub enum GateMode {
    /// Opted out (`[sandbox] gates = false` or `enabled = false`): by the owner's choice.
    Off,
    /// bubblewrap (Linux, WSL2).
    Bwrap,
    /// `sandbox-exec` with a generated profile (macOS). Not exercised on the machine this was
    /// written on; only CI on macOS runs it.
    Seatbelt,
    /// Wanted but impossible here; the text says why. Gates run bare, which is a warning.
    Bare(String),
}

impl GateMode {
    /// One word for the run record.
    pub fn label(&self) -> &'static str {
        match self {
            GateMode::Off => "off",
            GateMode::Bwrap => "bwrap",
            GateMode::Seatbelt => "seatbelt",
            GateMode::Bare(_) => "none",
        }
    }

    /// The red warning, when gates were meant to be sandboxed and cannot be.
    pub fn warning(&self) -> Option<String> {
        match self {
            GateMode::Bare(why) => Some(format!("Gates run without a sandbox ({why}).")),
            _ => None,
        }
    }
}

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// Decide from the config and the facts. Gates need only bwrap (or sandbox-exec), not socat.
pub fn judge_gates(cfg: &SandboxConfig, f: &Facts) -> GateMode {
    if !cfg.enabled || !cfg.gates {
        return GateMode::Off;
    }
    let bare = |why: &str| GateMode::Bare(why.to_string());
    if f.windows {
        return bare("native Windows has no sandbox");
    }
    if f.macos {
        return if f.sandbox_exec {
            GateMode::Seatbelt
        } else {
            bare("sandbox-exec was not found")
        };
    }
    if !f.bwrap {
        return bare("bubblewrap is not installed");
    }
    if !f.bwrap_runs {
        return bare("the system blocks bubblewrap, often AppArmor");
    }
    GateMode::Bwrap
}

/// [`judge_gates`] of the once-per-process [`probe`].
pub fn gate_mode(cfg: &SandboxConfig) -> GateMode {
    static F: OnceLock<Facts> = OnceLock::new();
    judge_gates(cfg, F.get_or_init(probe))
}

/// What `harness doctor` prints about gates; the second value is true when it is a red warning.
pub fn gates_doctor_line(cfg: &SandboxConfig, mode: &GateMode) -> (String, bool) {
    match mode {
        GateMode::Off if !cfg.enabled => ("gates: not sandboxed (the sandbox is off)".into(), false),
        GateMode::Off => ("gates: not sandboxed ([sandbox] gates = false)".into(), false),
        GateMode::Bwrap | GateMode::Seatbelt => (
            format!(
                "gates: sandboxed ({}; writes only in the project, .harness/tmp and allow_write; {})",
                mode.label(),
                if cfg.gates_network {
                    "network allowed by gates_network"
                } else {
                    "no network"
                }
            ),
            false,
        ),
        GateMode::Bare(why) => (
            format!(
                "WARNING: gates run without a sandbox ({why}). Test and build commands the harness runs have your full rights and network.{}",
                if cfg.fail_if_unavailable {
                    " Gates will stop, as fail_if_unavailable asks."
                } else {
                    ""
                }
            ),
            true,
        ),
    }
}

/// What a gate command may touch: the same rules the agent's sandbox gets, resolved to real
/// folders (`~` expanded, links followed, missing folders left out).
#[derive(Debug, Clone, PartialEq)]
pub struct GateRules {
    pub root: PathBuf,
    pub writable: Vec<PathBuf>,
    pub read_only: Vec<PathBuf>,
    /// Neither readable nor writable: credentials, for an agent that has the network open.
    pub hidden: Vec<PathBuf>,
    pub network: bool,
}

fn expand_home(p: &str, home: Option<&Path>) -> Option<PathBuf> {
    match p.strip_prefix("~/") {
        Some(rest) => home.map(|h| h.join(rest)),
        None if p == "~" => home.map(Path::to_path_buf),
        None => Some(PathBuf::from(p)),
    }
}

fn existing(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for p in paths {
        if let Ok(c) = p.canonicalize() {
            if !out.contains(&c) {
                out.push(c);
            }
        }
    }
    out
}

impl GateRules {
    pub fn resolve(cfg: &SandboxConfig, ws: &Workspace) -> GateRules {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let paths =
            |l: &[String]| existing(l.iter().filter_map(|p| expand_home(p, home.as_deref())));
        let tmp = ensure_tmp(ws);
        let mut writable = vec![ws.root.clone(), tmp];
        writable.extend(
            cfg.allow_write
                .iter()
                .filter_map(|p| expand_home(p, home.as_deref())),
        );
        GateRules {
            hidden: Vec::new(),
            root: ws.root.canonicalize().unwrap_or_else(|_| ws.root.clone()),
            writable: existing(writable),
            read_only: paths(&cfg.deny_write),
            network: cfg.gates_network,
        }
    }
}

/// The `bwrap` arguments (everything after `bwrap`) that run `sh -c cmd` under [`GateRules`]:
/// the whole machine read-only, writes only in the writable folders (read-only folders on top of
/// them again: deny beats allow), no network unless asked, gone with its parent. Pure.
pub fn bwrap_args(r: &GateRules, cmd: &str) -> Vec<String> {
    bwrap_wrap(r, &["sh".into(), "-c".into(), cmd.into()])
}

/// [`bwrap_args`] for any command line.
pub fn bwrap_wrap(r: &GateRules, argv: &[String]) -> Vec<String> {
    let s = |p: &Path| p.display().to_string();
    let mut a: Vec<String> = ["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"]
        .map(String::from)
        .to_vec();
    for w in &r.writable {
        a.extend(["--bind".into(), s(w), s(w)]);
    }
    for d in &r.read_only {
        a.extend(["--ro-bind".into(), s(d), s(d)]);
    }
    for w in inside_read_only(r) {
        a.extend(["--bind".into(), s(w), s(w)]);
    }
    for h in &r.hidden {
        if h.is_dir() {
            a.extend(["--tmpfs".into(), s(h)]);
        } else {
            a.extend(["--ro-bind".into(), "/dev/null".into(), s(h)]);
        }
    }
    a.extend(
        [
            "--unshare-user",
            "--unshare-pid",
            "--unshare-ipc",
            "--new-session",
            "--die-with-parent",
        ]
        .map(String::from),
    );
    if !r.network {
        a.push("--unshare-net".into());
    }
    a.extend(["--chdir".into(), s(&r.root)]);
    a.extend(argv.iter().cloned());
    a
}

/// Writable folders that lie inside a read-only one (`.harness/tmp` in `.harness`): they are
/// mounted again after it, since the later mount wins.
fn inside_read_only(r: &GateRules) -> impl Iterator<Item = &PathBuf> {
    r.writable
        .iter()
        .filter(|w| r.read_only.iter().any(|d| w.starts_with(d) && *w != d))
}

fn sb_quote(p: &Path) -> String {
    format!(
        "\"{}\"",
        p.display()
            .to_string()
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
    )
}

/// The Seatbelt profile (for `sandbox-exec -p`) with the same rules. Later rules win in Seatbelt,
/// so the read-only folders come after the writable ones. Pure. Untested on a real Mac.
pub fn seatbelt_profile(r: &GateRules) -> String {
    let mut p = String::from("(version 1)\n(allow default)\n(deny file-write*)\n");
    p.push_str("(allow file-write* (literal \"/dev/null\") (literal \"/dev/dtracehelper\") (regex #\"^/dev/tty\") (regex #\"^/dev/fd/\"))\n");
    for w in &r.writable {
        p.push_str(&format!("(allow file-write* (subpath {}))\n", sb_quote(w)));
    }
    for d in &r.read_only {
        p.push_str(&format!("(deny file-write* (subpath {}))\n", sb_quote(d)));
    }
    for w in inside_read_only(r) {
        p.push_str(&format!("(allow file-write* (subpath {}))\n", sb_quote(w)));
    }
    for h in &r.hidden {
        p.push_str(&format!("(deny file-read* (subpath {}))\n", sb_quote(h)));
    }
    if !r.network {
        p.push_str("(deny network*)\n");
        p.push_str("(allow network* (local ip \"localhost:*\") (remote ip \"localhost:*\") (remote unix-socket))\n");
    }
    p
}

/// The environment a gate command gets: the harness's own, like the agent's shell, with
/// `TMPDIR` as the agent has it and the harness's and Claude's own variables removed (the agent's
/// shell does not see them). Returns (variables to set, names to remove).
pub fn gate_env(ws: &Workspace) -> (Vec<(String, String)>, Vec<String>) {
    let tmp = tmp_dir(ws).display().to_string();
    let names: &[&str] = if cfg!(windows) {
        &["TMPDIR", "TEMP", "TMP"]
    } else {
        &["TMPDIR"]
    };
    let set = names.iter().map(|n| (n.to_string(), tmp.clone())).collect();
    let remove = std::env::vars_os()
        .filter_map(|(k, _)| k.into_string().ok())
        .filter(|k| k.starts_with("HARNESS_") || k.starts_with("CLAUDE_") || k == "CLAUDECODE")
        .collect();
    (set, remove)
}

/// The command that runs `cmd` as a gate: wrapped for `mode`, in the workspace root, with
/// [`gate_env`]. For [`GateMode::Off`] and [`GateMode::Bare`] it is plain `sh -c`.
pub fn gate_command(cfg: &SandboxConfig, ws: &Workspace, mode: &GateMode, cmd: &str) -> Command {
    let mut c = match mode {
        GateMode::Bwrap => {
            let mut c = Command::new("bwrap");
            c.args(bwrap_args(&GateRules::resolve(cfg, ws), cmd));
            c
        }
        GateMode::Seatbelt => {
            let r = GateRules::resolve(cfg, ws);
            let mut c = Command::new(SANDBOX_EXEC);
            c.args(["-p", &seatbelt_profile(&r), "sh", "-c", cmd]);
            c.current_dir(&r.root);
            c
        }
        GateMode::Off | GateMode::Bare(_) => {
            let mut c = Command::new("sh");
            c.args(["-c", cmd]);
            c
        }
    };
    let (set, remove) = gate_env(ws);
    for k in remove {
        c.env_remove(k);
    }
    c.envs(set);
    if *mode != GateMode::Bwrap {
        c.current_dir(&ws.root);
    }
    c
}

/// What `harness` runs an agent that has no hooks of its own in (the `pi` agent): the gate
/// sandbox with the network open, since the agent talks to its model server, and the files the
/// harness keeps in `.harness/` read-only, which Claude's rules and write guard otherwise protect.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentSandbox {
    pub mode: GateMode,
    pub rules: GateRules,
}

impl AgentSandbox {
    /// The sandbox this machine gives an agent. `Err` when it cannot start and
    /// `fail_if_unavailable` says not to run without one.
    pub fn resolve(cfg: &SandboxConfig, ws: &Workspace, hide: &[String]) -> Result<Self, String> {
        let wanted = SandboxConfig {
            gates: true,
            ..cfg.clone()
        };
        Self::with_mode(cfg, ws, gate_mode(&wanted), hide)
    }

    /// [`Self::resolve`] with the mode given (tests simulate a machine without a sandbox).
    pub fn with_mode(
        cfg: &SandboxConfig,
        ws: &Workspace,
        mode: GateMode,
        hide: &[String],
    ) -> Result<Self, String> {
        if let Some(w) = mode.warning() {
            if cfg.fail_if_unavailable {
                return Err(format!(
                    "{w} fail_if_unavailable is set, so the agent was not started."
                ));
            }
            eprintln!("warning: {w}");
        }
        let mut rules = GateRules::resolve(cfg, ws);
        rules.network = true;
        rules.hidden = secret_paths(&rules.root);
        rules
            .hidden
            .extend(existing(hide.iter().map(|h| ws.root.join(h))));
        // Everything the harness keeps is read-only, files made during the call included; only
        // its scratch folder stays writable (mounted again on top).
        rules.read_only.extend(ws.dir().canonicalize().ok());
        Ok(Self { mode, rules })
    }

    /// `binary` and `args` as they must be run to be inside the sandbox.
    pub fn wrap(&self, binary: &str, args: &[String]) -> (String, Vec<String>) {
        let mut line = vec![binary.to_string()];
        line.extend(args.iter().cloned());
        match self.mode {
            GateMode::Bwrap => ("bwrap".into(), bwrap_wrap(&self.rules, &line)),
            GateMode::Seatbelt => {
                let mut a = vec!["-p".into(), seatbelt_profile(&self.rules)];
                a.extend(line);
                (SANDBOX_EXEC.into(), a)
            }
            GateMode::Off | GateMode::Bare(_) => (binary.to_string(), args.to_vec()),
        }
    }
}

/// What the Claude deny list keeps from Claude (`Read(~/.ssh/**)`, `.env`, ...) and an agent
/// without hooks must not see either: it has the network open, so a readable secret could leave.
fn secret_paths(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(h) = std::env::var_os("HOME").map(PathBuf::from) {
        for p in [
            ".ssh",
            ".aws",
            ".gnupg",
            ".config/gh",
            ".git-credentials",
            ".netrc",
        ] {
            out.push(h.join(p));
        }
    }
    if let Ok(rd) = std::fs::read_dir(root) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n == ".env" || n.starts_with(".env.") {
                out.push(e.path());
            }
        }
    }
    existing(out)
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
    fn rules(net: bool) -> GateRules {
        GateRules {
            hidden: Vec::new(),
            root: "/w".into(),
            writable: vec!["/w".into(), "/w/.harness/tmp".into(), "/h/.cache".into()],
            read_only: vec!["/h/.cargo/bin".into()],
            network: net,
        }
    }

    #[test]
    fn bwrap_args_are_read_only_root_with_writable_holes_and_no_network() {
        let a = bwrap_args(&rules(false), "echo hi");
        let j = a.join(" ");
        assert!(
            j.starts_with("--ro-bind / / --dev /dev --proc /proc "),
            "{j}"
        );
        assert!(
            j.contains(
                "--bind /w /w --bind /w/.harness/tmp /w/.harness/tmp --bind /h/.cache /h/.cache"
            ),
            "{j}"
        );
        // deny beats allow: the read-only bind comes after the writable ones
        assert!(
            j.find("--bind /h/.cache").unwrap() < j.find("--ro-bind /h/.cargo/bin").unwrap(),
            "{j}"
        );
        for f in [
            "--unshare-net",
            "--die-with-parent",
            "--unshare-pid",
            "--new-session",
        ] {
            assert!(a.iter().any(|x| x == f), "{f} in {j}");
        }
        assert!(j.ends_with("--chdir /w sh -c echo hi"), "{j}");
        assert_eq!(a.last().unwrap(), "echo hi");
        assert!(!bwrap_args(&rules(true), "x")
            .iter()
            .any(|x| x == "--unshare-net"));
    }

    #[test]
    fn seatbelt_profile_denies_writes_then_allows_the_same_folders() {
        let p = seatbelt_profile(&rules(false));
        assert!(
            p.starts_with("(version 1)\n(allow default)\n(deny file-write*)\n"),
            "{p}"
        );
        assert!(p.contains("(allow file-write* (subpath \"/w\"))"), "{p}");
        assert!(
            p.contains("(allow file-write* (subpath \"/h/.cache\"))"),
            "{p}"
        );
        assert!(
            p.find("subpath \"/h/.cache\"").unwrap()
                < p.find("(deny file-write* (subpath \"/h/.cargo/bin\"))")
                    .unwrap(),
            "{p}"
        );
        assert!(p.contains("(deny network*)"), "{p}");
        assert!(!seatbelt_profile(&rules(true)).contains("network"));
        let q = seatbelt_profile(&GateRules {
            writable: vec!["/a\"b".into()],
            ..rules(true)
        });
        assert!(q.contains("\"/a\\\"b\""), "{q}");
    }

    #[test]
    fn gate_mode_follows_config_and_facts() {
        let cfg = SandboxConfig::default();
        let linux = Facts {
            bwrap: true,
            bwrap_runs: true,
            ..Facts::default()
        };
        assert_eq!(judge_gates(&cfg, &linux), GateMode::Bwrap);
        // socat is not needed for gates
        assert_eq!(
            judge_gates(
                &cfg,
                &Facts {
                    socat: false,
                    ..linux.clone()
                }
            ),
            GateMode::Bwrap
        );
        assert!(matches!(
            judge_gates(
                &cfg,
                &Facts {
                    bwrap_runs: false,
                    ..linux.clone()
                }
            ),
            GateMode::Bare(_)
        ));
        assert!(matches!(
            judge_gates(
                &cfg,
                &Facts {
                    bwrap: false,
                    ..linux.clone()
                }
            ),
            GateMode::Bare(_)
        ));
        let win = Facts {
            windows: true,
            ..Facts::default()
        };
        let m = judge_gates(&cfg, &win);
        assert!(m.warning().unwrap().contains("without a sandbox"));
        let (line, red) = gates_doctor_line(&cfg, &m);
        assert!(
            red && line.starts_with("WARNING: gates run without a sandbox"),
            "{line}"
        );
        let mac = Facts {
            macos: true,
            sandbox_exec: true,
            ..Facts::default()
        };
        assert_eq!(judge_gates(&cfg, &mac), GateMode::Seatbelt);
        let off = SandboxConfig {
            gates: false,
            ..cfg.clone()
        };
        assert_eq!(judge_gates(&off, &linux), GateMode::Off);
        assert_eq!(
            judge_gates(
                &SandboxConfig {
                    enabled: false,
                    ..cfg
                },
                &win
            ),
            GateMode::Off
        );
    }

    #[test]
    fn gate_env_drops_harness_and_claude_variables_and_sets_tmpdir() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::env::set_var("HARNESS_GATE_TEST_X", "1");
        std::env::set_var("CLAUDE_GATE_TEST_X", "1");
        let (set, remove) = gate_env(&ws);
        assert!(remove.contains(&"HARNESS_GATE_TEST_X".to_string()));
        assert!(remove.contains(&"CLAUDE_GATE_TEST_X".to_string()));
        assert!(!remove.contains(&"PATH".to_string()));
        assert!(set.iter().any(|(k, v)| k == "TMPDIR" && v.ends_with("tmp")));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_gate_cannot_write_outside_the_workspace_but_can_inside() {
        use crate::flow::{check_ok, run_check, CheckResult};
        use crate::workflow::Expect;
        use std::time::Duration;
        if !judge_gates(&SandboxConfig::default(), &probe()).eq(&GateMode::Bwrap) {
            eprintln!("skipped: bwrap cannot run on this machine");
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let ws_dir = tmp.path().join("ws");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&ws_dir).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let ws = Workspace::at(&ws_dir);
        let cfg = SandboxConfig {
            allow_write: vec![],
            deny_write: vec![],
            ..SandboxConfig::default()
        };
        let log = ws_dir.join("log.txt");
        let t = Duration::from_secs(20);
        let run = |cmd: &str| run_check(&ws, &cfg, cmd, &log, t).unwrap();
        let inside = run("echo x > inside.txt && echo y > \"$TMPDIR/t.txt\"");
        assert!(
            check_ok(Expect::Pass, inside),
            "{inside:?}: {}",
            std::fs::read_to_string(&log).unwrap()
        );
        assert!(
            ws_dir.join("inside.txt").exists() && ws_dir.join(".harness/tmp/t.txt").exists()
                || ws.dir().join("tmp/t.txt").exists()
        );
        let bad = run(&format!("echo x > {}/evil.txt", outside.display()));
        assert_ne!(bad, CheckResult::Exit(0));
        assert!(!outside.join("evil.txt").exists());
        // no network: not even resolving a name or connecting out
        let net = run("(exec 3<>/dev/tcp/1.1.1.1/53) 2>/dev/null");
        assert!(!check_ok(Expect::Pass, net));
    }

    /// Ctrl+C: the stop path signals every tracked group; a sandboxed gate (bwrap and its
    /// child) must die with it, leaving nothing behind.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_sandboxed_gate_that_sleeps_is_killed_by_the_stop_path() {
        use crate::flow::{run_check, CheckResult};
        use std::time::{Duration, Instant};
        if !judge_gates(&SandboxConfig::default(), &probe()).eq(&GateMode::Bwrap) {
            eprintln!("skipped: bwrap cannot run on this machine");
            return;
        }
        let marker = "sleep 987.654";
        let alive = || {
            std::fs::read_dir("/proc")
                .unwrap()
                .flatten()
                .filter_map(|e| std::fs::read(e.path().join("cmdline")).ok())
                .any(|c| String::from_utf8_lossy(&c).contains(marker))
        };
        let tmp = tempfile::tempdir().unwrap();
        let ws_dir = tmp.path().join("ws");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let log = ws_dir.join("log.txt");
        let runner = {
            let ws_dir = ws_dir.clone();
            let log = log.clone();
            std::thread::spawn(move || {
                let ws = Workspace::at(&ws_dir);
                run_check(
                    &ws,
                    &SandboxConfig::default(),
                    &format!("{marker} & wait"),
                    &log,
                    Duration::from_secs(120),
                )
                .unwrap()
            })
        };
        let start = Instant::now();
        while !alive() {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "gate never started"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        // What stop_now does, for this gate's group only (other tests may track their own).
        let find = || -> Vec<u32> {
            crate::stop::tracked()
                .into_iter()
                .filter(|g| {
                    std::fs::read(format!("/proc/{g}/cmdline"))
                        .map(|c| String::from_utf8_lossy(&c).contains(marker))
                        .unwrap_or(false)
                })
                .collect()
        };
        let mut mine = find();
        while mine.is_empty() && start.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(50));
            mine = find();
        }
        assert_eq!(mine.len(), 1, "the sandboxed gate is tracked: {mine:?}");
        crate::engine::kill_group(mine[0]);
        let result = runner.join().unwrap();
        assert_ne!(result, CheckResult::Exit(0));
        let start = Instant::now();
        while alive() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "the sleeper outlived the stop"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn an_agent_is_refused_without_a_sandbox_when_fail_if_unavailable_asks() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        let broken = GateMode::Bare("bubblewrap is not installed".into());
        let strict = SandboxConfig {
            fail_if_unavailable: true,
            ..SandboxConfig::default()
        };
        let err = AgentSandbox::with_mode(&strict, &ws, broken.clone(), &[]).unwrap_err();
        assert!(
            err.contains("bubblewrap is not installed") && err.contains("fail_if_unavailable"),
            "{err}"
        );
        let lax = SandboxConfig {
            fail_if_unavailable: false,
            ..strict
        };
        let sb = AgentSandbox::with_mode(&lax, &ws, broken, &[]).unwrap();
        // Run bare, as the owner allowed: the command is left as it is.
        assert_eq!(
            sb.wrap("pi", &["-x".into()]),
            ("pi".into(), vec!["-x".into()])
        );
    }

    #[test]
    fn an_agents_sandbox_keeps_the_network_and_the_harness_files_read_only() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::fs::create_dir_all(ws.dir().join("tasks")).unwrap();
        let sb =
            AgentSandbox::with_mode(&SandboxConfig::default(), &ws, GateMode::Bwrap, &[]).unwrap();
        assert!(sb.rules.network);
        let (bin, args) = sb.wrap("pi", &["--mode".into(), "json".into()]);
        assert_eq!(bin, "bwrap");
        assert!(!args.contains(&"--unshare-net".to_string()));
        assert_eq!(&args[args.len() - 3..], ["pi", "--mode", "json"]);
        // The whole folder is read-only, so a file made during the call cannot be written either;
        // the scratch folder is writable again on top of it.
        let harness = ws.dir().canonicalize().unwrap();
        assert!(sb.rules.read_only.contains(&harness));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "--bind" && w[1].ends_with("tmp")));
    }

    #[test]
    fn a_sandboxed_agent_writes_in_the_workspace_but_not_to_the_harness_files() {
        if !probe().bwrap_runs {
            eprintln!("skipped: bwrap cannot run on this machine");
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        std::fs::write(ws.dir().join("harness.toml"), "x").unwrap();
        let sb =
            AgentSandbox::with_mode(&SandboxConfig::default(), &ws, GateMode::Bwrap, &[]).unwrap();
        let script =
            "echo a > made.txt && ! echo b > .harness/harness.toml && ! echo d > .harness/new.txt && echo c > .harness/tmp/s.txt";
        let (bin, args) = sb.wrap("sh", &["-c".into(), script.into()]);
        let status = Command::new(bin)
            .args(args)
            .current_dir(tmp.path())
            .status()
            .unwrap();
        assert!(status.success());
        assert!(tmp.path().join("made.txt").exists());
        assert_eq!(
            std::fs::read_to_string(ws.dir().join("harness.toml")).unwrap(),
            "x"
        );
    }

    #[test]
    fn a_blind_folder_is_empty_to_the_agent_and_still_there_for_the_gates() {
        if !probe().bwrap_runs {
            eprintln!("skipped: bwrap cannot run on this machine");
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::fs::create_dir_all(tmp.path().join("rtl")).unwrap();
        std::fs::write(tmp.path().join("rtl/dut.sv"), "secret design").unwrap();
        let sb = AgentSandbox::with_mode(
            &SandboxConfig::default(),
            &ws,
            GateMode::Bwrap,
            &["rtl".to_string()],
        )
        .unwrap();
        let (bin, args) = sb.wrap("sh", &["-c".into(), "cat rtl/dut.sv; ls rtl".into()]);
        let out = Command::new(bin)
            .args(args)
            .current_dir(tmp.path())
            .output()
            .unwrap();
        assert!(out.stdout.is_empty(), "{out:?}");
        assert!(tmp.path().join("rtl/dut.sv").exists());
    }

    #[test]
    fn an_agent_with_the_network_cannot_read_secrets() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(".env"), "KEY=1").unwrap();
        let hidden = secret_paths(tmp.path());
        assert!(hidden.iter().any(|p| p.ends_with(".env")));
        let mut r = rules(true);
        r.hidden = hidden.clone();
        let a = bwrap_wrap(&r, &["true".into()]);
        assert!(a
            .windows(3)
            .any(|w| w[0] == "--ro-bind" && w[1] == "/dev/null"));
        assert!(seatbelt_profile(&r).contains("(deny file-read* (subpath"));
        if probe().bwrap_runs {
            let out = Command::new("bwrap")
                .args(bwrap_wrap(
                    &r,
                    &["sh".into(), "-c".into(), "cat .env".into()],
                ))
                .current_dir(tmp.path())
                .output()
                .unwrap();
            assert!(out.stdout.is_empty());
        }
    }
}
