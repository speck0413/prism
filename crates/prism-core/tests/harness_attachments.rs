#![cfg(unix)]
//! What Codex and OpenCode are given for an attached picture, and how the `prism docs` commands
//! reach a backend, checked with fake programs that record their arguments and input.
use prism_core::{
    attachments::{self, claim, stage, Pictures},
    backend::TurnRequest,
    config::Config,
    modes,
    setup::{Overrides, Setup},
    workspace::Workspace,
};
use std::{fs, os::unix::fs::PermissionsExt};

static ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Runs one turn of `h` carrying a picture; returns (argument line, standard input).
fn turn(h: &str, key: &str, resume: bool) -> (String, String, String) {
    turn_with(h, key, resume, false)
}

/// As `turn`; `doc` also attaches a document, so the `prism docs` instructions are in the prompt.
fn turn_with(h: &str, key: &str, resume: bool, doc: bool) -> (String, String, String) {
    let tmp = tempfile::tempdir().unwrap();
    std::env::set_var("HOME", tmp.path());
    for k in [
        "CODEX_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
    ] {
        std::env::remove_var(k)
    }
    let ws = Workspace::at(tmp.path());
    prism_core::init::init(tmp.path()).unwrap();
    let draft = stage(&ws, "shot.png", b"png-bytes").unwrap();
    let saved = claim(&ws, "chat1", &draft).unwrap();
    let mut saved = vec![saved];
    if doc {
        let d = stage(
            &ws,
            "spec.docx",
            include_bytes!("fixtures/attachments/spec.docx"),
        )
        .unwrap();
        saved.push(claim(&ws, "chat1", &d).unwrap());
    }
    let prompt = modes::with_attachments(Some(&ws), &saved, "ask");
    let bin = tmp.path().join(h);
    // The fake answers `serve` like OpenCode's server, else notes its arguments and input.
    fs::write(
        &bin,
        "#!/bin/sh\nif [ \"$1\" = serve ]; then echo \"server listening on http://127.0.0.1:4096\"; exec sleep 20; fi\necho \"$*\" > args\ncat > stdin\necho '{\"type\":\"turn.completed\",\"usage\":{}}'\necho '{\"event\":\"result\",\"result\":{\"status\":\"SUCCESS\",\"response\":\"ok\",\"usage\":{}}}'\n",
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var(format!("PRISM_{}_BIN", h.to_uppercase()), &bin);
    let mut cfg = Config::default();
    cfg.sandbox.enabled = false;
    cfg.sandbox.fail_if_unavailable = false;
    let setup = Setup::from_config(cfg);
    let mut spec = setup.spec(
        &ws,
        Overrides {
            model: Some(key),
            tools: Some(&["Read".into()]),
            ..Default::default()
        },
    );
    if resume {
        spec.resume = Some("s1".into());
    }
    let backend = setup.backend(Some(&spec.backend)).unwrap();
    let n = backend
        .start_turn(&TurnRequest {
            spec,
            prompt: prompt.clone(),
        })
        .unwrap()
        .events
        .into_iter()
        .count();
    assert!(n > 0);
    let args = fs::read_to_string(tmp.path().join("args")).unwrap();
    let stdin = fs::read_to_string(tmp.path().join("stdin")).unwrap();
    (
        args.trim().to_string(),
        stdin,
        ws.root.canonicalize().unwrap().display().to_string(),
    )
}

#[test]
fn codex_gets_the_picture_as_an_image_flag() {
    let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let (args, stdin, root) = turn("codex", "codex:swift", false);
    let want = format!("--image={root}/.prism/chats/chat1/uploads/");
    assert!(args.contains(&want) && args.ends_with('-'), "{args}");
    assert!(args.find("--image").unwrap() < args.find("--json").unwrap());
    assert!(
        stdin.contains("attached to this message") && !stdin.contains("cannot see"),
        "{stdin}"
    );
    // A resumed thread takes the flag after its id.
    let (args, _, _) = turn("codex", "codex:swift", true);
    assert!(
        args.find("resume s1").unwrap() < args.find("--image").unwrap(),
        "{args}"
    );
}

#[test]
fn opencode_gets_the_picture_as_a_file_flag() {
    let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let (args, stdin, root) = turn("opencode", "opencode:cloud/claude-sonnet", false);
    assert!(
        args.contains(&format!("--file={root}/.prism/chats/chat1/uploads/")),
        "{args}"
    );
    assert!(stdin.contains("attached to this message"), "{stdin}");
}

#[test]
fn agy_is_told_it_cannot_see_pictures_and_gets_the_docs_commands() {
    // agy's print mode has no image flag (`agy --help`), so a picture is named as unseen.
    let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let (args, stdin, _) = turn_with("agy", "agy", false, true);
    assert!(
        !args.contains("--image") && !args.contains("--file"),
        "{args}"
    );
    assert!(stdin.contains("cannot see images"), "{stdin}");
    assert!(
        stdin.contains("prism docs search") || stdin.contains(" docs search"),
        "{stdin}"
    );
}

#[test]
fn a_backend_without_a_picture_flag_is_told_it_cannot_see() {
    let t = tempfile::tempdir().unwrap();
    let ws = Workspace::at(t.path());
    fs::create_dir(ws.dir()).unwrap();
    let f = stage(&ws, "shot.png", b"png-bytes").unwrap();
    let p = claim(&ws, "chat1", &f).unwrap();
    let m = modes::with_attachments(Some(&ws), std::slice::from_ref(&p), "ask");
    assert_eq!(attachments::image_files(&ws, &m).len(), 1);
    let a = attachments::for_cli(&ws, &m, Pictures::Blind);
    assert!(a.contains("cannot see images"), "{a}");
}

#[test]
fn the_docs_commands_name_the_prism_program_beside_the_running_one() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("a b");
    fs::create_dir(&dir).unwrap();
    assert_eq!(attachments::program_beside(&dir), None);
    fs::write(dir.join("prism"), "").unwrap();
    let want = format!(
        "\"{}\"",
        dir.canonicalize().unwrap().join("prism").display()
    );
    assert_eq!(attachments::program_beside(&dir), Some(want));
}
