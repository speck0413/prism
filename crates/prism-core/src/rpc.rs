//! The `prism rpc` wire protocol and the per-OS facts both ends need.
//!
//! Messages are newline-delimited JSON-RPC 2.0 on stdin and stdout. A client starts `prism rpc`
//! on the host over ssh, sends requests, and reads responses and notifications. Everything is
//! passed as JSON, never through a shell, so the shell on the host (sh, cmd, PowerShell) does not
//! matter. This module has the message shapes, the typed errors, and pure path logic that is unit
//! tested on every OS; the server is `crates/prism/src/rpc.rs`, the client `remote.rs`.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Bumped when a message changes shape. The client and the host must agree.
pub const PROTOCOL: u32 = 1;

/// Every method the server answers.
pub const METHODS: &[&str] = &[
    "hello",
    "init",
    "status",
    "sessions",
    "session.start",
    "session.attach",
    "session.detach",
    "session.send",
    "session.control",
    "session.model",
    "upload.stage",
    "upload.discard",
    "chats",
    "chat.delete",
    "chat.info",
    "chat.choices",
    "slash.list",
    "run",
    "logs",
    "context",
    "runs",
    "run.state",
    "run.record",
    "checkup",
    "checkup.selftest",
    "ws.watch",
    "settings.get",
    "settings.set",
    "settings.add",
    "settings.remove",
    "settings.trust",
    "settings.pin",
    "reload",
    "context.items",
    "context.item",
    "files.list",
    "files.read",
    "files.search",
    "git.status",
    "git.diff",
    "git.log",
    "git.show",
    "git.uncommitted",
    "git.commit_mine",
    "plan.list",
    "plan.get",
    "plan.start",
    "plan.send",
    "plan.answer",
    "plan.accept",
    "board.get",
    "cards.act",
    "cards.ask",
    "build.start",
    "build.stop",
    "projects.add",
    "projects.create",
    "projects.kind",
    "projects.remove",
    "fs.dirs",
    "projects.likely",
    "projects.clone",
];

/// The typed reasons a request fails. The wire name is in `error.data.type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// The folder has no `.prism/` yet (`init` creates it).
    NotInitialised,
    /// `claude` was not found or does not run on the host.
    ClaudeMissing,
    PiMissing,
    CodexMissing,
    OpenCodeMissing,
    /// `claude` is installed but not signed in; sign in on the host yourself.
    NotSignedIn,
    /// The path is empty, relative, or not a directory.
    BadPath,
    /// No such session, or no such log.
    NotFound,
    /// A parameter is missing or has the wrong type.
    BadParams,
    /// The session already stopped or failed; nothing can be sent to it.
    SessionEnded,
    /// No input was admitted. Keep the queue and retry with the same cid.
    SessionRetry,
    /// The client speaks a protocol this host does not.
    Version,
    /// The method does not exist.
    UnknownMethod,
    /// Anything else; the message says what.
    Internal,
}

impl ErrorKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::NotInitialised => "not_initialised",
            Self::ClaudeMissing => "claude_missing",
            Self::PiMissing => "pi_missing",
            Self::CodexMissing => "codex_missing",
            Self::OpenCodeMissing => "opencode_missing",
            Self::NotSignedIn => "not_signed_in",
            Self::BadPath => "bad_path",
            Self::NotFound => "not_found",
            Self::BadParams => "bad_params",
            Self::SessionEnded => "session_ended",
            Self::SessionRetry => "session_retry",
            Self::Version => "version",
            Self::UnknownMethod => "unknown_method",
            Self::Internal => "internal",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        [
            Self::NotInitialised,
            Self::ClaudeMissing,
            Self::PiMissing,
            Self::CodexMissing,
            Self::OpenCodeMissing,
            Self::NotSignedIn,
            Self::BadPath,
            Self::NotFound,
            Self::BadParams,
            Self::SessionEnded,
            Self::SessionRetry,
            Self::Version,
            Self::UnknownMethod,
            Self::Internal,
        ]
        .into_iter()
        .find(|k| k.name() == name)
    }

    pub fn missing_harness(self) -> Option<&'static str> {
        match self {
            Self::ClaudeMissing => Some("claude"),
            Self::PiMissing => Some("pi"),
            Self::CodexMissing => Some("codex"),
            Self::OpenCodeMissing => Some("opencode"),
            _ => None,
        }
    }

    /// The JSON-RPC `error.code`: the standard ones where one fits, else -32000.
    pub fn code(self) -> i64 {
        match self {
            Self::BadParams => -32602,
            Self::UnknownMethod => -32601,
            _ => -32000,
        }
    }
}

/// A failed request as the client sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub kind: ErrorKind,
    pub message: String,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for RpcError {}

impl RpcError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

pub fn request(id: u64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

pub fn notification(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "method": method, "params": params })
}

pub fn response_ok(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

pub fn response_err(id: &Value, e: &RpcError) -> Value {
    let mut data = json!({ "type": e.kind.name() });
    if let Some(key) = e.kind.missing_harness() {
        data["harness"] = key.into();
    }
    if e.kind == ErrorKind::SessionRetry {
        data["summary"] = crate::templates::message(None, "session_retry", &[]).into();
        data["action"] = crate::templates::message(None, "probe_retry", &[]).into();
    }
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": e.kind.code(), "message": e.message, "data": data }
    })
}

/// The error of a response message, if it is one.
pub fn error_of(msg: &Value) -> Option<RpcError> {
    let e = msg.get("error")?;
    let kind = e
        .pointer("/data/type")
        .and_then(Value::as_str)
        .and_then(ErrorKind::from_name)
        .unwrap_or(ErrorKind::Internal);
    let message = e.get("message").and_then(Value::as_str).unwrap_or("error");
    Some(RpcError::new(kind, message))
}

/// What `hello` returns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    /// The prism version on the host.
    pub version: String,
    /// `linux`, `macos` or `windows` (Rust's `std::env::consts::OS`).
    pub os: String,
    /// `x86_64` or `aarch64` (Rust's `std::env::consts::ARCH`).
    pub arch: String,
    /// The running prism binary.
    pub prism_path: String,
    pub claude: ClaudeInfo,
    /// Whether `claude auth status` says signed in; `null` when it could not be asked.
    #[serde(rename = "loggedIn")]
    pub logged_in: Option<bool>,
}

/// How `claude` resolves on the host, as `prism which-claude` reports it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClaudeInfo {
    pub path: Option<String>,
    pub version: Option<String>,
    /// Why it did not resolve or run.
    pub error: Option<String>,
}

// ---- where the prism binary lives on a host, per OS ----

/// How a client starts `prism rpc` on a host. Each is one ssh command string with no quoting:
/// the only shell syntax is the `~` or `%VAR%` that the host's own shell expands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Launch {
    /// `prism rpc`: prism is on the host's PATH.
    Path,
    /// `~/.local/bin/prism rpc`: the install location on Linux and macOS.
    UnixInstall,
    /// `%LOCALAPPDATA%\prism\prism.exe rpc`: the install location on Windows.
    WindowsInstall,
}

impl Launch {
    pub fn command(self) -> &'static str {
        match self {
            Self::Path => "prism rpc",
            Self::UnixInstall => "~/.local/bin/prism rpc",
            Self::WindowsInstall => "%LOCALAPPDATA%\\prism\\prism.exe rpc",
        }
    }
}

/// The host systems prism runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostOs {
    Linux,
    Macos,
    Windows,
}

impl HostOs {
    pub fn parse(os: &str) -> Option<Self> {
        match os {
            "linux" => Some(Self::Linux),
            "macos" => Some(Self::Macos),
            "windows" => Some(Self::Windows),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Linux => "linux",
            Self::Macos => "macos",
            Self::Windows => "windows",
        }
    }

    pub fn is_unix(self) -> bool {
        self != Self::Windows
    }

    pub fn install_launch(self) -> Launch {
        if self.is_unix() {
            Launch::UnixInstall
        } else {
            Launch::WindowsInstall
        }
    }
}

/// The order in which a client tries to start `prism rpc` on a host: what an earlier `hello`
/// recorded goes first, and the install location of the recorded OS is tried before the others.
pub fn launch_order(recorded: Option<(HostOs, Launch)>) -> Vec<Launch> {
    let mut order = Vec::new();
    if let Some((os, launch)) = recorded {
        order.push(launch);
        order.push(os.install_launch());
    }
    order.extend([Launch::Path, Launch::UnixInstall, Launch::WindowsInstall]);
    let mut seen = Vec::new();
    order.retain(|l| {
        let new = !seen.contains(l);
        seen.push(*l);
        new
    });
    if let Some((os, keep)) = recorded {
        // A known OS never needs the other OS's install path (unless that is what worked before).
        order.retain(|l| {
            *l == keep
                || match l {
                    Launch::UnixInstall => os.is_unix(),
                    Launch::WindowsInstall => !os.is_unix(),
                    Launch::Path => true,
                }
        });
    }
    order
}

/// Where `remote install` puts the binary on a host, as scp and ssh arguments. Paths are relative
/// to the login directory, which is the user's home on every OpenSSH server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallLayout {
    /// scp destination of the new file (a temp name next to the final one).
    pub scp_new: &'static str,
    /// ssh command creating the directory (failure is ignored: it may already exist).
    pub mkdir: &'static str,
    /// ssh command making the new file executable and moving it into place.
    pub finish: &'static str,
}

pub fn install_layout(os: HostOs) -> InstallLayout {
    if os.is_unix() {
        InstallLayout {
            scp_new: ".local/bin/prism.new",
            mkdir: "mkdir -p .local/bin",
            finish: "chmod +x .local/bin/prism.new && mv -f .local/bin/prism.new .local/bin/prism",
        }
    } else {
        InstallLayout {
            scp_new: "AppData/Local/prism/prism.exe.new",
            mkdir: "cmd /c mkdir AppData\\Local\\prism",
            finish: "cmd /c move /y AppData\\Local\\prism\\prism.exe.new AppData\\Local\\prism\\prism.exe",
        }
    }
}

/// The OS and architecture of a host as `uname -sm` prints them (`Linux x86_64`, `Darwin arm64`).
pub fn parse_uname(text: &str) -> Option<(HostOs, String)> {
    let mut it = text.split_whitespace();
    let os = match it.next()? {
        "Linux" => HostOs::Linux,
        "Darwin" => HostOs::Macos,
        _ => return None,
    };
    Some((os, normalise_arch(it.next()?)?))
}

/// The architecture of a Windows host from `%PROCESSOR_ARCHITECTURE%`.
pub fn parse_windows_arch(text: &str) -> Option<String> {
    normalise_arch(text.trim())
}

fn normalise_arch(a: &str) -> Option<String> {
    match a.to_ascii_lowercase().as_str() {
        "x86_64" | "amd64" => Some("x86_64".into()),
        "aarch64" | "arm64" => Some("aarch64".into()),
        _ => None,
    }
}

/// Whether a host's OS and architecture are those of this build.
pub fn matches_this_build(os: HostOs, arch: &str) -> bool {
    os.name() == std::env::consts::OS && arch == std::env::consts::ARCH
}

// ---- paths on the host ----

/// The user's home directory: `$HOME`, else `%USERPROFILE%`.
pub fn home_dir() -> Option<PathBuf> {
    ["HOME", "USERPROFILE"]
        .iter()
        .find_map(|k| std::env::var_os(k).filter(|v| !v.is_empty()))
        .map(PathBuf::from)
}

/// A workspace path from a request: `~`, `~/x` and `~\x` start at `home`; anything else must be
/// absolute. The path is not checked for existence.
pub fn expand_path(path: &str, home: Option<&Path>) -> Result<PathBuf, RpcError> {
    let bad = |why: &str| RpcError::new(ErrorKind::BadPath, format!("{path:?}: {why}"));
    if path.trim().is_empty() {
        return Err(bad("the path is empty"));
    }
    if path.contains('\0') {
        return Err(bad("the path has a NUL character"));
    }
    let rest = if path == "~" {
        Some("")
    } else {
        path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\"))
    };
    if let Some(rest) = rest {
        let home = home.ok_or_else(|| bad("the host has no home directory"))?;
        return Ok(if rest.is_empty() {
            home.to_path_buf()
        } else {
            home.join(rest)
        });
    }
    let p = PathBuf::from(path);
    if !p.is_absolute() {
        return Err(bad("use an absolute path, or one starting with ~/"));
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_client_can_identify_a_missing_harness_without_reading_the_message() {
        for tool in crate::checkup::INSTALLERS {
            let name = format!("{}_missing", tool.key);
            let kind = ErrorKind::from_name(&name).unwrap();
            let message = response_err(&json!(9), &RpcError::new(kind, "details"));
            assert_eq!(message["error"]["data"]["harness"], tool.key);
            assert_eq!(error_of(&message).unwrap().kind, kind);
        }
    }

    #[test]
    fn error_names_round_trip_and_ride_in_data_type() {
        for k in [
            ErrorKind::NotInitialised,
            ErrorKind::ClaudeMissing,
            ErrorKind::NotSignedIn,
            ErrorKind::BadPath,
            ErrorKind::NotFound,
            ErrorKind::BadParams,
            ErrorKind::SessionEnded,
            ErrorKind::SessionRetry,
            ErrorKind::Version,
            ErrorKind::UnknownMethod,
            ErrorKind::Internal,
        ] {
            assert_eq!(ErrorKind::from_name(k.name()), Some(k));
        }
        let msg = response_err(
            &json!(7),
            &RpcError::new(ErrorKind::NotInitialised, "run init"),
        );
        assert_eq!(msg["error"]["data"]["type"], "not_initialised");
        let e = error_of(&msg).unwrap();
        assert_eq!(
            (e.kind, e.message.as_str()),
            (ErrorKind::NotInitialised, "run init")
        );
        assert!(error_of(&response_ok(&json!(1), json!({}))).is_none());
    }

    #[test]
    fn launch_commands_have_no_quoting() {
        assert_eq!(Launch::Path.command(), "prism rpc");
        assert_eq!(Launch::UnixInstall.command(), "~/.local/bin/prism rpc");
        assert_eq!(
            Launch::WindowsInstall.command(),
            "%LOCALAPPDATA%\\prism\\prism.exe rpc"
        );
        for l in [Launch::Path, Launch::UnixInstall, Launch::WindowsInstall] {
            assert!(
                !l.command().contains(['\'', '"', ';', '&', '|', '$']),
                "{l:?}"
            );
        }
    }

    #[test]
    fn an_unknown_host_tries_path_then_both_install_locations() {
        assert_eq!(
            launch_order(None),
            [Launch::Path, Launch::UnixInstall, Launch::WindowsInstall]
        );
    }

    #[test]
    fn a_recorded_os_goes_straight_to_its_own_install_path() {
        assert_eq!(
            launch_order(Some((HostOs::Windows, Launch::WindowsInstall))),
            [Launch::WindowsInstall, Launch::Path]
        );
        assert_eq!(
            launch_order(Some((HostOs::Macos, Launch::Path))),
            [Launch::Path, Launch::UnixInstall]
        );
        assert_eq!(
            launch_order(Some((HostOs::Linux, Launch::UnixInstall))),
            [Launch::UnixInstall, Launch::Path]
        );
    }

    #[test]
    fn install_layouts_are_per_os() {
        let u = install_layout(HostOs::Linux);
        assert_eq!(u, install_layout(HostOs::Macos));
        assert!(u.finish.contains("chmod +x") && u.scp_new.starts_with(".local/bin/"));
        let w = install_layout(HostOs::Windows);
        assert!(w.scp_new.ends_with("prism.exe.new") && !w.finish.contains("chmod"));
        assert!(w.mkdir.starts_with("cmd /c"));
    }

    #[test]
    fn host_platforms_are_read_without_a_shell_on_the_host() {
        assert_eq!(
            parse_uname("Darwin arm64\n"),
            Some((HostOs::Macos, "aarch64".into()))
        );
        assert_eq!(
            parse_uname("Linux x86_64"),
            Some((HostOs::Linux, "x86_64".into()))
        );
        assert_eq!(parse_uname("Plan9 vax"), None);
        assert_eq!(parse_uname("Linux riscv64"), None);
        assert_eq!(parse_windows_arch("AMD64\r\n"), Some("x86_64".into()));
        assert_eq!(parse_windows_arch("ARM64"), Some("aarch64".into()));
        assert_eq!(parse_windows_arch("x86"), None);
        assert_eq!(HostOs::parse("windows"), Some(HostOs::Windows));
        assert_eq!(HostOs::parse("plan9"), None);
    }

    #[test]
    fn paths_expand_against_the_hosts_home_and_must_be_absolute() {
        let home = Path::new("/home/me");
        assert_eq!(expand_path("~", Some(home)).unwrap(), home);
        assert_eq!(
            expand_path("~/proj", Some(home)).unwrap(),
            Path::new("/home/me/proj")
        );
        assert_eq!(
            expand_path("~\\proj", Some(home)).unwrap(),
            Path::new("/home/me").join("proj")
        );
        for bad in ["", "  ", "rel/dir", "a\0b"] {
            assert_eq!(
                expand_path(bad, Some(home)).unwrap_err().kind,
                ErrorKind::BadPath,
                "{bad:?}"
            );
        }
        assert_eq!(
            expand_path("~/x", None).unwrap_err().kind,
            ErrorKind::BadPath
        );
        #[cfg(unix)]
        assert_eq!(
            expand_path("/srv/app", None).unwrap(),
            Path::new("/srv/app")
        );
    }
}

/// Bytes as text for the wire (standard base64): a staged file travels inside a JSON line.
pub fn b64_encode(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The bytes of [`b64_encode`]'s text; `None` when it is not valid base64.
pub fn b64_decode(text: &str) -> Option<Vec<u8>> {
    let t = text.trim_end_matches('=').as_bytes();
    if t.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(t.len() / 4 * 3 + 3);
    for c in t.chunks(4) {
        let mut n = 0u32;
        for (i, b) in c.iter().enumerate() {
            let v = match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => return None,
            };
            n |= u32::from(v) << (18 - 6 * i);
        }
        for i in 0..c.len() - 1 {
            out.push((n >> (16 - 8 * i)) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod b64_tests {
    use super::*;

    #[test]
    fn bytes_round_trip_through_the_wire_text() {
        for n in 0..70usize {
            let data: Vec<u8> = (0..n).map(|i| (i * 37 + 11) as u8).collect();
            assert_eq!(b64_decode(&b64_encode(&data)).unwrap(), data, "{n}");
        }
        assert_eq!(b64_encode(b"Man"), "TWFu");
        assert_eq!(b64_encode(b"Ma"), "TWE=");
        assert!(b64_decode("a*bc").is_none());
    }
}
