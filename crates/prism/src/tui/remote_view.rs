//! Settings > Remote access in the terminal app: the web app switch, how the web app is reached,
//! Start / Stop / Restart, the status lines, the pairing code and paired browsers, the commands a
//! recipe needs (run with the terminal handed over, so the OS's own password prompt can ask), and
//! how to control this computer from another one (ssh or Tailscale SSH). This computer's own
//! settings, never a project's.

use super::app::{App, Effect};
use super::setup_view::Row;
use prism_core::access::host::Host;
use prism_core::access::recipe::Cmd;
use prism_core::access::{self, recipe, Overview, Recipe, Service};
use prism_core::push;
use serde_json::Value;

/// The keys the footer shows in this section.
pub const KEYS: &str =
    "↑↓ item  Enter change or run  s start  x stop  r restart  c copy  n new code  d remove";

/// The rows for an overview.
pub fn rows(o: &Overview) -> Vec<Row> {
    let row = |label: String, detail: String, key: &str| Row {
        label,
        detail,
        key: key.to_string(),
    };
    let on = |b: bool| if b { "On" } else { "Off" };
    let s = &o.settings;
    let mut v = vec![row(
        format!("Web app: {}", on(s.web)),
        "Enter switches. This app, for your phone and other browsers.".into(),
        "web",
    )];
    let shown = s.web || o.web.status.running();
    if shown {
        v.push(row(
            format!("Reached: {}", s.web_recipe.title()),
            format!("Enter: next. {}", s.web_recipe.about()),
            "recipe",
        ));
        if s.web_recipe != Recipe::Tailscale {
            let cur = recipe::chosen_ip(s, &o.interfaces)
                .map(|i| i.to_string())
                .unwrap_or_default();
            let name = o
                .interfaces
                .iter()
                .find(|i| i.ip == cur)
                .map_or(String::new(), |i| format!(" · {}", i.name));
            v.push(row(
                format!("Address: {cur}{name}"),
                "Enter: next address of this computer".into(),
                "address",
            ));
        }
        if s.web_recipe == Recipe::Hostname {
            v.push(row(
                format!(
                    "Name: {}",
                    recipe::chosen_name(s, &o.hostnames).unwrap_or_default()
                ),
                "Enter: next name".into(),
                "hostname",
            ));
        }
        if let (Recipe::Tailscale, Some(p)) = (s.web_recipe, &o.tailscale_problem) {
            v.push(row(format!("Tailscale: {p}"), String::new(), "tsproblem"));
        }
        v.push(row(
            format!("Port: {}", s.web_port),
            "Enter: type another".into(),
            "web_port",
        ));
        v.push(row(
            format!("Open: {}", o.web.address),
            "c copies".into(),
            "url",
        ));
        v.push(row(
            format!("Status: {}", o.web.words),
            status_note(&o.web),
            "status",
        ));
        if o.pairing {
            match &o.code {
                Some(c) => v.push(row(
                    format!("Pairing code: {c}"),
                    format!(
                        "type it on the phone; good for {} more min. n: new code",
                        o.code_left.div_ceil(60)
                    ),
                    "code",
                )),
                None => v.push(row(
                    "Pairing code: none showing".into(),
                    "n shows one".into(),
                    "code",
                )),
            }
            for b in &o.browsers {
                v.push(row(
                    format!("Paired: {}", b.name),
                    format!(
                        "last seen {}. d removes",
                        prism_core::text::local_iso(b.last_seen)
                            .get(..16)
                            .unwrap_or("")
                            .replace('T', " ")
                    ),
                    &format!("browser:{}", b.id),
                ));
            }
        }
    }
    for c in &o.commands {
        let what = if c.command.is_empty() {
            c.note.clone().unwrap_or_default()
        } else {
            format!("{}  (Enter runs, c copies)", c.command)
        };
        v.push(row(
            format!("Needs: {}", c.title),
            what,
            &format!("cmd:{}", c.id),
        ));
    }
    v.push(row(
        "Control this computer from another one".into(),
        "Prism on the other computer reaches this one over ssh; nothing to switch on in Prism."
            .into(),
        "control",
    ));
    for w in &o.control {
        v.push(row(
            format!(
                "{}: {}",
                w.title,
                if w.target.is_empty() { "-" } else { &w.target }
            ),
            w.problem.clone().unwrap_or_else(|| w.about.clone()),
            &format!("way:{}", w.key),
        ));
        for c in &w.here {
            let what = if c.command.is_empty() {
                c.note.clone().unwrap_or_default()
            } else {
                format!("{}  (Enter runs, c copies)", c.command)
            };
            v.push(row(
                format!("  This computer: {}", c.title),
                what,
                &format!("cmd:{}", c.id),
            ));
        }
        for c in &w.there {
            let what = if c.command.is_empty() {
                c.note.clone().unwrap_or_default()
            } else {
                format!("{}  (c copies)", c.command)
            };
            v.push(row(
                format!("  {}", c.title),
                what,
                &format!("there:{}:{}", w.key, c.id),
            ));
        }
    }
    v
}

/// A command shown in this section: the web app's recipe, a step for this computer, or (with
/// `there`) one to type on the other computer.
fn find_cmd<'a>(o: &'a Overview, key: &str) -> Option<&'a Cmd> {
    if let Some(id) = key.strip_prefix("cmd:") {
        return o
            .commands
            .iter()
            .chain(o.control.iter().flat_map(|w| &w.here))
            .find(|c| c.id == id);
    }
    let (way, id) = key.strip_prefix("there:")?.split_once(':')?;
    o.control
        .iter()
        .find(|w| w.key == way)?
        .there
        .iter()
        .find(|c| c.id == id)
}

/// The Notifications rows: a switch per kind, Send test, and the browsers that turned them on (a
/// browser turns them on itself, in the web app's Settings > Notifications, over HTTPS).
pub fn push_rows(s: &push::Settings, browsers: &[push::Browser]) -> Vec<Row> {
    let mut v: Vec<Row> = push::Kind::ALL
        .iter()
        .map(|k| Row {
            label: format!(
                "Notify: {}: {}",
                k.label(),
                if s.on(*k) { "On" } else { "Off" }
            ),
            detail: format!("Enter switches. {}", k.about()),
            key: format!("notify:{}", k.word()),
        })
        .collect();
    v.push(Row {
        label: "Notify: Send test".into(),
        detail: if browsers.is_empty() {
            "No browser has notifications on yet: turn them on in the web app on the phone (Settings > Notifications, over the Tailscale HTTPS address).".into()
        } else {
            format!("Enter sends one to {} browser(s)", browsers.len())
        },
        key: "notify_test".into(),
    });
    for b in browsers {
        v.push(Row {
            label: format!("Notifies: {}", b.name),
            detail: if b.last_error.is_empty() {
                "d removes".to_string()
            } else {
                format!("Last one did not arrive: {}. d removes", b.last_error)
            },
            key: format!("pushb:{}", b.id),
        });
    }
    v
}

fn status_note(v: &access::ServiceView) -> String {
    let mut parts = Vec::new();
    if v.needs_restart {
        parts.push("The settings changed since it started: r restarts.".to_string());
    }
    if let Some(p) = &v.problem {
        parts.push(p.clone());
    }
    if parts.is_empty() {
        "s start  x stop  r restart".into()
    } else {
        parts.join(" ")
    }
}

#[cfg(test)]
thread_local! {
    /// What the last `copy` was given (tests do not write escape codes to the terminal).
    pub(super) static COPIED: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Copy text to the clipboard of the terminal (OSC 52; most terminals take it).
pub(super) fn copy(text: &str) {
    #[cfg(test)]
    COPIED.with(|c| *c.borrow_mut() = Some(text.to_string()));
    #[cfg(not(test))]
    osc52(text);
}

#[cfg(not(test))]
fn osc52(text: &str) {
    use std::io::Write as _;
    const B: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in text.as_bytes().chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |a, (i, &b)| a | (u32::from(b) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(B[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    let mut so = std::io::stdout();
    let _ = write!(so, "\x1b]52;c;{out}\x07");
    let _ = so.flush();
}

impl App {
    /// Read the overview again and rebuild the rows.
    pub(super) fn remote_refresh(&mut self) {
        let root = self.ws.root.to_string_lossy().into_owned();
        self.setup.remote = Some(access::overview(&[std::process::id()], Some(&root)));
        self.setup.push = Some(push::view());
        self.setup.rebuild_rows();
    }

    fn remote_said(&mut self, r: anyhow::Result<String>) {
        match r {
            Ok(m) => self.set_flash(m, false),
            Err(e) => self.set_flash(format!("{e}"), true),
        }
        self.remote_refresh();
    }

    fn remote_set(&mut self, key: &str, value: Value) {
        let r = access::set(key, &value);
        self.remote_said(r);
    }

    fn remote_act(&mut self, svc: Service, what: &str) {
        let r = crate::hosting::act(svc, what);
        self.remote_said(r);
    }

    /// A key in Settings > Remote access; whether it was used.
    pub(super) fn remote_key(&mut self, code: crossterm::event::KeyCode) -> bool {
        use crossterm::event::KeyCode as K;
        let Some(o) = self.setup.remote.clone() else {
            return false;
        };
        let key = self.setup.selected_key().unwrap_or_default();
        match code {
            K::Char('s') => self.remote_act(Service::Web, "start"),
            K::Char('x') => self.remote_act(Service::Web, "stop"),
            K::Char('r') => self.remote_act(Service::Web, "restart"),
            K::Char('n') => {
                let r = access::pairing::issue()
                    .map(|c| format!("New pairing code {}.", access::pairing::show(&c)));
                self.remote_said(r);
            }
            K::Char('c') => {
                let text = match key.as_str() {
                    "url" => Some(o.web.address.clone()),
                    "code" => o.code.clone(),
                    k => find_cmd(&o, k).map(|c| c.command.clone()),
                };
                match text.filter(|t| !t.is_empty()) {
                    Some(t) => {
                        copy(&t);
                        self.set_flash(format!("Copied: {t}"), false);
                    }
                    None => self.set_flash("There is nothing to copy here.", true),
                }
            }
            K::Char('d') => {
                if key.starts_with("browser:") || key.starts_with("pushb:") {
                    self.setup.ask_confirm(&key);
                } else {
                    self.set_flash("There is nothing to remove here.", true);
                }
            }
            K::Enter | K::Char(' ') => self.remote_enter(&o, &key),
            _ => return false,
        }
        true
    }

    fn remote_enter(&mut self, o: &Overview, key: &str) {
        let s = &o.settings;
        match key {
            "web" => {
                let svc = Service::Web;
                let mut t = crate::hosting::Threads::default();
                let r = Host::new(&mut t).switch(svc, !s.enabled(svc));
                self.remote_said(r);
            }
            "recipe" => {
                let i = Recipe::ALL
                    .iter()
                    .position(|r| *r == s.web_recipe)
                    .unwrap_or(0);
                let next = Recipe::ALL[(i + 1) % Recipe::ALL.len()];
                self.remote_set("web_recipe", Value::from(next.word()));
            }
            "address" => {
                let ips: Vec<&str> = o
                    .interfaces
                    .iter()
                    .filter(|i| i.kind != "loopback")
                    .map(|i| i.ip.as_str())
                    .collect();
                let cur = recipe::chosen_ip(s, &o.interfaces)
                    .map(|i| i.to_string())
                    .unwrap_or_default();
                if let Some(next) = cycle(&ips, &cur) {
                    self.remote_set("web_address", Value::from(next));
                }
            }
            "hostname" => {
                let names: Vec<&str> = o.hostnames.iter().map(String::as_str).collect();
                let cur = recipe::chosen_name(s, &o.hostnames).unwrap_or_default();
                if let Some(next) = cycle(&names, &cur) {
                    self.remote_set("web_hostname", Value::from(next));
                }
            }
            "web_port" => self.setup.ask_port(key),
            "code" => {
                let r = access::pairing::issue()
                    .map(|c| format!("New pairing code {}.", access::pairing::show(&c)));
                self.remote_said(r);
            }
            k if k.starts_with("notify:") => {
                let kind = &k[7..];
                let on = push::Kind::ALL
                    .iter()
                    .find(|x| x.word() == kind)
                    .is_some_and(|x| push::settings().on(*x));
                let r = push::set(kind, !on);
                self.remote_said(r);
            }
            "notify_test" => {
                let said = push::send_test().1;
                self.remote_said(Ok(said));
            }
            k if k.starts_with("cmd:") => {
                if find_cmd(o, k).is_some_and(|c| !c.command.is_empty()) {
                    self.effect = Some(Effect::RunCommand(k[4..].to_string()));
                } else {
                    self.set_flash("Nothing to run here.", false);
                }
            }
            k if k.starts_with("there:") => {
                self.set_flash("Type this on the other computer: c copies it.", false);
            }
            _ => {}
        }
    }

    /// A port typed at the prompt.
    pub(super) fn remote_port(&mut self, key: &str, text: &str) {
        self.remote_set(key, Value::from(text.trim()));
    }

    /// `y` on "Remove this browser?".
    pub(super) fn remote_remove(&mut self, key: &str) {
        if let Some(id) = key.strip_prefix("pushb:") {
            let r = push::Store::user().remove(id).map(|gone| {
                if gone {
                    "That browser gets no more notifications.".to_string()
                } else {
                    "That browser was already gone.".to_string()
                }
            });
            self.remote_said(r);
            return;
        }
        if let Some(id) = key.strip_prefix("browser:") {
            let r = access::pairing::forget(id).map(|gone| {
                if gone {
                    "Removed. That browser has to pair again.".to_string()
                } else {
                    "That browser was already gone.".to_string()
                }
            });
            self.remote_said(r);
        }
    }
}

/// The entry after `cur` in `list`, round.
fn cycle<'a>(list: &[&'a str], cur: &str) -> Option<&'a str> {
    if list.is_empty() {
        return None;
    }
    let i = list.iter().position(|x| *x == cur).map_or(0, |i| i + 1);
    Some(list[i % list.len()])
}

/// Run a recipe's command with the terminal handed over: the command first, "Run it?", then the
/// OS's own password prompt (pkexec may ask right here in the terminal), then the result.
pub fn run_command(app: &mut App, id: &str, screen: &dyn super::Screen) {
    use std::io::{BufRead as _, Write as _};
    let Some(cmd) = app
        .setup
        .remote
        .as_ref()
        .and_then(|o| find_cmd(o, &format!("cmd:{id}")).cloned())
    else {
        return;
    };
    if screen.suspend().is_err() {
        return;
    }
    println!("\n{}\n\n    {}\n", cmd.title, cmd.command);
    if cmd.admin {
        println!("It needs the administrator. This computer asks for its password in its own prompt; Prism never sees it.");
    }
    print!("Run it? [y/N] ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    let _ = std::io::stdin().lock().read_line(&mut answer);
    let flash = if answer.trim().eq_ignore_ascii_case("y") {
        match recipe::run_command(id, &recipe::OsRunner) {
            Ok(r) => {
                println!(
                    "\n{}\n{}\n",
                    if r.ok { "Done." } else { "It did not work." },
                    r.output
                );
                print!("Press Enter to go back. ");
                let _ = std::io::stdout().flush();
                let _ = std::io::stdin().lock().read_line(&mut answer);
                Some((
                    format!(
                        "{}: {}",
                        if r.ok { "Done" } else { "Did not work" },
                        r.output.lines().next().unwrap_or("")
                    ),
                    !r.ok,
                ))
            }
            Err(e) => Some((format!("{e}"), true)),
        }
    } else {
        Some(("Not run.".to_string(), false))
    };
    let _ = screen.resume();
    if let Some((t, bad)) = flash {
        app.set_flash(t, bad);
    }
    app.remote_refresh();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycles_round() {
        assert_eq!(cycle(&["a", "b"], "a"), Some("b"));
        assert_eq!(cycle(&["a", "b"], "b"), Some("a"));
        assert_eq!(cycle(&["a", "b"], "z"), Some("a"));
        assert_eq!(cycle(&[], "z"), None);
    }
}
