//! The host's media store (architecture plan §10, media contract).
//!
//! Stdio is the control plane, so a worker does not send large images in a
//! frame. It asks for a destination with `media/create` (type and exact
//! size), writes the bytes to the new, empty, host-owned file it gets back,
//! and calls `media/commit` with their SHA-256. The host then checks that
//! the file is still a regular file in its directory, that its size, hash
//! and leading bytes match, and that the worker committing it is the one
//! that created it, before it becomes a media object with a
//! `portos-media:<id>` URL. Local clients read objects with the local API's
//! `media/get`.
//!
//! Objects expire (default 15 minutes), each instance has a quota, and a
//! destination that is never committed is removed. Nothing here leaves the
//! home: the store has no network access and no diagnostic upload.
//!
//! Layout under the root (`<home>/private/media`): `pending/<id>` while a
//! worker writes, `objects/<id>` once committed. The index (owner, type,
//! deadline) is in memory: media lives only as long as the runtime, and
//! the next runtime on the home starts with an empty store.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use portos_domain::protocol::{MEDIA_URL_SCHEME, MediaCreateResult, MediaObject};
use portos_jsonrpc::{RpcError, error_codes};
use serde_json::json;
use sha2::{Digest, Sha256};

/// Bounds on what the store keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Largest single object.
    pub max_object: u64,
    /// Bytes one instance may hold, committed and pending together.
    pub quota_per_instance: u64,
    /// How long a committed object lives.
    pub ttl: Duration,
    /// How long a worker has to write and commit.
    pub pending_ttl: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_object: 32 * 1024 * 1024,
            quota_per_instance: 256 * 1024 * 1024,
            ttl: Duration::from_mins(15),
            pending_ttl: Duration::from_mins(2),
        }
    }
}

/// Media types a worker may store, with the leading bytes each must have.
const ALLOWED: &[(&str, &[&[u8]])] =
    &[("image/png", &[b"\x89PNG\r\n\x1a\n"]), ("image/jpeg", &[b"\xff\xd8\xff"]), ("image/webp", &[b"RIFF"])];

fn fail(code: i64, reason: &str, message: impl Into<String>) -> RpcError {
    RpcError::new(code, message).with_data("reason", json!(reason))
}

fn io_error(what: &str, e: &io::Error) -> RpcError {
    RpcError::internal(format!("media store: {what}: {e}"))
}

struct Pending {
    instance_id: String,
    mime_type: String,
    byte_length: u64,
    created: Instant,
}

struct Committed {
    instance_id: String,
    object: MediaObject,
    /// Monotonic, so a wall-clock change cannot stretch retention (F30).
    deadline: Instant,
}

#[derive(Default)]
struct Index {
    pending: HashMap<String, Pending>,
    objects: HashMap<String, Committed>,
}

pub struct MediaStore {
    root: PathBuf,
    limits: Limits,
    index: Mutex<Index>,
}

/// Media IDs are 32 lowercase hex characters; anything else is never a
/// file name here.
fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl MediaStore {
    /// Opens the store at `root`, creating it, and removes everything a
    /// previous run left: media is ephemeral and lives only as long as the
    /// runtime that stored it. Only the runtime that owns the home (holds
    /// its lock) may open it.
    pub fn open(root: impl Into<PathBuf>, limits: Limits) -> io::Result<Self> {
        let root = root.into();
        for dir in ["pending", "objects"] {
            let dir = root.join(dir);
            if dir.exists() {
                fs::remove_dir_all(&dir)?;
            }
            fs::create_dir_all(&dir)?;
        }
        Ok(Self { root, limits, index: Mutex::new(Index::default()) })
    }

    #[must_use]
    pub fn limits(&self) -> Limits {
        self.limits
    }

    fn index(&self) -> MutexGuard<'_, Index> {
        self.index.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn pending_path(&self, id: &str) -> PathBuf {
        self.root.join("pending").join(id)
    }

    fn object_path(&self, id: &str) -> PathBuf {
        self.root.join("objects").join(id)
    }

    /// Removes expired objects and destinations not committed in time.
    pub fn sweep(&self) {
        let now = Instant::now();
        let (late, expired) = {
            let mut index = self.index();
            let late: Vec<String> =
                index.pending.iter().filter(|(_, p)| p.created + self.limits.pending_ttl <= now).map(|(id, _)| id.clone()).collect();
            let expired: Vec<String> = index.objects.iter().filter(|(_, c)| c.deadline <= now).map(|(id, _)| id.clone()).collect();
            for id in &late {
                index.pending.remove(id);
            }
            for id in &expired {
                index.objects.remove(id);
            }
            (late, expired)
        };
        for id in late {
            let _ = fs::remove_file(self.pending_path(&id));
        }
        for id in expired {
            let _ = fs::remove_file(self.object_path(&id));
        }
    }

    /// `media/create`: a new, empty destination for `byte_length` bytes of
    /// `mime_type`, owned by `instance_id`.
    pub fn create(&self, instance_id: &str, mime_type: &str, byte_length: u64) -> Result<MediaCreateResult, RpcError> {
        self.sweep();
        if !ALLOWED.iter().any(|(m, _)| *m == mime_type) {
            let allowed: Vec<&str> = ALLOWED.iter().map(|(m, _)| *m).collect();
            return Err(fail(
                error_codes::UNSUPPORTED,
                "MEDIA_TYPE_NOT_ALLOWED",
                format!("media type {mime_type:?} is not stored; use one of {}", allowed.join(", ")),
            ));
        }
        if byte_length == 0 || byte_length > self.limits.max_object {
            return Err(fail(
                error_codes::UNSUPPORTED,
                "MEDIA_TOO_LARGE",
                format!("a media object must be 1 to {} bytes, not {byte_length}", self.limits.max_object),
            ));
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        let path = self.pending_path(&id);
        {
            // Checked and reserved under one lock, so concurrent creates
            // cannot overshoot the quota together.
            let mut index = self.index();
            let held: u64 = index.objects.values().filter(|c| c.instance_id == instance_id).map(|c| c.object.byte_length).sum::<u64>()
                + index.pending.values().filter(|p| p.instance_id == instance_id).map(|p| p.byte_length).sum::<u64>();
            if held + byte_length > self.limits.quota_per_instance {
                return Err(fail(
                    error_codes::OVERLOADED,
                    "MEDIA_QUOTA_EXCEEDED",
                    format!("instance {instance_id:?} holds {held} bytes of media; the limit is {}", self.limits.quota_per_instance),
                ));
            }
            index.pending.insert(
                id.clone(),
                Pending { instance_id: instance_id.to_owned(), mime_type: mime_type.to_owned(), byte_length, created: Instant::now() },
            );
        }
        if let Err(e) = fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            self.index().pending.remove(&id);
            return Err(io_error("cannot create a destination", &e));
        }
        Ok(MediaCreateResult { media_id: id, path: path.display().to_string() })
    }

    /// `media/commit`: verifies the destination and makes it an object. A
    /// destination that fails a check is removed; the worker starts again.
    pub fn commit(&self, instance_id: &str, media_id: &str, sha256: &str) -> Result<MediaObject, RpcError> {
        let pending = {
            let mut index = self.index();
            match index.pending.get(media_id) {
                None => return Err(RpcError::new(error_codes::NOT_FOUND, format!("no media destination {media_id:?} is waiting"))),
                Some(p) if p.instance_id != instance_id => {
                    return Err(RpcError::new(error_codes::DENIED, format!("media {media_id:?} belongs to another instance")));
                }
                Some(_) => {}
            }
            index.pending.remove(media_id)
        };
        let Some(pending) = pending else { return Err(RpcError::internal("media destination vanished")) };
        let path = self.pending_path(media_id);
        if let Err(e) = verify(&path, &pending, sha256) {
            let _ = fs::remove_file(&path);
            return Err(e);
        }
        fs::rename(&path, self.object_path(media_id)).map_err(|e| io_error("cannot keep the object", &e))?;
        // The wall clock only stamps the result; expiry uses `deadline`.
        let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let object = MediaObject {
            media_id: media_id.to_owned(),
            mime_type: pending.mime_type,
            byte_length: pending.byte_length,
            sha256: sha256.to_ascii_lowercase(),
            url: format!("{MEDIA_URL_SCHEME}{media_id}"),
            expires_at: stamp + self.limits.ttl.as_secs(),
        };
        let committed =
            Committed { instance_id: instance_id.to_owned(), object: object.clone(), deadline: Instant::now() + self.limits.ttl };
        self.index().objects.insert(media_id.to_owned(), committed);
        Ok(object)
    }

    /// A committed, unexpired object and its bytes. `id` may be the bare ID
    /// or its `portos-media:` URL.
    pub fn get(&self, id: &str) -> Result<(MediaObject, Vec<u8>), RpcError> {
        self.sweep();
        let id = id.strip_prefix(MEDIA_URL_SCHEME).unwrap_or(id);
        let missing = || RpcError::new(error_codes::NOT_FOUND, format!("no media object {id:?}; it may have expired"));
        if !valid_id(id) {
            return Err(missing());
        }
        let object = self.index().objects.get(id).map(|c| c.object.clone()).ok_or_else(missing)?;
        let bytes = fs::read(self.object_path(id)).map_err(|_| missing())?;
        Ok((object, bytes))
    }

    /// Removes everything an instance stored, committed or not: for an
    /// instance that is removed or whose sharing is revoked.
    pub fn forget_instance(&self, instance_id: &str) {
        let (pending, objects) = {
            let mut index = self.index();
            let pending: Vec<String> =
                index.pending.iter().filter(|(_, p)| p.instance_id == instance_id).map(|(id, _)| id.clone()).collect();
            let objects: Vec<String> =
                index.objects.iter().filter(|(_, c)| c.instance_id == instance_id).map(|(id, _)| id.clone()).collect();
            for id in &pending {
                index.pending.remove(id);
            }
            for id in &objects {
                index.objects.remove(id);
            }
            (pending, objects)
        };
        for id in pending {
            let _ = fs::remove_file(self.pending_path(&id));
        }
        for id in objects {
            let _ = fs::remove_file(self.object_path(&id));
        }
    }
}

/// The destination is still a regular file (not replaced by a link), of
/// the declared size, with the declared hash and the type's leading bytes.
fn verify(path: &Path, pending: &Pending, sha256: &str) -> Result<(), RpcError> {
    let mismatch = |what: String| fail(error_codes::INVALID_PARAMS, "MEDIA_MISMATCH", what);
    let meta = fs::symlink_metadata(path).map_err(|e| io_error("cannot read the destination", &e))?;
    if !meta.file_type().is_file() {
        return Err(mismatch("the media destination is no longer a regular file".into()));
    }
    if meta.len() != pending.byte_length {
        return Err(mismatch(format!("the worker wrote {} bytes but declared {}", meta.len(), pending.byte_length)));
    }
    let mut file = fs::File::open(path).map_err(|e| io_error("cannot read the destination", &e))?;
    let mut hasher = Sha256::new();
    let mut head = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| io_error("cannot read the destination", &e))?;
        if n == 0 {
            break;
        }
        if head.len() < 16 {
            head.extend_from_slice(&buf[..n.min(16 - head.len())]);
        }
        hasher.update(&buf[..n]);
    }
    let digest = hex(&hasher.finalize());
    if !digest.eq_ignore_ascii_case(sha256) {
        return Err(mismatch("the media bytes do not match their SHA-256".into()));
    }
    let magic_ok =
        ALLOWED.iter().find(|(m, _)| *m == pending.mime_type).is_some_and(|(_, magics)| magics.iter().any(|magic| head.starts_with(magic)))
            && (pending.mime_type != "image/webp" || head.get(8..12) == Some(b"WEBP"));
    if !magic_ok {
        return Err(mismatch(format!("the media bytes are not {}", pending.mime_type)));
    }
    Ok(())
}

/// Lowercase hex.
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

#[cfg(test)]
mod tests;
