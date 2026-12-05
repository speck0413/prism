//! A workspace whose files have CRLF line endings (an editor or git on Windows) behaves exactly
//! like the LF original: templates, prompts, agents, workflows and the trust hashes.

use harness_core::workspace::Workspace;
use harness_core::{agents, init, prompt, templates, trust, workflow};
use std::path::Path;

fn to_crlf(dir: &Path) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            to_crlf(&p);
        } else if let Ok(t) = std::fs::read_to_string(&p) {
            std::fs::write(&p, t.replace("\r\n", "\n").replace('\n', "\r\n")).unwrap();
        }
    }
}

fn workspace() -> (tempfile::TempDir, Workspace) {
    let tmp = tempfile::tempdir().unwrap();
    init::init(tmp.path()).unwrap();
    let ws = Workspace::at(tmp.path());
    (tmp, ws)
}

#[test]
fn crlf_files_render_load_and_hash_like_lf_files() {
    let (_a, lf) = workspace();
    let (_b, crlf) = workspace();
    to_crlf(&crlf.dir());
    assert!(
        std::fs::read_to_string(crlf.dir().join("prompts/router.md"))
            .unwrap()
            .contains("\r\n")
    );

    // Every template, with its settings, renders the same.
    for (name, _) in templates::DEFAULTS {
        let (a, b) = (
            templates::load(Some(&lf), name),
            templates::load(Some(&crlf), name),
        );
        assert_eq!(a, b, "template {name}");
        assert!(!b.body.contains('\r'), "template {name}");
        assert_eq!(
            templates::raw(Some(&lf), name),
            templates::raw(Some(&crlf), name)
        );
    }
    assert_eq!(
        templates::message(Some(&lf), "mcp_continue", &[]),
        templates::message(Some(&crlf), "mcp_continue", &[])
    );

    // The system prompt and the agents.
    let tools = vec!["Read".to_string(), "Bash".to_string()];
    let p = prompt::render_lean(&crlf, &tools).unwrap();
    // Only the working folder differs between the two workspaces.
    let root = |w: &Workspace, t: String| t.replace(&w.root.display().to_string(), "<root>");
    assert_eq!(
        root(&crlf, p.clone()),
        root(&lf, prompt::render_lean(&lf, &tools).unwrap())
    );
    assert!(!p.contains('\r'));
    assert_eq!(agents::list(&lf).unwrap(), agents::list(&crlf).unwrap());

    // The workflows.
    for w in ["quick", "standard", "full", "tdd"] {
        assert_eq!(
            format!("{:?}", workflow::load_lenient(&lf, w).unwrap()),
            format!("{:?}", workflow::load_lenient(&crlf, w).unwrap()),
            "workflow {w}"
        );
    }

    // Hashing ignores line endings: gates and frozen tests.
    assert_eq!(trust::Gates::take(&lf), trust::Gates::take(&crlf));
    let g = trust::Gates::take(&lf);
    assert!(g.changed(&crlf).is_empty());
    assert_eq!(
        trust::hash_matching(&lf.dir(), "prompts/** workflows/**"),
        trust::hash_matching(&crlf.dir(), "prompts/** workflows/**")
    );
    assert_eq!(
        trust::sha256_text(b"a\r\nb\n"),
        trust::sha256_text(b"a\nb\n")
    );
    assert_ne!(trust::sha256_text(b"a\nb"), trust::sha256_text(b"a\nc"));
}
