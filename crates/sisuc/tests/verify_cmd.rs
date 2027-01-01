//! End-to-end tests for the `sisu verify` command and unified JSON Lines output.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::Value;

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

/// Creates an exclusive temporary directory and removes it on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("verify_cmd")
            .join(format!("{name}-{}-{id}", std::process::id()));
        drop(fs::remove_dir_all(&dir));
        fs::create_dir_all(&dir).expect("creates temp fixture directory");
        for (rel, content) in files {
            let path = dir.join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("creates fixture parent directory");
            }
            fs::write(path, content).expect("writes fixture file");
        }
        TempDir(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

fn sisu_cmd() -> Command {
    let sisu = Path::new(env!("CARGO_BIN_EXE_sisu"));
    assert!(
        ["libsisu_runtime_mimalloc.a", "libsisu_runtime_system.a"]
            .iter()
            .all(|archive| sisu.with_file_name(archive).exists()),
        "runtime archives are missing: run with `cargo nextest run` or `cargo build --workspace`"
    );
    Command::new(sisu)
}

fn run_sisu(dir: &Path, args: &[&str]) -> Output {
    sisu_cmd()
        .current_dir(dir)
        .args(args)
        .output()
        .expect("sisu starts")
}

fn run_sisu_env(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut cmd = sisu_cmd();
    cmd.current_dir(dir).args(args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.output().expect("sisu starts")
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("git starts");
    assert!(
        out.status.success(),
        "git {args:?} failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn init_git_repo(dir: &Path) {
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Sisu Test"]);
    git(dir, &["config", "user.email", "test@sisu.local"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
}

fn commit_file(dir: &Path, file: &str, content: &str, msg: &str) {
    fs::write(dir.join(file), content).expect("writes tracked file");
    git(dir, &["add", file]);
    git(dir, &["commit", "-m", msg]);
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

fn misses(lines: &[Value]) -> Vec<(String, usize, usize)> {
    lines
        .iter()
        .filter(|v| v["kind"] == "coverage_miss")
        .map(|v| {
            (
                v["coverage_kind"]
                    .as_str()
                    .expect("coverage_kind string")
                    .to_owned(),
                usize::try_from(v["line"].as_u64().expect("line u64")).expect("line fits"),
                usize::try_from(v["column"].as_u64().expect("column u64")).expect("column fits"),
            )
        })
        .collect()
}

/// GIVEN a file with one passing `@test` and one failing `@test`, and a second file with a type
/// error
/// WHEN `sisu test --format json`, `sisu test --list --format json`, and `sisu verify --format
/// json` run on them
/// THEN every line on stdout is valid JSON with `"version":1` and stderr is empty
/// AND `sisu test` emits `"assertions":null` in `test_result`, while `sisu verify` emits integer
/// counts for completed tests
/// AND the type-error file emits `diagnostic` lines and ends with a single `test_summary` or
/// `verify_summary` with `"passed":false` and populated `explanations` (no duplicate
/// `kind:"summary"`)
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "checks list, test, verify, and type-error JSON streams end to end"
)]
fn test_and_verify_json_should_emit_unified_stdout_with_explanations() {
    let suite = "\
@test
fn ok_one() {
    assert(1 == 1)
}

@test
fn bad_one() {
    assert(1 == 2)
}
";
    let bad = "fn main() {\n    let x: i64 = \"oops\"\n}\n";
    let dir = TempDir::new("json_unified", &[("suite.sisu", suite), ("bad.sisu", bad)]);

    let list_out = run_sisu(
        dir.path(),
        &["test", "--list", "--format", "json", "suite.sisu"],
    );
    assert_eq!(list_out.status.code(), Some(0), "{list_out:?}");
    assert_eq!(String::from_utf8_lossy(&list_out.stderr), "");
    let list_lines = parse_json_lines(&list_out.stdout);
    assert_eq!(
        list_lines
            .iter()
            .filter(|v| v["kind"] == "test_list")
            .count(),
        2
    );
    assert_eq!(
        list_lines.last().expect("terminal line")["kind"],
        "test_summary"
    );
    assert_eq!(list_lines.last().expect("terminal line")["passed"], true);
    assert!(!list_lines.iter().any(|v| v["kind"] == "summary"));

    let test_out = run_sisu(dir.path(), &["test", "--format", "json", "suite.sisu"]);
    assert_eq!(test_out.status.code(), Some(1), "{test_out:?}");
    assert_eq!(String::from_utf8_lossy(&test_out.stderr), "");
    let test_lines = parse_json_lines(&test_out.stdout);
    let test_results: Vec<&Value> = test_lines
        .iter()
        .filter(|v| v["kind"] == "test_result")
        .collect();
    assert_eq!(test_results.len(), 2);
    for r in test_results {
        assert!(r["assertions"].is_null(), "expected null assertions: {r}");
    }
    assert_eq!(
        test_lines.last().expect("terminal line")["kind"],
        "test_summary"
    );
    assert!(!test_lines.iter().any(|v| v["kind"] == "summary"));

    let verify_out = run_sisu(dir.path(), &["verify", "--format", "json", "suite.sisu"]);
    assert_eq!(verify_out.status.code(), Some(1), "{verify_out:?}");
    assert_eq!(String::from_utf8_lossy(&verify_out.stderr), "");
    let verify_lines = parse_json_lines(&verify_out.stdout);
    let verify_results: Vec<&Value> = verify_lines
        .iter()
        .filter(|v| v["kind"] == "test_result")
        .collect();
    assert_eq!(verify_results.len(), 2);
    assert_eq!(verify_results[0]["assertions"], 1);
    assert_eq!(verify_results[1]["assertions"], 1);
    let vs = verify_lines.last().expect("terminal line");
    assert_eq!(vs["kind"], "verify_summary");
    assert_eq!(vs["passed"], false);
    assert_eq!(vs["gates"]["tests"], "fail");
    assert_eq!(vs["gates"]["assertions"], "pass");
    assert!(!verify_lines.iter().any(|v| v["kind"] == "summary"));

    for (cmd, expected_summary) in [
        (
            &["test", "--format", "json", "bad.sisu"][..],
            "test_summary",
        ),
        (
            &["verify", "--format", "json", "bad.sisu"][..],
            "verify_summary",
        ),
    ] {
        let out = run_sisu(dir.path(), cmd);
        assert_eq!(out.status.code(), Some(1), "{cmd:?}: {out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stderr), "", "{cmd:?}");
        let lines = parse_json_lines(&out.stdout);
        assert!(lines.iter().any(|v| v["kind"] == "diagnostic"), "{lines:?}");
        assert!(!lines.iter().any(|v| v["kind"] == "summary"), "{lines:?}");
        let summaries: Vec<&Value> = lines
            .iter()
            .filter(|v| v["kind"] == expected_summary)
            .collect();
        assert_eq!(summaries.len(), 1, "{lines:?}");
        assert_eq!(summaries[0]["passed"], false);
        assert!(
            summaries[0]["explanations"]["E0032"].is_string(),
            "missing E0032 explanation: {}",
            summaries[0]
        );
        if expected_summary == "verify_summary" {
            assert_eq!(summaries[0]["gates"]["check"], "fail");
            assert_eq!(summaries[0]["gates"]["tests_present"], "skipped");
            assert_eq!(summaries[0]["gates"]["no_skipped"], "skipped");
            assert_eq!(summaries[0]["gates"]["tests"], "skipped");
            assert_eq!(summaries[0]["gates"]["assertions"], "skipped");
            assert_eq!(summaries[0]["gates"]["coverage"], "skipped");
            assert!(summaries[0]["config"]["coverage_scope"].is_null());
            assert!(summaries[0]["config"]["since"].is_null());
            assert!(summaries[0]["counts"]["coverage_pct"].is_null());
        }
    }
}

/// GIVEN files that violate each anti-cheat gate rule
/// WHEN `sisu verify --format json` runs on each
/// THEN it exits 1, sets the violated gate to `"fail"`, and sets the companion gate to its
/// expected state without contradicting `tests` and `assertions`
#[test]
fn verify_should_enforce_anti_cheat_gates_cleanly() {
    let rows: [(&str, &str, &str, &str, &str); 6] = [
        (
            "warn",
            "fn f() -> i64 { let x = 1; 2 }\n@test\nfn t() { assert(f() == 2) }\n",
            "check",
            "tests",
            "pass",
        ),
        (
            "todo",
            "fn _f() -> i64 { todo }\n@test\nfn t() { assert(true) }\n",
            "check",
            "tests",
            "pass",
        ),
        (
            "no_tests",
            "fn f() -> i64 { 1 }\n",
            "tests_present",
            "tests",
            "skipped",
        ),
        (
            "all_skipped",
            "@test(skip: \"later\")\nfn t() { assert(true) }\n",
            "no_skipped",
            "tests",
            "skipped",
        ),
        (
            "no_assert",
            "@test\nfn t() { let x = 1 + 1; print(x) }\n",
            "assertions",
            "tests",
            "pass",
        ),
        (
            "dead_assert",
            "@test\nfn t() { if false { assert(true) } }\n",
            "assertions",
            "tests",
            "pass",
        ),
    ];

    for (name, src, gate, other_gate, other_state) in rows {
        let dir = TempDir::new(name, &[("case.sisu", src)]);
        let out = run_sisu(
            dir.path(),
            &["verify", "--no-asan", "--format", "json", "case.sisu"],
        );
        assert_eq!(out.status.code(), Some(1), "{name}: {out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stderr), "", "{name}");
        let lines = parse_json_lines(&out.stdout);
        let summary = lines.last().expect("terminal summary");
        assert_eq!(summary["kind"], "verify_summary", "{name}");
        assert_eq!(summary["passed"], false, "{name}");
        assert_eq!(summary["gates"][gate], "fail", "{name}: {summary}");
        assert_eq!(
            summary["gates"][other_gate], other_state,
            "{name}: {summary}"
        );
    }

    // Text mode must include the `tests-present` line and all 6 gates.
    let dir = TempDir::new("text_gates", &[("zero.sisu", "fn f() -> i64 { 1 }\n")]);
    let text_out = run_sisu(dir.path(), &["verify", "--no-asan", "zero.sisu"]);
    assert_eq!(text_out.status.code(), Some(1), "{text_out:?}");
    let stdout = String::from_utf8_lossy(&text_out.stdout);
    for needle in [
        "check",
        "tests-present",
        "no-skipped",
        "tests",
        "assertions",
        "coverage",
    ] {
        assert!(stdout.contains(needle), "missing `{needle}` in:\n{stdout}");
    }
}

/// GIVEN a file whose test asserts only inside a helper function and a second file with only a
/// passing `@test(panic: ...)` function
/// WHEN `sisu verify` runs on each
/// THEN the `assertions` gate is `"pass"` and `sisu verify` exits 0 on both
#[test]
fn verify_should_credit_helper_assertions_and_accept_panic_only_suites() {
    let helper_src = "\
fn check_eq(a: i64, b: i64) {
    assert(a == b)
}

@test
fn t() {
    check_eq(2, 2)
}
";
    let panic_src = "\
@test(panic: \"boom\")
fn p() {
    panic(\"boom\")
}
";
    let dir = TempDir::new(
        "helper_and_panic_only",
        &[("helper.sisu", helper_src), ("panic_only.sisu", panic_src)],
    );
    for file in ["helper.sisu", "panic_only.sisu"] {
        let out = run_sisu(
            dir.path(),
            &["verify", "--no-asan", "--format", "json", file],
        );
        assert_eq!(out.status.code(), Some(0), "{file}: {out:?}");
        let lines = parse_json_lines(&out.stdout);
        let summary = lines.last().expect("terminal summary");
        assert_eq!(summary["gates"]["assertions"], "pass", "{file}: {summary}");
        assert_eq!(summary["passed"], true, "{file}: {summary}");
    }
}

/// GIVEN a git repo where `withdraw` is on changed lines with a user `panic("overdraw")` arm and
/// an `assert` containing `&&` and `??`
/// WHEN `sisu verify` runs with only the non-panicking test
/// THEN `coverage` fails reporting only the uncovered `if_then` branch and zero misses inside
/// `assert`
/// AND `sisu verify --min-coverage 50` exits 0 while recording `"min_coverage":50.0`
/// AND adding an expected-panic test makes `sisu verify` pass at 100%
#[test]
fn verify_should_require_panic_arms_exclude_assert_subtrees_and_support_min_coverage() {
    let base = "\
fn withdraw(b: i64, a: i64, opt_msg: string?) -> i64 {
    assert(b >= 0 && a >= 0, opt_msg ?? \"bad\")
    if a > b {
        panic(\"overdraw\")
    }
    b - a
}

@test
fn ok() {
    assert(withdraw(10, 3, None) == 7)
}
";
    let initial = "fn withdraw(b: i64, a: i64, opt_msg: string?) -> i64 { b - a }\n@test\nfn ok() { assert(withdraw(10, 3, None) == 7) }\n";
    let dir = TempDir::new("panic_arm_assert_skip", &[]);
    init_git_repo(dir.path());
    commit_file(dir.path(), "bank.sisu", initial, "init");
    fs::write(dir.path().join("bank.sisu"), base).expect("writes dirty bank.sisu");

    let out = run_sisu(
        dir.path(),
        &["verify", "--no-asan", "--format", "json", "bank.sisu"],
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let lines = parse_json_lines(&out.stdout);
    let missed = misses(&lines);
    assert_eq!(missed.len(), 1, "expected only one miss: {lines:?}");
    assert_eq!(missed[0].0, "if_then", "{lines:?}");
    assert_eq!(missed[0].1, 3, "{lines:?}");
    let summary = lines.last().expect("terminal summary");
    assert_eq!(summary["gates"]["coverage"], "fail");

    let relaxed = run_sisu(
        dir.path(),
        &[
            "verify",
            "--no-asan",
            "--min-coverage",
            "50",
            "--format",
            "json",
            "bank.sisu",
        ],
    );
    assert_eq!(relaxed.status.code(), Some(0), "{relaxed:?}");
    let relaxed_lines = parse_json_lines(&relaxed.stdout);
    let relaxed_summary = relaxed_lines.last().expect("terminal summary");
    assert_eq!(relaxed_summary["config"]["min_coverage"], 50.0);
    assert_eq!(relaxed_summary["passed"], true);

    let full = format!(
        "{base}\n@test(panic: \"overdraw\")\nfn bad() {{\n    let _ = withdraw(5, 9, None)\n}}\n"
    );
    fs::write(dir.path().join("bank.sisu"), full).expect("writes full bank.sisu");
    let full_out = run_sisu(
        dir.path(),
        &["verify", "--no-asan", "--format", "json", "bank.sisu"],
    );
    assert_eq!(full_out.status.code(), Some(0), "{full_out:?}");
    let full_lines = parse_json_lines(&full_out.stdout);
    let full_summary = full_lines.last().expect("terminal summary");
    assert_eq!(full_summary["counts"]["coverage_pct"], 100.0);
    assert_eq!(full_summary["passed"], true);
}

struct CoverageCase<'a> {
    name: &'a str,
    func: &'a str,
    partial_test: &'a str,
    full_test: &'a str,
    kind: &'a str,
    line: usize,
    col: usize,
}

fn assert_coverage_cases(cases: &[CoverageCase<'_>]) {
    for case in cases {
        let partial_src = format!("{}{}", case.func, case.partial_test);
        let full_src = format!("{partial_src}{}", case.full_test);
        let dir = TempDir::new(
            case.name,
            &[("partial.sisu", &partial_src), ("full.sisu", &full_src)],
        );

        let p_out = run_sisu(
            dir.path(),
            &[
                "verify",
                "--no-asan",
                "--all-coverage",
                "--format",
                "json",
                "partial.sisu",
            ],
        );
        assert_eq!(
            p_out.status.code(),
            Some(1),
            "{} partial: {p_out:?}",
            case.name
        );
        let p_lines = parse_json_lines(&p_out.stdout);
        let p_misses = misses(&p_lines);
        assert!(
            p_misses.contains(&(case.kind.to_owned(), case.line, case.col)),
            "{}: expected ({}, {}, {}) in {p_misses:?}\nsrc:\n{partial_src}",
            case.name,
            case.kind,
            case.line,
            case.col
        );
        if case.name == "for_inclusive" {
            assert_eq!(p_misses.len(), 3, "{}: {p_misses:?}", case.name);
            assert!(p_misses.iter().any(|m| m.0 == "loop_body"), "{p_misses:?}");
            assert!(p_misses.iter().any(|m| m.0 == "loop_exit"), "{p_misses:?}");
        }

        let f_out = run_sisu(
            dir.path(),
            &[
                "verify",
                "--no-asan",
                "--all-coverage",
                "--format",
                "json",
                "full.sisu",
            ],
        );
        assert_eq!(
            f_out.status.code(),
            Some(0),
            "{} full: {f_out:?}",
            case.name
        );
        let f_lines = parse_json_lines(&f_out.stdout);
        let f_summary = f_lines.last().expect("terminal summary");
        assert_eq!(
            f_summary["counts"]["coverage_pct"], 100.0,
            "{}: {f_summary}",
            case.name
        );
        assert_eq!(f_summary["passed"], true, "{}: {f_summary}", case.name);
    }
}

/// GIVEN entry, branch, and match functions with a partial test and then a full test
/// WHEN `sisu verify --all-coverage --format json` runs on each pair
/// THEN each partial run emits the exact `coverage_kind` and `line:col` miss
/// AND each full run exits 0 with 100% coverage
#[test]
fn verify_entries_and_branches_should_report_exact_misses() {
    assert_coverage_cases(&[
        CoverageCase {
            name: "fn_entry_top",
            func: "fn f(x: i64) -> i64 { x + 1 }\n",
            partial_test: "@test\nfn t1() { assert(true) }\n",
            full_test: "@test\nfn t2() { assert(f(1) == 2) }\n",
            kind: "fn_entry",
            line: 1,
            col: 4,
        },
        CoverageCase {
            name: "fn_entry_method",
            func: "struct S {\n  x: i64\n  fn get(self) -> i64 { self.x }\n}\n",
            partial_test: "@test\nfn t1() { assert(true) }\n",
            full_test: "@test\nfn t2() { assert(S(x: 3).get() == 3) }\n",
            kind: "fn_entry",
            line: 3,
            col: 6,
        },
        CoverageCase {
            name: "if_else_written",
            func: "fn f(b: bool) -> i64 { if b { 1 } else { 2 } }\n",
            partial_test: "@test\nfn t1() { assert(f(true) == 1) }\n",
            full_test: "@test\nfn t2() { assert(f(false) == 2) }\n",
            kind: "if_else",
            line: 1,
            col: 35,
        },
        CoverageCase {
            name: "if_else_implicit",
            func: "fn f(b: bool) -> i64 { if b { return 1 }; 2 }\n",
            partial_test: "@test\nfn t1() { assert(f(true) == 1) }\n",
            full_test: "@test\nfn t2() { assert(f(false) == 2) }\n",
            kind: "if_else",
            line: 1,
            col: 24,
        },
        CoverageCase {
            name: "if_let_opt",
            func: "fn f(o: i64?) -> i64 { if let x = o { x } else { 0 } }\n",
            partial_test: "@test\nfn t1() { assert(f(Some(1)) == 1) }\n",
            full_test: "@test\nfn t2() { assert(f(None) == 0) }\n",
            kind: "if_else",
            line: 1,
            col: 43,
        },
        CoverageCase {
            name: "let_else_div",
            func: "fn f(o: i64?) -> i64 { let x = o else { return 0 }; x }\n",
            partial_test: "@test\nfn t1() { assert(f(Some(1)) == 1) }\n",
            full_test: "@test\nfn t2() { assert(f(None) == 0) }\n",
            kind: "let_else_diverge",
            line: 1,
            col: 34,
        },
        CoverageCase {
            name: "match_alt",
            func: "fn f(x: i64) -> i64 { match x { 1 | 2 => 10; _ => 20 } }\n",
            partial_test: "@test\nfn t1() { assert(f(1) == 10) }\n",
            full_test: "@test\nfn t2() { assert(f(3) == 20) }\n",
            kind: "match_arm",
            line: 1,
            col: 46,
        },
        CoverageCase {
            name: "match_guard",
            func: "fn f(x: i64) -> i64 { match x { n if n > 0 => n; _ => 0 } }\n",
            partial_test: "@test\nfn t1() { assert(f(1) == 1) }\n",
            full_test: "@test\nfn t2() { assert(f(-1) == 0) }\n",
            kind: "match_guard_false",
            line: 1,
            col: 35,
        },
    ]);
}

/// GIVEN loop, logical, and optional functions with a partial test and then a full test
/// WHEN `sisu verify --all-coverage --format json` runs on each pair
/// THEN each partial run emits the exact `coverage_kind` and `line:col` miss
/// AND each full run exits 0 with 100% coverage
#[test]
fn verify_loops_logical_and_optionals_should_report_exact_misses() {
    assert_coverage_cases(&[
        CoverageCase {
            name: "while_loop",
            func: "fn f(n: i64) -> i64 { let mut i = 0; while i < n { i += 1 }; i }\n",
            partial_test: "@test\nfn t1() { assert(f(0) == 0) }\n",
            full_test: "@test\nfn t2() { assert(f(2) == 2) }\n",
            kind: "loop_body",
            line: 1,
            col: 38,
        },
        CoverageCase {
            name: "while_let_enum",
            func: "enum E { A(i64); B }\nfn f(e: E) -> i64 { let mut cur = e; let mut s = 0; while let A(x) = cur { s += x; cur = E.B }; s }\n",
            partial_test: "@test\nfn t1() { assert(f(E.B) == 0) }\n",
            full_test: "@test\nfn t2() { assert(f(E.A(5)) == 5) }\n",
            kind: "loop_body",
            line: 2,
            col: 53,
        },
        CoverageCase {
            name: "for_inclusive",
            func: "fn f() -> i64 { let mut s = 0; for i in 0..=3 { s += i }; s }\n",
            partial_test: "@test\nfn t1() { assert(true) }\n",
            full_test: "@test\nfn t2() { assert(f() == 6) }\n",
            kind: "fn_entry",
            line: 1,
            col: 4,
        },
        CoverageCase {
            name: "and_short",
            func: "fn f(a: bool, b: bool) -> bool { a && b }\n",
            partial_test: "@test\nfn t1() { assert(f(true, true)) }\n",
            full_test: "@test\nfn t2() { assert(!f(false, true)) }\n",
            kind: "logical_short_circuit",
            line: 1,
            col: 36,
        },
        CoverageCase {
            name: "or_rhs",
            func: "fn f(a: bool, b: bool) -> bool { a || b }\n",
            partial_test: "@test\nfn t1() { assert(f(true, false)) }\n",
            full_test: "@test\nfn t2() { assert(f(false, true)) }\n",
            kind: "logical_rhs",
            line: 1,
            col: 36,
        },
        CoverageCase {
            name: "coalesce_fb",
            func: "fn f(o: i64?) -> i64 { o ?? 0 }\n",
            partial_test: "@test\nfn t1() { assert(f(Some(1)) == 1) }\n",
            full_test: "@test\nfn t2() { assert(f(None) == 0) }\n",
            kind: "coalesce_fallback",
            line: 1,
            col: 26,
        },
        CoverageCase {
            name: "opt_chain_read",
            func: "struct Box { n: i64 }\nfn f(c: Box?) -> i64? { c?.n }\n",
            partial_test: "@test\nfn t1() { assert(f(Box(n: 1)) == Some(1)) }\n",
            full_test: "@test\nfn t2() { assert(f(None) == None) }\n",
            kind: "optional_chain_none",
            line: 2,
            col: 26,
        },
        CoverageCase {
            name: "opt_chain_assign",
            func: "struct Box { n: i64 }\nfn f(mut c: Box?) { c?.n = 2 }\n",
            partial_test: "@test\nfn t1() { let mut b: Box? = Box(n: 1); f(mut b); assert(b?.n == Some(2)) }\n",
            full_test: "@test\nfn t2() { let mut b: Box? = None; f(mut b); assert(b == None) }\n",
            kind: "optional_chain_none",
            line: 2,
            col: 22,
        },
    ]);
}

/// GIVEN numeric, string, and generic comparison chains with a partial test and then a full test
/// WHEN `sisu verify --all-coverage --format json` runs on each pair
/// THEN each partial run emits the exact `compare_chain_short_circuit` miss
/// AND each full run exits 0 with 100% coverage
#[test]
fn verify_compare_chains_should_report_exact_misses() {
    assert_coverage_cases(&[
        CoverageCase {
            name: "cmp_chain_num",
            func: "fn f(a: i64, b: i64, c: i64) -> bool { a < b < c }\n",
            partial_test: "@test\nfn t1() { assert(f(1, 2, 3)) }\n",
            full_test: "@test\nfn t2() { assert(!f(2, 1, 3)) }\n",
            kind: "compare_chain_short_circuit",
            line: 1,
            col: 42,
        },
        CoverageCase {
            name: "cmp_chain_str",
            func: "fn f(a: string, b: string, c: string) -> bool { a < b < c }\n",
            partial_test: "@test\nfn t1() { assert(f(\"a\", \"b\", \"c\")) }\n",
            full_test: "@test\nfn t2() { assert(!f(\"b\", \"a\", \"c\")) }\n",
            kind: "compare_chain_short_circuit",
            line: 1,
            col: 51,
        },
        CoverageCase {
            name: "cmp_chain_gen",
            func: "fn chk<T: Ord>(a: T, b: T, c: T) -> bool { a < b < c }\n",
            partial_test: "@test\nfn t1() { assert(chk<string>(\"a\", \"b\", \"c\")) }\n",
            full_test: "@test\nfn t2() { assert(!chk<string>(\"b\", \"a\", \"c\")) }\n",
            kind: "compare_chain_short_circuit",
            line: 1,
            col: 46,
        },
    ]);
}

/// GIVEN a file with one passing `@test`
/// WHEN `sisu verify` runs with invalid and valid CLI flags
/// THEN positional filters, `--filter`, `--timeout 0`, `-j 0`, out-of-range `--min-coverage`,
/// `--since HEAD --all-coverage`, and `--since HEAD -e` exit 2
/// AND `--since nonexistent_ref` exits 1 with `tool_error` and all gates `"skipped"`
/// AND `--no-asan` records `"disabled"` and `-e` records `"file"` with `since: null`
#[test]
fn verify_should_enforce_cli_constraints_since_errors_no_asan_and_inline() {
    let dir = TempDir::new(
        "cli_constraints",
        &[("a.sisu", "@test\nfn a() { assert(true) }\n")],
    );

    for bad_args in [
        &["verify", "a.sisu", "a"][..],
        &["verify", "--filter", "a", "a.sisu"],
        &["verify", "--timeout", "0", "a.sisu"],
        &["verify", "-j", "0", "a.sisu"],
        &["verify", "--min-coverage", "101", "a.sisu"],
        &["verify", "--min-coverage", "NaN", "a.sisu"],
        &["verify", "--min-coverage", "inf", "a.sisu"],
        &["verify", "--min-coverage=-1", "a.sisu"],
        &["verify", "--since", "HEAD", "--all-coverage", "a.sisu"],
        &[
            "verify",
            "--since",
            "HEAD",
            "-e",
            "@test\nfn ok() { assert(true) }",
        ],
    ] {
        let out = run_sisu(dir.path(), bad_args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{bad_args:?}: stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let bad_since = run_sisu(
        dir.path(),
        &[
            "verify",
            "--since",
            "nonexistent_ref",
            "--format",
            "json",
            "a.sisu",
        ],
    );
    assert_eq!(bad_since.status.code(), Some(1), "{bad_since:?}");
    assert_eq!(String::from_utf8_lossy(&bad_since.stderr), "");
    let lines = parse_json_lines(&bad_since.stdout);
    assert!(lines.iter().any(|v| v["kind"] == "tool_error"), "{lines:?}");
    let summary = lines.last().expect("terminal summary");
    assert_eq!(summary["kind"], "verify_summary");
    assert_eq!(summary["passed"], false);
    for gate in [
        "check",
        "tests_present",
        "no_skipped",
        "tests",
        "assertions",
        "coverage",
    ] {
        assert_eq!(summary["gates"][gate], "skipped", "{gate}: {summary}");
    }
    assert!(summary["config"]["coverage_scope"].is_null());
    assert!(summary["config"]["since"].is_null());
    assert!(summary["counts"]["coverage_pct"].is_null());

    let no_asan = run_sisu(
        dir.path(),
        &["verify", "--no-asan", "--format", "json", "a.sisu"],
    );
    assert_eq!(no_asan.status.code(), Some(0), "{no_asan:?}");
    let no_asan_lines = parse_json_lines(&no_asan.stdout);
    assert_eq!(
        no_asan_lines.last().expect("terminal summary")["config"]["asan"],
        "disabled"
    );

    let inline = run_sisu(
        dir.path(),
        &[
            "verify",
            "--no-asan",
            "-e",
            "@test\nfn ok() { assert(true) }",
            "--format",
            "json",
        ],
    );
    assert_eq!(inline.status.code(), Some(0), "{inline:?}");
    let inline_lines = parse_json_lines(&inline.stdout);
    let inline_summary = inline_lines.last().expect("terminal summary");
    assert_eq!(inline_summary["config"]["coverage_scope"], "file");
    assert!(inline_summary["config"]["since"].is_null());
}

/// GIVEN a file with a helper function, a normal test allocating an array, and an expected-panic
/// overflow test
/// WHEN `ASAN_OPTIONS=detect_leaks=0 sisu verify --codegen-units 2 --format json` runs
/// THEN both tests pass, `rc_checks` is `true`, coverage is 100%, and `verify_summary.passed` is
/// `true`
#[test]
fn verify_should_run_rc_checks_hardened_asan_split_units_and_expected_panics() {
    let src = "\
fn helper(x: i64) -> i64 {
    x + 1
}

@test
fn ok() {
    let a = [1, 2, 3]
    assert(helper(a.len()) == 4)
}

@test(panic: \"overflow\")
fn ov() {
    let x = [9223372036854775807, 1].sum()
    print(x)
}
";
    let dir = TempDir::new("asan_split_units", &[("suite.sisu", src)]);
    let out = run_sisu_env(
        dir.path(),
        &[
            "verify",
            "--codegen-units",
            "2",
            "--format",
            "json",
            "suite.sisu",
        ],
        &[("ASAN_OPTIONS", "detect_leaks=0")],
    );
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    let lines = parse_json_lines(&out.stdout);
    let summary = lines.last().expect("terminal summary");
    let want_asan = if cfg!(target_os = "linux") {
        "enabled"
    } else {
        "unsupported"
    };
    assert_eq!(summary["config"]["asan"], want_asan, "{summary}");
    assert_eq!(summary["config"]["rc_checks"], true, "{summary}");
    assert_eq!(summary["counts"]["coverage_pct"], 100.0, "{summary}");
    assert_eq!(summary["counts"]["passed"], 2, "{summary}");
    assert_eq!(summary["passed"], true, "{summary}");
}

/// GIVEN files in untracked, clean, non-git, empty-repo, and dirty custom-config git states
/// WHEN `sisu verify --format json` runs on each
/// THEN untracked, clean, non-git, and zero-commit runs fall back to `"file"` with `since: null`
/// AND the dirty repo with `diff.external=/bin/true` and `color.ui=always` keeps `"diff"` and
/// `since: "HEAD"`
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "checks non-git, empty, untracked, clean, dirty, and HEAD~1 repo states together"
)]
fn verify_should_scope_git_diffs_without_bypasses_across_repo_states() {
    let ok_src = "fn f(x: i64) -> i64 { x + 1 }\n@test\nfn t() { assert(f(1) == 2) }\n";

    // Outside a git repo.
    let outside = TempDir::new("scope_non_git", &[("a.sisu", ok_src)]);
    let out = run_sisu(
        outside.path(),
        &["verify", "--no-asan", "--format", "json", "a.sisu"],
    );
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let lines = parse_json_lines(&out.stdout);
    assert_eq!(
        lines.last().expect("summary")["config"]["coverage_scope"],
        "file"
    );
    assert!(lines.last().expect("summary")["config"]["since"].is_null());

    // Repo with zero commits.
    let empty = TempDir::new("scope_empty_repo", &[("a.sisu", ok_src)]);
    init_git_repo(empty.path());
    let out = run_sisu(
        empty.path(),
        &["verify", "--no-asan", "--format", "json", "a.sisu"],
    );
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let lines = parse_json_lines(&out.stdout);
    assert_eq!(
        lines.last().expect("summary")["config"]["coverage_scope"],
        "file"
    );
    assert!(lines.last().expect("summary")["config"]["since"].is_null());

    // Untracked file with explicit `--since HEAD` and clean committed file.
    let repo = TempDir::new("scope_repo", &[]);
    init_git_repo(repo.path());
    commit_file(repo.path(), "tracked.sisu", ok_src, "initial");
    fs::write(repo.path().join("untracked.sisu"), ok_src).expect("writes untracked");

    let untracked = run_sisu(
        repo.path(),
        &[
            "verify",
            "--no-asan",
            "--since",
            "HEAD",
            "--format",
            "json",
            "untracked.sisu",
        ],
    );
    assert_eq!(untracked.status.code(), Some(0), "{untracked:?}");
    let u_lines = parse_json_lines(&untracked.stdout);
    assert_eq!(
        u_lines.last().expect("summary")["config"]["coverage_scope"],
        "file"
    );
    assert!(u_lines.last().expect("summary")["config"]["since"].is_null());

    let clean = run_sisu(
        repo.path(),
        &["verify", "--no-asan", "--format", "json", "tracked.sisu"],
    );
    assert_eq!(clean.status.code(), Some(0), "{clean:?}");
    let c_lines = parse_json_lines(&clean.stdout);
    assert_eq!(
        c_lines.last().expect("summary")["config"]["coverage_scope"],
        "file"
    );
    assert!(c_lines.last().expect("summary")["config"]["since"].is_null());

    let clean_since = run_sisu(
        repo.path(),
        &[
            "verify",
            "--no-asan",
            "--since",
            "HEAD",
            "--format",
            "json",
            "tracked.sisu",
        ],
    );
    assert_eq!(clean_since.status.code(), Some(0), "{clean_since:?}");
    let since_head_lines = parse_json_lines(&clean_since.stdout);
    assert_eq!(
        since_head_lines.last().expect("summary")["config"]["coverage_scope"],
        "file"
    );
    assert!(since_head_lines.last().expect("summary")["config"]["since"].is_null());

    // Dirty repo with hostile git config.
    git(repo.path(), &["config", "diff.external", "/bin/true"]);
    git(repo.path(), &["config", "color.ui", "always"]);
    let updated_src = "fn f(x: i64) -> i64 { x + 2 }\n@test\nfn t() { assert(f(1) == 3) }\n";
    fs::write(repo.path().join("tracked.sisu"), updated_src).expect("updates tracked.sisu");
    let dirty = run_sisu(
        repo.path(),
        &["verify", "--no-asan", "--format", "json", "tracked.sisu"],
    );
    assert_eq!(dirty.status.code(), Some(0), "{dirty:?}");
    let d_lines = parse_json_lines(&dirty.stdout);
    let d_summary = d_lines.last().expect("summary");
    assert_eq!(d_summary["config"]["coverage_scope"], "diff", "{d_summary}");
    assert_eq!(d_summary["config"]["since"], "HEAD", "{d_summary}");

    // Second commit checked against `HEAD~1`.
    commit_file(repo.path(), "tracked.sisu", updated_src, "update");
    let since_prev = run_sisu(
        repo.path(),
        &[
            "verify",
            "--no-asan",
            "--since",
            "HEAD~1",
            "--format",
            "json",
            "tracked.sisu",
        ],
    );
    assert_eq!(since_prev.status.code(), Some(0), "{since_prev:?}");
    let sp_lines = parse_json_lines(&since_prev.stdout);
    let sp_summary = sp_lines.last().expect("summary");
    assert_eq!(
        sp_summary["config"]["coverage_scope"], "diff",
        "{sp_summary}"
    );
    assert_eq!(sp_summary["config"]["since"], "HEAD~1", "{sp_summary}");
}

/// GIVEN a git repo with generic, branchless, condition-edit, and deletion cases
/// AND a second file with only a comment edit
/// WHEN `sisu verify --format json` runs on both files
/// THEN `main` and untouched neighbours stay clean, and `pick` is fully covered
/// AND the edited and deleted items are missed, while the comment-only file passes with `0/0`
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single diff fixture combining generic, condition, deletion, and comment checks"
)]
fn verify_should_handle_generics_branchless_edited_conditions_and_deletions() {
    let before = "\
fn unused_gen<T>(x: T) -> T { x }
fn pick<T>(x: bool, a: T, b: T) -> T {
    if x { a } else { b }
}
fn tax(c: i64) -> i64 { c * 20 / 100 }
fn branch_cond(a: i64) -> i64 {
    if a > 0 {
        1
    } else {
        2
    }
}
fn mid(x: i64, offset: i64) -> i64 { x + offset }
fn chain_edit(x: i64) -> bool {
    0 <= mid(
        x,
        1
    ) <= 100
}
fn side(x: i64) -> i64 { x }
fn del_inside_else(b: bool) -> i64 {
    if b {
        1
    } else {
        let _ = side(1)
        side(2)
    }
}
fn left_neighbour(x: i64) -> i64 { x + 1 }
fn middle_removed(x: i64) -> i64 { x + 2 }
fn right_neighbour(x: i64) -> i64 { x + 3 }
fn main() {
    let _ = tax(100)
    if true {
        print(1)
    } else {
        print(2)
    }
}
@test
fn t() {
    assert(pick<i64>(true, 1, 2) == 1)
    assert(pick<string>(false, \"a\", \"b\") == \"b\")
    assert(branch_cond(1) == 1)
    assert(chain_edit(1))
    assert(del_inside_else(true) == 1)
    assert(left_neighbour(1) == 2)
    assert(right_neighbour(1) == 4)
}
";
    let after = "\
fn unused_gen<T>(x: T) -> T { x }
fn pick<T>(x: bool, a: T, b: T) -> T {
    if x { a } else { b }
}
fn tax(c: i64) -> i64 { c * 24 / 100 }
fn branch_cond(a: i64) -> i64 {
    if a >= 0 {
        1
    } else {
        2
    }
}
fn mid(x: i64, offset: i64) -> i64 { x + offset }
fn chain_edit(x: i64) -> bool {
    0 <= mid(
        x,
        2
    ) <= 100
}
fn side(x: i64) -> i64 { x }
fn del_inside_else(b: bool) -> i64 {
    if b {
        1
    } else {
        side(2)
    }
}
fn left_neighbour(x: i64) -> i64 { x + 1 }
fn right_neighbour(x: i64) -> i64 { x + 3 }
fn main() {
    let _ = tax(100)
    if true {
        print(1)
    } else {
        print(2)
    }
}
@test
fn t() {
    assert(pick<i64>(true, 1, 2) == 1)
    assert(pick<string>(false, \"a\", \"b\") == \"b\")
    assert(branch_cond(1) == 1)
    assert(chain_edit(1))
    assert(del_inside_else(true) == 1)
    assert(left_neighbour(1) == 2)
    assert(right_neighbour(1) == 4)
}
";
    let dir = TempDir::new("diff_edge_cases", &[]);
    init_git_repo(dir.path());
    commit_file(dir.path(), "app.sisu", before, "init");
    // Change unused_gen's line as well by touching its body after commit.
    let after = after.replace(
        "fn unused_gen<T>(x: T) -> T { x }",
        "fn unused_gen<T>(x: T) -> T { let y = x; y }",
    );
    fs::write(dir.path().join("app.sisu"), &after).expect("writes dirty app.sisu");

    let out = run_sisu(
        dir.path(),
        &["verify", "--no-asan", "--format", "json", "app.sisu"],
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let lines = parse_json_lines(&out.stdout);
    let missed = misses(&lines);
    let missed_lines: Vec<usize> = missed.iter().map(|m| m.1).collect();

    // Five misses are expected: `unused_gen` (line 1), `tax` (line 5), `branch_cond` else
    // (line 9), `chain_edit` short circuit (line 15), and `del_inside_else` else (line 24).
    assert!(
        missed.iter().any(|m| m.0 == "fn_entry" && m.1 == 1),
        "missing unused_gen: {missed:?}"
    );
    assert!(
        missed.iter().any(|m| m.0 == "fn_entry" && m.1 == 5),
        "missing tax: {missed:?}"
    );
    assert!(
        missed.iter().any(|m| m.0 == "if_else" && m.1 == 9),
        "missing branch_cond else: {missed:?}"
    );
    assert!(
        missed
            .iter()
            .any(|m| m.0 == "compare_chain_short_circuit" && m.1 == 15),
        "missing chain_edit short circuit: {missed:?}"
    );
    assert!(
        missed.iter().any(|m| m.0 == "if_else" && m.1 == 24),
        "missing del_inside_else else: {missed:?}"
    );
    assert_eq!(missed.len(), 5, "unexpected extra misses: {missed:?}");
    // `pick` (lines 2-3), untouched neighbours (lines 28-29), and `main` (lines 30-37) stay clean.
    for clean_line in [2, 3, 28, 29, 30, 31, 32, 33, 34, 35, 36] {
        assert!(
            !missed_lines.contains(&clean_line),
            "unexpected miss on line {clean_line}: {missed:?}"
        );
    }

    // Comment-only edit stays in `diff` scope with 0/0 (100% pass).
    let comment_base = "fn ok() -> i64 { 1 }\n@test\nfn t() { assert(ok() == 1) }\n";
    commit_file(dir.path(), "comment.sisu", comment_base, "add comment file");
    fs::write(
        dir.path().join("comment.sisu"),
        "// updated comment\nfn ok() -> i64 { 1 }\n@test\nfn t() { assert(ok() == 1) }\n",
    )
    .expect("writes dirty comment.sisu");
    let c_out = run_sisu(
        dir.path(),
        &["verify", "--no-asan", "--format", "json", "comment.sisu"],
    );
    assert_eq!(c_out.status.code(), Some(0), "{c_out:?}");
    let c_lines = parse_json_lines(&c_out.stdout);
    let c_summary = c_lines.last().expect("terminal summary");
    assert_eq!(c_summary["config"]["coverage_scope"], "diff", "{c_summary}");
    assert_eq!(c_summary["counts"]["covered_points"], 0, "{c_summary}");
    assert_eq!(c_summary["counts"]["required_points"], 0, "{c_summary}");
    assert_eq!(c_summary["counts"]["coverage_pct"], 100.0, "{c_summary}");
    assert_eq!(c_summary["passed"], true, "{c_summary}");
}

/// Installs a wrapper `cc` in `dir/bin/cc` that compiles `c_source` into whatever `-o <out>`
/// path `sisu` requests (forwarding `-fsanitize=address` when present) and returns the `PATH`
/// string with `dir/bin` prepended.
fn fake_cc_path(dir: &Path, c_source: &str) -> String {
    use std::os::unix::fs::PermissionsExt;

    let bin = dir.join("bin");
    fs::create_dir_all(&bin).expect("creates fake bin dir");
    let stub = dir.join("stub.c");
    fs::write(&stub, c_source).expect("writes C stub");
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let real_cc = orig_path
        .split(':')
        .map(|entry| Path::new(entry).join("cc"))
        .find(|candidate| candidate.is_file())
        .expect("system PATH should contain `cc`");
    let wrapper = bin.join("cc");
    let script = format!(
        "#!/bin/sh\nset -e\nout=\"\"\nsan=\"\"\nwhile [ $# -gt 0 ]; do\n  case \"$1\" in\n    -o) out=\"$2\"; shift 2 ;;\n    -fsanitize=address) san=\"-fsanitize=address\"; shift ;;\n    *) shift ;;\n  esac\ndone\nexec '{}' $san -o \"$out\" '{}'\n",
        real_cc.display(),
        stub.display()
    );
    fs::write(&wrapper, script).expect("writes cc wrapper");
    let mut perms = fs::metadata(&wrapper)
        .expect("reads metadata")
        .permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&wrapper, perms).expect("marks wrapper executable");
    format!("{}:{orig_path}", bin.display())
}

/// GIVEN a test child that exits with `RC_CHECK_EXIT` (102)
/// WHEN `sisu verify --no-asan --format json` runs on it
/// THEN the `tests` gate fails with reason `"rc_check failed"`
#[test]
fn verify_should_fail_leaking_test_with_rc_check_exit() {
    let src = "\
@test
fn leaks() {
    assert(true)
}
";
    let dir = TempDir::new("rc_leak", &[("leak.sisu", src)]);
    let path_env = fake_cc_path(dir.path(), "int main(void) { return 102; }\n");
    let out = run_sisu_env(
        dir.path(),
        &["verify", "--no-asan", "--format", "json", "leak.sisu"],
        &[("PATH", &path_env)],
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let lines = parse_json_lines(&out.stdout);
    let result = lines
        .iter()
        .find(|v| v["kind"] == "test_result")
        .expect("test_result");
    assert_eq!(result["status"], "fail", "{result}");
    assert_eq!(result["reason"], "rc_check failed", "{result}");
    let summary = lines.last().expect("terminal summary");
    assert_eq!(summary["gates"]["tests"], "fail", "{summary}");
}

/// GIVEN a file with one failing normal `@test` and one passing `@test(panic: ...)` that runs a
/// user function
/// WHEN `sisu verify --no-asan --format json` runs on it
/// THEN `tests` is `"fail"`, `assertions` is `"skipped"`, and `covered_points` is greater than 0
#[test]
fn verify_should_skip_assertions_when_only_panic_test_passes() {
    let src = "\
fn boom() -> i64 {
    panic(\"expected\")
}

@test
fn normal_fail() {
    assert(1 == 2)
}

@test(panic: \"expected\")
fn panic_pass() {
    let _ = boom()
}
";
    let dir = TempDir::new("mixed_panic_pass", &[("mixed.sisu", src)]);
    let out = run_sisu(
        dir.path(),
        &["verify", "--no-asan", "--format", "json", "mixed.sisu"],
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let lines = parse_json_lines(&out.stdout);
    let summary = lines.last().expect("terminal summary");
    assert_eq!(summary["gates"]["tests"], "fail", "{summary}");
    assert_eq!(summary["gates"]["assertions"], "skipped", "{summary}");
    assert!(
        summary["counts"]["covered_points"]
            .as_u64()
            .expect("covered_points")
            > 0,
        "{summary}"
    );
}

/// GIVEN an invalid UTF-8 file and a missing file path
/// WHEN `sisu verify` runs in JSON and text modes
/// THEN invalid UTF-8 reports `gates.check == "fail"` and `counts.errors == 1`
/// AND the missing file prints `aborted before gates` and omits zero counts on skipped lines
#[test]
fn verify_should_fail_check_on_invalid_utf8_and_report_pre_check_abort() {
    let dir = TempDir::new("pre_check_errors", &[]);
    fs::write(dir.path().join("bad_utf8.sisu"), b"\xff\xfe\n").expect("writes invalid UTF-8");

    let json_out = run_sisu(
        dir.path(),
        &["verify", "--no-asan", "--format", "json", "bad_utf8.sisu"],
    );
    assert_eq!(json_out.status.code(), Some(1), "{json_out:?}");
    assert_eq!(String::from_utf8_lossy(&json_out.stderr), "");
    let lines = parse_json_lines(&json_out.stdout);
    let summary = lines.last().expect("terminal summary");
    assert_eq!(summary["gates"]["check"], "fail", "{summary}");
    assert_eq!(summary["counts"]["errors"], 1, "{summary}");
    assert_eq!(summary["passed"], false, "{summary}");

    let text_utf8 = run_sisu(dir.path(), &["verify", "--no-asan", "bad_utf8.sisu"]);
    assert_eq!(text_utf8.status.code(), Some(1), "{text_utf8:?}");
    let utf8_stdout = String::from_utf8_lossy(&text_utf8.stdout);
    assert!(utf8_stdout.contains("check          FAIL"), "{utf8_stdout}");
    assert!(!utf8_stdout.contains("0 gates failed"), "{utf8_stdout}");

    let missing_out = run_sisu(dir.path(), &["verify", "--no-asan", "does_not_exist.sisu"]);
    assert_eq!(missing_out.status.code(), Some(1), "{missing_out:?}");
    let missing_stdout = String::from_utf8_lossy(&missing_out.stdout);
    assert!(
        missing_stdout.contains("aborted before gates"),
        "{missing_stdout}"
    );
    assert!(
        !missing_stdout.contains("0 gates failed"),
        "{missing_stdout}"
    );
    assert!(
        missing_stdout.contains("check          SKIP\n"),
        "{missing_stdout}"
    );
}

/// GIVEN an ASan-linked test child that leaks heap memory, run with `ASAN_OPTIONS=detect_leaks=0`
/// and `LSAN_OPTIONS=exitcode=0`
/// WHEN `sisu verify --format json` runs on Linux
/// THEN the test fails with `reason == "sanitizer error"` and stderr contains `LeakSanitizer`
#[cfg(target_os = "linux")]
#[test]
fn verify_should_override_caller_asan_and_remove_lsan_on_leaking_test() {
    let src = "\
@test
fn leaks() {
    assert(true)
}
";
    let dir = TempDir::new("asan_hardened_leak", &[("leak.sisu", src)]);
    let path_env = fake_cc_path(
        dir.path(),
        "#include <stdlib.h>\nstatic void leak(void) { volatile char *p = (volatile char *)malloc(64); if (p) p[0] = 1; }\nint main(void) { leak(); return 0; }\n",
    );
    let out = run_sisu_env(
        dir.path(),
        &["verify", "--format", "json", "leak.sisu"],
        &[
            ("PATH", &path_env),
            ("ASAN_OPTIONS", "detect_leaks=0"),
            ("LSAN_OPTIONS", "exitcode=0"),
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let lines = parse_json_lines(&out.stdout);
    let result = lines
        .iter()
        .find(|v| v["kind"] == "test_result")
        .expect("test_result");
    assert_eq!(result["status"], "fail", "{result}");
    assert_eq!(result["reason"], "sanitizer error", "{result}");
    assert!(
        result["stderr"]
            .as_str()
            .expect("stderr string")
            .contains("LeakSanitizer"),
        "{result}"
    );
}

/// GIVEN an expected-panic test that allocates a heap string before calling `panic("boom")`
/// WHEN `sisu verify --format json` runs on Linux with `ASAN_OPTIONS` and `LSAN_OPTIONS` unset
/// THEN the test passes because leak detection is disabled for expected-panic tests
#[cfg(target_os = "linux")]
#[test]
fn verify_should_disable_leak_detection_for_expected_panic_test() {
    let src = "\
fn alloc_and_panic(tag: string) {
    let _msg = tag + \"!\"
    panic(\"boom\")
}

@test(panic: \"boom\")
fn panic_with_leak() {
    alloc_and_panic(\"hello\")
}
";
    let dir = TempDir::new("asan_panic_leak", &[("panic_leak.sisu", src)]);
    let out = sisu_cmd()
        .current_dir(dir.path())
        .args(["verify", "--format", "json", "panic_leak.sisu"])
        .env_remove("ASAN_OPTIONS")
        .env_remove("LSAN_OPTIONS")
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let lines = parse_json_lines(&out.stdout);
    let result = lines
        .iter()
        .find(|v| v["kind"] == "test_result")
        .expect("test_result");
    assert_eq!(result["status"], "pass", "{result}");
}

/// GIVEN a file with a `for x in arr` loop, an `assert(None == opt)`, and a passing `@test`
/// WHEN `sisu verify --no-asan` runs in default text mode
/// THEN it exits 0 and prints `PASSED` with singular `1 test`
#[test]
fn verify_should_print_passed_text_for_for_array_and_none_left_assert() {
    let src = "\
fn sum_all(xs: [i64]) -> i64 {
    let mut total = 0
    for x in xs {
        total += x
    }
    total
}

@test
fn ok() {
    let opt: i64? = None
    assert(None == opt)
    assert(sum_all([1, 2, 3]) == 6)
    assert(sum_all([]) == 0)
}
";
    let dir = TempDir::new("text_pass", &[("pass.sisu", src)]);
    let out = run_sisu(dir.path(), &["verify", "--no-asan", "pass.sisu"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("tests-present  PASS (1 test)"), "{stdout}");
    assert!(stdout.contains("sisu verify: PASSED"), "{stdout}");
}

/// GIVEN a git-tracked file with a skipped test, a failing test, a timed-out test, an unasserted
/// test, and an uncovered branch on changed lines
/// WHEN `sisu verify --no-asan` runs with `--min-coverage 50.5` in default and `--all-coverage`
/// modes
/// THEN text output reports `skip`, `FAIL`, `timeout`, `no assertion recorded in`, the
/// fractional limit `50.5%`, and both coverage scope labels
#[test]
fn verify_should_format_text_details_for_failures_timeouts_unasserted_and_coverage() {
    let initial =
        "fn branch(flag: bool) -> i64 { 1 }\n@test\nfn t() { assert(branch(false) == 1) }\n";
    let dirty = "\
fn branch(flag: bool) -> i64 {
    if flag {
        return 2
    }
    1
}

@test(skip: \"later\")
fn skipped_case() {
    assert(true)
}

@test
fn fail_case() {
    print(\"out-line\")
    eprint(\"err-line\")
    assert(1 == 2)
}

@test(timeout: 1)
fn slow_case() {
    loop {}
}

@test
fn empty_assert_case() {
    let _x = branch(false)
}
";
    let dir = TempDir::new("text_failures", &[]);
    init_git_repo(dir.path());
    commit_file(dir.path(), "app.sisu", initial, "init");
    fs::write(dir.path().join("app.sisu"), dirty).expect("writes dirty app.sisu");

    let diff_out = run_sisu(
        dir.path(),
        &["verify", "--no-asan", "--min-coverage", "50.5", "app.sisu"],
    );
    assert_eq!(diff_out.status.code(), Some(1), "{diff_out:?}");
    let diff_text = String::from_utf8_lossy(&diff_out.stdout);
    for needle in [
        "skip skipped_case (later)",
        "FAIL fail_case",
        "timeout slow_case",
        "timed out after 1s",
        "no assertion recorded in empty_assert_case",
        "changed coverage points, need 50.5%",
        "missed app.sisu:",
    ] {
        assert!(
            diff_text.contains(needle),
            "missing `{needle}` in:\n{diff_text}"
        );
    }

    let all_out = run_sisu(
        dir.path(),
        &[
            "verify",
            "--no-asan",
            "--all-coverage",
            "--min-coverage",
            "50.5",
            "app.sisu",
        ],
    );
    assert_eq!(all_out.status.code(), Some(1), "{all_out:?}");
    let all_text = String::from_utf8_lossy(&all_out.stdout);
    assert!(
        all_text.contains("coverage points, need 50.5%"),
        "{all_text}"
    );
}

/// GIVEN a file that triggers a monomorphization `E0163` error and a git repo with a fake `git`
/// binary whose `diff` exits 128
/// WHEN `sisu verify --no-asan` runs on them
/// THEN `verify` reports `E0163` with `gates.check == "fail"` and propagates the `git diff` error
/// both with stderr text and with empty stderr
#[cfg(unix)]
#[test]
fn verify_should_report_mono_error_and_git_diff_failure() {
    use std::os::unix::fs::PermissionsExt;

    let mono_src = "\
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
    let x: C17<i64>? = None
    assert(x == None)
}
";
    let dir = TempDir::new("mono_and_git_fail", &[("mono_err.sisu", mono_src)]);
    let mono_out = run_sisu(
        dir.path(),
        &["verify", "--no-asan", "--format", "json", "mono_err.sisu"],
    );
    assert_eq!(mono_out.status.code(), Some(1), "{mono_out:?}");
    let lines = parse_json_lines(&mono_out.stdout);
    assert!(
        lines
            .iter()
            .any(|v| v["kind"] == "diagnostic" && v["code"] == "E0163"),
        "{lines:?}"
    );
    assert_eq!(lines.last().expect("summary")["gates"]["check"], "fail");

    let repo = TempDir::new("fake_git_diff", &[]);
    init_git_repo(repo.path());
    commit_file(
        repo.path(),
        "f.sisu",
        "@test\nfn t() { assert(true) }\n",
        "init",
    );
    let bin = repo.path().join("bin");
    fs::create_dir_all(&bin).expect("creates fake bin dir");
    let fake_git = bin.join("git");
    let real_path = std::env::var("PATH").unwrap_or_default();
    let path_env = format!("{}:{real_path}", bin.display());

    for (script, expected_err) in [
        (
            "#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = \"diff\" ]; then\n    echo \"bad diff\" >&2\n    exit 128\n  fi\ndone\nexit 0\n",
            "`git diff` failed: bad diff",
        ),
        (
            "#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = \"diff\" ]; then\n    exit 128\n  fi\ndone\nexit 0\n",
            "`git diff` failed with status",
        ),
    ] {
        fs::write(&fake_git, script).expect("writes fake git");
        let mut perms = fs::metadata(&fake_git)
            .expect("reads fake git metadata")
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fake_git, perms).expect("marks fake git executable");

        let out = run_sisu_env(
            repo.path(),
            &["verify", "--no-asan", "f.sisu"],
            &[("PATH", &path_env)],
        );
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(expected_err),
            "expected `{expected_err}` in:\n{stderr}"
        );
    }
}

/// GIVEN `?.` `mut self` calls, chained `?.` calls, and a diff-edited indexed `?.` write.
/// WHEN `sisu verify --no-asan --format json` runs.
/// THEN partial suites report the exact missed points, and full suites pass cleanly.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "verifies end-to-end runtime coverage for safe mut calls, ReadParked chains, and indexed ?. diff scope"
)]
fn verify_should_enforce_coverage_on_safe_mut_call_read_parked_and_indexed_qdot_diff() {
    let base = "\
interface Inc {
    fn inc(mut self) -> i64
}
struct Counter: Inc {
    n: i64
    fn add(mut self, d: i64) { self.n += d }
    fn inc(mut self) -> i64 {
        self.n += 1
        self.n
    }
    fn swap_pair(mut self, mut a: string, mut b: string) {
        let tmp = a
        a = b
        b = tmp
        self.n += 1
    }
}
struct Other {
    v: i64
    fn m(mut self) { self.v += 1 }
}
struct B {
    v: i64
    fn m(self) -> i64 { self.v }
}
struct C { b: B? }
fn bump(mut x: Counter?, b: bool) -> i64 {
    x?.add(if b { 1 } else { 2 })
    x?.n ?? 0
}
fn swap_through(mut x: Counter?, mut xs: [string], i: i64, j: i64) -> string {
    x?.swap_pair(mut xs[i], mut xs[j])
    xs[0] + xs[1]
}
fn bump_any(mut x: (any Inc)?) -> i64? {
    x?.inc()
}
fn run_chain(c: C?) -> i64? {
    c?.b?.m()
}
";
    let partial = format!(
        "{base}\
@test
fn partial_only() {{
    let mut o = Other(v: 0)
    o.m()
    assert(o.v == 1)
    let mut c: Counter? = Counter(n: 0)
    assert(bump(mut c, true) == 1)
    let mut xs = [\"left\", \"right\"]
    assert(swap_through(mut c, mut xs, 0, 1) == \"rightleft\")
    assert(swap_through(mut c, mut xs, 0, 0) == \"rightleft\")
    let mut a: (any Inc)? = Counter(n: 0)
    assert(bump_any(mut a) == Some(1))
    assert(run_chain(C(b: B(v: 7))) == Some(7))
    assert(run_chain(C(b: None)) == None)
}}
"
    );
    let full = format!(
        "{base}\
@test
fn covers_all() {{
    let mut o = Other(v: 0)
    o.m()
    assert(o.v == 1)
    let mut c: Counter? = Counter(n: 0)
    assert(bump(mut c, true) == 1)
    assert(bump(mut c, false) == 3)
    let mut xs = [\"left\", \"right\"]
    assert(swap_through(mut c, mut xs, 0, 1) == \"rightleft\")
    assert(swap_through(mut c, mut xs, 0, 0) == \"rightleft\")
    let mut no_c: Counter? = None
    assert(bump(mut no_c, true) == 0)
    assert(swap_through(mut no_c, mut xs, 0, 1) == \"rightleft\")
    let mut a: (any Inc)? = Counter(n: 0)
    assert(bump_any(mut a) == Some(1))
    let mut no_a: (any Inc)? = None
    assert(bump_any(mut no_a) == None)
    assert(run_chain(C(b: B(v: 7))) == Some(7))
    assert(run_chain(C(b: None)) == None)
    assert(run_chain(None) == None)
}}
"
    );
    let dir = TempDir::new(
        "safe_mut_verify",
        &[("partial.sisu", &partial), ("full.sisu", &full)],
    );
    let p_out = run_sisu(
        dir.path(),
        &["verify", "--no-asan", "--format", "json", "partial.sisu"],
    );
    assert_eq!(p_out.status.code(), Some(1), "{p_out:?}");
    let p_lines = parse_json_lines(&p_out.stdout);
    let p_misses = misses(&p_lines);
    assert!(
        p_misses.contains(&("optional_chain_none".to_owned(), 28, 6)),
        "missing struct ?. mut self optional_chain_none: {p_misses:?}"
    );
    assert!(
        p_misses.contains(&("if_else".to_owned(), 28, 23)),
        "missing if_else inside safe.lets: {p_misses:?}"
    );
    assert!(
        p_misses.contains(&("optional_chain_none".to_owned(), 32, 6)),
        "missing apart ?. mut self optional_chain_none: {p_misses:?}"
    );
    assert!(
        p_misses.contains(&("optional_chain_none".to_owned(), 36, 6)),
        "missing (any Inc)? ?. mut self optional_chain_none: {p_misses:?}"
    );
    assert!(
        p_misses.contains(&("optional_chain_none".to_owned(), 39, 6)),
        "missing outer c?.b optional_chain_none in ReadParked chain: {p_misses:?}"
    );

    let f_out = run_sisu(
        dir.path(),
        &["verify", "--no-asan", "--format", "json", "full.sisu"],
    );
    assert_eq!(f_out.status.code(), Some(0), "{f_out:?}");

    // Git diff-scope regression: `a[\n    k?.n ?? 0\n]?.n = 4` edited from `3` to `4` on line 6.
    let before = "\
struct Box { n: i64 }
struct Key { n: i64 }
fn set_at(mut a: [Box?], k: Key?) {
    a[
        k?.n ?? 0
    ]?.n = 3
}
@test
fn hits_some() {
    let mut a: [Box?] = [Box(n: 0)]
    set_at(mut a, Key(n: 0))
    set_at(mut a, None)
    assert(a[0]?.n == 3)
}
";
    let after = before.replace("= 3", "= 4").replace("== 3", "== 4");
    let repo = TempDir::new("qdot_diff_scope", &[]);
    init_git_repo(repo.path());
    commit_file(repo.path(), "app.sisu", before, "init");
    fs::write(repo.path().join("app.sisu"), &after).expect("updates app.sisu");
    let d_out = run_sisu(
        repo.path(),
        &["verify", "--no-asan", "--format", "json", "app.sisu"],
    );
    assert_eq!(d_out.status.code(), Some(1), "{d_out:?}");
    let d_lines = parse_json_lines(&d_out.stdout);
    let d_misses = misses(&d_lines);
    assert_eq!(
        d_misses,
        vec![("optional_chain_none".to_owned(), 6, 6)],
        "expected diff-scoped optional_chain_none on line 6: {d_lines:?}"
    );
}

/// GIVEN a file with 29 of 50 coverage points hit (exact 58.0%)
/// WHEN `sisu verify --no-asan --min-coverage 58` runs
/// THEN the coverage gate passes and prints `58.0% — 29/50`.
#[test]
fn verify_should_pass_exact_min_coverage_threshold_without_double_rounding() {
    use std::fmt::Write as _;

    let mut src = String::new();
    for i in 0..29 {
        let _ = writeln!(src, "fn f{i:02}() -> i64 {{ 1 }}");
    }
    for i in 29..50 {
        let _ = writeln!(src, "fn _f{i:02}() -> i64 {{ 1 }}");
    }
    src.push_str("@test\nfn hit_29_of_50() {\n    let mut sum = 0\n");
    for i in 0..29 {
        let _ = writeln!(src, "    sum += f{i:02}()");
    }
    src.push_str("    assert(sum == 29)\n}\n");

    let dir = TempDir::new("exact_min_cov_29_50", &[("app.sisu", &src)]);
    let out = run_sisu(
        dir.path(),
        &["verify", "--no-asan", "--min-coverage", "58", "app.sisu"],
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "stdout:\n{stdout}\n{out:?}");
    assert!(
        stdout.contains("coverage       PASS (58.0% — 29/50 coverage points, need 58%)"),
        "expected exact 58.0% pass:\n{stdout}"
    );
}

/// GIVEN `?.` `mut self` calls and `?.` writes whose arguments exit or clear the receiver
/// WHEN `sisu verify --no-asan --format json` runs
/// THEN `optional_chain_some` is covered whenever the receiver starts as `Some`.
/// AND `optional_chain_none` stays missed until the receiver starts as `None`, with clean
/// `--rc-checks` on loop-break exits.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "verifies early return, clear, loop break, and element write ?. coverage end to end"
)]
fn verify_should_cover_safe_mut_call_some_before_exiting_or_clearing_args() {
    let base = "\
struct Counter {
    n: i64
    _label: string
    fn add(mut self, d: i64) { self.n += d }
}
fn clear(mut x: Counter?) -> i64 {
    x = None
    1
}
fn early_ret(mut x: Counter?, early: bool) -> i64 {
    x?.add(if early { return 99 } else { 1 })
    x?.n ?? 0
}
fn clear_arg(mut x: Counter?) {
    x?.add(clear(mut x))
}
fn loop_break(mut x: Counter?, flag: bool) -> i64 {
    let mut i = 0
    while i < 2 {
        i += 1
        x?.add(if flag { break } else { 1 })
    }
    x?.n ?? 0
}
fn write_early_or_clear(mut x: Counter?, early: bool) -> i64 {
    x?.n = if early { return 77 } else { clear(mut x) }
    0
}
";
    let some_only = format!(
        "{base}\
@test
fn some_only_paths() {{
    let mut c1: Counter? = Counter(n: 0, _label: \"a\")
    assert(early_ret(mut c1, true) == 99)
    let mut c2: Counter? = Counter(n: 0, _label: \"b\")
    clear_arg(mut c2)
    assert(c2 == None)
    let mut c3: Counter? = Counter(n: 0, _label: \"c\")
    assert(loop_break(mut c3, true) == 0)
    let mut c4: Counter? = Counter(n: 0, _label: \"d\")
    assert(write_early_or_clear(mut c4, true) == 77)
    let mut c5: Counter? = Counter(n: 0, _label: \"e\")
    assert(write_early_or_clear(mut c5, false) == 0)
}}
"
    );
    let full = format!(
        "{base}\
@test
fn all_paths() {{
    let mut c1: Counter? = Counter(n: 0, _label: \"a\")
    assert(early_ret(mut c1, true) == 99)
    assert(early_ret(mut c1, false) == 1)
    let mut none1: Counter? = None
    assert(early_ret(mut none1, false) == 0)

    let mut c2: Counter? = Counter(n: 0, _label: \"b\")
    clear_arg(mut c2)
    assert(c2 == None)
    let mut none2: Counter? = None
    clear_arg(mut none2)
    assert(none2 == None)

    let mut c3: Counter? = Counter(n: 0, _label: \"c\")
    assert(loop_break(mut c3, true) == 0)
    assert(loop_break(mut c3, false) == 2)
    let mut none3: Counter? = None
    assert(loop_break(mut none3, false) == 0)

    let mut c4: Counter? = Counter(n: 0, _label: \"d\")
    assert(write_early_or_clear(mut c4, true) == 77)
    let mut c5: Counter? = Counter(n: 0, _label: \"e\")
    assert(write_early_or_clear(mut c5, false) == 0)
    let mut none4: Counter? = None
    assert(write_early_or_clear(mut none4, false) == 0)
}}
"
    );
    let dir = TempDir::new(
        "safe_mut_cover_early_clear",
        &[("some_only.sisu", &some_only), ("full.sisu", &full)],
    );
    let s_out = run_sisu(
        dir.path(),
        &["verify", "--no-asan", "--format", "json", "some_only.sisu"],
    );
    assert_eq!(s_out.status.code(), Some(1), "{s_out:?}");
    let s_lines = parse_json_lines(&s_out.stdout);
    let s_misses = misses(&s_lines);
    // Every `?.` site started with `Some`, so none of their `optional_chain_some` points may miss.
    for (line, col) in [(11, 6), (15, 6), (21, 10), (26, 6)] {
        assert!(
            !s_misses.contains(&("optional_chain_some".to_owned(), line, col)),
            "line {line} optional_chain_some must be covered: {s_misses:?}"
        );
        assert!(
            s_misses.contains(&("optional_chain_none".to_owned(), line, col)),
            "line {line} optional_chain_none must stay missed until receiver starts as None: {s_misses:?}"
        );
    }

    // Full suite exercises every branch and must pass cleanly under `--rc-checks`.
    let f_out = run_sisu(
        dir.path(),
        &["verify", "--no-asan", "--format", "json", "full.sisu"],
    );
    assert_eq!(
        f_out.status.code(),
        Some(0),
        "expected full suite to pass under rc-checks:\n{}",
        String::from_utf8_lossy(&f_out.stdout)
    );
}

/// GIVEN programs with chained `?.` writes and `mut self` calls whose tests skip the inner `None`
/// WHEN `sisu verify --format json --all-coverage --min-coverage 100` runs on each program
/// THEN `coverage` fails and reports each missed inner `optional_chain_none` point
/// AND adding the inner `None` test case makes `sisu verify` pass at 100% under `ASan` and
/// `--rc-checks`
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "checks chained optional assign, compound, push, mut self, and boxed node cases end to end"
)]
fn verify_should_require_inner_none_coverage_on_chained_optional_writes_and_mut_calls() {
    struct Case {
        name: &'static str,
        incomplete: &'static str,
        complete: &'static str,
        expected_covered: u64,
        expected_required: u64,
        expected_misses: &'static [(usize, usize)],
    }

    let cases = [
        Case {
            name: "chained_assign",
            incomplete: "\
struct B { c: i64 }
struct A { b: B? }

fn set_nested(mut a: A?) -> A? {
    a?.b?.c = 1
    a
}

@test
fn skips_inner_none() {
    let mut none_a: A? = None
    assert(set_nested(mut none_a) == None)
    let mut some_both: A? = A(b: B(c: 0))
    assert(set_nested(mut some_both)?.b?.c == 1)
}
",
            complete: "\
struct B { c: i64 }
struct A { b: B? }

fn set_nested(mut a: A?) -> A? {
    a?.b?.c = 1
    a
}

@test
fn covers_all_none() {
    let mut none_a: A? = None
    assert(set_nested(mut none_a) == None)
    let mut inner_none: A? = A(b: None)
    assert(set_nested(mut inner_none)?.b == None)
    let mut some_both: A? = A(b: B(c: 0))
    assert(set_nested(mut some_both)?.b?.c == 1)
}
",
            expected_covered: 4,
            expected_required: 5,
            expected_misses: &[(5, 9)],
        },
        Case {
            name: "chained_assign_skips_outer_and_inner_none",
            incomplete: "\
struct B { c: i64 }
struct A { b: B? }

fn set_nested(mut a: A?) -> A? {
    a?.b?.c = 1
    a
}

@test
fn skips_outer_and_inner_none() {
    let mut some_both: A? = A(b: B(c: 0))
    assert(set_nested(mut some_both)?.b?.c == 1)
}
",
            complete: "\
struct B { c: i64 }
struct A { b: B? }

fn set_nested(mut a: A?) -> A? {
    a?.b?.c = 1
    a
}

@test
fn covers_all_none() {
    let mut none_a: A? = None
    assert(set_nested(mut none_a) == None)
    let mut inner_none: A? = A(b: None)
    assert(set_nested(mut inner_none)?.b == None)
    let mut some_both: A? = A(b: B(c: 0))
    assert(set_nested(mut some_both)?.b?.c == 1)
}
",
            expected_covered: 3,
            expected_required: 5,
            expected_misses: &[(5, 6), (5, 9)],
        },
        Case {
            name: "chained_compound_and_append",
            incomplete: "\
struct B {
    c: i64
    s: string
}
struct A { b: B? }

fn update_nested(mut a: A?) -> A? {
    a?.b?.c += 2
    a?.b?.s += \"!\"
    a
}

@test
fn skips_inner_none() {
    let mut none_a: A? = None
    assert(update_nested(mut none_a) == None)
    let mut some_both: A? = A(b: B(c: 3, s: \"hi\"))
    let out = update_nested(mut some_both)
    assert(out?.b?.c == 5)
    assert(out?.b?.s == \"hi!\")
}
",
            complete: "\
struct B {
    c: i64
    s: string
}
struct A { b: B? }

fn update_nested(mut a: A?) -> A? {
    a?.b?.c += 2
    a?.b?.s += \"!\"
    a
}

@test
fn covers_all_none() {
    let mut none_a: A? = None
    assert(update_nested(mut none_a) == None)
    let mut inner_none: A? = A(b: None)
    assert(update_nested(mut inner_none)?.b == None)
    let mut some_both: A? = A(b: B(c: 3, s: \"hi\"))
    let out = update_nested(mut some_both)
    assert(out?.b?.c == 5)
    assert(out?.b?.s == \"hi!\")
}
",
            expected_covered: 7,
            expected_required: 9,
            expected_misses: &[(8, 9), (9, 9)],
        },
        Case {
            name: "chained_push",
            incomplete: "\
struct A { xs: [i64]? }

fn push_nested(mut a: A?) -> A? {
    a?.xs?.push(7)
    a
}

@test
fn skips_inner_none() {
    let mut none_a: A? = None
    assert(push_nested(mut none_a) == None)
    let mut some_both: A? = A(xs: [1])
    assert(push_nested(mut some_both)?.xs == [1, 7])
}
",
            complete: "\
struct A { xs: [i64]? }

fn push_nested(mut a: A?) -> A? {
    a?.xs?.push(7)
    a
}

@test
fn covers_all_none() {
    let mut none_a: A? = None
    assert(push_nested(mut none_a) == None)
    let mut inner_none: A? = A(xs: None)
    assert(push_nested(mut inner_none)?.xs == None)
    let mut some_both: A? = A(xs: [1])
    assert(push_nested(mut some_both)?.xs == [1, 7])
}
",
            expected_covered: 4,
            expected_required: 5,
            expected_misses: &[(4, 10)],
        },
        Case {
            name: "chained_mut_self_struct",
            incomplete: "\
struct B {
    c: i64
    fn bump(mut self) { self.c += 1 }
}
struct A { b: B? }

fn bump_struct(mut a: A?) -> A? {
    a?.b?.bump()
    a
}

@test
fn skips_inner_none() {
    let mut none_a: A? = None
    assert(bump_struct(mut none_a) == None)
    let mut some_both: A? = A(b: B(c: 1))
    assert(bump_struct(mut some_both)?.b?.c == 2)
}
",
            complete: "\
struct B {
    c: i64
    fn bump(mut self) { self.c += 1 }
}
struct A { b: B? }

fn bump_struct(mut a: A?) -> A? {
    a?.b?.bump()
    a
}

@test
fn covers_all_none() {
    let mut none_a: A? = None
    assert(bump_struct(mut none_a) == None)
    let mut inner_none: A? = A(b: None)
    assert(bump_struct(mut inner_none)?.b == None)
    let mut some_both: A? = A(b: B(c: 1))
    assert(bump_struct(mut some_both)?.b?.c == 2)
}
",
            expected_covered: 5,
            expected_required: 6,
            expected_misses: &[(8, 9)],
        },
        Case {
            name: "chained_mut_self_any",
            incomplete: "\
interface Inc {
    fn inc(mut self)
    fn get(self) -> i64
}
struct Counter: Inc {
    n: i64
    fn inc(mut self) { self.n += 1 }
    fn get(self) -> i64 { self.n }
}
struct Boxed { c: (any Inc)? }

fn bump_any(mut bx: Boxed?) -> Boxed? {
    bx?.c?.inc()
    bx
}

@test
fn skips_inner_none() {
    let mut none_bx: Boxed? = None
    assert(bump_any(mut none_bx)?.c == None)
    let mut some_both: Boxed? = Boxed(c: Counter(n: 2))
    assert(bump_any(mut some_both)?.c?.get() == 3)
}
",
            complete: "\
interface Inc {
    fn inc(mut self)
    fn get(self) -> i64
}
struct Counter: Inc {
    n: i64
    fn inc(mut self) { self.n += 1 }
    fn get(self) -> i64 { self.n }
}
struct Boxed { c: (any Inc)? }

fn bump_any(mut bx: Boxed?) -> Boxed? {
    bx?.c?.inc()
    bx
}

@test
fn covers_all_none() {
    let mut none_bx: Boxed? = None
    assert(bump_any(mut none_bx)?.c == None)
    let mut inner_none: Boxed? = Boxed(c: None)
    assert(bump_any(mut inner_none)?.c == None)
    let mut some_both: Boxed? = Boxed(c: Counter(n: 2))
    assert(bump_any(mut some_both)?.c?.get() == 3)
}
",
            expected_covered: 6,
            expected_required: 7,
            expected_misses: &[(13, 10)],
        },
        Case {
            name: "chained_boxed_node",
            incomplete: "\
struct Node {
    val: i64
    next: Node?
}

fn set_next_val(mut n: Node?) -> Node? {
    n?.next?.val = 9
    n
}

@test
fn skips_inner_none() {
    let mut none_n: Node? = None
    assert(set_next_val(mut none_n) == None)
    let mut some_both: Node? = Node(val: 1, next: Node(val: 2, next: None))
    assert(set_next_val(mut some_both)?.next?.val == 9)
}
",
            complete: "\
struct Node {
    val: i64
    next: Node?
}

fn set_next_val(mut n: Node?) -> Node? {
    n?.next?.val = 9
    n
}

@test
fn covers_all_none() {
    let mut none_n: Node? = None
    assert(set_next_val(mut none_n) == None)
    let mut inner_none: Node? = Node(val: 1, next: None)
    assert(set_next_val(mut inner_none)?.next == None)
    let mut some_both: Node? = Node(val: 1, next: Node(val: 2, next: None))
    assert(set_next_val(mut some_both)?.next?.val == 9)
}
",
            expected_covered: 4,
            expected_required: 5,
            expected_misses: &[(7, 12)],
        },
        Case {
            name: "non_optional_boxed_field_push",
            incomplete: "\
struct S0 {
    p: S1
}
struct S1 {
    _p: S0?
    opt: [i64]?
}

fn push_boxed(mut s: S0) -> S0 {
    s.p.opt?.push(7)
    s
}

@test
fn skips_opt_none() {
    let mut some_s = S0(p: S1(_p: None, opt: [1]))
    assert(push_boxed(mut some_s).p.opt == [1, 7])
}
",
            complete: "\
struct S0 {
    p: S1
}
struct S1 {
    _p: S0?
    opt: [i64]?
}

fn push_boxed(mut s: S0) -> S0 {
    s.p.opt?.push(7)
    s
}

@test
fn covers_opt_none() {
    let mut none_s = S0(p: S1(_p: None, opt: None))
    assert(push_boxed(mut none_s).p.opt == None)
    let mut some_s = S0(p: S1(_p: None, opt: [1]))
    assert(push_boxed(mut some_s).p.opt == [1, 7])
}
",
            expected_covered: 2,
            expected_required: 3,
            expected_misses: &[(10, 12)],
        },
    ];

    for case in cases {
        let dir = TempDir::new(
            case.name,
            &[
                ("incomplete.sisu", case.incomplete),
                ("complete.sisu", case.complete),
            ],
        );

        let inc_out = run_sisu(
            dir.path(),
            &[
                "verify",
                "--format",
                "json",
                "--all-coverage",
                "--min-coverage",
                "100",
                "incomplete.sisu",
            ],
        );
        assert_eq!(
            inc_out.status.code(),
            Some(1),
            "{} incomplete should fail coverage: {}",
            case.name,
            String::from_utf8_lossy(&inc_out.stdout)
        );
        let inc_lines = parse_json_lines(&inc_out.stdout);
        let inc_summary = inc_lines.last().expect("terminal verify_summary");
        assert_eq!(
            inc_summary["gates"]["coverage"], "fail",
            "{}: {inc_summary}",
            case.name
        );
        assert_eq!(
            inc_summary["counts"]["covered_points"], case.expected_covered,
            "{}: {inc_summary}",
            case.name
        );
        assert_eq!(
            inc_summary["counts"]["required_points"], case.expected_required,
            "{}: {inc_summary}",
            case.name
        );
        let got_misses = misses(&inc_lines);
        let want_misses: Vec<_> = case
            .expected_misses
            .iter()
            .map(|&(line, col)| ("optional_chain_none".to_owned(), line, col))
            .collect();
        assert_eq!(got_misses, want_misses, "{}: misses", case.name);

        let full_out = run_sisu(
            dir.path(),
            &[
                "verify",
                "--format",
                "json",
                "--all-coverage",
                "--min-coverage",
                "100",
                "complete.sisu",
            ],
        );
        assert_eq!(
            full_out.status.code(),
            Some(0),
            "{} complete should pass verify:\n{}",
            case.name,
            String::from_utf8_lossy(&full_out.stdout)
        );
        let full_lines = parse_json_lines(&full_out.stdout);
        let full_summary = full_lines.last().expect("terminal verify_summary");
        assert_eq!(
            full_summary["passed"], true,
            "{}: {full_summary}",
            case.name
        );
        assert_eq!(
            full_summary["gates"]["coverage"], "pass",
            "{}: {full_summary}",
            case.name
        );
        assert_eq!(
            full_summary["counts"]["coverage_pct"], 100.0,
            "{}: {full_summary}",
            case.name
        );
    }
}

/// GIVEN a valid program with 36 statements of a 240-step optional write chain
/// WHEN `sisu verify` compiles and runs it under `ASan` and `--rc-checks`
/// THEN verification exits 0 and passes without overflowing the stack
#[test]
fn verify_should_handle_deep_optional_write_chain_without_stack_overflow() {
    use std::fmt::Write as _;

    let path = ".next?".repeat(240);
    let mut stmts = String::new();
    for i in 1..=36 {
        let _ = writeln!(stmts, "    n?{path}.val = {i}");
    }
    let src = format!(
        "struct Node {{\n    val: i64\n    next: Node?\n}}\n\n\
         fn f(mut n: Node?) -> Node? {{\n{stmts}    n\n}}\n\n\
         @test\nfn deep_chain() {{\n    let mut none_n: Node? = None\n    assert(f(mut none_n) == None)\n    let mut one: Node? = Node(val: 0, next: None)\n    assert(f(mut one)?.val == 0)\n}}\n"
    );
    let dir = TempDir::new("deep_optional_chain", &[]);
    init_git_repo(dir.path());
    commit_file(dir.path(), "deep_chain.sisu", &src, "init");
    fs::write(dir.path().join("deep_chain.sisu"), format!("{src}// run\n"))
        .expect("updates deep_chain.sisu");

    let out = run_sisu(
        dir.path(),
        &["verify", "--format", "json", "deep_chain.sisu"],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "deep optional write chain should pass verify without stack overflow:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let lines = parse_json_lines(&out.stdout);
    let summary = lines.last().expect("terminal verify_summary");
    let want_asan = if cfg!(target_os = "linux") {
        "enabled"
    } else {
        "unsupported"
    };
    assert_eq!(summary["config"]["asan"], want_asan, "{summary}");
    assert_eq!(summary["gates"]["tests"], "pass", "{summary}");
    assert_eq!(summary["passed"], true, "{summary}");
}

/// GIVEN a user function containing a closure with an `if` branch and a nested closure with an `if`
///   branch, plus a closure inside `@test`
/// WHEN `sisu verify --all-coverage` runs with only one branch tested
/// THEN coverage fails and reports the missed closure branches while ignoring the `@test` closure
/// AND when tests cover every branch in both closures, `sisu verify` passes at 100%
#[test]
fn verify_should_track_branch_and_nested_coverage_in_closures() {
    let body = "\
fn classify(x: i64) -> i64 {
    let outer = (n: i64) => {
        let inner = (m: i64) => {
            if m > 10 {
                m
            } else {
                0
            }
        }
        if n > 0 {
            inner(n)
        } else {
            -1
        }
    }
    outer(x)
}

@test
fn partial_only() {
    let in_test = (v: i64) => if v > 0 { v } else { 0 }
    assert(in_test(1) == 1)
    assert(classify(20) == 20)
}
";
    let full = format!(
        "{body}\n@test\nfn cover_else_branches() {{\n    assert(classify(5) == 0)\n    assert(classify(-3) == -1)\n}}\n"
    );
    let dir = TempDir::new(
        "closure_verify_coverage",
        &[("partial.sisu", body), ("full.sisu", &full)],
    );

    let p_out = run_sisu(
        dir.path(),
        &[
            "verify",
            "--no-asan",
            "--all-coverage",
            "--format",
            "json",
            "partial.sisu",
        ],
    );
    assert_eq!(p_out.status.code(), Some(1), "{p_out:?}");
    let p_lines = parse_json_lines(&p_out.stdout);
    let p_misses = misses(&p_lines);
    assert!(
        p_misses
            .iter()
            .any(|(kind, line, _)| kind == "if_else" && *line == 6),
        "expected missed nested closure else branch at line 6: {p_misses:?}"
    );
    assert!(
        p_misses
            .iter()
            .any(|(kind, line, _)| kind == "if_else" && *line == 12),
        "expected missed outer closure else branch at line 12: {p_misses:?}"
    );
    assert!(
        !p_misses.iter().any(|(_, line, _)| *line >= 20),
        "closure inside @test must stay excluded from coverage: {p_misses:?}"
    );
    let p_summary = p_lines.last().expect("terminal verify_summary");
    assert_eq!(p_summary["gates"]["coverage"], "fail", "{p_summary}");

    let f_out = run_sisu(
        dir.path(),
        &[
            "verify",
            "--no-asan",
            "--all-coverage",
            "--format",
            "json",
            "full.sisu",
        ],
    );
    assert_eq!(f_out.status.code(), Some(0), "{f_out:?}");
    let f_lines = parse_json_lines(&f_out.stdout);
    let f_summary = f_lines.last().expect("terminal verify_summary");
    assert_eq!(f_summary["gates"]["coverage"], "pass", "{f_summary}");
    assert_eq!(f_summary["counts"]["coverage_pct"], 100.0, "{f_summary}");
    assert_eq!(f_summary["passed"], true, "{f_summary}");
}

/// GIVEN a valid test program verified when temp dir creation or linking fails
/// WHEN `sisu verify` runs with an invalid `TMPDIR` or a failing `cc` on `PATH`
/// THEN verification exits non-zero and marks the `tests` gate as failed
#[test]
fn verify_should_fail_tests_gate_when_linker_is_missing_or_fails() {
    use std::os::unix::fs::PermissionsExt;

    let src = "@test\nfn ok() { assert(1 == 1) }\n";
    let dir = TempDir::new("verify_bad_linker", &[("ok.sisu", src)]);

    let missing_tmp = dir.path().join("no_such_tmp");
    let out_tmp = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(dir.path())
        .env("TMPDIR", &missing_tmp)
        .args(["verify", "--no-asan", "--format", "json", "ok.sisu"])
        .output()
        .expect("runs sisu verify");
    assert_eq!(out_tmp.status.code(), Some(1), "{out_tmp:?}");
    let lines = parse_json_lines(&out_tmp.stdout);
    let summary = lines.last().expect("terminal summary");
    assert_eq!(summary["gates"]["check"], "pass", "{summary}");
    assert_eq!(summary["gates"]["tests"], "fail", "{summary}");

    let fake_bin = dir.path().join("fake_bin");
    fs::create_dir(&fake_bin).expect("creates fake_bin");
    let fake_cc = fake_bin.join("cc");
    // Pass `probe_linker` (`cc --version`), then fail the actual link invocation.
    fs::write(
        &fake_cc,
        "#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = \"--version\" ] && exit 0; done\nexit 1\n",
    )
    .expect("writes fake cc");
    fs::set_permissions(&fake_cc, fs::Permissions::from_mode(0o755))
        .expect("marks fake cc executable");
    let path_env = format!(
        "{}:{}",
        fake_bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let failed = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(dir.path())
        .env("PATH", path_env)
        .args(["verify", "--no-asan", "--format", "json", "ok.sisu"])
        .output()
        .expect("runs sisu verify with failing cc");
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    let failed_lines = parse_json_lines(&failed.stdout);
    let failed_summary = failed_lines.last().expect("terminal summary");
    assert_eq!(failed_summary["gates"]["tests"], "fail", "{failed_summary}");
}

/// GIVEN valid programs and CLI invocations with `/dev/full`, closed stdout, or `TMPDIR` errors
/// WHEN `sisu verify`, `sisu test`, `sisu run`, and `sisu --bogus-flag` run
/// THEN `coverage.rs` covers safe-method `IfSome` and `MutCall.setup`, `else if` branches cover
/// `mir/lower.rs`, and I/O / cache / temp-dir failures return non-zero cleanly
#[cfg(target_os = "linux")]
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "CLI coverage cases share one temporary directory and compiled fixtures"
)]
fn cli_should_cover_verify_safe_setup_dev_full_and_run_non_verbose_errors() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;

    let cov_src = "\
struct Box { n: i64 }
extend Box { fn get(self) -> i64 { self.n } }
fn bump(mut x: i64) { x += 1 }
fn idx() -> i64 { 0 }
fn exercise(o: Box?, mut xs: [i64], a: bool, b: bool) -> i64 {
    let v = o?.get() ?? 0
    bump(mut xs[idx()])
    let k = if a { 1 } else if b { 2 } else { 3 }
    v + k + xs[0]
}
@test
fn t() {
    let mut xs = [1]
    assert(exercise(Box(n: 5), mut xs, true, false) == 8)
    assert(exercise(None, mut xs, false, true) == 5)
    assert(exercise(None, mut xs, false, false) == 7)
}
";
    let dir = TempDir::new("cli_dev_full_and_cov", &[("cov.sisu", cov_src)]);
    let ok = run_sisu(
        dir.path(),
        &["verify", "--no-asan", "--format", "json", "cov.sisu"],
    );
    assert_eq!(ok.status.code(), Some(0), "{ok:?}");

    // `/dev/full` on stderr and stdout for `--bogus-flag`, `test`, `test --list`, `verify`, `run`.
    if let Ok(full_err) = fs::OpenOptions::new().write(true).open("/dev/full") {
        let bogus = sisu_cmd()
            .current_dir(dir.path())
            .arg("--bogus-flag")
            .stderr(Stdio::from(full_err))
            .output()
            .expect("runs bogus flag");
        assert!(!bogus.status.success());

        for args in [
            &["test", "--list", "cov.sisu"][..],
            &["test", "cov.sisu"],
            &["verify", "--no-asan", "cov.sisu"],
            &["verify", "--no-asan", "--format", "json", "cov.sisu"],
        ] {
            let f_out = fs::OpenOptions::new()
                .write(true)
                .open("/dev/full")
                .expect("opens /dev/full");
            let f_err = fs::OpenOptions::new()
                .write(true)
                .open("/dev/full")
                .expect("opens /dev/full");
            let res = sisu_cmd()
                .current_dir(dir.path())
                .args(args)
                .stdout(Stdio::from(f_out))
                .stderr(Stdio::from(f_err))
                .output()
                .expect("runs with /dev/full");
            assert!(!res.status.success(), "{args:?}");
        }
    }

    // Closed stdout pipe (`BrokenPipe`) on `sisu test --list`.
    let mut child = sisu_cmd()
        .current_dir(dir.path())
        .args(["test", "--list", "cov.sisu"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawns test --list");
    drop(child.stdout.take());
    let _ = child.wait().expect("waits for child");

    // Non-verbose `sisu run` with read-only cache dir and nonexistent `TMPDIR`.
    let run_src = "fn main() { print(1) }\n";
    let bad_src = "fn main() { let x: i64 = \"bad\" }\n";
    fs::write(dir.path().join("ok.sisu"), run_src).expect("writes ok.sisu");
    fs::write(dir.path().join("bad.sisu"), bad_src).expect("writes bad.sisu");
    let ro_cache = dir.path().join("ro_cache");
    fs::create_dir(&ro_cache).expect("creates ro_cache");
    fs::set_permissions(&ro_cache, fs::Permissions::from_mode(0o500)).expect("marks ro");
    let ro_out = sisu_cmd()
        .current_dir(dir.path())
        .env("XDG_CACHE_HOME", &ro_cache)
        .args(["run", "ok.sisu"])
        .output()
        .expect("runs with ro cache");
    assert_eq!(ro_out.status.code(), Some(0), "{ro_out:?}");
    let bad_tmp = dir.path().join("no_tmp");
    let tmp_out = sisu_cmd()
        .current_dir(dir.path())
        .env("XDG_CACHE_HOME", &ro_cache)
        .env("TMPDIR", &bad_tmp)
        .args(["run", "ok.sisu"])
        .output()
        .expect("runs with missing tmpdir");
    assert!(!tmp_out.status.success(), "{tmp_out:?}");
    let uncached_fail = sisu_cmd()
        .current_dir(dir.path())
        .env("XDG_CACHE_HOME", &ro_cache)
        .args(["run", "bad.sisu"])
        .output()
        .expect("runs bad.sisu uncached");
    assert!(!uncached_fail.status.success(), "{uncached_fail:?}");
    let verb_cache = dir.path().join("verb_cache");
    let verb_first = sisu_cmd()
        .current_dir(dir.path())
        .env("XDG_CACHE_HOME", &verb_cache)
        .args(["run", "-v", "ok.sisu"])
        .output()
        .expect("runs ok.sisu verbose cold");
    assert_eq!(verb_first.status.code(), Some(0), "{verb_first:?}");
    let verb_hit = sisu_cmd()
        .current_dir(dir.path())
        .env("XDG_CACHE_HOME", &verb_cache)
        .args(["run", "-v", "ok.sisu"])
        .output()
        .expect("runs ok.sisu verbose hit");
    assert_eq!(verb_hit.status.code(), Some(0), "{verb_hit:?}");
    let verb_ro = sisu_cmd()
        .current_dir(dir.path())
        .env("XDG_CACHE_HOME", &ro_cache)
        .args(["run", "-v", "ok.sisu"])
        .output()
        .expect("runs ok.sisu verbose ro cache");
    assert_eq!(verb_ro.status.code(), Some(0), "{verb_ro:?}");
    fs::set_permissions(&ro_cache, fs::Permissions::from_mode(0o700)).expect("restores perms");
}

/// GIVEN `@test` functions for an `if let` chain, an irrefutable clause, and a `while` chain
/// WHEN `sisu verify --format json` runs on them
/// THEN coverage reaches 100% with zero coverage misses
#[test]
fn verify_should_pass_full_coverage_on_let_chains_and_irrefutable_clauses() {
    let dir = TempDir::new(
        "let_chains_coverage",
        &[(
            "main.sisu",
            "\
enum Wrap {
    One(i64)
}

fn check_chain(o1: i64?, o2: i64?) -> i64 {
    if let a = o1 && a > 0 && let b = o2 {
        a + b
    } else {
        0
    }
}

fn check_irrefutable(flag: bool, w: Wrap) -> i64 {
    if flag && let One(n) = w {
        n
    } else {
        0
    }
}

fn sum_while(xs: [i64?]) -> i64 {
    let mut i = 0
    let mut total = 0
    while i < xs.len() && let v = xs[i] && v > 0 {
        total += v
        i += 1
    }
    total
}

@test
fn covers_all_let_chain_paths() {
    assert(check_chain(None, Some(1)) == 0)
    assert(check_chain(Some(-1), Some(1)) == 0)
    assert(check_chain(Some(2), None) == 0)
    assert(check_chain(Some(2), Some(3)) == 5)
    assert(check_irrefutable(false, Wrap.One(4)) == 0)
    assert(check_irrefutable(true, Wrap.One(4)) == 4)
    assert(sum_while([Some(1), Some(2), None]) == 3)
    assert(sum_while([Some(1), Some(-1)]) == 1)
    assert(sum_while([Some(1), Some(2)]) == 3)
}
",
        )],
    );
    let out = run_sisu(dir.path(), &["verify", "--format", "json", "main.sisu"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let lines = parse_json_lines(&out.stdout);
    assert!(
        misses(&lines).is_empty(),
        "unexpected coverage misses: {:?}",
        misses(&lines)
    );
    let summary = lines
        .iter()
        .find(|v| v["kind"] == "verify_summary")
        .expect("verify_summary line");
    assert_eq!(summary["gates"]["coverage"], "pass", "{summary:?}");
    assert_eq!(summary["counts"]["coverage_pct"], 100.0, "{summary:?}");
}
