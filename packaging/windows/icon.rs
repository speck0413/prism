//! Shared Cargo build script for the two executables. MSVC and lld-link both
//! accept .res files directly, even on a build host without rc.exe.
//! It also adds the version resource (FileVersion, ProductVersion) from the package version.
//! prism.ico is the web app's icon.svg at 16, 24, 32, 48, 64, 128 and 256 px.
//! It also gives the main thread the 8 MiB stack it has on Linux and macOS: Windows gives 1 MiB,
//! and a debug build's command-line parser alone takes most of that.
use std::{env, fs, path::PathBuf};

#[path = "versioninfo.rs"]
mod versioninfo;

// Win32 RESOURCEHEADER with ordinal type and name, language neutral, DWORD aligned.
fn resource(out: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(32u32.to_le_bytes());
    for ordinal in [kind, id] {
        out.extend(0xffffu16.to_le_bytes());
        out.extend(ordinal.to_le_bytes());
    }
    out.extend([0; 16]);
    out.extend(data);
    out.resize(out.len().next_multiple_of(4), 0);
}

fn main() {
    println!("cargo:rerun-if-changed=../../packaging/windows/prism.ico");
    println!("cargo:rerun-if-changed=../../packaging/windows/versioninfo.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return;
    }
    println!("cargo:rustc-link-arg-bins=/STACK:8388608");
    let ico = include_bytes!("prism.ico");
    let count = u16::from_le_bytes([ico[4], ico[5]]);
    let mut res = Vec::new();
    resource(&mut res, 0, 0, &[]); // required empty first record
    let mut group = ico[..6].to_vec();
    for id in 1..=count {
        let entry = &ico[6 + 16 * usize::from(id - 1)..];
        let size = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
        let start = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
        // RT_ICON
        resource(&mut res, 3, id, &ico[start..start + size]);
        // A group entry replaces the ICO file offset with the image's resource ID.
        group.extend(&entry[..12]);
        group.extend(id.to_le_bytes());
    }
    resource(&mut res, 14, 1, &group); // RT_GROUP_ICON
                                       // The window's package is prism-egui; its program is prism-gui.
    let (name, description) = match env::var("CARGO_PKG_NAME").unwrap().as_str() {
        "prism-egui" => ("prism-gui", "prism window"),
        _ => ("prism", "prism command line"),
    };
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    // RT_VERSION
    resource(
        &mut res,
        16,
        1,
        &versioninfo::version_info(name, description, &version),
    );
    let path = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("prism.res");
    fs::write(&path, res).unwrap();
    println!("cargo:rustc-link-arg-bins={}", path.display());
}
