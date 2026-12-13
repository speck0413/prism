//! Slash commands under `category:command` names (`/topic:new`), listed in
//! `prompts/commands.md` with what each does. The front ends show them in a popup as soon as a
//! line starts with `/` (grouped by category, filtered as you type) and pass every typed line
//! through [`resolve`]: a new name becomes the old line the chat already understands; an old name
//! still works and says what it is called now.

use crate::templates;
use crate::workspace::Workspace;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    /// `topic:new`.
    pub name: String,
    /// Older names; the first is what the chat runs (empty: the front end runs `name` itself).
    pub old: Vec<String>,
    pub args: String,
    pub about: String,
}

impl Command {
    /// `topic` of `topic:new` (`help` has none).
    pub fn category(&self) -> &str {
        self.name.split_once(':').map_or("", |(c, _)| c)
    }
}

/// Every command, in the file's order.
pub fn all(ws: Option<&Workspace>) -> Vec<Command> {
    templates::raw(ws, "commands")
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .filter_map(|l| {
            let mut p = l.split('|').map(str::trim);
            let name = p.next()?.to_string();
            let old = p
                .next()?
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect();
            let args = p.next().unwrap_or("").to_string();
            let about = p.next().unwrap_or("").to_string();
            Some(Command {
                name,
                old,
                args,
                about,
            })
        })
        .collect()
}

/// A typed line, made ready for the chat: the line to run and, for an old name, a hint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub line: String,
    pub hint: Option<String>,
}

/// `line` with a new name turned into the old line the chat runs (`/topic:new x` ->
/// `/new-topic x`); an old name is kept and gets a one-line hint. Anything else is unchanged.
pub fn resolve(ws: Option<&Workspace>, line: &str) -> Resolved {
    let keep = Resolved {
        line: line.to_string(),
        hint: None,
    };
    let Some(rest) = line.trim_start().strip_prefix('/') else {
        return keep;
    };
    let word = rest.split_whitespace().next().unwrap_or("");
    let args = rest[word.len()..].trim_start();
    let cmds = all(ws);
    if let Some(c) = cmds.iter().find(|c| c.name == word) {
        return match c.old.first() {
            Some(old) => Resolved {
                line: if args.is_empty() {
                    old.clone()
                } else {
                    format!("{old} {args}")
                },
                hint: None,
            },
            None => keep,
        };
    }
    // An old name, longest first (`/model auto` before `/model`).
    let mut olds: Vec<(&Command, &String)> = cmds
        .iter()
        .flat_map(|c| c.old.iter().map(move |o| (c, o)))
        .collect();
    olds.sort_by_key(|(_, o)| std::cmp::Reverse(o.len()));
    for (c, o) in olds {
        let t = line.trim_start();
        let exact = t == o || t.starts_with(&format!("{o} "));
        if exact {
            return Resolved {
                line: line.to_string(),
                hint: Some(templates::message(
                    ws,
                    "slash_renamed",
                    &[("old", o), ("new", &format!("/{}", c.name))],
                )),
            };
        }
    }
    keep
}

/// The commands a popup shows for what is typed after `/` (before any space): every command for
/// an empty query, else those whose name holds the query's letters in order, or whose words hold
/// it; best first.
pub fn matching<'a>(cmds: &'a [Command], query: &str) -> Vec<&'a Command> {
    let q = query.trim().trim_start_matches('/').to_lowercase();
    if q.is_empty() {
        return cmds.iter().collect();
    }
    let in_order = |name: &str| {
        let mut it = name.chars();
        q.chars().all(|c| it.any(|n| n == c))
    };
    let mut scored: Vec<(u8, &Command)> = cmds
        .iter()
        .filter_map(|c| {
            let name = c.name.to_lowercase();
            let score = if name.starts_with(&q) {
                0
            } else if name.contains(&q) {
                1
            } else if in_order(&name) {
                2
            } else if c.about.to_lowercase().contains(&q)
                || c.old
                    .iter()
                    .any(|o| o.trim_start_matches('/').starts_with(&q))
            {
                3
            } else {
                return None;
            };
            Some((score, c))
        })
        .collect();
    scored.sort_by_key(|(s, _)| *s);
    scored.into_iter().map(|(_, c)| c).collect()
}

/// What completing `c` puts in the message box: its name, and a space when it takes words.
pub fn completion(c: &Command) -> String {
    if c.args.is_empty() {
        format!("/{}", c.name)
    } else {
        format!("/{} ", c.name)
    }
}

/// `/help`: the commands grouped by category, one line each.
pub fn help_lines(ws: Option<&Workspace>) -> Vec<String> {
    let mut out = Vec::new();
    let mut last = String::new();
    for c in all(ws) {
        let cat = c.category().to_string();
        if cat != last {
            out.push(if cat.is_empty() {
                "Other".to_string()
            } else {
                format!("{}{}", cat[..1].to_uppercase(), &cat[1..])
            });
            last = cat;
        }
        let args = if c.args.is_empty() {
            String::new()
        } else {
            format!(" {}", c.args)
        };
        out.push(format!("  /{}{args}  {}", c.name, c.about));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_names_run_the_old_lines_and_old_names_say_the_new_one() {
        assert_eq!(resolve(None, "/topic:new gear").line, "/new-topic gear");
        assert_eq!(resolve(None, "/topic:list").line, "/topics");
        assert_eq!(resolve(None, "/model:auto").line, "/model auto");
        assert_eq!(resolve(None, "/memory:add tabs").line, "/remember tabs");
        let old = resolve(None, "/new-topic gear");
        assert_eq!(old.line, "/new-topic gear");
        assert_eq!(
            old.hint.as_deref(),
            Some("/new-topic is now called /topic:new.")
        );
        assert_eq!(
            resolve(None, "/model auto").hint.as_deref(),
            Some("/model auto is now called /model:auto.")
        );
        // A front end's own command and ordinary text pass through.
        assert_eq!(resolve(None, "/run:start fix it").line, "/run:start fix it");
        assert_eq!(
            resolve(None, "/skill:x"),
            Resolved {
                line: "/skill:x".into(),
                hint: None
            }
        );
        assert_eq!(resolve(None, "hello").hint, None);
    }

    #[test]
    fn the_popup_filters_by_name_letters_and_words() {
        let cmds = all(None);
        let names = |q: &str| -> Vec<String> {
            matching(&cmds, q).iter().map(|c| c.name.clone()).collect()
        };
        assert_eq!(names("").len(), cmds.len());
        assert_eq!(names("topic:n")[0], "topic:new");
        assert!(names("tnew").contains(&"topic:new".to_string()));
        assert_eq!(names("remember")[0], "memory:add");
        assert!(names("zzz").is_empty());
        let new = cmds.iter().find(|c| c.name == "topic:new").unwrap();
        assert_eq!(completion(new), "/topic:new ");
        let help = help_lines(None);
        assert_eq!(help[0], "Topic");
        for name in ["code", "undo"] {
            let command = cmds.iter().find(|c| c.name == name).unwrap();
            assert!(command.about.contains("verified edits"), "{command:?}");
        }
        assert!(help.iter().any(|l| l.starts_with("  /topic:new [name]")));
    }
}
