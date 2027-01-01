//! The poison rule. A poisoned value has a type only when the source states it apart from the
//! failed part. Each reader reads a typed poisoned value as any value of that type.

use super::*;
use Code::{CoalesceNotOptional, MayBeNone};

/// The lines of the fixture, each with the errors whose primary line is that line. A typed
/// poisoned `bool` or `string` gets the true E0048 of `??`; an untyped value gets none.
#[test]
fn a_chain_fixture_should_read_a_poisoned_value_as_any_reader() {
    let src = include_str!("../../../tests/diagnostics/E0062-chain-no-cascade.sisu");
    let (_, ds) = checked_with(PRELUDE_SOURCE, src);
    let found = errors(src, &ds);
    let lines: [(&str, usize, &[Wanted]); 20] = [
        (
            "(c.v < 1) ?? false",
            122,
            &[(CoalesceNotOptional, (122, 11)), (MayBeNone, (122, 12))],
        ),
        (
            "(!c.b) ?? false",
            130,
            &[(CoalesceNotOptional, (130, 11)), (MayBeNone, (130, 13))],
        ),
        (
            "(c.b && k) ?? false",
            134,
            &[(CoalesceNotOptional, (134, 11)), (MayBeNone, (134, 12))],
        ),
        (
            "(if c.b { 1 } else { 2 }) ?? 0",
            175,
            &[(CoalesceNotOptional, (175, 11)), (MayBeNone, (175, 15))],
        ),
        ("(-c.v) ?? 0", 126, &[(MayBeNone, (126, 13))]),
        (
            "(if k { c.v } else { 1 }) ?? 0",
            155,
            &[(MayBeNone, (155, 19))],
        ),
        (
            "(match p { A => c.v; B => 1 }) ?? 0",
            159,
            &[(MayBeNone, (159, 27))],
        ),
        (
            "(if k { if k { c.v } else { 1 } } else { 1 }) ?? 0",
            163,
            &[(MayBeNone, (163, 26))],
        ),
        (
            "(if k { 1 } else if k { c.v } else { 1 }) ?? 0",
            167,
            &[(MayBeNone, (167, 35))],
        ),
        (
            "(match p { A => if k { c.v } else { 1 }; B => 1 }) ?? 0",
            171,
            &[(MayBeNone, (171, 34))],
        ),
        (
            "(if let x = c.v { x } else { 0 }) ?? 0",
            318,
            &[(MayBeNone, (318, 23))],
        ),
        (
            "(c.v == 1) ?? false",
            210,
            &[(CoalesceNotOptional, (210, 11)), (MayBeNone, (210, 12))],
        ),
        (
            "\"{c.v}\" ?? \"\"",
            214,
            &[(CoalesceNotOptional, (214, 11)), (MayBeNone, (214, 13))],
        ),
        ("[c.v] ?? [1]", 218, &[(MayBeNone, (218, 12))]),
        ("Bx().wrap(c.v) ?? 0", 196, &[(MayBeNone, (196, 21))]),
        ("dbg(c.v) ?? 0", 290, &[(MayBeNone, (290, 15))]),
        ("x.get(c.v) ?? 0", 302, &[(MayBeNone, (302, 17))]),
        (
            "match c.v { Some(\"a\") => {}; _ => {} }",
            254,
            &[(MayBeNone, (254, 11))],
        ),
        (
            "match c.v { Some(Some(x)) => {}; _ => {} }",
            258,
            &[(MayBeNone, (258, 11))],
        ),
        ("match c.e { A => {} }", 274, &[(MayBeNone, (274, 11))]),
    ];
    let mut red = Vec::new();
    for (form, line, wanted) in lines {
        let here: Vec<Wanted> = found
            .iter()
            .copied()
            .filter(|&(_, (at_line, _))| at_line == line)
            .collect();
        if here != wanted {
            red.push(format!(
                "line {line} `{form}`: found {here:?}, wanted {wanted:?}"
            ));
        }
    }
    assert!(
        red.is_empty(),
        "{} red lines:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn rejected_error_side_should_report_once() {
    // GIVEN a function with a rejected error side on a parameter type
    with_prelude();
    let src = "\
fn f(a: i64 | bool) -> i64 { 1 }
fn main() {
    let s: string = f(1)
    let _ = s
}
";
    // WHEN the program is checked
    // THEN it reports the unmet bound on the parameter and keeps calls typed `i64`
    codes(
        src,
        &[(Code::NotConform, (1, 15)), (Code::Mismatch, (3, 21))],
    );
}

#[test]
fn rejected_failure_should_report_once() {
    type PoisonRow<'a> = (&'a str, &'a str, &'a [(Code, (usize, usize))]);
    // GIVEN the standard prelude and `IoError` stand-ins
    with_prelude();
    let stand_ins = results::STAND_INS.join("\n");
    let rows: &[PoisonRow<'_>] = &[
        (
            "row 1: calls of poisoned return type",
            "fn f() -> i64 | bool { Ok(1) }\n\
fn g() -> i64 | IoError {\n    let _ = f()?\n    let _ = f()\n    f() ?? 0\n}\nfn main() {}\n",
            &[(Code::NotConform, (1, 17))],
        ),
        (
            "row 2: body of poisoned return type",
            "fn f(p: string) -> string | bool {\n    let _t = read_file(p)?\n    fail true\n}\nfn main() {}\n",
            &[(Code::NotConform, (1, 29))],
        ),
        (
            "row 4: rejected fail stays never and triggers W0001",
            "fn g() -> i64 {\n    fail \"x\"\n    print(1)\n    0\n}\nfn main() {}\n",
            &[(Code::CannotFail, (2, 5)), (Code::UnreachableCode, (3, 5))],
        ),
        (
            "row 5: rejected ? on result stays typed",
            "fn g(p: string) -> i64 {\n    read_file(p)?.len()\n}\nfn main() {}\n",
            &[(Code::CannotFail, (2, 17))],
        ),
        (
            "row 6: rejected ? on optional stays typed",
            "fn g(o: string?) -> i64 {\n    (o?).len()\n}\nfn main() {}\n",
            &[(Code::QuestionOnOptional, (2, 7))],
        ),
        (
            "row 7: rejected ? on plain value stays typed",
            "fn g() -> i64 | string {\n    let x: i64 = 5?\n    x\n}\nfn main() {}\n",
            &[(Code::QuestionOnPlain, (2, 18))],
        ),
        (
            "row 8: calls of catch-all spelling return type",
            "fn f() -> i64 | any Error { Ok(1) }\n\
fn g() -> i64 | IoError {\n    let _ = f()?\n    let _ = f()\n    f() ?? 0\n}\nfn main() {}\n",
            &[(Code::CatchAllSpelling, (1, 17))],
        ),
    ];
    // WHEN each program is checked
    // THEN each reports only the expected codes and positions
    for &(name, body, want) in rows {
        let src = format!("{stand_ins}\n{body}");
        let (_, ds) = checked(&src);
        let got: Vec<(Code, (usize, usize))> =
            ds.iter().map(|d| (d.code(), at(&src, d.span()))).collect();
        let offset = stand_ins.lines().count() + 1;
        let shifted: Vec<(Code, (usize, usize))> = want
            .iter()
            .map(|&(c, (l, col))| (c, (l + offset, col)))
            .collect();
        assert_eq!(got, shifted, "{name}: {ds:?}");
    }
}
