//! Reading and writing files for Sisu's `read_file` and `write_file`.

use alloc::ffi::CString;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::CStr;
use core::fmt;

use crate::os::{self, OsError};

const OK: i64 = 0;
const NOT_FOUND: i64 = 1;
const PERMISSION_DENIED: i64 = 2;
const NOT_UTF8: i64 = 3;
const OTHER: i64 = 4;

struct FileState {
    text: Vec<u8>,
    reason: Vec<u8>,
}

impl FileState {
    const fn new() -> Self {
        Self {
            text: Vec::new(),
            reason: Vec::new(),
        }
    }
}

// shortcut: process-global buffers assume one thread and retain the last read copy (peak 2x file
// size until the next read); use per-thread storage and clear after copy before ADR 0063 Stage 1.
#[cfg(not(test))]
static STATE: crate::sync::SpinLock<FileState> = crate::sync::SpinLock::new(FileState::new());

#[cfg(test)]
std::thread_local! {
    static TEST_STATE: core::cell::RefCell<FileState> = const {
        core::cell::RefCell::new(FileState::new())
    };
}

fn with_state<R>(f: impl FnOnce(&mut FileState) -> R) -> R {
    #[cfg(not(test))]
    {
        f(&mut STATE.lock())
    }
    #[cfg(test)]
    {
        TEST_STATE.with(|cell| f(&mut cell.borrow_mut()))
    }
}

fn status_of(error: OsError) -> i64 {
    match error.0 {
        libc::ENOENT => NOT_FOUND,
        libc::EACCES | libc::EPERM => PERMISSION_DENIED,
        _ => OTHER,
    }
}

struct ErrorMessage(OsError);

impl fmt::Display for ErrorMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.write_message(f)
    }
}

fn reason(error: OsError) -> String {
    format!("{}", ErrorMessage(error))
}

fn check_path(bytes: &[u8]) -> Result<CString, &'static str> {
    let Ok(path) = CString::new(bytes) else {
        return Err("the path contains a NUL character");
    };
    // A Sisu string is valid UTF-8; abort rather than expose invalid bytes.
    if core::str::from_utf8(bytes).is_err() {
        os::abort();
    }
    Ok(path)
}

fn set_reason(message: &str) {
    with_state(|state| {
        state.reason.clear();
        state.reason.extend_from_slice(message.as_bytes());
    });
}

fn record_error(error: OsError) -> i64 {
    let status = status_of(error);
    if status == OTHER {
        set_reason(&reason(error));
    }
    status
}

/// Reads all bytes from `fd` into `out`, retrying `EINTR`.
fn read_all_fd(fd: i32, out: &mut Vec<u8>) -> Result<(), OsError> {
    let mut buf = [0_u8; 8192];
    loop {
        let n = os::read_fd(fd, &mut buf)?;
        if n == 0 {
            return Ok(());
        }
        out.extend_from_slice(&buf[..n]);
    }
}

/// Reads all bytes from `path`.
fn read_file_bytes(path: &CStr) -> Result<Vec<u8>, OsError> {
    let fd = os::open_read(path)?;
    let mut out = Vec::new();
    read_all_fd(fd.as_raw_fd(), &mut out)?;
    Ok(out)
}

fn store(read: Result<Vec<u8>, OsError>) -> i64 {
    match read {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => {
                with_state(|state| {
                    state.text = text.into_bytes();
                });
                OK
            }
            Err(_) => NOT_UTF8,
        },
        Err(error) => record_error(error),
    }
}

/// Writes the length of the selected buffer to `len` and returns a pointer to its bytes.
///
/// # Safety
///
/// - `len` is non-null, aligned, and writable for one `usize`.
/// - The caller copies the returned bytes before the next file call mutates the buffer.
#[expect(
    unsafe_code,
    reason = "writes through the raw pointer generated code passes"
)]
unsafe fn buffer_ptr(select: impl FnOnce(&FileState) -> &[u8], len: *mut usize) -> *const u8 {
    with_state(|state| {
        let buf = select(state);
        // SAFETY: the caller promises `len` is non-null, aligned, and writable.
        unsafe { len.write(buf.len()) };
        // SAFETY of the caller's later read: in non-test builds, the bytes stay in `STATE`, a
        // `static`, after the guard is dropped; in test builds, they stay in `TEST_STATE` for
        // this thread. In both cases, nothing changes them until the next file call.
        buf.as_ptr()
    })
}

/// Reads the file at `path` into the text buffer and returns a status code:
/// 0 for success, 1 for not found, 2 for permission denied, 3 for invalid UTF-8, or 4 for any
/// other error. On status 4, the error text is stored in the reason buffer.
///
/// # Safety
///
/// - `path` is non-null, even when `len` is 0.
/// - The `len` bytes starting at `path` are readable and lie within one allocation.
/// - `len` is at most `isize::MAX`.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name and passes a raw pointer"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_file_read(path: *const u8, len: usize) -> i64 {
    // SAFETY: the caller upholds the `# Safety` contract above.
    let path_bytes = unsafe { core::slice::from_raw_parts(path, len) };
    let path = match check_path(path_bytes) {
        Ok(path) => path,
        Err(message) => {
            set_reason(message);
            return OTHER;
        }
    };
    store(read_file_bytes(&path))
}

/// Writes `text` to the file at `path`, creating or truncating it, and returns the same status
/// codes as [`sisu_file_read`]. On status 4, the error text is stored in the reason buffer.
///
/// # Safety
///
/// - `path` and `text` are non-null, even when their lengths are 0.
/// - `path[..path_len]` and `text[..text_len]` are readable within their allocations.
/// - Both lengths are at most `isize::MAX`.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name and passes raw pointers"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_file_write(
    path: *const u8,
    path_len: usize,
    text: *const u8,
    text_len: usize,
) -> i64 {
    // SAFETY: the caller upholds the `# Safety` contract above for `path`.
    let path_bytes = unsafe { core::slice::from_raw_parts(path, path_len) };
    // SAFETY: the caller upholds the `# Safety` contract above for `text`.
    let text_bytes = unsafe { core::slice::from_raw_parts(text, text_len) };
    let path = match check_path(path_bytes) {
        Ok(path) => path,
        Err(message) => {
            set_reason(message);
            return OTHER;
        }
    };
    // `os::write_file_bytes` calls `open_trunc` then `write_all_fd`, which retries short writes
    // and `EINTR` until all bytes are written or an error occurs.
    match os::write_file_bytes(&path, text_bytes) {
        Ok(()) => OK,
        Err(error) => record_error(error),
    }
}

/// Returns a pointer to the bytes stored by the last successful [`sisu_file_read`], and writes
/// their length to `len`. The pointer is valid until the next file call.
///
/// # Safety
///
/// - `len` is non-null, aligned, and writable for one `usize`.
/// - The caller copies the returned bytes before the next file call.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name and passes a raw pointer"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_file_text(len: *mut usize) -> *const u8 {
    // SAFETY: the caller upholds the `# Safety` contract above.
    unsafe { buffer_ptr(|state| &state.text, len) }
}

/// Returns a pointer to the error text stored by the last status-4 file call.
/// Writes the text length to `len`. The pointer is valid until the next file call.
///
/// # Safety
///
/// - `len` is non-null, aligned, and writable for one `usize`.
/// - The caller copies the returned bytes before the next file call.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name and passes a raw pointer"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_file_reason(len: *mut usize) -> *const u8 {
    // SAFETY: the caller upholds the `# Safety` contract above.
    unsafe { buffer_ptr(|state| &state.reason, len) }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use alloc::ffi::CString;

    use super::{
        NOT_FOUND, NOT_UTF8, OK, OTHER, PERMISSION_DENIED, check_path, reason, set_reason,
        sisu_file_read, sisu_file_reason, sisu_file_text, sisu_file_write, status_of, store,
    };
    use crate::os::OsError;

    fn read_text() -> Vec<u8> {
        let mut len = 0;
        // SAFETY: `len` is writable, and no file call runs before the slice is copied.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let ptr = unsafe { sisu_file_text(&raw mut len) };
        if len == 0 {
            return Vec::new();
        }
        // SAFETY: `ptr` points to `len` readable bytes in the file buffer.
        #[expect(unsafe_code, reason = "reads the buffer returned by the C ABI")]
        unsafe { core::slice::from_raw_parts(ptr, len) }.to_vec()
    }

    fn read_reason() -> String {
        let mut len = 0;
        // SAFETY: `len` is writable, and no file call runs before the slice is copied.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let ptr = unsafe { sisu_file_reason(&raw mut len) };
        if len == 0 {
            return String::new();
        }
        // SAFETY: `ptr` points to `len` readable UTF-8 bytes in the file buffer.
        #[expect(unsafe_code, reason = "reads the buffer returned by the C ABI")]
        let bytes = unsafe { core::slice::from_raw_parts(ptr, len) };
        String::from_utf8(bytes.to_vec()).expect("reason bytes should be valid UTF-8")
    }

    /// GIVEN `OsError` values for not-found, permission-denied, and other errnos
    /// WHEN `status_of` and `reason` inspect them
    /// THEN each errno maps to its status code and `os error N` is omitted from `reason`
    #[test]
    fn status_should_map_each_error_kind() {
        assert_eq!(status_of(OsError(libc::ENOENT)), NOT_FOUND);
        assert_eq!(status_of(OsError(libc::EACCES)), PERMISSION_DENIED);
        assert_eq!(status_of(OsError(libc::EPERM)), PERMISSION_DENIED);
        assert_eq!(status_of(OsError(libc::EISDIR)), OTHER);
        assert_eq!(status_of(OsError(libc::ENOSPC)), OTHER);

        let err = OsError(libc::EISDIR);
        let formatted = format!("{err}");
        assert_eq!(
            formatted.strip_suffix(&format!(" (os error {})", libc::EISDIR)),
            Some(reason(err).as_str()),
            "unexpected format: {formatted:?}"
        );
        assert!(!reason(err).contains(" (os error "));
    }

    /// GIVEN a path slice that contains a NUL byte
    /// WHEN `check_path`, `sisu_file_read`, and `sisu_file_write` receive it
    /// THEN each fails with status `OTHER` and reason `the path contains a NUL character`
    #[test]
    fn nul_path_should_fail_before_a_system_call() {
        assert_eq!(
            check_path(b"a\0b"),
            Err("the path contains a NUL character")
        );
        assert_eq!(
            check_path(b"plain/path.txt"),
            Ok(CString::new("plain/path.txt").expect("path holds no NUL byte"))
        );

        let path = b"a\0b";
        // SAFETY: `path` is non-null and readable for its length.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let read_status = unsafe { sisu_file_read(path.as_ptr(), path.len()) };
        assert_eq!(read_status, OTHER);
        assert_eq!(read_reason(), "the path contains a NUL character");

        let text = b"hello";
        // SAFETY: `path` and `text` are non-null and readable for their lengths.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let write_status =
            unsafe { sisu_file_write(path.as_ptr(), path.len(), text.as_ptr(), text.len()) };
        assert_eq!(write_status, OTHER);
        assert_eq!(read_reason(), "the path contains a NUL character");
    }

    /// GIVEN valid UTF-8, invalid UTF-8, empty bytes, and `OsError` results
    /// WHEN `store` saves each result
    /// THEN `sisu_file_text` and `sisu_file_reason` expose the stored bytes and status
    #[test]
    fn text_should_point_into_the_stored_buffer() {
        assert_eq!(store(Ok(b"hello\nworld".to_vec())), OK);
        assert_eq!(read_text(), b"hello\nworld");

        assert_eq!(store(Ok(Vec::new())), OK);
        assert_eq!(read_text(), b"");

        assert_eq!(store(Ok(vec![0xFF, 0xFE])), NOT_UTF8);

        assert_eq!(store(Err(OsError(libc::ENOENT))), NOT_FOUND);
        assert_eq!(store(Err(OsError(libc::EACCES))), PERMISSION_DENIED);
        assert_eq!(store(Err(OsError(libc::EPERM))), PERMISSION_DENIED);

        assert_eq!(store(Err(OsError(libc::ENOSPC))), OTHER);
        assert_eq!(read_reason(), reason(OsError(libc::ENOSPC)));
        assert!(!read_reason().contains(" (os error "));

        set_reason("disk full");
        assert_eq!(read_reason(), "disk full");
    }

    /// GIVEN a temporary directory path
    /// WHEN `sisu_file_write` and `sisu_file_read` access files, a directory, and missing paths
    /// THEN round-trip text, empty files, invalid UTF-8, directory errors, and missing paths behave
    /// as specified
    #[test]
    #[cfg_attr(miri, ignore = "Miri's isolation refuses file calls")]
    fn read_should_return_the_file_text() {
        let dir = std::env::temp_dir().join(format!("sisu-runtime-file-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir should be created");
        let file = dir.join("sample.txt");
        let path = file.to_str().expect("temp path should be UTF-8").as_bytes();

        let first = b"a\nb";
        // SAFETY: `path` and `first` are non-null and readable for their lengths.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let status =
            unsafe { sisu_file_write(path.as_ptr(), path.len(), first.as_ptr(), first.len()) };
        assert_eq!(status, OK);
        // SAFETY: `path` is non-null and readable for its length.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let status = unsafe { sisu_file_read(path.as_ptr(), path.len()) };
        assert_eq!(status, OK);
        assert_eq!(read_text(), b"a\nb");

        // Writing empty bytes truncates the previous contents.
        let empty = b"";
        // SAFETY: `path` and `empty` are non-null and readable for their lengths.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let status =
            unsafe { sisu_file_write(path.as_ptr(), path.len(), empty.as_ptr(), empty.len()) };
        assert_eq!(status, OK);
        // SAFETY: `path` is non-null and readable for its length.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let status = unsafe { sisu_file_read(path.as_ptr(), path.len()) };
        assert_eq!(status, OK);
        assert_eq!(read_text(), b"");

        // Invalid UTF-8 bytes fail with `NOT_UTF8`.
        std::fs::write(&file, [0xFF, 0xFE]).expect("invalid UTF-8 fixture should be written");
        // SAFETY: `path` is non-null and readable for its length.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let status = unsafe { sisu_file_read(path.as_ptr(), path.len()) };
        assert_eq!(status, NOT_UTF8);

        // Reading a directory fails with `OTHER` and a non-empty reason without `(os error N)`.
        let dir_path = dir.to_str().expect("temp dir should be UTF-8").as_bytes();
        // SAFETY: `dir_path` is non-null and readable for its length.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let status = unsafe { sisu_file_read(dir_path.as_ptr(), dir_path.len()) };
        assert_eq!(status, OTHER);
        let dir_reason = read_reason();
        assert_ne!(dir_reason, "");
        assert!(!dir_reason.contains(" (os error "));

        // Writing to a directory fails with `OTHER` and a non-empty reason without `(os error N)`.
        // SAFETY: `dir_path` and `first` are non-null and readable for their lengths.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let status = unsafe {
            sisu_file_write(
                dir_path.as_ptr(),
                dir_path.len(),
                first.as_ptr(),
                first.len(),
            )
        };
        assert_eq!(status, OTHER);
        let write_dir_reason = read_reason();
        assert_ne!(write_dir_reason, "");
        assert!(!write_dir_reason.contains(" (os error "));

        // Reading a missing file fails with `NOT_FOUND`.
        let missing = dir.join("missing.txt");
        let missing_path = missing
            .to_str()
            .expect("missing path should be UTF-8")
            .as_bytes();
        // SAFETY: `missing_path` is non-null and readable for its length.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let status = unsafe { sisu_file_read(missing_path.as_ptr(), missing_path.len()) };
        assert_eq!(status, NOT_FOUND);

        // Writing under a missing parent directory fails with `NOT_FOUND`.
        let missing_parent = dir.join("missing/file.txt");
        let missing_parent_path = missing_parent
            .to_str()
            .expect("missing parent path should be UTF-8")
            .as_bytes();
        // SAFETY: `missing_parent_path` and `first` are non-null and readable for their lengths.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let status = unsafe {
            sisu_file_write(
                missing_parent_path.as_ptr(),
                missing_parent_path.len(),
                first.as_ptr(),
                first.len(),
            )
        };
        assert_eq!(status, NOT_FOUND);

        drop(std::fs::remove_dir_all(&dir));
    }
}
