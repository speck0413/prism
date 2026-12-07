//! Minimal `---` frontmatter: `key: value` lines, no nesting.

use std::collections::BTreeMap;

/// Split `text` into frontmatter fields and the body after the closing `---`.
/// Text without a frontmatter block yields no fields and the whole text as body.
pub fn parse(text: &str) -> (BTreeMap<String, String>, &str) {
    let mut fields = BTreeMap::new();
    let Some(rest) = text.strip_prefix("---\n") else {
        return (fields, text);
    };
    let mut consumed = 0;
    for line in rest.split_inclusive('\n') {
        consumed += line.len();
        if line.trim_end() == "---" {
            return (fields, rest[consumed..].trim_start_matches('\n'));
        }
        if let Some((key, value)) = line.split_once(':') {
            fields.insert(key.trim().to_string(), unquote(value.trim()).to_string());
        }
    }
    (BTreeMap::new(), text)
}

fn unquote(value: &str) -> &str {
    let bytes = value.as_bytes();
    let quoted = bytes.len() >= 2
        && (bytes[0] == b'"' || bytes[0] == b'\'')
        && bytes[bytes.len() - 1] == bytes[0];
    if quoted {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fields_and_body() {
        let (f, body) = parse("---\nname: x\ndescription: \"a: b\"\n---\n\nbody\nmore\n");
        assert_eq!(f["name"], "x");
        assert_eq!(f["description"], "a: b");
        assert_eq!(body, "body\nmore\n");
    }

    #[test]
    fn no_frontmatter_is_all_body() {
        let (f, body) = parse("just text");
        assert!(f.is_empty());
        assert_eq!(body, "just text");
    }

    #[test]
    fn unterminated_block_is_all_body() {
        let (f, body) = parse("---\nname: x\n");
        assert!(f.is_empty());
        assert_eq!(body, "---\nname: x\n");
    }
}
