//! Signing in through the Claude CLI: `claude auth status --json` (only `loggedIn` is read) and
//! `claude auth login`, whose first https URL is kept in memory for the "Open sign-in page"
//! button. The URL and a pasted code are never logged, stored or put anywhere else.

use prism_core::claude::cli;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    SignedIn,
    SignedOut,
    /// No `claude` program was found.
    NotInstalled,
    /// It ran but its answer made no sense (the text is for the Details log).
    Unknown(String),
}

/// The `claude` to run, found the same way the prism finds it.
pub fn binary() -> Option<String> {
    cli::resolve("latest").ok()
}

/// `loggedIn` from the JSON `auth status --json` prints. Nothing else is read.
pub fn parse_status(stdout: &str) -> Option<bool> {
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).ok()?;
    v.get("loggedIn")?.as_bool()
}

/// Ask the CLI. It exits non-zero when nobody is signed in, so the output decides, not the code.
pub fn check() -> Status {
    let Some(bin) = binary() else {
        return Status::NotInstalled;
    };
    let out = prism_core::shell::background_command(&bin)
        .args(["auth", "status", "--json"])
        .stderr(Stdio::null())
        .output();
    match out {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Status::NotInstalled,
        Err(e) => Status::Unknown(format!("could not run {bin}: {e}")),
        Ok(o) => match parse_status(&String::from_utf8_lossy(&o.stdout)) {
            Some(true) => Status::SignedIn,
            Some(false) => Status::SignedOut,
            None => Status::Unknown(format!("`claude auth status` exited with {}", o.status)),
        },
    }
}

/// The first `https://` URL in a line of the CLI's output.
pub fn first_https_url(line: &str) -> Option<String> {
    let start = line.find("https://")?;
    let url: String = line[start..]
        .chars()
        .take_while(|c| !c.is_whitespace() && !c.is_control() && *c != '"' && *c != '>')
        .collect();
    (url.len() > "https://".len()).then_some(url)
}

/// A running `claude auth login`.
pub struct Login {
    child: Child,
    stdin: Option<ChildStdin>,
    url: Arc<Mutex<Option<String>>>,
    ended: Arc<AtomicBool>,
}

impl Login {
    /// Start it with piped input and output (no terminal), letting it open the default browser
    /// itself. `wake` is called when something changed (a URL arrived, the process ended).
    pub fn start(wake: impl Fn() + Send + Clone + 'static) -> std::io::Result<Self> {
        let bin = binary().ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))?;
        let mut child = prism_core::shell::background_command(bin)
            .args(["auth", "login"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let url = Arc::new(Mutex::new(None));
        let ended = Arc::new(AtomicBool::new(false));
        let open_streams = Arc::new(std::sync::atomic::AtomicUsize::new(2));
        let streams: [Box<dyn std::io::Read + Send>; 2] = [
            Box::new(child.stdout.take().expect("piped stdout")),
            Box::new(child.stderr.take().expect("piped stderr")),
        ];
        for stream in streams {
            let (url, ended, open, wake) = (
                url.clone(),
                ended.clone(),
                open_streams.clone(),
                wake.clone(),
            );
            std::thread::spawn(move || {
                // Lines only: the "Paste code here" prompt has no newline and is not needed.
                for line in BufReader::new(stream).split(b'\n').map_while(Result::ok) {
                    let line = String::from_utf8_lossy(&line);
                    if let Some(u) = first_https_url(&line) {
                        let mut slot = url.lock().unwrap_or_else(|e| e.into_inner());
                        if slot.is_none() {
                            *slot = Some(u);
                            wake();
                        }
                    }
                }
                if open.fetch_sub(1, Ordering::SeqCst) == 1 {
                    ended.store(true, Ordering::SeqCst);
                    wake();
                }
            });
        }
        let stdin = child.stdin.take();
        Ok(Self {
            child,
            stdin,
            url,
            ended,
        })
    }

    pub fn url(&self) -> Option<String> {
        self.url.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn has_url(&self) -> bool {
        self.url.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    /// The process closed its output (it finished or died).
    pub fn ended(&self) -> bool {
        self.ended.load(Ordering::SeqCst)
    }

    /// Write the pasted code and a newline to the process's input.
    pub fn send_code(&mut self, code: &str) -> std::io::Result<()> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::BrokenPipe))?;
        stdin.write_all(code.trim().as_bytes())?;
        stdin.write_all(b"\n")?;
        stdin.flush()
    }

    pub fn stop(&mut self) {
        self.stdin = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Login {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_logged_in_is_read_from_the_status_json() {
        assert_eq!(
            parse_status(r#"{"loggedIn":true,"email":"x@y.z"}"#),
            Some(true)
        );
        assert_eq!(parse_status("{\"loggedIn\": false}\n"), Some(false));
        assert_eq!(parse_status("not json"), None);
        assert_eq!(parse_status("{}"), None);
    }

    #[test]
    fn the_first_https_url_is_taken_from_the_real_output_shape() {
        assert_eq!(first_https_url("Opening browser to sign in…"), None);
        assert_eq!(
            first_https_url("https://claude.ai/oauth/authorize?code_challenge=abc&state=x"),
            Some("https://claude.ai/oauth/authorize?code_challenge=abc&state=x".into())
        );
        assert_eq!(
            first_https_url("  Visit: https://example.com/a?b=c now"),
            Some("https://example.com/a?b=c".into())
        );
        assert_eq!(first_https_url("Paste code here if prompted >"), None);
        assert_eq!(first_https_url("https://"), None);
    }
}
