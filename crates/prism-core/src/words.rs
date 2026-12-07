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

/// Who answers a chat under this config: the name for people, and whether it is Claude (so the
/// Claude sign-in matters). A model entry of your own (`[models.<name>]`) is named by its first
/// word ("qwen4-35b" is Qwen); another backend by its own name.
pub fn answering(config: &crate::config::Config) -> (String, bool) {
    let word = |s: &str| {
        let w: String = s.chars().take_while(|c| c.is_alphabetic()).collect();
        let mut c = w.chars();
        c.next()
            .map(|x| x.to_uppercase().collect::<String>() + c.as_str())
            .filter(|n| !n.is_empty())
    };
    for name in [&config.model, &config.backend] {
        if let Some(e) = config.model_entry(name) {
            if e.is_pi() || !e.base_url.is_empty() {
                let n = word(name)
                    .or_else(|| word(&e.model))
                    .unwrap_or_else(|| name.clone());
                return (n, false);
            }
        }
    }
    let kind = config
        .backends
        .get(&config.backend)
        .map(|b| b.kind.as_str());
    if config.backend != "claude" && kind != Some("claude-cli") {
        let n = word(&config.backend).unwrap_or_else(|| config.backend.clone());
        return (n, false);
    }
    ("Claude".to_string(), true)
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

    #[test]
    fn the_answering_name_follows_the_model_in_use() {
        use crate::config::Config;
        let c = Config::parse("").unwrap();
        assert_eq!(answering(&c), ("Claude".to_string(), true));
        let local = "model = \"qwen4-35b\"\n[models.qwen4-35b]\nbackend = \"pi\"\nbase_url = \"http://127.0.0.1:1/v1\"\n";
        assert_eq!(
            answering(&Config::parse(local).unwrap()),
            ("Qwen".to_string(), false)
        );
        let by_backend =
            "backend = \"qwen4\"\n[models.qwen4]\nbackend = \"pi\"\nbase_url = \"http://x/v1\"\n";
        assert_eq!(answering(&Config::parse(by_backend).unwrap()).0, "Qwen");
    }
}
