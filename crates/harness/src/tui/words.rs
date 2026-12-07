//! Plain words for what the screen shows: numbers, money and times.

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

/// A cost for people: `$0.01`, `$0.0003` (the one formatter every window uses).
pub fn money(usd: f64) -> String {
    harness_core::text::usd(usd)
}

/// `18:24` on the clock of this machine for `unix` seconds (UTC where the zone is unknown).
pub fn clock(unix: u64) -> String {
    #[cfg(unix)]
    {
        let t = unix as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        // SAFETY: both pointers are valid for the call; localtime_r only writes into `tm`.
        if !unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
            return format!("{:02}:{:02}", tm.tm_hour, tm.tm_min);
        }
    }
    let s = unix % 86_400;
    format!("{:02}:{:02}", s / 3600, s % 3600 / 60)
}

/// `18:24` for a log timestamp (`2026-12-05T10:00:00.123Z`); `-` when it has none.
pub fn clock_iso(iso: &str) -> String {
    unix_from_iso(iso).map_or("-".into(), clock)
}

/// `now` as `18:24`.
pub fn clock_now() -> String {
    clock(harness_core::detached::now())
}

/// How long a call took: `3s`, `2m 5s`.
pub fn took(ms: u64) -> String {
    let s = ms / 1000;
    if s < 60 {
        format!("{}s", s.max(1))
    } else {
        format!("{}m {}s", s / 60, s % 60)
    }
}

/// Unix seconds of `2026-12-05T10:00:00.123Z` (UTC); `None` when it is not that shape.
pub fn unix_from_iso(iso: &str) -> Option<u64> {
    let (date, time) = iso.split_once('T')?;
    let mut d = date.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let mut t = time
        .trim_end_matches('Z')
        .split(':')
        .map(|p| p.split('.').next().and_then(|s| s.parse::<i64>().ok()));
    let (h, mi, s) = (t.next()??, t.next()??, t.next()??);
    // Days since 1970-01-01 (Howard Hinnant's civil algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + h * 3600 + mi * 60 + s).ok()
}

/// "now", "5m", "3h", "2d" for `secs` ago.
pub fn ago(secs: u64) -> String {
    match secs {
        0..=59 => "now".into(),
        60..=3599 => format!("{}m", secs / 60),
        3600..=86_399 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86_400),
    }
}

/// "now", "5m", "3h", "2d" since `iso`; `-` when unknown.
pub fn age(iso: Option<&str>, now: u64) -> String {
    let Some(then) = iso.and_then(unix_from_iso) else {
        return "-".into();
    };
    let s = now.saturating_sub(then);
    match s {
        0..=59 => "now".into(),
        60..=3599 => format!("{}m", s / 60),
        3600..=86_399 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_times_are_plain_words() {
        assert_eq!(thousands(194_000), "194,000");
        assert_eq!(thousands(999), "999");
        assert_eq!(took(400), "1s");
        assert_eq!(took(125_000), "2m 5s");
        assert_eq!(clock_iso("nope"), "-");
    }

    #[test]
    fn iso_times_become_ages() {
        assert_eq!(unix_from_iso("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            unix_from_iso("2026-12-10T11:00:00.250Z"),
            Some(1_796_900_400)
        );
        let now = 1_796_900_400;
        assert_eq!(age(Some("2026-12-10T10:55:00Z"), now), "5m");
        assert_eq!(age(Some("2026-12-10T08:00:00Z"), now), "3h");
        assert_eq!(age(Some("2026-12-08T11:00:00Z"), now), "2d");
        assert_eq!(age(None, now), "-");
    }
}
