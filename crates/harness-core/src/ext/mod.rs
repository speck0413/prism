//! Embedded JavaScript extensions (QuickJS). The rest of the core sees only [`Extensions`];
//! the runtime, the host functions and the MCP/hook servers live in this module.
//! See docs/EXTENSIONS.md.

pub mod hook;
mod host;
mod runtime;
pub mod serve;

use crate::engine::DispatchRecord;
use crate::stream::Event;
use crate::tasks::Task;
use crate::workspace::Workspace;
use anyhow::{anyhow, bail, Result};
use runtime::Worker;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

/// The commented starter `harness ext new` writes; it uses every hook once.
pub const STARTER: &str = include_str!("starter.js");

/// An extension that failed to load; it is skipped.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadError {
    pub file: String,
    pub message: String,
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "extension {} failed to load: {}",
            self.file, self.message
        )
    }
}

/// One extension file and what it registered (`harness ext list`).
#[derive(Debug, Clone, PartialEq)]
pub struct ExtInfo {
    pub file: String,
    pub error: Option<String>,
    /// `tool:x`, `command:x`, `step:x`, `status`, `on:event`
    pub registered: Vec<String>,
}

/// A tool the model can call (served over MCP as `mcp__harness__<name>`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ToolDef {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub schema: Value,
}

/// A `/name` command.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CommandDef {
    pub name: String,
    #[serde(default)]
    pub description: String,
}

/// What `before_turn` handlers may edit for one call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Turn {
    pub prompt: String,
    pub model: String,
    pub tools: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PreTool {
    Allow,
    Deny(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StepResult {
    Pass,
    Fail,
    Blocked,
}

#[derive(Deserialize, Default)]
struct Registry {
    #[serde(default)]
    tools: Vec<Owned<ToolDef>>,
    #[serde(default)]
    commands: Vec<Owned<CommandDef>>,
    #[serde(default)]
    steps: Vec<StepOwner>,
    #[serde(default)]
    status: Vec<String>,
    #[serde(default)]
    on: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
struct Owned<T> {
    #[serde(flatten)]
    def: T,
    ext: String,
}

#[derive(Deserialize)]
struct StepOwner {
    kind: String,
    ext: String,
}

struct Loaded {
    worker: Option<Worker>,
    registry: Registry,
    files: Vec<ExtInfo>,
    /// The workspace whose `prompts/messages.md` words the hook denials the model reads.
    ws: Option<Workspace>,
}

/// The loaded extensions of a workspace. Cheap to clone; clones share one runtime and see
/// [`Extensions::reload`]. Hook failures are reported on stderr and never fatal.
#[derive(Clone)]
pub struct Extensions {
    state: Arc<RwLock<Arc<Loaded>>>,
}

impl std::fmt::Debug for Extensions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Extensions({} files)", self.current().files.len())
    }
}

impl Extensions {
    /// No extensions at all.
    pub fn none() -> Self {
        Self::of(Loaded {
            worker: None,
            registry: Registry::default(),
            files: Vec::new(),
            ws: None,
        })
    }

    fn of(loaded: Loaded) -> Self {
        Self {
            state: Arc::new(RwLock::new(Arc::new(loaded))),
        }
    }

    /// Load `.harness/extensions/*.js` in name order. Extensions that fail are reported and
    /// skipped.
    pub fn load(ws: &Workspace) -> (Self, Vec<LoadError>) {
        let (loaded, errors) = load_files(ws);
        (Self::of(loaded), errors)
    }

    /// Load again (after a file changed); every clone sees the result.
    pub fn reload(&self, ws: &Workspace) -> Vec<LoadError> {
        let (loaded, errors) = load_files(ws);
        if let Ok(mut s) = self.state.write() {
            *s = Arc::new(loaded);
        }
        errors
    }

    fn current(&self) -> Arc<Loaded> {
        self.state
            .read()
            .map(|s| s.clone())
            .unwrap_or_else(|p| p.into_inner().clone())
    }

    /// Run a hook call; per-handler errors become warnings on stderr.
    fn call(&self, kind: &str, arg: &Value) -> Result<Value> {
        let cur = self.current();
        let worker = cur
            .worker
            .as_ref()
            .ok_or_else(|| anyhow!("no extensions"))?;
        let answer = worker
            .call(kind, &arg.to_string())
            .map_err(|e| anyhow!(e))?;
        let v: Value = serde_json::from_str(&answer)?;
        for e in v["errors"].as_array().into_iter().flatten() {
            eprintln!(
                "warning: extension {kind} hook: {}",
                e.as_str().unwrap_or("?")
            );
        }
        Ok(v["out"].clone())
    }

    fn warn_call(&self, kind: &str, arg: &Value) -> Option<Value> {
        match self.call(kind, arg) {
            Ok(v) => Some(v),
            Err(e) => {
                eprintln!("warning: extension {kind} hook failed: {e}");
                None
            }
        }
    }

    fn has_handlers(&self, event: &str) -> bool {
        self.current()
            .registry
            .on
            .get(event)
            .is_some_and(|v| !v.is_empty())
    }

    /// One entry per extension file (loaded or not).
    pub fn list(&self) -> Vec<ExtInfo> {
        self.current().files.clone()
    }

    pub fn is_empty(&self) -> bool {
        self.current().files.is_empty()
    }

    /// Tools the model can call.
    pub fn tools(&self) -> Vec<ToolDef> {
        let cur = self.current();
        cur.registry.tools.iter().map(|t| t.def.clone()).collect()
    }

    pub fn has_pre_tool(&self) -> bool {
        self.has_handlers("pre_tool")
    }

    /// Let `before_turn` handlers edit the prompt, model and tools of one call.
    pub fn fire_before_turn(&self, turn: &mut Turn) {
        if !self.has_handlers("before_turn") {
            return;
        }
        let Some(out) = self.warn_call("before_turn", &json!(turn)) else {
            return;
        };
        match serde_json::from_value::<Turn>(out) {
            Ok(t) if !t.model.is_empty() => *turn = t,
            Ok(_) => eprintln!("warning: before_turn left an empty model; edit ignored"),
            Err(e) => eprintln!("warning: before_turn left an invalid turn ({e}); edit ignored"),
        }
    }

    /// Every normalized stream event.
    pub fn fire_event(&self, event: &Event) {
        if self.has_handlers("event") {
            if let Ok(v) = serde_json::to_value(event) {
                self.warn_call("event", &v);
            }
        }
    }

    /// A finished call's dispatch record.
    pub fn fire_after_turn(&self, record: &DispatchRecord) {
        if self.has_handlers("after_turn") {
            if let Ok(v) = serde_json::to_value(record) {
                self.warn_call("after_turn", &v);
            }
        }
    }

    /// A workflow move. `task` is the task as it was before the move.
    pub fn fire_transition(&self, task: &Task, from: &str, to: &str) {
        if self.has_handlers("transition") {
            let t =
                json!({"id": task.id, "title": task.title, "workflow": task.workflow, "state": to});
            self.warn_call("transition", &json!([t, from, to]));
        }
    }

    /// Ask the `pre_tool` handlers; the first denial wins. A handler that throws or times out
    /// denies (fail closed).
    pub fn pre_tool(&self, tool: &str, input: &Value) -> PreTool {
        if !self.has_handlers("pre_tool") {
            return PreTool::Allow;
        }
        let ws = self.current().ws.clone();
        let say =
            |key: &str, vars: &[(&str, &str)]| crate::templates::message(ws.as_ref(), key, vars);
        match self.call("pre_tool", &json!({"tool": tool, "input": input})) {
            Ok(v) if v["allow"] == json!(false) => {
                let ext = v["ext"].as_str().unwrap_or("an extension");
                PreTool::Deny(match (v["error"].as_str(), v["reason"].as_str()) {
                    (Some(error), _) => {
                        say("hook_handler_failed", &[("ext", ext), ("error", error)])
                    }
                    (None, Some(reason)) if !reason.is_empty() => reason.to_string(),
                    _ => say("hook_denied", &[("ext", ext)]),
                })
            }
            Ok(_) => PreTool::Allow,
            Err(e) => PreTool::Deny(say("hook_failed", &[("error", &e.to_string())])),
        }
    }

    pub fn commands(&self) -> Vec<CommandDef> {
        let cur = self.current();
        cur.registry
            .commands
            .iter()
            .map(|c| c.def.clone())
            .collect()
    }

    pub fn has_command(&self, name: &str) -> bool {
        self.current()
            .registry
            .commands
            .iter()
            .any(|c| c.def.name == name)
    }

    /// Run `/name args`; the returned text is for the user.
    pub fn run_command(&self, name: &str, args: &str) -> Result<String> {
        let out = self.call("command", &json!({"name": name, "args": args}))?;
        Ok(out.as_str().unwrap_or_default().to_string())
    }

    /// Workflow step kinds extensions registered.
    pub fn step_kinds(&self) -> Vec<String> {
        let cur = self.current();
        cur.registry.steps.iter().map(|s| s.kind.clone()).collect()
    }

    /// Run a registered step kind for `task`. The handler answers `pass`, `fail` or `blocked`.
    pub fn run_step(&self, kind: &str, task: &Task) -> Result<StepResult> {
        let t = json!({"id": task.id, "title": task.title, "body": task.body,
            "state": task.state, "workflow": task.workflow});
        let out = self.call("step", &json!({"kind": kind, "task": t}))?;
        match out.as_str().map(str::trim) {
            Some("pass") => Ok(StepResult::Pass),
            Some("fail") => Ok(StepResult::Fail),
            Some("blocked") => Ok(StepResult::Blocked),
            other => bail!("step {kind} must return pass, fail or blocked, got {other:?}"),
        }
    }

    /// Text segments for a status line.
    pub fn status_segments(&self) -> Vec<String> {
        if self.current().registry.status.is_empty() {
            return Vec::new();
        }
        self.warn_call("status", &json!(null))
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default()
    }

    /// Run an extension tool; the text is what the model sees.
    pub fn call_tool(&self, name: &str, args: &Value) -> Result<String> {
        let out = self.call("tool", &json!({"name": name, "args": args}))?;
        Ok(out.as_str().unwrap_or_default().to_string())
    }
}

fn load_files(ws: &Workspace) -> (Loaded, Vec<LoadError>) {
    let dir = ws.extensions_dir();
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "js"))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort();
    if names.is_empty() {
        return (
            Loaded {
                worker: None,
                registry: Registry::default(),
                files: Vec::new(),
                ws: Some(ws.clone()),
            },
            Vec::new(),
        );
    }
    let files: Vec<(String, Result<String, String>)> = names
        .iter()
        .map(|n| {
            let src = std::fs::read_to_string(dir.join(n))
                .map_err(|e| e.to_string())
                .and_then(|src| {
                    if crate::trust::is_trusted(ws, n, &src) {
                        Ok(src)
                    } else {
                        Err("not trusted (new or changed since `harness ext trust`); review it, then run `harness ext trust`".to_string())
                    }
                });
            (n.clone(), src)
        })
        .collect();
    let started = runtime::start(ws.root.clone(), config_json(ws), files);
    let fail_all = |why: String| {
        let errors: Vec<LoadError> = names
            .iter()
            .map(|n| LoadError {
                file: n.clone(),
                message: why.clone(),
            })
            .collect();
        let infos = errors.iter().map(infos_failed).collect();
        (
            Loaded {
                worker: None,
                registry: Registry::default(),
                files: infos,
                ws: Some(ws.clone()),
            },
            errors,
        )
    };
    let loaded = match started {
        Ok(l) => l,
        Err(e) => return fail_all(e),
    };
    let registry: Registry = match serde_json::from_str(&loaded.info) {
        Ok(r) => r,
        Err(e) => return fail_all(format!("bad extension registry: {e}")),
    };
    let infos = names
        .iter()
        .map(|n| match loaded.errors.iter().find(|e| &e.file == n) {
            Some(e) => infos_failed(e),
            None => ExtInfo {
                file: n.clone(),
                error: None,
                registered: registered_by(&registry, n),
            },
        })
        .collect();
    (
        Loaded {
            worker: Some(loaded.worker),
            registry,
            files: infos,
            ws: Some(ws.clone()),
        },
        loaded.errors,
    )
}

fn infos_failed(e: &LoadError) -> ExtInfo {
    ExtInfo {
        file: e.file.clone(),
        error: Some(e.message.clone()),
        registered: Vec::new(),
    }
}

fn registered_by(r: &Registry, file: &str) -> Vec<String> {
    let mut out = Vec::new();
    out.extend(
        r.tools
            .iter()
            .filter(|t| t.ext == file)
            .map(|t| format!("tool:{}", t.def.name)),
    );
    out.extend(
        r.commands
            .iter()
            .filter(|c| c.ext == file)
            .map(|c| format!("command:{}", c.def.name)),
    );
    out.extend(
        r.steps
            .iter()
            .filter(|s| s.ext == file)
            .map(|s| format!("step:{}", s.kind)),
    );
    out.extend(
        r.status
            .iter()
            .filter(|e| *e == file)
            .map(|_| "status".to_string()),
    );
    for (event, exts) in &r.on {
        out.extend(
            exts.iter()
                .filter(|e| *e == file)
                .map(|_| format!("on:{event}")),
        );
    }
    out
}

/// `harness.toml` as JSON for `h.config`; `{}` when missing or unreadable.
fn config_json(ws: &Workspace) -> String {
    std::fs::read_to_string(ws.config_path())
        .ok()
        .and_then(|t| toml::from_str::<toml::Value>(&t).ok())
        .and_then(|v| serde_json::to_string(&v).ok())
        .unwrap_or_else(|| "{}".into())
}

/// Write `<name>.js` (the starter) into `.harness/extensions/`; never overwrites.
pub fn new_extension(ws: &Workspace, name: &str) -> Result<PathBuf> {
    crate::workspace::check_name(name)?;
    let path = ws.extensions_dir().join(format!("{name}.js"));
    if path.exists() {
        bail!("{} already exists", path.display());
    }
    std::fs::create_dir_all(ws.extensions_dir())?;
    std::fs::write(&path, STARTER.replace("{{name}}", name))?;
    Ok(path)
}

/// The MCP config for a call when extensions define tools: the workspace `mcp.json` plus a
/// `harness` server running `<exe> mcp-serve`, written to `.harness/runs/mcp-merged.json`.
/// The user's `mcp.json` is never modified; an entry named `harness` there is replaced.
pub fn merged_mcp(ws: &Workspace, exe: &std::path::Path, enabled: &[String]) -> Result<PathBuf> {
    let mut value = crate::mcp::only(ws, enabled)?;
    let servers = value
        .as_object_mut()
        .ok_or_else(|| anyhow!("mcp.json is not an object"))?
        .entry("mcpServers")
        .or_insert_with(|| json!({}));
    servers
        .as_object_mut()
        .ok_or_else(|| anyhow!("mcpServers is not an object"))?
        .insert(
            "harness".into(),
            json!({"command": exe, "args": ["mcp-serve"],
                   "env": {"HARNESS_WORKSPACE": ws.root}}),
        );
    let file = if enabled.is_empty() {
        "mcp-merged.json".to_string()
    } else {
        format!("mcp-merged-{}.json", enabled.join("+"))
    };
    let path = ws.runs_dir().join(file);
    crate::mcp::write_if_changed(&path, &value)?;
    Ok(path)
}
