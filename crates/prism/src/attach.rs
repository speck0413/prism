//! Files attached to the next message in the terminal (`prism` and `prism chat`): saved and
//! converted into the chat's library the way the desktop and the web app do it
//! (`prism_core::attachments`). A chat on another computer sends the bytes to its host
//! (`Workspace::stage_upload`), which converts them there.

use prism_core::api::Workspace as Api;
use prism_core::attachments::{self, words, Status};
use prism_core::workspace::Workspace;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;

/// Where a draft is saved: this computer's workspace, or a workspace on another computer.
#[derive(Clone)]
pub enum Target {
    Local(Workspace),
    Remote(Arc<dyn Api>),
}

/// A file saved for a message. Dropping it removes the saved copy unless the path was taken
/// with [`Draft::into_path`] (the converter may still be running: never on the screen's thread).
struct Saved {
    path: String,
    size: u64,
    target: Option<Target>,
}

impl Drop for Saved {
    fn drop(&mut self) {
        let Some(target) = self.target.take() else {
            return;
        };
        let path = std::mem::take(&mut self.path);
        std::thread::spawn(move || match target {
            Target::Local(ws) => {
                let _ = attachments::discard(&ws, &path);
            }
            Target::Remote(host) => {
                let _ = host.discard_upload(&path);
            }
        });
    }
}

enum State {
    Saving(Receiver<Result<Saved, String>>),
    Done(Saved),
    Failed(String),
}

/// One attached file on its way into a message.
pub struct Draft {
    source: PathBuf,
    state: State,
}

fn leaf(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// The file's bytes, read at most one byte past the limit.
fn read(path: &Path) -> anyhow::Result<Vec<u8>> {
    let file = std::fs::File::open(path)?;
    anyhow::ensure!(file.metadata()?.is_file(), "invalid file");
    let mut bytes = Vec::new();
    file.take(attachments::MAX as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn save(target: &Target, source: &Path) -> anyhow::Result<Saved> {
    let data = read(source)?;
    let name = leaf(source);
    let path = match target {
        Target::Local(ws) => attachments::stage(ws, &name, &data)?,
        Target::Remote(host) => {
            anyhow::ensure!(!data.is_empty(), words("attach_empty"));
            anyhow::ensure!(data.len() <= attachments::MAX, words("attach_large"));
            host.stage_upload(&name, &data)?
        }
    };
    Ok(Saved {
        path,
        size: data.len() as u64,
        target: Some(target.clone()),
    })
}

impl Draft {
    /// Save `source` on another thread; [`Draft::poll`] picks up the result.
    pub fn start(target: Target, source: PathBuf) -> Draft {
        let (tx, rx) = mpsc::channel();
        let file = source.clone();
        std::thread::spawn(move || {
            let _ = tx.send(save(&target, &file).map_err(|e| attachments::failure(&e)));
        });
        Draft {
            source,
            state: State::Saving(rx),
        }
    }

    pub fn name(&self) -> String {
        leaf(&self.source)
    }

    /// Take in a finished save. Cheap; call it as often as you draw.
    pub fn poll(&mut self) {
        if let State::Saving(rx) = &self.state {
            self.state = match rx.try_recv() {
                Ok(Ok(saved)) => State::Done(saved),
                Ok(Err(e)) => State::Failed(e),
                Err(TryRecvError::Empty) => return,
                Err(_) => State::Failed(words("attach_failed")),
            };
        }
    }

    /// The conversion of a saved draft, while this computer converts it.
    fn conversion(&self) -> Option<Status> {
        match &self.state {
            State::Done(Saved {
                path,
                target: Some(Target::Local(ws)),
                ..
            }) => attachments::status(ws, path),
            _ => None,
        }
    }

    /// Still saving or converting: a message that carries it waits.
    pub fn busy(&mut self) -> bool {
        self.poll();
        matches!(self.state, State::Saving(_))
            || matches!(self.conversion(), Some(Status::Converting { .. }))
    }

    pub fn failed(&mut self) -> bool {
        self.poll();
        matches!(self.state, State::Failed(_))
            || matches!(self.conversion(), Some(Status::Failed { .. }))
    }

    /// The chip's words: the file, then what is happening to it.
    pub fn chip(&mut self, waiting: bool) -> String {
        self.poll();
        let name = self.name();
        let state = match (&self.state, self.conversion()) {
            (State::Saving(_), _) => {
                let mut text = words("attach_saving");
                if waiting {
                    text = format!("{text} · {}", words("attach_sends_when_done"));
                }
                text
            }
            (State::Failed(why), _) => why.clone(),
            (State::Done(_), Some(c @ Status::Converting { .. })) => {
                let mut text = attachments::status_words(&c);
                if waiting {
                    text = format!("{text} · {}", words("attach_sends_when_done"));
                }
                text
            }
            (State::Done(_), Some(c @ Status::Failed { .. })) => attachments::status_words(&c),
            (State::Done(s), c) => {
                let note = match c {
                    Some(c @ Status::Ready { .. }) => attachments::status_words(&c),
                    _ => String::new(),
                };
                let size = size_words(s.size);
                if note.is_empty() {
                    size
                } else {
                    format!("{size} · {note}")
                }
            }
        };
        format!("{name} · {state}")
    }

    /// The saved path, for a message to carry (the saved copy is kept). `None`: it failed.
    pub fn into_path(self) -> Option<String> {
        match self.state {
            State::Done(mut saved) => {
                saved.target = None;
                Some(std::mem::take(&mut saved.path))
            }
            _ => None,
        }
    }

    #[cfg(all(test, unix))]
    pub fn failed_now(&self) -> bool {
        matches!(self.state, State::Failed(_))
    }

    /// Saved (a message may carry it).
    #[cfg(all(test, unix))]
    pub fn path_ready(&self) -> bool {
        matches!(self.state, State::Done(_))
    }

    /// A draft still saving, and the way to finish it with a saved path (or a failure).
    #[cfg(all(test, unix))]
    pub fn held(name: &str) -> (Draft, impl FnOnce(Result<String, String>)) {
        let (tx, rx) = mpsc::channel();
        let draft = Draft {
            source: PathBuf::from(name),
            state: State::Saving(rx),
        };
        (draft, move |r| {
            let _ = tx.send(r.map(|path| Saved {
                path,
                size: 1,
                target: None,
            }));
        })
    }
}

fn size_words(size: u64) -> String {
    if size < 1024 {
        format!("{size} B")
    } else if size < 1_048_576 {
        format!("{} KB", size.div_ceil(1024))
    } else {
        format!("{:.1} MB", size as f64 / 1_048_576.)
    }
}

/// Put the staged `paths` into the chat `chat` of this computer's workspace (its library and its
/// uploads), as the holder does for a message from the web or the desktop. The paths to name in
/// the message.
pub fn claim_all(ws: &Workspace, chat: &str, paths: &[String]) -> anyhow::Result<Vec<String>> {
    paths
        .iter()
        .map(|p| attachments::claim(ws, chat, p))
        .collect()
}

/// A file path pasted into a terminal: quotes, `file://`, `~` and backslash-escaped spaces undone.
/// `None` unless the whole text is one path to a file that exists *and* is written as a path
/// (absolute, `~`, `file://`, `./` or `../`): a pasted word that happens to be a file's name stays
/// text.
pub fn pasted_path(text: &str, base: &Path) -> Option<PathBuf> {
    let bare = text
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .trim_start();
    let drive =
        bare.len() > 2 && bare.as_bytes()[1] == b':' && bare.as_bytes()[0].is_ascii_alphabetic();
    let written_as_path = ["/", "~", "file://", "./", "../", ".\\", "..\\", "\\\\"]
        .iter()
        .any(|p| bare.starts_with(p))
        || drive;
    if !written_as_path {
        return None;
    }
    existing_file(text, base)
}

/// A file named by `text` (after `/attach`, where a plain relative name is fine): see
/// [`pasted_path`] for what is undone. `None` unless it is one existing file.
pub fn existing_file(text: &str, base: &Path) -> Option<PathBuf> {
    let text = text.trim();
    if text.is_empty() || text.contains('\n') {
        return None;
    }
    let path = clean(text, base)?;
    path.is_file().then_some(path)
}

/// The words of a path as a path: see [`pasted_path`] (the file need not exist).
pub fn clean(text: &str, base: &Path) -> Option<PathBuf> {
    let mut t = text.trim();
    for q in ['"', '\''] {
        if let Some(inner) = t.strip_prefix(q).and_then(|r| r.strip_suffix(q)) {
            t = inner;
        }
    }
    let unescaped;
    let t = if let Some(rest) = t.strip_prefix("file://") {
        unescaped = percent_decode(rest);
        unescaped.as_str()
    } else {
        unescaped = t.replace("\\ ", " ");
        unescaped.as_str()
    };
    let path = if let Some(rest) = t.strip_prefix("~/") {
        prism_core::rpc::home_dir()?.join(rest)
    } else if t == "~" {
        prism_core::rpc::home_dir()?
    } else {
        PathBuf::from(t)
    };
    Some(if path.is_absolute() {
        path
    } else {
        base.join(path)
    })
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What can follow what was typed after `/attach `: the entries of the folder that start with the
/// last part (folders end with `/`), and the longest start they share.
pub fn complete(typed: &str, base: &Path) -> (Vec<String>, String) {
    let typed = typed.trim_start();
    let (dir_part, start) = match typed.rfind('/') {
        Some(i) => (&typed[..=i], &typed[i + 1..]),
        None => ("", typed),
    };
    let dir = if dir_part.is_empty() {
        base.to_path_buf()
    } else {
        match clean(dir_part, base) {
            Some(d) => d,
            None => return (Vec::new(), typed.to_string()),
        }
    };
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.starts_with(start) || (name.starts_with('.') && !start.starts_with('.')) {
                return None;
            }
            let dir = e.path().is_dir();
            Some(if dir { format!("{name}/") } else { name })
        })
        .collect();
    names.sort();
    let mut common = names.first().cloned().unwrap_or_default();
    for n in &names {
        let keep = common
            .chars()
            .zip(n.chars())
            .take_while(|(a, b)| a == b)
            .count();
        common = common.chars().take(keep).collect();
    }
    let full = format!("{dir_part}{common}");
    (
        names,
        if common.is_empty() {
            typed.into()
        } else {
            full
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pasted_path_is_cleaned_and_only_a_real_file_counts() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("my report.pdf");
        std::fs::write(&file, b"x").unwrap();
        let base = dir.path();
        let said = file.display().to_string();
        for typed in [
            said.clone(),
            format!("\"{said}\""),
            format!("'{said}'"),
            format!("  {said}\n"),
            said.replace(' ', "\\ "),
            format!("file://{}", said.replace(' ', "%20")),
        ] {
            assert_eq!(pasted_path(&typed, base), Some(file.clone()), "{typed:?}");
        }
        // A bare name is text when pasted, a file after `/attach`.
        assert_eq!(pasted_path("my report.pdf", base), None);
        assert_eq!(existing_file("my report.pdf", base), Some(file.clone()));
        assert_eq!(pasted_path("./my report.pdf", base), Some(file.clone()));
        assert_eq!(pasted_path("missing.pdf", base), None);
        assert_eq!(pasted_path(dir.path().to_str().unwrap(), base), None);
        assert_eq!(pasted_path("two\nlines", base), None);
        assert_eq!(pasted_path("", base), None);
    }

    #[test]
    fn completion_lists_entries_and_extends_to_what_they_share() {
        let dir = tempfile::tempdir().unwrap();
        for n in ["report-a.pdf", "report-b.pdf", "notes.md", ".hidden"] {
            std::fs::write(dir.path().join(n), b"x").unwrap();
        }
        std::fs::create_dir(dir.path().join("reports")).unwrap();
        let (names, full) = complete("rep", dir.path());
        assert_eq!(names, ["report-a.pdf", "report-b.pdf", "reports/"]);
        assert_eq!(full, "report");
        let (names, full) = complete("n", dir.path());
        assert_eq!(
            (names, full),
            (vec!["notes.md".to_string()], "notes.md".into())
        );
        let (names, _) = complete("", dir.path());
        assert!(!names.iter().any(|n| n.starts_with('.')), "{names:?}");
        let typed = format!("{}/rep", dir.path().display());
        assert_eq!(
            complete(&typed, dir.path()).1,
            format!("{}/report", dir.path().display())
        );
    }
}
