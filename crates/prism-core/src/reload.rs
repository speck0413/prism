//! Reloading the workspace without a restart: [`Reloadable`] holds the setup (config, prompts,
//! skills, agents, MCP, extensions, memory, design, models) and re-reads items on demand,
//! reporting what changed and whether a live session must restart to use it.

use crate::config::Config;
use crate::setup::Setup;
use crate::workspace::Workspace;
use anyhow::Result;
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

/// A part of the workspace that can be reloaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Item {
    Config,
    Prompts,
    Skills,
    Agents,
    Mcp,
    Extensions,
    Memory,
    Design,
    Models,
}

impl Item {
    pub const ALL: [Item; 9] = [
        Item::Config,
        Item::Prompts,
        Item::Skills,
        Item::Agents,
        Item::Mcp,
        Item::Extensions,
        Item::Memory,
        Item::Design,
        Item::Models,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Item::Config => "config",
            Item::Prompts => "prompts",
            Item::Skills => "skills",
            Item::Agents => "agents",
            Item::Mcp => "mcp",
            Item::Extensions => "extensions",
            Item::Memory => "memory",
            Item::Design => "design",
            Item::Models => "models",
        }
    }

    /// An item name, or `all`.
    pub fn parse_list(text: &str) -> Option<Vec<Item>> {
        let t = text.trim();
        if t.is_empty() || t == "all" {
            return Some(Item::ALL.to_vec());
        }
        Item::ALL
            .iter()
            .copied()
            .find(|i| i.name() == t)
            .map(|i| vec![i])
    }

    /// Files and directories whose contents make up the item (none for models).
    pub fn paths(self, ws: &Workspace) -> Vec<PathBuf> {
        let d = ws.dir();
        match self {
            Item::Config => vec![ws.config_path()],
            Item::Prompts => {
                let mut v = vec![d.join("prompts")];
                v.extend(crate::context::RULES_FILES.iter().map(|f| ws.root.join(f)));
                v
            }
            Item::Skills => vec![ws.skills_dir()],
            Item::Agents => vec![ws.agents_dir()],
            Item::Mcp => vec![ws.mcp_path()],
            Item::Extensions => vec![ws.extensions_dir()],
            Item::Memory => vec![ws.memory_path()],
            Item::Design => vec![ws.design_dir()],
            Item::Models => Vec::new(),
        }
    }
}

/// What changed in one item.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub item: Item,
    pub summary: String,
}

/// The outcome of a reload.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    pub changes: Vec<Change>,
    /// Items that were re-read and were the same.
    pub unchanged: Vec<Item>,
    /// A live session must restart (with resume) to use the change.
    pub restart: bool,
    /// What forces the restart: system prompt, tools, MCP, model, subagents.
    pub reasons: Vec<String>,
    pub warnings: Vec<String>,
}

type Snapshot = BTreeMap<String, String>;

/// The workspace setup, reloadable item by item.
pub struct Reloadable {
    pub ws: Workspace,
    pub setup: Setup,
    snapshots: BTreeMap<Item, Snapshot>,
}

/// Everything about a call that needs a new process when it changes.
#[derive(PartialEq)]
struct SpecKey {
    system_prompt: String,
    first_input: String,
    tools: Vec<String>,
    agents: String,
    mcp: Snapshot,
    ext_tools: Vec<String>,
    model: String,
}

impl Reloadable {
    /// A setup with the built-in defaults and no folder behind it: what a front end holds for a
    /// workspace on another computer, whose real settings are read over the connection. Nothing
    /// here is read from `ws` and `reload` is never called on it.
    pub fn defaults(ws: &Workspace) -> Self {
        let config = Config::default();
        Self {
            ws: ws.clone(),
            setup: Setup {
                models: crate::models::Models::new(&config),
                config,
                system_prompt: String::new(),
                first_input: String::new(),
                agents: Vec::new(),
                ext: crate::ext::Extensions::none(),
                gates: crate::trust::Gates::take(ws),
            },
            snapshots: BTreeMap::new(),
        }
    }

    pub fn load(ws: &Workspace) -> Result<Self> {
        let setup = Setup::load(ws)?;
        let mut me = Self {
            ws: ws.clone(),
            setup,
            snapshots: BTreeMap::new(),
        };
        for item in Item::ALL {
            let s = me.snapshot(item);
            me.snapshots.insert(item, s);
        }
        Ok(me)
    }

    fn snapshot(&self, item: Item) -> Snapshot {
        if item == Item::Models {
            return self.model_snapshot();
        }
        let mut files = Vec::new();
        for p in item.paths(&self.ws) {
            collect_files(&p, &mut files);
        }
        files
            .into_iter()
            .map(|f| {
                let rel = f
                    .strip_prefix(&self.ws.root)
                    .unwrap_or(&f)
                    .to_string_lossy()
                    .replace('\\', "/");
                (rel, hash_file(&f))
            })
            .collect()
    }

    /// Setting or family -> resolved id, for every model setting and every family.
    fn model_snapshot(&self) -> Snapshot {
        let backend = &self.setup.config.backend;
        let mut m = Snapshot::new();
        if let Ok(sites) = crate::models::sites(&self.ws, &self.setup.config) {
            for s in sites {
                let r = self.setup.resolve_model(backend, &s.setting);
                m.insert(format!("{} ({})", s.setting, s.place), r.id);
            }
        }
        if let Some(p) = crate::backend::provider_of(&self.setup.config, backend) {
            for (fam, model) in self.setup.models.families(p) {
                m.insert(fam, model.id);
            }
        }
        m
    }

    fn spec_key(&self) -> SpecKey {
        let s = &self.setup;
        let backend = &s.config.backend;
        SpecKey {
            system_prompt: s.system_prompt.clone(),
            first_input: s.first_input.clone(),
            tools: s.config.effective_tools(!s.agents.is_empty()),
            agents: crate::agents::agents_json(&s.agents).to_string(),
            mcp: self.snapshot(Item::Mcp),
            ext_tools: s.ext.tools().into_iter().map(|t| t.name).collect(),
            model: s.resolve_model(backend, &s.config.model).id,
        }
    }

    /// Re-read `items`; replace what changed and report it.
    pub fn reload(&mut self, items: &[Item]) -> Result<Report> {
        let before = self.spec_key();
        let mut report = Report::default();
        let mut fresh: Vec<(Item, Snapshot)> = Vec::new();
        if items.contains(&Item::Models) {
            let (models, warning) = crate::models::Models::refreshed(&self.setup.config);
            report.warnings.extend(warning);
            self.setup.models = models;
        }
        if items.contains(&Item::Config) {
            match Config::load(&self.ws) {
                Ok(c) => self.setup.config = c,
                Err(e) => report
                    .warnings
                    .push(format!("config not reloaded, keeping the old one: {e:#}")),
            }
        }
        if items.contains(&Item::Extensions) {
            for e in self.setup.ext.reload(&self.ws) {
                report.warnings.push(format!("{e}; skipped"));
            }
        }
        let prompt_inputs = [
            Item::Config,
            Item::Prompts,
            Item::Skills,
            Item::Agents,
            Item::Memory,
            Item::Design,
            Item::Mcp,
        ];
        if items.iter().any(|i| prompt_inputs.contains(i)) {
            match crate::agents::list(&self.ws) {
                Ok(all) => {
                    self.setup.agents = all.into_iter().filter(|a| a.subagent).collect();
                }
                Err(e) => report.warnings.push(format!("agents not reloaded: {e:#}")),
            }
            match crate::prompt::workspace_context(&self.ws, &self.setup.config, false) {
                Ok(text) => self.setup.first_input = text,
                Err(e) => report.warnings.push(format!("context not reloaded: {e:#}")),
            }
            match crate::prompt::render_workspace(
                &self.ws,
                &self.setup.config,
                !self.setup.agents.is_empty(),
            ) {
                Ok(p) => self.setup.system_prompt = p,
                Err(e) => report
                    .warnings
                    .push(format!("system prompt not reloaded: {e:#}")),
            }
        }
        for &item in items {
            fresh.push((item, self.snapshot(item)));
        }
        for (item, new) in fresh {
            let old = self.snapshots.insert(item, new.clone()).unwrap_or_default();
            match diff(&old, &new) {
                Some(summary) => report.changes.push(Change { item, summary }),
                None => report.unchanged.push(item),
            }
        }
        let after = self.spec_key();
        for (name, differs) in [
            ("system prompt", before.system_prompt != after.system_prompt),
            ("context", before.first_input != after.first_input),
            ("tools", before.tools != after.tools),
            ("subagents", before.agents != after.agents),
            (
                "MCP",
                before.mcp != after.mcp || before.ext_tools != after.ext_tools,
            ),
            ("model", before.model != after.model),
        ] {
            if differs {
                report.reasons.push(name.to_string());
            }
        }
        report.restart = !report.reasons.is_empty();
        Ok(report)
    }
}

/// `added a, b; changed c; removed d`, or `None` when the snapshots are equal.
fn diff(old: &Snapshot, new: &Snapshot) -> Option<String> {
    if old == new {
        return None;
    }
    let mut parts = Vec::new();
    let names = |v: Vec<String>| v.join(", ");
    let added: Vec<String> = new
        .keys()
        .filter(|k| !old.contains_key(*k))
        .cloned()
        .collect();
    let removed: Vec<String> = old
        .keys()
        .filter(|k| !new.contains_key(*k))
        .cloned()
        .collect();
    let changed: Vec<String> = new
        .iter()
        .filter(|(k, v)| old.get(*k).is_some_and(|o| o != *v))
        .map(|(k, v)| format!("{k} -> {}", short(v)))
        .collect();
    if !added.is_empty() {
        parts.push(format!("added {}", names(added)));
    }
    if !changed.is_empty() {
        parts.push(format!("changed {}", names(changed)));
    }
    if !removed.is_empty() {
        parts.push(format!("removed {}", names(removed)));
    }
    Some(parts.join("; "))
}

/// Model ids read well, 16-hex file hashes do not.
fn short(v: &str) -> &str {
    if v.len() == 16 && v.chars().all(|c| c.is_ascii_hexdigit()) {
        "new content"
    } else {
        v
    }
}

fn hash_file(path: &Path) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::fs::read(path).unwrap_or_default().hash(&mut h);
    format!("{:016x}", h.finish())
}

/// Every file under `path` (itself when a file), skipping nothing.
pub(crate) fn collect_files(path: &Path, out: &mut Vec<PathBuf>) {
    if path.is_file() {
        out.push(path.to_path_buf());
    } else if let Ok(rd) = std::fs::read_dir(path) {
        let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
        entries.sort();
        for e in entries {
            collect_files(&e, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_names_what_changed() {
        let a: Snapshot = [("x", "1"), ("y", "1")]
            .map(|(k, v)| (k.into(), v.into()))
            .into();
        let b: Snapshot = [("y", "2"), ("z", "1")]
            .map(|(k, v)| (k.into(), v.into()))
            .into();
        assert_eq!(diff(&a, &a), None);
        assert_eq!(diff(&a, &b).unwrap(), "added z; changed y -> 2; removed x");
    }

    #[test]
    fn reload_sees_an_edited_template_and_the_next_use_reads_it() {
        let tmp = tempfile::tempdir().unwrap();
        crate::init::init(tmp.path()).unwrap();
        let ws = Workspace::at(tmp.path());
        let mut r = Reloadable::load(&ws).unwrap();
        let path = ws.dir().join("prompts/canary/intro.md");
        std::fs::write(&path, "Hello {{codename}}.\n").unwrap();
        let report = r.reload(&[Item::Prompts]).unwrap();
        let change = report
            .changes
            .iter()
            .find(|c| c.item == Item::Prompts)
            .unwrap();
        assert!(
            change.summary.contains("prompts/canary/intro.md"),
            "{}",
            change.summary
        );
        assert_eq!(
            crate::canary::Protocol::load(Some(&ws)).intro("zorv"),
            "Hello zorv."
        );
    }

    #[test]
    fn items_parse_by_name_or_all() {
        assert_eq!(Item::parse_list("memory"), Some(vec![Item::Memory]));
        assert_eq!(Item::parse_list("").unwrap().len(), Item::ALL.len());
        assert_eq!(Item::parse_list("nope"), None);
    }
}
