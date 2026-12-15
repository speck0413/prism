//! Auto: a chat on the `auto` model is routed by traits and a table.
//!
//! One cheap call (`[chat] router`, the `chat-route` prompt) rates the new message's traits
//! (cross-file work, several faults, concurrency, design, a repeated failure, a changed subject);
//! it never names a model. Prism's `[route] traits` table maps the traits to a model of
//! `[route] auto` (no trait: the first, the smallest). Prism acts on that only at free points
//! (the first message, a fresh session, after compaction, after the cache expired); in the middle
//! of a warm conversation only a large jump is offered. Behaviour counters the holder keeps
//! (failed turns, tool errors, a message sent again) offer the next model up `auto`, always
//! through a card. A switch of a chat that carries a conversation always asks first, with what
//! staying and switching cost: [`Decision::Ask`].
//!
//! Every decision is one [`Record`] in `.prism/runs/routing.jsonl` and in the chat's events.
//!
//! No wording a model or a person reads lives here; see `defaults/prompts/` (`chat-route`, and
//! the `auto_*` lines of `messages.md`).

use crate::config::Config;
use crate::workspace::Workspace;
use serde::{Deserialize, Serialize};

/// Claude Code writes its prompt cache at the one-hour tier, which costs twice the input price.
pub const WRITE_1H: f64 = 2.0;
/// The five-minute tier costs a quarter more than the input price.
pub const WRITE_5M: f64 = 1.25;
/// A cache read when the catalogue does not say: a tenth of the input price.
const READ_SHARE: f64 = 0.1;

/// A size of `[route]` (the run ladder; also what a trait's size word means).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Small,
    Medium,
    Large,
}

impl Size {
    pub fn word(self) -> &'static str {
        match self {
            Size::Small => "small",
            Size::Medium => "medium",
            Size::Large => "large",
        }
    }

    fn of_word(w: &str) -> Option<Size> {
        match w {
            "small" => Some(Size::Small),
            "medium" => Some(Size::Medium),
            "large" => Some(Size::Large),
            _ => None,
        }
    }
}

/// The model setting of `size`: an empty `medium` falls back to `small`, an empty `large` to
/// `medium` (the ladder stops there).
pub fn setting(cfg: &Config, size: Size) -> String {
    let r = &cfg.route;
    let small = r.small.trim();
    let medium = Some(r.medium.trim())
        .filter(|m| !m.is_empty())
        .unwrap_or(small);
    match size {
        Size::Small => small,
        Size::Medium => medium,
        Size::Large => Some(r.large.trim())
            .filter(|l| !l.is_empty())
            .unwrap_or(medium),
    }
    .to_string()
}

/// Whether a chat with this model override (`None`: the chat follows the settings) is on Auto.
pub fn is_auto(cfg: &Config, override_: Option<&str>) -> bool {
    match override_.map(str::trim) {
        Some(m) if !m.is_empty() && m != "auto" => false,
        _ => matches!(cfg.model.trim(), "" | "auto"),
    }
}

/// The models Auto may route to, cheapest first: `[route] auto`, else the sizes small to large
/// (each model once).
pub fn auto_list(cfg: &Config) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let from: Vec<String> = if cfg.route.auto.iter().any(|m| !m.trim().is_empty()) {
        cfg.route.auto.clone()
    } else {
        [Size::Small, Size::Medium, Size::Large]
            .iter()
            .map(|s| setting(cfg, *s))
            .collect()
    };
    for m in from {
        let m = m.trim().to_string();
        if !m.is_empty() && !out.contains(&m) {
            out.push(m);
        }
    }
    out
}

/// The model a chat on Auto is on: what Auto last switched to, else the first visible entry.
/// Empty means that every choice requires consent.
pub fn current(cfg: &Config, switched: Option<&str>) -> String {
    switched
        .map(str::to_string)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            auto_list(cfg)
                .into_iter()
                .find(|m| !above_pick(cfg, m))
                .unwrap_or_default()
        })
}

/// Resolve the initial chat choice even when the router is off or has no answer.
pub fn chat_setting(cfg: &Config, model: Option<&str>) -> String {
    match model.unwrap_or(&cfg.model).trim() {
        "" | "auto" => current(cfg, None),
        m => m.to_owned(),
    }
}

/// Never turn an empty Auto selection into a backend's default model.
pub fn checked_chat_setting(cfg: &Config, model: Option<&str>) -> anyhow::Result<String> {
    let setting = chat_setting(cfg, model);
    if setting.is_empty() {
        anyhow::bail!(
            "{}",
            crate::templates::message(None, "auto_no_visible_model", &[])
        );
    }
    Ok(setting)
}

/// Whether the picker leaves `model` out: switched off in Settings (`[route] hidden`), or not on
/// a `[route] pick` list that names models. Such a model is reached only through a cost card.
pub fn above_pick(cfg: &Config, model: &str) -> bool {
    let r = &cfg.route;
    r.hidden.iter().any(|h| h == model)
        || (r.pick.iter().any(|p| !p.trim().is_empty()) && !r.pick.iter().any(|p| p == model))
}

// ---- the router's traits -------------------------------------------------------------------

/// The traits the router rates (the names of its `TRAITS:` line).
pub const TRAITS: [&str; 6] = [
    "cross_file",
    "multi_defect",
    "concurrency",
    "design",
    "repeated_failure",
    "changed",
];

/// What the router said of a message: the traits it marked yes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Traits {
    pub yes: Vec<String>,
}

impl Traits {
    /// The traits of the router's answer: its last line that starts with `TRAITS:`, each known
    /// trait as `name=yes|no`. `None` when no such line (a bad line means stay).
    pub fn parse(answer: &str) -> Option<Traits> {
        let line = answer
            .lines()
            .rev()
            .find_map(|l| l.trim().strip_prefix("TRAITS:"))?;
        let mut yes = Vec::new();
        for pair in line.split_whitespace() {
            let Some((k, v)) = pair.split_once('=') else {
                continue;
            };
            let k = k.trim().to_ascii_lowercase();
            if TRAITS.contains(&k.as_str())
                && v.trim().eq_ignore_ascii_case("yes")
                && !yes.contains(&k)
            {
                yes.push(k);
            }
        }
        Some(Traits { yes })
    }

    pub fn has(&self, name: &str) -> bool {
        self.yes.iter().any(|y| y == name)
    }

    /// The person's subject changed (the topic judge's answer, from the same call).
    pub fn changed(&self) -> bool {
        self.has("changed")
    }
}

/// What Prism itself knows of the chat when a message comes (hard facts, never prose).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    /// The model setting the chat is on.
    pub model: String,
    /// Tokens the conversation carries.
    pub tokens: u64,
    /// Seconds since the last turn ended (`None`: no turn yet, or not known).
    pub cache_age_secs: Option<u64>,
    /// The cache tier the last turn wrote (`Some(false)`: five minutes); `None`: one hour.
    pub ttl_1h: Option<bool>,
    /// The conversation was compacted since the last routed message.
    pub compacted: bool,
    /// Troubled turns in a row: a turn that failed, had tool errors, or a message sent again.
    pub troubled: u32,
}

impl Facts {
    fn ttl_secs(&self, cfg: &Config) -> u64 {
        if self.ttl_1h == Some(false) {
            300.min(cfg.topics.warm_secs)
        } else {
            cfg.topics.warm_secs
        }
    }

    /// Whether the last turn's cache is still warm.
    pub fn warm(&self, cfg: &Config) -> bool {
        self.cache_age_secs
            .is_some_and(|a| a < self.ttl_secs(cfg) && self.tokens > 0)
    }

    fn write_share(&self) -> f64 {
        if self.ttl_1h == Some(false) {
            WRITE_5M
        } else {
            WRITE_1H
        }
    }
}

/// Where in a conversation a message comes: a free point (a switch costs little or nothing
/// extra), or the middle of a warm conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Point {
    /// Nothing carried yet: the first message, a fresh session.
    First,
    /// The conversation was compacted since the last message.
    Compacted,
    /// The cache expired: staying reads the history again too.
    Cold,
    /// A warm conversation: only a large jump is offered.
    Mid,
}

impl Point {
    pub fn of(cfg: &Config, f: &Facts) -> Point {
        if f.tokens == 0 {
            Point::First
        } else if f.compacted {
            Point::Compacted
        } else if !f.warm(cfg) && f.cache_age_secs.is_some() {
            Point::Cold
        } else {
            Point::Mid
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Point::First => "first",
            Point::Compacted => "compaction",
            Point::Cold => "cold",
            Point::Mid => "mid",
        }
    }
}

/// The router's answer with what it cost.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rated {
    pub traits: Traits,
    /// The router's raw last line (for the record).
    pub raw: String,
    pub ms: u64,
    pub usd: f64,
}

/// The facts as one line of the router's prompt.
fn facts_line(cfg: &Config, f: &Facts) -> String {
    let name = describe(cfg, &f.model).name;
    let cache = match f.cache_age_secs {
        None => "no turn yet".to_string(),
        Some(a) if f.warm(cfg) => format!("cache warm ({} min old)", a / 60),
        Some(a) => format!("cache expired ({} min old)", a / 60),
    };
    let mut s = format!("on {name}, {} tokens carried, {cache}", f.tokens);
    if f.troubled > 0 {
        s.push_str(&format!(", {} troubled turns in a row", f.troubled));
    }
    s
}

/// Ask the router (`[chat] router`) for the traits of `message`; `recent` are the person's
/// messages before it in this topic. `None`: the router is off or gave no `TRAITS:` line
/// (offline, an error): the chat stays where it is.
pub fn rate(
    ws: &Workspace,
    cfg: &Config,
    message: &str,
    recent: &[String],
    facts: &Facts,
) -> Option<Rated> {
    let cmd = cfg.chat.router.trim();
    if cmd.is_empty() || cmd == "off" {
        return None;
    }
    // The built-in rater sends the prompt to a hosted service. A list
    // consisting entirely of the user's own entries need not contact it.
    if cmd == "auto" && auto_list(cfg).iter().all(|m| cfg.model_entry(m).is_some()) {
        return None;
    }
    let prompt = crate::templates::text(
        Some(ws),
        "chat-route",
        &[
            ("recent", &recent.join("\n")),
            ("message", message),
            ("facts", &facts_line(cfg, facts)),
        ],
    );
    let t = std::time::Instant::now();
    let (said, usd) =
        crate::topics::run_command_priced(cmd, crate::topics::ROUTER_SYSTEM, &prompt, &ws.root)?;
    let traits = Traits::parse(&said)?;
    let raw = said
        .lines()
        .rev()
        .find(|l| l.trim().starts_with("TRAITS:"))
        .unwrap_or_default()
        .trim()
        .to_string();
    Some(Rated {
        traits,
        raw,
        ms: t.elapsed().as_millis() as u64,
        usd,
    })
}

/// The model the traits call for: the dearest of the table's answers for the traits marked yes
/// (a size word, a model, or `next` = one step up `auto` from `current`), else the first of
/// `auto`. Answers that are not on `auto` are skipped.
pub fn target(cfg: &Config, traits: &Traits, current: &str) -> String {
    let auto = auto_list(cfg);
    let rank = |m: &str| auto.iter().position(|a| a == m);
    let mut best = 0usize;
    for t in &traits.yes {
        let Some(v) = cfg.route.traits.get(t).map(|v| v.trim()) else {
            continue;
        };
        let m = match v {
            "next" => {
                let i = rank(current).map_or(0, |i| i + 1);
                auto.get(i.min(auto.len().saturating_sub(1))).cloned()
            }
            w => Some(Size::of_word(w).map_or(w.to_string(), |s| setting(cfg, s))),
        };
        if let Some(i) = m.as_deref().and_then(rank) {
            best = best.max(i);
        }
    }
    auto.get(best)
        .cloned()
        .unwrap_or_else(|| current.to_string())
}

/// The next model up `auto` from `current` (`None` at the top).
pub fn next_up(cfg: &Config, current: &str) -> Option<String> {
    let auto = auto_list(cfg);
    let i = auto.iter().position(|a| a == current).map_or(0, |i| i + 1);
    auto.get(i).cloned()
}

// ---- prices --------------------------------------------------------------------------------

/// What a model setting is: the id it runs, its name for people, and its prices (USD per
/// million tokens) when they are known. A model of your own is named as written; its prices are
/// its entry's `price_in` (none when 0).
#[derive(Debug, Clone, PartialEq)]
pub struct Described {
    pub id: String,
    pub name: String,
    pub input_usd_per_mtok: Option<f64>,
    /// The cache-read price, when the catalogue says.
    pub read_usd_per_mtok: Option<f64>,
    /// Higher prices for a long prompt (the catalogue's tiers).
    pub tiers: Vec<crate::catalogue::Tier>,
}

impl Described {
    /// Input and cache-read prices of a request with a prompt of `tokens`.
    fn prices_at(&self, tokens: u64) -> Option<(f64, f64)> {
        let (mut input, mut read) = (self.input_usd_per_mtok, self.read_usd_per_mtok);
        if let Some(t) = self.tiers.iter().rev().find(|t| tokens > t.above) {
            input = t.input.or(input);
            read = t.cache_read.or(read);
        }
        let input = input?;
        Some((input, read.unwrap_or(input * READ_SHARE)))
    }
}

pub fn describe(cfg: &Config, setting: &str) -> Described {
    let own = |e: Option<&crate::config::ModelEntry>| Described {
        id: setting.to_string(),
        name: setting.to_string(),
        input_usd_per_mtok: e.map(|e| e.price_in).filter(|p| *p > 0.0),
        read_usd_per_mtok: None,
        tiers: Vec::new(),
    };
    if let Some(e) = cfg.model_entry(setting) {
        return own(Some(&e));
    }
    let Some(provider) = crate::backend::provider_of(cfg, &cfg.backend) else {
        return own(None);
    };
    let models = crate::models::Models::new(cfg);
    let r = models.resolve(provider, setting);
    let found = models.catalogue().find(provider, &r.id);
    Described {
        name: found
            .map(|m| m.name.trim_start_matches("Claude ").to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| {
                // A family word the catalogue does not know yet reads as a name ("Sonnet").
                let n = crate::words::model_name(&r.id);
                if n.chars().all(|c| c.is_ascii_lowercase()) {
                    let mut c = n.chars();
                    c.next()
                        .map(|x| x.to_ascii_uppercase().to_string() + c.as_str())
                        .unwrap_or_default()
                } else {
                    n
                }
            }),
        input_usd_per_mtok: found.and_then(|m| m.input),
        read_usd_per_mtok: found.and_then(|m| m.cache_read),
        tiers: found.map(|m| m.tiers.clone()).unwrap_or_default(),
        id: r.id,
    }
}

/// What staying and switching cost for the next message, two-sided and cache-aware.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Quote {
    /// The next message on the current model: a cache read while warm, a new write when cold.
    pub stay_usd: Option<f64>,
    /// The next message on the new model: the whole history written to its cache (a reload), or
    /// a fresh start with a handoff note.
    pub switch_usd: Option<f64>,
    /// What the switch costs over staying.
    pub extra_usd: Option<f64>,
    /// Each later turn on the new model, and on the current one (the history read from cache).
    pub per_turn_usd: Option<f64>,
    pub per_turn_now_usd: Option<f64>,
    pub warm: bool,
    /// The bigger model starts fresh from a written handoff note (the history is too large to
    /// reload).
    pub handoff: bool,
}

/// The prices of moving `tokens` of history from `from` to `to`.
pub fn quote(cfg: &Config, facts: &Facts, from: &Described, to: &Described, up: bool) -> Quote {
    let h = facts.tokens;
    let warm = facts.warm(cfg);
    let write = facts.write_share();
    let handoff = up && h >= cfg.route.handoff_tokens && cfg.route.handoff_tokens > 0;
    let per_m = |t: u64, price: f64| t as f64 / 1e6 * price;
    let stay = from
        .prices_at(h)
        .map(|(input, read)| per_m(h, if warm { read } else { input * write }));
    let loaded = if handoff { cfg.topics.base_tokens } else { h };
    let switch = to
        .prices_at(loaded)
        .map(|(input, _)| per_m(loaded, input * write));
    Quote {
        stay_usd: stay,
        switch_usd: switch,
        extra_usd: switch.map(|s| (s - stay.unwrap_or(0.0)).max(0.0)),
        per_turn_usd: to.prices_at(loaded).map(|(_, read)| per_m(loaded, read)),
        per_turn_now_usd: from.prices_at(h).map(|(_, read)| per_m(h, read)),
        warm,
        handoff,
    }
}

// ---- the decision --------------------------------------------------------------------------

/// The question before Auto changes the model of a chat that carries a conversation.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    /// The model setting to switch to.
    pub to: String,
    pub to_name: String,
    pub from_name: String,
    /// Context the new model reads again.
    pub tokens: u64,
    /// What the switch costs over staying, when the prices are known.
    pub cost_usd: Option<f64>,
    pub quote: Quote,
    /// The model is not in the picker (reached only through this card, under a daily cap).
    pub above_pick: bool,
    /// What called for it: a free point word (`first`, `compaction`, `cold`), `mid` (a large
    /// jump) or `signal` (the behaviour counters).
    pub trigger: String,
    /// The question, and the words of its two buttons.
    pub text: String,
    pub switch: String,
    pub keep: String,
    /// The keys of a terminal (`S = switch | K = keep ...`).
    pub keys: String,
}

/// What a message on Auto does (one per message: the size of `Ask` does not matter).
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum Decision {
    /// Send it on the model the chat is on.
    Stay,
    /// Switch to this model setting without asking (nothing carried yet), then send.
    Switch(String),
    /// Ask the person first.
    Ask(Offer),
}

impl Decision {
    pub fn word(&self) -> &'static str {
        match self {
            Decision::Stay => "stay",
            Decision::Switch(_) => "switch",
            Decision::Ask(_) => "ask",
        }
    }
}

/// Why a decision came out as it did (for the record).
#[derive(Debug, Clone, PartialEq)]
pub struct Decided {
    pub decision: Decision,
    pub point: Point,
    /// The model the traits (or the counters) called for.
    pub wanted: String,
    /// `same`, `step_down_waits`, `small_jump_waits`, `capped`, `free`, `asked`, `escalate`.
    pub why: &'static str,
    pub quote: Quote,
    pub above_pick: bool,
}

/// What to do with a message whose traits are `traits` on a chat with `facts`. `escalate`: the
/// behaviour counters call for the next model up, through a card, wherever the chat is.
/// `spent_above_pick`: what Auto spent today on models the picker leaves out.
pub fn decide(
    ws: Option<&Workspace>,
    cfg: &Config,
    facts: &Facts,
    traits: &Traits,
    escalate: bool,
    spent_above_pick: f64,
) -> Decided {
    let current = facts.model.clone();
    let point = Point::of(cfg, facts);
    let auto = auto_list(cfg);
    let rank = |m: &str| auto.iter().position(|a| a == m);
    let (wanted, signal) = match escalate.then(|| next_up(cfg, &current)).flatten() {
        Some(up) => (up, true),
        None => (target(cfg, traits, &current), false),
    };
    let (from_d, to_d) = (describe(cfg, &current), describe(cfg, &wanted));
    let above = above_pick(cfg, &wanted);
    let up = match (rank(&current), rank(&wanted)) {
        (Some(c), Some(w)) => w > c,
        (None, Some(_)) => true,
        _ => false,
    };
    let quote = quote(cfg, facts, &from_d, &to_d, up);
    let out = |decision: Decision, why: &'static str| Decided {
        decision,
        point,
        wanted: wanted.clone(),
        why,
        quote,
        above_pick: above,
    };
    if above && spent_above_pick >= cfg.route.above_pick_usd_per_day {
        return out(Decision::Stay, "capped");
    }
    if wanted.trim().is_empty() || from_d.id == to_d.id {
        return out(Decision::Stay, "same");
    }
    if point == Point::Mid && !signal {
        if !up {
            return out(Decision::Stay, "step_down_waits");
        }
        let jump = match (rank(&current), rank(&wanted)) {
            (Some(c), Some(w)) => w - c,
            _ => usize::MAX,
        };
        if jump < cfg.route.jump.max(1) {
            return out(Decision::Stay, "small_jump_waits");
        }
    }
    if facts.tokens == 0 && !above {
        return out(Decision::Switch(wanted.clone()), "free");
    }
    let offer = offer(
        ws,
        cfg,
        &wanted,
        &from_d,
        &to_d,
        facts,
        quote,
        above,
        if signal { "signal" } else { point.word() },
        spent_above_pick,
    );
    out(
        Decision::Ask(offer),
        if signal { "escalate" } else { "asked" },
    )
}

#[allow(clippy::too_many_arguments)]
fn offer(
    ws: Option<&Workspace>,
    cfg: &Config,
    to: &str,
    from_d: &Described,
    to_d: &Described,
    facts: &Facts,
    q: Quote,
    above: bool,
    trigger: &str,
    spent: f64,
) -> Offer {
    let msg = |key: &str, vars: &[(&str, &str)]| crate::templates::message(ws, key, vars);
    // The card says "about $x": a tiny amount reads as its smallest step, never "$<0.0001".
    let money = |v: Option<f64>| {
        v.map(|c| {
            let c = if c > 0.0 { c.max(0.0001) } else { c };
            crate::text::usd(c).replace(['$', '<'], "")
        })
        .unwrap_or_default()
    };
    let ratio = match (to_d.prices_at(0), from_d.prices_at(0)) {
        (Some((a, _)), Some((b, _))) if b > 0.0 => {
            let r = a / b;
            if r >= 10.0 {
                format!("{r:.0}")
            } else {
                format!("{r:.1}").trim_end_matches(".0").to_string()
            }
        }
        _ => String::new(),
    };
    let (extra, switch, stay) = (money(q.extra_usd), money(q.switch_usd), money(q.stay_usd));
    let (per, now) = (money(q.per_turn_usd), money(q.per_turn_now_usd));
    let tokens = format!("{}k", facts.tokens.div_ceil(1000));
    let left = money(Some((cfg.route.above_pick_usd_per_day - spent).max(0.0)));
    let names = [
        ("to", to_d.name.as_str()),
        ("from", from_d.name.as_str()),
        ("cost", extra.as_str()),
        ("extra", extra.as_str()),
        ("switch", switch.as_str()),
        ("stay", stay.as_str()),
        ("ratio", ratio.as_str()),
        ("per_turn", per.as_str()),
        ("per_turn_now", now.as_str()),
        ("tokens", tokens.as_str()),
        ("left", left.as_str()),
    ];
    let key = if q.switch_usd.is_none() {
        "auto_switch_free"
    } else if q.handoff {
        "auto_switch_handoff"
    } else if q.warm {
        "auto_switch"
    } else {
        "auto_switch_cold"
    };
    let mut text = msg(key, &names);
    if q.switch_usd.is_some() && !per.is_empty() && !now.is_empty() {
        text.push(' ');
        text.push_str(&msg("auto_switch_per_turn", &names));
    }
    if above {
        text.push(' ');
        text.push_str(&msg("auto_switch_above_pick", &names));
    }
    Offer {
        to: to.to_string(),
        to_name: to_d.name.clone(),
        from_name: from_d.name.clone(),
        tokens: facts.tokens,
        cost_usd: q.extra_usd,
        quote: q,
        above_pick: above,
        trigger: trigger.to_string(),
        text,
        switch: msg("auto_switch_yes", &names),
        keep: msg("auto_switch_keep", &names),
        keys: msg("auto_switch_keys", &names),
    }
}

/// The note after the person answered an offer.
pub fn answered(ws: Option<&Workspace>, offer: &Offer, switched: bool) -> String {
    let vars = [
        ("to", offer.to_name.as_str()),
        ("from", offer.from_name.as_str()),
    ];
    crate::templates::message(
        ws,
        if switched {
            "auto_switched"
        } else {
            "auto_kept"
        },
        &vars,
    )
}

/// The last few of the person's messages in a topic, before the newest one, for the router.
pub fn recent(messages: &[String], newest: &str) -> Vec<String> {
    let mut v: Vec<String> = messages.to_vec();
    if v.last().is_some_and(|m| m == newest) {
        v.pop();
    }
    let from = v.len().saturating_sub(3);
    v.split_off(from)
}

/// Both steps for a chat window that keeps no counters: the router's traits, then the decision
/// for a chat with `facts`; the decision is recorded. `None`: no traits came back, the message
/// goes on as it is. Blocks for the router's call, so windows run it off their drawing thread.
pub fn route(
    ws: &Workspace,
    cfg: &Config,
    message: &str,
    recent: &[String],
    facts: &Facts,
) -> Option<Decision> {
    let rated = rate(ws, cfg, message, recent, facts)?;
    let spent = spent_above_pick_checked();
    let d = decide(Some(ws), cfg, facts, &rated.traits, false, spent);
    Record::of(cfg, "", "", facts, Some(&rated), &d).append(ws);
    Some(d.decision)
}

// ---- the decision record (D05) -------------------------------------------------------------

/// One routing decision, as `.prism/runs/routing.jsonl` and the chat's events keep it. The
/// person's answer to a card follows as a line of its own ([`Answer`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Record {
    pub ts: u64,
    /// The card's id when it asked; empty otherwise.
    pub id: String,
    pub chat: String,
    pub topic: String,
    /// `first`, `compaction`, `cold`, `mid` or `signal`.
    pub trigger: String,
    /// The router command (`auto` = the minimal Haiku call).
    pub router: String,
    pub raw: String,
    pub traits: Vec<String>,
    pub router_ms: u64,
    pub router_usd: f64,
    /// The model setting the chat was on, and the one the traits called for.
    pub from: String,
    pub wanted: String,
    /// `stay`, `switch` or `ask`.
    pub decision: String,
    pub why: String,
    pub tokens: u64,
    pub cache_age_secs: Option<u64>,
    pub warm: bool,
    /// `1h` or `5m`: the cache tier the last turn wrote.
    pub ttl: String,
    pub stay_usd: Option<f64>,
    pub switch_usd: Option<f64>,
    pub extra_usd: Option<f64>,
    pub handoff: bool,
    pub above_pick: bool,
    pub troubled: u32,
    /// Fallbacks so far in this workspace (the D22 counter).
    pub fallbacks: u64,
}

/// The person's answer to the card of record `id`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Answer {
    pub ts: u64,
    pub id: String,
    /// `switch` or `keep`.
    pub answer: String,
    pub answer_secs: u64,
}

impl Record {
    pub fn of(
        cfg: &Config,
        chat: &str,
        topic: &str,
        facts: &Facts,
        rated: Option<&Rated>,
        d: &Decided,
    ) -> Record {
        let trigger = match &d.decision {
            Decision::Ask(o) => o.trigger.clone(),
            _ => d.point.word().to_string(),
        };
        Record {
            ts: crate::topics::now(),
            id: String::new(),
            chat: chat.to_string(),
            topic: topic.to_string(),
            trigger,
            router: cfg.chat.router.clone(),
            raw: rated.map(|r| r.raw.clone()).unwrap_or_default(),
            traits: rated.map(|r| r.traits.yes.clone()).unwrap_or_default(),
            router_ms: rated.map_or(0, |r| r.ms),
            router_usd: rated.map_or(0.0, |r| r.usd),
            from: facts.model.clone(),
            wanted: d.wanted.clone(),
            decision: d.decision.word().to_string(),
            why: d.why.to_string(),
            tokens: facts.tokens,
            cache_age_secs: facts.cache_age_secs,
            warm: d.quote.warm,
            ttl: if facts.ttl_1h == Some(false) {
                "5m"
            } else {
                "1h"
            }
            .into(),
            stay_usd: d.quote.stay_usd,
            switch_usd: d.quote.switch_usd,
            extra_usd: d.quote.extra_usd,
            handoff: d.quote.handoff,
            above_pick: d.above_pick,
            troubled: facts.troubled,
            fallbacks: 0,
        }
    }

    /// Append to `.prism/runs/routing.jsonl` (with the workspace's fallback count).
    pub fn append(mut self, ws: &Workspace) -> Record {
        self.fallbacks = crate::fallback::count(ws);
        append_line(ws, &self);
        self
    }
}

impl Answer {
    pub fn append(&self, ws: &Workspace) {
        append_line(ws, self);
    }
}

pub fn log_path(ws: &Workspace) -> std::path::PathBuf {
    ws.runs_dir().join("routing.jsonl")
}

fn append_line<T: Serialize>(ws: &Workspace, v: &T) {
    if let Ok(line) = serde_json::to_string(v) {
        let _ = crate::statefile::append_rotating(&log_path(ws), &line, ROUTING_LOG_MAX);
    }
}

/// How large `routing.jsonl` grows before it is moved to `routing.jsonl.1` (only the latest
/// decisions are read back).
const ROUTING_LOG_MAX: u64 = 8 * 1024 * 1024;

// ---- the daily cap above the picker ---------------------------------------------------------

fn ledger() -> std::path::PathBuf {
    crate::registry::state_dir().join("above-pick.jsonl")
}

fn today() -> u64 {
    crate::topics::now() / 86_400
}

/// Count `usd` a turn spent on `model`, a model the picker leaves out (for the daily cap).
pub fn spend_above_pick(model: &str, usd: f64) {
    spend_at(&ledger(), model, usd);
}

/// The append holds the ledger's exclusive lock, so a reader never sees half a line and two
/// projects' spends never interleave.
fn spend_at(path: &std::path::Path, model: &str, usd: f64) {
    use std::io::Write;
    if usd <= 0.0 {
        return;
    }
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    // `read` is for Windows: LockFileEx needs read or write access, and append alone is neither.
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)
    {
        if f.lock().is_ok() {
            let line = serde_json::json!({"day": today(), "model": model, "usd": usd});
            let _ = f.write_all(format!("{line}\n").as_bytes());
            let _ = f.unlock();
        }
    }
}

/// What Auto spent today (UTC) on models the picker leaves out, over every project. For showing:
/// a ledger that cannot be read shows 0. A decision uses [`spent_above_pick_checked`].
pub fn spent_above_pick_today() -> f64 {
    read_spent(&ledger()).unwrap_or(0.0)
}

/// The same for the daily cap check: a ledger that cannot be read counts as "over the cap", so
/// the model is asked about (or held) and never spent on unseen.
pub fn spent_above_pick_checked() -> f64 {
    spent_checked_at(&ledger())
}

fn spent_checked_at(path: &std::path::Path) -> f64 {
    read_spent(path).unwrap_or(f64::INFINITY)
}

/// The ledger's total for today, read under its shared lock. A ledger that does not exist yet is 0.
/// Lines are added in time order, so only the end of the ledger is read: back to the first line
/// of an earlier day (the ledger keeps every day, and the cap is checked on every turn).
fn read_spent(path: &std::path::Path) -> std::io::Result<f64> {
    read_spent_on(path, today())
}

fn read_spent_on(path: &std::path::Path, day: u64) -> std::io::Result<f64> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0.0),
        Err(e) => return Err(e),
    };
    f.lock_shared()?;
    let len = f.metadata()?.len();
    let mut want: u64 = 64 * 1024;
    loop {
        let from = len.saturating_sub(want);
        f.seek(SeekFrom::Start(from))?;
        let mut bytes = Vec::new();
        f.read_to_end(&mut bytes)?;
        let text = String::from_utf8_lossy(&bytes);
        // The first line of a part read from the middle may be cut: it is skipped.
        let mut lines = text.lines();
        if from > 0 {
            lines.next();
        }
        let days: Vec<(u64, f64)> = lines
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter_map(|v| Some((v["day"].as_u64()?, v["usd"].as_f64().unwrap_or(0.0))))
            .collect();
        let reached_earlier = days.first().is_some_and(|(d, _)| *d < day);
        if from == 0 || reached_earlier {
            let _ = f.unlock();
            return Ok(days
                .iter()
                .filter(|(d, _)| *d == day)
                .map(|(_, u)| u)
                .fold(0.0, |a, b| a + b));
        }
        want = want.saturating_mul(4);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(small: &str, medium: &str, large: &str) -> Config {
        let mut c = Config::default();
        c.route.small = small.into();
        c.route.medium = medium.into();
        c.route.large = large.into();
        c
    }

    fn priced(id: &str, name: &str, input: f64, read: f64) -> Described {
        Described {
            id: id.into(),
            name: name.into(),
            input_usd_per_mtok: Some(input),
            read_usd_per_mtok: Some(read),
            tiers: Vec::new(),
        }
    }

    fn facts(model: &str, tokens: u64, age: Option<u64>) -> Facts {
        Facts {
            model: model.into(),
            tokens,
            cache_age_secs: age,
            ..Facts::default()
        }
    }

    fn traits(yes: &[&str]) -> Traits {
        Traits {
            yes: yes.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn the_traits_line_is_read_and_anything_else_is_no_answer() {
        let t = Traits::parse(
            "thinking...\nTRAITS: cross_file=yes multi_defect=no design=YES changed=yes bogus=yes",
        )
        .unwrap();
        assert_eq!(t.yes, ["cross_file", "design", "changed"]);
        assert!(t.changed());
        assert_eq!(Traits::parse("MEDIUM"), None);
        assert_eq!(Traits::parse("TRAITS:").unwrap().yes, Vec::<String>::new());
    }

    #[test]
    fn sizes_map_to_their_route_models_and_empty_ones_fall_down_the_ladder() {
        let c = cfg("haiku", "sonnet", "");
        assert_eq!(setting(&c, Size::Small), "haiku");
        assert_eq!(setting(&c, Size::Large), "sonnet");
        assert_eq!(auto_list(&c), ["haiku", "sonnet"]);
        let mut c = cfg("qwen4", "", "opus");
        assert_eq!(setting(&c, Size::Medium), "qwen4");
        assert_eq!(auto_list(&c), ["qwen4", "opus"]);
        c.route.auto = vec![
            "haiku".into(),
            "sonnet".into(),
            "opus".into(),
            "fable".into(),
        ];
        assert_eq!(auto_list(&c).len(), 4);
        assert_eq!(current(&c, None), "haiku");
    }

    #[test]
    fn auto_needs_consent_before_starting_above_the_picker() {
        let mut c = cfg("haiku", "sonnet", "opus");
        c.route.auto = vec!["opus".into()];
        c.route.hidden = vec!["opus".into()];
        c.route.above_pick_usd_per_day = 0.0;
        c.chat.router = "off".into();
        let d = tempfile::tempdir().unwrap();
        crate::init::init(d.path()).unwrap();
        let ws = Workspace::at(d.path());
        let setup = crate::setup::Setup::from_config(c.clone());
        assert!(setup
            .chat_session(&ws, crate::modes::Kind::Ask, None, None, &[])
            .is_err());
        assert_eq!(chat_setting(&c, Some("opus")), "opus");
        c.route.auto.push("sonnet".into());
        assert_eq!(chat_setting(&c, None), "sonnet");
        assert_eq!(
            decide(None, &c, &facts("opus", 0, None), &traits(&[]), false, 0.0).why,
            "capped"
        );
        c.route.above_pick_usd_per_day = 10.0;
        assert_eq!(current(&c, None), "sonnet");
        assert!(matches!(
            decide(
                None,
                &c,
                &facts("sonnet", 0, None),
                &traits(&[]),
                false,
                0.0
            )
            .decision,
            Decision::Ask(_)
        ));
    }

    #[test]
    fn auto_is_the_setting_unless_the_chat_chose_a_model() {
        let mut c = Config {
            model: "auto".into(),
            ..Config::default()
        };
        assert!(is_auto(&c, None));
        assert!(is_auto(&c, Some("auto")));
        assert!(!is_auto(&c, Some("sonnet")));
        c.model = "sonnet".into();
        assert!(!is_auto(&c, None));
        assert_eq!(
            current(&cfg("haiku", "sonnet", ""), Some("sonnet")),
            "sonnet"
        );
    }

    #[test]
    fn the_table_maps_traits_to_a_model_and_no_trait_is_the_smallest() {
        let mut c = cfg("haiku", "sonnet", "opus");
        assert_eq!(target(&c, &traits(&[]), "sonnet"), "haiku");
        assert_eq!(target(&c, &traits(&["changed"]), "sonnet"), "haiku");
        assert_eq!(target(&c, &traits(&["design"]), "haiku"), "sonnet");
        // The dearest answer wins.
        assert_eq!(
            target(&c, &traits(&["design", "multi_defect"]), "haiku"),
            "opus"
        );
        // `next` is one step up from the chat's model.
        assert_eq!(target(&c, &traits(&["repeated_failure"]), "sonnet"), "opus");
        assert_eq!(target(&c, &traits(&["repeated_failure"]), "opus"), "opus");
        // An answer that is not on `auto` is skipped.
        c.route.traits.insert("design".into(), "fable".into());
        assert_eq!(target(&c, &traits(&["design"]), "haiku"), "haiku");
    }

    #[test]
    fn auto_acts_at_free_points_and_mid_chat_only_on_a_large_jump() {
        let mut c = cfg("haiku", "sonnet", "opus");
        let warm = facts("haiku", 40_000, Some(60));
        // Mid-chat, warm: one step up waits; a step down waits.
        let d = decide(None, &c, &warm, &traits(&["design"]), false, 0.0);
        assert_eq!((d.decision, d.why), (Decision::Stay, "small_jump_waits"));
        let d = decide(
            None,
            &c,
            &facts("sonnet", 40_000, Some(60)),
            &traits(&[]),
            false,
            0.0,
        );
        assert_eq!((d.decision, d.why), (Decision::Stay, "step_down_waits"));
        // Two steps up mid-chat: a card.
        let d = decide(None, &c, &warm, &traits(&["multi_defect"]), false, 0.0);
        assert!(matches!(d.decision, Decision::Ask(ref o) if o.to == "opus" && o.trigger == "mid"));
        // The first message switches at once; after the cache expired a step down is offered.
        let d = decide(
            None,
            &c,
            &facts("haiku", 0, None),
            &traits(&["design"]),
            false,
            0.0,
        );
        assert_eq!(d.decision, Decision::Switch("sonnet".into()));
        let cold = facts("sonnet", 40_000, Some(4000));
        let d = decide(None, &c, &cold, &traits(&[]), false, 0.0);
        assert!(
            matches!(d.decision, Decision::Ask(ref o) if o.to == "haiku" && o.trigger == "cold")
        );
        // So is a compacted conversation.
        let mut comp = facts("haiku", 9_000, Some(60));
        comp.compacted = true;
        let d = decide(None, &c, &comp, &traits(&["design"]), false, 0.0);
        assert!(matches!(d.decision, Decision::Ask(ref o) if o.trigger == "compaction"));
        // The counters offer the next model up mid-chat.
        let d = decide(None, &c, &warm, &traits(&[]), true, 0.0);
        assert!(
            matches!(d.decision, Decision::Ask(ref o) if o.to == "sonnet" && o.trigger == "signal")
        );
        // jump = 1 offers every step up.
        c.route.jump = 1;
        let d = decide(None, &c, &warm, &traits(&["design"]), false, 0.0);
        assert!(matches!(d.decision, Decision::Ask(_)));
    }

    #[test]
    fn the_daily_ledger_is_summed_under_lock_and_an_unreadable_one_is_over_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("above-pick.jsonl");
        assert_eq!(spent_checked_at(&path), 0.0, "no ledger yet: nothing spent");
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    for _ in 0..25 {
                        spend_at(&path, "opus", 0.01);
                    }
                });
            }
        });
        assert!((spent_checked_at(&path) - 1.0).abs() < 1e-9);
        // A ledger that cannot be read must not look like 0: the cap check then stops the model.
        let broken = dir.path().join("broken");
        std::fs::create_dir(&broken).unwrap();
        assert!(spent_checked_at(&broken) >= 1e9);
        let mut c = cfg("haiku", "sonnet", "opus");
        c.route.pick = vec!["haiku".into()];
        let d = decide(
            None,
            &c,
            &facts("haiku", 0, None),
            &traits(&["multi_defect"]),
            false,
            spent_checked_at(&broken),
        );
        assert_eq!(d.why, "capped");
    }

    /// Today's total is found at the end of a long ledger, also when today's lines start in the
    /// middle of a part read from the end.
    #[test]
    fn only_the_end_of_a_long_ledger_counts_today() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("above-pick.jsonl");
        let mut text = String::new();
        for d in 0..9000u64 {
            text.push_str(&format!(
                "{{\"day\":{},\"model\":\"opus\",\"usd\":5.0}}\n",
                100 + d / 100
            ));
        }
        for _ in 0..3000 {
            text.push_str("{\"day\":500,\"model\":\"opus\",\"usd\":0.5}\n");
        }
        std::fs::write(&path, &text).unwrap();
        assert!(
            text.len() > 64 * 1024 * 4,
            "today's lines need more than one part"
        );
        assert!((read_spent_on(&path, 500).unwrap() - 1500.0).abs() < 1e-6);
        assert_eq!(read_spent_on(&path, 501).unwrap(), 0.0);
        assert!((read_spent_on(&path, 100).unwrap() - 500.0).abs() < 1e-6);
    }

    #[test]
    fn a_model_above_the_picker_always_asks_and_stops_at_the_daily_cap() {
        let mut c = cfg("haiku", "sonnet", "opus");
        c.route.pick = vec!["haiku".into(), "sonnet".into()];
        assert!(above_pick(&c, "opus") && !above_pick(&c, "sonnet"));
        let first = facts("haiku", 0, None);
        let d = decide(None, &c, &first, &traits(&["multi_defect"]), false, 0.0);
        let Decision::Ask(o) = d.decision else {
            panic!("asks even with nothing carried")
        };
        assert!(o.above_pick);
        assert!(o.text.contains("not in your picker"), "{}", o.text);
        let d = decide(None, &c, &first, &traits(&["multi_defect"]), false, 2.0);
        assert_eq!((d.decision, d.why), (Decision::Stay, "capped"));
        // Hidden in Settings counts the same.
        c.route.pick.clear();
        c.route.hidden = vec!["opus".into()];
        assert!(above_pick(&c, "opus"));
    }

    #[test]
    fn a_switch_is_priced_both_ways_with_the_one_hour_write_and_the_cache_state() {
        let c = cfg("haiku", "sonnet", "opus");
        let sonnet = priced("claude-sonnet-5-5", "Sonnet 5.5", 2.0, 0.1);
        let opus = priced("claude-opus-5-5", "Opus 5.5", 4.0, 0.2);
        // 60k on Sonnet, warm: staying reads at $0.006, Opus writes 60k at 2x $4 = $0.48.
        let warm = facts("sonnet", 60_000, Some(120));
        let q = quote(&c, &warm, &sonnet, &opus, false);
        assert!(q.warm);
        assert!((q.stay_usd.unwrap() - 0.006).abs() < 1e-9);
        assert!((q.switch_usd.unwrap() - 0.48).abs() < 1e-9);
        assert!((q.extra_usd.unwrap() - 0.474).abs() < 1e-9);
        // Cold: staying writes again too, so only the difference is extra.
        let cold = facts("sonnet", 60_000, Some(4000));
        let q = quote(&c, &cold, &sonnet, &opus, false);
        assert!(!q.warm);
        assert!((q.stay_usd.unwrap() - 0.24).abs() < 1e-9);
        assert!((q.extra_usd.unwrap() - 0.24).abs() < 1e-9);
        // The five-minute tier (when the usage says so) writes at a quarter more.
        let mut five = facts("sonnet", 60_000, Some(4000));
        five.ttl_1h = Some(false);
        let q = quote(&c, &five, &sonnet, &opus, false);
        assert!((q.switch_usd.unwrap() - 0.3).abs() < 1e-9);
        // Haiku above 100k prompt tokens takes its higher tier.
        let mut haiku = priced("claude-haiku-5-5", "Haiku 5.5", 0.1, 0.01);
        haiku.tiers = vec![crate::catalogue::Tier {
            above: 100_000,
            input: Some(0.5),
            cache_read: Some(0.05),
        }];
        let big = facts("haiku", 150_000, Some(60));
        let q = quote(&c, &big, &haiku, &sonnet, false);
        assert!((q.stay_usd.unwrap() - 0.0075).abs() < 1e-9);
        assert!((q.switch_usd.unwrap() - 0.6).abs() < 1e-9);
        // Up past handoff_tokens: a fresh start with a note, not a reload.
        let q = quote(&c, &big, &haiku, &sonnet, true);
        assert!(q.handoff);
        assert!((q.switch_usd.unwrap() - 4000.0 / 1e6 * 4.0).abs() < 1e-9);
    }

    #[test]
    fn the_card_names_both_models_the_cache_state_and_both_prices() {
        let c = cfg("haiku", "sonnet", "opus");
        let sonnet = priced("claude-sonnet-5-5", "Sonnet 5.5", 2.0, 0.1);
        let opus = priced("claude-opus-5-5", "Opus 5.5", 4.0, 0.2);
        let warm = facts("sonnet", 30_000, Some(120));
        let q = quote(&c, &warm, &sonnet, &opus, true);
        let o = offer(
            None, &c, "opus", &sonnet, &opus, &warm, q, false, "mid", 0.0,
        );
        assert_eq!(
            (o.to_name.as_str(), o.from_name.as_str()),
            ("Opus 5.5", "Sonnet 5.5")
        );
        assert_eq!(
            o.text,
            "It appears needs have changed and Opus 5.5 is the ideal model. Loading this conversation costs about $0.24 extra now (the cache is warm on Sonnet 5.5); later turns about 2x. Each later turn reads it for about $0.0060 (now $0.0030)."
        );
        assert_eq!(o.switch, "Switch");
        assert_eq!(o.keep, "Keep Sonnet 5.5");
        assert_eq!(o.keys, "S = switch | K = keep Sonnet 5.5");
        // A tiny amount reads as its smallest step (a short real chat on Haiku).
        let haiku = priced("claude-haiku-5-5", "Haiku 5.5", 0.1, 0.01);
        let short = facts("haiku", 4_000, Some(60));
        let q = quote(&c, &short, &haiku, &sonnet, true);
        let o = offer(
            None, &c, "sonnet", &haiku, &sonnet, &short, q, false, "mid", 0.0,
        );
        assert!(o.text.ends_with("(now $0.0001)."), "{}", o.text);
        assert!(!o.text.contains("$<"), "{}", o.text);
        let cold = facts("sonnet", 30_000, Some(9000));
        let q = quote(&c, &cold, &sonnet, &opus, true);
        let o = offer(
            None, &c, "opus", &sonnet, &opus, &cold, q, false, "cold", 0.0,
        );
        assert!(
            o.text.starts_with("It appears needs have changed and Opus 5.5 is the ideal model. The cache has expired, so the conversation is re-read either way: Opus 5.5 $0.24 vs Sonnet 5.5 $0.12; later turns about 2x."),
            "{}",
            o.text
        );
        assert_eq!(answered(None, &o, true), "Now on Opus 5.5.");
        assert_eq!(answered(None, &o, false), "Staying on Sonnet 5.5.");
        // A model of your own without a price: the question says no amount.
        let mut own = cfg("haiku", "qwen4", "");
        own.models.entries.insert(
            "qwen4".into(),
            toml::from_str("model = \"qwen4\"\nbase_url = \"http://localhost:1\"").unwrap(),
        );
        let d = decide(
            None,
            &own,
            &facts("haiku", 100_000, Some(9000)),
            &traits(&["design"]),
            false,
            0.0,
        );
        let Decision::Ask(o) = d.decision else {
            panic!()
        };
        assert_eq!(o.cost_usd, None);
        assert_eq!(o.to_name, "qwen4");
        assert_eq!(
            o.text,
            "Switch to qwen4 for this? The conversation reloads."
        );
    }

    #[test]
    fn the_router_sees_the_last_few_messages_before_the_new_one() {
        let m: Vec<String> = ["a", "b", "c", "d", "e"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(recent(&m, "e"), ["b", "c", "d"]);
        assert_eq!(recent(&m, "f"), ["c", "d", "e"]);
    }

    #[cfg(unix)]
    #[test]
    fn the_router_command_reads_the_prompt_and_its_traits_are_mapped() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::at(dir.path().to_path_buf());
        let mut c = cfg("haiku", "sonnet", "");
        c.chat.router = "cat > asked.txt; echo 'TRAITS: design=yes changed=no'".into();
        let f = facts("haiku", 1200, Some(30));
        let r = rate(&ws, &c, "design the schema", &["hi".into()], &f).unwrap();
        assert_eq!(r.traits.yes, ["design"]);
        assert_eq!(r.raw, "TRAITS: design=yes changed=no");
        let asked = std::fs::read_to_string(dir.path().join("asked.txt")).unwrap();
        assert!(asked.contains("design the schema"), "{asked}");
        assert!(asked.contains("hi"), "{asked}");
        assert!(asked.contains("1200 tokens carried"), "{asked}");
        assert!(asked.contains("TRAITS:"), "{asked}");
        // Never a model's size: the router rates, the table decides.
        assert!(
            !asked.contains("SMALL") && !asked.contains("MEDIUM"),
            "{asked}"
        );
        c.chat.router = "cat >/dev/null && echo whatever".into();
        assert_eq!(rate(&ws, &c, "x", &[], &f), None);
        c.chat.router = "off".into();
        assert_eq!(rate(&ws, &c, "x", &[], &f), None);
    }

    #[cfg(unix)]
    #[test]
    fn every_decision_is_recorded_with_the_fallback_count() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::at(dir.path().to_path_buf());
        let mut c = cfg("haiku", "sonnet", "");
        c.chat.router = "cat >/dev/null && echo 'TRAITS: design=yes'".into();
        // The router must read its prompt before exiting, even when the
        // prompt is too large to fit in the pipe.
        let message = "x".repeat(256 * 1024);
        let d = route(&ws, &c, &message, &[], &facts("haiku", 0, None)).unwrap();
        assert_eq!(d, Decision::Switch("sonnet".into()));
        let text = std::fs::read_to_string(log_path(&ws)).unwrap();
        let r: Record = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        assert_eq!(
            (r.decision.as_str(), r.trigger.as_str(), r.wanted.as_str()),
            ("switch", "first", "sonnet")
        );
        assert_eq!(r.traits, ["design"]);
        assert_eq!(r.fallbacks, 0);
        assert_eq!(r.ttl, "1h");
    }
}
