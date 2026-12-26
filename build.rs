//! Embeds the icon and the manifest: visual styles v6, per-monitor DPI, long paths. Loads WinHTTP
//! only when used.
use std::{env, fs, path::Path};

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;

fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    let dir = env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{dir}\\app.manifest");
    // Only the update check needs it, long after the window is up.
    println!("cargo:rustc-link-arg-bins=/DELAYLOAD:winhttp.dll");
    println!("cargo:rustc-link-arg-bins=delayimp.lib");

    let icon = fs::read(Path::new(&dir).join("assets/icon.ico")).expect("assets/icon.ico");
    let out = Path::new(&env::var("OUT_DIR").expect("cargo sets OUT_DIR")).join("icon.res");
    fs::write(&out, compile_icon(&icon)).expect("OUT_DIR is writable");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

/// Turns an .ico file into what `rc.exe` would make of it, which spares a dependency.
fn compile_icon(ico: &[u8]) -> Vec<u8> {
    let count = u16::from_le_bytes([ico[4], ico[5]]);
    // A 32-bit resource file starts with an empty entry.
    let mut res = Vec::new();
    add_resource(&mut res, 0, 0, &[]);
    let mut group = ico[..6].to_vec();
    for (id, entry) in (1..=count).zip(ico[6..].as_chunks::<16>().0) {
        let number = |at: usize| {
            u32::from_le_bytes(entry[at..at + 4].try_into().expect("four bytes")) as usize
        };
        let (size, offset) = (number(8), number(12));
        add_resource(&mut res, RT_ICON, id, &ico[offset..offset + size]);
        // The same entry, with the image's resource number in place of its offset.
        group.extend_from_slice(&entry[..12]);
        group.extend_from_slice(&id.to_le_bytes());
    }
    add_resource(&mut res, RT_GROUP_ICON, 1, &group);
    res
}

fn add_resource(res: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    const HEADER: u32 = 32;
    const DISCARDABLE_PURE_MOVEABLE: u16 = 0x1030;
    let flags = if kind == 0 {
        0
    } else {
        DISCARDABLE_PURE_MOVEABLE
    };
    res.extend((data.len() as u32).to_le_bytes());
    res.extend(HEADER.to_le_bytes());
    // 0xffff announces a number where a name could be.
    for part in [0xffff, kind, 0xffff, id] {
        res.extend(part.to_le_bytes());
    }
    res.extend(0u32.to_le_bytes()); // data version
    res.extend(flags.to_le_bytes());
    res.extend(0u16.to_le_bytes()); // language
    res.extend([0; 8]); // version and characteristics
    res.extend(data);
    res.resize(res.len().next_multiple_of(4), 0);
}
