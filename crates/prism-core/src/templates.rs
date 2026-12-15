//! Every word a model reads comes from an editable template, never from Rust.
//!
//! The defaults are embedded (see [`DEFAULTS`]) and written once by `prism init` to
//! `.prism/prompts/<name>.md`; nothing ever overwrites them. A template is read when it is
//! used, so an edit is live on the next call and `/reload` has nothing to refresh. The Rust code
//! holds the structure (which template, which variables); the wording is the file's.
//!
//! The syntax is tiny: `{{name}}` is replaced by the variable's value; a line holding only
//! `{{#name}}` ... `{{/name}}` is kept when the variable is not empty, `{{^name}}` ... `{{/name}}`
//! when it is empty; the same pairs work inside one line. A name the code does not supply stays
//! as written, so a typo shows up in the prompt instead of vanishing. Values are never scanned
//! again, so text with braces in it is safe.
//!
//! A `---` frontmatter holds the template's settings: facts the code reads (the canary's
//! greeting word) or, in `messages.md`, one short line per key. A file that lacks a field keeps
//! the default's. One trailing newline of the file is not part of the template, so an editor
//! that adds one changes nothing.

use crate::frontmatter;
use crate::workspace::Workspace;
use std::collections::BTreeMap;

/// The built-in templates: `(name, text)`; `name` is the path under `.prism/prompts/` without
/// `.md`.
pub const DEFAULTS: &[(&str, &str)] = &[
    (
        "mode-research",
        include_str!("defaults/prompts/mode-research.md"),
    ),
    (
        "instructions",
        include_str!("defaults/prompts/instructions.md"),
    ),
    ("mode-ask", include_str!("defaults/prompts/mode-ask.md")),
    ("mode-code", include_str!("defaults/prompts/mode-code.md")),
    ("messages", include_str!("defaults/prompts/messages.md")),
    ("ui-check", include_str!("defaults/prompts/ui-check.md")),
    ("dispatch", include_str!("defaults/prompts/dispatch.md")),
    (
        "claude-code-context",
        include_str!("defaults/prompts/claude-code-context.md"),
    ),
    (
        "pre-compact",
        include_str!("defaults/prompts/pre-compact.md"),
    ),
    ("repin", include_str!("defaults/prompts/repin.md")),
    (
        "run-handoff",
        include_str!("defaults/prompts/run-handoff.md"),
    ),
    (
        "device-context",
        include_str!("defaults/prompts/device-context.md"),
    ),
    ("run-again", include_str!("defaults/prompts/run-again.md")),
    ("run-assume", include_str!("defaults/prompts/run-assume.md")),
    (
        "mcp-continue",
        include_str!("defaults/prompts/mcp-continue.md"),
    ),
    (
        "docs-library",
        include_str!("defaults/prompts/docs-library.md"),
    ),
    (
        "topic-access",
        include_str!("defaults/prompts/topic-access.md"),
    ),
    (
        "topic-bring",
        include_str!("defaults/prompts/topic-bring.md"),
    ),
    (
        "handoff-note",
        include_str!("defaults/prompts/handoff-note.md"),
    ),
    (
        "handoff-start",
        include_str!("defaults/prompts/handoff-start.md"),
    ),
    (
        "earlier-messages",
        include_str!("defaults/prompts/earlier-messages.md"),
    ),
    ("commands", include_str!("defaults/prompts/commands.md")),
    (
        "plan-card-why",
        include_str!("defaults/prompts/plan-card-why.md"),
    ),
    (
        "plan-card-add",
        include_str!("defaults/prompts/plan-card-add.md"),
    ),
    (
        "plan-card-update",
        include_str!("defaults/prompts/plan-card-update.md"),
    ),
    ("build-card", include_str!("defaults/prompts/build-card.md")),
    (
        "build-final",
        include_str!("defaults/prompts/build-final.md"),
    ),
    (
        "build-tests",
        include_str!("defaults/prompts/build-tests.md"),
    ),
    (
        "plan-card-split",
        include_str!("defaults/prompts/plan-card-split.md"),
    ),
    (
        "plan-interviewer",
        include_str!("defaults/prompts/plan-interviewer.md"),
    ),
    (
        "plan-resume",
        include_str!("defaults/prompts/plan-resume.md"),
    ),
    (
        "plan-feature",
        include_str!("defaults/prompts/plan-feature.md"),
    ),
    (
        "plan-bugfix",
        include_str!("defaults/prompts/plan-bugfix.md"),
    ),
    (
        "plan-import",
        include_str!("defaults/prompts/plan-import.md"),
    ),
    (
        "plan-format",
        include_str!("defaults/prompts/plan-format.md"),
    ),
    ("plan-close", include_str!("defaults/prompts/plan-close.md")),
    (
        "plan-ledger",
        include_str!("defaults/prompts/plan-ledger.md"),
    ),
    (
        "plan-repair",
        include_str!("defaults/prompts/plan-repair.md"),
    ),
    (
        "plan-history",
        include_str!("defaults/prompts/plan-history.md"),
    ),
    ("review", include_str!("defaults/prompts/review.md")),
    ("review-fix", include_str!("defaults/prompts/review-fix.md")),
    ("check-run", include_str!("defaults/prompts/check-run.md")),
    ("check-e2e", include_str!("defaults/prompts/check-e2e.md")),
    (
        "check-write",
        include_str!("defaults/prompts/check-write.md"),
    ),
    ("check-none", include_str!("defaults/prompts/check-none.md")),
    (
        "topic-brief",
        include_str!("defaults/prompts/topic-brief.md"),
    ),
    (
        "topic-judge",
        include_str!("defaults/prompts/topic-judge.md"),
    ),
    ("chat-route", include_str!("defaults/prompts/chat-route.md")),
    (
        "topic-label",
        include_str!("defaults/prompts/topic-label.md"),
    ),
    ("probe", include_str!("defaults/prompts/probe.md")),
    (
        "scaffold-agent",
        include_str!("defaults/prompts/scaffold-agent.md"),
    ),
    (
        "scaffold-skill",
        include_str!("defaults/prompts/scaffold-skill.md"),
    ),
    (
        "canary/system",
        include_str!("defaults/prompts/canary/system.md"),
    ),
    (
        "canary/intro",
        include_str!("defaults/prompts/canary/intro.md"),
    ),
    (
        "canary/question",
        include_str!("defaults/prompts/canary/question.md"),
    ),
    (
        "canary/filler",
        include_str!("defaults/prompts/canary/filler.md"),
    ),
    (
        "canary/hard-intro",
        include_str!("defaults/prompts/canary/hard-intro.md"),
    ),
    (
        "canary/rules",
        include_str!("defaults/prompts/canary/rules.md"),
    ),
    (
        "canary/read-task",
        include_str!("defaults/prompts/canary/read-task.md"),
    ),
    (
        "canary/distractors",
        include_str!("defaults/prompts/canary/distractors.md"),
    ),
];

/// The templates of the owner pack (`[packs] owner = true`): `prism init` writes them only then.
/// They are still built in, so a workspace that edits one keeps the file's text.
pub const OWNER: &[(&str, &str)] = &[
    (
        "owner-rules",
        include_str!("defaults/owner/prompts/owner-rules.md"),
    ),
    (
        "council-member",
        include_str!("defaults/owner/prompts/council-member.md"),
    ),
    (
        "council-chair",
        include_str!("defaults/owner/prompts/council-chair.md"),
    ),
    (
        "council-reply",
        include_str!("defaults/owner/prompts/council-reply.md"),
    ),
    (
        "council-evidence",
        include_str!("defaults/owner/prompts/council-evidence.md"),
    ),
    (
        "council-table",
        include_str!("defaults/owner/prompts/council-table.md"),
    ),
];

/// The built-in text of template `name`.
pub fn default_text(name: &str) -> Option<&'static str> {
    DEFAULTS
        .iter()
        .chain(OWNER)
        .find(|(n, _)| *n == name)
        .map(|(_, t)| *t)
}

/// Whether the owner pack is on for `ws` (`[packs] owner`, usually set in the user settings file).
pub fn owner_pack(ws: &Workspace) -> bool {
    crate::config::Config::load(ws).is_ok_and(|c| c.packs.owner)
}

/// The owner pack's rules for Plan and Build: empty while the pack is off.
pub fn owner_rules(ws: &Workspace) -> String {
    if owner_pack(ws) {
        text(Some(ws), "owner-rules", &[]).trim().to_string()
    } else {
        String::new()
    }
}

/// A template: its settings and its body.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Template {
    pub meta: BTreeMap<String, String>,
    pub body: String,
}

impl Template {
    fn parse(text: &str) -> Self {
        let text = crate::text::lf(text);
        let (meta, body) = frontmatter::parse(&text);
        Self {
            meta,
            body: body.strip_suffix('\n').unwrap_or(body).to_string(),
        }
    }

    /// The template with `vars` filled in.
    pub fn render(&self, vars: &[(&str, &str)]) -> String {
        render_text(&self.body, vars)
    }

    /// A setting from the frontmatter (empty when the file and the default both lack it).
    pub fn setting(&self, key: &str) -> &str {
        self.meta.get(key).map_or("", String::as_str)
    }
}

/// Template `name`: the workspace's file when it has a readable one, else the built-in. Settings
/// the file lacks come from the built-in. `ws` is `None` where no workspace is at hand.
pub fn load(ws: Option<&Workspace>, name: &str) -> Template {
    let built_in = default_text(name).map(Template::parse);
    let own = ws
        .and_then(|w| crate::text::read(w.dir().join("prompts").join(format!("{name}.md"))).ok())
        .map(|t| Template::parse(&t));
    match (own, built_in) {
        (Some(mut own), Some(built_in)) => {
            for (k, v) in built_in.meta {
                own.meta.entry(k).or_insert(v);
            }
            own
        }
        (Some(own), None) => own,
        (None, Some(built_in)) => built_in,
        (None, None) => Template::default(),
    }
}

/// The file's text exactly as written, for prompts that are plain text and need no filling
/// (the router's system prompt, the flow rubric): the workspace's file, else the built-in.
pub fn raw(ws: Option<&Workspace>, name: &str) -> String {
    ws.and_then(|w| crate::text::read(w.dir().join("prompts").join(format!("{name}.md"))).ok())
        .or_else(|| default_text(name).map(String::from))
        .unwrap_or_default()
}

/// Template `name` rendered with `vars`.
pub fn text(ws: Option<&Workspace>, name: &str, vars: &[(&str, &str)]) -> String {
    load(ws, name).render(vars)
}

/// The one-line message `key` of `messages.md`, rendered with `vars`. A key the workspace's file
/// lacks (or leaves empty) keeps the built-in line.
pub fn message(ws: Option<&Workspace>, key: &str, vars: &[(&str, &str)]) -> String {
    entry(ws, "messages", key, vars)
}

/// The line `key` of a catalogue template (`messages`, `ui-check`), rendered with `vars`.
pub fn entry(ws: Option<&Workspace>, file: &str, key: &str, vars: &[(&str, &str)]) -> String {
    let t = load(ws, file);
    let line = match t.setting(key) {
        "" => Template::parse(default_text(file).unwrap_or_default())
            .setting(key)
            .to_string(),
        own => own.to_string(),
    };
    render_text(&line, vars)
}

/// Fill `body`'s placeholders and blocks from `vars`.
pub fn render_text(body: &str, vars: &[(&str, &str)]) -> String {
    let get = |name: &str| vars.iter().find(|(k, _)| *k == name).map(|(_, v)| *v);
    let on = |name: &str| get(name).is_some_and(|v| !v.is_empty());
    let mut open: Vec<bool> = Vec::new();
    let mut kept: Vec<String> = Vec::new();
    for line in body.split('\n') {
        let t = line.trim();
        if let Some(name) = block_marker(t, '#') {
            open.push(on(name));
        } else if let Some(name) = block_marker(t, '^') {
            open.push(!on(name));
        } else if block_marker(t, '/').is_some() {
            open.pop();
        } else if open.iter().all(|b| *b) {
            kept.push(fill(line, &get));
        }
    }
    kept.join("\n")
}

/// `name` of a line that is only `{{<sign>name}}`.
fn block_marker(line: &str, sign: char) -> Option<&str> {
    let inner = line.strip_prefix("{{")?.strip_suffix("}}")?;
    let name = inner.strip_prefix(sign)?;
    (!name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .then_some(name)
}

/// One line with its inline blocks and placeholders resolved.
fn fill<'a>(line: &str, get: &dyn Fn(&str) -> Option<&'a str>) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let tag = &after[..end];
        let tail = &after[end + 2..];
        if let Some(name) = tag.strip_prefix('#').or_else(|| tag.strip_prefix('^')) {
            let close = format!("{{{{/{name}}}}}");
            if let Some(at) = tail.find(&close) {
                let want = tag.starts_with('#');
                let set = get(name).is_some_and(|v| !v.is_empty());
                if set == want {
                    out.push_str(&fill(&tail[..at], get));
                }
                rest = &tail[at + close.len()..];
                continue;
            }
        }
        match get(tag) {
            Some(v) => out.push_str(v),
            None => {
                out.push_str("{{");
                out.push_str(tag);
                out.push_str("}}");
            }
        }
        rest = tail;
    }
    out.push_str(rest);
    out
}

/// Write the built-in templates that `ws` lacks to `.prism/prompts/`; returns what was written.
/// Existing files are never touched.
pub fn write_defaults(ws: &Workspace) -> std::io::Result<Vec<std::path::PathBuf>> {
    let mut created = Vec::new();
    let owner: &[(&str, &str)] = if owner_pack(ws) { OWNER } else { &[] };
    for (name, text) in DEFAULTS.iter().chain(owner) {
        let mut path = ws.dir().join("prompts");
        path.extend(format!("{name}.md").split('/'));
        if path.exists() {
            continue;
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, text)?;
        created.push(path);
    }
    Ok(created)
}

/// Every version of every shipped template that git has held, `name hash` per line (see
/// `scripts/prompt-history.py`): what tells an untouched older default from an edited copy.
const HISTORY: &str = include_str!("defaults/prompt-history.txt");

/// FNV-1a 64 of `text` with CRLF as LF and trailing whitespace dropped, in hex.
pub fn text_hash(text: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.replace("\r\n", "\n").trim_end().bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
    }
    format!("{h:016x}")
}

/// What [`refresh_defaults`] did.
#[derive(Debug, Default, PartialEq)]
pub struct Refreshed {
    /// Copies that still held an older shipped default, now replaced by the new one.
    pub updated: Vec<String>,
    /// Edited copies whose shipped default has changed: left as they are, reported once per
    /// shipped version.
    pub edited: Vec<String>,
}

/// Bring a project's `.prism/prompts/` up to this version's defaults: a copy that equals an older
/// shipped version (unedited) is replaced; an edited copy is never touched, and is named once
/// per new shipped version (in `.prism/prompts/.refresh`). Missing files are not created.
pub fn refresh_defaults(ws: &Workspace) -> std::io::Result<Refreshed> {
    let dir = ws.dir().join("prompts");
    let mut out = Refreshed::default();
    if !dir.is_dir() {
        return Ok(out);
    }
    let owner: &[(&str, &str)] = if owner_pack(ws) { OWNER } else { &[] };
    let told_path = dir.join(".refresh");
    let told = std::fs::read_to_string(&told_path).unwrap_or_default();
    let mut told_now: Vec<String> = told.lines().map(String::from).collect();
    let system = [("system", crate::init::SYSTEM)];
    for (name, shipped) in DEFAULTS.iter().chain(owner).chain(system.iter()) {
        let mut path = dir.clone();
        path.extend(format!("{name}.md").split('/'));
        let Ok(have) = crate::text::read(&path) else {
            continue;
        };
        let (have_hash, new_hash) = (text_hash(&have), text_hash(shipped));
        if have_hash == new_hash {
            continue;
        }
        if HISTORY.lines().any(|l| l == format!("{name} {have_hash}")) {
            std::fs::write(&path, shipped)?;
            out.updated.push((*name).into());
        } else {
            let line = format!("{name} {new_hash}");
            if !told_now.contains(&line) {
                told_now.retain(|l| !l.starts_with(&format!("{name} ")));
                told_now.push(line);
                out.edited.push((*name).into());
            }
        }
    }
    if !out.edited.is_empty() {
        std::fs::write(&told_path, told_now.join("\n") + "\n")?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_blocks_and_unknown_names() {
        let v = [("a", "1"), ("empty", ""), ("brace", "{{a}}")];
        assert_eq!(render_text("x {{a}} y", &v), "x 1 y");
        assert_eq!(render_text("{{#a}}\nyes\n{{/a}}\nend", &v), "yes\nend");
        assert_eq!(render_text("{{#empty}}\nno\n{{/empty}}\nend", &v), "end");
        assert_eq!(
            render_text("{{^empty}}\nno\n{{/empty}}\nend", &v),
            "no\nend"
        );
        assert_eq!(render_text("{{#a}}yes{{/a}}{{^a}}no{{/a}}!", &v), "yes!");
        assert_eq!(
            render_text("{{#nope}}yes{{/nope}}{{^nope}}no{{/nope}}!", &v),
            "no!"
        );
        assert_eq!(render_text("{{typo}} {{a}}", &v), "{{typo}} 1");
        assert_eq!(
            render_text("{{brace}}", &v),
            "{{a}}",
            "values are not rescanned"
        );
        assert_eq!(
            render_text("{{#a}}\n{{^empty}}\nboth\n{{/empty}}\n{{/a}}", &v),
            "both"
        );
        assert_eq!(render_text("a\n\n", &v), "a\n\n");
    }

    #[test]
    fn one_trailing_newline_is_not_part_of_the_template() {
        assert_eq!(Template::parse("a\nb\n").body, "a\nb");
        assert_eq!(Template::parse("a\nb\n\n").body, "a\nb\n");
        assert_eq!(Template::parse("---\nk: v\n---\nbody\n").setting("k"), "v");
    }

    #[test]
    fn no_prompt_starts_a_background_process_with_start_b() {
        // MSYS turns `/b` into a path (`B:\`) and a "drive not found" dialog opens on the
        // person's desktop; a background child started that way can show windows there.
        for (name, text) in DEFAULTS {
            let low = text.to_lowercase();
            assert!(
                !low.contains("start /b"),
                "{name} tells the agent to `start /b`"
            );
            assert!(
                !low.contains("start /min"),
                "{name} tells the agent to `start /min`"
            );
        }
    }

    #[test]
    fn the_owner_video_rule_lets_an_unattended_run_finish_done_with_no_video() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        assert_eq!(owner_rules(&ws), "", "off by default");
        std::fs::write(ws.config_path(), "[packs]\nowner = true\n").unwrap();
        let rules = owner_rules(&ws);
        assert!(rules.contains("narrated video"), "{rules}");
        assert!(
            rules.contains("finish done and say \"no video\"")
                && rules.contains("never a reason to stop and ask"),
            "{rules}"
        );
    }

    #[test]
    fn a_workspace_file_wins_and_keeps_the_defaults_settings() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        assert_eq!(text(Some(&ws), "dispatch", &[("prompt", "x")]), "x");
        let dir = ws.dir().join("prompts");
        std::fs::create_dir_all(dir.join("canary")).unwrap();
        std::fs::write(dir.join("dispatch.md"), "The owner says: {{prompt}}\n").unwrap();
        assert_eq!(
            text(Some(&ws), "dispatch", &[("prompt", "x")]),
            "The owner says: x"
        );
        std::fs::write(
            dir.join("canary/system.md"),
            "---\ngreeting: Ada,\n---\nHi {{greeting}} {{banned}}\n",
        )
        .unwrap();
        let t = load(Some(&ws), "canary/system");
        assert_eq!(t.setting("greeting"), "Ada,");
        assert_eq!(t.setting("banned"), "very", "kept from the built-in");
        std::fs::write(
            dir.join("messages.md"),
            "---\nctx_rules_desc: mine {{chars}}\n---\n",
        )
        .unwrap();
        assert_eq!(
            message(Some(&ws), "ctx_rules_desc", &[("chars", "3")]),
            "mine 3"
        );
        assert_eq!(
            message(Some(&ws), "ctx_memory_desc", &[("lines", "2")]),
            "the rules we keep, 2 lines"
        );
    }

    #[test]
    fn every_default_is_present_and_leaves_no_stray_braces_without_vars() {
        for (name, text) in DEFAULTS {
            assert!(!text.trim().is_empty(), "{name}");
        }
        let names: Vec<&str> = DEFAULTS.iter().map(|(n, _)| *n).collect();
        let mut sorted = names.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len(), "duplicate template names");
    }

    /// The variable names a template's text uses (`{{name}}`, `{{#name}}`, `{{^name}}`).
    fn names_in(text: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut rest = text;
        while let Some(at) = rest.find("{{") {
            let after = &rest[at + 2..];
            let Some(end) = after.find("}}") else { break };
            let name = after[..end].trim_start_matches(['#', '^', '/']);
            if !name.is_empty() && !out.iter().any(|n| n == name) {
                out.push(name.to_string());
            }
            rest = &after[end + 2..];
        }
        out
    }

    #[test]
    fn every_template_renders_with_no_braces_left_with_and_without_its_variables() {
        let mut bodies: Vec<(String, String)> = Vec::new();
        for (name, text) in DEFAULTS.iter().chain(OWNER) {
            let t = Template::parse(text);
            bodies.push((name.to_string(), t.body.clone()));
            for (k, v) in &t.meta {
                bodies.push((format!("{name}:{k}"), v.clone()));
            }
        }
        for (name, body) in bodies {
            let names = names_in(&body);
            for value in ["x", ""] {
                let vars: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), value)).collect();
                let out = render_text(&body, &vars);
                assert!(
                    !out.contains("{{") && !out.contains("}}"),
                    "{name} with {value:?} leaves braces:\n{out}"
                );
            }
        }
    }

    /// Every `.rs` file under `crates/*/src`, as text, outside this file.
    fn sources() -> String {
        fn walk(dir: &std::path::Path, out: &mut String) {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    if p.file_name().is_some_and(|n| n != "defaults") {
                        walk(&p, out);
                    }
                } else if p.extension().is_some_and(|x| x == "rs")
                    && !p.ends_with("prism-core/src/templates.rs")
                {
                    out.push_str(&crate::text::read(&p).unwrap_or_default());
                }
            }
        }
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut all = String::new();
        for c in std::fs::read_dir(crates).unwrap().flatten() {
            walk(&c.path().join("src"), &mut all);
        }
        all
    }

    #[test]
    fn every_template_and_message_is_used_by_the_code() {
        let src = sources();
        for (name, _) in DEFAULTS {
            let base = name.rsplit('/').next().unwrap();
            // The prompts the prism writes for its own files are read by other paths.
            if matches!(*name, "messages" | "ui-check") {
                continue;
            }
            assert!(
                src.contains(&format!("\"{base}\"")),
                "template {name} is not referenced by any code; remove it"
            );
        }
        for file in ["messages", "ui-check"] {
            let t = Template::parse(default_text(file).unwrap());
            for key in t.meta.keys() {
                if key.starts_with("tool_") || key.starts_with("design_") || key.starts_with("esc_")
                {
                    continue; // named from a tool, a guide or an escalation option
                }
                assert!(
                    src.contains(&format!("\"{key}\"")),
                    "{file} line {key} is not used by any code; remove it"
                );
            }
        }
    }

    #[test]
    fn the_default_templates_end_exactly_as_the_old_prompts_did() {
        let t = |name: &str, vars: &[(&str, &str)]| text(None, name, vars);
        assert_eq!(t("dispatch", &[("role", "R"), ("prompt", "P")]), "R\n\nP");
        assert_eq!(t("dispatch", &[("prompt", "P")]), "P");
        assert_eq!(
            t("council-member", &[("evidence", "E")]),
            "Evidence file: E\n"
        );
        assert_eq!(
            t(
                "council-member",
                &[("evidence", "E"), ("replies", "R1\n\nR2")]
            ),
            "Evidence file: E\n\nR1\n\nR2\n"
        );
    }

    #[test]
    fn init_writes_the_defaults_once_and_never_overwrites() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        let first = write_defaults(&ws).unwrap();
        assert_eq!(first.len(), DEFAULTS.len());
        let path = ws.dir().join("prompts/dispatch.md");
        std::fs::write(&path, "mine").unwrap();
        assert!(write_defaults(&ws).unwrap().is_empty());
        assert_eq!(crate::text::read(&path).unwrap(), "mine");
    }

    const OLD_PLAN_CLOSE: &str = "You said DONE, but the close-out is not finished: {{missing}} {{#many}}have{{/many}}{{^many}}has{{/many}} not been done yet (no message of yours carried that Stage line). Do it now, in the same format, one step per message, each starting with its Stage line. Say DONE again, with the ticket list, only after all three steps are done.\n";

    #[test]
    fn an_older_untouched_default_is_replaced_and_an_edited_copy_is_kept_and_named_once() {
        let d = tempfile::tempdir().unwrap();
        crate::init::init(d.path()).unwrap();
        let ws = Workspace::at(d.path());
        let prompts = ws.dir().join("prompts");
        // plan-close still holds a version shipped earlier; run-again was edited.
        std::fs::write(prompts.join("plan-close.md"), OLD_PLAN_CLOSE).unwrap();
        std::fs::write(prompts.join("run-again.md"), "my own words\n").unwrap();
        let first = refresh_defaults(&ws).unwrap();
        assert_eq!(first.updated, vec!["plan-close"]);
        assert_eq!(first.edited, vec!["run-again"]);
        assert_eq!(
            std::fs::read_to_string(prompts.join("plan-close.md")).unwrap(),
            default_text("plan-close").unwrap()
        );
        assert_eq!(
            std::fs::read_to_string(prompts.join("run-again.md")).unwrap(),
            "my own words\n"
        );
        // Nothing more to say the second time.
        assert_eq!(refresh_defaults(&ws).unwrap(), Refreshed::default());
    }
}
