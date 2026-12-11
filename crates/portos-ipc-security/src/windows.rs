//! The Win32 calls behind the crate's API. Each `unsafe` block makes one
//! call or one pointer access and says why it is sound; every buffer the
//! system allocates is released by a guard, and every handle is owned by an
//! [`OwnedHandle`] or borrowed for the length of one call.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;

use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows_sys::Win32::Foundation::{HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, LocalFree, SetHandleInformation};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, OBJECT_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Memory the system allocated for us, released with `LocalFree`.
struct Local(*mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` came from an API documented to allocate with
            // LocalAlloc (ConvertSidToStringSidW, GetSecurityInfo,
            // ConvertString…ToSecurityDescriptorW), and this guard is its
            // only owner, so it is freed exactly once.
            unsafe { LocalFree(self.0) };
        }
    }
}

fn last_error() -> io::Error {
    io::Error::last_os_error()
}

/// The current process's user, as a SID string (`S-1-5-21-…`).
pub fn current_user_sid() -> io::Result<String> {
    // SAFETY: returns a pseudo-handle for this process; no preconditions,
    // and it needs no closing.
    let process = unsafe { GetCurrentProcess() };
    let mut raw: HANDLE = ptr::null_mut();
    // SAFETY: `process` is valid for this process's lifetime and `raw` is a
    // valid place for the token handle.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut raw) } == 0 {
        return Err(last_error());
    }
    // SAFETY: OpenProcessToken succeeded, so `raw` is an open handle that
    // nothing else owns or closes.
    let token = unsafe { OwnedHandle::from_raw_handle(raw) };

    let mut len = 0u32;
    // SAFETY: a null buffer of length 0 only asks for the size; `len` is a
    // valid place for it. The expected failure (insufficient buffer) is
    // checked through `len`.
    unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, ptr::null_mut(), 0, &raw mut len) };
    if len == 0 {
        return Err(last_error());
    }
    // `u64` elements keep TOKEN_USER (which holds a pointer) aligned.
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    // SAFETY: `buf` is writable for at least `len` bytes, aligned for
    // TOKEN_USER, and lives across the call; `len` is a valid place.
    if unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, buf.as_mut_ptr().cast(), len, &raw mut len) } == 0 {
        return Err(last_error());
    }
    // SAFETY: the call above wrote a TOKEN_USER at the start of `buf`
    // (aligned, see above); reading a field copies a pointer.
    let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    // SAFETY: `sid` points into `buf`, which is alive until this returns.
    unsafe { sid_string(sid) }
}

/// # Safety
///
/// `sid` must point at a valid SID for the length of the call.
unsafe fn sid_string(sid: PSID) -> io::Result<String> {
    let mut out: *mut u16 = ptr::null_mut();
    // SAFETY: the caller guarantees `sid`; `out` is a valid place for the
    // string pointer.
    if unsafe { ConvertSidToStringSidW(sid, &raw mut out) } == 0 {
        return Err(last_error());
    }
    let out = Local(out.cast());
    // SAFETY: on success `out` is a NUL-terminated UTF-16 string that stays
    // allocated until the guard drops, after this call.
    Ok(unsafe { wide_to_string(out.0.cast()) })
}

/// # Safety
///
/// `p` must point at a NUL-terminated UTF-16 string that stays valid for
/// the length of the call.
unsafe fn wide_to_string(p: *const u16) -> String {
    let mut n = 0;
    // SAFETY: every unit up to and including the NUL is readable (caller).
    while unsafe { p.wrapping_add(n).read() } != 0 {
        n += 1;
    }
    // SAFETY: the `n` units before the NUL were just read, so they are
    // readable and initialised; nothing writes them meanwhile (caller).
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, n) })
}

/// The descriptor this crate gives a pipe: owned by `sid`, with a protected
/// access list that grants `sid` full access and nobody else anything.
fn user_only_sddl(sid: &str) -> String {
    format!("O:{sid}D:P(A;;GA;;;{sid})")
}

/// Creates a pipe instance with `options`, owned by the current user and
/// opened only by that user (see the crate docs). Use it for the first
/// instance and every later one.
pub fn create_user_only(options: &ServerOptions, name: &str) -> io::Result<NamedPipeServer> {
    let sddl: Vec<u16> = user_only_sddl(&current_user_sid()?).encode_utf16().chain([0]).collect();
    let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `sddl` is NUL-terminated and outlives the call; `descriptor`
    // is a valid place for the result; the size out-parameter is optional.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &raw mut descriptor, ptr::null_mut())
    };
    if ok == 0 {
        return Err(last_error());
    }
    let descriptor = Local(descriptor);
    let mut attrs = SECURITY_ATTRIBUTES {
        nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>()).map_err(io::Error::other)?,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    // SAFETY: `attrs` is a valid SECURITY_ATTRIBUTES, and the descriptor it
    // points at stays allocated until `descriptor` drops after the call;
    // CreateNamedPipeW copies what it needs.
    let server = unsafe { options.create_with_security_attributes_raw(name, (&raw mut attrs).cast()) };
    drop(descriptor);
    server
}

/// The process ID of the client connected to `pipe`.
pub fn client_process_id(pipe: &NamedPipeServer) -> io::Result<u32> {
    let mut pid = 0u32;
    // SAFETY: `pipe` keeps its handle open for the call; `pid` is a valid
    // place for the result.
    if unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &raw mut pid) } == 0 {
        return Err(last_error());
    }
    Ok(pid)
}

/// Whether the pipe behind `pipe` (either end) is owned by the current
/// user. A client calls this before sending anything: a pipe owned by
/// another user was created by someone who took the name first.
pub fn is_owned_by_current_user(pipe: &impl AsRawHandle) -> io::Result<bool> {
    let owner = security_string(pipe, OWNER_SECURITY_INFORMATION, |owner, _| {
        // SAFETY: `owner` points into the descriptor, which is alive for the
        // length of this closure (see `security_string`).
        unsafe { sid_string(owner) }
    })?;
    Ok(owner == current_user_sid()?)
}

/// Makes this process's standard input, output and error handles
/// non-inheritable, so a long-lived child (a daemon) started later does not
/// keep them open. Without this, a caller that captures the output reads
/// until that child exits, as Windows passes every inheritable handle to
/// every child. `Stdio::inherit` still works: the standard library passes a
/// duplicate. A process with no standard handles (a GUI one) has nothing to
/// change.
pub fn disinherit_std_handles() -> io::Result<()> {
    let handles = [io::stdin().as_raw_handle(), io::stdout().as_raw_handle(), io::stderr().as_raw_handle()];
    for handle in handles {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            continue;
        }
        // SAFETY: the standard handles stay open for the process's life; the
        // call changes only the handle's inherit flag.
        if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) } == 0 {
            let e = last_error();
            // A console handle that is not a real handle cannot be changed
            // and is not inherited as a pipe would be.
            if e.raw_os_error() != Some(6) {
                return Err(e);
            }
        }
    }
    Ok(())
}

/// Reads `info` from the pipe's security descriptor and hands the owner SID
/// and the descriptor to `read`, which runs while the descriptor is alive.
fn security_string<T>(
    pipe: &impl AsRawHandle,
    info: OBJECT_SECURITY_INFORMATION,
    read: impl FnOnce(PSID, PSECURITY_DESCRIPTOR) -> io::Result<T>,
) -> io::Result<T> {
    let mut owner: PSID = ptr::null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `pipe` keeps its handle open for the call; `owner` and
    // `descriptor` are valid places; the parts not asked for are null.
    let err = unsafe {
        GetSecurityInfo(
            pipe.as_raw_handle(),
            SE_KERNEL_OBJECT,
            info,
            &raw mut owner,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &raw mut descriptor,
        )
    };
    if err != 0 {
        return Err(io::Error::from_raw_os_error(i32::try_from(err).unwrap_or(i32::MAX)));
    }
    let descriptor = Local(descriptor);
    let out = read(owner, descriptor.0);
    drop(descriptor);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::windows::named_pipe::ClientOptions;
    use windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
    use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;

    /// The pipe's owner and access list as SDDL.
    fn sddl(pipe: &impl AsRawHandle) -> String {
        security_string(pipe, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION, |_, descriptor| {
            let mut out: *mut u16 = ptr::null_mut();
            // SAFETY: `descriptor` is alive for this closure; `out` is a
            // valid place; the length out-parameter is optional.
            let ok = unsafe {
                ConvertSecurityDescriptorToStringSecurityDescriptorW(
                    descriptor,
                    SDDL_REVISION_1,
                    OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                    &raw mut out,
                    ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(last_error());
            }
            let out = Local(out.cast());
            // SAFETY: a NUL-terminated string, alive until `out` drops.
            Ok(unsafe { wide_to_string(out.0.cast()) })
        })
        .unwrap_or_else(|e| format!("unreadable: {e}"))
    }

    /// `sddl` as Windows writes it back, so it compares with [`sddl`]:
    /// Windows writes some SIDs as aliases (the built-in Administrator,
    /// RID 500, as `LA`, which is who runs CI on hosted Windows runners).
    fn canonical(sddl: &str) -> String {
        let wide: Vec<u16> = sddl.encode_utf16().chain([0]).collect();
        let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: `wide` is NUL-terminated and outlives the call;
        // `descriptor` is a valid place; the size out-parameter is optional.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(wide.as_ptr(), SDDL_REVISION_1, &raw mut descriptor, ptr::null_mut())
        };
        if ok == 0 {
            return format!("unparsable: {}", last_error());
        }
        let descriptor = Local(descriptor);
        let mut out: *mut u16 = ptr::null_mut();
        // SAFETY: `descriptor` is alive until it drops below; `out` is a
        // valid place; the length out-parameter is optional.
        let ok = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor.0,
                SDDL_REVISION_1,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &raw mut out,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return format!("unwritable: {}", last_error());
        }
        let out = Local(out.cast());
        // SAFETY: a NUL-terminated string, alive until `out` drops.
        unsafe { wide_to_string(out.0.cast()) }
    }

    /// A pipe name no other test uses. The counter keeps the tests that run
    /// at once in this process apart (the clock alone can give them the same
    /// time, and a first instance of a taken name is refused).
    fn unique_name() -> String {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        format!(r"\\.\pipe\portos-ipc-security-test-{}-{}-{n}", std::process::id(), uuid_like())
    }

    fn uuid_like() -> u128 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
    }

    #[test]
    fn the_current_user_is_a_sid() {
        let sid = current_user_sid().unwrap_or_default();
        assert!(sid.starts_with("S-1-"), "{sid}");
    }

    #[tokio::test]
    async fn a_user_only_pipe_grants_its_user_alone_and_names_the_client() {
        let name = unique_name();
        let sid = current_user_sid().unwrap_or_default();
        let mut first = ServerOptions::new();
        first.first_pipe_instance(true).reject_remote_clients(true);
        let server = create_user_only(&first, &name);
        assert!(server.is_ok(), "{server:?}");
        let Ok(mut server) = server else { return };
        // Generic all is stored as file-all for a pipe; nothing else is granted.
        assert_eq!(sddl(&server), canonical(&format!("O:{sid}D:P(A;;FA;;;{sid})")));

        let client = ClientOptions::new().open(&name);
        assert!(client.is_ok(), "{client:?}");
        let Ok(mut client) = client else { return };
        assert!(server.connect().await.is_ok());
        assert!(matches!(is_owned_by_current_user(&client), Ok(true)));
        assert_eq!(client_process_id(&server).ok(), Some(std::process::id()));

        // A later instance gets the same descriptor, and the pipe still works.
        let next = create_user_only(ServerOptions::new().reject_remote_clients(true), &name);
        assert!(next.is_ok(), "{next:?}");
        if let Ok(next) = &next {
            assert_eq!(sddl(next), canonical(&format!("O:{sid}D:P(A;;FA;;;{sid})")));
        }
        assert!(client.write_all(b"ping").await.is_ok());
        let mut buf = [0u8; 4];
        assert!(server.read_exact(&mut buf).await.is_ok());
        assert_eq!(&buf, b"ping");
    }

    #[tokio::test]
    async fn a_default_pipe_also_grants_others() {
        // What `create_user_only` replaces: the default access list grants
        // more than the owner (administrators, SYSTEM, everyone read).
        let name = unique_name();
        let server = ServerOptions::new().first_pipe_instance(true).create(&name);
        assert!(server.is_ok(), "{server:?}");
        let Ok(server) = server else { return };
        let sid = current_user_sid().unwrap_or_default();
        let sddl = sddl(&server);
        assert_ne!(sddl, format!("O:{sid}D:P(A;;FA;;;{sid})"));
        assert!(sddl.contains(";;;SY)") || sddl.contains(";;;WD)") || sddl.contains(";;;BA)"), "{sddl}");
    }
}
