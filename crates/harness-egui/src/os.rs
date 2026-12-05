//! The few things that leave the app: a browser or file manager, the
//! native folder dialog. All of them are injected through `AppConfig`, so tests never open
//! windows.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn spawn_quiet(mut cmd: Command) {
    let _ = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|mut c| {
            // Reap it in the background so no zombie stays behind.
            std::thread::spawn(move || {
                let _ = c.wait();
            });
        });
}

/// Open a URL or a path with the system's default program.
pub fn open_with_default(target: &str) {
    #[cfg(target_os = "macos")]
    let cmd = {
        let mut c = Command::new("open");
        c.arg(target);
        c
    };
    #[cfg(target_os = "windows")]
    let cmd = {
        let mut c = Command::new("cmd");
        c.args(["/C", "start", "", target]);
        c
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(target);
        c
    };
    spawn_quiet(cmd);
}

pub fn open_path(path: &Path) {
    open_with_default(&path.to_string_lossy());
}

/// The native "choose a folder" dialog (rfd: GTK or the desktop portal on Linux).
pub fn pick_folder() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("Choose a folder to work in")
        .pick_folder()
}
