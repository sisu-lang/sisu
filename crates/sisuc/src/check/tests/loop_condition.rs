//! W0011: a `while` condition that nothing in the loop changes.

use super::*;

/// `fn f(n: i64)` with `lines` as its body, one to a line, then an empty `main`.
fn f(lines: &[&str]) -> String {
    let body: Vec<_> = lines.iter().map(|line| format!("    {line}")).collect();
    format!("fn f(n: i64) {{\n{}\n}}\nfn main() {{}}", body.join("\n"))
}

/// The parser keeps the loop with the format-spec error, and the checker sees only the parser's
/// list of it. The second loop has no error and still warns.
#[test]
fn while_should_not_warn_when_the_parser_reports_an_error_in_it() {
    let src = f(&[
        "while n > 0 {",
        "    print(\"{n:zz}\")",
        "}",
        "while n > 0 {",
        "    print(n)",
        "}",
    ]);
    let ds = crate::front_end::front_end(&src).1;
    let found: Vec<_> = ds.iter().map(|d| (d.code(), at(&src, d.span()))).collect();
    assert_eq!(
        found,
        [
            (Code::UnsupportedFormatSpec, (3, 18)),
            (Code::UnchangedLoopCondition, (5, 11)),
        ]
    );
}
