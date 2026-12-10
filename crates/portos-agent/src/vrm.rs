//! Checks a custom droid model: a VRM is a glTF binary (`.glb`) that
//! declares the VRM 0.x (`VRM`) or 1.0 (`VRMC_vrm`) extension.

use std::io::Read;
use std::path::Path;

use portos_jsonrpc::{RpcError, error_codes};
use serde_json::Value;

use crate::settings::typed;

/// Echo's limit for a pack's model (ADR 0054).
pub const MAX_BYTES: u64 = 48 * 1024 * 1024;

const GLB_MAGIC: &[u8; 4] = b"glTF";
const CHUNK_JSON: u32 = 0x4E4F_534A;

fn invalid(message: impl Into<String>) -> RpcError {
    typed(error_codes::INVALID_CONFIG, "VRM_INVALID", message)
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    let mut b = [0u8; 4];
    b.copy_from_slice(&bytes[at..at + 4]);
    u32::from_le_bytes(b)
}

/// Checks the model at `path` and returns its size in bytes.
pub fn check(path: &Path) -> Result<u64, RpcError> {
    let meta = std::fs::metadata(path)
        .map_err(|e| typed(error_codes::INVALID_CONFIG, "VRM_NOT_FOUND", format!("cannot read {}: {e}", path.display())))?;
    let size = meta.len();
    if size > MAX_BYTES {
        return Err(typed(
            error_codes::INVALID_CONFIG,
            "VRM_TOO_LARGE",
            format!("{} is {size} bytes; a model may be at most {MAX_BYTES}", path.display()),
        ));
    }
    let mut file = std::fs::File::open(path).map_err(|e| invalid(format!("cannot open {}: {e}", path.display())))?;
    let mut header = [0u8; 20];
    file.read_exact(&mut header).map_err(|_| invalid(format!("{} is not a glTF binary", path.display())))?;
    if &header[..4] != GLB_MAGIC || u32_at(&header, 4) != 2 {
        return Err(invalid(format!("{} is not a glTF 2 binary (.glb/.vrm)", path.display())));
    }
    let json_len = u64::from(u32_at(&header, 12));
    if u32_at(&header, 16) != CHUNK_JSON || json_len > size {
        return Err(invalid(format!("{} has no glTF JSON chunk", path.display())));
    }
    let mut json = Vec::new();
    file.take(json_len).read_to_end(&mut json).map_err(|e| invalid(format!("cannot read {}: {e}", path.display())))?;
    let doc: Value = serde_json::from_slice(&json).map_err(|_| invalid(format!("{} has a malformed glTF JSON chunk", path.display())))?;
    let used = doc.get("extensionsUsed").and_then(Value::as_array).cloned().unwrap_or_default();
    if !used.iter().filter_map(Value::as_str).any(|e| e == "VRM" || e == "VRMC_vrm") {
        return Err(invalid(format!("{} is glTF but not a VRM model (no VRM or VRMC_vrm extension)", path.display())));
    }
    Ok(size)
}

/// A minimal VRM file's bytes: a glTF binary declaring `extension`. Tests only.
#[doc(hidden)]
#[must_use]
pub fn sample(extension: &str) -> Vec<u8> {
    let mut json = serde_json::json!({"asset": {"version": "2.0"}, "extensionsUsed": [extension]}).to_string().into_bytes();
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }
    let json_len = u32::try_from(json.len()).unwrap_or(0);
    let total = 12 + 8 + json_len;
    let mut out = Vec::new();
    out.extend_from_slice(GLB_MAGIC);
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&total.to_le_bytes());
    out.extend_from_slice(&json_len.to_le_bytes());
    out.extend_from_slice(&CHUNK_JSON.to_le_bytes());
    out.extend_from_slice(&json);
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn reason(e: &RpcError) -> String {
        e.data.as_ref().and_then(|d| d.get("reason")).and_then(Value::as_str).unwrap_or_default().to_owned()
    }

    #[test]
    fn vrm_accepts_glb_with_vrm_extension() {
        let dir = tempfile::tempdir().unwrap();
        for ext in ["VRM", "VRMC_vrm"] {
            let p = dir.path().join(format!("{ext}.vrm"));
            std::fs::write(&p, sample(ext)).unwrap();
            assert!(check(&p).unwrap() > 20);
        }
    }

    #[test]
    fn vrm_rejects_non_glb() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.vrm");
        std::fs::write(&p, b"not a model at all, really").unwrap();
        assert_eq!(reason(&check(&p).unwrap_err()), "VRM_INVALID");
        std::fs::write(&p, sample("KHR_materials_unlit")).unwrap();
        assert_eq!(reason(&check(&p).unwrap_err()), "VRM_INVALID");
        assert_eq!(reason(&check(&dir.path().join("missing.vrm")).unwrap_err()), "VRM_NOT_FOUND");
    }

    #[test]
    fn vrm_rejects_too_large() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("big.vrm");
        let f = std::fs::File::create(&p).unwrap();
        f.set_len(MAX_BYTES + 1).unwrap();
        assert_eq!(reason(&check(&p).unwrap_err()), "VRM_TOO_LARGE");
    }
}
