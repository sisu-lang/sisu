//! Minimal POSIX OS helpers for the `#![no_std]` runtime.

use alloc::vec::Vec;
use core::ffi::CStr;
use core::fmt;

/// Raw POSIX errno wrapper whose `Display` output matches `std::io::Error`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OsError(pub(crate) i32);

impl OsError {
    /// Writes the OS error message without the ` (os error N)` suffix.
    pub(crate) fn write_message(self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        #[cfg(miri)]
        {
            let msg = match self.0 {
                libc::EBADF => "Bad file descriptor",
                libc::EISDIR => "Is a directory",
                libc::EMFILE => "Too many open files",
                libc::ENOSPC => "No space left on device",
                libc::EIO => "Input/output error",
                libc::EINTR => "Interrupted system call",
                libc::ENOENT => "No such file or directory",
                libc::EACCES | libc::EPERM => "Permission denied",
                libc::EPIPE => "Broken pipe",
                _ => return write!(f, "Unknown error {}", self.0),
            };
            f.write_str(msg)
        }
        #[cfg(not(miri))]
        {
            let mut buf = [0_u8; 128];
            // SAFETY: `buf` is writable for `buf.len()` bytes; XSI `strerror_r` writes a
            // NUL-terminated error message and returns 0 on success.
            #[expect(unsafe_code, reason = "calls libc XSI `strerror_r`")]
            let res = unsafe { libc::strerror_r(self.0, buf.as_mut_ptr().cast(), buf.len()) };
            if res == 0
                && let Some(end) = buf.iter().position(|&b| b == 0)
                && let Ok(msg) = core::str::from_utf8(&buf[..end])
            {
                return f.write_str(msg);
            }
            write!(f, "Unknown error {}", self.0)
        }
    }
}

impl fmt::Display for OsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write_message(f)?;
        write!(f, " (os error {})", self.0)
    }
}

/// An owned POSIX file descriptor that closes itself on drop.
#[derive(Debug)]
pub(crate) struct OwnedFd(i32);

impl OwnedFd {
    /// Wraps an already-open raw file descriptor, taking ownership of closing it on drop.
    ///
    /// # Safety
    ///
    /// `fd` must be a valid, open file descriptor owned exclusively by the caller.
    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    #[expect(
        unsafe_code,
        reason = "raw file descriptors must be valid and uniquely owned"
    )]
    pub(crate) const unsafe fn from_raw_fd(fd: i32) -> Self {
        Self(fd)
    }

    pub(crate) const fn as_raw_fd(&self) -> i32 {
        self.0
    }
}

impl Drop for OwnedFd {
    fn drop(&mut self) {
        // SAFETY: `OwnedFd` owns `self.0` exclusively and closes it once.
        #[expect(unsafe_code, reason = "calls libc `close`")]
        unsafe {
            libc::close(self.0);
        }
    }
}

/// Reads the current thread's POSIX `errno`.
pub(crate) fn last_os_error() -> OsError {
    #[cfg(target_os = "linux")]
    // SAFETY: `__errno_location` returns a valid non-null pointer to this thread's `errno`.
    #[expect(unsafe_code, reason = "calls glibc/musl `__errno_location`")]
    let ptr = unsafe { libc::__errno_location() };
    #[cfg(target_os = "macos")]
    // SAFETY: `__error` returns a valid non-null pointer to this thread's `errno`.
    #[expect(unsafe_code, reason = "calls Darwin `__error`")]
    let ptr = unsafe { libc::__error() };
    // SAFETY: the pointer returned above is readable for one `c_int`.
    #[expect(unsafe_code, reason = "reads the thread-local errno value")]
    let code = unsafe { *ptr };
    OsError(code)
}

/// Writes all of `bytes` to `fd`, retrying partial writes and `EINTR`.
/// A `write` returning `0` is treated as `EIO`.
pub(crate) fn write_all_fd(fd: i32, mut bytes: &[u8]) -> Result<(), OsError> {
    const MAX_WRITE_LEN: usize = i32::MAX as usize;
    while !bytes.is_empty() {
        // Clamp each call to `i32::MAX` because macOS `write` returns `EINVAL` above it.
        let chunk = bytes.len().min(MAX_WRITE_LEN);
        // SAFETY: `bytes` is readable for `chunk` bytes (`chunk <= bytes.len()`).
        #[expect(unsafe_code, reason = "calls libc `write`")]
        let n = unsafe { libc::write(fd, bytes.as_ptr().cast(), chunk) };
        if n < 0 {
            let err = last_os_error();
            if err.0 == libc::EINTR {
                continue;
            }
            return Err(err);
        }
        if n == 0 {
            return Err(OsError(libc::EIO));
        }
        let written = n.cast_unsigned();
        bytes = &bytes[written..];
    }
    Ok(())
}

/// Reads up to `buf.len()` bytes from `fd`, retrying `EINTR`.
pub(crate) fn read_fd(fd: i32, buf: &mut [u8]) -> Result<usize, OsError> {
    loop {
        // SAFETY: `buf` is writable for `buf.len()` bytes.
        #[expect(unsafe_code, reason = "calls libc `read`")]
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
        if n < 0 {
            let err = last_os_error();
            if err.0 == libc::EINTR {
                continue;
            }
            return Err(err);
        }
        return Ok(n.cast_unsigned());
    }
}

/// Duplicates `fd` to a slot at or above 3, so a closed stdin, stdout, or stderr descriptor
/// is not claimed by the duplicate.
pub(crate) fn dup(fd: i32) -> Result<OwnedFd, OsError> {
    // SAFETY: `fcntl(F_DUPFD_CLOEXEC)` accepts any integer descriptor and sets errno on failure.
    #[expect(unsafe_code, reason = "calls libc `fcntl` with `F_DUPFD_CLOEXEC`")]
    let new_fd = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3_i32) };
    if new_fd < 0 {
        Err(last_os_error())
    } else {
        Ok(OwnedFd(new_fd))
    }
}

/// Returns whether `fd` refers to a terminal.
pub(crate) fn isatty(fd: i32) -> bool {
    // SAFETY: `isatty` accepts any integer descriptor.
    #[expect(unsafe_code, reason = "calls libc `isatty`")]
    let res = unsafe { libc::isatty(fd) };
    res != 0
}

/// Opens `path` for reading, retrying `EINTR`.
pub(crate) fn open_read(path: &CStr) -> Result<OwnedFd, OsError> {
    let flags = libc::O_RDONLY | libc::O_CLOEXEC;
    loop {
        // SAFETY: `path` is a valid NUL-terminated C string.
        #[expect(unsafe_code, reason = "calls libc `open`")]
        let fd = unsafe { libc::open(path.as_ptr(), flags) };
        if fd < 0 {
            let err = last_os_error();
            if err.0 == libc::EINTR {
                continue;
            }
            return Err(err);
        }
        return Ok(OwnedFd(fd));
    }
}

/// Reads all bytes from `fd` into `out`, retrying `EINTR`.
pub(crate) fn read_all_fd(fd: i32, out: &mut Vec<u8>) -> Result<(), OsError> {
    let mut buf = [0_u8; 8192];
    loop {
        let n = read_fd(fd, &mut buf)?;
        if n == 0 {
            return Ok(());
        }
        out.extend_from_slice(&buf[..n]);
    }
}

/// Reads all bytes from `path`.
pub(crate) fn read_file_bytes(path: &CStr) -> Result<Vec<u8>, OsError> {
    let fd = open_read(path)?;
    let mut out = Vec::new();
    read_all_fd(fd.as_raw_fd(), &mut out)?;
    Ok(out)
}

/// Opens `path` for writing, creating or truncating it, retrying `EINTR`.
pub(crate) fn open_trunc(path: &CStr) -> Result<OwnedFd, OsError> {
    let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC | libc::O_CLOEXEC;
    loop {
        // SAFETY: `path` is a valid NUL-terminated C string and `O_CREAT` mode is `c_uint`.
        #[expect(unsafe_code, reason = "calls libc `open`")]
        let fd = unsafe { libc::open(path.as_ptr(), flags, 0o666_u32) };
        if fd < 0 {
            let err = last_os_error();
            if err.0 == libc::EINTR {
                continue;
            }
            return Err(err);
        }
        return Ok(OwnedFd(fd));
    }
}

/// Writes `bytes` to `path`, creating or truncating it.
pub(crate) fn write_file_bytes(path: &CStr, bytes: &[u8]) -> Result<(), OsError> {
    let fd = open_trunc(path)?;
    write_all_fd(fd.as_raw_fd(), bytes)
}

/// Ignores `SIGPIPE` so fault reports finish instead of terminating on a broken pipe.
pub(crate) fn ignore_sigpipe() {
    // SAFETY: `SIGPIPE` and `SIG_IGN` are valid arguments to `signal`.
    #[expect(unsafe_code, reason = "calls libc `signal`")]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
}

/// Restores default `SIGPIPE` handling for child-process tests.
#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn set_sigpipe_default() {
    // SAFETY: `SIGPIPE` and `SIG_DFL` are valid arguments to `signal`.
    #[expect(unsafe_code, reason = "calls libc `signal`")]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

/// Terminates the process with `code`, running registered `atexit` handlers.
pub(crate) fn exit(code: i32) -> ! {
    // SAFETY: `exit` terminates the process after running `atexit` handlers and never returns.
    #[expect(unsafe_code, reason = "calls libc `exit`")]
    unsafe {
        libc::exit(code)
    }
}

/// Aborts the process immediately with `SIGABRT`.
pub(crate) fn abort() -> ! {
    // SAFETY: `abort` raises `SIGABRT` and never returns.
    #[expect(unsafe_code, reason = "calls libc `abort`")]
    unsafe {
        libc::abort()
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::OsError;

    #[test]
    fn os_error_should_format_known_and_unknown_errno() {
        let known = format!("{}", OsError(libc::ENOENT));
        assert!(
            known.contains("No such file or directory") && known.contains("os error 2"),
            "unexpected ENOENT format: {known}"
        );
        let unknown = format!("{}", OsError(999_999));
        assert!(
            unknown.contains("Unknown error") && unknown.contains("os error 999999"),
            "unexpected unknown errno format: {unknown}"
        );
    }

    #[cfg(not(miri))]
    #[test]
    fn os_helpers_should_report_errors_for_invalid_fd_and_empty_path() {
        use super::{dup, open_read, open_trunc, read_fd, read_file_bytes, write_file_bytes};
        assert_eq!(dup(-1).unwrap_err(), OsError(libc::EBADF));
        let mut buf = [0_u8; 8];
        assert_eq!(read_fd(-1, &mut buf).unwrap_err(), OsError(libc::EBADF));
        assert_eq!(open_read(c"").unwrap_err(), OsError(libc::ENOENT));
        assert_eq!(read_file_bytes(c"").unwrap_err(), OsError(libc::ENOENT));
        assert_eq!(open_trunc(c"").unwrap_err(), OsError(libc::ENOENT));
        assert_eq!(
            write_file_bytes(c"", b"x").unwrap_err(),
            OsError(libc::ENOENT)
        );
    }
}
