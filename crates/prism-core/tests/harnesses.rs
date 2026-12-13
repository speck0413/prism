#![cfg(unix)]
use prism_core::{config::Config, discovery::list};
use std::{fs, os::unix::fs::PermissionsExt};

#[test]
fn installed_lists_cache_refresh_and_route_without_entries() {
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var("PRISM_PREFS_DIR", dir.path().join("prefs"));
    std::env::set_var("XDG_CACHE_HOME", dir.path().join("cache"));
    let pi = "provider model context max-out thinking images\n\
        openai-codex flash-next 131.1K 32.8K yes yes\n\
        openai swift 1M 8K no no\n\
        anthropic other 1M 8K yes yes\n\
        cloud us.anthropic.claude-haiku 1M 8K yes yes";
    let codex = r#"{"models":[
        {"slug":"nimbus","display_name":"Nimbus","supported_reasoning_levels":["low",{"effort":"ultra"}],"visibility":"list"},
        {"slug":"old","visibility":"hide"},
        {"slug":"swift","provider":"anthropic"},
        {"slug":"claude-opus"}
    ]}"#;
    let open = "cloud/claude-sonnet\nnoise\ncloud/lab/swift";
    for (h, args, output) in [
        ("pi", "--list-models", pi),
        ("opencode", "models", open),
        ("codex", "debug models", codex),
    ] {
        let bin = dir.path().join(h);
        fs::write(
            &bin,
            format!("#!/bin/sh\n[ \"$*\" = '{args}' ] || exit 1\necho '{output}'\n"),
        )
        .unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var(format!("PRISM_{}_BIN", h.to_uppercase()), &bin);
        let rows = list(h, false).unwrap();
        if h == "codex" {
            let ws = prism_core::workspace::Workspace::at(dir.path());
            prism_core::init::init(dir.path()).unwrap();
            std::env::set_var("PRISM_CATALOGUE_URL", "file:///missing");
            let choices = prism_core::settings::choices_for(&ws, Some(h), false).unwrap();
            let m = choices
                .models
                .iter()
                .find(|m| m.value == "codex:nimbus")
                .unwrap();
            assert_eq!(m.harness, h);
            assert_eq!(m.efforts, ["low", "ultra"]);
            prism_core::settings::set(&ws, "model", &serde_json::json!(m.value)).unwrap();
            prism_core::settings::set(&ws, "chat.effort", &serde_json::json!("ultra")).unwrap();
            assert_eq!(Config::load(&ws).unwrap().model, m.value);
        }
        let first = &rows[0];
        let levels = prism_core::settings::effort_levels(&serde_json::json!({}), &first.value);
        assert_eq!(levels, first.efforts);
        match h {
            "pi" => {
                assert_eq!(rows.len(), 2);
                assert_eq!(first.context, 131100);
                assert_eq!(first.images, Some(true));
                assert!(rows[1].efforts.is_empty());
                assert_eq!(rows[1].context, 1000000);
            }
            "codex" => {
                assert_eq!(rows.len(), 1);
                assert_eq!(first.name, "Nimbus");
                assert_eq!(first.efforts, ["low", "ultra"]);
            }
            _ => assert_eq!(rows.len(), 2),
        }
        let cfg = Config::default();
        let entry = cfg.model_entry(&first.value).unwrap();
        assert_eq!(entry.backend, h);
        assert_eq!(entry.model, first.id);
        if h == "pi" {
            assert_eq!(entry.provider, "openai-codex");
        }
        fs::write(&bin, "#!/bin/sh\necho broken >&2; exit 1").unwrap();
        assert_eq!(list(h, false).unwrap(), rows);
        assert!(list(h, true).unwrap_err().to_string().contains("broken"));
    }
}
#[test]
fn anthropic_only_on_two_routes() {
    for (backend, provider, id) in [
        ("pi", "anthropic", "swift"),
        ("pi", "openai", "Claude-3"),
        ("agy", "", "sonnet"),
        ("codex", "", "vendor/claude-opus"),
    ] {
        let err = Config::parse(&format!(
            "[models.mine]\nbackend='{backend}'\nprovider='{provider}'\nmodel='{id}'"
        ))
        .unwrap_err();
        assert!(err.to_string().contains("OpenCode"), "{err}");
    }
    for h in ["opencode", "claude"] {
        Config::parse(&format!(
            "[models.mine]\nbackend='{h}'\nmodel='anthropic/claude-sonnet'"
        ))
        .unwrap();
    }
}

#[test]
fn saved_entries_show_the_right_harness_in_settings() {
    let cfg = Config::parse("[models.work]\nbackend='opencode'\nmodel='cloud/swift'").unwrap();
    let setup = prism_core::setup::Setup::from_config(cfg);
    assert_eq!(
        prism_core::fallback::target(&setup, "work")
            .unwrap()
            .harness,
        "OpenCode"
    );
    assert_eq!(setup.model_words("pi:openai/swift"), "swift · pi");
}
