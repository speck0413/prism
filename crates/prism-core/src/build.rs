//! Building a finished plan: the cards run one at a time, in list order, each as an ordinary
//! Prism run (the run's own small-to-bigger route, its own check), and each green card is one
//! commit on a branch of the person's project. The state of every card is kept in the plan file,
//! so a build that was stopped, or a Prism that was closed, carries on from the first card that
//! is not green.
//!
//! What a card run does (the model, the check, the git commands) sits behind `Runner`; the
//! `ScriptRunner` of this file stands in for it in tests.

use crate::cards::{Aside, Status, FINAL_ID, TESTS_ID};
use crate::plan::{Plan, Ticket};
use crate::runstate::RunLock;
use crate::workspace::Workspace;
use anyhow::{anyhow, bail, Context, Result};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

static LOCK: Mutex<()> = Mutex::new(());

/// Held while the plan file is read, changed and saved, by the build and by the window, so
/// neither loses what the other did.
pub fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the person asked of a running build.
#[derive(Debug, Default)]
pub struct Ctl(AtomicU8, std::sync::atomic::AtomicBool);

impl Ctl {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }
    /// A control that never stops processes (tests that run beside others).
    pub fn quiet() -> Arc<Self> {
        let c = Self::default();
        c.1.store(true, Ordering::SeqCst);
        Arc::new(c)
    }
    /// Finish the card that runs, then stop.
    pub fn stop_after_card(&self) {
        let _ = self
            .0
            .compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst);
    }
    /// Stop the run that is going now; its card goes back to waiting.
    pub fn stop_now(&self) {
        self.0.store(2, Ordering::SeqCst);
        if !self.1.load(Ordering::SeqCst) {
            crate::stop::kill_tracked();
        }
    }
    fn level(&self) -> u8 {
        self.0.load(Ordering::SeqCst)
    }
    pub fn stopping(&self) -> bool {
        self.level() > 0
    }
}

/// How a card's run ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// The check passed; what it showed.
    Green(String),
    /// Still failing after the route; why, in plain words.
    Red(String),
    /// Red, with Prism's plain line and, behind it, the agent's or the check's own words.
    RedBecause { why: String, detail: String },
    /// A gate file changed since the build started (or since the last card): the card turns red
    /// with why, and the build stops; Retry (or building again) approves the files as they are.
    GatesChanged(String),
}

/// A commit of a green card.
#[derive(Debug, Clone, PartialEq)]
pub struct Commit {
    pub hash: String,
    pub stat: String,
}

/// What reading the comments at a break changed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RollIn {
    pub note: String,
    /// Cards with new words (id, title, acceptance, spec).
    pub edits: Vec<Ticket>,
}

pub trait Runner: Send {
    /// Get the project ready: the plan's branch, a clean start.
    fn prepare(&mut self, branch: &str) -> Result<()>;
    /// Run one card to its end.
    fn run(&mut self, card: &Ticket, ctl: &Ctl, run_lock: &RunLock) -> Result<Verdict>;
    /// Lines changed since the last commit.
    fn changed_lines(&mut self) -> Result<u64>;
    /// Commit what the card changed.
    fn commit(&mut self, card: &Ticket) -> Result<Commit>;
    /// Throw away what the card changed.
    fn discard(&mut self) -> Result<()>;
    /// Cut a card that came out too big into pieces (none: it stays one).
    fn split(&mut self, plan: &mut Plan, id: &str) -> Result<Vec<Ticket>>;
    /// Read the comments and say which cards that have not started change.
    fn roll_in(&mut self, plan: &mut Plan, said: &str) -> Result<RollIn>;
    /// What the card run that just ended cost, in dollars.
    fn last_cost(&mut self) -> f64 {
        0.0
    }
    /// Refuse ([`crate::gitguard::Uncommitted`]) while the project has changes nobody
    /// committed: the person's, which a card must never undo or commit as its own.
    fn require_clean(&mut self) -> Result<()> {
        Ok(())
    }
}

/// How a build ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// Every card is green.
    Finished,
    /// The person stopped it.
    Stopped,
    /// Cards are red and need the person.
    NeedsYou,
}

/// Change the saved plan under the lock.
pub fn edit<R>(ws: &Workspace, id: &str, f: impl FnOnce(&mut Plan) -> R) -> Result<R> {
    let _g = lock();
    let mut p = Plan::load(ws, id).ok_or_else(|| anyhow!("The plan is gone."))?;
    let r = f(&mut p);
    p.save(ws)?;
    p.write_outputs(ws)?;
    Ok(r)
}

fn slug(p: &Plan) -> String {
    let words: Vec<String> = p
        .idea
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(4)
        .map(str::to_lowercase)
        .collect();
    if words.is_empty() {
        p.id.clone()
    } else {
        words.join("-")
    }
}

/// The branch the build commits to.
pub fn branch_name(p: &Plan) -> String {
    format!("prism/plan-{}-{}", slug(p), p.id)
}

enum Pick {
    Card(Ticket),
    Nothing,
}

/// The next card to run; cards that wait on a red card turn red. Under the lock, on `p`.
fn pick(p: &mut Plan) -> Pick {
    let order = p.build_order();
    let ids: Vec<String> = order.iter().map(|t| t.id.clone()).collect();
    let mut pending = false;
    for t in &order {
        if p.card(&t.id).status != Status::NotStarted {
            continue;
        }
        // The last card needs every other card.
        let mut deps: Vec<String> = if t.id == FINAL_ID {
            ids.iter().filter(|i| *i != FINAL_ID).cloned().collect()
        } else {
            t.depends
                .iter()
                .filter(|d| p.ticket(d).is_some() && !p.card(d).dropped)
                .cloned()
                .collect()
        };
        // Nothing is built before the tests are set up.
        if t.id != TESTS_ID
            && ids.iter().any(|i| i == TESTS_ID)
            && !deps.iter().any(|d| d == TESTS_ID)
        {
            deps.insert(0, TESTS_ID.to_string());
        }
        let red = deps
            .iter()
            .find(|d| p.card(d).status == Status::NeedsAttention);
        if let Some(d) = red {
            let d = d.clone();
            let what = p.ticket(&d).map(|x| x.title.clone()).unwrap_or_default();
            let why =
                crate::templates::message(None, "build_waiting", &[("id", &d), ("title", &what)]);
            p.fail_card(&t.id, &why, &d);
            continue;
        }
        if deps.iter().all(|d| p.card(d).status == Status::Done) {
            return Pick::Card(t.clone());
        }
        pending = true;
    }
    if pending {
        // Waiting on cards that can never start (a loop, or a card that is held).
        for t in &order {
            if p.card(&t.id).status != Status::NotStarted {
                continue;
            }
            let dep = t
                .depends
                .iter()
                .find(|d| {
                    p.ticket(d).is_some() && !p.card(d).dropped && p.card(d).status != Status::Done
                })
                .cloned()
                .or_else(|| {
                    (t.id == FINAL_ID)
                        .then(|| {
                            ids.iter()
                                .find(|i| p.card(i).status != Status::Done)
                                .cloned()
                        })
                        .flatten()
                });
            if let Some(d) = dep {
                p.fail_card(&t.id, &format!("Waiting on {d}, which cannot start."), &d);
            }
        }
    }
    Pick::Nothing
}

/// Build the plan `plan_id` to its end, or until stopped. Card states are saved as they change.
pub fn build(
    ws: &Workspace,
    plan_id: &str,
    r: &mut dyn Runner,
    ctl: &Ctl,
    split_over: u64,
) -> Result<End> {
    let end = build_cards(ws, plan_id, r, ctl, split_over);
    // The person's phone hears how it ended (Settings > Notifications).
    #[cfg(feature = "web")]
    crate::push::build_ended(ws, plan_id, &end);
    end
}

// The workspace run lock alone cannot tell a board which plan is building.
fn plan_lock(ws: &Workspace, id: &str) -> std::path::PathBuf {
    Plan::path(ws, id).with_file_name("build.lock")
}

fn take_plan_lock(ws: &Workspace, plan_id: &str) -> Result<crate::detached::ScopedLock> {
    crate::detached::lock(&plan_lock(ws, plan_id), std::time::Duration::ZERO)?
        .map(crate::detached::ScopedLock)
        .ok_or_else(|| anyhow!(crate::templates::message(Some(ws), "run_busy", &[])))
}

pub fn running(ws: &Workspace, id: &str) -> bool {
    std::fs::File::open(plan_lock(ws, id)).is_ok_and(|file| {
        matches!(
            file.try_lock_shared(),
            Err(std::fs::TryLockError::WouldBlock)
        )
    })
}

/// Setup and FINAL share this snapshot for the lifetime of the workspace run lock.
/// Finishing a different plan can replace the public export at any time.
pub(crate) const BUILD_SPEC: &str = ".prism/runs/build-spec.md";

fn build_cards(
    ws: &Workspace,
    plan_id: &str,
    r: &mut dyn Runner,
    ctl: &Ctl,
    split_over: u64,
) -> Result<End> {
    // Checkout, staging and discard all use this worktree, including between cards.
    let run_lock = RunLock::take(ws)?;
    let _plan_lock = take_plan_lock(ws, plan_id)?;
    crate::runstate::clear_step(ws);
    let (spec, branch) = {
        let _g = lock();
        let mut p = Plan::load(ws, plan_id).ok_or_else(|| anyhow!("The plan is gone."))?;
        p.recover();
        p.ensure_tests_card(ws);
        p.ensure_final(ws);
        if p.build_branch.is_empty() {
            p.build_branch = branch_name(&p);
        }
        p.save(ws)?;
        p.write_outputs(ws)?;
        (crate::plan::spec_markdown(&p), p.build_branch)
    };
    r.prepare(&branch)?;
    // Write after checkout. Replace the old snapshot without following a file link.
    let snapshot = ws.root.join(BUILD_SPEC);
    std::fs::create_dir_all(ws.runs_dir())?;
    match std::fs::remove_file(&snapshot) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    std::io::Write::write_all(&mut std::fs::File::create_new(&snapshot)?, spec.as_bytes())?;
    loop {
        if ctl.stopping() {
            return Ok(End::Stopped);
        }
        // Between cards: comments the person left are read now.
        let queued = {
            let _g = lock();
            let p = Plan::load(ws, plan_id).context("The plan is gone.")?;
            p.comments.iter().any(|c| !c.rolled_in)
        };
        if queued {
            roll_in(ws, plan_id, r)?;
        }
        // Nothing runs on changes nobody committed (the person edited between cards, or kept
        // an edit made while a card ran): the build stops and asks them to commit first.
        r.require_clean()?;
        let mut seen = 0;
        let next = edit(ws, plan_id, |p| {
            seen = p.reopens;
            p.ensure_tests_card(ws);
            p.ensure_final(ws);
            match pick(p) {
                Pick::Card(mut t) => {
                    if t.id == TESTS_ID {
                        // The setup template is also stored on already saved cards.
                        t.spec = t.spec.replace("plan/spec.md", BUILD_SPEC);
                    }
                    let c = p.cards.entry(t.id.clone()).or_default();
                    c.status = Status::InProgress;
                    c.reason.clear();
                    c.waiting_on.clear();
                    if p.next_card == t.id {
                        p.next_card.clear();
                    }
                    Some(t)
                }
                Pick::Nothing => None,
            }
        })?;
        let Some(t) = next else {
            let p = Plan::load(ws, plan_id).context("The plan is gone.")?;
            let red = p
                .build_order()
                .iter()
                .any(|t| p.card(&t.id).status == Status::NeedsAttention);
            return Ok(if red { End::NeedsYou } else { End::Finished });
        };
        let id = t.id.clone();
        let verdict = r.run(&t, ctl, &run_lock);
        let spent = r.last_cost();
        if spent > 0.0 {
            edit(ws, plan_id, |p| p.build_cost += spent)?;
        }
        if ctl.level() >= 2 {
            let _ = r.discard();
            edit(ws, plan_id, |p| {
                p.cards.entry(id.clone()).or_default().status = Status::NotStarted
            })?;
            return Ok(End::Stopped);
        }
        match verdict {
            Err(e) => finish_red(
                ws,
                plan_id,
                r,
                &id,
                &crate::templates::message(None, "build_red_stopped", &[]),
                &format!("{e:#}"),
            )?,
            Ok(Verdict::Red(why)) => finish_red(ws, plan_id, r, &id, &why, "")?,
            Ok(Verdict::RedBecause { why, detail }) => {
                finish_red(ws, plan_id, r, &id, &why, &detail)?
            }
            // Changed gate files stop every card, not just this one: nothing more runs on them.
            Ok(Verdict::GatesChanged(why)) => {
                finish_red(ws, plan_id, r, &id, &why, "")?;
                return Ok(End::NeedsYou);
            }
            Ok(Verdict::Green(evidence)) => {
                let lines = r.changed_lines().unwrap_or(0);
                let piece = Plan::load(ws, plan_id).is_some_and(|p| p.card(&id).piece);
                if lines > split_over && !piece && id != FINAL_ID {
                    if let Some(()) = try_split(ws, plan_id, r, &id)? {
                        continue;
                    }
                }
                match r.commit(&t) {
                    Ok(c) => {
                        edit(ws, plan_id, |p| {
                            let k = p.cards.entry(id.clone()).or_default();
                            if id == FINAL_ID && p.reopens != seen {
                                // A card was reopened while FINAL ran: it checked the old cards.
                                k.status = Status::NotStarted;
                                return;
                            }
                            k.status = Status::Done;
                            k.commit = c.hash.clone();
                            k.evidence = evidence.clone();
                            k.detail = c.stat.clone();
                            k.reason.clear();
                        })?;
                    }
                    Err(e) => finish_red(
                        ws,
                        plan_id,
                        r,
                        &id,
                        &crate::templates::message(None, "build_commit_failed", &[]),
                        &format!("{e:#}"),
                    )?,
                }
            }
        }
    }
}

fn finish_red(
    ws: &Workspace,
    plan_id: &str,
    r: &mut dyn Runner,
    id: &str,
    why: &str,
    detail: &str,
) -> Result<()> {
    let _ = r.discard();
    edit(ws, plan_id, |p| p.fail_card_because(id, why, detail))
}

/// The card's change is too big: have it cut into pieces and throw this try away. `Some`: it
/// was split (the pieces run next).
fn try_split(ws: &Workspace, plan_id: &str, r: &mut dyn Runner, id: &str) -> Result<Option<()>> {
    let mut snapshot = {
        let _g = lock();
        Plan::load(ws, plan_id).context("The plan is gone.")?
    };
    let before = snapshot.cost;
    let pieces = r.split(&mut snapshot, id).unwrap_or_default();
    let spent = snapshot.cost - before;
    if pieces.len() < 2 {
        return Ok(None);
    }
    r.discard()?;
    edit(ws, plan_id, |p| {
        p.cost += spent;
        if let Some(c) = p.cards.get_mut(id) {
            c.status = Status::NotStarted;
        }
        p.split(id, pieces);
        p.ensure_final(ws);
    })?;
    Ok(Some(()))
}

fn roll_in(ws: &Workspace, plan_id: &str, r: &mut dyn Runner) -> Result<()> {
    let (mut snapshot, said) = {
        let _g = lock();
        let mut p = Plan::load(ws, plan_id).context("The plan is gone.")?;
        let cs = p.roll_in_comments();
        let said = cs
            .iter()
            .map(|c| format!("{}: {}", c.target, c.text))
            .collect::<Vec<_>>()
            .join("\n");
        p.save(ws)?;
        (p, said)
    };
    let before = snapshot.cost;
    let out = r.roll_in(&mut snapshot, &said);
    let spent = snapshot.cost - before;
    edit(ws, plan_id, |p| {
        p.cost += spent;
        match out {
            Ok(o) => {
                let mut changed = Vec::new();
                for e in &o.edits {
                    if p.edit_unstarted(&e.id, &e.title, &e.acceptance, &e.spec)
                        .is_ok()
                    {
                        changed.push(e.id.clone());
                    }
                }
                p.ensure_final(ws);
                p.build_note = if changed.is_empty() {
                    if o.note.trim().is_empty() {
                        crate::templates::message(None, "build_comments_none", &[])
                    } else {
                        o.note.trim().to_string()
                    }
                } else {
                    crate::templates::message(
                        None,
                        "build_comments_changed",
                        &[("ids", &changed.join(", ")), ("note", o.note.trim())],
                    )
                };
            }
            Err(e) => {
                p.build_note = crate::templates::message(
                    None,
                    "build_comments_error",
                    &[("why", &format!("{e:#}"))],
                )
            }
        }
    })
}

// ---- the real runner --------------------------------------------------------------------

/// The words of a card's run: what to build, and how a tester looks at it.
pub fn card_request(ws: &Workspace, t: &Ticket) -> String {
    crate::templates::text(
        Some(ws),
        "build-card",
        &[
            ("title", t.title.trim()),
            ("spec", t.spec.trim()),
            ("acceptance", t.acceptance.trim()),
            // The line that asks for a test is for the cards that build something.
            (
                "card",
                if t.id == FINAL_ID || t.id == TESTS_ID {
                    ""
                } else {
                    t.id.as_str()
                },
            ),
        ],
    )
    .trim()
    .to_string()
}

/// The setup card that cannot get the project's tests to run is not a failed card: it asks the
/// person the one thing only they know. Any other card keeps its red as it was.
fn ask_how_tests_run(tests: crate::run::Tests, red: Verdict) -> Verdict {
    if tests != crate::run::Tests::Setup {
        return red;
    }
    let detail = match red {
        Verdict::Green(s) => return Verdict::Green(s),
        Verdict::GatesChanged(s) => return Verdict::GatesChanged(s),
        Verdict::Red(s) => s,
        Verdict::RedBecause { why, detail } => format!("{why}\n{detail}").trim().to_string(),
    };
    Verdict::RedBecause {
        why: crate::templates::message(None, "build_ask_test_command", &[]),
        detail,
    }
}

pub struct RealRunner {
    ws: Workspace,
    setup: crate::setup::Setup,
    cost: f64,
    base: String,
    /// The card that runs: its start and the times Prism was writing.
    watch: Option<crate::gitguard::Watch>,
}

impl RealRunner {
    pub fn new(ws: &Workspace) -> Result<Self> {
        Ok(Self {
            ws: ws.clone(),
            setup: crate::setup::Setup::load(ws)?,
            base: String::new(),
            cost: 0.0,
            watch: None,
        })
    }

    fn git(&self, args: &[&str]) -> Result<String> {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&self.ws.root)
            .output()
            .context("git could not be started")?;
        if !out.status.success() {
            bail!(
                "git {}: {}",
                args.first().unwrap_or(&""),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    }

    fn ok(&self, args: &[&str]) -> bool {
        self.git(args).is_ok()
    }

    fn build_base(&self, branch: &str) -> Result<String> {
        let base = self
            .git(&[
                "rev-parse",
                "--verify",
                &format!("refs/prism/bases/{branch}^{{commit}}"),
            ])
            .with_context(|| crate::templates::message(None, "build_missing_base", &[]))?;
        Ok(base.trim().to_string())
    }

    fn commit_all(&self, msg: &str) -> Result<()> {
        let mut a: Vec<String> = Vec::new();
        for (k, v) in [("user.name", "Prism"), ("user.email", "prism@localhost")] {
            if self
                .git(&["config", k])
                .map_or(true, |s| s.trim().is_empty())
            {
                a.push("-c".into());
                a.push(format!("{k}={v}"));
            }
        }
        a.push("commit".into());
        if !self.ok(&["rev-parse", "--verify", "HEAD"]) {
            a.push("--allow-empty".into());
        }
        a.extend(["-q", "-m", msg].map(String::from));
        let a: Vec<&str> = a.iter().map(String::as_str).collect();
        self.git(&a).map(|_| ())
    }
}

impl Runner for RealRunner {
    fn prepare(&mut self, branch: &str) -> Result<()> {
        if !self.ok(&["rev-parse", "--git-dir"]) {
            // A folder that holds repos of its own is never wrapped in a new one.
            let inner = crate::gitguard::inner_repos(&self.ws.root);
            if !inner.is_empty() {
                let names: Vec<String> = inner
                    .iter()
                    .filter_map(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .collect();
                bail!(
                    "{}",
                    crate::templates::message(
                        None,
                        "build_umbrella",
                        &[("repos", &names.join(", "))]
                    )
                );
            }
            self.git(&["init", "-q"])?;
        }
        // Checkout, staging and discard affect the whole repository, even from a subfolder.
        if !self.git(&["rev-parse", "--show-prefix"])?.trim().is_empty() {
            bail!(
                "{}",
                crate::templates::message(None, "build_subfolder", &[])
            );
        }
        // The person's edits are committed by them, before anything is switched or run.
        crate::gitguard::require_clean(&self.ws.root)?;
        let saved = format!("refs/prism/bases/{branch}");
        let existing = self.ok(&[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ]);
        if existing {
            self.base = self.build_base(branch)?;
            self.git(&["checkout", "-q", branch])?;
        } else {
            let current = self
                .git(&["symbolic-ref", "--quiet", "--short", "HEAD"])
                .unwrap_or_default();
            if current.starts_with("prism/plan-") {
                // A sibling plan starts with the person's snapshot, before any card ran.
                let base = self.build_base(current.trim())?;
                self.git(&["checkout", "-q", "-b", branch, &base])?;
            } else {
                self.git(&["checkout", "-q", "-b", branch])?;
            }
        }
        // A new repository gets an empty first commit to branch from; nothing is staged (the
        // tree is clean), so nothing of the person's goes in.
        if !self.ok(&["rev-parse", "--verify", "HEAD"]) {
            self.commit_all("Before the plan build")?;
        }
        if !existing {
            self.base = self.git(&["rev-parse", "HEAD"])?.trim().to_string();
            self.git(&["update-ref", &saved, &self.base])?;
        }
        Ok(())
    }

    fn run(&mut self, card: &Ticket, ctl: &Ctl, run_lock: &RunLock) -> Result<Verdict> {
        use crate::run::{self, Choice, Opts, Outcome, Tests};
        // The first card sets the check up, so what the project says now is read afresh; the gate
        // files are still judged against the build's snapshot, so a change one card (or anything
        // between cards) made is not taken as approved by the next.
        let gates = self.setup.gates.clone();
        self.setup = crate::setup::Setup::load(&self.ws)?;
        self.setup.gates = gates;
        let tests = match card.id.as_str() {
            TESTS_ID => Tests::Setup,
            FINAL_ID => Tests::Final,
            _ => Tests::Card,
        };
        // A card may change only its own test file (named for its id, T00 makes them) and add new
        // ones; the setup card writes the tests, the final card touches none.
        let own = if tests == Tests::Card {
            card.id.clone()
        } else {
            String::new()
        };
        let mut opts = Opts {
            request: card_request(&self.ws, card),
            tests,
            own: own.clone(),
            base: self.base.clone(),
            ..Opts::default()
        };
        let mut log = |_: &str| {};
        self.cost = 0.0;
        self.watch = Some(crate::gitguard::Watch::start(&self.ws.root)?);
        for _ in 0..4 {
            let out = run::run_under_lock(&self.ws, &self.setup, &opts, &mut log, run_lock)?;
            // The run checked the gate files up to its end; what is there now (with Prism's own
            // write of the check command) is the snapshot for the rest of the build.
            if !matches!(out, Outcome::GatesChanged { .. }) {
                self.setup.gates = crate::trust::Gates::take(&self.ws);
            }
            // The run's own total so far (a size-up carries on from it).
            if let Some(s) = crate::runstate::RunState::load(&self.ws, 0, "run") {
                self.cost = s.spent_usd;
            }
            if ctl.level() >= 2 {
                return Ok(Verdict::Red("Stopped.".into()));
            }
            let say = |k: &str| crate::templates::message(None, k, &[]);
            match out {
                Outcome::Done => {
                    let spent = crate::runstate::RunState::load(&self.ws, 0, "run")
                        .map_or(0.0, |s| s.spent_usd);
                    crate::runstate::RunState::clear(&self.ws);
                    let ran = run::read_report(&self.ws).map_or(0, |r| r.ran);
                    let what = match ran {
                        0 => crate::templates::message(None, "build_no_check", &[]),
                        1 => say("build_green_one_test"),
                        n => crate::templates::message(
                            None,
                            "build_green_tests",
                            &[("n", &n.to_string())],
                        ),
                    };
                    return Ok(Verdict::Green(format!("{what} (run cost ${spent:.2})")));
                }
                Outcome::GatesChanged { why } => return Ok(Verdict::GatesChanged(why)),
                Outcome::Left => return Ok(Verdict::Red("The run was left.".into())),
                Outcome::NothingChanged { .. } => {
                    return Ok(Verdict::Red(say("run_nothing_changed")));
                }
                Outcome::NoTests { why } | Outcome::Install { why } => {
                    return Ok(ask_how_tests_run(tests, Verdict::Red(why)));
                }
                Outcome::NeedsYou { why } => {
                    return Ok(ask_how_tests_run(
                        tests,
                        Verdict::RedBecause {
                            why: say("build_red_stopped"),
                            detail: why,
                        },
                    ));
                }
                Outcome::Choose(rec) => {
                    if rec.options.iter().any(|o| o.id == "size-up") {
                        opts = Opts {
                            choice: Some(Choice::SizeUp),
                            tests,
                            own: own.clone(),
                            base: self.base.clone(),
                            ..Opts::default()
                        };
                    } else {
                        return Ok(ask_how_tests_run(
                            tests,
                            Verdict::RedBecause {
                                why: say("build_red_check"),
                                detail: format!("{}\n{}", rec.why, rec.tail).trim().to_string(),
                            },
                        ));
                    }
                }
            }
        }
        Ok(Verdict::RedBecause {
            why: crate::templates::message(None, "build_red_check", &[]),
            detail: String::new(),
        })
    }

    fn changed_lines(&mut self) -> Result<u64> {
        match &self.watch {
            Some(w) => w.changed_lines(),
            None => Ok(0),
        }
    }

    fn commit(&mut self, card: &Ticket) -> Result<Commit> {
        // Only what Prism changed during the card; an edit of the person's stays out (and
        // uncommitted, so the build asks them before the next card).
        let files = match self.watch.take() {
            Some(w) => w.stage()?,
            None => Vec::new(),
        };
        if files.is_empty() {
            let hash = self
                .git(&["rev-parse", "--short", "HEAD"])
                .unwrap_or_default()
                .trim()
                .to_string();
            return Ok(Commit {
                hash,
                stat: "No change was needed.".into(),
            });
        }
        crate::gitguard::commit_paths(
            &self.ws.root,
            &files,
            &format!("{} {}", card.id, card.title.trim()),
        )?;
        let hash = self
            .git(&["rev-parse", "--short", "HEAD"])?
            .trim()
            .to_string();
        let stat = self.git(&["show", "--stat", "--format=", "HEAD"])?;
        let lines: Vec<&str> = stat.lines().collect();
        let stat = lines[lines.len().saturating_sub(12)..].join("\n");
        Ok(Commit {
            hash,
            stat: stat.trim().to_string(),
        })
    }

    fn last_cost(&mut self) -> f64 {
        std::mem::take(&mut self.cost)
    }

    fn discard(&mut self) -> Result<()> {
        crate::runstate::RunState::clear(&self.ws);
        // Only Prism's own changes since the card started; the person's stay as they are.
        if let Some(w) = self.watch.take() {
            w.discard()?;
        }
        Ok(())
    }

    fn require_clean(&mut self) -> Result<()> {
        crate::gitguard::require_clean(&self.ws.root)
    }

    fn split(&mut self, plan: &mut Plan, id: &str) -> Result<Vec<Ticket>> {
        Ok(plan
            .card_turn(&self.ws, Aside::Split, Some(id), 0, "Split this card.")?
            .cards)
    }

    fn roll_in(&mut self, plan: &mut Plan, said: &str) -> Result<RollIn> {
        let p = plan.card_turn(&self.ws, Aside::Update, None, 0, said)?;
        Ok(RollIn {
            note: p.text,
            edits: p.cards,
        })
    }
}

// ---- how the window gets its runner -----------------------------------------------------

type Factory = Arc<dyn Fn(&Workspace) -> Result<Box<dyn Runner>> + Send + Sync>;
static FACTORY: Mutex<Option<Factory>> = Mutex::new(None);

/// Tests give the window a runner of their own; `None` goes back to the real one.
pub fn set_runner_factory(f: Option<Factory>) {
    *FACTORY.lock().unwrap_or_else(|e| e.into_inner()) = f;
}

pub fn make_runner(ws: &Workspace) -> Result<Box<dyn Runner>> {
    let f = FACTORY.lock().unwrap_or_else(|e| e.into_inner()).clone();
    match f {
        Some(f) => f(ws),
        None => Ok(Box::new(RealRunner::new(ws)?)),
    }
}

// ---- a runner for tests -----------------------------------------------------------------

pub type RunHook = Box<dyn FnMut(&Ticket) + Send>;

/// Green for every card unless it is told otherwise; records what it was asked to do.
#[derive(Default)]
pub struct ScriptRunner {
    /// Card id -> verdicts, one per run (the last one repeats); a card not in the map is green.
    pub verdicts: BTreeMap<String, Vec<Verdict>>,
    /// Card id -> changed lines of its work.
    pub lines: BTreeMap<String, u64>,
    /// What a split of a card gives.
    pub pieces: BTreeMap<String, Vec<Ticket>>,
    /// What a roll-in gives.
    pub roll: Option<RollIn>,
    /// A pause in each card's run, in milliseconds.
    pub delay_ms: u64,
    /// What happened, in order: `run T01`, `commit T01`, `discard`, `split T02`, `roll-in`.
    pub log: Vec<String>,
    /// What every card run costs.
    pub cost_per_run: f64,
    /// Called at the start of every run (a test's hook to act while a card runs).
    pub on_run: Option<RunHook>,
    n: u32,
    current: String,
}

impl Runner for ScriptRunner {
    fn last_cost(&mut self) -> f64 {
        self.cost_per_run
    }

    fn prepare(&mut self, branch: &str) -> Result<()> {
        self.log.push(format!("prepare {branch}"));
        Ok(())
    }
    fn run(&mut self, card: &Ticket, _ctl: &Ctl, _run_lock: &RunLock) -> Result<Verdict> {
        self.log.push(format!("run {}", card.id));
        self.current = card.id.clone();
        if let Some(f) = self.on_run.as_mut() {
            f(card);
        }
        if self.delay_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(self.delay_ms));
        }
        let n = self
            .log
            .iter()
            .filter(|l| **l == format!("run {}", card.id))
            .count();
        Ok(match self.verdicts.get(&card.id) {
            Some(v) if !v.is_empty() => v[(n - 1).min(v.len() - 1)].clone(),
            _ => Verdict::Green("The check passed.".into()),
        })
    }
    fn changed_lines(&mut self) -> Result<u64> {
        Ok(self.lines.get(&self.current).copied().unwrap_or(10))
    }
    fn commit(&mut self, card: &Ticket) -> Result<Commit> {
        self.n += 1;
        self.log.push(format!("commit {}", card.id));
        Ok(Commit {
            hash: format!("c{:06}", self.n),
            stat: "1 file changed, 10 insertions(+)".into(),
        })
    }
    fn discard(&mut self) -> Result<()> {
        self.log.push("discard".into());
        Ok(())
    }
    fn split(&mut self, _plan: &mut Plan, id: &str) -> Result<Vec<Ticket>> {
        self.log.push(format!("split {id}"));
        Ok(self.pieces.get(id).cloned().unwrap_or_default())
    }
    fn roll_in(&mut self, _plan: &mut Plan, _said: &str) -> Result<RollIn> {
        self.log.push("roll-in".into());
        Ok(self.roll.clone().unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cards::Card;

    fn tk(id: &str, deps: &[&str]) -> Ticket {
        Ticket {
            id: id.into(),
            title: format!("title {id}"),
            acceptance: format!("see {id}"),
            spec: format!("spec {id}"),
            depends: deps.iter().map(|s| s.to_string()).collect(),
            ..Ticket::default()
        }
    }

    fn setup(tickets: Vec<Ticket>) -> (tempfile::TempDir, Workspace, String) {
        let d =
            tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let ws = Workspace::at(d.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        let mut p = Plan::new("a notes app");
        p.tickets = tickets;
        p.save(&ws).unwrap();
        let id = p.id.clone();
        (d, ws, id)
    }

    fn status(ws: &Workspace, id: &str, c: &str) -> Status {
        Plan::load(ws, id).unwrap().card(c).status
    }

    fn runs(r: &ScriptRunner) -> Vec<&str> {
        r.log
            .iter()
            .filter(|l| l.starts_with("run ") && **l != "run T00")
            .map(|l| &l[4..])
            .collect()
    }

    // ---- the person's edits: a real git project, Prism's writes made as an agent would ----

    fn git_in(r: &std::path::Path, a: &[&str]) -> String {
        let o = std::process::Command::new("git")
            .args(a)
            .current_dir(r)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "{a:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    /// A committed project with a finished plan of one card.
    fn project() -> (tempfile::TempDir, Workspace, String) {
        let d =
            tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let r = d.path();
        git_in(r, &["init", "-q", "-b", "main"]);
        git_in(r, &["config", "user.name", "Person"]);
        git_in(r, &["config", "user.email", "person@example.com"]);
        std::fs::write(r.join("a.txt"), "one\n").unwrap();
        std::fs::write(r.join("b.txt"), "two\n").unwrap();
        git_in(r, &["add", "-A"]);
        git_in(r, &["commit", "-q", "-m", "start"]);
        crate::init::init(r).unwrap();
        let ws = Workspace::at(r);
        let mut p = Plan::new("a notes app");
        p.tickets = vec![tk("T01", &[])];
        p.save(&ws).unwrap();
        let id = p.id.clone();
        (d, ws, id)
    }

    /// The real runner's git side; each card's "agent" writes `src/<card>.txt` inside a tool
    /// call, and the person may save a file in between.
    struct Agent {
        real: RealRunner,
        red: Vec<String>,
        /// (card, file, text): the person saves the file while that card runs.
        person: Option<(String, String, String)>,
        ran: Vec<String>,
    }

    impl Agent {
        fn new(ws: &Workspace) -> Self {
            Agent {
                real: RealRunner::new(ws).unwrap(),
                red: Vec::new(),
                person: None,
                ran: Vec::new(),
            }
        }
    }

    impl Runner for Agent {
        fn prepare(&mut self, branch: &str) -> Result<()> {
            self.real.prepare(branch)
        }
        fn run(&mut self, card: &Ticket, _: &Ctl, _: &RunLock) -> Result<Verdict> {
            self.ran.push(card.id.clone());
            let root = self.real.ws.root.clone();
            self.real.watch = Some(crate::gitguard::Watch::start(&root)?);
            let tool = |id: &str, open: bool| {
                let e = if open {
                    crate::stream::Event::ToolUse {
                        id: id.into(),
                        name: "Write".into(),
                        input: serde_json::Value::Null,
                    }
                } else {
                    crate::stream::Event::ToolResult {
                        id: id.into(),
                        is_error: false,
                        preview: String::new(),
                        chars: 0,
                    }
                };
                crate::gitguard::observe(&root, &e);
            };
            tool("w", true);
            std::fs::create_dir_all(root.join("src")).unwrap();
            std::fs::write(root.join(format!("src/{}.txt", card.id)), "agent\n").unwrap();
            tool("w", false);
            crate::gitguard::settle(&root);
            // The person saves a file while the model thinks (a time no tool call covers).
            let now = self.person.take_if(|(c, _, _)| *c == card.id);
            if let Some((_, f, text)) = now {
                std::fs::write(root.join(&f), text).unwrap();
                std::fs::File::options()
                    .write(true)
                    .open(root.join(&f))
                    .unwrap()
                    .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(30))
                    .unwrap();
            }
            Ok(if self.red.contains(&card.id) {
                Verdict::Red("The check still fails.".into())
            } else {
                Verdict::Green("The check passed.".into())
            })
        }
        fn changed_lines(&mut self) -> Result<u64> {
            self.real.changed_lines()
        }
        fn commit(&mut self, card: &Ticket) -> Result<Commit> {
            self.real.commit(card)
        }
        fn discard(&mut self) -> Result<()> {
            self.real.discard()
        }
        fn split(&mut self, _: &mut Plan, _: &str) -> Result<Vec<Ticket>> {
            Ok(Vec::new())
        }
        fn roll_in(&mut self, _: &mut Plan, _: &str) -> Result<RollIn> {
            Ok(RollIn::default())
        }
        fn require_clean(&mut self) -> Result<()> {
            self.real.require_clean()
        }
    }

    fn refused(e: anyhow::Error) -> Vec<String> {
        crate::gitguard::refusal(&e)
            .unwrap_or_else(|| panic!("not a refusal: {e:#}"))
            .files
            .clone()
    }

    #[test]
    fn a_build_with_uncommitted_changes_stops_before_doing_anything() {
        type Dirty = fn(&std::path::Path);
        let cases: [(&str, Dirty, &[&str]); 3] = [
            (
                "tracked",
                |r| std::fs::write(r.join("a.txt"), "mine\n").unwrap(),
                &["a.txt"],
            ),
            (
                "untracked",
                |r| std::fs::write(r.join("new.md"), "mine").unwrap(),
                &["new.md"],
            ),
            (
                "both",
                |r| {
                    std::fs::write(r.join("a.txt"), "mine\n").unwrap();
                    std::fs::write(r.join("new.md"), "mine").unwrap();
                },
                &["a.txt", "new.md"],
            ),
        ];
        for (what, dirty, files) in cases {
            let (d, ws, id) = project();
            let r = d.path();
            dirty(r);
            let head = git_in(r, &["rev-parse", "HEAD"]);
            let mut agent = Agent::new(&ws);
            let e = build(&ws, &id, &mut agent, &Ctl::quiet(), 300).unwrap_err();
            assert_eq!(refused(e), files, "{what}");
            assert!(agent.ran.is_empty(), "{what}: no card ran");
            assert_eq!(git_in(r, &["rev-parse", "HEAD"]), head, "{what}");
            assert_eq!(git_in(r, &["branch", "--show-current"]), "main", "{what}");
            assert!(
                git_in(r, &["branch", "--list", "prism/*"]).is_empty(),
                "{what}"
            );
            if files.contains(&"a.txt") {
                assert_eq!(std::fs::read_to_string(r.join("a.txt")).unwrap(), "mine\n");
            }
            if files.contains(&"new.md") {
                assert_eq!(std::fs::read_to_string(r.join("new.md")).unwrap(), "mine");
            }
            assert_eq!(crate::gitguard::uncommitted(r).unwrap(), files, "{what}");
        }
    }

    #[test]
    fn a_clean_project_builds_and_each_card_commits_only_its_own_files() {
        let (d, ws, id) = project();
        let r = d.path();
        let mut agent = Agent::new(&ws);
        assert_eq!(
            build(&ws, &id, &mut agent, &Ctl::quiet(), 300).unwrap(),
            End::Finished
        );
        assert!(agent.ran.contains(&"T01".to_string()));
        let shown = git_in(r, &["log", "--format=%s", "--name-only"]);
        assert!(shown.contains("src/T01.txt"), "{shown}");
        assert!(!shown.contains("Before the plan build"), "{shown}");
        assert!(crate::gitguard::uncommitted(r).unwrap().is_empty());
    }

    #[test]
    fn commit_my_changes_first_then_the_build_goes_on() {
        let (d, ws, id) = project();
        let r = d.path();
        std::fs::write(r.join("a.txt"), "mine\n").unwrap();
        std::fs::write(r.join("new.md"), "mine").unwrap();
        let start = git_in(r, &["rev-parse", "HEAD"]);
        let files = refused(build(&ws, &id, &mut Agent::new(&ws), &Ctl::quiet(), 300).unwrap_err());
        crate::gitguard::commit_mine(r, &files, "Notes before the build").unwrap();
        let mine = git_in(r, &["rev-parse", "HEAD"]);
        assert_eq!(git_in(r, &["rev-parse", "HEAD~1"]), start);
        assert_eq!(
            git_in(r, &["log", "-1", "--format=%s|%an", &mine]),
            "Notes before the build|Person"
        );
        let mut agent = Agent::new(&ws);
        assert_eq!(
            build(&ws, &id, &mut agent, &Ctl::quiet(), 300).unwrap(),
            End::Finished
        );
        // The plan's branch starts at the person's own commit, which Prism did not change.
        assert_eq!(git_in(r, &["merge-base", "HEAD", "main"]), mine);
        assert_eq!(std::fs::read_to_string(r.join("new.md")).unwrap(), "mine");
    }

    #[test]
    fn a_failed_card_puts_back_only_prisms_writes_and_never_a_file_the_person_changed() {
        let (d, ws, id) = project();
        let r = d.path();
        let mut agent = Agent::new(&ws);
        agent.red = vec!["T01".into()];
        agent.person = Some(("T01".into(), "b.txt".into(), "the person's edit\n".into()));
        // T01 turns red and its write is put back; the person's save stays, and the build
        // stops before the next card to ask them to commit it.
        let e = build(&ws, &id, &mut agent, &Ctl::quiet(), 300).unwrap_err();
        assert_eq!(refused(e), ["b.txt"]);
        assert!(
            !r.join("src/T01.txt").exists(),
            "the card's own write is gone"
        );
        assert_eq!(
            std::fs::read_to_string(r.join("b.txt")).unwrap(),
            "the person's edit\n"
        );
        assert_eq!(status(&ws, &id, "T01"), Status::NeedsAttention);

        // Retry: the card runs again only after the person committed; a second red run again
        // leaves their next edit alone.
        edit(&ws, &id, |p| p.stop_card("T01")).unwrap();
        assert!(build(&ws, &id, &mut Agent::new(&ws), &Ctl::quiet(), 300).is_err());
        crate::gitguard::commit_mine(r, &["b.txt".into()], "My edit").unwrap();
        let mut again = Agent::new(&ws);
        again.red = vec!["T01".into()];
        again.person = Some(("T01".into(), "note.md".into(), "kept\n".into()));
        let e = build(&ws, &id, &mut again, &Ctl::quiet(), 300).unwrap_err();
        assert_eq!(refused(e), ["note.md"]);
        assert_eq!(again.ran.last().map(String::as_str), Some("T01"));
        assert_eq!(
            std::fs::read_to_string(r.join("note.md")).unwrap(),
            "kept\n"
        );
        assert_eq!(
            std::fs::read_to_string(r.join("b.txt")).unwrap(),
            "the person's edit\n"
        );
        assert!(!r.join("src/T01.txt").exists());
    }

    #[test]
    fn a_green_card_never_commits_an_edit_the_person_made_meanwhile() {
        let (d, ws, id) = project();
        let r = d.path();
        let mut agent = Agent::new(&ws);
        agent.person = Some(("T01".into(), "b.txt".into(), "the person's edit\n".into()));
        let e = build(&ws, &id, &mut agent, &Ctl::quiet(), 300).unwrap_err();
        assert_eq!(refused(e), ["b.txt"]);
        assert_eq!(status(&ws, &id, "T01"), Status::Done);
        let card = Plan::load(&ws, &id).unwrap().card("T01").commit.clone();
        let files = git_in(r, &["show", "--name-only", "--format=", &card]);
        assert_eq!(files, "src/T01.txt");
        assert_eq!(git_in(r, &["show", "HEAD:b.txt"]), "two");
        assert_eq!(
            std::fs::read_to_string(r.join("b.txt")).unwrap(),
            "the person's edit\n"
        );
    }

    #[test]
    fn a_fork_cannot_keep_the_board_showing_a_finished_build() {
        let (_d, ws, id) = setup(vec![tk("T01", &[])]);
        let guard = take_plan_lock(&ws, &id).unwrap();
        let _child = guard.0.try_clone().unwrap();
        assert!(running(&ws, &id));
        drop(guard);
        assert!(!running(&ws, &id));
        take_plan_lock(&ws, &id).unwrap();
    }

    #[test]
    fn a_second_build_cannot_prepare_or_discard_while_a_card_runs() {
        let (_d, ws, id) = setup(vec![tk("T01", &[])]);
        let mut other = Plan::new("a notes app for work");
        other.id.push_str("-other");
        other.tickets = vec![tk("T02", &[])];
        other.save(&ws).unwrap();
        let mut first = ScriptRunner::default();
        let project = ws.clone();
        first.on_run = Some(Box::new(move |_| {
            let mut second = ScriptRunner::default();
            let result = build(&project, &other.id, &mut second, &Ctl::default(), 300);
            assert!(second.log.is_empty(), "{:?}", second.log);
            assert!(result.is_err());
            assert!(Plan::load(&project, &other.id)
                .unwrap()
                .build_branch
                .is_empty());
        }));
        assert_eq!(
            build(&ws, &id, &mut first, &Ctl::default(), 300).unwrap(),
            End::Finished
        );
        RunLock::take(&ws).unwrap();
    }

    #[test]
    fn a_saved_build_keeps_its_spec_even_when_another_plan_finishes() {
        let (_d, ws, id) = setup(vec![tk("T01", &[])]);
        let mut plan = Plan::load(&ws, &id).unwrap();
        // Even a setup card saved before the build still names the exported spec.
        plan.ensure_tests_card(&ws);
        plan.save(&ws).unwrap();
        let expected = crate::plan::spec_markdown(&plan);
        let export = ws.root.join("plan/spec.md");
        std::fs::create_dir_all(export.parent().unwrap()).unwrap();
        std::fs::write(&export, "another plan").unwrap();
        let root = ws.root.clone();
        let mut r = ScriptRunner {
            on_run: Some(Box::new(move |card| {
                let snapshot = ".prism/runs/build-spec.md";
                if card.id == TESTS_ID {
                    assert!(card.spec.contains(snapshot), "{}", card.spec);
                    assert!(!card.spec.contains("plan/spec.md"));
                }
                if card.id == "T01" {
                    std::fs::write(&export, "yet another plan").unwrap();
                }
                if card.id == TESTS_ID || card.id == FINAL_ID {
                    assert_eq!(
                        std::fs::read_to_string(root.join(snapshot)).unwrap(),
                        expected
                    );
                }
            })),
            ..ScriptRunner::default()
        };
        assert_eq!(
            build(&ws, &id, &mut r, &Ctl::default(), 300).unwrap(),
            End::Finished
        );
        assert_eq!(runs(&r), ["T01", "FINAL"]);
    }

    #[test]
    fn plans_with_the_same_opening_words_get_separate_branches() {
        let a = Plan::new("add a new button here");
        let mut b = Plan::new("add a new button there");
        b.id.push_str("-other");
        assert_ne!(branch_name(&a), branch_name(&b));
    }

    #[test]
    fn cards_run_one_at_a_time_in_list_order_one_commit_each_then_the_final_check() {
        let (_d, ws, id) = setup(vec![tk("T01", &[]), tk("T02", &[]), tk("T03", &[])]);
        let mut r = ScriptRunner::default();
        let end = build(&ws, &id, &mut r, &Ctl::default(), 300).unwrap();
        assert_eq!(end, End::Finished);
        assert_eq!(runs(&r), ["T01", "T02", "T03", "FINAL"]);
        assert_eq!(
            r.log.iter().filter(|l| l.starts_with("commit")).count(),
            5,
            "T00, three cards, FINAL"
        );
        assert_eq!(
            r.log.iter().find(|l| l.starts_with("run ")).unwrap(),
            "run T00",
            "the tests are set up first"
        );
        assert!(r.log[0].starts_with("prepare prism/plan-a-notes-app"));
        let p = Plan::load(&ws, &id).unwrap();
        assert!(p
            .build_order()
            .iter()
            .all(|t| p.card(&t.id).status == Status::Done));
        assert_eq!(p.card("T02").commit, "c000003", "T00 was the first commit");
        assert!(p.card("T01").detail.contains("1 file changed"));
        // The final card is not in the ticket list the build reads.
        assert!(p.build_tickets().iter().all(|t| t.id != FINAL_ID));
    }

    #[test]
    fn the_tests_are_set_up_before_any_card_and_every_card_waits_for_that() {
        let (_d, ws, id) = setup(vec![tk("T01", &[]), tk("T02", &[])]);
        let mut r = ScriptRunner::default();
        r.verdicts.insert(
            "T00".into(),
            vec![Verdict::Red(
                "No tests ran, so Prism can't tell if this works.".into(),
            )],
        );
        assert_eq!(
            build(&ws, &id, &mut r, &Ctl::default(), 300).unwrap(),
            End::NeedsYou
        );
        assert_eq!(
            r.log
                .iter()
                .filter(|l| l.starts_with("run "))
                .collect::<Vec<_>>(),
            ["run T00"]
        );
        let p = Plan::load(&ws, &id).unwrap();
        assert_eq!(p.card("T00").status, Status::NeedsAttention);
        assert_eq!(p.ticket("T00").unwrap().title, "Set up the tests");
        for c in ["T01", "T02", "FINAL"] {
            assert_eq!(p.card(c).status, Status::NeedsAttention, "{c}");
            assert!(
                p.card(c).reason.contains("Waiting on T00"),
                "{}",
                p.card(c).reason
            );
        }
        // The tests are not part of the acceptance list that becomes the tests.
        assert!(p.build_tickets().iter().all(|t| t.id != "T00"));
    }

    #[test]
    fn a_red_card_says_why_in_prisms_words_and_keeps_the_agents_own_behind_it() {
        let (_d, ws, id) = setup(vec![tk("T01", &[])]);
        let mut r = ScriptRunner::default();
        r.verdicts.insert(
            "T01".into(),
            vec![Verdict::RedBecause {
                why: "The agent stopped before this card was done. Show evidence has what it said."
                    .into(),
                detail: "The agent gave up: markdown-it can't be installed in /home/x/y.".into(),
            }],
        );
        build(&ws, &id, &mut r, &Ctl::default(), 300).unwrap();
        let p = Plan::load(&ws, &id).unwrap();
        assert!(!p.card("T01").reason.contains("gave up") && !p.card("T01").reason.contains('/'));
        assert!(p.card("T01").detail.contains("gave up"));
        // Retry clears both.
        edit(&ws, &id, |p| p.stop_card("T01")).unwrap();
        assert!(Plan::load(&ws, &id).unwrap().card("T01").detail.is_empty());
    }

    #[test]
    fn a_green_card_shows_a_plain_line_and_the_change_only_as_details() {
        let (_d, ws, id) = setup(vec![tk("T01", &[])]);
        let mut r = ScriptRunner::default();
        build(&ws, &id, &mut r, &Ctl::default(), 300).unwrap();
        let p = Plan::load(&ws, &id).unwrap();
        assert!(!p.card("T01").evidence.contains("file changed"));
        assert!(p.card("T01").detail.contains("1 file changed"));
    }

    #[test]
    fn a_card_that_stays_red_turns_its_dependents_red_and_others_still_run() {
        let (_d, ws, id) = setup(vec![
            tk("T01", &[]),
            tk("T02", &["T01"]),
            tk("T03", &[]),
            tk("T04", &["T02"]),
        ]);
        let mut r = ScriptRunner::default();
        r.verdicts.insert(
            "T01".into(),
            vec![Verdict::Red("the check still fails".into())],
        );
        let end = build(&ws, &id, &mut r, &Ctl::default(), 300).unwrap();
        assert_eq!(end, End::NeedsYou);
        assert_eq!(runs(&r), ["T01", "T03"]);
        let p = Plan::load(&ws, &id).unwrap();
        assert_eq!(p.card("T01").reason, "the check still fails");
        assert_eq!(p.card("T02").status, Status::NeedsAttention);
        assert!(
            p.card("T02").reason.contains("Waiting on T01"),
            "{}",
            p.card("T02").reason
        );
        assert_eq!(
            p.card("T04").status,
            Status::NeedsAttention,
            "red spreads down the chain"
        );
        assert_eq!(p.card("T03").status, Status::Done);
        assert_eq!(p.card("FINAL").status, Status::NeedsAttention);
        // Retry releases the cards that only waited; the build then finishes.
        edit(&ws, &id, |p| p.stop_card("T01")).unwrap();
        let p = Plan::load(&ws, &id).unwrap();
        assert_eq!(p.card("T02").status, Status::NotStarted);
        assert_eq!(p.card("T04").status, Status::NotStarted);
        r.verdicts.clear();
        assert_eq!(
            build(&ws, &id, &mut r, &Ctl::default(), 300).unwrap(),
            End::Finished
        );
    }

    #[test]
    fn what_the_card_runs_cost_is_kept_apart_from_planning() {
        let (_d, ws, id) = setup(vec![tk("T01", &[])]);
        edit(&ws, &id, |p| p.cost = 0.25).unwrap();
        let mut r = ScriptRunner {
            cost_per_run: 0.1,
            ..ScriptRunner::default()
        };
        build(&ws, &id, &mut r, &Ctl::default(), 300).unwrap();
        let p = Plan::load(&ws, &id).unwrap();
        assert!(
            (p.build_cost - 0.3).abs() < 1e-9,
            "T00, T01, FINAL: {}",
            p.build_cost
        );
        assert_eq!(
            p.cost_line(),
            "Planning $0.25 · Building $0.30 · Total $0.55"
        );
        assert_eq!(Plan::new("x").cost_line(), "");
    }

    #[test]
    fn done_cards_do_not_run_again_after_a_red_card_is_retried() {
        let (_d, ws, id) = setup(vec![tk("T01", &[]), tk("T02", &[]), tk("T03", &[])]);
        let mut r = ScriptRunner::default();
        r.verdicts
            .insert("T02".into(), vec![Verdict::Red("no".into())]);
        assert_eq!(
            build(&ws, &id, &mut r, &Ctl::default(), 300).unwrap(),
            End::NeedsYou
        );
        edit(&ws, &id, |p| p.stop_card("T02")).unwrap();
        r.verdicts.clear();
        assert_eq!(
            build(&ws, &id, &mut r, &Ctl::default(), 300).unwrap(),
            End::Finished
        );
        let ran = |c: &str| r.log.iter().filter(|l| **l == format!("run {c}")).count();
        assert_eq!((ran("T00"), ran("T01"), ran("T03")), (1, 1, 1));
        assert_eq!(ran("T02"), 2);
    }

    #[test]
    fn a_card_waits_for_a_dependency_later_in_the_list() {
        let (_d, ws, id) = setup(vec![tk("T01", &["T02"]), tk("T02", &[])]);
        let mut r = ScriptRunner::default();
        build(&ws, &id, &mut r, &Ctl::default(), 300).unwrap();
        assert_eq!(runs(&r), ["T02", "T01", "FINAL"]);
    }

    #[test]
    fn a_dependency_loop_ends_red_not_stuck() {
        let (_d, ws, id) = setup(vec![tk("T01", &["T02"]), tk("T02", &["T01"])]);
        let mut r = ScriptRunner::default();
        assert_eq!(
            build(&ws, &id, &mut r, &Ctl::default(), 300).unwrap(),
            End::NeedsYou
        );
        assert_eq!(status(&ws, &id, "T01"), Status::NeedsAttention);
    }

    #[test]
    fn reopening_a_passed_card_runs_the_updated_final_check() {
        let (_d, ws, id) = setup(vec![tk("T01", &[])]);
        let mut r = ScriptRunner::default();
        build(&ws, &id, &mut r, &Ctl::default(), 300).unwrap();
        edit(&ws, &id, |p| {
            assert!(p.reopen("T01", "also check colour"));
            assert_eq!(p.card(FINAL_ID).status, Status::NotStarted);
        })
        .unwrap();
        build(&ws, &id, &mut r, &Ctl::default(), 300).unwrap();
        assert_eq!(runs(&r), ["T01", "FINAL", "T01", "FINAL"]);
        let p = Plan::load(&ws, &id).unwrap();
        assert!(p
            .ticket(FINAL_ID)
            .unwrap()
            .spec
            .contains("also check colour"));
    }

    #[test]
    fn a_card_reopened_while_final_runs_cannot_be_passed_by_that_final_check() {
        let (_d, ws, id) = setup(vec![tk("T01", &[])]);
        let mut r = ScriptRunner::default();
        let (w2, id2) = (ws.clone(), id.clone());
        let mut reopened = false;
        r.on_run = Some(Box::new(move |t| {
            if t.id == FINAL_ID && !reopened {
                reopened = true;
                edit(&w2, &id2, |p| assert!(p.reopen("T01", "also check colour"))).unwrap();
            }
        }));
        build(&ws, &id, &mut r, &Ctl::default(), 300).unwrap();
        // The first FINAL checked the old T01: it ran again after the fix.
        assert_eq!(runs(&r), ["T01", "FINAL", "T01", "FINAL"]);
        let p = Plan::load(&ws, &id).unwrap();
        assert_eq!(p.card(FINAL_ID).status, Status::Done);
    }

    #[test]
    fn a_held_prerequisite_blocks_until_released() {
        let (_d, ws, id) = setup(vec![tk("T01", &[]), tk("T02", &["T01"])]);
        edit(&ws, &id, |p| p.hold("T01", true)).unwrap();
        let mut r = ScriptRunner::default();
        assert_eq!(
            build(&ws, &id, &mut r, &Ctl::default(), 300).unwrap(),
            End::NeedsYou
        );
        assert!(runs(&r).is_empty());
        edit(&ws, &id, |p| p.hold("T01", false)).unwrap();
        build(&ws, &id, &mut r, &Ctl::default(), 300).unwrap();
        assert_eq!(runs(&r), ["T01", "T02", "FINAL"]);
    }

    #[test]
    fn held_and_dropped_cards_are_skipped() {
        let (_d, ws, id) = setup(vec![tk("T01", &[]), tk("T02", &[]), tk("T03", &[])]);
        edit(&ws, &id, |p| {
            p.hold("T01", true);
            p.drop_card("T03");
        })
        .unwrap();
        let mut r = ScriptRunner::default();
        build(&ws, &id, &mut r, &Ctl::default(), 300).unwrap();
        assert_eq!(runs(&r), ["T02", "FINAL"]);
    }

    #[test]
    fn stop_after_this_card_finishes_it_and_resume_continues_from_the_first_not_green() {
        let (_d, ws, id) = setup(vec![tk("T01", &[]), tk("T02", &[]), tk("T03", &[])]);
        let ctl = Ctl::quiet();
        let c2 = ctl.clone();
        let mut r = ScriptRunner {
            on_run: Some(Box::new(move |t| {
                if t.id == "T02" {
                    c2.stop_after_card();
                }
            })),
            ..ScriptRunner::default()
        };
        assert_eq!(build(&ws, &id, &mut r, &ctl, 300).unwrap(), End::Stopped);
        assert_eq!(runs(&r), ["T01", "T02"]);
        assert_eq!(status(&ws, &id, "T02"), Status::Done);
        assert_eq!(status(&ws, &id, "T03"), Status::NotStarted);
        // A new run of Prism: a fresh runner and a fresh Ctl.
        let mut r2 = ScriptRunner::default();
        assert_eq!(
            build(&ws, &id, &mut r2, &Ctl::default(), 300).unwrap(),
            End::Finished
        );
        assert_eq!(runs(&r2), ["T03", "FINAL"]);
    }

    #[test]
    fn stop_now_discards_the_card_and_it_goes_back_to_waiting() {
        let (_d, ws, id) = setup(vec![tk("T01", &[]), tk("T02", &[])]);
        let ctl = Ctl::quiet();
        let c2 = ctl.clone();
        let mut r = ScriptRunner {
            on_run: Some(Box::new(move |t| {
                if t.id == "T02" {
                    c2.stop_now();
                }
            })),
            ..ScriptRunner::default()
        };
        assert_eq!(build(&ws, &id, &mut r, &ctl, 300).unwrap(), End::Stopped);
        assert_eq!(status(&ws, &id, "T01"), Status::Done);
        assert_eq!(status(&ws, &id, "T02"), Status::NotStarted);
        assert!(r.log.contains(&"discard".to_string()));
        assert!(!r.log.contains(&"commit T02".to_string()));
    }

    #[test]
    fn a_closed_prism_leaves_a_card_in_progress_that_resume_runs_again() {
        let (_d, ws, id) = setup(vec![tk("T01", &[]), tk("T02", &[])]);
        edit(&ws, &id, |p| {
            p.cards.insert(
                "T01".into(),
                Card {
                    status: Status::Done,
                    ..Card::default()
                },
            );
            p.cards.insert(
                "T02".into(),
                Card {
                    status: Status::InProgress,
                    ..Card::default()
                },
            );
        })
        .unwrap();
        let mut r = ScriptRunner::default();
        build(&ws, &id, &mut r, &Ctl::default(), 300).unwrap();
        assert_eq!(runs(&r), ["T02", "FINAL"]);
    }

    #[test]
    fn comments_are_read_between_cards_and_change_cards_not_started_only() {
        let (_d, ws, id) = setup(vec![tk("T01", &[]), tk("T02", &[])]);
        let mut r = ScriptRunner::default();
        // The person comments while T01 runs.
        let w2 = ws.clone();
        let id2 = id.clone();
        r.on_run = Some(Box::new(move |t| {
            if t.id == "T01" {
                edit(&w2, &id2, |p| p.comment("T02", "make it blue")).unwrap();
            }
        }));
        r.roll = Some(RollIn {
            note: "T02 is blue now.".into(),
            edits: vec![
                Ticket {
                    id: "T02".into(),
                    title: "Blue".into(),
                    acceptance: "blue".into(),
                    spec: "blue".into(),
                    ..Ticket::default()
                },
                Ticket {
                    id: "T01".into(),
                    title: "Hacked".into(),
                    ..Ticket::default()
                },
            ],
        });
        build(&ws, &id, &mut r, &Ctl::default(), 300).unwrap();
        let at = |l: &str| r.log.iter().position(|x| x == l).unwrap();
        assert!(at("run T01") < at("roll-in") && at("roll-in") < at("run T02"));
        let p = Plan::load(&ws, &id).unwrap();
        assert_eq!(p.ticket("T02").unwrap().title, "Blue");
        assert_eq!(
            p.ticket("T01").unwrap().title,
            "title T01",
            "a done card is not changed"
        );
        assert!(p.build_note.contains("changed T02"), "{}", p.build_note);
        assert_eq!(p.queued("T02"), 0);
    }

    #[test]
    fn a_change_over_the_limit_is_split_before_it_is_committed() {
        let (_d, ws, id) = setup(vec![tk("T01", &[]), tk("T02", &["T01"])]);
        let mut r = ScriptRunner::default();
        r.lines.insert("T01".into(), 450);
        r.pieces
            .insert("T01".into(), vec![tk("", &[]), tk("", &[])]);
        build(&ws, &id, &mut r, &Ctl::default(), 300).unwrap();
        assert_eq!(runs(&r), ["T01", "T03", "T04", "T02", "FINAL"]);
        let at = |l: &str| r.log.iter().position(|x| x == l).unwrap();
        assert!(at("split T01") < at("commit T03"));
        assert!(!r.log.contains(&"commit T01".to_string()));
        let p = Plan::load(&ws, &id).unwrap();
        assert!(p.ticket("T01").is_none());
        assert_eq!(p.ticket("T02").unwrap().depends, ["T03", "T04"]);
        assert!(p.card("T03").piece);
    }

    #[test]
    fn a_change_over_the_limit_that_cannot_be_split_is_committed_as_it_is() {
        let (_d, ws, id) = setup(vec![tk("T01", &[])]);
        let mut r = ScriptRunner::default();
        r.lines.insert("T01".into(), 450);
        build(&ws, &id, &mut r, &Ctl::default(), 300).unwrap();
        assert!(r.log.contains(&"commit T01".to_string()));
    }

    #[test]
    fn the_state_survives_a_restart() {
        let (_d, ws, id) = setup(vec![tk("T01", &[]), tk("T02", &[])]);
        let mut r = ScriptRunner::default();
        r.verdicts
            .insert("T02".into(), vec![Verdict::Red("no luck".into())]);
        build(&ws, &id, &mut r, &Ctl::default(), 300).unwrap();
        // Read from disk as a new process would.
        let p = Plan::all(&ws).remove(0);
        assert_eq!(p.card("T01").status, Status::Done);
        assert!(!p.card("T01").commit.is_empty());
        assert_eq!(p.card("T02").status, Status::NeedsAttention);
        assert_eq!(p.card("T02").reason, "no luck");
        assert_eq!(p.build_branch, format!("prism/plan-a-notes-app-{id}"));
    }

    #[test]
    fn reopen_with_a_note_and_hold_work_on_a_red_card() {
        let (_d, _ws, _id) = setup(vec![tk("T01", &[])]);
        let mut p = Plan::new("x");
        p.tickets = vec![tk("T01", &[]), tk("T02", &["T01"])];
        p.fail_card("T01", "failing", "");
        p.fail_card("T02", "Waiting on T01", "T01");
        assert!(p.reopen("T01", "use a different name"));
        assert_eq!(p.card("T01").status, Status::NotStarted);
        assert!(p
            .ticket("T01")
            .unwrap()
            .acceptance
            .contains("use a different name"));
        assert_eq!(p.card("T02").status, Status::NotStarted);
        p.fail_card("T01", "failing", "");
        assert!(p.hold("T01", true));
        assert!(p.card("T01").held && p.card("T01").status == Status::NotStarted);
    }

    #[test]
    fn the_test_setup_card_keeps_the_projects_own_tests_and_uses_its_framework() {
        let t = crate::templates::text(None, "build-tests", &[]);
        for need in [
            "the project already has",
            "whole test command",
            "a break in any of them fails the check",
            "in the project's own test framework and folder",
            "Change no test file that exists",
            "the project's own skipped tests are not counted",
        ] {
            assert!(t.contains(need), "{need}");
        }
        let f = crate::templates::text(None, "build-final", &[("checks", "- T01: x")]);
        assert!(f.contains("every test that existed before"), "{f}");
        let c = crate::templates::text(None, "build-card", &[("title", "x"), ("card", "T02")]);
        assert!(
            c.contains("you may add one line to it for your new test file")
                && !c.contains("add no line"),
            "{c}"
        );
    }

    #[test]
    fn a_setup_card_that_cannot_run_the_tests_asks_how_but_other_cards_just_fail() {
        use crate::run::Tests;
        let red = || Verdict::RedBecause {
            why: "stopped".into(),
            detail: "cannot import pkg".into(),
        };
        match ask_how_tests_run(Tests::Setup, red()) {
            Verdict::RedBecause { why, detail } => {
                assert!(why.contains("How do you run the tests here?"), "{why}");
                assert!(why.contains("comment on this card"), "{why}");
                assert!(detail.contains("cannot import pkg"), "{detail}");
            }
            v => panic!("{v:?}"),
        }
        assert_eq!(ask_how_tests_run(Tests::Card, red()), red());
        assert_eq!(ask_how_tests_run(Tests::Final, red()), red());
        let t = crate::templates::text(None, "build-tests", &[]);
        for need in [
            "PYTHONPATH",
            "pip install -e",
            "npm install",
            "SIGNAL: blocked how do you run the tests here",
        ] {
            assert!(t.contains(need), "{need}");
        }
    }

    #[test]
    fn the_bug_interview_asks_whether_allowing_something_changes_the_default() {
        let t = crate::templates::text(None, "plan-bugfix", &[("batches", "3")]);
        assert!(
            t.contains("\"allow\" or \"be able to\"")
                && t.contains(
                    "change the default behaviour, or add an option (default unchanged)?"
                ),
            "{t}"
        );
        let f = crate::templates::text(None, "plan-feature", &[("batches", "3")]);
        assert!(!f.contains("add an option (default unchanged)"));
    }

    #[test]
    fn a_plan_for_an_existing_project_finds_its_test_setup_and_writes_tests_in_it() {
        for m in ["plan-feature", "plan-bugfix"] {
            let t = crate::templates::text(None, m, &[("batches", "3"), ("behaviours", "12")]);
            assert!(t.contains("where its tests live"), "{m}");
            assert!(
                t.contains("If you cannot tell from the files, ask once"),
                "{m}"
            );
            assert!(
                t.contains("the project's own test framework and folder"),
                "{m}"
            );
            assert!(t.contains("already exist must keep passing"), "{m}");
            assert!(
                t.contains("no ticket whose only job is to add tests"),
                "{m}"
            );
            assert!(
                t.contains("no ticket that edits an existing test file"),
                "{m}"
            );
            assert!(
                t.contains("Every ticket builds behaviour in the project's code"),
                "{m}"
            );
        }
    }

    #[test]
    fn a_build_in_a_folder_of_repos_never_makes_it_a_repo() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("umbrella");
        for r in ["poc", "lib"] {
            std::fs::create_dir_all(root.join(r)).unwrap();
            let o = std::process::Command::new("git")
                .args(["init", "-q"])
                .current_dir(root.join(r))
                .output()
                .unwrap();
            assert!(o.status.success());
        }
        crate::init::init(&root).unwrap();
        let mut r = RealRunner::new(&Workspace::at(&root)).unwrap();
        let e = r.prepare("prism/plan-x").unwrap_err().to_string();
        assert!(e.contains("holds git repos (lib, poc)"), "{e}");
        assert!(!root.join(".git").exists());
    }

    #[test]
    fn a_build_in_a_subfolder_leaves_the_parent_repository_alone() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("project");
        std::fs::create_dir(&root).unwrap();
        crate::init::init(&root).unwrap();
        let mut r = RealRunner::new(&Workspace::at(&root)).unwrap();
        r.git(&["init", "-q", ".."]).unwrap();
        r.git(&["config", "user.name", "T"]).unwrap();
        r.git(&["config", "user.email", "t@t"]).unwrap();
        r.git(&["commit", "--allow-empty", "-qm", "start"]).unwrap();
        let head = r.git(&["rev-parse", "HEAD"]).unwrap();
        let branch = r.git(&["symbolic-ref", "HEAD"]).unwrap();
        std::fs::write(d.path().join("private.txt"), "mine").unwrap();
        r.git(&["add", "../private.txt"]).unwrap();

        let result = r.prepare("prism/plan-x");
        assert_eq!(r.git(&["rev-parse", "HEAD"]).unwrap(), head);
        assert_eq!(r.git(&["symbolic-ref", "HEAD"]).unwrap(), branch);
        assert_eq!(r.git(&["show", ":private.txt"]).unwrap(), "mine");
        assert!(result.is_err());
    }

    #[test]
    fn a_build_in_an_existing_repo_branches_from_its_head_and_keeps_the_persons_changes_apart() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let git = |a: &[&str]| {
            let o = std::process::Command::new("git")
                .args(a)
                .current_dir(root)
                .output()
                .unwrap();
            assert!(o.status.success(), "{a:?}");
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        git(&["init", "-q"]);
        git(&["config", "user.name", "T"]);
        git(&["config", "user.email", "t@t"]);
        std::fs::create_dir_all(root.join("tests")).unwrap();
        std::fs::write(root.join("tests/test_a.py"), "def test_a(): pass\n").unwrap();
        // A project that hides every dot-folder (tabulate's `.*`) also hides Prism's own.
        std::fs::write(root.join(".gitignore"), ".*\n!.gitignore\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-qm", "the project"]);
        let head = git(&["rev-parse", "HEAD"]);
        // The person has a change that is not committed yet: nothing is switched or committed.
        std::fs::write(root.join("notes.txt"), "mine").unwrap();
        crate::init::init(root).unwrap();
        let ws = Workspace::at(root);
        let mut r = RealRunner::new(&ws).unwrap();
        let e = r.prepare("prism/plan-x").unwrap_err();
        assert_eq!(crate::gitguard::refusal(&e).unwrap().files, ["notes.txt"]);
        assert_eq!(git(&["rev-parse", "HEAD"]), head);
        assert!(!git(&["rev-parse", "--abbrev-ref", "HEAD"]).starts_with("prism/"));
        crate::gitguard::commit_mine(root, &["notes.txt".into()], "notes").unwrap();
        let head = git(&["rev-parse", "HEAD"]);
        r.prepare("prism/plan-x").unwrap();
        assert_eq!(git(&["rev-parse", "--abbrev-ref", "HEAD"]), "prism/plan-x");
        assert_eq!(
            git(&["rev-parse", "HEAD"]),
            head,
            "the branch starts at the project's HEAD"
        );
        assert!(
            !git(&["ls-files"]).contains(".prism"),
            "Prism's own files stay out"
        );
        // The project's own tests are untouched.
        assert_eq!(
            std::fs::read_to_string(root.join("tests/test_a.py")).unwrap(),
            "def test_a(): pass\n"
        );

        let base = git(&["rev-parse", "HEAD"]);
        std::fs::write(root.join("only-x"), "x").unwrap();
        git(&["add", "only-x"]);
        r.commit_all("first plan").unwrap();
        let x = git(&["rev-parse", "HEAD"]);
        let mut next = RealRunner::new(&ws).unwrap();
        next.prepare("prism/plan-y").unwrap();
        assert_eq!(git(&["rev-parse", "HEAD"]), base);
        assert!(!root.join("only-x").exists());
        assert_eq!(next.base, base);
        next.prepare("prism/plan-x").unwrap();
        assert_eq!(git(&["rev-parse", "HEAD"]), x);
        assert_eq!(next.base, base);
        assert_eq!(git(&["rev-parse", "refs/prism/bases/prism/plan-x"]), base);
    }

    #[test]
    fn final_review_uses_the_recorded_commit_even_without_a_snapshot_commit() {
        let review = crate::templates::text(
            None,
            "review",
            &[("spec_file", BUILD_SPEC), ("base", "abc123")],
        );
        assert!(review.contains("git diff abc123"), "{review}");
    }
}
