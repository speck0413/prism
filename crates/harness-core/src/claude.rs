//! Building the `claude` command line for one turn.

use crate::agents::{self, Agent};
use crate::config::Config;
use crate::mcp;
use crate::prompt;
use crate::workspace::Workspace;
use anyhow::Result;
use std::path::PathBuf;

/// Environment variable that overrides the `claude` binary (tests point it at a fake).
pub const BIN_ENV: &str = "HARNESS_CLAUDE_BIN";

/// The `claude` binary to run: `$HARNESS_CLAUDE_BIN` or `claude` on PATH.
pub fn binary() -> String {
    std::env::var(BIN_ENV).unwrap_or_else(|_| "claude".to_string())
}

/// Workspace state needed to build a call.
pub struct Setup {
    pub config: Config,
    pub system_prompt: String,
    pub agents: Vec<Agent>,
    /// Set only when `mcp.json` has at least one server.
    pub mcp_config: Option<PathBuf>,
}

impl Setup {
    /// Read config, agents, MCP and the rendered system prompt from the workspace.
    pub fn load(ws: &Workspace) -> Result<Self> {
        let config = Config::load(ws)?;
        let agents: Vec<Agent> = agents::list(ws)?
            .into_iter()
            .filter(|a| a.subagent)
            .collect();
        let system_prompt = prompt::render_workspace(ws, &config, !agents.is_empty())?;
        let mcp_config = (!mcp::list(ws)?.is_empty()).then(|| ws.mcp_path());
        Ok(Self {
            config,
            system_prompt,
            agents,
            mcp_config,
        })
    }

    /// The model for a call: the override if given, else the configured one.
    pub fn model(&self, model: Option<&str>) -> String {
        model.unwrap_or(&self.config.model).to_string()
    }

    /// Arguments for `claude` (without the binary itself).
    pub fn argv(&self, prompt: &str, resume: Option<&str>, model: Option<&str>) -> Vec<String> {
        self.argv_with(prompt, resume, model, None, &[])
    }

    /// Like `argv`, with a tool list replacing the configured one and extra allow rules appended.
    pub fn argv_with(
        &self,
        prompt: &str,
        resume: Option<&str>,
        model: Option<&str>,
        tools: Option<&[String]>,
        extra_allow: &[String],
    ) -> Vec<String> {
        let s = |v: &str| v.to_string();
        let has_agents = !self.agents.is_empty();
        let mut a = vec![
            s("-p"),
            s(prompt),
            s("--output-format"),
            s("stream-json"),
            s("--verbose"),
            s("--model"),
            self.model(model),
            s("--system-prompt"),
            self.system_prompt.clone(),
            s("--tools"),
            tools
                .map_or_else(
                    || self.config.effective_tools(has_agents),
                    <[String]>::to_vec,
                )
                .join(","),
            s("--setting-sources"),
            s(""),
            s("--strict-mcp-config"),
        ];
        if let Some(path) = &self.mcp_config {
            a.extend([s("--mcp-config"), path.display().to_string()]);
        }
        a.extend([
            s("--disable-slash-commands"),
            s("--permission-mode"),
            self.config.permission_mode.clone(),
        ]);
        if !self.config.allow.is_empty() || !extra_allow.is_empty() {
            a.push(s("--allowedTools"));
            a.extend(self.config.allow.iter().chain(extra_allow).cloned());
        }
        if has_agents {
            a.extend([s("--agents"), agents::agents_json(&self.agents).to_string()]);
        }
        if let Some(id) = resume {
            a.extend([s("--resume"), s(id)]);
        }
        a
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Setup {
        Setup {
            config: Config::default(),
            system_prompt: "SYS".into(),
            agents: vec![],
            mcp_config: None,
        }
    }

    fn pos(argv: &[String], flag: &str) -> usize {
        argv.iter()
            .position(|a| a == flag)
            .unwrap_or_else(|| panic!("missing {flag}"))
    }

    #[test]
    fn default_argv_is_exact() {
        let argv = setup().argv("hi", None, None);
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
        let argv = setup().argv("hi", None, None);
        assert!(!argv.iter().any(|a| a == "--bare" || a.contains("bypass")));
    }

    #[test]
    fn model_override_and_resume() {
        let argv = setup().argv("hi", Some("abc"), Some("opus"));
        assert_eq!(argv[pos(&argv, "--model") + 1], "opus");
        assert_eq!(argv[pos(&argv, "--resume") + 1], "abc");
    }

    #[test]
    fn mcp_config_only_with_servers() {
        let mut s = setup();
        s.mcp_config = Some(PathBuf::from("/w/.harness/mcp.json"));
        let argv = s.argv("hi", None, None);
        assert_eq!(argv[pos(&argv, "--mcp-config") + 1], "/w/.harness/mcp.json");
        assert!(argv.contains(&"--strict-mcp-config".to_string()));
    }

    #[test]
    fn agents_add_tool_and_json() {
        let mut s = setup();
        s.agents = vec![Agent {
            name: "r".into(),
            description: "d".into(),
            model: None,
            tools: None,
            subagent: true,
            prompt: "p".into(),
        }];
        let argv = s.argv("hi", None, None);
        assert_eq!(
            argv[pos(&argv, "--tools") + 1],
            "Read,Edit,Write,Bash,Agent"
        );
        assert!(argv[pos(&argv, "--agents") + 1].contains("\"r\""));
    }

    #[test]
    fn empty_allowlist_omits_flag() {
        let mut s = setup();
        s.config.allow.clear();
        assert!(!s
            .argv("hi", None, None)
            .contains(&"--allowedTools".to_string()));
    }

    #[test]
    fn binary_defaults_to_claude() {
        if std::env::var(BIN_ENV).is_err() {
            assert_eq!(binary(), "claude");
        }
    }
}
