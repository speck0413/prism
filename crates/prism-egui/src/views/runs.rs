//! Runs: every model call the prism made for this folder, outstanding failures first, as a dense table
//! (13 px cells, 34 px rows, hairlines), with totals by model when model choices are shown.

use crate::app::{App, Problem};
use crate::fmt;
use crate::theme::{self, Tokens};
use crate::widgets::*;
use egui::{Align, Layout, Pos2, Rect, RichText, Sense, Ui};
use prism_core::engine::DispatchRecord;
use prism_core::stats::{self, GroupBy, Row};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum SortBy {
    #[default]
    When,
    Model,
    Duration,
    Cost,
}

/// Calls listed before the rest fold behind "Show N earlier calls" (house style: a list that can
/// grow collapses).
const CALLS_SHOWN: usize = 50;

#[derive(Default)]
pub struct RunsState {
    history: stats::History,
    failure_count: String,
    by_model: Vec<Row>,
    total: Row,
    pub(crate) dirty: bool,
    loaded: bool,
    sort: SortBy,
    ascending: bool,
    /// The run that stopped for the person, with its options (a folder on this machine only).
    pub(crate) pending: Option<prism_core::runstate::Recommendation>,
    /// What that run was asked to do, in the person's words.
    pending_request: String,
    /// Calls whose details the person opened or closed, by position in the append-only log.
    toggled: std::collections::HashSet<usize>,
    /// The calls beyond the newest `CALLS_SHOWN` are open (a long history folds).
    all_calls: bool,
    /// The person folded the totals by model away (they start open).
    totals_closed: bool,
    /// The option picked that needs a line of text, and that line.
    pub(crate) picked: Option<String>,
    pub(crate) answer_text: String,
    /// An answer is running (the run goes on in the background).
    pub(crate) answering: bool,
    /// The run box: what to do, the check (empty: the project's), and the run going on.
    pub(crate) request: String,
    pub(crate) check: String,
    pub(crate) started: Option<std::time::Instant>,
    pub(crate) started_spent: f64,
    pub(crate) progress: Vec<String>,
    /// How the last run ended: (it worked, the sentence).
    pub(crate) result: Option<(bool, String)>,
    pub(crate) pending_checked: Option<std::time::Instant>,
    /// A chat answer's topic name, by session id: its Task cell (no request is on record).
    pub(crate) chat_topics: std::collections::HashMap<String, String>,
    /// Why the sandbox could not start for the run just asked for (the run did not start).
    pub(crate) sandbox_card: Option<String>,
    /// A call's record, open in its own window.
    record: Option<RecordView>,
    /// Stop was clicked and waits for the person to confirm.
    pub(crate) confirm_stop: bool,
    /// Stop was confirmed: the run is ending.
    pub(crate) stopping: bool,
}

/// A call's record as the window shows it.
struct RecordView {
    path: std::path::PathBuf,
    /// Who spoke or what was done, and the words.
    lines: Vec<(String, String)>,
    /// The file is longer than what is shown.
    cut: bool,
}

/// How much of a record the window reads (bytes).
const RECORD_MAX: u64 = 2_000_000;

/// The start of a file as text: UTF-8, anything else replaced; and whether more follows.
fn read_capped(path: &std::path::Path, max: u64) -> std::io::Result<(String, bool)> {
    use std::io::Read;
    let mut buf = Vec::new();
    let f = std::fs::File::open(path)?;
    f.take(max + 1).read_to_end(&mut buf)?;
    let cut = buf.len() as u64 > max;
    buf.truncate(max as usize);
    if cut {
        // Stop at the last whole line, so no half a line is shown.
        if let Some(i) = buf.iter().rposition(|b| *b == b'\n') {
            buf.truncate(i);
        }
    }
    Ok((String::from_utf8_lossy(&buf).into_owned(), cut))
}

/// The record in plain words: the answer's text and what it did, one entry each. Lines the
/// backend's parser knows are shown that way; when it knows none, the lines are shown as they are.
fn readable(
    text: &str,
    parse: Option<prism_core::backend::TranscriptParser>,
) -> Vec<(String, String)> {
    use prism_core::stream::Event;
    let mut out: Vec<(String, String)> = Vec::new();
    if let Some(parse) = parse {
        let failed = "It failed";
        for line in text.lines() {
            for e in parse(line) {
                match e {
                    Event::Text { text } if !text.trim().is_empty() => {
                        out.push(("The assistant said".into(), text))
                    }
                    Event::ToolUse { name, input, .. } => out.push((
                        crate::views::chat::tool_label(&name).to_string(),
                        crate::views::chat::tool_summary(&name, &input.to_string()),
                    )),
                    Event::ToolResult {
                        is_error, preview, ..
                    } if !preview.trim().is_empty() => out.push((
                        if is_error { failed } else { "It got back" }.into(),
                        preview,
                    )),
                    Event::Done(d) if d.is_error && !d.result.trim().is_empty() => {
                        out.push((failed.into(), d.result))
                    }
                    _ => {}
                }
            }
        }
    }
    if out.is_empty() {
        out = text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| ("Line".to_string(), l.to_string()))
            .collect();
    }
    out
}

/// Starts the error text of a run that did not start because the sandbox could not.
const SANDBOX_MARK: &str = "\u{1}sandbox:";

/// The error of a run as the text the window carries: the sandbox's reason is kept apart.
fn run_error(e: &anyhow::Error) -> String {
    match e.downcast_ref::<prism_core::sandbox::Unavailable>() {
        Some(u) => format!("{SANDBOX_MARK}{}", u.why),
        None => format!("{e:#}"),
    }
}

impl RunsState {
    fn sorted(&self) -> Vec<usize> {
        let records = &self.history.records;
        let resolved = self.history.resolved();
        let mut v: Vec<_> = (0..records.len())
            .filter(|i| !resolved.contains(i))
            .collect();
        match self.sort {
            // The default puts outstanding failures first, newest first within each group.
            SortBy::When => {
                v.sort_by_key(|&i| (!self.ascending && records[i].failed(), &records[i].ts))
            }
            SortBy::Model => v.sort_by_key(|&i| &records[i].model),
            SortBy::Duration => v.sort_by_key(|&i| records[i].duration_ms),
            SortBy::Cost => v.sort_by(|&a, &b| {
                records[a]
                    .cost_usd
                    .partial_cmp(&records[b].cost_usd)
                    .unwrap_or(std::cmp::Ordering::Equal)
            }),
        }
        if !self.ascending {
            v.reverse();
        }
        v
    }
}

/// `4:33 PM`-style time of a record on this machine's clock: the time today, the date and time
/// otherwise.
fn when(ts: &str, today: &str) -> String {
    let local = crate::fmt::unix_from_iso(ts).map(prism_core::text::local_iso);
    let ts = local.as_deref().unwrap_or(ts);
    let (date, time) = (ts.get(..10).unwrap_or(ts), ts.get(11..16).unwrap_or(""));
    if date.len() < 10 || time.is_empty() {
        return "—".to_string();
    }
    if date == today {
        return format!("Today {time}");
    }
    let month = date
        .get(5..7)
        .and_then(|m| m.parse::<usize>().ok())
        .and_then(|m| {
            [
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ]
            .get(m.wrapping_sub(1))
            .copied()
        });
    let day = date.get(8..10).and_then(|d| d.parse::<u32>().ok());
    match (day, month) {
        (Some(d), Some(m)) => format!("{d} {m} {time}"),
        _ => "—".to_string(),
    }
}

impl App {
    /// Everything spent in this project, as the Runs list totals it.
    pub(crate) fn spent(&self) -> f64 {
        self.runs.total.cost_usd
    }

    /// Keep the runs fresh for the status bar and header even when Runs is not shown.
    pub(crate) fn ensure_runs(&mut self) {
        // A run started in a terminal can stop for the person at any time: look every 2 s.
        if self
            .runs
            .pending_checked
            .is_none_or(|t| t.elapsed() > std::time::Duration::from_secs(2))
        {
            self.runs.pending_checked = Some(std::time::Instant::now());
            self.load_pending();
        }
        if (self.runs.dirty || !self.runs.loaded) && self.ws.as_ref().is_some_and(|w| w.initialised)
        {
            self.refresh_runs_quietly(false);
        }
    }

    /// The run that waits for the person, and what it was asked to do.
    fn load_pending(&mut self) {
        let state = self
            .ws()
            .and_then(|ws| prism_core::runstate::RunState::load(ws, 0, "run"));
        self.runs.pending_request = state
            .as_ref()
            .map(|s| s.request.clone())
            .unwrap_or_default();
        self.runs.pending = state.and_then(|s| s.needs_you);
    }

    fn refresh_runs(&mut self) {
        self.refresh_runs_quietly(true);
    }

    /// Read the runs. A read that fails while the file is being written keeps what was shown;
    /// only the Runs page complains.
    fn refresh_runs_quietly(&mut self, complain: bool) {
        let Some(api) = self.api() else { return };
        match api.runs(None) {
            Ok(history) => {
                let (rows, total) = stats::aggregate(&history.records, GroupBy::Model);
                self.runs.chat_topics = self
                    .ws()
                    .map(prism_core::topics::Index::all)
                    .unwrap_or_default()
                    .into_iter()
                    .flat_map(|i| {
                        let name = crate::tree::chat_name(&i);
                        i.threads.into_iter().map(move |t| {
                            let label = if t.label.is_empty() {
                                name.clone()
                            } else {
                                t.label
                            };
                            (t.session, label)
                        })
                    })
                    .filter(|(s, l)| !s.is_empty() && !l.is_empty())
                    .collect();
                let failed = history.failed();
                self.runs.failure_count = if failed == 0 {
                    String::new()
                } else {
                    let words = prism_core::templates::message(
                        self.ws(),
                        "run_failure_count",
                        &[("n", &failed.to_string())],
                    );
                    format!(" · {words}")
                };
                self.runs.history = history;
                self.runs.by_model = rows;
                self.runs.total = total;
            }
            Err(e) if prism_core::api::is_link_down(&e) => {}
            Err(e) if complain => self.problem(Problem::new(
                "The list of runs couldn't be read.",
                format!("{e:#}"),
            )),
            Err(e) => self.log(format!("runs could not be read just now: {e:#}")),
        }
        self.load_pending();
        self.runs.loaded = true;
        self.runs.dirty = false;
    }

    /// Answer the stopped run with option `id` on a worker thread; the run goes on there.
    fn answer_run(&mut self, id: String, text: Option<String>) {
        let Some(ws) = self.ws().cloned() else { return };
        self.runs.answering = true;
        self.runs.picked = None;
        self.runs.answer_text.clear();
        self.log(format!("answering the stopped run: {id}"));
        self.run_begins();
        let bus = self.bus.clone();
        std::thread::spawn(move || {
            let r = prism_core::run::answer(&ws, &id, text.as_deref(), &mut |l| {
                bus.send(crate::app::Msg::RunLine(l.to_string()))
            })
            .map(|o| (o, Vec::new()))
            .map_err(|e| run_error(&e));
            bus.send(crate::app::Msg::RunAnswered(r));
        });
    }

    /// The run box: start `prism run` with the request and the check (empty: the project's).
    pub(crate) fn start_run(&mut self) {
        let Some(ws) = self.ws().cloned() else { return };
        let request = self.runs.request.trim().to_string();
        if request.is_empty() || self.runs.started.is_some() {
            return;
        }
        // The person's uncommitted changes are committed first (or the run is cancelled).
        if !self.clean_to_start(crate::views::commitfirst::Start::Run) {
            return;
        }
        let check = Some(self.runs.check.trim().to_string()).filter(|c| !c.is_empty());
        self.log(format!("starting a run: {request}"));
        self.run_begins();
        let bus = self.bus.clone();
        std::thread::spawn(move || {
            let r = prism_core::run::start(&ws, &request, check.as_deref(), &mut |l| {
                bus.send(crate::app::Msg::RunLine(l.to_string()))
            })
            .map(|o| (o, Vec::new()))
            .map_err(|e| run_error(&e));
            bus.send(crate::app::Msg::RunAnswered(r));
        });
    }

    fn run_begins(&mut self) {
        self.runs.started = Some(std::time::Instant::now());
        self.runs.started_spent = self.runs.total.cost_usd;
        self.runs.progress.clear();
        self.runs.result = None;
        self.runs.confirm_stop = false;
        self.runs.stopping = false;
    }

    /// Read a call's record and show it in a window of its own.
    fn show_record(&mut self, r: &DispatchRecord) {
        let Some(ws) = self.ws() else { return };
        let path = ws.root.join(&r.transcript);
        let parser = self
            .ws()
            .and_then(|ws| prism_core::config::Config::load(ws).ok())
            .and_then(|c| prism_core::backend::resolve(&c, &r.backend).ok())
            .and_then(|b| b.transcript_parser());
        let (text, cut) = match read_capped(&path, RECORD_MAX) {
            Ok(t) => t,
            Err(e) => {
                self.problem(Problem::new(
                    "The record couldn't be read.",
                    format!("{}: {e}", path.display()),
                ));
                return;
            }
        };
        self.runs.record = Some(RecordView {
            path,
            lines: readable(&text, parser),
            cut,
        });
    }

    fn record_dialog(&mut self, ctx: &egui::Context) {
        let Some(view) = self.runs.record.as_ref() else {
            return;
        };
        let t = *theme::current(ctx);
        let mut close = false;
        let mut open_file = false;
        let out = dialog_with(
            ctx,
            "run_record",
            760.0,
            "What happened in this call",
            |ui, part| {
                if part == Part::Body {
                    egui::ScrollArea::vertical()
                    .max_height((ctx.content_rect().height() - 220.0).max(160.0))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        if view.lines.is_empty() {
                            ui.label("Nothing was recorded for this call.");
                        }
                        for (who, text) in &view.lines {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(who)
                                    .text_style(theme::dense())
                                    .color(t.text_secondary),
                            );
                            ui.add(egui::Label::new(RichText::new(text).color(t.text_primary)).wrap());
                        }
                        if view.cut {
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new("The rest is too long to show here. \"Open the file\" has all of it.")
                                    .text_style(theme::dense())
                                    .color(t.text_secondary),
                            );
                        }
                    });
                } else {
                    close |= primary_button(ui, "Close").clicked();
                    open_file |= quiet_button(ui, "Open the file").clicked();
                }
            },
        );
        if out.closed || close {
            self.runs.record = None;
        } else if open_file {
            let p = view.path.clone();
            (self.cfg.open_path)(&p);
        }
    }

    /// Stop the run going now: its processes end (the whole tree) and the files stay as they are.
    fn stop_run(&mut self) {
        self.runs.confirm_stop = false;
        self.runs.stopping = true;
        self.log("stopping the run");
        prism_core::stop::cancel();
    }

    pub(crate) fn on_run_line(&mut self, line: String) {
        self.log(format!("run: {line}"));
        self.runs.progress.push(line);
        self.runs.dirty = true;
    }

    pub(crate) fn on_run_answered(
        &mut self,
        r: Result<(prism_core::run::Outcome, Vec<String>), String>,
    ) {
        use prism_core::run::Outcome;
        self.runs.answering = false;
        self.runs.started = None;
        self.runs.stopping = false;
        self.runs.confirm_stop = false;
        self.refresh_runs_quietly(false);
        self.dash.dirty = true;
        let spent = (self.runs.total.cost_usd - self.runs.started_spent).max(0.0);
        let cost = fmt::usd(spent);
        match r {
            Ok((o, lines)) => {
                // The run is over: an empty box, so Start can't run it again by accident.
                self.runs.request.clear();
                for l in lines {
                    self.log(l);
                }
                let tests = self
                    .ws()
                    .map(prism_core::run::tests_changed_words)
                    .filter(|w| !w.is_empty())
                    .map_or(String::new(), |w| format!("{w} "));
                self.runs.result = Some(match o {
                    Outcome::Done => (true, format!("{tests}Done: the check passed. Cost {cost}.")),
                    Outcome::Left => (
                        true,
                        format!("Stopped. Your files stay as they are. Cost {cost}."),
                    ),
                    Outcome::NeedsYou { why }
                    | Outcome::NoTests { why }
                    | Outcome::Install { why }
                    | Outcome::GatesChanged { why } => {
                        (false, format!("Needs you: {why} Cost {cost}."))
                    }
                    Outcome::NothingChanged { reply } => (
                        false,
                        format!(
                            "{} Cost {cost}.\n{}",
                            prism_core::templates::message(self.ws(), "run_nothing_changed", &[]),
                            reply.trim()
                        ),
                    ),
                    Outcome::Choose(_) => (
                        false,
                        format!("Needs you: pick the next step above. Cost {cost}."),
                    ),
                });
            }
            Err(e) if e.starts_with(SANDBOX_MARK) => {
                // Not run, and nothing changed: the card asks whether to go without it once.
                self.runs.sandbox_card = Some(e[SANDBOX_MARK.len()..].to_string());
            }
            Err(e) => {
                self.runs.result = Some((
                    false,
                    "The run couldn't start or carry on. Try again from Runs.".into(),
                ));
                self.problem(Problem::new(
                    "The run couldn't start or carry on. Try again from Runs.",
                    e,
                ));
            }
        }
    }

    /// The run box: what the run should do, an optional check, Start (Enter starts); then its
    /// progress in yellow, and how it ended with its cost.
    fn run_box(&mut self, ui: &mut Ui, t: &Tokens) {
        if self.ws().is_none() {
            return;
        }
        let found = self
            .ws()
            .and_then(|ws| {
                let cfg = prism_core::config::Config::load(ws).ok()?;
                prism_core::run::gate_command(&ws.root, &cfg)
            })
            .unwrap_or_default();
        let running = self.runs.started.is_some() || self.runs.answering;
        let mut go = false;
        let mut stop = false;
        card_frame(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            label_text(ui, "Start a run");
            ui.horizontal(|ui| {
                let r = ui.add_enabled(
                    !running,
                    egui::TextEdit::singleline(&mut self.runs.request)
                        .hint_text("What should it do? For example: fix the failing price test")
                        .font(theme::input())
                        .margin(egui::Margin::symmetric(8, 4))
                        .min_size(egui::vec2(0.0, 28.0))
                        .desired_width((ui.available_width() - 340.0).max(200.0)),
                );
                accessible_name(ui.ctx(), &r, "What the run should do");
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    go = true;
                }
                let hint = if found.is_empty() {
                    "Check command (none found)".to_string()
                } else {
                    format!("Check: {found}")
                };
                let c = ui.add_enabled(
                    !running,
                    egui::TextEdit::singleline(&mut self.runs.check)
                        .hint_text(hint)
                        .font(theme::input())
                        .margin(egui::Margin::symmetric(8, 4))
                        .min_size(egui::vec2(0.0, 28.0))
                        .desired_width(240.0),
                );
                accessible_name(ui.ctx(), &c, "Check command for this run");
                if c.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    go = true;
                }
                if primary_compact(
                    ui,
                    "Start",
                    !running && !self.runs.request.trim().is_empty(),
                )
                .clicked()
                {
                    go = true;
                }
            });
            if let Some(at) = self.runs.started {
                let last = self
                    .runs
                    .progress
                    .last()
                    .cloned()
                    .unwrap_or_else(|| "Starting".into());
                ui.horizontal(|ui| {
                    chip_icon(
                        ui,
                        Some(crate::icons::Icon::Hourglass),
                        "Running",
                        &t.running,
                    );
                    ui.label(
                        RichText::new(format!(
                            "{} · {} s",
                            crate::fmt::clip(&last, 100),
                            at.elapsed().as_secs()
                        ))
                        .color(t.running.fg),
                    );
                });
                ui.horizontal(|ui| {
                    if self.runs.stopping {
                        ui.label(
                            RichText::new("Stopping…")
                                .text_style(theme::dense())
                                .color(t.text_secondary),
                        );
                    } else if self.runs.confirm_stop {
                        ui.label(
                            RichText::new("Stop this run? Your files stay as they are.")
                                .text_style(theme::dense())
                                .color(t.text_primary),
                        );
                        if danger_button(ui, "Stop the run").clicked() {
                            stop = true;
                        }
                        if button(ui, "Keep going").clicked() {
                            self.runs.confirm_stop = false;
                        }
                    } else if button(ui, "Stop").clicked() {
                        self.runs.confirm_stop = true;
                    }
                });
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs(1));
            } else if let Some((ok, text)) = &self.runs.result {
                let (c, word, icon) = if *ok {
                    (t.ok, "Done", crate::icons::Icon::CheckCircle)
                } else {
                    (t.error, "Needs you", crate::icons::Icon::Person)
                };
                ui.horizontal(|ui| {
                    chip_icon(ui, Some(icon), word, &c);
                    ui.label(RichText::new(text).color(t.text_primary));
                });
            }
        });
        ui.add_space(8.0);
        if let Some(why) = self.runs.sandbox_card.clone() {
            let mut again = false;
            let mut cancel = false;
            egui::Frame::new()
                .fill(t.needs_you.bg)
                .stroke(egui::Stroke::new(1.0, t.needs_you.border))
                .corner_radius(theme::RADIUS_CARD)
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.horizontal(|ui| {
                        chip_icon(ui, Some(crate::icons::Icon::Error), "Needs you", &t.needs_you);
                        ui.add(
                            egui::Label::new(
                                RichText::new(prism_core::sandbox::unavailable_text(&why))
                                    .color(t.text_primary),
                            )
                            .wrap(),
                        );
                    });
                    ui.label(
                        RichText::new("The run did not start. Nothing runs without the sandbox unless you say so.")
                            .text_style(theme::dense())
                            .color(t.text_secondary),
                    );
                    ui.horizontal(|ui| {
                        if danger_button(ui, "Run without it this once").clicked() {
                            again = true;
                        }
                        if button(ui, "Cancel").clicked() {
                            cancel = true;
                        }
                    });
                });
            ui.add_space(8.0);
            if again {
                self.runs.sandbox_card = None;
                if let Some(ws) = self.ws().cloned() {
                    prism_core::sandbox::allow_bare_once(&ws);
                }
                self.start_run();
            }
            if cancel {
                self.runs.sandbox_card = None;
                self.toast("Cancelled. The run was not started.");
            }
        }
        if stop {
            self.stop_run();
        }
        if go && !running && !self.runs.request.trim().is_empty() {
            self.runs.sandbox_card = None;
            self.start_run();
        }
    }

    /// The red card of a run that waits for the person: what happened and one button per option
    /// (add-fact and split ask for a line first).
    fn needs_you_card(&mut self, ui: &mut Ui, t: &Tokens) {
        let Some(rec) = self.runs.pending.clone() else {
            return;
        };
        let c = t.error;
        let mut picked = None;
        let card = egui::Frame::new()
            .fill(c.bg)
            .stroke(egui::Stroke::new(1.0, c.border))
            .corner_radius(theme::RADIUS_CARD)
            .inner_margin(theme::S3 as i8)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                // N-03: a solid badge that names what to do, then which run this is.
                ui.horizontal(|ui| {
                    badge(ui, crate::icons::Icon::Person, "Choose next step", &c);
                    let which = if self.runs.pending_request.is_empty() {
                        "A run stopped and waits for your choice".to_string()
                    } else {
                        format!("Task: {}", fmt::clip(&self.runs.pending_request, 160))
                    };
                    ui.label(RichText::new(which).text_style(theme::label()).color(c.fg));
                });
                ui.label(RichText::new(&rec.why).color(t.text_primary));
                if !rec.tried.is_empty() {
                    ui.label(
                        RichText::new(format!("The agent said: {}", rec.tried))
                            .color(t.text_secondary),
                    );
                }
                if !rec.tail.trim().is_empty() {
                    egui::CollapsingHeader::new("Details")
                        .id_salt("needs-you-details")
                        .default_open(false)
                        .show(ui, |ui| {
                            ui.label(RichText::new(&rec.tail).monospace().size(12.0));
                        });
                }
                ui.add_space(4.0);
                let busy = self.runs.answering;
                if let Some(id) = self.runs.picked.clone() {
                    let hint = if id == "split" {
                        "The smaller first step, in your words"
                    } else {
                        "The fact the agent was missing"
                    };
                    let field = named(text_field(ui, &mut self.runs.answer_text, hint), hint);
                    let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.horizontal(|ui| {
                        let ok = !self.runs.answer_text.trim().is_empty() && !busy;
                        if primary_button_enabled(ui, "Go on", ok).clicked() || (enter && ok) {
                            picked = Some((id.clone(), Some(self.runs.answer_text.clone())));
                        }
                        if quiet_button(ui, "Cancel").clicked() {
                            self.runs.picked = None;
                        }
                    });
                } else {
                    ui.horizontal_wrapped(|ui| {
                        for o in &rec.options {
                            let label = if o.id == rec.default {
                                format!("{} (suggested)", o.title)
                            } else {
                                o.title.clone()
                            };
                            let b = if o.id == rec.default {
                                primary_button_enabled(ui, &label, !busy)
                            } else {
                                button_enabled(ui, &label, !busy)
                            };
                            let b = b.on_hover_text(format!("{} Cost: {}.", o.reason, o.cost));
                            if b.clicked() {
                                if o.needs_text {
                                    self.runs.picked = Some(o.id.clone());
                                } else {
                                    picked = Some((o.id.clone(), None));
                                }
                            }
                        }
                    });
                }
                if busy {
                    ui.label(RichText::new("Working on your answer…").color(t.running.fg));
                }
            })
            .response
            .rect;
        // A 4 px left edge, an icon and a word: colour is never the only cue.
        ui.painter().rect_filled(
            Rect::from_min_max(card.min, Pos2::new(card.min.x + 4.0, card.max.y)),
            0.0,
            c.solid,
        );
        ui.add_space(8.0);
        if let Some((id, text)) = picked {
            self.answer_run(id, text);
        }
    }

    pub(crate) fn runs_view(&mut self, ui: &mut Ui) {
        if self.runs.dirty || !self.runs.loaded {
            self.refresh_runs();
        }
        let t = *theme::current(ui.ctx());
        // Needs you first, then the run box.
        self.commit_first_card(ui, &t, crate::views::commitfirst::Start::Run);
        self.needs_you_card(ui, &t);
        self.run_box(ui, &t);
        if self.runs.history.records.is_empty() {
            // No "nothing has run" under a run that waits (N-03).
            if self.runs.pending.is_some() {
                return;
            }
            ui.add_space(ui.available_height() * 0.25);
            empty_state(
                ui,
                crate::icons::Icon::Runs,
                "Nothing has run yet",
                "Every call to the assistant shows up here with what it cost.",
                None,
            );
            return;
        }
        let n = self.runs.history.records.len();
        ui.label(
            RichText::new(format!(
                "Total {} · {n} call{}{}",
                fmt::usd(self.runs.total.cost_usd),
                if n == 1 { "" } else { "s" },
                self.runs.failure_count
            ))
            .size(12.0)
            .family(crate::fonts::semibold()),
        );
        ui.add_space(4.0);
        let today = prism_core::text::local_iso(prism_core::detached::now())[..10].to_string();
        let rows = self.runs.sorted();
        let result_width = if self.runs.history.earlier.is_empty() {
            80.0
        } else {
            204.0
        };
        let show_models = self.show_models;
        // Columns: (name, width or 0 = the rest, sort key, right aligned)
        let mut cols: Vec<(&str, f32, Option<SortBy>, bool)> = vec![
            ("When", 92.0, Some(SortBy::When), false),
            ("Task", 0.0, None, false),
            ("Step", 130.0, None, false),
            ("Result", result_width, None, false),
        ];
        if show_models {
            cols.push(("Model", 150.0, Some(SortBy::Model), false));
        }
        cols.push(("Took", 96.0, Some(SortBy::Duration), true));
        cols.push(("Cost", 80.0, Some(SortBy::Cost), true));
        let full = ui.available_width();
        let fixed: f32 = cols.iter().map(|c| c.1).sum();
        let rest = (full - fixed).max(64.0);
        let widths: Vec<f32> = cols
            .iter()
            .map(|c| if c.1 == 0.0 { rest } else { c.1 })
            .collect();
        let mut sort = None;
        let mut toggle = None;
        let mut open_record: Option<DispatchRecord> = None;
        // Header.
        let (hrect, _) = ui.allocate_exact_size(egui::vec2(full, 30.0), Sense::hover());
        let mut x = hrect.min.x;
        for ((name, _, by, right), w) in cols.iter().zip(&widths) {
            let cell = Rect::from_min_size(Pos2::new(x, hrect.min.y), egui::vec2(*w, 30.0))
                .shrink2(egui::vec2(10.0, 0.0));
            let sorted = by.is_some_and(|b| b == self.runs.sort);
            let text = RichText::new(*name)
                .size(12.0)
                .family(crate::fonts::semibold())
                .color(t.text_secondary);
            let layout = if *right {
                Layout::right_to_left(Align::Center)
            } else {
                Layout::left_to_right(Align::Center)
            };
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(cell).layout(layout));
            if by.is_some() {
                let r = child.add(egui::Label::new(text).sense(Sense::click()));
                if sorted {
                    crate::icons::icon_colored(
                        &mut child,
                        if self.runs.ascending {
                            crate::icons::Icon::ArrowUp
                        } else {
                            crate::icons::Icon::ArrowDown
                        },
                        12.0,
                        t.text_secondary,
                    );
                }
                let r = r.on_hover_text("Sort by this column");
                let nm = format!("Sort by {name}");
                r.widget_info(move || {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, true, nm.clone())
                });
                if r.clicked() {
                    sort = *by;
                }
            } else {
                child.label(text);
            }
            x += w;
        }
        ui.painter().hline(
            hrect.x_range(),
            hrect.max.y - 0.5,
            egui::Stroke::new(1.0, t.border_strong),
        );
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let hidden = rows.len().saturating_sub(CALLS_SHOWN);
                let limit = if self.runs.all_calls {
                    rows.len()
                } else {
                    CALLS_SHOWN
                };
                for key in rows.into_iter().take(limit) {
                    let r = &self.runs.history.records[key];
                    let earlier = self.runs.history.earlier.get(&key);
                    // R-03: a click opens the row's details under it.
                    let (rect, resp) =
                        ui.allocate_exact_size(egui::vec2(full, 32.0), Sense::click());
                    let failed = r.failed();
                    let is_open = failed != self.runs.toggled.contains(&key);
                    if resp.hovered() || is_open {
                        ui.painter().rect_filled(rect, 0, t.action_hover);
                    }
                    if resp.clicked() {
                        toggle = Some(key);
                    }
                    ui.painter().hline(
                        rect.x_range(),
                        rect.max.y - 0.5,
                        egui::Stroke::new(1.0, t.border_hairline),
                    );
                    // R-01: what the call was for, in the person's words. A chat answer has no
                    // request on record: its topic's name says what the chat was about.
                    let task = r.label.clone().unwrap_or_else(|| {
                        r.task
                            .as_deref()
                            .and_then(|s| s.parse::<u32>().ok())
                            .map(|id| format!("#{id}"))
                            .or_else(|| self.runs.chat_topics.get(&r.session_id).cloned())
                            .unwrap_or_default()
                    });
                    // R-02: a result column with colour, edge and word.
                    let edge = if failed { t.error.solid } else { t.ok.solid };
                    ui.painter().rect_filled(
                        Rect::from_min_size(rect.min, egui::vec2(3.0, rect.height())),
                        0,
                        edge,
                    );
                    let mut result = if failed { "Failed" } else { "Done" }.to_string();
                    if let Some(tries) = earlier {
                        result.push_str(&format!(" · {}", tries.label));
                    }
                    let mut cells: Vec<String> =
                        vec![when(&r.ts, &today), task, step_of(r), result];
                    if show_models {
                        cells.push(self.run_model_display(&r.backend, &r.model));
                    }
                    cells.push(fmt::duration_ms(r.duration_ms));
                    cells.push(fmt::usd(r.cost_usd));
                    let mut x = rect.min.x;
                    for ((text, (name, _, _, right)), w) in cells.iter().zip(&cols).zip(&widths) {
                        let cell =
                            Rect::from_min_size(Pos2::new(x, rect.min.y), egui::vec2(*w, 32.0))
                                .shrink2(egui::vec2(10.0, 0.0));
                        let layout = if *right {
                            Layout::right_to_left(Align::Center)
                        } else {
                            Layout::left_to_right(Align::Center)
                        };
                        let mut child =
                            ui.new_child(egui::UiBuilder::new().max_rect(cell).layout(layout));
                        if *name == "Result" {
                            use crate::icons::{icon_colored, Icon};
                            let icon = if failed {
                                Icon::Error
                            } else {
                                Icon::CheckCircle
                            };
                            icon_colored(&mut child, icon, 14.0, edge);
                        }
                        // Not selectable: a selectable label takes the click, and a click on
                        // the row's text must open the row like a click on its empty parts.
                        child.add(
                            egui::Label::new(RichText::new(text).text_style(theme::dense()))
                                .selectable(false)
                                .truncate(),
                        );
                        x += w;
                    }
                    let name = format!("Details of the call at {}", cells[0]);
                    resp.widget_info(move || {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::Button,
                            true,
                            is_open,
                            name.clone(),
                        )
                    });
                    if is_open {
                        if let Some(p) = row_details(self, ui, r, show_models, &t) {
                            open_record = Some(p);
                        }
                        for i in earlier.into_iter().flat_map(|e| &e.calls) {
                            let Some(old) = self.runs.history.records.get(*i) else {
                                continue;
                            };
                            ui.label(
                                RichText::new(format!(
                                    "{} · {} · {}",
                                    when(&old.ts, &today),
                                    fmt::duration_ms(old.duration_ms),
                                    fmt::usd(old.cost_usd)
                                ))
                                .size(12.0)
                                .color(t.text_secondary),
                            );
                            if let Some(p) = row_details(self, ui, old, show_models, &t) {
                                open_record = Some(p);
                            }
                        }
                    }
                }
                if hidden > 0 {
                    let label = if self.runs.all_calls {
                        "Show only the newest calls".to_string()
                    } else {
                        format!("Show {hidden} earlier calls")
                    };
                    if quiet_button(ui, &label).clicked() {
                        self.runs.all_calls = !self.runs.all_calls;
                    }
                }
                if show_models && !self.runs.by_model.is_empty() {
                    ui.add_space(16.0);
                    let by_model = egui::CollapsingHeader::new(
                        RichText::new(format!("Totals by model ({})", self.runs.by_model.len()))
                            .text_style(theme::label()),
                    )
                    .id_salt("runs_totals_by_model")
                    .open(Some(!self.runs.totals_closed))
                    .show(ui, |ui| {
                        ui.add_space(4.0);
                        totals_table(self, ui, &self.runs.by_model, &t, full);
                    });
                    if by_model.header_response.clicked() {
                        self.runs.totals_closed = !self.runs.totals_closed;
                    }
                }
            });
        if let Some(key) = toggle {
            if !self.runs.toggled.remove(&key) {
                self.runs.toggled.insert(key);
            }
        }
        if let Some(r) = open_record {
            self.show_record(&r);
        }
        self.record_dialog(ui.ctx());
        if let Some(by) = sort {
            if self.runs.sort == by {
                self.runs.ascending = !self.runs.ascending;
            } else {
                self.runs.sort = by;
                self.runs.ascending = false;
            }
        }
    }
}

/// What is known about one call, under its row: what stopped it, what it did, how many steps
/// it took, and a way to its full record. Machine numbers only with model choices shown.
/// Returns the call when "Show the full record" was clicked.
fn row_details(
    app: &App,
    ui: &mut Ui,
    r: &DispatchRecord,
    show_models: bool,
    t: &Tokens,
) -> Option<DispatchRecord> {
    let mut open = None;
    egui::Frame::new()
        .fill(t.surface_sunken)
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            let line = |ui: &mut Ui, text: String| {
                ui.add(
                    egui::Label::new(RichText::new(text).size(12.0).color(t.text_primary)).wrap(),
                );
            };
            if let Some(task) = r.label.as_deref().filter(|l| !l.is_empty()) {
                line(ui, format!("Task: {task}"));
            }
            if let Some(g) = &r.guard_tripped {
                line(ui, format!("A guard stopped it: {g}"));
            } else if r.is_error {
                line(ui, "It ended with an error.".into());
            }
            let did: Vec<String> = r
                .tool_counts
                .iter()
                .map(|(name, n)| format!("{} ({n})", crate::views::chat::tool_label(name)))
                .collect();
            if !did.is_empty() {
                line(ui, format!("What it did: {}", did.join(", ")));
            } else if !r.failed() {
                line(ui, "It answered without using a tool.".into());
            }
            if r.num_turns > 1 {
                line(ui, format!("{} steps", r.num_turns));
            }
            if !r.permission_denials.is_empty() {
                line(
                    ui,
                    match r.permission_denials.len() {
                        1 => "1 thing it was not allowed to do".to_string(),
                        n => format!("{n} things it was not allowed to do"),
                    },
                );
            }
            if show_models {
                line(
                    ui,
                    format!(
                        "{} · {} in, {} out, {} read from cache",
                        app.run_model_display(&r.backend, &r.model),
                        fmt::thousands(r.input_tokens),
                        fmt::thousands(r.output_tokens),
                        fmt::thousands(r.cache_read_tokens),
                    ),
                );
            }
            if !r.transcript.is_empty()
                && app
                    .ws()
                    .is_some_and(|ws| ws.root.join(&r.transcript).is_file())
                && button_compact(ui, "Show the full record", true).clicked()
            {
                open = Some(r.clone());
            }
        });
    open
}

/// The step in plain words. A custom helper can have a machine-generated name.
fn step_of(r: &DispatchRecord) -> String {
    match r.agent.as_deref() {
        None => "Chat answer".into(),
        Some("run") => "Run".into(),
        Some("tdd-red") => "Writing tests".into(),
        Some("tdd-green") => "Making it pass".into(),
        Some("redteam" | "review") => "Reviewing".into(),
        Some("explorer") => "Exploring".into(),
        Some("worker") => "Working".into(),
        Some(_) => "Helper".into(),
    }
}

fn totals_table(app: &App, ui: &mut Ui, rows: &[Row], t: &Tokens, full: f32) {
    for r in rows {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(full, 34.0), Sense::hover());
        ui.painter().hline(
            rect.x_range(),
            rect.max.y - 0.5,
            egui::Stroke::new(1.0, t.border_hairline),
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect.shrink2(egui::vec2(10.0, 0.0)))
                .layout(Layout::left_to_right(Align::Center)),
        );
        child.label(
            RichText::new(format!(
                "Total for {}: {}",
                app.model_display(&r.key),
                fmt::usd(r.cost_usd)
            ))
            .text_style(theme::dense()),
        );
    }
}
#[cfg(test)]
mod record_tests {
    use super::*;
    use prism_core::stream::Event;

    fn parse(line: &str) -> Vec<Event> {
        prism_core::claude::parse::parse_line(line)
    }

    #[test]
    fn a_record_reads_in_plain_words_and_keeps_utf8() {
        let text = concat!(
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"It works — done."},{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}],"usage":{}}}"#,
            "\n",
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"a b"}]}}"#,
            "\n"
        );
        let lines = readable(text, Some(parse));
        assert_eq!(
            lines[0],
            (
                "The assistant said".into(),
                "It works \u{2014} done.".into()
            )
        );
        assert_eq!(lines[1].0, "Ran a command");
        assert_eq!(lines[1].1, "ls");
        assert_eq!(lines[2], ("It got back".into(), "a b".into()));
    }

    #[test]
    fn a_record_nobody_can_parse_is_shown_line_by_line() {
        let lines = readable("one\n\ntwo \u{2014}\n", None);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1].1, "two \u{2014}");
    }

    #[test]
    fn a_long_record_is_cut_at_a_whole_line_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("r.jsonl");
        std::fs::write(&p, "aaaa\nbbbb\ncccc\n").unwrap();
        let (t, cut) = read_capped(&p, 7).unwrap();
        assert!(cut);
        assert_eq!(t, "aaaa");
        let (t, cut) = read_capped(&p, 100).unwrap();
        assert!(!cut);
        assert_eq!(t.lines().count(), 3);
        // Bytes that are not UTF-8 do not stop the viewer.
        std::fs::write(&p, [b'o', b'k', 0xFF, b'\n']).unwrap();
        assert!(read_capped(&p, 100).unwrap().0.starts_with("ok"));
    }
}
