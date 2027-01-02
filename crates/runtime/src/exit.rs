//! Exit reporting for a failing `main` that returns `unit | E`.

use std::io::Write;
use std::slice;

/// A borrowed UTF-8 byte range passed across the C ABI to [`sisu_main_failed`].
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Str {
    pub ptr: *const u8,
    pub len: usize,
}

/// Writes `error: ` and the first line, `caused by: ` and each remaining line, and
/// `more causes were left out` when `left_out` is true.
fn format_failure(lines: &[&[u8]], left_out: bool, out: &mut impl Write) -> std::io::Result<()> {
    let Some((first, causes)) = lines.split_first() else {
        return Ok(());
    };
    out.write_all(b"error: ")?;
    out.write_all(first)?;
    out.write_all(b"\n")?;
    for cause in causes {
        out.write_all(b"caused by: ")?;
        out.write_all(cause)?;
        out.write_all(b"\n")?;
    }
    if left_out {
        out.write_all(b"more causes were left out\n")?;
    }
    Ok(())
}

/// Reads `count` [`Str`] entries into byte slices.
///
/// # Safety
///
/// Meets the `# Safety` contract of [`sisu_main_failed`].
#[expect(unsafe_code, reason = "reads raw pointers passed over the C ABI")]
unsafe fn read_lines<'a>(lines: *const Str, count: u64) -> Vec<&'a [u8]> {
    let Ok(count) = usize::try_from(count) else {
        return Vec::new();
    };
    if count == 0 {
        return Vec::new();
    }
    // SAFETY: `count > 0`, so the caller guarantees `lines` holds `count` initialized `Str`s.
    let entries = unsafe { slice::from_raw_parts(lines, count) };
    entries
        .iter()
        .map(|s| {
            if s.len == 0 {
                &[]
            } else {
                // SAFETY: `s.len > 0`, so the caller guarantees `s.ptr` is readable for `s.len`
                // bytes within one allocation.
                unsafe { slice::from_raw_parts(s.ptr, s.len) }
            }
        })
        .collect()
}

/// Flushes standard output and writes a failing `main`'s error chain to standard error.
///
/// # Safety
///
/// - When `count > 0`, `lines` is non-null, aligned for [`Str`], and points to `count`
///   initialized [`Str`] values.
/// - For each entry with `len > 0`, `ptr` is non-null and readable for `len` bytes within one
///   allocation, and `len <= isize::MAX`.
/// - Nothing writes to those allocations during this call.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name and passes raw pointers"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_main_failed(lines: *const Str, count: u64, left_out: bool) {
    crate::flush_or_panic();
    if count == 0 {
        return;
    }
    // SAFETY: the caller upholds the `# Safety` contract above.
    let slices = unsafe { read_lines(lines, count) };
    let mut buf = Vec::new();
    if format_failure(&slices, left_out, &mut buf).is_ok() {
        drop(std::io::stderr().write_all(&buf));
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use std::ptr;

    use super::{Str, format_failure, read_lines};

    /// GIVEN an empty `lines` slice
    /// WHEN `format_failure` runs
    /// THEN it writes nothing and succeeds
    #[test]
    fn format_failure_should_write_nothing_for_empty_lines() {
        let mut out = Vec::new();
        format_failure(&[], false, &mut out).expect("writes to vec");
        assert_eq!(out, b"");
    }

    /// GIVEN one error line and no causes
    /// WHEN `format_failure` writes it
    /// THEN the output is `error: <line>\n`
    #[test]
    fn format_failure_should_write_single_error_line() {
        let mut out = Vec::new();
        format_failure(&[b"built at 3"], false, &mut out).expect("writes to vec");
        assert_eq!(out, b"error: built at 3\n");
    }

    /// GIVEN an error line, two causes, and `left_out = true`
    /// WHEN `format_failure` writes them
    /// THEN each cause has a `caused by: ` prefix and the left-out line is last
    #[test]
    fn format_failure_should_write_causes_and_left_out_line() {
        let mut out = Vec::new();
        format_failure(&[b"top", b"mid", b"root"], true, &mut out).expect("writes to vec");
        assert_eq!(
            out,
            b"error: top\ncaused by: mid\ncaused by: root\nmore causes were left out\n"
        );
    }

    /// GIVEN an array of `Str` entries including an empty entry with a null pointer
    /// WHEN `read_lines` reads them and `format_failure` formats them
    /// THEN Miri accepts the reads and the output matches
    #[test]
    fn read_lines_should_handle_raw_entries_and_empty_strings() {
        let a = b"top";
        let b = b"cause";
        let entries = [
            Str {
                ptr: a.as_ptr(),
                len: a.len(),
            },
            Str {
                ptr: ptr::null(),
                len: 0,
            },
            Str {
                ptr: b.as_ptr(),
                len: b.len(),
            },
        ];
        // SAFETY: `entries` holds 3 valid `Str`s; the zero-length entry is skipped before reading.
        #[expect(unsafe_code, reason = "tests raw pointer reading under Miri")]
        let slices = unsafe { read_lines(entries.as_ptr(), entries.len() as u64) };
        let mut out = Vec::new();
        format_failure(&slices, false, &mut out).expect("writes to vec");
        assert_eq!(out, b"error: top\ncaused by: \ncaused by: cause\n");

        // SAFETY: `count` is 0, so `lines` is never dereferenced.
        #[expect(unsafe_code, reason = "tests zero-count guard under Miri")]
        let empty = unsafe { read_lines(ptr::null(), 0) };
        assert_eq!(empty, Vec::<&[u8]>::new());
    }
}
