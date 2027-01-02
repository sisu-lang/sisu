//! Reading and writing files for Sisu's `read_file` and `write_file`.

use std::cell::RefCell;
use std::io;

const OK: i64 = 0;
const NOT_FOUND: i64 = 1;
const PERMISSION_DENIED: i64 = 2;
const NOT_UTF8: i64 = 3;
const OTHER: i64 = 4;

thread_local! {
    static TEXT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static REASON: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

fn status_of(error: &io::Error) -> i64 {
    match error.kind() {
        io::ErrorKind::NotFound => NOT_FOUND,
        io::ErrorKind::PermissionDenied => PERMISSION_DENIED,
        _ => OTHER,
    }
}

fn reason(error: &io::Error) -> String {
    let text = error.to_string();
    if let Some(code) = error.raw_os_error()
        && let Some(head) = text.strip_suffix(&format!(" (os error {code})"))
    {
        return head.to_owned();
    }
    text
}

fn check_path(bytes: &[u8]) -> Result<&str, &'static str> {
    if bytes.contains(&0) {
        return Err("the path contains a NUL character");
    }
    // A Sisu string is valid UTF-8; abort rather than expose invalid bytes.
    Ok(core::str::from_utf8(bytes).unwrap_or_else(|_| std::process::abort()))
}

fn set_reason(message: &str) {
    REASON.with(|cell| {
        let mut buf = cell.borrow_mut();
        buf.clear();
        buf.extend_from_slice(message.as_bytes());
    });
}

fn record_error(error: &io::Error) -> i64 {
    let status = status_of(error);
    if status == OTHER {
        set_reason(&reason(error));
    }
    status
}

fn store(read: io::Result<Vec<u8>>) -> i64 {
    match read {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => {
                TEXT.with(|cell| {
                    *cell.borrow_mut() = text.into_bytes();
                });
                OK
            }
            Err(_) => NOT_UTF8,
        },
        Err(error) => record_error(&error),
    }
}

/// Writes the length of the thread-local buffer to `len` and returns a pointer to its bytes.
///
/// # Safety
///
/// - `len` is non-null, aligned, and writable for one `usize`.
/// - The caller copies the returned bytes before the next file call mutates the buffer.
#[expect(
    unsafe_code,
    reason = "writes through the raw pointer generated code passes"
)]
unsafe fn buffer_ptr(
    key: &'static std::thread::LocalKey<RefCell<Vec<u8>>>,
    len: *mut usize,
) -> *const u8 {
    key.with(|cell| {
        let buf = cell.borrow();
        // SAFETY: the caller promises `len` is non-null, aligned, and writable.
        unsafe { len.write(buf.len()) };
        // SAFETY of the caller's later read: the bytes stay allocated in the thread-local
        // `Vec<u8>` until the next file call on this thread replaces or clears it.
        buf.as_ptr()
    })
}

/// Reads the file at `path` into the thread-local text buffer and returns a status code:
/// 0 for success, 1 for not found, 2 for permission denied, 3 for invalid UTF-8, or 4 for any
/// other error. On status 4, the error text is stored in the thread-local reason buffer.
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
    let path_bytes = unsafe { std::slice::from_raw_parts(path, len) };
    let path = match check_path(path_bytes) {
        Ok(path) => path,
        Err(message) => {
            set_reason(message);
            return OTHER;
        }
    };
    store(std::fs::read(path))
}

/// Writes `text` to the file at `path`, creating or truncating it, and returns the same status
/// codes as [`sisu_file_read`]. On status 4, the error text is stored in the thread-local reason
/// buffer.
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
    let path_bytes = unsafe { std::slice::from_raw_parts(path, path_len) };
    // SAFETY: the caller upholds the `# Safety` contract above for `text`.
    let text_bytes = unsafe { std::slice::from_raw_parts(text, text_len) };
    let path = match check_path(path_bytes) {
        Ok(path) => path,
        Err(message) => {
            set_reason(message);
            return OTHER;
        }
    };
    // `std::fs::write` calls `File::create(path)?.write_all(text_bytes)`, which retries short
    // writes and `Interrupted` until all bytes are written or an error occurs.
    match std::fs::write(path, text_bytes) {
        Ok(()) => OK,
        Err(error) => record_error(&error),
    }
}

/// Returns a pointer to the bytes stored by the last successful [`sisu_file_read`] on this
/// thread, and writes their length to `len`. The pointer is valid until the next file call on
/// this thread.
///
/// # Safety
///
/// - `len` is non-null, aligned, and writable for one `usize`.
/// - The caller copies the returned bytes before the next file call on this thread.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name and passes a raw pointer"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_file_text(len: *mut usize) -> *const u8 {
    // SAFETY: the caller upholds the `# Safety` contract above.
    unsafe { buffer_ptr(&TEXT, len) }
}

/// Returns a pointer to the error text stored by the last status-4 file call on this thread.
/// Writes the text length to `len`. The pointer is valid until the next file call on this thread.
///
/// # Safety
///
/// - `len` is non-null, aligned, and writable for one `usize`.
/// - The caller copies the returned bytes before the next file call on this thread.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name and passes a raw pointer"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_file_reason(len: *mut usize) -> *const u8 {
    // SAFETY: the caller upholds the `# Safety` contract above.
    unsafe { buffer_ptr(&REASON, len) }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use std::io;

    use super::{
        NOT_FOUND, NOT_UTF8, OK, OTHER, PERMISSION_DENIED, check_path, reason, sisu_file_read,
        sisu_file_reason, sisu_file_text, sisu_file_write, status_of, store,
    };

    fn read_text() -> Vec<u8> {
        let mut len = 0;
        // SAFETY: `len` is writable, and no file call runs before the slice is copied.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let ptr = unsafe { sisu_file_text(&raw mut len) };
        if len == 0 {
            return Vec::new();
        }
        // SAFETY: `ptr` points to `len` readable bytes in the thread-local buffer.
        #[expect(unsafe_code, reason = "reads the buffer returned by the C ABI")]
        unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec()
    }

    fn read_reason() -> String {
        let mut len = 0;
        // SAFETY: `len` is writable, and no file call runs before the slice is copied.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let ptr = unsafe { sisu_file_reason(&raw mut len) };
        if len == 0 {
            return String::new();
        }
        // SAFETY: `ptr` points to `len` readable UTF-8 bytes in the thread-local buffer.
        #[expect(unsafe_code, reason = "reads the buffer returned by the C ABI")]
        let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
        String::from_utf8(bytes.to_vec()).expect("reason bytes should be valid UTF-8")
    }

    /// GIVEN `io::Error` values for not-found, permission-denied, and other kinds
    /// WHEN `status_of` and `reason` inspect them
    /// THEN each kind maps to its status code and `os error N` is stripped from `reason`
    #[test]
    fn status_should_map_each_error_kind() {
        assert_eq!(
            status_of(&io::Error::from(io::ErrorKind::NotFound)),
            NOT_FOUND
        );
        assert_eq!(
            status_of(&io::Error::from(io::ErrorKind::PermissionDenied)),
            PERMISSION_DENIED
        );
        assert_eq!(
            status_of(&io::Error::from(io::ErrorKind::IsADirectory)),
            OTHER
        );
        assert_eq!(
            status_of(&io::Error::from(io::ErrorKind::StorageFull)),
            OTHER
        );

        let with_os = io::Error::from_raw_os_error(21);
        let formatted = with_os.to_string();
        assert_eq!(
            formatted.strip_suffix(" (os error 21)"),
            Some(reason(&with_os).as_str()),
            "unexpected format: {formatted:?}"
        );
        // A custom error keeps its text verbatim even if it looks like an OS suffix.
        assert_eq!(
            reason(&io::Error::other("custom (os error 99)")),
            "custom (os error 99)"
        );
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
        assert_eq!(check_path(b"plain/path.txt"), Ok("plain/path.txt"));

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

    /// GIVEN valid UTF-8, invalid UTF-8, empty bytes, and an `io::Error`
    /// WHEN `store` saves each result
    /// THEN `sisu_file_text` and `sisu_file_reason` expose the stored bytes and status
    #[test]
    fn text_should_point_into_the_stored_buffer() {
        assert_eq!(store(Ok(b"hello\nworld".to_vec())), OK);
        assert_eq!(read_text(), b"hello\nworld");

        assert_eq!(store(Ok(Vec::new())), OK);
        assert_eq!(read_text(), b"");

        assert_eq!(store(Ok(vec![0xFF, 0xFE])), NOT_UTF8);

        assert_eq!(
            store(Err(io::Error::from(io::ErrorKind::NotFound))),
            NOT_FOUND
        );
        assert_eq!(
            store(Err(io::Error::from(io::ErrorKind::PermissionDenied))),
            PERMISSION_DENIED
        );

        assert_eq!(store(Err(io::Error::other("disk full"))), OTHER);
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
