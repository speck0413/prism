//! "Plan it with me": an interview that turns a one-line idea into a spec and a ticket list.
//!
//! The wording the model reads is the template `plan-interviewer` (and its helpers); this module
//! holds the structure. The agent signals with a small explicit format (see that template):
//! a `Stage:` line, `## Area n of m: Name` headers, numbered spec lines `[N] text` that end in
//! `(assumed)` when the agent filled them in, and at the end `DONE`, `Reason:` and a ```json
//! ticket list. Nothing else is read out of the agent's prose; a message without the markers
//! is shown as plain text.
//!
//! A plan is saved after every message in `.prism/plans/<id>/plan.json`, so it can be stopped
//! and resumed; backends that cannot resume a session get the whole conversation each turn.

use crate::templates;
use crate::workspace::Workspace;
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// One piece of an agent message, as the format marks it.
#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Stage(String),
    /// `Mission: <one line>`: what this plan is for.
    Mission(String),
    /// `Not doing: <one line>`: something the plan leaves out.
    NotDoing(String),
    Area {
        n: u32,
        of: u32,
        name: String,
    },
    Line {
        id: u32,
        text: String,
        assumed: bool,
    },
    Prose(String),
    Done {
        reason: String,
        tickets: Option<Vec<Ticket>>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Ticket {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub acceptance: String,
    #[serde(default)]
    pub spec: String,
    /// The spec lines this ticket builds.
    #[serde(default)]
    pub lines: Vec<u32>,
    #[serde(default)]
    pub est_lines: u64,
    /// Ids of the tickets that must be built (green) before this one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends: Vec<String>,
    /// Dependencies this ticket adds or changes (package names); empty: it adds none. Prism
    /// reads only whether the list is empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deps: Vec<String>,
}

/// Read the agent's message by the format. Lines in a ```json block after `DONE` are not read as
/// spec lines.
pub fn parse(text: &str) -> Vec<Block> {
    let text = crate::text::lf(text);
    let mut out: Vec<Block> = Vec::new();
    let mut prose: Vec<&str> = Vec::new();
    let flush = |prose: &mut Vec<&str>, out: &mut Vec<Block>| {
        let p = prose.join("\n");
        if !p.trim().is_empty() {
            out.push(Block::Prose(p.trim_matches('\n').to_string()));
        }
        prose.clear();
    };
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i];
        let t = l.trim();
        if t == "DONE" || t == "**DONE**" {
            flush(&mut prose, &mut out);
            let rest = lines[i + 1..].join("\n");
            let reason = rest
                .lines()
                .find_map(|x| x.trim().strip_prefix("Reason:"))
                .unwrap_or("")
                .trim()
                .to_string();
            out.push(Block::Done {
                reason,
                tickets: tickets_in(&rest),
            });
            return out;
        }
        if let Some(rest) = t.strip_prefix("Stage:") {
            flush(&mut prose, &mut out);
            out.push(Block::Stage(rest.trim().to_string()));
        } else if let Some(rest) = t.strip_prefix("Mission:") {
            flush(&mut prose, &mut out);
            out.push(Block::Mission(rest.trim().to_string()));
        } else if let Some(rest) = t.strip_prefix("Not doing:") {
            flush(&mut prose, &mut out);
            out.push(Block::NotDoing(rest.trim().to_string()));
        } else if let Some((n, of, name)) = area_header(t) {
            flush(&mut prose, &mut out);
            out.push(Block::Area { n, of, name });
        } else if let Some((id, body)) = numbered(t) {
            flush(&mut prose, &mut out);
            // The marker ends the line; a full stop or a space after it is allowed.
            let trimmed = body.trim_end_matches(['.', ' ', '*']);
            let (text, assumed) = match trimmed.strip_suffix("(assumed)") {
                Some(b) => (b.trim_end().to_string(), true),
                None => (body.to_string(), false),
            };
            out.push(Block::Line { id, text, assumed });
        } else {
            prose.push(l);
        }
        i += 1;
    }
    flush(&mut prose, &mut out);
    out
}

/// `[12] text` -> (12, "text").
fn numbered(t: &str) -> Option<(u32, &str)> {
    let rest = t.strip_prefix('[')?;
    let (n, body) = rest.split_once(']')?;
    let id: u32 = n.trim().parse().ok()?;
    Some((id, body.trim()))
}

/// `## Area 4 of 11: Name`.
fn area_header(t: &str) -> Option<(u32, u32, String)> {
    let t = t.trim_start_matches('#').trim().trim_matches('*').trim();
    let rest = t.strip_prefix("Area ")?;
    let (n, rest) = rest.split_once(" of ")?;
    let (of, name) = rest.split_once(':')?;
    Some((
        n.trim().parse().ok()?,
        of.trim().parse().ok()?,
        name.trim().trim_matches('*').trim().to_string(),
    ))
}

/// The ticket list in the ```json block of `rest`. A ticket's own text may hold a code fence, so
/// the block ends at the last fence, or at the first one when that is what parses.
pub(crate) fn tickets_in(rest: &str) -> Option<Vec<Ticket>> {
    let start = rest.find("```json")?;
    let body = &rest[start + 7..];
    let mut ends: Vec<usize> = body.match_indices("```").map(|(i, _)| i).collect();
    ends.reverse();
    for end in ends {
        if let Ok(v) = serde_json::from_str::<Vec<Ticket>>(body[..end].trim()) {
            if !v.is_empty() {
                return Some(v);
            }
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Shown, not answered.
    #[default]
    Open,
    Confirmed,
    Changed,
    YourCall,
}

/// One numbered spec line. Its number never changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub id: u32,
    pub area: u32,
    pub area_name: String,
    pub text: String,
    /// The agent filled this line in itself.
    pub assumed: bool,
    pub state: State,
    /// What the person said when they changed it.
    #[serde(default)]
    pub answer: String,
    /// The answer is not yet in a message to the agent.
    #[serde(default)]
    pub unsent: bool,
}

impl Line {
    /// Settled lines are in the spec as the person's; the rest become "Agent's call.".
    pub fn settled(&self) -> bool {
        matches!(self.state, State::Confirmed | State::Changed)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Msg {
    pub agent: bool,
    /// Said by Prism, not by the person (a request for the ticket list, a close-out reminder).
    #[serde(default)]
    pub note: bool,
    pub text: String,
    pub at: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Finished {
    pub reason: String,
    pub tickets: usize,
    pub files: Vec<String>,
    /// Plain words for where the tickets went.
    pub note: String,
}

/// What is being planned; each mode is its own editable prompt sharing one line format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// A new app from one line: no files to read.
    #[default]
    New,
    /// A feature in the project that is open: the agent reads the repo first.
    Feature,
    /// A bug fix in the project that is open.
    Bug,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::New, Mode::Feature, Mode::Bug];

    pub fn label(self) -> &'static str {
        match self {
            Mode::New => "New app",
            Mode::Feature => "Add a feature",
            Mode::Bug => "Fix a bug",
        }
    }

    pub fn template(self) -> &'static str {
        match self {
            Mode::New => "plan-interviewer",
            Mode::Feature => "plan-feature",
            Mode::Bug => "plan-bugfix",
        }
    }

    /// `new`, `feature` or `bug`.
    pub fn parse(w: &str) -> Option<Mode> {
        match w.trim().to_ascii_lowercase().as_str() {
            "new" | "app" => Some(Mode::New),
            "feature" => Some(Mode::Feature),
            "bug" | "fix" | "bugfix" => Some(Mode::Bug),
            _ => None,
        }
    }
}

/// How many rounds of questions the interviewer may ask; the person chooses it per plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Depth {
    /// Up to 6 rounds; it still stops early when a round finds nothing new.
    Thorough,
    /// Up to 3 rounds; the builder decides more on its own. Plans saved before the choice existed
    /// ran like this.
    #[default]
    Quick,
}

impl Depth {
    pub const ALL: [Depth; 2] = [Depth::Thorough, Depth::Quick];

    pub fn label(self) -> &'static str {
        match self {
            Depth::Thorough => "Thorough plan",
            Depth::Quick => "Quick plan",
        }
    }

    /// The most rounds (batches) of 12 to 16 questions the interviewer may ask.
    pub fn batches(self) -> u32 {
        match self {
            Depth::Thorough => 6,
            Depth::Quick => 3,
        }
    }

    /// What the choice costs in questions, in plain words.
    pub fn note(self) -> String {
        let key = match self {
            Depth::Thorough => "plan_depth_thorough",
            Depth::Quick => "plan_depth_quick",
        };
        templates::message(None, key, &[("n", &self.batches().to_string())])
    }

    /// `thorough` or `quick` (also `deep`, `short`).
    pub fn parse(w: &str) -> Option<Depth> {
        match w.trim().to_ascii_lowercase().as_str() {
            "thorough" | "deep" => Some(Depth::Thorough),
            "quick" | "short" => Some(Depth::Quick),
            _ => None,
        }
    }

    /// The numbers the prompt's template variables are filled with.
    fn vars(self) -> (String, String) {
        let n = self.batches();
        (n.to_string(), format!("{} to {}", n * 12, n * 16))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Plan {
    pub id: String,
    #[serde(default)]
    pub mode: Mode,
    /// How many rounds of questions it may ask; kept with the plan so a resume asks the same.
    #[serde(default)]
    pub depth: Depth,
    pub idea: String,
    pub created: u64,
    pub updated: u64,
    #[serde(default)]
    pub session: String,
    pub messages: Vec<Msg>,
    pub lines: BTreeMap<u32, Line>,
    /// (n, of, name) of the area the agent spoke of last.
    #[serde(default)]
    pub area: Option<(u32, u32, String)>,
    #[serde(default)]
    pub stage: String,
    /// What the plan is for, as the person confirmed it (the last `Mission:` line the agent
    /// wrote), and what it leaves out (that message's `Not doing:` lines).
    #[serde(default)]
    pub mission: String,
    #[serde(default)]
    pub not_doing: Vec<String>,
    /// Stage words the agent has signalled, in order of first use.
    #[serde(default)]
    pub stages: Vec<String>,
    /// How many times Prism sent the agent back to finish the close-out.
    #[serde(default)]
    pub close_asks: u32,
    /// How many times Prism sent the agent back to draft areas it proposed and never wrote.
    #[serde(default)]
    pub area_asks: u32,
    /// How many times Prism sent the agent back to account for the person's answers.
    #[serde(default)]
    pub ledger_asks: u32,
    /// The numbers of the areas the agent has written a header for.
    #[serde(default)]
    pub areas_seen: Vec<u32>,
    /// Answer ids still not accounted for when Prism accepted the DONE anyway.
    #[serde(default)]
    pub ledger_open: Vec<String>,
    #[serde(default)]
    pub finished: Option<Finished>,
    #[serde(default)]
    pub tickets: Vec<Ticket>,
    /// What the person did to each ticket's card (status, hold, archive, where it was moved to).
    #[serde(default)]
    pub cards: BTreeMap<String, crate::cards::Card>,
    /// Thoughts the person left on a card or area, read at the next natural break of a run.
    #[serde(default)]
    pub comments: Vec<crate::cards::Comment>,
    /// The card the person asked to be done next.
    #[serde(default)]
    pub next_card: String,
    /// The branch of the user's project the build commits to.
    #[serde(default)]
    pub build_branch: String,
    /// What the last roll-in of comments changed, in a sentence.
    #[serde(default)]
    pub build_note: String,
    /// What planning (the interview, splits and comment roll-ins) cost.
    #[serde(default)]
    pub cost: f64,
    /// What the card runs of the build cost, red and green.
    #[serde(default)]
    pub build_cost: f64,
    /// Not used any more; kept so older plan files still read.
    #[serde(default)]
    pub cost_seen: f64,
}

/// What the header of the page says.
#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    pub area: Option<(u32, u32)>,
    pub confirmed: usize,
    pub lines: usize,
    pub unsettled_assumed: usize,
    pub stage: String,
    pub done: bool,
}

/// The wording the person sees: the agent may say "Your call"; the app says "Agent's call".
pub fn shown(s: &str) -> String {
    s.replace("Your call", "Agent's call")
        .replace("your call", "agent's call")
}

impl Plan {
    /// "Planning $0.12 · Building $0.40 · Total $0.52", or "" while nothing was spent.
    pub fn cost_line(&self) -> String {
        use crate::text::usd;
        if self.cost <= 0.0 && self.build_cost <= 0.0 {
            return String::new();
        }
        if self.build_cost <= 0.0 {
            return format!("Planning {}", usd(self.cost));
        }
        format!(
            "Planning {} · Building {} · Total {}",
            usd(self.cost),
            usd(self.build_cost),
            usd(self.cost + self.build_cost)
        )
    }
}

impl Progress {
    /// "Area 4 of 11 · 62 lines confirmed".
    pub fn text(&self) -> String {
        let n = if self.confirmed == 1 { "line" } else { "lines" };
        match self.area {
            _ if self.done => format!("Plan done · {} {n} confirmed", self.confirmed),
            Some((a, of)) => format!("Area {a} of {of} · {} {n} confirmed", self.confirmed),
            None => format!("{} {n} confirmed", self.confirmed),
        }
    }
}

/// The stage word in one spelling.
fn stage_key(s: &str) -> String {
    match s.trim().to_ascii_lowercase().as_str() {
        "readback" | "read-back" | "read back" => "read-back".to_string(),
        "area-check" | "area check" | "areacheck" => "area-check".to_string(),
        "assumptions" => "assumptions".to_string(),
        "areas" => "areas".to_string(),
        "drafts" => "drafts".to_string(),
        _ => String::new(),
    }
}

/// The step of the close-out the person sees, as the Stage line names it. The read-back and the
/// area check are the agent's own work; nothing is sent back for them.
const CLOSE_OUT: [(&str, &str); 1] = [("assumptions", "the questions on assumptions")];

/// The stage word the agent gave, in plain words.
pub fn stage_label(stage: &str) -> &'static str {
    match stage.trim().to_ascii_lowercase().as_str() {
        "areas" => "Finding areas",
        "drafts" => "Drafting",
        "read-back" | "readback" => "Read-back",
        "area-check" => "Area check",
        "assumptions" => "Assumptions",
        _ => "",
    }
}

pub fn plans_dir(ws: &Workspace) -> PathBuf {
    ws.dir().join("plans")
}

impl Plan {
    pub fn with_mode(idea: &str, mode: Mode) -> Self {
        Self {
            mode,
            ..Self::new(idea)
        }
    }

    pub fn with_depth(idea: &str, mode: Mode, depth: Depth) -> Self {
        Self {
            depth,
            ..Self::with_mode(idea, mode)
        }
    }

    pub fn new(idea: &str) -> Self {
        let at = crate::topics::now();
        Self {
            id: format!("plan-{at}"),
            idea: idea.trim().to_string(),
            created: at,
            updated: at,
            ..Self::default()
        }
    }

    pub fn path(ws: &Workspace, id: &str) -> PathBuf {
        plans_dir(ws).join(id).join("plan.json")
    }

    pub fn save(&self, ws: &Workspace) -> Result<()> {
        let p = Self::path(ws, &self.id);
        std::fs::create_dir_all(p.parent().unwrap())?;
        let tmp = p.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, &p).with_context(|| format!("saving {}", p.display()))
    }

    pub fn load(ws: &Workspace, id: &str) -> Option<Self> {
        serde_json::from_str(&std::fs::read_to_string(Self::path(ws, id)).ok()?).ok()
    }

    /// Saved plans, newest first.
    pub fn all(ws: &Workspace) -> Vec<Self> {
        let mut v: Vec<Self> = std::fs::read_dir(plans_dir(ws))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Self::load(ws, e.file_name().to_str()?))
            .collect();
        v.sort_by(|a, b| b.updated.cmp(&a.updated).then(b.id.cmp(&a.id)));
        v
    }

    pub fn progress(&self) -> Progress {
        Progress {
            area: self.area.as_ref().map(|(n, of, _)| (*n, *of)),
            confirmed: self.lines.values().filter(|l| l.settled()).count(),
            lines: self.lines.len(),
            unsettled_assumed: self
                .lines
                .values()
                .filter(|l| l.assumed && !l.settled())
                .count(),
            stage: self.stage.clone(),
            done: self.finished.is_some(),
        }
    }

    /// The agent's message: kept, and its lines and area taken into the line store.
    pub fn agent_said(&mut self, text: &str) -> Vec<Block> {
        let blocks = parse(text);
        let mut area = self.area.clone();
        let mut not_doing_new = true;
        for b in &blocks {
            match b {
                Block::Mission(m) => {
                    self.mission = m.clone();
                    self.not_doing.clear();
                    not_doing_new = false;
                }
                Block::NotDoing(n) => {
                    if not_doing_new {
                        self.not_doing.clear();
                        not_doing_new = false;
                    }
                    if !n.is_empty() {
                        self.not_doing.push(n.clone());
                    }
                }
                Block::Stage(s) => {
                    self.stage = s.clone();
                    let w = stage_key(s);
                    if !w.is_empty() && !self.stages.contains(&w) {
                        self.stages.push(w);
                    }
                }
                Block::Area { n, of, name } => {
                    if !self.areas_seen.contains(n) {
                        self.areas_seen.push(*n);
                    }
                    area = Some((*n, *of, name.clone()))
                }
                Block::Line { id, text, assumed } => {
                    let (an, aname) = area
                        .as_ref()
                        .map_or((0, String::new()), |(n, _, s)| (*n, s.clone()));
                    match self.lines.get_mut(id) {
                        // The same line again keeps what the person said about it.
                        Some(l) if l.text == *text => {
                            l.assumed = *assumed;
                            if an != 0 {
                                l.area = an;
                                l.area_name = aname;
                            }
                        }
                        Some(l) => {
                            l.text = text.clone();
                            l.assumed = *assumed;
                            l.state = State::Open;
                            l.answer.clear();
                            l.unsent = false;
                            if an != 0 {
                                l.area = an;
                                l.area_name = aname;
                            }
                        }
                        None => {
                            self.lines.insert(
                                *id,
                                Line {
                                    id: *id,
                                    area: an,
                                    area_name: aname,
                                    text: text.clone(),
                                    assumed: *assumed,
                                    state: State::Open,
                                    answer: String::new(),
                                    unsent: false,
                                },
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        self.area = area;
        self.messages.push(Msg {
            agent: true,
            note: false,
            text: text.to_string(),
            at: crate::topics::now(),
        });
        self.updated = crate::topics::now();
        blocks
    }

    /// A click or a typed answer on one line.
    pub fn answer_line(&mut self, id: u32, state: State, text: &str) -> bool {
        let Some(l) = self.lines.get_mut(&id) else {
            return false;
        };
        l.state = state;
        l.answer = if state == State::Changed {
            text.trim().to_string()
        } else {
            String::new()
        };
        l.unsent = true;
        true
    }

    /// Confirm every open line of the last agent message.
    pub fn confirm_open_in_last(&mut self) {
        let ids = self.last_message_lines();
        for id in ids {
            if self.lines.get(&id).is_some_and(|l| l.state == State::Open) {
                self.answer_line(id, State::Confirmed, "");
            }
        }
    }

    /// The numbers of the lines in the last agent message.
    pub fn last_message_lines(&self) -> Vec<u32> {
        self.messages
            .iter()
            .rev()
            .find(|m| m.agent)
            .map(|m| {
                parse(&m.text)
                    .into_iter()
                    .filter_map(|b| match b {
                        Block::Line { id, .. } => Some(id),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The message to send: the clicked answers as `N: ...` lines, then what was typed. Typed
    /// `N: ...` lines also set their line's state. Marks every answer as sent.
    pub fn compose(&mut self, typed: &str) -> String {
        self.apply_typed(typed);
        for l in typed.lines() {
            if let Some((id, false, _)) = typed_item(l) {
                if let Some(l) = self.lines.get_mut(&id) {
                    l.unsent = false;
                }
            }
        }
        let typed = &self.canonical(typed);
        let mut parts: Vec<String> = Vec::new();
        for l in self.lines.values_mut().filter(|l| l.unsent) {
            parts.push(match l.state {
                State::Confirmed => format!("{}: ok", l.id),
                State::YourCall => format!("{}: your call", l.id),
                State::Changed => format!("{}: change: {}", l.id, l.answer),
                State::Open => continue,
            });
            l.unsent = false;
        }
        let typed = typed.trim();
        if !typed.is_empty() {
            parts.push(typed.to_string());
        }
        parts.join("\n")
    }

    /// Take the typed `N: ...` lines into the line states without sending anything yet.
    pub fn apply_typed(&mut self, typed: &str) {
        let phase = self.phase();
        for l in typed.lines() {
            if let Some((id, q, rest)) = typed_item(l) {
                if q || phase == Phase::Questions {
                    continue;
                }
                let (state, text) = interpret(rest);
                self.answer_line(id, state, &text);
            }
        }
    }

    /// Whether the last agent message holds numbered spec lines or only questions.
    pub fn phase(&self) -> Phase {
        if self.last_message_lines().is_empty() {
            Phase::Questions
        } else {
            Phase::Lines
        }
    }

    /// What the person can answer by number in the last agent message.
    pub fn items(&self) -> Vec<Item> {
        let Some(m) = self.messages.iter().rev().find(|m| m.agent) else {
            return Vec::new();
        };
        let mut out: Vec<Item> = Vec::new();
        for b in parse(&m.text) {
            match b {
                Block::Line { id, text, .. } => out.push(Item {
                    n: id,
                    text,
                    line: true,
                }),
                Block::Prose(p) => out.extend(questions_in(&p)),
                _ => {}
            }
        }
        if out.iter().any(|i| i.line) {
            // Spec lines answer by their own number; questions only with the Q.
            out.retain(|i| i.line);
        }
        out
    }

    /// The typed answers in the one spelling the agent's format names: `4: ok`, `9: your call`,
    /// `Q2: ...`. The person writes `4.`, `Confirm` or `Agent's call`; the agent hears the
    /// markers of its own format.
    pub fn canonical(&self, typed: &str) -> String {
        let phase = self.phase();
        typed
            .lines()
            .map(|l| match typed_item(l) {
                None => l.to_string(),
                Some((n, q, rest)) => {
                    let question = q || phase == Phase::Questions;
                    let low = rest.trim().trim_end_matches('.').to_ascii_lowercase();
                    let body = match low.as_str() {
                        "confirm" => "ok".to_string(),
                        "agent's call" | "agents call" | "your call" => "your call".to_string(),
                        _ => rest.to_string(),
                    };
                    if question {
                        format!("Q{n}: {body}")
                    } else {
                        format!("{n}: {body}")
                    }
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn has_unsent(&self) -> bool {
        self.lines
            .values()
            .any(|l| l.unsent && l.state != State::Open)
    }

    /// The close-out steps no message has signalled yet, in plain words.
    pub fn missing_close_out(&self) -> Vec<&'static str> {
        CLOSE_OUT
            .iter()
            .filter(|(k, _)| !self.stages.iter().any(|s| s == k))
            .map(|(_, w)| *w)
            .collect()
    }

    /// The areas the agent proposed (the total of its last header) and has not written a header
    /// for yet.
    pub fn areas_open(&self) -> Vec<u32> {
        let of = self.area.as_ref().map_or(0, |(_, of, _)| *of);
        (1..=of).filter(|n| !self.areas_seen.contains(n)).collect()
    }

    /// Every answer the person gave, as Prism knows them from the messages it sent: a numbered
    /// answer to a question, a changed spec line, and each typed line of free text. A plain
    /// `ok` on a spec line and "agent's call" need no account (the line is in the spec, or the
    /// builder decides). Ids `A1`, `A2`, ... run in the order given and never change.
    pub fn ledger(&self) -> Vec<Answer> {
        let mut out: Vec<Answer> = Vec::new();
        let mut prev: Option<&Msg> = None;
        for (i, m) in self.messages.iter().enumerate() {
            if m.agent {
                prev = Some(m);
                continue;
            }
            if m.note || i == 0 {
                continue;
            }
            let questions = prev.is_some_and(|a| {
                !parse(&a.text)
                    .iter()
                    .any(|b| matches!(b, Block::Line { .. }))
            });
            let asked: Vec<Item> = prev
                .map(|a| {
                    parse(&a.text)
                        .into_iter()
                        .flat_map(|b| match b {
                            Block::Prose(p) => questions_in(&p),
                            _ => Vec::new(),
                        })
                        .collect()
                })
                .unwrap_or_default();
            for l in crate::text::lf(&m.text).lines() {
                let t = l.trim();
                if t.is_empty() || t.starts_with("Stage:") {
                    continue;
                }
                let id = format!("A{}", out.len() + 1);
                let text = match typed_item(t) {
                    Some((n, q, rest)) => {
                        let (state, said) = interpret(rest);
                        let question = q || questions;
                        if state == State::YourCall || (!question && state == State::Confirmed) {
                            continue;
                        }
                        let body = if state == State::Confirmed {
                            "ok (accepts what was proposed)".to_string()
                        } else {
                            said
                        };
                        if question {
                            let q = asked
                                .iter()
                                .find(|i| i.n == n)
                                .map_or(String::new(), |i| clip(&i.text, 110));
                            format!("Q{n} \"{q}\": {}", clip(&body, 220))
                        } else {
                            let line = self
                                .lines
                                .get(&n)
                                .map_or(String::new(), |l| clip(&l.text, 80));
                            format!("line {n} \"{line}\": {}", clip(&body, 220))
                        }
                    }
                    None => format!("said: {}", clip(t, 260)),
                };
                out.push(Answer { id, text });
            }
        }
        out
    }

    /// What the agent marked for each answer, from every message of its own: `[ans A3] -> 12, 15`
    /// or `[ans A3] -> none: <reason>`. A later mark for the same id wins.
    pub fn ledger_marks(&self) -> BTreeMap<String, Mark> {
        let mut out = BTreeMap::new();
        for m in self.messages.iter().filter(|m| m.agent) {
            for l in crate::text::lf(&m.text).lines() {
                if let Some((id, mark)) = ledger_mark(l) {
                    out.insert(id, mark);
                }
            }
        }
        out
    }

    /// The answers with no usable mark: (id, what is wrong), in order. A mark is usable when it
    /// names spec lines that exist, or says `none:` with a reason.
    pub fn ledger_problems(&self) -> Vec<(String, &'static str)> {
        let marks = self.ledger_marks();
        self.ledger()
            .into_iter()
            .filter_map(|a| match marks.get(&a.id) {
                None => Some((a.id, "no mark")),
                Some(Mark::Bad) => Some((a.id, "not in the format")),
                Some(Mark::Lines(ls)) if ls.iter().any(|n| !self.lines.contains_key(n)) => {
                    Some((a.id, "names a spec line that does not exist"))
                }
                _ => None,
            })
            .collect()
    }

    /// A spec line the agent says holds one of the person's own answers is the person's: the
    /// ones the agent did not mark `(assumed)` and the person has not answered become settled.
    pub fn settle_ledger(&mut self) {
        let marks = self.ledger_marks();
        let ids: Vec<String> = self.ledger().into_iter().map(|a| a.id).collect();
        for id in ids {
            if let Some(Mark::Lines(ls)) = marks.get(&id) {
                for n in ls {
                    if let Some(l) = self.lines.get_mut(n) {
                        if l.state == State::Open && !l.assumed {
                            l.state = State::Confirmed;
                        }
                    }
                }
            }
        }
    }

    /// What Prism sends back to a DONE that is not ready, or None when it is. Counts each ask.
    pub fn close_ask(&mut self, ws: &Workspace) -> Option<String> {
        let missing = self.missing_close_out();
        if self.close_asks < 3 && !missing.is_empty() {
            self.close_asks += 1;
            let many = if missing.len() > 1 { "yes" } else { "" };
            return Some(templates::text(
                Some(ws),
                "plan-close",
                &[("missing", &join_words(&missing)), ("many", many)],
            ));
        }
        let areas = self.areas_open();
        if self.mode == Mode::New && self.area_asks < 2 && !areas.is_empty() {
            self.area_asks += 1;
            let of = self.area.as_ref().map_or(0, |(_, of, _)| *of).to_string();
            let list = areas
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            return Some(templates::message(
                Some(ws),
                "plan_areas_open",
                &[("areas", &list), ("of", &of)],
            ));
        }
        let problems = self.ledger_problems();
        if self.mode == Mode::New && self.ledger_asks < 2 && !problems.is_empty() {
            let first = self.ledger_asks == 0;
            self.ledger_asks += 1;
            let ledger = self.ledger();
            if first {
                let list = ledger
                    .iter()
                    .map(|a| format!("{} {}", a.id, a.text))
                    .collect::<Vec<_>>()
                    .join("\n");
                return Some(templates::text(Some(ws), "plan-ledger", &[("list", &list)]));
            }
            let list = problems
                .iter()
                .map(|(id, why)| {
                    let t = ledger.iter().find(|a| &a.id == id).map_or("", |a| &a.text);
                    format!("{id} ({why}): {t}")
                })
                .collect::<Vec<_>>()
                .join("; ");
            return Some(templates::message(
                Some(ws),
                "plan_ledger_missing",
                &[("list", &list)],
            ));
        }
        None
    }

    /// A line from Prism itself, kept in the conversation.
    pub fn note_said(&mut self, text: &str) {
        self.user_said(text);
        if let Some(m) = self.messages.last_mut() {
            m.note = true;
        }
    }

    /// The person's message, kept.
    pub fn user_said(&mut self, text: &str) {
        self.messages.push(Msg {
            agent: false,
            note: false,
            text: text.to_string(),
            at: crate::topics::now(),
        });
        self.updated = crate::topics::now();
    }

    /// The conversation as the prompt of a backend that cannot resume a session.
    fn history(&self) -> String {
        self.messages
            .iter()
            .map(|m| format!("{}\n{}", if m.agent { "You:" } else { "Person:" }, m.text))
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

/// One answer of the person, as the ledger lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub id: String,
    pub text: String,
}

/// What the agent says became of one answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Mark {
    /// Held by these spec lines.
    Lines(Vec<u32>),
    /// Not in the spec, with the agent's reason.
    None(String),
    /// A mark that does not follow the format.
    Bad,
}

fn clip(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= n {
        s
    } else {
        format!("{}...", s.chars().take(n).collect::<String>())
    }
}

/// `[ans A3] -> 12, 15` or `[ans A3] -> none: reason`.
pub fn ledger_mark(line: &str) -> Option<(String, Mark)> {
    let t = line.trim().trim_start_matches(['-', '*', ' ']);
    let rest = t.strip_prefix("[ans ")?;
    let (id, rest) = rest.split_once(']')?;
    let id = id.trim().to_string();
    let rest = rest.trim().strip_prefix("->")?.trim();
    let low = rest.to_ascii_lowercase();
    if let Some(r) = low.strip_prefix("none") {
        let reason = rest[rest.len() - r.len()..]
            .trim_start_matches([':', ' '])
            .trim();
        let ok = r.trim_start().starts_with(':') && !reason.is_empty();
        return Some((
            id,
            if ok {
                Mark::None(reason.to_string())
            } else {
                Mark::Bad
            },
        ));
    }
    let nums: Vec<u32> = rest
        .split(|c: char| !c.is_ascii_digit())
        .filter(|w| !w.is_empty())
        .filter_map(|w| w.parse().ok())
        .collect();
    Some((
        id,
        if nums.is_empty() {
            Mark::Bad
        } else {
            Mark::Lines(nums)
        },
    ))
}

/// `4: text` or `4. text` at the start of a line (`Q4` too): the number, whether it was written
/// with the Q, and what follows.
pub fn typed_item(line: &str) -> Option<(u32, bool, &str)> {
    let t = line.trim_start().trim_start_matches('[');
    let (q, t) = match t.strip_prefix(['Q', 'q']) {
        Some(r) => (true, r),
        None => (false, t),
    };
    let end = t.find(|c: char| !c.is_ascii_digit())?;
    if end == 0 {
        return None;
    }
    let n: u32 = t[..end].parse().ok()?;
    let rest = t[end..].trim_start_matches(']');
    let rest = rest.strip_prefix(':').or_else(|| rest.strip_prefix('.'))?;
    // "4.5 cm" is not an answer to item 4.
    if line_is_decimal(t, end) {
        return None;
    }
    Some((n, q, rest.trim()))
}

fn line_is_decimal(t: &str, end: usize) -> bool {
    let b = t.as_bytes();
    b.get(end) == Some(&b'.') && b.get(end + 1).is_some_and(u8::is_ascii_digit)
}

/// `4: text` at the start of a line: the line's number and what follows.
pub fn typed_answer(line: &str) -> Option<(u32, &str)> {
    typed_item(line).map(|(n, _, r)| (n, r))
}

/// Which kind of item the person is answering: the numbered spec lines of the last message, or
/// its numbered questions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Questions,
    Lines,
}

/// One numbered thing in the agent's last message that can be answered.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub n: u32,
    pub text: String,
    /// A spec line (`[N]`), not a question.
    pub line: bool,
}

/// The numbered questions of a message: a line that starts `Q4.` or `4.`.
pub fn questions_in(text: &str) -> Vec<Item> {
    crate::text::lf(text)
        .lines()
        .filter_map(|l| {
            let t = l.trim_start().trim_start_matches(['*', '-', ' ']);
            let t = t.strip_prefix(['Q', 'q']).unwrap_or(t);
            let end = t.find(|c: char| !c.is_ascii_digit())?;
            if end == 0 {
                return None;
            }
            let rest = t[end..].strip_prefix(['.', ')'])?;
            if !rest.starts_with(' ') {
                return None;
            }
            Some(Item {
                n: t[..end].parse().ok()?,
                text: rest.trim().to_string(),
                line: false,
            })
        })
        .collect()
}

/// What a typed `N: rest` means: ok and its plain synonyms confirm, "your call" leaves it to
/// the agent's default, anything else is the person's own wording.
pub fn interpret(rest: &str) -> (State, String) {
    let low = rest.trim().trim_end_matches('.').to_ascii_lowercase();
    match low.as_str() {
        "ok" | "yes" | "confirm" | "confirmed" | "right" | "correct" | "keep" => {
            (State::Confirmed, String::new())
        }
        "your call" | "your call!" | "agent's call" | "agents call" | "agent's call!" => {
            (State::YourCall, String::new())
        }
        _ => {
            let r = rest
                .trim()
                .strip_prefix("change:")
                .or_else(|| rest.trim().strip_prefix("change"))
                .map_or(rest.trim(), str::trim);
            (State::Changed, r.to_string())
        }
    }
}

// ---- the turn ---------------------------------------------------------------------------

/// What one turn gave back.
pub struct Turn {
    pub blocks: Vec<Block>,
    pub error: Option<String>,
}

/// Send `message` (the first one is the idea) and take in the answer. A DONE without a readable
/// ticket list gets one repair turn. The plan is saved after each step.
pub fn turn(
    ws: &Workspace,
    plan: &mut Plan,
    message: &str,
    model: Option<&str>,
    on_text: &mut dyn FnMut(&str),
) -> Result<Turn> {
    // Prism's own words on a resume are not an answer of the person's.
    if message == templates::text(Some(ws), "plan-resume", &[]) {
        plan.note_said(message);
    } else {
        plan.user_said(message);
    }
    plan.save(ws)?;
    let text = ask(ws, plan, message, model, on_text)?;
    let mut blocks = plan.agent_said(&text);
    plan.save(ws)?;
    let said_done = |b: &[Block]| b.iter().any(|x| matches!(x, Block::Done { .. }));
    let has_tickets = |b: &[Block]| {
        b.iter().any(|x| {
            matches!(
                x,
                Block::Done {
                    tickets: Some(_),
                    ..
                }
            )
        })
    };
    // A DONE is not accepted before the close-out is signalled, every area the agent proposed
    // has a header, and every answer the person gave is accounted for. Prism reads the Stage
    // lines, the area headers and the `[ans A3] -> ...` marks the agent wrote, nothing else, and
    // sends it back for what is missing. Each check is asked for a bounded number of times.
    let mut asks = 0;
    while said_done(&blocks) && asks < 6 {
        let Some(note) = plan.close_ask(ws) else {
            break;
        };
        asks += 1;
        plan.note_said(&note);
        plan.save(ws)?;
        let text = ask(ws, plan, &note, model, on_text)?;
        blocks = plan.agent_said(&text);
        plan.save(ws)?;
        // The agent has not come back with DONE: the person answers next.
        if !said_done(&blocks) {
            return Ok(Turn {
                blocks,
                error: None,
            });
        }
    }
    if said_done(&blocks) && plan.mode == Mode::New {
        {
            plan.settle_ledger();
            plan.ledger_open = plan
                .ledger_problems()
                .into_iter()
                .map(|(id, _)| id)
                .collect();
        }
    }
    if said_done(&blocks) && !has_tickets(&blocks) {
        let repair = templates::text(Some(ws), "plan-repair", &[]);
        plan.note_said(&repair);
        let text = ask(ws, plan, &repair, model, on_text)?;
        blocks = plan.agent_said(&text);
    }
    let mut error = None;
    for b in &blocks {
        if let Block::Done { reason, tickets } = b {
            match tickets {
                Some(t) => finish(ws, plan, reason, t.clone())?,
                None => {
                    error = Some(templates::message(Some(ws), "plan_no_tickets", &[]));
                }
            }
        }
    }
    plan.save(ws)?;
    Ok(Turn { blocks, error })
}

/// `[plan] model`: the interviewer's own model; `None` (empty) keeps the chat's.
fn interviewer_model(setup: &crate::setup::Setup) -> Option<&str> {
    Some(setup.config.plan.model.as_str()).filter(|m| !m.trim().is_empty())
}

/// `[plan] effort`, when set, beats the chat's.
fn interviewer_effort(setup: &crate::setup::Setup, spec: &mut crate::backend::CallSpec) {
    if !setup.config.plan.effort.trim().is_empty() {
        spec.effort = setup.config.plan.effort.trim().to_string();
    }
}

fn ask(
    ws: &Workspace,
    plan: &mut Plan,
    message: &str,
    model: Option<&str>,
    on_text: &mut dyn FnMut(&str),
) -> Result<String> {
    let setup = crate::setup::Setup::load(ws)?;
    let backend = setup.backend(None)?;
    let resume = backend.capabilities().resume && !plan.session.is_empty();
    let (_, mut req) = setup.chat_session(
        ws,
        crate::modes::Kind::Ask,
        model.or(interviewer_model(&setup)),
        resume.then_some(plan.session.as_str()),
        &[],
    )?;
    interviewer_effort(&setup, &mut req.spec);
    let quick = if plan.depth == Depth::Quick {
        "yes"
    } else {
        ""
    };
    let format = templates::text(Some(ws), "plan-format", &[("quick", quick)]);
    let (batches, behaviours) = plan.depth.vars();
    req.spec.system_prompt = templates::text(
        Some(ws),
        plan.mode.template(),
        &[
            ("format", &format),
            ("batches", &batches),
            ("behaviours", &behaviours),
            ("quick", quick),
        ],
    );
    // A new app has nothing to read; a plan for an existing project reads it (never edits).
    if plan.mode == Mode::New {
        req.spec.tools.clear();
    }
    // The backend a model of your own brings (a local model on pi) is the one that runs it.
    let backend = setup.backend(Some(&req.spec.backend)).unwrap_or(backend);
    let resume = resume && backend.capabilities().resume;
    // Prism counts its own numbered lines and says so: the agent cannot see how big the spec has
    // grown, and a new app's spec has a size it should stay in.
    let message = if plan.mode == Mode::New && !plan.lines.is_empty() && !message.is_empty() {
        let n = plan.lines.len().to_string();
        let note = templates::message(Some(ws), "plan_budget", &[("n", &n)]);
        format!("{message}\n\n{note}")
    } else {
        message.to_string()
    };
    let message = message.as_str();
    let prompt = if resume || plan.messages.len() <= 1 {
        message.to_string()
    } else {
        // The whole conversation but the message just sent, which comes last.
        let mut past = plan.clone();
        past.messages.pop();
        templates::text(
            Some(ws),
            "plan-history",
            &[("history", &past.history()), ("message", message)],
        )
    };
    let out = crate::engine::run_turn(
        backend.as_ref(),
        &crate::backend::TurnRequest {
            spec: req.spec,
            prompt,
        },
        |e| {
            if let crate::stream::Event::TextDelta { text } = e {
                on_text(text);
            }
        },
    )?;
    if let Some(e) = out.error {
        return Err(anyhow!(e));
    }
    if let Some(d) = &out.done {
        // The turn's own cost, the same as its record in the dispatch log (the engine takes a
        // resumed session's running total down to what this turn added).
        plan.cost += d.cost_usd;
    }
    if !out.session_id.is_empty() {
        plan.session = out.session_id;
    }
    let text = if out.last_text.trim().is_empty() {
        out.text
    } else {
        out.last_text
    };
    if text.trim().is_empty() {
        return Err(anyhow!(templates::message(Some(ws), "plan_empty", &[])));
    }
    Ok(text)
}

/// A one-off question to the interviewer's model about the finished plan: the system prompt is
/// the template `template`, the plan's spec and tickets are in `prompt`. It never touches the
/// interview's own session, only adds its cost.
pub fn aside(
    ws: &Workspace,
    plan: &mut Plan,
    template: &str,
    vars: &[(&str, &str)],
    prompt: &str,
) -> Result<String> {
    let setup = crate::setup::Setup::load(ws)?;
    let backend = setup.backend(None)?;
    let (_, mut req) = setup.chat_session(
        ws,
        crate::modes::Kind::Ask,
        interviewer_model(&setup),
        None,
        &[],
    )?;
    interviewer_effort(&setup, &mut req.spec);
    req.spec.system_prompt = templates::text(Some(ws), template, vars);
    if plan.mode == Mode::New {
        req.spec.tools.clear();
    }
    let backend = setup.backend(Some(&req.spec.backend)).unwrap_or(backend);
    let out = crate::engine::run_turn(
        backend.as_ref(),
        &crate::backend::TurnRequest {
            spec: req.spec,
            prompt: prompt.to_string(),
        },
        |_| {},
    )?;
    if let Some(e) = out.error {
        return Err(anyhow!(e));
    }
    if let Some(d) = &out.done {
        plan.cost += d.cost_usd;
    }
    let text = if out.last_text.trim().is_empty() {
        out.text
    } else {
        out.last_text
    };
    if text.trim().is_empty() {
        return Err(anyhow!(templates::message(Some(ws), "plan_empty", &[])));
    }
    Ok(text)
}

fn join_words(w: &[&str]) -> String {
    match w {
        [] => String::new(),
        [a] => a.to_string(),
        [a, b] => format!("{a} and {b}"),
        [a @ .., z] => format!("{}, and {z}", a.join(", ")),
    }
}

// ---- the output -------------------------------------------------------------------------

/// What a ticket asks for: the person's own lines, word for word (their wording where they
/// changed one), so a ticket never carries a paraphrase of what was agreed. "Agent's call." for a
/// ticket whose every line is still unsettled. A ticket that names no known line keeps the
/// agent's own text.
fn ticket_with_calls(t: &Ticket, plan: &Plan) -> Ticket {
    let mut t = t.clone();
    let known: Vec<&Line> = t.lines.iter().filter_map(|n| plan.lines.get(n)).collect();
    if known.is_empty() {
        return t;
    }
    if known.iter().all(|l| !l.settled()) {
        t.spec = "Agent's call.".to_string();
        return t;
    }
    t.spec = known
        .iter()
        .filter(|l| l.settled())
        .map(|l| match l.state {
            State::Changed => format!("{} (you changed it to: {})", l.text, l.answer),
            _ => l.text.clone(),
        })
        .collect::<Vec<_>>()
        .join(" ");
    t
}

/// The spec as a file: the lines by area, the person's wording where they changed it, and
/// "Agent's call." where nothing was settled.
pub fn spec_markdown(plan: &Plan) -> String {
    let mut s = format!("# Spec\n\n{}\n", plan.idea);
    if let Some(m) = mission_text(plan) {
        s.push_str(&format!("\n## Mission\n\n{m}\n"));
    }
    let mut area: Option<(u32, String)> = None;
    for l in plan.lines.values() {
        if area.as_ref() != Some(&(l.area, l.area_name.clone())) {
            area = Some((l.area, l.area_name.clone()));
            s.push_str(&format!(
                "\n## {}\n\n",
                if l.area_name.is_empty() {
                    "Other"
                } else {
                    &l.area_name
                }
            ));
        }
        let body = match l.state {
            State::Changed => format!("{} (you changed it to: {})", l.text, l.answer),
            State::Confirmed => l.text.clone(),
            State::Open | State::YourCall => "Agent's call.".to_string(),
        };
        s.push_str(&format!("{}. {}\n", l.id, body));
    }
    s
}

/// The mission and what the plan does not do, as lines for a card; none while the agent has
/// not signalled one.
pub fn mission_text(plan: &Plan) -> Option<String> {
    if plan.mission.trim().is_empty() {
        return None;
    }
    let mut s = format!("Mission: {}", plan.mission.trim());
    for n in &plan.not_doing {
        s.push_str(&format!("\nNot doing: {}", n.trim()));
    }
    Some(s)
}

pub fn tickets_markdown(tickets: &[Ticket]) -> String {
    let mut s = String::from("# Tickets\n");
    for t in tickets {
        s.push_str(&format!(
            "\n## {} {}\n\n- Acceptance: {}\n- Spec: {}\n- Lines: {}\n- Estimated lines of code: {}\n",
            t.id,
            t.title,
            t.acceptance,
            t.spec,
            t.lines.iter().map(u32::to_string).collect::<Vec<_>>().join(", "),
            t.est_lines
        ));
    }
    s
}

/// The acceptance test plan: one observable check per ticket.
pub fn acceptance_markdown(tickets: &[Ticket]) -> String {
    let mut s = String::from("# Acceptance test plan\n\n");
    for t in tickets {
        s.push_str(&format!("- {} {}: {}\n", t.id, t.title, t.acceptance));
    }
    s
}

/// Save the spec and the tickets in the project, and say where the tickets went.
fn finish(ws: &Workspace, plan: &mut Plan, reason: &str, tickets: Vec<Ticket>) -> Result<()> {
    let tickets: Vec<Ticket> = tickets.iter().map(|t| ticket_with_calls(t, plan)).collect();
    let dir = ws.root.join("plan");
    std::fs::create_dir_all(&dir)?;
    let files = [
        ("spec.md", spec_markdown(plan)),
        ("tickets.json", serde_json::to_string_pretty(&tickets)?),
        ("tickets.md", tickets_markdown(&tickets)),
        ("acceptance.md", acceptance_markdown(&tickets)),
    ];
    let mut names = Vec::new();
    for (n, body) in files {
        std::fs::write(dir.join(n), body)?;
        names.push(format!("plan/{n}"));
    }
    // Prism keeps no task list of its own: the files are the list.
    let mut note = templates::message(Some(ws), "plan_no_task_list", &[]);
    if !plan.ledger_open.is_empty() {
        let ids = plan.ledger_open.join(", ");
        note = format!(
            "{note} {}",
            templates::message(Some(ws), "plan_ledger_open", &[("ids", &ids)])
        );
    }
    plan.finished = Some(Finished {
        reason: reason.to_string(),
        tickets: tickets.len(),
        files: names,
        note,
    });
    plan.tickets = tickets;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_agents_wording_reads_agents_call() {
        assert_eq!(shown("Your call. Your call"), "Agent's call. Agent's call");
        assert_eq!(shown("left as your call"), "left as agent's call");
    }

    use super::*;

    const MSG: &str = "Stage: drafts\n## Area 2 of 9: Tags\nIntro words.\n[5] A tag is `#word`.\n[6] Tags list in the sidebar. (assumed)\nWhich lines are wrong?";

    #[test]
    fn the_format_is_read_and_prose_is_kept() {
        let b = parse(MSG);
        assert_eq!(b[0], Block::Stage("drafts".into()));
        assert_eq!(
            b[1],
            Block::Area {
                n: 2,
                of: 9,
                name: "Tags".into()
            }
        );
        assert_eq!(b[2], Block::Prose("Intro words.".into()));
        assert_eq!(
            b[3],
            Block::Line {
                id: 5,
                text: "A tag is `#word`.".into(),
                assumed: false
            }
        );
        assert!(
            matches!(&b[4], Block::Line { id: 6, assumed: true, text } if text == "Tags list in the sidebar.")
        );
        assert_eq!(b[5], Block::Prose("Which lines are wrong?".into()));
    }

    #[test]
    fn the_assumed_marker_may_be_followed_by_a_full_stop() {
        let b = parse("[3] It listens on port 3000 (assumed).");
        assert!(
            matches!(&b[0], Block::Line { id: 3, assumed: true, text } if text == "It listens on port 3000")
        );
    }

    #[test]
    fn a_message_without_the_format_is_plain_text() {
        let b = parse("Do you want tags?\nQ1. Templates?");
        assert_eq!(b.len(), 1);
        assert!(matches!(&b[0], Block::Prose(p) if p.contains("Q1.")));
    }

    #[test]
    fn done_carries_the_reason_and_the_tickets() {
        let b = parse("DONE\nReason: all areas covered\n```json\n[{\"id\":\"T01\",\"title\":\"x\",\"acceptance\":\"a\",\"spec\":\"s\",\"lines\":[5],\"est_lines\":30}]\n```");
        let Block::Done { reason, tickets } = &b[0] else {
            panic!()
        };
        assert_eq!(reason, "all areas covered");
        assert_eq!(tickets.as_ref().unwrap()[0].lines, vec![5]);
        let b = parse("DONE\nReason: x\n```json\nnot json\n```");
        assert!(matches!(&b[0], Block::Done { tickets: None, .. }));
    }

    #[test]
    fn the_close_out_is_read_from_the_stage_lines() {
        let mut p = Plan::new("x");
        assert_eq!(p.missing_close_out(), vec!["the questions on assumptions"]);
        // The read-back and the area check are the agent's own work: no Stage line is asked for.
        p.agent_said("Stage: drafts\n[1] a");
        assert_eq!(p.missing_close_out().len(), 1);
        p.agent_said("Stage: assumptions\n[1] a (assumed)");
        assert!(p.missing_close_out().is_empty());
        assert_eq!(join_words(&["a", "b", "c"]), "a, b, and c");
    }

    #[test]
    fn a_ticket_that_holds_a_code_fence_does_not_end_the_block() {
        let b = parse("DONE\nReason: x\n```json\n[{\"id\":\"T01\",\"title\":\"t\",\"acceptance\":\"see ```code``` here\",\"spec\":\"s\",\"lines\":[1],\"est_lines\":5}]\n```\nThanks");
        let Block::Done { tickets, .. } = &b[0] else {
            panic!()
        };
        assert_eq!(tickets.as_ref().unwrap().len(), 1);
    }

    #[test]
    fn numbers_stay_and_answers_are_kept_unless_the_line_changes() {
        let mut p = Plan::new("a notes app");
        p.agent_said(MSG);
        p.answer_line(5, State::Confirmed, "");
        p.answer_line(6, State::Changed, "Tags list under Tags");
        // The read-back says line 5 again, the same; line 6 as the agent now words it.
        p.agent_said("Stage: read-back\n## Area 2 of 9: Tags\n[5] A tag is `#word`.\n[6] Tags list under Tags in the sidebar.");
        assert_eq!(p.lines[&5].state, State::Confirmed);
        assert_eq!(p.lines[&6].state, State::Open);
        assert_eq!(p.lines.len(), 2);
        assert_eq!(p.progress().text(), "Area 2 of 9 · 1 line confirmed");
        assert_eq!(p.progress().unsettled_assumed, 0);
    }

    #[test]
    fn clicks_and_typed_answers_make_one_message() {
        let mut p = Plan::new("x");
        p.agent_said(MSG);
        p.answer_line(5, State::Confirmed, "");
        let m = p.compose("6: the sidebar says Tags\nAlso add pinning.");
        assert_eq!(m, "5: ok\n6: the sidebar says Tags\nAlso add pinning.");
        assert_eq!(p.lines[&6].state, State::Changed);
        assert_eq!(p.lines[&6].answer, "the sidebar says Tags");
        assert!(!p.has_unsent());
        assert_eq!(interpret("your call").0, State::YourCall);
        assert_eq!(interpret("Ok.").0, State::Confirmed);
    }

    #[test]
    fn answers_are_read_with_a_dot_a_colon_or_a_q_and_sent_in_the_agents_format() {
        assert_eq!(typed_item("4. ok"), Some((4, false, "ok")));
        assert_eq!(typed_item("Q2: yes"), Some((2, true, "yes")));
        assert_eq!(typed_item("[7] x"), None);
        assert_eq!(typed_item("4.5 cm wide"), None);
        assert_eq!(typed_item("Quick note"), None);
        let mut p = Plan::new("x");
        p.agent_said("Stage: areas\nQ1. Tags?\nQ2. Search?");
        assert_eq!(p.phase(), Phase::Questions);
        assert_eq!(
            p.items().iter().map(|i| i.n).collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(
            p.canonical("1. Confirm\n2. Agent's call"),
            "Q1: ok\nQ2: your call"
        );
        assert_eq!(p.compose("1. yes, tags"), "Q1: yes, tags");
        p.agent_said(MSG);
        assert_eq!(p.phase(), Phase::Lines);
        assert_eq!(p.items().len(), 2);
        let m = p.compose("5. Confirm\n6. Agent's call\nQ1. no");
        assert_eq!(m, "5: ok\n6: your call\nQ1: no");
        assert_eq!(p.lines[&5].state, State::Confirmed);
        assert_eq!(p.lines[&6].state, State::YourCall);
    }

    #[test]
    fn unsettled_lines_are_your_call_in_the_output() {
        let mut p = Plan::new("a notes app");
        p.agent_said(MSG);
        p.answer_line(5, State::Confirmed, "");
        let md = spec_markdown(&p);
        assert!(md.contains("5. A tag is `#word`."), "{md}");
        assert!(md.contains("6. Agent's call."), "{md}");
        let t = Ticket {
            spec: "tags".into(),
            lines: vec![6],
            ..Ticket::default()
        };
        assert_eq!(ticket_with_calls(&t, &p).spec, "Agent's call.");
        let t = Ticket {
            spec: "tags".into(),
            lines: vec![5, 6],
            ..Ticket::default()
        };
        // The ticket carries the settled line itself, not the agent's paraphrase.
        assert_eq!(ticket_with_calls(&t, &p).spec, "A tag is `#word`.");
        let t = Ticket {
            spec: "tags".into(),
            lines: vec![],
            ..Ticket::default()
        };
        assert_eq!(ticket_with_calls(&t, &p).spec, "tags");
    }

    #[test]
    fn modes_have_their_own_prompt_and_share_the_format() {
        for m in Mode::ALL {
            let t = templates::default_text(m.template()).unwrap();
            assert!(t.contains("{{format}}"), "{}", m.template());
        }
        assert!(templates::default_text("plan-format")
            .unwrap()
            .contains("[<N>] "));
        assert_eq!(Mode::parse("bug"), Some(Mode::Bug));
        assert!(acceptance_markdown(&[Ticket::default()]).contains("Acceptance"));
    }

    #[test]
    fn the_depth_number_reaches_the_prompt_once_and_nowhere_else() {
        for (d, n, range) in [
            (Depth::Thorough, "6", "72 to 96"),
            (Depth::Quick, "3", "36 to 48"),
        ] {
            let (b, r) = d.vars();
            let t = templates::text(
                None,
                "plan-interviewer",
                &[("format", "F"), ("batches", &b), ("behaviours", &r)],
            );
            assert!(
                t.contains(&format!("Ask at most {n} batches of 12-16")),
                "{t}"
            );
            assert!(t.contains(&format!("at most {n} batches in all")));
            assert!(t.contains(&format!(
                "The {n} batches below hold the {range} behaviours"
            )));
            assert!(!t.contains("{{"), "every placeholder is filled");
        }
        // One copy of the prompt: the file names the variable, never a number.
        let raw = templates::default_text("plan-interviewer").unwrap();
        assert!(!raw.contains("at most 3 batches") && !raw.contains("at most 6 batches"));
    }

    #[test]
    fn depth_defaults_per_mode_come_from_prism_toml_and_a_plan_keeps_its_choice() {
        let cfg = crate::config::Config::parse(include_str!("defaults/prism.toml"))
            .unwrap()
            .plan;
        assert_eq!(cfg.depth_new_app, "thorough");
        assert_eq!(cfg.depth_for(Mode::New), Depth::Thorough);
        assert_eq!(cfg.depth_for(Mode::Feature), Depth::Quick);
        assert_eq!(cfg.depth_for(Mode::Bug), Depth::Quick);
        let own = crate::config::PlanConfig {
            depth_new_app: "quick".into(),
            depth_bugfix: "Thorough".into(),
            depth_feature: "nonsense".into(),
            ..Default::default()
        };
        // Words that are not a depth, or none, take the built-in default.
        let blank = crate::config::PlanConfig {
            depth_new_app: String::new(),
            ..Default::default()
        };
        assert_eq!(blank.depth_for(Mode::New), Depth::Thorough);
        assert_eq!(own.depth_for(Mode::New), Depth::Quick);
        assert_eq!(own.depth_for(Mode::Bug), Depth::Thorough);
        assert_eq!(own.depth_for(Mode::Feature), Depth::Quick);
        // Empty words fall back to the built-in defaults.
        assert_eq!(
            crate::config::PlanConfig::default().depth_for(Mode::New),
            Depth::Thorough
        );
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        let p = Plan::with_depth("x", Mode::Feature, Depth::Thorough);
        p.save(&ws).unwrap();
        assert_eq!(Plan::load(&ws, &p.id).unwrap().depth, Depth::Thorough);
        // A plan saved before the choice existed ran with 3 rounds.
        let old = r#"{"id":"a","idea":"i","created":1,"updated":1,"messages":[],"lines":{}}"#;
        assert_eq!(
            serde_json::from_str::<Plan>(old).unwrap().depth,
            Depth::Quick
        );
        assert!(Depth::Thorough.note().contains("up to 6 rounds"));
        assert!(Depth::Quick.note().contains("up to 3 rounds"));
    }

    #[test]
    fn a_plan_is_saved_and_listed() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        let mut p = Plan::new("idea");
        p.agent_said(MSG);
        p.save(&ws).unwrap();
        assert_eq!(Plan::all(&ws).len(), 1);
        assert_eq!(Plan::load(&ws, &p.id).unwrap(), p);
    }

    fn interview() -> Plan {
        let mut p = Plan::new("a notes app");
        p.user_said("a notes app");
        p.agent_said(
            "Stage: areas\nQ1. Do you want tags?\nQ2. Is there a status bar?\nQ3. Dark mode?",
        );
        p.user_said("Q1: ok\nQ2: yes, it shows the word count as `N words`\nQ3: your call\nmatch case is off by default");
        p.agent_said("Stage: drafts\n## Area 1 of 2: Tags\n[1] A tag is `#word`.\n[2] Status bar shows `N words`.");
        p.user_said("1: ok\n2: change: it says `N words, M chars`");
        p
    }

    #[test]
    fn the_ledger_lists_answers_with_stable_ids_and_skips_plain_ok_and_agents_call() {
        let l = interview().ledger();
        let ids: Vec<&str> = l.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["A1", "A2", "A3", "A4"]);
        assert!(l[0].text.contains("Do you want tags?") && l[0].text.contains("ok"));
        assert!(l[1].text.contains("N words"));
        assert!(l[2].text.starts_with("said: match case"));
        assert!(l[3].text.starts_with("line 2") && l[3].text.contains("M chars"));
    }

    #[test]
    fn marks_are_read_by_the_format_only() {
        assert_eq!(
            ledger_mark("[ans A3] -> 12, [15]"),
            Some(("A3".into(), Mark::Lines(vec![12, 15])))
        );
        assert_eq!(
            ledger_mark("- [ans A4] -> none: just a greeting"),
            Some(("A4".into(), Mark::None("just a greeting".into())))
        );
        assert_eq!(ledger_mark("[ans A4] -> none").unwrap().1, Mark::Bad);
        assert_eq!(ledger_mark("[ans A4] -> sure").unwrap().1, Mark::Bad);
        assert_eq!(ledger_mark("[4] a spec line"), None);
    }

    #[test]
    fn the_check_names_missing_and_invalid_answers() {
        let mut p = interview();
        assert_eq!(p.ledger_problems().len(), 4);
        p.agent_said("[ans A1] -> 1\n[ans A2] -> 2\n[ans A3] -> 99\n[ans A4] -> none: folded into line 2\nDONE");
        assert_eq!(
            p.ledger_problems(),
            vec![("A3".to_string(), "names a spec line that does not exist")]
        );
        p.agent_said("[ans A3] -> none: a setting nobody asked for");
        assert!(p.ledger_problems().is_empty());
    }

    #[test]
    fn a_line_that_holds_an_answer_becomes_the_persons() {
        let mut p = interview();
        p.agent_said("[3] Match case is off by default.\n[4] Guess. (assumed)\n[ans A3] -> 3, 4");
        p.settle_ledger();
        assert_eq!(p.lines[&3].state, State::Confirmed);
        assert_eq!(p.lines[&4].state, State::Open);
    }

    #[test]
    fn a_done_is_sent_back_for_the_ledger_then_for_what_is_left_then_accepted() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        let mut p = interview();
        p.stages = vec!["areas".into(), "drafts".into(), "assumptions".into()];
        p.areas_seen = vec![1, 2];
        let first = p.close_ask(&ws).unwrap();
        assert!(
            first.contains("A1 Q1") && first.contains("A4 line 2") && first.contains("[ans A3]")
        );
        p.agent_said("[ans A1] -> 1\n[ans A2] -> 2\nDONE");
        let again = p.close_ask(&ws).unwrap();
        assert!(again.contains("A3 (no mark)") && again.contains("A4 (no mark)"));
        assert!(!again.contains("A1"));
        // Two asks are all it gets; then the DONE stands and the open answers are kept.
        assert_eq!(p.close_ask(&ws), None);
        assert_eq!(p.ledger_asks, 2);
        let open: Vec<String> = p.ledger_problems().into_iter().map(|x| x.0).collect();
        assert_eq!(open, ["A3", "A4"]);
    }

    #[test]
    fn a_done_waits_for_every_area_the_agent_proposed() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        let mut p = Plan::new("x");
        p.stages = vec!["areas".into(), "drafts".into(), "assumptions".into()];
        p.agent_said("## Area 1 of 3: A\n[1] a\n## Area 3 of 3: C\n[2] c");
        assert_eq!(p.areas_open(), vec![2]);
        let m = p.close_ask(&ws).unwrap();
        assert!(m.contains("area(s) 2 of the 3"));
        // A smaller total in a later header folds the area away.
        p.agent_said("## Area 2 of 2: C\n[3] c");
        assert!(p.areas_open().is_empty());
        assert_eq!(p.close_ask(&ws), None);
    }
    #[test]
    fn the_mission_lines_are_read_stored_and_shown_in_the_spec() {
        let b =
            parse("Stage: areas\nMission: A notes app\nNot doing: sync\nNot doing: sharing\nOk?");
        assert!(b.contains(&Block::Mission("A notes app".into())));
        assert!(b.contains(&Block::NotDoing("sharing".into())));
        let mut p = Plan::new("a notes app");
        p.agent_said("Stage: areas\nMission: A notes app\nNot doing: sync\nNot doing: sharing");
        assert_eq!(p.mission, "A notes app");
        assert_eq!(p.not_doing, vec!["sync", "sharing"]);
        // The confirmed version replaces the first.
        p.agent_said("Stage: areas\nMission: A notes app for one person\nNot doing: sync");
        assert_eq!(p.mission, "A notes app for one person");
        assert_eq!(p.not_doing, vec!["sync"]);
        // A message without the lines keeps them.
        p.agent_said("Stage: drafts\n[1] a");
        assert_eq!(p.mission, "A notes app for one person");
        let md = spec_markdown(&p);
        assert!(md.contains("## Mission\n\nMission: A notes app for one person\nNot doing: sync"));
        // Older plan files read as before.
        let q: Plan =
            serde_json::from_str(&serde_json::to_string(&Plan::new("x")).unwrap()).unwrap();
        assert!(q.mission.is_empty());
    }

    #[test]
    fn a_ticket_reads_its_deps_field() {
        let t: Ticket = serde_json::from_str(r#"{"id":"T01","deps":["serde"]}"#).unwrap();
        assert_eq!(t.deps, vec!["serde"]);
        let t: Ticket = serde_json::from_str(r#"{"id":"T01"}"#).unwrap();
        assert!(t.deps.is_empty());
        let f = templates::default_text("plan-format").unwrap();
        assert!(f.contains("\"deps\": [<names of the dependencies"));
    }

    fn mode_prompt(m: &str, quick: bool) -> String {
        let q = if quick { "yes" } else { "" };
        let format = templates::text(None, "plan-format", &[("quick", q)]);
        templates::text(
            None,
            m,
            &[
                ("format", &format),
                ("batches", "3"),
                ("behaviours", "36 to 48"),
                ("quick", q),
            ],
        )
    }

    #[test]
    fn the_interview_prompts_keep_ceilings_and_no_floors() {
        let raw = |n: &str| templates::default_text(n).unwrap();
        assert!(raw("plan-interviewer").contains("(at most 150 candidates,"));
        assert!(!raw("plan-interviewer").contains("or more"));
        assert!(raw("plan-bugfix").contains("Write at most 15 tickets."));
        for n in [
            "plan-interviewer",
            "plan-feature",
            "plan-bugfix",
            "plan-format",
        ] {
            let t = raw(n);
            for floor in ["150 or more", "12 to 18", "8 to 14", "50 to 80", "3 to 15"] {
                assert!(!t.contains(floor), "{n}: {floor}");
            }
        }
    }

    #[test]
    fn every_interviewer_asks_for_the_mission_and_keeps_the_scope_rules() {
        for m in ["plan-interviewer", "plan-feature", "plan-bugfix"] {
            let t = mode_prompt(m, false);
            for need in [
                "`Mission: <one line>` and 2 or 3 lines `Not doing: <something this version leaves out>`",
                "The mission is their request itself (for an existing project the README is only context)",
                "shows them on every build card",
                "Build and specify only what the person asked for or what it cannot work without; prefer changing behaviour to adding options, settings or dependencies; anything else you notice: signal it, don't do it.",
                "\"This may be outside the bounds, but: ...?\" (never on core questions). Core questions come first in each batch.",
                "ask once \"Do you really need X for this version?\" and take the answer as final.",
                "Nothing enters the spec without the person's explicit yes.",
                "ask once \"Which of your yeses could version one ship without?\" Those items go in an area named Later, as lines, and get no ticket.",
                "\"Agent's call\" means the simplest working default, never an option, flag or mode.",
            ] {
                assert!(t.contains(need), "{m}: {need}");
            }
            assert!(!t.contains("{{"), "{m}");
            // Only a Quick plan drops a guess nobody confirmed.
            assert!(!t.contains("never confirmed is dropped"), "{m}");
            assert!(mode_prompt(m, true).contains(
                "A guess the person never confirmed is dropped, not kept as \"Agent's call.\""
            ));
        }
        let new = mode_prompt("plan-interviewer", true);
        assert!(new.contains("drop it. Follow up"), "{new}");
        assert!(mode_prompt("plan-interviewer", false)
            .contains("drop it or mark its spec field \"Agent's call.\""));
    }

    #[test]
    fn the_existing_project_planners_prefer_changing_behaviour_to_adding_an_option() {
        for m in ["plan-feature", "plan-bugfix"] {
            let t = mode_prompt(m, false);
            assert!(
                t.contains(
                    "Prefer changing existing behaviour over adding an option; if both would fit, ask which."
                ) || t.contains(
                    "prefer changing existing behaviour over adding an option; if both would fit, ask which"
                ),
                "{m}"
            );
        }
    }

    #[test]
    fn the_build_agent_reports_matching_sites_and_shares_the_scope_rule() {
        let r = include_str!("defaults/agents/run.md");
        assert!(r.contains("report every matching site; fix nothing outside the ticket."));
        assert!(!r.contains("fix or report"));
        assert!(r.contains(
            "Build and specify only what the person asked for or what it cannot work without; prefer changing behaviour to adding options, settings or dependencies; anything else you notice: signal it, don't do it."
        ));
        let c = templates::text(
            None,
            "build-card",
            &[("title", "x"), ("mission", "Mission: m")],
        );
        assert!(c.starts_with("Mission: m\n\nBuild this card"), "{c}");
    }
}
