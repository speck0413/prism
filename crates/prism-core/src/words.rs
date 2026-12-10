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

/// An effort level in plain words ("Default" when none is set).
pub fn effort(level: &str) -> String {
    match level {
        "" => "Default".into(),
        "off" => "Off".into(),
        "minimal" => "Minimal".into(),
        "low" => "Low".into(),
        "medium" => "Medium".into(),
        "high" => "High".into(),
        "xhigh" => "Extra high".into(),
        "max" => "Maximum".into(),
        other => other.to_string(),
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

/// Who answers a chat under this config: the name for people, and whether Claude is used anywhere
/// in this project (so its sign-in matters). A model entry of your own (`[models.<name>]`) is named
/// by its first word ("qwen4-35b" is Qwen); another backend by its own name. Claude counts as used
/// when the chat model, or any rung of `[route]` a run can reach, is not a model of your own on
/// another server.
pub fn answering(config: &crate::config::Config) -> (String, bool) {
    let word = |s: &str| {
        let w: String = s.chars().take_while(|c| c.is_alphabetic()).collect();
        let mut c = w.chars();
        c.next()
            .map(|x| x.to_uppercase().collect::<String>() + c.as_str())
            .filter(|n| !n.is_empty())
    };
    // `auto` is the small rung of `[route]`.
    let chat = if config.model == "auto" {
        config.route.small.as_str()
    } else {
        config.model.as_str()
    };
    // The name a setting is answered under, or None when it is Claude.
    let other = |setting: &str| -> Option<String> {
        if let Some(e) = config.model_entry(setting) {
            if e.is_pi() || !e.base_url.is_empty() {
                return Some(
                    word(setting)
                        .or_else(|| word(&e.model))
                        .unwrap_or_else(|| setting.to_string()),
                );
            }
            return None;
        }
        let kind = config
            .backends
            .get(&config.backend)
            .map(|b| b.kind.as_str());
        if config.backend != "claude" && kind != Some("claude-cli") {
            return Some(word(&config.backend).unwrap_or_else(|| config.backend.clone()));
        }
        None
    };
    let name = other(chat)
        .or_else(|| {
            other(&config.backend).filter(|_| config.model_entry(&config.backend).is_some())
        })
        .unwrap_or_else(|| "Claude".to_string());
    // A run goes up the ladder only while `model` is `auto`; a model named there runs alone.
    let rungs: Vec<&str> = if config.model == "auto" {
        vec![
            chat,
            config.route.medium.as_str(),
            config.route.large.as_str(),
        ]
    } else {
        vec![chat]
    };
    let claude_used = rungs
        .iter()
        .filter(|s| !s.is_empty())
        .any(|s| other(s).is_none());
    (name, claude_used)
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
    fn claude_is_used_only_where_a_model_of_the_project_is_claude() {
        use crate::config::Config;
        let entry = "[models.qwen4]\nbackend = \"pi\"\nbase_url = \"http://x/v1\"\n";
        // Default route: haiku and sonnet.
        assert!(answering(&Config::parse("").unwrap()).1);
        // Only the small rung is local: a failed check still goes to Claude.
        let small = format!("[route]\nsmall = \"qwen4\"\n{entry}");
        let r = answering(&Config::parse(&small).unwrap());
        assert_eq!(r, ("Qwen".to_string(), true));
        // The whole ladder is local, with `model` left at its default.
        let all = format!("[route]\nsmall = \"qwen4\"\nmedium = \"qwen4\"\nlarge = \"\"\n{entry}");
        assert_eq!(
            answering(&Config::parse(&all).unwrap()),
            ("Qwen".to_string(), false)
        );
    }

    #[test]
    fn the_answering_name_follows_the_model_in_use() {
        use crate::config::Config;
        let c = Config::parse("").unwrap();
        assert_eq!(answering(&c), ("Claude".to_string(), true));
        let local = "model = \"qwen4-35b\"\n[route]\nsmall = \"qwen4-35b\"\nmedium = \"qwen4-35b\"\n[models.qwen4-35b]\nbackend = \"pi\"\nbase_url = \"http://127.0.0.1:1/v1\"\n";
        assert_eq!(
            answering(&Config::parse(local).unwrap()),
            ("Qwen".to_string(), false)
        );
        let by_backend =
            "backend = \"qwen4\"\n[route]\nsmall = \"qwen4\"\nmedium = \"qwen4\"\n[models.qwen4]\nbackend = \"pi\"\nbase_url = \"http://x/v1\"\n";
        assert_eq!(answering(&Config::parse(by_backend).unwrap()).0, "Qwen");
    }
}
