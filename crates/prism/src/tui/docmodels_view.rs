//! Settings > Document models in the terminal app: each model that reads attached documents on
//! this computer, default or custom, present or missing, its size; Enter downloads a missing one
//! (only on a key press), with progress; c sets your own file or Hugging Face model (used as
//! given, no checksum); u goes back to the default; x stops a download.

use super::app::App;
use super::setup_view::Row;
use prism_core::docmodels::{self, Origin, Role, Status};

/// The keys the footer shows in this section.
pub const KEYS: &str = "↑↓ item  Enter download  c your own model  u default  x stop";

/// What the custom-model prompt asks.
pub const HINT: &str =
    "Your own model: a file path or hf:owner/name/file (used as given, no checksum); empty: the default";

fn mb(n: u64) -> String {
    format!("{} MB", (n as f64 / 1e6).round().max(1.0))
}

/// The rows for a status.
pub fn rows(s: &Status) -> Vec<Row> {
    let mut v = Vec::new();
    let dl = &s.download;
    if dl.running {
        let who = dl.role.map_or("models", Role::name);
        let of = if dl.total > 0 {
            format!(" of {}", mb(dl.total))
        } else {
            String::new()
        };
        v.push(Row {
            label: format!("Downloading {who}"),
            detail: format!("{}{of}  (x stops)", mb(dl.done)),
            key: "progress".into(),
        });
    } else if let Some(e) = &dl.error {
        v.push(Row {
            label: "Download failed".into(),
            detail: e.clone(),
            key: "failed".into(),
        });
    }
    for r in &s.roles {
        let word = match r.from {
            Origin::Custom => "Your model",
            Origin::Bundled => "Installed with Prism",
            Origin::Downloaded => "Downloaded",
            Origin::Missing => "Missing",
        };
        let mut detail = String::new();
        if r.size > 0 {
            detail.push_str(&mb(r.size));
            detail.push_str(" · ");
        }
        match &r.custom {
            Some(c) => detail.push_str(&format!("Custom: {c}")),
            None => detail.push_str(&format!("Default: {}", r.default)),
        }
        if let Some(n) = &r.note {
            detail.push_str(&format!(" · {n}"));
        }
        if r.downloadable {
            detail.push_str(" · Enter downloads");
        }
        v.push(Row {
            label: format!("{}: {word}", r.name),
            detail,
            key: r.role.key().into(),
        });
    }
    if s.missing_bytes > 0 && !dl.running {
        v.push(Row {
            label: "Download all missing".into(),
            detail: format!("{} · Enter", mb(s.missing_bytes)),
            key: "all".into(),
        });
    }
    v
}

impl App {
    /// A key in Settings > Document models; true when it was this section's.
    pub(super) fn docmodels_key(&mut self, code: crossterm::event::KeyCode) -> bool {
        use crossterm::event::KeyCode as K;
        let key = self.setup.selected_key().unwrap_or_default();
        let role = Role::parse(&key);
        match code {
            K::Enter => {
                let roles: Vec<Role> = role.into_iter().collect();
                if role.is_none() && key != "all" {
                    return true;
                }
                let r = docmodels::start_download(&roles);
                self.docmodels_said(r);
            }
            K::Char('c') => match role {
                Some(r) => self.setup.ask_text(&format!("docm:{}", r.key())),
                None => self.set_flash("Pick a model first.", true),
            },
            K::Char('u') => {
                if let Some(r) = role {
                    let said = docmodels::set_custom(r, "");
                    self.docmodels_said(said);
                }
            }
            K::Char('x') => {
                docmodels::stop_download();
                self.set_flash("Stopping the download.", false);
            }
            // Nothing is added or removed here.
            K::Char('a' | 'd') => {}
            _ => return false,
        }
        true
    }

    /// The prompt's answer for `docm:<role>`.
    pub(super) fn docmodels_set(&mut self, key: &str, text: &str) {
        if let Some(r) = key.strip_prefix("docm:").and_then(Role::parse) {
            let said = docmodels::set_custom(r, text.trim());
            self.docmodels_said(said);
        }
    }

    fn docmodels_said(&mut self, r: anyhow::Result<String>) {
        match r {
            Ok(m) => self.set_flash(m, false),
            Err(e) => self.set_flash(format!("{e:#}"), true),
        }
        self.setup.rebuild_rows();
    }
}
