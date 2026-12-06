//! The wizard's jobs: one markdown file each under `prompts/flows/`. A job shows the exact prompt
//! it will send; it gates nothing. How often each is used or skipped is counted in
//! `.harness/flows-used.json`, so a job nobody uses can be deleted.

use crate::templates;
use crate::workspace::Workspace;
use std::collections::BTreeMap;

/// The jobs in the order the wizard lists them.
pub const JOBS: [&str; 8] = [
    "new", "change", "bug", "tests", "review", "refactor", "pair", "audit",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Flow {
    pub name: String,
    pub title: String,
    /// What the person is asked to type.
    pub ask: String,
    /// The check is run now and must fail (a bug).
    pub bug: bool,
    pub testbench: bool,
    pub audit: bool,
    /// Existing tests may change (test authoring).
    pub unfrozen: bool,
    body: String,
}

impl Flow {
    pub fn load(ws: &Workspace, name: &str) -> Option<Self> {
        let key = format!("flows/{name}");
        templates::default_text(&key)?;
        let t = templates::load(Some(ws), &key);
        let on = |k: &str| t.setting(k) == "true";
        Some(Self {
            name: name.into(),
            title: t.setting("title").into(),
            ask: t.setting("ask").into(),
            bug: on("bug"),
            testbench: on("testbench"),
            audit: on("audit"),
            unfrozen: on("unfrozen"),
            body: t.body.clone(),
        })
    }

    /// The prompt as it will be sent: the person's words, unchanged, inside the job's text.
    pub fn prompt(&self, request: &str) -> String {
        templates::render_text(&self.body, &[("request", request)])
    }
}

fn path(ws: &Workspace) -> std::path::PathBuf {
    ws.dir().join("flows-used.json")
}

fn counts(ws: &Workspace) -> BTreeMap<String, BTreeMap<String, u64>> {
    std::fs::read_to_string(path(ws))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Count one use of a job (`used`) or one time the wizard was left for typing freely (`skipped`).
pub fn count(ws: &Workspace, job: &str, what: &str) {
    let mut c = counts(ws);
    *c.entry(job.into())
        .or_default()
        .entry(what.into())
        .or_insert(0) += 1;
    if let Ok(t) = serde_json::to_string_pretty(&c) {
        let _ = std::fs::write(path(ws), t);
    }
}

/// `(job, used, skipped)` for every job.
pub fn usage(ws: &Workspace) -> Vec<(String, u64, u64)> {
    let c = counts(ws);
    JOBS.iter()
        .map(|j| {
            let m = c.get(*j);
            let get = |k: &str| m.and_then(|m| m.get(k)).copied().unwrap_or(0);
            (j.to_string(), get("used"), get("skipped"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_job_has_a_file_and_the_users_words_go_in_unchanged() {
        let ws = Workspace::at("/w");
        for j in JOBS {
            let f = Flow::load(&ws, j).unwrap_or_else(|| panic!("{j}"));
            assert!(!f.title.is_empty() && !f.ask.is_empty(), "{j}");
            assert!(
                f.prompt("my {{words}} here")
                    .starts_with("my {{words}} here"),
                "{j}"
            );
        }
        assert!(Flow::load(&ws, "bug").unwrap().bug);
        assert!(Flow::load(&ws, "tests").unwrap().testbench);
    }
}
