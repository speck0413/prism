//! A light markdown renderer for chat: headings, paragraphs, lists (with task boxes), quotes,
//! code blocks with syntax colours and a Copy button, inline code, links, tables and rules.
//! Parsing is `pulldown-cmark`; this file only lays the blocks out in egui.
//!
//! Agent text is untrusted (MD-40, MD-42): raw HTML shows as text, and only `http`, `https` and
//! `mailto` addresses are links. Colours come from the status tokens (MD-21), never new values.
//! The window never navigates: a click on a link is returned to the caller, which opens the
//! system browser.

use crate::theme::{self, Tokens};
use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, RichText, Stroke, Ui};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

/// One run of inline text with its marks.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Block {
    Heading(u8, Vec<Span>),
    Para(Vec<Span>),
    Code {
        lang: String,
        text: String,
    },
    List {
        start: Option<u64>,
        items: Vec<Item>,
    },
    Quote(Vec<Block>),
    Rule,
    Table {
        head: Vec<Vec<Span>>,
        rows: Vec<Vec<Vec<Span>>>,
        align: Vec<Alignment>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Item {
    /// `Some(done)` for a task-list item.
    pub task: Option<bool>,
    pub blocks: Vec<Block>,
}

/// Only these addresses are followed (MD-42); anything else is shown as plain text.
pub(crate) fn safe_link(url: &str) -> bool {
    let u = url.trim().to_ascii_lowercase();
    u.starts_with("https://") || u.starts_with("http://") || u.starts_with("mailto:")
}

#[cfg(test)]
thread_local! { pub(crate) static PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

/// Markdown text to blocks.
pub(crate) fn parse(text: &str) -> Vec<Block> {
    #[cfg(test)]
    PARSES.set(PARSES.get() + 1);
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let events: Vec<Event> = Parser::new_ext(text, opts).collect();
    let mut p = events.into_iter().peekable();
    blocks_until(&mut p, None)
}

type Parse<'a> = std::iter::Peekable<std::vec::IntoIter<Event<'a>>>;

/// Blocks up to (and consuming) the `end` tag, or to the end of the text.
fn blocks_until(p: &mut Parse, end: Option<TagEnd>) -> Vec<Block> {
    let mut out = Vec::new();
    // Text directly inside a tight list item has no paragraph around it.
    let mut loose: Vec<Span> = Vec::new();
    let flush = |loose: &mut Vec<Span>, out: &mut Vec<Block>| {
        if !loose.is_empty() {
            out.push(Block::Para(std::mem::take(loose)));
        }
    };
    while let Some(ev) = p.next() {
        match ev {
            Event::End(t) if Some(t) == end => break,
            Event::Start(Tag::Paragraph) => {
                flush(&mut loose, &mut out);
                out.push(Block::Para(spans_until(p, TagEnd::Paragraph)));
            }
            Event::Start(Tag::Heading { level, .. }) => {
                flush(&mut loose, &mut out);
                let n = match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    _ => 4,
                };
                out.push(Block::Heading(n, spans_until(p, TagEnd::Heading(level))));
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                flush(&mut loose, &mut out);
                let lang = match kind {
                    CodeBlockKind::Fenced(l) => {
                        l.split_whitespace().next().unwrap_or("").to_string()
                    }
                    CodeBlockKind::Indented => String::new(),
                };
                let mut text = String::new();
                for ev in p.by_ref() {
                    match ev {
                        Event::End(TagEnd::CodeBlock) => break,
                        Event::Text(t) => text.push_str(&t),
                        _ => {}
                    }
                }
                out.push(Block::Code {
                    lang,
                    text: text.trim_end_matches('\n').to_string(),
                });
            }
            Event::Start(Tag::List(start)) => {
                flush(&mut loose, &mut out);
                let mut items = Vec::new();
                while let Some(ev) = p.next() {
                    match ev {
                        Event::End(TagEnd::List(_)) => break,
                        Event::Start(Tag::Item) => {
                            let mut blocks = blocks_until(p, Some(TagEnd::Item));
                            let task = match blocks.first_mut() {
                                Some(Block::Para(s)) => take_task(s),
                                _ => None,
                            };
                            items.push(Item { task, blocks });
                        }
                        _ => {}
                    }
                }
                out.push(Block::List { start, items });
            }
            Event::Start(Tag::BlockQuote(_)) => {
                flush(&mut loose, &mut out);
                out.push(Block::Quote(blocks_until(
                    p,
                    Some(TagEnd::BlockQuote(None)),
                )));
            }
            Event::Start(Tag::Table(align)) => {
                flush(&mut loose, &mut out);
                let (mut head, mut rows) = (Vec::new(), Vec::new());
                while let Some(ev) = p.next() {
                    match ev {
                        Event::End(TagEnd::Table) => break,
                        Event::Start(Tag::TableHead) => {
                            while let Some(ev) = p.next() {
                                match ev {
                                    Event::End(TagEnd::TableHead) => break,
                                    Event::Start(Tag::TableCell) => {
                                        head.push(spans_until(p, TagEnd::TableCell))
                                    }
                                    _ => {}
                                }
                            }
                        }
                        Event::Start(Tag::TableRow) => {
                            let mut row = Vec::new();
                            while let Some(ev) = p.next() {
                                match ev {
                                    Event::End(TagEnd::TableRow) => break,
                                    Event::Start(Tag::TableCell) => {
                                        row.push(spans_until(p, TagEnd::TableCell))
                                    }
                                    _ => {}
                                }
                            }
                            rows.push(row);
                        }
                        _ => {}
                    }
                }
                out.push(Block::Table { head, rows, align });
            }
            Event::Rule => {
                flush(&mut loose, &mut out);
                out.push(Block::Rule);
            }
            // Inline content with no paragraph (a tight list item).
            Event::Text(_)
            | Event::Code(_)
            | Event::SoftBreak
            | Event::HardBreak
            | Event::Html(_)
            | Event::InlineHtml(_)
            | Event::TaskListMarker(_)
            | Event::Start(Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Link { .. }) => {
                inline_into(&mut loose, ev, p);
            }
            _ => {}
        }
    }
    flush(&mut loose, &mut out);
    out
}

/// Inline events that start without a paragraph: read until a block starts or the item ends.
fn inline_into(spans: &mut Vec<Span>, first: Event, p: &mut Parse) {
    let mut st = Marks::default();
    st.event(first, spans);
    // Peek ahead without consuming a block start or the item's end.
    while let Some(
        Event::Text(_)
        | Event::Code(_)
        | Event::SoftBreak
        | Event::HardBreak
        | Event::Html(_)
        | Event::InlineHtml(_)
        | Event::TaskListMarker(_)
        | Event::Start(Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Link { .. })
        | Event::End(TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link),
    ) = p.peek()
    {
        let ev = p.next().expect("peeked");
        st.event(ev, spans);
    }
}

fn take_task(spans: &mut [Span]) -> Option<bool> {
    // pulldown-cmark reports the box as its own event, which `Marks` turns into "[ ] "/"[x] ".
    let first = spans.first()?;
    let done = if first.text.starts_with("[x] ") {
        true
    } else if first.text.starts_with("[ ] ") {
        false
    } else {
        return None;
    };
    spans[0].text = spans[0].text[4..].to_string();
    Some(done)
}

#[derive(Default)]
struct Marks {
    bold: u32,
    italic: u32,
    strike: u32,
    links: Vec<String>,
}

impl Marks {
    fn push(&self, spans: &mut Vec<Span>, text: &str, code: bool) {
        if text.is_empty() {
            return;
        }
        let link = self.links.last().filter(|u| safe_link(u)).cloned();
        let s = Span {
            text: text.to_string(),
            bold: self.bold > 0,
            italic: self.italic > 0,
            strike: self.strike > 0,
            code,
            link,
        };
        // Merge runs with the same marks.
        if let Some(last) = spans.last_mut() {
            if last.bold == s.bold
                && last.italic == s.italic
                && last.strike == s.strike
                && last.code == s.code
                && last.link == s.link
            {
                last.text.push_str(&s.text);
                return;
            }
        }
        spans.push(s);
    }

    fn event(&mut self, ev: Event, spans: &mut Vec<Span>) {
        match ev {
            Event::Text(t) => self.push(spans, &t, false),
            Event::Code(t) => self.push(spans, &t, true),
            // Raw HTML is shown as text, never rendered (MD-40).
            Event::Html(t) | Event::InlineHtml(t) => self.push(spans, &t, false),
            Event::SoftBreak => self.push(spans, " ", false),
            Event::HardBreak => self.push(spans, "\n", false),
            Event::TaskListMarker(done) => {
                self.push(spans, if done { "[x] " } else { "[ ] " }, false)
            }
            Event::Start(Tag::Strong) => self.bold += 1,
            Event::End(TagEnd::Strong) => self.bold = self.bold.saturating_sub(1),
            Event::Start(Tag::Emphasis) => self.italic += 1,
            Event::End(TagEnd::Emphasis) => self.italic = self.italic.saturating_sub(1),
            Event::Start(Tag::Strikethrough) => self.strike += 1,
            Event::End(TagEnd::Strikethrough) => self.strike = self.strike.saturating_sub(1),
            Event::Start(Tag::Link { dest_url, .. }) => self.links.push(dest_url.to_string()),
            Event::End(TagEnd::Link) => {
                self.links.pop();
            }
            _ => {}
        }
    }
}

/// Inline spans up to the end tag.
fn spans_until(p: &mut Parse, end: TagEnd) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut st = Marks::default();
    for ev in p.by_ref() {
        if matches!(&ev, Event::End(t) if *t == end) {
            break;
        }
        st.event(ev, &mut spans);
    }
    spans
}

// ---- drawing ----

/// Shared by the conversation and the message picker. Keep only the latest
/// revision of a streaming answer. Finished answers survive folding and resize.
#[derive(Default)]
pub(crate) struct Cache {
    answers: std::collections::HashMap<String, Vec<Block>>,
    partial: (String, Vec<Block>),
}

impl Cache {
    pub fn answer(&mut self, text: &str) -> &[Block] {
        if !self.answers.contains_key(text) {
            let blocks = if self.partial.0 == text {
                std::mem::take(&mut self.partial).1
            } else {
                parse(text)
            };
            self.answers.insert(text.to_owned(), blocks);
        }
        &self.answers[text]
    }

    pub fn streaming(&mut self, text: &str) -> &[Block] {
        if self.partial.0 != text {
            self.partial = (text.to_owned(), parse(text));
        }
        &self.partial.1
    }
}

/// Draw markdown. Returns the address of a link clicked this frame, when it is a safe one.
pub(crate) fn show(ui: &mut Ui, blocks: &[Block], t: &Tokens) -> Option<String> {
    let mut clicked = None;
    for (i, b) in blocks.iter().enumerate() {
        if i > 0 {
            ui.add_space(6.0);
        }
        block(ui, b, t, &mut clicked, 0);
    }
    clicked
}

fn block(ui: &mut Ui, b: &Block, t: &Tokens, clicked: &mut Option<String>, depth: usize) {
    match b {
        Block::Heading(n, spans) => {
            let size = match n {
                1 => 18.0,
                2 => 16.0,
                3 => 14.0,
                _ => 13.0,
            };
            inline(ui, spans, t, size, true, clicked);
        }
        Block::Para(spans) => inline(ui, spans, t, 13.0, false, clicked),
        Block::Code { lang, text } => code_block(ui, lang, text, t),
        Block::List { start, items } => {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                for (i, item) in items.iter().enumerate() {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.add_space(8.0 + depth as f32 * 4.0);
                        let marker = match (item.task, start) {
                            (Some(true), _) => "[x]".to_string(),
                            (Some(false), _) => "[ ]".to_string(),
                            (None, Some(s)) => format!("{}.", s + i as u64),
                            (None, None) => "•".to_string(),
                        };
                        ui.label(
                            RichText::new(marker)
                                .text_style(theme::dense())
                                .color(t.text_secondary),
                        );
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 3.0;
                            for b in &item.blocks {
                                block(ui, b, t, clicked, depth + 1);
                            }
                        });
                    });
                }
            });
        }
        Block::Quote(inner) => {
            let r = egui::Frame::new()
                .inner_margin(egui::Margin {
                    left: 10,
                    right: 0,
                    top: 0,
                    bottom: 0,
                })
                .show(ui, |ui| {
                    for b in inner {
                        block(ui, b, t, clicked, depth);
                    }
                });
            let rect = r.response.rect;
            ui.painter().rect_filled(
                egui::Rect::from_min_size(rect.min, egui::vec2(3.0, rect.height())),
                0,
                t.border_strong,
            );
        }
        Block::Rule => {
            crate::widgets::hairline(ui);
        }
        Block::Table { head, rows, align } => table(ui, head, rows, align, t, clicked),
    }
}

fn format_for(s: &Span, t: &Tokens, size: f32, heading: bool) -> TextFormat {
    let family = if s.code {
        egui::FontFamily::Monospace
    } else if s.bold || heading {
        crate::fonts::semibold()
    } else {
        egui::FontFamily::Proportional
    };
    let mut f = TextFormat {
        font_id: FontId::new(if s.code { size.min(12.5) } else { size }, family),
        color: t.text_primary,
        ..TextFormat::default()
    };
    if s.italic {
        f.italics = true;
    }
    if s.strike {
        f.strikethrough = Stroke::new(1.0, t.text_secondary);
    }
    if s.code {
        f.background = t.surface_sunken;
    }
    if s.link.is_some() {
        f.color = t.accent_fg;
        f.underline = Stroke::new(1.0, t.accent_fg);
    }
    f
}

/// What a link says where it is clicked: a web page opens in the system browser and says so in
/// plain words, with the address under it.
fn link_hover(url: &str) -> String {
    let lower = url.trim().to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        format!("Open in your browser\n{url}")
    } else {
        url.to_string()
    }
}

/// A paragraph of spans. Without links it is one wrapped label; with links each run is its own
/// widget so a link can be clicked.
fn inline(
    ui: &mut Ui,
    spans: &[Span],
    t: &Tokens,
    size: f32,
    heading: bool,
    clicked: &mut Option<String>,
) {
    if spans.iter().all(|s| s.link.is_none()) {
        let mut job = LayoutJob::default();
        // In a table cell the text never wraps; elsewhere it wraps at the column.
        if ui.wrap_mode() == egui::TextWrapMode::Wrap {
            // Running text wraps at the reading width; code and tables use the room there is.
            job.wrap.max_width = ui.available_width().min(crate::theme::READING_WIDTH);
        }
        for s in spans {
            job.append(&s.text, 0.0, format_for(s, t, size, heading));
        }
        ui.add(egui::Label::new(job).selectable(true));
        return;
    }
    ui.horizontal_wrapped(|ui| {
        if ui.wrap_mode() == egui::TextWrapMode::Wrap {
            ui.set_max_width(ui.available_width().min(crate::theme::READING_WIDTH));
        }
        ui.spacing_mut().item_spacing.x = 0.0;
        for s in spans {
            let mut job = LayoutJob::default();
            job.append(&s.text, 0.0, format_for(s, t, size, heading));
            match &s.link {
                Some(url) => {
                    let r = ui
                        .add(
                            egui::Label::new(job)
                                .selectable(true)
                                .sense(egui::Sense::click()),
                        )
                        .on_hover_text(link_hover(url));
                    let name = format!("Link {}", s.text);
                    r.widget_info(move || {
                        egui::WidgetInfo::labeled(egui::WidgetType::Link, true, name.clone())
                    });
                    if r.clicked() {
                        *clicked = Some(url.clone());
                    }
                }
                None => {
                    ui.add(egui::Label::new(job).selectable(true));
                }
            }
        }
    });
}

fn table(
    ui: &mut Ui,
    head: &[Vec<Span>],
    rows: &[Vec<Vec<Span>>],
    align: &[Alignment],
    t: &Tokens,
    clicked: &mut Option<String>,
) {
    let id = ui.id().with(("md_table", head.len(), rows.len()));
    egui::ScrollArea::horizontal().id_salt(id).show(ui, |ui| {
        egui::Frame::new()
            .stroke(Stroke::new(1.0, t.border_hairline))
            .corner_radius(theme::RADIUS_CONTROL)
            .show(ui, |ui| {
                egui::Grid::new(id.with("grid"))
                    .spacing(egui::vec2(16.0, 4.0))
                    .show(ui, |ui| {
                        for (i, cell) in head.iter().enumerate() {
                            let bold: Vec<Span> = cell
                                .iter()
                                .cloned()
                                .map(|mut s| {
                                    s.bold = true;
                                    s
                                })
                                .collect();
                            cell_ui(ui, &bold, align.get(i), t, clicked);
                        }
                        ui.end_row();
                        for row in rows {
                            for (i, cell) in row.iter().enumerate() {
                                cell_ui(ui, cell, align.get(i), t, clicked);
                            }
                            ui.end_row();
                        }
                    });
            });
    });
}

fn cell_ui(
    ui: &mut Ui,
    spans: &[Span],
    align: Option<&Alignment>,
    t: &Tokens,
    clicked: &mut Option<String>,
) {
    let layout = match align {
        Some(Alignment::Right) => egui::Layout::right_to_left(egui::Align::Min),
        Some(Alignment::Center) => egui::Layout::top_down(egui::Align::Center),
        _ => egui::Layout::left_to_right(egui::Align::Min),
    };
    ui.with_layout(layout, |ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        inline(ui, spans, t, 13.0, false, clicked)
    });
}

fn code_block(ui: &mut Ui, lang: &str, text: &str, t: &Tokens) {
    egui::Frame::new()
        .fill(t.surface_sunken)
        .stroke(Stroke::new(1.0, t.border_hairline))
        .corner_radius(theme::RADIUS_CONTROL)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // A slim header: the language and a Copy button (MD-21).
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(if lang.is_empty() { "Code" } else { lang })
                        .size(12.0)
                        .color(t.text_secondary),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let r = crate::widgets::quiet_button(ui, "Copy");
                    let r = crate::widgets::named(r, "Copy code");
                    if r.clicked() {
                        ui.ctx().copy_text(text.to_string());
                    }
                });
            });
            let mut job = LayoutJob::default();
            for (piece, kind) in highlight(lang, text) {
                job.append(
                    &piece,
                    0.0,
                    TextFormat {
                        font_id: FontId::new(12.0, egui::FontFamily::Monospace),
                        color: token_colour(t, kind),
                        ..TextFormat::default()
                    },
                );
            }
            egui::ScrollArea::horizontal()
                .id_salt(ui.id().with(("code", text.len(), lang)))
                .show(ui, |ui| {
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(8, 4))
                        .show(ui, |ui| {
                            ui.add(egui::Label::new(job).selectable(true).extend());
                        });
                });
        });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tok {
    Plain,
    Keyword,
    Str,
    Number,
    Comment,
}

fn token_colour(t: &Tokens, k: Tok) -> Color32 {
    match k {
        Tok::Plain => t.text_primary,
        Tok::Keyword => t.usage.fg,
        Tok::Str => t.ok.fg,
        Tok::Number => t.running.fg,
        Tok::Comment => t.text_secondary,
    }
}

fn keywords(lang: &str) -> &'static [&'static str] {
    match lang.to_ascii_lowercase().as_str() {
        "rust" | "rs" => &[
            "fn", "let", "mut", "pub", "use", "mod", "struct", "enum", "impl", "trait", "match",
            "if", "else", "for", "while", "loop", "return", "self", "Self", "const", "static",
            "async", "await", "move", "in", "as", "where", "true", "false", "crate", "type",
        ],
        "python" | "py" => &[
            "def", "class", "import", "from", "as", "if", "elif", "else", "for", "while", "return",
            "with", "try", "except", "finally", "raise", "lambda", "None", "True", "False", "in",
            "not", "and", "or", "pass", "yield", "async", "await",
        ],
        "js" | "javascript" | "ts" | "typescript" | "jsx" | "tsx" => &[
            "function",
            "const",
            "let",
            "var",
            "return",
            "if",
            "else",
            "for",
            "while",
            "class",
            "import",
            "from",
            "export",
            "default",
            "new",
            "async",
            "await",
            "try",
            "catch",
            "throw",
            "true",
            "false",
            "null",
            "undefined",
            "type",
            "interface",
            "extends",
        ],
        "sh" | "bash" | "shell" | "zsh" | "console" => &[
            "if", "then", "else", "fi", "for", "do", "done", "while", "case", "esac", "function",
            "echo", "cd", "export", "local", "return", "in",
        ],
        "c" | "cpp" | "c++" | "h" | "java" | "go" => &[
            "int", "char", "void", "if", "else", "for", "while", "return", "struct", "class",
            "static", "const", "func", "package", "import", "var", "type", "new", "true", "false",
        ],
        "toml" | "json" | "yaml" | "yml" => &["true", "false", "null"],
        _ => &[],
    }
}

fn comment_start(lang: &str) -> &'static [&'static str] {
    match lang.to_ascii_lowercase().as_str() {
        "python" | "py" | "sh" | "bash" | "shell" | "zsh" | "toml" | "yaml" | "yml" | "console" => {
            &["#"]
        }
        "json" => &[],
        "" => &[],
        _ => &["//"],
    }
}

/// Split code into coloured pieces. Deliberately small: strings, comments, numbers and the
/// language's keywords; everything else is plain.
pub(crate) fn highlight(lang: &str, text: &str) -> Vec<(String, Tok)> {
    let kw = keywords(lang);
    let comments = comment_start(lang);
    let mut out: Vec<(String, Tok)> = Vec::new();
    let mut push = |s: String, k: Tok| {
        if s.is_empty() {
            return;
        }
        if let Some(last) = out.last_mut() {
            if last.1 == k {
                last.0.push_str(&s);
                return;
            }
        }
        out.push((s, k));
    };
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let rest: String = chars[i..chars.len().min(i + 2)].iter().collect();
        if comments.iter().any(|m| rest.starts_with(m)) {
            let end = chars[i..]
                .iter()
                .position(|c| *c == '\n')
                .map_or(chars.len(), |p| i + p);
            push(chars[i..end].iter().collect(), Tok::Comment);
            i = end;
        } else if c == '"' || c == '\'' || c == '`' {
            let mut j = i + 1;
            while j < chars.len() && chars[j] != c && chars[j] != '\n' {
                if chars[j] == '\\' {
                    j += 1;
                }
                j += 1;
            }
            let end = (j + 1).min(chars.len());
            // A lone apostrophe (a lifetime, a contraction) is not a string.
            if c == '\'' && (j >= chars.len() || chars[j] != '\'') {
                push(c.to_string(), Tok::Plain);
                i += 1;
            } else {
                push(chars[i..end].iter().collect(), Tok::Str);
                i = end;
            }
        } else if c.is_ascii_digit() {
            let mut j = i;
            while j < chars.len()
                && (chars[j].is_ascii_alphanumeric() || chars[j] == '.' || chars[j] == '_')
            {
                j += 1;
            }
            push(chars[i..j].iter().collect(), Tok::Number);
            i = j;
        } else if c.is_alphabetic() || c == '_' {
            let mut j = i;
            while j < chars.len() && (chars[j].is_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            let word: String = chars[i..j].iter().collect();
            let k = if kw.contains(&word.as_str()) {
                Tok::Keyword
            } else {
                Tok::Plain
            };
            push(word, k);
            i = j;
        } else {
            push(c.to_string(), Tok::Plain);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(spans: &[Span]) -> String {
        spans.iter().map(|s| s.text.as_str()).collect()
    }

    #[test]
    fn headings_paragraphs_and_inline_marks() {
        let b = parse("# Title\n\nSome **bold**, *soft* and `code` text.");
        assert!(matches!(&b[0], Block::Heading(1, s) if plain(s) == "Title"));
        let Block::Para(s) = &b[1] else {
            panic!("{b:?}")
        };
        assert!(s.iter().any(|s| s.bold && s.text == "bold"));
        assert!(s.iter().any(|s| s.italic && s.text == "soft"));
        assert!(s.iter().any(|s| s.code && s.text == "code"));
    }

    #[test]
    fn lists_tasks_quotes_rules_and_code() {
        let b = parse("- one\n- two\n\n1. a\n2. b\n\n- [x] done\n- [ ] open\n\n> quoted\n\n---\n\n```rust\nfn main() {}\n```\n");
        let Block::List { start: None, items } = &b[0] else {
            panic!("{b:?}")
        };
        assert_eq!(items.len(), 2);
        assert!(matches!(&items[0].blocks[0], Block::Para(s) if plain(s) == "one"));
        assert!(matches!(&b[1], Block::List { start: Some(1), .. }));
        let Block::List { items, .. } = &b[2] else {
            panic!()
        };
        assert_eq!(items[0].task, Some(true));
        assert_eq!(items[1].task, Some(false));
        assert!(matches!(&items[1].blocks[0], Block::Para(s) if plain(s) == "open"));
        assert!(matches!(&b[3], Block::Quote(_)));
        assert!(matches!(&b[4], Block::Rule));
        assert!(
            matches!(&b[5], Block::Code { lang, text } if lang == "rust" && text == "fn main() {}")
        );
    }

    #[test]
    fn tables_have_a_header_and_rows() {
        let b = parse("| a | b |\n|---|--:|\n| 1 | 2 |\n| 3 | 4 |\n");
        let Block::Table { head, rows, align } = &b[0] else {
            panic!("{b:?}")
        };
        assert_eq!(head.len(), 2);
        assert_eq!(rows.len(), 2);
        assert_eq!(align[1], Alignment::Right);
        assert_eq!(plain(&rows[1][1]), "4");
    }

    #[test]
    fn only_safe_links_are_links_and_html_stays_text() {
        let b = parse("[ok](https://example.com) [bad](javascript:alert) <b>x</b>");
        let Block::Para(s) = &b[0] else {
            panic!("{b:?}")
        };
        assert!(s
            .iter()
            .any(|s| s.link.as_deref() == Some("https://example.com")));
        assert!(s
            .iter()
            .all(|s| s.link.as_deref() != Some("javascript:alert")));
        assert!(plain(s).contains("<b>"));
        assert!(safe_link("mailto:a@b.c"));
        assert!(!safe_link("file:///etc/passwd"));
    }

    #[test]
    fn code_is_coloured_by_kind() {
        let h = highlight("rust", "let x = \"hi\"; // note\nlet n = 42;");
        assert!(h.iter().any(|(s, k)| s == "let" && *k == Tok::Keyword));
        assert!(h.iter().any(|(s, k)| s == "\"hi\"" && *k == Tok::Str));
        assert!(h
            .iter()
            .any(|(s, k)| s.starts_with("// note") && *k == Tok::Comment));
        assert!(h.iter().any(|(s, k)| s == "42" && *k == Tok::Number));
        let joined: String = h.iter().map(|(s, _)| s.as_str()).collect();
        assert_eq!(joined, "let x = \"hi\"; // note\nlet n = 42;");
    }
}
