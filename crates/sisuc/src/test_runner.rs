//! Shared isolated child-process test runner and binary report parser for `sisu test` and
//! `sisu verify`.

use std::fs;
use std::io::{ErrorKind, Read};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::source::LineIndex;
use crate::tir;

/// Magic prefix written by `crates/runtime/src/test_support.rs`.
const REPORT_MAGIC: &[u8; 4] = b"SSRT";

/// Byte length of the fixed report header (`magic`, `assert_count`, `panic_len`, `cov_len`).
const REPORT_HEADER_LEN: usize = 28;

/// Maximum bytes retained per child output stream before appending `TRUNCATION_MARKER`.
const MAX_CAPTURE_BYTES: usize = 1024 * 1024;

/// Appended to captured stdout or stderr when a child writes more than `MAX_CAPTURE_BYTES`.
const TRUNCATION_MARKER: &str = "... (output truncated)";

/// Poll interval while waiting for a child process or its timeout deadline.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Removes a temporary directory when dropped, on every exit path.
pub(crate) struct TempDirGuard(pub(crate) PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

/// Metadata for one `@test` function discovered in declaration order.
#[derive(Clone, Debug)]
pub(crate) struct TestMeta {
    /// Switch index of this test inside the compiled harness (`--sisu-test-index`).
    pub(crate) index: usize,
    pub(crate) name: String,
    pub(crate) file: String,
    /// 1-based line number of the test function name.
    pub(crate) line: usize,
    pub(crate) timeout_secs: Option<u32>,
    pub(crate) expected_panic: Option<Box<str>>,
    pub(crate) skip_reason: Option<Box<str>>,
}

/// Verdict status of one test function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TestStatus {
    Pass,
    Fail,
    Skip,
    Timeout,
}

impl TestStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            TestStatus::Pass => "pass",
            TestStatus::Fail => "fail",
            TestStatus::Skip => "skip",
            TestStatus::Timeout => "timeout",
        }
    }
}

/// Decoded contents of a child test process's `--sisu-report-file`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChildReport {
    pub(crate) assert_count: u64,
    pub(crate) panic_message: Vec<u8>,
    pub(crate) coverage: Vec<u8>,
}

/// Full outcome for one test run.
#[derive(Clone, Debug)]
pub(crate) struct TestOutcome {
    pub(crate) meta: TestMeta,
    pub(crate) status: TestStatus,
    pub(crate) duration_ms: u64,
    pub(crate) assertions: Option<u64>,
    pub(crate) reason: Option<String>,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    pub(crate) report: Option<ChildReport>,
}

/// Execution options shared by `sisu test` and `sisu verify`.
#[derive(Clone, Debug)]
pub(crate) struct RunConfig {
    pub(crate) exe: PathBuf,
    pub(crate) report_dir: PathBuf,
    pub(crate) jobs: usize,
    pub(crate) default_timeout_secs: u32,
    /// Pass `--sisu-report-file` to every child when true, or only to `@test(panic: ...)` tests.
    pub(crate) report_all: bool,
    /// Expected coverage bitmap length in the report file (0 in `sisu test`).
    pub(crate) expected_cov_len: usize,
    /// Populate `TestOutcome::assertions` from completed child reports when true.
    pub(crate) record_assertions: bool,
    /// Replace `ASAN_OPTIONS` and remove `LSAN_OPTIONS` on every child process when true.
    pub(crate) harden_asan: bool,
}

/// Returns all `@test` functions in `program` in declaration order, with 1-based line numbers.
pub(crate) fn discover_tests(program: &tir::Program, path: &str, source: &str) -> Vec<TestMeta> {
    let lines = LineIndex::new(source);
    program
        .functions
        .iter()
        .filter_map(|f| {
            let attr = f.test.as_ref()?;
            let (line, _) = lines.line_col(source, f.span.start());
            Some((f, attr, line))
        })
        .enumerate()
        .map(|(index, (f, attr, line))| TestMeta {
            index,
            name: f.name.clone(),
            file: path.to_owned(),
            line,
            timeout_secs: attr.timeout_secs,
            expected_panic: attr.panic.clone(),
            skip_reason: attr.skip.clone(),
        })
        .collect()
}

/// Parses a child report file written by `sisu_test_finish_report`.
/// Returns `None` if the file is missing, truncated, has bad magic, or has an unexpected length.
pub(crate) fn parse_report_file(path: &Path, expected_cov_len: usize) -> Option<ChildReport> {
    let bytes = fs::read(path).ok()?;
    parse_report_bytes(&bytes, expected_cov_len)
}

fn parse_report_bytes(bytes: &[u8], expected_cov_len: usize) -> Option<ChildReport> {
    if bytes.len() < REPORT_HEADER_LEN || &bytes[..4] != REPORT_MAGIC {
        return None;
    }
    let assert_count = u64::from_le_bytes(bytes[4..12].try_into().ok()?);
    let panic_len = usize::try_from(u64::from_le_bytes(bytes[12..20].try_into().ok()?)).ok()?;
    let cov_len = usize::try_from(u64::from_le_bytes(bytes[20..28].try_into().ok()?)).ok()?;
    if cov_len != expected_cov_len {
        return None;
    }
    let expected_total = REPORT_HEADER_LEN
        .checked_add(panic_len)?
        .checked_add(cov_len)?;
    if bytes.len() != expected_total {
        return None;
    }
    let panic_end = REPORT_HEADER_LEN + panic_len;
    Some(ChildReport {
        assert_count,
        panic_message: bytes[REPORT_HEADER_LEN..panic_end].to_vec(),
        coverage: bytes[panic_end..].to_vec(),
    })
}

/// Runs `tests` using up to `config.jobs` worker threads and returns outcomes in the same order
/// as `tests`.
pub(crate) fn run_tests(tests: &[TestMeta], config: &RunConfig) -> Vec<TestOutcome> {
    if tests.is_empty() {
        return Vec::new();
    }
    let workers = config.jobs.max(1).min(tests.len());
    let next = AtomicUsize::new(0);
    let mut results: Vec<Option<TestOutcome>> = vec![None; tests.len()];
    let (tx, rx) = mpsc::channel();
    thread::scope(|scope| {
        for _ in 0..workers {
            let tx = tx.clone();
            let next = &next;
            scope.spawn(move || {
                loop {
                    let pos = next.fetch_add(1, Ordering::Relaxed);
                    if pos >= tests.len() {
                        break;
                    }
                    let outcome = run_one(&tests[pos], config);
                    if tx.send((pos, outcome)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        for (pos, outcome) in rx {
            results[pos] = Some(outcome);
        }
    });
    results
        .into_iter()
        .map(|slot| slot.expect("every test slot should receive an outcome"))
        .collect()
}

fn run_one(meta: &TestMeta, config: &RunConfig) -> TestOutcome {
    if let Some(reason) = &meta.skip_reason {
        return TestOutcome {
            meta: meta.clone(),
            status: TestStatus::Skip,
            duration_ms: 0,
            assertions: None,
            reason: Some(reason.to_string()),
            stdout: String::new(),
            stderr: String::new(),
            report: None,
        };
    }

    let timeout_secs = meta.timeout_secs.unwrap_or(config.default_timeout_secs);
    let need_report = config.report_all || meta.expected_panic.is_some();
    let report_path =
        need_report.then(|| config.report_dir.join(format!("report-{}.bin", meta.index)));

    let mut command = Command::new(&config.exe);
    command
        .arg("--sisu-test-index")
        .arg(meta.index.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(path) = &report_path {
        command.arg("--sisu-report-file").arg(path);
    }
    if config.harden_asan {
        let opts = if meta.expected_panic.is_some() {
            "fast_unwind_on_malloc=0:detect_stack_use_after_return=1:detect_leaks=0"
        } else {
            "fast_unwind_on_malloc=0:detect_stack_use_after_return=1"
        };
        command.env("ASAN_OPTIONS", opts).env_remove("LSAN_OPTIONS");
    }

    let start = Instant::now();
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            return TestOutcome {
                meta: meta.clone(),
                status: TestStatus::Fail,
                duration_ms: elapsed_ms(start),
                assertions: None,
                reason: Some(format!("cannot run test binary: {e}")),
                stdout: String::new(),
                stderr: String::new(),
                report: None,
            };
        }
    };

    let mut stdout_pipe = child.stdout.take().expect("child stdout should be piped");
    let mut stderr_pipe = child.stderr.take().expect("child stderr should be piped");

    let (exit_status, timed_out, stdout, stderr) = thread::scope(|scope| {
        let out_reader = scope.spawn(move || drain_stream(&mut stdout_pipe, MAX_CAPTURE_BYTES));
        let err_reader = scope.spawn(move || drain_stream(&mut stderr_pipe, MAX_CAPTURE_BYTES));
        let (status, timed_out) = wait_with_timeout(&mut child, timeout_secs);
        let stdout = out_reader
            .join()
            .expect("stdout reader thread should not panic");
        let stderr = err_reader
            .join()
            .expect("stderr reader thread should not panic");
        (status, timed_out, stdout, stderr)
    });
    let duration_ms = elapsed_ms(start);

    let report = report_path.as_deref().and_then(|path| {
        let parsed = if timed_out {
            None
        } else {
            parse_report_file(path, config.expected_cov_len)
        };
        drop(fs::remove_file(path));
        parsed
    });

    let exit_code = exit_status.and_then(|s| s.code());
    let (status, reason) = evaluate(
        meta,
        exit_status,
        timed_out,
        timeout_secs,
        report.as_ref(),
        &stderr,
    );
    let assertions = if config.record_assertions && !timed_out && matches!(exit_code, Some(0 | 101))
    {
        report.as_ref().map(|r| r.assert_count)
    } else {
        None
    };

    TestOutcome {
        meta: meta.clone(),
        status,
        duration_ms,
        assertions,
        reason,
        stdout,
        stderr,
        report,
    }
}

fn wait_with_timeout(
    child: &mut std::process::Child,
    timeout_secs: u32,
) -> (Option<ExitStatus>, bool) {
    let deadline = Instant::now() + Duration::from_secs(u64::from(timeout_secs));
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return (Some(status), false),
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    drop(child.kill());
                    return (child.wait().ok(), true);
                }
                thread::sleep((deadline - now).min(POLL_INTERVAL));
            }
            Err(_) => return (None, false),
        }
    }
}

/// Drains `reader` to EOF while retaining at most `limit` bytes so a verbose child cannot stall
/// on a full pipe buffer.
fn drain_stream(reader: &mut dyn Read, limit: usize) -> String {
    let mut kept = Vec::new();
    let mut truncated = false;
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let chunk = &buf[..n];
                if kept.len() < limit {
                    let take = (limit - kept.len()).min(chunk.len());
                    kept.extend_from_slice(&chunk[..take]);
                    if take < chunk.len() {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    let mut text = String::from_utf8_lossy(&kept).into_owned();
    if truncated {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(TRUNCATION_MARKER);
    }
    text
}

fn evaluate(
    meta: &TestMeta,
    exit_status: Option<ExitStatus>,
    timed_out: bool,
    timeout_secs: u32,
    report: Option<&ChildReport>,
    stderr: &str,
) -> (TestStatus, Option<String>) {
    if timed_out {
        return (
            TestStatus::Timeout,
            Some(format!("timed out after {timeout_secs}s")),
        );
    }
    let Some(status) = exit_status else {
        return (
            TestStatus::Fail,
            Some("cannot wait for test process".to_owned()),
        );
    };
    let code = status.code();
    match meta.expected_panic.as_deref() {
        None => match code {
            Some(0) => (TestStatus::Pass, None),
            Some(101) => (TestStatus::Fail, Some("panicked".to_owned())),
            Some(102) => (TestStatus::Fail, Some("rc_check failed".to_owned())),
            _ => (TestStatus::Fail, Some(crash_reason(status, stderr))),
        },
        Some(expected) => match code {
            Some(101) => {
                let matched = report.is_some_and(|rep| {
                    !rep.panic_message.is_empty()
                        && rep
                            .panic_message
                            .utf8_chunks()
                            .any(|chunk| chunk.valid().contains(expected))
                });
                if matched {
                    (TestStatus::Pass, None)
                } else {
                    (
                        TestStatus::Fail,
                        Some(format!("panic message did not contain \"{expected}\"")),
                    )
                }
            }
            Some(0) => (
                TestStatus::Fail,
                Some(format!(
                    "expected panic containing \"{expected}\", but test passed"
                )),
            ),
            Some(102) => (TestStatus::Fail, Some("rc_check failed".to_owned())),
            _ => (TestStatus::Fail, Some(crash_reason(status, stderr))),
        },
    }
}

fn crash_reason(status: ExitStatus, stderr: &str) -> String {
    if status.signal().is_some() {
        "crashed".to_owned()
    } else if stderr.contains("AddressSanitizer") || stderr.contains("LeakSanitizer") {
        "sanitizer error".to_owned()
    } else {
        status.code().map_or_else(
            || "crashed".to_owned(),
            |code| format!("exited with code {code}"),
        )
    }
}

fn elapsed_ms(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;

    fn encode(assert_count: u64, panic_bytes: &[u8], cov_bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(REPORT_MAGIC);
        out.extend_from_slice(&assert_count.to_le_bytes());
        out.extend_from_slice(&(panic_bytes.len() as u64).to_le_bytes());
        out.extend_from_slice(&(cov_bytes.len() as u64).to_le_bytes());
        out.extend_from_slice(panic_bytes);
        out.extend_from_slice(cov_bytes);
        out
    }

    #[test]
    fn parse_report_should_reject_bad_magic_wrong_cov_len_and_trailing_bytes() {
        let valid = encode(3, b"boom", &[1, 0]);
        assert_eq!(
            parse_report_bytes(&valid, 2),
            Some(ChildReport {
                assert_count: 3,
                panic_message: b"boom".to_vec(),
                coverage: vec![1, 0],
            })
        );
        let mut bad_magic = valid.clone();
        bad_magic[0] = b'X';
        assert_eq!(parse_report_bytes(&bad_magic, 2), None);
        assert_eq!(parse_report_bytes(&valid, 3), None);
        let mut trailing = valid.clone();
        trailing.push(0);
        assert_eq!(parse_report_bytes(&trailing, 2), None);
        assert_eq!(parse_report_bytes(&valid[..valid.len() - 1], 2), None);
        assert_eq!(parse_report_bytes(&valid[..10], 2), None);
    }

    #[test]
    fn drain_stream_should_cap_large_output_and_render_invalid_utf8_lossily() {
        let mut raw = b"ok\xff\xfe".to_vec();
        raw.extend(std::iter::repeat_n(b'a', 100));
        let drained = drain_stream(&mut &raw[..], 16);
        assert!(drained.starts_with("ok\u{FFFD}\u{FFFD}"), "{drained:?}");
        assert!(drained.ends_with(TRUNCATION_MARKER), "{drained:?}");
    }

    #[test]
    fn run_tests_should_return_empty_and_report_missing_binary() {
        let cfg = RunConfig {
            exe: PathBuf::from("/nonexistent-sisu-test-bin-0000"),
            report_dir: PathBuf::from("/tmp"),
            jobs: 1,
            default_timeout_secs: 1,
            report_all: false,
            expected_cov_len: 0,
            record_assertions: false,
            harden_asan: false,
        };
        assert!(run_tests(&[], &cfg).is_empty());

        let meta = TestMeta {
            index: 0,
            name: "missing".to_owned(),
            file: "a.sisu".to_owned(),
            line: 1,
            timeout_secs: None,
            expected_panic: None,
            skip_reason: None,
        };
        let outcomes = run_tests(&[meta], &cfg);
        assert_eq!(outcomes.len(), 1);
        assert_eq!(outcomes[0].status, TestStatus::Fail);
        assert!(
            outcomes[0]
                .reason
                .as_deref()
                .is_some_and(|r| r.starts_with("cannot run test binary")),
            "{:?}",
            outcomes[0].reason
        );
    }

    #[test]
    fn evaluate_should_classify_rc_check_signal_and_plain_exit_codes() {
        let plain = TestMeta {
            index: 0,
            name: "t".to_owned(),
            file: "a.sisu".to_owned(),
            line: 1,
            timeout_secs: None,
            expected_panic: None,
            skip_reason: None,
        };
        let expect_panic = TestMeta {
            expected_panic: Some("boom".into()),
            ..plain.clone()
        };

        let rc_status = ExitStatus::from_raw(102 << 8);
        assert_eq!(
            evaluate(&plain, Some(rc_status), false, 5, None, ""),
            (TestStatus::Fail, Some("rc_check failed".to_owned()))
        );
        assert_eq!(
            evaluate(&expect_panic, Some(rc_status), false, 5, None, ""),
            (TestStatus::Fail, Some("rc_check failed".to_owned()))
        );

        let sig_status = ExitStatus::from_raw(9);
        assert_eq!(
            evaluate(&plain, Some(sig_status), false, 5, None, ""),
            (TestStatus::Fail, Some("crashed".to_owned()))
        );

        let exit7 = ExitStatus::from_raw(7 << 8);
        assert_eq!(
            evaluate(&plain, Some(exit7), false, 5, None, ""),
            (TestStatus::Fail, Some("exited with code 7".to_owned()))
        );
        assert_eq!(
            evaluate(&expect_panic, Some(exit7), false, 5, None, ""),
            (TestStatus::Fail, Some("exited with code 7".to_owned()))
        );
        assert_eq!(
            evaluate(&plain, None, false, 5, None, ""),
            (
                TestStatus::Fail,
                Some("cannot wait for test process".to_owned())
            )
        );

        let panic_status = ExitStatus::from_raw(101 << 8);
        let empty_report = ChildReport {
            assert_count: 0,
            panic_message: Vec::new(),
            coverage: Vec::new(),
        };
        assert_eq!(
            evaluate(
                &expect_panic,
                Some(panic_status),
                false,
                5,
                Some(&empty_report),
                ""
            ),
            (
                TestStatus::Fail,
                Some("panic message did not contain \"boom\"".to_owned())
            )
        );
        let matched_report = ChildReport {
            assert_count: 0,
            panic_message: b"boom happened".to_vec(),
            coverage: Vec::new(),
        };
        assert_eq!(
            evaluate(
                &expect_panic,
                Some(panic_status),
                false,
                5,
                Some(&matched_report),
                ""
            ),
            (TestStatus::Pass, None)
        );
        let exit1 = ExitStatus::from_raw(1 << 8);
        assert_eq!(
            crash_reason(exit1, "ERROR: LeakSanitizer: detected memory leaks"),
            "sanitizer error"
        );
    }

    #[test]
    fn drain_stream_should_handle_newline_empty_truncation_and_read_errors() {
        struct FlakyReader {
            step: usize,
        }
        impl Read for FlakyReader {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.step += 1;
                match self.step {
                    1 => Err(std::io::Error::new(ErrorKind::Interrupted, "retry")),
                    2 => {
                        buf[..2].copy_from_slice(b"hi");
                        Ok(2)
                    }
                    _ => Err(std::io::Error::other("broken pipe")),
                }
            }
        }

        let with_nl = drain_stream(&mut b"abc\ndef\n".as_slice(), 4);
        assert_eq!(with_nl, format!("abc\n{TRUNCATION_MARKER}"));

        let zero_limit = drain_stream(&mut b"abcdef".as_slice(), 0);
        assert_eq!(zero_limit, TRUNCATION_MARKER);

        let flaky = drain_stream(&mut FlakyReader { step: 0 }, 16);
        assert_eq!(flaky, "hi");
    }
}
