//! Runtime support for the single-binary `sisu test` and `sisu verify` harness.

use alloc::ffi::CString;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::{CStr, c_char};
use core::fmt::Write as _;
use core::sync::atomic::{AtomicPtr, AtomicU64, AtomicUsize, Ordering::Relaxed};

use crate::os;
use crate::sync::SpinLock;

/// Magic prefix at the start of every child test report file.
const REPORT_MAGIC: &[u8; 4] = b"SSRT";

/// Byte length of the fixed report header (`magic`, `assert_count`, `panic_len`, `cov_len`).
const REPORT_HEADER_LEN: usize = 28;

/// Raw pointer to the shared `@__sisu_cov` byte array.
/// It stays a raw pointer until exit so writes during the test do not alias a live `&[u8]`.
static COV_PTR: AtomicPtr<u8> = AtomicPtr::new(core::ptr::null_mut());
static COV_LEN: AtomicUsize = AtomicUsize::new(0);

/// Number of runtime `assert` checks reached during the current test process.
static ASSERT_COUNT: AtomicU64 = AtomicU64::new(0);

/// Exclusive NUL-terminated report file path configured by `--sisu-report-file`, if any.
static REPORT_PATH: SpinLock<Option<CString>> = SpinLock::new(None);

/// Hook installed by `sisu_test_init` so normal binaries do not link `encode_report` or `alloc`.
static REPORT_HOOK: SpinLock<Option<for<'a> fn(core::fmt::Arguments<'a>)>> = SpinLock::new(None);

/// Reads argument `index` from C `argv` after checking bounds and null pointers.
///
/// # Safety
///
/// - `argv` holds at least `count` readable pointers to valid null-terminated C strings.
#[expect(unsafe_code, reason = "reads one C argv entry by index")]
unsafe fn read_c_arg<'a>(
    argv: *const *const c_char,
    index: usize,
    count: usize,
) -> Result<&'a [u8], &'static str> {
    if index >= count {
        return Err("missing value for test harness flag");
    }
    // SAFETY: `index < count` and `argv` holds `count` readable pointers.
    let slot = unsafe { argv.add(index) };
    // SAFETY: `slot` points to a readable entry inside `argv`.
    let ptr = unsafe { *slot };
    if ptr.is_null() {
        return Err("null argument");
    }
    // SAFETY: each entry in `argv` is a valid null-terminated C string.
    Ok(unsafe { CStr::from_ptr(ptr) }.to_bytes())
}

/// Parses `--sisu-test-index <id>` (required) and `--sisu-report-file <path>` (optional) from C
/// `arg_count`/`argv`, skipping `argv[0]`.
///
/// # Safety
///
/// - When `arg_count > 0` and `argv` is non-null, `argv` holds at least `arg_count` readable
///   pointers, each pointing to a valid null-terminated C string.
#[expect(unsafe_code, reason = "reads the C argv array passed by the harness")]
unsafe fn parse_c_argv(
    arg_count: i32,
    argv: *const *const c_char,
) -> Result<(i64, Option<CString>), &'static str> {
    if arg_count <= 0 || argv.is_null() {
        return Err("missing argv");
    }
    let count = usize::try_from(arg_count).expect("positive i32 arg count should fit in usize");
    let mut index: Option<i64> = None;
    let mut report_path: Option<CString> = None;
    let mut i = 1;
    while i < count {
        // SAFETY: `arg_count` and `argv` meet `read_c_arg`'s contract.
        let arg = unsafe { read_c_arg(argv, i, count) }?;
        match arg {
            b"--sisu-test-index" => {
                if index.is_some() {
                    return Err("duplicate --sisu-test-index");
                }
                i += 1;
                // SAFETY: `arg_count` and `argv` meet `read_c_arg`'s contract.
                let val_bytes = unsafe { read_c_arg(argv, i, count) }?;
                let val = core::str::from_utf8(val_bytes)
                    .map_err(|_| "invalid UTF-8 for --sisu-test-index")?;
                let parsed = val
                    .parse::<i64>()
                    .map_err(|_| "invalid integer for --sisu-test-index")?;
                if parsed < 0 {
                    return Err("negative --sisu-test-index");
                }
                index = Some(parsed);
            }
            b"--sisu-report-file" => {
                if report_path.is_some() {
                    return Err("duplicate --sisu-report-file");
                }
                i += 1;
                // SAFETY: `arg_count` and `argv` meet `read_c_arg`'s contract.
                let val = unsafe { read_c_arg(argv, i, count) }?;
                if val.is_empty() {
                    return Err("empty value for --sisu-report-file");
                }
                let path = CString::new(val).map_err(|_| "NUL byte in --sisu-report-file")?;
                report_path = Some(path);
            }
            _ => return Err("unknown test harness argument"),
        }
        i += 1;
    }
    let index = index.ok_or("missing --sisu-test-index")?;
    Ok((index, report_path))
}

/// Encodes the binary test report written to `--sisu-report-file`.
fn encode_report(assert_count: u64, panic_bytes: &[u8], cov_bytes: &[u8]) -> Vec<u8> {
    let panic_len = u64::try_from(panic_bytes.len()).expect("panic length should fit in u64");
    let cov_len = u64::try_from(cov_bytes.len()).expect("coverage length should fit in u64");
    let mut out = Vec::with_capacity(REPORT_HEADER_LEN + panic_bytes.len() + cov_bytes.len());
    out.extend_from_slice(REPORT_MAGIC);
    out.extend_from_slice(&assert_count.to_le_bytes());
    out.extend_from_slice(&panic_len.to_le_bytes());
    out.extend_from_slice(&cov_len.to_le_bytes());
    out.extend_from_slice(panic_bytes);
    out.extend_from_slice(cov_bytes);
    out
}

/// Writes the binary test report with `panic_bytes` to the configured report path, if any.
pub(crate) fn finish_report(panic_bytes: &[u8]) {
    *REPORT_HOOK.lock() = None;
    let path = REPORT_PATH.lock().take();
    let cov_ptr = COV_PTR.swap(core::ptr::null_mut(), Relaxed);
    let cov_len = COV_LEN.swap(0, Relaxed);
    let Some(path) = path else {
        return;
    };
    let assert_count = ASSERT_COUNT.load(Relaxed);
    let cov_bytes = if cov_ptr.is_null() || cov_len == 0 {
        &[]
    } else {
        // SAFETY: `sisu_test_init` stores a pointer to `@__sisu_cov`, which lives for the whole
        // program and is no longer mutated when the test finishes or panics.
        #[expect(unsafe_code, reason = "forms the coverage slice only at report exit")]
        unsafe {
            core::slice::from_raw_parts(cov_ptr.cast_const(), cov_len)
        }
    };
    // Write errors are ignored so a panic exit still reaches code 101.
    let _ = os::write_file_bytes(&path, &encode_report(assert_count, panic_bytes, cov_bytes));
}

/// Formats `payload` and writes the test report when `sisu_test_init` installed a hook.
pub(crate) fn finish_report_fmt(payload: core::fmt::Arguments<'_>) {
    let hook = REPORT_HOOK.lock().take();
    if let Some(hook) = hook {
        hook(payload);
    }
}

fn finish_report_fmt_inner(payload: core::fmt::Arguments<'_>) {
    if REPORT_PATH.lock().is_none() {
        finish_report(&[]);
        return;
    }
    let mut payload_text = String::new();
    let _ = payload_text.write_fmt(payload);
    finish_report(payload_text.as_bytes());
}

/// Initializes the single-binary test harness and returns the selected test index.
///
/// Prints a usage error to stderr and exits with code 2 when internal flags are invalid.
///
/// # Safety
///
/// - When `arg_count > 0` and `argv` is non-null, `argv` holds at least `arg_count` readable
///   pointers to valid null-terminated C strings.
/// - `cov_ptr` is either null (when `cov_len == 0`) or remains valid for `cov_len` bytes until
///   `sisu_test_finish_report` returns.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name and passes raw pointers"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_test_init(
    arg_count: i32,
    argv: *const *const c_char,
    cov_ptr: *const u8,
    cov_len: usize,
) -> i64 {
    // SAFETY: the caller upholds the `# Safety` contract above for `arg_count` and `argv`.
    let (index, report_path) = match unsafe { parse_c_argv(arg_count, argv) } {
        Ok(parsed) => parsed,
        Err(message) => {
            crate::eprint_fmt(format_args!("sisu: test harness: {message}\n"));
            os::exit(2);
        }
    };
    COV_PTR.store(cov_ptr.cast_mut(), Relaxed);
    COV_LEN.store(cov_len, Relaxed);
    ASSERT_COUNT.store(0, Relaxed);
    *REPORT_PATH.lock() = report_path;
    *REPORT_HOOK.lock() = Some(finish_report_fmt_inner);
    index
}

/// Records that one runtime `assert` check ran in the current test process.
#[cfg_attr(
    not(test),
    expect(
        unsafe_code,
        reason = "generated code calls this function by its unmangled symbol name"
    )
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_test_record_assert() {
    ASSERT_COUNT.fetch_add(1, Relaxed);
}

/// Writes the configured test report file with the given raw panic payload bytes.
///
/// # Safety
///
/// - `panic_ptr` is either null or readable for `panic_len` bytes for the duration of the call.
/// - If `COV_PTR` was set non-null in [`sisu_test_init`], it must still be readable for `COV_LEN`
///   bytes.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name and passes a raw pointer"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_test_finish_report(panic_ptr: *const u8, panic_len: usize) {
    let panic_bytes = if panic_ptr.is_null() || panic_len == 0 {
        &[]
    } else {
        // SAFETY: the caller upholds the `# Safety` contract above for `panic_ptr`/`panic_len`.
        unsafe { core::slice::from_raw_parts(panic_ptr, panic_len) }
    };
    finish_report(panic_bytes);
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use std::ffi::{CString, c_char};
    use std::sync::atomic::Ordering::Relaxed;

    use super::{
        ASSERT_COUNT, COV_LEN, COV_PTR, encode_report, parse_c_argv, sisu_test_init,
        sisu_test_record_assert,
    };

    #[expect(
        unsafe_code,
        reason = "calls the runtime's C ABI functions with raw test buffers"
    )]
    #[test]
    fn test_support_should_record_assertions_and_write_report_bytes() {
        let cov = [1_u8, 0, 1, 1];
        let prog = CString::new("test_bin").expect("program name should hold no zero byte");
        let flag = CString::new("--sisu-test-index").expect("flag should hold no zero byte");
        let idx = CString::new("2").expect("index should hold no zero byte");
        let argv: [*const c_char; 3] = [prog.as_ptr(), flag.as_ptr(), idx.as_ptr()];
        // SAFETY: `argv` holds 3 valid C strings and `cov` is readable for `cov.len()` bytes.
        let got = unsafe { sisu_test_init(3, argv.as_ptr(), cov.as_ptr(), cov.len()) };
        assert_eq!(got, 2);

        sisu_test_record_assert();
        sisu_test_record_assert();
        sisu_test_record_assert();
        assert_eq!(ASSERT_COUNT.load(Relaxed), 3);

        let cov_ptr = COV_PTR.load(Relaxed);
        let cov_len = COV_LEN.load(Relaxed);
        // SAFETY: `cov` is still live and `cov_ptr`/`cov_len` match it.
        let cov_slice = unsafe { std::slice::from_raw_parts(cov_ptr.cast_const(), cov_len) };
        let bytes = encode_report(ASSERT_COUNT.load(Relaxed), b"boom", cov_slice);
        // Verify `finish_report` clears the raw coverage slot even when no report path is set.
        super::finish_report(b"");
        assert!(COV_PTR.load(Relaxed).is_null());
        assert_eq!(COV_LEN.load(Relaxed), 0);
        assert_eq!(&bytes[..4], b"SSRT");
        assert_eq!(
            u64::from_le_bytes(bytes[4..12].try_into().expect("header holds assert_count")),
            3
        );
        assert_eq!(
            u64::from_le_bytes(bytes[12..20].try_into().expect("header holds panic_len")),
            4
        );
        assert_eq!(
            u64::from_le_bytes(bytes[20..28].try_into().expect("header holds cov_len")),
            4
        );
        assert_eq!(&bytes[28..32], b"boom");
        assert_eq!(&bytes[32..36], &cov);

        #[cfg(not(miri))]
        {
            let path =
                std::env::temp_dir().join(format!("sisu-test-support-{}.bin", std::process::id()));
            let rflag = CString::new("--sisu-report-file").expect("flag should hold no zero byte");
            let rpath = CString::new(path.to_string_lossy().as_bytes())
                .expect("temp path should hold no zero byte");
            let argv2: [*const c_char; 5] = [
                prog.as_ptr(),
                flag.as_ptr(),
                idx.as_ptr(),
                rflag.as_ptr(),
                rpath.as_ptr(),
            ];
            // SAFETY: `argv2` holds 5 valid C strings and `cov` stays live across finish.
            let got2 = unsafe { sisu_test_init(5, argv2.as_ptr(), cov.as_ptr(), cov.len()) };
            assert_eq!(got2, 2);
            sisu_test_record_assert();
            let panic_msg = b"boom";
            // SAFETY: `panic_msg` and `cov` are readable for their lengths.
            unsafe { super::sisu_test_finish_report(panic_msg.as_ptr(), panic_msg.len()) };
            let written = std::fs::read(&path).expect("report file should be readable");
            drop(std::fs::remove_file(&path));
            assert_eq!(written, encode_report(1, b"boom", &cov));

            // SAFETY: `argv2` holds 5 valid C strings and `cov` stays live across finish.
            let got3 = unsafe { sisu_test_init(5, argv2.as_ptr(), cov.as_ptr(), cov.len()) };
            assert_eq!(got3, 2);
            super::finish_report_fmt(format_args!("fmt {}", 42));
            let written_fmt = std::fs::read(&path).expect("report file should be readable");
            drop(std::fs::remove_file(&path));
            assert_eq!(written_fmt, encode_report(0, b"fmt 42", &cov));
        }

        // SAFETY: `argv` holds 3 valid C strings and `cov` is readable for `cov.len()` bytes.
        let got_no_path = unsafe { sisu_test_init(3, argv.as_ptr(), cov.as_ptr(), cov.len()) };
        assert_eq!(got_no_path, 2);
        super::finish_report_fmt(format_args!("ignored {}", 1));
        assert!(COV_PTR.load(Relaxed).is_null());
        assert_eq!(COV_LEN.load(Relaxed), 0);
    }

    #[expect(unsafe_code, reason = "passes a raw C argv array to the parser")]
    #[test]
    fn test_support_should_parse_index_and_report_file_from_c_argv() {
        let owned = [
            "test_bin",
            "--sisu-test-index",
            "7",
            "--sisu-report-file",
            "/tmp/sisu-report.bin",
        ]
        .map(|part| CString::new(part).expect("argument should hold no zero byte"));
        let argv: Vec<*const c_char> = owned.iter().map(|s| s.as_ptr()).collect();
        let arg_count = i32::try_from(argv.len()).expect("argv length should fit in i32");
        // SAFETY: `argv` holds `arg_count` readable pointers to valid C strings.
        let (index, report_path) =
            unsafe { parse_c_argv(arg_count, argv.as_ptr()) }.expect("valid flags should parse");
        assert_eq!(index, 7);
        assert_eq!(report_path.as_deref(), Some(c"/tmp/sisu-report.bin"));

        let bad_cases: [(&str, &[&str]); 10] = [
            ("missing index", &["test_bin"]),
            (
                "duplicate index",
                &[
                    "test_bin",
                    "--sisu-test-index",
                    "0",
                    "--sisu-test-index",
                    "1",
                ],
            ),
            ("negative index", &["test_bin", "--sisu-test-index", "-1"]),
            (
                "non-integer index",
                &["test_bin", "--sisu-test-index", "abc"],
            ),
            ("missing index value", &["test_bin", "--sisu-test-index"]),
            (
                "duplicate report file",
                &[
                    "test_bin",
                    "--sisu-test-index",
                    "0",
                    "--sisu-report-file",
                    "a",
                    "--sisu-report-file",
                    "b",
                ],
            ),
            (
                "empty report file",
                &[
                    "test_bin",
                    "--sisu-test-index",
                    "0",
                    "--sisu-report-file",
                    "",
                ],
            ),
            (
                "missing report value",
                &["test_bin", "--sisu-test-index", "0", "--sisu-report-file"],
            ),
            ("unknown flag", &["test_bin", "--unknown"]),
            (
                "trailing unknown flag",
                &["test_bin", "--sisu-test-index", "0", "--unknown"],
            ),
        ];
        for (label, args) in bad_cases {
            let owned: Vec<CString> = args
                .iter()
                .map(|part| CString::new(*part).expect("argument should hold no zero byte"))
                .collect();
            let ptrs: Vec<*const c_char> = owned.iter().map(|s| s.as_ptr()).collect();
            let len = i32::try_from(ptrs.len()).expect("argv length should fit in i32");
            let parsed =
                // SAFETY: `ptrs` holds `len` readable pointers to valid C strings.
                unsafe { parse_c_argv(len, ptrs.as_ptr()) };
            assert!(parsed.is_err(), "{label} should fail");
        }

        let null_entry: [*const c_char; 2] = [owned[0].as_ptr(), std::ptr::null()];
        // SAFETY: `null_entry` has 2 slots and `parse_c_argv` checks for null before reading.
        let null_res = unsafe { parse_c_argv(2, null_entry.as_ptr()) };
        assert!(null_res.is_err(), "null entry should fail");
        // SAFETY: zero `arg_count` returns before reading `argv`.
        let zero_res = unsafe { parse_c_argv(0, std::ptr::null()) };
        assert!(zero_res.is_err(), "zero arg_count should fail");
        // SAFETY: negative `arg_count` returns before reading `argv`.
        let neg_res = unsafe { parse_c_argv(-1, std::ptr::null()) };
        assert!(neg_res.is_err(), "negative arg_count should fail");
        // SAFETY: null `argv` returns before dereferencing `argv`.
        let null_argv_res = unsafe { parse_c_argv(2, std::ptr::null()) };
        assert!(null_argv_res.is_err(), "null argv should fail");

        let bad_utf8_idx = CString::new(vec![0xff_u8, 0xfe]).expect("bytes hold no zero byte");
        let bad_utf8_flag =
            CString::new("--sisu-test-index").expect("flag should hold no zero byte");
        let bad_utf8_argv: [*const c_char; 3] = [
            owned[0].as_ptr(),
            bad_utf8_flag.as_ptr(),
            bad_utf8_idx.as_ptr(),
        ];
        // SAFETY: `bad_utf8_argv` holds 3 readable pointers to valid C strings.
        let bad_utf8_res = unsafe { parse_c_argv(3, bad_utf8_argv.as_ptr()) };
        assert!(bad_utf8_res.is_err(), "non-UTF-8 index should fail");
    }
}
