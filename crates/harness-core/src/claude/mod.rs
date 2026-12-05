//! The Claude Code CLI backend: builds the `claude` command line, parses its stream-json output
//! and runs live sessions. The only module that knows Claude's flags and wire format.

mod live;
pub mod parse;

use crate::agents;
use crate::backend::{Backend, CallSpec, Capabilities, SessionRequest, TurnHandle, TurnRequest};
use crate::engine::{self, ProcessSpec};
use crate::session::SessionHandle;
use anyhow::Result;
use std::process::Command;

/// Environment variable that overrides the `claude` binary (tests point it at a fake).
pub const BIN_ENV: &str = "HARNESS_CLAUDE_BIN";

/// Nothing is remembered unless the user asks (`harness remember`).
const NO_AUTO_MEMORY: (&str, &str) = ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1");

const ELIDED: &str = "<elided>";

/// Environment for the process: no auto memory, and the session id when the call resumes one, so
/// `harness ctx load` can tell which session asked.
fn process_env(spec: &CallSpec) -> Vec<(String, String)> {
    let mut env = vec![(NO_AUTO_MEMORY.0.to_string(), NO_AUTO_MEMORY.1.to_string())];
    if let Some(id) = &spec.resume {
        env.push((crate::context::SESSION_ENV.to_string(), id.clone()));
    }
    env
}

/// The `claude` binary to run: `$HARNESS_CLAUDE_BIN` or `claude` on PATH.
pub fn binary() -> String {
    std::env::var(BIN_ENV).unwrap_or_else(|_| "claude".to_string())
}

/// `kind = "claude-cli"`: one `claude -p` process per turn, or one long-lived process per session.
pub struct ClaudeCli {
    pub(crate) name: String,
    pub(crate) binary: String,
}

impl ClaudeCli {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            binary: binary(),
        }
    }

    pub(crate) fn process(&self, spec: &CallSpec, argv: Vec<String>) -> ProcessSpec {
        ProcessSpec {
            ws: spec.ws.clone(),
            backend: self.name.clone(),
            binary: self.binary.clone(),
            argv,
            env: process_env(spec),
            model: spec.model.clone(),
            meta: spec.meta.clone(),
            ext: spec.ext.clone(),
            parse: parse::parse_line,
        }
    }

    fn version(&self) -> String {
        match Command::new(&self.binary).arg("--version").output() {
            Ok(out) if out.status.success() => {
                String::from_utf8_lossy(&out.stdout).trim().to_string()
            }
            Ok(_) => "version check failed".into(),
            Err(e) => format!("not runnable: {e}"),
        }
    }
}

impl Backend for ClaudeCli {
    fn name(&self) -> &str {
        &self.name
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            mcp: true,
            pre_tool_hooks: true,
            resume: true,
            subagents: true,
            cost: true,
            live_input: true,
        }
    }

    fn start_turn(&self, req: &TurnRequest) -> Result<TurnHandle> {
        let argv = argv(&req.spec, Some(&req.prompt), false);
        engine::spawn_turn(self.process(&req.spec, argv))
    }

    fn start_session(&self, req: &SessionRequest) -> Result<SessionHandle> {
        live::start(self, req)
    }

    fn doctor(&self, req: &TurnRequest) -> Vec<String> {
        vec![
            format!("claude: {} ({})", self.binary, self.version()),
            format!(
                "argv: {}",
                elide(argv(&req.spec, Some(ELIDED), false)).join(" ")
            ),
        ]
    }
}

/// Arguments for `claude` (without the binary itself). `prompt` is the first message of a
/// one-shot turn; a live session passes none and feeds messages on stdin.
fn argv(spec: &CallSpec, prompt: Option<&str>, live: bool) -> Vec<String> {
    let s = |v: &str| v.to_string();
    let mut a = vec![s("-p")];
    a.extend(prompt.map(s));
    a.extend([s("--output-format"), s("stream-json")]);
    if live {
        a.extend([s("--input-format"), s("stream-json")]);
    }
    a.extend([
        s("--verbose"),
        s("--model"),
        spec.model.clone(),
        s("--system-prompt"),
        spec.system_prompt.clone(),
        s("--tools"),
        spec.tools.join(","),
        s("--setting-sources"),
        s(""),
        s("--strict-mcp-config"),
    ]);
    if let Some(path) = &spec.mcp_config {
        a.extend([s("--mcp-config"), path.display().to_string()]);
    }
    a.extend([
        s("--disable-slash-commands"),
        s("--permission-mode"),
        spec.permission_mode.clone(),
    ]);
    if !spec.allow.is_empty() {
        a.push(s("--allowedTools"));
        a.extend(spec.allow.iter().cloned());
    }
    if let Some(exe) = &spec.hook_exe {
        a.extend([s("--settings"), settings_json(exe)]);
    }
    if !spec.agents.is_empty() {
        a.extend([s("--agents"), agents::agents_json(&spec.agents).to_string()]);
    }
    if let Some(id) = &spec.resume {
        a.extend([s("--resume"), s(id)]);
    }
    a
}

/// The `--settings` value that runs `<exe> hook pre_tool` before every tool call (Claude Code's
/// PreToolUse hook; `matcher: "*"` matches all tools). Auto memory stays off.
fn settings_json(exe: &std::path::Path) -> String {
    let quoted = format!("'{}'", exe.display().to_string().replace('\'', "'\\''"));
    serde_json::json!({
        "autoMemoryEnabled": false,
        "hooks": {"PreToolUse": [{
            "matcher": "*",
            "hooks": [{"type": "command", "command": format!("{quoted} hook pre_tool")}],
        }]},
    })
    .to_string()
}

/// Replace the user prompt and system prompt values so the argv stays readable.
fn elide(mut argv: Vec<String>) -> Vec<String> {
    if let Some(i) = argv.iter().position(|a| a == "-p") {
        if argv.get(i + 1).is_some_and(|v| !v.starts_with("--")) {
            argv[i + 1] = ELIDED.into();
        }
    }
    if let Some(i) = argv.iter().position(|a| a == "--system-prompt") {
        argv[i + 1] = ELIDED.into();
    }
    argv.into_iter()
        .map(|a| if a.is_empty() { "\"\"".into() } else { a })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::Agent;
    use crate::engine::Meta;
    use crate::workspace::Workspace;
    use std::path::PathBuf;

    fn spec() -> CallSpec {
        CallSpec {
            ws: Workspace::at("/w"),
            backend: "claude".into(),
            model: "sonnet".into(),
            system_prompt: "SYS".into(),
            tools: ["Read", "Edit", "Write", "Bash"].map(String::from).to_vec(),
            allow: [
                "Bash(cargo:*)",
                "Bash(git status:*)",
                "Bash(git diff:*)",
                "Bash(ls:*)",
                "Bash(rg:*)",
            ]
            .map(String::from)
            .to_vec(),
            permission_mode: "acceptEdits".into(),
            mcp_config: None,
            enabled_mcp: vec![],
            agents: vec![],
            resume: None,
            meta: Meta::default(),
            ext: crate::ext::Extensions::none(),
            hook_exe: None,
        }
    }

    fn pos(argv: &[String], flag: &str) -> usize {
        argv.iter()
            .position(|a| a == flag)
            .unwrap_or_else(|| panic!("missing {flag}"))
    }

    #[test]
    fn default_argv_is_exact() {
        let argv = argv(&spec(), Some("hi"), false);
        let expected = [
            "-p",
            "hi",
            "--output-format",
            "stream-json",
            "--verbose",
            "--model",
            "sonnet",
            "--system-prompt",
            "SYS",
            "--tools",
            "Read,Edit,Write,Bash",
            "--setting-sources",
            "",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--permission-mode",
            "acceptEdits",
            "--allowedTools",
            "Bash(cargo:*)",
            "Bash(git status:*)",
            "Bash(git diff:*)",
            "Bash(ls:*)",
            "Bash(rg:*)",
        ];
        assert_eq!(argv, expected);
    }

    #[test]
    fn never_bypasses_permissions_or_uses_bare() {
        let argv = argv(&spec(), Some("hi"), false);
        assert!(!argv.iter().any(|a| a == "--bare" || a.contains("bypass")));
    }

    #[test]
    fn model_override_and_resume() {
        let mut sp = spec();
        sp.resume = Some("abc".into());
        sp.model = "opus".into();
        let argv = argv(&sp, Some("hi"), false);
        assert_eq!(argv[pos(&argv, "--model") + 1], "opus");
        assert_eq!(argv[pos(&argv, "--resume") + 1], "abc");
    }

    #[test]
    fn mcp_config_only_with_servers() {
        let mut s = spec();
        s.mcp_config = Some(PathBuf::from("/w/.harness/mcp.json"));
        let argv = argv(&s, Some("hi"), false);
        assert_eq!(argv[pos(&argv, "--mcp-config") + 1], "/w/.harness/mcp.json");
        assert!(argv.contains(&"--strict-mcp-config".to_string()));
    }

    #[test]
    fn agents_add_tool_and_json() {
        let mut s = spec();
        s.agents = vec![Agent {
            name: "r".into(),
            description: "d".into(),
            model: None,
            tools: None,
            subagent: true,
            backend: None,
            prompt: "p".into(),
        }];
        let argv = argv(&s, Some("hi"), false);
        assert!(argv[pos(&argv, "--agents") + 1].contains("\"r\""));
    }

    #[test]
    fn empty_allowlist_omits_flag() {
        let mut s = spec();
        s.allow.clear();
        assert!(!argv(&s, Some("hi"), false).contains(&"--allowedTools".to_string()));
    }

    #[test]
    fn pre_tool_hook_adds_settings_with_the_hook_command() {
        let mut s = spec();
        s.hook_exe = Some(PathBuf::from("/opt/my dir/harness"));
        let argv = argv(&s, Some("hi"), false);
        let v: serde_json::Value =
            serde_json::from_str(&argv[pos(&argv, "--settings") + 1]).unwrap();
        assert_eq!(v["autoMemoryEnabled"], false);
        let hook = &v["hooks"]["PreToolUse"][0];
        assert_eq!(hook["matcher"], "*");
        assert_eq!(hook["hooks"][0]["type"], "command");
        assert_eq!(
            hook["hooks"][0]["command"],
            "'/opt/my dir/harness' hook pre_tool"
        );
        assert!(!super::argv(&spec(), Some("hi"), false).contains(&"--settings".to_string()));
    }

    #[test]
    fn binary_defaults_to_claude() {
        if std::env::var(BIN_ENV).is_err() {
            assert_eq!(binary(), "claude");
        }
    }

    #[test]
    fn live_argv_has_stream_json_input_and_no_prompt() {
        let argv = argv(&spec(), None, true);
        assert_eq!(
            &argv[..5],
            [
                "-p",
                "--output-format",
                "stream-json",
                "--input-format",
                "stream-json"
            ]
        );
        assert!(!argv.contains(&"hi".to_string()));
    }

    #[test]
    fn elide_hides_prompts_and_quotes_empty_values() {
        let argv = [
            "-p",
            "secret",
            "--system-prompt",
            "long",
            "--setting-sources",
            "",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(
            elide(argv).join(" "),
            "-p <elided> --system-prompt <elided> --setting-sources \"\""
        );
    }
}
