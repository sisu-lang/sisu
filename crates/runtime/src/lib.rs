//! The Sisu runtime: functions that compiled Sisu programs call over the C ABI.
#![cfg_attr(not(test), no_std)]
#![cfg_attr(all(coverage_nightly, test), feature(coverage_attribute))]

extern crate alloc;

pub mod args;
pub mod deferred;
pub mod exit;
pub mod float;
mod os;
pub mod show;
pub mod stack;
pub mod stdin;
mod sync;
pub mod test_support;
pub mod text;

use alloc::alloc::{Layout, alloc, dealloc, realloc};
use alloc::borrow::Cow;
use alloc::format;
use alloc::string::String;
use core::fmt::Write as _;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use os::{OsError, OwnedFd};
use sync::SpinLock;

/// Number of objects `sisu_alloc` returned that `sisu_free` has not yet freed.
///
/// A Sisu program runs on one thread, so a separate load and store keep the count exact.
/// `fetch_add` and `fetch_sub` would be locked instructions, each a full memory barrier on
/// x86-64, on every allocation and free: a quarter of the `binary_trees` benchmark's time.
/// Tasks on several threads (ADR 0010) will need a count per thread.
static LIVE: AtomicU64 = AtomicU64::new(0);

/// Prints `value` and a newline to standard output. Sisu's `print` calls this for an `i64`
/// argument.
#[cfg_attr(
    not(test),
    expect(
        unsafe_code,
        reason = "generated code calls this function by its unmangled symbol name"
    )
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_print_int(value: i64) {
    print_bytes(text::int_text(value, &mut [0; 20]));
}

/// Prints `value` and a newline to standard output. Sisu's `print` calls this for a `u64`
/// argument.
#[cfg_attr(
    not(test),
    expect(
        unsafe_code,
        reason = "generated code calls this function by its unmangled symbol name"
    )
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_print_u64(value: u64) {
    print_bytes(text::u64_text(value, &mut [0; 20]));
}

/// Prints `value` and a newline to standard output. Sisu's `print` calls this for an `f32`
/// argument.
#[cfg_attr(
    not(test),
    expect(
        unsafe_code,
        reason = "generated code calls this function by its unmangled symbol name"
    )
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_print_f32(value: f32) {
    print_bytes(float::shortest_f32(value, &mut [0; 19]));
}

/// Prints `value` and a newline to standard output. Sisu's `print` calls this for an `f64`
/// argument.
#[cfg_attr(
    not(test),
    expect(
        unsafe_code,
        reason = "generated code calls this function by its unmangled symbol name"
    )
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_print_f64(value: f64) {
    print_bytes(float::shortest(value, &mut [0; 24]));
}

/// Prints `true` or `false` and a newline to standard output. Sisu's `print` calls this
/// for a `bool` argument.
#[cfg_attr(
    not(test),
    expect(
        unsafe_code,
        reason = "generated code calls this function by its unmangled symbol name"
    )
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_print_bool(value: bool) {
    print_bytes(text::bool_text(value));
}

/// Writes `value` and a newline to standard error. Sisu's `eprint` calls this for an `i64`
/// argument.
#[cfg_attr(
    not(test),
    expect(
        unsafe_code,
        reason = "generated code calls this function by its unmangled symbol name"
    )
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_eprint_int(value: i64) {
    eprint_bytes(text::int_text(value, &mut [0; 20]));
}

/// Writes `value` and a newline to standard error. Sisu's `eprint` calls this for a `u64`
/// argument.
#[cfg_attr(
    not(test),
    expect(
        unsafe_code,
        reason = "generated code calls this function by its unmangled symbol name"
    )
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_eprint_u64(value: u64) {
    eprint_bytes(text::u64_text(value, &mut [0; 20]));
}

/// Writes `value` and a newline to standard error. Sisu's `eprint` calls this for an `f32`
/// argument.
#[cfg_attr(
    not(test),
    expect(
        unsafe_code,
        reason = "generated code calls this function by its unmangled symbol name"
    )
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_eprint_f32(value: f32) {
    eprint_bytes(float::shortest_f32(value, &mut [0; 19]));
}

/// Writes `value` and a newline to standard error. Sisu's `eprint` calls this for an `f64`
/// argument.
#[cfg_attr(
    not(test),
    expect(
        unsafe_code,
        reason = "generated code calls this function by its unmangled symbol name"
    )
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_eprint_f64(value: f64) {
    eprint_bytes(float::shortest(value, &mut [0; 24]));
}

/// Writes `true` or `false` and a newline to standard error. Sisu's `eprint` calls this for a
/// `bool` argument.
#[cfg_attr(
    not(test),
    expect(
        unsafe_code,
        reason = "generated code calls this function by its unmangled symbol name"
    )
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_eprint_bool(value: bool) {
    eprint_bytes(text::bool_text(value));
}

/// Bytes `print` collects before it writes them out, when standard output is not a terminal.
const BUFFER_CAPACITY: usize = 8192;

/// The longest line `print` writes: an `i64` or a `u64` (20 bytes) and a newline.
const LONGEST_LINE: usize = 21;

/// The buffer's size: a line that starts below `BUFFER_CAPACITY` still fits.
const RESERVED: usize = BUFFER_CAPACITY + LONGEST_LINE;

/// Where `print` output goes, fixed at the first `print`.
struct Sink {
    /// A duplicate of file descriptor 1. `None` when standard output is closed: output is then
    /// dropped, as Rust's `println!` does.
    file: Option<OwnedFd>,
    /// Whether standard output is a terminal, which gets a write per line.
    line_buffered: bool,
}

impl Sink {
    /// Returns a closed, block-buffered sink with all-zero bytes so `STDOUT` stays in `.bss`.
    const fn empty() -> Sink {
        Sink {
            file: None,
            line_buffered: false,
        }
    }

    /// Duplicates file descriptor 1. A closed standard output (`EBADF`) is not an error: its
    /// output is dropped. Any other failure, such as `EMFILE`, is one the caller reports.
    fn open() -> Result<Sink, OsError> {
        let file = match os::dup(1) {
            Ok(fd) => Some(fd),
            Err(OsError(libc::EBADF)) => None,
            Err(error) => return Err(error),
        };
        Ok(Sink {
            line_buffered: os::isatty(1),
            file,
        })
    }
}

/// What `print` has collected and not yet written. Like C stdio, it writes at once to a
/// terminal and in blocks otherwise.
struct Stdout {
    buffer: [u8; RESERVED],
    len: usize,
    opened: bool,
    sink: Sink,
}

impl Stdout {
    /// Adds `bytes` and a newline. Bytes that would outgrow the buffer go straight out, after
    /// what the buffer holds.
    fn append_bytes(&mut self, bytes: &[u8]) -> Result<(), OsError> {
        self.append_piece(bytes)?;
        self.finish_line()
    }

    /// Adds `bytes`, a piece of a line, and leaves one byte of room for the newline that
    /// `finish_line` adds. The buffer may hold the start of a line, up to `RESERVED` bytes.
    /// Bytes that would outgrow it go straight out, after what it holds.
    fn append_piece(&mut self, bytes: &[u8]) -> Result<(), OsError> {
        self.open()?;
        if bytes.len() < RESERVED - self.len {
            let end = self.len + bytes.len();
            self.buffer[self.len..end].copy_from_slice(bytes);
            self.len = end;
        } else {
            self.flush()?;
            write_to(self.sink.file.as_ref(), bytes)?;
        }
        Ok(())
    }

    /// Ends the line that `append_piece` has written. A line with no piece has not opened the
    /// sink yet, and a newline buffered with no sink would be lost at the final flush.
    fn finish_line(&mut self) -> Result<(), OsError> {
        self.open()?;
        self.buffer[self.len] = b'\n';
        self.len += 1;
        self.end_line()
    }

    /// Opens the sink at the first `print`.
    fn open(&mut self) -> Result<(), OsError> {
        if !self.opened {
            self.sink = Sink::open()?;
            self.opened = true;
        }
        Ok(())
    }

    /// Writes out the buffer when the terminal wants each line, or when it is full enough.
    fn end_line(&mut self) -> Result<(), OsError> {
        if self.sink.line_buffered || self.len >= BUFFER_CAPACITY {
            self.flush()
        } else {
            Ok(())
        }
    }

    /// Writes out the buffer. The buffer is emptied even when the write fails, so nothing
    /// tries the same bytes again, and the panic that a failure causes is the only error.
    fn flush(&mut self) -> Result<(), OsError> {
        let result = write_to(self.sink.file.as_ref(), &self.buffer[..self.len]);
        self.len = 0;
        result
    }
}

/// Writes `bytes` to `file`; with no file, standard output is closed and they are dropped.
fn write_to(file: Option<&OwnedFd>, bytes: &[u8]) -> Result<(), OsError> {
    match file {
        Some(fd) => os::write_all_fd(fd.as_raw_fd(), bytes),
        None => Ok(()),
    }
}

static STDOUT: SpinLock<Stdout> = SpinLock::new(Stdout {
    buffer: [0; RESERVED],
    len: 0,
    opened: false,
    sink: Sink::empty(),
});

/// Runs `f` on the output buffer.
fn with_stdout<R>(f: impl FnOnce(&mut Stdout) -> R) -> R {
    f(&mut STDOUT.lock())
}

/// Adds `bytes` and a newline to the output. A failed write is a Sisu panic: `println!`
/// would panic and, with `panic = "abort"`, kill the program with SIGABRT. A pipe with no
/// reader still kills the program with SIGPIPE, as it does a C program.
fn print_bytes(bytes: &[u8]) {
    // The lock is released here: the panic below flushes the buffer through it again.
    let result = with_stdout(|out| out.append_bytes(bytes));
    if let Err(error) = result {
        stdout_panic(error);
    }
}

/// Buffer size for `StderrBuf`: holds a typical panic line in one write.
const STDERR_BUF_CAPACITY: usize = 512;

/// Buffer size for `eprint_bytes`: matches Linux `PIPE_BUF` for single-write atomicity.
const EPRINT_LINE_CAP: usize = 4096;

/// Stack-buffered writer for standard error that ignores write errors.
struct StderrBuf {
    fd: i32,
    buf: [u8; STDERR_BUF_CAPACITY],
    len: usize,
}

impl StderrBuf {
    const fn new(fd: i32) -> Self {
        Self {
            fd,
            buf: [0; STDERR_BUF_CAPACITY],
            len: 0,
        }
    }

    fn flush(&mut self) {
        if self.len > 0 {
            let _ = os::write_all_fd(self.fd, &self.buf[..self.len]);
            self.len = 0;
        }
    }
}

impl core::fmt::Write for StderrBuf {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let mut bytes = s.as_bytes();
        while !bytes.is_empty() {
            let space = STDERR_BUF_CAPACITY - self.len;
            if space == 0 {
                self.flush();
                continue;
            }
            if self.len == 0 && bytes.len() >= STDERR_BUF_CAPACITY {
                let _ = os::write_all_fd(self.fd, bytes);
                break;
            }
            let take = bytes.len().min(space);
            self.buf[self.len..self.len + take].copy_from_slice(&bytes[..take]);
            self.len += take;
            bytes = &bytes[take..];
        }
        Ok(())
    }
}

/// Writes formatted text to `fd` with a stack buffer, ignoring write errors.
fn eprint_fmt_to(fd: i32, args: core::fmt::Arguments<'_>) {
    let mut err = StderrBuf::new(fd);
    let _ = err.write_fmt(args);
    err.flush();
}

/// Writes formatted text to standard error, ignoring write errors.
pub(crate) fn eprint_fmt(args: core::fmt::Arguments<'_>) {
    eprint_fmt_to(2, args);
}

/// Writes `bytes` and a newline to `fd` without heap allocation. Lines below `EPRINT_LINE_CAP`
/// use one `write_all_fd` call; longer lines write the bytes and then the newline.
fn eprint_bytes_to(fd: i32, bytes: &[u8]) {
    if bytes.len() < EPRINT_LINE_CAP {
        let mut line = [0_u8; EPRINT_LINE_CAP];
        line[..bytes.len()].copy_from_slice(bytes);
        line[bytes.len()] = b'\n';
        let _ = os::write_all_fd(fd, &line[..=bytes.len()]);
    } else {
        let _ = os::write_all_fd(fd, bytes);
        let _ = os::write_all_fd(fd, b"\n");
    }
}

/// Writes `bytes` and a newline to standard error with one `write_all_fd`, so a line up to
/// `PIPE_BUF` is not split by another writer. Nothing waits in a buffer between calls, and the
/// result is ignored: a closed or failing standard error drops the line, as it does a panic's.
/// A pipe with no reader still kills the program with SIGPIPE.
fn eprint_bytes(bytes: &[u8]) {
    eprint_bytes_to(2, bytes);
}

fn stdout_panic(error: OsError) -> ! {
    exit_with_panic(
        format_args!("sisu: panic: "),
        format_args!("standard output could not be written: {error}"),
    )
}

/// Writes out what `print` has collected; a failed write is the panic of `print_bytes`.
fn flush_or_panic() {
    let result = with_stdout(Stdout::flush);
    if let Err(error) = result {
        stdout_panic(error);
    }
}

/// Writes out what `print` has collected. The generated C `main` calls this when `sisu.main`
/// returns, so a program that ends normally delivers all its output.
#[cfg_attr(
    not(test),
    expect(
        unsafe_code,
        reason = "generated code calls this function by its unmangled symbol name"
    )
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_flush_stdout() {
    flush_or_panic();
}

/// Prints `sisu: panic at <msg>` to standard error and exits with code 101.
///
/// Lines printed before the panic are written to standard output first, so they come out
/// before the panic line.
///
/// # Safety
///
/// - `msg` is non-null, even when `len` is 0.
/// - The `len` bytes starting at `msg` are readable and lie within one allocation.
/// - Nothing writes to those bytes for the duration of the call.
/// - `len` is at most `isize::MAX`.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name and passes a raw pointer"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_panic(msg: *const u8, len: usize) -> ! {
    // SAFETY: the caller upholds the `# Safety` contract above, which is `raw_text`'s.
    let msg = unsafe { raw_text(msg, len) };
    if let Some((at, payload)) = msg.rsplit_once(": ") {
        exit_with_panic(
            format_args!("sisu: panic at {at}: "),
            format_args!("{payload}"),
        )
    }
    exit_with_panic(format_args!("sisu: panic at "), format_args!("{msg}"))
}

/// The `len` bytes at `msg` as text, each ill-formed sequence replaced by `U+FFFD`, for a
/// panic line. The panic functions exit, so their tests run in a child process, out of Miri's
/// reach; this function is what Miri checks of their reads.
///
/// # Safety
///
/// `msg` and `len` meet the contract of [`sisu_panic`].
#[expect(unsafe_code, reason = "reads the raw pointer generated code passed")]
unsafe fn raw_text<'a>(msg: *const u8, len: usize) -> Cow<'a, str> {
    // SAFETY: the caller upholds the contract above, which is exactly what `from_raw_parts`
    // requires for a `u8` slice.
    String::from_utf8_lossy(unsafe { core::slice::from_raw_parts(msg, len) })
}

/// Prints `sisu: panic at <at>: <msg>` to standard error and exits with code 101. Generated
/// code calls this for a `panic(msg)` call; `at` is its source location.
///
/// # Safety
///
/// `at` and `at_len`, and `msg` and `msg_len`, each meet the contract of `msg` and `len` for
/// [`sisu_panic`].
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name and passes raw pointers"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_panic_message(
    at: *const u8,
    at_len: usize,
    msg: *const u8,
    msg_len: usize,
) -> ! {
    // SAFETY: the caller upholds the `# Safety` contract above, which is `raw_text`'s for
    // the pair `at` and `at_len`.
    let at = unsafe { raw_text(at, at_len) };
    // SAFETY: the same contract gives it for the pair `msg` and `msg_len`.
    let msg = unsafe { raw_text(msg, msg_len) };
    exit_with_panic(format_args!("sisu: panic at {at}: "), format_args!("{msg}"))
}

/// Indents continuation lines after `\n` by 9 spaces so they align under `  left:  ` / `  right: `.
fn indent_after_newlines(text: &str) -> Cow<'_, str> {
    if !text.contains('\n') {
        return Cow::Borrowed(text);
    }
    Cow::Owned(text.replace('\n', "\n         "))
}

/// Prints a plain assertion failure panic to standard error and exits with code 101.
///
/// # Safety
///
/// - `at`/`at_len` and `expr`/`expr_len` each meet the contract of [`sisu_panic`].
/// - `msg` is either null (meaning no custom message) or meets the contract of [`sisu_panic`]
///   with `msg_len`.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name and passes raw pointers"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_panic_assert(
    at: *const u8,
    at_len: usize,
    expr: *const u8,
    expr_len: usize,
    msg: *const u8,
    msg_len: usize,
) -> ! {
    // SAFETY: the caller upholds the `# Safety` contract above for `at` and `expr`.
    let at = unsafe { raw_text(at, at_len) };
    // SAFETY: the caller upholds the `# Safety` contract above for `expr`.
    let expr = unsafe { raw_text(expr, expr_len) };
    if msg.is_null() {
        exit_with_panic(
            format_args!("sisu: panic at {at}: "),
            format_args!("assertion failed: {expr}"),
        )
    }
    // SAFETY: `msg` is non-null, so the caller upholds the `# Safety` contract for `msg`.
    let msg = unsafe { raw_text(msg, msg_len) };
    exit_with_panic(
        format_args!("sisu: panic at {at}: "),
        format_args!("assertion failed: {msg}"),
    )
}

/// Prints a comparison assertion failure panic to standard error and exits with code 101.
///
/// # Safety
///
/// - `at`/`at_len`, `expr`/`expr_len`, `left`/`left_len`, and `right`/`right_len` each meet the
///   contract of [`sisu_panic`].
/// - `msg` is either null (meaning no custom message) or meets the contract of [`sisu_panic`]
///   with `msg_len`.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name and passes raw pointers"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_panic_assert_cmp(
    at: *const u8,
    at_len: usize,
    expr: *const u8,
    expr_len: usize,
    msg: *const u8,
    msg_len: usize,
    left: *const u8,
    left_len: usize,
    right: *const u8,
    right_len: usize,
) -> ! {
    // SAFETY: the caller upholds the `# Safety` contract above for `at`, `expr`, `left`, `right`.
    let at = unsafe { raw_text(at, at_len) };
    // SAFETY: the caller upholds the `# Safety` contract above for `expr`.
    let expr = unsafe { raw_text(expr, expr_len) };
    // SAFETY: the caller upholds the `# Safety` contract above for `left`.
    let left = unsafe { raw_text(left, left_len) };
    // SAFETY: the caller upholds the `# Safety` contract above for `right`.
    let right = unsafe { raw_text(right, right_len) };
    let left = indent_after_newlines(&left);
    let right = indent_after_newlines(&right);
    if msg.is_null() {
        exit_with_panic(
            format_args!("sisu: panic at {at}: "),
            format_args!("assertion failed: {expr}\n  left:  {left}\n  right: {right}"),
        )
    }
    // SAFETY: `msg` is non-null, so the caller upholds the `# Safety` contract for `msg`.
    let msg = unsafe { raw_text(msg, msg_len) };
    exit_with_panic(
        format_args!("sisu: panic at {at}: "),
        format_args!("assertion failed: {msg} ({expr})\n  left:  {left}\n  right: {right}"),
    )
}

/// Prints `sisu: panic at <msg>: index <index> out of bounds for length <length>` to
/// standard error and exits with code 101. Generated code calls this for a failed array
/// index check; `msg` is the source location of the index expression.
///
/// # Safety
///
/// `msg` and `len` meet the same contract as for [`sisu_panic`].
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name and passes a raw pointer"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_panic_bounds(
    msg: *const u8,
    len: usize,
    index: i64,
    length: i64,
) -> ! {
    // SAFETY: the caller upholds the `# Safety` contract above, which is `raw_text`'s.
    let msg = unsafe { raw_text(msg, len) };
    exit_with_panic(
        format_args!("sisu: panic at {msg}: "),
        format_args!("index {index} out of bounds for length {length}"),
    )
}

/// Formats the panic message payload for an out-of-range shift amount into `buf`.
fn format_shift_panic<'a>(buf: &'a mut [u8; 96], amount: i64, ty: &str) -> &'a str {
    let mut writer = text::BufWriter::new(buf);
    if write!(writer, "shift amount {amount} is out of range for {ty}").is_err() {
        return "shift amount out of range";
    }
    let len = writer.len();
    core::str::from_utf8(&buf[..len]).unwrap_or("shift amount out of range")
}

/// Prints `sisu: panic at <msg>: shift amount <amount> is out of range for <ty>` to standard error
/// and exits with code 101.
///
/// # Safety
///
/// `msg`/`len` and `ty`/`ty_len` must point to valid UTF-8 bytes as required by [`sisu_panic`].
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name and passes raw pointers"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_panic_shift(
    msg: *const u8,
    len: usize,
    amount: i64,
    ty: *const u8,
    ty_len: usize,
) -> ! {
    // SAFETY: the caller upholds the `# Safety` contract above, which is `raw_text`'s.
    let msg = unsafe { raw_text(msg, len) };
    // SAFETY: the caller upholds the `# Safety` contract above, which is `raw_text`'s.
    let ty = unsafe { raw_text(ty, ty_len) };
    let mut buf = [0_u8; 96];
    let payload = format_shift_panic(&mut buf, amount, &ty);
    exit_with_panic(
        format_args!("sisu: panic at {msg}: "),
        format_args!("{payload}"),
    )
}

// The `kind` of `sisu_panic_range` is a bit set. Bits 0 and 1 are the check that failed. Codegen
// has a copy of each number (`codegen/abi.rs`), and a test compares them.
/// The check that failed: a negative start.
const RANGE_NEGATIVE_START: i64 = 0;
/// The check that failed: an end past the length.
const RANGE_END_PAST_LENGTH: i64 = 1;
/// The check that failed: a start past the end.
const RANGE_START_PAST_END: i64 = 2;
/// The check that failed: a byte of a string inside a character.
const RANGE_INSIDE_CHARACTER: i64 = 3;
/// The mask of the check.
const RANGE_CHECK: i64 = 3;
/// The range is `..=`.
const RANGE_INCLUSIVE: i64 = 4;
/// The range has an end.
const RANGE_HAS_END: i64 = 8;
/// The value is a string, not an array.
const RANGE_STRING: i64 = 16;

/// The text of a range panic after `sisu: panic at <at>: `. `start` and `end` are the bounds as
/// the program wrote them, with a missing start as 0; for the check `RANGE_INSIDE_CHARACTER`,
/// `start` is the byte position. `len` is the length of the value.
fn range_text(kind: i64, start: i64, end: i64, len: i64) -> String {
    let inclusive = kind & RANGE_INCLUSIVE != 0;
    match kind & RANGE_CHECK {
        RANGE_NEGATIVE_START => format!("range start {start} is negative"),
        RANGE_END_PAST_LENGTH if !inclusive => format!("range end {end} is past length {len}"),
        RANGE_END_PAST_LENGTH if len > 0 => {
            format!("range end {end} is past the last index {}", len - 1)
        }
        RANGE_END_PAST_LENGTH => {
            let value = if kind & RANGE_STRING != 0 {
                "string"
            } else {
                "array"
            };
            format!("range end {end} is past the end of an empty {value}")
        }
        RANGE_START_PAST_END if kind & RANGE_HAS_END != 0 => {
            format!("range starts at {start} but ends at {end}")
        }
        RANGE_START_PAST_END => format!("range start {start} is past length {len}"),
        RANGE_INSIDE_CHARACTER => format!("byte {start} is inside a character"),
        _ => unreachable!("the check of a range panic should be 0 to 3"),
    }
}

/// Prints `sisu: panic at <at>: <text>` to standard error and exits with code 101. Generated
/// code calls this for a range index that fails a check; `at` is the source location of the
/// range, `kind` says which check failed and what the range looks like, and `start`, `end` and
/// `len` give the numbers for the text ([`range_text`]).
///
/// # Safety
///
/// `at` and `at_len` meet the same contract as `msg` and `len` for [`sisu_panic`].
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name and passes a raw pointer"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_panic_range(
    at: *const u8,
    at_len: usize,
    kind: i64,
    start: i64,
    end: i64,
    len: i64,
) -> ! {
    // SAFETY: the caller upholds the `# Safety` contract above, which is `raw_text`'s.
    let at = unsafe { raw_text(at, at_len) };
    exit_with_panic(
        format_args!("sisu: panic at {at}: "),
        format_args!("{}", range_text(kind, start, end, len)),
    )
}

/// Writes out the output `print` collected before a panic or fault report. A Sisu program
/// keeps the default SIGPIPE action for standard output, but a report must reach its own
/// exit code even when nothing reads a pipe. So SIGPIPE is ignored first, and a failed
/// flush is not reported: it emptied the buffer, so the exit does not try again.
fn flush_and_ignore_sigpipe() {
    os::ignore_sigpipe();
    let _ = with_stdout(Stdout::flush);
}

fn exit_with_panic(prefix: core::fmt::Arguments<'_>, payload: core::fmt::Arguments<'_>) -> ! {
    // Earlier lines come out before the panic line.
    flush_and_ignore_sigpipe();
    eprint_fmt(format_args!("{prefix}{payload}\n"));
    test_support::finish_report_fmt(payload);
    os::exit(101)
}

/// Aborts the process immediately. Exposed for the runtime archive crates' `rust_eh_personality`.
#[cold]
pub fn panic_abort() -> ! {
    os::abort()
}

/// Zero-allocation writer that sends formatted bytes straight to standard error.
struct StderrWriter;

impl core::fmt::Write for StderrWriter {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        // Ignore write errors so a fatal panic always reaches `abort()`.
        let _ = os::write_all_fd(2, s.as_bytes());
        Ok(())
    }
}

/// Formats `info` directly to standard error without heap allocation, then aborts the process.
/// Exposed for the runtime archive crates' `#[panic_handler]`.
#[cold]
pub fn panic_abort_with_info(info: &core::panic::PanicInfo<'_>) -> ! {
    let mut stderr = StderrWriter;
    let _ = write!(stderr, "{}", info.message());
    if let Some(loc) = info.location() {
        let _ = writeln!(stderr, " ({}:{}:{})", loc.file(), loc.line(), loc.column());
    } else {
        let _ = stderr.write_char('\n');
    }
    os::abort()
}

/// Validates a non-zero allocation layout, aborting on zero size or invalid alignment.
fn checked_layout(size: usize, align: usize) -> Layout {
    let Ok(layout) = Layout::from_size_align(size, align) else {
        os::abort()
    };
    if size == 0 {
        os::abort()
    }
    layout
}

/// Allocates `size` bytes aligned to `align` for a Sisu object. Generated code calls this
/// to construct a class instance.
///
/// Aborts when `size` is 0 or `align` is not a power of two, or when the layout overflows
/// `isize`; codegen never asks for any of these. Reports out-of-memory and aborts when the
/// allocator returns null, so the result is never null.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_alloc(size: usize, align: usize) -> *mut u8 {
    let layout = checked_layout(size, align);
    // SAFETY: `layout` has a non-zero size, which `alloc` requires.
    let ptr = unsafe { alloc(layout) };
    if ptr.is_null() {
        alloc_oom(layout.size(), layout.align())
    }
    LIVE.store(LIVE.load(Relaxed).wrapping_add(1), Relaxed);
    ptr
}

/// Aborts after a fast-path allocation returns null. Writes the failure message to standard error
/// without heap allocation, and aborts silently when `(size, align)` is not a valid `Layout`.
#[cold]
pub fn alloc_oom(size: usize, align: usize) -> ! {
    if Layout::from_size_align(size, align).is_err() {
        os::abort()
    }
    let mut line = [0_u8; 64];
    let mut writer = text::BufWriter::new(&mut line);
    let _ = writeln!(writer, "memory allocation of {size} bytes failed");
    let len = writer.len();
    let _ = os::write_all_fd(2, &line[..len]);
    os::abort()
}

/// Frees an object that `sisu_alloc`, `sisu_alloc_small`, `sisu_alloc_fast`, or
/// `sisu_alloc_zeroed` returned.
/// Generated code calls this when `--rc-checks` is on or alignment exceeds 8 bytes.
///
/// # Safety
///
/// - `ptr` came from an allocator in the linked runtime with these `size` and `align`.
/// - `ptr` is not used after this call.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name and passes a raw pointer"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_free(ptr: *mut u8, size: usize, align: usize) {
    // SAFETY: `sisu_alloc` accepted `size` and `align` as a valid layout, and the caller
    // passes the same two values.
    let layout = unsafe { Layout::from_size_align_unchecked(size, align) };
    // SAFETY: the caller upholds the `# Safety` contract above: `ptr` was allocated with
    // `layout` and is not used again.
    unsafe { dealloc(ptr, layout) };
    LIVE.store(LIVE.load(Relaxed).wrapping_sub(1), Relaxed);
}

/// Grows or shrinks an object that `sisu_alloc`, `sisu_alloc_small`, `sisu_alloc_fast`,
/// `sisu_alloc_zeroed`, or `sisu_realloc` returned to `new_size` bytes, keeping its first
/// `min(old_size, new_size)` bytes. Generated code calls this to grow a string's block, and an
/// array's block when `push` finds it full. The object stays one object, so the live count does
/// not change.
///
/// Aborts when `new_size` is 0 or the new layout overflows `isize`, as `sisu_alloc` does.
/// Calls `alloc_oom` to report out-of-memory and abort when the allocator returns null, so the
/// result is never null.
///
/// # Safety
///
/// - `ptr` came from an allocator of the linked runtime (`sisu_alloc`, `sisu_alloc_small`,
///   `sisu_alloc_fast`, `sisu_alloc_zeroed`, or `sisu_realloc`) with `old_size` and `align`.
/// - `ptr` is not used after this call.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name and passes a raw pointer"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_realloc(
    ptr: *mut u8,
    old_size: usize,
    align: usize,
    new_size: usize,
) -> *mut u8 {
    let new_layout = checked_layout(new_size, align);
    // SAFETY: the block was allocated with `old_size` and `align`, which `sisu_alloc` or an
    // earlier `sisu_realloc` accepted as a valid layout.
    let layout = unsafe { Layout::from_size_align_unchecked(old_size, align) };
    // SAFETY: the caller upholds the `# Safety` contract above, and `new_size` is non-zero and
    // valid with `align`, as `new_layout` proves.
    let grown = unsafe { realloc(ptr, layout, new_size) };
    if grown.is_null() {
        alloc_oom(new_layout.size(), new_layout.align())
    }
    grown
}

/// Exit code for a reference-count check failure under `--rc-checks`.
const RC_CHECK_EXIT: i32 = 102;

/// Exits with code 102 when any object is still live. Programs compiled with
/// `--rc-checks` call this on a normal exit to detect leaks.
#[cfg_attr(
    not(test),
    expect(
        unsafe_code,
        reason = "generated code calls this function by its unmangled symbol name"
    )
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_rc_check_exit() {
    let live = LIVE.load(Relaxed);
    if live != 0 {
        // The flush is a no-op here (`main` already flushed); the call ignores SIGPIPE.
        flush_and_ignore_sigpipe();
        eprint_fmt(format_args!(
            "sisu: rc check: live objects at exit: {live}\n"
        ));
        os::exit(RC_CHECK_EXIT);
    }
}

/// Reports a reference-count fault and exits with code 102. Kind 0 is a retain of an
/// object whose count is 0, kind 1 a release of one, kind 2 a read of a local after it was
/// moved. Codegen names the kinds `RC_FAULT_RETAIN`, `RC_FAULT_RELEASE` and `RC_FAULT_MOVED`
/// in `crates/sisuc/src/codegen/abi.rs`.
#[cfg_attr(
    not(test),
    expect(
        unsafe_code,
        reason = "generated code calls this function by its unmangled symbol name"
    )
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_rc_fault(kind: u32) -> ! {
    flush_and_ignore_sigpipe();
    match kind {
        0 => eprint_fmt(format_args!(
            "sisu: rc check: retain of an object whose count is 0\n"
        )),
        1 => eprint_fmt(format_args!(
            "sisu: rc check: release of an object whose count is 0\n"
        )),
        2 => eprint_fmt(format_args!(
            "sisu: rc check: read of a local after it was moved\n"
        )),
        other => eprint_fmt(format_args!("sisu: rc check: fault {other}\n")),
    }
    os::exit(RC_CHECK_EXIT)
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::{
        BUFFER_CAPACITY, RANGE_END_PAST_LENGTH, RANGE_HAS_END, RANGE_INCLUSIVE,
        RANGE_INSIDE_CHARACTER, RANGE_NEGATIVE_START, RANGE_START_PAST_END, RANGE_STRING, RESERVED,
        Sink, Stdout, alloc_oom, os, range_text, raw_text, sisu_alloc, sisu_eprint_bool,
        sisu_eprint_f64, sisu_eprint_int, sisu_flush_stdout, sisu_free, sisu_panic_bounds,
        sisu_panic_range, sisu_print_bool, sisu_print_f64, sisu_print_int, sisu_rc_check_exit,
        sisu_rc_fault, sisu_realloc, with_stdout,
    };
    use crate::text::{sisu_eprint_char, sisu_eprint_str};
    use std::io::Read;
    use std::os::fd::{AsRawFd, IntoRawFd};
    use std::os::unix::process::ExitStatusExt;
    use std::process::Command;

    const ABORT_CASE_VAR: &str = "SISU_RUNTIME_ABORT_CASE";
    const PANIC_BOUNDS_VAR: &str = "SISU_RUNTIME_PANIC_BOUNDS";
    const PANIC_RANGE_VAR: &str = "SISU_RUNTIME_PANIC_RANGE";
    const EPRINT_VAR: &str = "SISU_RUNTIME_EPRINT";
    const RC_CASE_VAR: &str = "SISU_RUNTIME_RC_CASE";
    const FULL_VAR: &str = "SISU_RUNTIME_FULL_STDOUT";
    const SIGABRT: i32 = 6;

    #[expect(
        unsafe_code,
        reason = "the test writes through the raw pointer and frees it"
    )]
    #[test]
    fn alloc_and_free_round_trip() {
        let ptr = sisu_alloc(24, 8);
        assert!(!ptr.is_null());
        assert_eq!(ptr.addr() % 8, 0, "pointer must be 8-aligned");
        for i in 0..24 {
            // SAFETY: `ptr` points to 24 allocated bytes and `i` is below 24.
            let slot = unsafe { ptr.add(i) };
            // SAFETY: `slot` is inside the 24 allocated bytes.
            unsafe { slot.write(u8::try_from(i).expect("i is below 24")) };
        }
        for i in 0..24 {
            // SAFETY: the same 24 bytes were written above, and `i` is below 24.
            let slot = unsafe { ptr.add(i) };
            // SAFETY: `slot` is inside the 24 bytes written above.
            let byte = unsafe { slot.read() };
            assert_eq!(usize::from(byte), i);
        }
        // SAFETY: `ptr` came from `sisu_alloc(24, 8)` and is not used afterwards.
        unsafe { sisu_free(ptr, 24, 8) };
    }

    #[expect(unsafe_code, reason = "the test frees the pointer")]
    #[test]
    fn alloc_honours_an_alignment_above_the_allocator_default() {
        let ptr = sisu_alloc(24, 4096);
        assert!(!ptr.is_null());
        assert_eq!(ptr.addr() % 4096, 0, "pointer must be 4096-aligned");
        // SAFETY: `ptr` came from `sisu_alloc(24, 4096)` and is not used afterwards.
        unsafe { sisu_free(ptr, 24, 4096) };
    }

    #[expect(
        unsafe_code,
        reason = "the test writes through the raw pointer, grows it and frees it"
    )]
    #[test]
    fn realloc_keeps_bytes() {
        let ptr = sisu_alloc(24, 8);
        for i in 0..24 {
            // SAFETY: `ptr` points to 24 allocated bytes and `i` is below 24.
            let slot = unsafe { ptr.add(i) };
            // SAFETY: `slot` is inside the 24 allocated bytes.
            unsafe { slot.write(u8::try_from(i).expect("i is below 24")) };
        }
        // SAFETY: `ptr` came from `sisu_alloc(24, 8)` and is not used afterwards.
        let grown = unsafe { sisu_realloc(ptr, 24, 8, 4096) };
        assert_eq!(grown.addr() % 8, 0, "pointer must stay 8-aligned");
        for i in 0..24 {
            // SAFETY: the grown block keeps the 24 bytes written above, and `i` is below 24.
            let slot = unsafe { grown.add(i) };
            // SAFETY: `slot` is inside the 24 bytes written above.
            let byte = unsafe { slot.read() };
            assert_eq!(usize::from(byte), i);
        }
        // SAFETY: `grown` came from `sisu_realloc` with the new size 4096 and alignment 8.
        unsafe { sisu_free(grown, 4096, 8) };
    }

    /// Disables core dumps in an abort-test child so signals return at once.
    #[cfg(all(unix, not(miri)))]
    pub(crate) fn disable_core_dumps() {
        #[expect(
            unsafe_code,
            reason = "declares libc `setrlimit` to disable core dumps in abort-test child"
        )]
        unsafe extern "C" {
            fn setrlimit(resource: i32, limit: *const [u64; 2]) -> i32;
        }
        // `RLIMIT_CORE` is 4 on Linux (x86-64 and ARM64) and on macOS.
        const RLIMIT_CORE: i32 = 4;
        #[expect(
            unsafe_code,
            reason = "calls libc `setrlimit` to disable core dumps in abort-test child"
        )]
        // SAFETY: `limit` points to a valid `rlimit` (two `u64`s).
        let res = unsafe { setrlimit(RLIMIT_CORE, &[0, 0]) };
        assert_eq!(res, 0, "setrlimit should disable core dumps");

        #[cfg(target_os = "linux")]
        {
            #[expect(
                unsafe_code,
                reason = "declares libc `prctl` to disable pipe-based core dumps in abort-test child"
            )]
            unsafe extern "C" {
                fn prctl(option: i32, ...) -> i32;
            }
            const PR_SET_DUMPABLE: i32 = 4;
            #[expect(
                unsafe_code,
                reason = "calls libc `prctl` to disable core dumps in abort-test child"
            )]
            // SAFETY: `PR_SET_DUMPABLE` takes four `unsigned long` arguments; `0usize` has the
            // same width on Linux.
            let dumpable = unsafe { prctl(PR_SET_DUMPABLE, 0usize, 0usize, 0usize, 0usize) };
            assert_eq!(dumpable, 0, "prctl should disable core dumps");
        }
    }

    #[cfg(not(all(unix, not(miri))))]
    pub(crate) fn disable_core_dumps() {}

    /// Child entry point for the `alloc_aborts_*` and `realloc_aborts_*` tests. It returns at
    /// once unless the parent set the env var, so a normal test run ignores it.
    #[expect(
        unsafe_code,
        reason = "the `realloc` cases call an unsafe extern function"
    )]
    #[test]
    fn abort_child_should_abort_when_selected() {
        let Ok(case) = std::env::var(ABORT_CASE_VAR) else {
            return;
        };
        disable_core_dumps();
        let (size, align) = match case.as_str() {
            "zero" => (0, 8),
            "invalid_align" => (8, 3),
            "overflow" => (usize::MAX - 8, 4096),
            "utf8_bytes" => {
                // SAFETY: one readable byte; it is not UTF-8, so the call aborts.
                unsafe { crate::text::sisu_utf8_count([0xFF].as_ptr(), 1) };
                return;
            }
            "utf8_scalar" => {
                // SAFETY: one readable `u32`; it is a surrogate, so the call aborts.
                unsafe { crate::text::sisu_utf8_len([0xD800].as_ptr(), 1) };
                return;
            }
            realloc_case => {
                let new_size = match realloc_case {
                    "realloc_zero" => 0,
                    "realloc_overflow" => usize::MAX - 8,
                    other => panic!("unknown abort case {other}"),
                };
                // SAFETY: the block came from `sisu_alloc(24, 8)`; the call aborts before
                // anything could use it again.
                unsafe { sisu_realloc(sisu_alloc(24, 8), 24, 8, new_size) };
                return;
            }
        };
        sisu_alloc(size, align);
        // Reached only if `sisu_alloc` returned: exit normally so the parent sees no signal.
    }

    /// Child entry point for `panic_bounds_exits_101_when_stderr_fails`; a no-op unless the
    /// parent set the env var.
    #[expect(unsafe_code, reason = "the test calls an unsafe extern function")]
    #[test]
    fn panic_bounds_child() {
        if std::env::var(PANIC_BOUNDS_VAR).is_err() {
            return;
        }
        let msg = "f.sisu:3:7";
        // SAFETY: `msg` is non-null, readable for `msg.len()` bytes, and not written to.
        unsafe { sisu_panic_bounds(msg.as_ptr(), msg.len(), 7, 5) };
    }

    /// Child entry point for `panic_range_should_exit_101_when_stderr_fails`; a no-op unless the
    /// parent set the env var.
    #[expect(unsafe_code, reason = "the test calls an unsafe extern function")]
    #[test]
    fn panic_range_should_exit_in_its_child() {
        if std::env::var(PANIC_RANGE_VAR).is_err() {
            return;
        }
        let at = "f.sisu:3:7";
        // SAFETY: `at` is non-null, readable for `at.len()` bytes, and not written to.
        unsafe { sisu_panic_range(at.as_ptr(), at.len(), RANGE_END_PAST_LENGTH, 0, 9, 5) };
    }

    /// Child entry point for `eprint_writes_each_type_and_a_newline`; a no-op unless the parent
    /// set the env var, so the parent can read the child's standard error.
    #[expect(unsafe_code, reason = "the test calls an unsafe extern function")]
    #[test]
    fn eprint_child() {
        if std::env::var(EPRINT_VAR).is_err() {
            return;
        }
        sisu_eprint_int(-42);
        sisu_eprint_f64(-0.5);
        sisu_eprint_bool(true);
        sisu_eprint_char(u32::from('ä'));
        let text = b"a\0b";
        // SAFETY: `text` is non-null and readable for `text.len()` bytes.
        unsafe { sisu_eprint_str(text.as_ptr(), text.len()) };
        // SAFETY: an empty slice's pointer is non-null and no byte of it is read.
        unsafe { sisu_eprint_str([].as_ptr(), 0) };
    }

    /// Each `sisu_eprint_*` writes its text and a newline to standard error, a zero byte
    /// included.
    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    fn eprint_writes_each_type_and_a_newline() {
        let exe = std::env::current_exe().expect("test binary path");
        let out = Command::new(exe)
            .args(["--exact", "tests::eprint_child", "--nocapture"])
            .env(EPRINT_VAR, "1")
            .output()
            .expect("spawn child test");
        assert_eq!(out.status.code(), Some(0), "{:?}", out.status);
        assert_eq!(out.stderr, "-42\n-0.5\ntrue\nä\na\0b\n\n".as_bytes());
    }

    /// `sisu_print_str` and `sisu_eprint_str` read their `len` bytes, a zero byte included, for
    /// a nonempty and an empty string. The test runs in process, so Miri checks that neither
    /// reads past `len`, which the child tests above do out of its reach. The buffered stdout
    /// bytes are checked here; the stderr bytes only by `eprint_writes_each_type_and_a_newline`.
    #[expect(unsafe_code, reason = "the test calls unsafe extern functions")]
    #[test]
    fn str_output_should_read_len_bytes() {
        let text = b"a\0b";
        // SAFETY: the pointer is non-null and readable for the length of `text`.
        unsafe { crate::text::sisu_print_str(text.as_ptr(), text.len()) };
        // SAFETY: the pointer is non-null, and the length is 0, so nothing is read.
        unsafe { crate::text::sisu_print_str([].as_ptr(), 0) };
        // SAFETY: the pointer is non-null and readable for the length of `text`.
        unsafe { sisu_eprint_str(text.as_ptr(), text.len()) };
        // SAFETY: the pointer is non-null, and the length is 0, so nothing is read.
        unsafe { sisu_eprint_str([].as_ptr(), 0) };
        // A terminal gets each line at once; otherwise both lines wait in the buffer.
        with_stdout(|out| {
            let line_buffered = out.sink.line_buffered;
            assert!(
                line_buffered || out.buffer[..out.len].ends_with(b"a\0b\n\n"),
                "{:?}",
                &out.buffer[..out.len]
            );
        });
    }

    /// `raw_text` reads exactly `len` bytes, for a nonempty and an empty message, and
    /// replaces an ill-formed byte. Under Miri this checks the panic functions' reads.
    #[expect(unsafe_code, reason = "the test calls an unsafe function")]
    #[test]
    fn raw_text_reads_len_bytes() {
        let msg = b"f.sisu:3:7\xFF";
        // SAFETY: the pointer is non-null and readable for the length of `msg`.
        let text = unsafe { raw_text(msg.as_ptr(), msg.len()) };
        // SAFETY: the pointer is non-null, and the length is 0, so nothing is read.
        let empty = unsafe { raw_text([].as_ptr(), 0) };
        assert_eq!(text, "f.sisu:3:7\u{FFFD}");
        assert_eq!(empty, "");
    }

    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "writes to /dev/full, which only Linux has"
    )]
    fn panic_bounds_exits_101_when_stderr_fails() {
        let exe = std::env::current_exe().expect("test binary path");
        let full = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .expect("/dev/full should exist on Linux");
        let out = Command::new(exe)
            .args(["--exact", "tests::panic_bounds_child", "--nocapture"])
            .env(PANIC_BOUNDS_VAR, "1")
            .stderr(full)
            .output()
            .expect("spawn child test");
        assert_eq!(
            out.status.code(),
            Some(101),
            "child exited with {:?}",
            out.status
        );
        // libtest also exits 101 for a failed test, but then it prints its summary; the
        // runtime's own exit leaves before the test finishes.
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !stdout.contains("test result:"),
            "libtest finished the child test, so the runtime did not exit: {stdout}"
        );
    }

    /// GIVEN a range panic whose standard error cannot be written
    /// WHEN the runtime reports it
    /// THEN the process still exits with code 101
    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "writes to /dev/full, which only Linux has"
    )]
    fn panic_range_should_exit_101_when_stderr_fails() {
        let exe = std::env::current_exe().expect("test binary path");
        let full = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .expect("/dev/full should exist on Linux");
        let out = Command::new(exe)
            .args([
                "--exact",
                "tests::panic_range_should_exit_in_its_child",
                "--nocapture",
            ])
            .env(PANIC_RANGE_VAR, "1")
            .stderr(full)
            .output()
            .expect("spawn child test");
        assert_eq!(
            out.status.code(),
            Some(101),
            "child exited with {:?}",
            out.status
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !stdout.contains("test result:"),
            "libtest finished the child test, so the runtime did not exit: {stdout}"
        );
    }

    /// GIVEN each check of a range, with and without `..=`, with and without an end
    /// WHEN `range_text` gives its text, on an empty and a full value
    /// THEN each text is the spec's, with the bounds as the program wrote them
    #[test]
    fn range_text_should_give_each_kind_its_text() {
        let (inclusive, end, string) = (RANGE_INCLUSIVE, RANGE_HAS_END, RANGE_STRING);
        let table = [
            (
                RANGE_NEGATIVE_START | end,
                (-1, 2, 5),
                "range start -1 is negative",
            ),
            (
                RANGE_NEGATIVE_START,
                (-1, 0, 0),
                "range start -1 is negative",
            ),
            (
                RANGE_NEGATIVE_START | inclusive | end,
                (-1, 2, 5),
                "range start -1 is negative",
            ),
            (
                RANGE_END_PAST_LENGTH | end,
                (2, 9, 5),
                "range end 9 is past length 5",
            ),
            (
                RANGE_END_PAST_LENGTH | end,
                (0, 1, 0),
                "range end 1 is past length 0",
            ),
            (
                RANGE_END_PAST_LENGTH,
                (0, 5, 5),
                "range end 5 is past length 5",
            ),
            (
                RANGE_END_PAST_LENGTH | inclusive | end,
                (0, 5, 5),
                "range end 5 is past the last index 4",
            ),
            (
                RANGE_END_PAST_LENGTH | inclusive | end,
                (0, i64::MAX, 5),
                "range end 9223372036854775807 is past the last index 4",
            ),
            (
                RANGE_END_PAST_LENGTH | inclusive | end,
                (0, 0, 0),
                "range end 0 is past the end of an empty array",
            ),
            (
                RANGE_END_PAST_LENGTH | inclusive | end | string,
                (0, 0, 0),
                "range end 0 is past the end of an empty string",
            ),
            (
                RANGE_END_PAST_LENGTH | inclusive | end | string,
                (0, 7, 5),
                "range end 7 is past the last index 4",
            ),
            (
                RANGE_START_PAST_END | end,
                (3, 1, 5),
                "range starts at 3 but ends at 1",
            ),
            (
                RANGE_START_PAST_END | inclusive | end,
                (3, 1, 5),
                "range starts at 3 but ends at 1",
            ),
            (
                RANGE_START_PAST_END,
                (6, 5, 5),
                "range start 6 is past length 5",
            ),
            (
                RANGE_START_PAST_END,
                (1, 0, 0),
                "range start 1 is past length 0",
            ),
            (
                RANGE_INSIDE_CHARACTER | string | end,
                (2, 3, 5),
                "byte 2 is inside a character",
            ),
            (
                RANGE_INSIDE_CHARACTER | string,
                (2, 0, 5),
                "byte 2 is inside a character",
            ),
            (
                RANGE_INSIDE_CHARACTER | string | inclusive | end,
                (2, 1, 5),
                "byte 2 is inside a character",
            ),
        ];
        for (kind, (start, end, len), want) in table {
            assert_eq!(range_text(kind, start, end, len), want, "kind {kind}");
        }
    }

    fn assert_child_aborts(case: &str) {
        let exe = std::env::current_exe().expect("test binary path");
        let status = Command::new(exe)
            .args([
                "--exact",
                "tests::abort_child_should_abort_when_selected",
                "--nocapture",
            ])
            .env(ABORT_CASE_VAR, case)
            .status()
            .expect("spawn child test");
        assert_eq!(
            status.signal(),
            Some(SIGABRT),
            "child exited with {status:?}"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    fn alloc_aborts_on_zero_size() {
        assert_child_aborts("zero");
    }

    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    fn alloc_aborts_on_invalid_alignment() {
        assert_child_aborts("invalid_align");
    }

    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    fn alloc_aborts_when_layout_overflows() {
        assert_child_aborts("overflow");
    }

    /// A compiler bug that breaks the string invariant stops the program.
    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    fn utf8_aborts_on_invalid_bytes() {
        assert_child_aborts("utf8_bytes");
    }

    /// So does a `[char]` holding a value that is no scalar value.
    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    fn utf8_aborts_on_invalid_scalar() {
        assert_child_aborts("utf8_scalar");
    }

    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    fn realloc_aborts_on_zero_size() {
        assert_child_aborts("realloc_zero");
    }

    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    fn realloc_aborts_when_layout_overflows() {
        assert_child_aborts("realloc_overflow");
    }

    /// Child entry point for the `check_exit_*` and `rc_fault_*` tests. `LIVE` is
    /// process-global, so each case runs in its own process; a no-op unless the parent set
    /// the env var.
    #[expect(unsafe_code, reason = "the test frees raw pointers")]
    #[test]
    fn rc_child_should_run_when_selected() {
        let Ok(case) = std::env::var(RC_CASE_VAR) else {
            return;
        };
        let a = sisu_alloc(8, 8);
        match case.as_str() {
            "balanced" => {
                // SAFETY: `a` came from `sisu_alloc(8, 8)` and is not used afterwards.
                unsafe { sisu_free(a, 8, 8) };
                sisu_rc_check_exit();
            }
            "leak" => {
                let _leaked = sisu_alloc(8, 8);
                // SAFETY: `a` came from `sisu_alloc(8, 8)` and is not used afterwards.
                unsafe { sisu_free(a, 8, 8) };
                sisu_rc_check_exit();
            }
            "fault1" => sisu_rc_fault(1),
            "fault0" => sisu_rc_fault(0),
            "fault2" => sisu_rc_fault(2),
            "fault7" => sisu_rc_fault(7),
            "print_then_fault" => {
                sisu_print_int(5);
                sisu_print_f64(2.5);
                sisu_rc_fault(1);
            }
            "dup_fails" => {
                unsafe extern "C" {
                    fn setrlimit(resource: i32, limit: *const [u64; 2]) -> i32;
                    fn dup(fd: i32) -> i32;
                }
                // Lowers the descriptor limit to 32 and uses every free slot, so the first
                // `print` cannot duplicate the open standard output.
                const RLIMIT_NOFILE: i32 = if cfg!(target_os = "macos") { 8 } else { 7 };
                // SAFETY: `limit` points to a valid `rlimit` (two `u64`s).
                #[expect(unsafe_code, reason = "calls libc `setrlimit`")]
                let lowered = unsafe { setrlimit(RLIMIT_NOFILE, &[32, 32]) };
                assert_eq!(lowered, 0, "setrlimit should lower the descriptor limit");
                // SAFETY: `dup` takes any integer.
                // `dup(0)` takes the lowest free slot, so it fills the table without a second
                // open file. Descriptor 0 is open here: std's startup reopens a closed one on
                // /dev/null. Were it closed just before the loop, `dup` would fail at once, the
                // table would stay unfilled, the `print` would succeed and the parent's
                // expected exit 101 would fail.
                #[expect(unsafe_code, reason = "calls libc `dup`")]
                while unsafe { dup(0) } >= 0 {}
                sisu_print_int(5);
            }
            "fault_full_stdout" => {
                let full = std::fs::OpenOptions::new()
                    .write(true)
                    .open("/dev/full")
                    .expect("/dev/full should exist on Linux");
                point_fd_at(full.as_raw_fd(), 1);
                sisu_print_int(5);
                sisu_rc_fault(1);
            }
            "fault_closed_stdout_pipe" => {
                let (reader, writer) = std::io::pipe().expect("creates a pipe");
                drop(reader);
                point_fd_at(writer.as_raw_fd(), 1);
                // libtest starts with SIGPIPE ignored; a Sisu program does not.
                os::set_sigpipe_default();
                sisu_print_int(5);
                sisu_rc_fault(1);
            }
            "leak_closed_stderr_pipe" => {
                let (reader, writer) = std::io::pipe().expect("creates a pipe");
                drop(reader);
                point_fd_at(writer.as_raw_fd(), 2);
                // libtest starts with SIGPIPE ignored; a Sisu program does not.
                os::set_sigpipe_default();
                let _leaked = sisu_alloc(8, 8);
                // SAFETY: `a` came from `sisu_alloc(8, 8)` and is not used afterwards.
                unsafe { sisu_free(a, 8, 8) };
                sisu_rc_check_exit();
            }
            "print_char" => {
                crate::text::sisu_print_char(0x1F600);
                sisu_flush_stdout();
            }
            "print_str" => {
                let long = [b'x'; RESERVED];
                // SAFETY: the pointer is readable for 3 bytes.
                #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
                unsafe {
                    crate::text::sisu_print_str(b"a\0b".as_ptr(), 3);
                }
                // SAFETY: the pointer is readable for the length of `long`.
                #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
                unsafe {
                    crate::text::sisu_print_str(long.as_ptr(), long.len());
                }
                sisu_print_int(5);
                sisu_print_bool(false);
                sisu_flush_stdout();
            }
            other => panic!("unknown rc case {other}"),
        }
    }

    /// Child entry point for the `*_should_panic_when_standard_output_is_full` tests: standard
    /// output is `/dev/full`, and the case in the variable writes to it. A no-op unless the
    /// parent set the env var.
    #[test]
    fn full_stdout_child_should_fail_a_write_when_asked() {
        let Ok(case) = std::env::var(FULL_VAR) else {
            return;
        };
        let full = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .expect("/dev/full should exist on Linux");
        point_fd_at(full.as_raw_fd(), 1);
        if case == "print" {
            // The line that takes the buffer to `BUFFER_CAPACITY` is written out and fails, so
            // the program exits in it, before the loop ends.
            for _ in 0..=BUFFER_CAPACITY {
                sisu_print_int(i64::MIN);
            }
        } else {
            // One line waits in the buffer; the final flush fails.
            sisu_print_int(5);
            sisu_flush_stdout();
        }
    }

    /// The output of `full_stdout_child_should_fail_a_write_when_asked` for `case`.
    fn run_full_stdout_child(case: &str) -> std::process::Output {
        let exe = std::env::current_exe().expect("test binary path");
        Command::new(exe)
            .args([
                "--exact",
                "tests::full_stdout_child_should_fail_a_write_when_asked",
                "--nocapture",
            ])
            .env(FULL_VAR, case)
            .output()
            .expect("spawn child test")
    }

    fn run_rc_child(case: &str) -> std::process::Output {
        let exe = std::env::current_exe().expect("test binary path");
        Command::new(exe)
            .args([
                "--exact",
                "tests::rc_child_should_run_when_selected",
                "--nocapture",
            ])
            .env(RC_CASE_VAR, case)
            .output()
            .expect("spawn child test")
    }

    fn assert_rc_exit(case: &str, code: Option<i32>, stderr: &str) {
        let out = run_rc_child(case);
        assert_eq!(
            out.status.code(),
            code,
            "child exited with {:?}",
            out.status
        );
        assert_eq!(String::from_utf8_lossy(&out.stderr), stderr);
    }

    /// Makes file descriptor `target` refer to the same file as `fd`.
    #[expect(unsafe_code, reason = "declares and calls libc `dup2`")]
    fn point_fd_at(fd: i32, target: i32) {
        unsafe extern "C" {
            fn dup2(old: i32, new: i32) -> i32;
        }
        // SAFETY: `fd` is an open descriptor and `target` is a valid target.
        let result = unsafe { dup2(fd, target) };
        assert_eq!(result, target, "dup2 should succeed");
    }

    /// The leak report reaches its exit code 102 even when standard error is a pipe with no
    /// reader, as a fault's report does.
    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    fn check_exit_reports_when_stderr_is_a_closed_pipe() {
        assert_rc_exit("leak_closed_stderr_pipe", Some(102), "");
    }

    /// `sisu_print_char` writes the character as UTF-8, then a newline.
    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    fn print_char_writes_utf8() {
        let out = run_rc_child("print_char");
        assert!(out.status.success(), "child exited with {:?}", out.status);
        assert!(String::from_utf8_lossy(&out.stdout).contains("\u{1F600}\n"));
    }

    /// `sisu_print_str` writes the bytes as they are, zero bytes included, then a newline; a
    /// string longer than the buffer still comes out in order, before the lines after it.
    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    fn print_str_writes_bytes_in_order() {
        let out = run_rc_child("print_str");
        assert!(out.status.success(), "child exited with {:?}", out.status);
        let mut want = b"a\0b\n".to_vec();
        want.extend([b'x'; RESERVED]);
        want.extend(b"\n5\nfalse\n");
        // The child is a test binary, so libtest's own lines surround the output.
        assert!(out.stdout.windows(want.len()).any(|w| w == want));
    }

    /// Bytes that fit, with their newline, join the buffer; longer ones go straight out, so
    /// the buffer keeps its one allocation.
    #[test]
    fn append_bytes_should_never_outgrow_the_buffer() {
        let mut out = Stdout {
            buffer: [0; RESERVED],
            len: 0,
            opened: true,
            sink: Sink::empty(),
        };
        out.append_bytes(b"ab").expect("a closed sink drops output");
        assert_eq!(&out.buffer[..out.len], b"ab\n");
        // One byte too many to fit beside the newline.
        out.append_bytes(&[b'x'; RESERVED - 3])
            .expect("a closed sink drops output");
        assert_eq!(&out.buffer[..out.len], b"\n");
        // Fits, and takes the buffer past `BUFFER_CAPACITY`, which writes it out.
        out.append_bytes(&[b'x'; BUFFER_CAPACITY])
            .expect("a closed sink drops output");
        assert_eq!(out.len, 0);
    }

    /// GIVEN an empty fixed `Stdout` buffer
    /// WHEN a piece of length `RESERVED - 1`, a piece of length `RESERVED`, and a flush run
    /// THEN exact-fit lines flush with the newline, oversized pieces bypass the buffer, and flush
    /// clears `len`
    #[test]
    fn stdout_fixed_buffer_should_handle_exact_and_oversized_pieces() {
        let (mut reader, writer) = std::io::pipe().expect("a pipe should open");
        #[expect(
            unsafe_code,
            reason = "transfers ownership of a raw fd from `PipeWriter`"
        )]
        // SAFETY: `writer.into_raw_fd()` transfers unique ownership of an open pipe descriptor.
        let fd = unsafe { os::OwnedFd::from_raw_fd(writer.into_raw_fd()) };
        let mut out = Stdout {
            buffer: [0; RESERVED],
            len: 0,
            opened: true,
            sink: Sink {
                file: Some(fd),
                line_buffered: false,
            },
        };
        let mut expected = Vec::new();
        // Spawn a reader thread so writes larger than the pipe buffer never block.
        let handle = std::thread::spawn(move || {
            let mut got = Vec::new();
            reader
                .read_to_end(&mut got)
                .expect("the pipe should return all written bytes");
            got
        });

        let exact = [b'a'; RESERVED - 1];
        out.append_bytes(&exact)
            .expect("exact-fit line should write out");
        assert_eq!(out.len, 0, "exact-fit line should flush the buffer");
        expected.extend_from_slice(&exact);
        expected.push(b'\n');

        let full = [b'b'; RESERVED];
        out.append_piece(&full)
            .expect("full-size piece should bypass the buffer");
        assert_eq!(out.len, 0, "bypassed piece should leave len at 0");
        expected.extend_from_slice(&full);

        out.append_piece(b"tail")
            .expect("short piece should buffer");
        assert_eq!(&out.buffer[..out.len], b"tail");
        out.flush().expect("flush should drain buffered bytes");
        assert_eq!(out.len, 0, "flush should clear len to 0");
        expected.extend_from_slice(b"tail");

        drop(out);
        let got = handle.join().expect("reader thread should finish");
        assert_eq!(got, expected, "stdout bytes should match in order");
    }

    /// On a terminal, each line is written out at once, not when the buffer is full.
    #[test]
    fn append_bytes_should_write_each_line_when_the_sink_is_a_terminal() {
        let (mut reader, writer) = std::io::pipe().expect("a pipe should open");
        #[expect(
            unsafe_code,
            reason = "transfers ownership of a raw fd from `PipeWriter`"
        )]
        // SAFETY: `writer.into_raw_fd()` transfers unique ownership of an open pipe descriptor.
        let fd = unsafe { os::OwnedFd::from_raw_fd(writer.into_raw_fd()) };
        let mut out = Stdout {
            buffer: [0; RESERVED],
            len: 0,
            opened: true,
            sink: Sink {
                file: Some(fd),
                line_buffered: true,
            },
        };
        out.append_bytes(b"ab")
            .expect("the pipe should take a line");
        assert_eq!(out.len, 0, "the line should have gone out");
        // The reader sees the end of the pipe, not a wait, when the line was lost.
        drop(out);
        let mut line = [0; 3];
        reader
            .read_exact(&mut line)
            .expect("the line should be in the pipe");
        assert_eq!(&line, b"ab\n");
    }

    /// GIVEN short (< 512 B) and long (> 512 B) formatted outputs
    /// WHEN `eprint_fmt_to` writes them to a pipe
    /// THEN all bytes arrive intact across multiple chunks without truncation
    #[cfg(not(miri))]
    #[test]
    fn eprint_fmt_should_write_short_and_long_output_without_truncation() {
        let short = "short line\n";
        let long_body = "x".repeat(super::STDERR_BUF_CAPACITY * 2 + 37);
        let expected = format!("{short}prefix:{long_body}:suffix\n");
        let (mut reader, writer) = std::io::pipe().expect("a pipe should open");
        let fd = writer.as_raw_fd();
        let handle = std::thread::spawn(move || {
            let mut got = Vec::new();
            reader
                .read_to_end(&mut got)
                .expect("the pipe should return all formatted bytes");
            got
        });
        super::eprint_fmt_to(fd, format_args!("{short}"));
        super::eprint_fmt_to(fd, format_args!("prefix:{long_body}:suffix\n"));
        drop(writer);
        let got = handle.join().expect("reader thread should finish");
        assert_eq!(got, expected.as_bytes());
    }

    /// GIVEN byte slices below and at or above `EPRINT_LINE_CAP`
    /// WHEN `eprint_bytes_to` writes them to a pipe
    /// THEN each slice is delivered followed by a newline without heap allocation
    #[cfg(not(miri))]
    #[test]
    fn eprint_bytes_should_write_short_and_long_lines_with_newline() {
        let short = b"hello";
        let boundary = vec![b'y'; super::EPRINT_LINE_CAP - 1];
        let long = vec![b'z'; super::EPRINT_LINE_CAP + 123];
        let mut expected = Vec::new();
        for slice in [short.as_slice(), boundary.as_slice(), long.as_slice()] {
            expected.extend_from_slice(slice);
            expected.push(b'\n');
        }
        let (mut reader, writer) = std::io::pipe().expect("a pipe should open");
        let fd = writer.as_raw_fd();
        let handle = std::thread::spawn(move || {
            let mut got = Vec::new();
            reader
                .read_to_end(&mut got)
                .expect("the pipe should return all line bytes");
            got
        });
        super::eprint_bytes_to(fd, short);
        super::eprint_bytes_to(fd, &boundary);
        super::eprint_bytes_to(fd, &long);
        drop(writer);
        let got = handle.join().expect("reader thread should finish");
        assert_eq!(got, expected);
    }

    /// A standard output that is open but cannot be duplicated (EMFILE) is a failed write,
    /// not a closed standard output.
    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    fn print_panics_when_standard_output_cannot_be_duplicated() {
        assert_rc_exit(
            "dup_fails",
            Some(101),
            "sisu: panic: standard output could not be written: Too many open files (os error 24)\n",
        );
    }

    fn assert_full_stdout_panics(case: &str) {
        let out = run_full_stdout_child(case);
        assert_eq!(out.status.code(), Some(101), "{case}: {:?}", out.status);
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            "sisu: panic: standard output could not be written: No space left on device (os error 28)\n",
            "{case}"
        );
    }

    /// A `print` whose write fails is a Sisu panic: exit code 101 and the message on standard
    /// error. The write fails when the line takes the buffer to its capacity.
    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "writes to /dev/full, which only Linux has"
    )]
    fn print_should_panic_when_standard_output_is_full() {
        assert_full_stdout_panics("print");
    }

    /// The final flush of a program that ends normally is a Sisu panic too when its write
    /// fails, though no `print` had to write.
    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "writes to /dev/full, which only Linux has"
    )]
    fn flush_should_panic_when_standard_output_is_full() {
        assert_full_stdout_panics("flush");
    }

    /// A fault whose stdout flush fails still reports itself and exits 102, never 101 or a
    /// signal, whether stdout is full or a pipe with no reader.
    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    fn rc_fault_reports_when_the_stdout_flush_fails() {
        // Only Linux has /dev/full.
        let full = cfg!(target_os = "linux").then_some("fault_full_stdout");
        for case in full.into_iter().chain(["fault_closed_stdout_pipe"]) {
            assert_rc_exit(
                case,
                Some(102),
                "sisu: rc check: release of an object whose count is 0\n",
            );
        }
    }

    /// An `rc_fault` ends the program, so the lines printed before it must come out first.
    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    fn rc_fault_flushes_buffered_output() {
        let out = run_rc_child("print_then_fault");
        assert_eq!(out.status.code(), Some(102), "{:?}", out.status);
        // The libtest child also prints to stdout; the line it buffered is among it.
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.lines().any(|line| line == "5"), "{stdout}");
        assert!(stdout.lines().any(|line| line == "2.5"), "{stdout}");
    }

    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    fn check_exit_passes_when_balanced() {
        assert_rc_exit("balanced", Some(0), "");
    }

    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    fn check_exit_reports_live_objects() {
        assert_rc_exit(
            "leak",
            Some(102),
            "sisu: rc check: live objects at exit: 1\n",
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    fn rc_fault_exits_102() {
        assert_rc_exit(
            "fault1",
            Some(102),
            "sisu: rc check: release of an object whose count is 0\n",
        );
        assert_rc_exit(
            "fault0",
            Some(102),
            "sisu: rc check: retain of an object whose count is 0\n",
        );
        assert_rc_exit(
            "fault2",
            Some(102),
            "sisu: rc check: read of a local after it was moved\n",
        );
        assert_rc_exit("fault7", Some(102), "sisu: rc check: fault 7\n");
    }

    const OOM_CASE_VAR: &str = "SISU_RUNTIME_OOM_CASE";

    #[test]
    fn alloc_oom_child_should_abort_when_selected() {
        let Ok(case) = std::env::var(OOM_CASE_VAR) else {
            return;
        };
        disable_core_dumps();
        match case.as_str() {
            "valid" => alloc_oom(8, 8),
            "zero" => alloc_oom(0, 8),
            "invalid_align" => alloc_oom(8, 3),
            other => panic!("unknown oom case {other}"),
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    fn alloc_oom_should_abort_with_size_or_invalid_layout() {
        let exe = std::env::current_exe().expect("test binary path");
        let spawn = |case: &str| {
            Command::new(&exe)
                .args([
                    "--exact",
                    "tests::alloc_oom_child_should_abort_when_selected",
                    "--nocapture",
                ])
                .env(OOM_CASE_VAR, case)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .expect("spawn child test")
        };
        let valid = spawn("valid");
        let zero = spawn("zero");
        let invalid = spawn("invalid_align");
        for (case, bytes, child) in [("valid", 8usize, valid), ("zero", 0usize, zero)] {
            let out = child.wait_with_output().expect("child should finish");
            assert_eq!(out.status.signal(), Some(6), "{case}: {:?}", out.status);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(
                stderr.lines().next(),
                Some(format!("memory allocation of {bytes} bytes failed").as_str()),
                "{case}: {stderr}"
            );
        }
        let invalid = invalid.wait_with_output().expect("child should finish");
        assert_eq!(invalid.status.signal(), Some(6), "{:?}", invalid.status);
    }

    #[test]
    fn format_shift_panic_should_handle_all_widths_and_extreme_amounts() {
        // GIVEN every integer width name and extreme signed shift amounts
        // WHEN `format_shift_panic` formats the panic payload into a fixed stack buffer
        // THEN each payload matches its exact expected text without overflow
        let cases = [
            ("i8", 8_i64, "shift amount 8 is out of range for i8"),
            ("i16", 16, "shift amount 16 is out of range for i16"),
            ("i32", 32, "shift amount 32 is out of range for i32"),
            ("i64", 64, "shift amount 64 is out of range for i64"),
            ("u8", -1, "shift amount -1 is out of range for u8"),
            (
                "u16",
                i64::MIN,
                "shift amount -9223372036854775808 is out of range for u16",
            ),
            (
                "u32",
                i64::MAX,
                "shift amount 9223372036854775807 is out of range for u32",
            ),
            ("u64", 0, "shift amount 0 is out of range for u64"),
        ];
        for (ty, amount, expected) in cases {
            let mut buf = [0_u8; 96];
            let text = super::format_shift_panic(&mut buf, amount, ty);
            assert_eq!(text, expected);
        }
    }

    #[test]
    fn format_shift_panic_should_fall_back_when_type_name_overflows_buffer() {
        let mut buf = [0_u8; 96];
        let long_ty = "x".repeat(80);
        let text = super::format_shift_panic(&mut buf, 64, &long_ty);
        assert_eq!(text, "shift amount out of range");
    }

    const PRINT_NUMERIC_VAR: &str = "SISU_RUNTIME_PRINT_NUMERIC";
    const PANIC_ENTRY_VAR: &str = "SISU_RUNTIME_PANIC_ENTRY";

    #[test]
    fn print_numeric_child_should_write_u64_and_f32_when_selected() {
        if std::env::var(PRINT_NUMERIC_VAR).is_err() {
            return;
        }
        super::sisu_print_u64(u64::MAX);
        super::sisu_print_f32(1.5_f32);
        sisu_flush_stdout();
        super::sisu_eprint_u64(42);
        super::sisu_eprint_f32(-0.25_f32);
    }

    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    fn print_and_eprint_numeric_widths_should_write_expected_lines() {
        let exe = std::env::current_exe().expect("test binary path");
        let out = Command::new(exe)
            .args([
                "--exact",
                "tests::print_numeric_child_should_write_u64_and_f32_when_selected",
                "--nocapture",
            ])
            .env(PRINT_NUMERIC_VAR, "1")
            .output()
            .expect("spawn child test");
        assert_eq!(out.status.code(), Some(0), "{:?}", out.status);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("18446744073709551615\n1.5\n"), "{stdout}");
        assert_eq!(out.stderr, b"42\n-0.25\n");
    }

    #[expect(unsafe_code, reason = "calls the runtime panic C ABI entry points")]
    #[test]
    fn panic_entry_child_should_exit_101_when_selected() {
        let Ok(case) = std::env::var(PANIC_ENTRY_VAR) else {
            return;
        };
        let at = "f.sisu:2:5";
        let expr = "a == b";
        let msg = "bad value";
        let left = "1\n2";
        let right = "3";
        match case.as_str() {
            "panic_loc" => {
                let text = "f.sisu:2:5: boom";
                // SAFETY: `text` is readable for `text.len()` bytes.
                unsafe { super::sisu_panic(text.as_ptr(), text.len()) };
            }
            "panic_raw" => {
                let text = "boom";
                // SAFETY: `text` is readable for `text.len()` bytes.
                unsafe { super::sisu_panic(text.as_ptr(), text.len()) };
            }
            "panic_msg" => {
                // SAFETY: `at` and `msg` are readable for their lengths.
                unsafe {
                    super::sisu_panic_message(at.as_ptr(), at.len(), msg.as_ptr(), msg.len())
                };
            }
            "assert_no_msg" => {
                // SAFETY: `at` and `expr` are readable; null `msg` signals no custom message.
                unsafe {
                    super::sisu_panic_assert(
                        at.as_ptr(),
                        at.len(),
                        expr.as_ptr(),
                        expr.len(),
                        std::ptr::null(),
                        0,
                    )
                };
            }
            "assert_msg" => {
                // SAFETY: `at`, `expr`, and `msg` are readable for their lengths.
                unsafe {
                    super::sisu_panic_assert(
                        at.as_ptr(),
                        at.len(),
                        expr.as_ptr(),
                        expr.len(),
                        msg.as_ptr(),
                        msg.len(),
                    )
                };
            }
            "assert_cmp_no_msg" => {
                // SAFETY: `at`, `expr`, `left`, and `right` are readable; null `msg` means default.
                unsafe {
                    super::sisu_panic_assert_cmp(
                        at.as_ptr(),
                        at.len(),
                        expr.as_ptr(),
                        expr.len(),
                        std::ptr::null(),
                        0,
                        left.as_ptr(),
                        left.len(),
                        right.as_ptr(),
                        right.len(),
                    )
                };
            }
            "assert_cmp_msg" => {
                // SAFETY: all slices are readable for their lengths.
                unsafe {
                    super::sisu_panic_assert_cmp(
                        at.as_ptr(),
                        at.len(),
                        expr.as_ptr(),
                        expr.len(),
                        msg.as_ptr(),
                        msg.len(),
                        left.as_ptr(),
                        left.len(),
                        right.as_ptr(),
                        right.len(),
                    )
                };
            }
            "shift" => {
                let ty = "u8";
                // SAFETY: `at` and `ty` are readable for their lengths.
                unsafe { super::sisu_panic_shift(at.as_ptr(), at.len(), 8, ty.as_ptr(), ty.len()) };
            }
            other => panic!("unknown panic entry case {other}"),
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "spawns a child process, which Miri cannot")]
    fn panic_entry_points_should_format_message_and_exit_101() {
        let exe = std::env::current_exe().expect("test binary path");
        let cases = [
            ("panic_loc", "sisu: panic at f.sisu:2:5: boom\n"),
            ("panic_raw", "sisu: panic at boom\n"),
            ("panic_msg", "sisu: panic at f.sisu:2:5: bad value\n"),
            (
                "assert_no_msg",
                "sisu: panic at f.sisu:2:5: assertion failed: a == b\n",
            ),
            (
                "assert_msg",
                "sisu: panic at f.sisu:2:5: assertion failed: bad value\n",
            ),
            (
                "assert_cmp_no_msg",
                "sisu: panic at f.sisu:2:5: assertion failed: a == b\n  left:  1\n         2\n  right: 3\n",
            ),
            (
                "assert_cmp_msg",
                "sisu: panic at f.sisu:2:5: assertion failed: bad value (a == b)\n  left:  1\n         2\n  right: 3\n",
            ),
            (
                "shift",
                "sisu: panic at f.sisu:2:5: shift amount 8 is out of range for u8\n",
            ),
        ];
        let children: Vec<_> = cases
            .into_iter()
            .map(|(case, want)| {
                let child = Command::new(&exe)
                    .args([
                        "--exact",
                        "tests::panic_entry_child_should_exit_101_when_selected",
                        "--nocapture",
                    ])
                    .env(PANIC_ENTRY_VAR, case)
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::piped())
                    .spawn()
                    .expect("spawn child test");
                (case, want, child)
            })
            .collect();
        for (case, want, child) in children {
            let out = child.wait_with_output().expect("child should finish");
            assert_eq!(out.status.code(), Some(101), "{case}: {:?}", out.status);
            assert_eq!(String::from_utf8_lossy(&out.stderr), want, "{case}");
        }
    }

    #[test]
    fn indent_after_newlines_should_indent_continuations_by_nine_spaces() {
        assert_eq!(super::indent_after_newlines("single"), "single");
        assert_eq!(
            super::indent_after_newlines("a\nb\nc"),
            "a\n         b\n         c"
        );
    }
}
