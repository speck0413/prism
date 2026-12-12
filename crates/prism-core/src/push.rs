//! Web push: a notification on the phone (iOS 16.4+ Home Screen app, Android, desktop browsers)
//! when Prism needs the person, a run or build finishes, or something fails.
//!
//! Standard Web Push, no async runtime and no new crypto: ring does the work.
//! * VAPID (RFC 8292): one P-256 key pair per user, kept in the user settings folder
//!   (`<prefs>/push/vapid.json`, 0600), never in a project. Each request carries a short-lived
//!   ES256 JWT for the push service's origin.
//! * Message encryption (RFC 8291, `aes128gcm` of RFC 8188): a fresh ECDH key per message, so
//!   the push service (Apple, Google, Mozilla) only ever sees ciphertext.
//! * Subscriptions (`<prefs>/push/subscriptions.json`, 0600): one per browser that turned
//!   notifications on, tied to its paired-browser id when the recipe pairs, so removing that
//!   browser in Settings ends its notifications too.
//! * `[notify]` in the user settings file: a switch per kind (needs you, finished, failed). The
//!   table is the user's own: a project cannot set it.
//!
//! Sending is a plain HTTPS POST (rustls, the Mozilla roots) to the browser's push service, and
//! only to the known push services: a page cannot make this computer post anywhere else. A test
//! (`PRISM_PUSH_LOOPBACK=1`) may also post plain HTTP to this computer.

use crate::secure::{hex, locked, random, read_state, write_private};
use crate::workspace::Workspace;
use anyhow::{anyhow, bail, Context as _, Result};
use ring::rand::SystemRandom;
use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use ring::{aead, agreement, hkdf};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// The record size of the one record a message is (RFC 8188); a payload must fit in it.
const RECORD: usize = 4096;
/// The biggest payload: one record less the delimiter and the GCM tag.
pub const MAX_PAYLOAD: usize = RECORD - 1 - 16;
/// How long a push service keeps a message for a phone that is off.
const TTL_SECS: u64 = 24 * 3600;
/// The most browsers kept; a new one beyond it replaces the oldest.
const MAX_SUBSCRIPTIONS: usize = 20;
/// A VAPID token is good for this long (RFC 8292 allows up to 24 hours).
const JWT_SECS: u64 = 12 * 3600;
const CONNECT: Duration = Duration::from_secs(8);
const IO: Duration = Duration::from_secs(15);
/// The push services a subscription may point at (host suffixes).
const PUSH_HOSTS: [&str; 4] = [
    "push.apple.com",
    "fcm.googleapis.com",
    "push.services.mozilla.com",
    "notify.windows.com",
];
/// The VAPID contact when `[notify] contact` is empty. Push services want a `mailto:` or an
/// `https:` address; this one names nobody.
const DEFAULT_CONTACT: &str = "mailto:prism-push@users.noreply.github.com";

// ------------------------------------------------------------------ settings

/// What a notification is about; each has its own switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A question, an approval, a run or card that stopped for the person.
    NeedsYou,
    /// A run or build finished, a chat answered while nobody watched.
    Finished,
    Failed,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::NeedsYou, Kind::Finished, Kind::Failed];

    pub fn word(self) -> &'static str {
        match self {
            Kind::NeedsYou => "needs_you",
            Kind::Finished => "finished",
            Kind::Failed => "failed",
        }
    }

    /// The switch's label in Settings.
    pub fn label(self) -> &'static str {
        match self {
            Kind::NeedsYou => "Needs you",
            Kind::Finished => "Finished",
            Kind::Failed => "Failed",
        }
    }

    /// The line under the switch.
    pub fn about(self) -> &'static str {
        match self {
            Kind::NeedsYou => "A question, an approval, or a run or card that stopped for you.",
            Kind::Finished => "A run or build is done, or a chat answered while you were away.",
            Kind::Failed => "A run, build or chat failed.",
        }
    }
}

/// `[notify]` in the user settings file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub needs_you: bool,
    pub finished: bool,
    pub failed: bool,
    /// The VAPID `sub` claim (`mailto:` or `https:`); empty: a neutral one.
    pub contact: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            needs_you: true,
            finished: true,
            failed: true,
            contact: String::new(),
        }
    }
}

impl Settings {
    pub fn on(&self, kind: Kind) -> bool {
        match kind {
            Kind::NeedsYou => self.needs_you,
            Kind::Finished => self.finished,
            Kind::Failed => self.failed,
        }
    }

    /// The `[notify]` table of a settings file's text (absent: the defaults).
    pub fn from_toml(text: &str) -> Result<Self> {
        let v: toml::Value = text
            .parse()
            .context("the user settings file is not valid")?;
        match v.get("notify") {
            Some(t) => t
                .clone()
                .try_into()
                .map_err(|e| anyhow!("[notify] in the user settings file: {e}")),
            None => Ok(Self::default()),
        }
    }
}

/// The notification settings from the user settings file (the defaults when it cannot be read).
pub fn settings() -> Settings {
    std::fs::read_to_string(crate::userprefs::user_file())
        .ok()
        .and_then(|t| Settings::from_toml(&t).ok())
        .unwrap_or_default()
}

/// Turn one kind on or off in the user settings file; a short sentence for the person.
pub fn set(kind: &str, on: bool) -> Result<String> {
    let k = Kind::ALL
        .into_iter()
        .find(|k| k.word() == kind)
        .ok_or_else(|| anyhow!("{kind:?} is not needs_you, finished or failed"))?;
    let path = crate::userprefs::user_file();
    let before = std::fs::read_to_string(&path).unwrap_or_default();
    let after = crate::edit::with_value(&before, "notify", k.word(), &on.to_string());
    Settings::from_toml(&after)?;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
    }
    std::fs::write(&path, after).with_context(|| format!("writing {}", path.display()))?;
    Ok(format!(
        "{} notifications are {}.",
        k.label(),
        if on { "on" } else { "off" }
    ))
}

// ------------------------------------------------------------------ files

/// `<prefs>/push`: the key pair and the subscriptions.
fn dir() -> PathBuf {
    crate::userprefs::prefs_dir().join("push")
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct KeyFile {
    /// The private key, PKCS#8, base64url.
    pkcs8: String,
    /// The public key, uncompressed P-256 (65 bytes), base64url: what browsers subscribe with.
    public: String,
}

/// The VAPID key pair, made on first use.
fn keys_in(dir: &Path) -> Result<KeyFile> {
    let f = dir.join("vapid.json");
    locked(&f, || {
        let k: KeyFile = read_state(&f)?;
        if !k.pkcs8.is_empty() {
            return Ok(k);
        }
        let rng = SystemRandom::new();
        let doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
            .map_err(|_| anyhow!("a key pair for notifications could not be made"))?;
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, doc.as_ref(), &rng)
            .map_err(|_| anyhow!("the new notification key could not be read back"))?;
        let k = KeyFile {
            pkcs8: b64(doc.as_ref()),
            public: b64(pair.public_key().as_ref()),
        };
        write_private(&f, serde_json::to_string_pretty(&k)?.as_bytes())?;
        Ok(k)
    })
}

/// The public VAPID key (base64url) that a browser subscribes with.
pub fn public_key() -> Result<String> {
    Ok(keys_in(&dir())?.public)
}

/// A browser that turned notifications on.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Subscription {
    pub id: String,
    pub endpoint: String,
    /// The browser's P-256 public key, base64url.
    pub p256dh: String,
    /// Its 16-byte authentication secret, base64url.
    pub auth: String,
    /// The paired browser it belongs to (By IP, By hostname); empty over Tailscale.
    #[serde(default)]
    pub browser: String,
    /// "iPhone · Safari".
    pub name: String,
    pub created: u64,
    #[serde(default)]
    pub last_sent: u64,
    /// Why the last send did not arrive, one sentence; empty when it did.
    #[serde(default)]
    pub last_error: String,
}

/// A subscription as Settings lists it: no endpoint, no keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Browser {
    pub id: String,
    pub name: String,
    pub created: u64,
    pub last_sent: u64,
    pub last_error: String,
}

/// The subscriptions file of one folder.
#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    /// The user's own (`<prefs>/push`).
    pub fn user() -> Self {
        Store { dir: dir() }
    }

    pub fn at(dir: &Path) -> Self {
        Store {
            dir: dir.to_path_buf(),
        }
    }

    fn file(&self) -> PathBuf {
        self.dir.join("subscriptions.json")
    }

    fn all(&self) -> Vec<Subscription> {
        read_state(&self.file()).unwrap_or_default()
    }

    fn change<R>(&self, f: impl FnOnce(&mut Vec<Subscription>) -> R) -> Result<R> {
        let file = self.file();
        locked(&file, || {
            let mut all: Vec<Subscription> = read_state(&file)?;
            let r = f(&mut all);
            write_private(&file, serde_json::to_string_pretty(&all)?.as_bytes())?;
            Ok(r)
        })
    }

    /// Keep a browser's subscription (the same endpoint again replaces it); its id.
    pub fn add(
        &self,
        endpoint: &str,
        p256dh: &str,
        auth: &str,
        browser: &str,
        agent: &str,
    ) -> Result<String> {
        Endpoint::parse(endpoint)?;
        let key = unb64(p256dh).ok_or_else(|| anyhow!("the browser's key is not base64url"))?;
        let secret = unb64(auth).ok_or_else(|| anyhow!("the browser's secret is not base64url"))?;
        if key.len() != 65 || key[0] != 4 {
            bail!("the browser's key is not a P-256 public key");
        }
        if secret.len() != 16 {
            bail!("the browser's secret is not 16 bytes");
        }
        let id = hex(&random(8)?);
        let sub = Subscription {
            id: id.clone(),
            endpoint: endpoint.to_string(),
            p256dh: p256dh.to_string(),
            auth: auth.to_string(),
            browser: browser.to_string(),
            name: crate::access::pairing::browser_name(agent),
            created: now(),
            last_sent: 0,
            last_error: String::new(),
        };
        self.change(|all| {
            all.retain(|s| s.endpoint != endpoint);
            all.push(sub);
            let over = all.len().saturating_sub(MAX_SUBSCRIPTIONS);
            all.drain(..over);
        })?;
        Ok(id)
    }

    /// Forget a subscription by its id; whether there was one.
    pub fn remove(&self, id: &str) -> Result<bool> {
        self.change(|all| {
            let n = all.len();
            all.retain(|s| s.id != id);
            all.len() != n
        })
    }

    /// Forget every subscription of a paired browser (it was removed in Settings).
    pub fn forget_browser(&self, browser: &str) -> Result<()> {
        if browser.is_empty() || !self.all().iter().any(|s| s.browser == browser) {
            return Ok(());
        }
        self.change(|all| all.retain(|s| s.browser != browser))
    }

    pub fn browsers(&self) -> Vec<Browser> {
        self.all()
            .into_iter()
            .map(|s| Browser {
                id: s.id,
                name: s.name,
                created: s.created,
                last_sent: s.last_sent,
                last_error: s.last_error,
            })
            .collect()
    }

    /// Note how a send went; a subscription the push service says is gone is dropped.
    fn record(&self, id: &str, outcome: &Outcome) {
        let _ = self.change(|all| match outcome {
            Outcome::Gone => all.retain(|s| s.id != id),
            Outcome::Sent => {
                for s in all.iter_mut().filter(|s| s.id == id) {
                    s.last_sent = now();
                    s.last_error.clear();
                }
            }
            Outcome::Failed(why) => {
                for s in all.iter_mut().filter(|s| s.id == id) {
                    s.last_error = why.clone();
                }
            }
        });
    }
}

/// The subscriptions Settings lists.
pub fn browsers() -> Vec<Browser> {
    Store::user().browsers()
}

/// What Settings > Notifications shows: the switches and the browsers that turned them on.
pub type View = (Settings, Vec<Browser>);

pub fn view() -> View {
    (settings(), browsers())
}

// ------------------------------------------------------------------ what is sent

/// One notification. `url` is a path of the web app (`/?open=chat&...`): tapping opens it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    pub kind: Kind,
    pub title: String,
    pub body: String,
    pub url: String,
    /// A newer notification with the same tag replaces the older one on the phone.
    pub tag: String,
}

impl Notice {
    /// The JSON the service worker reads, cut to fit one record.
    pub fn payload(&self) -> Vec<u8> {
        let mut n = self.clone();
        n.title = cut(&n.title, 120);
        n.body = cut(&n.body, 600);
        loop {
            let v = serde_json::to_vec(&n).unwrap_or_default();
            if v.len() <= MAX_PAYLOAD || n.body.is_empty() {
                return v;
            }
            n.body = cut(&n.body, n.body.chars().count() / 2);
        }
    }
}

fn cut(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// The app's address of a project view: `open` is `chat`, `runs` or `plan`; `extra` more pairs.
pub fn app_url(open: &str, project: &Path, extra: &[(&str, &str)]) -> String {
    let mut u = format!("/?open={open}&path={}", enc(&project.display().to_string()));
    for (k, v) in extra.iter().filter(|(_, v)| !v.is_empty()) {
        u.push_str(&format!("&{k}={}", enc(v)));
    }
    u
}

/// Percent-encode a query value.
fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The name a notification gives a project: its folder's name.
pub fn project_name(root: &Path) -> String {
    root.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| root.display().to_string())
}

/// Whether a notice of `kind` would go anywhere now: a browser subscribed and its switch is on.
pub fn wanted(kind: Kind) -> bool {
    !Store::user().all().is_empty() && settings().on(kind)
}

/// A notice about the project at `ws`: the title names the project.
pub fn notice(ws: &Workspace, kind: Kind, body: String, url: String, tag: String) -> Notice {
    let key = match kind {
        Kind::NeedsYou => "push_needs_you_title",
        Kind::Finished => "push_finished_title",
        Kind::Failed => "push_failed_title",
    };
    let project = project_name(&ws.root);
    Notice {
        kind,
        title: crate::templates::message(Some(ws), key, &[("project", &project)]),
        body,
        url,
        tag,
    }
}

/// A run ended: done, stopped for the person, or failed. A run the person left says nothing.
pub fn run_ended(ws: &Workspace, request: &str, out: &Result<crate::run::Outcome>) {
    use crate::run::Outcome as O;
    let say = |k: &str, v: &[(&str, &str)]| crate::templates::message(Some(ws), k, v);
    let request = cut(request.lines().next().unwrap_or(""), 160);
    let (kind, body) = match out {
        Ok(O::Done) => (
            Kind::Finished,
            say("push_run_done", &[("request", &request)]),
        ),
        Ok(O::Left) => return,
        Ok(O::NothingChanged { .. }) => (Kind::NeedsYou, say("run_nothing_changed", &[])),
        Ok(
            O::NeedsYou { why } | O::NoTests { why } | O::Install { why } | O::GatesChanged { why },
        ) => (Kind::NeedsYou, why.clone()),
        Ok(O::Choose(_)) => (Kind::NeedsYou, say("push_run_choose", &[])),
        Err(e) => (
            Kind::Failed,
            say("push_run_failed", &[("error", &format!("{e:#}"))]),
        ),
    };
    if !wanted(kind) {
        return;
    }
    let url = app_url("runs", &ws.root, &[]);
    let tag = format!("run:{}", ws.root.display());
    notify(&notice(ws, kind, body, url, tag));
}

/// A build ended: every card done, cards that need the person, or an error. Stopped says nothing.
pub fn build_ended(ws: &Workspace, plan: &str, end: &Result<crate::build::End>) {
    use crate::build::End;
    let say = |k: &str, v: &[(&str, &str)]| crate::templates::message(Some(ws), k, v);
    let name = crate::plan::Plan::load(ws, plan)
        .map(|p| cut(p.idea.lines().next().unwrap_or(""), 80))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| plan.to_string());
    let (kind, body) = match end {
        Ok(End::Finished) => (Kind::Finished, say("push_build_done", &[("plan", &name)])),
        Ok(End::NeedsYou) => (
            Kind::NeedsYou,
            say("push_build_needs_you", &[("plan", &name)]),
        ),
        Ok(End::Stopped) => return,
        Err(e) => (
            Kind::Failed,
            say(
                "push_build_failed",
                &[("plan", &name), ("error", &format!("{e:#}"))],
            ),
        ),
    };
    if !wanted(kind) {
        return;
    }
    let url = app_url("plan", &ws.root, &[("plan", plan)]);
    let tag = format!("plan:{}:{plan}", ws.root.display());
    notify(&notice(ws, kind, body, url, tag));
}

/// How sending to the subscriptions went.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sent {
    pub sent: usize,
    pub failed: usize,
    /// The first failure, one sentence.
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    Sent,
    /// 404 or 410: the browser unsubscribed or the subscription expired.
    Gone,
    Failed(String),
}

/// Send `n` to every browser that turned notifications on, when its kind's switch is on. Does
/// nothing (and makes no key) when no browser subscribed. Blocks while it sends.
pub fn notify(n: &Notice) -> Sent {
    let store = Store::user();
    if store.all().is_empty() || !settings().on(n.kind) {
        return Sent::default();
    }
    send_all(&store, n)
}

/// [`notify`] on its own thread, for a caller that must not wait (a live chat).
pub fn notify_later(n: Notice) {
    if Store::user().all().is_empty() {
        return;
    }
    std::thread::spawn(move || {
        notify(&n);
    });
}

/// "Send test": to every subscribed browser, whatever the switches say.
pub fn test(n: &Notice) -> Sent {
    send_all(&Store::user(), n)
}

/// Settings' "Send test" button: a short test notification to every subscribed browser; how it
/// went, and one sentence for the person.
pub fn send_test() -> (Sent, String) {
    let say = |k: &str| crate::templates::message(None, k, &[]);
    let sent = test(&Notice {
        kind: Kind::Finished,
        title: say("push_test_title"),
        body: say("push_test_body"),
        url: "/?open=settings".to_string(),
        tag: "test".to_string(),
    });
    let words = match (sent.sent, sent.failed) {
        (0, 0) => "No browser has notifications on yet.".to_string(),
        (n, 0) => format!(
            "Sent to {n} {}.",
            if n == 1 { "browser" } else { "browsers" }
        ),
        (n, f) => format!(
            "Sent to {n}; {f} did not arrive: {}",
            sent.error.clone().unwrap_or_default()
        ),
    };
    (sent, words)
}

fn send_all(store: &Store, n: &Notice) -> Sent {
    send_with(store, n, &crate::access::pairing::Store::state())
}

fn send_with(store: &Store, n: &Notice, pairing: &crate::access::pairing::Store) -> Sent {
    let subs = store.all();
    let mut out = Sent::default();
    if subs.is_empty() {
        return out;
    }
    // A subscription of a paired browser that was removed is not sent to.
    let paired = pairing.try_browsers();
    let keys = match keys_in(&store.dir) {
        Ok(k) => k,
        Err(e) => {
            out.failed = subs.len();
            out.error = Some(format!("{e:#}"));
            return out;
        }
    };
    let contact = match settings().contact.trim() {
        "" => DEFAULT_CONTACT.to_string(),
        c => c.to_string(),
    };
    let payload = n.payload();
    for s in subs {
        if !s.browser.is_empty() {
            let browsers = match &paired {
                Ok(all) => all,
                Err(e) => {
                    out.failed += 1;
                    out.error.get_or_insert_with(|| format!("{e:#}"));
                    continue;
                }
            };
            if !browsers.iter().any(|b| b.id == s.browser) {
                store.record(&s.id, &Outcome::Gone);
                continue;
            }
        }
        let o = send_one(&s, &keys, &contact, n.kind, &payload);
        match &o {
            Outcome::Sent => out.sent += 1,
            Outcome::Gone => {}
            Outcome::Failed(why) => {
                out.failed += 1;
                out.error.get_or_insert_with(|| why.clone());
            }
        }
        store.record(&s.id, &o);
    }
    out
}

fn send_one(
    s: &Subscription,
    keys: &KeyFile,
    contact: &str,
    kind: Kind,
    payload: &[u8],
) -> Outcome {
    let go = || -> Result<u16> {
        let ep = Endpoint::parse(&s.endpoint)?;
        let ua = unb64(&s.p256dh).ok_or_else(|| anyhow!("the browser's key is broken"))?;
        let auth = unb64(&s.auth).ok_or_else(|| anyhow!("the browser's secret is broken"))?;
        let body = encrypt(payload, &ua, &auth)?;
        let jwt = vapid_jwt(&ep.origin(), now() + JWT_SECS, contact, &keys.pkcs8)?;
        let urgency = if kind == Kind::Finished {
            "normal"
        } else {
            "high"
        };
        let headers = [
            ("TTL", TTL_SECS.to_string()),
            ("Urgency", urgency.to_string()),
            ("Content-Type", "application/octet-stream".to_string()),
            ("Content-Encoding", "aes128gcm".to_string()),
            ("Authorization", format!("vapid t={jwt}, k={}", keys.public)),
        ];
        post(&ep, &headers, &body)
    };
    match go() {
        Ok(200..=299) => Outcome::Sent,
        Ok(404 | 410) => Outcome::Gone,
        Ok(code) => Outcome::Failed(format!("The push service answered {code}.")),
        Err(e) => Outcome::Failed(format!("{e:#}")),
    }
}

// ------------------------------------------------------------------ RFC 8291 encryption

struct Len(usize);

impl hkdf::KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

fn expand(prk: &hkdf::Prk, info: &[u8], n: usize) -> Result<Vec<u8>> {
    let mut out = vec![0u8; n];
    prk.expand(&[info], Len(n))
        .and_then(|okm| okm.fill(&mut out))
        .map_err(|_| anyhow!("key derivation failed"))?;
    Ok(out)
}

/// Encrypt `plain` for a browser (its public key `ua_public`, 65 bytes, and `auth`, 16 bytes):
/// the whole `aes128gcm` body, header and one record.
pub fn encrypt(plain: &[u8], ua_public: &[u8], auth: &[u8]) -> Result<Vec<u8>> {
    let rng = SystemRandom::new();
    let mine = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng)
        .map_err(|_| anyhow!("a message key could not be made"))?;
    let as_public = mine
        .compute_public_key()
        .map_err(|_| anyhow!("a message key could not be made"))?;
    let peer = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, ua_public);
    let secret = agreement::agree_ephemeral(mine, &peer, |s| s.to_vec())
        .map_err(|_| anyhow!("the browser's key is not a valid P-256 key"))?;
    let salt: [u8; 16] = random(16)?
        .try_into()
        .map_err(|_| anyhow!("no random salt"))?;
    encrypt_with(plain, ua_public, auth, as_public.as_ref(), &secret, &salt)
}

/// [`encrypt`] with the sender key, its ECDH secret and the salt given (the RFC's example).
fn encrypt_with(
    plain: &[u8],
    ua_public: &[u8],
    auth: &[u8],
    as_public: &[u8],
    ecdh_secret: &[u8],
    salt: &[u8; 16],
) -> Result<Vec<u8>> {
    if plain.len() > MAX_PAYLOAD {
        bail!("the notification is too long to send");
    }
    // PRK_key = HKDF-Extract(auth_secret, ecdh_secret); IKM = HKDF-Expand(PRK_key, key_info, 32)
    let mut key_info = b"WebPush: info\0".to_vec();
    key_info.extend_from_slice(ua_public);
    key_info.extend_from_slice(as_public);
    let prk_key = hkdf::Salt::new(hkdf::HKDF_SHA256, auth).extract(ecdh_secret);
    let ikm = expand(&prk_key, &key_info, 32)?;
    // PRK = HKDF-Extract(salt, IKM); the content key and the nonce come from it.
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(&ikm);
    let cek = expand(&prk, b"Content-Encoding: aes128gcm\0", 16)?;
    let nonce = expand(&prk, b"Content-Encoding: nonce\0", 12)?;
    let key = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::AES_128_GCM, &cek).map_err(|_| anyhow!("bad content key"))?,
    );
    let mut record = plain.to_vec();
    // The last (and only) record ends with the delimiter 0x02.
    record.push(2);
    let nonce = aead::Nonce::try_assume_unique_for_key(&nonce).map_err(|_| anyhow!("bad nonce"))?;
    key.seal_in_place_append_tag(nonce, aead::Aad::empty(), &mut record)
        .map_err(|_| anyhow!("encryption failed"))?;
    let mut out = Vec::with_capacity(86 + record.len());
    out.extend_from_slice(salt);
    out.extend_from_slice(&(RECORD as u32).to_be_bytes());
    out.push(as_public.len() as u8);
    out.extend_from_slice(as_public);
    out.extend_from_slice(&record);
    Ok(out)
}

// ------------------------------------------------------------------ RFC 8292 VAPID

/// The ES256 JWT for a push service at `aud` (its origin), good until `exp`.
fn vapid_jwt(aud: &str, exp: u64, sub: &str, pkcs8_b64: &str) -> Result<String> {
    let header = b64(br#"{"typ":"JWT","alg":"ES256"}"#);
    let claims = b64(serde_json::json!({ "aud": aud, "exp": exp, "sub": sub })
        .to_string()
        .as_bytes());
    let input = format!("{header}.{claims}");
    let rng = SystemRandom::new();
    let pkcs8 = unb64(pkcs8_b64).ok_or_else(|| anyhow!("the notification key file is broken"))?;
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &pkcs8, &rng)
        .map_err(|_| anyhow!("the notification key file is broken"))?;
    let sig = pair
        .sign(&rng, input.as_bytes())
        .map_err(|_| anyhow!("signing failed"))?;
    Ok(format!("{input}.{}", b64(sig.as_ref())))
}

// ------------------------------------------------------------------ HTTP

/// A push endpoint: an `https` URL of a known push service (or, in a test, plain HTTP here).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Endpoint {
    tls: bool,
    host: String,
    port: u16,
    path: String,
}

impl Endpoint {
    fn parse(url: &str) -> Result<Self> {
        let refuse = || anyhow!("This browser's push service is not one Prism sends to.");
        let (tls, rest) = if let Some(r) = url.strip_prefix("https://") {
            (true, r)
        } else if let Some(r) = url.strip_prefix("http://") {
            (false, r)
        } else {
            return Err(refuse());
        };
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        if authority.contains('@') || path.contains(char::is_whitespace) {
            return Err(refuse());
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => (h, p.parse::<u16>().map_err(|_| refuse())?),
            None => (authority, if tls { 443 } else { 80 }),
        };
        let host = host.to_ascii_lowercase();
        let known = PUSH_HOSTS
            .iter()
            .any(|k| host == *k || host.ends_with(&format!(".{k}")));
        let loopback = std::env::var("PRISM_PUSH_LOOPBACK").is_ok_and(|v| v == "1")
            && matches!(host.as_str(), "127.0.0.1" | "localhost");
        if !(tls && known) && !loopback {
            return Err(refuse());
        }
        Ok(Endpoint {
            tls,
            host,
            port,
            path: path.to_string(),
        })
    }

    /// `https://host[:port]`, the JWT's audience.
    fn origin(&self) -> String {
        let scheme = if self.tls { "https" } else { "http" };
        let default = if self.tls { 443 } else { 80 };
        if self.port == default {
            format!("{scheme}://{}", self.host)
        } else {
            format!("{scheme}://{}:{}", self.host, self.port)
        }
    }
}

/// POST `body` and return the status code.
fn post(ep: &Endpoint, headers: &[(&str, String)], body: &[u8]) -> Result<u16> {
    let addr = (ep.host.as_str(), ep.port)
        .to_socket_addrs()
        .with_context(|| format!("cannot find {}", ep.host))?
        .next()
        .ok_or_else(|| anyhow!("cannot find {}", ep.host))?;
    let tcp = TcpStream::connect_timeout(&addr, CONNECT)
        .with_context(|| format!("cannot reach {}", ep.host))?;
    tcp.set_read_timeout(Some(IO))?;
    tcp.set_write_timeout(Some(IO))?;
    let mut head = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        ep.path,
        ep.host,
        body.len()
    );
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let status = |line: &str| -> Result<u16> {
        line.split_whitespace()
            .nth(1)
            .and_then(|c| c.parse().ok())
            .ok_or_else(|| anyhow!("the push service gave no answer"))
    };
    if ep.tls {
        let name = rustls::pki_types::ServerName::try_from(ep.host.clone())
            .map_err(|_| anyhow!("{} is not a host name", ep.host))?;
        let conn = rustls::ClientConnection::new(client_config()?, name)?;
        let mut s = rustls::StreamOwned::new(conn, tcp);
        s.write_all(head.as_bytes())?;
        s.write_all(body)?;
        s.flush()?;
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line)?;
        status(&line)
    } else {
        let mut s = tcp;
        s.write_all(head.as_bytes())?;
        s.write_all(body)?;
        s.flush()?;
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line)?;
        status(&line)
    }
}

/// TLS 1.3 only (Apple, Google and Mozilla's push services all speak it). ring has
/// no post-quantum key exchange, which is why rustls marks its provider deprecated.
#[allow(deprecated)]
fn client_config() -> Result<Arc<rustls::ClientConfig>> {
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let c = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Ok(Arc::new(c))
}

// ------------------------------------------------------------------ small helpers

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Base64url without padding.
pub fn b64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..=chunk.len() {
            out.push(B64[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

/// Base64url (or standard base64) with or without padding.
pub fn unb64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text
        .bytes()
        .filter(|c| !c.is_ascii_whitespace() && *c != b'=')
    {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Vec<u8> {
        unb64(s).unwrap()
    }

    #[test]
    fn base64url_round_trips() {
        for n in 0..40u8 {
            let v: Vec<u8> = (0..n).map(|i| i.wrapping_mul(37).wrapping_add(n)).collect();
            assert_eq!(unb64(&b64(&v)).unwrap(), v);
        }
        assert_eq!(b64(b"\xfb\xff"), "-_8");
        assert_eq!(unb64("+/8=").unwrap(), b"\xfb\xff");
        assert!(unb64("a*b").is_none());
    }

    /// RFC 8291 section 5 and appendix A: the same inputs make the same message, byte for byte.
    #[test]
    fn encryption_matches_the_rfc_8291_example() {
        let plain = b"When I grow up, I want to be a watermelon";
        let ua = d("BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4");
        let auth = d("BTBZMqHH6r4Tts7J_aSIgg");
        let as_pub = d("BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8");
        let secret = d("kyrL1jIIOHEzg3sM2ZWRHDRB62YACZhhSlknJ672kSs");
        let salt: [u8; 16] = d("DGv6ra1nlYgDCS1FRnbzlw").try_into().unwrap();
        let body = encrypt_with(plain, &ua, &auth, &as_pub, &secret, &salt).unwrap();
        let want = d(concat!(
            "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27ml",
            "mlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPT",
            "pK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN"
        ));
        // 144 octets (section 5 says Content-Length: 145, an erratum; the base64 is 144).
        assert_eq!(body.len(), 144);
        assert_eq!(b64(&body), b64(&want));
    }

    #[test]
    fn a_fresh_message_differs_each_time_and_has_the_header() {
        // The RFC's receiver key, so ECDH is real; the salt and the sender key are fresh.
        let ua = d("BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4");
        let auth = d("BTBZMqHH6r4Tts7J_aSIgg");
        let a = encrypt(b"hello", &ua, &auth).unwrap();
        let b = encrypt(b"hello", &ua, &auth).unwrap();
        assert_ne!(a, b);
        assert_eq!(&a[16..20], &4096u32.to_be_bytes());
        assert_eq!(a[20], 65);
        assert_eq!(a.len(), 86 + 5 + 1 + 16);
        assert!(
            encrypt(b"x", &[4u8; 65], &auth).is_err(),
            "not a point on the curve"
        );
        assert!(encrypt(&vec![b'a'; MAX_PAYLOAD + 1], &ua, &auth).is_err());
    }

    #[test]
    fn the_vapid_token_is_es256_and_verifies_with_the_public_key() {
        let t = tempfile::tempdir().unwrap();
        let k = keys_in(t.path()).unwrap();
        // The same pair the next time.
        assert_eq!(keys_in(t.path()).unwrap().public, k.public);
        assert_eq!(d(&k.public).len(), 65);
        let jwt = vapid_jwt(
            "https://web.push.apple.com",
            1_900_000_000,
            "mailto:a@b.c",
            &k.pkcs8,
        )
        .unwrap();
        let parts: Vec<&str> = jwt.split('.').collect();
        assert_eq!(parts.len(), 3);
        let claims: serde_json::Value = serde_json::from_slice(&d(parts[1])).unwrap();
        assert_eq!(claims["aud"], "https://web.push.apple.com");
        assert_eq!(claims["exp"], 1_900_000_000u64);
        let pk = ring::signature::UnparsedPublicKey::new(
            &ring::signature::ECDSA_P256_SHA256_FIXED,
            d(&k.public),
        );
        pk.verify(
            format!("{}.{}", parts[0], parts[1]).as_bytes(),
            &d(parts[2]),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(t.path().join("vapid.json"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn only_known_push_services_are_posted_to() {
        let ok = Endpoint::parse("https://web.push.apple.com/QGuQyavXut").unwrap();
        assert_eq!(ok.origin(), "https://web.push.apple.com");
        assert_eq!(ok.path, "/QGuQyavXut");
        let g = Endpoint::parse("https://fcm.googleapis.com/fcm/send/abc:def").unwrap();
        assert_eq!(
            (g.port, g.origin().as_str()),
            (443, "https://fcm.googleapis.com")
        );
        assert!(Endpoint::parse("https://updates.push.services.mozilla.com/wpush/v2/x").is_ok());
        assert!(Endpoint::parse("https://wns2-by3p.notify.windows.com/w/?token=x").is_ok());
        for bad in [
            "http://fcm.googleapis.com/fcm/send/x",
            "https://evil.example/x",
            "https://fcm.googleapis.com.evil.example/x",
            "https://user@fcm.googleapis.com/x",
            "http://127.0.0.1:9/x",
            "file:///etc/passwd",
        ] {
            assert!(Endpoint::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn unreadable_pairings_keep_push_subscriptions() {
        let t = tempfile::tempdir().unwrap();
        let s = Store::at(t.path());
        let pairing = crate::access::pairing::Store::at(t.path());
        std::fs::write(t.path().join("web-browsers.json"), "{").unwrap();
        s.add(
            "https://web.push.apple.com/abc",
            &b64(&[4; 65]),
            &b64(&[1; 16]),
            "b1",
            "",
        )
        .unwrap();
        let sent = send_with(
            &s,
            &Notice {
                kind: Kind::Finished,
                title: String::new(),
                body: String::new(),
                url: String::new(),
                tag: String::new(),
            },
            &pairing,
        );
        assert_eq!(s.browsers().len(), 1);
        assert_eq!((sent.sent, sent.failed), (0, 1));
    }

    #[test]
    fn subscriptions_are_kept_replaced_and_forgotten() {
        let t = tempfile::tempdir().unwrap();
        let s = Store::at(t.path());
        let key = b64(&{
            let mut k = vec![4u8];
            k.extend([7u8; 64]);
            k
        });
        let auth = b64(&[1u8; 16]);
        let ep = "https://web.push.apple.com/abc";
        let a = s
            .add(ep, &key, &auth, "b1", "Mozilla/5.0 (iPhone) Safari")
            .unwrap();
        let b = s
            .add(ep, &key, &auth, "b1", "Mozilla/5.0 (iPhone) Safari")
            .unwrap();
        assert_ne!(a, b);
        assert_eq!(s.browsers().len(), 1, "the same endpoint replaces");
        assert_eq!(s.browsers()[0].name, "iPhone · Safari");
        s.add(
            "https://fcm.googleapis.com/fcm/send/x",
            &key,
            &auth,
            "",
            "Android Chrome",
        )
        .unwrap();
        assert!(s
            .add("https://evil.example/x", &key, &auth, "", "")
            .is_err());
        assert!(s.add(ep, "AAAA", &auth, "", "").is_err());
        assert!(s.add(ep, &key, "AAAA", "", "").is_err());
        assert_eq!(s.browsers().len(), 2);
        // Never more than MAX_SUBSCRIPTIONS: the oldest goes.
        for i in 0..MAX_SUBSCRIPTIONS {
            s.add(&format!("{ep}/{i}"), &key, &auth, "", "").unwrap();
        }
        let kept = s.browsers();
        assert_eq!(kept.len(), MAX_SUBSCRIPTIONS);
        assert!(s.all().iter().all(|x| x.endpoint != ep), "the oldest went");
        for b in &kept {
            s.remove(&b.id).unwrap();
        }
        s.add(ep, &key, &auth, "b1", "Mozilla/5.0 (iPhone) Safari")
            .unwrap();
        s.add(
            "https://fcm.googleapis.com/fcm/send/x",
            &key,
            &auth,
            "",
            "Android Chrome",
        )
        .unwrap();
        assert_eq!(s.browsers().len(), 2);
        s.forget_browser("b1").unwrap();
        assert_eq!(s.browsers().len(), 1);
        let id = s.browsers()[0].id.clone();
        assert!(s.remove(&id).unwrap());
        assert!(!s.remove(&id).unwrap());
        assert!(s.browsers().is_empty());
    }

    #[test]
    fn settings_default_on_and_set_one_kind() {
        let t = tempfile::tempdir().unwrap();
        crate::userprefs::TEST_PREFS.with(|p| *p.borrow_mut() = Some(t.path().to_path_buf()));
        assert_eq!(settings(), Settings::default());
        assert!(Kind::ALL.iter().all(|k| settings().on(*k)));
        std::fs::write(
            t.path().join("prism.toml"),
            "# mine\n[ui]\nshow_models = true\n",
        )
        .unwrap();
        set("finished", false).unwrap();
        assert!(set("loud", true).is_err());
        let s = settings();
        assert!(s.needs_you && !s.finished && s.failed);
        let text = std::fs::read_to_string(t.path().join("prism.toml")).unwrap();
        assert!(text.starts_with("# mine\n[ui]\nshow_models = true\n"));
        crate::userprefs::TEST_PREFS.with(|p| *p.borrow_mut() = None);
    }

    #[test]
    fn a_long_notice_is_cut_to_fit_one_record() {
        let n = Notice {
            kind: Kind::NeedsYou,
            title: "t".repeat(500),
            body: "é".repeat(5000),
            url: app_url(
                "chat",
                Path::new("/home/me/my project"),
                &[("chat", "c 1"), ("x", "")],
            ),
            tag: "x".into(),
        };
        let p = n.payload();
        assert!(p.len() <= MAX_PAYLOAD);
        let v: serde_json::Value = serde_json::from_slice(&p).unwrap();
        assert_eq!(v["kind"], "needs_you");
        assert!(v["title"].as_str().unwrap().ends_with('…'));
        assert_eq!(
            v["url"],
            "/?open=chat&path=/home/me/my%20project&chat=c%201"
        );
    }
}
