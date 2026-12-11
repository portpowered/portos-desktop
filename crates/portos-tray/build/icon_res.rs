// The Windows exe icon, with no resource compiler: a build script turns an
// `.ico` into a compiled resource file (`.res`, the format `rc.exe` writes)
// and hands it to the linker, which takes `.res` inputs as they are (MSVC
// `link.exe` and `lld-link`). No dependency and no C toolchain beyond the
// linker the build already uses. Other linkers (the GNU toolchain) get no
// icon. Shared by `portos-tray` and `portos-agent` (`portos-avatar`) with
// `include!`.

/// `RT_ICON` and `RT_GROUP_ICON`.
const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
/// `MOVEABLE | PURE | DISCARDABLE`, as `rc.exe` marks icons.
const ICON_FLAGS: u16 = 0x1030;
/// English (United States).
const LANGUAGE: u16 = 0x0409;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(at)?, *b.get(at + 1)?]))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes([*b.get(at)?, *b.get(at + 1)?, *b.get(at + 2)?, *b.get(at + 3)?]))
}

/// One resource: its header (ordinal type and name) and its data, padded
/// to a 4-byte boundary.
fn resource(out: &mut Vec<u8>, kind: u16, name: u16, flags: u16, data: &[u8]) -> Result<(), String> {
    let size = u32::try_from(data.len()).map_err(|_| "resource too large".to_owned())?;
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes()); // header size
    out.extend_from_slice(&[0xFF, 0xFF]);
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&[0xFF, 0xFF]);
    out.extend_from_slice(&name.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // data version
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&LANGUAGE.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // version
    out.extend_from_slice(&0u32.to_le_bytes()); // characteristics
    out.extend_from_slice(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
    Ok(())
}

/// The `.res` bytes for an `.ico` file: one `RT_ICON` per image and the
/// `RT_GROUP_ICON` (name 1) that lists them, which Explorer shows.
fn ico_to_res(ico: &[u8]) -> Result<Vec<u8>, String> {
    let bad = || "not an .ico file".to_owned();
    if u16_at(ico, 0) != Some(0) || u16_at(ico, 2) != Some(1) {
        return Err(bad());
    }
    let count = u16_at(ico, 4).ok_or_else(bad)?;
    // The empty resource every .res file starts with.
    let mut out = vec![0, 0, 0, 0, 32, 0, 0, 0, 0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0, 0];
    out.extend_from_slice(&[0; 16]);
    let mut group = vec![0, 0, 1, 0];
    group.extend_from_slice(&count.to_le_bytes());
    for i in 0..count {
        let entry = 6 + usize::from(i) * 16;
        let head = ico.get(entry..entry + 12).ok_or_else(bad)?;
        let size = u32_at(ico, entry + 8).ok_or_else(bad)?;
        let offset = u32_at(ico, entry + 12).ok_or_else(bad)?;
        let start = usize::try_from(offset).map_err(|_| bad())?;
        let end = start.checked_add(usize::try_from(size).map_err(|_| bad())?).ok_or_else(bad)?;
        let image = ico.get(start..end).ok_or_else(bad)?;
        let id = i + 1;
        resource(&mut out, RT_ICON, id, ICON_FLAGS, image)?;
        // GRPICONDIRENTRY: the ICONDIRENTRY's first 12 bytes, then the ID.
        group.extend_from_slice(head);
        group.extend_from_slice(&id.to_le_bytes());
    }
    resource(&mut out, RT_GROUP_ICON, 1, ICON_FLAGS, &group)?;
    Ok(out)
}

/// Gives the binary `bin` the icon `ico` when building for Windows with an
/// MSVC-style linker; otherwise does nothing.
fn embed_icon(bin: &str, ico: &std::path::Path) {
    println!("cargo:rerun-if-changed={}", ico.display());
    let windows = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows");
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc");
    if !windows || !msvc {
        return;
    }
    let Some(out_dir) = std::env::var_os("OUT_DIR").map(std::path::PathBuf::from) else { return };
    let res = std::fs::read(ico).map_err(|e| format!("cannot read {}: {e}", ico.display())).and_then(|b| ico_to_res(&b));
    match res {
        Ok(bytes) => {
            let path = out_dir.join(format!("{bin}.res"));
            if let Err(e) = std::fs::write(&path, bytes) {
                println!("cargo:warning=no exe icon for {bin}: {e}");
                return;
            }
            println!("cargo:rustc-link-arg-bin={bin}={}", path.display());
        }
        Err(e) => println!("cargo:warning=no exe icon for {bin}: {e}"),
    }
}
