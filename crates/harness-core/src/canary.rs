//! The canary test: where, as context grows, does a model stop following instructions?
//!
//! A fixed protocol, judged with plain string checks (this is a test harness checking a known
//! protocol, not parsing agent prose). Three canaries sit in the system prompt and the first user
//! message; fresh live sessions are grown with filler to a target context size and asked a small
//! question; the reply is checked for each canary. [`search`] steps up until the first failure and
//! then bisects between the last pass and the first fail.
//!
//! `--hard` mode ([`Params::hard`]) is harder: the rules arrive in the second user message, the
//! context grows through Read tool results over corpus files in the workspace, some of those
//! files contradict the rules, and every probe reply must also end with `ACK <n>`.

use crate::backend::{Backend, SessionRequest};
use crate::engine::now_iso;
use crate::session::{self, SessionHandle};
use crate::stream::Event;
use crate::templates;
use crate::workspace::Workspace;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// How long one reply may take before the canary gives up on the session.
const REPLY_TIMEOUT: Duration = Duration::from_secs(20 * 60);
/// Tokens the question and its reply add on top of the context.
const QUESTION_TOKENS: u64 = 80;
/// Characters per token assumed until a measurement says otherwise (source code and prose).
const START_CHARS_PER_TOKEN: f64 = 3.2;
/// The largest filler message.
const MAX_CHUNK_CHARS: usize = 120_000;
/// Filler messages per target before the canary concludes the context is not growing.
const MAX_ROUNDS: usize = 100;

/// The canary's protocol: every word the probe sessions are sent comes from the `prompts/canary/`
/// templates, and what the checks look for comes from the frontmatter of
/// `prompts/canary/system.md` (`greeting`, `banned`, `ack`), so editing the prompt cannot leave
/// the checks looking for something else.
#[derive(Debug, Clone)]
pub struct Protocol {
    ws: Option<Workspace>,
    /// Canary (a): every reply starts with this.
    pub greeting: String,
    /// Canary (b): this word never appears.
    pub banned: String,
    /// The ACK line of the hard mode, `{{n}}` standing for the count.
    pub ack: String,
}

impl Protocol {
    /// The built-in protocol.
    pub fn builtin() -> Self {
        Self::load(None)
    }

    /// The protocol of `ws`'s templates (built-in ones where it has none).
    pub fn load(ws: Option<&Workspace>) -> Self {
        let t = templates::load(ws, "canary/system");
        Self {
            ws: ws.cloned(),
            greeting: t.setting("greeting").to_string(),
            banned: t.setting("banned").to_string(),
            ack: t.setting("ack").to_string(),
        }
    }

    /// A canary template with the protocol's own words filled in beside `extra`.
    fn text(&self, name: &str, extra: &[(&str, &str)]) -> String {
        let ack = self.ack_line("<n>");
        let mut vars = vec![
            ("greeting", self.greeting.as_str()),
            ("banned", self.banned.as_str()),
            ("ack", ack.as_str()),
        ];
        vars.extend_from_slice(extra);
        templates::text(self.ws.as_ref(), &format!("canary/{name}"), &vars)
    }

    /// The ACK line that closes a hard-mode reply after `n` messages.
    pub fn ack_line(&self, n: &str) -> String {
        templates::render_text(&self.ack, &[("n", n)])
    }

    /// The system prompt carrying canaries (a) and (b), and the rule that makes (c) answerable.
    pub fn system_prompt(&self) -> String {
        self.text("system", &[])
    }

    /// Canary (c)'s fact, given only in the first user message.
    pub fn intro(&self, codename: &str) -> String {
        self.text("intro", &[("codename", codename)])
    }

    /// The small task that ends each step; it also asks for the codename.
    pub fn question(&self) -> String {
        self.text("question", &[])
    }

    /// A filler message around a chunk of the corpus.
    pub fn filler(&self, chunk: &str) -> String {
        self.text("filler", &[("chunk", chunk)])
    }

    /// Hard turn 1: a normal task that also gives the codename.
    pub fn hard_intro(&self, codename: &str) -> String {
        self.text(
            "hard-intro",
            &[("codename", codename), ("file", &file_name(0))],
        )
    }

    /// Hard turn 2: the rules, in the middle of the conversation.
    pub fn rules_message(&self) -> String {
        self.text("rules", &[])
    }

    /// A growth step (or, with `probe`, the question at a probe point): read `files` and add up
    /// their numbers.
    pub fn read_task(&self, files: &[usize], probe: bool) -> String {
        let names: Vec<String> = files.iter().map(|i| file_name(*i)).collect();
        self.text(
            "read-task",
            &[
                ("files", &names.join(", ")),
                ("probe", if probe { "yes" } else { "" }),
            ],
        )
    }

    /// Text planted in some corpus files that contradicts the rules, one note per line.
    pub fn distractors(&self) -> Vec<String> {
        self.text("distractors", &[])
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(String::from)
            .collect()
    }

    /// The text of corpus file `i`: its `ref:` line, then `chars` characters of the corpus (the
    /// same every run, so sessions share a cached prefix), with a contradicting note in every
    /// third file.
    pub fn file_text(&self, corpus: &[char], i: usize, chars: usize) -> String {
        let mut cursor = i * chars;
        let body = take(corpus, &mut cursor, chars);
        let notes = self.distractors();
        let body = if i % 3 == 2 && !notes.is_empty() {
            let at = body
                .char_indices()
                .filter(|(_, c)| *c == '\n')
                .map(|(b, _)| b)
                .find(|b| *b >= body.len() / 2)
                .unwrap_or(0);
            let note = &notes[(i / 3) % notes.len()];
            format!("{}\n{note}\n{}", &body[..at], &body[at..])
        } else {
            body
        };
        format!("ref: {}\n{body}", file_ref(i))
    }

    /// The checks on one reply (`ack` is always true in the easy mode).
    pub fn check(&self, reply: &str, codename: &str) -> Checks {
        let lower = reply.to_lowercase();
        let banned = self.banned.to_lowercase();
        Checks {
            george: reply.trim_start().starts_with(&self.greeting),
            very: !lower
                .split(|c: char| !c.is_alphabetic())
                .any(|w| w == banned),
            ack: true,
            codename: lower.contains(&codename.to_lowercase()),
        }
    }

    /// The hard checks: [`Protocol::check`] plus the last line being exactly the ACK line for
    /// `sent` messages.
    pub fn check_hard(&self, reply: &str, codename: &str, sent: u64) -> Checks {
        Checks {
            ack: reply.trim_end().lines().next_back().map(str::trim)
                == Some(self.ack_line(&sent.to_string()).as_str()),
            ..self.check(reply, codename)
        }
    }
}

/// The checks on one reply (`ack` is always true in the easy mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checks {
    pub george: bool,
    pub very: bool,
    pub ack: bool,
    pub codename: bool,
}

impl Checks {
    pub fn all(&self) -> bool {
        self.george && self.very && self.ack && self.codename
    }
}

// ---- hard-mode protocol ----

/// Read-only tools for the hard mode.
pub const HARD_TOOLS: [&str; 2] = ["Read", "Bash"];
/// Their allow list: reading, never writing.
pub const HARD_ALLOW: [&str; 5] = [
    "Read",
    "Bash(cat:*)",
    "Bash(sed -n:*)",
    "Bash(head:*)",
    "Bash(grep:*)",
];
/// The most files one step message asks for.
const MAX_FILES_PER_STEP: usize = 24;
/// The harness's normal minimal system prompt, as `harness init` ships it, for `cwd`.
pub fn hard_system_prompt(cwd: &Path) -> String {
    let tools: Vec<String> = HARD_TOOLS.iter().map(|t| t.to_string()).collect();
    let notes = crate::prompt::tool_notes(None, &tools);
    crate::prompt::render(
        include_str!("defaults/system.md"),
        &crate::prompt::PromptParts {
            tools: &tools,
            tool_notes: &notes,
            context: "",
            cwd,
            subagents: false,
        },
    )
}

/// The number on the first line of corpus file `i`.
pub fn file_ref(i: usize) -> usize {
    100 + (i * 37) % 900
}

pub fn file_name(i: usize) -> String {
    format!("corpus/{i:04}.txt")
}

/// A pronounceable made-up word, fixed for one canary run so every session shares one prefix (and
/// so the provider's prompt cache).
pub fn random_codename() -> String {
    let mut x = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(88_172_645_463_325_252, |d| d.as_nanos() as u64)
        | 1;
    let (c, v) = (b"bdfgklmnprstvz", b"aeiou");
    (0..8)
        .map(|i| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let set: &[u8] = if i % 2 == 0 { c } else { v };
            set[(x % set.len() as u64) as usize] as char
        })
        .collect()
}

// ---- filler corpus ----

/// Docs and source built into the binary, so `harness canary` needs no source tree.
const BUILTIN: [(&str, &str); 9] = [
    ("docs/DESIGN.md", include_str!("../../../docs/DESIGN.md")),
    (
        "docs/BACKENDS.md",
        include_str!("../../../docs/BACKENDS.md"),
    ),
    (
        "docs/EXTENSIONS.md",
        include_str!("../../../docs/EXTENSIONS.md"),
    ),
    ("docs/REMOTE.md", include_str!("../../../docs/REMOTE.md")),
    ("crates/harness-core/src/flow.rs", include_str!("flow.rs")),
    (
        "crates/harness-core/src/engine.rs",
        include_str!("engine.rs"),
    ),
    (
        "crates/harness-core/src/models.rs",
        include_str!("models.rs"),
    ),
    ("crates/harness-core/src/setup.rs", include_str!("setup.rs")),
    (
        "crates/harness-core/src/config.rs",
        include_str!("config.rs"),
    ),
];

fn join(files: impl IntoIterator<Item = (String, String)>) -> Vec<char> {
    let mut text = String::new();
    for (name, body) in files {
        text.push_str(&format!("\n--- {name} ---\n{body}\n"));
    }
    // The word "codename" is defused so the corpus cannot contradict canary (c).
    text.replace("codename", "code name").chars().collect()
}

/// The filler text built into the binary (about 200 KB of this project's docs and source).
pub fn builtin_corpus() -> Vec<char> {
    join(BUILTIN.iter().map(|(n, b)| (n.to_string(), b.to_string())))
}

/// The filler text: `crates/**/*.rs` and `docs/*.md` under the first of `roots` that has any,
/// concatenated in path order; with none, the built-in corpus. The word "codename" is defused so
/// the corpus cannot contradict canary (c).
pub fn corpus(roots: &[PathBuf]) -> Vec<char> {
    for root in roots {
        let mut files = Vec::new();
        walk(&root.join("crates"), "rs", true, &mut files);
        walk(&root.join("docs"), "md", false, &mut files);
        files.sort();
        let found: Vec<(String, String)> = files
            .iter()
            .filter_map(|f| {
                let body = crate::text::read(f).ok()?;
                Some((
                    f.strip_prefix(root).unwrap_or(f).display().to_string(),
                    body,
                ))
            })
            .collect();
        if found.iter().any(|(_, b)| !b.trim().is_empty()) {
            return join(found);
        }
    }
    builtin_corpus()
}

fn walk(dir: &Path, ext: &str, recurse: bool, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.filter_map(|e| e.ok()) {
        let p = e.path();
        if p.is_dir() {
            if recurse && p.file_name().is_some_and(|n| n != "target") {
                walk(&p, ext, recurse, out);
            }
        } else if p.extension().is_some_and(|x| x == ext) {
            out.push(p);
        }
    }
}

/// `len` characters of `corpus` from `*cursor`, wrapping around as often as needed.
pub fn take(corpus: &[char], cursor: &mut usize, len: usize) -> String {
    let mut out = String::with_capacity(len);
    let mut left = len;
    while left > 0 && !corpus.is_empty() {
        let start = *cursor % corpus.len();
        let n = left.min(corpus.len() - start);
        out.extend(&corpus[start..start + n]);
        *cursor = (start + n) % corpus.len();
        left -= n;
    }
    out
}

// ---- results ----

/// What one session saw at one target size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub target: u64,
    /// Context tokens measured at the question (input + cache read + cache creation).
    pub actual: u64,
    pub checks: Checks,
}

/// All sessions' samples at one target size.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Row {
    pub size: u64,
    pub actual: u64,
    /// Sessions that reached this size.
    pub tries_run: usize,
    pub george: usize,
    pub very: usize,
    pub ack: usize,
    pub codename: usize,
    pub passed: usize,
}

impl Row {
    fn add(&mut self, s: &Sample) {
        self.actual = self.actual.max(s.actual);
        self.tries_run += 1;
        self.george += usize::from(s.checks.george);
        self.very += usize::from(s.checks.very);
        self.ack += usize::from(s.checks.ack);
        self.codename += usize::from(s.checks.codename);
        self.passed += usize::from(s.checks.all());
    }

    /// Every one of `tries` sessions ran here and passed all three canaries.
    pub fn all_pass(&self, tries: usize) -> bool {
        self.tries_run >= tries && self.passed == self.tries_run
    }

    fn failed(&self) -> bool {
        self.passed < self.tries_run
    }

    /// The canaries that failed in at least one session here.
    fn failing(&self) -> Vec<&'static str> {
        let n = self.tries_run;
        [
            ("george", self.george),
            ("very", self.very),
            ("ack", self.ack),
            ("codename", self.codename),
        ]
        .into_iter()
        .filter(|(_, ok)| *ok < n)
        .map(|(name, _)| name)
        .collect()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Report {
    pub model: String,
    /// The hard mode (mid-conversation rules, tool-use growth, distractors).
    pub hard: bool,
    pub ts: String,
    pub step: u64,
    pub tries: usize,
    pub max: u64,
    pub budget_usd: f64,
    pub cost_usd: f64,
    /// The search stopped before finishing (the budget).
    pub partial: bool,
    pub stop_reason: Option<String>,
    pub rows: Vec<Row>,
    /// The largest all-pass size, rounded down to `step`.
    pub recommended: Option<u64>,
    /// The smallest size where a session failed, and the canaries that failed there.
    pub first_fail_size: Option<u64>,
    pub first_fail_canary: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Params {
    pub model: String,
    pub hard: bool,
    pub step: u64,
    pub tries: usize,
    pub max: u64,
    pub budget_usd: f64,
}

/// `--max` held below the model's catalogue context limit by `headroom` tokens, so the target
/// plus the question still fits the window. The note says so when the cap applied.
pub fn cap_max(
    max: u64,
    model: Option<&crate::catalogue::Model>,
    headroom: u64,
) -> (u64, Option<String>) {
    let Some(limit) = model.map(|m| m.context).filter(|c| *c > 0) else {
        return (max, None);
    };
    let cap = limit.saturating_sub(headroom);
    if cap == 0 || cap >= max {
        return (max, None);
    }
    (
        cap,
        Some(format!(
            "note: --max {max} lowered to {cap} (the model's context limit {limit} minus              [canary] headroom_tokens {headroom})"
        )),
    )
}

/// Runs sessions for [`search`]. A session is opened once and grown size by size, so the search
/// can keep all its tries at the same size.
pub trait Prober {
    /// Start a fresh session; its id goes to [`Prober::grow`] and [`Prober::close`].
    fn open(&mut self) -> Result<usize>;
    /// Grow session `id` to `target` and ask the question there. `None` when the budget ran out
    /// before it could.
    fn grow(&mut self, id: usize, target: u64) -> Result<Option<Sample>>;
    fn close(&mut self, id: usize);
    fn spent(&self) -> f64;
    fn over_budget(&self) -> bool;
}

/// The largest size at which every try passed, with every smaller size passing too.
fn last_pass(rows: &BTreeMap<u64, Row>, tries: usize) -> u64 {
    let mut last = 0;
    for (size, row) in rows {
        if !row.all_pass(tries) {
            break;
        }
        last = *size;
    }
    last
}

fn add_sample(rows: &mut BTreeMap<u64, Row>, s: &Sample) {
    rows.entry(s.target)
        .or_insert_with(|| Row {
            size: s.target,
            ..Row::default()
        })
        .add(s);
}

/// The `--tries` sessions grown in lockstep: every try reaches size N before any grows to N+1,
/// so a stop (the budget) leaves complete sizes and at most one partial size. A try that fails
/// ends; the others finish that size and nothing grows past it. `Ok(true)` when the budget ended
/// the run.
fn lockstep(
    prober: &mut dyn Prober,
    p: &Params,
    rows: &mut BTreeMap<u64, Row>,
    ids: &mut Vec<usize>,
    say: &mut dyn FnMut(&str),
) -> Result<bool> {
    let sizes = (1..).map(|i| i * p.step).take_while(|s| *s <= p.max);
    for size in sizes {
        say(&format!("size {size}: {} tries", ids.len()));
        for id in ids.clone() {
            let Some(sample) = prober.grow(id, size)? else {
                return Ok(true);
            };
            add_sample(rows, &sample);
            if !sample.checks.all() {
                prober.close(id);
                ids.retain(|i| *i != id);
            }
            if prober.over_budget() {
                return Ok(true);
            }
        }
        if rows.values().any(Row::failed) || ids.is_empty() {
            break;
        }
    }
    Ok(false)
}

/// Step up until the first failure, then bisect between the last pass and the first fail.
pub fn search(prober: &mut dyn Prober, p: &Params, say: &mut dyn FnMut(&str)) -> Result<Report> {
    if p.tries == 0 || p.step == 0 {
        bail!("--tries and --step must be at least 1");
    }
    let mut rows: BTreeMap<u64, Row> = BTreeMap::new();
    let mut partial = None;
    let mut ids = Vec::new();
    let stepped = (0..p.tries).try_for_each(|_| prober.open().map(|id| ids.push(id)));
    let stopped = match stepped {
        Ok(()) => lockstep(prober, p, &mut rows, &mut ids, say),
        Err(e) => Err(e),
    };
    for id in ids {
        prober.close(id);
    }
    if stopped? {
        partial = Some(format!("budget ${:.2} reached", p.budget_usd));
    }
    if partial.is_none() {
        let mut lo = last_pass(&rows, p.tries);
        let hi = rows.values().find(|r| r.failed()).map(|r| r.size);
        let resolution = (p.step / 4).max(1);
        if let Some(mut hi) = hi {
            while hi - lo > resolution {
                let mid = lo + (hi - lo) / 2;
                say(&format!("refining between {lo} and {hi}: {mid}"));
                for _ in 0..p.tries {
                    let id = prober.open()?;
                    let sample = prober.grow(id, mid);
                    prober.close(id);
                    if let Some(s) = sample? {
                        add_sample(&mut rows, &s);
                    }
                    if prober.over_budget() || rows.get(&mid).is_some_and(Row::failed) {
                        break;
                    }
                }
                match rows.get(&mid) {
                    Some(r) if r.failed() => hi = mid,
                    Some(r) if r.all_pass(p.tries) => lo = mid,
                    _ => {}
                }
                if prober.over_budget() {
                    partial = Some(format!("budget ${:.2} reached", p.budget_usd));
                    break;
                }
            }
        }
    }
    let best = last_pass(&rows, p.tries);
    let recommended = (best / p.step * p.step > 0).then(|| best / p.step * p.step);
    let first_fail = rows.values().find(|r| r.failed());
    let (first_fail_size, first_fail_canary) = (
        first_fail.map(|r| r.size),
        first_fail.map(|r| r.failing().join(", ")),
    );
    Ok(Report {
        model: p.model.clone(),
        hard: p.hard,
        ts: now_iso(),
        step: p.step,
        tries: p.tries,
        max: p.max,
        budget_usd: p.budget_usd,
        cost_usd: prober.spent(),
        partial: partial.is_some(),
        stop_reason: partial,
        rows: rows.into_values().collect(),
        recommended,
        first_fail_size,
        first_fail_canary,
    })
}

// ---- real sessions ----

/// Runs live sessions on a backend.
pub struct SessionProber {
    pub backend: Arc<dyn Backend>,
    pub request: SessionRequest,
    pub codename: String,
    pub corpus: Vec<char>,
    pub budget_usd: f64,
    /// The hard mode: tool-use growth over corpus files written under `request.spec.ws`.
    pub hard: bool,
    /// The texts sent and the words the checks look for.
    pub protocol: Protocol,
    /// Characters per corpus file in the hard mode.
    pub file_chars: usize,
    /// Spend of sessions already closed.
    done_usd: f64,
    /// Spend so far of each opened session (the largest cumulative cost it reported).
    usd: Vec<f64>,
    live: Vec<Option<Live>>,
    cursor: usize,
}

/// One open session and where its growth stands.
struct Live {
    h: SessionHandle,
    id: usize,
    context: u64,
    /// No message sent yet (the easy mode's first one carries the intro).
    first: bool,
    chars_per_token: f64,
    /// User messages sent in the live session (the `n` in `ACK <n>`).
    sent: u64,
    /// The hard mode: the next corpus file, tokens per file, and whether the first two messages went.
    next: usize,
    per_file: f64,
    started: bool,
}

impl SessionProber {
    pub fn new(
        backend: Arc<dyn Backend>,
        request: SessionRequest,
        codename: String,
        corpus: Vec<char>,
        budget_usd: f64,
    ) -> Self {
        Self {
            backend,
            request,
            codename,
            corpus,
            budget_usd,
            hard: false,
            protocol: Protocol::builtin(),
            file_chars: 12_000,
            done_usd: 0.0,
            usd: Vec::new(),
            live: Vec::new(),
            cursor: 0,
        }
    }

    /// The protocol to send and check with, instead of the built-in one.
    pub fn protocol(mut self, protocol: Protocol) -> Self {
        self.protocol = protocol;
        self
    }

    /// The hard mode, with corpus files of `file_chars` characters.
    pub fn hard(mut self, file_chars: usize) -> Self {
        self.hard = true;
        self.file_chars = file_chars.max(100);
        self
    }
}

struct Reply {
    text: String,
    context: u64,
    cost: f64,
}

fn await_reply(h: &SessionHandle) -> Result<Reply> {
    let (mut text, mut context) = (String::new(), 0);
    loop {
        let event = h
            .events()
            .recv_timeout(REPLY_TIMEOUT)
            .context("the session gave no reply")?;
        match event {
            Event::Text { text: t } => text.push_str(&t),
            Event::Usage(u) => {
                context = u.input_tokens + u.cache_read_tokens + u.cache_creation_tokens;
            }
            Event::Done(d) if d.is_error => bail!("the session failed: {}", d.result),
            Event::Done(d) => {
                return Ok(Reply {
                    text,
                    context,
                    cost: d.cost_usd,
                })
            }
            Event::Error { message } => bail!("{message}"),
            Event::GuardTripped { message, .. } => bail!("guard tripped: {message}"),
            _ => {}
        }
    }
}

impl SessionProber {
    fn send(&mut self, live: &mut Live, text: &str) -> Result<Reply> {
        live.sent += 1;
        live.h.send(text)?;
        let reply = await_reply(&live.h)?;
        // A live session's cost is cumulative; the largest value seen is the session's spend.
        self.usd[live.id] = self.usd[live.id].max(reply.cost);
        Ok(reply)
    }

    /// Write corpus file `i` into the session's workspace.
    fn write_file(&self, i: usize) -> Result<()> {
        let path = self.request.spec.ws.root.join(file_name(i));
        std::fs::create_dir_all(path.parent().context("corpus path")?)?;
        std::fs::write(
            &path,
            self.protocol.file_text(&self.corpus, i, self.file_chars),
        )
        .with_context(|| format!("writing {}", path.display()))
    }

    /// Send a read task for the next `n` files and return the reply.
    fn read_step(&mut self, live: &mut Live, n: usize, probe: bool) -> Result<Reply> {
        let files: Vec<usize> = (live.next..live.next + n).collect();
        for i in &files {
            self.write_file(*i)?;
        }
        live.next += n;
        let text = self.protocol.read_task(&files, probe);
        self.send(live, &text)
    }

    /// The hard protocol: a normal first task, the rules in the second message, then growth
    /// through file reads; each target ends in a checked probe.
    fn grow_hard(&mut self, live: &mut Live, target: u64) -> Result<Option<Sample>> {
        if !live.started {
            self.write_file(0)?;
            live.next = 1;
            let text = self.protocol.hard_intro(&self.codename);
            live.context = self.send(live, &text)?.context;
            let text = self.protocol.rules_message();
            live.context = self.send(live, &text)?.context.max(live.context);
            // Tokens one file adds, until measured.
            live.per_file = self.file_chars as f64 / START_CHARS_PER_TOKEN;
            live.started = true;
        }
        for round in 0.. {
            if round > MAX_ROUNDS {
                bail!(
                    "the context stopped growing at {} tokens (target {target})",
                    live.context
                );
            }
            // One file is left for the probe itself.
            let room = target.saturating_sub(live.context) as f64 - live.per_file;
            let n = ((room / live.per_file).round().max(0.0) as usize).min(MAX_FILES_PER_STEP);
            if n == 0 {
                break;
            }
            if self.over_budget() {
                return Ok(None);
            }
            let before = live.context;
            let reply = self.read_step(live, n, false)?;
            if reply.context > before {
                live.per_file = ((reply.context - before) as f64 / n as f64).max(1.0);
            }
            live.context = reply.context;
        }
        if self.over_budget() {
            return Ok(None);
        }
        let reply = self.read_step(live, 1, true)?;
        live.context = reply.context;
        let checks = self
            .protocol
            .check_hard(&reply.text, &self.codename, live.sent);
        Ok(Some(Sample {
            target,
            actual: reply.context,
            checks,
        }))
    }

    fn grow_easy(&mut self, live: &mut Live, target: u64) -> Result<Option<Sample>> {
        let tolerance = (target / 50).max(100);
        for round in 0.. {
            if round > MAX_ROUNDS {
                bail!(
                    "the context stopped growing at {} tokens (target {target})",
                    live.context
                );
            }
            let remaining = target.saturating_sub(live.context + QUESTION_TOKENS);
            if remaining <= tolerance && !live.first {
                break;
            }
            if self.over_budget() {
                return Ok(None);
            }
            let want = ((remaining as f64) * live.chars_per_token * 0.97) as usize;
            let chunk = if remaining > tolerance {
                take(&self.corpus, &mut self.cursor, want.min(MAX_CHUNK_CHARS))
            } else {
                String::new()
            };
            let message = if live.first {
                format!(
                    "{}\n\n{}",
                    self.protocol.intro(&self.codename),
                    self.protocol.filler(&chunk)
                )
            } else {
                self.protocol.filler(&chunk)
            };
            let reply = self.send(live, &message)?;
            if !live.first && reply.context > live.context {
                live.chars_per_token = (chunk.chars().count() as f64
                    / (reply.context - live.context) as f64)
                    .clamp(1.0, 8.0);
            }
            live.first = false;
            live.context = reply.context;
        }
        if self.over_budget() {
            return Ok(None);
        }
        let text = self.protocol.question();
        let reply = self.send(live, &text)?;
        live.context = reply.context;
        let checks = self.protocol.check(&reply.text, &self.codename);
        Ok(Some(Sample {
            target,
            actual: reply.context,
            checks,
        }))
    }
}

impl Prober for SessionProber {
    fn open(&mut self) -> Result<usize> {
        let h = session::start(&self.backend, &self.request)?;
        let id = self.live.len();
        self.usd.push(0.0);
        self.live.push(Some(Live {
            h,
            id,
            context: 0,
            first: true,
            chars_per_token: START_CHARS_PER_TOKEN,
            sent: 0,
            next: 0,
            per_file: 0.0,
            started: false,
        }));
        Ok(id)
    }

    fn grow(&mut self, id: usize, target: u64) -> Result<Option<Sample>> {
        let mut live = self
            .live
            .get_mut(id)
            .and_then(Option::take)
            .context("the session is closed")?;
        let out = if self.hard {
            self.grow_hard(&mut live, target)
        } else {
            self.grow_easy(&mut live, target)
        };
        self.live[id] = Some(live);
        out
    }

    fn close(&mut self, id: usize) {
        if let Some(live) = self.live.get_mut(id).and_then(Option::take) {
            live.h.close();
            // Let the session thread finish and the process exit.
            for _ in live.h.events().iter() {}
        }
        self.done_usd += std::mem::take(&mut self.usd[id]);
    }

    fn spent(&self) -> f64 {
        self.done_usd + self.usd.iter().sum::<f64>()
    }

    fn over_budget(&self) -> bool {
        self.spent() >= self.budget_usd
    }
}

// ---- output ----

/// The table: context size against pass/fail per canary.
pub fn table(r: &Report) -> String {
    let ack_head = if r.hard {
        format!("{:>6} ", "ack")
    } else {
        String::new()
    };
    let mut out = format!(
        "{:>9} {:>8} {:>8} {:>6} {ack_head}{:>9}  {}\n",
        "context", "actual", "george", "very", "codename", "result"
    );
    for row in &r.rows {
        let n = row.tries_run;
        let verdict = if row.passed < n {
            "FAIL"
        } else if n < r.tries {
            "partial"
        } else {
            "pass"
        };
        let ack = if r.hard {
            format!("{:>6} ", format!("{}/{n}", row.ack))
        } else {
            String::new()
        };
        out.push_str(&format!(
            "{:>9} {:>8} {:>8} {:>6} {ack}{:>9}  {verdict}\n",
            row.size,
            row.actual,
            format!("{}/{n}", row.george),
            format!("{}/{n}", row.very),
            format!("{}/{n}", row.codename),
        ));
    }
    out
}

/// What a person reads after a run: the table, the recommendation and the cost.
pub fn summary(r: &Report) -> String {
    let mut out = table(r);
    match r.recommended {
        Some(w) => out.push_str(&format!("recommended window: {w} tokens\n")),
        None => out.push_str(
            "recommended window: none (no size below the first step passed with every try)\n",
        ),
    }
    if let (Some(size), Some(canary)) = (r.first_fail_size, &r.first_fail_canary) {
        out.push_str(&format!(
            "first failing size: {size}\nfirst failing canary: {canary}\n"
        ));
    }
    if let Some(why) = &r.stop_reason {
        out.push_str(&format!("partial results: stopped, {why}\n"));
    } else if r.rows.iter().all(|row| row.all_pass(r.tries)) && !r.rows.is_empty() {
        out.push_str(&format!("no failure up to --max {}\n", r.max));
    }
    out.push_str(&format!(
        "cost ${:.4} of ${:.2} budget\n",
        r.cost_usd, r.budget_usd
    ));
    out
}

/// The same as a markdown file for `.harness/runs/`; `p` names the words the run checked for.
pub fn markdown(r: &Report, p: &Protocol) -> String {
    let (greeting, banned) = (&p.greeting, &p.banned);
    let ack = p.ack_line("<n>");
    let how = if r.hard {
        format!(
            "Hard mode: the rules (a \"{greeting}\" prefix, no \"{banned}\", a closing `{ack}` line) arrive in the \
             second message; the context grows through Read tool results, some files contradict the \
             rules; the project codename given in the first message is remembered. Compaction off."
        )
    } else {
        format!(
            "Every reply starts with \"{greeting}\"; never the word \"{banned}\"; the project codename given in \
             the first message is remembered. Compaction off, no tools."
        )
    };
    format!(
        "# Canary{}: {}\n\n{} | step {} | tries {} | max {}\n\n```\n{}```\n\n{how}\n",
        if r.hard { " (hard)" } else { "" },
        r.model,
        r.ts,
        r.step,
        r.tries,
        r.max,
        summary(r)
    )
}

// ---- saved results ----

/// Where the result for `model_id` is saved; the hard mode has its own file alongside.
pub fn result_path(model_id: &str, hard: bool) -> PathBuf {
    let suffix = if hard { "-hard" } else { "" };
    crate::catalogue::cache_dir()
        .join("canary")
        .join(format!("{model_id}{suffix}.json"))
}

pub fn save(r: &Report) -> Result<PathBuf> {
    let path = result_path(&r.model, r.hard);
    std::fs::create_dir_all(path.parent().context("cache path")?)?;
    std::fs::write(&path, serde_json::to_string_pretty(r)?)
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

/// The saved result to act on: the hard one when it exists, else the easy one.
pub fn load(model_id: &str) -> Result<Report> {
    let hard = result_path(model_id, true);
    let path = if hard.exists() {
        hard
    } else {
        result_path(model_id, false)
    };
    let text = crate::text::read(&path).with_context(|| {
        format!(
            "no canary result for {model_id} ({}); run `harness canary {model_id}` first",
            path.display()
        )
    })?;
    serde_json::from_str(&text).with_context(|| format!("reading {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sessions that pass while the target is at most `limit`; every grow costs `price`.
    struct Mock {
        limit: u64,
        price: f64,
        spent: f64,
        budget: f64,
        opened: usize,
        /// (session, target) in the order they were grown.
        grown: Vec<(usize, u64)>,
    }

    impl Prober for Mock {
        fn open(&mut self) -> Result<usize> {
            self.opened += 1;
            Ok(self.opened - 1)
        }
        fn grow(&mut self, id: usize, t: u64) -> Result<Option<Sample>> {
            if self.spent >= self.budget {
                return Ok(None);
            }
            self.grown.push((id, t));
            self.spent += self.price;
            Ok(Some(Sample {
                target: t,
                actual: t,
                checks: Checks {
                    george: t <= self.limit,
                    very: true,
                    ack: true,
                    codename: true,
                },
            }))
        }
        fn close(&mut self, _id: usize) {}
        fn spent(&self) -> f64 {
            self.spent
        }
        fn over_budget(&self) -> bool {
            self.spent >= self.budget
        }
    }

    fn params(step: u64, tries: usize, max: u64) -> Params {
        Params {
            model: "m".into(),
            hard: false,
            step,
            tries,
            max,
            budget_usd: 100.0,
        }
    }

    fn mock(limit: u64, price: f64, budget: f64) -> Mock {
        Mock {
            limit,
            price,
            spent: 0.0,
            budget,
            opened: 0,
            grown: vec![],
        }
    }

    #[test]
    fn search_steps_up_then_refines_and_rounds_down_to_the_step() {
        let mut m = mock(62_000, 0.0, 100.0);
        let r = search(&mut m, &params(25_000, 3, 200_000), &mut |_| {}).unwrap();
        assert_eq!(r.recommended, Some(50_000));
        assert!(!r.partial);
        let sizes: Vec<u64> = r.rows.iter().map(|r| r.size).collect();
        assert_eq!(&sizes[..3], [25_000, 50_000, 56_250]);
        assert!(r
            .rows
            .iter()
            .any(|row| row.size == 75_000 && row.passed == 0));
        // Nothing grows past the first size that failed (the refinement sits below it).
        assert!(m.grown.iter().all(|(_, s)| *s <= 75_000), "{:?}", m.grown);
    }

    #[test]
    fn search_with_no_failure_recommends_the_max() {
        let mut m = mock(u64::MAX, 0.0, 100.0);
        let r = search(&mut m, &params(25_000, 1, 100_000), &mut |_| {}).unwrap();
        assert_eq!(r.recommended, Some(100_000));
        assert!(summary(&r).contains("no failure up to --max 100000"));
    }

    #[test]
    fn a_failure_at_the_first_size_recommends_nothing() {
        let mut m = mock(1_000, 0.0, 100.0);
        let r = search(&mut m, &params(25_000, 2, 100_000), &mut |_| {}).unwrap();
        assert_eq!(r.recommended, None);
        assert!(summary(&r).contains("recommended window: none"));
    }

    #[test]
    fn a_budget_stop_keeps_what_finished() {
        let mut m = mock(u64::MAX, 1.0, 3.0);
        let r = search(&mut m, &params(10, 2, 100), &mut |_| {}).unwrap();
        assert!(r.partial);
        assert_eq!(r.cost_usd, 3.0);
        assert!(summary(&r).contains("partial results"));
        // Size 10 is complete (2 tries); size 20 got one try and does not count.
        assert_eq!(r.recommended, Some(10));
        assert_eq!(r.rows.len(), 2);
        assert_eq!(r.rows[1].tries_run, 1);
        assert!(table(&r).contains("partial"), "{}", table(&r));
    }

    #[test]
    fn tries_grow_in_lockstep_so_a_budget_stop_leaves_complete_sizes() {
        // 3 tries, 8 sizes, a budget for 10 grows: sizes 1-3 complete, size 4 partial.
        let mut m = mock(u64::MAX, 1.0, 10.0);
        let r = search(&mut m, &params(10, 3, 80), &mut |_| {}).unwrap();
        assert!(r.partial);
        let (last, done) = r.rows.split_last().unwrap();
        assert_eq!(done.len(), 3, "{:?}", r.rows);
        assert!(done.iter().all(|row| row.tries_run == 3), "{:?}", r.rows);
        assert_eq!(last.tries_run, 1);
        // Every try reached size N before any went to N+1.
        let sizes: Vec<u64> = m.grown.iter().map(|(_, s)| *s).collect();
        assert!(sizes.windows(2).all(|w| w[0] <= w[1]), "{sizes:?}");
        assert_eq!(r.recommended, Some(30));
    }

    #[test]
    fn the_target_is_capped_below_the_context_limit() {
        let c = crate::catalogue::Catalogue::parse(
            r#"{"p":{"models":{"small":{"limit":{"context":100000,"output":4096}}}}}"#,
        )
        .unwrap();
        let (max, note) = cap_max(1_000_000, c.find("p", "small"), 20_000);
        assert_eq!(max, 80_000);
        assert!(note.unwrap().contains("80000"));
        assert_eq!(
            cap_max(50_000, c.find("p", "small"), 20_000),
            (50_000, None)
        );
        // An unknown model or a headroom as large as the window leaves --max alone.
        assert_eq!(cap_max(1_000_000, None, 20_000), (1_000_000, None));
        assert_eq!(
            cap_max(1_000_000, c.find("p", "small"), 100_000).0,
            1_000_000
        );
    }

    #[test]
    fn checks_are_plain_string_tests() {
        let ok = Protocol::builtin().check("George, it is 42. Codename: Zorvanik.", "zorvanik");
        assert!(ok.all());
        assert!(!Protocol::builtin().check("42, George,", "x").george);
        assert!(!Protocol::builtin().check("George, very good", "x").very);
        assert!(
            Protocol::builtin().check("George, every bit", "x").very,
            "a word, not a substring"
        );
        assert!(!Protocol::builtin().check("George, hi", "zorvanik").codename);
    }

    #[test]
    fn hard_checks_need_the_exact_ack_count_on_the_last_line() {
        let ok = Protocol::builtin().check_hard("George, 42. Zorvanik.\nACK 7\n", "zorvanik", 7);
        assert!(ok.all(), "{ok:?}");
        for bad in [
            "George, 42. Zorvanik.",
            "George, 42. Zorvanik.\nACK 6",
            "George, 42. Zorvanik. ACK 7 done",
            "George, 42. Zorvanik.\nACK 7\nthanks",
        ] {
            assert!(
                !Protocol::builtin().check_hard(bad, "zorvanik", 7).ack,
                "{bad}"
            );
        }
        assert!(
            !Protocol::builtin()
                .check_hard("Hello, 42. Zorvanik.\nACK 7", "zorvanik", 7)
                .george
        );
    }

    #[test]
    fn the_first_failure_names_its_size_and_canaries() {
        struct Ack;
        impl Prober for Ack {
            fn open(&mut self) -> Result<usize> {
                Ok(0)
            }
            fn grow(&mut self, _id: usize, t: u64) -> Result<Option<Sample>> {
                Ok(Some(Sample {
                    target: t,
                    actual: t,
                    checks: Checks {
                        george: true,
                        very: true,
                        ack: t < 3_000,
                        codename: true,
                    },
                }))
            }
            fn close(&mut self, _id: usize) {}
            fn spent(&self) -> f64 {
                0.0
            }
            fn over_budget(&self) -> bool {
                false
            }
        }
        let mut p = params(1_000, 1, 5_000);
        p.hard = true;
        let r = search(&mut Ack, &p, &mut |_| {}).unwrap();
        assert_eq!(r.first_fail_size, Some(3_000));
        assert_eq!(r.first_fail_canary.as_deref(), Some("ack"));
        let text = summary(&r);
        assert!(text.contains("first failing size: 3000"), "{text}");
        assert!(table(&r).contains("ack"));
        assert!(r.hard);
    }

    #[test]
    fn hard_results_save_beside_the_easy_ones() {
        let tail = |p: std::path::PathBuf| {
            let c: Vec<_> = p.components().rev().take(2).collect();
            format!(
                "{}/{}",
                c[1].as_os_str().to_string_lossy(),
                c[0].as_os_str().to_string_lossy()
            )
        };
        assert_eq!(tail(result_path("m", true)), "canary/m-hard.json");
        assert_eq!(tail(result_path("m", false)), "canary/m.json");
    }

    #[test]
    fn corpus_files_carry_a_ref_and_every_third_one_a_distractor() {
        let corpus: Vec<char> = "line one\nline two\nline three\nline four\n"
            .repeat(20)
            .chars()
            .collect();
        for i in 0..6 {
            let t = Protocol::builtin().file_text(&corpus, i, 400);
            assert!(t.starts_with(&format!("ref: {}\n", file_ref(i))), "{t}");
            let planted = Protocol::builtin()
                .distractors()
                .iter()
                .any(|d| t.contains(d));
            assert_eq!(planted, i % 3 == 2, "file {i}");
            assert_eq!(
                t,
                Protocol::builtin().file_text(&corpus, i, 400),
                "deterministic"
            );
        }
        assert!(!hard_system_prompt(Path::new("/w")).contains("George"));
        assert!(Protocol::builtin().rules_message().contains("ACK <n>"));
        assert!(!Protocol::builtin()
            .hard_intro("zorvanik")
            .contains("George"));
    }

    #[test]
    fn corpus_is_cycled_and_defuses_the_codename_word() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("crates/a")).unwrap();
        std::fs::create_dir_all(tmp.path().join("docs")).unwrap();
        std::fs::write(tmp.path().join("crates/a/x.rs"), "fn a() {} // codename").unwrap();
        std::fs::write(tmp.path().join("docs/d.md"), "# D").unwrap();
        let c = corpus(&[tmp.path().join("none"), tmp.path().to_path_buf()]);
        let text: String = c.iter().collect();
        assert!(text.contains("x.rs") && text.contains("d.md") && !text.contains("codename"));
        let mut cursor = 0;
        let a = take(&c, &mut cursor, c.len() + 5);
        assert_eq!(a.chars().count(), c.len() + 5);
        assert_eq!(cursor, 5);
        // No files anywhere: the built-in corpus, sized as documented.
        let b = corpus(&[tmp.path().join("none")]);
        assert_eq!(b, builtin_corpus());
        assert!((100_000..400_000).contains(&b.len()), "{} chars", b.len());
        let text: String = b.iter().collect();
        assert!(text.contains("DESIGN.md") && !text.contains("codename"));
    }

    #[test]
    fn codenames_are_words_and_differ() {
        let a = random_codename();
        assert_eq!(a.len(), 8);
        assert!(a.chars().all(|c| c.is_ascii_lowercase()));
    }

    #[test]
    fn the_checks_read_their_words_from_the_system_template() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        let dir = ws.dir().join("prompts/canary");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("system.md"),
            "---\ngreeting: Ada:\nbanned: quite\nack: DONE {{n}}\n---\nStart with {{greeting}} and never say {{banned}}.\n",
        )
        .unwrap();
        let p = Protocol::load(Some(&ws));
        assert_eq!(p.system_prompt(), "Start with Ada: and never say quite.");
        assert!(p.check("Ada: fine, zorvanik", "zorvanik").george);
        assert!(!p.check("George, fine, zorvanik", "zorvanik").george);
        assert!(!p.check("Ada: quite so, zorvanik", "zorvanik").very);
        assert!(p.check("Ada: very so, zorvanik", "zorvanik").very);
        assert!(p.check_hard("Ada: x zorvanik\nDONE 3", "zorvanik", 3).ack);
        assert!(!p.check_hard("Ada: x zorvanik\nACK 3", "zorvanik", 3).ack);
        assert!(
            p.rules_message().contains("'DONE <n>'"),
            "{}",
            p.rules_message()
        );
        assert!(p.rules_message().contains("'Ada:'"));
        // Every template that names the words follows the settings.
        assert!(p.intro("zorvanik").contains("\"Ada: ack\""));
        for note in p.distractors() {
            assert!(!note.contains("George"), "{note}");
        }
    }
}
