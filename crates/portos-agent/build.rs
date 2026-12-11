//! Gives `portos-avatar.exe` (the droid's window) the Port OS icon.

include!("../portos-tray/build/icon_res.rs");

fn main() {
    let ico = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/brand/portos.ico");
    embed_icon("portos-avatar", &ico);
}
