//! What the app remembers between runs, in the user's config folder: recent folders and the
//! look settings. Nothing about sign-in is ever stored here.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const MAX_RECENT: usize = 8;

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub recent: Vec<PathBuf>,
    /// `system`, `light` or `dark`.
    pub theme: String,
    pub reduced_motion: bool,
    pub zoom: f32,
    /// Last desktop conversation in each workspace.
    pub chats: BTreeMap<String, String>,
    /// Text typed but not yet sent, per project folder: kept so a closed window loses nothing.
    pub drafts: BTreeMap<String, String>,
    /// The sidebar's open and closed chats, per project folder: folder -> chat id -> open.
    pub expanded: BTreeMap<String, BTreeMap<String, bool>>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            recent: Vec::new(),
            theme: "system".into(),
            reduced_motion: false,
            zoom: 1.0,
            chats: BTreeMap::new(),
            drafts: BTreeMap::new(),
            expanded: BTreeMap::new(),
        }
    }
}

fn file(dir: &Path) -> PathBuf {
    dir.join("settings.json")
}

impl Settings {
    pub fn load(dir: &Path) -> Self {
        let v: Value = std::fs::read_to_string(file(dir))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(Value::Null);
        let d = Self::default();
        Self {
            recent: v["recent"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|p| p.as_str().map(PathBuf::from))
                        .collect()
                })
                .unwrap_or_default(),
            theme: v["theme"].as_str().unwrap_or(&d.theme).to_string(),
            reduced_motion: v["reduced_motion"].as_bool().unwrap_or(d.reduced_motion),
            zoom: v["zoom"]
                .as_f64()
                .map_or(d.zoom, |z| (z as f32).clamp(0.5, 3.0)),
            chats: serde_json::from_value(v["chats"].clone()).unwrap_or_default(),
            drafts: serde_json::from_value(v["drafts"].clone()).unwrap_or_default(),
            expanded: serde_json::from_value(v["expanded"].clone()).unwrap_or_default(),
        }
    }

    /// Best effort: a settings file that cannot be written must never stop the app.
    pub fn save(&self, dir: &Path) {
        let v = json!({
            "recent": self.recent,
            "theme": self.theme,
            "reduced_motion": self.reduced_motion,
            "zoom": self.zoom,
            "expanded": self.expanded,
            "chats": self.chats,
            "drafts": self.drafts,
        });
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(
            file(dir),
            serde_json::to_string_pretty(&v).unwrap_or_default(),
        );
    }

    /// Put `folder` first, dropping an older entry for it and entries that no longer exist.
    pub fn remember(&mut self, folder: &Path) {
        self.recent.retain(|p| p != folder && p.is_dir());
        self.recent.insert(0, folder.to_path_buf());
        self.recent.truncate(MAX_RECENT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_folders_round_trip_newest_first_and_skip_missing_ones() {
        let cfg = tempfile::tempdir().unwrap();
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mut s = Settings::load(cfg.path());
        assert!(s.recent.is_empty());
        s.remember(a.path());
        s.remember(b.path());
        s.remember(a.path());
        s.theme = "dark".into();
        s.save(cfg.path());
        let back = Settings::load(cfg.path());
        assert_eq!(back.recent, [a.path(), b.path()]);
        assert_eq!(back.theme, "dark");
        drop(b);
        let mut back = back;
        back.remember(a.path());
        assert_eq!(back.recent, [a.path()]);
    }
}
