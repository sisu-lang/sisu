//! Tests for `Error`, `Convert`, default interface method bodies, and `Result`'s `Error` bound.

use super::*;
use crate::diagnostic::Code;

/// Stand-ins used by later milestone 12 tasks until `IoError`, `read_file`, and `write_file`
/// land in the prelude.
pub(super) const STAND_INS: &[&str] = &[
    "enum IoError: Error {\n    NotFound(path: string)\n}\n",
    "extend IoError: Convert<string> {\n    fn convert(self) -> string {\n        self.to_string()\n    }\n}\n",
    "fn read_file(path: string) -> string | IoError {\n    Err(IoError.NotFound(path: path))\n}\n",
    "fn write_file(path: string, text: string) -> unit | IoError {\n    Err(IoError.NotFound(path: path))\n}\n",
];

#[test]
fn language_name_should_be_reserved() {
    // GIVEN top-level declarations using `Error`, `Convert`, `IoError`, or `read_file`
    // WHEN each program is checked
    // THEN each reports E0026 or E0034 at the declared name, while a variant named `IoError` stays valid
    with_prelude();
    let rows = [
        ("interface Error {}\nfn main() {}\n", Code::BuiltInName, (1, 11)),
        (
            "interface Convert<T> { fn convert(self) -> T }\nfn main() {}\n",
            Code::BuiltInName,
            (1, 11),
        ),
        ("enum Error { A }\nfn main() {}\n", Code::BuiltInName, (1, 6)),
        (
            "enum IoError {}\nfn main() {}\n",
            Code::BuiltInName,
            (1, 6),
        ),
        (
            "fn read_file() {}\nfn main() {}\n",
            Code::DefinedTwice,
            (1, 4),
        ),
    ];
    for (src, code, pos) in rows {
        codes(src, &[(code, pos)]);
    }
    let (_, ds) = checked("enum AppError {\n    IoError(IoError)\n}\nfn main() {}\n");
    assert!(ds.is_empty(), "{ds:?}");
}

#[test]
fn prelude_file_intrinsics_should_not_be_callable_by_user() {
    // GIVEN user code outside the prelude
    with_prelude();
    // WHEN it calls `file_read`, `file_write`, `file_text`, or `file_reason`
    // THEN each reports E0035 (FunctionNotFound)
    for call in [
        "file_read(\"a\")",
        "file_write(\"a\", \"b\")",
        "file_text()",
        "file_reason()",
    ] {
        let src = format!("fn main() {{\n    let _ = {call}\n}}\n");
        codes(&src, &[(Code::FunctionNotFound, (2, 13))]);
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

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table covers every valid and rejected result-type row"
)]
fn result_type_should_report_its_row() {
    // GIVEN the standard prelude and the `IoError` stand-in
    with_prelude();
    let stand_ins = STAND_INS.join("\n");
    let wrap = |decls: &str, ret: &str| {
        format!("{stand_ins}\n{decls}fn f() -> {ret} {{ panic(\"no\") }}\nfn main() {{}}\n")
    };
    let clean_rows = [
        ("", "i64 | string"),
        ("", "IoError | IoError"),
        ("", "unit | IoError"),
        ("", "i64? | IoError"),
        ("", "(i64 | IoError)?"),
        (
            "enum A: Error { X }\nenum B: Error { Y }\n",
            "(i64 | A) | B",
        ),
        ("type IoResult<T> = T | IoError\n", "IoResult<i64>"),
        ("type R<T, E> = T | E\n", "R<i64, IoError>"),
    ];
    // WHEN a valid result type is written as a return type
    // THEN it checks without diagnostics
    for (decls, ret) in clean_rows {
        let src = wrap(decls, ret);
        let (_, ds) = checked(&src);
        assert!(ds.is_empty(), "{ret}: {ds:?}");
    }

    // WHEN a generic function uses `T | E` with `E: Error`
    // THEN it checks without diagnostics
    let generic_ok =
        format!("{stand_ins}\nfn f<T, E: Error>() -> T | E {{ panic(\"no\") }}\nfn main() {{}}\n");
    let (_, ds) = checked(&generic_ok);
    assert!(ds.is_empty(), "{ds:?}");

    // WHEN an invalid error type is written with `|` or `Result<...>`
    // THEN it reports the expected code, position, and help presence
    let error_rows = [
        ("", "i64 | bool", Code::NotConform, "bool", true),
        (
            "enum E: Error { X }\n",
            "i64 | E?",
            Code::NotConform,
            "E?",
            true,
        ),
        (
            "enum A: Error { X }\nenum B: Error { Y }\n",
            "i64 | A | B",
            Code::OneErrorType,
            "| B",
            true,
        ),
        ("enum P { X }\n", "i64 | P", Code::NotConform, "P", true),
        (
            "type R<T, E> = T | E\n",
            "R<i64, bool>",
            Code::NotConform,
            "R<i64, bool>",
            true,
        ),
        (
            "",
            "i64 | any Error",
            Code::CatchAllSpelling,
            "any Error",
            true,
        ),
        (
            "",
            "Result<i64, any Error>",
            Code::CatchAllSpelling,
            "any Error",
            true,
        ),
        ("", "i64 | Error", Code::InterfaceAsType, "Error", true),
        (
            "",
            "Result<i64, Error>",
            Code::InterfaceAsType,
            "Error",
            true,
        ),
        (
            "type AE = any Error\n",
            "i64 | AE",
            Code::CatchAllSpelling,
            "AE",
            true,
        ),
    ];
    for (decls, ret, code, under, has_help) in error_rows {
        let src = wrap(decls, ret);
        let (_, ds) = checked(&src);
        assert_eq!(ds.len(), 1, "{ret}: {ds:?}");
        assert_eq!(ds[0].code(), code, "{ret}: {ds:?}");
        assert_eq!(
            &src[ds[0].span().range()],
            under,
            "{ret}: {:?}",
            ds[0].span()
        );
        assert_eq!(ds[0].help().is_some(), has_help, "{ret}: {ds:?}");
    }

    // WHEN `T | E` uses an unbounded type parameter `E`
    // THEN it reports `NotConform` at `E` with a help
    let unbounded =
        format!("{stand_ins}\nfn f<T, E>() -> T | E {{ panic(\"no\") }}\nfn main() {{}}\n");
    let (_, ds) = checked(&unbounded);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::NotConform);
    assert_eq!(&unbounded[ds[0].span().range()], "E");
    assert!(ds[0].help().is_some(), "{ds:?}");
}

#[test]
fn bar_should_bind_tighter_than_an_arrow() {
    // GIVEN the standard prelude and the `IoError` stand-in
    with_prelude();
    let stand_ins = STAND_INS.join("\n");
    // WHEN a function type writes `() -> unit | IoError` and a multi-line generic bound holds
    // `T | E`
    // THEN `|` binds tighter than `->` and the multi-line bound checks cleanly
    let src = format!(
        "{stand_ins}\n\
fn ok_task() -> unit | IoError {{ Ok(print(\"ok\")) }}\n\
fn run_cb(cb: () -> unit | IoError) -> unit | IoError {{ cb() }}\n\
fn use_bound<T:\n    Convert<i64\n    | string>>(x: T) -> i64 | string {{\n\
    x.convert()\n}}\n\
fn main() {{\n\
    let r: unit | IoError = run_cb(ok_task)\n\
    r ?? print(\"err\")\n}}\n"
    );
    let (_, ds) = checked(&src);
    assert!(ds.is_empty(), "{ds:?}");
}

#[test]
fn bar_chain_of_300_should_report_one_error() {
    // GIVEN a return type chaining 300 error types with `|`
    with_prelude();
    let chain = (0..300).map(|_| "string").collect::<Vec<_>>().join(" | ");
    let src = format!("fn f() -> i64 | {chain} {{ panic(\"no\") }}\nfn main() {{}}\n");
    // WHEN checked
    // THEN it reports one `OneErrorType` and never hits the nesting limit (E0071)
    let (_, ds) = checked(&src);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::OneErrorType);
}

#[test]
fn type_argument_list_should_hold_a_result() {
    // GIVEN `fn id<T>(x: T) -> T { x }` and the standard prelude with the `IoError` stand-in
    with_prelude();
    let stand_ins = STAND_INS.join("\n");
    let id = "fn id<T>(x: T) -> T { x }\n";
    let clean_rows = [
        "print(id<i64 | string>(Ok(1)) ?? 0)",
        "let r = id<i64 | string>(Err(\"x\"))\n    print(r ?? 0)",
        "let r = id<(i64 | string)?>(None)\n    print(r == None)",
        "let r = id<(i64 | string) | IoError>(Ok(Ok(1)))\n    print((r ?? Ok(0)) ?? 0)",
    ];
    // WHEN a valid result type is written in a type-argument list
    // THEN each row checks without diagnostics
    for body in clean_rows {
        let src = format!("{stand_ins}\n{id}fn main() {{\n    {body}\n}}\n");
        let (_, ds) = checked(&src);
        assert!(ds.is_empty(), "{body}: {ds:?}");
    }

    // WHEN `id<i64 | A | B>(Ok(1))` chains two error types in a type-argument list
    // THEN it reports `OneErrorType` at the second `|`
    let chain_src = format!(
        "{stand_ins}\n{id}\
enum A: Error {{ X }}\n\
enum B: Error {{ Y }}\n\
fn main() {{\n    let _r = id<i64 | A | B>(Ok(1))\n}}\n"
    );
    let (_, ds) = checked(&chain_src);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::OneErrorType);
    assert_eq!(&chain_src[ds[0].span().range()], "| B");
}

#[test]
fn bar_in_a_comparison_should_keep_e0195() {
    // GIVEN integer bindings and a struct with an `i64` field
    with_prelude();
    let e0195_cases = [
        (
            "fn main() {\n    let x = 1\n    let lo = 0\n    let hi = 5\n    if x < lo | x > (hi - 1) {}\n}\n",
            "|",
            ("<", ">"),
        ),
        (
            "struct S { x: i64 }\nfn main() {\n    let s = S(x: 1)\n    let lo = 0\n    let hi = 5\n    if s.x < lo | s.x > (hi - 1) {}\n}\n",
            "|",
            ("<", ">"),
        ),
    ];
    // WHEN a single-`|` comparison looks like `x<lo | x>(hi - 1)` or `s.x<lo | s.x>(hi - 1)`
    // THEN it reports ADR 0059's `E0195` at `|` with secondary spans on `<` and `>` and a help
    for (src, primary, (left_cmp, right_cmp)) in e0195_cases {
        let (_, ds) = checked(src);
        assert_eq!(ds.len(), 1, "{src}: {ds:?}");
        assert_eq!(ds[0].code(), Code::NeedsParentheses, "{src}: {ds:?}");
        assert_eq!(&src[ds[0].span().range()], primary, "{src}");
        assert!(ds[0].help().is_some(), "{src}: {ds:?}");
        let [(left, _), (right, _)] = ds[0].secondary() else {
            panic!(
                "{src}: expected two secondary spans, got {:?}",
                ds[0].secondary()
            );
        };
        assert_eq!(&src[left.range()], left_cmp, "{src}");
        assert_eq!(&src[right.range()], right_cmp, "{src}");
    }

    // GIVEN non-generic declarations, type annotations, and dot accesses
    let e0137_cases = [
        "fn f(x: i64) -> i64 { x }\nfn main() {\n    let _ = f<i64 | string>(1)\n}\n",
        "struct S {}\nfn main() {\n    let _v: S<i64 | string> = S()\n}\n",
        "fn main() {\n    let x = 1\n    let lo = 0\n    let _ = x<lo | x>.len()\n}\n",
    ];
    // WHEN each writes `|` inside `<...>`
    // THEN each stays on `E0137` (`TypeArguments`)
    for src in e0137_cases {
        let (_, ds) = checked(src);
        assert_eq!(ds.len(), 1, "{src}: {ds:?}");
        assert_eq!(ds[0].code(), Code::TypeArguments, "{src}: {ds:?}");
    }

    // GIVEN multi-argument calls parsed as `a<b | c, d>(e)` or `a<(b | c), d>(e)`
    let multi_arg_cases = [
        "fn f(x: bool) {}\nfn main() {\n    let a = 1; let b = 2; let c = 3; let d = 4; let e = 5\n    f(a < b | c, d > (e))\n}\n",
        "fn f(x: bool) {}\nfn main() {\n    let a = 1; let b = 2; let c = 3; let d = 4; let e = 5\n    f(a < (b | c), d > (e))\n}\n",
    ];
    // WHEN checked
    // THEN each stays on `E0137` with a comparison help enabled by `could_be_value` on `Result`
    for src in multi_arg_cases {
        let (_, ds) = checked(src);
        assert_eq!(ds.len(), 1, "{src}: {ds:?}");
        assert_eq!(ds[0].code(), Code::TypeArguments, "{src}: {ds:?}");
        assert!(ds[0].help().is_some(), "{src}: {ds:?}");
    }
}

#[test]
fn bare_move_only_result_fallback_should_blame_the_local() {
    // GIVEN a local result whose success type is move-only (`NoCopy`)
    with_prelude();
    let src = "\
struct File: NoCopy { name: string }
fn open(ok: bool) -> File | string {
    if ok { Ok(File(name: \"a.txt\")) } else { Err(\"missing\") }
}
fn main() {
    let r = open(true)
    let _f = r ?? File(name: \"fb\")
}
";
    // WHEN `??` reads the bare local without `move`
    let (_, ds) = checked(src);
    // THEN it reports E0183 on `r`, not on synthetic `_`
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::MoveRequired, "{ds:?}");
    assert_eq!(&src[ds[0].span().range()], "r", "{ds:?}");
}

#[test]
fn catch_all_error_should_be_rejected_on_every_result_path() {
    // GIVEN the standard prelude
    with_prelude();
    let rejected = [
        "type R<T, E> = T | E\nfn f() -> R<i64, any Error> { Ok(1) }\nfn main() {}\n",
        "type AE = any Error\nfn f() -> i64 | AE { Ok(1) }\nfn main() {}\n",
        "fn f() -> i64 | any Error { Ok(1) }\nfn main() {}\n",
        "fn f() -> Result<i64, any Error> { Ok(1) }\nfn main() {}\n",
        "fn main() {\n    let _r = Ok<i64, any Error>(1)\n}\n",
        "fn main() {\n    let a: any Error = \"boom\"\n    let _r = Err<i64, any Error>(a)\n}\n",
    ];
    // WHEN `Result<T, any Error>` is written directly, via an alias, or via explicit `Ok`/`Err`
    // type arguments
    // THEN each reports E0208
    for src in rejected {
        let (_, ds) = checked(src);
        assert_eq!(ds.len(), 1, "{src}: {ds:?}");
        assert_eq!(ds[0].code(), Code::CatchAllSpelling, "{src}: {ds:?}");
    }

    // WHEN `Err(e)` has no annotation or fallback to infer `T`
    // THEN it reports `CannotInfer` without `CatchAllSpelling` because `any Error` was inferred
    let unannotated = "fn main() {\n    let e: any Error = \"boom\"\n    let _r = Err(e)\n}\n";
    let (_, ds) = checked(unannotated);
    assert!(
        !ds.iter().any(|d| d.code() == Code::CatchAllSpelling),
        "{ds:?}"
    );
    assert!(ds.iter().any(|d| d.code() == Code::CannotInfer), "{ds:?}");

    // WHEN a type parameter `E: Error` is filled with `any Error` by a call
    // THEN `wrap(a)`, joins, `match`, `handle(Err(a))`, and `Err(a) ?? 0` stay legal
    let inferred_ok = [
        "\
fn wrap<E: Error>(e: E) -> i64 | E { Err(e) }
fn main() {
    let a: any Error = \"x\"
    let _r = wrap(a)
}
",
        "\
fn wrap<E: Error>(e: E) -> i64 | E { Err(e) }
fn main() {
    let a: any Error = \"x\"
    let _rs = [wrap(a), Ok(2)]
}
",
        "\
fn wrap<E: Error>(e: E) -> i64 | E { Err(e) }
fn main() {
    let a: any Error = \"x\"
    let r = wrap(a)
    let _s = match r { Ok(v) => Ok(v + 1); Err(e) => Err(e) }
}
",
        "\
fn handle<E: Error>(r: i64 | E) -> i64 { r ?? 0 }
fn main() {
    let a: any Error = \"x\"
    print(handle(Err(a)))
}
",
        "\
fn main() {
    let a: any Error = \"x\"
    let _r = Err(a) ?? 0
}
",
        "\
fn f<E: Error>(e: E) -> string { e.to_string() }
fn main() {
    let e: any Error = \"ok\"
    print(f(e))
}
",
    ];
    for src in inferred_ok {
        let (_, ds) = checked(src);
        assert!(ds.is_empty(), "{src}: {ds:?}");
    }
}

/// `let _a: <ty> = <value>` in `main`.
fn bound(ty: &str, value: &str) -> String {
    format!("fn main() {{\n    let _a: {ty} = {value}\n}}")
}

#[test]
fn plain_value_should_be_one_layer_of_success() {
    // GIVEN the standard prelude
    with_prelude();
    // WHEN a plain value or `None` is bound to a result of its payload
    // THEN it lowers to the same TIR as the explicit `Ok(...)`
    for (ty, value, written) in [
        ("i64 | string", "1", "Ok(1)"),
        ("i64? | string", "None", "Ok(None)"),
    ] {
        assert_eq!(
            lowered(&bound(ty, value)),
            lowered(&bound(ty, written)),
            "row `{ty} = {value}`"
        );
    }
    // WHEN a binding needs two wrappers, gives the error type directly, or writes `Err`
    // THEN two layers offer one outer wrapper fix, an error value mismatches, and `Err` passes
    fix_rows(&[
        FixRow {
            id: "never two wrappers",
            src: bound("i64? | string", "1"),
            reports: vec![
                Report::new(Code::Mismatch, ("= ", "1"))
                    .secondary(&[(": ", "i64? | string")])
                    .fix(false, 2, ("= 1", "= Ok(1)"))
                    .after(After::Clean),
            ],
        },
        FixRow {
            id: "never two wrappers, other order",
            src: bound("(i64 | string)?", "1"),
            reports: vec![
                Report::new(Code::Mismatch, ("= ", "1"))
                    .secondary(&[(": ", "(i64 | string)?")])
                    .fix(false, 2, ("= 1", "= Some(1)"))
                    .after(After::Clean),
            ],
        },
        FixRow {
            id: "an error value is not a failure",
            src: bound("i64 | string", "\"x\""),
            reports: vec![
                Report::new(Code::Mismatch, ("= ", "\"x\"")).secondary(&[(": ", "i64 | string")]),
            ],
        },
        FixRow {
            id: "`Err` makes a failure",
            src: bound("i64 | string", "Err(\"x\")"),
            reports: vec![],
        },
    ]);
}

#[test]
fn cannot_infer_a_result_should_report_once() {
    // GIVEN an unannotated `let r = Ok(1)`
    with_prelude();
    // WHEN checked
    // THEN it reports one E0050 at `Ok`
    codes(
        "fn main() {\n    let r = Ok(1)\n}",
        &[(Code::CannotInfer, (2, 13))],
    );
}

#[test]
fn plain_value_should_be_one_layer_at_each_site() {
    // GIVEN a function `h(a: i64? | string)` and a result-returning context
    with_prelude();
    let h = "fn h(a: i64? | string) {}\n";
    let two_layers = |at: Needle, origin: Needle, (from, to): (&'static str, &'static str)| {
        Report::new(Code::Mismatch, at)
            .secondary(&[origin])
            .fix(false, 2, (from, to))
            .after(After::Clean)
    };
    // WHEN plain values appear in arguments, returns, typed/unannotated arrays, `if`, and open
    // locals
    // THEN one layer converts cleanly, two layers suggest the outer wrapper, and joins are
    // order-independent
    fix_rows(&[
        FixRow {
            id: "an argument, one layer",
            src: format!("{h}fn main() {{\n    h(None)\n}}"),
            reports: vec![],
        },
        FixRow {
            id: "an argument, two layers",
            src: format!("{h}fn main() {{\n    h(1)\n}}"),
            reports: vec![two_layers(
                ("h(", "1"),
                ("a: ", "i64? | string"),
                ("h(1)", "h(Ok(1))"),
            )],
        },
        FixRow {
            id: "a return, two layers",
            src: "fn g() -> i64? | string {\n    return 1\n}\nfn main() {}".to_string(),
            reports: vec![two_layers(
                ("return ", "1"),
                ("-> ", "i64? | string"),
                ("return 1", "return Ok(1)"),
            )],
        },
        FixRow {
            id: "a typed array element",
            src: "fn main() {\n    let _xs: [i64 | string] = [1, Err(\"x\")]\n}".to_string(),
            reports: vec![],
        },
        FixRow {
            id: "unannotated array joins in either order",
            src: "\
fn main() {
    let xs = [1, Err(\"x\")]
    let ys = [Err(\"x\"), 1]
    print(xs[0] ?? 0)
    print(ys[0] ?? 0)
}
"
            .to_string(),
            reports: vec![],
        },
        FixRow {
            id: "unannotated if join",
            src: "\
fn f(c: bool) -> i64 {
    let v = if c { 1 } else { Err(\"x\") }
    v ?? 0
}
fn main() {
    print(f(true))
}
"
            .to_string(),
            reports: vec![],
        },
        FixRow {
            id: "open result local and bare-variable peeling",
            src: "\
fn main() {
    let r = Ok(1)
    let _s: i64 | string = r
    let t = Err(\"x\")
    let _u: i64 | string = t
    let mut m = Err(\"x\")
    m = 1
    let _v: u8 | string = m
}
"
            .to_string(),
            reports: vec![],
        },
    ]);
}

#[test]
fn result_function_should_return_its_row() {
    // GIVEN functions returning results or plain `unit`
    with_prelude();
    let save = "fn save() -> unit | string { Ok(print(\"s\")) }\n";
    let rows: [(&str, String, Vec<Wanted>); 9] = [
        (
            "the tail is the success",
            "fn f() -> i64 | string { 5 }\nfn main() {}".to_string(),
            vec![],
        ),
        (
            "a `unit` tail succeeds",
            "fn f() -> unit | string { print(\"a\") }\nfn main() {}".to_string(),
            vec![],
        ),
        (
            "a bare `return` succeeds",
            "fn f() -> unit | string { return }\nfn main() {}".to_string(),
            vec![],
        ),
        (
            "`return v` with `v: unit | E`",
            format!("{save}fn f() -> unit | string {{ return save() }}\nfn main() {{}}"),
            vec![],
        ),
        (
            "a plain `-> unit` accepts `return <unit>`",
            "fn f() -> unit { return print(\"a\") }\nfn main() {}".to_string(),
            vec![],
        ),
        (
            "an empty `unit | E` body succeeds",
            "fn f() -> unit | string {}\nfn main() {}".to_string(),
            vec![],
        ),
        (
            "a `unit | E` body ending in `if` without `else` succeeds",
            "fn f(c: bool) -> unit | string { if c { print(\"a\") } }\nfn main() {}".to_string(),
            vec![],
        ),
        (
            "a `unit?` body ending in `if` without `else` keeps its error",
            "fn f(c: bool) -> unit? { if c { print(\"a\") } }\nfn main() {}".to_string(),
            vec![(Code::BodyHasNoValue, (1, 46))],
        ),
        (
            "a `unit | IoError` body ending in `write_file(p, t)` succeeds",
            "fn f(p: string, t: string) -> unit | IoError { write_file(p, t) }\nfn main() {}"
                .to_string(),
            vec![],
        ),
    ];
    // WHEN each program is checked
    // THEN each matches its expected diagnostics
    for (row, src, wanted) in rows {
        codes_row(row, &src, &wanted);
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "covers each one-layer edge case table row in one test"
)]
fn result_one_layer_edge_cases_should_hold() {
    // GIVEN the standard prelude and helper types/functions
    with_prelude();
    let ok_cases = [
        (
            "literal, unary, and binary arithmetic narrow inside result",
            "\
fn main() {
    let _a: u8 | string = 1
    let _b: f64 | string = -1
    let _c: u8 | string = 1 + 2
    let _d: [u8] | string = []
    let _e: i64? | string = Some(1)
    let _f: (any Display) | string = 1
}
",
        ),
        (
            "open Err local narrows with None, empty array, and unit",
            "\
fn main() {
    let mut r = Err(\"x\")
    r = None
    let _s: i64? | string = r
    let mut xs = Err(\"x\")
    xs = []
    let _ys: [i64] | string = xs
    let mut u = Err(\"x\")
    u = print(\"a\")
    let _v: unit | string = u
    let mut w = Err(\"x\")
    let _eq = w == print(\"b\")
    w = print(\"c\")
}
",
        ),
        (
            "coalesce peels one layer from nested result",
            "\
fn main() {
    let r: (i64 | string) | string = Ok(Ok(1))
    let _x = r ?? 1
}
",
        ),
        (
            "equality accepts None on T? | E and unit on unit | E in either order",
            "\
fn f(a: i64? | string, b: unit | string) {
    let _c = a == None
    let _d = None == a
    let _e = b == print(\"b\")
    let _f = print(\"b\") == b
}
fn main() {}
",
        ),
        (
            "conformance disambiguation peels result layer",
            "\
interface A { fn f(self) -> i64 }
interface B { fn f(self) -> string }
struct S {}
extend S: A { fn f(self) -> i64 { 1 } }
extend S: B { fn f(self) -> string { \"s\" } }
fn main() {
    let s = S()
    let _y: i64 | string = s.f()
}
",
        ),
        (
            "generic calls preserve outer result layer and peel incompatible errors",
            "\
enum MyErr: Error { Boom }
fn id<T>(x: T) -> T { x }
fn pick<T>(a: T, _b: T, _c: T) -> T { a }
fn mk_res<T>(x: T) -> T | string { Ok(x) }
fn pair_res<T>(x: T, _y: T) -> T | string { Ok(x) }
fn main() {
    let a: i64 | string = 1
    let _x: i64 | string = id(a)
    let _y: i64 | string = pick(a, 2, 3)
    let _z: (any Display | string) | MyErr = mk_res(1)
    let _w: (any Display | string) | MyErr = pair_res(1, \"hi\")
}
",
        ),
        (
            "safe generic call meets result and open Err local",
            "\
struct O {}
extend O {
    fn id<T>(self, x: T) -> T { x }
}
fn main() {
    let o: O? = Some(O())
    let _a: i64? | string = o?.id(1)
    let mut r = Err(\"x\")
    r = o?.id(1)
    let _b: u8? | string = r
}
",
        ),
    ];
    // WHEN each program is checked
    // THEN each checks clean
    for (name, src) in ok_cases {
        let (_, ds) = checked(src);
        assert!(ds.is_empty(), "{name}: {ds:?}");
    }

    // GIVEN a non-Eq `any Display` inside T? | E compared with None
    let no_eq = "\
fn f(s: (any Display)? | string) -> bool { s == None }
fn main() {}
";
    // WHEN checked
    // THEN `==` does not bypass `Eq` for a `Result` (no false `None` presence test)
    codes(no_eq, &[(Code::NoOperator, (1, 44))]);
}

#[test]
fn leaf_part_should_keep_some_leaves_under_result_params() {
    // GIVEN generic functions taking `T??`, `T? | string`, and `T | string`
    with_prelude();
    let src = "\
fn m_opt<T>(x: T??) -> T?? { x }
fn m_res<T>(x: T? | string) -> T? | string { x }
fn m_res_bare<T>(x: T | string) -> T | string { x }
fn main() {
    let a: u8 = 1
    let _1 = m_opt(Some(if true { a } else { 1 }))
    let _2 = m_res(Some(if true { a } else { 1 }))
    let _3 = m_res_bare(Some(if true { a } else { 1 }))
}
";
    // WHEN each is called with `Some(if true { a } else { 1 })`
    // THEN all three infer `u8` (or `u8?`) cleanly
    let (_, ds) = checked(src);
    assert!(ds.is_empty(), "{ds:?}");
}

#[test]
fn unannotated_none_and_err_join_should_be_order_independent() {
    // GIVEN unannotated array and `if` joins of `None` and `Err(\"x\")` in both orders
    with_prelude();
    let src = "\
fn main() {
    let xs = [None, Err(\"x\")]
    let ys = [Err(\"x\"), None]
    let _a: [i64? | string] = xs
    let _b: [i64? | string] = ys
    let v = if true { None } else { Err(\"x\") }
    let _c: i64? | string = v
    let w = if true { Err(\"x\") } else { None }
    let _d: i64? | string = w
}
";
    // WHEN checked
    // THEN both orders join to `?T? | string` and accept `i64? | string`
    let (_, ds) = checked(src);
    assert!(ds.is_empty(), "{ds:?}");
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table covers every result pattern row"
)]
fn pattern_on_a_result_should_report_its_row() {
    // GIVEN the standard prelude and the `IoError` stand-in
    with_prelude();
    let stand_ins = STAND_INS.join("\n");
    let clean_rows = [
        (
            "if let Ok",
            "fn f(r: string | IoError) {\n    if let Ok(t) = r {\n        let _ = t\n    }\n}\n",
        ),
        (
            "while let Ok",
            "fn next() -> string | IoError { Err(IoError.NotFound(path: \"a\")) }\n\
fn f() {\n    while let Ok(t) = next() {\n        let _ = t\n    }\n}\n",
        ),
        (
            "while let Ok(Some)",
            "fn next() -> string? | IoError { Ok(None) }\n\
fn f() {\n    while let Ok(Some(t)) = next() {\n        let _ = t\n    }\n}\n",
        ),
        (
            "while let short with ?",
            "fn next() -> string? | IoError { Ok(None) }\n\
fn f() -> unit | IoError {\n    while let t = next()? {\n        let _ = t\n    }\n}\n",
        ),
        (
            "let Ok else fail",
            "enum E: Error { Missing }\n\
fn f(r: string | IoError) -> unit | E {\n    let Ok(t) = r else { fail E.Missing }\n    let _ = t\n}\n",
        ),
    ];
    // WHEN a pattern handles `Ok(...)` (or `Ok(Some(...))`) on a result
    // THEN each row checks without diagnostics
    for (name, body) in clean_rows {
        let src = format!("{stand_ins}\n{body}fn main() {{}}\n");
        let (_, ds) = checked(&src);
        assert!(ds.is_empty(), "{name}: {ds:?}");
    }

    // WHEN a short pattern binds a plain-success result
    // THEN E0131 points at the pattern with the operand secondary span and a safe `Ok(t)` fix
    let plain_rows = [
        (
            "if let short",
            "fn f(r: string | IoError) {\n    if let t = r {\n        let _ = t\n    }\n}\n",
            "t",
            "r",
            "Ok(t)",
        ),
        (
            "while let short",
            "fn f(r: string | IoError) {\n    while let t = r {\n        let _ = t\n    }\n}\n",
            "t",
            "r",
            "Ok(t)",
        ),
        (
            "let else short",
            "fn f(r: string | IoError) {\n    let t = r else { return }\n    let _ = t\n}\n",
            "t",
            "r",
            "Ok(t)",
        ),
        (
            "while let short in result fn",
            "fn next() -> string | IoError { Err(IoError.NotFound(path: \"a\")) }\n\
fn f() -> unit | IoError {\n    while let t = next() {\n        let _ = t\n    }\n    Err(IoError.NotFound(path: \"a\"))\n}\n",
            "t",
            "next()",
            "Ok(t)",
        ),
    ];
    for (name, body, pat, op, replacement) in plain_rows {
        let src = format!("{stand_ins}\n{body}fn main() {{}}\n");
        let (_, ds) = checked(&src);
        assert_eq!(ds.len(), 1, "{name}: {ds:?}");
        let d = &ds[0];
        assert_eq!(d.code(), Code::AlwaysMatches, "{name}: {ds:?}");
        assert_eq!(&src[d.span().range()], pat, "{name}: {:?}", d.span());
        let [(secondary, _)] = d.secondary() else {
            panic!(
                "{name}: expected one secondary span, got {:?}",
                d.secondary()
            );
        };
        assert_eq!(&src[secondary.range()], op, "{name}");
        assert!(d.help().is_none(), "{name}: {ds:?}");
        let fixes = d.fixes();
        assert_eq!(fixes.len(), 1, "{name}: {fixes:?}");
        assert!(fixes[0].safe(), "{name}: {fixes:?}");
        assert_eq!(fixes[0].edits().len(), 1, "{name}: {fixes:?}");
        assert_eq!(&src[fixes[0].edits()[0].span().range()], pat, "{name}");
        assert_eq!(fixes[0].edits()[0].replacement(), replacement, "{name}");
    }

    // WHEN a short pattern binds an optional-success result
    // THEN E0131 points at the pattern with the operand secondary span, prose help, and no fix
    let opt_src = format!(
        "{stand_ins}\nfn f(r: string? | IoError) {{\n    if let t = r {{\n        let _ = t\n    }}\n}}\nfn main() {{}}\n"
    );
    let (_, ds) = checked(&opt_src);
    assert_eq!(ds.len(), 1, "{ds:?}");
    let d = &ds[0];
    assert_eq!(d.code(), Code::AlwaysMatches);
    assert_eq!(&opt_src[d.span().range()], "t");
    let [(secondary, _)] = d.secondary() else {
        panic!("expected one secondary span, got {:?}", d.secondary());
    };
    assert_eq!(&opt_src[secondary.range()], "r");
    assert!(d.help().is_some(), "{ds:?}");
    assert!(d.fixes().is_empty(), "{ds:?}");

    // WHEN `let mut x = load() else { return }` or `let mut x = load_opt() else { return }` binds
    // a result
    // THEN E0131 offers plain help without a fix or `mut Ok(...)` wording
    let mut_rows = [
        (
            "let mut else plain",
            "fn load() -> i64 | string { Ok(1) }\n\
fn f() {\n    let mut x = load() else { return }\n    x = Ok(3)\n    let _ = x\n}\n",
            "x",
            "load()",
        ),
        (
            "let mut else optional",
            "fn load_opt() -> i64? | string { Ok(Some(1)) }\n\
fn f() {\n    let mut x = load_opt() else { return }\n    x = Ok(None)\n    let _ = x\n}\n",
            "x",
            "load_opt()",
        ),
    ];
    for (name, body, pat, op) in mut_rows {
        let src = format!("{stand_ins}\n{body}fn main() {{}}\n");
        let (_, ds) = checked(&src);
        assert_eq!(ds.len(), 1, "{name}: {ds:?}");
        let d = &ds[0];
        assert_eq!(d.code(), Code::AlwaysMatches, "{name}: {ds:?}");
        assert_eq!(&src[d.span().range()], pat, "{name}: {:?}", d.span());
        let [(secondary, _)] = d.secondary() else {
            panic!(
                "{name}: expected one secondary span, got {:?}",
                d.secondary()
            );
        };
        assert_eq!(&src[secondary.range()], op, "{name}");
        assert!(d.fixes().is_empty(), "{name}: {:?}", d.fixes());
        assert!(d.help().is_some(), "{name}: {ds:?}");
    }

    // WHEN an or-pattern covers both `Ok` and `Err` in `if let`
    // THEN E0131 offers `match` help and no broken `Ok(...)` fix
    let or_src = format!(
        "{stand_ins}\nfn f(r: string | IoError) {{\n    if let Ok(_) | Err(_) = r {{\n    }}\n}}\nfn main() {{}}\n"
    );
    let (_, ds) = checked(&or_src);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::AlwaysMatches);
    assert!(ds[0].fixes().is_empty(), "{ds:?}");
    assert!(ds[0].help().is_some(), "{ds:?}");

    // WHEN `if let t = r` runs inside a result-returning function with plain success
    // THEN E0131 offers both the safe `Ok(t)` fix and a `?` prose help
    let row10 = format!(
        "{stand_ins}\nfn f(r: string | IoError) -> unit | IoError {{\n    if let t = r {{\n        let _ = t\n    }}\n    Ok(print(\"x\"))\n}}\nfn main() {{}}\n"
    );
    let (_, ds) = checked(&row10);
    assert_eq!(ds.len(), 1, "row 10: {ds:?}");
    assert_eq!(ds[0].code(), Code::AlwaysMatches, "row 10: {ds:?}");
    assert!(ds[0].help().is_some(), "row 10: {ds:?}");
    assert_eq!(ds[0].fixes().len(), 1, "row 10: {ds:?}");
    assert!(ds[0].fixes()[0].safe(), "row 10: {ds:?}");

    // WHEN an optional success binds with a short pattern inside a result-returning function
    // THEN E0131 offers prose help and no fix
    for (name, body) in [
        (
            "row 11: if let optional in result fn",
            "fn f(r: string? | IoError) -> unit | IoError {\n    if let t = r {\n        let _ = t\n    }\n    Ok(print(\"x\"))\n}\n",
        ),
        (
            "row 12: let else optional in result fn",
            "fn f(r: string? | IoError) -> unit | IoError {\n    let t = r else { return }\n    let _ = t\n}\n",
        ),
    ] {
        let src = format!("{stand_ins}\n{body}fn main() {{}}\n");
        let (_, ds) = checked(&src);
        assert_eq!(ds.len(), 1, "{name}: {ds:?}");
        assert_eq!(ds[0].code(), Code::AlwaysMatches, "{name}: {ds:?}");
        assert!(ds[0].help().is_some(), "{name}: {ds:?}");
        assert!(ds[0].fixes().is_empty(), "{name}: {:?}", ds[0].fixes());
    }

    // WHEN `let Ok(t) = r else { 0 }` runs in a result-returning function
    // THEN E0172 reports at `}` with help naming `fail` (text pinned in `E0172-result.err`)
    let row14 = format!(
        "{stand_ins}\nfn f(r: string | IoError) -> unit | IoError {{\n    let Ok(t) = r else {{ 0 }}\n    let _ = t\n}}\nfn main() {{}}\n"
    );
    let (_, ds) = checked(&row14);
    assert!(
        ds.iter()
            .any(|d| d.code() == Code::LetElseCanFinish && d.help().is_some()),
        "row 14: {ds:?}"
    );

    // WHEN a `match` on `string? | IoError` leaves out `Ok(None)`
    // THEN it reports `NonExhaustive`
    let match_src = format!(
        "{stand_ins}\nfn f(r: string? | IoError) {{\n    match r {{\n        Ok(Some(t)) => {{ let _ = t }}\n        Err(e) => {{ let _ = e }}\n    }}\n}}\nfn main() {{}}\n"
    );
    let (_, ds) = checked(&match_src);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::NonExhaustive);
}

#[test]
fn printing_a_result_should_warn() {
    // GIVEN the standard prelude, `total(p)`, and a local result `r`
    with_prelude();
    let header = "fn total(p: string) -> i64 | string { Err(p) }\n";
    let warn_rows = [
        (
            "path in interpolation",
            "fn f(r: i64 | string) {\n    print(\"{r}\")\n}\n",
            "r",
        ),
        (
            "field path in print",
            "struct S { r: i64 | string }\nfn f(s: S) {\n    print(s.r)\n}\n",
            "s.r",
        ),
        (
            "non-path if expression",
            "fn f(c: bool, r: i64 | string, p: string) {\n    print(if c { r } else { total(p) })\n}\n",
            "if c { r } else { total(p) }",
        ),
        (
            "call expression has no path",
            "fn f(p: string) {\n    print(\"{total(p)}\")\n}\n",
            "total(p)",
        ),
        (
            "row 1: path in result fn",
            "fn f(r: i64 | string) -> unit | string {\n    print(\"{r}\")\n}\n",
            "r",
        ),
        (
            "row 3: non-path call in result fn",
            "fn f(p: string) -> unit | string {\n    print(\"{total(p)}\")\n}\n",
            "total(p)",
        ),
    ];
    // WHEN a result is printed or interpolated without a precision spec
    // THEN W0015 warns at that expression with help and no fix
    for (name, body, under) in warn_rows {
        let src = format!("{header}{body}fn main() {{}}\n");
        let (_, ds) = checked(&src);
        assert_eq!(ds.len(), 1, "{name}: {ds:?}");
        assert_eq!(ds[0].code(), Code::PrintsOptional, "{name}: {ds:?}");
        assert_eq!(&src[ds[0].span().range()], under, "{name}");
        assert!(ds[0].help().is_some(), "{name}: {ds:?}");
        assert!(ds[0].fixes().is_empty(), "{name}: {ds:?}");
    }

    // GIVEN a float result interpolated with a precision spec
    let precision_src = "fn f(r: f64 | string) {\n    print(\"{r:.2}\")\n}\nfn main() {}\n";
    // WHEN checked
    // THEN it reports E0111 alone without W0015
    let (_, ds) = checked(precision_src);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::PrecisionNeedsF64);
    assert_eq!(&precision_src[ds[0].span().range()], ":.2");
}

#[test]
fn unused_result_should_report_its_row() {
    // GIVEN `fn save() -> unit | string`, a local result `r`, and an optional receiver `o`
    with_prelude();
    let header = "\
fn save() -> unit | string { Err(\"full\") }
struct O {}
extend O {
    fn save(self) -> unit | string { Err(\"full\") }
}
";
    let error_rows = [
        (
            "statement",
            "fn f() {\n    save()\n    print(1)\n}\n",
            &["save()"][..],
        ),
        (
            "statement in result fn",
            "fn f() -> unit | string {\n    save()\n    print(1)\n}\n",
            &["save()"][..],
        ),
        (
            "method call statement (Ruling 34)",
            "fn f(o: O) {\n    o.save()\n}\n",
            &["o.save()"][..],
        ),
        (
            "if branches",
            "fn f(c: bool) {\n    if c {\n        save()\n    } else {\n        save()\n    }\n}\n",
            &["save()", "save()"],
        ),
        (
            "match arm",
            "fn f(x: i64) {\n    match x {\n        0 => save()\n        _ => {}\n    }\n}\n",
            &["save()"],
        ),
        (
            "dbg statement",
            "fn f() {\n    dbg(save())\n}\n",
            &["dbg(save())"],
        ),
        (
            "non-call local",
            "fn f(r: unit | string) {\n    r\n}\n",
            &["r"],
        ),
        ("body tail", "fn f() {\n    save()\n}\n", &["save()"]),
    ];
    // WHEN a value whose own type is a result goes unused
    // THEN each reports E0209 without W0004, with prose help and no fix
    for (name, body, unders) in error_rows {
        let src = format!("{header}{body}fn main() {{}}\n");
        let (_, ds) = checked(&src);
        assert_eq!(ds.len(), unders.len(), "{name}: {ds:?}");
        for (d, &under) in ds.iter().zip(unders) {
            assert_eq!(d.code(), Code::UnusedResult, "{name}: {ds:?}");
            assert_eq!(&src[d.span().range()], under, "{name}");
            assert!(d.help().is_some(), "{name}: {ds:?}");
            assert!(d.fixes().is_empty(), "{name}: {ds:?}");
        }
    }

    // WHEN `let _ = save()` ignores the result on purpose
    // THEN it checks without diagnostics
    let ignored = format!("{header}fn main() {{\n    let _ = save()\n}}\n");
    let (_, ds) = checked(&ignored);
    assert!(ds.is_empty(), "{ds:?}");

    // WHEN `o?.save()` is a statement on an optional receiver
    // THEN it reports W0004 only because its own type is an optional of results
    let opt_src = format!("{header}fn f(o: O?) {{\n    o?.save()\n}}\nfn main() {{}}\n");
    let (_, ds) = checked(&opt_src);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::UnusedValue);
    assert_eq!(&opt_src[ds[0].span().range()], "o?.save()");
}

#[test]
fn default_method_edges_should_report_arity_field_and_typo_errors() {
    // GIVEN a struct and an enum conforming to `Error`, a string, and a conditional conformance
    with_prelude();
    let header = "\
struct S: Error {
    fn to_string(self) -> string { \"s\" }
}
enum E: Error {
    A
}
struct NoDisp {}
struct BoxErr<T> { value: T }
extend<T: Ord> BoxErr<T>: Error {}
";
    let rows = [
        (
            "wrong arity on default source",
            "fn main() {\n    let _ = E.A.source(1)\n}\n",
            Code::ArgumentCount,
        ),
        (
            "field access on struct default source",
            "fn main() {\n    let _ = S().source\n}\n",
            Code::MethodNotField,
        ),
        (
            "field access on string default source",
            "fn main() {\n    let _ = \"x\".source\n}\n",
            Code::MethodNotField,
        ),
        (
            "field access on enum default source",
            "fn main() {\n    let _ = E.A.source\n}\n",
            Code::MethodNotField,
        ),
        (
            "missing method on struct checks default source names",
            "fn main() {\n    let _ = S().missing_m()\n}\n",
            Code::NoMember,
        ),
        (
            "missing method on enum checks default source names",
            "fn main() {\n    let _ = E.A.missing_m()\n}\n",
            Code::NoMember,
        ),
        (
            "unsatisfied bound skips default source lookup",
            "fn main() {\n    let _ = BoxErr(value: NoDisp()).source()\n}\n",
            Code::NoMember,
        ),
        (
            "unsatisfied bound skips default source suggestions",
            "fn main() {\n    let _ = BoxErr(value: NoDisp()).missing_m()\n}\n",
            Code::NoMember,
        ),
    ];
    // WHEN each invalid default-method use is checked
    // THEN each reports the expected diagnostic code
    for (name, body, code) in rows {
        let src = format!("{header}{body}");
        let (_, ds) = checked(&src);
        assert_eq!(ds.len(), 1, "{name}: {ds:?}");
        assert_eq!(ds[0].code(), code, "{name}: {ds:?}");
    }
}

#[test]
fn failing_error_conformance_and_interface_result_should_report_errors() {
    // GIVEN broken `Error` conformances and invalid result type arguments
    with_prelude();
    let rows = [
        (
            "struct with two failing Error bounds omits help",
            "struct NoA {}\nstruct NoB {}\nstruct BadS<T, U> { a: T\n b: U }\nextend<T: Ord, U: Ord> BadS<T, U>: Error {}\nfn f() -> i64 | BadS<NoA, NoB> { panic(\"no\") }\nfn main() {}\n",
            Code::NotConform,
            Some(false),
        ),
        (
            "enum with two failing Error bounds omits help",
            "struct NoA {}\nstruct NoB {}\nenum BadE<T, U> { A(T, U) }\nextend<T: Ord, U: Ord> BadE<T, U>: Error {}\nfn f() -> i64 | BadE<NoA, NoB> { panic(\"no\") }\nfn main() {}\n",
            Code::NotConform,
            Some(false),
        ),
        (
            "any Display in error side fails Error bound",
            "fn f() -> i64 | any Display { panic(\"no\") }\nfn main() {}\n",
            Code::NotConform,
            Some(true),
        ),
        (
            "non-Error interface in error side reports InterfaceAsType",
            "fn f() -> i64 | Display { panic(\"no\") }\nfn main() {}\n",
            Code::InterfaceAsType,
            None,
        ),
        (
            "Result with one type argument reports TypeArguments",
            "fn f() -> Result<i64> { panic(\"no\") }\nfn main() {}\n",
            Code::TypeArguments,
            None,
        ),
    ];
    // WHEN each program is checked
    // THEN each reports its expected code and error-side help policy
    for (name, src, code, want_help) in rows {
        let (_, ds) = checked(src);
        let found = ds.iter().find(|d| d.code() == code);
        let d = found.unwrap_or_else(|| panic!("{name}: expected {code:?}, got {ds:?}"));
        if let Some(has_help) = want_help {
            assert_eq!(d.help().is_some(), has_help, "{name}: {ds:?}");
        }
    }
}

#[test]
fn result_in_interface_bounds_and_projections_should_report_errors() {
    // GIVEN interfaces using `T | E` in inheritance bounds and associated-type bindings
    with_prelude();
    let rows = [
        (
            "result with ok Self member in inherits",
            "interface I: Self.A | string { type A }\nfn main() {}\n",
            Code::NotAnInterface,
        ),
        (
            "result with err Self member in inherits",
            "interface I: string | Self.A { type A }\nfn main() {}\n",
            Code::NotAnInterface,
        ),
        (
            "result with interface ok in inherits",
            "interface J {}\ninterface I: J | string {}\nfn main() {}\n",
            Code::NotAnInterface,
        ),
        (
            "result with interface err in inherits",
            "interface J {}\ninterface I: string | J {}\nfn main() {}\n",
            Code::NotAnInterface,
        ),
        (
            "result with disallowed ok projection in binding",
            "interface J { type A }\ninterface I { type B }\nfn f<T: J, U: I<B = T.A | string>>() {}\nfn main() {}\n",
            Code::ProjectionInBinding,
        ),
        (
            "result with disallowed err projection in binding",
            "interface J { type A }\ninterface I { type B }\nfn f<T: J, U: I<B = string | T.A>>() {}\nfn main() {}\n",
            Code::ProjectionInBinding,
        ),
    ];
    // WHEN each program is checked
    // THEN each reports the expected diagnostic code
    for (name, src, code) in rows {
        let (_, ds) = checked(src);
        assert!(
            ds.iter().any(|d| d.code() == code),
            "{name}: expected {code:?}, got {ds:?}"
        );
    }
}

#[test]
fn coalesce_result_edges_should_handle_open_mismatch_and_poison() {
    // GIVEN result coalescing cases with open types, `any`, mismatches, and poison
    with_prelude();
    let ok_rows = [
        (
            "open Ok result coerces to expected i64?",
            "fn main() {\n    let r = Err(\"x\")\n    let _x: i64? = r ?? 1\n}\n",
        ),
        (
            "open Err result coerces to expected i64 | string",
            "fn main() {\n    let r = Err(\"x\")\n    let _x: i64 | string = r ?? 1\n}\n",
        ),
        (
            "closed any success accepts plain fallback",
            "fn f(r: (any Display) | string) -> any Display { r ?? 1 }\nfn main() {}\n",
        ),
    ];
    for (name, src) in ok_rows {
        let (_, ds) = checked(src);
        assert!(ds.is_empty(), "{name}: {ds:?}");
    }

    let err_rows = [
        (
            "open error side in coalesce reports CannotInfer",
            "fn main() {\n    let r = Ok(1)\n    let _ = r ?? 2\n}\n",
            Code::CannotInfer,
        ),
        (
            "open ok with poisoned scrutinee",
            "fn main() {\n    let r = if true { missing } else { Err(\"x\") }\n    let _ = r ?? 1\n}\n",
            Code::BindingNotFound,
        ),
        (
            "closed any success with wider any fallback",
            "interface Show { fn show(self) -> string }\nfn f(r: (any Show) | string, x: any Display) -> any Show { r ?? x }\nfn main() {}\n",
            Code::Mismatch,
        ),
        (
            "closed ok with mismatched fallback",
            "fn f(r: i64 | string) -> i64 { r ?? \"hi\" }\nfn main() {}\n",
            Code::Mismatch,
        ),
        (
            "closed ok with untyped failed fallback",
            "fn f(r: i64 | string) -> i64 { r ?? missing }\nfn main() {}\n",
            Code::BindingNotFound,
        ),
        (
            "closed ok with poisoned scrutinee",
            "fn f(r: i64 | string) -> i64 { (r + 1) ?? 0 }\nfn main() {}\n",
            Code::Mismatch,
        ),
        (
            "none compared to non-optional result reports NeverNone",
            "fn f(r: i64 | string) -> bool { r == None }\nfn main() {}\n",
            Code::NeverNone,
        ),
    ];
    for (name, src, code) in err_rows {
        let (_, ds) = checked(src);
        assert_eq!(ds.len(), 1, "{name}: {ds:?}");
        assert_eq!(ds[0].code(), code, "{name}: {ds:?}");
    }
}

#[test]
fn result_patterns_prints_and_syntax_edges_should_report_their_codes() {
    // GIVEN result patterns, deferred prints, bare returns, `Some` mismatch, and scan edges
    with_prelude();
    let while_src = "\
fn f(r: i64? | string) {
    while let x = r {
        let _ = x
        break
    }
}
fn main() {}
";
    let (_, ds) = checked(while_src);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::AlwaysMatches);
    assert!(ds[0].help().is_some(), "{ds:?}");

    let let_else_src = "\
fn f(r: i64? | string) {
    let x = r else { return }
    let _ = x
}
fn main() {}
";
    let (_, ds) = checked(let_else_src);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::AlwaysMatches);
    assert!(ds[0].help().is_some(), "{ds:?}");

    let non_result_return = "\
enum Wrap<T> { V(T) }
fn f() -> Wrap<unit> { return }
fn main() {}
";
    let (_, ds) = checked(non_result_return);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::ReturnNeedsValue);

    let some_in_result = "\
fn f() -> i64 | string { Some(1) }
fn main() {}
";
    let (_, ds) = checked(some_in_result);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::Mismatch, "{ds:?}");
    assert_eq!(&some_in_result[ds[0].span().range()], "1");

    let deferred_print = "\
fn f() {
    let r = Ok(1)
    print(r)
    let _: i64 | string = r
}
fn main() {}
";
    let (_, ds) = checked(deferred_print);
    assert!(
        ds.iter().any(|d| d.code() == Code::PrintsOptional),
        "{ds:?}"
    );

    // WHEN `err_can_match` sees an associated error type
    // and `result_parts` peels an incompatible error
    let assoc_err = "\
interface HasErr { type E: Error }
fn mk<T: HasErr>(x: T) -> i64 | T.E { Ok(1) }
struct S {}
extend S: HasErr { type E = string }
fn main() {
    let _: i64 | string = mk(S())
}
";
    let (_, ds) = checked(assoc_err);
    assert!(ds.is_empty(), "{ds:?}");

    let incompat_peel = "\
enum MyErr: Error { Boom }
fn mk<T>(x: T) -> T | string { Ok(x) }
fn main() {
    let _: (i64 | string) | MyErr = mk(1)
}
";
    let (_, ds) = checked(incompat_peel);
    assert!(ds.is_empty(), "{ds:?}");
}

#[test]
fn result_safe_call_and_syntax_edges_should_report_their_codes() {
    // GIVEN safe generic calls and `<...>` expressions with `|`, `||`, `|=`, and paren forms
    with_prelude();
    // WHEN safe generic call expects a non-optional result `i64 | string`
    let safe_non_opt = "\
struct O {}
extend O {
    fn id<T>(self, x: T) -> T { x }
}
fn main() {
    let o: O? = Some(O())
    let _: i64 | string = o?.id(1)
}
";
    let (_, ds) = checked(safe_non_opt);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::Mismatch, "{ds:?}");

    // WHEN `misread` sees multi-line, three-part, and optional results between `<` and `>`
    let misread_cases = [
        (
            "struct S { x: i64 }\nfn f<T>(x: i64) -> i64 { x }\nfn main() {\n    let s = S(x: 1)\n    let b = 2\n    let _ = f<s\n    .x | b>(1)\n}\n",
            &[Code::UnknownType, Code::UnknownType][..],
        ),
        (
            "fn main() {\n    let a = 1; let b = 2; let c = 3; let d = 4; let e = 5\n    if a < b | c | d > (e) {}\n}\n",
            &[Code::NeedsParentheses][..],
        ),
        (
            "fn f<T>(x: i64) -> i64 { x }\nfn main() {\n    let a = 1; let b = 2\n    let _ = f<a? | b>(1)\n}\n",
            &[Code::UnknownType, Code::UnknownType][..],
        ),
        (
            "struct S { x: i64 }\nfn f<T>(x: i64) -> i64 { x }\nfn main() {\n    let s = S(x: 1)\n    let _ = f<s.x?>(1)\n}\n",
            &[Code::UnknownType][..],
        ),
    ];
    for (src, expected) in misread_cases {
        let (_, ds) = checked(src);
        let got: Vec<Code> = ds.iter().map(Diagnostic::code).collect();
        assert_eq!(got.as_slice(), expected, "{src}: {ds:?}");
    }

    // WHEN lexer sees `||` and `|=` inside `<...>`
    let lex_or = "fn main() {\n    let a = 1; let b = 2; let c = 3; let d = 4\n    let _ = a < b || c > d\n}\n";
    let (_, ds) = crate::front_end::checked(lex_or);
    assert!(ds.is_empty(), "{lex_or}: {ds:?}");

    let lex_bitor_assign = "fn main() {\n    let a = 1; let mut b = 2; let c = 3; let d = 4\n    let _ = a < (b |= c) > d\n}\n";
    let (_, ds) = crate::front_end::checked(lex_bitor_assign);
    assert_eq!(ds.len(), 1, "{lex_bitor_assign}: {ds:?}");
    assert_eq!(ds[0].code(), Code::Expected, "{lex_bitor_assign}: {ds:?}");

    // WHEN parser scans paren expressions that are not function types
    let scan_cases = [
        "fn f(x: i64) -> i64 { x }\nfn main() {\n    let a = 1; let b = 2\n    let _ = f(a < (()) > b)\n}\n",
        "fn f(x: i64) -> i64 { x }\nfn main() {\n    let a = 1; let b = 2\n    let _ = f(a < (a, b) > b)\n}\n",
        "fn f(x: i64) -> i64 { x }\nfn main() {\n    let a = 1; let b = 2\n    let _ = f(a < (a, 1) > b)\n}\n",
        "fn f(x: i64) -> i64 { x }\nfn main() {\n    let a = 1; let b = 2\n    let _ = f(a < (a, b + 1) > b)\n}\n",
    ];
    for src in scan_cases {
        let (_, ds) = crate::front_end::checked(src);
        assert_eq!(ds.len(), 1, "{src}: {ds:?}");
        assert_eq!(ds[0].code(), Code::Expected, "{src}: {ds:?}");
    }
}
