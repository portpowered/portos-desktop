#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use portos_jsonrpc::error_codes;
use sha2::{Digest, Sha256};

use super::{Limits, MediaStore};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot really an image, but the right leading bytes";

fn sha(bytes: &[u8]) -> String {
    super::hex(&Sha256::digest(bytes))
}

fn reason(e: &portos_jsonrpc::RpcError) -> Option<&str> {
    e.data.as_ref().and_then(|d| d.get("reason")).and_then(|r| r.as_str())
}

fn store(dir: &tempfile::TempDir, limits: Limits) -> MediaStore {
    MediaStore::open(dir.path().join("media"), limits).unwrap()
}

/// Writes `bytes` to a new destination and commits it.
fn put(s: &MediaStore, instance: &str, bytes: &[u8]) -> Result<portos_domain::protocol::MediaObject, portos_jsonrpc::RpcError> {
    let created = s.create(instance, "image/png", bytes.len() as u64)?;
    std::fs::write(&created.path, bytes).unwrap();
    s.commit(instance, &created.media_id, &sha(bytes))
}

#[test]
fn a_written_and_committed_object_can_be_read_back_by_id_or_url() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir, Limits::default());
    let created = s.create("cu", "image/png", PNG.len() as u64).unwrap();
    assert_eq!(std::fs::metadata(&created.path).unwrap().len(), 0, "a new, empty destination");
    assert!(created.path.starts_with(dir.path().join("media").join("pending").to_str().unwrap()));
    std::fs::write(&created.path, PNG).unwrap();
    let object = s.commit("cu", &created.media_id, &sha(PNG).to_uppercase()).unwrap();
    assert_eq!((object.mime_type.as_str(), object.byte_length), ("image/png", PNG.len() as u64));
    assert_eq!(object.url, format!("portos-media:{}", created.media_id));
    assert_eq!(object.sha256, sha(PNG));
    for id in [object.media_id.as_str(), object.url.as_str()] {
        let (got, bytes) = s.get(id).unwrap();
        assert_eq!((got, bytes.as_slice()), (object.clone(), PNG));
    }
    assert!(!std::path::Path::new(&created.path).exists(), "the destination moved into the store");
    // Committing twice finds nothing waiting.
    assert_eq!(s.commit("cu", &created.media_id, &sha(PNG)).unwrap_err().code, error_codes::NOT_FOUND);
}

#[test]
fn only_allowed_types_and_sizes_are_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir, Limits { max_object: 100, ..Limits::default() });
    let e = s.create("cu", "text/html", 10).unwrap_err();
    assert_eq!((e.code, reason(&e)), (error_codes::UNSUPPORTED, Some("MEDIA_TYPE_NOT_ALLOWED")));
    for size in [0, 101] {
        let e = s.create("cu", "image/png", size).unwrap_err();
        assert_eq!((e.code, reason(&e)), (error_codes::UNSUPPORTED, Some("MEDIA_TOO_LARGE")), "{size}");
    }
}

#[test]
fn a_commit_is_checked_against_what_was_declared() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir, Limits::default());
    let mismatch = |write: &[u8], declared_len: usize, hash: String| {
        let created = s.create("cu", "image/png", declared_len as u64).unwrap();
        std::fs::write(&created.path, write).unwrap();
        let e = s.commit("cu", &created.media_id, &hash).unwrap_err();
        assert!(!std::path::Path::new(&created.path).exists(), "a failed commit removes the destination");
        (e.code, reason(&e).map(str::to_owned), e.message)
    };
    let (code, why, msg) = mismatch(PNG, PNG.len() + 1, sha(PNG));
    assert_eq!((code, why.as_deref()), (error_codes::INVALID_PARAMS, Some("MEDIA_MISMATCH")));
    assert!(msg.contains("declared"), "{msg}");
    let (_, why, msg) = mismatch(PNG, PNG.len(), sha(b"other"));
    assert_eq!(why.as_deref(), Some("MEDIA_MISMATCH"));
    assert!(msg.contains("SHA-256"), "{msg}");
    let html = b"<html>not an image at all</html>";
    let (_, why, msg) = mismatch(html, html.len(), sha(html));
    assert_eq!(why.as_deref(), Some("MEDIA_MISMATCH"));
    assert!(msg.contains("image/png"), "{msg}");
}

#[test]
fn only_the_instance_that_created_a_destination_commits_it() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir, Limits::default());
    let created = s.create("cu", "image/png", PNG.len() as u64).unwrap();
    std::fs::write(&created.path, PNG).unwrap();
    assert_eq!(s.commit("lights", &created.media_id, &sha(PNG)).unwrap_err().code, error_codes::DENIED);
    s.commit("cu", &created.media_id, &sha(PNG)).unwrap();
}

#[cfg(unix)]
#[test]
fn a_destination_replaced_by_a_link_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir, Limits::default());
    let outside = dir.path().join("secret.png");
    std::fs::write(&outside, PNG).unwrap();
    let created = s.create("cu", "image/png", PNG.len() as u64).unwrap();
    std::fs::remove_file(&created.path).unwrap();
    std::os::unix::fs::symlink(&outside, &created.path).unwrap();
    let e = s.commit("cu", &created.media_id, &sha(PNG)).unwrap_err();
    assert_eq!(reason(&e), Some("MEDIA_MISMATCH"));
    assert!(outside.exists(), "the link target is not touched");
}

#[test]
fn ids_that_are_not_media_ids_never_reach_the_file_system() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir, Limits::default());
    std::fs::write(dir.path().join("media").join("objects").join("x"), PNG).unwrap();
    for id in ["../objects/x", "x", "portos-media:..", "", "ABCDEF0123456789ABCDEF0123456789"] {
        assert_eq!(s.get(id).unwrap_err().code, error_codes::NOT_FOUND, "{id:?}");
    }
}

#[test]
fn each_instance_has_a_quota_and_forgetting_it_frees_the_space() {
    let dir = tempfile::tempdir().unwrap();
    let quota = PNG.len() as u64 * 2;
    let s = store(&dir, Limits { quota_per_instance: quota, ..Limits::default() });
    let first = put(&s, "cu", PNG).unwrap();
    // A pending destination counts too.
    let _waiting = s.create("cu", "image/png", PNG.len() as u64).unwrap();
    let e = s.create("cu", "image/png", 1).unwrap_err();
    assert_eq!((e.code, reason(&e)), (error_codes::OVERLOADED, Some("MEDIA_QUOTA_EXCEEDED")));
    put(&s, "other", PNG).expect("another instance has its own quota");

    s.forget_instance("cu");
    assert_eq!(s.get(&first.media_id).unwrap_err().code, error_codes::NOT_FOUND);
    put(&s, "cu", PNG).unwrap();
    put(&s, "cu", PNG).unwrap();
}

#[test]
fn objects_expire_and_uncommitted_destinations_are_removed() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir, Limits { ttl: Duration::ZERO, pending_ttl: Duration::ZERO, ..Limits::default() });
    let object = put(&s, "cu", PNG).unwrap();
    assert_eq!(s.get(&object.media_id).unwrap_err().code, error_codes::NOT_FOUND, "expired at once");
    assert!(!dir.path().join("media").join("objects").join(&object.media_id).exists());

    let abandoned = s.create("cu", "image/png", PNG.len() as u64).unwrap();
    s.sweep();
    assert!(!std::path::Path::new(&abandoned.path).exists());
    assert_eq!(s.commit("cu", &abandoned.media_id, &sha(PNG)).unwrap_err().code, error_codes::NOT_FOUND);
}

#[test]
fn the_next_runtime_starts_with_an_empty_store() {
    let dir = tempfile::tempdir().unwrap();
    let (object, left) = {
        let s = store(&dir, Limits::default());
        let object = put(&s, "cu", PNG).unwrap();
        let left = s.create("cu", "image/png", 5).unwrap();
        std::fs::write(&left.path, b"half").unwrap();
        (object, left)
    };
    let s = store(&dir, Limits::default());
    assert_eq!(s.get(&object.url).unwrap_err().code, error_codes::NOT_FOUND);
    assert!(!std::path::Path::new(&left.path).exists());
    for sub in ["pending", "objects"] {
        assert_eq!(std::fs::read_dir(dir.path().join("media").join(sub)).unwrap().count(), 0, "{sub}");
    }
}
