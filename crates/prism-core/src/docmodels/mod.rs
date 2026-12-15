//! The models docmill uses to read documents: text detection and recognition (OCR) for scanned
//! pages, the layout model, and the table structure model. Each role has a pinned default
//! (source, revision, size, SHA-256) and may be replaced by the person's own file or Hugging Face
//! model, kept in `[documents]` of the user settings file.
//!
//! A role's file is found, in order: the person's custom choice, the folder bundled beside the
//! executable (the offline installers), the per-user model cache (downloads). Nothing is ever
//! downloaded without the person asking: a missing default is offered for download in Settings ›
//! Document models, verified against its SHA-256, and resumed if a download was interrupted. A
//! custom model is used as given, with no checksum.

#[cfg(feature = "web")]
pub mod fetch;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// A model role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    OcrDetection,
    OcrRecognition,
    Layout,
    Table,
}

impl Role {
    pub const ALL: [Role; 4] = [
        Role::OcrDetection,
        Role::OcrRecognition,
        Role::Layout,
        Role::Table,
    ];

    /// The key in `[documents]` and in requests.
    pub fn key(self) -> &'static str {
        match self {
            Role::OcrDetection => "ocr_detection",
            Role::OcrRecognition => "ocr_recognition",
            Role::Layout => "layout",
            Role::Table => "table",
        }
    }

    pub fn parse(key: &str) -> Option<Role> {
        Role::ALL.into_iter().find(|r| r.key() == key)
    }

    /// The name people see.
    pub fn name(self) -> &'static str {
        match self {
            Role::OcrDetection => "Text detection (OCR)",
            Role::OcrRecognition => "Text recognition (OCR)",
            Role::Layout => "Page layout",
            Role::Table => "Table structure",
        }
    }

    /// What the role does, in one line.
    pub fn purpose(self) -> &'static str {
        match self {
            Role::OcrDetection => "Finds the lines of text on scanned pages.",
            Role::OcrRecognition => "Reads the text of those lines.",
            Role::Layout => "Finds headings, figures, tables and captions on PDF pages.",
            Role::Table => "Reads the rows and columns of tables in PDFs.",
        }
    }

    /// The file's place in a model folder (docmill's `$DOCMILL_MODELS` layout).
    pub fn rel(self) -> &'static str {
        match self {
            Role::OcrDetection => "ppocr/PP-OCRv6_det_small.onnx",
            Role::OcrRecognition => "ppocr/PP-OCRv6_rec_small.onnx",
            Role::Layout => "heron/model.safetensors",
            Role::Table => "tableformer/fast/tableformer_fast.safetensors",
        }
    }

    /// The role's file under a models folder, with the system's own separators.
    pub fn file_in(self, root: &Path) -> PathBuf {
        self.rel()
            .split('/')
            .fold(root.to_path_buf(), |p, part| p.join(part))
    }

    /// Whether this build of docmill can use the role at all.
    pub fn usable(self) -> bool {
        matches!(self, Role::OcrDetection | Role::OcrRecognition) || docmill::LEARNED_LAYOUT
    }
}

/// Where a default model comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hub {
    HuggingFace,
    /// RapidOCR publishes its ONNX conversion of PP-OCRv6 (with the alphabet in the model's
    /// metadata, which docmill reads) on ModelScope only.
    ModelScope,
}

impl Hub {
    pub fn name(self) -> &'static str {
        match self {
            Hub::HuggingFace => "Hugging Face",
            Hub::ModelScope => "ModelScope",
        }
    }

    /// The server: the public one, or `$HF_ENDPOINT` / `$PRISM_MODELSCOPE_ENDPOINT` (a mirror,
    /// or a test's fake server).
    pub fn endpoint(self) -> String {
        let (var, public) = match self {
            Hub::HuggingFace => ("HF_ENDPOINT", "https://huggingface.co"),
            Hub::ModelScope => (
                "PRISM_MODELSCOPE_ENDPOINT",
                "https://www.modelscope.cn/models",
            ),
        };
        std::env::var(var)
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| public.to_string())
            .trim_end_matches('/')
            .to_string()
    }
}

/// A role's default model, pinned.
#[derive(Debug, Clone, Copy)]
pub struct Pinned {
    pub role: Role,
    pub hub: Hub,
    pub repo: &'static str,
    /// A commit (Hugging Face) or release tag (ModelScope).
    pub revision: &'static str,
    pub file: &'static str,
    pub size: u64,
    pub sha256: &'static str,
    pub license: &'static str,
}

impl Pinned {
    pub fn url(&self) -> String {
        format!(
            "{}/{}/resolve/{}/{}",
            self.hub.endpoint(),
            self.repo,
            self.revision,
            self.file
        )
    }

    /// `docling-project/docling-layout-heron (Hugging Face)`.
    pub fn describe(&self) -> String {
        format!("{} ({})", self.repo, self.hub.name())
    }
}

/// The defaults. `packaging/models.sh` pins the same files; a test checks they agree.
pub const DEFAULTS: [Pinned; 4] = [
    Pinned {
        role: Role::OcrDetection,
        hub: Hub::ModelScope,
        repo: "RapidAI/RapidOCR",
        revision: "v3.10.0",
        file: "onnx/PP-OCRv6/det/PP-OCRv6_det_small.onnx",
        size: 9_929_594,
        sha256: "090f04abcd9d9a7498bc4ebf677e4cb9bdce1fe4197ddb7e529f1ef44e1ff94f",
        license: "Apache-2.0",
    },
    Pinned {
        role: Role::OcrRecognition,
        hub: Hub::ModelScope,
        repo: "RapidAI/RapidOCR",
        revision: "v3.10.0",
        file: "onnx/PP-OCRv6/rec/PP-OCRv6_rec_small.onnx",
        size: 21_234_383,
        sha256: "6f327246b50388f3c176ae304bd95767ea6dc0c9ae92153ef8cbe210b3c14884",
        license: "Apache-2.0",
    },
    Pinned {
        role: Role::Layout,
        hub: Hub::HuggingFace,
        repo: "docling-project/docling-layout-heron",
        revision: "8f39ad3c0b4c58e9c2d2c84a38465abf757272d8",
        file: "model.safetensors",
        size: 171_658_996,
        sha256: "00333a43451945aaf89db8ca9c0a17e75d1537c17db60fdb91aa95f4c7929e0c",
        license: "Apache-2.0",
    },
    Pinned {
        role: Role::Table,
        hub: Hub::HuggingFace,
        repo: "docling-project/docling-models",
        revision: "2199320848bb9a8a519d22e4b528185a4f9a6f64",
        file: "model_artifacts/tableformer/fast/tableformer_fast.safetensors",
        size: 145_453_276,
        sha256: "3119563aab5a7c96fda4d621119b63fd8806272b86c30936d15507616422f718",
        license: "CDLA-Permissive-2.0",
    },
];

pub fn pinned(role: Role) -> &'static Pinned {
    DEFAULTS
        .iter()
        .find(|p| p.role == role)
        .expect("every role has a default")
}

// ------------------------------------------------------------------ custom choices

/// The person's own model for a role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Custom {
    /// A file on this computer.
    File(PathBuf),
    /// A file of a Hugging Face model: `hf:owner/name[@revision]/path/in/repo`.
    Hf {
        repo: String,
        revision: String,
        file: String,
    },
}

impl Custom {
    /// Read a choice: `hf:owner/name[@revision]/file`, a `https://huggingface.co/owner/name/
    /// resolve|blob/revision/file` address, or a file path.
    pub fn parse(text: &str) -> Result<Custom> {
        let t = text.trim();
        if t.is_empty() {
            bail!("Type a file path or a Hugging Face model.");
        }
        let web = t
            .strip_prefix("https://huggingface.co/")
            .or_else(|| t.strip_prefix("http://huggingface.co/"));
        if let Some(rest) = web {
            let parts: Vec<&str> = rest.split('/').collect();
            if parts.len() >= 5 && matches!(parts[2], "resolve" | "blob") {
                return Self::hf(
                    &format!("{}/{}", parts[0], parts[1]),
                    parts[3],
                    &parts[4..].join("/"),
                );
            }
            bail!("That Hugging Face address names no file. Copy the address of the file itself.");
        }
        if let Some(rest) = t.strip_prefix("hf:") {
            let mut parts = rest.splitn(3, '/');
            let (owner, name, file) = (
                parts.next().unwrap_or(""),
                parts.next().unwrap_or(""),
                parts.next().unwrap_or(""),
            );
            let (name, revision) = name.split_once('@').unwrap_or((name, "main"));
            return Self::hf(&format!("{owner}/{name}"), revision, file);
        }
        Ok(Custom::File(PathBuf::from(t)))
    }

    fn hf(repo: &str, revision: &str, file: &str) -> Result<Custom> {
        let ok = |s: &str| {
            !s.is_empty()
                && s != "."
                && s != ".."
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        };
        let (owner, name) = repo.split_once('/').unwrap_or(("", ""));
        if !(ok(owner) && ok(name)) {
            bail!("A Hugging Face model is written hf:owner/name/file, for example hf:docling-project/docling-layout-heron/model.safetensors.");
        }
        if !ok(revision) {
            bail!("{revision:?} is not a revision.");
        }
        if file.is_empty() || !file.split('/').all(ok) {
            bail!("Name the model file after the model, for example hf:{repo}/model.safetensors.");
        }
        Ok(Custom::Hf {
            repo: repo.to_string(),
            revision: revision.to_string(),
            file: file.to_string(),
        })
    }

    /// The text kept in the settings file.
    pub fn text(&self) -> String {
        match self {
            Custom::File(p) => p.display().to_string(),
            Custom::Hf {
                repo,
                revision,
                file,
            } => {
                if revision == "main" {
                    format!("hf:{repo}/{file}")
                } else {
                    format!("hf:{repo}@{revision}/{file}")
                }
            }
        }
    }

    /// Where a Hugging Face choice is kept once downloaded.
    fn cached(&self, cache: &Path) -> Option<PathBuf> {
        match self {
            Custom::File(_) => None,
            Custom::Hf {
                repo,
                revision,
                file,
            } => Some(cache.join("custom").join(repo).join(revision).join(file)),
        }
    }

    fn url(&self) -> Option<String> {
        match self {
            Custom::File(_) => None,
            Custom::Hf {
                repo,
                revision,
                file,
            } => Some(format!(
                "{}/{repo}/resolve/{revision}/{file}",
                Hub::HuggingFace.endpoint()
            )),
        }
    }
}

/// The person's choices, from `[documents]` in the user settings file: role key → text.
pub fn customs() -> Vec<(Role, Custom)> {
    let text = crate::userprefs::read_user().unwrap_or_default();
    customs_in(&text)
}

fn customs_in(text: &str) -> Vec<(Role, Custom)> {
    let Ok(v) = text.parse::<toml::Table>() else {
        return Vec::new();
    };
    let Some(t) = v.get("documents").and_then(|d| d.as_table()) else {
        return Vec::new();
    };
    Role::ALL
        .into_iter()
        .filter_map(|r| {
            let s = t.get(r.key())?.as_str()?;
            Some((r, Custom::parse(s).ok()?))
        })
        .collect()
}

/// Choose a custom model for a role (empty text: back to the default). Saved in the user's own
/// settings. The answer is a sentence for the person.
pub fn set_custom(role: Role, text: &str) -> Result<String> {
    let custom = if text.trim().is_empty() {
        None
    } else {
        Some(Custom::parse(text)?)
    };
    let edit = crate::userprefs::UserEdit::begin()?;
    let mut doc = edit
        .before
        .parse::<toml_edit::DocumentMut>()
        .context("your settings file could not be read")?;
    match &custom {
        Some(c) => {
            if !doc.contains_table("documents") {
                doc["documents"] = toml_edit::Item::Table(toml_edit::Table::new());
            }
            doc["documents"][role.key()] = toml_edit::value(c.text());
        }
        None => {
            if let Some(t) = doc.get_mut("documents").and_then(|t| t.as_table_mut()) {
                t.remove(role.key());
            }
        }
    }
    edit.commit(&doc.to_string())?;
    Ok(match custom {
        None => format!("{} uses the default model again.", role.name()),
        Some(Custom::File(p)) if !p.is_file() => format!(
            "Saved, but {} is not a file here. Until it is, {} uses the default.",
            p.display(),
            role.name()
        ),
        Some(Custom::File(_)) => format!(
            "{} now uses your file, as given (no checksum).",
            role.name()
        ),
        Some(Custom::Hf { .. }) => {
            "Saved. Download it to use it; it is used as given (no checksum).".to_string()
        }
    })
}

// ------------------------------------------------------------------ finding the files

/// Where model folders are on this computer.
#[derive(Debug, Clone)]
pub struct Places {
    /// Folders shipped with Prism (offline installers), first match wins.
    pub bundled: Vec<PathBuf>,
    /// The per-user cache that downloads go to.
    pub cache: PathBuf,
}

impl Places {
    /// The real places: `$DOCMILL_MODELS`, `models/` beside the executable (or
    /// `../share/prism/models/` for a system package), the old `ppocr/` folders there for the OCR
    /// models, and `<cache>/prism/models`.
    pub fn here() -> Places {
        // `$DOCMILL_MODELS` (a folder in docmill's layout) is looked in first.
        let mut bundled: Vec<PathBuf> = std::env::var_os("DOCMILL_MODELS")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .into_iter()
            .collect();
        if let Some(dir) = std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(Path::to_path_buf))
        {
            for root in [dir.clone(), dir.join("../share/prism")] {
                bundled.push(root.join("models"));
                // Releases before the model downloads put the OCR models in ppocr/ here.
                bundled.push(root);
            }
        }
        Places {
            bundled,
            cache: cache_dir(),
        }
    }
}

/// The per-user model cache: `$PRISM_MODELS_CACHE`, else `<user cache>/prism/models`
/// (`$XDG_CACHE_HOME`, `%LOCALAPPDATA%` or `~/.cache`).
pub fn cache_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("PRISM_MODELS_CACHE").filter(|v| !v.is_empty()) {
        return PathBuf::from(d);
    }
    let local = cfg!(windows)
        .then(|| std::env::var_os("LOCALAPPDATA"))
        .flatten()
        .filter(|v| !v.is_empty() && std::env::var_os("XDG_CACHE_HOME").is_none());
    match local {
        Some(d) => PathBuf::from(d).join("prism").join("models"),
        None => crate::catalogue::cache_dir().join("models"),
    }
}

/// Where a role's file comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Custom,
    Bundled,
    Downloaded,
    Missing,
}

/// A role's file as found.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub from: Origin,
    pub path: Option<PathBuf>,
}

/// A default file in `root` counts when it has the pinned size (a cheap check at every
/// conversion; the SHA-256 is checked when it is downloaded and when a package is built).
fn default_in(root: &Path, role: Role) -> Option<PathBuf> {
    let p = role.file_in(root);
    let size = std::fs::metadata(&p).ok().filter(|m| m.is_file())?.len();
    (size == pinned(role).size).then_some(p)
}

/// Find a role's file: the custom choice, else the bundled folder, else the cache.
pub fn find(places: &Places, custom: Option<&Custom>, role: Role) -> Found {
    let hit = |from, path| Found {
        from,
        path: Some(path),
    };
    match custom {
        Some(Custom::File(p)) if p.is_file() => return hit(Origin::Custom, p.clone()),
        Some(c @ Custom::Hf { .. }) => {
            if let Some(p) = c.cached(&places.cache).filter(|p| p.is_file()) {
                return hit(Origin::Custom, p);
            }
        }
        _ => {}
    }
    if let Some(p) = places.bundled.iter().find_map(|r| default_in(r, role)) {
        return hit(Origin::Bundled, p);
    }
    if let Some(p) = default_in(&places.cache, role) {
        return hit(Origin::Downloaded, p);
    }
    Found {
        from: Origin::Missing,
        path: None,
    }
}

/// The file every role uses now, given the person's choices.
pub fn resolve(places: &Places, customs: &[(Role, Custom)]) -> Vec<(Role, Found)> {
    Role::ALL
        .into_iter()
        .map(|r| {
            let c = customs.iter().find(|(cr, _)| *cr == r).map(|(_, c)| c);
            (r, find(places, c, r))
        })
        .collect()
}

/// Tell docmill which files to use. Cheap (a few file lookups); called before each conversion
/// so a download or a changed choice counts at once, in any process.
pub fn apply() {
    let found = resolve(&Places::here(), &customs());
    let path = |role| {
        found
            .iter()
            .find(|(r, _)| *r == role)
            .and_then(|(_, f)| f.path.clone())
    };
    docmill::set_model_paths(docmill::ModelPaths {
        ocr_detection: path(Role::OcrDetection),
        ocr_recognition: path(Role::OcrRecognition),
        layout: path(Role::Layout),
        table: path(Role::Table),
    });
}

/// Whether OCR can run with the files found now.
pub fn ocr_ready() -> bool {
    let found = resolve(&Places::here(), &customs());
    found
        .iter()
        .filter(|(r, _)| matches!(r, Role::OcrDetection | Role::OcrRecognition))
        .all(|(_, f)| f.path.is_some())
}

// ------------------------------------------------------------------ status for Settings

/// One role as Settings shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoleStatus {
    pub role: Role,
    pub name: String,
    pub purpose: String,
    /// The default model, e.g. `docling-project/docling-layout-heron (Hugging Face)`.
    pub default: String,
    /// The person's own choice as written, if any.
    #[serde(default)]
    pub custom: Option<String>,
    pub from: Origin,
    #[serde(default)]
    pub path: Option<String>,
    /// Bytes on disk when present, else the download's size (0: not known).
    pub size: u64,
    /// The default (or a custom Hugging Face file) can be downloaded.
    pub downloadable: bool,
    /// A sentence about anything to know: a custom choice has no checksum, a custom file is
    /// missing, this build cannot use the role.
    #[serde(default)]
    pub note: Option<String>,
}

/// A download in progress, or how the last one ended.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Download {
    pub running: bool,
    #[serde(default)]
    pub role: Option<Role>,
    pub done: u64,
    pub total: u64,
    /// How the last download ended when it failed (offline, a wrong checksum).
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub roles: Vec<RoleStatus>,
    /// Total bytes the missing defaults would download.
    pub missing_bytes: u64,
    pub cache: String,
    pub download: Download,
}

pub fn status() -> Status {
    status_in(&Places::here(), &customs())
}

pub fn status_in(places: &Places, customs: &[(Role, Custom)]) -> Status {
    let mut missing_bytes = 0;
    let roles = resolve(places, customs)
        .into_iter()
        .map(|(role, found)| {
            let custom = customs.iter().find(|(r, _)| *r == role).map(|(_, c)| c);
            let pin = pinned(role);
            let on_disk = found
                .path
                .as_ref()
                .and_then(|p| std::fs::metadata(p).ok())
                .map(|m| m.len());
            let custom_hf_missing =
                matches!(custom, Some(Custom::Hf { .. })) && found.from != Origin::Custom;
            let default_missing = found.from == Origin::Missing;
            if role.usable() && default_missing && !custom_hf_missing {
                missing_bytes += pin.size;
            }
            let note = if !role.usable() {
                Some("This build of Prism cannot use this model.".to_string())
            } else {
                match (custom, found.from) {
                    (Some(Custom::File(p)), f) if f != Origin::Custom => Some(format!(
                        "Your file {} is missing, so the default is used.",
                        p.display()
                    )),
                    (Some(Custom::Hf { .. }), f) if f != Origin::Custom => Some(
                        "Your Hugging Face model is not downloaded yet, so the default is used."
                            .to_string(),
                    ),
                    (Some(_), Origin::Custom) => {
                        Some("Your own model, used as given (no checksum).".to_string())
                    }
                    _ => None,
                }
            };
            RoleStatus {
                role,
                name: role.name().to_string(),
                purpose: role.purpose().to_string(),
                default: pin.describe(),
                custom: custom.map(Custom::text),
                from: found.from,
                path: found.path.as_ref().map(|p| p.display().to_string()),
                size: on_disk.unwrap_or(if custom_hf_missing { 0 } else { pin.size }),
                downloadable: role.usable() && (default_missing || custom_hf_missing),
                note,
            }
        })
        .collect();
    Status {
        roles,
        missing_bytes,
        cache: places.cache.display().to_string(),
        download: DOWNLOAD.lock().map(|d| d.clone()).unwrap_or_default(),
    }
}

// ------------------------------------------------------------------ downloads

static DOWNLOAD: Mutex<Download> = Mutex::new(Download {
    running: false,
    role: None,
    done: 0,
    total: 0,
    error: None,
});
static CANCEL: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

/// What to fetch for a role: the URL, the cache file, and the pinned hash (none for a custom
/// model).
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub role: Role,
    pub url: String,
    pub dest: PathBuf,
    pub sha256: Option<String>,
}

/// The downloads `roles` need now (all roles when empty): a missing default, or a custom Hugging
/// Face file not yet downloaded.
pub fn plan(places: &Places, customs: &[(Role, Custom)], roles: &[Role]) -> Vec<Plan> {
    resolve(places, customs)
        .into_iter()
        .filter(|(r, _)| (roles.is_empty() || roles.contains(r)) && r.usable())
        .filter_map(|(role, found)| {
            let custom = customs.iter().find(|(r, _)| *r == role).map(|(_, c)| c);
            match custom {
                Some(c @ Custom::Hf { .. }) if found.from != Origin::Custom => Some(Plan {
                    role,
                    url: c.url()?,
                    dest: c.cached(&places.cache)?,
                    sha256: None,
                }),
                _ if found.from == Origin::Missing => {
                    let pin = pinned(role);
                    Some(Plan {
                        role,
                        url: pin.url(),
                        dest: role.file_in(&places.cache),
                        sha256: Some(pin.sha256.to_string()),
                    })
                }
                _ => None,
            }
        })
        .collect()
}

/// SHA-256 of a file, as lowercase hex.
pub fn sha256_file(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Fetch one planned file: into `<dest>.part` (resumed if there is one), checked against its
/// SHA-256 when it has one, then moved into place.
#[cfg(feature = "web")]
pub fn fetch_one(
    plan: &Plan,
    progress: &dyn Fn(u64, u64),
    cancel: &Arc<AtomicBool>,
) -> Result<(), fetch::FetchError> {
    let dir = plan
        .dest
        .parent()
        .ok_or_else(|| anyhow::anyhow!("no folder for {}", plan.dest.display()))?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let part = plan.dest.with_extension(format!(
        "{}.part",
        plan.dest
            .extension()
            .map(|e| e.to_string_lossy().into_owned())
            .unwrap_or_default()
    ));
    fetch::to_part(&plan.url, &part, progress, cancel)?;
    if let Some(want) = &plan.sha256 {
        let got = sha256_file(&part)?;
        if &got != want {
            let _ = std::fs::remove_file(&part);
            return Err(anyhow::anyhow!(
                "The downloaded {} did not match its checksum, so it was deleted. Try again; \
                 if it fails again, the file on the server has changed.",
                plan.role.name()
            )
            .into());
        }
    }
    std::fs::rename(&part, &plan.dest)
        .with_context(|| format!("moving the download to {}", plan.dest.display()))?;
    Ok(())
}

/// Download what `roles` need (all when empty) in the background; `status().download` follows
/// it. Starts nothing if a download already runs. The answer says what was started.
#[cfg(feature = "web")]
pub fn start_download(roles: &[Role]) -> Result<String> {
    let plans = plan(&Places::here(), &customs(), roles);
    if plans.is_empty() {
        return Ok("Nothing to download: the models are here.".to_string());
    }
    {
        let mut d = DOWNLOAD
            .lock()
            .map_err(|_| anyhow::anyhow!("download state"))?;
        if d.running {
            return Ok("A download is already running.".to_string());
        }
        *d = Download {
            running: true,
            role: Some(plans[0].role),
            done: 0,
            total: plans.iter().map(expected).sum(),
            error: None,
        };
    }
    let cancel = Arc::new(AtomicBool::new(false));
    if let Ok(mut c) = CANCEL.lock() {
        *c = Some(cancel.clone());
    }
    let n = plans.len();
    std::thread::spawn(move || {
        let mut before = 0u64;
        let mut error = None;
        for p in &plans {
            if let Ok(mut d) = DOWNLOAD.lock() {
                d.role = Some(p.role);
            }
            let base = before;
            let progress = |done: u64, _total: u64| {
                if let Ok(mut d) = DOWNLOAD.lock() {
                    d.done = base + done;
                    d.total = d.total.max(d.done);
                }
            };
            match fetch_one(p, &progress, &cancel) {
                Ok(()) => before += std::fs::metadata(&p.dest).map_or(0, |m| m.len()),
                Err(e) => {
                    error = Some(e.to_string());
                    break;
                }
            }
        }
        if let Ok(mut d) = DOWNLOAD.lock() {
            d.running = false;
            d.role = None;
            d.error = error;
        }
        apply();
    });
    Ok(if n == 1 {
        "Downloading 1 model.".to_string()
    } else {
        format!("Downloading {n} models.")
    })
}

/// The size a plan downloads (0 when not known: a custom model).
#[cfg(feature = "web")]
fn expected(p: &Plan) -> u64 {
    match p.sha256 {
        Some(_) => pinned(p.role).size,
        None => 0,
    }
}

/// Stop a running download; what is already here stays for the next try.
pub fn stop_download() {
    if let Some(c) = CANCEL.lock().ok().and_then(|c| c.clone()) {
        c.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests;
