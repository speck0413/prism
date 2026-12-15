//! Files: a read-only look at the project, like the web app's Files screen. The folder tree with a
//! name search, a file with line numbers (or an image), and Changes: what git sees as changed,
//! new or deleted, the recent commits, and a diff of any of them. Every answer comes from the
//! workspace's `files.*` / `git.*` methods (`prism_core::filesrpc`), so a remote project works
//! the same; they run off the UI thread.

use crate::app::{App, Msg};
use crate::icons::{self, Icon};
use crate::theme::{self, Tokens};
use crate::widgets::*;
use egui::{RichText, Sense, Ui};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum Seg {
    #[default]
    Files,
    Changes,
}

#[derive(Clone, Debug, PartialEq)]
struct Entry {
    name: String,
    dir: bool,
    link: bool,
    size: u64,
    ignored: bool,
}

#[derive(Default)]
struct Git {
    branch: String,
    changed: Vec<String>,
    new: Vec<String>,
    deleted: Vec<String>,
    counts: HashMap<String, (u64, u64)>,
}

#[derive(Clone)]
struct Commit {
    hash: String,
    short: String,
    author: String,
    subject: String,
}

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Add,
    Del,
    Ctx,
    Hunk,
}

#[derive(Clone, Debug)]
struct Row {
    kind: Kind,
    old: Option<u64>,
    new: Option<u64>,
    text: String,
}

#[derive(Clone, Debug)]
struct DiffFile {
    name: String,
    rows: Vec<Row>,
    add: u64,
    del: u64,
}

/// What the viewer shows.
enum Body {
    Loading,
    Failed(String),
    Text(String),
    Image(Vec<u8>),
    Note(String),
    Diff(Vec<DiffFile>, Option<String>, bool),
}

struct Viewer {
    title: String,
    sub: String,
    /// The project-relative file, for "Open".
    file: Option<String>,
    body: Body,
    /// Unchanged runs of a diff shown in full: (file, first row).
    unfolded: HashSet<(usize, usize)>,
}

/// An answer from a background call.
pub(crate) enum Reply {
    Dir(String, Result<Value, String>),
    Search(u64, Result<Value, String>),
    Read(String, Result<Value, String>),
    Status(Result<Value, String>),
    Log(Result<Value, String>),
    Diff(String, Result<Value, String>),
    Commit(String, Result<Value, String>),
}

#[derive(Default)]
pub struct FilesState {
    seg: Seg,
    open: BTreeSet<String>,
    dirs: HashMap<String, Vec<Entry>>,
    ignored: bool,
    query: String,
    hits: Option<(Vec<String>, bool)>,
    asked: u64,
    error: Option<String>,
    view: Option<Viewer>,
    git: Option<Git>,
    git_error: Option<String>,
    log: Vec<Commit>,
    pub(crate) dirty: bool,
}

fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn names(v: &Value, k: &str) -> Vec<String> {
    v.get(k)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

fn size_words(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1_048_576 {
        format!("{} KB", n.div_ceil(1024))
    } else {
        format!("{:.1} MB", n as f64 / 1_048_576.0)
    }
}

fn base64_decode(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    out
}

/// The diff text of git as files with numbered rows (the web app's `parseDiff`).
fn parse_diff(text: &str) -> Vec<DiffFile> {
    let mut out: Vec<DiffFile> = Vec::new();
    let (mut o, mut n) = (0u64, 0u64);
    for l in text.split('\n') {
        if let Some(rest) = l.strip_prefix("diff --git ") {
            let name = rest.rsplit_once(" b/").map_or(rest, |(_, b)| b).to_string();
            out.push(DiffFile {
                name,
                rows: vec![],
                add: 0,
                del: 0,
            });
            continue;
        }
        if out.is_empty() {
            out.push(DiffFile {
                name: String::new(),
                rows: vec![],
                add: 0,
                del: 0,
            });
        }
        let f = out.last_mut().expect("one file at least");
        if let Some(h) = l.strip_prefix("@@ -") {
            let nums: Vec<u64> = h
                .split(|c: char| !c.is_ascii_digit())
                .filter(|s| !s.is_empty())
                .filter_map(|s| s.parse().ok())
                .collect();
            let tail = h
                .rsplit_once("@@")
                .map_or("", |(_, t)| t)
                .trim()
                .to_string();
            // `-a,b +c,d`: the old start is the first number, the new start the third (or second).
            let has_old_len = h.split(' ').next().is_some_and(|p| p.contains(','));
            o = nums.first().copied().unwrap_or(0);
            n = nums
                .get(if has_old_len { 2 } else { 1 })
                .copied()
                .unwrap_or(0);
            f.rows.push(Row {
                kind: Kind::Hunk,
                old: None,
                new: None,
                text: tail,
            });
            continue;
        }
        if f.rows.is_empty() {
            if let Some(name) = l.strip_prefix("+++ ") {
                if f.name.is_empty() {
                    f.name = name.get(2..).unwrap_or(name).to_string();
                }
            }
            continue;
        }
        if l.starts_with('\\') {
            continue;
        }
        if let Some(t) = l.strip_prefix('+') {
            f.rows.push(Row {
                kind: Kind::Add,
                old: None,
                new: Some(n),
                text: t.into(),
            });
            n += 1;
            f.add += 1;
        } else if let Some(t) = l.strip_prefix('-') {
            f.rows.push(Row {
                kind: Kind::Del,
                old: Some(o),
                new: None,
                text: t.into(),
            });
            o += 1;
            f.del += 1;
        } else if l.starts_with(' ') || l.is_empty() {
            f.rows.push(Row {
                kind: Kind::Ctx,
                old: Some(o),
                new: Some(n),
                text: l.get(1..).unwrap_or("").into(),
            });
            o += 1;
            n += 1;
        }
    }
    // A blank last line is the end of the text, not a line of the file.
    for f in &mut out {
        if f.rows
            .last()
            .is_some_and(|r| r.kind == Kind::Ctx && r.text.is_empty())
        {
            f.rows.pop();
        }
    }
    out.retain(|f| !f.name.is_empty() || !f.rows.is_empty());
    out
}

/// What one line of the diff view paints.
enum Line {
    File(String, u64, u64),
    Row(Row),
    Fold(usize, usize, usize),
    Gap(String),
}

const CONTEXT: usize = 3;

/// The lines to paint: changed lines with a little context, longer unchanged runs folded away
/// behind "Show N more lines" until opened.
fn diff_lines(files: &[DiffFile], unfolded: &HashSet<(usize, usize)>) -> Vec<Line> {
    let mut out = Vec::new();
    for (fi, f) in files.iter().enumerate() {
        if files.len() > 1 || !f.name.is_empty() {
            out.push(Line::File(f.name.clone(), f.add, f.del));
        }
        let rows = &f.rows;
        let mut i = 0;
        while i < rows.len() {
            let r = &rows[i];
            match r.kind {
                Kind::Hunk => {
                    if i > 0 {
                        out.push(Line::Gap(r.text.clone()));
                    }
                    i += 1;
                }
                Kind::Add | Kind::Del => {
                    out.push(Line::Row(r.clone()));
                    i += 1;
                }
                Kind::Ctx => {
                    let mut j = i;
                    while j < rows.len() && rows[j].kind == Kind::Ctx {
                        j += 1;
                    }
                    let head = if i == 0 || rows[i - 1].kind == Kind::Hunk {
                        0
                    } else {
                        CONTEXT
                    };
                    let tail = if j == rows.len() || rows[j].kind == Kind::Hunk {
                        0
                    } else {
                        CONTEXT
                    };
                    let run = &rows[i..j];
                    if run.len() > head + tail + 1 && !unfolded.contains(&(fi, i)) {
                        out.extend(run[..head].iter().cloned().map(Line::Row));
                        out.push(Line::Fold(fi, i, run.len() - head - tail));
                        out.extend(run[run.len() - tail..].iter().cloned().map(Line::Row));
                    } else {
                        out.extend(run.iter().cloned().map(Line::Row));
                    }
                    i = j;
                }
            }
        }
    }
    out
}

fn is_html(name: &str) -> bool {
    let l = name.to_lowercase();
    l.ends_with(".html") || l.ends_with(".htm")
}

impl App {
    pub(crate) fn files_shown(&mut self) {
        self.files.dirty = true;
    }

    /// Ask the workspace (off the UI thread) and hand the answer back as a `Reply`.
    fn files_ask(
        &self,
        method: &'static str,
        params: Value,
        wrap: impl FnOnce(Result<Value, String>) -> Reply + Send + 'static,
    ) {
        let Some(api) = self.api() else { return };
        let bus = self.bus.clone();
        std::thread::spawn(move || {
            let r = api
                .project_files(method, &params)
                .map_err(|e| format!("{e:#}"));
            bus.send(Msg::Files(wrap(r)));
        });
    }

    fn load_dir(&self, dir: &str) {
        let d = dir.to_string();
        self.files_ask(
            "files.list",
            json!({ "dir": dir, "ignored": self.files.ignored }),
            move |r| Reply::Dir(d, r),
        );
    }

    fn files_reload(&mut self) {
        self.files.dirty = false;
        match self.files.seg {
            Seg::Files => {
                // Folders that are shut are forgotten, so they are read afresh when opened.
                let open = self.files.open.clone();
                self.files
                    .dirs
                    .retain(|d, _| d.is_empty() || open.contains(d));
                self.load_dir("");
                for d in &open {
                    self.load_dir(d);
                }
                if !self.files.query.trim().is_empty() {
                    self.files_search();
                }
            }
            Seg::Changes => {
                self.files_ask("git.status", json!({}), Reply::Status);
                self.files_ask("git.log", json!({}), Reply::Log);
            }
        }
    }

    fn files_search(&mut self) {
        let q = self.files.query.trim().to_string();
        if q.is_empty() {
            self.files.hits = None;
            return;
        }
        self.files.asked += 1;
        let ask = self.files.asked;
        self.files_ask(
            "files.search",
            json!({ "query": q, "ignored": self.files.ignored }),
            move |r| Reply::Search(ask, r),
        );
    }

    fn open_file(&mut self, rel: &str) {
        let title = rel.rsplit('/').next().unwrap_or(rel).to_string();
        self.files.view = Some(Viewer {
            title,
            sub: rel.to_string(),
            file: Some(rel.to_string()),
            body: Body::Loading,
            unfolded: HashSet::new(),
        });
        let f = rel.to_string();
        self.files_ask("files.read", json!({ "file": rel }), move |r| {
            Reply::Read(f, r)
        });
    }

    fn open_diff(&mut self, rel: Option<&str>, label: &str) {
        let key = label.to_string();
        self.files.view = Some(Viewer {
            title: label.to_string(),
            sub: if rel.is_some() {
                "Changes since the last commit".into()
            } else {
                "Everything that changed since the last commit".into()
            },
            file: None,
            body: Body::Loading,
            unfolded: HashSet::new(),
        });
        let params = match rel {
            Some(f) => json!({ "file": f, "full": true }),
            None => json!({}),
        };
        self.files_ask("git.diff", params, move |r| Reply::Diff(key, r));
    }

    fn open_commit(&mut self, c: &Commit) {
        let title = if c.subject.is_empty() {
            c.short.clone()
        } else {
            c.subject.clone()
        };
        self.files.view = Some(Viewer {
            title: title.clone(),
            sub: format!("{} · {}", c.short, c.author),
            file: None,
            body: Body::Loading,
            unfolded: HashSet::new(),
        });
        self.files_ask("git.show", json!({ "commit": c.hash }), move |r| {
            Reply::Commit(title, r)
        });
    }

    /// An answer arrived. One for something no longer on screen is dropped.
    pub(crate) fn on_files_reply(&mut self, reply: Reply) {
        let f = &mut self.files;
        match reply {
            Reply::Dir(dir, Ok(v)) => {
                let list = v["entries"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|e| Entry {
                                name: text(e, "name").into(),
                                dir: text(e, "kind") == "dir",
                                link: text(e, "kind") == "link",
                                size: e["size"].as_u64().unwrap_or(0),
                                ignored: e["ignored"].as_bool().unwrap_or(false),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                f.dirs.insert(dir, list);
                f.error = None;
            }
            Reply::Dir(..) => f.error = Some("The files couldn't be listed.".into()),
            Reply::Search(ask, r) if ask == f.asked => {
                f.hits = Some(match r {
                    Ok(v) => (names(&v, "hits"), v["cut"].as_bool().unwrap_or(false)),
                    Err(_) => (vec![], false),
                });
            }
            Reply::Search(..) => {}
            Reply::Read(file, r) => {
                let Some(v) = f.view.as_mut().filter(|v| v.file.as_deref() == Some(&file)) else {
                    return;
                };
                v.body = match r {
                    Err(_) => Body::Failed("This file couldn't be opened.".into()),
                    Ok(r) => {
                        let size = r["size"].as_u64().unwrap_or(0);
                        v.sub = format!("{file} · {}", size_words(size));
                        match text(&r, "kind") {
                            "text" => Body::Text(text(&r, "text").into()),
                            "image" => Body::Image(base64_decode(text(&r, "data"))),
                            "large" => Body::Note(format!(
                                "This file is large ({}), so it is not shown here.",
                                size_words(size)
                            )),
                            _ => Body::Note(format!(
                                "This is not a text file ({}), so it is not shown here.",
                                size_words(size)
                            )),
                        }
                    }
                };
            }
            Reply::Status(Ok(v)) => {
                let mut g = Git {
                    branch: text(&v, "branch").into(),
                    changed: names(&v, "changed"),
                    new: names(&v, "new"),
                    deleted: names(&v, "deleted"),
                    counts: HashMap::new(),
                };
                if let Some(c) = v["counts"].as_object() {
                    for (k, n) in c {
                        g.counts.insert(
                            k.clone(),
                            (n[0].as_u64().unwrap_or(0), n[1].as_u64().unwrap_or(0)),
                        );
                    }
                }
                f.git = Some(g);
                f.git_error = None;
            }
            Reply::Status(Err(e)) => {
                f.git_error = Some(if e.contains("not a git") || e.contains("not_found") {
                    "This project is not tracked by git, so there are no changes to show.".into()
                } else {
                    "The changes couldn't be read.".into()
                });
            }
            Reply::Log(r) => {
                f.log = r
                    .ok()
                    .and_then(|v| v["commits"].as_array().cloned())
                    .unwrap_or_default()
                    .iter()
                    .map(|c| Commit {
                        hash: text(c, "hash").into(),
                        short: text(c, "short").into(),
                        author: text(c, "author").into(),
                        subject: text(c, "subject").into(),
                    })
                    .collect();
            }
            Reply::Diff(title, r) | Reply::Commit(title, r) => {
                let Some(v) = f.view.as_mut().filter(|v| v.title == title) else {
                    return;
                };
                v.body = match r {
                    Err(_) => Body::Failed("The changes couldn't be read.".into()),
                    Ok(r) => Body::Diff(
                        parse_diff(text(&r, "diff")),
                        Some(text(&r, "body").to_string()).filter(|b| !b.is_empty()),
                        r["cut"].as_bool().unwrap_or(false),
                    ),
                };
            }
        }
    }

    pub(crate) fn files_view(&mut self, ui: &mut Ui) {
        let t = *theme::current(ui.ctx());
        egui_extras::install_image_loaders(ui.ctx());
        if self.files.dirty {
            self.files_reload();
        }
        if self.files.view.is_some() {
            self.viewer_ui(ui, &t);
            return;
        }
        let mut seg = self.files.seg;
        let options = [
            ("Files".to_string(), "Show files".to_string()),
            ("Changes".to_string(), "Show changes".to_string()),
        ];
        if let Some(i) = segmented(ui, &options, usize::from(seg == Seg::Changes)) {
            seg = if i == 0 { Seg::Files } else { Seg::Changes };
        }
        if seg != self.files.seg {
            self.files.seg = seg;
            self.files.dirty = true;
        }
        ui.add_space(8.0);
        match self.files.seg {
            Seg::Files => self.files_pane(ui, &t),
            Seg::Changes => self.changes_pane(ui, &t),
        }
    }

    fn files_pane(&mut self, ui: &mut Ui, t: &Tokens) {
        let mut reload = false;
        let mut search = false;
        ui.horizontal(|ui| {
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.files.query)
                    .hint_text("Search files by name")
                    .desired_width(260.0),
            );
            r.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, "Search files by name")
            });
            search = r.changed();
            let before = self.files.ignored;
            ui.checkbox(&mut self.files.ignored, "Show ignored");
            if before != self.files.ignored {
                self.files.dirs.clear();
                self.files.hits = None;
                reload = true;
            }
            if quiet_button(ui, "Refresh").clicked() {
                reload = true;
            }
        });
        if search {
            self.files_search();
        }
        if reload {
            self.files_reload();
        }
        ui.add_space(4.0);
        if let Some(e) = self.files.error.clone() {
            error_text(ui, &e);
            return;
        }
        let mut open_file: Option<String> = None;
        let mut toggle: Option<String> = None;
        if let Some((hits, cut)) = self.files.hits.clone() {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if hits.is_empty() {
                        help(ui, "No file has that in its name.");
                    }
                    for rel in &hits {
                        let (dir, name) =
                            rel.rsplit_once('/').map_or(("", &rel[..]), |(d, n)| (d, n));
                        if file_row(
                            ui,
                            t,
                            0,
                            false,
                            None,
                            name,
                            dir,
                            false,
                            &format!("File {rel}"),
                        ) {
                            open_file = Some(rel.clone());
                        }
                    }
                    if cut {
                        help(ui, "Only the first 200 are shown. Type more to narrow it.");
                    }
                });
        } else if !self.files.dirs.contains_key("") {
            help(ui, "Loading…");
        } else {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    if self.files.dirs[""].is_empty() {
                        help(ui, "This project has no files yet.");
                    }
                    self.file_tree_rows(ui, t, "", 0, &mut open_file, &mut toggle);
                });
        }
        if let Some(d) = toggle {
            if !self.files.open.remove(&d) {
                self.files.open.insert(d.clone());
                if !self.files.dirs.contains_key(&d) {
                    self.load_dir(&d);
                }
            }
        }
        if let Some(rel) = open_file {
            self.open_file(&rel);
        }
    }

    fn file_tree_rows(
        &self,
        ui: &mut Ui,
        t: &Tokens,
        dir: &str,
        depth: usize,
        open_file: &mut Option<String>,
        toggle: &mut Option<String>,
    ) {
        let Some(list) = self.files.dirs.get(dir) else {
            ui.horizontal(|ui| {
                ui.add_space(24.0 + depth as f32 * 16.0);
                help(ui, "Loading…");
            });
            return;
        };
        for e in list {
            if e.link {
                continue;
            }
            let rel = if dir.is_empty() {
                e.name.clone()
            } else {
                format!("{dir}/{}", e.name)
            };
            let open = self.files.open.contains(&rel);
            let name = format!("{}{}", e.name, if e.dir { "/" } else { "" });
            let size = if e.dir {
                String::new()
            } else {
                size_words(e.size)
            };
            let label = format!("{} {}", if e.dir { "Folder" } else { "File" }, e.name);
            if file_row(
                ui,
                t,
                depth,
                e.dir,
                e.dir.then_some(open),
                &name,
                &size,
                e.ignored,
                &label,
            ) {
                if e.dir {
                    *toggle = Some(rel.clone());
                } else {
                    *open_file = Some(rel.clone());
                }
            }
            if e.dir && open {
                self.file_tree_rows(ui, t, &rel, depth + 1, open_file, toggle);
                if self.files.dirs.get(&rel).is_some_and(Vec::is_empty) {
                    ui.horizontal(|ui| {
                        ui.add_space(24.0 + (depth + 1) as f32 * 16.0);
                        help(ui, "Empty folder");
                    });
                }
            }
        }
    }

    fn changes_pane(&mut self, ui: &mut Ui, t: &Tokens) {
        if let Some(e) = &self.files.git_error {
            help(ui, e);
            return;
        }
        let Some(g) = self.files.git.as_ref() else {
            help(ui, "Loading…");
            return;
        };
        let total = g.changed.len() + g.new.len() + g.deleted.len();
        let on = if g.branch.is_empty() {
            String::new()
        } else {
            format!(" on {}", g.branch)
        };
        let note = if total == 0 {
            format!("Nothing changed{on}")
        } else {
            format!(
                "{total} {} changed{on}",
                if total == 1 { "file" } else { "files" }
            )
        };
        let mut all = false;
        let mut refresh = false;
        ui.horizontal(|ui| {
            help(ui, &note);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if quiet_button(ui, "Refresh").clicked() {
                    refresh = true;
                }
                if total > 0 && quiet_button(ui, "See all").clicked() {
                    all = true;
                }
            });
        });
        let groups: Vec<(&str, &str, Vec<String>, &str)> = vec![
            ("Changed", "M", g.changed.clone(), "changed"),
            ("New", "+", g.new.clone(), "new"),
            ("Deleted", "−", g.deleted.clone(), "deleted"),
        ];
        let counts = g.counts.clone();
        let log = self.files.log.clone();
        let mut diff: Option<String> = None;
        let mut commit: Option<Commit> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for (title, mark, list, _) in &groups {
                    if list.is_empty() {
                        continue;
                    }
                    ui.add_space(6.0);
                    label_text(ui, &format!("{title} ({})", list.len()));
                    for f in list {
                        let (dir, name) = f.rsplit_once('/').map_or(("", &f[..]), |(d, n)| (d, n));
                        let c = counts.get(f.as_str()).copied();
                        let extra = match c {
                            Some((a, d)) => format!("+{a}  −{d}  {dir}"),
                            None => dir.to_string(),
                        };
                        let mark_c = match *mark {
                            "+" => t.ok.fg,
                            "M" => t.running.fg,
                            _ => t.error.fg,
                        };
                        if change_row(ui, t, mark, mark_c, name, &extra, &format!("{title}: {f}")) {
                            diff = Some(f.clone());
                        }
                    }
                }
                ui.add_space(6.0);
                label_text(ui, &format!("Recent commits ({})", log.len()));
                if log.is_empty() {
                    help(ui, "No commits yet.");
                }
                for c in &log {
                    let subject = if c.subject.is_empty() {
                        "(no message)"
                    } else {
                        &c.subject
                    };
                    if change_row(
                        ui,
                        t,
                        "",
                        t.text_secondary,
                        subject,
                        &c.author,
                        &format!("Commit: {}", c.subject),
                    ) {
                        commit = Some(c.clone());
                    }
                }
            });
        if refresh {
            self.files_reload();
        }
        if all {
            self.open_diff(None, "All changes");
        }
        if let Some(f) = diff {
            let name = f.rsplit('/').next().unwrap_or(&f).to_string();
            self.open_diff(Some(&f), &name);
        }
        if let Some(c) = commit {
            self.open_commit(&c);
        }
    }

    fn viewer_ui(&mut self, ui: &mut Ui, t: &Tokens) {
        let mut close = false;
        let mut open_it: Option<String> = None;
        let can_open = !self.is_remote();
        let Some(v) = self.files.view.as_mut() else {
            return;
        };
        ui.horizontal(|ui| {
            if button_compact(ui, "Back", true).clicked() {
                close = true;
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                label_text(ui, &v.title);
                help(ui, &v.sub);
            });
            if let Some(f) = v.file.as_ref().filter(|f| can_open && is_html(f)) {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if quiet_button(ui, "Open in your browser").clicked() {
                        open_it = Some(f.clone());
                    }
                });
            }
        });
        ui.add_space(4.0);
        hairline(ui);
        match &v.body {
            Body::Loading => help(ui, "Loading…"),
            Body::Failed(m) => error_text(ui, m),
            Body::Note(m) => help(ui, m),
            Body::Text(text) => code_view(ui, t, text),
            Body::Image(bytes) => {
                let uri = format!("bytes://prism-files/{}", v.sub);
                egui::ScrollArea::both()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add(
                            egui::Image::from_bytes(uri, bytes.clone())
                                .max_width(ui.available_width())
                                .alt_text(v.title.clone()),
                        );
                    });
            }
            Body::Diff(files, note, cut) => {
                if let Some(n) = note {
                    help(ui, n);
                }
                let lines = diff_lines(files, &v.unfolded);
                if lines.is_empty() {
                    help(
                        ui,
                        "There is nothing to show for this file (it may be empty or not text).",
                    );
                }
                let mut unfold = None;
                diff_view(ui, t, &lines, &mut unfold);
                if let Some(k) = unfold {
                    v.unfolded.insert(k);
                }
                if *cut {
                    help(ui, "This is long, so only the start is shown.");
                }
            }
        }
        if close {
            self.files.view = None;
        }
        if let Some(rel) = open_it {
            if let Some(ws) = self.ws() {
                (self.cfg.open_path)(&ws.root.join(rel));
            }
        }
    }
}

/// One row of the tree or of the search hits: caret, icon, name, quiet text on the right.
#[allow(clippy::too_many_arguments)]
fn file_row(
    ui: &mut Ui,
    t: &Tokens,
    depth: usize,
    dir: bool,
    open: Option<bool>,
    name: &str,
    right: &str,
    ignored: bool,
    label: &str,
) -> bool {
    let (rect, r) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 26.0), Sense::click());
    if r.hovered() {
        ui.painter().rect_filled(rect, 4, t.action_hover);
    }
    let x = rect.min.x + 8.0 + depth as f32 * 16.0;
    if let Some(open) = open {
        icons::paint(
            ui,
            if open {
                Icon::ExpandMore
            } else {
                Icon::ChevronRight
            },
            egui::Rect::from_center_size(
                egui::pos2(x + 7.0, rect.center().y),
                egui::Vec2::splat(14.0),
            ),
            t.text_secondary,
        );
    }
    icons::paint(
        ui,
        if dir { Icon::FolderOpen } else { Icon::File },
        egui::Rect::from_center_size(
            egui::pos2(x + 26.0, rect.center().y),
            egui::Vec2::splat(14.0),
        ),
        t.text_secondary,
    );
    let ink = if ignored {
        t.text_secondary
    } else {
        t.text_primary
    };
    let font = egui::FontId::new(13.0, egui::FontFamily::Proportional);
    let g = ui
        .painter()
        .layout_no_wrap(name.to_string(), font.clone(), ink);
    ui.painter().galley(
        egui::pos2(x + 40.0, rect.center().y - g.size().y / 2.0),
        g,
        ink,
    );
    if !right.is_empty() {
        let g = ui.painter().layout_no_wrap(
            right.to_string(),
            egui::FontId::new(12.0, egui::FontFamily::Proportional),
            t.text_secondary,
        );
        ui.painter().galley(
            egui::pos2(
                rect.max.x - g.size().x - 8.0,
                rect.center().y - g.size().y / 2.0,
            ),
            g,
            t.text_secondary,
        );
    }
    let label = label.to_string();
    r.widget_info(move || egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label.clone()));
    r.clicked()
}

/// A row of the changes list: a one-letter mark, the name, the quiet text.
fn change_row(
    ui: &mut Ui,
    t: &Tokens,
    mark: &str,
    mark_colour: egui::Color32,
    name: &str,
    right: &str,
    label: &str,
) -> bool {
    let (rect, r) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 26.0), Sense::click());
    if r.hovered() {
        ui.painter().rect_filled(rect, 4, t.action_hover);
    }
    let mid = rect.center().y;
    if !mark.is_empty() {
        let g = ui.painter().layout_no_wrap(
            mark.to_string(),
            egui::FontId::new(13.0, egui::FontFamily::Monospace),
            mark_colour,
        );
        ui.painter().galley(
            egui::pos2(rect.min.x + 10.0, mid - g.size().y / 2.0),
            g,
            mark_colour,
        );
    }
    let g = ui.painter().layout_no_wrap(
        name.to_string(),
        egui::FontId::new(13.0, egui::FontFamily::Proportional),
        t.text_primary,
    );
    ui.painter().galley(
        egui::pos2(rect.min.x + 30.0, mid - g.size().y / 2.0),
        g,
        t.text_primary,
    );
    let g = ui.painter().layout_no_wrap(
        right.to_string(),
        egui::FontId::new(12.0, egui::FontFamily::Proportional),
        t.text_secondary,
    );
    ui.painter().galley(
        egui::pos2(rect.max.x - g.size().x - 8.0, mid - g.size().y / 2.0),
        g,
        t.text_secondary,
    );
    let label = label.to_string();
    r.widget_info(move || egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label.clone()));
    r.clicked()
}

const ROW: f32 = 18.0;

fn mono(s: &str, colour: egui::Color32) -> RichText {
    RichText::new(s)
        .font(egui::FontId::new(12.0, egui::FontFamily::Monospace))
        .color(colour)
}

/// A file's text with a line-number gutter, scrolling in its own box. Only the lines on screen
/// are laid out.
fn code_view(ui: &mut Ui, t: &Tokens, text: &str) {
    let lines: Vec<&str> = text.lines().collect();
    let width = lines.len().to_string().len();
    egui::ScrollArea::both()
        .auto_shrink([false, false])
        .show_rows(ui, ROW, lines.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for i in range {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    ui.label(mono(&format!("{:>width$}", i + 1), t.text_secondary));
                    ui.add(
                        egui::Label::new(mono(lines[i], t.text_primary))
                            .wrap_mode(egui::TextWrapMode::Extend),
                    );
                });
            }
        });
}

/// Changed lines green and red with old and new line numbers; unchanged runs folded.
fn diff_view(ui: &mut Ui, t: &Tokens, lines: &[Line], unfold: &mut Option<(usize, usize)>) {
    egui::ScrollArea::both()
        .auto_shrink([false, false])
        .show_rows(ui, ROW, lines.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for i in range {
                match &lines[i] {
                    Line::File(name, add, del) => {
                        ui.horizontal(|ui| {
                            label_text(ui, name);
                            ui.label(mono(&format!("+{add}"), t.ok.fg));
                            ui.label(mono(&format!("−{del}"), t.error.fg));
                        });
                    }
                    Line::Gap(text) => {
                        ui.label(mono(
                            if text.is_empty() { "⋯" } else { text },
                            t.text_secondary,
                        ));
                    }
                    Line::Fold(file, at, n) => {
                        let label =
                            format!("Show {n} more {}", if *n == 1 { "line" } else { "lines" });
                        let r = quiet_button(ui, &label);
                        let name = format!("Show {n} more unchanged lines");
                        r.widget_info(move || {
                            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, name.clone())
                        });
                        if r.clicked() {
                            *unfold = Some((*file, *at));
                        }
                    }
                    Line::Row(r) => {
                        let (bg, mark, ink) = match r.kind {
                            Kind::Add => (Some(t.ok.bg), "+", t.ok.fg),
                            Kind::Del => (Some(t.error.bg), "−", t.error.fg),
                            _ => (None, " ", t.text_primary),
                        };
                        let (rect, resp) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width().max(600.0), ROW),
                            Sense::hover(),
                        );
                        if let Some(bg) = bg {
                            ui.painter().rect_filled(rect, 0, bg);
                        }
                        let num = |n: Option<u64>| n.map_or(String::new(), |n| n.to_string());
                        let line =
                            format!("{:>5} {:>5} {} {}", num(r.old), num(r.new), mark, r.text);
                        let said = format!(
                            "{} {}",
                            match r.kind {
                                Kind::Add => "Added",
                                Kind::Del => "Removed",
                                _ => "Unchanged",
                            },
                            r.text
                        );
                        resp.widget_info(move || {
                            egui::WidgetInfo::labeled(egui::WidgetType::Label, true, said.clone())
                        });
                        let g = ui.painter().layout_no_wrap(
                            line,
                            egui::FontId::new(12.0, egui::FontFamily::Monospace),
                            ink,
                        );
                        ui.painter().galley(
                            egui::pos2(rect.min.x + 4.0, rect.center().y - g.size().y / 2.0),
                            g,
                            ink,
                        );
                    }
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips_what_the_server_sends() {
        assert_eq!(base64_decode("aGVsbG8="), b"hello");
        assert_eq!(base64_decode("aGk="), b"hi");
        assert_eq!(
            base64_decode(&prism_core::filesrpc::base64(b"\x00\xff\x10 abc")),
            b"\x00\xff\x10 abc"
        );
    }

    #[test]
    fn a_diff_is_numbered_per_file_and_long_runs_fold() {
        let text = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,12 +1,12 @@\n-old\n+new\n c1\n c2\n c3\n c4\n c5\n c6\n c7\n c8\n c9\n c10\n c11\n";
        let files = parse_diff(text);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, "src/a.rs");
        assert_eq!((files[0].add, files[0].del), (1, 1));
        let first_ctx = files[0].rows.iter().find(|r| r.kind == Kind::Ctx).unwrap();
        assert_eq!((first_ctx.old, first_ctx.new), (Some(2), Some(2)));
        // 11 unchanged lines after the change: 3 shown, the rest folded away.
        let folded = diff_lines(&files, &HashSet::new());
        assert!(folded.iter().any(|l| matches!(l, Line::Fold(0, _, 8))));
        let open: HashSet<_> = [(0usize, 3usize)].into();
        assert!(!diff_lines(&files, &open)
            .iter()
            .any(|l| matches!(l, Line::Fold(..))));
    }
}
