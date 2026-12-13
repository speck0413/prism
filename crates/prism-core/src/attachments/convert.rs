//! Bounded sidecars. Never unpack archive paths to disk or follow external links.
use super::{message, words};
use anyhow::{ensure, Context, Result};
use roxmltree::{Document, Node};
use std::{
    collections::HashMap,
    fs,
    io::{Cursor, Read},
    path::Path,
};

const LIMIT: usize = 32 * 1024 * 1024;
type Parts = HashMap<String, String>;

pub(super) fn write(dir: &Path, name: &str, kind: &str, data: &[u8]) -> Result<()> {
    let mut md = String::new();
    let mut full = String::new();
    match kind {
        "pdf" => {
            let doc = lopdf::Document::load_mem(data)?;
            let count = doc.get_pages().len();
            ensure!((1..=3000).contains(&count), "page count");
            fs::write(dir.join(".pages"), count.to_string())?;
            for n in 1..=count {
                let page = message(None, "attached_page", &[("n", &n.to_string())]);
                let text = doc
                    .extract_text_with_limit(&[n as u32], 4 * 1024 * 1024)
                    .unwrap_or_default();
                let text = if text.trim().is_empty() {
                    words("attached_scanned")
                } else {
                    text
                };
                md.push_str(&format!("## {page}\n\n{text}\n\n"));
                ensure!(md.len() <= LIMIT, "too large");
            }
        }
        "csv" => {
            let mut csv = csv::ReaderBuilder::new()
                .has_headers(false)
                .flexible(true)
                .from_reader(data);
            for (i, row) in csv.records().enumerate() {
                let row = row?;
                sheet_row(&mut md, &mut full, i, row.iter())?;
            }
        }
        _ => {
            let parts = parts(data)?;
            match kind {
                "docx" => blocks(
                    &mut md,
                    xml(&parts, "word/document.xml")?.root(),
                    false,
                    &relations(&parts, "word/_rels/document.xml.rels")?,
                )?,
                "pptx" => slides(&parts, &mut md)?,
                _ => sheets(&parts, &mut md, &mut full)?,
            }
        }
    }
    ensure!(
        !md.trim().is_empty() && md.len() <= LIMIT,
        "empty or too large"
    );
    if full.len() > md.len() {
        let file = format!("{name}.rows.md");
        fs::write(dir.join(&file), full)?;
        md.push_str(&message(None, "attached_rows", &[("file", &file)]));
    }
    fs::write(dir.join(format!("{name}.md")), md)?;
    Ok(())
}

fn parts(data: &[u8]) -> Result<Parts> {
    let mut zip = zip::ZipArchive::new(Cursor::new(data))?;
    ensure!(zip.len() <= 10000, "too many parts");
    let mut left = LIMIT;
    let mut parts = Parts::new();
    for i in 0..zip.len() {
        let f = zip.by_index(i)?;
        let path = f.name().to_owned();
        if !(path.ends_with(".xml") || path.ends_with(".rels")) {
            continue;
        }
        let mut s = String::new();
        f.take(left as u64 + 1).read_to_string(&mut s)?;
        left = left.checked_sub(s.len()).context("too large")?;
        parts.insert(path, s);
    }
    Ok(parts)
}

fn xml<'a>(parts: &'a Parts, path: &str) -> Result<Document<'a>> {
    Ok(Document::parse_with_options(
        parts.get(path).context("missing part")?,
        roxmltree::ParsingOptions {
            nodes_limit: 1_000_000,
            ..Default::default()
        },
    )?)
}
fn attr<'a>(n: Node<'a, '_>, name: &str) -> Option<&'a str> {
    n.attributes().find(|a| a.name() == name).map(|a| a.value())
}
fn runs(n: Node) -> String {
    rich_text(n, None)
}
fn rich_text(n: Node, rel: Option<&Parts>) -> String {
    let mut s = String::new();
    for r in n.descendants().filter(Node::is_element) {
        match r.tag_name().name() {
            "t" => s.push_str(r.text().unwrap_or_default()),
            "tab" | "br" => s.push(' '),
            "blip" | "imagedata" => {
                if let Some(id) = attr(r, "embed").or_else(|| attr(r, "id")) {
                    let target = rel.and_then(|r| r.get(id)).map_or(id, String::as_str);
                    s.push_str(&format!(" ![{id}]({target})"));
                }
            }
            _ => {}
        }
    }
    s
}

fn blocks(out: &mut String, root: Node, mut title: bool, rel: &Parts) -> Result<()> {
    for n in root.descendants().filter(Node::is_element) {
        match n.tag_name().name() {
            "p" if !n.ancestors().any(|a| a.has_tag_name("tbl")) => {
                let text = rich_text(n, Some(rel));
                if text.trim().is_empty() {
                    continue;
                }
                let style = n
                    .descendants()
                    .find(|x| x.has_tag_name("pStyle"))
                    .and_then(|s| attr(s, "val"))
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if title || style == "title" {
                    out.push_str("# ");
                    title = false;
                } else if let Some(level) = style.strip_prefix("heading") {
                    out.push_str(
                        &"#".repeat(level.trim().parse::<usize>().unwrap_or(1).clamp(1, 6)),
                    );
                    out.push(' ');
                } else if style.starts_with("list")
                    || n.descendants()
                        .any(|x| matches!(x.tag_name().name(), "numPr" | "buChar" | "buAutoNum"))
                {
                    out.push_str("- ");
                }
                out.push_str(&text);
                out.push_str("\n\n");
            }
            "tbl" => {
                for (i, tr) in n.children().filter(|r| r.has_tag_name("tr")).enumerate() {
                    table_row(
                        out,
                        i,
                        tr.children()
                            .filter(|c| c.has_tag_name("tc"))
                            .map(|n| rich_text(n, Some(rel))),
                    )?;
                }
                out.push('\n');
            }
            "blip" if !n.ancestors().any(|a| a.has_tag_name("p")) => {
                out.push_str(&rich_text(n, Some(rel)))
            }
            _ => {}
        }
        ensure!(out.len() <= LIMIT, "too large");
    }
    Ok(())
}

fn relations(parts: &Parts, path: &str) -> Result<Parts> {
    let mut map = Parts::new();
    if parts.contains_key(path) {
        for r in xml(parts, path)?
            .descendants()
            .filter(|r| r.has_tag_name("Relationship"))
        {
            if let (Some(id), Some(target)) = (attr(r, "Id"), attr(r, "Target")) {
                map.insert(id.into(), target.into());
            }
        }
    }
    Ok(map)
}
fn slides(parts: &Parts, md: &mut String) -> Result<()> {
    let mut ids: Vec<u32> = parts
        .keys()
        .filter_map(|p| {
            p.strip_prefix("ppt/slides/slide")?
                .strip_suffix(".xml")?
                .parse()
                .ok()
        })
        .collect();
    ids.sort_unstable();
    if parts.contains_key("ppt/presentation.xml") {
        let targets = relations(parts, "ppt/_rels/presentation.xml.rels")?;
        let order: Vec<u32> = xml(parts, "ppt/presentation.xml")?
            .descendants()
            .filter(|n| n.has_tag_name("sldId"))
            .filter_map(|n| {
                n.attributes()
                    .find(|a| a.name() == "id" && a.namespace().is_some())
            })
            .filter_map(|a| targets.get(a.value()))
            .filter_map(|target| {
                target
                    .rsplit('/')
                    .next()?
                    .strip_prefix("slide")?
                    .strip_suffix(".xml")?
                    .parse()
                    .ok()
            })
            .collect();
        if !order.is_empty() {
            ids = order;
        }
    }
    for i in ids {
        let rel = relations(parts, &format!("ppt/slides/_rels/slide{i}.xml.rels"))?;
        blocks(
            md,
            xml(parts, &format!("ppt/slides/slide{i}.xml"))?.root(),
            true,
            &rel,
        )?;
        let notes = rel
            .values()
            .find(|t| t.contains("notesSlides/"))
            .map(|t| format!("ppt/{}", t.trim_start_matches("../")))
            .unwrap_or_else(|| format!("ppt/notesSlides/notesSlide{i}.xml"));
        if parts.contains_key(&notes) {
            md.push_str(&format!("## {}\n\n", words("attached_notes")));
            blocks(md, xml(parts, &notes)?.root(), false, &Parts::new())?;
        }
    }
    Ok(())
}
fn table_row(
    out: &mut String,
    i: usize,
    cells: impl Iterator<Item = impl AsRef<str>>,
) -> Result<()> {
    out.push('|');
    let mut count = 0;
    for c in cells {
        count += 1;
        out.push(' ');
        out.push_str(&c.as_ref().replace('|', "\\|").replace(['\n', '\r'], " "));
        out.push_str(" |");
        ensure!(out.len() <= LIMIT, "too large");
    }
    out.push('\n');
    if i == 0 {
        out.push('|');
        out.push_str(&" --- |".repeat(count));
        out.push('\n');
    }
    Ok(())
}
fn sheet_row<'a>(
    md: &mut String,
    full: &mut String,
    i: usize,
    cells: impl Iterator<Item = &'a str>,
) -> Result<()> {
    let start = full.len();
    table_row(full, i, cells)?;
    if i < 200 {
        md.push_str(&full[start..]);
    }
    Ok(())
}

fn sheets(parts: &Parts, md: &mut String, full: &mut String) -> Result<()> {
    let shared: Vec<String> = if parts.contains_key("xl/sharedStrings.xml") {
        xml(parts, "xl/sharedStrings.xml")?
            .descendants()
            .filter(|s| s.has_tag_name("si"))
            .map(runs)
            .collect()
    } else {
        vec![]
    };
    let rel = relations(parts, "xl/_rels/workbook.xml.rels")?;
    for (index, sheet) in xml(parts, "xl/workbook.xml")?
        .descendants()
        .filter(|s| s.has_tag_name("sheet"))
        .enumerate()
    {
        let title = format!("\n## {}\n\n", attr(sheet, "name").unwrap_or_default());
        md.push_str(&title);
        full.push_str(&title);
        let path = attr(sheet, "id")
            .and_then(|id| rel.get(id))
            .map(|t| {
                if let Some(absolute) = t.strip_prefix('/') {
                    absolute.into()
                } else {
                    format!("xl/{t}")
                }
            })
            .unwrap_or_else(|| format!("xl/worksheets/sheet{}.xml", index + 1));
        for (i, row) in xml(parts, &path)?
            .descendants()
            .filter(|r| r.has_tag_name("row"))
            .enumerate()
        {
            let mut cells = Vec::new();
            let mut bytes = 0;
            for c in row.children().filter(|c| c.has_tag_name("c")) {
                if let Some(addr) = attr(c, "r") {
                    let mut col = 0;
                    for b in addr.bytes().take_while(u8::is_ascii_uppercase) {
                        col = col * 26 + usize::from(b - b'A' + 1);
                        ensure!(col <= 16384, "bad column");
                    }
                    if col > cells.len() {
                        cells.resize(col - 1, String::new());
                    }
                }
                let value = c
                    .children()
                    .find(|x| x.has_tag_name("v"))
                    .and_then(|x| x.text())
                    .unwrap_or_default();
                let cell = match attr(c, "t") {
                    Some("s") => shared
                        .get(value.parse::<usize>()?)
                        .context("missing string")?
                        .clone(),
                    Some("inlineStr") => runs(c),
                    _ => value.into(),
                };
                bytes += cell.len();
                ensure!(bytes <= LIMIT, "large row");
                cells.push(cell);
            }
            sheet_row(md, full, i, cells.iter().map(String::as_str))?;
        }
    }
    Ok(())
}
