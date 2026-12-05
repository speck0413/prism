//! The project's UI kind (`[design] ui`): found by `harness init`, found again at plan time while
//! it still says `none`, and set by the planner through `harness design set-ui`.

use crate::workspace::Workspace;
use anyhow::{bail, Context, Result};

/// The values `[design] ui` takes.
pub const KINDS: [&str; 4] = ["web", "web-react", "egui", "none"];

/// Documents that name a UI when they exist in the workspace.
const DESIGN_DOCS: [&str; 5] = [
    "docs/ui-guide.md",
    "docs/design.md",
    "docs/DESIGN.md",
    "DESIGN.md",
    "ui-guide.md",
];

/// The kind of UI that `text` (a request or a design document) asks for, or `None` when it says
/// nothing about one.
pub fn detect_in_text(text: &str) -> Option<&'static str> {
    let t = text.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
    if has(&["egui", "eframe"]) {
        return Some("egui");
    }
    if has(&["react"]) {
        return Some("web-react");
    }
    has(&[
        "browser",
        "web app",
        "webapp",
        "web page",
        "webpage",
        "web ui",
        "website",
        "front end",
        "front-end",
        "frontend",
        "html",
        "stylesheet",
        "responsive",
        "dark mode",
        "ui guide",
        "ui-guide",
    ])
    .then_some("web")
}

/// The kind of UI the workspace builds, judged from what is there now: project files (found
/// since init), the design documents, then the words of `request`. `none` when nothing shows one.
pub fn detect(ws: &Workspace, request: &str) -> &'static str {
    let from_files = crate::init::detect_ui(&ws.root);
    if from_files != "none" {
        return from_files;
    }
    let mut docs = String::new();
    for d in DESIGN_DOCS {
        if let Ok(t) = std::fs::read_to_string(ws.root.join(d)) {
            docs.push_str(&t);
            docs.push('\n');
        }
    }
    let has_doc = DESIGN_DOCS.iter().any(|d| ws.root.join(d).is_file());
    detect_in_text(request)
        .or_else(|| detect_in_text(&docs))
        .or(has_doc.then_some("web"))
        .unwrap_or("none")
}

/// Write `[design] ui = "<kind>"` into `.harness/harness.toml`; returns the value it replaced.
pub fn set_ui(ws: &Workspace, kind: &str) -> Result<String> {
    if !KINDS.contains(&kind) {
        bail!("ui must be one of {}", KINDS.join(", "));
    }
    let path = ws.config_path();
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let old = crate::config::Config::parse(&text)?.design.ui;
    let line = format!("ui = \"{kind}\"");
    let mut out = Vec::new();
    let (mut in_design, mut done) = (false, false);
    for l in text.lines() {
        let s = l.trim_start();
        if s.starts_with('[') {
            in_design = s.starts_with("[design]");
        }
        if in_design
            && !done
            && s.starts_with("ui")
            && s.trim_start_matches("ui").trim_start().starts_with('=')
        {
            out.push(line.clone());
            done = true;
        } else {
            out.push(l.to_string());
        }
    }
    if !done {
        if !text.contains("[design]") {
            out.push(String::new());
            out.push("[design]".into());
            out.push(line);
        } else {
            let at = out
                .iter()
                .position(|l| l.trim_start().starts_with("[design]"))
                .map_or(out.len(), |i| i + 1);
            out.insert(at, line);
        }
    }
    std::fs::write(&path, out.join("\n") + "\n")?;
    Ok(old)
}

/// Record a change of `[design] ui` in the thread of task `id`.
pub fn record_change(ws: &Workspace, id: u32, from: &str, to: &str, source: &str) {
    crate::thread::record(
        ws,
        id,
        crate::thread::Kind::Handoff,
        "harness",
        &crate::templates::message(
            Some(ws),
            "design_ui_set",
            &[("from", from), ("to", to), ("source", source)],
        ),
        serde_json::json!({ "design_ui": to, "from": from, "source": source }),
    );
}

/// At plan time: while `[design] ui` is `none` (or empty), look again. Writes what it finds and
/// returns `(from, to)` when the value changed.
pub fn redetect(ws: &Workspace, request: &str) -> Result<Option<(String, String)>> {
    let cur = crate::config::Config::load(ws)?.design.ui;
    if !(cur.is_empty() || cur == "none") {
        return Ok(None);
    }
    let found = detect(ws, request);
    if found == "none" || found == cur {
        return Ok(None);
    }
    let from = set_ui(ws, found)?;
    Ok(Some((from, found.to_string())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws_with(cfg_ui: &str) -> (tempfile::TempDir, Workspace) {
        let tmp = tempfile::tempdir().unwrap();
        crate::init::init(tmp.path()).unwrap();
        let ws = Workspace::at(tmp.path());
        set_ui(&ws, cfg_ui).unwrap();
        (tmp, ws)
    }

    fn ui_of(ws: &Workspace) -> String {
        crate::config::Config::load(ws).unwrap().design.ui
    }

    #[test]
    fn init_in_an_empty_folder_says_none_and_plan_time_finds_the_ui_in_the_request() {
        let tmp = tempfile::tempdir().unwrap();
        crate::init::init(tmp.path()).unwrap();
        let ws = Workspace::at(tmp.path());
        assert_eq!(ui_of(&ws), "none");
        let r = redetect(&ws, "Build a markdown notes app that runs in the browser").unwrap();
        assert_eq!(r, Some(("none".into(), "web".into())));
        assert_eq!(ui_of(&ws), "web");
        // the [checks] ui line is untouched
        let cfg = std::fs::read_to_string(ws.config_path()).unwrap();
        assert!(cfg.contains("ui = \"harness ui-check\""), "{cfg}");
    }

    #[test]
    fn plan_time_reads_the_ui_guide_and_files_created_since_init() {
        let (tmp, ws) = ws_with("none");
        std::fs::create_dir_all(tmp.path().join("docs")).unwrap();
        std::fs::write(tmp.path().join("docs/ui-guide.md"), "# Rules for the GUI\n").unwrap();
        assert_eq!(detect(&ws, "make a thing"), "web");
        std::fs::remove_file(tmp.path().join("docs/ui-guide.md")).unwrap();
        assert_eq!(detect(&ws, "make a thing"), "none");
        std::fs::write(
            tmp.path().join("package.json"),
            "{\"dependencies\":{\"react\":\"1\"}}",
        )
        .unwrap();
        assert_eq!(detect(&ws, "make a thing"), "web-react");
        assert_eq!(redetect(&ws, "x").unwrap().unwrap().1, "web-react");
    }

    #[test]
    fn a_value_other_than_none_is_not_redetected_and_none_stays_none_without_signs() {
        let (_t, ws) = ws_with("egui");
        assert_eq!(redetect(&ws, "a browser app").unwrap(), None);
        assert_eq!(ui_of(&ws), "egui");
        let (_t, ws) = ws_with("none");
        assert_eq!(redetect(&ws, "a command line tool").unwrap(), None);
    }

    #[test]
    fn set_ui_validates_and_keeps_the_rest_of_the_file() {
        let (_t, ws) = ws_with("none");
        assert!(set_ui(&ws, "tui").is_err());
        assert_eq!(set_ui(&ws, "web-react").unwrap(), "none");
        assert_eq!(ui_of(&ws), "web-react");
        assert!(std::fs::read_to_string(ws.config_path())
            .unwrap()
            .contains("ui = \"harness ui-check\""));
    }
}
