//! The rpc methods of "Plan it with me", its cards and its build: the same core functions the
//! desktop window calls (`prism_core::plan`, `cards`, `build`), with the plan file as the one
//! source of truth. A turn of the interview, a card question and a build run on the server; a
//! build goes on when the client goes away and is seen again by `plan.get`.

use prism_core::build::{self, Ctl, End};
use prism_core::cards::{area_target, Aside, Status, SPLIT_OVER};
use prism_core::plan::{self, Block, Depth, Mode, Plan, State};
use prism_core::rpc::{ErrorKind, RpcError};
use prism_core::workspace::{check_name, Workspace};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

type Res = Result<Value, RpcError>;
type Key = (PathBuf, String);

fn err(kind: ErrorKind, message: impl Into<String>) -> RpcError {
    RpcError::new(kind, message)
}

fn internal(e: impl std::fmt::Display) -> RpcError {
    err(ErrorKind::Internal, format!("{e:#}"))
}

/// Plans with a turn of the interview (or a card question) running in this process.
static BUSY: Mutex<BTreeSet<Key>> = Mutex::new(BTreeSet::new());

/// A build of this process: its control while it runs, how it ended after.
#[derive(Default)]
struct Slot {
    ctl: Option<Arc<Ctl>>,
    end: Option<Result<End, String>>,
    /// The build stopped on these uncommitted files (the person commits them first).
    uncommitted: Vec<String>,
}

static BUILDS: Mutex<Option<HashMap<Key, Slot>>> = Mutex::new(None);

fn with_builds<R>(f: impl FnOnce(&mut HashMap<Key, Slot>) -> R) -> R {
    let mut g = BUILDS.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(HashMap::new))
}

fn key(ws: &Workspace, id: &str) -> Key {
    (ws.root.clone(), id.to_string())
}

fn building(ws: &Workspace, id: &str) -> Option<Arc<Ctl>> {
    with_builds(|b| b.get(&key(ws, id)).and_then(|s| s.ctl.clone()))
}

/// Held while a turn runs: the plan shows as busy and a second turn is refused.
struct Busy(Key);

impl Busy {
    fn take(ws: &Workspace, id: &str) -> Result<Self, RpcError> {
        let k = key(ws, id);
        if !BUSY
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(k.clone())
        {
            return Err(err(
                ErrorKind::BadParams,
                "the interviewer is still answering this plan; wait for it",
            ));
        }
        Ok(Busy(k))
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

fn is_busy(ws: &Workspace, id: &str) -> bool {
    BUSY.lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&key(ws, id))
}

/// The `plan` parameter: a saved plan of the workspace.
pub fn plan_id(raw: &str, ws: &Workspace) -> Result<String, RpcError> {
    check_name(raw).map_err(|e| err(ErrorKind::BadParams, format!("{e:#}")))?;
    if Plan::load(ws, raw).is_none() {
        return Err(err(ErrorKind::NotFound, format!("no plan {raw}")));
    }
    Ok(raw.to_string())
}

fn load(ws: &Workspace, id: &str) -> Result<Plan, RpcError> {
    Plan::load(ws, id).ok_or_else(|| err(ErrorKind::NotFound, format!("no plan {id}")))
}

fn mode_word(m: Mode) -> &'static str {
    m.word()
}

fn depth_word(d: Depth) -> &'static str {
    match d {
        Depth::Thorough => "thorough",
        Depth::Quick => "quick",
    }
}

fn status_word(s: Status) -> &'static str {
    match s {
        Status::NotStarted => "not_started",
        Status::InProgress => "in_progress",
        Status::NeedsAttention => "needs_you",
        Status::Done => "done",
    }
}

// ---- the start screen ---------------------------------------------------------------------

/// The plans of the workspace, newest first, with what the start screen offers: the modes with
/// this project's depth for each, the depths with what they cost, and the interviewer's model.
pub fn list(ws: &Workspace) -> Res {
    let cfg = prism_core::config::Config::load(ws)
        .map(|c| c.plan)
        .unwrap_or_default();
    let plans: Vec<Value> = Plan::all(ws)
        .into_iter()
        .map(|p| {
            json!({
                "id": p.id,
                "idea": p.idea,
                "mode": mode_word(p.mode),
                "state": if p.finished.is_some() { "done".to_string() } else { p.progress().text() },
                "done": p.finished.is_some(),
                "updated": p.updated,
                "busy": is_busy(ws, &p.id),
                "building": building(ws, &p.id).is_some(),
            })
        })
        .collect();
    Ok(json!({
        "plans": plans,
        "folder": plan::folder(ws).word(),
        // The choices of this folder, in the order shown; a greyed-out one says why.
        "modes": plan::choices(ws).iter().map(|c| json!({
            "value": mode_word(c.mode),
            "label": c.label,
            "enabled": c.enabled,
            "why": c.why,
            "note": c.note,
            "depth": depth_word(cfg.depth_for(c.mode)),
        })).collect::<Vec<_>>(),
        "depths": Depth::ALL.iter().map(|d| json!({
            "value": depth_word(*d),
            "label": d.label(),
            "note": d.note(),
        })).collect::<Vec<_>>(),
        "model": cfg.model,
        "effort": cfg.effort,
    }))
}

// ---- one plan as the page shows it ----------------------------------------------------------

fn blocks(text: &str) -> Vec<Value> {
    plan::parse(text)
        .into_iter()
        .filter_map(|b| match b {
            Block::Stage(_) => None,
            Block::Area { n, of, name } => {
                Some(json!({ "kind": "area", "n": n, "of": of, "name": name }))
            }
            Block::Line { id, text, assumed } => Some(json!({
                "kind": "line", "id": id, "text": plan::shown(&text), "assumed": assumed,
            })),
            Block::Prose(s) => Some(json!({
                "kind": "prose",
                "lines": s.lines().map(|l| json!({
                    "text": l,
                    "q": plan::questions_in(l).first().map(|q| q.n),
                })).collect::<Vec<_>>(),
            })),
            Block::Done { reason, tickets } => Some(json!({
                "kind": "done", "reason": reason, "tickets": tickets.map(|t| t.len()),
            })),
        })
        .collect()
}

/// The status of an area: red when a card needs you, yellow when one runs, green when all are
/// done, grey otherwise (dropped cards do not count).
fn area_status(p: &Plan, cards: &[String]) -> Status {
    let live: Vec<Status> = cards
        .iter()
        .filter(|c| !p.card(c).dropped)
        .map(|c| p.card(c).status)
        .collect();
    if live.contains(&Status::NeedsAttention) {
        Status::NeedsAttention
    } else if live.contains(&Status::InProgress) {
        Status::InProgress
    } else if !live.is_empty() && live.iter().all(|s| *s == Status::Done) {
        Status::Done
    } else {
        Status::NotStarted
    }
}

fn cards_view(p: &Plan) -> Value {
    let areas: Vec<Value> = p
        .areas_with_cards(true)
        .into_iter()
        .map(|a| {
            let st = area_status(p, &a.cards);
            json!({
                "n": a.n,
                "name": a.name,
                "status": status_word(st),
                "status_label": st.label(),
                "done": a.cards.iter().filter(|c| p.card(c).status == Status::Done).count(),
                "all_done": p.area_done(a.n),
                "queued": p.queued(&area_target(a.n)),
                "cards": a.cards,
            })
        })
        .collect();
    let mut cards = serde_json::Map::new();
    for t in &p.tickets {
        let c = p.card(&t.id);
        cards.insert(
            t.id.clone(),
            json!({
                "id": t.id,
                "title": t.title,
                "acceptance": t.acceptance,
                "spec": t.spec,
                "est_lines": t.est_lines,
                "status": status_word(c.status),
                "status_label": c.status.label(),
                "held": c.held,
                "dropped": c.dropped,
                "archived": c.archived,
                "fix_of": c.fix_of,
                "reason": c.reason,
                "waiting_on": c.waiting_on,
                "commit": c.commit,
                "evidence": c.evidence,
                "detail": c.detail,
                "next": p.next_card == t.id,
                "queued": p.queued(&t.id),
                "can_up": p.can_move(&t.id, -1),
                "can_down": p.can_move(&t.id, 1),
                "can_split": t.est_lines > SPLIT_OVER,
                "comments": p.comments.iter().filter(|m| m.target == t.id)
                    .map(|m| json!({ "text": m.text, "rolled_in": m.rolled_in })).collect::<Vec<_>>(),
            }),
        );
    }
    let order = p.build_order();
    let done = order
        .iter()
        .filter(|t| p.card(&t.id).status == Status::Done)
        .count();
    json!({
        "areas": areas,
        "cards": cards,
        "total": order.len(),
        "done": done,
        // A build has run (an import's built cards are done without one).
        "started": p.build_started(),
        "can_build": order.iter().any(|t| p.card(&t.id).status != Status::Done),
        "has_archived": p.cards.values().any(|c| c.archived),
        "build_note": p.build_note,
    })
}

fn view(ws: &Workspace, p: &Plan) -> Value {
    let pr = p.progress();
    let messages: Vec<Value> = p
        .messages
        .iter()
        .map(|m| {
            if m.agent {
                json!({ "agent": true, "text": m.text, "blocks": blocks(&m.text) })
            } else {
                json!({ "agent": false, "note": m.note, "text": m.text })
            }
        })
        .collect();
    let lines: Vec<Value> = p
        .lines
        .values()
        .map(|l| {
            json!({
                "id": l.id, "area": l.area, "area_name": l.area_name, "text": plan::shown(&l.text),
                "assumed": l.assumed, "state": l.state, "answer": l.answer, "unsent": l.unsent,
            })
        })
        .collect();
    let items: Vec<Value> = p
        .items()
        .into_iter()
        .map(|i| json!({ "n": i.n, "text": i.text, "line": i.line }))
        .collect();
    let started = p.cards.values().any(|c| {
        !c.commit.is_empty() || matches!(c.status, Status::InProgress | Status::NeedsAttention)
    });
    let (running, stopping, end) = with_builds(|b| match b.get(&key(ws, &p.id)) {
        Some(s) => (
            s.ctl.is_some(),
            s.ctl.as_ref().is_some_and(|c| c.stopping()),
            s.end.clone().map(|e| (e, s.uncommitted.clone())),
        ),
        None => (false, false, None),
    });
    let end = match end {
        None => Value::Null,
        Some((Ok(End::Finished), _)) => json!({ "end": "finished" }),
        Some((Ok(End::Stopped), _)) => json!({ "end": "stopped" }),
        Some((Ok(End::NeedsYou), _)) => json!({ "end": "needs_you" }),
        Some((Err(e), files)) if !files.is_empty() => {
            json!({ "end": "uncommitted", "error": e, "files": files })
        }
        Some((Err(e), _)) => json!({ "end": "error", "error": e }),
    };
    json!({
        "id": p.id,
        "idea": p.idea,
        "mode": mode_word(p.mode),
        "mode_label": p.mode.label(),
        "depth": depth_word(p.depth),
        "depth_label": p.depth.label(),
        "progress": {
            "text": pr.text(),
            "stage": if pr.done { "" } else { plan::stage_label(&pr.stage) },
            "unsettled_assumed": pr.unsettled_assumed,
            "done": pr.done,
        },
        "cost": p.cost_line(),
        "busy": is_busy(ws, &p.id),
        "phase": if p.phase() == plan::Phase::Questions { "questions" } else { "lines" },
        "items": items,
        "last_lines": p.last_message_lines(),
        "lines": lines,
        "messages": messages,
        "finished": p.finished.as_ref().map(|f| json!({
            "reason": plan::shown(&f.reason),
            "tickets": f.tickets,
            "files": f.files,
            "note": plan::shown(&f.note),
        })),
        "app": p.app,
        "import": p.import.as_ref().map(|g| json!({
            "listed": g.listed, "skipped": g.skipped, "docs": g.docs, "issues": !g.issues.is_empty(),
            "no_issues": g.no_issues,
        })),
        "draft": p.draft.as_ref().map(|d| json!({
            "reason": plan::shown(&d.reason),
            "built": d.tickets.iter().filter(|t| t.done).count(),
            "todo": d.tickets.iter().filter(|t| !t.done).count(),
            "cards": d.tickets.iter().map(|t| json!({
                "id": t.id, "title": t.title, "done": t.done, "lines": t.lines,
            })).collect::<Vec<_>>(),
        })),
        "cards_started": started,
        "cards": if p.finished.is_some() { cards_view(p) } else { Value::Null },
        "build": { "running": running, "stopping": stopping, "last": end },
    })
}

/// One plan as the page shows it. With no build running here, a card left "in progress" by a
/// Prism that was closed goes back to waiting (the window does the same).
pub fn get(ws: &Workspace, id: &str) -> Res {
    let p = {
        let _g = build::lock();
        let mut p = load(ws, id)?;
        if building(ws, id).is_none() && !build::running(ws, id) && !is_busy(ws, id) && p.recover()
        {
            p.save(ws).map_err(internal)?;
        }
        p
    };
    Ok(view(ws, &p))
}

// ---- the interview --------------------------------------------------------------------------

/// Run one turn on this thread, streaming the agent's text to `on_text`; the page gets the plan
/// as it is after the turn, and the plain error when the turn went wrong.
fn run_turn(ws: &Workspace, mut p: Plan, message: &str, on_text: &mut dyn FnMut(&str)) -> Res {
    let _busy = Busy::take(ws, &p.id)?;
    let r = plan::turn(ws, &mut p, message, None, on_text);
    let error = match r {
        Ok(t) => t.error,
        Err(e) => Some(format!("{e:#}")),
    };
    if error.is_some() {
        let _ = p.save(ws);
    }
    drop(_busy);
    // What the turn saved, which is what the page shows.
    let p = Plan::load(ws, &p.id).unwrap_or(p);
    Ok(json!({ "plan": view(ws, &p), "error": error }))
}

/// Start a plan from one line: the depth chosen, else this project's default for the mode. The
/// folder's rules apply (a greyed-out choice is refused with its reason; a new app where there is
/// a plan is an app-sized feature); a feature or a fix in a folder with no plan runs a quick
/// import first. An import's line is an optional note for the agent.
pub fn start(
    ws: &Workspace,
    idea: &str,
    mode: &str,
    depth: Option<&str>,
    app: bool,
    opts: prism_core::import::Options,
    on_text: &mut dyn FnMut(&str),
) -> Res {
    let idea = idea.trim();
    let mode = Mode::parse(mode).ok_or_else(|| {
        err(
            ErrorKind::BadParams,
            "`mode` is new, feature, bug or import",
        )
    })?;
    if idea.is_empty() && mode != Mode::Import {
        return Err(err(
            ErrorKind::BadParams,
            "`idea` says what to build in a line",
        ));
    }
    if let Some(c) = plan::choices(ws)
        .into_iter()
        .find(|c| c.mode == mode && !c.enabled)
    {
        return Err(err(ErrorKind::BadParams, c.why));
    }
    let depth = match depth {
        Some(d) if !d.is_empty() => Some(
            Depth::parse(d)
                .ok_or_else(|| err(ErrorKind::BadParams, "`depth` is thorough or quick"))?,
        ),
        _ => None,
    };
    let (m, _) =
        plan::start_mode(ws, mode, app).map_err(|e| err(ErrorKind::BadParams, format!("{e:#}")))?;
    if matches!(m, Mode::Feature | Mode::Bug) && plan::folder(ws) == plan::Folder::Unplanned {
        plan::quick_import(ws, None, on_text).map_err(internal)?;
    }
    let p = plan::new_plan(ws, idea, mode, depth, app, &opts).map_err(internal)?;
    let first = p.idea.clone();
    run_turn(ws, p, &first, on_text)
}

/// Accept an import's draft: its cards are saved, the built ones done.
pub fn accept(ws: &Workspace, id: &str) -> Res {
    if is_busy(ws, id) {
        return Err(err(
            ErrorKind::BadParams,
            "the interviewer is still answering this plan; wait for it",
        ));
    }
    let _g = build::lock();
    let mut p = load(ws, id)?;
    plan::accept_draft(ws, &mut p).map_err(|e| err(ErrorKind::BadParams, format!("{e:#}")))?;
    Ok(view(ws, &p))
}

// ---- the board ------------------------------------------------------------------------------

/// The Board: every card of the project's finished plans by stage, with the groups and the main
/// plan's summary.
pub fn board(ws: &Workspace) -> Res {
    use prism_core::board::{self, Column};
    let b = board::board(ws, &|id| building(ws, id).is_some());
    let running: Vec<&str> = b
        .groups
        .iter()
        .filter(|g| building(ws, &g.plan).is_some() || build::running(ws, &g.plan))
        .map(|g| g.plan.as_str())
        .collect();
    Ok(json!({
        "summary": b.summary.as_ref().map(|s| json!({
            "plan": s.plan,
            "title": plan::shown(&s.title),
            "about": plan::shown(&s.about),
            "lines": s.lines,
            "areas": s.areas.iter().map(|(n, k)| json!({ "name": n, "lines": k })).collect::<Vec<_>>(),
        })),
        "groups": b.groups.iter().map(|g| json!({
            "plan": g.plan, "label": g.label, "mode": mode_word(g.mode), "app": g.app,
            "total": g.total, "done": g.done, "building": running.contains(&g.plan.as_str()),
        })).collect::<Vec<_>>(),
        "columns": Column::ALL.iter().map(|c| json!({
            "key": c.key(),
            "label": c.label(),
            "cards": b.column(*c).iter().map(|k| json!({
                "plan": k.plan, "id": k.id, "title": k.title, "area": k.area,
                "held": k.held, "next": k.next, "reason": k.reason,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "building": !running.is_empty(),
        "text": board::text(ws, &b),
    }))
}

/// Send what was typed (with the answers clicked since the last turn).
pub fn send(ws: &Workspace, id: &str, typed: &str, on_text: &mut dyn FnMut(&str)) -> Res {
    if is_busy(ws, id) {
        return Err(err(
            ErrorKind::BadParams,
            "the interviewer is still answering this plan; wait for it",
        ));
    }
    let mut p = load(ws, id)?;
    if p.finished.is_some() {
        return Err(err(ErrorKind::BadParams, "this plan is done"));
    }
    if typed.trim().is_empty() && !p.has_unsent() {
        return Err(err(ErrorKind::BadParams, "there is nothing to send"));
    }
    let message = p.compose(typed);
    run_turn(ws, p, &message, on_text)
}

/// A click on one line (Confirm, Change with its new words, Agent's call), or Confirm for every
/// open line of the last message. Kept with the plan; it goes with the next message.
pub fn answer(ws: &Workspace, id: &str, line: Option<u64>, state: &str, text: &str) -> Res {
    if is_busy(ws, id) {
        return Err(err(
            ErrorKind::BadParams,
            "the interviewer is still answering this plan; wait for it",
        ));
    }
    let mut p = load(ws, id)?;
    let state = match state {
        "confirmed" => State::Confirmed,
        "changed" => State::Changed,
        "your_call" | "agents_call" => State::YourCall,
        _ => {
            return Err(err(
                ErrorKind::BadParams,
                "`state` is confirmed, changed or agents_call",
            ))
        }
    };
    match line {
        None if state == State::Confirmed => p.confirm_open_in_last(),
        None => {
            return Err(err(
                ErrorKind::BadParams,
                "`line` is needed unless every open line is confirmed",
            ))
        }
        Some(n) => {
            if state == State::Changed && text.trim().is_empty() {
                return Err(err(ErrorKind::BadParams, "`text` says what it should say"));
            }
            let n = u32::try_from(n).map_err(|_| err(ErrorKind::BadParams, "no such line"))?;
            if !p.answer_line(n, state, text) {
                return Err(err(ErrorKind::NotFound, format!("no line {n}")));
            }
        }
    }
    p.save(ws).map_err(internal)?;
    Ok(view(ws, &p))
}

// ---- the cards ------------------------------------------------------------------------------

/// One action on a card or an area, the way the window's menus and dialogs do it, on the plan
/// file under the build's lock. Returns the plan and a plain sentence about what changed.
pub fn act(ws: &Workspace, id: &str, a: &Value) -> Res {
    let s = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let card = s("card");
    let what = s("act");
    let on = a.get("on").and_then(Value::as_bool).unwrap_or(true);
    let area = a.get("area").and_then(Value::as_u64).unwrap_or(0) as u32;
    let mut start = false;
    let notice = {
        let _g = build::lock();
        let mut p = load(ws, id)?;
        let need = |p: &Plan| -> Result<(), RpcError> {
            if p.ticket(&card).is_none() {
                return Err(err(ErrorKind::NotFound, format!("no card {card:?}")));
            }
            Ok(())
        };
        let n = match what.as_str() {
            "do_next" => {
                need(&p)?;
                p.do_next(&card);
                format!("{card} will be done next.")
            }
            // The Board's Build: this card next, and the plan's build starts (or goes on).
            "build_card" => {
                need(&p)?;
                p.do_next(&card);
                start = true;
                format!("{card} is built next.")
            }
            "move" => {
                need(&p)?;
                let step = a.get("step").and_then(Value::as_i64).unwrap_or(0) as i32;
                if !p.move_card(&card, step) {
                    return Err(err(
                        ErrorKind::BadParams,
                        if p.running(&card) {
                            prism_core::plan::Plan::running_message()
                        } else {
                            "that card cannot move that way".into()
                        },
                    ));
                }
                format!("{card} moved.")
            }
            "move_to" => {
                need(&p)?;
                let before = a.get("before").and_then(Value::as_str);
                if !p.move_to(&card, area, before) {
                    return Err(err(
                        ErrorKind::BadParams,
                        if p.running(&card) {
                            prism_core::plan::Plan::running_message()
                        } else {
                            "that card cannot move there".into()
                        },
                    ));
                }
                format!("{card} moved.")
            }
            "hold" => {
                need(&p)?;
                if !p.hold(&card, on) {
                    return Err(err(
                        ErrorKind::BadParams,
                        prism_core::templates::message(Some(ws), "card_started", &[]),
                    ));
                }
                if on {
                    format!("{card} is on hold; the build skips it.")
                } else {
                    format!("{card} is back in the build.")
                }
            }
            "drop" => {
                need(&p)?;
                if !p.drop_card(&card) {
                    return Err(err(
                        ErrorKind::BadParams,
                        prism_core::templates::message(Some(ws), "card_started", &[]),
                    ));
                }
                format!("{card} is dropped; the build skips it.")
            }
            "mark_done" => {
                need(&p)?;
                p.mark_done(&card);
                format!("{card} is marked done.")
            }
            "archive" => {
                need(&p)?;
                p.archive(&card, on);
                if on {
                    format!("{card} is archived. Show archived brings it back.")
                } else {
                    format!("{card} is back in the list.")
                }
            }
            "archive_area" => {
                let k = p.archive_area(area);
                format!("{k} done card{} archived.", if k == 1 { "" } else { "s" })
            }
            "retry" => {
                need(&p)?;
                p.stop_card(&card);
                start = true;
                format!("{card} will be tried again.")
            }
            "stop_card" => {
                need(&p)?;
                p.stop_card(&card);
                format!("{card} is back to waiting.")
            }
            "edit" => {
                need(&p)?;
                p.edit_card(&card, &s("title"), &s("acceptance"), &s("spec"))
                    .map_err(|e| err(ErrorKind::BadParams, e.to_string()))?;
                format!("{card} changed.")
            }
            "comment" => {
                let text = s("text");
                if text.trim().is_empty() {
                    return Err(err(ErrorKind::BadParams, "`text` is the comment"));
                }
                let target = if card.is_empty() {
                    area_target(area)
                } else {
                    need(&p)?;
                    card.clone()
                };
                p.comment(&target, &text);
                let label = s("label");
                format!(
                    "Comment on {} is waiting for a natural break in the work.",
                    if label.is_empty() { &target } else { &label }
                )
            }
            "reopen" => {
                need(&p)?;
                if s("text").trim().is_empty() {
                    return Err(err(ErrorKind::BadParams, "`text` says what is wrong"));
                }
                let was_red = p.card(&card).status == Status::NeedsAttention;
                if !p.reopen(&card, &s("text")) {
                    return Err(err(ErrorKind::BadParams, "that card cannot be reopened"));
                }
                start = was_red;
                if was_red {
                    format!("{card} is reopened as a fix and will be tried again.")
                } else {
                    format!("{card} is reopened as a fix.")
                }
            }
            "add" | "split" => {
                let cards: Vec<plan::Ticket> =
                    serde_json::from_value(a.get("cards").cloned().unwrap_or(Value::Null))
                        .map_err(|_| err(ErrorKind::BadParams, "`cards` is the proposed list"))?;
                if what == "add" {
                    if cards.is_empty() {
                        return Err(err(ErrorKind::BadParams, "no card to add"));
                    }
                    format!("Added {}.", p.add_cards(area, cards).join(", "))
                } else {
                    need(&p)?;
                    if cards.len() < 2 {
                        return Err(err(
                            ErrorKind::BadParams,
                            "a split needs two pieces or more",
                        ));
                    }
                    let ids = p.split(&card, cards);
                    format!("{card} is now {}.", ids.join(", "))
                }
            }
            "stop_now" => {
                if let Some(c) = building(ws, id) {
                    c.stop_now();
                }
                String::new()
            }
            other => {
                return Err(err(
                    ErrorKind::BadParams,
                    format!("`act` {other:?} is not a card action"),
                ))
            }
        };
        p.save(ws).map_err(internal)?;
        p.write_outputs(ws).map_err(internal)?;
        n
    };
    if start {
        start_build(ws, id)?;
    }
    let p = load(ws, id)?;
    Ok(json!({ "plan": view(ws, &p), "notice": notice }))
}

/// A question about a card or an area (Ask why), one more card (Add card here), or the pieces of
/// a card that is too big (Split): the agent's answer and its proposed cards. Nothing in the plan
/// changes but what the question cost; `cards.act` takes the cards in once the person agrees.
pub fn ask(ws: &Workspace, id: &str, kind: &str, card: Option<&str>, area: u32, text: &str) -> Res {
    let kind = match kind {
        "why" => Aside::Why,
        "add" => Aside::Add,
        "split" => Aside::Split,
        _ => return Err(err(ErrorKind::BadParams, "`kind` is why, add or split")),
    };
    let mut p = load(ws, id)?;
    if let Some(c) = card {
        if p.ticket(c).is_none() {
            return Err(err(ErrorKind::NotFound, format!("no card {c:?}")));
        }
    }
    let said = if kind == Aside::Split {
        "Split this card."
    } else {
        text
    };
    if said.trim().is_empty() {
        return Err(err(ErrorKind::BadParams, "`text` is the question"));
    }
    let before = p.cost;
    let r = p.card_turn(ws, kind, card, area, said);
    let spent = p.cost - before;
    if spent > 0.0 {
        let _g = build::lock();
        if let Some(mut now) = Plan::load(ws, id) {
            now.cost += spent;
            now.save(ws).map_err(internal)?;
        }
    }
    let pr = r.map_err(internal)?;
    Ok(json!({ "text": pr.text, "cards": pr.cards }))
}

// ---- the build ------------------------------------------------------------------------------

fn start_build(ws: &Workspace, id: &str) -> Result<bool, RpcError> {
    let k = key(ws, id);
    let ctl = Ctl::new();
    let fresh = with_builds(|b| {
        let slot = b.entry(k.clone()).or_default();
        if slot.ctl.is_some() {
            return false;
        }
        slot.ctl = Some(ctl.clone());
        slot.end = None;
        slot.uncommitted.clear();
        true
    });
    if !fresh {
        return Ok(false);
    }
    let ws = ws.clone();
    let id = id.to_string();
    std::thread::spawn(move || {
        let r = (|| -> anyhow::Result<End> {
            let over =
                prism_core::setup::Setup::load(&ws).map_or(300, |s| s.config.build.split_over);
            let mut runner = build::make_runner(&ws)?;
            build::build(&ws, &id, &mut *runner, &ctl, over)
        })();
        with_builds(|b| {
            let slot = b.entry(k).or_default();
            slot.ctl = None;
            if let Err(e) = &r {
                if let Some(u) = prism_core::gitguard::refusal(e) {
                    slot.uncommitted = u.files.clone();
                }
            }
            slot.end = Some(r.map_err(|e| format!("{e:#}")));
        });
    });
    Ok(true)
}

/// Build the finished plan card by card on this computer; it goes on when the page goes away.
pub fn build_start(ws: &Workspace, id: &str) -> Res {
    let p = load(ws, id)?;
    if p.finished.is_none() {
        return Err(err(ErrorKind::BadParams, "this plan is not done yet"));
    }
    // Nothing starts on the person's uncommitted changes (`git.commit_mine` commits them).
    if let Err(e) = prism_core::gitguard::require_clean(&ws.root) {
        return Err(err(ErrorKind::BadParams, format!("{e:#}")));
    }
    let started = start_build(ws, id)?;
    Ok(json!({ "started": started }))
}

/// Stop after the card that runs (`now`: stop the run that is going; its card goes back to
/// waiting).
pub fn build_stop(ws: &Workspace, id: &str, now: bool) -> Res {
    let Some(c) = building(ws, id) else {
        return Ok(json!({ "stopping": false }));
    };
    if now {
        c.stop_now();
    } else {
        c.stop_after_card();
    }
    Ok(json!({ "stopping": true }))
}

#[test]
fn stale_hold_and_drop_do_not_claim_success() {
    let dir = tempfile::tempdir().unwrap();
    let ws = Workspace::at(dir.path());
    let mut p = Plan::new("Notes");
    p.tickets.push(plan::Ticket {
        id: "T01".into(),
        ..Default::default()
    });
    p.mark_done("T01");
    p.save(&ws).unwrap();
    for action in ["hold", "drop"] {
        assert!(act(&ws, &p.id, &json!({"act": action, "card": "T01"})).is_err());
    }
}
