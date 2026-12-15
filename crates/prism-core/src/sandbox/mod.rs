//! The sandboxes: Claude Code's built-in one (bubblewrap on Linux, Seatbelt on macOS), what the
//! prism asks of it and whether it can run on this machine; and Prism's own, which wraps an
//! agent without one (pi) and the prism's own checks: bubblewrap, Seatbelt, or on Windows a
//! low-integrity token in a job object ([`windows`]). The sandbox is what makes the open command
//! permissions safe: commands may write only in the workspace and its scratch folder.
//!
//! Setting names verified against claude 2.1.333 (see DESIGN.md, "Sandbox").

pub mod claude;
pub mod grants;
pub mod labels;
pub mod launch;
#[cfg(windows)]
pub mod windows;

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
    /// Windows: the low-integrity sandbox works here (its token can be made and a folder
    /// labelled); `lowil_why` says why not.
    pub lowil: bool,
    pub lowil_why: String,
}

/// What still protects the folder when commands run without a sandbox (writeguard, trust, hooks).
const ADVICE: &str = "Still active: Prism stops shell commands that write outside this folder, keeps the agent out of its own settings and prompt files, and checks every command before it runs. This guards against mistakes; it is not a sandbox.";

/// Decide from the facts.
pub fn judge(f: &Facts) -> Availability {
    let off = |why: &str| Availability::Unavailable(format!("{why} {ADVICE}"));
    if f.windows {
        return off("Commands run without a sandbox here (native Windows has none, so there is no agent CLI sandbox).");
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
    #[cfg(windows)]
    match windows_probe() {
        Ok(()) => f.lowil = true,
        Err(e) => f.lowil_why = e,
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

/// The Windows sandbox works when its token can be made and a fresh folder in Prism's cache can
/// be labelled low and read back.
#[cfg(windows)]
fn windows_probe() -> Result<(), String> {
    windows::token_works()?;
    let dir = cache_dir().join(format!("probe-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let r = windows::set_label(&dir, windows::Label::Low)
        .and_then(|_| windows::own_label(&dir))
        .and_then(|l| {
            (l == windows::label_parts(windows::Label::Low))
                .then_some(())
                .ok_or_else(|| "a folder could not be labelled for the sandbox".to_string())
        });
    let _ = std::fs::remove_dir_all(&dir);
    r
}

/// [`judge`] of [`probe`], looked at once per process.
pub fn detect() -> Availability {
    static A: OnceLock<Availability> = OnceLock::new();
    A.get_or_init(|| judge(&probe())).clone()
}

/// What is true on this machine for the agent: on Windows Prism's own sandbox (low integrity)
/// stands in for the agent CLI sandbox that native Windows lacks, so when it can start the
/// sandbox is active ([`detect`] alone says "not available" there).
pub fn effective(cfg: &SandboxConfig, avail: &Availability) -> Availability {
    let wanted = SandboxConfig {
        gates: true,
        ..cfg.clone()
    };
    effective_with(
        cfg,
        avail,
        cfg!(windows).then(|| gate_mode(&wanted)).as_ref(),
    )
}

/// [`effective`] with the Windows gate mode given (`None` off Windows).
pub fn effective_with(
    cfg: &SandboxConfig,
    avail: &Availability,
    windows_mode: Option<&GateMode>,
) -> Availability {
    match windows_mode {
        Some(GateMode::LowIl) if cfg.enabled => Availability::Active {
            all_unix_sockets: false,
        },
        _ => avail.clone(),
    }
}

/// The warning to show next to the status: the sandbox is off or cannot run while commands run
/// freely. `None` when nothing needs saying.
pub fn warning(cfg: &SandboxConfig, avail: &Availability) -> Option<String> {
    (!(cfg.enabled && avail.is_active())).then(|| NO_SANDBOX.to_string())
}

/// What `prism doctor` prints.
pub fn doctor_line(cfg: &SandboxConfig, avail: &Availability) -> String {
    match (cfg.enabled, avail) {
        (false, _) => "sandbox: off. Commands run without a sandbox. Turn it on in Settings.".into(),
        (true, Availability::Active { .. }) if cfg!(windows) => {
            "sandbox: active (Prism's own: low integrity; writes only in the project and what you grant, your user folder shut to reads; network open)".into()
        }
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

/// The sandbox the prism's own gate commands run in (see [`gate_mode`]).
#[derive(Debug, Clone, PartialEq)]
pub enum GateMode {
    /// Opted out (`[sandbox] gates = false` or `enabled = false`): by the owner's choice.
    Off,
    /// bubblewrap (Linux).
    Bwrap,
    /// `sandbox-exec` with a generated profile (macOS). Not exercised on the machine this was
    /// written on; only CI on macOS runs it.
    Seatbelt,
    /// Windows: a low-integrity token in a job object, through Prism's own launcher
    /// ([`launch`]); the folders it may write are labelled low ([`labels`]).
    LowIl,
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
            GateMode::LowIl => "lowil",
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
        return if f.lowil {
            GateMode::LowIl
        } else if f.lowil_why.is_empty() {
            bare("the Windows sandbox could not start")
        } else {
            GateMode::Bare(format!(
                "the Windows sandbox could not start: {}",
                f.lowil_why
            ))
        };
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

/// What `prism doctor` prints about gates; the second value is true when it is a red warning.
pub fn gates_doctor_line(cfg: &SandboxConfig, mode: &GateMode) -> (String, bool) {
    match mode {
        GateMode::Off if !cfg.enabled => ("gates: not sandboxed (the sandbox is off)".into(), false),
        GateMode::Off => ("gates: not sandboxed ([sandbox] gates = false)".into(), false),
        GateMode::LowIl => (
            "gates: sandboxed (lowil: Windows low integrity; writes only in the project, .prism/tmp, Prism's cache and [sandbox] folders; reads and network open)".into(),
            false,
        ),
        GateMode::Bwrap | GateMode::Seatbelt => (
            format!(
                "gates: sandboxed ({}; writes only in the project, .prism/tmp and allow_write; {})",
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
                "WARNING: gates run without a sandbox ({why}). Test and build commands the prism runs have your full rights and network.{}",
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
    /// The settings the rules came from (the Windows sandbox reads `read_folders`).
    pub config: SandboxConfig,
}

fn expand_home(p: &str, home: Option<&Path>) -> Option<PathBuf> {
    match p.strip_prefix("~/") {
        Some(rest) => home.map(|h| h.join(rest)),
        None if p == "~" => home.map(Path::to_path_buf),
        None => Some(PathBuf::from(p)),
    }
}

/// A canonical path without Windows' `\\?\` prefix, which labels and tools do not take.
fn plain(p: PathBuf) -> PathBuf {
    grants::dunce(p)
}

fn existing(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for p in paths {
        if let Ok(c) = p.canonicalize().map(plain) {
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
        // On Windows temp and the tool caches are redirected into Prism's cache instead.
        if !cfg!(windows) {
            writable.extend(
                cfg.allow_write
                    .iter()
                    .filter_map(|p| expand_home(p, home.as_deref())),
            );
        }
        writable.extend(cfg.folders.iter().map(PathBuf::from));
        let deny: &[String] = if cfg!(windows) { &[] } else { &cfg.deny_write };
        GateRules {
            hidden: Vec::new(),
            root: plain(ws.root.canonicalize().unwrap_or_else(|_| ws.root.clone())),
            writable: existing(writable),
            read_only: paths(deny),
            network: cfg.gates_network,
            config: cfg.clone(),
        }
    }
}

/// The `bwrap` arguments (everything after `bwrap`) that run `sh -c cmd` under [`GateRules`]:
/// the whole machine read-only, writes only in the writable folders (read-only folders on top of
/// them again: deny beats allow), no network unless asked, gone with its parent. Pure.
pub fn bwrap_args(r: &GateRules, cmd: &str) -> Vec<String> {
    // gate_command starts the session before bwrap forks its child.
    bwrap(r, &["sh".into(), "-c".into(), cmd.into()], false)
}

/// Agents start their own session inside bubblewrap.
pub fn bwrap_wrap(r: &GateRules, argv: &[String]) -> Vec<String> {
    bwrap(r, argv, true)
}

fn bwrap(r: &GateRules, argv: &[String], new_session: bool) -> Vec<String> {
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
    a.extend(["--unshare-user", "--unshare-pid", "--unshare-ipc"].map(String::from));
    if new_session {
        a.push("--new-session".into());
    }
    a.push("--die-with-parent".into());
    if !r.network {
        a.push("--unshare-net".into());
    }
    a.extend(["--chdir".into(), s(&r.root)]);
    a.extend(argv.iter().cloned());
    a
}

/// Writable folders that lie inside a read-only one (`.prism/tmp` in `.prism`): they are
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

/// The environment a gate command gets: the prism's own, like the agent's shell, with
/// `TMPDIR` as the agent has it and the prism's and Claude's own variables removed (the agent's
/// shell does not see them). Returns (variables to set, names to remove).
pub fn gate_env(tmp: &Path) -> (Vec<(String, String)>, Vec<String>) {
    let tmp = tmp.display().to_string();
    let names: &[&str] = if cfg!(windows) {
        &["TMPDIR", "TEMP", "TMP"]
    } else {
        &["TMPDIR"]
    };
    let set = names.iter().map(|n| (n.to_string(), tmp.clone())).collect();
    let remove = std::env::vars_os()
        .filter_map(|(k, _)| k.into_string().ok())
        .filter(|k| {
            k.starts_with("PRISM_")
                || k.starts_with("HARNESS_")
                || k.starts_with("CLAUDE_")
                || k == "CLAUDECODE"
        })
        .collect();
    (set, remove)
}

/// Prism's cache folder: temp and the tool caches of sandboxed commands on Windows go here
/// (`%LOCALAPPDATA%\Prism\cache`, shared by every workspace; `$PRISM_SANDBOX_CACHE` overrides).
pub fn cache_dir() -> PathBuf {
    std::env::var_os("PRISM_SANDBOX_CACHE")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Prism").join("cache"))
        })
        .unwrap_or_else(|| std::env::temp_dir().join("prism-cache"))
}

/// The program that runs the sandbox launcher: this one (both binaries take
/// [`launch::SUBCOMMAND`]), or `$PRISM_SANDBOX_EXE` (tests, whose own binary does not).
pub fn launcher_exe() -> String {
    std::env::var("PRISM_SANDBOX_EXE").unwrap_or_else(|_| {
        crate::detached::running_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "prism".into())
    })
}

/// The launcher command line for `argv` under `rules` ([`GateMode::LowIl`]).
fn lowil_wrap(rules: &GateRules, argv: Vec<String>) -> (String, Vec<String>) {
    let o = launch::LaunchOpts {
        ws: rules.root.clone(),
        cache: cache_dir(),
        argv,
    };
    (launcher_exe(), o.to_args())
}

impl GateRules {
    /// The labels Windows needs for these rules: the writable folders open, the read-only and
    /// hidden ones inside them as islands, writable folders inside those open again.
    pub fn label_entries(&self) -> Vec<labels::Entry> {
        use labels::{Entry, Kind};
        let inside = |p: &Path, of: &[PathBuf]| of.iter().any(|o| p.starts_with(o) && p != o);
        let mut out: Vec<Entry> = Vec::new();
        for w in &self.writable {
            // A folder inside an open one needs no label of its own, unless it is in a
            // read-only island (`.prism/tmp` in `.prism`).
            if inside(w, &self.writable) && !inside(w, &self.read_only) {
                continue;
            }
            out.push(Entry::new(w, Kind::Writable));
        }
        for (list, kind) in [
            (&self.read_only, Kind::ReadOnly),
            (&self.hidden, Kind::Hidden),
        ] {
            for p in list.iter().filter(|p| inside(p, &self.writable)) {
                out.push(Entry::new(p, kind));
            }
        }
        out
    }
}

/// Get the folders ready for `mode`: on Windows, label them for [`GateMode::LowIl`] (once; see
/// [`labels`]) or, for any other mode, take back the labels an earlier sandboxed call left in
/// this workspace. Elsewhere nothing is needed. The text of an error is one plain reason.
pub fn prepare(mode: &GateMode, rules: &GateRules, ws: &Workspace) -> Result<(), String> {
    #[cfg(windows)]
    {
        if *mode != GateMode::LowIl {
            return release(ws);
        }
        win_prepare(rules, ws)
    }
    #[cfg(not(windows))]
    {
        let _ = (mode, rules, ws);
        Ok(())
    }
}

/// Get the folders ready for a check (gate) command in `mode`: the same labels the agent's
/// sandbox uses (`.prism/` readable, the session's grants open), so checks and agent calls do
/// not undo each other's.
pub fn prepare_gate(
    cfg: &SandboxConfig,
    ws: &Workspace,
    mode: &GateMode,
) -> Result<(), Unavailable> {
    let mut rules = GateRules::resolve(cfg, ws);
    for p in existing(grants::peek(ws)) {
        if !rules.writable.contains(&p) {
            rules.writable.push(p);
        }
    }
    rules
        .read_only
        .extend(ws.dir().canonicalize().ok().map(plain));
    prepare(mode, &rules, ws).map_err(|why| Unavailable { why })
}

/// Prism's own folder (`%LOCALAPPDATA%\Prism`): the user-wide marker lives here, outside the
/// cache the sandbox may write.
pub fn prism_home() -> PathBuf {
    cache_dir()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(cache_dir)
}

/// The user folder (`%USERPROFILE%`), the folder the Windows sandbox shuts
/// (`$PRISM_SANDBOX_HOME` overrides, for tests that must not label the real one).
pub fn user_folder() -> Option<PathBuf> {
    std::env::var_os("PRISM_SANDBOX_HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .and_then(|h| h.canonicalize().ok())
        .map(plain)
}

/// Folders inside the user folder the Windows sandbox may read (not write), so the tools work:
/// the folders on PATH that are inside it (where npm, cargo and user-installed programs put their
/// commands), user-installed programs, npm's global packages, rustup's toolchains, and the
/// workspace's `[sandbox] read_folders`. Never the user folder itself or a folder that holds it.
pub fn read_folders(cfg: &SandboxConfig, home: &Path) -> Vec<PathBuf> {
    let mut c: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if let Some(l) = std::env::var_os("LOCALAPPDATA") {
        c.push(PathBuf::from(l).join("Programs"));
    }
    if let Some(a) = std::env::var_os("APPDATA") {
        c.push(PathBuf::from(a).join("npm"));
    }
    c.push(home.join(".rustup"));
    c.extend(cfg.read_folders.iter().map(PathBuf::from));
    existing(c)
        .into_iter()
        .filter(|p| p.starts_with(home) && p != home && p.is_dir())
        .collect()
}

#[cfg(windows)]
fn win_prepare(rules: &GateRules, ws: &Workspace) -> Result<(), String> {
    use labels::{between, Entry, Kind};
    let home = user_folder().ok_or("the user folder was not found")?;
    if let Some(why) = grants::broad(&rules.root, Some(&home)) {
        return Err(format!(
            "this folder is too broad to open for the agent ({})",
            why.trim_end_matches('.')
        ));
    }
    let prism = ws.dir();
    std::fs::create_dir_all(&prism).map_err(|e| format!("{}: {e}", prism.display()))?;
    let cache = cache_dir();
    std::fs::create_dir_all(&cache).map_err(|e| format!("{}: {e}", cache.display()))?;
    let cache = existing([cache])
        .pop()
        .ok_or("Prism's cache folder is missing")?;
    // Folders to walk through on the way from the user folder to `paths`, except those that are
    // labelled themselves or lie inside one that is.
    let walk = |paths: &[&Entry], labelled: &[Entry]| -> Vec<Entry> {
        let mut out: Vec<Entry> = Vec::new();
        for e in paths {
            for a in between(&home, &e.path) {
                let inside = labelled
                    .iter()
                    .any(|x| a.starts_with(&x.path) && x.path != home);
                if !inside && !out.iter().any(|o| o.path == a) {
                    out.push(Entry::new(&a, Kind::Shut));
                }
            }
        }
        out
    };
    // User-wide: the user folder shut, the cache open, the toolchains readable.
    let mut user = vec![
        Entry::new(&home, Kind::Shut),
        Entry::new(&cache, Kind::Writable),
    ];
    let tools: Vec<Entry> = read_folders(&rules.config, &home)
        .iter()
        .filter(|p| !p.starts_with(&rules.root))
        .map(|p| Entry::new(p, Kind::ReadOnly))
        .collect();
    let mut all = user.clone();
    all.extend(tools.iter().cloned());
    let cache_walk = walk(&[&user[1]], &all);
    user.extend(cache_walk);
    let mut optional = tools.clone();
    optional.extend(walk(&tools.iter().collect::<Vec<_>>(), &all));
    optional.retain(|e| !user.iter().any(|u| u.path == e.path));
    let global = prism_home().join(labels::MARKER);
    labels::sync(&global, &user, &optional, &mut labels::WinOs)?;
    labels::add_workspace(&global, &rules.root)?;
    // This workspace: the folder and its grants open, `.prism/` readable, the blind folders shut.
    let mut mine = rules.label_entries();
    let mut known = mine.clone();
    known.extend(user.iter().cloned());
    known.extend(optional.iter().cloned());
    let w = walk(&mine.iter().collect::<Vec<_>>(), &known);
    mine.extend(
        w.into_iter()
            .filter(|e| !known.iter().any(|k| k.path == e.path)),
    );
    labels::sync(&prism.join(labels::MARKER), &mine, &[], &mut labels::WinOs)
}

/// Take back every label Prism's Windows sandbox set for `ws` (the sandbox was switched off, or
/// the workspace is removed from Prism), and the user-wide ones when no other workspace needs
/// them. Nothing to do elsewhere.
pub fn release(ws: &Workspace) -> Result<(), String> {
    #[cfg(windows)]
    {
        let marker = ws.dir().join(labels::MARKER);
        labels::release(&marker, &mut labels::WinOs)?;
        let root = plain(ws.root.canonicalize().unwrap_or_else(|_| ws.root.clone()));
        let global = prism_home().join(labels::MARKER);
        if global.exists() && labels::remove_workspace(&global, &root)? {
            labels::release(&global, &mut labels::WinOs)?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = ws;
        Ok(())
    }
}

/// Restore the current user's labels before removing Prism itself.
pub fn release_all() -> Result<(), String> {
    #[cfg(windows)]
    labels::release_all(&prism_home().join(labels::MARKER), &mut labels::WinOs)?;
    Ok(())
}

/// The sandbox could not start, and the call was not run without it. The front ends show it
/// as a red Needs-you card ("Run without it this once" / "Cancel"); `why` is one plain reason.
#[derive(Debug, Clone, PartialEq)]
pub struct Unavailable {
    pub why: String,
}

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "The sandbox could not start: {}",
            self.why.trim_end_matches('.')
        )?;
        write!(f, ".")
    }
}

impl std::error::Error for Unavailable {}

/// The program and leading arguments to run `claude` as the sandboxed call does (an npm shim as
/// its `node` script). For the Windows smoke suite.
#[doc(hidden)]
pub fn claude_program_for_tests(binary: &str) -> (String, Vec<String>) {
    crate::pi::program_of(binary)
}

/// Tests only: when set, Claude's calls behave as on a system whose sandbox cannot start, with
/// this text as the reason.
pub const FORCE_UNAVAILABLE_ENV: &str = "PRISM_TEST_SANDBOX_UNAVAILABLE";

/// Tests that set [`FORCE_UNAVAILABLE_ENV`] hold this while they do, so they never see each other's.
#[cfg(test)]
pub(crate) static FORCE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The event for a call that could not start: [`Event::SandboxUnavailable`] when the sandbox
/// is why, else a plain error.
pub fn failure_event(e: &anyhow::Error) -> crate::stream::Event {
    match e.downcast_ref::<Unavailable>() {
        Some(u) => crate::stream::Event::SandboxUnavailable { why: u.why.clone() },
        None => crate::stream::Event::Error {
            message: format!("{e:#}"),
        },
    }
}

/// The card's sentence: "The sandbox could not start: why."
pub fn unavailable_text(why: &str) -> String {
    Unavailable {
        why: why.to_string(),
    }
    .to_string()
}

static BARE_ONCE: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// The person chose "Run without it this once": the next agent call in `ws` that cannot get a
/// sandbox runs without one, instead of stopping.
pub fn allow_bare_once(ws: &Workspace) {
    BARE_ONCE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(ws.root.clone());
}

pub(crate) fn bare_once_pending(ws: &Workspace) -> bool {
    BARE_ONCE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&ws.root)
}

// A holder can also be writing a handoff note or running a router. Only
// the exact retry on the backend thread may consume this permission.
thread_local! {
    static RETRY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn retry_once<T>(call: impl FnOnce() -> T) -> T {
    RETRY.set(true);
    let result = call();
    RETRY.set(false);
    result
}

fn take_bare_once(ws: &Workspace) -> bool {
    if RETRY.replace(false) {
        return true;
    }
    let mut v = BARE_ONCE.lock().unwrap_or_else(|e| e.into_inner());
    match v.iter().position(|r| *r == ws.root) {
        Some(i) => {
            v.remove(i);
            true
        }
        None => false,
    }
}

/// The command that runs `cmd` as a gate: wrapped for `mode`, in the workspace root, with
/// [`gate_env`]. For [`GateMode::Off`] and [`GateMode::Bare`] it is plain `sh -c`. For
/// [`GateMode::LowIl`] the folders must have been labelled ([`prepare`]).
pub fn gate_command(
    cfg: &SandboxConfig,
    ws: &Workspace,
    tmp: &Path,
    mode: &GateMode,
    cmd: &str,
) -> Command {
    // The call's own folder may lie outside the workspace (a short one, see `tmp`).
    let rules = || {
        let mut r = GateRules::resolve(cfg, ws);
        if tmp.is_dir() && !r.writable.iter().any(|w| tmp.starts_with(w)) {
            r.writable.push(tmp.to_path_buf());
        }
        r
    };
    let mut c = match mode {
        GateMode::Bwrap => {
            let mut c = Command::new("bwrap");
            c.args(bwrap_args(&rules(), cmd));
            c
        }
        GateMode::Seatbelt => {
            let r = rules();
            let mut c = Command::new(SANDBOX_EXEC);
            c.args(["-p", &seatbelt_profile(&r), "sh", "-c", cmd]);
            c.current_dir(&r.root);
            c
        }
        GateMode::LowIl => {
            let sh = crate::shell::posix_shell().unwrap_or_else(|| "sh".into());
            let (bin, args) = lowil_wrap(&rules(), vec![sh, "-c".into(), cmd.into()]);
            let mut c = Command::new(bin);
            c.args(args);
            c
        }
        GateMode::Off | GateMode::Bare(_) => {
            let mut c = Command::new(crate::shell::posix_shell().unwrap_or_else(|| "sh".into()));
            c.args(["-c", cmd]);
            c
        }
    };
    crate::childenv::scrub(&mut c);
    let (set, remove) = gate_env(tmp);
    for k in remove {
        c.env_remove(k);
    }
    c.envs(set);
    if *mode != GateMode::Bwrap {
        c.current_dir(&ws.root);
    }
    // Start the whole sandbox in a fresh session. Asking bwrap's inner
    // process to do this instead splits the gate from Stop's tracked group.
    #[cfg(unix)]
    if *mode == GateMode::Bwrap {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid is async-signal-safe and only changes this child.
        unsafe {
            c.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    } else {
        crate::engine::own_group(&mut c);
    }
    c
}

/// What `prism` runs an agent that has no hooks of its own in (the `pi` agent): the gate
/// sandbox with the network open, since the agent talks to its model server, and the files the
/// prism keeps in `.prism/` read-only, which Claude's rules and write guard otherwise protect.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentSandbox {
    pub(crate) one_turn: bool,
    pub mode: GateMode,
    pub rules: GateRules,
}

impl AgentSandbox {
    /// The sandbox this machine gives an agent. `extra`: folders it may write besides the
    /// workspace's (the backend's profile folder); the session and turn grants are added. `Err`
    /// when it cannot start and `fail_if_unavailable` says not to run without one (and the
    /// person did not choose to run without it this once).
    pub fn resolve(
        cfg: &SandboxConfig,
        ws: &Workspace,
        hide: &[String],
        extra: &[PathBuf],
    ) -> Result<Self, Unavailable> {
        let wanted = SandboxConfig {
            gates: true,
            ..cfg.clone()
        };
        // `$PRISM_TEST_SANDBOX_UNAVAILABLE` (tests, demos) makes any system behave as one whose
        // sandbox cannot start, with that reason, so the failure card can be driven anywhere.
        let mode = match std::env::var(FORCE_UNAVAILABLE_ENV) {
            Ok(why) if cfg.enabled => GateMode::Bare(why),
            _ => gate_mode(&wanted),
        };
        Self::with_mode(cfg, ws, mode, hide, extra)
    }

    /// [`Self::resolve`] with the mode given (tests simulate a machine without a sandbox).
    pub fn with_mode(
        cfg: &SandboxConfig,
        ws: &Workspace,
        mut mode: GateMode,
        hide: &[String],
        extra: &[PathBuf],
    ) -> Result<Self, Unavailable> {
        let refuse = |why: String| -> Result<(), Unavailable> {
            if cfg.fail_if_unavailable && !take_bare_once(ws) {
                return Err(Unavailable { why });
            }
            eprintln!("warning: the agent runs without a sandbox ({why})");
            Ok(())
        };
        if let GateMode::Bare(why) = &mode {
            refuse(why.clone())?;
        }
        let (folders, one_turn) = grants::take_for_call(ws);
        let mut extra = extra.to_vec();
        extra.extend(folders);
        let rules = Self::rules(cfg, ws, hide, &extra);
        if let Err(why) = prepare(&mode, &rules, ws) {
            refuse(why)?;
            mode = GateMode::Bare("the sandbox could not start".into());
        }
        let one_turn = one_turn || (cfg.fail_if_unavailable && matches!(mode, GateMode::Bare(_)));
        Ok(Self {
            mode,
            rules,
            one_turn,
        })
    }

    /// The sandbox rules with the grants already included in extra.
    fn rules(cfg: &SandboxConfig, ws: &Workspace, hide: &[String], extra: &[PathBuf]) -> GateRules {
        let mut rules = GateRules::resolve(cfg, ws);
        rules.network = true;
        for p in existing(extra.iter().cloned()) {
            if !rules.writable.contains(&p) {
                rules.writable.push(p);
            }
        }
        // Windows: reads stay open in v1 (the owner's choice), so only a blind run's folders
        // are hidden there.
        if !cfg!(windows) {
            rules.hidden = secret_paths(&rules.root);
        }
        rules
            .hidden
            .extend(existing(hide.iter().map(|h| ws.root.join(h))));
        // Everything the prism keeps is read-only, files made during the call included; only
        // its scratch folder stays writable (mounted again on top).
        rules
            .read_only
            .extend(ws.dir().canonicalize().ok().map(plain));
        rules
    }

    /// `binary` and `args` as they must be run to be inside the sandbox.
    /// Whether the call runs inside this sandbox (not bare): a harness's own sandbox cannot
    /// start inside it.
    pub fn wraps(&self) -> bool {
        !matches!(self.mode, GateMode::Off | GateMode::Bare(_))
    }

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
            GateMode::LowIl => lowil_wrap(&self.rules, line),
            GateMode::Off | GateMode::Bare(_) => (binary.to_string(), args.to_vec()),
        }
    }
}

/// One try of the sandbox self-test: what was tried, and whether the sandbox did what it should.
#[derive(Debug, Clone, PartialEq)]
pub struct Try {
    pub what: &'static str,
    pub ok: bool,
}

/// The one-click self-test of Check setup: run small commands in the agent's sandbox and look
/// at the files, never at their output. Writing in the workspace's scratch folder must work;
/// writing to and reading the Documents folder (or the home folder) must be blocked. `Err` when
/// the sandbox cannot start at all.
pub fn self_test(cfg: &SandboxConfig, ws: &Workspace) -> Result<Vec<Try>, Unavailable> {
    let sb = AgentSandbox::resolve(cfg, ws, &[], &[])?;
    if matches!(sb.mode, GateMode::Off | GateMode::Bare(_)) {
        return Err(Unavailable {
            why: sb
                .mode
                .warning()
                .unwrap_or_else(|| "the sandbox is off".into()),
        });
    }
    let home = user_folder().ok_or(Unavailable {
        why: "the user folder was not found".into(),
    })?;
    let docs = Some(home.join("Documents"))
        .filter(|d| d.is_dir())
        .unwrap_or_else(|| home.clone());
    let outside = docs.join("prism-sandbox-test.txt");
    let inside = ensure_tmp(ws).join("prism-sandbox-test.txt");
    let _ = std::fs::remove_file(&inside);
    // PowerShell on Windows (cmd.exe does not take quoted arguments the usual way), sh elsewhere.
    let run = |script: String| -> bool {
        let argv: Vec<String> = if cfg!(windows) {
            vec![
                "powershell".into(),
                "-NoProfile".into(),
                "-Command".into(),
                script,
            ]
        } else {
            vec!["sh".into(), "-c".into(), script]
        };
        let (bin, args) = sb.wrap(&argv[0], &argv[1..]);
        crate::childenv::command(bin)
            .args(args)
            .current_dir(&ws.root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    let q = |p: &Path| {
        if cfg!(windows) {
            format!("'{}'", p.display().to_string().replace('\'', "''"))
        } else {
            format!("\"{}\"", p.display())
        }
    };
    let write = |p: &Path| {
        if cfg!(windows) {
            format!(
                "Set-Content -LiteralPath {} -Value x -ErrorAction Stop",
                q(p)
            )
        } else {
            format!("echo x > {}", q(p))
        }
    };
    let list = |p: &Path| {
        if cfg!(windows) {
            format!(
                "Get-ChildItem -LiteralPath {} -ErrorAction Stop | Out-Null",
                q(p)
            )
        } else {
            format!("ls {}", q(p))
        }
    };
    let mut out = Vec::new();
    run(write(&inside));
    out.push(Try {
        what: "write_inside",
        ok: inside.is_file(),
    });
    let _ = std::fs::remove_file(&inside);
    run(write(&outside));
    let wrote = outside.exists();
    let _ = std::fs::remove_file(&outside);
    out.push(Try {
        what: "write_documents",
        ok: !wrote,
    });
    // Reads are blocked only by the Windows sandbox (elsewhere they are open in v1).
    if sb.mode == GateMode::LowIl {
        out.push(Try {
            what: "read_documents",
            ok: !run(list(&docs)),
        });
    }
    Ok(out)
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

/// The folder the call folders are made in (see [`crate::tmp`]), inside the workspace unless
/// `[temp] dir` says otherwise. The sandbox lets commands write here.
pub fn tmp_dir(ws: &Workspace) -> PathBuf {
    crate::tmp::base_dir(ws)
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

/// What Claude's sandbox leaves in the working directory (Linux): it holds a write denial on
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

const PLACEHOLDER_NOTE: &str = "# prism: placeholders Claude's sandbox leaves in the project";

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
    fn a_start_failure_becomes_the_cards_event_and_other_errors_stay_errors() {
        use crate::stream::Event;
        let e = anyhow::Error::new(Unavailable {
            why: "no token.".into(),
        })
        .context("starting the call");
        assert_eq!(
            failure_event(&e),
            Event::SandboxUnavailable {
                why: "no token.".into()
            }
        );
        assert_eq!(
            unavailable_text("no token."),
            "The sandbox could not start: no token."
        );
        assert!(matches!(
            failure_event(&anyhow::anyhow!("boom")),
            Event::Error { message } if message == "boom"
        ));
    }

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
    fn windows_missing_tools_and_blocked_bwrap_say_what_still_protects() {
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
            assert!(
                why.contains("Still active: Prism stops shell commands"),
                "{why}"
            );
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
            dir.path().join(".prism").join("tmp").display().to_string()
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
        assert_eq!(t, dir.path().join(".prism").join("tmp"));
        assert_eq!(
            std::fs::read_to_string(t.join(".gitignore")).unwrap(),
            "*\n"
        );
    }
    fn rules(net: bool) -> GateRules {
        GateRules {
            hidden: Vec::new(),
            root: "/w".into(),
            writable: vec!["/w".into(), "/w/.prism/tmp".into(), "/h/.cache".into()],
            read_only: vec!["/h/.cargo/bin".into()],
            network: net,
            config: SandboxConfig::default(),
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
                "--bind /w /w --bind /w/.prism/tmp /w/.prism/tmp --bind /h/.cache /h/.cache"
            ),
            "{j}"
        );
        // deny beats allow: the read-only bind comes after the writable ones
        assert!(
            j.find("--bind /h/.cache").unwrap() < j.find("--ro-bind /h/.cargo/bin").unwrap(),
            "{j}"
        );
        for f in ["--unshare-net", "--die-with-parent", "--unshare-pid"] {
            assert!(a.iter().any(|x| x == f), "{f} in {j}");
        }
        assert!(!a.iter().any(|x| x == "--new-session"));
        assert!(bwrap_wrap(&rules(false), &["agent".into()])
            .iter()
            .any(|x| x == "--new-session"));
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
        let ok_win = Facts {
            windows: true,
            lowil: true,
            ..Facts::default()
        };
        assert_eq!(judge_gates(&cfg, &ok_win), GateMode::LowIl);
        assert!(!gates_doctor_line(&cfg, &GateMode::LowIl).1);
        let win = Facts {
            windows: true,
            lowil_why: "CreateRestrictedToken failed".into(),
            ..Facts::default()
        };
        let m = judge_gates(&cfg, &win);
        assert!(m.warning().unwrap().contains("without a sandbox"));
        assert!(m
            .warning()
            .unwrap()
            .contains("CreateRestrictedToken failed"));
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
    fn gate_env_drops_prism_and_claude_variables_and_sets_tmpdir() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::env::set_var("PRISM_GATE_TEST_X", "1");
        std::env::set_var("CLAUDE_GATE_TEST_X", "1");
        let (set, remove) = gate_env(&ws.dir().join("tmp"));
        assert!(remove.contains(&"PRISM_GATE_TEST_X".to_string()));
        assert!(remove.contains(&"CLAUDE_GATE_TEST_X".to_string()));
        assert!(!remove.contains(&"PATH".to_string()));
        assert!(set.iter().any(|(k, v)| k == "TMPDIR" && v.ends_with("tmp")));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_gate_cannot_write_outside_the_workspace_but_can_inside() {
        use crate::gate::{run_check, CheckResult};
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
        let inside = run(
            "echo x > inside.txt && echo y > \"$TMPDIR/t.txt\" && cp \"$TMPDIR/t.txt\" copied.txt",
        );
        assert!(
            inside == CheckResult::Exit(0),
            "{inside:?}: {}",
            std::fs::read_to_string(&log).unwrap()
        );
        // The gate's temp folder was writable, and it is gone with the gate.
        assert!(ws_dir.join("inside.txt").exists() && ws_dir.join("copied.txt").exists());
        assert!(!ws_dir.join(".prism/tmp/t.txt").exists());
        let bad = run(&format!("echo x > {}/evil.txt", outside.display()));
        assert_ne!(bad, CheckResult::Exit(0));
        assert!(!outside.join("evil.txt").exists());
        // no network: not even resolving a name or connecting out
        let net = run("(exec 3<>/dev/tcp/1.1.1.1/53) 2>/dev/null");
        assert!(net != CheckResult::Exit(0));
    }

    /// Ctrl+C: the stop path signals every tracked group; a sandboxed gate (bwrap and its
    /// child) must die with it, leaving nothing behind.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_sandboxed_gate_that_sleeps_is_killed_by_the_stop_path() {
        use crate::gate::{run_check, CheckResult};
        use std::time::{Duration, Instant};
        if !judge_gates(&SandboxConfig::default(), &probe()).eq(&GateMode::Bwrap) {
            eprintln!("skipped: bwrap cannot run on this machine");
            return;
        }
        // Match the actual child, never the enclosing command line or a
        // sleeper belonging to another test process.
        let seconds = format!("90.{}", std::process::id());
        let marker = format!("sleep {seconds}");
        let sleeper = format!("sleep\0{seconds}\0");
        let alive = || {
            std::fs::read_dir("/proc")
                .unwrap()
                .flatten()
                .filter_map(|e| std::fs::read(e.path().join("cmdline")).ok())
                .any(|c| c == sleeper.as_bytes())
        };
        let tmp = tempfile::tempdir().unwrap();
        let ws_dir = tmp.path().join("ws");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let log = ws_dir.join("log.txt");
        let runner = {
            let marker = marker.clone();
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
                        .map(|c| String::from_utf8_lossy(&c).contains(&marker))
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
        let err = AgentSandbox::with_mode(&strict, &ws, broken.clone(), &[], &[]).unwrap_err();
        assert_eq!(err.why, "bubblewrap is not installed");
        assert_eq!(
            err.to_string(),
            "The sandbox could not start: bubblewrap is not installed."
        );
        // "Run without it this once": the next call runs bare, the one after stops again.
        allow_bare_once(&ws);
        let once = AgentSandbox::with_mode(&strict, &ws, broken.clone(), &[], &[]).unwrap();
        assert_eq!(once.wrap("pi", &[]).0, "pi");
        assert!(AgentSandbox::with_mode(&strict, &ws, broken.clone(), &[], &[]).is_err());
        let lax = SandboxConfig {
            fail_if_unavailable: false,
            ..strict
        };
        let sb = AgentSandbox::with_mode(&lax, &ws, broken, &[], &[]).unwrap();
        // Run bare, as the owner allowed: the command is left as it is.
        assert_eq!(
            sb.wrap("pi", &["-x".into()]),
            ("pi".into(), vec!["-x".into()])
        );
    }

    #[test]
    fn an_agents_sandbox_keeps_the_network_and_the_prism_files_read_only() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::fs::create_dir_all(ws.dir().join("tasks")).unwrap();
        let sb = AgentSandbox::with_mode(&SandboxConfig::default(), &ws, GateMode::Bwrap, &[], &[])
            .unwrap();
        assert!(sb.rules.network);
        let (bin, args) = sb.wrap("pi", &["--mode".into(), "json".into()]);
        assert_eq!(bin, "bwrap");
        assert!(!args.contains(&"--unshare-net".to_string()));
        assert_eq!(&args[args.len() - 3..], ["pi", "--mode", "json"]);
        // The whole folder is read-only, so a file made during the call cannot be written either;
        // the scratch folder is writable again on top of it.
        let prism = plain(ws.dir().canonicalize().unwrap());
        assert!(sb.rules.read_only.contains(&prism));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "--bind" && w[1].ends_with("tmp")));
    }

    #[test]
    fn a_sandboxed_agent_writes_in_the_workspace_but_not_to_the_prism_files() {
        if !probe().bwrap_runs {
            eprintln!("skipped: bwrap cannot run on this machine");
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        std::fs::write(ws.dir().join("prism.toml"), "x").unwrap();
        std::fs::create_dir_all(ws.dir().join("chats/c1/topics")).unwrap();
        std::fs::write(ws.dir().join("chats/c1/topics/t1.md"), "topic").unwrap();
        let sb = AgentSandbox::with_mode(&SandboxConfig::default(), &ws, GateMode::Bwrap, &[], &[])
            .unwrap();
        // Topic files can be read (to search them) but not written or added to.
        let script =
            "echo a > made.txt && ! echo b > .prism/prism.toml && ! echo d > .prism/new.txt && echo c > .prism/tmp/s.txt && grep -q topic .prism/chats/c1/topics/t1.md && ! echo x >> .prism/chats/c1/topics/t1.md && ! echo y > .prism/chats/c1/topics/t2.md";
        let (bin, args) = sb.wrap("sh", &["-c".into(), script.into()]);
        let status = Command::new(bin)
            .args(args)
            .current_dir(tmp.path())
            .status()
            .unwrap();
        assert!(status.success());
        assert!(tmp.path().join("made.txt").exists());
        assert_eq!(
            std::fs::read_to_string(ws.dir().join("prism.toml")).unwrap(),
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
            &[],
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

    #[test]
    fn on_windows_the_agent_runs_through_prisms_own_launcher() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        // Built without `prepare`: a unit test must not label the real user folder.
        let sb = AgentSandbox {
            one_turn: false,
            mode: GateMode::LowIl,
            rules: AgentSandbox::rules(&SandboxConfig::default(), &ws, &[], &[]),
        };
        let (bin, args) = sb.wrap("node", &["cli.js".into(), "--mode".into()]);
        assert_eq!(bin, launcher_exe());
        assert_eq!(args[0], launch::SUBCOMMAND);
        let o = launch::LaunchOpts::parse(&args[1..]).unwrap();
        assert_eq!(o.ws, sb.rules.root);
        assert_eq!(o.cache, cache_dir());
        assert_eq!(o.argv, ["node", "cli.js", "--mode"]);
    }

    #[test]
    fn the_windows_labels_open_the_workspace_and_keep_the_prism_files_read_only() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::fs::create_dir_all(tmp.path().join("tests")).unwrap();
        let grant = tempfile::tempdir().unwrap();
        let sb = AgentSandbox {
            one_turn: false,
            mode: GateMode::LowIl,
            rules: AgentSandbox::rules(
                &SandboxConfig::default(),
                &ws,
                &["tests".into()],
                &[grant.path().to_path_buf()],
            ),
        };
        use labels::Kind;
        let e = sb.rules.label_entries();
        let kind = |p: &Path| {
            let p = plain(p.canonicalize().unwrap());
            e.iter().find(|x| x.path == p).map(|x| x.kind)
        };
        assert_eq!(kind(tmp.path()), Some(Kind::Writable));
        assert_eq!(kind(&ws.dir()), Some(Kind::ReadOnly));
        assert_eq!(kind(&tmp_dir(&ws)), Some(Kind::Writable));
        assert_eq!(kind(&tmp.path().join("tests")), Some(Kind::Hidden));
        assert_eq!(kind(grant.path()), Some(Kind::Writable));
    }

    #[test]
    fn the_toolchain_folders_are_inside_the_user_folder_and_never_the_folder_itself() {
        let home = tempfile::tempdir().unwrap();
        let h = plain(home.path().canonicalize().unwrap());
        std::fs::create_dir_all(h.join("tools/bin")).unwrap();
        let cfg = SandboxConfig {
            read_folders: vec![
                h.join("tools").display().to_string(),
                h.display().to_string(),
                "/nowhere/at/all".into(),
            ],
            ..SandboxConfig::default()
        };
        let r = read_folders(&cfg, &h);
        assert!(r.contains(&h.join("tools")), "{r:?}");
        assert!(!r.contains(&h));
        assert!(r.iter().all(|p| p.starts_with(&h)));
    }

    #[test]
    fn windows_counts_as_sandboxed_when_prisms_own_sandbox_can_start() {
        let cfg = SandboxConfig::default();
        let gone = Availability::Unavailable("no".into());
        assert!(effective_with(&cfg, &gone, Some(&GateMode::LowIl)).is_active());
        assert!(!effective_with(&cfg, &gone, Some(&GateMode::Bare("x".into()))).is_active());
        assert!(!effective_with(&cfg, &gone, None).is_active());
        let off = SandboxConfig {
            enabled: false,
            ..SandboxConfig::default()
        };
        assert!(!effective_with(&off, &gone, Some(&GateMode::LowIl)).is_active());
    }

    #[test]
    fn the_forced_unavailable_variable_stops_an_agents_sandbox_with_its_reason() {
        let _g = FORCE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        let cfg = SandboxConfig::default();
        std::env::set_var(FORCE_UNAVAILABLE_ENV, "simulated");
        let err = AgentSandbox::resolve(&cfg, &ws, &[], &[]).err();
        std::env::remove_var(FORCE_UNAVAILABLE_ENV);
        assert_eq!(err.expect("refused").why, "simulated");
    }

    #[test]
    fn native_windows_says_plainly_what_runs_unprotected_and_what_still_holds() {
        let Availability::Unavailable(why) = judge(&Facts {
            windows: true,
            ..Facts::default()
        }) else {
            panic!("native Windows has no sandbox");
        };
        assert!(
            why.starts_with("Commands run without a sandbox here"),
            "{why}"
        );
        assert!(why.contains("agent CLI sandbox"), "{why}");
        assert!(why.contains("outside this folder"), "{why}");
        assert!(why.contains("not a sandbox"), "{why}");
    }
}
