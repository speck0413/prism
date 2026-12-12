//! Pairing a browser with the web app (By IP and By hostname). This computer shows a six-digit
//! code (`123-456`); the person types it once on the phone; the browser then keeps a long random
//! token in a cookie (HttpOnly, SameSite=Strict) and is remembered until removed in Settings.
//!
//! The short code is guarded: it lasts 10 minutes and pairs one browser, and 5 wrong tries end
//! it (a new one must be shown). The state folder holds `web-pair.json` (the live code, 0600) and
//! `web-browsers.json` (each browser's token as SHA-256 only, its name and when it was seen).
//! Every process reads them fresh, so a code shown by the desktop window works on the server a
//! terminal app hosts, and Remove takes effect on the next request.

use crate::secure::{hex, locked, random, read_state, same, sha256_hex, write_private};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const CODE_TTL: Duration = Duration::from_secs(600);
pub const CODE_TRIES: u8 = 5;
/// `last_seen` is written at most this often per browser.
const SEEN_EVERY: u64 = 60;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct CodeFile {
    code: String,
    expires: u64,
    tries: u8,
}

/// A code that can be used now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Code {
    /// Six digits.
    pub code: String,
    /// Seconds it is good for.
    pub left: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    id: String,
    token_sha256: String,
    name: String,
    #[serde(default)]
    agent: String,
    first_seen: u64,
    last_seen: u64,
}

/// A paired browser, as Settings lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Browser {
    pub id: String,
    /// "iPhone · Safari".
    pub name: String,
    pub agent: String,
    /// Unix seconds.
    pub first_seen: u64,
    pub last_seen: u64,
}

/// What a typed code did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tried {
    /// The browser's token, for its cookie.
    Paired {
        token: String,
        id: String,
    },
    Wrong {
        tries_left: u8,
    },
    /// No code is live (none shown, used, expired or out of tries).
    NoCode,
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `123456` as `123-456`.
pub fn show(code: &str) -> String {
    if code.len() == 6 {
        format!("{}-{}", &code[..3], &code[3..])
    } else {
        code.to_string()
    }
}

/// Six random digits, every value equally likely.
fn new_code() -> Result<String> {
    loop {
        let b = random(4)?;
        let n = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        // 4_294_000_000 is a multiple of 1_000_000: drop the few values above it.
        if n < 4_294_000_000 {
            return Ok(format!("{:06}", n % 1_000_000));
        }
    }
}

/// A short name for a browser from its User-Agent: "iPhone · Safari".
pub fn browser_name(agent: &str) -> String {
    let a = agent.to_lowercase();
    let device = if a.contains("iphone") {
        "iPhone"
    } else if a.contains("ipad") {
        "iPad"
    } else if a.contains("android") {
        "Android"
    } else if a.contains("mac os") || a.contains("macintosh") {
        "Mac"
    } else if a.contains("windows") {
        "Windows"
    } else if a.contains("linux") || a.contains("x11") {
        "Linux"
    } else {
        "A browser"
    };
    let browser = if a.contains("edg/") {
        "Edge"
    } else if a.contains("firefox") || a.contains("fxios") {
        "Firefox"
    } else if a.contains("chrome") || a.contains("crios") {
        "Chrome"
    } else if a.contains("safari") {
        "Safari"
    } else {
        ""
    };
    if browser.is_empty() {
        device.to_string()
    } else {
        format!("{device} · {browser}")
    }
}

/// The two files of one state folder.
#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
    ttl: Duration,
}

impl Store {
    pub fn state() -> Self {
        let ttl = std::env::var("PRISM_PAIR_TTL_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map_or(CODE_TTL, |s| Duration::from_secs(s).min(CODE_TTL));
        Store {
            dir: crate::registry::state_dir(),
            ttl,
        }
    }

    pub fn at(dir: &Path) -> Self {
        Store {
            dir: dir.to_path_buf(),
            ttl: CODE_TTL,
        }
    }

    fn code_file(&self) -> PathBuf {
        self.dir.join("web-pair.json")
    }

    fn browsers_file(&self) -> PathBuf {
        self.dir.join("web-browsers.json")
    }

    /// Show a new code (the old one ends).
    pub fn issue(&self) -> Result<String> {
        let code = new_code()?;
        let f = self.code_file();
        locked(&f, || {
            let c = CodeFile {
                code: code.clone(),
                expires: now() + self.ttl.as_secs(),
                tries: CODE_TRIES,
            };
            write_private(&f, serde_json::to_string(&c)?.as_bytes())
        })?;
        Ok(code)
    }

    /// The live code, if one can be used.
    pub fn current(&self) -> Option<Code> {
        let c: CodeFile = read_state(&self.code_file()).ok()?;
        let t = now();
        (!c.code.is_empty() && c.expires > t && c.tries > 0).then(|| Code {
            code: c.code,
            left: c.expires - t,
        })
    }

    /// End the code (nothing can pair until a new one is shown).
    pub fn end(&self) {
        let f = self.code_file();
        let _ = locked(&f, || {
            let _ = std::fs::remove_file(&f);
            Ok(())
        });
    }

    /// Try a typed code: a right one pairs the browser (`agent` is its User-Agent) and is
    /// spent; a wrong one uses up a try.
    pub fn try_code(&self, typed: &str, agent: &str) -> Result<Tried> {
        let typed: String = typed.chars().filter(char::is_ascii_digit).collect();
        let f = self.code_file();
        let right = locked(&f, || {
            let mut c: CodeFile = read_state(&f)?;
            if c.code.is_empty() || c.expires <= now() || c.tries == 0 {
                let _ = std::fs::remove_file(&f);
                return Ok(None);
            }
            if typed.len() == 6 && same(&typed, &c.code) {
                std::fs::remove_file(&f)?;
                return Ok(Some(true));
            }
            c.tries -= 1;
            if c.tries == 0 {
                std::fs::remove_file(&f)?;
            } else {
                write_private(&f, serde_json::to_string(&c)?.as_bytes())?;
            }
            Ok(Some(false))
        })?;
        match right {
            None => Ok(Tried::NoCode),
            Some(true) => {
                let token = hex(&random(32)?);
                let id = hex(&random(6)?);
                let rec = Record {
                    id: id.clone(),
                    token_sha256: sha256_hex(token.as_bytes()),
                    name: browser_name(agent),
                    agent: agent.chars().take(300).collect(),
                    first_seen: now(),
                    last_seen: now(),
                };
                let bf = self.browsers_file();
                locked(&bf, || {
                    let mut all: Vec<Record> = read_state(&bf)?;
                    all.push(rec);
                    write_private(&bf, serde_json::to_string_pretty(&all)?.as_bytes())
                })?;
                Ok(Tried::Paired { token, id })
            }
            Some(false) => Ok(Tried::Wrong {
                tries_left: self.tries_left(),
            }),
        }
    }

    fn tries_left(&self) -> u8 {
        read_state::<CodeFile>(&self.code_file())
            .ok()
            .filter(|c| !c.code.is_empty() && c.expires > now())
            .map_or(0, |c| c.tries)
    }

    /// The paired browser a token belongs to (its id), noting that it was seen. Every token is
    /// compared, in constant time; a damaged file pairs nobody.
    pub fn check(&self, token: &str) -> Option<String> {
        if token.is_empty() {
            return None;
        }
        let given = sha256_hex(token.as_bytes());
        let bf = self.browsers_file();
        let all: Vec<Record> = read_state(&bf).ok()?;
        let mut found: Option<(String, u64)> = None;
        for r in &all {
            if same(&r.token_sha256, &given) {
                found = Some((r.id.clone(), r.last_seen));
            }
        }
        let (id, seen) = found?;
        if now().saturating_sub(seen) >= SEEN_EVERY {
            let _ = locked(&bf, || {
                let mut all: Vec<Record> = read_state(&bf)?;
                for r in all.iter_mut().filter(|r| r.id == id) {
                    r.last_seen = now();
                }
                write_private(&bf, serde_json::to_string_pretty(&all)?.as_bytes())
            });
        }
        Some(id)
    }

    pub fn browsers(&self) -> Vec<Browser> {
        self.try_browsers().unwrap_or_default()
    }

    /// A read failure is not evidence that a browser was removed.
    pub fn try_browsers(&self) -> Result<Vec<Browser>> {
        let mut v: Vec<Browser> = read_state::<Vec<Record>>(&self.browsers_file())?
            .into_iter()
            .map(|r| Browser {
                id: r.id,
                name: r.name,
                agent: r.agent,
                first_seen: r.first_seen,
                last_seen: r.last_seen,
            })
            .collect();
        v.sort_by_key(|b| std::cmp::Reverse(b.last_seen));
        Ok(v)
    }

    /// Forget a browser; whether it was there.
    pub fn forget(&self, id: &str) -> Result<bool> {
        let bf = self.browsers_file();
        locked(&bf, || {
            let mut all: Vec<Record> = read_state(&bf)?;
            let before = all.len();
            all.retain(|r| r.id != id);
            if all.len() == before {
                return Ok(false);
            }
            write_private(&bf, serde_json::to_string_pretty(&all)?.as_bytes())?;
            Ok(true)
        })
    }
}

/// [`Store::current`] in the real state folder.
pub fn current() -> Option<Code> {
    Store::state().current()
}

/// [`Store::issue`] in the real state folder.
pub fn issue() -> Result<String> {
    Store::state().issue()
}

/// [`Store::browsers`] in the real state folder.
pub fn browsers() -> Vec<Browser> {
    Store::state().browsers()
}

/// [`Store::forget`] in the real state folder; the browser's notifications end too.
pub fn forget(id: &str) -> Result<bool> {
    let gone = Store::state().forget(id)?;
    crate::push::Store::user().forget_browser(id)?;
    Ok(gone)
}

#[cfg(test)]
mod tests {
    use super::*;

    const IPHONE: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1";

    #[test]
    fn codes_are_six_digits_shown_with_a_dash() {
        for _ in 0..50 {
            let c = new_code().unwrap();
            assert_eq!(c.len(), 6);
            assert!(c.chars().all(|d| d.is_ascii_digit()));
        }
        assert_eq!(show("012345"), "012-345");
    }

    #[test]
    fn a_right_code_pairs_once_and_is_spent() {
        let t = tempfile::tempdir().unwrap();
        let s = Store::at(t.path());
        assert!(s.current().is_none());
        assert_eq!(s.try_code("123456", IPHONE).unwrap(), Tried::NoCode);
        let code = s.issue().unwrap();
        let live = s.current().unwrap();
        assert_eq!(live.code, code);
        assert!(live.left > 590 && live.left <= 600);
        let Tried::Paired { token, id } = s.try_code(&show(&code), IPHONE).unwrap() else {
            panic!("should pair");
        };
        assert_eq!(token.len(), 64);
        assert!(s.current().is_none(), "one use");
        assert_eq!(s.try_code(&code, IPHONE).unwrap(), Tried::NoCode);
        assert_eq!(s.check(&token), Some(id.clone()));
        assert_eq!(s.check("nope"), None);
        assert_eq!(s.check(""), None);
        let b = s.browsers();
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].name, "iPhone · Safari");
        // The token itself is never stored.
        let text = std::fs::read_to_string(t.path().join("web-browsers.json")).unwrap();
        assert!(!text.contains(&token));
        assert!(s.forget(&id).unwrap());
        assert!(!s.forget(&id).unwrap());
        assert_eq!(s.check(&token), None, "removed: the cookie no longer works");
    }

    #[test]
    fn five_wrong_tries_end_the_code() {
        let t = tempfile::tempdir().unwrap();
        let s = Store::at(t.path());
        let code = s.issue().unwrap();
        let wrong = if code == "000000" { "111111" } else { "000000" };
        for left in (1..5).rev() {
            assert_eq!(
                s.try_code(wrong, IPHONE).unwrap(),
                Tried::Wrong { tries_left: left }
            );
        }
        assert_eq!(
            s.try_code(wrong, IPHONE).unwrap(),
            Tried::Wrong { tries_left: 0 }
        );
        assert!(s.current().is_none());
        // Even the right code is no good now.
        assert_eq!(s.try_code(&code, IPHONE).unwrap(), Tried::NoCode);
        // A new code works again.
        let code = s.issue().unwrap();
        assert!(matches!(
            s.try_code(&code, IPHONE).unwrap(),
            Tried::Paired { .. }
        ));
    }

    #[test]
    fn an_expired_code_does_not_pair() {
        let t = tempfile::tempdir().unwrap();
        let mut s = Store::at(t.path());
        s.ttl = Duration::from_secs(0);
        let code = s.issue().unwrap();
        assert!(s.current().is_none());
        assert_eq!(s.try_code(&code, IPHONE).unwrap(), Tried::NoCode);
    }

    #[test]
    fn browser_names() {
        assert_eq!(browser_name(IPHONE), "iPhone · Safari");
        assert_eq!(
            browser_name("Mozilla/5.0 (Linux; Android 14) AppleWebKit/537.36 Chrome/120 Mobile Safari/537.36"),
            "Android · Chrome"
        );
        assert_eq!(
            browser_name(
                "Mozilla/5.0 (Windows NT 10.0) AppleWebKit/537.36 Chrome/120 Safari/537.36 Edg/120"
            ),
            "Windows · Edge"
        );
        assert_eq!(browser_name("curl/8"), "A browser");
    }
}
