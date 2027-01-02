//! Tests for type-checking `fail`, `?`, `?.` on results, closures (ADR 0061), and move-only rules.

use super::results::STAND_INS;
use super::*;
use crate::diagnostic::Code;

/// Asserts that `src` reports exactly one diagnostic with `code` at `under`.
fn single_code(name: &str, src: &str, code: Code, under: &str) -> Diagnostic {
    let (_, ds) = checked(src);
    assert_eq!(ds.len(), 1, "{name}: {ds:?}");
    let d = ds.into_iter().next().expect("length checked");
    assert_eq!(d.code(), code, "{name}: {d:?}");
    assert_eq!(&src[d.span().range()], under, "{name}: {:?}", d.span());
    d
}

/// Checks that `d` has a secondary span whose text equals `secondary_text`.
fn assert_secondary(name: &str, src: &str, d: &Diagnostic, secondary_text: &str) {
    let [(secondary, _)] = d.secondary() else {
        panic!(
            "{name}: expected one secondary span, got {:?}",
            d.secondary()
        );
    };
    assert_eq!(&src[secondary.range()], secondary_text, "{name}");
}

/// Applies the edits of a single fix to `src`.
fn apply_fix(src: &str, fix: &Fix) -> String {
    let mut out = src.to_string();
    let mut edits = fix.edits().to_vec();
    edits.sort_by_key(|e| Reverse(e.span().start()));
    for edit in edits {
        out.replace_range(edit.span().range(), edit.replacement());
    }
    out
}

#[expect(
    clippy::too_many_lines,
    reason = "table-driven test covering all Stage 3 S10 rows"
)]
#[test]
fn fail_should_report_its_row() {
    type FailErrRow<'a> = (&'a str, &'a str, Code, &'a str, Option<&'a str>, bool);
    // GIVEN the standard prelude, `IoError` stand-ins, and user error types
    with_prelude();
    let stand_ins = STAND_INS.join("\n");
    let header = format!(
        "{stand_ins}
struct ConfigError: Error {{
    fn to_string(self) -> string {{ \"cfg\" }}
}}
extend IoError: Convert<ConfigError> {{
    fn convert(self) -> ConfigError {{ ConfigError() }}
}}
struct MyError: Error {{
    fn to_string(self) -> string {{ \"my\" }}
}}
enum CfgLabeled: Error {{
    Io(cause: IoError)
}}
enum CfgUnlabeled: Error {{
    Io(IoError)
}}
struct MoveErr: NoCopy, Error {{
    fn to_string(self) -> string {{ \"move\" }}
}}
enum W<T>: Error {{
    Inner(T)
    Empty
}}
enum MyErr: Error {{
    Bad
    Msg(string)
    fn to_string(self) -> string {{ \"e\" }}
}}
enum DotW<T>: Error {{
    Empty
    V(T)
    fn to_string(self) -> string {{ \"w\" }}
}}
struct S<T>: Error {{
    x: T
    fn to_string(self) -> string {{ \"s\" }}
}}
type WAlias<T> = W<T>
type SAlias<T> = S<T>
interface Shape {{
    fn n(self) -> i64
}}
struct Sq: Shape {{
    a: i64
    fn n(self) -> i64 {{ self.a }}
}}
struct BoxErr {{
    a: IoError
}}
extend BoxErr {{
    fn get<T>(self, x: T) -> T {{ x }}
}}
fn id_err<T>(x: T) -> T {{ x }}
"
    );

    // WHEN `fail` appears in valid positions, conversions, generic errors, and move-only errors
    // THEN each checks without diagnostics
    let clean_rows = [
        (
            "row 1: statement",
            "fn f() -> i64 | string {\n    fail \"x\"\n}\n",
        ),
        (
            "row 2: right of ??",
            "fn f(o: i64?) -> i64 | string {\n    o ?? fail \"x\"\n}\n",
        ),
        (
            "row 3: branch value",
            "fn f(c: bool) -> i64 | string {\n    if c { 1 } else { fail \"x\" }\n}\n",
        ),
        (
            "row 4: match arm value",
            "fn f(n: i64) -> i64 | string {\n    match n {\n        0 => 1\n        _ => fail \"x\"\n    }\n}\n",
        ),
        (
            "row 5: let-else block",
            "fn f(o: i64?) -> i64 | string {\n    let Some(v) = o else { fail \"x\" }\n    v\n}\n",
        ),
        (
            "row 6: while condition with ?? fail",
            "fn f(o: i64?) -> i64 | string {\n    while (o ?? fail \"x\") > 0 {\n        break\n    }\n    0\n}\n",
        ),
        (
            "row 8: operand extent with +",
            "fn f(t: string) -> i64 | string {\n    fail \"a: \" + t\n}\n",
        ),
        (
            "row 9: operand extent with ??",
            "fn f(x: i64?, a: string?, b: string) -> i64 | string {\n    x ?? fail a ?? b\n}\n",
        ),
        (
            "row 11: rule 3 conversion",
            "fn f(io: IoError) -> i64 | ConfigError {\n    fail io\n}\n",
        ),
        (
            "row 12: prelude Convert<string>",
            "fn f(io: IoError) -> i64 | string {\n    fail io\n}\n",
        ),
        (
            "row 19: bare move-only error",
            "fn f() -> i64 | MoveErr {\n    let e = MoveErr()\n    fail e\n}\n",
        ),
        (
            "row 20: expected type infers generic variant",
            "fn f() -> i64 | W<i64> {\n    fail W.Empty\n}\n",
        ),
        (
            "row 20b: generic call returning convertible error",
            "fn f(a: IoError) -> i64 | ConfigError {\n    fail id_err(a)\n}\n",
        ),
        (
            "row 20c: generic method returning convertible error",
            "fn f(b: BoxErr) -> i64 | ConfigError {\n    fail b.get(b.a)\n}\n",
        ),
        (
            "row 20d: block returning generic error variant",
            "fn f() -> i64 | W<i64> {\n    fail { W.Empty }\n}\n",
        ),
        (
            "row 20e: if returning generic error variant",
            "fn f(c: bool) -> i64 | W<i64> {\n    fail if c { W.Empty } else { W.Empty }\n}\n",
        ),
        (
            "row 20f: generic error variant converts payload to trait object",
            "fn f() -> i64 | W<any Shape> {\n    fail W.Inner(Sq(a: 1))\n}\n",
        ),
        (
            "row 20g: generic error variant wraps payload in optional",
            "fn f() -> i64 | W<i64?> {\n    fail W.Inner(1)\n}\n",
        ),
        (
            "row 20h: generic error variant wraps array elements in optional",
            "fn f() -> i64 | W<[i64?]> {\n    fail W.Inner([1])\n}\n",
        ),
        (
            "row 20i: generic enum alias wraps payload in optional",
            "fn f() -> i64 | W<i64?> {\n    fail WAlias.Inner(1)\n}\n",
        ),
        (
            "row 20j: generic struct alias wraps payload in optional",
            "fn f() -> i64 | S<i64?> {\n    fail SAlias(x: 1)\n}\n",
        ),
        (
            "row 20k: match returning generic error variant",
            "fn f(c: bool) -> i64 | W<i64?> {\n    fail match c {\n        true => W.Inner(1)\n        false => W.Empty\n    }\n}\n",
        ),
        (
            "row 20l: if with diverging branch returning generic error variant",
            "fn f(c: bool) -> i64 | W<i64?> {\n    fail if c { W.Inner(1) } else { fail W.Empty }\n}\n",
        ),
        (
            "row 20m: contextual .Variant unit",
            "fn f() -> i64 | MyErr {\n    fail .Bad\n}\n",
        ),
        (
            "row 20n: contextual .Variant with payload",
            "fn f() -> i64 | MyErr {\n    fail .Msg(\"oops\")\n}\n",
        ),
        (
            "row 20o: contextual .Variant wraps generic payload in optional",
            "fn f() -> i64 | DotW<i64?> {\n    fail .V(1)\n}\n",
        ),
        (
            "row 20p: contextual .Variant generic unit",
            "fn f() -> i64 | DotW<i64?> {\n    fail .Empty\n}\n",
        ),
        (
            "row 20q: if returning contextual .Variant",
            "fn f(c: bool) -> i64 | MyErr {\n    fail if c { .Bad } else { .Msg(\"x\") }\n}\n",
        ),
        (
            "row 20r: match returning contextual .Variant",
            "fn f(c: bool) -> i64 | MyErr {\n    fail match c {\n        true => .Bad\n        false => .Msg(\"x\")\n    }\n}\n",
        ),
        (
            "row 23: rule 1 with type parameter",
            "fn f<F: Error>(err: F) -> i64 | F {\n    fail err\n}\n",
        ),
    ];
    for (name, body) in clean_rows {
        let src = format!("{header}{body}fn main() {{}}\n");
        let (_, ds) = checked(&src);
        assert!(ds.is_empty(), "{name}: {ds:?}");
    }

    // WHEN `fail` violates a typing rule
    // THEN each row reports its exact code, span, secondary span, help presence, and no unsafe fix
    let err_rows: &[FailErrRow<'_>] = &[
        (
            "row 7: never value argument",
            "fn h(x: i64) -> i64 { x }\nfn f() -> i64 | string {\n    h(fail \"x\")\n}\nfn main() {}\n",
            Code::NoValue,
            "fail \"x\"",
            None,
            false,
        ),
        (
            "row 10: non-error operand",
            "fn f() -> i64 | string {\n    fail 5\n}\nfn main() {}\n",
            Code::Mismatch,
            "5",
            Some("i64 | string"),
            false,
        ),
        (
            "row 14: no conversion to string",
            "fn f(m: MyError) -> i64 | string {\n    fail m\n}\nfn main() {}\n",
            Code::NoConversion,
            "m",
            Some("i64 | string"),
            true,
        ),
        (
            "row 15: labeled single-payload variant help",
            "fn f(io: IoError) -> i64 | CfgLabeled {\n    fail io\n}\nfn main() {}\n",
            Code::NoConversion,
            "io",
            Some("i64 | CfgLabeled"),
            true,
        ),
        (
            "row 16: unlabeled single-payload variant help",
            "fn f(io: IoError) -> i64 | CfgUnlabeled {\n    fail io\n}\nfn main() {}\n",
            Code::NoConversion,
            "io",
            Some("i64 | CfgUnlabeled"),
            true,
        ),
        (
            "row 17b: any Error source has no help",
            "fn f(e: any Error) -> i64 | ConfigError {\n    fail e\n}\nfn main() {}\n",
            Code::NoConversion,
            "e",
            Some("i64 | ConfigError"),
            false,
        ),
        (
            "row 21: type-parameter source",
            "fn f<E: Error>(e: E) -> i64 | ConfigError {\n    fail e\n}\nfn main() {}\n",
            Code::NoConversion,
            "e",
            Some("i64 | ConfigError"),
            true,
        ),
        (
            "row 22: type-parameter target",
            "fn f<F: Error>(io: IoError) -> i64 | F {\n    fail io\n}\nfn main() {}\n",
            Code::NoConversion,
            "io",
            Some("i64 | F"),
            false,
        ),
        (
            "row 24: plain function with error operand",
            "fn f() -> i64 {\n    fail \"x\"\n}\nfn main() {}\n",
            Code::CannotFail,
            "fail",
            Some("i64"),
            true,
        ),
        (
            "row 25: plain function with non-error operand",
            "fn f() -> i64 {\n    fail 5\n}\nfn main() {}\n",
            Code::CannotFail,
            "fail",
            Some("i64"),
            false,
        ),
        (
            "row 26: main with no written return type",
            "fn main() {\n    fail \"x\"\n}\n",
            Code::CannotFail,
            "fail",
            None,
            true,
        ),
        (
            "row 27: unknown contextual .Variant",
            "fn f() -> i64 | MyErr {\n    fail .Missing\n}\nfn main() {}\n",
            Code::UnknownVariant,
            "Missing",
            None,
            false,
        ),
    ];
    for &(name, body, code, under, secondary, want_help) in err_rows {
        let src = format!("{header}{body}");
        let d = single_code(name, &src, code, under);
        if let Some(sec_text) = secondary {
            assert_secondary(name, &src, &d, sec_text);
        } else if name.contains("row 26") {
            assert!(d.secondary().is_empty(), "{name}: {d:?}");
        }
        assert_eq!(d.help().is_some(), want_help, "{name}: {d:?}");
        assert!(d.fixes().is_empty(), "{name}: {:?}", d.fixes());
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "table-driven test covering all Stage 3 S11 rows"
)]
#[test]
fn question_should_report_its_row() {
    type TryErrRow<'a> = (&'a str, &'a str, Code, &'a str, Option<&'a str>, bool, bool);
    // GIVEN the standard prelude, `IoError` stand-ins, and user error/move-only types
    with_prelude();
    let stand_ins = STAND_INS.join("\n");
    let header = format!(
        "{stand_ins}
struct ConfigError: Error {{
    fn to_string(self) -> string {{ \"cfg\" }}
}}
enum CfgWithIo: Error {{
    Io(IoError)
}}
struct File: NoCopy {{
    name: string
}}
fn open() -> File | IoError {{
    Ok(File(name: \"a\"))
}}
fn conv<F: Error, E: Error & Convert<F>>(r: string | E) -> string | F {{
    r?
}}
enum W<T>: Error {{
    Inner(T)
    Empty
}}
"
    );

    // WHEN `?` is used in valid result, optional, move-only, and open `?E` positions
    // THEN each checks without diagnostics
    let clean_rows = [
        (
            "row 1: same error type",
            "fn f(p: string) -> i64 | IoError {\n    read_file(p)?.len()\n}\n",
        ),
        (
            "row 2: IoError: Convert<string>",
            "fn f(p: string) -> i64 | string {\n    read_file(p)?.len()\n}\n",
        ),
        (
            "row 8: rule 3 in generic function",
            "fn f<E: Error & Convert<ConfigError>>(r: i64 | E) -> i64 | ConfigError {\n    r?\n}\n",
        ),
        (
            "row 11a: (move r)? on local move-only result",
            "fn f() -> File | IoError {\n    let r = open()\n    (move r)?\n}\n",
        ),
        (
            "row 11b: temporary open()?",
            "fn f() -> File | IoError {\n    open()?\n}\n",
        ),
        (
            "row 13a: Ok(1)? unifies open ?E",
            "fn f() -> i64 | IoError {\n    Ok(1)?\n}\n",
        ),
        (
            "row 13b: let r = Ok(1); r? unifies open ?E",
            "fn f() -> i64 | IoError {\n    let r = Ok(1)\n    r?\n}\n",
        ),
        (
            "row 13c: Err(W.Empty)? unifies open generic error",
            "fn f() -> i64 | W<i64> {\n    Err(W.Empty)?\n}\n",
        ),
        (
            "row 13d: let r = Err(W.Empty); r? unifies open generic error",
            "fn f() -> i64 | W<i64> {\n    let r = Err(W.Empty)\n    r?\n}\n",
        ),
        (
            "row 16: o?.len() optional chaining",
            "fn f(o: string?) -> i64? {\n    o?.len()\n}\n",
        ),
        (
            "row 17: (o?).len() propagates None",
            "fn f(o: string?) -> i64? {\n    (o?).len()\n}\n",
        ),
        (
            "row 23: (r?)? twice",
            "fn f(r: (i64 | string) | string) -> i64 | string {\n    (r?)?\n}\n",
        ),
    ];
    for (name, body) in clean_rows {
        let src = format!("{header}{body}fn main() {{}}\n");
        let (_, ds) = checked(&src);
        assert!(ds.is_empty(), "{name}: {ds:?}");
    }

    // WHEN `?` fails a typing or move rule
    // THEN each row reports its exact code, span, secondary span, help, and fix contract
    let err_rows: &[TryErrRow<'_>] = &[
        (
            "row 3: no conversion from extendable type",
            "fn f(p: string) -> i64 | ConfigError {\n    read_file(p)?.len()\n}\nfn main() {}\n",
            Code::NoConversion,
            "?",
            Some("i64 | ConfigError"),
            true,
            false,
        ),
        (
            "row 4: no conversion from built-in string",
            "fn f(s: i64 | string) -> i64 | ConfigError {\n    s?\n}\nfn main() {}\n",
            Code::NoConversion,
            "?",
            Some("i64 | ConfigError"),
            true,
            false,
        ),
        (
            "row 5: no conversion when enum has Io(IoError) variant",
            "fn f(p: string) -> i64 | CfgWithIo {\n    read_file(p)?.len()\n}\nfn main() {}\n",
            Code::NoConversion,
            "?",
            Some("i64 | CfgWithIo"),
            true,
            false,
        ),
        (
            "row 7: type-parameter source",
            "fn f<E: Error>(r: i64 | E) -> i64 | string {\n    r?\n}\nfn main() {}\n",
            Code::NoConversion,
            "?",
            Some("i64 | string"),
            true,
            false,
        ),
        (
            "row 9: identity Convert bound requires explicit conformance",
            "fn f(p: string) -> string | IoError {\n    conv<IoError, IoError>(read_file(p))\n}\nfn main() {}\n",
            Code::NotConform,
            "IoError",
            None,
            true,
            false,
        ),
        (
            "row 12: bare r? on local move-only result",
            "fn f() -> File | IoError {\n    let r = open()\n    r?\n}\nfn main() {}\n",
            Code::MoveRequired,
            "r",
            None,
            true,
            false,
        ),
        (
            "row 14: open Any operand reports E0050",
            "fn f() -> i64 | IoError {\n    let xs = []\n    xs[0]?\n}\nfn main() {}\n",
            Code::CannotInfer,
            "xs[0]",
            None,
            true,
            false,
        ),
        (
            "row 14b: mismatched open generic error reports E0050",
            "fn f() -> i64 | string {\n    Err(W.Empty)?\n}\nfn main() {}\n",
            Code::CannotInfer,
            "Err",
            None,
            true,
            false,
        ),
        (
            "row 15: type-parameter target",
            "fn f<F: Error>(p: string) -> i64 | F {\n    let _ = read_file(p)?\n    0\n}\nfn main() {}\n",
            Code::NoConversion,
            "?",
            Some("i64 | F"),
            true,
            false,
        ),
        (
            "row 18: optional in result function",
            "fn f(o: string?) -> i64 | IoError {\n    let _ = o?\n    0\n}\nfn main() {}\n",
            Code::QuestionOnOptional,
            "?",
            Some("i64 | IoError"),
            true,
            false,
        ),
        (
            "row 19: optional in plain function",
            "fn f(o: string?) -> i64 {\n    let _ = o?\n    0\n}\nfn main() {}\n",
            Code::QuestionOnOptional,
            "?",
            Some("i64"),
            true,
            false,
        ),
        (
            "row 20: result in optional function",
            "fn f(p: string) -> i64? {\n    let _ = read_file(p)?\n    None\n}\nfn main() {}\n",
            Code::CannotFail,
            "?",
            Some("i64?"),
            true,
            false,
        ),
        (
            "row 21: result in plain function",
            "fn f(p: string) -> i64 {\n    let _ = read_file(p)?\n    0\n}\nfn main() {}\n",
            Code::CannotFail,
            "?",
            Some("i64"),
            true,
            false,
        ),
        (
            "row 22: plain value with safe fix",
            "fn f() -> i64 | string {\n    let _ = 5?\n    0\n}\nfn main() {}\n",
            Code::QuestionOnPlain,
            "5",
            None,
            false,
            true,
        ),
    ];
    for &(name, body, code, under, secondary, want_help, want_safe_fix) in err_rows {
        let src = format!("{header}{body}");
        let d = single_code(name, &src, code, under);
        if let Some(sec_text) = secondary {
            assert_secondary(name, &src, &d, sec_text);
        }
        assert_eq!(d.help().is_some(), want_help, "{name}: {d:?}");
        if want_safe_fix {
            let fixes = d.fixes();
            assert_eq!(fixes.len(), 1, "{name}: {fixes:?}");
            assert!(fixes[0].safe(), "{name}: {fixes:?}");
            assert_eq!(fixes[0].edits().len(), 1, "{name}: {fixes:?}");
            assert_eq!(&src[fixes[0].edits()[0].span().range()], "?", "{name}");
            assert_eq!(fixes[0].edits()[0].replacement(), "", "{name}");
        } else if code == Code::MoveRequired {
            let fixes = d.fixes();
            assert_eq!(fixes.len(), 1, "{name}: {fixes:?}");
            assert!(fixes[0].safe(), "{name}: {fixes:?}");
            let rewritten = apply_fix(&src, &fixes[0]);
            let (_, rewritten_ds) = checked(&rewritten);
            assert!(
                rewritten_ds.is_empty(),
                "{name}: rewritten={rewritten}\n{rewritten_ds:?}"
            );
        } else {
            assert!(d.fixes().is_empty(), "{name}: {:?}", d.fixes());
        }
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "table-driven test covering ADR 0061 closure fail and ? rows"
)]
#[test]
fn closure_fail_and_question_should_target_closure_return_type() {
    // GIVEN the standard prelude, `IoError` stand-ins, and `ParseError`/`parse`
    with_prelude();
    let stand_ins = STAND_INS.join("\n");
    let header = format!(
        "{stand_ins}
struct ParseError: Error {{
    fn to_string(self) -> string {{ \"parse\" }}
}}
fn parse(s: string) -> i64 | ParseError {{
    Ok(s.len())
}}
fn apply_res<E: Error>(f: () -> i64 | E) -> i64 | E {{
    f()
}}
fn load_str() -> i64 | string {{
    Ok(1)
}}
"
    );

    // WHEN an annotated closure returns a result, bare `return`, or statement tail
    // THEN each checks without diagnostics
    let clean_rows = [
        (
            "annotated result closure",
            "fn main() {\n    let f: (string) -> i64 | ParseError = s => {\n        let n = parse(s)?\n        n\n    }\n    let _ = f(\"a\")\n}\n",
        ),
        (
            "annotated unit | string bare return",
            "fn main() {\n    let f: () -> unit | string = () => { return }\n    let _ = f()\n}\n",
        ),
        (
            "annotated unit | string statement tail",
            "fn main() {\n    let f: () -> unit | string = () => {\n        let _ = 1\n    }\n    let _ = f()\n}\n",
        ),
    ];
    for (name, body) in clean_rows {
        let src = format!("{header}{body}");
        let (_, ds) = checked(&src);
        assert!(ds.is_empty(), "{name}: {ds:?}");
    }

    // WHEN a plain closure sits inside a failing outer function
    // THEN `fail` targets the closure and reports E0213 without a fix
    let plain_in_failing = format!(
        "{header}
fn outer() -> i64 | string {{
    let f: () -> i64 = () => {{ fail \"x\" }}
    f()
}}
fn main() {{}}
"
    );
    let d = single_code(
        "plain closure in failing fn",
        &plain_in_failing,
        Code::CannotFail,
        "fail",
    );
    assert!(d.help().is_some(), "{d:?}");
    assert!(d.fixes().is_empty(), "{d:?}");

    // WHEN unannotated or open-return-type closures use `fail` or `?`
    // THEN each reports E0213 or E0214 with annotation help and no fix
    let err_rows = [
        (
            "unannotated fail",
            "fn main() {\n    let a = () => { fail \"x\" }\n    let _ = a\n}\n",
            Code::CannotFail,
            "fail",
        ),
        (
            "unannotated result ?",
            "fn main() {\n    let b = (s: string) => {\n        let n = parse(s)?\n        n\n    }\n    let _ = b\n}\n",
            Code::CannotFail,
            "?",
        ),
        (
            "unannotated two different result ?",
            "fn main() {\n    let c = (s: string) => {\n        let n = parse(s)?\n        let t = read_file(s)?\n        n + t.len()\n    }\n    let _ = c\n}\n",
            Code::CannotFail,
            "?",
        ),
        (
            "open target map closure",
            "fn main() {\n    let xs = [\"a\"]\n    let _ = xs.map(s => parse(s)?)\n}\n",
            Code::CannotFail,
            "?",
        ),
        (
            "unannotated optional ?",
            "fn main() {\n    let d = (o: i64?) => { o? }\n    let _ = d\n}\n",
            Code::QuestionOnOptional,
            "?",
        ),
        (
            "closure open target error fail",
            "fn main() {\n    let _ = apply_res(() => { fail \"x\" })\n}\n",
            Code::CannotFail,
            "fail",
        ),
        (
            "closure open target error ?",
            "fn main() {\n    let _ = apply_res(() => { load_str()? })\n}\n",
            Code::CannotFail,
            "?",
        ),
    ];
    for (name, body, code, under) in err_rows {
        let src = format!("{header}{body}");
        let (_, ds) = checked(&src);
        let matches: Vec<_> = ds.iter().filter(|d| d.code() == code).collect();
        assert!(!matches.is_empty(), "{name}: expected {code:?}, got {ds:?}");
        if name != "unannotated two different result ?" {
            assert_eq!(ds.len(), 1, "{name}: {ds:?}");
        }
        for d in matches {
            assert_eq!(&src[d.span().range()], under, "{name}: {:?}", d.span());
            assert!(d.help().is_some(), "{name}: {d:?}");
            assert!(d.fixes().is_empty(), "{name}: {:?}", d.fixes());
        }
    }
}

#[test]
fn move_required_fix_on_try_and_qdot_should_wrap_in_parens() {
    // GIVEN move-only results and optionals
    with_prelude();
    let header = "struct File: NoCopy { name: string }\nfn open() -> File | string { Ok(File(name: \"a\")) }\n";
    let cases = [
        (
            "bare result ?",
            "fn f() -> File | string {\n    let r = open()\n    r?\n}\nfn main() {}\n",
            "r",
            "(move r)?",
        ),
        (
            "bare optional ?",
            "fn f() -> File? {\n    let o: File? = Some(File(name: \"a\"))\n    o?\n}\nfn main() {}\n",
            "o",
            "(move o)?",
        ),
        (
            "bare result ?.",
            "fn f() -> string | string {\n    let r = open()\n    r?.name\n}\nfn main() {}\n",
            "r",
            "(move r)?.name",
        ),
    ];
    for (name, body, under, want_snippet) in cases {
        let src = format!("{header}{body}");
        // WHEN checking the unmoved postfix use
        let d = single_code(name, &src, Code::MoveRequired, under);
        // THEN the safe fix wraps the place in `(move ...)` and the fixed code checks clean
        let fixes = d.fixes();
        assert_eq!(fixes.len(), 1, "{name}: {fixes:?}");
        assert!(fixes[0].safe(), "{name}: {fixes:?}");
        let rewritten = apply_fix(&src, &fixes[0]);
        assert!(
            rewritten.contains(want_snippet),
            "{name}: expected `{want_snippet}` in:\n{rewritten}"
        );
        let (_, rewritten_ds) = checked(&rewritten);
        assert!(
            rewritten_ds.is_empty(),
            "{name}: rewritten={rewritten}\n{rewritten_ds:?}"
        );
    }
}

#[test]
fn question_dot_on_a_result_should_pass_the_failure_up() {
    // GIVEN the standard prelude and `IoError` stand-ins
    with_prelude();
    let stand_ins = STAND_INS.join("\n");
    // WHEN `read_file(p)?.len()` is compared with `(read_file(p)?).len()`
    let a = format!(
        "{stand_ins}\nfn f(p: string) -> i64 | IoError {{\n    read_file(p)?.len()\n}}\nfn main() {{}}\n"
    );
    let b = format!(
        "{stand_ins}\nfn f(p: string) -> i64 | IoError {{\n    (read_file(p)?).len()\n}}\nfn main() {{}}\n"
    );
    // THEN both check cleanly and produce the same lowered TIR
    let (pa, da) = checked(&a);
    let (pb, db) = checked(&b);
    assert!(da.is_empty(), "{da:?}");
    assert!(db.is_empty(), "{db:?}");
    assert!(pa.is_some() && pb.is_some());
    assert_eq!(lowered(&a), lowered(&b));
}

#[test]
fn may_be_none_on_a_result_should_write_both_operators() {
    // GIVEN a result holding an optional struct `S? | E`
    with_prelude();
    let src = "\
struct S {
    x: i64
}
enum E: Error {
    Bad
}
fn f(r: S? | E) -> i64? | E {
    r?.x
}
fn main() {}
";
    // WHEN `r?.x` accesses field `x` without unwrapping the optional
    let d = single_code("result optional field", src, Code::MayBeNone, "r");
    // THEN E0062 offers one safe fix that writes `(r?)?.x`, and the rewritten code checks clean
    let fixes = d.fixes();
    assert_eq!(fixes.len(), 1, "{fixes:?}");
    assert!(fixes[0].safe(), "{fixes:?}");
    let rewritten = apply_fix(src, &fixes[0]);
    assert!(
        rewritten.contains("(r?)?.x"),
        "expected `(r?)?.x` in:\n{rewritten}"
    );
    let (_, rewritten_ds) = checked(&rewritten);
    assert!(
        rewritten_ds.is_empty(),
        "rewritten={rewritten}\n{rewritten_ds:?}"
    );
}

#[test]
fn forgotten_question_on_a_tail_should_offer_it() {
    // GIVEN `g() -> i64 | A` with `A: Convert<B>` and `f() -> i64 | B`
    with_prelude();
    let header = "\
enum A: Error { Fail }
enum B: Error { Wrap }
extend A: Convert<B> {
    fn convert(self) -> B { B.Wrap }
}
fn g() -> i64 | A { Err(A.Fail) }
";
    // WHEN `f` returns `g()` directly without `?`
    let src = format!("{header}fn f() -> i64 | B {{\n    g()\n}}\nfn main() {{}}\n");
    let d = single_code("tail pass-up", &src, Code::Mismatch, "g()");
    // THEN E0032 offers prose help and no fix (ADR 0054)
    assert!(d.help().is_some(), "{d:?}");
    assert!(d.fixes().is_empty(), "{d:?}");

    // WHEN `f` returns `g()` with `?` it checks clean, and a non-convertible error gets no help
    let no_conv = "\
enum A: Error { Fail }
enum C: Error { Other }
fn g() -> i64 | A { Err(A.Fail) }
fn f() -> i64 | C {
    g()
}
fn main() {}
";
    let d = single_code("no convert", no_conv, Code::Mismatch, "g()");
    assert!(d.help().is_none(), "{d:?}");
    assert!(d.fixes().is_empty(), "{d:?}");

    // WHEN `f` returns a plain `i64` and `g()` returns `i64 | A`, no `?` help is offered
    let plain_ret = format!("{header}fn f() -> i64 {{\n    g()\n}}\nfn main() {{}}\n");
    let d = single_code("plain return", &plain_ret, Code::Mismatch, "g()");
    assert!(d.help().is_none(), "{d:?}");
    assert!(d.fixes().is_empty(), "{d:?}");
}

#[test]
fn fail_of_never_and_poisoned_operands_should_report_expected_codes() {
    // GIVEN the standard prelude and a generic error enum
    with_prelude();
    let header = "\
enum W<T>: Error {
    Empty
}
";
    // WHEN `fail` wraps a `return` operand or a branching `return`
    // THEN each checks clean without unreachable-branch panics
    let clean_rows = [
        (
            "fail of return",
            "fn f() -> i64 | string {\n    fail (return Ok(0))\n}\n",
        ),
        (
            "fail of if returning never",
            "fn f(c: bool) -> i64 | string {\n    fail if c { return Ok(0) } else { return Ok(1) }\n}\n",
        ),
    ];
    for (name, body) in clean_rows {
        let src = format!("{header}{body}fn main() {{}}\n");
        let (_, ds) = checked(&src);
        assert!(ds.is_empty(), "{name}: {ds:?}");
    }

    // WHEN `fail` runs in a plain function on a `never` operand
    // THEN it reports E0213 without a type-name help suggestion
    let never_plain =
        format!("{header}fn f() -> i64 {{\n    fail (return 0)\n}}\nfn main() {{}}\n");
    let d = single_code(
        "fail return in plain fn",
        &never_plain,
        Code::CannotFail,
        "fail",
    );
    assert!(d.help().is_none(), "{d:?}");

    // WHEN `fail` runs in a plain function on an open-inference operand
    // THEN it reports E0213 without a type-name help suggestion
    let open_plain = format!("{header}fn f() -> i64 {{\n    fail W.Empty\n}}\nfn main() {{}}\n");
    let (_, ds) = checked(&open_plain);
    let cannot_fail: Vec<_> = ds.iter().filter(|d| d.code() == Code::CannotFail).collect();
    assert_eq!(cannot_fail.len(), 1, "{ds:?}");
    assert!(cannot_fail[0].help().is_none(), "{cannot_fail:?}");

    // WHEN `fail` or `?` receives an already-reported or open-error operand
    // THEN each reports exactly one diagnostic without cascading
    let err_rows = [
        (
            "fail unknown name",
            "fn f() -> i64 | string {\n    fail unknown\n}\n",
            Code::BindingNotFound,
        ),
        (
            "fail if with unknown branch",
            "fn f(c: bool) -> i64 | string {\n    fail if c { unknown } else { \"a\" }\n}\n",
            Code::BindingNotFound,
        ),
        (
            "poisoned result try",
            "fn f() -> i64 | string {\n    let r: i64 | string = unknown\n    r?\n}\n",
            Code::BindingNotFound,
        ),
        (
            "poisoned optional try",
            "fn f() -> i64? {\n    let o: i64? = unknown\n    o?\n}\n",
            Code::BindingNotFound,
        ),
        (
            "open error in plain fn try",
            "fn f() -> i64 {\n    Ok(1)?\n}\n",
            Code::CannotFail,
        ),
    ];
    for (name, body, code) in err_rows {
        let src = format!("{header}{body}fn main() {{}}\n");
        let (_, ds) = checked(&src);
        assert_eq!(ds.len(), 1, "{name}: {ds:?}");
        assert_eq!(ds[0].code(), code, "{name}: {ds:?}");
    }
}

#[test]
fn try_with_mismatched_open_generic_error_should_report_expected_code() {
    // GIVEN generic error enums with and without a defaultable field
    with_prelude();
    let header = "\
enum W<T>: Error {
    Empty
}
struct WrapErr<T>: Error {
    v: T
    fn to_string(self) -> string { \"w\" }
}
fn make_w<T>(x: [T]) -> i64 | W<T> {
    let _ = x
    Err(W.Empty)
}
fn make_int_w<T>(x: T) -> i64 | WrapErr<T> {
    Err(WrapErr(v: x))
}
";
    // WHEN `make_w([])?` cannot infer `T`
    // THEN it reports E0050 at `make_w`
    let open_src =
        format!("{header}fn f() -> i64 | string {{\n    make_w([])?\n}}\nfn main() {{}}\n");
    single_code("open generic try", &open_src, Code::CannotInfer, "make_w");

    // WHEN `make_int_w(1)?` defaults `?int` to `i64` before failing conversion to `string`
    // THEN it reports E0216
    let defaulted_src =
        format!("{header}fn f() -> i64 | string {{\n    make_int_w(1)?\n}}\nfn main() {{}}\n");
    single_code(
        "defaulted generic try",
        &defaulted_src,
        Code::NoConversion,
        "?",
    );
}

#[test]
fn fail_no_conversion_help_and_targets_should_match_each_error_shape() {
    // GIVEN user error structs, a move-only error, and generic/labeled target enums
    with_prelude();
    let stand_ins = STAND_INS.join("\n");
    let header = format!(
        "{stand_ins}
struct ConfigError: Error {{
    fn to_string(self) -> string {{ \"cfg\" }}
}}
struct MyError: Error {{
    fn to_string(self) -> string {{ \"my\" }}
}}
struct MoveErr: NoCopy, Error {{
    fn to_string(self) -> string {{ \"move\" }}
}}
enum CfgLabeled: Error {{
    Io(cause: IoError)
}}
enum W<T>: Error {{
    Empty
}}
fn make_io() -> IoError {{
    IoError.NotFound(path: \"a\")
}}
"
    );
    let rows = [
        (
            "call operand to string",
            "fn f() -> i64 | string {\n    fail MyError()\n}\n",
            "MyError()",
            true,
        ),
        (
            "call operand to labeled variant",
            "fn f() -> i64 | CfgLabeled {\n    fail make_io()\n}\n",
            "make_io()",
            true,
        ),
        (
            "generic enum target",
            "fn f(io: IoError) -> i64 | W<i64> {\n    fail io\n}\n",
            "io",
            true,
        ),
        (
            "move-only source has no extend help",
            "fn f() -> i64 | ConfigError {\n    fail MoveErr()\n}\n",
            "MoveErr()",
            false,
        ),
        (
            "move-only target has no extend help",
            "fn f() -> i64 | MoveErr {\n    fail MyError()\n}\n",
            "MyError()",
            false,
        ),
        (
            "struct source gets extend help",
            "fn f() -> i64 | ConfigError {\n    fail MyError()\n}\n",
            "MyError()",
            true,
        ),
        (
            "vowel-initial type param target",
            "fn f<Abc: Error>(p: string) -> i64 | Abc {\n    let _ = read_file(p)?\n    0\n}\n",
            "?",
            true,
        ),
    ];
    for (name, body, under, want_help) in rows {
        let src = format!("{header}{body}fn main() {{}}\n");
        let d = single_code(name, &src, Code::NoConversion, under);
        assert_eq!(d.help().is_some(), want_help, "{name}: {d:?}");
    }
}

#[test]
fn annotated_closure_fail_and_question_should_report_expected_codes() {
    // GIVEN the standard prelude and `IoError` stand-ins
    with_prelude();
    let stand_ins = STAND_INS.join("\n");
    let header = format!(
        "{stand_ins}
struct ConfigError: Error {{
    fn to_string(self) -> string {{ \"cfg\" }}
}}
fn load_str() -> i64 | string {{
    Ok(1)
}}
fn id_fn<T>(f: (T) -> T) -> (T) -> T {{ f }}
"
    );
    // WHEN a closure whose target settles to `unit | string` has a valueless statement tail
    // THEN it checks clean
    let settled_tail = format!(
        "{header}fn main() {{\n    let f = id_fn(x => {{\n        let y: unit | string = x\n        let _ = y\n        if true {{ print(\"hi\") }}\n    }})\n    let _ = f\n}}\n"
    );
    let (_, ds) = checked(&settled_tail);
    assert!(
        ds.is_empty(),
        "settled unit | string valueless tail: {ds:?}"
    );

    // WHEN an annotated closure violates `fail` or `?` rules
    // THEN each reports its expected code and help presence
    let err_rows = [
        (
            "optional closure with result ?",
            "fn main() {\n    let f: () -> i64? = () => {\n        let _ = load_str()?\n        None\n    }\n    let _ = f\n}\n",
            Code::CannotFail,
            "?",
            true,
        ),
        (
            "plain closure with non-error fail",
            "fn main() {\n    let f: () -> i64 = () => { fail 5 }\n    let _ = f\n}\n",
            Code::CannotFail,
            "fail",
            false,
        ),
        (
            "plain closure with result ?",
            "fn main() {\n    let f: () -> i64 = () => { load_str()? }\n    let _ = f\n}\n",
            Code::CannotFail,
            "?",
            true,
        ),
        (
            "result closure with optional ?",
            "fn main() {\n    let f: (i64?) -> i64 | string = o => { Ok(o?) }\n    let _ = f\n}\n",
            Code::QuestionOnOptional,
            "?",
            true,
        ),
        (
            "plain closure with optional ?",
            "fn main() {\n    let f: (i64?) -> i64 = o => { o? }\n    let _ = f\n}\n",
            Code::QuestionOnOptional,
            "?",
            true,
        ),
        (
            "result closure no conversion",
            "fn main() {\n    let f: (IoError) -> i64 | ConfigError = io => { fail io }\n    let _ = f\n}\n",
            Code::NoConversion,
            "io",
            true,
        ),
        (
            "result closure fail mismatch",
            "fn main() {\n    let f: () -> i64 | string = () => { fail 5 }\n    let _ = f\n}\n",
            Code::Mismatch,
            "5",
            false,
        ),
    ];
    for (name, body, code, under, want_help) in err_rows {
        let src = format!("{header}{body}");
        let d = single_code(name, &src, code, under);
        assert_eq!(d.help().is_some(), want_help, "{name}: {d:?}");
    }
}

#[test]
fn pass_up_suggestions_and_result_qdot_edges_should_report_expected_codes() {
    // GIVEN helpers for non-postfix results, optional results, bare methods, and move-only values
    with_prelude();
    let header = "\
struct S { x: i64 }
extend S {
    fn m(self) -> i64 | string { Ok(1) }
}
struct File: NoCopy { name: string }
fn make_s() -> S { S(x: 1) }
fn g() -> i64 | string { Ok(1) }
fn next_opt_res() -> i64? | string { Ok(None) }
fn open() -> File | string { Ok(File(name: \"a\")) }
fn apply_res<E: Error>(f: () -> i64 | E) -> i64 | E { f() }
";
    // WHEN a block expression holding a move-only result is tried with `?`
    // THEN it checks clean
    let move_branch = format!(
        "{header}fn f() -> File | string {{\n    ({{ let _ = 0; open() }})?\n}}\nfn main() {{}}\n"
    );
    let (_, ds) = checked(&move_branch);
    assert!(ds.is_empty(), "{ds:?}");

    // WHEN `r?.pop()` runs on an array inside a result
    // THEN it reports E0021 because `r?` yields a temporary value
    let pop_src = format!(
        "{header}fn f(r: [i64] | string) -> i64? | string {{\n    r?.pop()\n}}\nfn main() {{}}\n"
    );
    single_code(
        "result pop temporary",
        &pop_src,
        Code::AssignToExpression,
        "r?",
    );

    // WHEN pass-up suggestions and result `?.` edges trigger diagnostics
    // THEN each reports its expected single diagnostic code
    let err_rows = [
        (
            "unannotated closure mismatch",
            "fn main() {\n    let f = () => {\n        let x: i64 = g()\n        x\n    }\n    let _ = f\n}\n",
            Code::Mismatch,
        ),
        (
            "open target closure mismatch",
            "fn main() {\n    let _ = apply_res(() => {\n        let x: i64 = g()\n        x\n    })\n}\n",
            Code::Mismatch,
        ),
        (
            "open error result mismatch",
            "fn f() -> i64 | string {\n    let r = Ok(1)\n    let x: i64 = r\n    x\n}\nfn main() {}\n",
            Code::Mismatch,
        ),
        (
            "non-postfix mismatch pass-up",
            "fn f(c: bool) -> i64 | string {\n    let x: i64 = if c { g() } else { g() }\n    x\n}\nfn main() {}\n",
            Code::Mismatch,
        ),
        (
            "non-postfix if-let pass-up",
            "fn f(c: bool) -> i64 | string {\n    if let x = if c { g() } else { g() } {\n        let _ = x\n    }\n    0\n}\nfn main() {}\n",
            Code::AlwaysMatches,
        ),
        (
            "while let optional result pass-up",
            "fn f() -> i64 | string {\n    while let x = next_opt_res() {\n        let _ = x\n    }\n    0\n}\nfn main() {}\n",
            Code::AlwaysMatches,
        ),
        (
            "let mut else result pass-up",
            "fn f() -> i64 | string {\n    let mut x = g() else { return Ok(0) }\n    x = Ok(1)\n    x\n}\nfn main() {}\n",
            Code::AlwaysMatches,
        ),
        (
            "unused bare method result",
            "fn f() -> i64 | string {\n    make_s().m()\n    0\n}\nfn main() {}\n",
            Code::UnusedResult,
        ),
        (
            "failed try result field write",
            "fn f(r: S | string) -> unit {\n    r?.x = 1\n}\nfn main() {}\n",
            Code::CannotFail,
        ),
        (
            "non-struct result field write",
            "fn f(r: i64 | string) -> unit | string {\n    r?.x = 1\n}\nfn main() {}\n",
            Code::NoMember,
        ),
    ];
    for (name, body, code) in err_rows {
        let src = format!("{header}{body}");
        let (_, ds) = checked(&src);
        assert_eq!(ds.len(), 1, "{name}: {ds:?}");
        assert_eq!(ds[0].code(), code, "{name}: {ds:?}");
    }

    let failed_pop =
        format!("{header}fn f(r: [i64] | string) -> i64? {{\n    r?.pop()\n}}\nfn main() {{}}\n");
    let (_, ds) = checked(&failed_pop);
    let codes: Vec<_> = ds.iter().map(Diagnostic::code).collect();
    assert_eq!(codes, vec![Code::CannotFail], "{ds:?}");
}

#[test]
fn unit_result_closure_bare_return_should_report_return_needs_value() {
    // GIVEN an annotated `unit | string` closure and an inferred-return closure settled to
    // `unit | string` in its body
    with_prelude();
    let annotated = "fn main() {\n    let f: () -> unit | string = () => { if true { return }; print(\"\") }\n    let _ = f\n}\n";
    let settled = "fn id_fn<T>(f: (T) -> T) -> (T) -> T { f }\nfn main() {\n    let _ = id_fn(x => { let y: unit | string = x; let _ = y; if true { return }; Ok(print(\"\")) })\n}\n";

    // WHEN both closures use a bare `return`
    // THEN the annotated closure stays clean and the inferred-return closure reports E0036
    let (_, ds) = checked(annotated);
    assert!(ds.is_empty(), "{ds:?}");
    drop(single_code(
        "settled unit result closure",
        settled,
        Code::ReturnNeedsValue,
        "return",
    ));
}
