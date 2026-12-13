#![cfg(unix)]
use prism_core::{config::Config, discovery::list};
use std::{fs, os::unix::fs::PermissionsExt};

#[test]
fn installed_lists_cache_refresh_and_route_without_entries() {
    let dir = tempfile::tempdir().unwrap();
    for (h,args,output) in [
        ("pi","--list-models","provider model context max-out thinking images\nopenai-codex flash-next 131.1K 32.8K yes yes\nopenai swift 1M 8K no no\nanthropic other 1M 8K yes yes\ncloud us.anthropic.claude-haiku 1M 8K yes yes"),
        ("opencode","models","cloud/claude-sonnet\nnoise\ncloud/lab/swift"),
        ("codex","debug models",r#"{"models":[{"slug":"astra","display_name":"Astra","supported_reasoning_levels":["low",{"effort":"ultra"}],"visibility":"list"},{"slug":"old","visibility":"hide"},{"slug":"claude-opus"}]}"#),
    ] {
        let bin=dir.path().join(h);
        fs::write(&bin,format!("#!/bin/sh\n[ \"$*\" = '{args}' ] || exit 1\necho '{output}'\n")).unwrap();
        fs::set_permissions(&bin,fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var(format!("PRISM_{}_BIN",h.to_uppercase()),&bin);
        let rows=list(h,false).unwrap();
        let first=&rows[0];
        match h {
            "pi"=>{assert_eq!(rows.len(),2);assert_eq!(first.context,131100);assert_eq!(first.images,Some(true));assert!(rows[1].efforts.is_empty());assert_eq!(rows[1].context,1000000);}
            "codex"=>{assert_eq!(rows.len(),1);assert_eq!(first.name,"Astra");assert_eq!(first.efforts,["low","ultra"]);}
            _=>assert_eq!(rows.len(),2)
        }
        let cfg=Config::default();
        let entry=cfg.model_entry(&first.value).unwrap();
        assert_eq!(entry.backend,h);
        assert_eq!(entry.model,first.id);
        if h=="pi" {assert_eq!(entry.provider,"openai-codex");}
        fs::write(&bin,"#!/bin/sh\necho broken >&2; exit 1").unwrap();
        assert_eq!(list(h,false).unwrap(),rows);
        assert!(list(h,true).unwrap_err().to_string().contains("broken"));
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
