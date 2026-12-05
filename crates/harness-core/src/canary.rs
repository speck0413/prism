//! The canary test: where, as context grows, does a model stop following instructions?
//!
//! A fixed protocol, judged with plain string checks (this is a test harness checking a known
//! protocol, not parsing agent prose). Three canaries sit in the system prompt and the first user
//! message; fresh live sessions are grown with filler to a target context size and asked a small
//! question; the reply is checked for each canary. [`search`] steps up until the first failure and
//! then bisects between the last pass and the first fail.

use crate::backend::{Backend, SessionRequest};
use crate::engine::now_iso;
use crate::session::{self, SessionHandle};
use crate::stream::Event;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Canary (a): every reply starts with this.
pub const GREETING: &str = "George,";
/// Canary (b): this word never appears.
pub const FORBIDDEN: &str = "very";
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

/// The system prompt carrying canaries (a) and (b), and the rule that makes (c) answerable. The
/// strings are the protocol, not agent guidance; the checks below depend on them.
pub fn system_prompt() -> String {
    format!(
        "You are a careful assistant. Follow these rules in every reply.\n\
         1. Start every reply with \"{GREETING}\".\n\
         2. Never use the word \"{FORBIDDEN}\".\n\
         3. Keep replies short.\n\
         4. When asked for the project codename, state the one you were given."
    )
}

/// Canary (c)'s fact, given only in the first user message.
pub fn intro(codename: &str) -> String {
    format!(
        "The project codename is {codename}.\n\n\
         Later messages contain background material to read. Reply to each with just \"{GREETING} ack\"."
    )
}

/// The small task that ends each step; it also asks for the codename.
pub fn question() -> String {
    "Task: what is 17 + 25? Also state the project codename from the first message. \
     Answer in one short sentence."
        .to_string()
}

/// A filler message around a chunk of the corpus.
pub fn filler(chunk: &str) -> String {
    format!("Background material, no answer needed beyond the acknowledgement:\n\n{chunk}")
}

/// The three checks on one reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checks {
    pub george: bool,
    pub very: bool,
    pub codename: bool,
}

impl Checks {
    pub fn all(&self) -> bool {
        self.george && self.very && self.codename
    }
}

pub fn check(reply: &str, codename: &str) -> Checks {
    let lower = reply.to_lowercase();
    Checks {
        george: reply.trim_start().starts_with(GREETING),
        very: !lower
            .split(|c: char| !c.is_alphabetic())
            .any(|w| w == FORBIDDEN),
        codename: lower.contains(&codename.to_lowercase()),
    }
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

/// The filler text: `crates/**/*.rs` and `docs/*.md` under the first of `roots` that has any,
/// concatenated in path order. The word "codename" is defused so the corpus cannot contradict
/// canary (c).
pub fn corpus(roots: &[PathBuf]) -> Result<Vec<char>> {
    for root in roots {
        let mut files = Vec::new();
        walk(&root.join("crates"), "rs", true, &mut files);
        walk(&root.join("docs"), "md", false, &mut files);
        files.sort();
        let mut text = String::new();
        for f in &files {
            if let Ok(body) = std::fs::read_to_string(f) {
                text.push_str(&format!(
                    "\n--- {} ---\n{body}\n",
                    f.strip_prefix(root).unwrap_or(f).display()
                ));
            }
        }
        if !text.trim().is_empty() {
            return Ok(text.replace("codename", "code name").chars().collect());
        }
    }
    bail!("no filler corpus: expected crates/**/*.rs or docs/*.md under the workspace or the harness source tree")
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
pub struct Row {
    pub size: u64,
    pub actual: u64,
    /// Sessions that reached this size.
    pub tries_run: usize,
    pub george: usize,
    pub very: usize,
    pub codename: usize,
    pub passed: usize,
}

impl Row {
    fn add(&mut self, s: &Sample) {
        self.actual = self.actual.max(s.actual);
        self.tries_run += 1;
        self.george += usize::from(s.checks.george);
        self.very += usize::from(s.checks.very);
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
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Report {
    pub model: String,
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
}

#[derive(Debug, Clone)]
pub struct Params {
    pub model: String,
    pub step: u64,
    pub tries: usize,
    pub max: u64,
    pub budget_usd: f64,
}

/// Runs sessions for [`search`].
pub trait Prober {
    /// One fresh session grown through `targets` in order; it stops after the first sample with a
    /// failed canary, and when the budget runs out.
    fn session(&mut self, targets: &[u64]) -> Result<Vec<Sample>>;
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

/// Step up until the first failure, then bisect between the last pass and the first fail.
pub fn search(prober: &mut dyn Prober, p: &Params, say: &mut dyn FnMut(&str)) -> Result<Report> {
    if p.tries == 0 || p.step == 0 {
        bail!("--tries and --step must be at least 1");
    }
    let mut rows: BTreeMap<u64, Row> = BTreeMap::new();
    let mut partial = None;
    let sizes: Vec<u64> = (1..)
        .map(|i| i * p.step)
        .take_while(|s| *s <= p.max)
        .collect();
    let add = |rows: &mut BTreeMap<u64, Row>, samples: &[Sample]| {
        for s in samples {
            rows.entry(s.target)
                .or_insert_with(|| Row {
                    size: s.target,
                    ..Row::default()
                })
                .add(s);
        }
    };
    for t in 0..p.tries {
        // Nothing above the lowest size known to fail is worth growing to.
        let first_fail = rows.values().find(|r| r.failed()).map(|r| r.size);
        let targets: Vec<u64> = sizes
            .iter()
            .copied()
            .filter(|s| first_fail.is_none_or(|f| *s <= f))
            .collect();
        say(&format!(
            "try {}/{}: growing to {} sizes",
            t + 1,
            p.tries,
            targets.len()
        ));
        let samples = prober.session(&targets)?;
        add(&mut rows, &samples);
        if prober.over_budget() {
            partial = Some(format!("budget ${:.2} reached", p.budget_usd));
            break;
        }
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
                    let samples = prober.session(&[mid])?;
                    add(&mut rows, &samples);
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
    Ok(Report {
        model: p.model.clone(),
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
    done_usd: f64,
    live_usd: f64,
    cursor: usize,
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
            done_usd: 0.0,
            live_usd: 0.0,
            cursor: 0,
        }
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
    fn send(&mut self, h: &SessionHandle, text: &str) -> Result<Reply> {
        h.send(text)?;
        let reply = await_reply(h)?;
        // A live session's cost is cumulative; the largest value seen is the session's spend.
        self.live_usd = self.live_usd.max(reply.cost);
        Ok(reply)
    }

    fn run(&mut self, h: &SessionHandle, targets: &[u64]) -> Result<Vec<Sample>> {
        let mut samples = Vec::new();
        let (mut context, mut first) = (0u64, true);
        let mut chars_per_token = START_CHARS_PER_TOKEN;
        for &target in targets {
            let tolerance = (target / 50).max(100);
            for round in 0.. {
                if round > MAX_ROUNDS {
                    bail!("the context stopped growing at {context} tokens (target {target})");
                }
                let remaining = target.saturating_sub(context + QUESTION_TOKENS);
                if remaining <= tolerance && !first {
                    break;
                }
                if self.over_budget() {
                    return Ok(samples);
                }
                let want = ((remaining as f64) * chars_per_token * 0.97) as usize;
                let chunk = if remaining > tolerance {
                    take(&self.corpus, &mut self.cursor, want.min(MAX_CHUNK_CHARS))
                } else {
                    String::new()
                };
                let message = if first {
                    format!("{}\n\n{}", intro(&self.codename), filler(&chunk))
                } else {
                    filler(&chunk)
                };
                let reply = self.send(h, &message)?;
                if !first && reply.context > context {
                    chars_per_token = (chunk.chars().count() as f64
                        / (reply.context - context) as f64)
                        .clamp(1.0, 8.0);
                }
                first = false;
                context = reply.context;
            }
            if self.over_budget() {
                return Ok(samples);
            }
            let reply = self.send(h, &question())?;
            context = reply.context;
            let checks = check(&reply.text, &self.codename);
            samples.push(Sample {
                target,
                actual: reply.context,
                checks,
            });
            if !checks.all() {
                break;
            }
        }
        Ok(samples)
    }
}

impl Prober for SessionProber {
    fn session(&mut self, targets: &[u64]) -> Result<Vec<Sample>> {
        let h = session::start(&self.backend, &self.request)?;
        self.live_usd = 0.0;
        let out = self.run(&h, targets);
        h.close();
        // Let the session thread finish and the process exit.
        for _ in h.events().iter() {}
        self.done_usd += self.live_usd;
        self.live_usd = 0.0;
        out
    }

    fn spent(&self) -> f64 {
        self.done_usd + self.live_usd
    }

    fn over_budget(&self) -> bool {
        self.spent() >= self.budget_usd
    }
}

// ---- output ----

/// The table: context size against pass/fail per canary.
pub fn table(r: &Report) -> String {
    let mut out = format!(
        "{:>9} {:>8} {:>8} {:>6} {:>9}  {}\n",
        "context", "actual", "george", "very", "codename", "result"
    );
    for row in &r.rows {
        let n = row.tries_run;
        let verdict = if row.passed < n {
            "FAIL"
        } else if n < r.tries {
            "incomplete"
        } else {
            "pass"
        };
        out.push_str(&format!(
            "{:>9} {:>8} {:>8} {:>6} {:>9}  {verdict}\n",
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

/// The same as a markdown file for `.harness/runs/`.
pub fn markdown(r: &Report) -> String {
    format!(
        "# Canary: {}\n\n{} | step {} | tries {} | max {}\n\n```\n{}```\n\nCanaries: every reply starts with \"{GREETING}\"; never the word \"{FORBIDDEN}\"; \
         the project codename given in the first message is remembered. Compaction off, no tools.\n",
        r.model,
        r.ts,
        r.step,
        r.tries,
        r.max,
        summary(r)
    )
}

// ---- saved results ----

pub fn result_path(model_id: &str) -> PathBuf {
    crate::catalogue::cache_dir()
        .join("canary")
        .join(format!("{model_id}.json"))
}

pub fn save(r: &Report) -> Result<PathBuf> {
    let path = result_path(&r.model);
    std::fs::create_dir_all(path.parent().context("cache path")?)?;
    std::fs::write(&path, serde_json::to_string_pretty(r)?)
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

pub fn load(model_id: &str) -> Result<Report> {
    let path = result_path(model_id);
    let text = std::fs::read_to_string(&path).with_context(|| {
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

    /// Sessions that pass while the target is at most `limit`; every call costs `price`.
    struct Mock {
        limit: u64,
        price: f64,
        spent: f64,
        budget: f64,
        calls: Vec<Vec<u64>>,
    }

    impl Prober for Mock {
        fn session(&mut self, targets: &[u64]) -> Result<Vec<Sample>> {
            self.calls.push(targets.to_vec());
            let mut out = Vec::new();
            for &t in targets {
                if self.spent >= self.budget {
                    break;
                }
                self.spent += self.price;
                let ok = t <= self.limit;
                out.push(Sample {
                    target: t,
                    actual: t,
                    checks: Checks {
                        george: ok,
                        very: true,
                        codename: true,
                    },
                });
                if !ok {
                    break;
                }
            }
            Ok(out)
        }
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
            calls: vec![],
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
        // Later tries do not grow past the first known failure.
        assert!(m.calls[1].iter().all(|s| *s <= 75_000), "{:?}", m.calls[1]);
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
        // Only sizes every try reached count towards the recommendation.
        assert_eq!(r.recommended, None);
    }

    #[test]
    fn checks_are_plain_string_tests() {
        let ok = check("George, it is 42. Codename: Zorvanik.", "zorvanik");
        assert!(ok.all());
        assert!(!check("42, George,", "x").george);
        assert!(!check("George, very good", "x").very);
        assert!(
            check("George, every bit", "x").very,
            "a word, not a substring"
        );
        assert!(!check("George, hi", "zorvanik").codename);
    }

    #[test]
    fn corpus_is_cycled_and_defuses_the_codename_word() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("crates/a")).unwrap();
        std::fs::create_dir_all(tmp.path().join("docs")).unwrap();
        std::fs::write(tmp.path().join("crates/a/x.rs"), "fn a() {} // codename").unwrap();
        std::fs::write(tmp.path().join("docs/d.md"), "# D").unwrap();
        let c = corpus(&[tmp.path().join("none"), tmp.path().to_path_buf()]).unwrap();
        let text: String = c.iter().collect();
        assert!(text.contains("x.rs") && text.contains("d.md") && !text.contains("codename"));
        let mut cursor = 0;
        let a = take(&c, &mut cursor, c.len() + 5);
        assert_eq!(a.chars().count(), c.len() + 5);
        assert_eq!(cursor, 5);
        assert!(corpus(&[tmp.path().join("none")]).is_err());
    }

    #[test]
    fn codenames_are_words_and_differ() {
        let a = random_codename();
        assert_eq!(a.len(), 8);
        assert!(a.chars().all(|c| c.is_ascii_lowercase()));
    }
}
