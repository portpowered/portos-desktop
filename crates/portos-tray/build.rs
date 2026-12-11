//! Gives `portos-tray.exe` the Port OS icon (`assets/brand/portos.ico`).

include!("build/icon_res.rs");

fn main() {
    let ico = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/brand/portos.ico");
    embed_icon("portos-tray", &ico);
}
