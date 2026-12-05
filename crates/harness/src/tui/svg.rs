//! Writes a rendered frame as an SVG for the screenshots tests keep: monospace text with the
//! cell colours of the buffer on a dark background. Only tests call it.

use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};
use std::path::PathBuf;

const CW: f32 = 8.4;
const CH: f32 = 18.0;
const BG: &str = "#14161a";
const FG: &str = "#e6e9ef";
/// The terminal background and text of the light screenshots (PRISM's surface-app and text).
const LIGHT_BG: &str = "#f3f4f7";
const LIGHT_FG: &str = "#1b1f27";

fn hex(c: Color, default: &str) -> String {
    match c {
        Color::Reset => default.into(),
        Color::Black => "#000000".into(),
        Color::Red => "#cd3131".into(),
        Color::Green => "#0dbc79".into(),
        Color::Yellow => "#e5e510".into(),
        Color::Blue => "#2472c8".into(),
        Color::Magenta => "#bc3fbc".into(),
        Color::Cyan => "#11a8cd".into(),
        Color::Gray => "#a0a0a0".into(),
        Color::DarkGray => "#666666".into(),
        Color::LightRed => "#f14c4c".into(),
        Color::LightGreen => "#23d18b".into(),
        Color::LightYellow => "#f5f543".into(),
        Color::LightBlue => "#3b8eea".into(),
        Color::LightMagenta => "#d670d6".into(),
        Color::LightCyan => "#29b8db".into(),
        Color::White => "#ffffff".into(),
        Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
        Color::Indexed(i) => xterm(i),
    }
}

/// The xterm-256 palette entry `i` as `#rrggbb`.
fn xterm(i: u8) -> String {
    const BASE: [&str; 16] = [
        "#000000", "#cd3131", "#0dbc79", "#e5e510", "#2472c8", "#bc3fbc", "#11a8cd", "#e5e5e5",
        "#666666", "#f14c4c", "#23d18b", "#f5f543", "#3b8eea", "#d670d6", "#29b8db", "#ffffff",
    ];
    match i {
        0..=15 => BASE[i as usize].into(),
        16..=231 => {
            let n = i - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            format!(
                "#{:02x}{:02x}{:02x}",
                level(n / 36),
                level(n / 6 % 6),
                level(n % 6)
            )
        }
        _ => {
            let g = 8 + (i - 232) * 10;
            format!("#{g:02x}{g:02x}{g:02x}")
        }
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The SVG text of `buf` on the dark terminal background.
pub fn render(buf: &Buffer) -> String {
    render_on(buf, BG, FG)
}

/// The SVG text of `buf` on a terminal whose own background is `bg` and text colour `fg`.
pub fn render_on(buf: &Buffer, bg_default: &str, fg_default: &str) -> String {
    let (w, h) = (buf.area.width as usize, buf.area.height as usize);
    let mut out = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}\" height=\"{}\" font-family=\"DejaVu Sans Mono, Menlo, Consolas, monospace\" font-size=\"14\">\n<rect width=\"100%\" height=\"100%\" fill=\"{bg_default}\"/>\n",
        (w as f32 * CW).ceil() + 8.0,
        (h as f32 * CH).ceil() + 8.0
    );
    for y in 0..h {
        let row = &buf.content()[y * w..(y + 1) * w];
        // Background rectangles for runs of one colour.
        let mut x = 0;
        while x < w {
            let (fg, bg) = colors(&row[x], bg_default, fg_default);
            let _ = fg;
            let mut end = x + 1;
            while end < w && colors(&row[end], bg_default, fg_default).1 == bg {
                end += 1;
            }
            if bg != bg_default {
                out.push_str(&format!(
                    "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{CH}\" fill=\"{bg}\"/>\n",
                    4.0 + x as f32 * CW,
                    4.0 + y as f32 * CH,
                    (end - x) as f32 * CW
                ));
            }
            x = end;
        }
        // Text runs of one style.
        let mut x = 0;
        while x < w {
            let style = (colors(&row[x], bg_default, fg_default).0, row[x].modifier);
            let mut end = x;
            let mut text = String::new();
            while end < w
                && (
                    colors(&row[end], bg_default, fg_default).0,
                    row[end].modifier,
                ) == style
            {
                text.push_str(row[end].symbol());
                end += 1;
            }
            if !text.trim().is_empty() {
                let weight = if style.1.contains(Modifier::BOLD) {
                    " font-weight=\"bold\""
                } else {
                    ""
                };
                let weight = format!(
                    "{weight}{}",
                    if style.1.contains(Modifier::UNDERLINED) {
                        " text-decoration=\"underline\""
                    } else {
                        ""
                    }
                );
                let dim = if style.1.contains(Modifier::DIM) {
                    " opacity=\"0.6\""
                } else {
                    ""
                };
                out.push_str(&format!(
                    "<text x=\"{:.1}\" y=\"{:.1}\" fill=\"{}\"{weight}{dim} xml:space=\"preserve\" textLength=\"{:.1}\">{}</text>\n",
                    4.0 + x as f32 * CW,
                    4.0 + y as f32 * CH + 14.0,
                    style.0,
                    (end - x) as f32 * CW,
                    esc(&text)
                ));
            }
            x = end;
        }
    }
    out.push_str("</svg>\n");
    out
}

/// (foreground, background) of a cell, with reversed video applied.
fn colors(cell: &ratatui::buffer::Cell, bg_default: &str, fg_default: &str) -> (String, String) {
    let (mut fg, mut bg) = (hex(cell.fg, fg_default), hex(cell.bg, bg_default));
    if cell.modifier.contains(Modifier::REVERSED) {
        std::mem::swap(&mut fg, &mut bg);
        if cell.bg == Color::Reset {
            fg = bg_default.into();
        }
        if cell.fg == Color::Reset {
            bg = fg_default.into();
        }
    }
    (fg, bg)
}

/// Where screenshots go: `$HARNESS_TUI_SNAPSHOT_DIR`, else `target/tui-shots` of the workspace.
pub fn dir() -> PathBuf {
    std::env::var_os("HARNESS_TUI_SNAPSHOT_DIR").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/tui-shots"),
        PathBuf::from,
    )
}

/// Write `buf` as `<dir>/<name>.svg` on the light terminal background.
pub fn write_light(name: &str, buf: &Buffer) {
    let dir = dir();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{name}.svg")),
        render_on(buf, LIGHT_BG, LIGHT_FG),
    )
    .unwrap();
}

/// Write `buf` as `<dir>/<name>.svg`.
pub fn write(name: &str, buf: &Buffer) {
    let dir = dir();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{name}.svg")), render(buf)).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Rect;
    use ratatui::style::Style;

    #[test]
    fn an_svg_has_the_text_the_colours_and_a_dark_background() {
        let mut b = Buffer::empty(Rect::new(0, 0, 10, 2));
        b.set_string(1, 0, "a<b", Style::default().fg(Color::Green));
        b.set_string(0, 1, "x", Style::default().bg(Color::Red));
        let svg = render(&b);
        assert!(svg.contains("#14161a"), "{svg}");
        assert!(svg.contains("a&lt;b") && svg.contains("#0dbc79"), "{svg}");
        assert!(svg.contains("fill=\"#cd3131\""), "{svg}");
        assert!(svg.starts_with("<svg") && svg.trim_end().ends_with("</svg>"));
    }
}
