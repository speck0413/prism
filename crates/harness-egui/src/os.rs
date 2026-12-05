//! The few things that leave the app: a browser or file manager, the system terminal, the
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

/// Run `command_line` in the system terminal and keep the window open afterwards.
pub fn open_terminal(command_line: &str) {
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "tell application \"Terminal\" to do script \"{}\"",
            command_line.replace('\\', "\\\\").replace('"', "\\\"")
        );
        let mut c = Command::new("osascript");
        c.args(["-e", &script]);
        spawn_quiet(c);
    }
    #[cfg(target_os = "windows")]
    {
        let mut c = Command::new("cmd");
        c.args(["/C", "start", "cmd", "/K", command_line]);
        spawn_quiet(c);
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let keep = format!("{command_line}; echo; echo 'You can close this window.'; read -r _");
        let candidates: [(&str, &[&str]); 5] = [
            ("x-terminal-emulator", &["-e", "bash", "-c"]),
            ("gnome-terminal", &["--", "bash", "-c"]),
            ("konsole", &["-e", "bash", "-c"]),
            ("xfce4-terminal", &["-x", "bash", "-c"]),
            ("xterm", &["-e", "bash", "-c"]),
        ];
        for (bin, args) in candidates {
            if which(bin) {
                let mut c = Command::new(bin);
                c.args(args).arg(&keep);
                spawn_quiet(c);
                return;
            }
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn which(name: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
}

/// The native "choose a folder" dialog (rfd: GTK or the desktop portal on Linux).
pub fn pick_folder() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("Choose a folder to work in")
        .pick_folder()
}
