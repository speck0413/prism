//! How the web app is reached (a recipe), this computer's addresses and name, Tailscale, the
//! origins the web server accepts, and the commands a recipe needs on this OS, run through the
//! OS's own password prompt (the person types their password into the OS, never into Prism).
//!
//! | Recipe | Prism listens on | Address shown |
//! |---|---|---|
//! | By IP | a chosen address of this computer, HTTP | `http://IP:PORT/` |
//! | By hostname | the same | `http://NAME:PORT/` |
//! | Over Tailscale | `127.0.0.1:PORT`, published by `tailscale serve --https=PORT` | `https://NAME.TAILNET.ts.net:PORT/` |

use super::RemoteSettings;
use anyhow::{anyhow, bail, Context as _, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Recipe {
    Ip,
    Hostname,
    #[default]
    Tailscale,
}

impl Recipe {
    pub const ALL: [Recipe; 3] = [Recipe::Ip, Recipe::Hostname, Recipe::Tailscale];

    pub fn word(self) -> &'static str {
        match self {
            Recipe::Ip => "ip",
            Recipe::Hostname => "hostname",
            Recipe::Tailscale => "tailscale",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Recipe::Ip => "By IP",
            Recipe::Hostname => "By hostname",
            Recipe::Tailscale => "Over Tailscale",
        }
    }

    /// One line about it, for Settings.
    pub fn about(self) -> &'static str {
        match self {
            Recipe::Ip => "Open it at this computer's address on your network. Each browser pairs once with a code.",
            Recipe::Hostname => "Open it at this computer's name on your network. Each browser pairs once with a code.",
            Recipe::Tailscale => "Open it over HTTPS on your tailnet; only your own devices can reach it. No code needed.",
        }
    }
}

// ------------------------------------------------------------------ this computer

/// One address of this computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Iface {
    /// The interface's name (`eth0`, `tailscale0`, `Wi-Fi`).
    pub name: String,
    pub ip: String,
    /// `tailscale`, `private` (home or office network), `loopback` or `public`.
    pub kind: String,
}

/// What kind of network an address is on.
pub fn kind_of(ip: IpAddr) -> &'static str {
    let ip = ip.to_canonical();
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            if v4.is_loopback() {
                "loopback"
            } else if a == 100 && (64..128).contains(&b) {
                "tailscale"
            } else if v4.is_private() || v4.is_link_local() {
                "private"
            } else {
                "public"
            }
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            if v6.is_loopback() {
                "loopback"
            } else if s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0 {
                "tailscale"
            } else if (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80 {
                "private"
            } else {
                "public"
            }
        }
    }
}

/// This computer's addresses (IPv6 link-local ones left out: they need a zone to be used),
/// Tailscale and home networks first.
pub fn interfaces() -> Vec<Iface> {
    let mut v = raw_interfaces();
    v.retain(|i| {
        i.ip.parse::<IpAddr>()
            .is_ok_and(|ip| !matches!(ip, IpAddr::V6(v6) if (v6.segments()[0] & 0xffc0) == 0xfe80))
    });
    let rank = |k: &str| match k {
        "tailscale" => 0,
        "private" => 1,
        "public" => 2,
        _ => 3,
    };
    v.sort_by_key(|i| (rank(&i.kind), i.ip.contains(':'), i.name.clone()));
    v.dedup_by(|a, b| a.ip == b.ip);
    v
}

#[cfg(unix)]
fn raw_interfaces() -> Vec<Iface> {
    let mut out = Vec::new();
    // SAFETY: getifaddrs fills a list we only read and then free with freeifaddrs.
    unsafe {
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut list) != 0 {
            return out;
        }
        let mut p = list;
        while !p.is_null() {
            let a = &*p;
            p = a.ifa_next;
            if a.ifa_addr.is_null() {
                continue;
            }
            let name = std::ffi::CStr::from_ptr(a.ifa_name)
                .to_string_lossy()
                .into_owned();
            let ip = match i32::from((*a.ifa_addr).sa_family) {
                libc::AF_INET => {
                    let sin = &*(a.ifa_addr as *const libc::sockaddr_in);
                    IpAddr::V4(Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)))
                }
                libc::AF_INET6 => {
                    let sin6 = &*(a.ifa_addr as *const libc::sockaddr_in6);
                    IpAddr::V6(std::net::Ipv6Addr::from(sin6.sin6_addr.s6_addr))
                }
                _ => continue,
            };
            out.push(Iface {
                name,
                kind: kind_of(ip).into(),
                ip: ip.to_string(),
            });
        }
        libc::freeifaddrs(list);
    }
    out
}

#[cfg(windows)]
fn raw_interfaces() -> Vec<Iface> {
    let out = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "Get-NetIPAddress | Select-Object InterfaceAlias,IPAddress | ConvertTo-Json",
        ])
        .output();
    let Ok(out) = out else { return Vec::new() };
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    let rows = match v {
        Value::Array(a) => a,
        Value::Null => Vec::new(),
        one => vec![one],
    };
    rows.iter()
        .filter_map(|r| {
            let ip: IpAddr = r["IPAddress"].as_str()?.parse().ok()?;
            Some(Iface {
                name: r["InterfaceAlias"].as_str().unwrap_or("").to_string(),
                kind: kind_of(ip).into(),
                ip: ip.to_string(),
            })
        })
        .collect()
}

/// This computer's name, as the system has it.
pub fn hostname() -> String {
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: the buffer is ours and its length is passed.
        let ok = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0;
        if ok {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            return String::from_utf8_lossy(&buf[..end]).into_owned();
        }
        String::new()
    }
    #[cfg(windows)]
    {
        std::env::var("COMPUTERNAME").unwrap_or_default()
    }
}

/// The names this computer may be reached by on the local network: its name and `NAME.local`.
pub fn hostnames() -> Vec<String> {
    names_for(&hostname())
}

fn names_for(name: &str) -> Vec<String> {
    let name = name.trim().to_lowercase();
    if name.is_empty() {
        return Vec::new();
    }
    let short = name.split('.').next().unwrap_or(&name).to_string();
    let mut v = vec![short.clone(), format!("{short}.local")];
    if name != short && !name.ends_with(".local") {
        v.push(name);
    }
    v
}

/// The person's login name (for `tailscale set --operator`).
pub fn user_name() -> String {
    ["USER", "LOGNAME", "USERNAME"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()))
        .unwrap_or_else(|| "YOUR_USER".into())
}

// ------------------------------------------------------------------ Tailscale

/// The `tailscale` program: `$PRISM_TAILSCALE` (the tests' fake), else `tailscale` on PATH.
pub fn tailscale_bin() -> String {
    std::env::var("PRISM_TAILSCALE")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "tailscale".into())
}

/// This computer on the tailnet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tailnet {
    /// Its MagicDNS name, `devai.example.ts.net`.
    pub name: String,
    pub ips: Vec<String>,
}

/// Ask `tailscale status --json` who this computer is.
pub fn tailnet() -> Result<Tailnet> {
    let out = Command::new(tailscale_bin())
        .args(["status", "--json"])
        .output()
        .map_err(|_| anyhow!("Tailscale is not installed on this computer."))?;
    let v: Value = serde_json::from_slice(&out.stdout)
        .map_err(|_| anyhow!("Tailscale did not answer. Is it running and signed in?"))?;
    parse_status(&v)
}

fn parse_status(v: &Value) -> Result<Tailnet> {
    let me = &v["Self"];
    if v["BackendState"].as_str().is_some_and(|s| s != "Running") {
        bail!("Tailscale is not connected on this computer.");
    }
    let name = me["DNSName"]
        .as_str()
        .unwrap_or("")
        .trim_end_matches('.')
        .to_lowercase();
    if name.is_empty() {
        bail!("Tailscale has no MagicDNS name for this computer. Turn on MagicDNS in the Tailscale admin console.");
    }
    let ips = me["TailscaleIPs"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|i| i.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    Ok(Tailnet { name, ips })
}

/// The one-time command that lets this user run `tailscale serve` without root.
pub fn operator_command(user: &str) -> String {
    format!("tailscale set --operator={user}")
}

/// Whether tailscale's output says it needs root (or an operator) for that.
fn needs_operator(text: &str) -> bool {
    let t = text.to_lowercase();
    t.contains("access denied")
        || t.contains("permission denied")
        || t.contains("--operator")
        || t.contains("must be root")
        || t.contains("sudo tailscale")
}

fn run_tailscale(args: &[&str]) -> Result<()> {
    let out = Command::new(tailscale_bin())
        .args(args)
        .output()
        .map_err(|_| anyhow!("Tailscale is not installed on this computer."))?;
    if out.status.success() {
        return Ok(());
    }
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    if needs_operator(&text) {
        bail!(
            "Tailscale needs your permission once. Run: sudo {}",
            operator_command(&user_name())
        );
    }
    bail!(
        "tailscale {} failed: {}",
        args.join(" "),
        text.trim().lines().next().unwrap_or("no message")
    )
}

/// Publish `http://127.0.0.1:PORT` on the tailnet as `https://NAME:PORT`.
pub fn serve_on(port: u16) -> Result<()> {
    run_tailscale(&[
        "serve",
        "--bg",
        &format!("--https={port}"),
        &format!("http://127.0.0.1:{port}"),
    ])
}

/// Take it off the tailnet again.
pub fn serve_off(port: u16) -> Result<()> {
    run_tailscale(&["serve", &format!("--https={port}"), "off"])
}

// ------------------------------------------------------------------ where it listens and is shown

/// The address By IP and By hostname listen on: the chosen one, else the first of this
/// computer's that is not loopback.
pub fn chosen_ip(s: &RemoteSettings, ifaces: &[Iface]) -> Result<IpAddr> {
    if !s.web_address.trim().is_empty() {
        return s
            .web_address
            .trim()
            .parse()
            .map_err(|_| anyhow!("{:?} is not an address", s.web_address));
    }
    ifaces
        .iter()
        .find(|i| i.kind != "loopback" && !i.ip.contains(':'))
        .and_then(|i| i.ip.parse().ok())
        .ok_or_else(|| anyhow!("This computer has no network address to listen on."))
}

/// Where the web server listens.
pub fn web_listen(s: &RemoteSettings, ifaces: &[Iface]) -> Result<SocketAddr> {
    let ip = match s.web_recipe {
        Recipe::Tailscale => IpAddr::V4(Ipv4Addr::LOCALHOST),
        _ => chosen_ip(s, ifaces)?,
    };
    if ip.is_unspecified() {
        bail!("Choose one address of this computer, not every address.");
    }
    Ok(SocketAddr::new(ip, s.web_port))
}

/// The name By hostname shows: the chosen one, else this computer's name.
pub fn chosen_name(s: &RemoteSettings, hostnames: &[String]) -> Option<String> {
    let n = s.web_hostname.trim().to_lowercase();
    if !n.is_empty() {
        return Some(n);
    }
    hostnames.first().cloned()
}

/// The address to open in a browser.
pub fn web_url(
    s: &RemoteSettings,
    ts: Option<&Tailnet>,
    hostnames: &[String],
    ifaces: &[Iface],
) -> Result<String> {
    Ok(match s.web_recipe {
        Recipe::Tailscale => {
            let ts = ts.ok_or_else(|| anyhow!("Tailscale is not running on this computer."))?;
            https_origin(&ts.name, s.web_port) + "/"
        }
        Recipe::Hostname => {
            let name = chosen_name(s, hostnames)
                .ok_or_else(|| anyhow!("This computer has no name to show."))?;
            format!("http://{name}:{}/", s.web_port)
        }
        Recipe::Ip => {
            let a = web_listen(s, ifaces)?;
            format!("http://{a}/")
        }
    })
}

fn https_origin(name: &str, port: u16) -> String {
    if port == 443 {
        format!("https://{name}")
    } else {
        format!("https://{name}:{port}")
    }
}

/// The address remote control listens on: the Tailscale address when the web app goes over
/// Tailscale, else the chosen one.
pub fn control_listen(
    s: &RemoteSettings,
    ts: Option<&Tailnet>,
    ifaces: &[Iface],
) -> Result<String> {
    if s.web_recipe == Recipe::Tailscale {
        let ts = ts.ok_or_else(|| anyhow!("Tailscale is not running on this computer."))?;
        return ts
            .ips
            .iter()
            .find(|i| !i.contains(':'))
            .or(ts.ips.first())
            .cloned()
            .ok_or_else(|| anyhow!("Tailscale has no address for this computer."));
    }
    Ok(chosen_ip(s, ifaces)?.to_string())
}

// ------------------------------------------------------------------ origins

/// Which pages may open the WebSocket and post: `http://HOST` when HOST is an address,
/// `localhost` or one of `names`, and any of `https` exactly.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Origins {
    pub names: Vec<String>,
    pub https: Vec<String>,
}

impl Origins {
    /// The origins of a recipe.
    pub fn of(s: &RemoteSettings, ts: Option<&Tailnet>, hostnames: &[String]) -> Self {
        match s.web_recipe {
            Recipe::Ip => Origins::default(),
            Recipe::Hostname => {
                let mut names: Vec<String> = hostnames.to_vec();
                if let Some(n) = chosen_name(s, hostnames) {
                    names.push(n);
                }
                Origins {
                    names,
                    https: Vec::new(),
                }
            }
            Recipe::Tailscale => Origins {
                names: Vec::new(),
                https: ts
                    .map(|t| vec![https_origin(&t.name, s.web_port)])
                    .unwrap_or_default(),
            },
        }
    }

    /// Whether a request with these `Origin` and `Host` headers comes from this app's own page.
    /// A page on another site, or a name rebound to this address, must not drive sessions here.
    pub fn allows(&self, origin: Option<&str>, host: Option<&str>) -> bool {
        let Some(origin) = origin else { return false };
        if self.https.iter().any(|o| o.eq_ignore_ascii_case(origin)) {
            return true;
        }
        let Some(host) = host else { return false };
        let name = match host.rsplit_once(':') {
            Some((h, p)) if p.parse::<u16>().is_ok() => h,
            _ => host,
        };
        let name = name.trim_start_matches('[').trim_end_matches(']');
        let ok_name = name.parse::<IpAddr>().is_ok()
            || name.eq_ignore_ascii_case("localhost")
            || self.names.iter().any(|n| n.eq_ignore_ascii_case(name));
        ok_name && origin.eq_ignore_ascii_case(&format!("http://{host}"))
    }
}

// ------------------------------------------------------------------ commands per OS

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Linux,
    Macos,
    Windows,
}

impl Os {
    pub fn this() -> Self {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Macos
        } else {
            Os::Linux
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Os::Linux => "linux",
            Os::Macos => "macos",
            Os::Windows => "windows",
        }
    }
}

/// A command a recipe needs, shown with Copy and Run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cmd {
    /// What Run names.
    pub id: String,
    /// What it does, in plain words.
    pub title: String,
    /// The command itself; empty for a note with nothing to run.
    pub command: String,
    /// It needs the administrator's password (the OS asks for it).
    pub admin: bool,
    #[serde(default)]
    pub note: Option<String>,
}

/// Whether a program is on PATH.
pub fn present(prog: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|d| {
        let p = d.join(prog);
        p.is_file() || (cfg!(windows) && d.join(format!("{prog}.exe")).is_file())
    })
}

/// The commands the chosen recipe needs on `os`. `present` says which programs are installed;
/// `user` is the login name.
pub fn commands(
    s: &RemoteSettings,
    os: Os,
    present: &dyn Fn(&str) -> bool,
    user: &str,
) -> Vec<Cmd> {
    let mut v = Vec::new();
    let mut ports = Vec::new();
    if s.web_recipe != Recipe::Tailscale {
        ports.push(("web", "the web app", s.web_port));
        if s.control {
            ports.push(("control", "remote control", s.control_port));
        }
    }
    for (id, what, port) in ports {
        match os {
            Os::Linux => {
                let mut any = false;
                if present("ufw") {
                    any = true;
                    v.push(Cmd {
                        id: format!("ufw-{id}"),
                        title: format!("Let other devices reach {what} on port {port} (ufw firewall)"),
                        command: format!("ufw allow {port}/tcp"),
                        admin: true,
                        note: Some("Only needed when ufw is on (sudo ufw status).".into()),
                    });
                }
                if present("firewall-cmd") {
                    any = true;
                    v.push(Cmd {
                        id: format!("firewalld-{id}"),
                        title: format!("Let other devices reach {what} on port {port} (firewalld)"),
                        command: format!(
                            "firewall-cmd --permanent --add-port={port}/tcp && firewall-cmd --reload"
                        ),
                        admin: true,
                        note: None,
                    });
                }
                if !any {
                    v.push(Cmd {
                        id: format!("nofirewall-{id}"),
                        title: format!("Port {port} for {what}"),
                        command: String::new(),
                        admin: false,
                        note: Some("No firewall program (ufw or firewalld) was found, so there is nothing to open.".into()),
                    });
                }
            }
            Os::Macos => {
                let exe = crate::setup::cli_exe()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "/usr/local/bin/prism".into());
                let fw = "/usr/libexec/ApplicationFirewall/socketfilterfw";
                v.push(Cmd {
                    id: format!("macfw-{id}"),
                    title: format!("Let other devices reach {what} on port {port} (macOS firewall)"),
                    command: format!("{fw} --add '{exe}' && {fw} --unblockapp '{exe}'"),
                    admin: true,
                    note: Some("Only needed when the firewall is on (System Settings > Network > Firewall).".into()),
                });
            }
            Os::Windows => v.push(Cmd {
                id: format!("netsh-{id}"),
                title: format!("Let other devices reach {what} on port {port} (Windows firewall)"),
                command: format!(
                    "netsh advfirewall firewall add rule name=\"Prism {what} {port}\" dir=in action=allow protocol=TCP localport={port}"
                ),
                admin: true,
                note: None,
            }),
        }
    }
    if s.web_recipe == Recipe::Tailscale && os != Os::Windows {
        v.push(Cmd {
            id: "tailscale-operator".into(),
            title: "Let Prism publish the web app with tailscale serve (once)".into(),
            command: operator_command(user),
            admin: true,
            note: Some(if os == Os::Macos {
                "Only for the command-line tailscaled; the Tailscale app from the App Store needs nothing.".into()
            } else {
                "Needed once if tailscale says serve needs root.".into()
            }),
        });
    }
    v
}

// ------------------------------------------------------------------ running with the OS's password prompt

/// What running a command did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ran {
    pub ok: bool,
    /// The command as it was run (shown before and after).
    pub command: String,
    /// What it printed, or why it could not run.
    pub output: String,
}

/// Runs a program and gives back whether it worked and what it printed: the real OS in use, a
/// fake in tests.
pub trait Runner {
    fn run(&self, argv: &[String]) -> Result<(bool, String)>;
}

/// The real thing.
pub struct OsRunner;

impl Runner for OsRunner {
    fn run(&self, argv: &[String]) -> Result<(bool, String)> {
        let (prog, args) = argv.split_first().context("nothing to run")?;
        let out = Command::new(prog)
            .args(args)
            .output()
            .with_context(|| format!("{prog} could not start"))?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        Ok((out.status.success(), text.trim().to_string()))
    }
}

/// The program line that runs `command` as administrator through the OS's own prompt:
/// `$PRISM_ELEVATE_WITH` (a test's fake) when set; Linux `pkexec` (else gksudo or kdesudo);
/// macOS `osascript ... with administrator privileges`; Windows `Start-Process -Verb RunAs`.
/// An error when there is no prompt to use (then the person runs it in a terminal).
pub fn elevated(
    command: &str,
    os: Os,
    present: &dyn Fn(&str) -> bool,
    with: Option<&str>,
) -> Result<Vec<String>> {
    let s = |x: &str| x.to_string();
    if let Some(w) = with.filter(|w| !w.is_empty()) {
        return Ok(vec![s(w), s("sh"), s("-c"), s(command)]);
    }
    Ok(match os {
        Os::Linux => {
            if present("pkexec") {
                vec![s("pkexec"), s("sh"), s("-c"), s(command)]
            } else if present("gksudo") {
                vec![s("gksudo"), s("--"), s("sh"), s("-c"), s(command)]
            } else if present("kdesudo") {
                vec![s("kdesudo"), s("-c"), s(command)]
            } else {
                bail!("This computer has no password prompt Prism can use. Run this in a terminal: sudo {command}");
            }
        }
        Os::Macos => {
            let quoted = command.replace('\\', "\\\\").replace('"', "\\\"");
            vec![
                s("osascript"),
                s("-e"),
                format!("do shell script \"{quoted}\" with administrator privileges"),
            ]
        }
        Os::Windows => {
            let quoted = command.replace('\'', "''");
            vec![
                s("powershell"),
                s("-NoProfile"),
                s("-Command"),
                format!(
                    "Start-Process -Verb RunAs -Wait -FilePath cmd.exe -ArgumentList '/c {quoted}'"
                ),
            ]
        }
    })
}

/// Run one of the recipe's commands by its id, through the OS's prompt when it needs the
/// administrator.
pub fn run_command(id: &str, runner: &dyn Runner) -> Result<Ran> {
    let s = super::load();
    let os = Os::this();
    let cmd = commands(&s, os, &present, &user_name())
        .into_iter()
        .find(|c| c.id == id && !c.command.is_empty())
        .ok_or_else(|| anyhow!("There is no command {id:?} for this recipe."))?;
    run(&cmd, os, &present, runner)
}

/// Run `cmd` (see [`run_command`]).
pub fn run(cmd: &Cmd, os: Os, present: &dyn Fn(&str) -> bool, runner: &dyn Runner) -> Result<Ran> {
    let with = std::env::var("PRISM_ELEVATE_WITH").ok();
    let argv = if cmd.admin {
        match elevated(&cmd.command, os, present, with.as_deref()) {
            Ok(a) => a,
            Err(e) => {
                return Ok(Ran {
                    ok: false,
                    command: cmd.command.clone(),
                    output: e.to_string(),
                })
            }
        }
    } else if os == Os::Windows {
        vec!["cmd".into(), "/c".into(), cmd.command.clone()]
    } else {
        vec!["sh".into(), "-c".into(), cmd.command.clone()]
    };
    let (ok, output) = match runner.run(&argv) {
        Ok(r) => r,
        Err(e) => (false, format!("{e:#}")),
    };
    Ok(Ran {
        ok,
        command: cmd.command.clone(),
        output: if output.is_empty() {
            if ok {
                "Done."
            } else {
                "It did not work (no message)."
            }
            .to_string()
        } else {
            output
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn s(recipe: Recipe) -> RemoteSettings {
        RemoteSettings {
            web: true,
            web_recipe: recipe,
            web_address: "192.168.1.20".into(),
            web_port: 6090,
            ..Default::default()
        }
    }

    fn ifaces() -> Vec<Iface> {
        vec![
            Iface {
                name: "lo".into(),
                ip: "127.0.0.1".into(),
                kind: "loopback".into(),
            },
            Iface {
                name: "eth0".into(),
                ip: "192.168.1.20".into(),
                kind: "private".into(),
            },
        ]
    }

    fn ts() -> Tailnet {
        Tailnet {
            name: "devai.tail1.ts.net".into(),
            ips: vec!["fd7a:115c:a1e0::1".into(), "100.88.1.2".into()],
        }
    }

    #[test]
    fn kinds_of_addresses() {
        assert_eq!(kind_of("100.88.1.2".parse().unwrap()), "tailscale");
        assert_eq!(kind_of("192.168.0.4".parse().unwrap()), "private");
        assert_eq!(kind_of("10.1.2.3".parse().unwrap()), "private");
        assert_eq!(kind_of("127.0.0.1".parse().unwrap()), "loopback");
        assert_eq!(kind_of("8.8.8.8".parse().unwrap()), "public");
        assert_eq!(kind_of("fd7a:115c:a1e0::5".parse().unwrap()), "tailscale");
        assert_eq!(kind_of("fd00::5".parse().unwrap()), "private");
        // This computer has at least a loopback address and never a link-local IPv6 one.
        let all = interfaces();
        assert!(all.iter().all(|i| !i.ip.starts_with("fe80")));
    }

    #[test]
    fn names_of_this_computer() {
        assert_eq!(names_for("DevAI"), vec!["devai", "devai.local"]);
        assert_eq!(
            names_for("devai.lan"),
            vec!["devai", "devai.local", "devai.lan"]
        );
        assert!(names_for(" ").is_empty());
    }

    #[test]
    fn where_each_recipe_listens_and_what_it_shows() {
        let names = vec!["devai".to_string(), "devai.local".to_string()];
        let t = ts();
        let ip = s(Recipe::Ip);
        assert_eq!(
            web_listen(&ip, &ifaces()).unwrap().to_string(),
            "192.168.1.20:6090"
        );
        assert_eq!(
            web_url(&ip, None, &names, &ifaces()).unwrap(),
            "http://192.168.1.20:6090/"
        );
        let mut host = s(Recipe::Hostname);
        assert_eq!(
            web_url(&host, None, &names, &ifaces()).unwrap(),
            "http://devai:6090/"
        );
        host.web_hostname = "devai.local".into();
        assert_eq!(
            web_url(&host, None, &names, &ifaces()).unwrap(),
            "http://devai.local:6090/"
        );
        let tsr = s(Recipe::Tailscale);
        assert_eq!(
            web_listen(&tsr, &ifaces()).unwrap().to_string(),
            "127.0.0.1:6090"
        );
        assert_eq!(
            web_url(&tsr, Some(&t), &names, &ifaces()).unwrap(),
            "https://devai.tail1.ts.net:6090/"
        );
        assert!(web_url(&tsr, None, &names, &ifaces()).is_err());
        assert_eq!(
            control_listen(&tsr, Some(&t), &ifaces()).unwrap(),
            "100.88.1.2"
        );
        assert_eq!(
            control_listen(&ip, None, &ifaces()).unwrap(),
            "192.168.1.20"
        );
        // No address chosen: the first one that is not loopback.
        let mut first = s(Recipe::Ip);
        first.web_address.clear();
        assert_eq!(
            chosen_ip(&first, &ifaces()).unwrap().to_string(),
            "192.168.1.20"
        );
        first.web_address = "0.0.0.0".into();
        assert!(web_listen(&first, &ifaces()).is_err());
    }

    #[test]
    fn origins_per_recipe() {
        let names = vec!["devai".to_string(), "devai.local".to_string()];
        let t = ts();
        let ip = Origins::of(&s(Recipe::Ip), None, &names);
        assert!(ip.allows(Some("http://192.168.1.20:6090"), Some("192.168.1.20:6090")));
        assert!(ip.allows(Some("http://[::1]:6090"), Some("[::1]:6090")));
        assert!(ip.allows(Some("http://localhost:6090"), Some("localhost:6090")));
        assert!(!ip.allows(Some("http://devai:6090"), Some("devai:6090")));
        assert!(!ip.allows(Some("http://evil.example"), Some("192.168.1.20:6090")));
        assert!(!ip.allows(None, Some("192.168.1.20:6090")));
        let host = Origins::of(&s(Recipe::Hostname), None, &names);
        assert!(host.allows(Some("http://devai:6090"), Some("devai:6090")));
        assert!(host.allows(Some("http://DevAI.local:6090"), Some("devai.local:6090")));
        assert!(!host.allows(Some("http://evil.example:6090"), Some("evil.example:6090")));
        assert!(!host.allows(Some("http://devai:6090"), Some("192.168.1.20:6090")));
        let tsr = Origins::of(&s(Recipe::Tailscale), Some(&t), &names);
        assert!(tsr.allows(
            Some("https://devai.tail1.ts.net:6090"),
            Some("devai.tail1.ts.net:6090")
        ));
        assert!(tsr.allows(
            Some("https://devai.tail1.ts.net:6090"),
            Some("127.0.0.1:6090")
        ));
        assert!(!tsr.allows(
            Some("http://devai.tail1.ts.net:6090"),
            Some("devai.tail1.ts.net:6090")
        ));
        assert!(!tsr.allows(
            Some("https://evil.ts.net:6090"),
            Some("devai.tail1.ts.net:6090")
        ));
        // On this computer itself the page still works by its loopback address.
        assert!(tsr.allows(Some("http://127.0.0.1:6090"), Some("127.0.0.1:6090")));
        let mut p443 = s(Recipe::Tailscale);
        p443.web_port = 443;
        assert_eq!(
            Origins::of(&p443, Some(&t), &names).https,
            vec!["https://devai.tail1.ts.net"]
        );
    }

    #[test]
    fn tailscale_status_and_its_refusals() {
        let v: Value = serde_json::json!({"BackendState": "Running", "Self": {"DNSName": "DevAI.tail1.ts.net.", "TailscaleIPs": ["100.88.1.2"]}});
        assert_eq!(parse_status(&v).unwrap().name, "devai.tail1.ts.net");
        let stopped = serde_json::json!({"BackendState": "Stopped", "Self": {}});
        assert!(parse_status(&stopped).is_err());
        let nodns = serde_json::json!({"BackendState": "Running", "Self": {"DNSName": ""}});
        assert!(parse_status(&nodns)
            .unwrap_err()
            .to_string()
            .contains("MagicDNS"));
        assert!(needs_operator("Access denied: serve config denied"));
        assert!(needs_operator(
            "use 'sudo tailscale serve' or 'tailscale set --operator=$USER'"
        ));
        assert!(!needs_operator("invalid port"));
    }

    fn all(_: &str) -> bool {
        true
    }
    fn none(_: &str) -> bool {
        false
    }

    #[test]
    fn commands_per_recipe_and_os() {
        let mut ip = s(Recipe::Ip);
        let linux = commands(&ip, Os::Linux, &all, "speck");
        assert_eq!(
            linux.iter().map(|c| c.command.as_str()).collect::<Vec<_>>(),
            vec![
                "ufw allow 6090/tcp",
                "firewall-cmd --permanent --add-port=6090/tcp && firewall-cmd --reload"
            ]
        );
        assert!(linux.iter().all(|c| c.admin));
        let bare = commands(&ip, Os::Linux, &none, "speck");
        assert_eq!(bare.len(), 1);
        assert!(bare[0].command.is_empty() && bare[0].note.is_some());
        ip.control = true;
        ip.control_port = 7444;
        let both = commands(&ip, Os::Windows, &all, "speck");
        assert_eq!(both.len(), 2);
        assert!(both[0]
            .command
            .starts_with("netsh advfirewall firewall add rule"));
        assert!(both[1].command.ends_with("localport=7444"));
        let mac = commands(&s(Recipe::Hostname), Os::Macos, &all, "speck");
        assert!(mac[0].command.contains("socketfilterfw --add"));
        let ts = s(Recipe::Tailscale);
        let lt = commands(&ts, Os::Linux, &all, "speck");
        assert_eq!(lt.len(), 1);
        assert_eq!(lt[0].command, "tailscale set --operator=speck");
        assert_eq!(commands(&ts, Os::Macos, &all, "speck").len(), 1);
        assert!(commands(&ts, Os::Windows, &all, "speck").is_empty());
    }

    struct Fake {
        seen: RefCell<Vec<Vec<String>>>,
        ok: bool,
    }

    impl Runner for Fake {
        fn run(&self, argv: &[String]) -> Result<(bool, String)> {
            self.seen.borrow_mut().push(argv.to_vec());
            Ok((self.ok, "fake said hi".into()))
        }
    }

    #[test]
    fn escalation_goes_through_the_os_prompt_never_sudo() {
        let pk = |p: &str| p == "pkexec";
        assert_eq!(
            elevated("ufw allow 1/tcp", Os::Linux, &pk, None).unwrap(),
            vec!["pkexec", "sh", "-c", "ufw allow 1/tcp"]
        );
        let gk = |p: &str| p == "gksudo";
        assert_eq!(elevated("x", Os::Linux, &gk, None).unwrap()[0], "gksudo");
        let kd = |p: &str| p == "kdesudo";
        assert_eq!(elevated("x", Os::Linux, &kd, None).unwrap()[0], "kdesudo");
        let e = elevated("ufw allow 1/tcp", Os::Linux, &none, None).unwrap_err();
        assert!(e
            .to_string()
            .contains("Run this in a terminal: sudo ufw allow 1/tcp"));
        let mac = elevated("a \"b\"", Os::Macos, &none, None).unwrap();
        assert_eq!(mac[0], "osascript");
        assert_eq!(
            mac[2],
            "do shell script \"a \\\"b\\\"\" with administrator privileges"
        );
        let win = elevated("netsh x 'y'", Os::Windows, &none, None).unwrap();
        assert!(win[3].starts_with("Start-Process -Verb RunAs"));
        assert!(win[3].contains("netsh x ''y''"));
        let fake = elevated("x", Os::Linux, &pk, Some("/bin/fake")).unwrap();
        assert_eq!(fake[0], "/bin/fake");
        for argv in [mac, win, fake] {
            assert!(!argv.iter().any(|a| a == "sudo"));
        }
    }

    #[test]
    fn run_shows_the_command_and_its_result() {
        let f = Fake {
            seen: RefCell::new(Vec::new()),
            ok: true,
        };
        let cmd = Cmd {
            id: "ufw-web".into(),
            title: "t".into(),
            command: "ufw allow 6090/tcp".into(),
            admin: true,
            note: None,
        };
        let pk = |p: &str| p == "pkexec";
        let r = run(&cmd, Os::Linux, &pk, &f).unwrap();
        assert!(r.ok);
        assert_eq!(r.command, "ufw allow 6090/tcp");
        assert_eq!(r.output, "fake said hi");
        assert_eq!(f.seen.borrow()[0][0], "pkexec");
        // No prompt to use: nothing runs, the person is told what to type.
        let r = run(&cmd, Os::Linux, &none, &f).unwrap();
        assert!(!r.ok && r.output.contains("terminal"));
        assert_eq!(f.seen.borrow().len(), 1);
    }
}
