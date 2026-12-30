//! W0010: a function or a method that calls itself on every path.

use super::*;

fn warns(src: &str, name: (usize, usize, &str), calls: &[(usize, usize)]) {
    diagnostic(src, Code::UnconditionalRecursion, name, calls);
}

/// The `else` block of a `let ... else` runs on a failed test only, so a call there is no
/// unconditional call; a call in the value runs on every path.
#[test]
fn let_else_should_warn_only_for_a_call_in_its_value() {
    let src = |line: &str| {
        format!("fn f(o: i64?) -> i64? {{\n    {line}\n    Some(v)\n}}\nfn main() {{}}")
    };
    assert_eq!(diags(&src("let v = o else { return f(o) }")), Vec::new());
    warns(
        &src("let v = f(o) else { return None }"),
        (1, 4, "f"),
        &[(2, 13)],
    );
}
