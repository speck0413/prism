//! The cards of a finished plan: each ticket is a card in its area, and the person can reorder,
//! edit, comment on, hold, drop, split, add to and archive them. What was done to a card is kept
//! beside the ticket (`Plan::cards`), so the ticket list the build reads stays plain.
//!
//! The build (`build.rs`) sets a card to in progress, needs attention or done as it runs the
//! cards; the person can also mark a card done when they did the work.

use crate::plan::{Plan, Ticket};
use crate::workspace::Workspace;
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};

/// Where a card is in the work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    NotStarted,
    InProgress,
    NeedsAttention,
    Done,
}

impl Status {
    /// The words the list shows.
    pub fn label(self) -> &'static str {
        match self {
            Status::NotStarted => "Not started",
            Status::InProgress => "In progress",
            Status::NeedsAttention => "Needs you",
            Status::Done => "Done",
        }
    }
}

/// What the person did to one ticket's card.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Card {
    #[serde(default)]
    pub status: Status,
    /// Skipped for now.
    #[serde(default)]
    pub held: bool,
    /// Cancelled; kept in the list, out of the build.
    #[serde(default)]
    pub dropped: bool,
    #[serde(default)]
    pub archived: bool,
    /// The area it was dragged to; none: the area of its lines.
    #[serde(default)]
    pub area: Option<u32>,
    /// What was wrong, when the card was reopened.
    #[serde(default)]
    pub fix_of: String,
    /// Why the card is red, in plain words.
    #[serde(default)]
    pub reason: String,
    /// The card this one is red for: it waits on it.
    #[serde(default)]
    pub waiting_on: String,
    /// The commit of the build, when the card is green.
    #[serde(default)]
    pub commit: String,
    /// What the build saw when the card passed: the check and the change.
    #[serde(default)]
    pub evidence: String,
    /// A piece of a card that was too big: not split again.
    #[serde(default)]
    pub piece: bool,
    /// What lies behind the plain line: the agent's own words for a red card, the check and the
    /// change for a green one. Shown only when asked for.
    #[serde(default)]
    pub detail: String,
}

/// A thought left on a card (`T03`) or an area (`area:2`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Comment {
    pub target: String,
    pub text: String,
    pub at: u64,
    /// A run has read it at a natural break.
    #[serde(default)]
    pub rolled_in: bool,
}

/// One area of the list with the ids of its cards in order.
#[derive(Debug, Clone, PartialEq)]
pub struct AreaView {
    pub n: u32,
    pub name: String,
    pub cards: Vec<String>,
}

/// The target string of an area's comments.
pub fn area_target(n: u32) -> String {
    format!("area:{n}")
}

/// What an agent card turn is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Aside {
    Why,
    Add,
    Split,
    /// Comments rolled in at a break: the cards that change.
    Update,
}

impl Aside {
    fn template(self) -> &'static str {
        match self {
            Aside::Why => "plan-card-why",
            Aside::Add => "plan-card-add",
            Aside::Split => "plan-card-split",
            Aside::Update => "plan-card-update",
        }
    }
}

/// What the agent said to a card turn: an answer, or cards to take in once the person agrees.
#[derive(Debug, Clone, PartialEq)]
pub struct Proposal {
    pub text: String,
    pub cards: Vec<Ticket>,
}

/// The size above which a card is too big to review in one go.
pub const SPLIT_OVER: u64 = 300;

/// The id of the last card of a build: the plan's acceptance test.
pub const FINAL_ID: &str = "FINAL";
/// The area the last card shows in (after every other).
pub const FINAL_AREA: u32 = 9999;
/// The id of the first card of a build: it sets up the tests.
pub const TESTS_ID: &str = "T00";
/// The area the first card shows in (before every other).
pub const TESTS_AREA: u32 = 9998;

impl Plan {
    pub fn card(&self, id: &str) -> Card {
        self.cards.get(id).cloned().unwrap_or_default()
    }

    fn card_mut(&mut self, id: &str) -> &mut Card {
        self.cards.entry(id.to_string()).or_default()
    }

    pub fn ticket(&self, id: &str) -> Option<&Ticket> {
        self.tickets.iter().find(|t| t.id == id)
    }

    /// The area a card shows in: the one it was dragged to, else the area of its first line.
    pub fn card_area(&self, t: &Ticket) -> u32 {
        if let Some(a) = self.cards.get(&t.id).and_then(|c| c.area) {
            return a;
        }
        t.lines
            .iter()
            .find_map(|n| self.lines.get(n))
            .map_or(0, |l| l.area)
    }

    fn area_name(&self, n: u32) -> String {
        if n == FINAL_AREA {
            return "Final check".to_string();
        }
        if n == TESTS_AREA {
            return "Test setup".to_string();
        }
        self.lines
            .values()
            .find(|l| l.area == n && !l.area_name.is_empty())
            .map(|l| l.area_name.clone())
            .unwrap_or_else(|| "Other".to_string())
    }

    /// The areas that hold cards, in area order, each with its cards in list order. Archived
    /// cards are left out unless `archived`.
    pub fn areas_with_cards(&self, archived: bool) -> Vec<AreaView> {
        let mut out: Vec<AreaView> = Vec::new();
        for t in &self.tickets {
            if !archived && self.card(&t.id).archived {
                continue;
            }
            let n = self.card_area(t);
            match out.iter_mut().find(|a| a.n == n) {
                Some(a) => a.cards.push(t.id.clone()),
                None => out.push(AreaView {
                    n,
                    name: self.area_name(n),
                    cards: vec![t.id.clone()],
                }),
            }
        }
        out.sort_by_key(|a| (a.n == 0, a.n != TESTS_AREA, a.n));
        out
    }

    /// An area is done when every card in it is done (or dropped) and at least one is done.
    pub fn area_done(&self, n: u32) -> bool {
        let cards: Vec<&Ticket> = self
            .tickets
            .iter()
            .filter(|t| self.card_area(t) == n)
            .collect();
        let live = cards.iter().filter(|t| !self.card(&t.id).dropped);
        let mut any = false;
        for t in live {
            if self.card(&t.id).status != Status::Done {
                return false;
            }
            any = true;
        }
        any
    }

    fn started(&self, id: &str) -> bool {
        self.card(id).status != Status::NotStarted
    }

    /// A card that is running right now: it cannot be edited or moved until it is stopped.
    pub fn running(&self, id: &str) -> bool {
        self.card(id).status == Status::InProgress
    }

    /// Why a running card cannot be edited or moved, in plain words.
    pub fn running_message() -> String {
        crate::templates::message(None, "card_running", &[])
    }

    /// Change a card the person chose: any card that is not running (not started, failed,
    /// stopped or done).
    pub fn edit_card(&mut self, id: &str, title: &str, acceptance: &str, spec: &str) -> Result<()> {
        if self.running(id) {
            return Err(anyhow!(Self::running_message()));
        }
        self.write_card(id, title, acceptance, spec)
    }

    /// Change a card that has not started: what a build's own roll-in of comments may do.
    pub fn edit_unstarted(
        &mut self,
        id: &str,
        title: &str,
        acceptance: &str,
        spec: &str,
    ) -> Result<()> {
        if self.started(id) {
            return Err(anyhow!(crate::templates::message(
                None,
                "card_started",
                &[]
            )));
        }
        self.write_card(id, title, acceptance, spec)
    }

    fn write_card(&mut self, id: &str, title: &str, acceptance: &str, spec: &str) -> Result<()> {
        let t = self
            .tickets
            .iter_mut()
            .find(|t| t.id == id)
            .ok_or_else(|| anyhow!("No such card."))?;
        t.title = title.trim().to_string();
        t.acceptance = acceptance.trim().to_string();
        t.spec = spec.trim().to_string();
        Ok(())
    }

    /// Leave a thought on a card or area. It waits for a natural break of a run.
    pub fn comment(&mut self, target: &str, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        self.comments.push(Comment {
            target: target.to_string(),
            text: text.trim().to_string(),
            at: crate::topics::now(),
            rolled_in: false,
        });
    }

    /// Comments still waiting for a break.
    pub fn queued(&self, target: &str) -> usize {
        self.comments
            .iter()
            .filter(|c| c.target == target && !c.rolled_in)
            .count()
    }

    /// Mark the comments a run has now read.
    pub fn roll_in_comments(&mut self) -> Vec<Comment> {
        let mut out = Vec::new();
        for c in self.comments.iter_mut().filter(|c| !c.rolled_in) {
            c.rolled_in = true;
            out.push(c.clone());
        }
        out
    }

    fn index_of(&self, id: &str) -> Option<usize> {
        self.tickets.iter().position(|t| t.id == id)
    }

    /// A started card that is moved goes back to To do, set up like a card never started. The
    /// check of the whole plan runs again after it.
    fn back_to_todo(&mut self, id: &str) {
        if !self.started(id) {
            return;
        }
        let c = self.card_mut(id);
        c.status = Status::NotStarted;
        c.archived = false;
        c.commit.clear();
        c.evidence.clear();
        c.reason.clear();
        c.detail.clear();
        c.waiting_on.clear();
        self.release_waiting(id);
        if id != FINAL_ID && self.card(FINAL_ID).status == Status::Done {
            let check = self.card_mut(FINAL_ID);
            check.status = Status::NotStarted;
            check.archived = false;
            check.commit.clear();
            check.evidence.clear();
            check.detail.clear();
        }
    }

    /// Up (-1) or down (+1) among the cards of its area. Any card that is not running moves; a
    /// started one goes back to To do.
    pub fn move_card(&mut self, id: &str, step: i32) -> bool {
        if self.running(id) {
            return false;
        }
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let area = self.card_area(&self.tickets[i]);
        let same = |p: &Plan, j: usize| p.card_area(&p.tickets[j]) == area;
        let mut j = i as i64 + step as i64;
        while j >= 0 && (j as usize) < self.tickets.len() && !same(self, j as usize) {
            j += step as i64;
        }
        if j < 0 || j as usize >= self.tickets.len() {
            return false;
        }
        self.tickets.swap(i, j as usize);
        self.back_to_todo(id);
        true
    }

    /// Whether the card has a neighbour in its area on that side.
    pub fn can_move(&self, id: &str, step: i32) -> bool {
        if self.running(id) {
            return false;
        }
        let Some(a) = self.ticket(id).map(|t| {
            self.areas_with_cards(true)
                .into_iter()
                .find(|v| v.n == self.card_area(t))
        }) else {
            return false;
        };
        let Some(a) = a else { return false };
        let Some(i) = a.cards.iter().position(|c| c == id) else {
            return false;
        };
        if step < 0 {
            i > 0
        } else {
            i + 1 < a.cards.len()
        }
    }

    /// Put the card first in its area and mark it as the one to do next.
    pub fn do_next(&mut self, id: &str) -> bool {
        if self.started(id) {
            return false;
        }
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let area = self.card_area(&self.tickets[i]);
        let first = (0..self.tickets.len())
            .find(|j| self.card_area(&self.tickets[*j]) == area)
            .unwrap_or(0);
        let t = self.tickets.remove(i);
        self.tickets.insert(first.min(self.tickets.len()), t);
        self.next_card = id.to_string();
        true
    }

    /// Drag: move a card that is not running into `area`, before the card `before`, or last.
    /// A started card goes back to To do.
    pub fn move_to(&mut self, id: &str, area: u32, before: Option<&str>) -> bool {
        if self.running(id) || before == Some(id) {
            return false;
        }
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let t = self.tickets.remove(i);
        let natural = t
            .lines
            .iter()
            .find_map(|n| self.lines.get(n))
            .map_or(0, |l| l.area);
        let at = match before.and_then(|b| self.index_of(b)) {
            Some(b) => b,
            None => self
                .tickets
                .iter()
                .rposition(|o| self.card_area(o) == area)
                .map_or(self.tickets.len(), |p| p + 1),
        };
        let at = at.min(self.tickets.len());
        let tid = t.id.clone();
        self.tickets.insert(at, t);
        self.card_mut(&tid).area = (natural != area).then_some(area);
        self.back_to_todo(&tid);
        true
    }

    pub fn hold(&mut self, id: &str, on: bool) -> bool {
        if self.card(id).status == Status::NeedsAttention {
            self.stop_card(id);
        }
        if self.started(id) {
            return false;
        }
        self.card_mut(id).held = on;
        if !on {
            self.release_waiting(id);
        }
        true
    }

    pub fn drop_card(&mut self, id: &str) -> bool {
        if self.started(id) {
            return false;
        }
        self.card_mut(id).dropped = true;
        self.release_waiting(id);
        true
    }

    /// The person did this card themselves.
    pub fn mark_done(&mut self, id: &str) -> bool {
        if self.index_of(id).is_none() {
            return false;
        }
        self.card_mut(id).status = Status::Done;
        if self.next_card == id {
            self.next_card.clear();
        }
        true
    }

    /// A done card the person says is wrong: it goes back to not started as a fix, with what was
    /// wrong in its text. The fix gets its own check when the build runs.
    pub fn reopen(&mut self, id: &str, what_is_wrong: &str) -> bool {
        if !matches!(self.card(id).status, Status::Done | Status::NeedsAttention)
            || what_is_wrong.trim().is_empty()
        {
            return false;
        }
        let wrong = what_is_wrong.trim().to_string();
        self.reopens += 1;
        if let Some(t) = self.tickets.iter_mut().find(|t| t.id == id) {
            if !t.title.starts_with("Fix: ") {
                t.title = format!("Fix: {}", t.title);
            }
            t.acceptance = format!("{} Also: {}", t.acceptance.trim_end(), wrong);
        }
        self.card_mut(id).fix_of = wrong;
        self.back_to_todo(id);
        true
    }

    /// A red card goes back to waiting (Retry, Stop, Hold): its reason goes, and the cards that
    /// were red only for waiting on it go back to waiting too.
    pub fn stop_card(&mut self, id: &str) -> bool {
        if self.card(id).status != Status::NeedsAttention {
            return false;
        }
        let c = self.card_mut(id);
        c.status = Status::NotStarted;
        c.reason.clear();
        c.detail.clear();
        c.waiting_on.clear();
        self.release_waiting(id);
        true
    }

    fn release_waiting(&mut self, id: &str) {
        let waiting: Vec<String> = self
            .cards
            .iter()
            .filter(|(_, c)| c.status == Status::NeedsAttention && c.waiting_on == id)
            .map(|(k, _)| k.clone())
            .collect();
        for w in waiting {
            self.stop_card(&w);
        }
    }

    /// A card the build could not finish, with why in plain words.
    pub fn fail_card(&mut self, id: &str, reason: &str, waiting_on: &str) {
        let c = self.card_mut(id);
        c.status = Status::NeedsAttention;
        c.reason = reason.to_string();
        c.waiting_on = waiting_on.to_string();
    }

    /// A red card's reason in Prism's words, with the agent's own behind it.
    pub fn fail_card_because(&mut self, id: &str, reason: &str, detail: &str) {
        self.fail_card(id, reason, "");
        self.card_mut(id).detail = detail.to_string();
    }

    /// A build that stopped (or the app closed) leaves no card running.
    pub fn recover(&mut self) -> bool {
        let mut any = false;
        for c in self
            .cards
            .values_mut()
            .filter(|c| c.status == Status::InProgress)
        {
            c.status = Status::NotStarted;
            any = true;
        }
        any
    }

    /// Whether a build has run here: a card needs the person or is in progress, or a built card
    /// has a commit. An import's already-built cards are done without one. Every screen reads
    /// this one answer ("Build" or "Resume build").
    pub fn build_started(&self) -> bool {
        self.build_order().iter().any(|t| {
            let c = self.card(&t.id);
            c.status == Status::NeedsAttention
                || c.status == Status::InProgress
                || !c.commit.is_empty()
        })
    }

    /// The cards the build runs, in order: the person's list without held, dropped and archived
    /// done cards, the final check last.
    pub fn build_order(&self) -> Vec<Ticket> {
        let mut v: Vec<Ticket> = self
            .tickets
            .iter()
            .filter(|t| {
                let c = self.card(&t.id);
                !c.held && !c.dropped && t.id != FINAL_ID
            })
            .cloned()
            .collect();
        if let Some(f) = self.ticket(FINAL_ID) {
            if !self.card(FINAL_ID).dropped {
                v.push(f.clone());
            }
        }
        v
    }

    /// The last card: the acceptance lines of all the others, to run as one check. Made (or
    /// brought up to date) before the build starts and after the list changed.
    pub fn ensure_final(&mut self, ws: &Workspace) {
        let acc: Vec<String> = self
            .build_tickets()
            .iter()
            .filter(|t| !t.acceptance.trim().is_empty())
            .map(|t| format!("- {}: {}", t.id, t.acceptance.trim()))
            .collect();
        if acc.is_empty() {
            return;
        }
        let mut spec =
            crate::templates::text(Some(ws), "build-final", &[("checks", &acc.join("\n"))])
                .trim()
                .to_string();
        let owner = crate::templates::owner_rules(ws);
        if !owner.is_empty() {
            spec = format!("{spec}\n{owner}");
        }
        if self.started(FINAL_ID) {
            return;
        }
        match self.tickets.iter_mut().find(|t| t.id == FINAL_ID) {
            Some(t) => t.spec = spec,
            None => self.tickets.push(Ticket {
                id: FINAL_ID.into(),
                title: "The whole app passes its acceptance test".into(),
                acceptance: crate::templates::message(None, "build_final_acceptance", &[]),
                spec,
                ..Ticket::default()
            }),
        }
        self.card_mut(FINAL_ID).area = Some(FINAL_AREA);
    }

    /// The first card: the tests are set up before anything is built. Made once, at the front,
    /// when the plan has acceptance lines to turn into tests.
    pub fn ensure_tests_card(&mut self, ws: &Workspace) {
        if self.tickets.iter().any(|t| t.id == TESTS_ID)
            || self
                .build_tickets()
                .iter()
                .all(|t| t.acceptance.trim().is_empty())
        {
            return;
        }
        self.tickets.insert(
            0,
            Ticket {
                id: TESTS_ID.into(),
                title: "Set up the tests".into(),
                acceptance: crate::templates::message(None, "build_tests_acceptance", &[]),
                spec: crate::templates::text(Some(ws), "build-tests", &[])
                    .trim()
                    .to_string(),
                ..Ticket::default()
            },
        );
        self.card_mut(TESTS_ID).area = Some(TESTS_AREA);
    }

    /// Hide a done card (or bring it back).
    pub fn archive(&mut self, id: &str, on: bool) -> bool {
        if on && self.card(id).status != Status::Done {
            return false;
        }
        self.card_mut(id).archived = on;
        true
    }

    /// Archive every done card of an area.
    pub fn archive_area(&mut self, n: u32) -> usize {
        let ids: Vec<String> = self
            .tickets
            .iter()
            .filter(|t| self.card_area(t) == n && self.card(&t.id).status == Status::Done)
            .map(|t| t.id.clone())
            .collect();
        for id in &ids {
            self.card_mut(id).archived = true;
        }
        ids.len()
    }

    /// The next free ticket id.
    pub fn next_ticket_id(&self) -> String {
        let max = self
            .tickets
            .iter()
            .filter_map(|t| t.id.trim_start_matches('T').parse::<u32>().ok())
            .max()
            .unwrap_or(0);
        format!("T{:02}", max + 1)
    }

    /// Take cards in at the end of `area`: Prism numbers them, the agent only wrote their words.
    pub fn add_cards(&mut self, area: u32, new: Vec<Ticket>) -> Vec<String> {
        let mut ids = Vec::new();
        for mut t in new {
            t.id = self.next_ticket_id();
            ids.push(t.id.clone());
            let id = t.id.clone();
            self.tickets.push(t);
            self.move_to(&id, area, None);
            if self.lines_area_of(&id) != area {
                self.card_mut(&id).area = Some(area);
            }
        }
        ids
    }

    fn lines_area_of(&self, id: &str) -> u32 {
        self.ticket(id)
            .and_then(|t| t.lines.iter().find_map(|n| self.lines.get(n)))
            .map_or(0, |l| l.area)
    }

    /// Replace a card not started by the pieces it was split into, in its place.
    pub fn split(&mut self, id: &str, pieces: Vec<Ticket>) -> Vec<String> {
        if self.started(id) || pieces.len() < 2 {
            return Vec::new();
        }
        let Some(i) = self.index_of(id) else {
            return Vec::new();
        };
        let area = self.card_area(&self.tickets[i]);
        self.tickets.remove(i);
        self.cards.remove(id);
        let mut ids = Vec::new();
        for (k, mut t) in pieces.into_iter().enumerate() {
            t.id = self.next_ticket_id();
            ids.push(t.id.clone());
            self.tickets
                .insert((i + k).min(self.tickets.len()), t.clone());
            if self.lines_area_of(&t.id) != area {
                self.card_mut(&t.id).area = Some(area);
            }
            self.card_mut(&t.id).piece = true;
        }
        for t in self.tickets.iter_mut() {
            if let Some(i) = t.depends.iter().position(|d| d == id) {
                t.depends.splice(i..=i, ids.iter().cloned());
            }
        }
        ids
    }

    /// The tickets the build reads: in the person's order, without held and dropped cards.
    pub fn build_tickets(&self) -> Vec<Ticket> {
        self.tickets
            .iter()
            .filter(|t| {
                let c = self.card(&t.id);
                !c.held && !c.dropped && t.id != FINAL_ID && t.id != TESTS_ID
            })
            .cloned()
            .collect()
    }

    /// Write the ticket files again after the list changed.
    pub fn write_outputs(&self, ws: &Workspace) -> Result<()> {
        use crate::statefile::write;
        let dir = ws.root.join("plan");
        let t = self.build_tickets();
        write(
            &dir.join("tickets.json"),
            serde_json::to_string_pretty(&t)?.as_bytes(),
        )?;
        write(
            &dir.join("tickets.md"),
            crate::plan::tickets_markdown(&t).as_bytes(),
        )?;
        write(
            &dir.join("acceptance.md"),
            crate::plan::acceptance_markdown(&t).as_bytes(),
        )?;
        Ok(())
    }

    /// The plan so far for a card turn: the spec, and the tickets with their ids.
    fn card_context(&self) -> String {
        let mut s = crate::plan::spec_markdown(self);
        s.push_str("\n# Tickets\n");
        for t in &self.tickets {
            s.push_str(&format!(
                "\n{} {} (area {}, about {} changed lines)\nAcceptance: {}\nLines: {}\n",
                t.id,
                t.title,
                self.card_area(t),
                t.est_lines,
                t.acceptance,
                t.lines
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        s
    }

    /// Ask the agent about a card: why it is there, one more card for an area, or how to split
    /// one. Reads the answer by the format of the template (a ```json list of cards); nothing
    /// is changed here.
    pub fn card_turn(
        &mut self,
        ws: &Workspace,
        kind: Aside,
        card: Option<&str>,
        area: u32,
        said: &str,
    ) -> Result<Proposal> {
        let t = card.and_then(|c| self.ticket(c)).cloned();
        let target = match &t {
            Some(t) => format!("{} {}", t.id, t.title),
            None => format!("area {} ({})", area, self.area_name(area)),
        };
        let plan = self.card_context();
        let text = crate::plan::aside(
            ws,
            self,
            kind.template(),
            &[("plan", &plan), ("target", &target)],
            said.trim(),
        )?;
        let cards = match text.find("```json") {
            Some(_) => crate::plan::tickets_in(&text).unwrap_or_default(),
            None => Vec::new(),
        };
        let before = text
            .split("```json")
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        Ok(Proposal {
            text: if before.is_empty() { text } else { before },
            cards,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{Line, State};

    fn plan() -> Plan {
        let mut p = Plan::new("a notes app");
        for (id, area, name) in [(1, 1, "Tags"), (2, 1, "Tags"), (3, 2, "Search")] {
            p.lines.insert(
                id,
                Line {
                    id,
                    area,
                    area_name: name.into(),
                    text: format!("line {id}"),
                    assumed: false,
                    state: State::Confirmed,
                    answer: String::new(),
                    unsent: false,
                },
            );
        }
        for (id, line, est) in [("T01", 1, 40), ("T02", 2, 350), ("T03", 3, 30)] {
            p.tickets.push(Ticket {
                id: id.into(),
                title: format!("title {id}"),
                lines: vec![line],
                est_lines: est,
                ..Ticket::default()
            });
        }
        p
    }

    #[test]
    fn an_imported_project_with_built_cards_has_not_started_a_build() {
        let mut p = plan();
        assert!(!p.build_started());
        // Imported: done without a commit, so no build has run.
        p.card_mut("T01").status = Status::Done;
        assert!(!p.build_started());
        p.card_mut("T02").status = Status::InProgress;
        assert!(p.build_started());
        p.card_mut("T02").status = Status::NotStarted;
        p.card_mut("T01").commit = "abc123".into();
        assert!(p.build_started());
    }

    #[test]
    fn the_build_cards_use_the_workspaces_own_copies_of_their_prompts() {
        let tmp = tempfile::tempdir().unwrap();
        crate::init::init(tmp.path()).unwrap();
        let ws = Workspace::at(tmp.path());
        std::fs::write(ws.dir().join("prompts/build-tests.md"), "MY TESTS\n").unwrap();
        std::fs::write(
            ws.dir().join("prompts/build-final.md"),
            "MY FINAL {{checks}}\n",
        )
        .unwrap();
        let mut p = Plan::new("x");
        p.tickets = vec![Ticket {
            id: "T01".into(),
            title: "a".into(),
            acceptance: "it works".into(),
            ..Ticket::default()
        }];
        p.ensure_tests_card(&ws);
        p.ensure_final(&ws);
        assert_eq!(p.tickets[0].spec, "MY TESTS");
        assert!(p.tickets.last().unwrap().spec.starts_with("MY FINAL"));
    }

    #[test]
    fn the_test_setup_card_is_made_once_at_the_front_when_there_is_something_to_test() {
        let mut p = Plan::new("x");
        p.ensure_tests_card(&Workspace::at(std::path::Path::new("/nonexistent")));
        assert!(
            p.tickets.is_empty(),
            "no acceptance lines, no tests to set up"
        );
        p.tickets = vec![Ticket {
            id: "T01".into(),
            title: "a".into(),
            acceptance: "it works".into(),
            ..Ticket::default()
        }];
        p.ensure_tests_card(&Workspace::at(std::path::Path::new("/nonexistent")));
        p.ensure_tests_card(&Workspace::at(std::path::Path::new("/nonexistent")));
        assert_eq!(p.tickets.iter().filter(|t| t.id == TESTS_ID).count(), 1);
        assert_eq!(p.tickets[0].id, TESTS_ID);
        assert!(
            p.tickets[0].spec.contains("prism-check.sh")
                && p.tickets[0].spec.contains("PRISM_TESTS")
        );
        assert_eq!(p.build_order()[0].id, TESTS_ID);
        assert_eq!(p.areas_with_cards(false)[0].name, "Test setup");
    }

    #[test]
    fn cards_group_by_the_area_of_their_lines() {
        let p = plan();
        let a = p.areas_with_cards(false);
        assert_eq!(a.len(), 2);
        assert_eq!(a[0].name, "Tags");
        assert_eq!(a[0].cards, vec!["T01", "T02"]);
        assert_eq!(a[1].cards, vec!["T03"]);
    }

    #[test]
    fn move_up_down_and_do_next_stay_in_the_area() {
        let mut p = plan();
        assert!(!p.can_move("T01", -1));
        assert!(p.can_move("T01", 1));
        assert!(p.move_card("T01", 1));
        assert_eq!(p.areas_with_cards(false)[0].cards, vec!["T02", "T01"]);
        // T03 is in another area: T01 at the end of Tags cannot move down.
        assert!(!p.move_card("T01", 1));
        assert!(p.do_next("T01"));
        assert_eq!(p.areas_with_cards(false)[0].cards, vec!["T01", "T02"]);
        assert_eq!(p.next_card, "T01");
    }

    #[test]
    fn drag_moves_a_card_to_another_area_and_only_when_not_started() {
        let mut p = plan();
        assert!(p.move_to("T01", 2, Some("T03")));
        let a = p.areas_with_cards(false);
        assert_eq!(a[0].cards, vec!["T02"]);
        assert_eq!(a[1].cards, vec!["T01", "T03"]);
        // Dragged back, the override goes away.
        assert!(p.move_to("T01", 1, None));
        assert_eq!(p.card("T01").area, None);
        p.card_mut("T01").status = Status::InProgress;
        assert!(!p.move_to("T01", 2, None));
        assert!(!p.move_card("T01", 1));
        assert!(!p.can_move("T01", 1));
    }

    #[test]
    fn edit_and_move_work_on_every_card_that_is_not_running() {
        let started = |p: &mut Plan, s: Status| {
            p.card_mut("T01").status = s;
            p.card_mut("T01").reason = "red".into();
            p.card_mut("T01").commit = "abc".into();
        };
        // Not started, failed, done: edit works and the status stays.
        for s in [Status::NotStarted, Status::NeedsAttention, Status::Done] {
            let mut p = plan();
            started(&mut p, s);
            p.edit_card("T01", "New", "a", "b").unwrap();
            assert_eq!(p.tickets[0].title, "New");
            assert_eq!(p.card("T01").status, s);
        }
        // Running: edit and every move are refused with the plain reason.
        let mut p = plan();
        started(&mut p, Status::InProgress);
        let e = p.edit_card("T01", "x", "y", "z").unwrap_err().to_string();
        assert_eq!(e, "This card is running. Stop it first to edit or move it.");
        assert!(!p.move_card("T01", 1) && !p.move_to("T01", 2, None) && !p.can_move("T01", 1));
        assert_eq!(p.tickets[0].title, "title T01");
        // Failed or done: a move puts the card back to To do, like one never started.
        for s in [Status::NeedsAttention, Status::Done] {
            let mut p = plan();
            started(&mut p, s);
            p.mark_done(FINAL_ID);
            assert!(p.move_card("T01", 1));
            let c = p.card("T01");
            assert_eq!(c.status, Status::NotStarted);
            assert!(c.reason.is_empty() && c.commit.is_empty() && c.evidence.is_empty());
            assert_eq!(p.card(FINAL_ID).status, Status::NotStarted);
            started(&mut p, s);
            assert!(p.move_to("T01", 2, None));
            assert_eq!(p.card("T01").status, Status::NotStarted);
            assert_eq!(p.card("T01").area, Some(2));
        }
    }

    #[test]
    fn edit_only_while_not_started_comments_queue() {
        let mut p = plan();
        p.edit_card("T01", "New title", "see it", "spec").unwrap();
        assert_eq!(p.tickets[0].title, "New title");
        p.mark_done("T01");
        assert!(p.edit_unstarted("T01", "x", "y", "z").is_err());
        p.comment("T01", "  also on mobile ");
        p.comment("T01", "   ");
        assert_eq!(p.queued("T01"), 1);
        assert_eq!(p.roll_in_comments().len(), 1);
        assert_eq!(p.queued("T01"), 0);
    }

    #[test]
    fn archive_reopen_hold_drop_and_the_build_list() {
        let mut p = plan();
        assert!(!p.archive("T01", true), "only done cards are archived");
        p.mark_done("T01");
        assert!(p.archive("T01", true));
        assert_eq!(p.areas_with_cards(false)[0].cards, vec!["T02"]);
        assert_eq!(p.areas_with_cards(true)[0].cards.len(), 2);
        assert!(p.reopen("T01", "the tag has no colour"));
        assert!(!p.card("T01").archived);
        assert_eq!(p.card("T01").status, Status::NotStarted);
        assert!(p.tickets[0].title.starts_with("Fix: "));
        assert!(!p.reopen("T02", "not done yet"));
        p.hold("T02", true);
        p.drop_card("T03");
        let b: Vec<String> = p.build_tickets().into_iter().map(|t| t.id).collect();
        assert_eq!(b, vec!["T01"]);
        assert_eq!(p.archive_area(2), 0);
    }

    #[test]
    fn add_and_split_number_the_new_cards() {
        let mut p = plan();
        let ids = p.add_cards(
            2,
            vec![Ticket {
                title: "Saved searches".into(),
                ..Ticket::default()
            }],
        );
        assert_eq!(ids, vec!["T04"]);
        assert_eq!(p.areas_with_cards(false)[1].cards, vec!["T03", "T04"]);
        let ids = p.split(
            "T02",
            vec![
                Ticket {
                    title: "a".into(),
                    lines: vec![2],
                    ..Ticket::default()
                },
                Ticket {
                    title: "b".into(),
                    lines: vec![2],
                    ..Ticket::default()
                },
            ],
        );
        assert_eq!(ids, vec!["T05", "T06"]);
        assert_eq!(
            p.areas_with_cards(false)[0].cards,
            vec!["T01", "T05", "T06"]
        );
        assert!(p.ticket("T02").is_none());
    }

    #[test]
    fn an_area_is_done_when_its_live_cards_are() {
        let mut p = plan();
        assert!(!p.area_done(2));
        p.mark_done("T03");
        assert!(p.area_done(2));
        p.mark_done("T01");
        assert!(!p.area_done(1));
        p.drop_card("T02");
        assert!(p.area_done(1));
    }
}
