//! The sandbox launcher: a hidden subcommand of Prism's own binaries (`prism __sandbox-run` and
//! `prism-gui __sandbox-run`), so there is no extra program to ship. The engine runs the agent
//! as `<prism> __sandbox-run --ws DIR --cache DIR -- PROGRAM ARGS...`; the launcher starts the
//! program inside the sandbox, waits, and exits with its code. Killing the launcher ends the
//! whole tree (Windows job object).

use std::path::{Path, PathBuf};

/// The hidden subcommand.
pub const SUBCOMMAND: &str = "__sandbox-run";

/// The exit code when the launcher could not start the program (like `env`'s 125).
pub const CANNOT_START: i32 = 125;

/// What the launcher is asked to run.
#[derive(Debug, Clone, PartialEq)]
pub struct LaunchOpts {
    /// The working folder (the workspace root).
    pub ws: PathBuf,
    /// Prism's cache folder: temp and tool caches are redirected into it.
    pub cache: PathBuf,
    /// The program and its arguments.
    pub argv: Vec<String>,
}

impl LaunchOpts {
    /// The launcher's arguments, the subcommand first.
    pub fn to_args(&self) -> Vec<String> {
        let mut a = vec![
            SUBCOMMAND.to_string(),
            "--ws".into(),
            self.ws.display().to_string(),
            "--cache".into(),
            self.cache.display().to_string(),
            "--".into(),
        ];
        a.extend(self.argv.iter().cloned());
        a
    }

    /// Parse the arguments after the subcommand.
    pub fn parse(args: &[String]) -> Result<LaunchOpts, String> {
        let mut o = LaunchOpts {
            ws: PathBuf::new(),
            cache: PathBuf::new(),
            argv: Vec::new(),
        };
        let mut it = args.iter();
        while let Some(a) = it.next() {
            let mut value = || it.next().cloned().ok_or(format!("{a} needs a value"));
            match a.as_str() {
                "--ws" => o.ws = value()?.into(),
                "--cache" => o.cache = value()?.into(),
                "--" => {
                    o.argv = it.cloned().collect();
                    break;
                }
                other => return Err(format!("unknown launcher option {other}")),
            }
        }
        if o.ws.as_os_str().is_empty() || o.cache.as_os_str().is_empty() {
            return Err("--ws and --cache are needed".into());
        }
        if o.argv.is_empty() {
            return Err("nothing to run (give -- PROGRAM ARGS)".into());
        }
        Ok(o)
    }
}

/// The environment the sandboxed program gets on top of the launcher's own: temp and the tool
/// caches move into `cache`, since the user's own (`%LOCALAPPDATA%\Temp`, `npm-cache`, ...) are
/// not writable inside. Temp follows `TMPDIR` when Prism set one (its per-call folder), else
/// `cache\tmp`. The third value is true for a folder the launcher creates first.
pub fn redirects(cache: &Path, tmpdir: Option<&str>) -> Vec<(String, String, bool)> {
    let dir = |k: &str, v: String| (k.to_string(), v, true);
    let sub = |n: &str| cache.join(n).display().to_string();
    let tmp = match tmpdir {
        Some(t) if !t.is_empty() => t.to_string(),
        _ => sub("tmp"),
    };
    vec![
        dir("TMP", tmp.clone()),
        dir("TEMP", tmp.clone()),
        dir("TMPDIR", tmp),
        dir("npm_config_cache", sub("npm")),
        ("npm_config_update_notifier".into(), "false".into(), false),
        dir("CARGO_HOME", sub("cargo")),
        dir("PIP_CACHE_DIR", sub("pip")),
        dir("XDG_CACHE_HOME", sub("xdg-cache")),
    ]
}

/// Run the launcher when this process was started as one, and exit; return otherwise. Both
/// binaries call this first thing in `main`.
pub fn run_if_asked() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) != Some(SUBCOMMAND) {
        return;
    }
    let code = match LaunchOpts::parse(&args[1..]) {
        Ok(o) => run(&o),
        Err(e) => {
            eprintln!("prism sandbox: {e}");
            CANNOT_START
        }
    };
    std::process::exit(code)
}

#[cfg(windows)]
fn run(o: &LaunchOpts) -> i32 {
    match super::windows::exec(o) {
        Ok(code) => code as i32,
        Err(e) => {
            eprintln!("prism sandbox: the sandbox could not start: {e}");
            CANNOT_START
        }
    }
}

#[cfg(not(windows))]
fn run(_: &LaunchOpts) -> i32 {
    eprintln!("prism sandbox: this launcher is for Windows");
    CANNOT_START
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_launcher_arguments_round_trip() {
        let o = LaunchOpts {
            ws: PathBuf::from(r"C:\Users\me\my app"),
            cache: PathBuf::from(r"C:\Users\me\AppData\Local\Prism\cache"),
            argv: vec!["pi".into(), "--mode".into(), "json".into(), "--".into()],
        };
        let a = o.to_args();
        assert_eq!(a[0], SUBCOMMAND);
        assert_eq!(LaunchOpts::parse(&a[1..]).unwrap(), o);
    }

    #[test]
    fn the_launcher_refuses_what_it_cannot_run() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(LaunchOpts::parse(&s(&["--ws", "a", "--cache", "b"])).is_err());
        assert!(LaunchOpts::parse(&s(&["--ws", "a", "--", "x"])).is_err());
        assert!(LaunchOpts::parse(&s(&["--grant", "a"])).is_err());
        assert!(LaunchOpts::parse(&s(&["--ws"])).is_err());
    }

    #[test]
    fn temp_follows_the_call_folder_and_caches_go_to_the_cache() {
        let cache = Path::new("/c");
        let r = redirects(cache, Some("/w/.prism/tmp/call-1"));
        let get = |k: &str| r.iter().find(|(a, _, _)| a == k).unwrap().1.clone();
        assert_eq!(get("TEMP"), "/w/.prism/tmp/call-1");
        assert_eq!(get("TMP"), get("TMPDIR"));
        assert_eq!(
            get("npm_config_cache"),
            Path::new("/c").join("npm").display().to_string()
        );
        assert_eq!(get("npm_config_update_notifier"), "false");
        let r = redirects(cache, None);
        assert_eq!(r[0].1, Path::new("/c").join("tmp").display().to_string());
    }
}
