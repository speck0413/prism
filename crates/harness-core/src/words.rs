//! Plain words for the machinery behind a screen. Front ends call these instead of showing an
//! internal id (HS-20, UI-83); the raw id lives behind a "Details" toggle only. UI text only;
//! nothing here reaches a model.

/// What one chat message was treated as: Chat or Web search.
pub fn kind(k: crate::modes::Kind) -> &'static str {
    use crate::modes::Kind;
    match k {
        Kind::Ask => "Chat",
        Kind::Research => "Web search",
    }
}

/// A model for people: its family word in capitals ("Haiku"), else the id as it is.
pub fn model_name(id: &str) -> String {
    match crate::catalogue::family_of(id) {
        Some(f) => {
            let mut c = f.chars();
            c.next()
                .map(|x| x.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        }
        None => id.to_string(),
    }
}

/// A message that waits for the next step.
pub const QUEUED_NOTE: &str = "Queued – read at the next step";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_and_models_read_plainly() {
        assert_eq!(kind(crate::modes::Kind::Research), "Web search");
        assert_eq!(model_name("claude-haiku-9-1"), "Haiku");
        assert_eq!(model_name("gpt5"), "gpt5");
    }
}
