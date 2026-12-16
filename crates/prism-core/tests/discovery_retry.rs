#![cfg(unix)]
use prism_core::discovery::list;
use std::{fs, os::unix::fs::PermissionsExt};

/// A codex that fails (then lists nothing) on its first calls must not leave the picker with no
/// models: the listing is tried again, an empty list is never kept, and a real failure says why.
#[test]
fn a_busy_first_listing_is_retried_and_an_empty_one_is_not_kept() {
    let dir = tempfile::tempdir().unwrap();
    let count = dir.path().join("count");
    let bin = dir.path().join("codex");
    let script = |fail_until: u32, empty_until: u32| {
        fs::write(
            &bin,
            format!(
                "#!/bin/sh\nn=$(cat '{c}' 2>/dev/null || echo 0); n=$((n+1)); echo $n > '{c}'\n\
                 [ $n -le {f} ] && {{ echo 'model cache is locked' >&2; exit 1; }}\n\
                 [ $n -le {e} ] && {{ echo '{{\"models\":[]}}'; exit 0; }}\n\
                 echo '{{\"models\":[{{\"slug\":\"nimbus\"}}]}}'\n",
                c = count.display(),
                f = fail_until,
                e = empty_until
            ),
        )
        .unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let _ = fs::remove_file(&count);
    };
    std::env::set_var("PRISM_CODEX_BIN", &bin);

    // Fails once, then works: one retry is enough.
    script(1, 0);
    assert_eq!(list("codex", true).unwrap().len(), 1);

    // Empty once, then works: the empty list was not kept.
    script(0, 1);
    assert_eq!(list("codex", true).unwrap().len(), 1);

    // Always empty: an error in plain words, and nothing cached.
    script(0, 99);
    let e = list("codex", true).unwrap_err().to_string();
    assert!(e.contains("listed no models") && e.contains("Codex"), "{e}");
    script(0, 0);
    assert_eq!(list("codex", false).unwrap().len(), 1);

    // Always failing: the reason is in the message.
    script(99, 0);
    let e = list("codex", true).unwrap_err().to_string();
    assert!(
        e.contains("Codex could not list its models: model cache is locked"),
        "{e}"
    );
}
