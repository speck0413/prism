//! Number and text formatting shared by the views (UI-85: one formatting helper, no `Intl`).

/// `6000` -> `6,000`.
pub fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A cost: the one formatter every window uses (sub-cent costs stay visible).
pub fn usd(v: f64) -> String {
    harness_core::text::usd(v)
}

/// A percentage with one decimal.
pub fn percent(p: f64) -> String {
    format!("{p:.1}%")
}

/// `1500` ms -> `1.5 s`.
pub fn duration_ms(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        format!("{:.1} s", ms as f64 / 1000.0)
    } else {
        format!("{} min {} s", ms / 60_000, (ms % 60_000) / 1000)
    }
}

/// The last path component, for a folder button.
pub fn folder_name(path: &std::path::Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// A message of one line for a status line: cut at `max` characters.
pub fn clip(text: &str, max: usize) -> String {
    let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= max {
        one
    } else {
        format!(
            "{}…",
            one.chars().take(max.saturating_sub(1)).collect::<String>()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_grouped_and_costs_have_two_decimals() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(6000), "6,000");
        assert_eq!(thousands(1_234_567), "1,234,567");
        assert_eq!(usd(0.3), "$0.30");
        assert_eq!(percent(3.0), "3.0%");
        assert_eq!(duration_ms(1500), "1.5 s");
        assert_eq!(clip("a  b\nc", 10), "a b c");
        assert_eq!(clip("abcdefghij", 5), "abcd…");
    }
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

/// A time before 2001 is a missing time (an unset field reads as 0), never a real one.
pub fn is_real_time(unix: u64) -> bool {
    unix >= 1_000_000_000
}

/// "just now", "5 min ago", "3 h ago", "2 days ago"; "—" for a missing time.
pub fn ago(now: u64, then: u64) -> String {
    if !is_real_time(then) {
        return "—".into();
    }
    let s = now.saturating_sub(then);
    match s {
        0..=44 => "just now".into(),
        45..=3599 => format!("{} min ago", (s / 60).max(1)),
        3600..=86_399 => format!("{} h ago", s / 3600),
        _ => {
            let d = s / 86_400;
            format!("{d} day{} ago", if d == 1 { "" } else { "s" })
        }
    }
}

#[cfg(test)]
mod time_tests {
    use super::*;

    #[test]
    fn iso_times_parse_and_read_as_relative() {
        assert_eq!(unix_from_iso("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(unix_from_iso("2026-12-05T10:00:00Z"), Some(1_796_464_800));
        assert_eq!(unix_from_iso("nonsense"), None);
        assert_eq!(ago(1_800_000_010, 1_800_000_000), "just now");
        assert_eq!(ago(1_800_000_000, 1_799_999_700), "5 min ago");
        assert_eq!(ago(1_800_010_000, 1_800_002_800), "2 h ago");
        assert_eq!(ago(1_800_200_000, 1_800_027_200), "2 days ago");
        // A zero or tiny time is missing, never "20792 days ago".
        assert_eq!(ago(1_800_000_000, 0), "—");
        assert_eq!(ago(1_800_000_000, 1), "—");
    }
}
