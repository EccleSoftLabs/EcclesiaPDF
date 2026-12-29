//! Single instance (plan K.19 step 1, R.11 step 3): the first launch of the app listens on a channel named for the
//! app and the user (a named pipe on Windows, a Unix socket elsewhere); a later launch hands its message to it and
//! ends.
//!
//! Messages are opaque bytes of at most [`MAX_MESSAGE`]; the app gives them their meaning.

use std::io::{self, Read, Write};
use std::thread;
use std::time::Duration;

/// The largest message a launch may send; the rest of a longer one is dropped.
pub const MAX_MESSAGE: u64 = 64 * 1024;

/// How often a launch tries a channel that is busy with another launch's message.
const BUSY_TRIES: u32 = 20;

/// Who answered the launch.
#[derive(Debug)]
pub enum Claim {
    /// Another instance took the message: this launch is done.
    Forwarded,
    /// No instance was running: this one is the first and listens.
    Primary(Listener),
}

/// Sends `message` to the instance listening as `name`, or makes this the one that listens. `name` holds the app's
/// id; the user's name is added, so other users' instances never answer.
///
/// # Errors
///
/// The channel could be neither reached nor made.
pub fn claim(name: &str, message: &[u8]) -> io::Result<Claim> {
    let name = channel_name(name);
    // Two first launches at once: the one that loses the race to make the channel sends to the winner.
    for _ in 0..2 {
        if sys::send(&name, message)? {
            return Ok(Claim::Forwarded);
        }
        if let Some(channel) = sys::listen(&name)? {
            return Ok(Claim::Primary(Listener(channel)));
        }
    }
    Err(io::Error::other(
        "the single-instance channel is held but takes no messages",
    ))
}

/// The channel's full name: the app's, scoped to the current user (Windows user SID and logon
/// session on Windows; sanitized username on Unix).
fn channel_name(name: &str) -> String {
    #[cfg(windows)]
    if let Some(scope) = sys::current_user_scope() {
        return format!("{name}-{scope}");
    }
    let user = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_default();
    let user: String = user
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    format!("{name}-{user}")
}

/// The first instance's end of the channel.
#[derive(Debug)]
pub struct Listener(sys::Channel);

impl Listener {
    /// Hands every later launch's message to `deliver`, on a thread of its own, for as long as the process runs.
    ///
    /// # Errors
    ///
    /// The thread could not start.
    pub fn serve(self, deliver: impl Fn(Vec<u8>) + Send + 'static) -> io::Result<()> {
        let channel = self.0;
        thread::Builder::new()
            .name("single-instance".to_owned())
            .spawn(move || {
                loop {
                    match channel.accept() {
                        Ok(mut stream) => {
                            let mut message = Vec::new();
                            match (&mut stream).take(MAX_MESSAGE).read_to_end(&mut message) {
                                Ok(_) => deliver(message),
                                Err(err) => {
                                    log::warn!("single instance: a launch's message: {err}")
                                }
                            }
                            channel.done(stream);
                        }
                        Err(err) => {
                            log::warn!("single instance: stopped listening: {err}");
                            return;
                        }
                    }
                }
            })?;
        Ok(())
    }
}

/// Writes `message` to a stream another launch opened, retrying while the channel is busy.
fn write_retrying<W: Write>(
    open: impl Fn() -> io::Result<Option<W>>,
    message: &[u8],
) -> io::Result<bool> {
    for _ in 0..BUSY_TRIES {
        match open() {
            Ok(Some(mut stream)) => {
                stream.write_all(message)?;
                stream.flush()?;
                return Ok(true);
            }
            Ok(None) => return Ok(false),
            Err(err) if is_busy(&err) => thread::sleep(Duration::from_millis(25)),
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::other("the running instance is busy"))
}

#[cfg(windows)]
fn is_busy(err: &io::Error) -> bool {
    // ERROR_PIPE_BUSY: every instance of the pipe is serving another launch.
    err.raw_os_error() == Some(231)
}

#[cfg(unix)]
fn is_busy(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::WouldBlock
}

#[cfg(windows)]
mod sys {
    //! A named pipe, `\\.\pipe\<name>`, inbound only, local clients only, scoped by the current
    //! user's SID and logon session LUID with an explicit per-user DACL so no other local account
    //! can connect to or pre-create the pipe.

    use std::ffi::c_void;
    use std::fmt::Write as _;
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::mem::{MaybeUninit, size_of};
    use std::os::windows::io::{AsRawHandle, FromRawHandle};

    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_NO_DATA, ERROR_PIPE_CONNECTED, GENERIC_ALL, HANDLE,
        INVALID_HANDLE_VALUE,
    };
    use windows::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACL, ACL_REVISION, AddAccessAllowedAce, GetLengthSid,
        GetSidIdentifierAuthority, GetSidSubAuthority, GetSidSubAuthorityCount,
        GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor, IsValidSid,
        PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR,
        SetSecurityDescriptorDacl, SetSecurityDescriptorOwner, TOKEN_QUERY, TOKEN_STATISTICS,
        TOKEN_USER, TokenStatistics, TokenUser,
    };
    use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_INBOUND};
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    use windows::core::HSTRING;

    use super::{MAX_MESSAGE, write_retrying};

    /// Win32 `SECURITY_DESCRIPTOR_REVISION` constant (`1`).
    const SECURITY_DESCRIPTOR_REVISION: u32 = 1;

    /// RAII wrapper ensuring Win32 token handles are always closed.
    struct TokenHandle(HANDLE);

    impl Drop for TokenHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` is a valid handle opened by `OpenProcessToken` and owned solely here.
                let _ = unsafe { CloseHandle(self.0) };
            }
        }
    }

    /// Current process user SID (with owning aligned backing buffer) and logon session LUID.
    struct CurrentUserIdentity {
        _token_user_buf: Vec<u64>,
        sid: PSID,
        sid_string: String,
        logon_luid: Option<(i32, u32)>,
    }

    impl CurrentUserIdentity {
        fn query() -> io::Result<Self> {
            let mut raw_token = HANDLE::default();
            // SAFETY: `GetCurrentProcess` returns the current-process pseudo-handle and
            // `raw_token` is a valid out-pointer.
            unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut raw_token) }
                .map_err(io::Error::other)?;
            let token = TokenHandle(raw_token);

            let mut needed: u32 = 0;
            // SAFETY: Probe call with `None` buffer populates `needed` with required byte size.
            let _ = unsafe { GetTokenInformation(token.0, TokenUser, None, 0, &raw mut needed) };
            if needed == 0 {
                return Err(io::Error::last_os_error());
            }

            let words = (needed as usize).div_ceil(size_of::<u64>());
            let mut buf = vec![0u64; words];
            let buf_bytes = u32::try_from(buf.len() * size_of::<u64>()).unwrap_or(u32::MAX);
            // SAFETY: `buf` is 8-byte aligned and at least `needed` bytes long.
            unsafe {
                GetTokenInformation(
                    token.0,
                    TokenUser,
                    Some(buf.as_mut_ptr().cast::<c_void>()),
                    buf_bytes,
                    &raw mut needed,
                )
            }
            .map_err(io::Error::other)?;

            // SAFETY: `GetTokenInformation(TokenUser)` succeeded and initialized `TOKEN_USER` at
            // the start of the 8-byte aligned buffer `buf`.
            let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
            // SAFETY: `sid` points into `buf`, initialized by `GetTokenInformation`.
            if !unsafe { IsValidSid(sid) }.as_bool() {
                return Err(io::Error::other("process token returned invalid user SID"));
            }

            let sid_string = format_sid(sid)?;

            let mut stats = MaybeUninit::<TOKEN_STATISTICS>::zeroed();
            let mut stats_len: u32 = 0;
            let stats_size = u32::try_from(size_of::<TOKEN_STATISTICS>()).unwrap_or(u32::MAX);
            // SAFETY: `stats` is properly aligned and sized for `TOKEN_STATISTICS`.
            let logon_luid = unsafe {
                GetTokenInformation(
                    token.0,
                    TokenStatistics,
                    Some(stats.as_mut_ptr().cast::<c_void>()),
                    stats_size,
                    &raw mut stats_len,
                )
            }
            .ok()
            .map(|()| {
                // SAFETY: `GetTokenInformation(TokenStatistics)` succeeded and initialized `stats`.
                let initialized = unsafe { stats.assume_init() };
                (
                    initialized.AuthenticationId.HighPart,
                    initialized.AuthenticationId.LowPart,
                )
            });

            Ok(Self {
                _token_user_buf: buf,
                sid,
                sid_string,
                logon_luid,
            })
        }

        fn scope_token(&self) -> String {
            match self.logon_luid {
                Some((hi, lo)) => format!("{}-L{:x}x{:x}", self.sid_string, hi.cast_unsigned(), lo),
                None => self.sid_string.clone(),
            }
        }
    }

    /// Formats a validated Win32 `PSID` into canonical string form (`S-1-<authority>-<sub...>`).
    fn format_sid(sid: PSID) -> io::Result<String> {
        // SAFETY: Caller verified `IsValidSid(sid)` is true and `sid` outlives this call.
        let (auth_ptr, count_ptr) =
            unsafe { (GetSidIdentifierAuthority(sid), GetSidSubAuthorityCount(sid)) };
        if auth_ptr.is_null() || count_ptr.is_null() {
            return Err(io::Error::other("failed to inspect user SID components"));
        }
        // SAFETY: Both pointers were returned non-null for a validated SID.
        let auth = unsafe { (*auth_ptr).Value };
        // SAFETY: `count_ptr` points to the sub-authority count byte of the validated SID.
        let count = unsafe { *count_ptr };

        let mut authority: u64 = 0;
        for b in auth {
            authority = (authority << 8) | u64::from(b);
        }
        let mut out = format!("S-1-{authority}");
        for idx in 0..u32::from(count) {
            // SAFETY: `idx < count` on a validated SID.
            let sub_ptr = unsafe { GetSidSubAuthority(sid, idx) };
            if sub_ptr.is_null() {
                return Err(io::Error::other("failed to read SID sub-authority"));
            }
            // SAFETY: `sub_ptr` is non-null and points into the validated SID.
            let sub = unsafe { *sub_ptr };
            let _ = write!(out, "-{sub}");
        }
        Ok(out)
    }

    /// Returns the current Windows user SID + logon session identifier for scoping the pipe name.
    pub(super) fn current_user_scope() -> Option<String> {
        CurrentUserIdentity::query().ok().map(|id| id.scope_token())
    }

    /// The pipe's one instance, owned as a file so it closes when dropped.
    #[derive(Debug)]
    pub(super) struct Channel(File);

    fn path(name: &str) -> String {
        format!(r"\\.\pipe\{name}")
    }

    /// Writes `message` to the pipe; `false` when no instance listens.
    pub(super) fn send(name: &str, message: &[u8]) -> io::Result<bool> {
        let path = path(name);
        let open = || match OpenOptions::new().write(true).open(&path) {
            Ok(file) => {
                // The running instance may bring its window to the front: this launch, started by the user, may.
                // SAFETY: no pointers; failure only means the window may flash instead of coming up.
                let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
                Ok(Some(file))
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err),
        };
        write_retrying(open, message)
    }

    /// Makes the pipe with an explicit per-user DACL; `None` when another process made it first.
    pub(super) fn listen(name: &str) -> io::Result<Option<Channel>> {
        let user = CurrentUserIdentity::query()?;
        // SAFETY: `user.sid` is a validated SID kept alive by `user` for this entire function.
        let sid_len = unsafe { GetLengthSid(user.sid) } as usize;
        let acl_size = (size_of::<ACL>() + size_of::<ACCESS_ALLOWED_ACE>() + sid_len)
            .saturating_sub(size_of::<u32>())
            .saturating_add(16);
        let mut acl_buf = vec![0u64; acl_size.div_ceil(size_of::<u64>())];
        let acl_ptr = acl_buf.as_mut_ptr().cast::<ACL>();
        let acl_bytes = u32::try_from(acl_buf.len() * size_of::<u64>()).unwrap_or(u32::MAX);

        // SAFETY: `acl_ptr` points to an 8-byte aligned writable buffer of `acl_bytes` bytes.
        unsafe { InitializeAcl(acl_ptr, acl_bytes, ACL_REVISION) }.map_err(io::Error::other)?;
        // SAFETY: `acl_ptr` was initialized by `InitializeAcl` with sufficient room for one ACE
        // containing `user.sid`.
        unsafe { AddAccessAllowedAce(acl_ptr, ACL_REVISION, GENERIC_ALL.0, user.sid) }
            .map_err(io::Error::other)?;

        let mut sd = SECURITY_DESCRIPTOR::default();
        let psd = PSECURITY_DESCRIPTOR((&raw mut sd).cast::<c_void>());
        // SAFETY: `psd` points to a valid `SECURITY_DESCRIPTOR` on the stack.
        unsafe { InitializeSecurityDescriptor(psd, SECURITY_DESCRIPTOR_REVISION) }
            .map_err(io::Error::other)?;
        // SAFETY: `psd` is initialized and `user.sid` remains valid until after `CreateNamedPipeW`.
        unsafe { SetSecurityDescriptorOwner(psd, Some(user.sid), false) }
            .map_err(io::Error::other)?;
        // SAFETY: `psd` is initialized and `acl_ptr` remains valid until after `CreateNamedPipeW`.
        unsafe { SetSecurityDescriptorDacl(psd, true, Some(acl_ptr.cast_const()), false) }
            .map_err(io::Error::other)?;

        let sa = SECURITY_ATTRIBUTES {
            nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(u32::MAX),
            lpSecurityDescriptor: psd.0,
            ..SECURITY_ATTRIBUTES::default()
        };

        let name = HSTRING::from(path(name));
        let size = u32::try_from(MAX_MESSAGE).unwrap_or(u32::MAX);
        // SAFETY: `name` is a valid wide string and `sa` (plus `sd`, `acl_buf`, and `user`) all
        // outlive the `CreateNamedPipeW` call.
        let handle = unsafe {
            CreateNamedPipeW(
                &name,
                PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                0,
                size,
                0,
                Some(&raw const sa),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            let err = io::Error::last_os_error();
            // ERROR_ACCESS_DENIED: the pipe exists (FILE_FLAG_FIRST_PIPE_INSTANCE).
            return match err.raw_os_error() {
                Some(code) if code == ERROR_ACCESS_DENIED.0.cast_signed() => Ok(None),
                _ => Err(err),
            };
        }
        // SAFETY: `handle` is a valid pipe handle that nothing else owns.
        Ok(Some(Channel(unsafe { File::from_raw_handle(handle.0) })))
    }

    impl Channel {
        /// Waits for a launch to open the pipe; reading from the result reads its message.
        pub(super) fn accept(&self) -> io::Result<&File> {
            let handle = HANDLE(self.0.as_raw_handle());
            // SAFETY: `handle` is this channel's open pipe; synchronous, so no OVERLAPPED.
            match unsafe { ConnectNamedPipe(handle, None) } {
                Ok(()) => Ok(&self.0),
                // It connected between the pipe's making and this call.
                Err(err) if err.code() == ERROR_PIPE_CONNECTED.to_hresult() => Ok(&self.0),
                // It connected, wrote and closed before this call: its message is still in the pipe.
                Err(err) if err.code() == ERROR_NO_DATA.to_hresult() => Ok(&self.0),
                Err(err) => Err(io::Error::other(err)),
            }
        }

        /// Ends a launch's connection, so the next can open the pipe.
        pub(super) fn done(&self, _stream: &File) {
            // SAFETY: `handle` is this channel's open pipe.
            if let Err(err) = unsafe { DisconnectNamedPipe(HANDLE(self.0.as_raw_handle())) } {
                log::warn!("single instance: disconnect: {err}");
            }
        }
    }
}

#[cfg(unix)]
mod sys {
    //! A Unix socket in the user's runtime folder.

    use std::io;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;

    use super::write_retrying;

    #[derive(Debug)]
    pub(super) struct Channel(UnixListener);

    fn path(name: &str) -> PathBuf {
        std::env::var_os("XDG_RUNTIME_DIR")
            .map_or_else(std::env::temp_dir, PathBuf::from)
            .join(format!("{name}.sock"))
    }

    /// Writes `message` to the socket; `false` when no instance listens.
    pub(super) fn send(name: &str, message: &[u8]) -> io::Result<bool> {
        let path = path(name);
        let open = || match UnixStream::connect(&path) {
            Ok(stream) => Ok(Some(stream)),
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                Ok(None)
            }
            Err(err) => Err(err),
        };
        write_retrying(open, message)
    }

    /// Makes the socket, replacing one an ended instance left.
    ///
    /// shortcut: two first launches in the same instant can both replace the socket; the later one wins and the other
    /// listens on nothing. Lock a file beside it if that is ever seen.
    pub(super) fn listen(name: &str) -> io::Result<Option<Channel>> {
        let path = path(name);
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        Ok(Some(Channel(UnixListener::bind(path)?)))
    }

    impl Channel {
        pub(super) fn accept(&self) -> io::Result<UnixStream> {
            self.0.accept().map(|(stream, _)| stream)
        }

        pub(super) fn done(&self, _stream: UnixStream) {}
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn a_second_launch_hands_its_message_to_the_first() {
        let name = format!("EcclesiaPDF-test-{}", std::process::id());
        let Claim::Primary(listener) = claim(&name, b"first").expect("claim") else {
            panic!("the first launch must listen");
        };
        let (tx, rx) = mpsc::channel();
        listener
            .serve(move |message| tx.send(message).expect("the test waits"))
            .expect("serve");
        for message in [&b"second"[..], b"third"] {
            assert!(matches!(
                claim(&name, message).expect("claim"),
                Claim::Forwarded
            ));
            let got = rx.recv_timeout(Duration::from_secs(5)).expect("delivered");
            assert_eq!(got, message);
        }
    }

    #[test]
    fn the_channel_is_per_user() {
        let name = channel_name("EcclesiaPDF");
        assert!(name.starts_with("EcclesiaPDF-"));
        assert!(!name.contains(['\\', '/']));
        #[cfg(windows)]
        assert!(
            name.starts_with("EcclesiaPDF-S-1-"),
            "Windows pipe name must be scoped with user SID, got {name}"
        );
    }
}
