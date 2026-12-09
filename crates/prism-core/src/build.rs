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
    fn run(&mut self, card: &Ticket, ctl: &Ctl) -> Result<Verdict>;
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
    /// The dependency files (manifests with a changed dependency table, lockfiles) the card's
    /// change touches. Asked before the commit.
    fn dependency_files(&mut self) -> Vec<String> {
        Vec::new()
    }
    /// The words of the plan's mission, shown on every card's prompt.
    fn set_mission(&mut self, _mission: &str) {}
    /// What the card run that just ended cost, in dollars.
    fn last_cost(&mut self) -> f64 {
        0.0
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
    format!("prism/plan-{}", slug(p))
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
                .filter(|d| ids.contains(d))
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
                .find(|d| p.card(d).status != Status::Done)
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
    let branch = {
        let _g = lock();
        let mut p = Plan::load(ws, plan_id).ok_or_else(|| anyhow!("The plan is gone."))?;
        p.recover();
        p.ensure_tests_card();
        p.ensure_final();
        if p.build_branch.is_empty() {
            p.build_branch = branch_name(&p);
        }
        p.save(ws)?;
        p.write_outputs(ws)?;
        p.build_branch
    };
    r.prepare(&branch)?;
    r.set_mission(
        &Plan::load(ws, plan_id)
            .and_then(|p| crate::plan::mission_text(&p))
            .unwrap_or_default(),
    );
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
        let next = edit(ws, plan_id, |p| {
            p.ensure_tests_card();
            p.ensure_final();
            match pick(p) {
                Pick::Card(t) => {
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
        let verdict = r.run(&t, ctl);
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
            Ok(Verdict::Green(evidence)) => {
                let lines = r.changed_lines().unwrap_or(0);
                let piece = Plan::load(ws, plan_id).is_some_and(|p| p.card(&id).piece);
                if lines > split_over && !piece && id != FINAL_ID {
                    if let Some(()) = try_split(ws, plan_id, r, &id)? {
                        continue;
                    }
                }
                // A card that changed the project's dependencies without its ticket naming
                // one is committed, but waits for the person (keep it or undo it).
                let dep_files = if t.deps.is_empty() && id != FINAL_ID && id != TESTS_ID {
                    r.dependency_files()
                } else {
                    Vec::new()
                };
                match r.commit(&t) {
                    Ok(c) if !dep_files.is_empty() => {
                        let why = crate::templates::message(
                            None,
                            "build_added_dependency",
                            &[("files", &dep_files.join(", "))],
                        );
                        edit(ws, plan_id, |p| {
                            p.hold_dependency(&id, &dep_files, &why, &c, &evidence)
                        })?;
                    }
                    Ok(c) => {
                        edit(ws, plan_id, |p| {
                            let k = p.cards.entry(id.clone()).or_default();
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
        p.ensure_final();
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
                    if p.edit_card(&e.id, &e.title, &e.acceptance, &e.spec).is_ok() {
                        changed.push(e.id.clone());
                    }
                }
                p.ensure_final();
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

/// The person undoes a card's unasked dependency: its commit is reverted and the card goes back
/// to waiting with a note that it must add none.
pub fn undo_dependency(ws: &Workspace, plan_id: &str, id: &str) -> Result<()> {
    let _g = lock();
    let mut p = Plan::load(ws, plan_id).context("The plan is gone.")?;
    let c = p.card(id);
    if c.dep_files.is_empty() || c.commit.is_empty() {
        bail!("{id} has no dependency to undo.");
    }
    let out = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=Prism",
            "-c",
            "user.email=prism@localhost",
            "revert",
            "--no-edit",
            &c.commit,
        ])
        .current_dir(&ws.root)
        .output()
        .context("git could not be started")?;
    if !out.status.success() {
        let _ = std::process::Command::new("git")
            .args(["revert", "--abort"])
            .current_dir(&ws.root)
            .output();
        bail!(
            "git revert: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    p.card_mut(id).dep_files.clear();
    p.reopen(
        id,
        &crate::templates::message(None, "build_undo_dependency", &[]),
    );
    p.save(ws)?;
    p.write_outputs(ws)
}

/// Throw away what a card changed in the project. Never a `reset --hard` of the whole tree: a
/// project may track `.prism/` (the plan file holds every card's state), and a reset would take
/// the cards that are done back to waiting.
fn discard_changes(root: &std::path::Path) -> Result<()> {
    let git = |args: &[&str]| -> Result<bool> {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .context("git could not be started")?;
        if !out.status.success() && args[0] != "rev-parse" {
            bail!(
                "git {}: {}",
                args[0],
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(out.status.success())
    };
    if git(&["rev-parse", "--verify", "-q", "HEAD"])? {
        git(&["reset", "-q"])?;
        git(&[
            "checkout",
            "-q",
            "--",
            ".",
            ":(exclude).prism",
            ":(exclude)plan",
        ])?;
    }
    git(&[
        "clean",
        "-fdq",
        "--",
        ".",
        ":(exclude).prism",
        ":(exclude)plan",
    ])
    .map(|_| ())
}

// ---- the real runner --------------------------------------------------------------------

/// The words of a card's run: what to build, and how a tester looks at it.
pub fn card_request(t: &Ticket, mission: &str) -> String {
    crate::templates::text(
        None,
        "build-card",
        &[
            ("title", t.title.trim()),
            ("mission", mission.trim()),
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
        Verdict::Red(s) => s,
        Verdict::RedBecause { why, detail } => format!("{why}\n{detail}").trim().to_string(),
    };
    Verdict::RedBecause {
        why: crate::templates::message(None, "build_ask_test_command", &[]),
        detail,
    }
}

pub struct RealRunner {
    mission: String,
    ws: Workspace,
    setup: crate::setup::Setup,
    cost: f64,
}

impl RealRunner {
    pub fn new(ws: &Workspace) -> Result<Self> {
        Ok(Self {
            mission: String::new(),
            ws: ws.clone(),
            setup: crate::setup::Setup::load(ws)?,
            cost: 0.0,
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

    fn root_has(&self, p: &str) -> bool {
        self.ws.root.join(p).exists()
    }

    fn ok(&self, args: &[&str]) -> bool {
        self.git(args).is_ok()
    }

    fn stage(&self) -> Result<()> {
        // Not `add -- . :(exclude).prism`: git refuses a pathspec that names a path the project's
        // own .gitignore hides (`.*` does), so Prism's folders are taken out afterwards.
        self.git(&["add", "-A"])?;
        for p in [".prism", "plan"] {
            if self.root_has(p) {
                let _ = self.git(&["reset", "-q", "--", p]);
            }
        }
        Ok(())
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
        a.extend(["commit", "-q", "-m", msg].map(String::from));
        let a: Vec<&str> = a.iter().map(String::as_str).collect();
        self.git(&a).map(|_| ())
    }
}

impl Runner for RealRunner {
    fn prepare(&mut self, branch: &str) -> Result<()> {
        if !self.ok(&["rev-parse", "--git-dir"]) {
            self.git(&["init", "-q"])?;
        }
        if self.ok(&[
            "rev-parse",
            "--verify",
            "-q",
            &format!("refs/heads/{branch}"),
        ]) {
            self.git(&["checkout", "-q", branch])?;
        } else {
            self.git(&["checkout", "-q", "-b", branch])?;
        }
        // What was there before the build is committed first, so a discarded card never takes
        // the person's own work with it.
        self.stage()?;
        if !self.ok(&["diff", "--cached", "--quiet"]) {
            self.commit_all("Before the plan build")?;
        }
        Ok(())
    }

    fn run(&mut self, card: &Ticket, ctl: &Ctl) -> Result<Verdict> {
        use crate::run::{self, Choice, Opts, Outcome, Tests};
        // The first card sets the check up, so what the project says now is read afresh.
        self.setup = crate::setup::Setup::load(&self.ws)?;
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
            request: card_request(card, &self.mission),
            tests,
            own: own.clone(),
            ..Opts::default()
        };
        let mut log = |_: &str| {};
        self.cost = 0.0;
        for _ in 0..4 {
            let out = run::run(&self.ws, &self.setup, &opts, &mut log)?;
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
                Outcome::Left => return Ok(Verdict::Red("The run was left.".into())),
                Outcome::NoTests { why } | Outcome::Install { why } => {
                    return Ok(ask_how_tests_run(tests, Verdict::Red(why)))
                }
                Outcome::NeedsYou { why } => {
                    return Ok(ask_how_tests_run(
                        tests,
                        Verdict::RedBecause {
                            why: say("build_red_stopped"),
                            detail: why,
                        },
                    ))
                }
                Outcome::Choose(rec) => {
                    if rec.options.iter().any(|o| o.id == "size-up") {
                        opts = Opts {
                            choice: Some(Choice::SizeUp),
                            tests,
                            own: own.clone(),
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
        self.stage()?;
        let s = self.git(&["diff", "--cached", "--numstat"])?;
        Ok(s.lines()
            .filter_map(|l| {
                let mut f = l.split_whitespace();
                Some(f.next()?.parse::<u64>().ok()? + f.next()?.parse::<u64>().ok()?)
            })
            .sum())
    }

    fn commit(&mut self, card: &Ticket) -> Result<Commit> {
        self.stage()?;
        if self.ok(&["diff", "--cached", "--quiet"]) {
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
        self.commit_all(&format!("{} {}", card.id, card.title.trim()))?;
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

    fn set_mission(&mut self, mission: &str) {
        self.mission = mission.to_string();
    }

    fn dependency_files(&mut self) -> Vec<String> {
        if self.stage().is_err() {
            return Vec::new();
        }
        let Ok(list) = self.git(&["diff", "--cached", "--name-status", "--no-renames"]) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for l in list.lines() {
            let Some((status, path)) = l.split_once('\t') else {
                continue;
            };
            // A manifest the card creates is the project's start, not a change of one.
            if status == "A" || !crate::deps::is_watched(path) {
                continue;
            }
            let before = self
                .git(&["show", &format!("HEAD:{path}")])
                .unwrap_or_default();
            let after = self.git(&["show", &format!(":{path}")]).unwrap_or_default();
            if crate::deps::changes_dependencies(path, &before, &after) {
                out.push(path.to_string());
            }
        }
        out
    }

    fn discard(&mut self) -> Result<()> {
        crate::runstate::RunState::clear(&self.ws);
        discard_changes(&self.ws.root)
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
    /// Card id -> the dependency files its work changes.
    pub dependency_files: BTreeMap<String, Vec<String>>,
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
    fn run(&mut self, card: &Ticket, _ctl: &Ctl) -> Result<Verdict> {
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
    fn dependency_files(&mut self) -> Vec<String> {
        self.dependency_files
            .get(&self.current)
            .cloned()
            .unwrap_or_default()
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

    #[test]
    fn discarding_a_red_card_leaves_a_tracked_plan_file_alone() {
        let d =
            tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let r = d.path();
        let g = |a: &[&str]| {
            let o = std::process::Command::new("git")
                .args(a)
                .current_dir(r)
                .output()
                .unwrap();
            assert!(o.status.success(), "{a:?}");
        };
        g(&["init", "-q"]);
        g(&["config", "user.name", "t"]);
        g(&["config", "user.email", "t@t"]);
        std::fs::create_dir_all(r.join(".prism/plans")).unwrap();
        std::fs::write(r.join(".prism/plans/plan.json"), "all waiting").unwrap();
        std::fs::write(r.join("a.py"), "1").unwrap();
        g(&["add", "-A"]);
        g(&["commit", "-q", "-m", "x"]);
        std::fs::write(r.join(".prism/plans/plan.json"), "T00 done, T01 done").unwrap();
        std::fs::write(r.join("a.py"), "2").unwrap();
        std::fs::write(r.join("new.py"), "n").unwrap();
        discard_changes(r).unwrap();
        assert_eq!(
            std::fs::read_to_string(r.join(".prism/plans/plan.json")).unwrap(),
            "T00 done, T01 done"
        );
        assert_eq!(std::fs::read_to_string(r.join("a.py")).unwrap(), "1");
        assert!(!r.join("new.py").exists());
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
        assert_eq!(p.build_branch, "prism/plan-a-notes-app");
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
        // The person has a change that is not committed yet.
        std::fs::write(root.join("notes.txt"), "mine").unwrap();
        crate::init::init(root).unwrap();
        let ws = Workspace::at(root);
        let mut r = RealRunner::new(&ws).unwrap();
        r.prepare("prism/plan-x").unwrap();
        assert_eq!(git(&["rev-parse", "--abbrev-ref", "HEAD"]), "prism/plan-x");
        assert_eq!(
            git(&["rev-parse", "HEAD~1"]),
            head,
            "the branch starts at the project's HEAD"
        );
        assert_eq!(git(&["log", "-1", "--format=%s"]), "Before the plan build");
        assert!(git(&["ls-files"]).contains("notes.txt"));
        assert!(
            !git(&["ls-files"]).contains(".prism"),
            "Prism's own files stay out"
        );
        // The project's own tests are untouched.
        assert_eq!(
            std::fs::read_to_string(root.join("tests/test_a.py")).unwrap(),
            "def test_a(): pass\n"
        );
    }
    fn dep_plan(deps: &[&str]) -> (tempfile::TempDir, Workspace, String) {
        let mut a = tk("T01", &[]);
        a.deps = deps.iter().map(|s| s.to_string()).collect();
        let (d, ws, id) = setup(vec![a, tk("T02", &[])]);
        (d, ws, id)
    }

    fn script_with_dep() -> ScriptRunner {
        let mut r = ScriptRunner::default();
        r.dependency_files
            .insert("T01".into(), vec!["Cargo.lock".into()]);
        r
    }

    #[test]
    fn a_card_that_adds_a_dependency_its_ticket_did_not_name_needs_you() {
        let (_d, ws, id) = dep_plan(&[]);
        let mut r = script_with_dep();
        build(&ws, &id, &mut r, &Ctl::quiet(), 10_000).unwrap();
        let p = Plan::load(&ws, &id).unwrap();
        let c = p.card("T01");
        assert_eq!(c.status, Status::NeedsAttention);
        assert_eq!(
            c.reason,
            "This card added a dependency its ticket did not ask for: Cargo.lock. Keep it or undo it?"
        );
        assert!(
            !c.commit.is_empty(),
            "the work is committed, so undo can revert it"
        );
        assert_eq!(c.dep_files, vec!["Cargo.lock".to_string()]);
        // The cards that do not wait on it still run.
        assert_eq!(p.card("T02").status, Status::Done);
        // Keeping it makes the card done.
        let mut p = p;
        assert!(p.keep_dependency("T01"));
        assert_eq!(p.card("T01").status, Status::Done);
        assert!(p.card("T01").dep_files.is_empty());
        assert!(!p.keep_dependency("T01"), "only a held card can be kept");
    }

    #[test]
    fn a_ticket_that_names_its_dependencies_may_change_them() {
        let (_d, ws, id) = dep_plan(&["serde"]);
        let mut r = script_with_dep();
        build(&ws, &id, &mut r, &Ctl::quiet(), 10_000).unwrap();
        assert_eq!(status(&ws, &id, "T01"), Status::Done);
    }

    #[test]
    fn a_card_that_changes_no_dependency_is_green_as_before() {
        let (_d, ws, id) = dep_plan(&[]);
        let mut r = ScriptRunner::default();
        build(&ws, &id, &mut r, &Ctl::quiet(), 10_000).unwrap();
        assert_eq!(status(&ws, &id, "T01"), Status::Done);
    }

    #[test]
    fn the_mission_is_on_every_cards_prompt() {
        let mut t = tk("T01", &[]);
        t.title = "Sidebar".into();
        let with = card_request(&t, "Mission: a notes app\nNot doing: sync");
        assert!(
            with.starts_with("Mission: a notes app\nNot doing: sync\n\nBuild this card"),
            "{with}"
        );
        assert!(!card_request(&t, "").contains("Mission"));
        let mut p = Plan::new("x");
        p.agent_said("Stage: areas\nMission: a notes app\nNot doing: sync\nNot doing: sharing");
        assert_eq!(
            crate::plan::mission_text(&p).unwrap(),
            "Mission: a notes app\nNot doing: sync\nNot doing: sharing"
        );
    }

    #[test]
    fn the_real_runner_sees_a_changed_dependency_table_and_undo_reverts_it() {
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
        let toml = "[package]\nname = \"x\"\nversion = \"0.1.0\"\n[dependencies]\nserde = \"1\"\n";
        std::fs::write(root.join("Cargo.toml"), toml).unwrap();
        std::fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-qm", "the project"]);
        crate::init::init(root).unwrap();
        let ws = Workspace::at(root);
        let mut r = RealRunner::new(&ws).unwrap();
        r.prepare("prism/plan-x").unwrap();
        // A version bump and a new source file are no dependency change.
        std::fs::write(root.join("Cargo.toml"), toml.replace("0.1.0", "0.2.0")).unwrap();
        std::fs::write(root.join("new.rs"), "\n").unwrap();
        std::fs::write(root.join("new.lock"), "\n").unwrap();
        assert!(r.dependency_files().is_empty());
        // A new dependency and a new lockfile (the project's start) is one.
        std::fs::write(root.join("Cargo.toml"), format!("{toml}anyhow = \"1\"\n")).unwrap();
        std::fs::write(root.join("Cargo.lock"), "lock\n").unwrap();
        assert_eq!(r.dependency_files(), vec!["Cargo.toml".to_string()]);
        // The undo reverts the card's commit.
        let mut p = Plan::new("x");
        p.tickets = vec![tk("T01", &[])];
        let c = r.commit(&p.tickets[0]).unwrap();
        p.hold_dependency("T01", &["Cargo.toml".into()], "why", &c, "ok");
        p.save(&ws).unwrap();
        undo_dependency(&ws, &p.id, "T01").unwrap();
        assert!(!std::fs::read_to_string(root.join("Cargo.toml"))
            .unwrap()
            .contains("anyhow"));
        let p = Plan::load(&ws, &p.id).unwrap();
        assert_eq!(p.card("T01").status, Status::NotStarted);
        assert!(p.card("T01").dep_files.is_empty());
        assert!(p.tickets[0].acceptance.contains("Add no dependency"));
    }
}
