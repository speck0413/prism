//! Which other harnesses the person says they use (`[harnesses] used`, user file only, default
//! Claude only) and whether each is signed in. Only a harness on that list is ever checked, with
//! the harness's own non-interactive status command. The answer is reduced to signed in, signed
//! out or unknown; the command's output is never kept, shown or logged (it can name accounts).

use crate::config::Config;
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::io::Read;
use std::process::Stdio;
use std::time::{Duration, Instant};

/// The harnesses besides Claude Code that can be listed.
pub const OTHERS: [&str; 4] = ["codex", "opencode", "pi", "agy"];

/// `[harnesses]` in the user's settings file.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default)]
pub struct HarnessesConfig {
    /// The harnesses besides Claude this person uses. Empty (the default): Claude only, and no
    /// other harness is ever checked.
    pub used: Vec<String>,
}

impl Config {
    /// The other harnesses to check: the listed ones Prism knows, in a fixed order.
    pub fn used_harnesses(&self) -> Vec<&'static str> {
        OTHERS
            .into_iter()
            .filter(|k| self.harnesses.used.iter().any(|u| u == k))
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Auth {
    SignedIn,
    SignedOut,
    /// The harness has no status command, or it did not answer.
    Unknown,
}

/// The harness's own sign-in command, shown as the fix.
pub fn sign_in_command(h: &str) -> &'static str {
    match h {
        "codex" => "codex login",
        "opencode" => "opencode auth login",
        "pi" => "pi auth login <provider>",
        "agy" => "agy login",
        _ => "",
    }
}

/// Save `[harnesses] used` in the user's settings file. Claude is always on and never listed.
pub fn set_used(used: &[String]) -> Result<()> {
    if let Some(bad) = used.iter().find(|k| !OTHERS.contains(&k.as_str())) {
        bail!("{bad:?} is not a harness Prism can check");
    }
    let mut keys: Vec<&str> = OTHERS
        .into_iter()
        .filter(|k| used.iter().any(|u| u == k))
        .collect();
    keys.dedup();
    let edit = crate::userprefs::UserEdit::begin()?;
    let value = toml::Value::Array(
        keys.into_iter()
            .map(|k| toml::Value::String(k.into()))
            .collect(),
    );
    let after = crate::edit::with_value(&edit.before, "harnesses", "used", &value.to_string());
    Config::parse(&after).context("the harness list could not be saved")?;
    edit.commit(&after)
}

/// Run `program args`, return its exit code and the first `cap` bytes of what it printed, or
/// `None` when it cannot start or does not finish in time.
fn run(program: &str, args: &[&str], wait: Duration) -> Option<(i32, String)> {
    // "Text file busy" (ETXTBSY, 26 on Linux) is brief: another thread's fork can hold a
    // just-written program open for writing until that child execs. Try again for a moment.
    let mut tries = 0;
    let mut child = loop {
        match crate::shell::background_command(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => break c,
            Err(e) if e.raw_os_error() == Some(26) && tries < 50 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return None,
        }
    };
    let mut out = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = out.by_ref().take(4096).read_to_end(&mut buf);
        // Drain the rest so the program never blocks on a full pipe.
        let _ = std::io::copy(&mut out, &mut std::io::sink());
        String::from_utf8_lossy(&buf).into_owned()
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if start.elapsed() < wait => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return None;
            }
        }
    };
    let text = reader.join().unwrap_or_default();
    Some((status.code()?, text))
}

/// Is `h` signed in? Runs only its own status command; `h` must be one of [`OTHERS`].
pub fn status(config: &Config, h: &str) -> Auth {
    status_with(
        config,
        h,
        &crate::discovery::binary(h),
        Duration::from_secs(20),
    )
}

fn status_with(config: &Config, h: &str, bin: &str, wait: Duration) -> Auth {
    let bin = bin.to_string();
    match h {
        // `codex login status`: exit 0 when logged in, 1 when not.
        "codex" => match run(&bin, &["login", "status"], wait) {
            Some((0, _)) => Auth::SignedIn,
            Some((1, _)) => Auth::SignedOut,
            _ => Auth::Unknown,
        },
        // `opencode auth list` prints the saved accounts, or says there are none.
        "opencode" => match run(&bin, &["auth", "list"], wait) {
            Some((0, text)) if text.to_ascii_lowercase().contains("no authenticated") => {
                Auth::SignedOut
            }
            Some((0, text)) if !text.trim().is_empty() => Auth::SignedIn,
            _ => Auth::Unknown,
        },
        // `pi auth check` needs a provider: the first one a pi model of this person's names.
        "pi" => {
            let Some(provider) = config
                .models
                .entries
                .values()
                .find(|e| e.backend == "pi" && !e.provider.is_empty())
                .map(|e| e.provider.clone())
            else {
                return Auth::Unknown;
            };
            let (program, mut args) = crate::pi::program_of(&bin);
            args.extend(["auth", "check", "--provider", provider.as_str()].map(String::from));
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            match run(&program, &args, wait) {
                Some((0, _)) => Auth::SignedIn,
                Some((1 | 2, _)) => Auth::SignedOut,
                _ => Auth::Unknown,
            }
        }
        // agy has no status command.
        _ => Auth::Unknown,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn only_listed_known_harnesses_are_used() {
        let c = Config::parse("[harnesses]\nused = [\"pi\", \"nope\", \"codex\"]\n").unwrap();
        assert_eq!(c.used_harnesses(), ["codex", "pi"]);
        assert!(Config::default().used_harnesses().is_empty());
    }

    #[test]
    fn an_unknown_name_is_refused() {
        assert!(set_used(&["claude".into()]).is_err());
    }

    #[test]
    fn the_setting_persists_in_the_user_file() {
        let d = tempfile::tempdir().unwrap();
        crate::userprefs::TEST_PREFS.with(|t| *t.borrow_mut() = Some(d.path().to_path_buf()));
        set_used(&["pi".into(), "codex".into(), "codex".into()]).unwrap();
        let text = std::fs::read_to_string(d.path().join("prism.toml")).unwrap();
        let c = Config::parse(&text).unwrap();
        assert_eq!(c.harnesses.used, ["codex", "pi"]);
        set_used(&[]).unwrap();
        let text = std::fs::read_to_string(d.path().join("prism.toml")).unwrap();
        assert!(Config::parse(&text).unwrap().used_harnesses().is_empty());
        crate::userprefs::TEST_PREFS.with(|t| *t.borrow_mut() = None);
    }

    #[cfg(unix)]
    pub(crate) fn fake(dir: &std::path::Path, name: &str, body: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p.display().to_string()
    }

    #[cfg(unix)]
    #[test]
    fn each_cli_is_reduced_to_signed_in_signed_out_or_unknown() {
        let d = tempfile::tempdir().unwrap();
        let w = Duration::from_secs(10);
        let c = Config::parse("[models.p]\nbackend = \"pi\"\nprovider = \"acme\"\n").unwrap();
        let none = Config::default();
        let ok = fake(d.path(), "ok", "echo 'secret-account@example.com'; exit 0");
        let no = fake(d.path(), "no", "echo 'Not logged in'; exit 1");
        let weird = fake(d.path(), "weird", "exit 7");
        let missing = d.path().join("absent").display().to_string();
        assert_eq!(status_with(&none, "codex", &ok, w), Auth::SignedIn);
        assert_eq!(status_with(&none, "codex", &no, w), Auth::SignedOut);
        assert_eq!(status_with(&none, "codex", &weird, w), Auth::Unknown);
        assert_eq!(status_with(&none, "codex", &missing, w), Auth::Unknown);
        let list = fake(d.path(), "list", "echo 'Claude Agent  stored'");
        let empty = fake(d.path(), "empty", "echo 'No authenticated integrations'");
        assert_eq!(status_with(&none, "opencode", &list, w), Auth::SignedIn);
        assert_eq!(status_with(&none, "opencode", &empty, w), Auth::SignedOut);
        assert_eq!(status_with(&none, "opencode", &weird, w), Auth::Unknown);
        let pi_ready = fake(d.path(), "pi_ready", "[ \"$4\" = acme ] && exit 0; exit 9");
        let pi_out = fake(d.path(), "pi_out", "exit 1");
        assert_eq!(status_with(&c, "pi", &pi_ready, w), Auth::SignedIn);
        assert_eq!(status_with(&c, "pi", &pi_out, w), Auth::SignedOut);
        // No provider named: pi cannot be asked.
        assert_eq!(status_with(&none, "pi", &pi_ready, w), Auth::Unknown);
        // agy has no status command.
        assert_eq!(status_with(&none, "agy", &ok, w), Auth::Unknown);
        // A program that hangs is cut off.
        let hang = fake(d.path(), "hang", "sleep 30");
        assert_eq!(
            status_with(&none, "codex", &hang, Duration::from_millis(300)),
            Auth::Unknown
        );
    }
}
