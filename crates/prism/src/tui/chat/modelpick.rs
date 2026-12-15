//! The model of a chat that runs on a host: the picker the web and the desktop show as a menu.
//! `/model` opens a card with the host's choices (its families and its own models, and Auto);
//! `/model NAME` picks one by name. The host applies the choice from the next message on, in
//! order with the messages.

use super::*;

impl App {
    /// The choices of the host: (value sent, words shown). Models it cannot serve are left out.
    fn model_choices(&self) -> Vec<(String, String)> {
        let mut out = vec![(
            "auto".to_string(),
            "Auto: the host picks for each message".to_string(),
        )];
        let Ok(st) = self.api.settings() else {
            return out;
        };
        for m in st.models.iter().filter(|m| m.available != Some(false)) {
            let name = if m.name.is_empty() { &m.id } else { &m.name };
            out.push((m.family.clone(), name.clone()));
        }
        if let Some(own) = st.config["models"].as_object() {
            for (k, v) in own {
                if v.is_object() && !out.iter().any(|(m, _)| m == k) {
                    out.push((k.clone(), k.clone()));
                }
            }
        }
        out
    }

    /// `/model` on a host: no name opens the picker, a name picks it.
    pub(in crate::tui) fn remote_model(&mut self, arg: &str) {
        let choices = self.model_choices();
        let arg = arg.trim();
        if arg.is_empty() {
            self.chat.model_card = Some(choices);
            return;
        }
        let lower = arg.to_lowercase();
        match choices
            .iter()
            .find(|(m, w)| *m == lower || w.to_lowercase() == lower)
        {
            Some((m, w)) => self.remote_pick_model(m, w),
            None => {
                let names: Vec<&str> = choices.iter().map(|(m, _)| m.as_str()).collect();
                self.chat_error(format!(
                    "The host has no model called {arg}. Choose one of: {}.",
                    names.join(", ")
                ));
            }
        }
    }

    /// Set the chat's model on the host: from the next message on.
    fn remote_pick_model(&mut self, model: &str, words: &str) {
        self.chat.model_override = (model != "auto").then(|| model.to_string());
        if let Some(c) = &self.chat.live {
            c.set_model(model, self.chat.effort_override.as_deref());
        }
        let what = if model == "auto" { "Auto" } else { words };
        self.chat_note(format!("Model: {what} from your next message."));
    }

    /// Keys of the picker: 1, 2, … choose, Esc closes. Only while the message line is empty.
    pub(super) fn model_card_key(&mut self, k: KeyEvent) -> bool {
        if self.chat.model_card.is_none() || !self.chat.input.is_empty() || !k.modifiers.is_empty()
        {
            return false;
        }
        match k.code {
            KeyCode::Esc => {
                self.chat.model_card = None;
                true
            }
            KeyCode::Char(c) => {
                let Some((m, w)) = c
                    .to_digit(10)
                    .and_then(|n| n.checked_sub(1))
                    .and_then(|n| self.chat.model_card.as_ref()?.get(n as usize).cloned())
                else {
                    return false;
                };
                self.chat.model_card = None;
                self.remote_pick_model(&m, &w);
                true
            }
            _ => false,
        }
    }

    pub(super) fn model_card_lines(&self, width: usize) -> Vec<Line<'static>> {
        let Some(card) = &self.chat.model_card else {
            return Vec::new();
        };
        let th = self.theme;
        let w = width.saturating_sub(4).max(20);
        let bar = |text: String, style| {
            Line::from(vec![
                Span::styled("│ ", th.fg(Tok::Accent)),
                Span::styled(text, style),
            ])
        };
        let mut out = vec![Line::styled("┌ Model ──", th.fg(Tok::Accent))];
        for (i, (m, words)) in card.iter().enumerate().take(9) {
            let now = match &self.chat.model_override {
                Some(o) => o == m,
                None => m == "auto",
            };
            out.push(bar(
                super::super::widgets::trunc(
                    &format!("{} {words}{}", i + 1, if now { "  (now)" } else { "" }),
                    w,
                ),
                th.text(),
            ));
        }
        out.push(bar("Esc closes".into(), th.dim()));
        out
    }
}
