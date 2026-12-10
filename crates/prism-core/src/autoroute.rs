//! Auto: a chat on the `auto` model picks the smallest size of `[route]` that fits each message.
//!
//! One cheap call (`[chat] router`, the `chat-route` prompt) answers a size word; Prism maps the
//! word to the size's model. When that model is not the one the chat is on and the chat already
//! carries a conversation, the person is asked first, since the new model reads the whole
//! conversation again: [`Decision::Ask`] holds the question with what it costs.
//!
//! No wording a model or a person reads lives here; see `defaults/prompts/` (`chat-route`, and
//! the `auto_*` lines of `messages.md`).

use crate::config::Config;
use crate::workspace::Workspace;

/// A size of `[route]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Small,
    Medium,
    Large,
}

impl Size {
    /// The size a router's answer names: the first of SMALL, MEDIUM or LARGE among its words
    /// (any case), `None` when it names none.
    pub fn parse(answer: &str) -> Option<Size> {
        answer
            .split(|c: char| !c.is_ascii_alphabetic())
            .find_map(|w| match w.to_ascii_uppercase().as_str() {
                "SMALL" => Some(Size::Small),
                "MEDIUM" => Some(Size::Medium),
                "LARGE" => Some(Size::Large),
                _ => None,
            })
    }

    pub fn word(self) -> &'static str {
        match self {
            Size::Small => "small",
            Size::Medium => "medium",
            Size::Large => "large",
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

/// The model a chat on Auto is on: what Auto last switched to, else the small size.
pub fn current(cfg: &Config, switched: Option<&str>) -> String {
    switched
        .map(str::to_string)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| setting(cfg, Size::Small))
}

/// What a model setting is: the id it runs, its name for people, and its input price (USD per
/// million tokens) when the catalogue knows it. A model of your own is named as written, with no
/// price.
pub struct Described {
    pub id: String,
    pub name: String,
    pub input_usd_per_mtok: Option<f64>,
}

pub fn describe(cfg: &Config, setting: &str) -> Described {
    let own = Described {
        id: setting.to_string(),
        name: setting.to_string(),
        input_usd_per_mtok: None,
    };
    if cfg.model_entry(setting).is_some() {
        return own;
    }
    let Some(provider) = crate::backend::provider_of(cfg, &cfg.backend) else {
        return own;
    };
    let models = crate::models::Models::new(cfg);
    let r = models.resolve(provider, setting);
    let found = models.catalogue().find(provider, &r.id);
    Described {
        name: found
            .map(|m| m.name.clone())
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
        id: r.id,
    }
}

/// The sizes a router may answer, by their distinct models: none to choose from when every size
/// runs the same model.
fn choices(cfg: &Config) -> Vec<(Size, Described)> {
    let mut out: Vec<(Size, Described)> = Vec::new();
    for size in [Size::Small, Size::Medium, Size::Large] {
        if size == Size::Large && cfg.route.large.trim().is_empty() {
            continue;
        }
        let d = describe(cfg, &setting(cfg, size));
        if !out.iter().any(|(_, o)| o.id == d.id) {
            out.push((size, d));
        }
    }
    out
}

/// Ask the router (`[chat] router`) which size fits `message`; `recent` are the person's
/// messages before it in this topic. `None`: the router is off, every size is the same model, or
/// it gave no size word (offline, an error) — the chat stays where it is.
pub fn pick(ws: &Workspace, cfg: &Config, message: &str, recent: &[String]) -> Option<Size> {
    let cmd = cfg.chat.router.trim();
    if cmd.is_empty() || cmd == "off" {
        return None;
    }
    let sizes = choices(cfg);
    if sizes.len() < 2 {
        return None;
    }
    let name = |s: Size| {
        sizes
            .iter()
            .rev()
            .find(|(z, _)| (*z as u8) <= (s as u8))
            .map(|(_, d)| d.name.clone())
            .unwrap_or_default()
    };
    let large = if cfg.route.large.trim().is_empty() {
        String::new()
    } else {
        name(Size::Large)
    };
    let words = if large.is_empty() {
        "SMALL or MEDIUM"
    } else {
        "SMALL, MEDIUM or LARGE"
    };
    let prompt = crate::templates::text(
        Some(ws),
        "chat-route",
        &[
            ("small", &name(Size::Small)),
            ("medium", &name(Size::Medium)),
            ("large", &large),
            ("recent", &recent.join("\n")),
            ("message", message),
            ("words", words),
        ],
    );
    let said = crate::topics::run_command(cmd, crate::topics::JUDGE_SYSTEM, &prompt, &ws.root)?;
    let size = said.lines().rev().find_map(Size::parse)?;
    Some(if size == Size::Large && large.is_empty() {
        Size::Medium
    } else {
        size
    })
}

/// The question before Auto changes the model of a chat that carries a conversation.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    /// The model setting to switch to.
    pub to: String,
    pub to_name: String,
    pub from_name: String,
    /// Context the new model reads again.
    pub tokens: u64,
    /// What that costs, when the new model's price is known.
    pub cost_usd: Option<f64>,
    /// The question, and the words of its two buttons.
    pub text: String,
    pub switch: String,
    pub keep: String,
    /// The keys of a terminal (`S = switch | K = keep ...`).
    pub keys: String,
}

/// What a message on Auto does.
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    /// Send it on the model the chat is on.
    Stay,
    /// Switch to this model setting without asking (nothing carried yet), then send.
    Switch(String),
    /// Ask the person first.
    Ask(Offer),
}

/// What to do with a message the router sized `size`, on a chat now on `current` (a model
/// setting) that carries `tokens` of context.
pub fn decide(
    ws: Option<&Workspace>,
    cfg: &Config,
    current: &str,
    size: Size,
    tokens: u64,
) -> Decision {
    let to = setting(cfg, size);
    if to.trim().is_empty() {
        return Decision::Stay;
    }
    let (from_d, to_d) = (describe(cfg, current), describe(cfg, &to));
    decide_between(ws, &to, from_d, to_d, tokens)
}

/// [`decide`] once both models are described.
fn decide_between(
    ws: Option<&Workspace>,
    to: &str,
    from_d: Described,
    to_d: Described,
    tokens: u64,
) -> Decision {
    let to = to.to_string();
    if from_d.id == to_d.id {
        return Decision::Stay;
    }
    if tokens == 0 {
        return Decision::Switch(to);
    }
    let cost = to_d
        .input_usd_per_mtok
        .map(|p| crate::topics::tokens_cost(tokens, p, false));
    let msg = |key: &str, vars: &[(&str, &str)]| crate::templates::message(ws, key, vars);
    let cost_text = cost
        .map(|c| crate::text::usd(c).replace('$', ""))
        .unwrap_or_default();
    let names = [
        ("to", to_d.name.as_str()),
        ("from", from_d.name.as_str()),
        ("cost", cost_text.as_str()),
    ];
    Decision::Ask(Offer {
        text: msg(
            if cost.is_some() {
                "auto_switch"
            } else {
                "auto_switch_free"
            },
            &names,
        ),
        switch: msg("auto_switch_yes", &names),
        keep: msg("auto_switch_keep", &names),
        keys: msg("auto_switch_keys", &names),
        to,
        to_name: to_d.name,
        from_name: from_d.name,
        tokens,
        cost_usd: cost,
    })
}

/// Both steps for a chat window: the router's size, then what to do on `current` carrying
/// `tokens`. `None`: no size came back, the message goes on as it is. Blocks for the router's
/// call, so windows run it off their drawing thread.
pub fn route(
    ws: &Workspace,
    cfg: &Config,
    message: &str,
    recent: &[String],
    current: &str,
    tokens: u64,
) -> Option<Decision> {
    let size = pick(ws, cfg, message, recent)?;
    Some(decide(Some(ws), cfg, current, size, tokens))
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

    #[test]
    fn a_size_word_is_found_among_the_words_of_the_answer() {
        assert_eq!(Size::parse("MEDIUM"), Some(Size::Medium));
        assert_eq!(Size::parse("  large.\n"), Some(Size::Large));
        assert_eq!(Size::parse("Size: small"), Some(Size::Small));
        assert_eq!(Size::parse("smaller"), None);
        assert_eq!(Size::parse("ok"), None);
    }

    #[test]
    fn sizes_map_to_their_route_models_and_empty_ones_fall_down_the_ladder() {
        let c = cfg("haiku", "sonnet", "");
        assert_eq!(setting(&c, Size::Small), "haiku");
        assert_eq!(setting(&c, Size::Medium), "sonnet");
        assert_eq!(setting(&c, Size::Large), "sonnet");
        let c = cfg("qwen4", "", "opus");
        assert_eq!(setting(&c, Size::Medium), "qwen4");
        assert_eq!(setting(&c, Size::Large), "opus");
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
        assert_eq!(current(&cfg("haiku", "sonnet", ""), None), "haiku");
        assert_eq!(
            current(&cfg("haiku", "sonnet", ""), Some("sonnet")),
            "sonnet"
        );
    }

    #[test]
    fn the_same_model_stays_a_fresh_chat_switches_and_a_carried_one_asks_with_the_cost() {
        let c = cfg("haiku", "sonnet", "");
        assert_eq!(decide(None, &c, "haiku", Size::Small, 5000), Decision::Stay);
        assert_eq!(
            decide(None, &c, "haiku", Size::Medium, 0),
            Decision::Switch("sonnet".into())
        );
        let Decision::Ask(o) = decide(None, &c, "haiku", Size::Medium, 40_000) else {
            panic!("asks")
        };
        assert_eq!(o.to, "sonnet");
        assert_eq!(o.tokens, 40_000);
        assert!(o.text.contains(&o.to_name), "{}", o.text);
        assert!(o.keep.contains(&o.from_name), "{}", o.keep);
        assert!(!o.switch.is_empty());
        // Two sizes on one model never ask.
        let same = cfg("qwen4", "qwen4", "sonnet");
        assert_eq!(
            decide(None, &same, "qwen4", Size::Medium, 9000),
            Decision::Stay
        );
    }

    #[test]
    fn the_cost_is_the_carried_tokens_written_to_the_new_models_cache() {
        let d = |id: &str, name: &str, price: Option<f64>| Described {
            id: id.into(),
            name: name.into(),
            input_usd_per_mtok: price,
        };
        let Decision::Ask(o) = decide_between(
            None,
            "sonnet",
            d("claude-haiku-5-5", "Haiku 5.5", Some(1.0)),
            d("claude-sonnet-5-5", "Sonnet 5.5", Some(3.0)),
            100_000,
        ) else {
            panic!()
        };
        // 100k tokens written to Sonnet's cache at $3/MTok and a quarter more: $0.375.
        assert!((o.cost_usd.unwrap() - 0.375).abs() < 1e-9);
        assert_eq!(
            o.text,
            "Switch to Sonnet 5.5 for this? The conversation reloads: about $0.38."
        );
        assert_eq!(o.switch, "Switch");
        assert_eq!(o.keep, "Keep Haiku 5.5");
        assert_eq!(o.keys, "S = switch | K = keep Haiku 5.5");
        assert_eq!(answered(None, &o, true), "Now on Sonnet 5.5.");
        assert_eq!(answered(None, &o, false), "Staying on Haiku 5.5.");
        // A model of your own has no price: the question says no amount.
        let mut own = cfg("haiku", "qwen4", "");
        own.models.entries.insert(
            "qwen4".into(),
            toml::from_str("model = \"qwen4\"\nbase_url = \"http://localhost:1\"").unwrap(),
        );
        let Decision::Ask(o) = decide(None, &own, "haiku", Size::Medium, 100_000) else {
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
    fn the_router_command_reads_the_prompt_and_its_size_word_is_mapped() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::at(dir.path().to_path_buf());
        let mut c = cfg("haiku", "sonnet", "");
        c.chat.router = "cat > asked.txt; echo MEDIUM".into();
        let size = pick(&ws, &c, "design the schema", &["hi".into()]);
        assert_eq!(size, Some(Size::Medium));
        let asked = std::fs::read_to_string(dir.path().join("asked.txt")).unwrap();
        assert!(asked.contains("design the schema"), "{asked}");
        assert!(asked.contains("hi"), "{asked}");
        assert!(asked.contains("SMALL or MEDIUM"), "{asked}");
        assert!(!asked.contains("LARGE"), "{asked}");
        // LARGE without a large size is medium; off, one model or no word: no pick.
        c.chat.router = "echo LARGE".into();
        assert_eq!(pick(&ws, &c, "x", &[]), Some(Size::Medium));
        c.chat.router = "echo whatever".into();
        assert_eq!(pick(&ws, &c, "x", &[]), None);
        c.chat.router = "off".into();
        assert_eq!(pick(&ws, &c, "x", &[]), None);
        let mut one = cfg("haiku", "haiku", "");
        one.chat.router = "echo MEDIUM".into();
        assert_eq!(pick(&ws, &one, "x", &[]), None);
    }
}
