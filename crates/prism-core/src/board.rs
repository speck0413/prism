//! The Board: every card of the project's finished plans as a Kanban board. The columns are
//! stages, read from the plan files and the run's own step, never from an agent's words:
//! - To do: not started, and not in a build that runs;
//! - Planned: not started, in the queue of a build that runs (or picked to go next);
//! - Building / Checking: in progress, while the run's agent works / while its check runs;
//! - Needs you: red (a failed or stopped card, or one waiting on a red card);
//! - Done: green, or built before an import.
//!
//! Each plan is a group of cards (an import is the app, an app-sized feature its own group).
//! Dropped and archived cards are left out.

use crate::cards::Status;
use crate::plan::{Block, Mode, Plan};
use crate::workspace::Workspace;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Column {
    Todo,
    Planned,
    Building,
    Checking,
    NeedsYou,
    Done,
}

impl Column {
    pub const ALL: [Column; 6] = [
        Column::Todo,
        Column::Planned,
        Column::Building,
        Column::Checking,
        Column::NeedsYou,
        Column::Done,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Column::Todo => "todo",
            Column::Planned => "planned",
            Column::Building => "building",
            Column::Checking => "checking",
            Column::NeedsYou => "needs_you",
            Column::Done => "done",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Column::Todo => "To do",
            Column::Planned => "Planned",
            Column::Building => "Building",
            Column::Checking => "Checking",
            Column::NeedsYou => "Needs you",
            Column::Done => "Done",
        }
    }
}

/// One card as the board shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    pub plan: String,
    pub id: String,
    pub title: String,
    pub column: Column,
    /// The area of the plan it sits in.
    pub area: String,
    pub held: bool,
    pub next: bool,
    /// Why it is red, in plain words.
    pub reason: String,
}

/// One plan's cards.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub plan: String,
    pub label: String,
    pub mode: Mode,
    pub app: bool,
    pub total: usize,
    pub done: usize,
}

/// The top of the board: the main plan's summary and its areas.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Summary {
    pub plan: String,
    pub title: String,
    /// The agent's opening paragraph of an import (what the project is), else empty.
    pub about: String,
    /// The areas of the spec with their number of lines.
    pub areas: Vec<(String, usize)>,
    pub lines: usize,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Board {
    pub summary: Option<Summary>,
    pub groups: Vec<Group>,
    /// In plan order, each plan's cards in build order.
    pub cards: Vec<Card>,
}

impl Board {
    pub fn column(&self, c: Column) -> Vec<&Card> {
        self.cards.iter().filter(|k| k.column == c).collect()
    }
}

/// The plan's label as a group: the app of an import, `App: ...` for an app-sized feature.
pub fn group_label(p: &Plan) -> String {
    let idea = crate::plan::clip(p.idea.lines().next().unwrap_or("").trim(), 60);
    match p.mode {
        Mode::Import => "The app (imported)".to_string(),
        Mode::Feature if p.app => format!("App: {idea}"),
        Mode::Feature => format!("Feature: {idea}"),
        Mode::Bug => format!("Fix: {idea}"),
        Mode::New => idea,
    }
}

/// The column of one card. `running`: a build of its plan runs now; `step`: the run's step.
pub fn column_of(p: &Plan, id: &str, running: bool, step: Option<&str>) -> Column {
    let c = p.card(id);
    match c.status {
        Status::Done => Column::Done,
        Status::NeedsAttention => Column::NeedsYou,
        Status::InProgress if !running => Column::Todo,
        Status::InProgress if step == Some("check") => Column::Checking,
        Status::InProgress => Column::Building,
        Status::NotStarted if (running && !c.held) || p.next_card == id => Column::Planned,
        Status::NotStarted => Column::Todo,
    }
}

/// The opening paragraph of an import's last draft (the agent's own words, shown as they are).
fn about(p: &Plan) -> String {
    if p.mode != Mode::Import {
        return String::new();
    }
    // The first draft opens with what the project is; a later one may open with a word on the
    // resend (where the session stopped, what changed).
    p.messages
        .iter()
        .find(|m| m.agent)
        .and_then(|m| {
            crate::plan::parse(&m.text)
                .into_iter()
                .find_map(|b| match b {
                    Block::Prose(s) => Some(s),
                    _ => None,
                })
        })
        .unwrap_or_default()
}

fn summary(ws: &Workspace, p: &Plan) -> Summary {
    let mut areas: Vec<(String, usize)> = Vec::new();
    for l in p.lines.values() {
        let name = if l.area_name.is_empty() {
            "Other".to_string()
        } else {
            l.area_name.clone()
        };
        match areas.iter_mut().find(|(n, _)| *n == name) {
            Some((_, k)) => *k += 1,
            None => areas.push((name, 1)),
        }
    }
    // An import's line is a note for the agent; the project's own name says more.
    let title = if p.mode == Mode::Import {
        ws.root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.idea.clone())
    } else {
        p.idea.clone()
    };
    Summary {
        plan: p.id.clone(),
        title,
        about: about(p),
        areas,
        lines: p.lines.len(),
    }
}

/// The board of `ws`. `running` says whether a build of a plan runs now.
pub fn board(ws: &Workspace, running: &dyn Fn(&str) -> bool) -> Board {
    let mut plans: Vec<Plan> = Plan::all(ws)
        .into_iter()
        .filter(|p| p.finished.is_some())
        .collect();
    // Oldest first: the project's first plan (its import) leads.
    plans.sort_by(|a, b| a.created.cmp(&b.created).then(a.id.cmp(&b.id)));
    let step = crate::runstate::step(ws);
    let main = plans
        .iter()
        .find(|p| p.mode == Mode::Import)
        .or(plans.first());
    let mut b = Board {
        summary: main.map(|p| summary(ws, p)),
        ..Board::default()
    };
    for p in &plans {
        let run = running(&p.id) || crate::build::running(ws, &p.id);
        let mut total = 0;
        let mut done = 0;
        for t in &p.tickets {
            let c = p.card(&t.id);
            if c.dropped || c.archived {
                continue;
            }
            let column = column_of(p, &t.id, run, step.as_deref());
            total += 1;
            if column == Column::Done {
                done += 1;
            }
            let area = p.card_area(t);
            b.cards.push(Card {
                plan: p.id.clone(),
                id: t.id.clone(),
                title: t.title.clone(),
                column,
                area: p
                    .areas_with_cards(true)
                    .into_iter()
                    .find(|a| a.n == area)
                    .map(|a| a.name)
                    .unwrap_or_default(),
                held: c.held,
                next: p.next_card == t.id,
                reason: c.reason.clone(),
            });
        }
        b.groups.push(Group {
            plan: p.id.clone(),
            label: group_label(p),
            mode: p.mode,
            app: p.app,
            total,
            done,
        });
    }
    b
}

/// The board as a compact column list, for the terminal and a chat's `/board`.
pub fn text(ws: &Workspace, b: &Board) -> String {
    if b.groups.is_empty() {
        return crate::templates::message(Some(ws), "board_none", &[]);
    }
    let done = b.column(Column::Done).len();
    let mut out = vec![format!("Board · {} cards · {done} done", b.cards.len())];
    if let Some(s) = &b.summary {
        let first = s.about.lines().next().unwrap_or("").trim();
        out.push(if first.is_empty() {
            crate::plan::clip(&s.title, 100)
        } else {
            crate::plan::clip(first, 160)
        });
    }
    let many = b.groups.len() > 1;
    for c in Column::ALL {
        let cards = b.column(c);
        out.push(String::new());
        out.push(format!("{} ({})", c.label(), cards.len()));
        for k in cards.iter().take(20) {
            let group = if many {
                b.groups
                    .iter()
                    .find(|g| g.plan == k.plan)
                    .map(|g| format!("  · {}", g.label))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let why = if k.reason.is_empty() {
                String::new()
            } else {
                format!(" ({})", crate::plan::clip(&k.reason, 60))
            };
            out.push(format!("  {} {}{why}{group}", k.id, k.title));
        }
        if cards.len() > 20 {
            out.push(format!("  … and {} more", cards.len() - 20));
        }
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{Finished, Ticket};

    fn plan(mode: Mode) -> Plan {
        let mut p = Plan::with_mode("Notes app", mode);
        p.finished = Some(Finished::default());
        for (i, done) in [(1, true), (2, false), (3, false), (4, false), (5, false)] {
            p.tickets.push(Ticket {
                id: format!("T0{i}"),
                title: format!("Card {i}"),
                done,
                ..Ticket::default()
            });
        }
        p.cards.entry("T01".into()).or_default().status = Status::Done;
        p.cards.entry("T02".into()).or_default().status = Status::InProgress;
        p.cards.entry("T03".into()).or_default().status = Status::NeedsAttention;
        p.cards.entry("T05".into()).or_default().dropped = true;
        p
    }

    #[test]
    fn cards_sit_in_the_column_of_their_stage() {
        let p = plan(Mode::Import);
        assert_eq!(column_of(&p, "T01", false, None), Column::Done);
        assert_eq!(column_of(&p, "T02", true, Some("build")), Column::Building);
        assert_eq!(column_of(&p, "T02", true, Some("check")), Column::Checking);
        assert_eq!(column_of(&p, "T03", true, None), Column::NeedsYou);
        assert_eq!(column_of(&p, "T04", false, None), Column::Todo);
        assert_eq!(column_of(&p, "T04", true, None), Column::Planned);
        let mut q = p.clone();
        q.cards.entry("T04".into()).or_default().held = true;
        assert_eq!(column_of(&q, "T04", true, None), Column::Todo, "held");
        q.next_card = "T04".into();
        assert_eq!(column_of(&q, "T04", false, None), Column::Planned, "next");
    }

    #[test]
    fn the_board_groups_plans_and_leaves_dropped_cards_out() {
        let t = tempfile::tempdir().unwrap();
        crate::init::init(t.path()).unwrap();
        let ws = Workspace::at(t.path());
        assert!(text(&ws, &board(&ws, &|_| false)).contains("board is empty"));
        let mut a = plan(Mode::Import);
        a.id = "plan-1".into();
        a.created = 1;
        a.save(&ws).unwrap();
        let mut f = plan(Mode::Feature);
        f.id = "plan-2".into();
        f.created = 2;
        f.app = true;
        f.idea = "Excel clone".into();
        f.save(&ws).unwrap();
        let _other = crate::runstate::RunLock::take(&ws).unwrap();
        crate::runstate::set_step(&ws, "check");
        let stale = board(&ws, &|_| false);
        assert!(stale.column(Column::Checking).is_empty());
        assert!(stale.column(Column::Building).is_empty());
        let path = Plan::path(&ws, "plan-2").with_file_name("build.lock");
        let active_lock = crate::detached::lock(&path, std::time::Duration::ZERO)
            .unwrap()
            .unwrap();
        crate::runstate::set_step(&ws, "check");
        let active = board(&ws, &|_| false);
        assert_eq!(active.column(Column::Checking).len(), 1);
        assert_eq!(active.column(Column::Checking)[0].plan, "plan-2");
        drop(active_lock);
        drop(_other);
        let b = board(&ws, &|id| id == "plan-2");
        assert_eq!(b.groups.len(), 2);
        assert_eq!(b.groups[0].label, "The app (imported)");
        assert_eq!(b.groups[1].label, "App: Excel clone");
        assert_eq!(
            b.cards.len(),
            8,
            "the dropped card of each plan is left out"
        );
        assert_eq!(b.column(Column::Planned).len(), 1, "plan-2 builds");
        assert_eq!(b.column(Column::Todo).len(), 2);
        assert_eq!(b.summary.as_ref().unwrap().plan, "plan-1");
        let s = text(&ws, &b);
        assert!(s.starts_with("Board · 8 cards · 2 done"), "{s}");
        assert!(
            s.contains("Needs you (2)") && s.contains("· App: Excel clone"),
            "{s}"
        );
    }
}
