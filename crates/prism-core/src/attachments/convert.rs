//! The `lopdf` benchmark arm: the page text Prism used before docmill, for PDFs only. It stays
//! only until the attachment benchmark (docs/DESIGN.md, "Attachment arms") has compared it
//! with docmill; delete this file and the `lopdf` mode after that run (the dependency stays: it
//! also reads a PDF's page count up front, in library.rs).
use super::{message, words};
use anyhow::{ensure, Result};
use std::path::Path;

const LIMIT: usize = 32 * 1024 * 1024;

/// Write `<name>.md` and `.pages` beside the original; returns the page count.
pub(super) fn write(dir: &Path, name: &str, data: &[u8]) -> Result<usize> {
    let doc = lopdf::Document::load_mem(data)?;
    let count = doc.get_pages().len();
    ensure!((1..=super::MAX_PAGES).contains(&count), "page count");
    let mut md = String::new();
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
    crate::statefile::write(&dir.join(format!("{name}.md")), md.as_bytes())?;
    crate::statefile::write(&dir.join(".pages"), count.to_string().as_bytes())?;
    Ok(count)
}
