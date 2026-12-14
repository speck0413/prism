//! Text read for exact comparison or rendering is read with LF line endings, whatever the file
//! has: a template or agent edited on Windows (CRLF), or a checkout that converted the repo's
//! files, must behave the same as the LF original.

use std::path::Path;

/// Seconds east of UTC on this machine at `unix` (0 where the zone is not known: Windows for now).
pub fn local_offset(unix: u64) -> i64 {
    #[cfg(unix)]
    {
        let t = unix as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        // SAFETY: both pointers are valid for the call; localtime_r only writes into `tm`.
        if !unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
            // `tm_gmtoff` is `c_long`: i64 on most targets, i32 on some; the cast is needed there.
            #[allow(clippy::unnecessary_cast)]
            return tm.tm_gmtoff as i64;
        }
    }
    let _ = unix;
    0
}

/// `unix` on this machine's clock as `YYYY-MM-DDTHH:MM:SS` (F-03: the windows showed UTC).
pub fn local_iso(unix: u64) -> String {
    let local = (unix as i64 + local_offset(unix)).max(0) as u64;
    crate::engine::iso_from_unix(local)
}

/// Unix seconds of a UTC `2026-12-05T10:00:00Z` (or with fractions), when it parses.
pub fn unix_from_iso(iso: &str) -> Option<u64> {
    let n = |r: std::ops::Range<usize>| iso.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (h, mi, s) = (n(11..13)?, n(14..16)?, n(17..19)?);
    // Days from civil (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + h * 3600 + mi * 60 + s).ok()
}

/// `HH:MM` now on this machine's clock.
pub fn local_clock_now() -> String {
    let now = crate::detached::now();
    local_iso(now).get(11..16).unwrap_or("").to_string()
}

/// A count with its noun: "1 message", "3 messages" (never "message(s)").
/// Thousands separators: `194000` is `194,000`.
pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// A cost for people, the same in every window: cents from one cent up (`$0.30`, `$12.40`),
/// tenths of a cent below that (`$0.0045`, `$0.0003`), so a real call never reads `$0.00`;
/// `<$0.0001` for less, `$0.00` only for nothing at all.
pub fn usd(v: f64) -> String {
    let v = v.max(0.0) + 0.0;
    if v == 0.0 {
        "$0.00".into()
    } else if v >= 0.01 {
        format!("${v:.2}")
    } else if v >= 0.00005 {
        format!("${v:.4}")
    } else {
        "<$0.0001".into()
    }
}

/// `text` with every `\r\n` turned into `\n` (a lone `\r` stays).
pub fn lf(text: &str) -> String {
    if text.contains("\r\n") {
        text.replace("\r\n", "\n")
    } else {
        text.to_string()
    }
}

/// The file as UTF-8 text with LF line endings.
pub fn read(path: impl AsRef<Path>) -> std::io::Result<String> {
    std::fs::read_to_string(path).map(|t| lf(&t))
}

/// `bytes` with `\r\n` turned into `\n` when they are UTF-8 text; binary data comes back as is.
pub fn lf_bytes(bytes: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    match std::str::from_utf8(bytes) {
        Ok(t) if t.contains("\r\n") => {
            std::borrow::Cow::Owned(t.replace("\r\n", "\n").into_bytes())
        }
        _ => std::borrow::Cow::Borrowed(bytes),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_real_call_never_costs_zero_dollars() {
        assert_eq!(usd(0.0), "$0.00");
        assert_eq!(usd(-0.0), "$0.00");
        assert_eq!(usd(0.0045), "$0.0045");
        assert_eq!(usd(0.0003), "$0.0003");
        assert_eq!(usd(0.00001), "<$0.0001");
        assert_eq!(usd(0.01), "$0.01");
        assert_eq!(usd(0.3), "$0.30");
        assert_eq!(usd(12.345), "$12.35");
    }

    #[test]
    fn crlf_becomes_lf_and_binary_is_kept() {
        assert_eq!(lf("a\r\nb\rc\n"), "a\nb\rc\n");
        assert_eq!(&*lf_bytes(b"a\r\nb"), b"a\nb");
        assert_eq!(&*lf_bytes(&[0xff, b'\r', b'\n']), &[0xff, b'\r', b'\n']);
    }
}
