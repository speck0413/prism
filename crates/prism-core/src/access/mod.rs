//! Remote access: whether this computer serves the phone web app and `prism serve` (remote
//! control), how the web app is reached (a recipe), who hosts each, and the one-time pairing of
//! browsers. Settings > Remote access in the web app, the desktop window and the terminal app all
//! read and change it through this module; `prism web` and `prism serve` host what it says.
//!
//! The settings are the user's own (`[remote]` in the user settings file, never a project's):
//! a project is shared, and what this computer listens on must not travel with it.
//!
//! * [`host`]: the lock file, the paused mark and the stop request in the state folder, the port
//!   probe and the status line; and the hourly check any running Prism makes.
//! * [`recipe`]: this computer's addresses and name, Tailscale, the origins the web server
//!   accepts, the commands a recipe needs on this OS and running them through the OS's own
//!   password prompt.
//! * [`pairing`]: the six-digit code and the paired browsers.

pub mod host;
pub mod pairing;
pub mod recipe;

use anyhow::{anyhow, bail, Context as _, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use host::{Service, Status};
pub use recipe::Recipe;

/// The port the web app listens on unless the settings say another.
pub const DEFAULT_WEB_PORT: u16 = 6080;
/// The port `prism serve` listens on unless the settings say another.
pub const DEFAULT_CONTROL_PORT: u16 = 7443;

/// `[remote]` in the user settings file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteSettings {
    /// Serve the web app.
    pub web: bool,
    pub web_recipe: Recipe,
    /// By IP / By hostname: the address of this computer to listen on. Empty: the first private one.
    pub web_address: String,
    /// By hostname: the name shown and accepted. Empty: this computer's name.
    pub web_hostname: String,
    pub web_port: u16,
    /// Host `prism serve` (remote control) on the Tailscale address (or the chosen address).
    pub control: bool,
    pub control_port: u16,
}

impl Default for RemoteSettings {
    fn default() -> Self {
        RemoteSettings {
            web: false,
            web_recipe: Recipe::Tailscale,
            web_address: String::new(),
            web_hostname: String::new(),
            web_port: DEFAULT_WEB_PORT,
            control: false,
            control_port: DEFAULT_CONTROL_PORT,
        }
    }
}

impl RemoteSettings {
    /// Whether `svc` is switched on.
    pub fn enabled(&self, svc: Service) -> bool {
        match svc {
            Service::Web => self.web,
            Service::Control => self.control,
        }
    }

    pub fn port(&self, svc: Service) -> u16 {
        match svc {
            Service::Web => self.web_port,
            Service::Control => self.control_port,
        }
    }

    /// Whether browsers must pair first (By IP and By hostname; Tailscale lets only the tailnet in).
    pub fn pairing(&self) -> bool {
        self.web_recipe != Recipe::Tailscale
    }

    /// Parse the `[remote]` table of a settings file's text (absent: the defaults).
    pub fn from_toml(text: &str) -> Result<Self> {
        let v: toml::Value = text
            .parse()
            .context("the user settings file is not valid")?;
        match v.get("remote") {
            Some(t) => t
                .clone()
                .try_into()
                .map_err(|e| anyhow!("[remote] in the user settings file: {e}")),
            None => Ok(Self::default()),
        }
    }
}

/// The remote-access settings from the user settings file.
pub fn load() -> RemoteSettings {
    try_load().unwrap_or_default()
}

/// The same, or why the file could not be read.
pub fn try_load() -> Result<RemoteSettings> {
    let path = crate::userprefs::user_file();
    match std::fs::read_to_string(&path) {
        Ok(t) => RemoteSettings::from_toml(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(RemoteSettings::default()),
        Err(e) => Err(anyhow!("cannot read {}: {e}", path.display())),
    }
}

/// The keys `set` takes.
pub const KEYS: [&str; 7] = [
    "web",
    "web_recipe",
    "web_address",
    "web_hostname",
    "web_port",
    "control",
    "control_port",
];

/// Change one `[remote]` key in the user settings file; a short sentence for the person.
pub fn set(key: &str, value: &Value) -> Result<String> {
    let flag = |v: &Value| v.as_bool().ok_or_else(|| anyhow!("{key} is on or off"));
    let port = |v: &Value| -> Result<u16> {
        let n = v
            .as_u64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
            .ok_or_else(|| anyhow!("a port is a number from 1024 to 65535"))?;
        if !(1024..=65535).contains(&n) {
            bail!("a port is a number from 1024 to 65535");
        }
        Ok(n as u16)
    };
    let word = |v: &Value| -> Result<String> {
        let s = v
            .as_str()
            .ok_or_else(|| anyhow!("{key} takes a word"))?
            .trim()
            .to_string();
        if s.chars()
            .any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '_')))
        {
            bail!("{s:?} is not an address or a computer name");
        }
        Ok(s)
    };
    let (text, said) = match key {
        "web" | "control" => {
            let on = flag(value)?;
            let what = if key == "web" {
                "The web app"
            } else {
                "Remote control"
            };
            (
                on.to_string(),
                format!("{what} is {}.", if on { "on" } else { "off" }),
            )
        }
        "web_recipe" => {
            let r: Recipe = serde_json::from_value(value.clone())
                .map_err(|_| anyhow!("the recipe is ip, hostname or tailscale"))?;
            (
                format!("\"{}\"", r.word()),
                match r {
                    Recipe::Ip => {
                        "The web app is now reached by this computer's address.".to_string()
                    }
                    Recipe::Hostname => {
                        "The web app is now reached by this computer's name.".to_string()
                    }
                    Recipe::Tailscale => "The web app is now reached over Tailscale.".to_string(),
                },
            )
        }
        "web_address" => {
            let s = word(value)?;
            if !s.is_empty() && s.parse::<std::net::IpAddr>().is_err() {
                bail!("{s:?} is not an address of this computer");
            }
            (format!("\"{s}\""), "Address saved.".to_string())
        }
        "web_hostname" => (format!("\"{}\"", word(value)?), "Name saved.".to_string()),
        "web_port" | "control_port" => {
            let p = port(value)?;
            (p.to_string(), format!("Port {p} saved."))
        }
        k => bail!("{k:?} is not a remote-access setting"),
    };
    let path = crate::userprefs::user_file();
    let before = std::fs::read_to_string(&path).unwrap_or_default();
    let after = crate::edit::with_value(&before, "remote", key, &text);
    RemoteSettings::from_toml(&after)?;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
    }
    std::fs::write(&path, after).with_context(|| format!("writing {}", path.display()))?;
    Ok(said)
}

/// One service as Settings shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServiceView {
    pub status: Status,
    /// The status line in plain words.
    pub words: String,
    /// The address to open (the web app) or to pair with (remote control); empty when unknown.
    pub address: String,
    /// The running server was started with other settings: Restart uses the new ones.
    #[serde(default)]
    pub needs_restart: bool,
    /// Why the address cannot be worked out (no Tailscale, say), one sentence.
    #[serde(default)]
    pub problem: Option<String>,
    /// The running web server was started with `prism web --listen ADDRESS:PORT`: it serves
    /// exactly that address over plain HTTP, whatever the recipe in the settings says.
    #[serde(default)]
    pub listen: Option<String>,
}

/// Everything Settings > Remote access shows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Overview {
    pub settings: RemoteSettings,
    pub web: ServiceView,
    pub control: ServiceView,
    /// This computer's addresses, to pick from.
    pub interfaces: Vec<recipe::Iface>,
    /// This computer's name and its `.local` name.
    pub hostnames: Vec<String>,
    pub tailscale: Option<recipe::Tailnet>,
    #[serde(default)]
    pub tailscale_problem: Option<String>,
    /// The commands the chosen recipe needs on this OS.
    pub commands: Vec<recipe::Cmd>,
    /// Browsers pair first (By IP, By hostname).
    pub pairing: bool,
    /// The web app's pairing code, `123-456`, while one can be used.
    pub code: Option<String>,
    /// Seconds the code is good for.
    #[serde(default)]
    pub code_left: u64,
    pub browsers: Vec<pairing::Browser>,
    /// Remote control's pairing code while it is hosted and one is shown.
    #[serde(default)]
    pub control_code: Option<String>,
    /// `linux`, `macos` or `windows`.
    pub os: String,
}

/// Work out the overview. `here` says which processes count as "this window" (this process, and
/// the helper processes a desktop window started).
pub fn overview(here: &[u32]) -> Overview {
    let settings = load();
    let ts = recipe::tailnet();
    let (tailscale, tailscale_problem) = match ts {
        Ok(t) => (Some(t), None),
        Err(e) => (None, Some(e.to_string())),
    };
    let hostnames = recipe::hostnames();
    let interfaces = recipe::interfaces();
    let web_addr = recipe::web_url(&settings, tailscale.as_ref(), &hostnames, &interfaces);
    let control_addr = recipe::control_listen(&settings, tailscale.as_ref(), &interfaces);
    let view = |svc: Service, addr: Result<String>| {
        let address = match svc {
            Service::Web => addr.as_ref().ok().cloned(),
            Service::Control => addr
                .as_ref()
                .ok()
                .map(|a| format!("tls://{a}:{}", settings.control_port)),
        };
        let status = host::status(svc, &settings, here);
        let holder = match &status {
            Status::RunningHere | Status::RunningElsewhere { .. } => host::holder(svc),
            _ => None,
        };
        // `prism web --listen`: report what that server serves, not what the settings say.
        if let Some(h) = holder
            .as_ref()
            .filter(|h| svc == Service::Web && h.recipe == LISTEN)
        {
            return ServiceView {
                words: status.words(h.port),
                status,
                address: format!("http://{}/", h.address),
                needs_restart: false,
                problem: None,
                listen: Some(h.address.clone()),
            };
        }
        let needs_restart =
            holder.is_some_and(|h| !h.matches(svc, &settings, &web_listen_word(&settings)));
        ServiceView {
            words: status.words(settings.port(svc)),
            status,
            address: address.unwrap_or_default(),
            needs_restart,
            problem: addr.err().map(|e| e.to_string()),
            listen: None,
        }
    };
    let pairing = settings.pairing();
    let code = pairing::current().filter(|_| pairing);
    Overview {
        web: view(Service::Web, web_addr),
        control: view(Service::Control, control_addr),
        commands: recipe::commands(
            &settings,
            recipe::Os::this(),
            &recipe::present,
            &recipe::user_name(),
        ),
        pairing,
        code_left: code.as_ref().map_or(0, |c| c.left),
        code: code.map(|c| pairing::show(&c.code)),
        browsers: pairing::browsers(),
        control_code: host::control_code(),
        os: recipe::Os::this().word().to_string(),
        settings,
        interfaces,
        hostnames,
        tailscale,
        tailscale_problem,
    }
}

/// What `prism web --listen ADDRESS:PORT` records as its recipe: it follows no settings.
pub const LISTEN: &str = "listen";

/// What a running web server records as how it was reached, to tell a changed setting.
pub fn web_listen_word(s: &RemoteSettings) -> String {
    match s.web_recipe {
        Recipe::Tailscale => "tailscale".into(),
        r => format!("{}:{}", r.word(), s.web_address),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_settings_default_and_parse() {
        let d = RemoteSettings::from_toml("").unwrap();
        assert_eq!(d, RemoteSettings::default());
        assert!(!d.web && d.web_port == 6080 && d.control_port == 7443);
        let s = RemoteSettings::from_toml(
            "[remote]\nweb = true\nweb_recipe = \"ip\"\nweb_address = \"192.168.1.5\"\nweb_port = 7000\n",
        )
        .unwrap();
        assert!(s.web && s.web_recipe == Recipe::Ip && s.web_port == 7000 && s.pairing());
        assert!(RemoteSettings::from_toml("[remote]\nweb_recipe = \"carrier pigeon\"\n").is_err());
    }

    #[test]
    fn set_writes_the_user_file_and_refuses_nonsense() {
        let t = tempfile::tempdir().unwrap();
        crate::userprefs::TEST_PREFS.with(|p| *p.borrow_mut() = Some(t.path().to_path_buf()));
        std::fs::write(
            t.path().join("prism.toml"),
            "# mine\n[ui]\nshow_models = true\n",
        )
        .unwrap();
        set("web", &Value::Bool(true)).unwrap();
        set("web_recipe", &Value::from("hostname")).unwrap();
        set("web_port", &Value::from(7001)).unwrap();
        set("web_address", &Value::from("10.0.0.2")).unwrap();
        assert!(set("web_port", &Value::from(80)).is_err());
        assert!(set("web_address", &Value::from("evil\"\n[x]")).is_err());
        assert!(set("web_address", &Value::from("not-an-ip")).is_err());
        assert!(set("web_recipe", &Value::from("fax")).is_err());
        assert!(set("nope", &Value::Bool(true)).is_err());
        let s = load();
        assert!(s.web && s.web_recipe == Recipe::Hostname && s.web_port == 7001);
        assert_eq!(s.web_address, "10.0.0.2");
        let text = std::fs::read_to_string(t.path().join("prism.toml")).unwrap();
        assert!(text.starts_with("# mine\n[ui]\nshow_models = true\n"));
        crate::userprefs::TEST_PREFS.with(|p| *p.borrow_mut() = None);
    }

    #[test]
    fn a_project_cannot_set_remote_access() {
        let t = tempfile::tempdir().unwrap();
        let (u, p) = (t.path().join("u.toml"), t.path().join("p.toml"));
        std::fs::write(&u, "[remote]\nweb = false\n").unwrap();
        std::fs::write(&p, "[remote]\nweb = true\nweb_address = \"0.0.0.0\"\n").unwrap();
        let (text, warn) = crate::userprefs::layered_at(None, &u, &p).unwrap();
        let s = RemoteSettings::from_toml(&text).unwrap();
        assert!(!s.web && s.web_address.is_empty());
        assert!(warn.iter().any(|w| w.contains("remote.web")));
    }
}
