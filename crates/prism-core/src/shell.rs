//! The POSIX shell a project's check runs in. Unix has `sh`. Native Windows has neither `sh` nor a
//! usable `bash` on PATH (`System32\bash.exe` is the WSL launcher, never used), but Git for Windows,
//! which Claude Code needs there anyway, ships one: found from `git --exec-path`, else under
//! `%ProgramFiles%\Git`.

use std::path::{Path, PathBuf};

/// A helper that communicates through pipes. Windows otherwise gives console
/// programs started by the GUI a new window, even with redirected output.
pub fn background_command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    cmd.stdin(std::process::Stdio::null());
    cmd
}

/// The program that runs a check: `sh` where it exists, else Git for Windows' `bash.exe`. None when
/// this is Windows and neither is there.
pub fn posix_shell() -> Option<String> {
    #[cfg(not(windows))]
    {
        Some("sh".into())
    }
    #[cfg(windows)]
    {
        let sh_on_path = on_path("sh.exe").is_some();
        pick(
            sh_on_path,
            git_bash().map(|p| posix_path(&p.display().to_string())),
        )
    }
}

/// `sh` when it is on PATH, else Git's bash when found.
#[cfg(any(windows, test))]
fn pick(sh_on_path: bool, git_bash: Option<String>) -> Option<String> {
    if sh_on_path {
        Some("sh".into())
    } else {
        git_bash
    }
}

/// The first file `name.<ext>` (for each of `exts`, in order) in a folder of PATH; `name` itself
/// when it is a path to such a file. With no `exts` (Unix), the file `name` itself.
pub fn find_on_path(name: &str, exts: &[&str]) -> Option<PathBuf> {
    let with = |base: &Path| {
        if exts.is_empty() {
            return base.is_file().then(|| base.to_path_buf());
        }
        exts.iter()
            .map(|e| base.with_extension(e))
            .find(|p| p.is_file())
    };
    let p = Path::new(name);
    if p.components().count() > 1 {
        return p.is_file().then(|| p.to_path_buf()).or_else(|| with(p));
    }
    std::env::split_paths(&std::env::var_os("PATH")?).find_map(|d| with(&d.join(name)))
}

/// Forward slashes, which Git bash and every Windows API accept.
pub fn posix_path(p: &str) -> String {
    p.replace('\\', "/")
}

/// Git for Windows' `bin/bash.exe`, from the output of `git --exec-path` (a folder somewhere under
/// the install root, e.g. `C:/Program Files/Git/mingw64/libexec/git-core`): the first folder going
/// up that has `bin/bash.exe`.
pub fn bash_from_exec_path(exec_path: &str, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let start = PathBuf::from(posix_path(exec_path.trim()));
    start
        .ancestors()
        .map(|d| d.join("bin").join("bash.exe"))
        .find(|c| exists(c))
}

#[cfg(windows)]
fn on_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

#[cfg(windows)]
fn git_bash() -> Option<PathBuf> {
    let out = background_command("git").arg("--exec-path").output().ok();
    if let Some(out) = out.filter(|o| o.status.success()) {
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        if let Some(b) = bash_from_exec_path(&text, |p| p.is_file()) {
            return Some(b);
        }
    }
    ["ProgramFiles", "ProgramW6432", "LOCALAPPDATA"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|d| {
            let d = PathBuf::from(d);
            if d.ends_with("Programs") || d.to_string_lossy().ends_with("Local") {
                d.join("Programs").join("Git")
            } else {
                d.join("Git")
            }
            .join("bin")
            .join("bash.exe")
        })
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn with_no_extensions_a_bare_name_is_found_on_path() {
        assert!(find_on_path("sh", &[]).is_some());
        assert!(find_on_path("no-such-command-here", &[]).is_none());
    }

    #[test]
    fn the_install_root_is_found_walking_up_from_the_exec_path() {
        let want = PathBuf::from("C:/Program Files/Git/bin/bash.exe");
        let exists = |p: &Path| p == want;
        let got = bash_from_exec_path(
            "C:\\Program Files\\Git\\mingw64\\libexec\\git-core\n",
            exists,
        );
        assert_eq!(got, Some(want));
        assert_eq!(bash_from_exec_path("C:/nowhere/git-core", |_| false), None);
    }

    #[test]
    fn sh_on_path_wins_else_git_bash_else_nothing() {
        assert_eq!(
            pick(true, Some("C:/Git/bin/bash.exe".into())).as_deref(),
            Some("sh")
        );
        assert_eq!(
            pick(false, Some("C:/Git/bin/bash.exe".into())).as_deref(),
            Some("C:/Git/bin/bash.exe")
        );
        assert_eq!(pick(false, None), None);
    }

    #[test]
    fn paths_become_forward_slashes() {
        assert_eq!(posix_path("C:\\a\\b\\tests.json"), "C:/a/b/tests.json");
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_uses_sh() {
        assert_eq!(posix_shell().as_deref(), Some("sh"));
    }
}
