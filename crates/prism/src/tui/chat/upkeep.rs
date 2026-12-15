//! What the chat checks for itself, as the desktop and the web app do (their holder runs the same
//! rules): before a turn, can the model be reached (a card with Try again / Stop here instead of
//! a failure inside the turn); while nothing happens, a long conversation whose cache is still
//! warm is compacted in the background.

use super::*;

/// How often a quiet chat looks whether it should be compacted.
const IDLE_EVERY: std::time::Duration = std::time::Duration::from_secs(20);

/// The question when the chat's model cannot be reached.
pub(in crate::tui) struct ProbeCard {
    model: String,
    why: String,
    held: Held,
    /// The next entry of `[fallback] order`, when the list has one left (the same rule the
    /// host's chat uses), and the entries tried so far in this chain.
    next: Option<prism_core::fallback::Target>,
    tried: Vec<String>,
}

impl App {
    fn upkeep_words(&self, key: &str, vars: &[(&str, &str)]) -> String {
        prism_core::templates::message(Some(&self.ws), key, vars)
    }

    /// Before a turn on this computer: can the chat's model be reached? When not, a card asks
    /// (Try again / Stop here) and nothing is sent. True: held.
    pub(super) fn probe_blocks(&mut self, text: &str, kind: Kind) -> bool {
        if self.api.is_remote() {
            // The host checks, with its own models and network.
            return false;
        }
        let cfg = &self.rl.setup.config;
        let model = prism_core::autoroute::chat_setting(cfg, self.chat_model().as_deref());
        if model.is_empty() {
            return false;
        }
        let Err(why) = prism_core::reach::check(cfg, &model) else {
            self.chat.probe_tried.clear();
            return false;
        };
        // The fallback list, as the host's chat reads it: the next entry not tried yet.
        let current = prism_core::fallback::key_of(cfg, &model);
        if !self.chat.probe_tried.contains(&current) {
            self.chat.probe_tried.push(current.clone());
        }
        let tried = self.chat.probe_tried.clone();
        let next = prism_core::fallback::next(&self.rl.setup, &current, &tried);
        self.chat.probe_card = Some(ProbeCard {
            next,
            tried,
            model: prism_core::words::model_name(&model),
            why,
            held: Held {
                text: text.to_string(),
                kind,
                shown: self.chat.shown.take(),
            },
        });
        true
    }

    /// Keys of the unreachable-model card: R tries again, F goes on with the next entry of the
    /// fallback list (when there is one), S (or Esc) stops. They are the card's only while the
    /// message line is empty.
    pub(super) fn probe_card_key(&mut self, k: KeyEvent) -> bool {
        if self.chat.probe_card.is_none() || !self.chat.input.is_empty() || !k.modifiers.is_empty()
        {
            return false;
        }
        match k.code {
            KeyCode::Char('r' | 'R') => {
                if let Some(card) = self.chat.probe_card.take() {
                    self.chat_send_held(card.held);
                }
                true
            }
            KeyCode::Char('f' | 'F')
                if self
                    .chat
                    .probe_card
                    .as_ref()
                    .is_some_and(|c| c.next.is_some()) =>
            {
                if let Some(card) = self.chat.probe_card.take() {
                    self.probe_fallback(card);
                }
                true
            }
            KeyCode::Char('s' | 'S') | KeyCode::Esc => {
                if let Some(card) = self.chat.probe_card.take() {
                    self.chat.probe_tried.clear();
                    let said = self.upkeep_words("probe_stopped", &[("model", &card.model)]);
                    self.chat_note(said);
                }
                true
            }
            _ => false,
        }
    }

    /// Move the chat to the fallback entry, count it, and send the held message there.
    fn probe_fallback(&mut self, card: ProbeCard) {
        use prism_core::fallback;
        let Some(to) = card.next else { return };
        let cfg = &self.rl.setup.config;
        let from_key = card.tried.last().cloned().unwrap_or_default();
        let from = fallback::display_name(cfg, &from_key);
        let u = fallback::Unavailable {
            reason: fallback::UNREACHABLE.into(),
            detail: card.why.clone(),
            ..Default::default()
        };
        let why = fallback::why_words(Some(&self.ws), &from, &u);
        let n = match fallback::record(&self.ws, "chat", &from_key, &to, &u, true) {
            prism_core::stream::Event::Fallback { n, .. } => n,
            _ => 0,
        };
        let said = self.upkeep_words(
            "fallback_moved",
            &[
                ("n", &n.to_string()),
                ("why", &why),
                ("model", &to.model),
                ("harness", &to.harness),
            ],
        );
        self.chat_note(said);
        self.chat.model_override = Some(to.setting.clone());
        self.chat.auto_model = None;
        self.refresh_model();
        self.chat_restart_when_idle();
        self.chat_send_held(card.held);
    }

    pub(super) fn probe_card_lines(&self, width: usize) -> Vec<Line<'static>> {
        let Some(card) = &self.chat.probe_card else {
            return Vec::new();
        };
        let th = self.theme;
        let w = width.saturating_sub(4).max(20);
        let bar = |text: String, style| {
            Line::from(vec![
                Span::styled("│ ", th.fg(Tok::Error)),
                Span::styled(text, style),
            ])
        };
        let mut out = vec![Line::styled("┌ Needs you ──", th.fg(Tok::Error))];
        let said = self.upkeep_words(
            "probe_unreachable",
            &[("model", &card.model), ("why", &card.why)],
        );
        for l in wrap(&said, w) {
            out.push(bar(l, th.text()));
        }
        let shown = card
            .held
            .shown
            .clone()
            .unwrap_or_else(|| card.held.text.clone());
        out.push(bar(
            super::super::widgets::trunc(&format!("Your message: {shown}"), w),
            th.dim(),
        ));
        let mut keys = format!("R = {}", self.upkeep_words("probe_retry", &[]));
        if let Some(to) = &card.next {
            keys.push_str(&format!(
                " | F = {}",
                self.upkeep_words("fallback_yes", &[("model", &to.model)])
            ));
        }
        keys.push_str(&format!(" | S = {}", self.upkeep_words("probe_stop", &[])));
        for l in wrap(&keys, w) {
            out.push(bar(l, th.fg(Tok::Accent)));
        }
        out
    }

    /// `/effort [level]`: how hard the model thinks, from the next message. The levels are the
    /// ones the chat's model takes (the same list the other apps' picker shows).
    pub(in crate::tui) fn chat_effort(&mut self, arg: &str) {
        let model = prism_core::autoroute::chat_setting(
            &self.rl.setup.config,
            self.chat_model().as_deref(),
        );
        let levels = if self.api.is_remote() {
            // The host's models are its own: the levels are the ones it lists for the model
            // this chat runs (Auto: the model Auto starts on).
            self.remote_effort_levels(self.chat_model().as_deref().unwrap_or("auto"))
        } else {
            prism_core::settings::read(&self.ws)
                .map(|s| prism_core::settings::effort_levels(&s.config, &model))
                .unwrap_or_default()
        };
        let arg = arg.trim().to_lowercase();
        if arg.is_empty() {
            let now = prism_core::words::effort(
                self.chat
                    .effort_override
                    .as_deref()
                    .unwrap_or(&self.chat.effort),
            );
            return self.chat_note(if levels.is_empty() {
                format!("Effort: {now}. This model takes no effort level.")
            } else {
                format!(
                    "Effort: {now}. Choose with /effort {} or /effort default.",
                    levels.join(", ")
                )
            });
        }
        let level = if arg == "default" { String::new() } else { arg };
        if !level.is_empty() && !levels.contains(&level) {
            return self.chat_error(if levels.is_empty() {
                "This model takes no effort level.".to_string()
            } else {
                format!("Effort is one of {} or default.", levels.join(", "))
            });
        }
        self.chat.effort_override = Some(level.clone());
        self.chat.effort = level.clone();
        // A chat on another computer: its host applies it from the next message.
        if self.api.is_remote() {
            if let Some(c) = &self.chat.live {
                c.set_effort(&level);
            }
        } else {
            self.chat_restart_when_idle();
        }
        self.chat_note(format!(
            "Effort: {} from your next message.",
            prism_core::words::effort(&level)
        ));
    }

    /// The effort levels the host lists for `model` (its setting; empty or `auto` is Auto's
    /// first model). When the host cannot be asked, every level: it refuses what it cannot take.
    fn remote_effort_levels(&self, model: &str) -> Vec<String> {
        let all = || prism_core::settings::EFFORTS.map(String::from).to_vec();
        let Ok(choices) = self.api.choices("claude", false) else {
            return all();
        };
        let key = if matches!(model, "" | "auto") {
            "auto"
        } else {
            model
        };
        choices
            .models
            .iter()
            .find(|m| m.value == key)
            .map_or_else(all, |m| m.efforts.clone())
    }

    /// Called as the app takes in messages: a message waiting for its files, and the idle check.
    pub(in crate::tui) fn chat_tick(&mut self) {
        self.files_tick();
        self.idle_tick(prism_core::topics::now());
    }

    /// A conversation idle for `[chat] idle_compact_minutes` while its cache is still warm is
    /// compacted in the background, so the next message does not read the whole history again.
    /// `now` is the clock (seconds), so a test can move it.
    pub(in crate::tui) fn idle_tick(&mut self, now: u64) {
        let due = self
            .chat
            .idle_checked
            .is_none_or(|t| t.elapsed() >= IDLE_EVERY);
        if !due || self.chat.idle_done || self.api.is_remote() {
            return;
        }
        self.chat.idle_checked = Some(std::time::Instant::now());
        if self.chat.live.is_none()
            || self.chat.busy()
            || self.chat.acts.compacting
            || self.chat.routing.is_some()
            || self.chat.switch_card.is_some()
            || self.chat.probe_card.is_some()
            || self.chat.acts.pick.is_some()
            || self.chat.acts.note.is_some()
            || self.chat.acts.writing
            || self.act_on_pi()
        {
            return;
        }
        let tokens = self.chat.ctx_tokens.unwrap_or(0);
        if !prism_core::compaction::idle_due(
            &self.rl.setup.config,
            now,
            self.chat.last_done,
            tokens,
            self.chat.ttl_1h,
        ) {
            return;
        }
        self.chat.idle_done = true;
        let said = self.upkeep_words("idle_compacted", &[]);
        self.chat_note(said);
        self.act_compact();
    }

    /// A turn ended: when, for the idle check.
    pub(super) fn upkeep_turn_done(&mut self) {
        self.chat.last_done = prism_core::topics::now();
        self.chat.idle_done = false;
    }
}
