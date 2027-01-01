//! Tests for `Error`, `Convert`, default interface method bodies, and `Result`'s `Error` bound.

use super::*;
use crate::diagnostic::Code;

/// Stand-ins used by later milestone 12 tasks.
#[expect(dead_code, reason = "Task 4 populates STAND_INS")]
pub(super) const STAND_INS: &[&str] = &[];

#[test]
fn language_name_should_be_reserved() {
    // GIVEN top-level declarations using `Error` or `Convert`
    // WHEN each program is checked
    // THEN each reports E0026 at the declared name
    let rows = [
        ("interface Error {}\nfn main() {}\n", (1, 11)),
        (
            "interface Convert<T> { fn convert(self) -> T }\nfn main() {}\n",
            (1, 11),
        ),
        ("enum Error { A }\nfn main() {}\n", (1, 6)),
    ];
    for (src, pos) in rows {
        codes(src, &[(Code::BuiltInName, pos)]);
    }
}

#[test]
fn default_body_outside_lang_should_stay_an_error() {
    // GIVEN a user interface requirement with a default method body
    // WHEN the program is checked
    // THEN the parser reports E0146 at the body brace
    let src = "interface I { fn m(self) -> i64 { 1 } }\nfn main() {}\n";
    let ds = crate::front_end::checked(src).1;
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::InterfaceBody);
    assert_eq!(at(src, ds[0].span()), (1, 33));
}

#[test]
fn result_without_an_error_type_should_report_the_unmet_bound() {
    // GIVEN the standard prelude
    with_prelude();
    // WHEN `Result` is filled with a non-`Error` type
    // THEN it reports one `NotConform` diagnostic at that type argument
    let bool_src = "fn f() -> Result<i64, bool> { Ok(1) }\nfn main() {}\n";
    codes(bool_src, &[(Code::NotConform, (1, 23))]);

    // WHEN `Result` is filled with move-only `MoveVal` and `MoveErr: NoCopy, Error`
    // THEN it checks clean
    let ok_src = "\
struct MoveVal: NoCopy {}
struct MoveErr: NoCopy, Error {
    fn to_string(self) -> string { \"m\" }
}
fn f() -> Result<MoveVal, MoveErr> { Ok(MoveVal()) }
fn main() {}
";
    let (_, ds) = checked(ok_src);
    assert!(ds.is_empty(), "{ds:?}");

    // WHEN `Result` is filled with a move-only type that does not conform to `Error`
    // THEN it reports one `NotConform` diagnostic at that type argument
    let err_src = "\
struct MoveNoErr: NoCopy {}
fn f() -> Result<i64, MoveNoErr> { Ok(1) }
fn main() {}
";
    codes(err_src, &[(Code::NotConform, (2, 23))]);
}

#[test]
fn error_conformance_should_get_the_default_source() {
    // GIVEN an enum conforming to `Error` without writing `source`, and `string`
    // WHEN `.source()` is called on each
    // THEN both check clean and return `(any Error)?`
    with_prelude();
    let src = "\
enum P: Error {
    A
}
fn f() -> (any Error)? {
    let a = P.A.source()
    let b = \"x\".source()
    let _ = a
    b
}
fn main() {
    let _ = f()
}
";
    let (program, ds) = checked(src);
    assert!(ds.is_empty(), "{ds:?}");
    let program = program.expect("program should check clean");
    let has_default = program.conformances.iter().any(|(iface, c)| {
        iface == program.lang.error && matches!(c.methods.first(), Some(tir::Meets::Default(_)))
    });
    assert!(
        has_default,
        "expected Meets::Default on P's Error conformance"
    );

    // GIVEN a turbofish call on the default `source` method
    // WHEN the program is checked
    // THEN each shape rejects the type arguments once
    let turbo_cases = [
        "enum P: Error { A }\nfn main() {\n    let _ = P.A.source<i64>()\n}\n",
        "fn main() {\n    let _ = \"x\".source<i64>()\n}\n",
        "fn main() {\n    let s: string? = Some(\"x\")\n    let _ = s?.source<i64>()\n}\n",
    ];
    for turbo in turbo_cases {
        let (_, ds) = checked(turbo);
        assert_eq!(ds.len(), 1, "{turbo}: {ds:?}");
        assert_eq!(ds[0].code(), Code::TypeArguments, "{turbo}: {ds:?}");
    }

    // GIVEN duplicate `extend P: Error` blocks
    // WHEN the program is checked
    // THEN it reports `ConformsTwice` without cascading `E0152`
    let dup = "\
enum P { A }
extend P: Error {}
extend P: Error {}
fn main() {}
";
    let (_, ds) = checked(dup);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::ConformsTwice);

    // GIVEN a field-style access to `source`
    // WHEN the program is checked
    // THEN E0057 stays intact on the receiver method name
    let as_field = "\
enum P: Error { A }
fn main() {
    let _ = P.A.source
}
";
    codes(as_field, &[(Code::MethodNotField, (3, 17))]);
}

#[test]
fn default_body_in_prelude_outside_lang_should_report_interface_body() {
    // GIVEN a prelude interface requirement with a default method body
    // WHEN the checker runs directly against that prelude
    // THEN it reports E0146 because the body is not in `lang.sisu`
    let prelude = prelude_program("interface I { fn m(self) -> i64 { 1 } }");
    let src = "fn main() {}\n";
    let (_, ds) = check_with_mode(
        &parse_ok(src),
        &prelude,
        src,
        &[],
        tir::CompileMode::Check,
        false,
    );
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::InterfaceBody);
}
