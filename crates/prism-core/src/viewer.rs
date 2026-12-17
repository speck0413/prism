//! The in-app viewer for web pages and HTML files (`/open PATH-OR-ADDRESS`, a link in an answer,
//! an `.html` file in Files). The web app shows them over the whole window; the desktop and
//! terminal apps hand them to the system browser. What may be opened is decided here, once:
//! an `http(s)` address, or a file inside the project (never outside it, never a hidden folder
//! other than the chat's uploads).

use anyhow::{anyhow, bail, Result};
use std::path::{Path, PathBuf};

/// What `/open` (or a click) asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// An `http://` or `https://` address, as given.
    Url(String),
    /// A file of the project: its path from the project folder (with `/`) and on disk.
    File { rel: String, abs: PathBuf },
}

/// The largest file the viewer serves.
pub const MAX_FILE: u64 = 50 * 1024 * 1024;

/// Read what a person typed after `/open` (or a link's target) against the project `root`.
pub fn resolve(root: &Path, text: &str) -> Result<Target> {
    let t = text.trim().trim_matches(|c| c == '<' || c == '>');
    if t.is_empty() {
        bail!("Type a web address or a file of this project after /open.");
    }
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        if t.chars().any(char::is_whitespace) {
            bail!("A web address has no spaces.");
        }
        return Ok(Target::Url(t.to_string()));
    }
    if lower.contains("://") || lower.starts_with("javascript:") || lower.starts_with("data:") {
        bail!("Only web pages (http or https) and files of this project can be opened.");
    }
    let t = t.strip_prefix("./").unwrap_or(t);
    let given = Path::new(t);
    let rel = if given.is_absolute() {
        let canon_root = root
            .canonicalize()
            .map_err(|_| anyhow!("The project folder is gone."))?;
        let abs = given
            .canonicalize()
            .map_err(|_| anyhow!("There is no file {t} in this project."))?;
        abs.strip_prefix(&canon_root)
            .map_err(|_| anyhow!("Only files of this project can be opened."))?
            .to_string_lossy()
            .replace('\\', "/")
    } else {
        t.replace('\\', "/")
    };
    let abs =
        confined(root, &rel).ok_or_else(|| anyhow!("There is no file {rel} in this project."))?;
    Ok(Target::File { rel, abs })
}

/// The file `rel` (a `/`-separated path from the project folder) inside `root`, when it exists,
/// is a file, stays inside the project once links are followed, and passes through no hidden
/// folder except `.prism/uploads/` (where a chat's attachments are) and `.prism/converted/` (their
/// text copies).
pub fn confined(root: &Path, rel: &str) -> Option<PathBuf> {
    let rel = rel.trim_start_matches('/');
    let parts: Vec<&str> = rel.split('/').collect();
    // Prism's own files a person may open: uploads, document text and the folder's .gitignore.
    let uploads = rel.starts_with(".prism/uploads/")
        || rel.starts_with(".prism/converted/")
        || rel == ".prism/.gitignore"
        || crate::attachments::stored(rel);
    let bad = parts.iter().enumerate().any(|(i, p)| {
        p.is_empty()
            || *p == ".."
            || *p == "."
            || p.contains('\\')
            || p.contains(':')
            || (p.starts_with('.') && !(uploads && i < 2))
    });
    if bad {
        return None;
    }
    let root = root.canonicalize().ok()?;
    let requested = root.join(rel);
    let abs = requested.canonicalize().ok()?;
    if (uploads || abs.starts_with(root.join(".prism"))) && abs != requested {
        return None;
    }
    (abs.starts_with(&root) && abs.is_file()).then_some(abs)
}

/// Whether a name is a web page the viewer shows.
pub fn is_html(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.ends_with(".html") || n.ends_with(".htm")
}

/// The content type the viewer serves a file with.
pub fn content_type(name: &str) -> &'static str {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "pdf" => "application/pdf",
        "txt" | "md" | "csv" | "log" => "text/plain; charset=utf-8",
        "xml" => "application/xml",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "ogg" | "oga" => "audio/ogg",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        _ if crate::attachments::stored(name)
            && !matches!(ext.as_str(), "docx" | "pptx" | "xlsx") =>
        {
            "text/plain; charset=utf-8"
        }
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("p/docs")).unwrap();
        std::fs::create_dir_all(t.path().join("p/.prism/uploads/2026-12-10")).unwrap();
        std::fs::create_dir_all(t.path().join("p/.git")).unwrap();
        std::fs::write(t.path().join("p/docs/report.html"), "<h1>hi</h1>").unwrap();
        std::fs::write(t.path().join("p/.prism/uploads/2026-12-10/a.html"), "x").unwrap();
        std::fs::write(t.path().join("p/.prism/prism.toml"), "x").unwrap();
        std::fs::write(t.path().join("p/.git/config"), "x").unwrap();
        std::fs::write(t.path().join("p/.env"), "SECRET=1").unwrap();
        std::fs::write(t.path().join("outside.html"), "no").unwrap();
        t
    }

    #[test]
    fn addresses_and_project_files_resolve() {
        let t = project();
        let root = t.path().join("p");
        assert_eq!(
            resolve(&root, " https://example.com/a?b=1 ").unwrap(),
            Target::Url("https://example.com/a?b=1".into())
        );
        match resolve(&root, "docs/report.html").unwrap() {
            Target::File { rel, abs } => {
                assert_eq!(rel, "docs/report.html");
                assert!(abs.ends_with("docs/report.html"));
            }
            other => panic!("{other:?}"),
        }
        let abs = root.join("docs/report.html");
        assert!(matches!(
            resolve(&root, abs.to_str().unwrap()).unwrap(),
            Target::File { .. }
        ));
        assert!(resolve(&root, "javascript:alert(1)").is_err());
        assert!(resolve(&root, "file:///etc/passwd").is_err());
        assert!(resolve(&root, "").is_err());
        assert!(resolve(&root, "missing.html").is_err());
        let out = t.path().join("outside.html");
        assert!(resolve(&root, out.to_str().unwrap()).is_err());
    }

    #[test]
    fn nothing_outside_the_project_or_in_hidden_folders_is_served() {
        let t = project();
        let root = t.path().join("p");
        assert!(confined(&root, "docs/report.html").is_some());
        assert!(confined(&root, ".prism/uploads/2026-12-10/a.html").is_some());
        for bad in [
            "../outside.html",
            "docs/../../outside.html",
            ".env",
            ".git/config",
            ".prism/prism.toml",
            ".prism/uploads/../prism.toml",
            "docs",
            "docs//report.html",
            "/etc/passwd",
        ] {
            assert!(confined(&root, bad).is_none(), "{bad}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(t.path().join("outside.html"), root.join("docs/link.html"))
                .unwrap();
            assert!(confined(&root, "docs/link.html").is_none());
        }
    }

    #[test]
    fn types_follow_the_extension() {
        assert!(is_html("A.HTM") && is_html("x.html") && !is_html("x.md"));
        assert_eq!(content_type("a.css"), "text/css; charset=utf-8");
        assert_eq!(content_type("noext"), "application/octet-stream");
        for (name, want) in [
            ("a.m4a", "audio/mp4"),
            ("a.ogg", "audio/ogg"),
            ("a.mp3", "audio/mpeg"),
            ("a.wav", "audio/wav"),
            ("a.mp4", "video/mp4"),
            ("a.webm", "video/webm"),
            ("a.mov", "video/quicktime"),
            ("a.avif", "image/avif"),
            ("a.pdf", "application/pdf"),
            (
                "a.pptx",
                "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            ),
            (
                "a.docx",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            ),
            (
                "a.xlsx",
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            ),
        ] {
            assert_eq!(content_type(name), want, "{name}");
        }
    }

    #[test]
    fn converted_text_is_served_but_nothing_else_hidden() {
        let t = project();
        let root = t.path().join("p");
        std::fs::create_dir_all(root.join(".prism/converted/files")).unwrap();
        std::fs::write(root.join(".prism/converted/files/a.pdf.md"), "x").unwrap();
        assert!(confined(&root, ".prism/converted/files/a.pdf.md").is_some());
        assert!(confined(&root, ".prism/converted/../prism.toml").is_none());
    }
}
