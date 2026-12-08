//! prism-winsbx: spike of Prism's own sandbox (`prism` mode) for Windows.
//!
//! One launcher, two mechanisms, so they can be compared on a real machine:
//!   restricted  write-restricted token (WRITE_RESTRICTED + a per-workspace capability SID as
//!               restricting SID) + an additive allow ACE for that SID on the workspace, the
//!               Prism cache dir and any grants. Codex / srt style, no admin, no new account.
//!   lowil       low integrity level token; the workspace, cache and grants are relabelled low
//!               (icacls /setintegritylevel), `undo` puts them back to medium.
//! Both run the child in a job object with KILL_ON_JOB_CLOSE and no breakaway, so killing this
//! launcher (TerminateProcess, taskkill) or the launcher exiting ends the whole tree.
//!
//! Usage:
//!   prism-winsbx run  --mech restricted|lowil --ws DIR --cache DIR [--grant DIR]... [--readonly DIR]... [--no-env] -- PROGRAM [ARGS]...
//!   prism-winsbx undo --mech restricted|lowil --ws DIR --cache DIR [--grant DIR]...
//!   prism-winsbx sid  --ws DIR          (prints the workspace capability SID)
//!
//! It fits Prism's `AgentSandbox::wrap(binary, args) -> (binary, argv)`: the wrapper is this
//! program and the argv is `run ... -- binary args`.

#[cfg(windows)]
mod win;

use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mech {
    Restricted,
    LowIl,
    /// Control: same launcher, job and cut-down token (admin off, medium), but no write limit.
    Plain,
}

#[derive(Debug)]
pub struct Opts {
    pub cmd: String,
    pub mech: Mech,
    pub ws: PathBuf,
    pub cache: PathBuf,
    pub grants: Vec<PathBuf>,
    /// Folders inside the writable ones that stay read-only (Prism's `.prism/`).
    pub readonly: Vec<PathBuf>,
    pub env: bool,
    pub argv: Vec<String>,
}

fn usage() -> ! {
    eprintln!("usage: prism-winsbx run|undo|sid --mech restricted|lowil|plain --ws DIR --cache DIR [--grant DIR]... [--readonly DIR]... [--no-env] [-- PROGRAM ARGS...]");
    std::process::exit(2)
}

fn parse() -> Opts {
    let mut it = std::env::args().skip(1);
    let cmd = it.next().unwrap_or_else(|| usage());
    let mut o = Opts {
        cmd,
        mech: Mech::Restricted,
        ws: PathBuf::new(),
        cache: PathBuf::new(),
        grants: vec![],
        readonly: vec![],
        env: true,
        argv: vec![],
    };
    while let Some(a) = it.next() {
        match a.as_str() {
            "--mech" => {
                o.mech = match it.next().as_deref() {
                    Some("restricted") | Some("A") => Mech::Restricted,
                    Some("lowil") | Some("B") => Mech::LowIl,
                    Some("plain") => Mech::Plain,
                    _ => usage(),
                }
            }
            "--ws" => o.ws = it.next().unwrap_or_else(|| usage()).into(),
            "--cache" => o.cache = it.next().unwrap_or_else(|| usage()).into(),
            "--grant" => o.grants.push(it.next().unwrap_or_else(|| usage()).into()),
            "--readonly" => o.readonly.push(it.next().unwrap_or_else(|| usage()).into()),
            "--no-env" => o.env = false,
            "--" => {
                o.argv = it.by_ref().collect();
                break;
            }
            _ => usage(),
        }
    }
    if o.ws.as_os_str().is_empty() {
        usage()
    }
    o
}

#[cfg(windows)]
fn main() {
    let o = parse();
    let code = match win::main(&o) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("prism-winsbx: {e}");
            125
        }
    };
    std::process::exit(code as i32)
}

#[cfg(not(windows))]
fn main() {
    let _ = parse();
    eprintln!("prism-winsbx: Windows only");
    std::process::exit(125)
}
