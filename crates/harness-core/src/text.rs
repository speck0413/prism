//! Text read for exact comparison or rendering is read with LF line endings, whatever the file
//! has: a template or agent edited on Windows (CRLF), or a checkout that converted the repo's
//! files, must behave the same as the LF original.

use std::path::Path;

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
