//! Sharded data-fixture runner for black-box checker tests.
//!
//! Each `.check` file under `src/check/tests/cases/` holds a sequence of cases:
//!
//! ```text
//! === case <name> ===
//! [prelude: std]
//! [unused: keep]
//! [mode: checked | checked_with_prelude | front_end]
//! === source ===
//! <verbatim Sisu source>
//! === expect <kind> ===
//! <expected lines>
//! ```
//!
//! Keeping black-box cases out of Rust removes tens of thousands of lines from `sisuc --lib`
//! tests. Every case stays in `cargo test --lib` and pass 1 of `make mutation-test`.

use std::any::Any;
use std::collections::BTreeSet;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use super::generics::call_types;
use super::let_inference::local_type;
use super::*;

/// Registers every `.check` shard once, generating both `SHARDS` and one `#[test]` per shard.
macro_rules! shards {
    ($($fn_name:ident => $shard:literal),* $(,)?) => {
        /// The `.check` shard files that this module registers as runnable tests.
        const SHARDS: &[&str] = &[$($shard),*];
        $(
            #[test]
            fn $fn_name() {
                run_shard($shard);
            }
        )*
    };
}

/// Resets test thread-local state when dropped, even if a case panics.
struct ResetGuard;

impl Drop for ResetGuard {
    fn drop(&mut self) {
        PRELUDE.set(None);
        UNUSED.set(false);
    }
}

/// How a fixture case runs the front end.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Checked,
    CheckedWithPrelude,
    FrontEnd,
}

/// What a fixture case asserts about the checker output.
enum Expect {
    Clean,
    Codes(Vec<Wanted>),
    Errors(Vec<Wanted>),
    /// All diagnostic codes except `W0002` (`NeverReassigned`), matching `moves::codes_of`.
    DiagCodes(Vec<Code>),
    Diagnostic {
        code: Code,
        line: usize,
        col: usize,
        text: String,
        secondary: Vec<(usize, usize)>,
        no_fixes: bool,
    },
    Found(Vec<Found>),
    Tir(Vec<String>),
    CallTypes {
        callee: String,
        expected: Vec<String>,
    },
    LocalType {
        function: String,
        local: String,
        expected: String,
    },
    FrontEndCodes(Vec<Code>),
    FrontEndFound(Vec<Wanted>),
}

/// One parsed case from a `.check` shard.
struct Case {
    line: usize,
    name: String,
    prelude_std: bool,
    keep_unused: bool,
    mode: Mode,
    source: String,
    expect: Expect,
}

/// Parses `line:col` into 1-based `(line, col)`.
fn parse_pos(text: &str, ctx: &str) -> (usize, usize) {
    let (l, c) = text
        .split_once(':')
        .unwrap_or_else(|| panic!("{ctx}: expected `line:col`, found `{text}`"));
    let line = l
        .parse()
        .unwrap_or_else(|_| panic!("{ctx}: invalid line `{l}`"));
    let col = c
        .parse()
        .unwrap_or_else(|_| panic!("{ctx}: invalid column `{c}`"));
    (line, col)
}

/// Parses a diagnostic code such as `E0032` or `W0001`.
fn parse_code(text: &str, ctx: &str) -> Code {
    Code::parse(text).unwrap_or_else(|| panic!("{ctx}: unknown diagnostic code `{text}`"))
}

/// Parses lines of `<CODE> <line>:<col>`.
fn parse_wanted_lines(body: &str, ctx: &str) -> Vec<Wanted> {
    body.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let mut parts = l.split_whitespace();
            let code = parts
                .next()
                .unwrap_or_else(|| panic!("{ctx}: missing code in `{l}`"));
            let pos = parts
                .next()
                .unwrap_or_else(|| panic!("{ctx}: missing position in `{l}`"));
            assert!(parts.next().is_none(), "{ctx}: unexpected extra text `{l}`");
            (parse_code(code, ctx), parse_pos(pos, ctx))
        })
        .collect()
}

/// Parses lines of `<CODE>`.
fn parse_code_lines(body: &str, ctx: &str) -> Vec<Code> {
    body.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let trimmed = l.trim();
            assert!(
                !trimmed.contains(char::is_whitespace),
                "{ctx}: unexpected extra text `{l}`"
            );
            parse_code(trimmed, ctx)
        })
        .collect()
}

/// Parses a `diagnostic` expectation block.
fn parse_diagnostic_expect(body: &str, ctx: &str) -> Expect {
    let mut lines = body.lines().filter(|l| !l.trim().is_empty());
    let first = lines
        .next()
        .unwrap_or_else(|| panic!("{ctx}: `diagnostic` expects a primary line"));
    let (code_str, rest) = first
        .split_once(' ')
        .unwrap_or_else(|| panic!("{ctx}: invalid diagnostic line `{first}`"));
    let (pos_str, json_text) = rest
        .split_once(' ')
        .unwrap_or_else(|| panic!("{ctx}: missing span text in `{first}`"));
    let code = parse_code(code_str, ctx);
    let (line, col) = parse_pos(pos_str, ctx);
    let text: String = serde_json::from_str(json_text)
        .unwrap_or_else(|e| panic!("{ctx}: invalid JSON span text `{json_text}`: {e}"));
    let mut secondary = Vec::new();
    let mut no_fixes = false;
    for extra in lines {
        if let Some(sec) = extra.strip_prefix("secondary:") {
            for tok in sec.split_whitespace() {
                secondary.push(parse_pos(tok, ctx));
            }
        } else if extra == "no-fixes" {
            assert!(!no_fixes, "{ctx}: duplicate `no-fixes` directive");
            no_fixes = true;
        } else {
            panic!("{ctx}: unknown diagnostic directive `{extra}`");
        }
    }
    Expect::Diagnostic {
        code,
        line,
        col,
        text,
        secondary,
        no_fixes,
    }
}

/// Parses a `found` expectation block (`<CODE> <line>:<col> [| <s1> <s2> ...]`).
fn parse_found_lines(body: &str, ctx: &str) -> Vec<Found> {
    body.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let (head, tail) = match l.split_once('|') {
                Some((h, t)) => (h.trim(), Some(t)),
                None => (l.trim(), None),
            };
            let mut parts = head.split_whitespace();
            let code = parts
                .next()
                .unwrap_or_else(|| panic!("{ctx}: missing code in `{l}`"));
            let pos = parts
                .next()
                .unwrap_or_else(|| panic!("{ctx}: missing position in `{l}`"));
            assert!(parts.next().is_none(), "{ctx}: unexpected extra text `{l}`");
            let secondary =
                tail.map_or_default(|t| t.split_whitespace().map(|p| parse_pos(p, ctx)).collect());
            (parse_code(code, ctx), parse_pos(pos, ctx), secondary)
        })
        .collect()
}

/// Parses the `=== expect <kind> ===` header and its body lines.
fn parse_expect(header: &str, body: &str, ctx: &str) -> Expect {
    if header == "clean" {
        assert!(
            body.trim().is_empty(),
            "{ctx}: `clean` expects no body lines, found `{body}`"
        );
        Expect::Clean
    } else if header == "codes" {
        Expect::Codes(parse_wanted_lines(body, ctx))
    } else if header == "errors" {
        Expect::Errors(parse_wanted_lines(body, ctx))
    } else if header == "diag-codes" {
        Expect::DiagCodes(parse_code_lines(body, ctx))
    } else if header == "diagnostic" {
        parse_diagnostic_expect(body, ctx)
    } else if header == "found" {
        Expect::Found(parse_found_lines(body, ctx))
    } else if header == "tir" {
        let parts: Vec<String> = body
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                serde_json::from_str(l)
                    .unwrap_or_else(|e| panic!("{ctx}: invalid JSON string `{l}`: {e}"))
            })
            .collect();
        assert!(
            !parts.is_empty(),
            "{ctx}: `tir` expects at least one string"
        );
        Expect::Tir(parts)
    } else if let Some(callee) = header.strip_prefix("call-types ") {
        let expected: Vec<String> = serde_json::from_str(body.trim())
            .unwrap_or_else(|e| panic!("{ctx}: invalid call-types JSON `{body}`: {e}"));
        Expect::CallTypes {
            callee: callee.to_owned(),
            expected,
        }
    } else if let Some(rest) = header.strip_prefix("local-type ") {
        let mut parts = rest.split_whitespace();
        let function = parts
            .next()
            .unwrap_or_else(|| panic!("{ctx}: missing function in `{header}`"));
        let local = parts
            .next()
            .unwrap_or_else(|| panic!("{ctx}: missing local in `{header}`"));
        assert!(parts.next().is_none(), "{ctx}: extra text in `{header}`");
        let expected = body.trim();
        assert!(!expected.is_empty(), "{ctx}: missing expected local type");
        Expect::LocalType {
            function: function.to_owned(),
            local: local.to_owned(),
            expected: expected.to_owned(),
        }
    } else if header == "front-end-codes" {
        Expect::FrontEndCodes(parse_code_lines(body, ctx))
    } else if header == "front-end-found" {
        Expect::FrontEndFound(parse_wanted_lines(body, ctx))
    } else {
        panic!("{ctx}: unknown expectation kind `{header}`");
    }
}

/// Rejects directives that the case's mode or expectation kind would silently ignore.
fn validate_directives(
    mode: Mode,
    mode_set: bool,
    prelude_std: bool,
    keep_unused: bool,
    expect: &Expect,
    ctx: &str,
) {
    assert!(
        mode == Mode::Checked || (!prelude_std && !keep_unused),
        "{ctx}: `prelude:` and `unused:` apply only to `mode: checked`"
    );
    match expect {
        Expect::FrontEndCodes(_) | Expect::FrontEndFound(_) => {
            assert!(
                (!mode_set || mode == Mode::FrontEnd) && !prelude_std && !keep_unused,
                "{ctx}: front-end expectations accept only `mode: front_end`"
            );
        }
        Expect::Found(_) | Expect::CallTypes { .. } | Expect::LocalType { .. } => {
            assert!(
                !mode_set || mode == Mode::Checked,
                "{ctx}: this expectation kind runs only under `mode: checked`"
            );
        }
        Expect::Clean
        | Expect::Codes(_)
        | Expect::Errors(_)
        | Expect::DiagCodes(_)
        | Expect::Diagnostic { .. }
        | Expect::Tir(_) => {}
    }
}

/// Parses every case from a `.check` fixture text.
fn parse_cases(file: &str, text: &str) -> Vec<Case> {
    let mut cases = Vec::new();
    let mut seen = BTreeSet::new();
    let mut offset = 0usize;
    let bytes = text.as_bytes();
    while offset < bytes.len() {
        while offset < bytes.len() && bytes[offset] == b'\n' {
            offset += 1;
        }
        if offset >= bytes.len() {
            break;
        }
        let line = 1 + text[..offset].bytes().filter(|&b| b == b'\n').count();
        let ctx = format!("{file}:{line}");
        let rest = &text[offset..];
        let Some(head_end) = rest.find('\n') else {
            panic!("{ctx}: truncated case header `{rest}`");
        };
        let header = &rest[..head_end];
        let name = header
            .strip_prefix("=== case ")
            .and_then(|s| s.strip_suffix(" ==="))
            .unwrap_or_else(|| panic!("{ctx}: expected `=== case <name> ===`, found `{header}`"));
        assert!(
            seen.insert(name.to_owned()),
            "{ctx}: duplicate case `{name}`"
        );

        let mut pos = offset + head_end + 1;
        let mut prelude_std = false;
        let mut keep_unused = false;
        let mut mode = Mode::Checked;
        let mut mode_set = false;
        loop {
            let line_rest = &text[pos..];
            let nl = line_rest
                .find('\n')
                .unwrap_or_else(|| panic!("{ctx}: missing `=== source ===` in `{name}`"));
            let dir = &line_rest[..nl];
            pos += nl + 1;
            if dir == "=== source ===" {
                break;
            }
            match dir {
                "prelude: std" => prelude_std = true,
                "unused: keep" => keep_unused = true,
                "mode: checked" => {
                    mode = Mode::Checked;
                    mode_set = true;
                }
                "mode: checked_with_prelude" => {
                    mode = Mode::CheckedWithPrelude;
                    mode_set = true;
                }
                "mode: front_end" => {
                    mode = Mode::FrontEnd;
                    mode_set = true;
                }
                _ => panic!("{ctx}: unknown directive `{dir}` in `{name}`"),
            }
        }

        // Source spans from `pos` up to the `\n=== expect ` sentinel (or `=== expect ` at `pos`).
        let (source, expect_start) = if text[pos..].starts_with("=== expect ") {
            (String::new(), pos)
        } else if let Some(rel) = text[pos..].find("\n=== expect ") {
            (text[pos..pos + rel].to_owned(), pos + rel + 1)
        } else {
            panic!("{ctx}: missing `=== expect ... ===` in `{name}`");
        };

        let expect_rest = &text[expect_start..];
        let exp_nl = expect_rest.find('\n').unwrap_or(expect_rest.len());
        let exp_header = &expect_rest[..exp_nl];
        let exp_kind = exp_header
            .strip_prefix("=== expect ")
            .and_then(|s| s.strip_suffix(" ==="))
            .unwrap_or_else(|| panic!("{ctx}: invalid expect header `{exp_header}` in `{name}`"));

        let body_start = (expect_start + exp_nl + 1).min(text.len());
        let (body, next_offset) = if text[body_start..].starts_with("=== case ") {
            ("", body_start)
        } else if let Some(rel) = text[body_start..].find("\n=== case ") {
            (&text[body_start..body_start + rel], body_start + rel + 1)
        } else {
            (&text[body_start..], text.len())
        };

        let case_ctx = format!("{ctx} ({name})");
        let expect = parse_expect(exp_kind, body, &case_ctx);
        validate_directives(mode, mode_set, prelude_std, keep_unused, &expect, &case_ctx);
        cases.push(Case {
            line,
            name: name.to_owned(),
            prelude_std,
            keep_unused,
            mode,
            source,
            expect,
        });
        offset = next_offset;
    }
    assert!(!cases.is_empty(), "{file}: shard holds no cases");
    cases
}

/// Checks `(code, pos)` expectations and whether an error withholds the `tir`.
fn check_wanted(
    program_is_none: bool,
    got: &[Wanted],
    expected: &[Wanted],
    failed: bool,
) -> Option<String> {
    if got != expected {
        Some(format!("found {got:?}, wanted {expected:?}"))
    } else if program_is_none != failed {
        Some(format!(
            "program.is_none() is {program_is_none}, wanted {failed}"
        ))
    } else {
        None
    }
}

/// Checks a `diagnostic` expectation against `program_is_none` and `ds`.
#[expect(
    clippy::too_many_arguments,
    reason = "checks all fields of one diagnostic expectation directly"
)]
fn check_diagnostic(
    src: &str,
    program_is_none: bool,
    ds: &[Diagnostic],
    code: Code,
    pos: (usize, usize),
    text: &str,
    secondary: &[(usize, usize)],
    no_fixes: bool,
) -> Option<String> {
    if ds.len() == 1 {
        let d = &ds[0];
        let failed = code.severity() == Severity::Error;
        let span = d.span();
        let got_pos = at(src, span);
        let got_text = &src[span.range()];
        let got_sec: Vec<_> = d.secondary().iter().map(|(s, _)| at(src, *s)).collect();
        if d.code() != code {
            Some(format!("found code {:?}, wanted {code:?}", d.code()))
        } else if program_is_none != failed {
            Some(format!(
                "program.is_none() is {program_is_none}, wanted {failed}"
            ))
        } else if got_pos != pos || got_text != text {
            Some(format!(
                "found ({got_pos:?}, {got_text:?}), wanted ({pos:?}, {text:?})"
            ))
        } else if got_sec != secondary {
            Some(format!("found secondary {got_sec:?}, wanted {secondary:?}"))
        } else if no_fixes && !d.fixes().is_empty() {
            Some(format!("expected no fixes, found {}", d.fixes().len()))
        } else {
            None
        }
    } else {
        Some(format!("expected 1 diagnostic, found {}: {ds:?}", ds.len()))
    }
}

/// Evaluates one case and returns `Some(reason)` when it fails.
fn check_case(case: &Case) -> Option<String> {
    let _reset = ResetGuard;
    PRELUDE.set(case.prelude_std.then_some(PRELUDE_SOURCE));
    UNUSED.set(case.keep_unused);
    let src = &case.source;

    match &case.expect {
        Expect::Clean => {
            let (program, ds) = run_mode(case.mode, src);
            if !ds.is_empty() {
                Some(format!("expected clean, found {ds:?}"))
            } else if program.is_none() {
                Some("expected clean program with tir, got None".to_owned())
            } else {
                None
            }
        }
        Expect::Codes(expected) => {
            let (program, ds) = run_mode(case.mode, src);
            let got: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
            let failed = expected
                .iter()
                .any(|(c, _)| c.severity() == Severity::Error);
            check_wanted(program.is_none(), &got, expected, failed)
        }
        Expect::Errors(expected) => {
            let (program, ds) = run_mode(case.mode, src);
            let got = errors(src, &ds);
            check_wanted(program.is_none(), &got, expected, !expected.is_empty())
        }
        Expect::DiagCodes(expected) => {
            let (_, ds) = run_mode(case.mode, src);
            let got: Vec<_> = ds
                .iter()
                .map(Diagnostic::code)
                .filter(|&c| c != Code::NeverReassigned)
                .collect();
            (got != *expected).then(|| format!("found {got:?}, wanted {expected:?}"))
        }
        Expect::Diagnostic {
            code,
            line,
            col,
            text,
            secondary,
            no_fixes,
        } => {
            let (program, ds) = run_mode(case.mode, src);
            check_diagnostic(
                src,
                program.is_none(),
                &ds,
                *code,
                (*line, *col),
                text,
                secondary,
                *no_fixes,
            )
        }
        Expect::Found(expected) => {
            let got = found(src);
            (got != *expected).then(|| format!("found {got:?}, wanted {expected:?}"))
        }
        Expect::Tir(parts) => {
            let (program, ds) = run_mode(case.mode, src);
            if !ds.is_empty() {
                Some(format!("expected clean tir, found {ds:?}"))
            } else if let Some(program) = program {
                let printed = program.to_string();
                parts
                    .iter()
                    .find(|p| !printed.contains(p.as_str()))
                    .map(|p| format!("missing `{p}` in tir:\n{printed}"))
            } else {
                Some("expected tir program, got None".to_owned())
            }
        }
        Expect::CallTypes { callee, expected } => {
            let got = call_types(src, callee);
            (got != *expected)
                .then(|| format!("call_types({callee}) = {got:?}, wanted {expected:?}"))
        }
        Expect::LocalType {
            function,
            local,
            expected,
        } => {
            let got = local_type(src, function, local);
            (got != *expected)
                .then(|| format!("local_type({function}, {local}) = {got:?}, wanted {expected:?}"))
        }
        Expect::FrontEndCodes(expected) => {
            let got = front_end_codes(src);
            (got != *expected).then(|| format!("found {got:?}, wanted {expected:?}"))
        }
        Expect::FrontEndFound(expected) => {
            let got = front_end_found(src);
            (got != *expected).then(|| format!("found {got:?}, wanted {expected:?}"))
        }
    }
}

/// Runs the requested front-end entry point for a fixture case.
fn run_mode(mode: Mode, src: &str) -> (Option<tir::Program>, Vec<Diagnostic>) {
    match mode {
        Mode::Checked => checked(src),
        Mode::CheckedWithPrelude => checked_with(PRELUDE_SOURCE, src),
        Mode::FrontEnd => crate::front_end::front_end(src),
    }
}

/// Formats a caught panic payload into a readable message.
fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(msg) = payload.downcast_ref::<&str>() {
        (*msg).to_owned()
    } else if let Some(msg) = payload.downcast_ref::<String>() {
        msg.clone()
    } else {
        "non-string panic payload".to_owned()
    }
}

/// Runs every case in `text` (from `file`) and returns one message for each failing case.
fn run_text(file: &str, text: &str) -> Vec<String> {
    let cases = parse_cases(file, text);
    let mut red = Vec::new();
    for case in &cases {
        match catch_unwind(AssertUnwindSafe(|| check_case(case))) {
            Ok(None) => {}
            Ok(Some(why)) => red.push(format!("{file}:{} `{}`: {why}", case.line, case.name)),
            Err(payload) => red.push(format!(
                "{file}:{} `{}`: panicked: {}",
                case.line,
                case.name,
                panic_message(payload.as_ref())
            )),
        }
    }
    red
}

/// Runs every case in `src/check/tests/cases/<shard>.check`.
fn run_shard(shard: &str) {
    let rel = format!("src/check/tests/cases/{shard}.check");
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(&rel);
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{} should be readable: {e}", path.display()));
    let red = run_text(&rel, &text);
    assert!(
        red.is_empty(),
        "{} red cases in {rel}:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn every_check_case_file_should_be_registered() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/check/tests/cases");
    if !dir.exists() {
        assert!(SHARDS.is_empty(), "cases directory missing for {SHARDS:?}");
        return;
    }
    let mut on_disk = BTreeSet::new();
    for entry in fs::read_dir(&dir).expect("cases directory should be readable") {
        let path = entry.expect("entry should be readable").path();
        assert!(
            path.is_file() && path.extension().is_some_and(|ext| ext == "check"),
            "unexpected entry in cases directory: {}",
            path.display()
        );
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .expect("shard name should be UTF-8")
            .to_owned();
        on_disk.insert(stem);
    }
    let registered: BTreeSet<String> = SHARDS.iter().map(|&s| s.to_owned()).collect();
    assert_eq!(on_disk, registered, "shard list should match cases/");
}

#[test]
fn fixture_runner_should_pass_each_expectation_kind() {
    let passing = "\
=== case clean_ok ===
=== source ===
fn main() {}
=== expect clean ===
=== case codes_ok ===
=== source ===
fn main() { let x: bool = 1 }
=== expect codes ===
E0032 1:27
=== case errors_ok ===
mode: checked_with_prelude
=== source ===
fn main() { let x: bool = 1 }
=== expect errors ===
E0032 1:27
=== case diag_codes_ok ===
=== source ===
fn main() { let x: bool = 1 }
=== expect diag-codes ===
E0032
=== case diagnostic_ok ===
=== source ===
fn main() {}
fn main() {}
=== expect diagnostic ===
E0034 2:4 \"main\"
secondary: 1:4
no-fixes
=== case found_ok ===
=== source ===
fn main() {}
fn main() {}
=== expect found ===
E0034 2:4 | 1:4
=== case tir_ok ===
=== source ===
fn main() { let x = 1 }
=== expect tir ===
\"(let x#0 1)\"
=== case call_types_ok ===
=== source ===
fn id<T>(x: T) -> T { x }
fn main() { let _ = id(1) }
=== expect call-types id ===
[\"i64\", \"i64\"]
=== case local_type_ok ===
=== source ===
fn main() { let n = 2; let b: u8 = n; print(b) }
=== expect local-type main n ===
u8
=== case front_end_codes_ok ===
mode: front_end
=== source ===
fn main() { let x: bool = 1 }
=== expect front-end-codes ===
E0032
=== case front_end_found_ok ===
mode: front_end
=== source ===
fn main() { let x: bool = 1 }
=== expect front-end-found ===
E0032 1:27
";
    let ok_red = run_text("inline", passing);
    assert!(ok_red.is_empty(), "{ok_red:?}");
}

#[test]
fn fixture_runner_should_fail_each_expectation_kind() {
    let failing = "\
=== case bad_clean ===
=== source ===
fn main() { let x: bool = 1 }
=== expect clean ===
=== case bad_codes ===
=== source ===
fn main() {}
=== expect codes ===
E0032 1:1
=== case bad_errors ===
mode: checked_with_prelude
=== source ===
fn main() {}
=== expect errors ===
E0032 1:1
=== case bad_diag_codes_warning ===
=== source ===
fn main() {
    return
    print(1)
}
=== expect diag-codes ===
=== case bad_diagnostic ===
=== source ===
fn main() {}
fn main() {}
=== expect diagnostic ===
E0034 2:4 \"other\"
secondary: 1:4
=== case bad_no_fixes ===
=== source ===
fn main() {
    let n = 0
    n = 1
}
=== expect diagnostic ===
E0001 3:5 \"n = 1\"
secondary: 2:9
no-fixes
=== case bad_found ===
=== source ===
fn main() {}
fn main() {}
=== expect found ===
E0034 2:4 | 1:1
=== case bad_tir ===
=== source ===
fn main() { let x = 1 }
=== expect tir ===
\"(let x#0 2)\"
=== case bad_call_types ===
=== source ===
fn id<T>(x: T) -> T { x }
fn main() { let _ = id(1) }
=== expect call-types id ===
[\"u8\", \"u8\"]
=== case bad_local_type ===
=== source ===
fn main() { let n = 2; let b: u8 = n; print(b) }
=== expect local-type main n ===
i64
=== case bad_front_end_codes ===
mode: front_end
=== source ===
fn main() {}
=== expect front-end-codes ===
E0032
=== case bad_front_end_found ===
mode: front_end
=== source ===
fn main() {}
=== expect front-end-found ===
E0032 1:1
";
    let red = run_text("inline", failing);
    assert_eq!(red.len(), 12, "{red:?}");
    for name in [
        "bad_clean",
        "bad_codes",
        "bad_errors",
        "bad_diag_codes_warning",
        "bad_diagnostic",
        "bad_no_fixes",
        "bad_found",
        "bad_tir",
        "bad_call_types",
        "bad_local_type",
        "bad_front_end_codes",
        "bad_front_end_found",
    ] {
        assert!(
            red.iter().any(|msg| msg.contains(name)),
            "missing failure for `{name}` in {red:?}"
        );
    }
}

#[test]
fn fixture_runner_should_name_panicking_cases_and_continue() {
    let text = "\
=== case panic_call_types ===
prelude: std
unused: keep
=== source ===
fn id<T>(x: T) -> T { x }
fn main() { let x: bool = id(1) }
=== expect call-types id ===
[\"i64\", \"i64\"]
=== case panic_local_type ===
=== source ===
fn main() { let n: bool = 2 }
=== expect local-type main n ===
bool
=== case panic_syntax_error ===
=== source ===
fn main( {
=== expect codes ===
=== case after_panics_clean ===
=== source ===
fn main() { let x: bool = 1 }
=== expect clean ===
";
    let red = run_text("inline", text);
    assert_eq!(red.len(), 4, "{red:?}");
    for name in [
        "panic_call_types",
        "panic_local_type",
        "panic_syntax_error",
        "after_panics_clean",
    ] {
        assert!(
            red.iter().any(|msg| msg.contains(name)),
            "missing failure for `{name}` in {red:?}"
        );
    }
    assert!(PRELUDE.get().is_none(), "PRELUDE should reset after panic");
    assert!(!UNUSED.get(), "UNUSED should reset after panic");
}

#[test]
fn fixture_parser_should_reject_malformed_shards() {
    let rows = [
        ("empty shard", ""),
        (
            "unknown directive",
            "=== case a ===\nunused: yes\n=== source ===\nfn main() {}\n=== expect clean ===\n",
        ),
        (
            "duplicate case name",
            "=== case a ===\n=== source ===\nfn main() {}\n=== expect clean ===\n\
             === case a ===\n=== source ===\nfn main() {}\n=== expect clean ===\n",
        ),
        (
            "missing expect",
            "=== case a ===\n=== source ===\nfn main() {}\n",
        ),
        (
            "unknown expectation kind",
            "=== case a ===\n=== source ===\nfn main() {}\n=== expect bogus ===\n",
        ),
        (
            "mode ignored by found",
            "=== case a ===\nmode: checked_with_prelude\n=== source ===\nfn main() {}\n=== expect found ===\n",
        ),
        (
            "mode ignored by call-types",
            "=== case a ===\nmode: front_end\n=== source ===\nfn main() {}\n=== expect call-types id ===\n[\"i64\"]\n",
        ),
        (
            "prelude ignored outside checked mode",
            "=== case a ===\nmode: checked_with_prelude\nprelude: std\n=== source ===\nfn main() {}\n=== expect errors ===\n",
        ),
        (
            "unused ignored outside checked mode",
            "=== case a ===\nmode: front_end\nunused: keep\n=== source ===\nfn main() {}\n=== expect front-end-codes ===\n",
        ),
        (
            "checked mode rejected on front-end expectation",
            "=== case a ===\nmode: checked\n=== source ===\nfn main() {}\n=== expect front-end-codes ===\n",
        ),
    ];
    for (row, text) in rows {
        assert!(
            catch_unwind(|| parse_cases("inline", text)).is_err(),
            "row `{row}` should panic in `parse_cases`"
        );
    }
}

shards! {
    aliases_01_cases_should_pass => "aliases_01",
    aliases_02_cases_should_pass => "aliases_02",
    aliases_limit_01_cases_should_pass => "aliases_limit_01",
    aliases_limit_02_cases_should_pass => "aliases_limit_02",
    aliases_limit_03_cases_should_pass => "aliases_limit_03",
    aliases_limit_04_cases_should_pass => "aliases_limit_04",
    aliases_limit_05_cases_should_pass => "aliases_limit_05",
    aliases_limit_06_cases_should_pass => "aliases_limit_06",
    aliases_limit_07_cases_should_pass => "aliases_limit_07",
    aliases_limit_08_cases_should_pass => "aliases_limit_08",
    aliases_limit_09_cases_should_pass => "aliases_limit_09",
    aliases_limit_10_cases_should_pass => "aliases_limit_10",
    aliases_limit_11_cases_should_pass => "aliases_limit_11",
    aliases_limit_12_cases_should_pass => "aliases_limit_12",
    aliases_limit_13_cases_should_pass => "aliases_limit_13",
    aliases_limit_14_cases_should_pass => "aliases_limit_14",
    aliases_limit_15_cases_should_pass => "aliases_limit_15",
    aliases_limit_16_cases_should_pass => "aliases_limit_16",
    aliases_limit_17_cases_should_pass => "aliases_limit_17",
    aliases_limit_18_cases_should_pass => "aliases_limit_18",
    any_01_cases_should_pass => "any_01",
    any_02_cases_should_pass => "any_02",
    any_edges_cases_should_pass => "any_edges",
    arrays_01_cases_should_pass => "arrays_01",
    arrays_02_cases_should_pass => "arrays_02",
    chars_cases_should_pass => "chars",
    conformances_01_cases_should_pass => "conformances_01",
    conformances_02_cases_should_pass => "conformances_02",
    conformances_03_cases_should_pass => "conformances_03",
    conformances_04_cases_should_pass => "conformances_04",
    constants_cases_should_pass => "constants",
    core_01_cases_should_pass => "core_01",
    core_02_cases_should_pass => "core_02",
    core_03_cases_should_pass => "core_03",
    enums_cases_should_pass => "enums",
    expectation_cases_should_pass => "expectation",
    failed_branches_01_cases_should_pass => "failed_branches_01",
    failed_branches_02_cases_should_pass => "failed_branches_02",
    failed_calls_cases_should_pass => "failed_calls",
    floats_cases_should_pass => "floats",
    generics_01_cases_should_pass => "generics_01",
    generics_02_cases_should_pass => "generics_02",
    generics_03_cases_should_pass => "generics_03",
    generics_04_cases_should_pass => "generics_04",
    generics_05_cases_should_pass => "generics_05",
    generics_06_cases_should_pass => "generics_06",
    generics_07_cases_should_pass => "generics_07",
    generics_08_cases_should_pass => "generics_08",
    generics_09_cases_should_pass => "generics_09",
    generics_10_cases_should_pass => "generics_10",
    generics_11_cases_should_pass => "generics_11",
    generics_12_cases_should_pass => "generics_12",
    generics_13_cases_should_pass => "generics_13",
    generics_14_cases_should_pass => "generics_14",
    integer_literals_cases_should_pass => "integer_literals",
    interfaces_01_cases_should_pass => "interfaces_01",
    interfaces_02_cases_should_pass => "interfaces_02",
    interfaces_03_cases_should_pass => "interfaces_03",
    interfaces_04_cases_should_pass => "interfaces_04",
    interfaces_05_cases_should_pass => "interfaces_05",
    interfaces_06_cases_should_pass => "interfaces_06",
    joins_01_cases_should_pass => "joins_01",
    joins_02_cases_should_pass => "joins_02",
    joins_03_cases_should_pass => "joins_03",
    let_else_cases_should_pass => "let_else",
    let_inference_01_cases_should_pass => "let_inference_01",
    let_inference_02_cases_should_pass => "let_inference_02",
    let_inference_03_cases_should_pass => "let_inference_03",
    let_open_cases_should_pass => "let_open",
    loop_condition_cases_should_pass => "loop_condition",
    misc_cases_should_pass => "misc",
    moves_01_cases_should_pass => "moves_01",
    moves_02_cases_should_pass => "moves_02",
    moves_03_cases_should_pass => "moves_03",
    mut_args_cases_should_pass => "mut_args",
    mut_self_cases_should_pass => "mut_self",
    no_copy_cases_should_pass => "no_copy",
    optionals_cases_should_pass => "optionals",
    patterns_cases_should_pass => "patterns",
    places_cases_should_pass => "places",
    poison_01_cases_should_pass => "poison_01",
    poison_02_cases_should_pass => "poison_02",
    poison_03_cases_should_pass => "poison_03",
    prelude_cases_should_pass => "prelude",
    ranges_01_cases_should_pass => "ranges_01",
    ranges_02_cases_should_pass => "ranges_02",
    recursion_cases_should_pass => "recursion",
    strings_cases_should_pass => "strings",
    structs_cases_should_pass => "structs",
    u8_cases_should_pass => "u8",
    unit_values_01_cases_should_pass => "unit_values_01",
    unit_values_02_cases_should_pass => "unit_values_02",
    unused_cases_should_pass => "unused",
    unused_names_cases_should_pass => "unused_names",
}
