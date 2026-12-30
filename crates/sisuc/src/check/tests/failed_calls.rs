//! A failed call whose callee fixes its result type is typed poison: the code that uses the
//! value reports a mismatch with that type. A callee whose result an argument decides stays
//! `Error`, as does a call that fails its block bound.

use super::*;
use Code::{ArgumentCount, Mismatch, NoValue, PrintArgument, UnknownType};

/// The declarations `decls`, then a function `f` whose body is the statement `body`, then `main`.
fn program(decls: &str, body: &str) -> String {
    program_in(decls, "f()", body)
}

/// `program`, where the function is `fn header { body }`.
fn program_in(decls: &str, header: &str, body: &str) -> String {
    format!("{decls}\nfn {header} {{\n    {body}\n}}\nfn main() {{}}")
}

#[test]
fn a_built_in_method_with_the_wrong_count_should_keep_its_result_type() {
    for (row, body) in [
        ("array", "let xs = [1]\n    let s: string = xs.len(1)"),
        ("string", "let t = \"a\"\n    let s: string = t.len(1)"),
        ("number", "let x = 1.5\n    let s: string = x.sqrt(1)"),
    ] {
        let src = program("fn pad() {}", body);
        let found: Vec<_> = diags(&src).iter().map(Diagnostic::code).collect();
        assert_eq!(found, [ArgumentCount, Mismatch], "row `{row}`");
    }
}

#[test]
fn a_prelude_function_with_the_wrong_count_should_keep_its_result_type() {
    for (row, body, wanted) in [
        (
            "read_line",
            "let n: i64 = read_line(1)",
            [ArgumentCount, Mismatch],
        ),
        (
            "panic",
            "let s: string = panic(\"a\", \"b\")",
            [ArgumentCount, NoValue],
        ),
        (
            "print",
            "let s: string = print(1, 2)",
            [PrintArgument, NoValue],
        ),
    ] {
        let src = program("fn pad() {}", body);
        let found: Vec<_> = diags(&src).iter().map(Diagnostic::code).collect();
        assert_eq!(found, wanted, "row `{row}`");
    }
}

#[test]
fn a_function_with_a_broken_result_type_should_stay_error_when_it_fails() {
    let decls = "fn g(n: i64) -> Nope { panic(\"no\") }";
    let src = program(decls, "let s: string = g(1, 2)");
    let found: Vec<_> = diags(&src).iter().map(Diagnostic::code).collect();
    assert_eq!(found, [UnknownType, ArgumentCount]);
}

/// GIVEN a local and a method of one name, and a call of that name with a value of the class
/// WHEN the checker reports the call
/// THEN it says that the name is a method and keeps the fix, because the hint comes first
#[test]
fn a_call_of_a_local_that_is_also_a_method_should_offer_the_method() {
    let src = "struct Num {\n    fn value(self) -> i64 {\n        1\n    }\n}\nfn f(value: i64, n: Num) {\n    value(n)\n}\nfn main() {}";
    let d = diagnostic(src, Code::MethodAsFunction, (7, 5, "value"), &[]);
    assert_eq!(
        applied(src, &d),
        "struct Num {\n    fn value(self) -> i64 {\n        1\n    }\n}\nfn f(value: i64, n: Num) {\n    n.value()\n}\nfn main() {}"
    );
}
