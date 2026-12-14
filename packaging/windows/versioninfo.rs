//! The RT_VERSION resource for prism.exe and prism-gui.exe (what Explorer shows
//! under Properties > Details). Shared by the build script (icon.rs) and by a test.

fn utf16z(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn pad4(out: &mut Vec<u8>) {
    out.resize(out.len().next_multiple_of(4), 0);
}

/// One VS_VERSIONINFO-style block: length, value length, type, key, value, children.
fn block(key: &str, text: bool, value_len: u16, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![0; 2];
    out.extend(value_len.to_le_bytes());
    out.extend(u16::from(text).to_le_bytes());
    out.extend(utf16z(key));
    pad4(&mut out);
    out.extend(value);
    for child in children {
        pad4(&mut out);
        out.extend(child);
    }
    let len = out.len() as u16;
    out[..2].copy_from_slice(&len.to_le_bytes());
    out
}

fn string(key: &str, value: &str) -> Vec<u8> {
    let data = utf16z(value);
    block(key, true, (data.len() / 2) as u16, &data, &[])
}

/// `version` is "major.minor.patch" (a pre-release suffix is ignored).
pub fn version_info(name: &str, description: &str, version: &str) -> Vec<u8> {
    let mut nums = version
        .split(|c: char| !c.is_ascii_digit())
        .map(|part| part.parse::<u16>().unwrap_or(0));
    let (major, minor, patch) = (
        nums.next().unwrap_or(0),
        nums.next().unwrap_or(0),
        nums.next().unwrap_or(0),
    );
    let (high, low) = (
        u32::from(major) << 16 | u32::from(minor),
        u32::from(patch) << 16,
    );
    let mut fixed = Vec::new();
    for word in [
        0xfeef04bd_u32, // signature
        0x0001_0000,    // structure version
        high,
        low, // file version
        high,
        low, // product version
        0x3f,
        0,
        0x0004_0004, // VOS_NT_WINDOWS32
        1,           // VFT_APP
        0,
        0,
        0,
    ] {
        fixed.extend(word.to_le_bytes());
    }
    let file_name = format!("{name}.exe");
    let strings = [
        string("CompanyName", "speck0413"),
        string("FileDescription", description),
        string("FileVersion", version),
        string("InternalName", name),
        string("LegalCopyright", "Copyright (c) speck0413"),
        string("OriginalFilename", &file_name),
        string("ProductName", "prism"),
        string("ProductVersion", version),
    ];
    // English (US), Unicode code page.
    let table = block("040904B0", true, 0, &[], &strings);
    let translation = block("Translation", false, 4, &[0x09, 0x04, 0xb0, 0x04], &[]);
    block(
        "VS_VERSION_INFO",
        false,
        fixed.len() as u16,
        &fixed,
        &[
            block("StringFileInfo", true, 0, &[], &[table]),
            block("VarFileInfo", true, 0, &[], &[translation]),
        ],
    )
}
