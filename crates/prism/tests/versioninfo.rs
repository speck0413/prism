//! The Windows version resource built for prism.exe and prism-gui.exe is well-formed.
#![allow(dead_code, clippy::type_complexity)]

#[path = "../../../packaging/windows/versioninfo.rs"]
mod versioninfo;

fn u16_at(data: &[u8], at: usize) -> usize {
    usize::from(u16::from_le_bytes([data[at], data[at + 1]]))
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

/// (key, value bytes, children) of the block at `at`, checking the declared length.
fn parse(
    data: &[u8],
    at: usize,
    end: usize,
) -> (String, Vec<u8>, Vec<(String, Vec<u8>, usize)>, usize) {
    let len = u16_at(data, at);
    assert!(at + len <= end, "block overruns its parent");
    let value_len = u16_at(data, at + 2);
    let text = u16_at(data, at + 4) == 1;
    let mut pos = at + 6;
    let mut key = Vec::new();
    while u16_at(data, pos) != 0 {
        key.push(u16::from_le_bytes([data[pos], data[pos + 1]]));
        pos += 2;
    }
    pos = (pos + 2).next_multiple_of(4);
    let value_bytes = if text { value_len * 2 } else { value_len };
    let value = data[pos..pos + value_bytes].to_vec();
    pos = (pos + value_bytes).next_multiple_of(4);
    let mut children = Vec::new();
    while pos < at + len {
        let (k, v, _, _) = parse(data, pos, at + len);
        children.push((k, v, pos));
        pos = (pos + u16_at(data, pos)).next_multiple_of(4);
    }
    (String::from_utf16(&key).unwrap(), value, children, len)
}

fn text(value: &[u8]) -> String {
    let units: Vec<u16> = value
        .chunks(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16(&units)
        .unwrap()
        .trim_end_matches('\0')
        .to_string()
}

#[test]
fn version_resource_carries_the_package_version() {
    let data = versioninfo::version_info("prism-gui", "prism window", "0.1.8");
    let (key, fixed, children, len) = parse(&data, 0, data.len());
    assert_eq!(key, "VS_VERSION_INFO");
    assert_eq!(len, data.len());
    assert_eq!(u32_at(&fixed, 0), 0xfeef04bd);
    // 0.1.8 as major.minor and patch.build
    assert_eq!((u32_at(&fixed, 8), u32_at(&fixed, 12)), (1, 8 << 16));
    assert_eq!((u32_at(&fixed, 16), u32_at(&fixed, 20)), (1, 8 << 16));
    let string_info = children.iter().find(|c| c.0 == "StringFileInfo").unwrap();
    let (_, _, tables, _) = parse(&data, string_info.2, data.len());
    assert_eq!(tables[0].0, "040904B0");
    let (_, _, strings, _) = parse(&data, tables[0].2, data.len());
    let get = |name: &str| {
        text(
            &strings
                .iter()
                .find(|s| s.0 == name)
                .unwrap_or_else(|| panic!("{name}"))
                .1,
        )
    };
    assert_eq!(get("FileVersion"), "0.1.8");
    assert_eq!(get("ProductVersion"), "0.1.8");
    assert_eq!(get("FileDescription"), "prism window");
    assert_eq!(get("OriginalFilename"), "prism-gui.exe");
}

#[test]
fn both_build_scripts_embed_it() {
    let script = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../packaging/windows/icon.rs"
    ))
    .unwrap();
    assert!(script.contains("versioninfo::version_info"));
}
