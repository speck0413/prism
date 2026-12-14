//! Plain words for the machinery behind a screen. Front ends call these instead of showing an
//! internal id (HS-20, UI-83); the raw id lives behind a "Details" toggle only. UI text only;
//! nothing here reaches a model.

/// What one chat message was treated as: Chat or Web search.
pub fn kind(k: crate::modes::Kind) -> &'static str {
    use crate::modes::Kind;
    match k {
        Kind::Ask => "Chat",
        Kind::Research => "Web search",
        Kind::Code => "Code",
    }
}

/// A chat's mode as its chip and picker say it.
pub fn mode(m: crate::modes::Mode) -> &'static str {
    use crate::modes::Mode;
    match m {
        Mode::Ask => "Ask",
        Mode::Code => "Code",
        Mode::Plan => "Plan",
    }
}

/// One line under each mode in the picker: what the agent may do in it.
pub fn mode_about(m: crate::modes::Mode) -> String {
    use crate::modes::Mode;
    match m {
        Mode::Ask => "Answers questions. It can read the project but never changes it.".into(),
        Mode::Code => crate::templates::message(None, "code_about", &[]),
        Mode::Plan => "Plans a change with you, then makes the spec and the cards.".into(),
    }
}

/// One line for what a turn did, from its tool names: "Thought, read 2 files, ran 1 command".
pub fn activity<'a>(tools: impl IntoIterator<Item = &'a str>, thought: bool) -> String {
    activity_with_edits(tools, thought, None)
}

/// A saved checkpoint counts files, whereas a tool may edit one file repeatedly.
pub fn activity_with_edits<'a>(
    tools: impl IntoIterator<Item = &'a str>,
    thought: bool,
    edited: Option<usize>,
) -> String {
    const KINDS: [(&[&str], &str, &str, &str); 5] = [
        (&["read"], "read", "file", "files"),
        (&["grep", "glob", "ls", "find"], "searched", "time", "times"),
        (
            &["edit", "multiedit", "write", "notebookedit"],
            "edited",
            "file",
            "files",
        ),
        (&["bash"], "ran", "command", "commands"),
        (&["websearch", "webfetch"], "looked up", "page", "pages"),
    ];
    let mut counts: Vec<((&str, &str, &str), usize)> = Vec::new();
    for name in tools {
        let lower = name.to_ascii_lowercase();
        let k = KINDS
            .iter()
            .find(|(names, ..)| names.contains(&lower.as_str()))
            .map_or(("used", "tool", "tools"), |(_, w, one, many)| {
                (*w, *one, *many)
            });
        match counts.iter_mut().find(|(c, _)| c.0 == k.0) {
            Some((_, n)) => *n += 1,
            None => counts.push((k, 1)),
        }
    }
    if let Some(files) = edited {
        if let Some((_, n)) = counts.iter_mut().find(|(c, _)| c.0 == "edited") {
            *n = files;
        }
    }
    let mut parts: Vec<String> = counts
        .iter()
        .map(|((w, one, many), n)| format!("{w} {n} {}", if *n == 1 { one } else { many }))
        .collect();
    if thought {
        parts.insert(0, "thought".into());
    }
    let line = parts.join(", ");
    let mut c = line.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => "Done".into(),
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
        "ultra" => "Ultra".into(),
        "persistent" => "Persistent".into(),
        "none" => "None".into(),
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

/// A model id the catalogue does not name, for people: its family word in capitals and its
/// version ("Sonnet 4.6" for `<vendor>-sonnet-4-6`; a date segment is left out), else
/// [`model_name`].
pub fn model_version_name(id: &str) -> String {
    let name = model_name(id);
    if crate::catalogue::family_of(id).is_none() {
        return name;
    }
    let version: Vec<&str> = id
        .split('-')
        .skip(1)
        .filter(|s| !s.is_empty() && s.len() < 6 && s.chars().all(|c| c.is_ascii_digit()))
        .collect();
    if version.is_empty() {
        name
    } else {
        format!("{name} {}", version.join("."))
    }
}

/// Who answers the chat and whether to show Claude sign-in. With no custom Auto
/// list, keep the sign-in warning for other reachable sizes on the run ladder.
pub fn answering(config: &crate::config::Config) -> (String, bool) {
    let word = |s: &str| {
        let w: String = s.chars().take_while(|c| c.is_alphabetic()).collect();
        let mut c = w.chars();
        c.next()
            .map(|x| x.to_uppercase().collect::<String>() + c.as_str())
            .filter(|n| !n.is_empty())
    };
    let initial = crate::autoroute::chat_setting(config, None);
    let chat = initial.as_str();
    if chat.is_empty() {
        return (
            crate::templates::message(None, "auto_unavailable", &[]),
            false,
        );
    }
    // The name a setting is answered under, or None when it is Claude.
    let other = |setting: &str| -> Option<String> {
        if let Some(e) = config.model_entry(setting) {
            if e.is_agy() {
                return Some(crate::agy::LABEL.to_string());
            }
            if e.is_other_harness() || !e.base_url.is_empty() {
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
    // With an explicit chat list, unrelated run sizes do not require signing in.
    let claude_used = if crate::autoroute::is_auto(config, None) && config.route.auto.is_empty() {
        crate::autoroute::auto_list(config)
            .iter()
            .any(|m| other(m).is_none())
    } else {
        other(chat).is_none()
    };
    (name, claude_used)
}

/// A message that waits for the next step.
pub const QUEUED_NOTE: &str = "Queued – read at the next step";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reported_model_id_reads_as_family_and_version() {
        assert_eq!(model_version_name("v-sonnet-4-6"), "Sonnet 4.6");
        assert_eq!(model_version_name("v-haiku-4-5-20251001"), "Haiku 4.5");
        assert_eq!(model_version_name("v-opus-5"), "Opus 5");
        assert_eq!(model_version_name("sonnet"), "sonnet");
        assert_eq!(model_version_name("v-fable"), "Fable");
    }

    #[test]
    fn a_turn_in_one_line() {
        assert_eq!(
            activity(["Read", "Read", "Bash", "Edit", "mcp__x"], true),
            "Thought, read 2 files, ran 1 command, edited 1 file, used 1 tool"
        );
        assert_eq!(activity([], false), "Done");
        assert_eq!(activity([], true), "Thought");
    }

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
