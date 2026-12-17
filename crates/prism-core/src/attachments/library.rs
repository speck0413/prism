//! A chat's document library (`.prism/chats/<chat>/library.docs`, docmill's single-file format):
//! the originals and their converted Markdown, index and search terms. A draft converts into a
//! library of its own while the person types; the first library a chat gets is that file, later
//! attachments are added to it. Agents read it with `prism docs`.
use super::{message, words, Mode, MAX, MAX_PAGES};
use crate::workspace::Workspace;
use anyhow::{anyhow, Context, Result};
use docmill_library::{AddOptions, DocumentInfo, Kind, Library, Read, SearchOptions};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, LazyLock, Mutex,
    },
};

pub const FILE: &str = "library.docs";
/// Environment variable naming a folder of conversions made elsewhere (the benchmark's Docling
/// output): `<dir>/<original name>.md` is used instead of converting.
pub const PRECONVERTED_ENV: &str = "PRISM_ATTACH_PRECONVERTED";
/// The formats docmill converts.
pub fn supported(kind: &str) -> bool {
    matches!(
        kind,
        "pdf" | "docx" | "pptx" | "xlsx" | "csv" | "tsv" | "html" | "htm" | "md" | "markdown"
    )
}

/// The plain-words reason a conversion failed.
pub fn reason(e: &docmill_library::Error) -> String {
    use docmill::{Error as D, Limit};
    use docmill_library::Error as L;
    match e {
        L::Cancelled | L::Conversion(D::Cancelled) => words("attach_cancelled"),
        L::Conversion(D::UnsupportedFormat(_)) => words("attach_type"),
        L::Conversion(D::EncryptedPdf) => words("attach_password"),
        L::Conversion(D::TooLarge {
            limit: Limit::Bytes,
            ..
        }) => words("attach_large"),
        L::Conversion(D::TooLarge {
            limit: Limit::Pages,
            maximum,
            ..
        }) => message(None, "attach_pages", &[("max", &maximum.to_string())]),
        L::Conversion(D::TooLarge { .. }) => words("attach_complex"),
        L::Conversion(D::Parse(_) | D::UndecodablePage { .. }) => words("attach_invalid"),
        _ => words("attach_unconverted"),
    }
}

/// The conversion options; also points docmill at the document models found now.
fn options(cancel: Option<Arc<AtomicBool>>, progress: Option<docmill::Progress>) -> AddOptions {
    crate::docmodels::apply();
    AddOptions {
        max_bytes: Some(MAX),
        max_pages: Some(MAX_PAGES),
        cancel,
        progress,
        ..Default::default()
    }
}

/// What goes into the library for an original: its bytes under its name, or the benchmark's
/// conversion of it (`<name>.md`) when `$PRISM_ATTACH_PRECONVERTED` has one.
fn source(file: &Path) -> Result<(Vec<u8>, String)> {
    let name = file
        .file_name()
        .context("missing file name")?
        .to_string_lossy()
        .into_owned();
    if let Some(dir) = std::env::var_os(PRECONVERTED_ENV) {
        let md = format!("{name}.md");
        if let Ok(bytes) = fs::read(Path::new(&dir).join(&md)) {
            return Ok((bytes, md));
        }
    }
    Ok((fs::read(file)?, name))
}

fn find(lib: &Path, name: &str, sha: &str) -> Option<DocumentInfo> {
    if !lib.is_file() {
        return None;
    }
    Library::open(lib)
        .and_then(|l| l.list())
        .ok()?
        .into_iter()
        .find(|d| d.name == name && d.sha256 == sha)
}

fn sha256(bytes: &[u8]) -> String {
    crate::trust::sha256(bytes)
}

fn open_or_create(path: &Path) -> docmill_library::Result<Library> {
    match Library::create(path) {
        Err(docmill_library::Error::Io(e)) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            Library::open(path)
        }
        other => other,
    }
}

/// The library of the chat an upload path (`.prism/chats/<chat>/uploads/<n>/<name>`) belongs to.
pub fn of_upload(ws: &Workspace, rel: &str) -> Option<PathBuf> {
    let parts: Vec<_> = rel.split('/').collect();
    match parts.as_slice() {
        [".prism", "chats", chat, "uploads", _, _] => {
            Some(crate::topics::chats_dir(ws).join(chat).join(FILE))
        }
        // A chat project keeps one library for every chat of the project.
        ["files", _] => Some(ws.dir().join("converted").join("files.docs")),
        _ => None,
    }
}

/// The library document of a saved upload, adding it the first time it is needed: the draft's
/// own library becomes the chat's when the chat has none, otherwise its conversion is imported
/// into the chat's library; only older chats and a draft cut off are converted again.
pub fn ensure(ws: &Workspace, rel: &str) -> Result<DocumentInfo> {
    let lib = of_upload(ws, rel).context("not a saved upload")?;
    let file = crate::viewer::confined(&ws.root, rel).context("missing upload")?;
    let (bytes, name) = source(&file)?;
    let sha = sha256(&bytes);
    if let Some(d) = find(&lib, &name, &sha) {
        return Ok(d);
    }
    if let Some(dir) = lib.parent() {
        fs::create_dir_all(dir)?;
    }
    let own = if super::in_files(rel) {
        ws.dir().join("converted/files").join(format!(
            "{}.docs",
            file.file_name().unwrap_or_default().to_string_lossy()
        ))
    } else {
        file.with_file_name(FILE)
    };
    if let Some(d) = find(&own, &name, &sha) {
        if !lib.exists() && fs::rename(&own, &lib).is_ok() {
            return Ok(d);
        }
    }
    let target = open_or_create(&lib).map_err(|e| anyhow!(reason(&e)))?;
    let doc = match draft_document(&own, &name, &sha) {
        // The draft already converted it: copy that conversion, no second run.
        Some((from, id)) => target.import_document(&from, id, &options(None, None)),
        None => {
            counted(&lib);
            target.add_bytes(&bytes, &name, &options(None, None))
        }
    }
    .map_err(|e| anyhow!(reason(&e)))?;
    let _ = fs::remove_file(own);
    Ok(doc)
}

/// The draft library and the id of this document in it, if the draft converted it.
fn draft_document(own: &Path, name: &str, sha: &str) -> Option<(Library, docmill_library::DocId)> {
    let d = find(own, name, sha)?;
    Some((Library::open(own).ok()?, d.id))
}

static CONVERSIONS: LazyLock<Mutex<HashMap<PathBuf, usize>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn counted(lib: &Path) {
    if let Ok(mut c) = CONVERSIONS.lock() {
        *c.entry(lib.to_path_buf()).or_default() += 1;
    }
}

/// How many times a file was converted into this library by `ensure` (tests only: an import
/// from the draft is not a conversion).
pub fn conversions_into(lib: &Path) -> usize {
    CONVERSIONS
        .lock()
        .ok()
        .and_then(|c| c.get(lib).copied())
        .unwrap_or(0)
}

/// The Markdown copy beside an original for the `markdown` and `lopdf` arms; returns the pages.
pub(super) fn markdown(
    file: &Path,
    mode: Mode,
    cancel: Option<Arc<AtomicBool>>,
    progress: Option<docmill::Progress>,
) -> Result<usize> {
    let dir = file.parent().context("no folder")?;
    let name = file
        .file_name()
        .context("missing file name")?
        .to_string_lossy()
        .into_owned();
    markdown_at(
        file,
        &dir.join(format!("{name}.md")),
        &dir.join(".pages"),
        mode,
        cancel,
        progress,
    )
}

/// [`markdown`] writing the copy to `copy` and the page count to `count`.
pub(super) fn markdown_at(
    file: &Path,
    copy: &Path,
    count: &Path,
    mode: Mode,
    cancel: Option<Arc<AtomicBool>>,
    progress: Option<docmill::Progress>,
) -> Result<usize> {
    let dir = file.parent().context("no folder")?;
    let name = file
        .file_name()
        .context("missing file name")?
        .to_string_lossy()
        .into_owned();
    if copy.is_file() {
        if let Some(n) = fs::read_to_string(count)
            .ok()
            .and_then(|s| s.trim().parse().ok())
        {
            return Ok(n);
        }
    }
    let (bytes, source_name) = source(file)?;
    if source_name != name {
        crate::statefile::write(copy, &bytes)?;
        crate::statefile::write(count, b"0")?;
        return Ok(0);
    }
    if mode == Mode::Lopdf && super::ext(&name) == "pdf" {
        return super::convert::write(dir, &name, &bytes)
            .map_err(|_| anyhow!(words("attach_invalid")));
    }
    let opts = docmill::Options {
        page_markers: true,
        compact_tables: true,
        max_pages: Some(MAX_PAGES),
        max_bytes: Some(MAX),
        cancel,
        progress,
        ..Default::default()
    };
    crate::docmodels::apply();
    let doc = docmill::convert_bytes(&bytes, Path::new(&name), &opts)
        .map_err(|e| anyhow!(reason(&e.into())))?;
    let (md, index) = doc.markdown_with_index();
    crate::statefile::write(copy, md.as_bytes())?;
    crate::statefile::write(count, index.counts.pages.to_string().as_bytes())?;
    Ok(index.counts.pages)
}

/// A conversion's state, as the attachment chip shows it.
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Converting {
        done: usize,
        total: usize,
    },
    /// Converted; `note` says what could not be read (empty: nothing).
    Ready {
        note: String,
    },
    Failed {
        reason: String,
    },
}

struct Job {
    cancel: Arc<AtomicBool>,
    status: Mutex<Status>,
    changed: Condvar,
}

static JOBS: LazyLock<Mutex<HashMap<PathBuf, Arc<Job>>>> = LazyLock::new(Default::default);

fn job(dir: &Path) -> Option<Arc<Job>> {
    JOBS.lock().ok()?.get(dir).cloned()
}

/// Convert a draft's file on a worker thread; `stage` has already returned.
pub(super) fn start(file: PathBuf, mode: Mode) {
    let Some(dir) = file.parent().map(Path::to_path_buf) else {
        return;
    };
    // docmill reports pages through its reading/OCR phase and its layout phase alike, but not
    // before the first page is read, so the chip starts at the page count read from the page tree.
    let total = pages_ahead(&file);
    let job = Arc::new(Job {
        cancel: Arc::new(AtomicBool::new(false)),
        status: Mutex::new(Status::Converting { done: 0, total }),
        changed: Condvar::new(),
    });
    if let Ok(mut jobs) = JOBS.lock() {
        jobs.insert(dir.clone(), job.clone());
    }
    std::thread::spawn(move || {
        // `$PRISM_TEST_PAGE_MS` (tests only): slow each page down, to watch a conversion run.
        let pause = std::env::var("PRISM_TEST_PAGE_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .map(std::time::Duration::from_millis);
        let progress: docmill::Progress = {
            let job = job.clone();
            Arc::new(move |done, total| {
                if let Some(p) = pause {
                    std::thread::sleep(p);
                }
                if let Ok(mut s) = job.status.lock() {
                    if let Status::Converting {
                        done: seen,
                        total: known,
                    } = *s
                    {
                        *s = advance(seen, known, done, total);
                    }
                }
                job.changed.notify_all();
            })
        };
        let cancel = Some(job.cancel.clone());
        let result = match mode {
            Mode::Library => convert_draft(&file, &dir, cancel, progress),
            _ => markdown(&file, mode, cancel, Some(progress)).map(|_| String::new()),
        };
        if let Ok(mut s) = job.status.lock() {
            *s = match result {
                Ok(note) => Status::Ready { note },
                Err(e) => Status::Failed {
                    reason: e.to_string(),
                },
            };
        }
        job.changed.notify_all();
    });
}

/// Fold one docmill report into the chip's count. docmill's `done` never falls but may repeat
/// (reading and layout meet at the half-way point), so the count only rises and never passes the
/// total. The total stays the one read up front unless docmill reports a different, larger one.
fn advance(seen: usize, known: usize, done: usize, total: usize) -> Status {
    let total = if total > 0 { total.max(known) } else { known };
    Status::Converting {
        done: done.max(seen).min(total),
        total,
    }
}

/// A PDF's page count from its page tree alone (0: not a PDF, or not known yet).
fn pages_ahead(file: &Path) -> usize {
    if super::ext(&file.to_string_lossy()) != "pdf" {
        return 0;
    }
    fs::read(file)
        .ok()
        .and_then(|b| lopdf::Document::load_metadata_mem(&b).ok())
        .map_or(0, |m| (m.page_count as usize).min(MAX_PAGES))
}

fn convert_draft(
    file: &Path,
    dir: &Path,
    cancel: Option<Arc<AtomicBool>>,
    progress: docmill::Progress,
) -> Result<String> {
    let (bytes, name) = source(file)?;
    let path = dir.join(FILE);
    let lib = open_or_create(&path).map_err(|e| anyhow!(reason(&e)))?;
    let doc = lib
        .add_bytes(&bytes, &name, &options(cancel, Some(progress)))
        .map_err(|e| anyhow!(reason(&e)))?;
    // Without the models docmill leaves a marker item on each page it found no text on.
    let unread = !crate::docmodels::ocr_ready()
        && lib
            .markdown(doc.id)
            .is_ok_and(|md| md.contains("has no text layer]"));
    Ok(if unread {
        words("attach_ocr_missing")
    } else {
        String::new()
    })
}

/// The state of the draft folder's conversion in this process, if one was started here.
pub(super) fn status(dir: &Path) -> Option<Status> {
    job(dir).and_then(|j| j.status.lock().ok().map(|s| s.clone()))
}

/// Stop the draft folder's conversion, if one runs.
pub(super) fn cancel(dir: &Path) {
    if let Some(j) = job(dir) {
        j.cancel.store(true, Ordering::Release);
    }
}

/// Wait for the draft folder's conversion to end, then forget it.
pub(super) fn finish(dir: &Path) {
    let Some(j) = job(dir) else { return };
    if let Ok(mut s) = j.status.lock() {
        while matches!(*s, Status::Converting { .. }) {
            s = match j.changed.wait(s) {
                Ok(s) => s,
                Err(_) => return,
            };
        }
    }
    if let Ok(mut jobs) = JOBS.lock() {
        jobs.remove(dir);
    }
}

// ---- `prism docs`: what an agent (or a person) reads from a library ----

/// Output of one `prism docs` command is at most this long.
pub const OUTPUT_CAP: usize = 4096;

fn fail(key: &str, vars: &[(&str, &str)]) -> anyhow::Error {
    anyhow!(message(None, key, vars))
}

fn lib_error(e: docmill_library::Error) -> anyhow::Error {
    match e {
        docmill_library::Error::NotFound(id) => fail("docs_no_doc", &[("doc", &id.to_string())]),
        docmill_library::Error::Range => fail("docs_range", &[]),
        e => anyhow!(e),
    }
}

/// The library for `prism docs`: `--library`, else the `library.docs` of the chat folder the
/// command runs in.
pub fn locate(given: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = given {
        anyhow::ensure!(p.is_file(), fail("docs_no_library", &[]));
        return Ok(p.to_path_buf());
    }
    let cwd = std::env::current_dir()?;
    cwd.ancestors()
        .take_while(|d| d.file_name().is_some_and(|n| n != ".prism"))
        .map(|d| d.join(FILE))
        .find(|p| p.is_file())
        .ok_or_else(|| fail("docs_no_library", &[]))
}

fn open(path: &Path) -> Result<Library> {
    Library::open(path).map_err(lib_error)
}

/// A document by its number or its name.
fn resolve(lib: &Library, doc: &str) -> Result<DocumentInfo> {
    if let Ok(id) = doc.parse::<u32>() {
        return lib.info(id).map_err(lib_error);
    }
    lib.list()
        .map_err(lib_error)?
        .into_iter()
        .rev()
        .find(|d| d.name == doc)
        .ok_or_else(|| fail("docs_no_doc", &[("doc", doc)]))
}

fn cap(mut s: String, limit: usize) -> String {
    if s.len() > limit {
        let mut end = limit;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
        s.push('\n');
        s.push_str(&message(None, "docs_cut", &[]));
    }
    s
}

pub fn list(path: &Path) -> Result<String> {
    let lib = open(path)?;
    let mut out = String::new();
    for d in lib.list().map_err(lib_error)? {
        out.push_str(&format!(
            "{}  {}  {}  {} bytes\n",
            d.id,
            d.name,
            crate::text::plural(d.pages, "page", "pages"),
            d.size
        ));
    }
    Ok(cap(out, OUTPUT_CAP))
}

/// Search options from the command line's words.
pub struct Find<'a> {
    pub doc: Option<&'a str>,
    pub pages: Option<&'a str>,
    pub kind: Option<&'a str>,
    pub limit: usize,
}

fn search_options(lib: &Library, f: &Find) -> Result<SearchOptions> {
    let doc = f.doc.map(|d| resolve(lib, d)).transpose()?.map(|d| d.id);
    let pages = match f.pages {
        None => None,
        Some(p) => {
            let (a, b) = p.split_once('-').unwrap_or((p, p));
            let (a, b) = (a.trim().parse(), b.trim().parse());
            match (a, b) {
                (Ok(a), Ok(b)) if a >= 1 && a <= b => Some(a..=b),
                _ => return Err(fail("docs_range", &[])),
            }
        }
    };
    let kind = match f.kind {
        None => None,
        Some("text") => Some(Kind::Text),
        Some("table") => Some(Kind::Table),
        Some("figure") => Some(Kind::Figure),
        Some(_) => return Err(fail("docs_kind", &[])),
    };
    Ok(SearchOptions {
        doc,
        pages,
        kind,
        limit: f.limit.clamp(1, 50),
    })
}

pub fn search(path: &Path, query: &str, f: &Find) -> Result<String> {
    let lib = open(path)?;
    let hits = lib
        .search(query, &search_options(&lib, f)?)
        .map_err(lib_error)?;
    if hits.is_empty() {
        return Ok(message(None, "docs_no_hits", &[]));
    }
    let mut out = String::new();
    for h in hits {
        let item = h.item_id.map(|i| format!("  {i}")).unwrap_or_default();
        let heading = if h.heading_path.is_empty() {
            String::new()
        } else {
            format!("  {}", h.heading_path.join(" > "))
        };
        let snippet: String = h.snippet.split_whitespace().collect::<Vec<_>>().join(" ");
        out.push_str(&format!(
            "p{}  doc {} {}  lines {}-{}{item}{heading}\n  {snippet}\n",
            h.page, h.doc_id, h.name, h.first_line, h.last_line
        ));
    }
    Ok(cap(out, OUTPUT_CAP))
}

/// What `read` selects.
pub enum Part<'a> {
    Page(usize),
    Lines(usize, usize),
    Table(&'a str),
    Figure(&'a str),
}

pub fn read(path: &Path, doc: &str, part: Part, max_bytes: usize) -> Result<String> {
    let lib = open(path)?;
    let d = resolve(&lib, doc)?;
    let selector = match part {
        Part::Page(p) => Read::Page(p),
        Part::Lines(a, b) => Read::Lines(a, b),
        Part::Table(t) => Read::Table(t),
        Part::Figure(f) => Read::Figure(f),
    };
    let p = lib
        .read(d.id, selector, max_bytes.clamp(256, 64 * 1024))
        .map_err(lib_error)?;
    let more = if p.truncated {
        format!("  {}", message(None, "docs_more", &[]))
    } else {
        String::new()
    };
    Ok(format!(
        "p{}  doc {}  lines {}-{}{more}\n{}\n",
        p.page, p.doc_id, p.first_line, p.last_line, p.text
    ))
}

/// The folder name prefix of a raw copy (swept after a day, see `attachments::sweep`).
pub(super) const RAW_PREFIX: &str = "raw-";

/// Write the original to a new read-only file and return its path. The file goes in the
/// project's `.prism/tmp` when the library lives under one (the system temp folder may be RAM).
pub fn raw(path: &Path, doc: &str) -> Result<PathBuf> {
    let lib = open(path)?;
    let d = resolve(&lib, doc)?;
    let scratch = path
        .canonicalize()
        .ok()
        .and_then(|p| {
            p.ancestors()
                .find(|a| a.file_name().is_some_and(|n| n == ".prism"))
                .map(|a| a.join("tmp"))
        })
        .filter(|t| fs::create_dir_all(t).is_ok());
    if let Some(root) = scratch.as_deref().and_then(|t| t.parent()?.parent()) {
        let _ = crate::init::ensure_ignored(&crate::workspace::Workspace::at(root), "tmp/");
    }
    let mut builder = tempfile::Builder::new();
    builder.prefix(RAW_PREFIX);
    let dir = match &scratch {
        Some(t) => builder.tempdir_in(t)?,
        None => builder.tempdir()?,
    }
    .keep();
    let out = dir.join(super::safe_name(&d.name));
    lib.materialize(d.id, &out).map_err(lib_error)?;
    let mut perm = fs::metadata(&out)?.permissions();
    perm.set_readonly(true);
    fs::set_permissions(&out, perm)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_count_only_rises_and_stays_within_the_total() {
        // reading fills 0..total/2, layout the rest; the half-way value repeats once
        let reports = [0, 1, 2, 5, 5, 7, 6, 9, 10, 12];
        let (mut seen, mut known) = (0, 10);
        let mut shown = vec![];
        for done in reports {
            let Status::Converting { done: d, total } = advance(seen, known, done, 10) else {
                unreachable!()
            };
            assert_eq!(total, 10);
            assert!(d >= seen && d <= total);
            (seen, known) = (d, total);
            shown.push(d);
        }
        assert_eq!(shown.last(), Some(&10));
        assert!(shown.iter().any(|&d| d > 0 && d < 10));
    }

    #[test]
    fn a_zero_total_report_keeps_the_known_total() {
        assert_eq!(
            advance(3, 8, 4, 0),
            Status::Converting { done: 4, total: 8 }
        );
    }
}
