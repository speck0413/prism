//! `harness ui-check`: a deterministic style lint over CSS, HTML and script files, ported from
//! the owner's `check-ui-style.mjs`. It fails on what a machine can decide and names the rule of
//! the UI guide (`design:ui`) for each finding:
//!
//! - UI-10 a colour literal (hex, `rgb()`, `hsl()`, a colour name) outside the theme folder
//! - UI-11 a font size under 12 px (anywhere, the theme folder included)
//! - UI-15 a colour set in an inline style
//! - UI-17 a font, stylesheet or script loaded from another site
//! - UI-36 a page without the phone viewport, or one that switches zooming off
//! - UI-72 a focus outline that is switched off
//! - UI-81 text forced to upper case
//! - HS-20 an internal id (`tdd-red`, `human_note`, ...) in a sentence-like string literal or in
//!   the text of an HTML page: the house style says plain words
//! - UI-94 a project with styles but no `prefers-color-scheme` or `data-theme` anywhere
//!
//! Not ported: the allow-list file (`scripts/ui-style-allowlist.json`) and the `--src`/`--html`
//! defaults tied to PRISM's folder layout; here the paths are arguments. No regex library is
//! used, so the matching is written out by hand.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

pub const DEFAULT_FLOOR: f64 = 12.0;
const SOURCE: [&str; 11] = [
    "ts", "tsx", "js", "jsx", "mjs", "css", "scss", "html", "vue", "svelte", "htm",
];
const SKIP_DIRS: [&str; 6] = [
    "node_modules",
    "dist",
    "build",
    "target",
    ".git",
    ".harness",
];
const COLOR_FNS: [&str; 8] = [
    "rgb",
    "hsl",
    "hwb",
    "lab",
    "lch",
    "oklab",
    "oklch",
    "color-mix",
];
const NAMED: [&str; 62] = [
    "white",
    "black",
    "red",
    "green",
    "blue",
    "yellow",
    "orange",
    "purple",
    "gray",
    "grey",
    "silver",
    "pink",
    "brown",
    "cyan",
    "magenta",
    "navy",
    "teal",
    "maroon",
    "olive",
    "lime",
    "aqua",
    "fuchsia",
    "gold",
    "tomato",
    "crimson",
    "coral",
    "salmon",
    "indigo",
    "violet",
    "lightgray",
    "lightgrey",
    "lightblue",
    "lightgreen",
    "lightyellow",
    "darkgray",
    "darkgrey",
    "darkblue",
    "darkgreen",
    "darkred",
    "dimgray",
    "dimgrey",
    "whitesmoke",
    "gainsboro",
    "slategray",
    "slategrey",
    "steelblue",
    "royalblue",
    "dodgerblue",
    "skyblue",
    "firebrick",
    "orangered",
    "limegreen",
    "seagreen",
    "forestgreen",
    "khaki",
    "beige",
    "ivory",
    "snow",
    "hotpink",
    "turquoise",
    "orchid",
    "plum",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub line: usize,
    pub rule: &'static str,
    pub what: String,
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Blank out comments, keeping every line break so line numbers stay right.
pub fn strip_comments(text: &str) -> String {
    fn blank(out: &mut String, s: &str) {
        out.extend(s.chars().map(|c| if c == '\n' { '\n' } else { ' ' }));
    }
    // Block and HTML comments first, then `//` line comments.
    let mut first = String::new();
    let mut rest = text;
    while !rest.is_empty() {
        let c = rest.find("/*").map(|i| (i, "*/"));
        let h = rest.find("<!--").map(|i| (i, "-->"));
        let next = match (c, h) {
            (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
            (a, b) => a.or(b),
        };
        let Some((i, close)) = next else {
            first.push_str(rest);
            break;
        };
        first.push_str(&rest[..i]);
        let from = i + if close == "*/" { 2 } else { 4 };
        let end = rest[from..]
            .find(close)
            .map_or(rest.len(), |e| from + e + close.len());
        blank(&mut first, &rest[i..end]);
        rest = &rest[end..];
    }
    let chars: Vec<char> = first.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let line_comment = chars[i] == '/'
            && chars.get(i + 1) == Some(&'/')
            && (i == 0 || !matches!(chars[i - 1], ':' | '\'' | '"' | '`' | '(' | '\\'));
        if line_comment {
            while i < chars.len() && chars[i] != '\n' {
                out.push(' ');
                i += 1;
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn to_px(n: f64, unit: &str) -> f64 {
    match unit {
        "rem" | "em" => n * 16.0,
        "pt" => n * 4.0 / 3.0,
        "%" => n * 16.0 / 100.0,
        _ => n,
    }
}

/// Colour-bearing CSS properties, kebab-case; the camelCase forms are derived.
const COLOR_PROPS: [&str; 41] = [
    "color",
    "background",
    "background-color",
    "border",
    "border-color",
    "border-top",
    "border-top-color",
    "border-right",
    "border-right-color",
    "border-bottom",
    "border-bottom-color",
    "border-left",
    "border-left-color",
    "border-block",
    "border-block-color",
    "border-inline",
    "border-inline-color",
    "outline",
    "outline-color",
    "fill",
    "stroke",
    "box-shadow",
    "text-shadow",
    "caret-color",
    "accent-color",
    "text-decoration-color",
    "column-rule",
    "column-rule-color",
    "border-block-start-color",
    "border-block-end-color",
    "border-inline-start-color",
    "border-inline-end-color",
    "scrollbar-color",
    "stop-color",
    "flood-color",
    "lighting-color",
    "text-emphasis-color",
    "-webkit-text-fill-color",
    "-webkit-text-stroke-color",
    "background-image",
    "mask-image",
];

fn camel(kebab: &str) -> String {
    let mut out = String::new();
    let mut up = false;
    for c in kebab.chars() {
        if c == '-' {
            up = true;
        } else if up {
            out.push(c.to_ascii_uppercase());
            up = false;
        } else {
            out.push(c);
        }
    }
    out
}

fn is_color_prop(ident: &str) -> bool {
    // Gradients and images are not colour literals on their own.
    if matches!(
        ident,
        "background-image" | "mask-image" | "backgroundImage" | "maskImage"
    ) {
        return false;
    }
    COLOR_PROPS.iter().any(|p| *p == ident || camel(p) == ident)
}

/// Identifiers `[A-Za-z0-9_-]+` of a line with their start offsets (in bytes).
fn idents(line: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in line.char_indices() {
        let part = is_word(c) || c == '-';
        match (part, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                out.push((s, &line[s..i]));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        out.push((s, &line[s..]));
    }
    out
}

fn after_colon(rest: &str) -> Option<&str> {
    rest.trim_start().strip_prefix(':')
}

fn skip_quote(s: &str) -> &str {
    let s = s.trim_start();
    s.strip_prefix(['\'', '"', '`']).unwrap_or(s)
}

/// A number of the form `\d*\.?\d+` at the start of `s`, with the rest.
fn number(s: &str) -> Option<(f64, &str)> {
    let end = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let mut end = end;
    while end > 0 {
        let t = &s[..end];
        if t.ends_with('.') {
            end -= 1;
            continue;
        }
        if let Ok(n) = t.parse::<f64>() {
            return Some((n, &s[end..]));
        }
        return None;
    }
    None
}

/// `px|rem|em|pt|%` at the start of `s`, with the rest.
fn unit(s: &str) -> (&str, &str) {
    for u in ["px", "rem", "em", "pt", "%"] {
        if let Some(r) = s.strip_prefix(u) {
            return (u, r);
        }
    }
    ("", s)
}

/// A `#abc` that is a CSS id selector, an anchor, an SVG reference or a DOM query, not a colour.
fn hex_is_not_a_colour(line: &str, at: usize, len: usize, file: &str) -> bool {
    let before = &line[..at];
    let after = &line[at + len..];
    let trimmed = before.trim_end_matches(['"', '\'', '{', '`']).trim_end();
    if let Some(key) = trimmed.strip_suffix('=') {
        let key = key.trim_end();
        let tail: String = key
            .chars()
            .rev()
            .take_while(|c| is_word(*c) || *c == '-')
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if ["href", "xlink:href", "to", "for"]
            .iter()
            .any(|k| key.ends_with(k))
            || (tail.contains("aria-") && key.ends_with(&tail))
        {
            return true;
        }
    }
    let b = before.trim_end().trim_end_matches(['"', '\'']);
    if b.ends_with("url(") {
        return true;
    }
    let script = ["ts", "tsx", "js", "jsx", "mjs"]
        .iter()
        .any(|e| file.ends_with(&format!(".{e}")));
    if script && !before.contains(['"', '\'', '`']) {
        return true;
    }
    if let Some(q) = before.rfind(['"', '\'', '`']) {
        let head = before[..q].trim_end();
        if let Some(call) = head.strip_suffix('(') {
            if [
                "querySelector",
                "querySelectorAll",
                "closest",
                "matches",
                "$",
            ]
            .iter()
            .any(|n| call.ends_with(n))
            {
                return true;
            }
        }
    }
    if file.ends_with(".css") || file.ends_with(".scss") || before.contains("<style") {
        if let Some(b) = after.find('{') {
            if !after[..b].contains([';', '}']) {
                return true;
            }
        }
        let t = after.trim_end();
        if t.ends_with(',') && !t.contains([';', ':', '{', '}']) {
            return true;
        }
    }
    false
}

fn remote(s: &str) -> bool {
    let s = s.trim_start();
    let s = s
        .strip_prefix("https:")
        .or_else(|| s.strip_prefix("http:"))
        .unwrap_or(s);
    s.starts_with("//")
}

/// Does `s` contain `attr` `=` quote then a remote URL?
fn attr_remote(s: &str, attr: &str) -> bool {
    let mut from = 0;
    while let Some(i) = s[from..].find(attr) {
        let at = from + i;
        from = at + attr.len();
        if s[..at].chars().next_back().is_some_and(is_word) {
            continue;
        }
        let rest = s[from..].trim_start();
        if let Some(r) = rest.strip_prefix('=') {
            let r = r.trim_start();
            if let Some(r) = r.strip_prefix(['\'', '"']) {
                if remote(r) {
                    return true;
                }
            }
        }
    }
    false
}

/// The bodies of `style={{ ... }}` (JSX), each with the line it starts on.
fn inline_style_objects(code: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = code[from..].find("style") {
        let at = from + i;
        from = at + 5;
        if code[..at].chars().next_back().is_some_and(is_word) {
            continue;
        }
        let Some(r) = code[from..].trim_start().strip_prefix('=') else {
            continue;
        };
        let Some(r) = r.trim_start().strip_prefix("{{") else {
            continue;
        };
        let start = code.len() - r.len();
        let mut depth = 2;
        let mut end = code.len();
        for (j, c) in code[start..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = start + j + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        out.push((
            code[..at].matches('\n').count() + 1,
            code[start..end].to_string(),
        ));
    }
    out
}

fn has_color_key(part: &str) -> bool {
    idents(part).into_iter().any(|(at, id)| {
        let tail = part[at + id.len()..]
            .trim_start_matches(['\'', '"'])
            .trim_start();
        let lead = part[..at].chars().next_back();
        is_color_prop(id) && tail.starts_with(':') && lead.is_none_or(|c| !is_word(c) && c != '-')
    })
}

fn scan_line(line: &str, n: usize, file: &str, in_theme: bool, floor: f64, hits: &mut Vec<Hit>) {
    let mut add = |rule: &'static str, what: String| {
        hits.push(Hit {
            line: n,
            rule,
            what,
        })
    };
    if !in_theme {
        // hex colours
        for (at, _) in line.match_indices('#') {
            let run = line[at + 1..]
                .chars()
                .take_while(|c| c.is_ascii_hexdigit())
                .count();
            let next = line[at + 1 + run..].chars().next();
            let prev = line[..at].chars().next_back();
            if [3, 4, 6, 8].contains(&run)
                && next.is_none_or(|c| !is_word(c) && c != '-')
                && prev.is_none_or(|c| !is_word(c) && c != '&' && c != '.')
                && !hex_is_not_a_colour(line, at, run + 1, file)
            {
                add(
                    "UI-10",
                    format!(
                        "colour literal {}: use a --ui-* token",
                        &line[at..at + 1 + run]
                    ),
                );
            }
        }
        // colour functions
        for f in COLOR_FNS {
            for (at, _) in line.match_indices(f) {
                let mut end = at + f.len();
                if (f == "rgb" || f == "hsl") && line[end..].starts_with('a') {
                    end += 1;
                }
                let prev = line[..at].chars().next_back();
                if line[end..].starts_with('(')
                    && prev.is_none_or(|c| !is_word(c) && c != '.' && c != '-')
                {
                    add(
                        "UI-10",
                        format!("colour literal {}(...): use a --ui-* token", &line[at..end]),
                    );
                }
            }
        }
        // colour names in a colour declaration
        for (at, id) in idents(line) {
            let tail = &line[at + id.len()..];
            let Some(value) = after_colon(tail) else {
                continue;
            };
            if !is_color_prop(id) {
                continue;
            }
            let value = skip_quote(value);
            let seg_end = value
                .find([';', '{', '}', '\'', '"', '`'])
                .unwrap_or(value.len());
            for (wat, w) in idents(&value[..seg_end]) {
                let prev = value[..wat].chars().next_back();
                let next = value[wat + w.len()..seg_end].chars().next();
                if NAMED.contains(&w)
                    && prev.is_none_or(|c| !is_word(c) && c != '-')
                    && next != Some('(')
                {
                    add("UI-10", format!("colour name \"{w}\": use a --ui-* token"));
                    break;
                }
            }
        }
        // inline styles
        for (at, _) in line.match_indices("style") {
            if line[..at].chars().next_back().is_some_and(is_word) {
                continue;
            }
            let Some(r) = line[at + 5..].trim_start().strip_prefix('=') else {
                continue;
            };
            let r = r.trim_start();
            if let Some(q) = r.chars().next().filter(|c| *c == '"' || *c == '\'') {
                let body = &r[1..];
                let body = &body[..body.find(q).unwrap_or(body.len())];
                if has_color_key(body) {
                    add(
                        "UI-15",
                        "colour in an inline style: use a class or a data-status attribute".into(),
                    );
                }
            }
        }
        for (at, _) in line.match_indices(".style.") {
            let rest = &line[at + 7..];
            let id: String = rest.chars().take_while(|c| is_word(*c)).collect();
            let after = rest[id.len()..].trim_start();
            if (is_color_prop(&id) || id == "cssText") && after.starts_with('=') {
                add(
                    "UI-15",
                    "colour set through element.style: use a class, a data-status attribute or a custom property"
                        .into(),
                );
            } else if id == "setProperty" {
                let arg = skip_quote(after.trim_start_matches('(').trim_start());
                let name: String = arg
                    .chars()
                    .take_while(|c| is_word(*c) || *c == '-')
                    .collect();
                if is_color_prop(&name) {
                    add(
                        "UI-15",
                        "colour set through element.style: use a class, a data-status attribute or a custom property"
                            .into(),
                    );
                }
            }
        }
        for (at, _) in line.match_indices("setAttribute(") {
            if skip_quote(&line[at + 13..]).starts_with("style") {
                add(
                    "UI-15",
                    "colour set through element.style: use a class, a data-status attribute or a custom property"
                        .into(),
                );
            }
        }
    }
    // font sizes
    for key in ["fontSize", "font-size"] {
        for (at, _) in line.match_indices(key) {
            let rest = line[at + key.len()..].trim_start();
            let Some(value) = rest.strip_prefix(':').or_else(|| rest.strip_prefix('=')) else {
                continue;
            };
            let value = skip_quote(value);
            if let Some((num, r)) = number(value) {
                let (u, r) = unit(r);
                if r.chars().next().is_none_or(|c| !is_word(c) && c != '.') {
                    let px = to_px(num, u);
                    if px < floor {
                        add("UI-11", format!("font size {num}{u} is under {floor}px"));
                    }
                }
            } else {
                let word: String = value
                    .chars()
                    .take_while(|c| c.is_ascii_alphabetic() || *c == '-')
                    .collect();
                if rest.starts_with(':')
                    && ["xx-small", "x-small", "small", "smaller"].contains(&word.as_str())
                {
                    add(
                        "UI-11",
                        format!("font size \"{word}\": use a --ui-type-* token"),
                    );
                }
            }
        }
    }
    for (at, id) in idents(line) {
        if id != "font" {
            continue;
        }
        let rest = line[at + 4..].trim_start();
        let Some(value) = rest.strip_prefix(':').or_else(|| rest.strip_prefix('=')) else {
            continue;
        };
        let value = skip_quote(value);
        let seg = &value[..value
            .find([';', '\'', '"', '`', '{', '}'])
            .unwrap_or(value.len())];
        for (i, c) in seg.char_indices() {
            if !c.is_ascii_digit() && c != '.' {
                continue;
            }
            if seg[..i]
                .chars()
                .next_back()
                .is_some_and(|p| is_word(p) || p == '.' || p == '-')
            {
                continue;
            }
            if let Some((num, r)) = number(&seg[i..]) {
                let (u, r) = unit(r);
                if !u.is_empty()
                    && u != "%"
                    && r.chars()
                        .next()
                        .is_none_or(|c| c.is_whitespace() || c == '/')
                {
                    if to_px(num, u) < floor {
                        add("UI-11", format!("font size {num}{u} is under {floor}px"));
                    }
                    break;
                }
            }
        }
    }
    // remote assets
    let l = line;
    let mut external = false;
    for (at, _) in l.match_indices("@import") {
        let r = l[at + 7..].trim_start();
        let r = r.strip_prefix("url(").unwrap_or(r).trim_start();
        external |= remote(skip_quote(r));
    }
    if let Some(at) = l.find("<link") {
        external |= attr_remote(&l[at..], "href");
    }
    if let Some(at) = l.find("<script") {
        external |= attr_remote(&l[at..], "src");
    }
    for (at, _) in l.match_indices("url(") {
        external |= remote(skip_quote(&l[at + 4..]));
    }
    if external {
        add(
            "UI-17",
            "a font, stylesheet, script or image from another site: bundle it with the app".into(),
        );
    }
    // focus outline and upper case
    for (at, id) in idents(line) {
        if id == "outline" {
            if let Some(v) = after_colon(&line[at + id.len()..]) {
                let v = skip_quote(v);
                let w: String = v.chars().take_while(|c| is_word(*c)).collect();
                let next = v[w.len()..].chars().next();
                if (w == "none" || w == "0") && next != Some('.') {
                    add(
                        "UI-72",
                        "focus outline switched off: keep the focus ring".into(),
                    );
                }
            }
        }
        if id == "text-transform" || id == "textTransform" {
            if let Some(v) = after_colon(&line[at + id.len()..]) {
                if skip_quote(v).starts_with("uppercase") {
                    add("UI-81", "upper-case text: labels are sentence case".into());
                }
            }
        }
    }
}

/// Internal ids a person must never read (HS-20).
const INTERNAL_IDS: [&str; 8] = [
    "tdd-red",
    "tdd_red",
    "redteam",
    "red-team",
    "human_note",
    "attempt_started",
    "changes_needed",
    "milestone-red-team",
];

fn has_internal_id(s: &str) -> Option<&'static str> {
    let lower = s.to_ascii_lowercase();
    INTERNAL_IDS.into_iter().find(|id| {
        lower.match_indices(id).any(|(i, _)| {
            let before = lower[..i].chars().next_back();
            let after = lower[i + id.len()..].chars().next();
            !before.is_some_and(|c| is_word(c) || c == '-')
                && !after.is_some_and(|c| is_word(c) || c == '-')
        })
    })
}

/// HS-20: internal ids in UI text. In script files only a string literal with a space in it (a
/// sentence, not a code constant such as `state === 'tdd-red'`) counts; in HTML, any text between
/// tags does.
fn internal_ids(code: &str, file: &str, hits: &mut Vec<Hit>) {
    let html = file.ends_with(".html") || file.ends_with(".htm");
    let script = ["js", "jsx", "ts", "tsx", "mjs", "vue", "svelte"]
        .iter()
        .any(|e| file.ends_with(&format!(".{e}")));
    if !html && !script {
        return;
    }
    for (i, line) in code.lines().enumerate() {
        let mut found = None;
        if html || file.ends_with(".vue") || file.ends_with(".svelte") || file.ends_with("sx") {
            // Text between `>` and `<`.
            for part in line.split('>').skip(1) {
                let text = part.split('<').next().unwrap_or("");
                found = found.or_else(|| has_internal_id(text));
            }
        }
        let mut chars = line.char_indices().peekable();
        while let Some((at, q)) = chars.next() {
            if !matches!(q, '\'' | '"' | '`') {
                continue;
            }
            let rest = &line[at + 1..];
            let Some(end) = rest.find(q) else { break };
            let lit = &rest[..end];
            if lit.contains(' ') {
                found = found.or_else(|| has_internal_id(lit));
            }
            while chars.peek().is_some_and(|(j, _)| *j <= at + end + 1) {
                chars.next();
            }
        }
        if let Some(id) = found {
            hits.push(Hit {
                line: i + 1,
                rule: "HS-20",
                what: format!("internal id \"{id}\" in text a person reads: use plain words (Writing tests, Reviewing, Waiting for you)"),
            });
        }
    }
}

/// Findings of one file. `in_theme` is true for files of the theme folder: colours are allowed
/// there, the font floor is not lifted.
pub fn scan(text: &str, file: &str, in_theme: bool, floor: f64) -> Vec<Hit> {
    let mut hits = Vec::new();
    let code = strip_comments(text);
    for (i, line) in code.lines().enumerate() {
        scan_line(line, i + 1, file, in_theme, floor, &mut hits);
    }
    if !in_theme {
        for (start, body) in inline_style_objects(&code) {
            for (i, part) in body.lines().enumerate() {
                if has_color_key(part) {
                    hits.push(Hit {
                        line: start + i,
                        rule: "UI-15",
                        what: "colour in an inline style object: use a class, sx with theme tokens, or a data-status attribute".into(),
                    });
                }
            }
        }
    }
    if (file.ends_with(".html") || file.ends_with(".htm"))
        && code.to_ascii_lowercase().contains("<head")
    {
        let viewport = code.match_indices("<meta").find_map(|(at, _)| {
            let tag = &code[at..at + code[at..].find('>').map_or(code.len() - at, |e| e + 1)];
            let squashed: String = tag.chars().filter(|c| !c.is_whitespace()).collect();
            (squashed.contains("name=\"viewport\"") || squashed.contains("name='viewport'"))
                .then_some((at, squashed))
        });
        match viewport {
            None => hits.push(Hit {
                line: 1,
                rule: "UI-36",
                what: "no <meta name=\"viewport\">: add width=device-width, initial-scale=1, viewport-fit=cover".into(),
            }),
            Some((at, tag)) => {
                let line = code[..at].matches('\n').count() + 1;
                let mut add = |what: &str| hits.push(Hit { line, rule: "UI-36", what: what.into() });
                if !tag.contains("width=device-width") {
                    add("viewport without width=device-width");
                }
                if !tag.contains("viewport-fit=cover") {
                    add("viewport without viewport-fit=cover (safe areas need it)");
                }
                let max_low = tag.find("maximum-scale=").is_some_and(|i| {
                    number(&tag[i + 14..]).is_some_and(|(n, _)| n < 5.0)
                });
                if tag.contains("user-scalable=no") || tag.contains("user-scalable=0") || max_low {
                    add("viewport switches zooming off: remove user-scalable and maximum-scale");
                }
            }
        }
    }
    if !in_theme {
        internal_ids(&code, file, &mut hits);
    }
    hits.sort_by_key(|h| h.line);
    hits
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .with_context(|| format!("reading {}", dir.display()))?
        .filter_map(|e| e.ok())
        .collect();
    names.sort_by_key(|e| e.file_name());
    for e in names {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if p.is_dir() {
            if !SKIP_DIRS.contains(&name.as_str()) {
                walk(&p, out)?;
            }
        } else if p
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| SOURCE.contains(&x))
        {
            out.push(p);
        }
    }
    Ok(())
}

pub struct Options {
    pub paths: Vec<PathBuf>,
    /// A folder whose files may hold colours; by default any `theme` folder and `tokens.*`.
    pub theme: Option<PathBuf>,
    pub floor: f64,
}

pub struct Report {
    pub lines: Vec<String>,
    pub files: usize,
}

fn is_theme(rel: &Path, theme: &Option<PathBuf>) -> bool {
    match theme {
        Some(t) => rel.starts_with(t),
        None => {
            rel.components().any(|c| c.as_os_str() == "theme")
                || rel
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("tokens.") || n.starts_with("theme."))
        }
    }
}

/// Check the given paths (files or folders) under `root`; with none, the first of `ui/src`, `src`,
/// `app`, `public`, `static`, `web` and the `.html` files in the root. Nothing to look at passes.
pub fn run(root: &Path, opts: &Options) -> Result<Report> {
    let mut targets: Vec<PathBuf> = opts.paths.clone();
    if targets.is_empty() {
        // The first source folder that exists, plus the .html files in the root.
        if let Some(src) = ["ui/src", "src", "app", "public", "static", "web"]
            .into_iter()
            .find(|d| root.join(d).is_dir())
        {
            targets.push(src.into());
        }
        let mut html: Vec<PathBuf> = std::fs::read_dir(root)?
            .filter_map(|e| e.ok())
            .map(|e| PathBuf::from(e.file_name()))
            .filter(|p| p.extension().is_some_and(|e| e == "html" || e == "htm"))
            .collect();
        html.sort();
        targets.extend(html);
    }
    if targets.is_empty() {
        return Ok(Report {
            lines: Vec::new(),
            files: 0,
        });
    }
    let mut files = Vec::new();
    let mut lines = Vec::new();
    let (mut styled, mut themed) = (false, false);
    for t in &targets {
        let full = root.join(t);
        if full.is_dir() {
            walk(&full, &mut files)?;
        } else if full.is_file() {
            files.push(full);
        } else {
            lines.push(format!("{}: does not exist", t.display()));
        }
    }
    for f in &files {
        let rel = f.strip_prefix(root).unwrap_or(f);
        let name = rel.to_string_lossy().replace('\\', "/");
        let text =
            std::fs::read_to_string(f).with_context(|| format!("reading {}", f.display()))?;
        for h in scan(&text, &name, is_theme(rel, &opts.theme), opts.floor) {
            lines.push(format!("{name}:{}: [{}] {}", h.line, h.rule, h.what));
        }
        styled |= ["css", "scss", "html", "htm"]
            .iter()
            .any(|e| name.ends_with(&format!(".{e}")));
        themed |= text.contains("prefers-color-scheme") || text.contains("data-theme");
    }
    if styled && !themed {
        lines.push("[UI-94] no prefers-color-scheme or data-theme in any checked file: support light, dark and system (start from `harness design tokens`)".into());
    }
    Ok(Report {
        lines,
        files: files.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(text: &str, file: &str) -> Vec<(usize, &'static str)> {
        scan(text, file, false, DEFAULT_FLOOR)
            .into_iter()
            .map(|h| (h.line, h.rule))
            .collect()
    }

    #[test]
    fn hex_lookalikes_are_not_colours() {
        assert_eq!(rules("a { color: #abc; }", "a.css"), [(1, "UI-10")]);
        assert!(rules("#main { x: 1 }\n#a, #b {\n}", "a.css").is_empty());
        assert!(rules("<a href=\"#top\">", "a.html").is_empty());
        assert!(rules("document.querySelector('#count')", "a.js").is_empty());
        assert!(rules("class A { #n = 1 }", "a.js").is_empty());
        assert_eq!(rules("const c = '#ff00aa';", "a.js"), [(1, "UI-10")]);
        assert!(rules("x { background: url(#grad) }", "a.css").is_empty());
    }

    #[test]
    fn comments_hide_findings_but_keep_line_numbers() {
        let text = "/* color: #fff\n   more */\na { color: #fff } // color: red\nb { x: 1 }";
        assert_eq!(rules(text, "a.css"), [(3, "UI-10")]);
        assert_eq!(
            rules("a { background: url(//cdn.x/y.png) }", "a.css"),
            [(1, "UI-17")]
        );
    }

    #[test]
    fn font_sizes_use_the_floor_in_every_unit() {
        assert_eq!(rules("a { font-size: 11px }", "a.css"), [(1, "UI-11")]);
        assert_eq!(rules("a { font-size: 0.7rem }", "a.css"), [(1, "UI-11")]);
        assert_eq!(rules("a { font-size: 12px }", "a.css"), []);
        assert_eq!(rules("a { font-size: small }", "a.css"), [(1, "UI-11")]);
        assert_eq!(rules("const s = { fontSize: 10 };", "a.js"), [(1, "UI-11")]);
        assert_eq!(
            rules("a { font: 600 10px/16px x }", "a.css"),
            [(1, "UI-11")]
        );
        assert_eq!(rules("a { font: 600 14px/16px x }", "a.css"), []);
        assert_eq!(rules("a { font-size: var(--x) }", "a.css"), []);
    }

    #[test]
    fn named_colours_only_count_in_colour_declarations() {
        assert_eq!(rules("a { color: red }", "a.css"), [(1, "UI-10")]);
        assert_eq!(
            rules("a { border: 1px solid white }", "a.css"),
            [(1, "UI-10")]
        );
        assert_eq!(rules("a { content: 'red' }", "a.css"), []);
        assert_eq!(rules("a { color: var(--red) }", "a.css"), []);
        assert_eq!(rules("a { color: var(--ui-text-primary) }", "a.css"), []);
    }

    #[test]
    fn the_theme_folder_may_hold_colours_but_not_tiny_text() {
        let css = "a { color: #fff; font-size: 9px }";
        let hits = scan(css, "src/theme/t.css", true, 12.0);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].rule, "UI-11");
    }

    #[test]
    fn internal_ids_in_sentences_and_html_text_are_flagged_but_code_constants_are_not() {
        assert_eq!(
            rules("const m = 'Stage: tdd-red is running';", "a.ts"),
            [(1, "HS-20")]
        );
        assert_eq!(rules("if (s === 'tdd-red') go();", "a.ts"), []);
        assert_eq!(
            rules("<p>Waiting on human_note</p>", "a.html"),
            [(1, "HS-20")]
        );
        assert_eq!(rules("<p data-s=\"redteam\">Reviewing</p>", "a.html"), []);
        assert_eq!(rules("const m = 'Reviewing the code';", "a.ts"), []);
        assert_eq!(rules("const m = 'the tdd-reduce step';", "a.ts"), []);
    }

    #[test]
    fn a_styled_project_without_theme_handling_is_flagged_once() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("a.css"),
            "a { color: var(--ui-text-primary) }",
        )
        .unwrap();
        let opts = Options {
            paths: vec![],
            theme: None,
            floor: DEFAULT_FLOOR,
        };
        let r = run(d.path(), &opts).unwrap();
        assert_eq!(r.lines.len(), 0, "css alone is not scanned without src/");
        std::fs::create_dir(d.path().join("src")).unwrap();
        std::fs::write(
            d.path().join("src/a.css"),
            "a { color: var(--ui-text-primary) }",
        )
        .unwrap();
        let r = run(d.path(), &opts).unwrap();
        assert_eq!(r.lines.len(), 1);
        assert!(r.lines[0].contains("UI-94"));
        std::fs::write(
            d.path().join("src/b.css"),
            "@media (prefers-color-scheme: dark) { a { x: 1 } }",
        )
        .unwrap();
        assert!(run(d.path(), &opts).unwrap().lines.is_empty());
    }

    #[test]
    fn the_shipped_shell_tokens_and_base_pass_the_check() {
        use crate::context::{UI_BASE, UI_SHELL, UI_TOKENS};
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("src")).unwrap();
        std::fs::create_dir(d.path().join("src/theme")).unwrap();
        std::fs::write(d.path().join("src/theme/tokens.css"), UI_TOKENS).unwrap();
        std::fs::write(d.path().join("src/theme/base.css"), UI_BASE).unwrap();
        std::fs::write(d.path().join("index.html"), UI_SHELL).unwrap();
        let opts = Options {
            paths: vec![],
            theme: None,
            floor: DEFAULT_FLOOR,
        };
        let r = run(d.path(), &opts).unwrap();
        assert!(r.lines.is_empty(), "{:?}", r.lines);
        assert_eq!(r.files, 3);
    }
}
