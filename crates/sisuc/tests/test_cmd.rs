//! End-to-end tests for the `sisu test` command.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;

fn fixture(test: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("fixtures")
        .join(test);
    drop(fs::remove_dir_all(&dir));
    for (path, contents) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().expect("a fixture file should have a parent"))
            .expect("creates the fixture directory");
        fs::write(path, contents).expect("writes the fixture file");
    }
    dir
}

fn sisu_cmd() -> Command {
    let sisu = Path::new(env!("CARGO_BIN_EXE_sisu"));
    assert!(
        ["libsisu_runtime_mimalloc.a", "libsisu_runtime_system.a"]
            .iter()
            .all(|archive| sisu.with_file_name(archive).exists()),
        "libsisu_runtime_mimalloc.a or libsisu_runtime_system.a is missing: run with \
         `cargo nextest run` or `cargo build --workspace`"
    );
    Command::new(sisu)
}

fn run_sisu_with_stdin(dir: &Path, tmp: &Path, args: &[&str], input: &[u8]) -> Output {
    let mut child = sisu_cmd()
        .current_dir(dir)
        .env("TMPDIR", tmp)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("sisu starts");
    child
        .stdin
        .take()
        .expect("parent stdin should be piped")
        .write_all(input)
        .expect("writes parent stdin");
    child.wait_with_output().expect("sisu finishes")
}

fn run_sisu(dir: &Path, args: &[&str]) -> Output {
    sisu_cmd()
        .current_dir(dir)
        .args(args)
        .output()
        .expect("sisu starts")
}

fn parse_json_lines(stdout: &[u8]) -> Vec<Value> {
    let text = String::from_utf8(stdout.to_vec()).expect("JSON stdout should be UTF-8");
    let lines: Vec<Value> = text
        .lines()
        .map(|line| {
            let value: Value = serde_json::from_str(line)
                .unwrap_or_else(|e| panic!("invalid JSON line `{line}`: {e}"));
            assert_eq!(value["version"], 1, "expected version 1 in `{line}`");
            value
        })
        .collect();
    assert!(!lines.is_empty(), "expected at least one JSON line");
    lines
}

/// GIVEN a file with a passing test, a panicking test, and a test that calls `read_line()`
/// WHEN `sisu test` runs with `-j 2` and `--codegen-units 2`
/// THEN it exits 1, reports all three tests in declaration order, closes stdin, and removes its
/// temp build directory
#[test]
fn sisu_test_should_isolate_panics_close_stdin_and_keep_declaration_order() {
    let src = "\
@test
fn ok_one() {
    assert(true)
}

@test
fn bad() {
    panic(\"boom\")
}

@test
fn eof_stdin() {
    assert(read_line() == None)
}
";
    let dir = fixture("test_isolate_order", &[("suite.sisu", src)]);
    let tmp = dir.join("tmp");
    fs::create_dir_all(&tmp).expect("creates tmpdir");

    let text_out = run_sisu_with_stdin(
        &dir,
        &tmp,
        &["test", "-j", "2", "--codegen-units", "2", "suite.sisu"],
        b"parent stdin\n",
    );
    assert_eq!(text_out.status.code(), Some(1), "{text_out:?}");
    let stdout = String::from_utf8_lossy(&text_out.stdout);
    let ok_pos = stdout
        .find("ok_one")
        .unwrap_or_else(|| panic!("missing ok_one in:\n{stdout}"));
    let bad_pos = stdout
        .find("bad")
        .unwrap_or_else(|| panic!("missing bad in:\n{stdout}"));
    let eof_pos = stdout
        .find("eof_stdin")
        .unwrap_or_else(|| panic!("missing eof_stdin in:\n{stdout}"));
    assert!(
        ok_pos < bad_pos && bad_pos < eof_pos,
        "tests not in declaration order:\n{stdout}"
    );
    assert_eq!(
        fs::read_dir(&tmp).expect("reads tmpdir").count(),
        0,
        "temp build directory should be removed after exit"
    );

    let json_out = run_sisu_with_stdin(
        &dir,
        &tmp,
        &[
            "test",
            "-j",
            "2",
            "--codegen-units",
            "2",
            "--format",
            "json",
            "suite.sisu",
        ],
        b"parent stdin\n",
    );
    assert_eq!(json_out.status.code(), Some(1), "{json_out:?}");
    assert_eq!(
        String::from_utf8_lossy(&json_out.stderr),
        "",
        "stderr must be empty in JSON mode"
    );
    let lines = parse_json_lines(&json_out.stdout);
    let results: Vec<&Value> = lines
        .iter()
        .filter(|v| v["kind"] == "test_result")
        .collect();
    let names_and_status: Vec<(&str, &str)> = results
        .iter()
        .map(|v| {
            assert!(
                v["assertions"].is_null(),
                "sisu test should emit null assertions: {v}"
            );
            (
                v["name"].as_str().expect("name string"),
                v["status"].as_str().expect("status string"),
            )
        })
        .collect();
    assert_eq!(
        names_and_status,
        vec![("ok_one", "pass"), ("bad", "fail"), ("eof_stdin", "pass")]
    );
    let summary = lines.last().expect("summary line");
    assert_eq!(summary["kind"], "test_summary");
    assert_eq!(summary["passed"], false);
    assert_eq!(summary["counts"]["passed"], 2);
    assert_eq!(summary["counts"]["failed"], 1);
    assert_eq!(
        fs::read_dir(&tmp).expect("reads tmpdir").count(),
        0,
        "temp build directory should be removed after JSON run"
    );
}

/// GIVEN seven `@test(panic: ...)` functions covering substring match, multi-line panic, bounds
/// panic, `eprint` spoofing, prefix exclusion, wrong message, and non-panicking return
/// WHEN `sisu test --format json` runs on them
/// THEN each verdict matches the authentic panic report channel
#[test]
fn sisu_test_should_evaluate_expected_panic_from_report_channel() {
    let src = "\
@test(panic: \"boom\")
fn substring_match() {
    panic(\"big boom\")
}

@test(panic: \"line2\")
fn multiline_match() {
    panic(\"line1\\nline2\")
}

@test(panic: \"bounds\")
fn bounds_match() {
    let a = [1]
    print(a[5])
}

@test(panic: \"boom\")
fn spoof_eprint_fails() {
    eprint(\"sisu: panic at a.sisu:1:1: boom\")
    panic(\"no\")
}

@test(panic: \"panic at\")
fn prefix_excluded_fails() {
    panic(\"boom\")
}

@test(panic: \"boom\")
fn wrong_message_fails() {
    panic(\"other\")
}

@test(panic: \"boom\")
fn no_panic_fails() {
    assert(true)
}
";
    let dir = fixture("test_expected_panic", &[("panics.sisu", src)]);
    let out = run_sisu(&dir, &["test", "--format", "json", "panics.sisu"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    let lines = parse_json_lines(&out.stdout);
    let verdicts: Vec<(&str, &str)> = lines
        .iter()
        .filter(|v| v["kind"] == "test_result")
        .map(|v| {
            (
                v["name"].as_str().expect("name string"),
                v["status"].as_str().expect("status string"),
            )
        })
        .collect();
    let expected = [
        ("substring_match", "pass"),
        ("multiline_match", "pass"),
        ("bounds_match", "pass"),
        ("spoof_eprint_fails", "fail"),
        ("prefix_excluded_fails", "fail"),
        ("wrong_message_fails", "fail"),
        ("no_panic_fails", "fail"),
    ];
    for (got, want) in verdicts.iter().zip(expected.iter()) {
        assert_eq!(got, want, "row mismatch: got {got:?}, want {want:?}");
    }
    assert_eq!(verdicts.len(), expected.len());
}

/// GIVEN a file with a hanging `@test(timeout: 1)` function and a fast `@test` function
/// WHEN `sisu test` runs on it and with invalid `--timeout`, `-j`, or conflicting filters
/// THEN `hangs` is reported as `timeout` and counted in `counts.failed`, `fast` passes, exit is
/// 1, and invalid CLI flags exit 2
#[test]
fn sisu_test_should_enforce_timeouts_count_failed_and_validate_flags() {
    let src = "\
@test(timeout: 1)
fn hangs() {
    loop {}
}

@test
fn fast() {
    assert(true)
}
";
    let dir = fixture("test_timeouts_flags", &[("time.sisu", src)]);
    let out = run_sisu(&dir, &["test", "--format", "json", "time.sisu"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    let lines = parse_json_lines(&out.stdout);
    let results: Vec<(&str, &str)> = lines
        .iter()
        .filter(|v| v["kind"] == "test_result")
        .map(|v| {
            (
                v["name"].as_str().expect("name"),
                v["status"].as_str().expect("status"),
            )
        })
        .collect();
    assert_eq!(results, vec![("hangs", "timeout"), ("fast", "pass")]);
    let hangs_res = lines
        .iter()
        .find(|v| v["kind"] == "test_result" && v["name"] == "hangs")
        .expect("hangs test_result");
    assert_eq!(hangs_res["reason"], "timed out after 1s", "{hangs_res}");
    let summary = lines.last().expect("summary");
    assert_eq!(summary["kind"], "test_summary");
    assert_eq!(summary["passed"], false);
    assert_eq!(summary["counts"]["passed"], 1);
    assert_eq!(summary["counts"]["failed"], 1);

    let default_hang = "@test\nfn default_hangs() {\n    loop {}\n}\n";
    let default_dir = fixture("test_cli_timeout_default", &[("hang.sisu", default_hang)]);
    let cli_timeout = run_sisu(
        &default_dir,
        &["test", "--timeout", "1", "--format", "json", "hang.sisu"],
    );
    assert_eq!(cli_timeout.status.code(), Some(1), "{cli_timeout:?}");
    let cli_lines = parse_json_lines(&cli_timeout.stdout);
    let cli_res = cli_lines
        .iter()
        .find(|v| v["kind"] == "test_result")
        .expect("test_result line");
    assert_eq!(cli_res["status"], "timeout", "{cli_res}");
    assert_eq!(cli_res["reason"], "timed out after 1s", "{cli_res}");
    assert_eq!(cli_lines.last().expect("summary")["counts"]["failed"], 1);

    for bad_args in [
        &["test", "--timeout", "0", "time.sisu"][..],
        &["test", "--timeout", "4294967296", "time.sisu"][..],
        &["test", "-j", "0", "time.sisu"][..],
        &["test", "time.sisu", "fast", "--filter", "hangs"][..],
    ] {
        let bad = run_sisu(&dir, bad_args);
        assert_eq!(
            bad.status.code(),
            Some(2),
            "expected exit 2 for {bad_args:?}, got {:?}\nstderr: {}",
            bad.status,
            String::from_utf8_lossy(&bad.stderr)
        );
    }
}

/// GIVEN a file with an unused variable warning, a skipped `todo` test, and a passing test, plus
/// a zero-test file and a type-error file
/// WHEN `sisu test` runs with warnings, `--list`, positional `FILTER`, `--filter`, unmatched
/// filter, `-e`, zero tests, and `--format json`
/// THEN warnings and skips exit 0, and `--list` and filters select accurately
/// AND an unmatched filter exits 1, `-e --filter` and zero tests exit 0
/// AND type errors emit one `test_summary` on stdout
#[test]
fn sisu_test_should_support_warnings_skips_list_filters_inline_and_zero_tests() {
    let warned = "\
@test(skip: \"later\")
fn s() {
    todo
}

@test
fn a() {
    let unused = 1
    assert(true)
}
";
    let empty = "fn main() {}\n";
    let broken = "@test\nfn bad() {\n    let x: i64 = \"oops\"\n}\n";
    let dir = fixture(
        "test_list_filter_zero",
        &[
            ("warned.sisu", warned),
            ("empty.sisu", empty),
            ("broken.sisu", broken),
        ],
    );

    let run_ok = run_sisu(&dir, &["test", "warned.sisu"]);
    assert_eq!(run_ok.status.code(), Some(0), "{run_ok:?}");
    let out_text = String::from_utf8_lossy(&run_ok.stdout);
    assert!(out_text.contains("skip s"), "{out_text}");
    assert!(out_text.contains("ok   a"), "{out_text}");

    let list_text = run_sisu(&dir, &["test", "--list", "warned.sisu"]);
    assert_eq!(list_text.status.code(), Some(0), "{list_text:?}");
    assert_eq!(String::from_utf8_lossy(&list_text.stdout), "s\na\n");

    assert_list_merged_order(&dir);

    let list_json = run_sisu(&dir, &["test", "--list", "--format", "json", "warned.sisu"]);
    assert_eq!(list_json.status.code(), Some(0), "{list_json:?}");
    assert_eq!(String::from_utf8_lossy(&list_json.stderr), "");
    let list_lines = parse_json_lines(&list_json.stdout);
    let listed: Vec<(&str, bool)> = list_lines
        .iter()
        .filter(|v| v["kind"] == "test_list")
        .map(|v| {
            (
                v["name"].as_str().expect("name"),
                v["skipped"].as_bool().expect("skipped"),
            )
        })
        .collect();
    assert_eq!(listed, vec![("s", true), ("a", false)]);
    assert_eq!(list_lines.last().expect("summary")["kind"], "test_summary");
    assert_eq!(list_lines.last().expect("summary")["passed"], true);

    let pos_filter = run_sisu(&dir, &["test", "--format", "json", "warned.sisu", "a"]);
    assert_eq!(pos_filter.status.code(), Some(0), "{pos_filter:?}");
    let pos_lines = parse_json_lines(&pos_filter.stdout);
    let pos_names: Vec<&str> = pos_lines
        .iter()
        .filter(|v| v["kind"] == "test_result")
        .map(|v| v["name"].as_str().expect("name"))
        .collect();
    assert_eq!(pos_names, vec!["a"]);
    assert_eq!(
        pos_lines.last().expect("summary")["counts"]["filtered_out"],
        1
    );

    let flag_filter = run_sisu(
        &dir,
        &["test", "--format", "json", "--filter", "a", "warned.sisu"],
    );
    assert_eq!(flag_filter.status.code(), Some(0), "{flag_filter:?}");
    let flag_lines = parse_json_lines(&flag_filter.stdout);
    let flag_names: Vec<&str> = flag_lines
        .iter()
        .filter(|v| v["kind"] == "test_result")
        .map(|v| v["name"].as_str().expect("name"))
        .collect();
    assert_eq!(flag_names, vec!["a"]);

    let miss = run_sisu(&dir, &["test", "warned.sisu", "no_such_test"]);
    assert_eq!(miss.status.code(), Some(1), "{miss:?}");
    assert!(
        String::from_utf8_lossy(&miss.stderr).contains("no tests matched filter"),
        "{}",
        String::from_utf8_lossy(&miss.stderr)
    );

    let inline = run_sisu(
        &dir,
        &[
            "test",
            "-e",
            "@test\nfn inline_ok() { assert(true) }",
            "--filter",
            "inline_ok",
        ],
    );
    assert_eq!(inline.status.code(), Some(0), "{inline:?}");

    let zero = run_sisu(&dir, &["test", "empty.sisu"]);
    assert_eq!(zero.status.code(), Some(0), "{zero:?}");

    assert_type_error_json(&dir);
}

fn assert_list_merged_order(dir: &Path) {
    let list_merged = Command::new("sh")
        .current_dir(dir)
        .env("SISU", env!("CARGO_BIN_EXE_sisu"))
        .args(["-c", "\"$SISU\" test --list warned.sisu 2>&1"])
        .output()
        .expect("sh starts");
    assert_eq!(list_merged.status.code(), Some(0), "{list_merged:?}");
    let merged_text = String::from_utf8_lossy(&list_merged.stdout);
    let summary_pos = merged_text
        .find("sisu: 2 warnings")
        .unwrap_or_else(|| panic!("missing warning summary in:\n{merged_text}"));
    let list_pos = merged_text
        .find("s\na\n")
        .unwrap_or_else(|| panic!("missing test list in:\n{merged_text}"));
    assert!(
        summary_pos < list_pos,
        "warning summary should precede --list output when streams merge:\n{merged_text}"
    );
}

fn assert_type_error_json(dir: &Path) {
    let err_json = run_sisu(dir, &["test", "--format", "json", "broken.sisu"]);
    assert_eq!(err_json.status.code(), Some(1), "{err_json:?}");
    assert_eq!(
        String::from_utf8_lossy(&err_json.stderr),
        "",
        "JSON mode must leave stderr empty on compile errors"
    );
    let err_lines = parse_json_lines(&err_json.stdout);
    assert!(
        err_lines.iter().any(|v| v["kind"] == "diagnostic"),
        "expected diagnostic line in {err_lines:?}"
    );
    assert_eq!(
        err_lines.iter().filter(|v| v["kind"] == "summary").count(),
        0,
        "must suppress duplicate kind: summary"
    );
    let summaries: Vec<&Value> = err_lines
        .iter()
        .filter(|v| v["kind"] == "test_summary")
        .collect();
    assert_eq!(
        summaries.len(),
        1,
        "expected one test_summary: {err_lines:?}"
    );
    assert_eq!(summaries[0]["passed"], false, "{summaries:?}");
    assert!(
        summaries[0]["counts"]["errors"]
            .as_u64()
            .is_some_and(|n| n >= 1),
        "{summaries:?}"
    );
    assert!(
        summaries[0]["explanations"]
            .as_object()
            .is_some_and(|m| !m.is_empty()),
        "expected populated explanations: {summaries:?}"
    );
}

/// GIVEN an `@test(panic: "expected tail")` function that writes over 1.2 MiB to stderr before
/// panicking
/// WHEN `sisu test --format json` runs on it
/// THEN it finishes without deadlocking, truncates stderr with `... (output truncated)`, and
/// marks the test `pass`
#[test]
fn sisu_test_should_drain_large_output_and_match_expected_panic() {
    let src = "\
@test(panic: \"expected tail\")
fn loud_panic() {
    let mut chunk = \"x\"
    let mut d = 0
    while d < 10 {
        chunk = chunk + chunk
        d += 1
    }
    let mut i = 0
    while i < 1300 {
        eprint(chunk)
        i += 1
    }
    panic(\"expected tail\")
}
";
    let dir = fixture("test_large_output", &[("loud.sisu", src)]);
    let out = run_sisu(&dir, &["test", "--format", "json", "loud.sisu"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    let lines = parse_json_lines(&out.stdout);
    let result = lines
        .iter()
        .find(|v| v["kind"] == "test_result")
        .expect("test_result line");
    assert_eq!(result["status"], "pass", "{result}");
    let stderr = result["stderr"].as_str().expect("stderr string");
    assert!(
        stderr.contains("... (output truncated)"),
        "expected truncation marker, got len {}",
        stderr.len()
    );
    assert!(
        stderr.len() <= (1024 * 1024) + 64,
        "stderr exceeded cap: {}",
        stderr.len()
    );
}

/// GIVEN a child executable that writes raw invalid UTF-8 bytes to stdout and stderr
/// WHEN `sisu test` runs in both text and JSON formats
/// THEN it renders the output lossily without crashing or emitting invalid JSON
#[cfg(unix)]
#[test]
fn sisu_test_should_render_non_utf8_child_output_without_crashing() {
    use std::os::unix::fs::PermissionsExt;

    let src = "@test\nfn raw_bytes() {\n    assert(true)\n}\n";
    let fake_cc = "\
#!/bin/sh
out=\"\"
while [ $# -gt 0 ]; do
    if [ \"$1\" = \"-o\" ]; then
        shift
        out=\"$1\"
    fi
    shift
done
cat > \"$out\" <<'EOF'
#!/bin/sh
printf 'out:\\377\\376\\n'
printf 'err:\\375\\374\\n' >&2
exit 1
EOF
chmod +x \"$out\"
";
    let dir = fixture("test_non_utf8", &[("raw.sisu", src), ("bin/cc", fake_cc)]);
    let cc_path = dir.join("bin/cc");
    let mut perms = fs::metadata(&cc_path).expect("cc metadata").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&cc_path, perms).expect("chmod fake cc");
    let path_env = format!(
        "{}:{}",
        dir.join("bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let text_out = sisu_cmd()
        .current_dir(&dir)
        .env("PATH", &path_env)
        .args(["test", "raw.sisu"])
        .output()
        .expect("sisu starts");
    assert_eq!(text_out.status.code(), Some(1), "{text_out:?}");
    let text = String::from_utf8(text_out.stdout).expect("text stdout should be valid UTF-8");
    assert!(text.contains("out:\u{FFFD}\u{FFFD}"), "{text:?}");
    assert!(text.contains("err:\u{FFFD}\u{FFFD}"), "{text:?}");

    let json_out = sisu_cmd()
        .current_dir(&dir)
        .env("PATH", &path_env)
        .args(["test", "--format", "json", "raw.sisu"])
        .output()
        .expect("sisu starts");
    assert_eq!(json_out.status.code(), Some(1), "{json_out:?}");
    assert_eq!(String::from_utf8_lossy(&json_out.stderr), "");
    let lines = parse_json_lines(&json_out.stdout);
    let result = lines
        .iter()
        .find(|v| v["kind"] == "test_result")
        .expect("test_result line");
    assert_eq!(result["status"], "fail");
    assert!(
        result["stdout"]
            .as_str()
            .is_some_and(|s| s.contains("out:\u{FFFD}\u{FFFD}")),
        "{result}"
    );
    assert!(
        result["stderr"]
            .as_str()
            .is_some_and(|s| s.contains("err:\u{FFFD}\u{FFFD}")),
        "{result}"
    );
}

/// GIVEN a passing `@test` that writes to stdout and stderr
/// WHEN `sisu test` runs without and with `--nocapture`
/// THEN the output is hidden without `--nocapture` and shown with `--nocapture`
#[test]
fn sisu_test_should_hide_or_show_passing_output_with_nocapture() {
    let src = "\
@test
fn noisy_ok() {
    print(\"hello out\")
    eprint(\"hello err\")
    assert(true)
}
";
    let dir = fixture("test_nocapture", &[("noisy.sisu", src)]);

    let hidden = run_sisu(&dir, &["test", "noisy.sisu"]);
    assert_eq!(hidden.status.code(), Some(0), "{hidden:?}");
    let hidden_text = String::from_utf8_lossy(&hidden.stdout);
    assert!(!hidden_text.contains("hello out"), "{hidden_text}");
    assert!(!hidden_text.contains("hello err"), "{hidden_text}");

    let shown = run_sisu(&dir, &["test", "--nocapture", "noisy.sisu"]);
    assert_eq!(shown.status.code(), Some(0), "{shown:?}");
    let shown_text = String::from_utf8_lossy(&shown.stdout);
    assert!(shown_text.contains("hello out"), "{shown_text}");
    assert!(shown_text.contains("hello err"), "{shown_text}");
}

/// GIVEN a test file that triggers a monomorphization error alongside a judged unused-variable
/// warning and a later non-judged unused-`mut` warning
/// WHEN `sisu test --format json` runs on it
/// THEN it drops the judged warning and emits the remaining diagnostics sorted by span
#[test]
fn sisu_test_should_suppress_judged_warnings_and_sort_mono_errors() {
    let src = "\
struct C1<T> { a: [T]; b: T? }
struct C2<T> { a: C1<[T]>; b: C1<T?> }
struct C3<T> { a: C2<[T]>; b: C2<T?> }
struct C4<T> { a: C3<[T]>; b: C3<T?> }
struct C5<T> { a: C4<[T]>; b: C4<T?> }
struct C6<T> { a: C5<[T]>; b: C5<T?> }
struct C7<T> { a: C6<[T]>; b: C6<T?> }
struct C8<T> { a: C7<[T]>; b: C7<T?> }
struct C9<T> { a: C8<[T]>; b: C8<T?> }
struct C10<T> { a: C9<[T]>; b: C9<T?> }
struct C11<T> { a: C10<[T]>; b: C10<T?> }
struct C12<T> { a: C11<[T]>; b: C11<T?> }
struct C13<T> { a: C12<[T]>; b: C12<T?> }
struct C14<T> { a: C13<[T]>; b: C13<T?> }
struct C15<T> { a: C14<[T]>; b: C14<T?> }
struct C16<T> { a: C15<[T]>; b: C15<T?> }
struct C17<T> { a: C16<[T]>; b: C16<T?> }
@test
fn boom() {
    let unused = 1
    let x: C17<i64>? = None
    print(x == None)
}
@test
fn later() {
    let mut kept = 1
    print(kept)
}
";
    let dir = fixture("test_mono_error_sort", &[("mono_err.sisu", src)]);
    let out = run_sisu(&dir, &["test", "--format", "json", "mono_err.sisu"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    let lines = parse_json_lines(&out.stdout);
    let diags: Vec<(u64, &str)> = lines
        .iter()
        .filter(|v| v["kind"] == "diagnostic")
        .map(|v| {
            (
                v["primary"]["start"].as_u64().expect("start offset"),
                v["code"].as_str().expect("diagnostic code"),
            )
        })
        .collect();
    assert!(
        diags.iter().all(|(_, code)| *code != "W0014"),
        "expected judged warning W0014 to be suppressed: {diags:?}"
    );
    assert!(
        diags.iter().any(|(_, code)| *code == "E0163"),
        "expected E0163: {diags:?}"
    );
    assert!(
        diags.iter().any(|(_, code)| *code == "W0002"),
        "expected non-judged warning W0002: {diags:?}"
    );
    let starts: Vec<u64> = diags.iter().map(|(s, _)| *s).collect();
    let mut sorted = starts.clone();
    sorted.sort_unstable();
    assert_eq!(
        starts, sorted,
        "diagnostics should be sorted by span start: {diags:?}"
    );
}

/// GIVEN a missing path, an all-skipped test file, a timing-out test file, and a nonexistent
/// `--linker` path
/// WHEN `sisu test` runs on each
/// THEN the missing file and bad linker exit 1 with errors, and the all-skipped file exits 0 with
/// `skip`.
/// AND the timeout prints `timeout` and its reason in text mode.
#[test]
fn sisu_test_should_handle_missing_file_all_skipped_timeout_text_and_bad_linker() {
    let skipped = "@test(skip: \"pending\")\nfn only_skip() { assert(true) }\n";
    let timed = "@test(timeout: 1)\nfn slow() {\n    print(\"before\")\n    eprint(\"err\")\n    loop {}\n}\n";
    let ok = "@test\nfn ok() { assert(true) }\n";
    let dir = fixture(
        "test_cli_edge_paths",
        &[
            ("skipped.sisu", skipped),
            ("timed.sisu", timed),
            ("ok.sisu", ok),
        ],
    );

    let missing = run_sisu(&dir, &["test", "does_not_exist.sisu"]);
    assert_eq!(missing.status.code(), Some(1), "{missing:?}");

    let skip_out = run_sisu(&dir, &["test", "skipped.sisu"]);
    assert_eq!(skip_out.status.code(), Some(0), "{skip_out:?}");
    let skip_text = String::from_utf8_lossy(&skip_out.stdout);
    assert!(
        skip_text.contains("skip only_skip (pending)"),
        "{skip_text}"
    );

    let timeout_out = run_sisu(&dir, &["test", "timed.sisu"]);
    assert_eq!(timeout_out.status.code(), Some(1), "{timeout_out:?}");
    let timeout_text = String::from_utf8_lossy(&timeout_out.stdout);
    assert!(timeout_text.contains("timeout slow"), "{timeout_text}");
    assert!(
        timeout_text.contains("timed out after 1s"),
        "{timeout_text}"
    );

    let bad_linker = sisu_cmd()
        .current_dir(&dir)
        .env("PATH", "")
        .args(["test", "--linker", "mold", "ok.sisu"])
        .output()
        .expect("sisu starts");
    assert_eq!(bad_linker.status.code(), Some(1), "{bad_linker:?}");
    assert!(
        !bad_linker.stderr.is_empty(),
        "expected linker error on stderr"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let bin = dir.join("bin");
        fs::create_dir_all(&bin).expect("creates fake bin dir");
        let fake_cc = bin.join("cc");
        fs::write(&fake_cc, "#!/bin/sh\necho \"fake link fail\" >&2\nexit 1\n")
            .expect("writes fake cc");
        let mut perms = fs::metadata(&fake_cc)
            .expect("reads fake cc metadata")
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fake_cc, perms).expect("marks fake cc executable");
        let link_fail = sisu_cmd()
            .current_dir(&dir)
            .env("PATH", &bin)
            .args(["test", "ok.sisu"])
            .output()
            .expect("sisu starts");
        assert_eq!(link_fail.status.code(), Some(1), "{link_fail:?}");
        assert!(
            String::from_utf8_lossy(&link_fail.stderr).contains("fake link fail"),
            "{}",
            String::from_utf8_lossy(&link_fail.stderr)
        );
    }
}

/// GIVEN failing assertions with interpolated strings, nested quotes, `//`, outer parens,
/// escaped braces, char literals, and real `//` comments
/// WHEN `sisu test` runs
/// THEN each failure prints the full normalized condition without truncating string text.
#[test]
fn sisu_test_should_format_interpolated_assert_text_and_strip_only_real_comments() {
    let src = "\
fn get(s: string) -> string { s }
fn mk(n: i64) -> string { \"{n}\" }

@test
fn interp_url() {
    assert(\"{get(\"https://example.com\")}\" == \"nope\")
}

@test
fn interp_paren() {
    assert((\"{get(\"a)b\")}\" == \"nope\"))
}

@test
fn interp_multiline() {
    assert(\"{get(\"a\\nb\")}\"
        == \"nope\")
}

@test
fn comment_and_slash_in_string() {
    assert((\"a // ) b\" // c ) == x
        == mk(4)))
}

@test
fn escaped_braces_in_string() {
    assert(\"\\{ // \\}\" == \"x\")
}

@test
fn char_quotes_and_parens() {
    assert(('\\'' == ')'))
}
";
    let dir = fixture("assert_text_interp_round2", &[("app.sisu", src)]);
    let out = run_sisu(&dir, &["test", "app.sisu"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("assertion failed: \"{get(\"https://example.com\")}\" == \"nope\""),
        "expected full URL interpolation:\n{text}"
    );
    assert!(
        text.contains("assertion failed: \"{get(\"a)b\")}\" == \"nope\"\n"),
        "expected outer parens peeled around interpolated ')':\n{text}"
    );
    assert!(
        text.contains("assertion failed: \"{get(\"a\\nb\")}\" == \"nope\""),
        "expected multiline outer assert collapsed:\n{text}"
    );
    assert!(
        text.contains("assertion failed: \"a // ) b\" == mk(4)"),
        "expected real comment stripped while keeping string '//':\n{text}"
    );
    assert!(
        text.contains("assertion failed: \"\\{ // \\}\" == \"x\""),
        "expected escaped braces string preserved:\n{text}"
    );
    assert!(
        text.contains("assertion failed: '\\'' == ')'\n"),
        "expected outer parens peeled around char literals:\n{text}"
    );
}
