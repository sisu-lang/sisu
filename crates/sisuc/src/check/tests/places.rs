//! Element places: their lowering, the temps of compound operators, the spill, and which roots
//! may be written.

use super::*;

/// Distinct calls, so an index bound out of source order changes the lowering.
#[test]
fn binds_indexes_in_source_order() {
    let printed = lowered(
        "fn outer() -> i64 { 0 }\nfn inner() -> i64 { 0 }\nfn g() {\n    let mut grid = [[0]]\n    grid[outer()][inner()] += 1\n}\nfn main() {}",
    );
    assert!(
        printed.contains(
            "(block (let #1 (call outer)) (let #2 (call inner)) (= (index (index grid#0 #1) #2) (+ (index (index grid#0 #1) #2) 1)))"
        ),
        "{printed}"
    );
    for call in ["(call outer)", "(call inner)"] {
        assert_eq!(printed.matches(call).count(), 1, "{call} in {printed}");
    }
}

/// An index that can exit makes the element write exit, so the call's counted `make()` spills.
#[test]
fn an_exiting_index_spills_the_enclosing_call() {
    assert_eq!(
        printed_g(
            "fn g(c: bool) -> i64 {\n    let mut xs = [0]\n    f(make(), if true {\n        xs[if c { return 0 } else { 0 }] = 1\n        0\n    } else { 0 })\n    2\n}"
        ),
        "(fn g ((c#0 bool)) i64 (block (let mut xs#1 (array 0)) (block (let #2 (call make)) (let #3 (if true (block (= (index xs#1 (if c#0 (block (return 0)) (block 0))) 1) 0) (block 0))) (call f #2 #3)) 2))"
    );
}

/// `struct P` with a `string` field.
const P: &str = "struct P {\n    name: string\n}\n";

/// `+=` and `= +` on a field or an element whose `+` reads the same place append to it.
#[test]
fn same_place_concat_should_lower_to_append() {
    let printed = lowered(&format!(
        "{P}fn k() -> i64 {{ 0 }}\nfn f(mut p: P, i: i64, t: string) {{\n    let mut names = [\"a\"]\n    p.name += \"x\"\n    p.name = p.name + \"x\"\n    names[i] += \"x\"\n    names[0] = names[0] + \"x\"\n    names[k()] += t\n}}\nfn main() {{}}"
    ));
    assert!(
        printed.contains(
            "(block (let mut names#3 (array \"a\")) (block (append (. p#0 name) \"x\")) (append (. p#0 name) \"x\") (block (append (index names#3 i#1) \"x\")) (append (index names#3 0) \"x\") (block (let #4 (call k)) (append (index names#3 #4) t#2)))"
        ),
        "{printed}"
    );
}

/// A `+` that reads another place, reads it through a different literal index or an index that
/// is not a local or a literal,
/// prepends, or has a right operand that can exit stays an assignment of a `concat`.
#[test]
fn different_place_concat_should_not_lower_to_append() {
    let printed = lowered(&format!(
        "{P}fn f() -> i64 {{ 0 }}\nfn g(mut p: P, q: P, c: bool) {{\n    let mut names = [\"a\"]\n    p.name = q.name + \"x\"\n    names[0] = names[1] + \"x\"\n    names[f()] = names[f()] + \"x\"\n    p.name = \"x\" + p.name\n    p.name += (if c {{ return }} else {{ \"x\" }})\n}}\nfn main() {{}}"
    ));
    assert!(!printed.contains("(append"), "{printed}");
    assert!(
        printed.contains(
            "(= (. p#0 name) (concat (. q#1 name) \"x\")) (= (index names#3 0) (concat (index names#3 1) \"x\")) (= (index names#3 (call f)) (concat (index names#3 (call f)) \"x\")) (= (. p#0 name) (concat \"x\" (. p#0 name))) (block (= (. p#0 name) (block (let #4 (. p#0 name)) (let #5 (if c#2 (block (return)) (block \"x\"))) (concat #4 #5))))"
        ),
        "{printed}"
    );
}

/// "The same place" follows a chain of fields and an index inside a field root's base.
#[test]
fn same_place_should_follow_fields_and_elements() {
    let printed = lowered(
        "struct Q {\n    name: string\n}\nstruct P {\n    q: Q\n    r: Q\n}\nfn f(mut p: P, mut ps: [P], i: i64, j: i64, q: Q) {\n    p.q.name = p.q.name + \"x\"\n    ps[i].q.name = ps[i].q.name + \"x\"\n    p.q.name = p.r.name + \"x\"\n    ps[i].q.name = ps[j].q.name + \"x\"\n    p.q.name = q.name + \"x\"\n}\nfn main() {}",
    );
    assert!(
        printed.contains(
            "(append (. (. p#0 q) name) \"x\") (append (. (. (index ps#1 i#2) q) name) \"x\") (= (. (. p#0 q) name) (concat (. (. p#0 r) name) \"x\")) (= (. (. (index ps#1 i#2) q) name) (concat (. (. (index ps#1 j#3) q) name) \"x\")) (= (. (. p#0 q) name) (concat (. q#4 name) \"x\"))"
        ),
        "{printed}"
    );
}

/// "The same place" follows struct fields:
/// the same fields of the same root append, and another field or another root does not.
#[test]
fn writes_through_struct_fields_should_append_only_to_the_same_place() {
    let printed = lowered(
        "struct In {\n    a: string\n}\nstruct S {\n    a: string\n    b: string\n    i: In\n    \
         j: In\n}\nstruct Q {\n    name: string\n}\nstruct H {\n    q: Q\n    r: Q\n}\n\
         fn f(mut s: S, mut h: H) {\n    s.a = s.a + \"x\"\n    s.a = s.b + \"x\"\n    \
         s.i.a = s.i.a + \"x\"\n    s.i.a = s.j.a + \"x\"\n    h.q.name = h.q.name + \"x\"\n    \
         h.q.name = h.r.name + \"x\"\n}\nfn main() {}",
    );
    let parts = [
        "(append (. s#0 a) \"x\")",
        "(= (. s#0 a) (concat (. s#0 b) \"x\"))",
        "(append (. (. s#0 i) a) \"x\")",
        "(= (. (. s#0 i) a) (concat (. (. s#0 j) a) \"x\"))",
        "(append (. (. h#1 q) name) \"x\")",
        "(= (. (. h#1 q) name) (concat (. (. h#1 r) name) \"x\"))",
    ];
    for part in parts {
        assert!(printed.contains(part), "{part} in {printed}");
    }
}

#[test]
fn element_of_a_let() {
    let src = "fn main() {\n    let xs = [0]\n    xs[0] = 1\n}";
    let d = diagnostic(src, Code::AssignToImmutable, (3, 5, "xs[0] = 1"), &[(2, 9)]);
    fix_removes_its_code(src, &d);
}

#[test]
fn element_of_an_optional_array() {
    let d = diagnostic(
        "fn main() {\n    let mut m: [i64]? = None\n    m[0] = 1\n}",
        Code::MayBeNone,
        (3, 5, "m"),
        &[],
    );
    assert!(d.fixes().is_empty(), "{d:?}");
}

/// A compound assignment to an element or a field reports what the same statement on a local of
/// the same type reports: the same codes, at the same places relative to the target.
#[test]
fn compound_assignment_should_report_as_a_local_would() {
    let types = [
        "string", "string?", "bool", "i64", "i64?", "f64", "f64?", "u8",
    ];
    let values = ["'x'", "c", "1", "\"s\"", "1.5", "true"];
    for ty in types {
        for op in ["+=", "-=", "*="] {
            for value in values {
                let reported = |place: &str, binding: &str| {
                    let src = format!(
                        "struct P {{\n    f: {ty}\n}}\nfn f(c: char, mut p: P) {{\n    {binding}\n    {place} {op} {value}\n}}\nfn main() {{}}"
                    );
                    // Line 6 holds the statement; past the target, which starts at column 5,
                    // its columns shift by the target's length.
                    let at = |(line, col): (usize, usize)| match (line, col) {
                        (6, 6..) => (0, col - place.len()),
                        (6, _) => (0, col),
                        _ => (line, col),
                    };
                    let found: Vec<_> = found(&src)
                        .into_iter()
                        .filter(|(code, _, _)| *code != Code::NeverReassigned)
                        .map(|(code, pos, secondary)| {
                            (
                                code,
                                at(pos),
                                secondary.into_iter().map(at).collect::<Vec<_>>(),
                            )
                        })
                        .collect();
                    (found, src)
                };
                let (local, src) = reported("x", "let mut x = p.f");
                for (place, binding) in [("xs[0]", "let mut xs = [p.f]"), ("p.f", "let y = 0")] {
                    let (other, other_src) = reported(place, binding);
                    assert_eq!(other, local, "{other_src}\nagainst\n{src}");
                }
            }
        }
    }
}

/// A `?.push` writes the optional the place stores, with a `Some` step. A `?.` that only chains
/// what an earlier `?.` made optional adds none: the place of `c?.items?.push` over `items:
/// [i64]` is the field of the object that `?.` binds. The object is bound where it is present.
#[test]
fn push_through_a_safe_access_should_lower_to_a_some_step_of_a_stored_optional() {
    let class = "struct C {\n    items: [i64]\n    maybe: [i64]?\n}\n";
    for (src, part, absent) in [
        (
            "fn main() {\n    let mut xs: [i64]? = [1]\n    xs?.push(2)\n}".to_owned(),
            "(push (some xs#0) 2)",
            "",
        ),
        (
            "fn main() {\n    let mut gs: [[i64]?] = [[1]]\n    gs[0]?.push(2)\n}".to_owned(),
            "(push (some (index gs#0 0)) 2)",
            "",
        ),
        (
            format!("{class}fn f(mut c: C?) {{ c?.items?.push(1) }}\nfn main() {{}}"),
            "(fn f ((mut c#0 C?)) unit (block (block (push (. (some c#0) items) 1))))",
            "(some (. #1 items))",
        ),
        (
            format!("{class}fn f(mut c: C?) {{ c?.maybe?.push(1) }}\nfn main() {{}}"),
            "(fn f ((mut c#0 C?)) unit (block (block (push (some (. (some c#0) maybe)) 1))))",
            "",
        ),
        (
            format!("{class}fn f(mut c: C) {{ c.maybe?.push(1) }}\nfn main() {{}}"),
            "(push (some (. c#0 maybe)) 1)",
            "",
        ),
    ] {
        contains(&src, &[part]);
        assert!(
            absent.is_empty() || !lowered(&src).contains(absent),
            "{src}"
        );
    }
}

/// A mistake inside the index of a `push` receiver is reported once, as it is in the index of
/// an element write.
#[test]
fn push_should_report_a_mistake_in_its_receiver_once() {
    for (row, src, expected) in [
        (
            "unused binding",
            "fn main() {\n    let mut xss = [[1]]\n    xss[{\n        let t = 0\n        0\n    }].push(2)\n    print(xss)\n}",
            vec![(Code::UnusedVariable, (4, 13))],
        ),
        (
            "assignment to a let",
            "fn main() {\n    let y = 0\n    let mut xss = [[1]]\n    xss[{\n        y = 1\n        0\n    }].push(2)\n    print(xss)\n}",
            vec![(Code::AssignToImmutable, (5, 9))],
        ),
        (
            "receiver that cannot change, and an assignment in its index",
            "fn main() {\n    let y = 0\n    let xss = [[1]]\n    xss[{\n        y = 1\n        0\n    }].push(2)\n}",
            vec![
                (Code::AssignToImmutable, (4, 5)),
                (Code::AssignToImmutable, (5, 9)),
            ],
        ),
    ] {
        judge_unused();
        let found: Vec<_> = checked(src)
            .1
            .iter()
            .map(|d| (d.code(), at(src, d.span())))
            .collect();
        assert_eq!(found, expected, "row `{row}`");
    }
}

/// Each nested receiver is checked once, so the expressions checked grow in step with the
/// source. A receiver checked twice at each level doubles them at each level.
#[test]
fn push_should_check_nested_receivers_in_linear_steps() {
    let checks = |depth: usize| {
        let mut push = "xss[0].push(1)".to_owned();
        for _ in 0..depth {
            push = format!("xss[{{\n{push}\n0\n}}].push(1)");
        }
        let src = format!("fn main() {{\n    let mut xss = [[1]]\n{push}\n    print(xss)\n}}");
        EXPR_CHECKS.set(0);
        assert!(checked(&src).0.is_some(), "{src}");
        EXPR_CHECKS.get()
    };
    assert_near_linear(checks(4), checks(8), checks(12));
}

/// A push receiver moves the operands of its place into the value it reads, and back out into
/// the `Push`: no node of a tree is cloned. A clone at each level of nested receivers copies
/// every level inside it, so the work grows with the square of the depth.
#[test]
fn push_should_not_clone_the_nodes_of_its_receiver() {
    // 8 levels: a clone at any one level breaks the count of 0.
    let mut push = "xss[0].push(1)".to_owned();
    for _ in 0..8 {
        push = format!("xss[{{\n{push}\n0\n}}].push(1)");
    }
    let src = format!("fn main() {{\n    let mut xss = [[1]]\n{push}\n    print(xss)\n}}");
    tir::CLONED_EXPRS.set(0);
    assert!(checked(&src).0.is_some(), "{src}");
    assert_eq!(tir::CLONED_EXPRS.get(), 0, "{src}");
}

/// The help of E0062 at the optional array of an element place. `if let` of the array binds a
/// copy, which is no place, so the help names the object of the `?.` that makes the array
/// optional, or says nothing; a read keeps its help. The fixtures pin the text.
#[test]
fn an_element_target_help_should_name_what_gives_a_place() {
    let rows = [(
        "local",
        "fn main() {\n    let mut xs: [i64]? = [1]\n    xs[0] = 2\n}".to_owned(),
        "xs",
        false,
    )];
    for (row, src, text, helps) in rows {
        let start = src.rfind(text).expect("the row should hold its target");
        let line = src[..start].matches('\n').count() + 1;
        let col = start - src[..start].rfind('\n').map_or(0, |n| n + 1) + 1;
        let d = diagnostic_row(row, &src, Code::MayBeNone, (line, col, text), &[]);
        assert_eq!(d.help().is_some(), helps, "row `{row}`");
        assert!(d.fixes().is_empty(), "row `{row}`");
    }
}

/// `p.a = p.b + "x"` reads another field of the same object, so it is no append to `p.a`.
#[test]
fn concat_of_another_field_of_the_same_object_should_not_be_an_append() {
    let printed = lowered(
        "struct P {\n    a: string\n    b: string\n}\nfn f(mut p: P) {\n    p.a = p.b + \"x\"\n}\nfn main() {}",
    );
    assert!(!printed.contains("(append"), "{printed}");
    assert!(
        printed.contains("(= (. p#0 a) (concat (. p#0 b) \"x\"))"),
        "{printed}"
    );
}

/// One row of the test below: its name, its program with `%%` for the statement, the write, the
/// read that must agree with it, and the errors of the write.
type HiddenRow<'a> = (&'a str, &'a str, &'a str, Option<&'a str>, Vec<Wanted>);

/// A name can be hidden by a type parameter or an associated type. A write to it gives the code
/// of a read of it in the same place. It does not say that the name is a function. A constant
/// wins, and a name with no hiding stays as it was. Three rows have no read to agree with:
/// `p639-const`, `p639-constelem` and `p639-readfn`. A constant cannot be assigned, and `print` is
/// a function.
#[test]
#[expect(clippy::too_many_lines, reason = "one table of rows")]
fn an_assignment_to_a_hidden_name_should_report_what_a_read_reports() {
    const SOURCE: &str = "interface I { type Item; fn m(self) }\nfn Item() {}\nstruct C: I { type Item = i64; fn m(self) { %% } }\nfn main() { Item() }";
    const TYPE_PARAM: Code = Code::TypeAsValue;
    // `%%` is the statement of the row, in its program.
    let rows: [HiddenRow<'_>; 18] = [
        (
            "p639a",
            "fn T() {}\nfn q<T>() { %% }\nfn main() {}",
            "T = 1",
            Some("let a = T"),
            vec![(TYPE_PARAM, (2, 13))],
        ),
        (
            "p639-fnelem",
            "fn T() {}\nfn q<T>() { %% }\nfn main() { T() }",
            "T[0] = 1",
            Some("let _a = T[0]"),
            vec![(TYPE_PARAM, (2, 13))],
        ),
        (
            "p639-fncompound",
            "fn T() {}\nfn q<T>() { %% }\nfn main() { T() }",
            "T += 1",
            Some("let _a = T + 1"),
            vec![(TYPE_PARAM, (2, 13))],
        ),
        (
            "p639-assoc",
            SOURCE,
            "Item = 1",
            Some("let _a = Item"),
            vec![(TYPE_PARAM, (3, 45))],
        ),
        (
            "p639-assoc-element",
            SOURCE,
            "Item[0] = 1",
            Some("let _a = Item[0]"),
            vec![(TYPE_PARAM, (3, 45))],
        ),
        (
            "p639-prelude",
            "fn q<print>() { %% }\nfn main() {}",
            "print = 1",
            Some("let _a = print"),
            vec![(TYPE_PARAM, (1, 17))],
        ),
        (
            "p639-plain",
            "fn q<T>() { %% }\nfn main() {}",
            "T = 1",
            Some("let _a = T"),
            vec![(TYPE_PARAM, (1, 13))],
        ),
        (
            "p639-struct",
            "struct T { n: i64 }\nfn q<T>() { %% }\nfn main() {}",
            "T = 1",
            Some("let _a = T"),
            vec![(TYPE_PARAM, (2, 13))],
        ),
        (
            "p639-fnpush",
            "fn T() {}\nfn q<T>() { %% }\nfn main() { T() }",
            "T.push(1)",
            Some("let _a = T"),
            vec![(TYPE_PARAM, (2, 13))],
        ),
        (
            "p639-mutarg",
            "fn T() {}\nfn g(mut x: i64) {}\nfn q<T>() { %% }\nfn main() { T() }",
            "g(mut T)",
            Some("let _a = T"),
            vec![(Code::NeverReassigned, (2, 10)), (TYPE_PARAM, (3, 19))],
        ),
        (
            "a type parameter of a struct",
            "fn T() {}\nstruct C<T> { fn m(self) { %% } }\nfn main() {}",
            "T = 1",
            Some("let _a = T"),
            vec![(TYPE_PARAM, (2, 28))],
        ),
        (
            "a type parameter of a method",
            "fn T() {}\nstruct C { fn m<T>(self) { %% } }\nfn main() {}",
            "T = 1",
            Some("let _a = T"),
            vec![(TYPE_PARAM, (2, 28))],
        ),
        (
            "a function with a failed type",
            "fn T(x: Nope) {}\nfn q<T>() { %% }\nfn main() {}",
            "T = 1",
            Some("let _a = T"),
            vec![(Code::UnknownType, (1, 9)), (TYPE_PARAM, (2, 13))],
        ),
        (
            "a local beside the write",
            "fn q<T>() { let mut x = 1; %%; print(x) }\nfn main() {}",
            "T = 1",
            None,
            vec![(TYPE_PARAM, (1, 28))],
        ),
        (
            "a local beside the write to an associated type",
            "interface I { type Item; fn m(self) }\nstruct C: I { type Item = i64; fn m(self) { let mut z = 1; %%; print(z) } }\nfn main() {}",
            "Item = 1",
            None,
            vec![(TYPE_PARAM, (2, 60))],
        ),
        (
            "p639-const",
            "const T = 1\nfn q<T>() { %% }\nfn main() { print(T) }",
            "T = 1",
            None,
            vec![(Code::AssignToImmutable, (2, 13))],
        ),
        (
            "p639-constelem",
            "const T = [1]\nfn q<T>() { %% }\nfn main() { print(T) }",
            "T[0] = 1",
            None,
            vec![
                (Code::ConstantNotKnown, (1, 11)),
                (Code::AssignToImmutable, (2, 13)),
            ],
        ),
        (
            "p639-readfn",
            "fn q() { %% }\nfn main() {}",
            "print = 1",
            None,
            vec![(Code::AssignToFunction, (1, 10))],
        ),
    ];
    let mut failed = Vec::new();
    for (row, program, write, read, wanted) in rows {
        let src = program.replace("%%", write);
        let (_, ds) = checked(&src);
        let got: Vec<_> = ds.iter().map(|d| (d.code(), at(&src, d.span()))).collect();
        if got != wanted {
            failed.push(format!("row `{row}`: found {got:?}, wanted {wanted:?}"));
        }
        let Some(read) = read else { continue };
        let read_src = program.replace("%%", read);
        let (_, read_ds) = checked(&read_src);
        let (Some(w), Some(r)) = (
            ds.iter().find(|d| d.severity() == Severity::Error),
            read_ds.iter().find(|d| d.severity() == Severity::Error),
        ) else {
            failed.push(format!("row `{row}`: the write or the read has no error"));
            continue;
        };
        if w.code() != r.code() {
            failed.push(format!(
                "row `{row}`: the write gives {:?}, the read gives {:?}",
                w.code(),
                r.code()
            ));
        }
    }
    // A read of `T` there is the constant, so it checks clean.
    codes(
        "const T = 1\nfn q<T>() { let _a = T }\nfn main() { print(T) }",
        &[],
    );
    assert!(
        failed.is_empty(),
        "{} red rows:\n{}",
        failed.len(),
        failed.join("\n")
    );
}

const EXITING_INDEX_PARKED_ROWS: [(&str, &str, usize); 26] = [
    (
        "N1: xs[return].push() on struct",
        "struct B {\n    fn push(self) {}\n}\nfn go(b: bool) {\n    let xs = [B()]\n    xs[if b { return } else { 0 }].push()\n}\nfn main() { go(true) }",
        1,
    ),
    (
        "N2: make().xs[return].push() on struct temp",
        "struct B {\n    fn push(self) {}\n}\nstruct S {\n    xs: [B]\n}\nfn make() -> S { S(xs: [B()]) }\nfn go(b: bool) {\n    make().xs[if b { return } else { 0 }].push()\n}\nfn main() { go(true) }",
        1,
    ),
    (
        "N3: s.xs[return].push() on local struct field",
        "struct B {\n    fn push(self) {}\n}\nstruct S {\n    xs: [B]\n}\nfn go(b: bool) {\n    let s = S(xs: [B()])\n    s.xs[if b { return } else { 0 }].push()\n}\nfn main() { go(true) }",
        1,
    ),
    (
        "N5: xs[break].push()",
        "struct B {\n    fn push(self) {}\n}\nfn go() {\n    let xs = [B()]\n    loop {\n        xs[if true { break } else { 0 }].push()\n        break\n    }\n}\nfn main() { go() }",
        1,
    ),
    (
        "N6: xs[continue].push()",
        "struct B {\n    fn push(self) {}\n}\nfn go() {\n    let xs = [B()]\n    for i in 0..2 {\n        xs[if i == 1 { continue } else { 0 }].push()\n    }\n}\nfn main() { go() }",
        1,
    ),
    (
        "N7a: xs[return]?.push()",
        "struct B {\n    fn push(self) {}\n}\nfn go(b: bool) {\n    let xs: [B?] = [B()]\n    xs[if b { return } else { 0 }]?.push()\n}\nfn main() { go(true) }",
        1,
    ),
    (
        "N7b: make().os[return]?.push()",
        "struct B {\n    fn push(self) {}\n}\nstruct S {\n    os: [B?]\n}\nfn make() -> S { S(os: [B()]) }\nfn go(b: bool) {\n    make().os[if b { return } else { 0 }]?.push()\n}\nfn main() { go(true) }",
        1,
    ),
    (
        "N8a: xs[return].bump() plain self colliding with mut self",
        "struct B {\n    fn bump(self) {}\n}\nstruct M {\n    n: i64\n    fn bump(mut self) { self.n += 1 }\n}\nfn go(b: bool) {\n    let xs = [B()]\n    xs[if b { return } else { 0 }].bump()\n}\nfn main() {\n    go(true)\n    let mut m = M(n: 0)\n    m.bump()\n    print(m.n)\n}",
        1,
    ),
    (
        "N8b: make().xs[return].bump() plain self colliding with mut self",
        "struct B {\n    fn bump(self) {}\n}\nstruct M {\n    n: i64\n    fn bump(mut self) { self.n += 1 }\n}\nstruct S {\n    xs: [B]\n}\nfn make() -> S { S(xs: [B()]) }\nfn go(b: bool) {\n    make().xs[if b { return } else { 0 }].bump()\n}\nfn main() {\n    go(true)\n    let mut m = M(n: 0)\n    m.bump()\n    print(m.n)\n}",
        1,
    ),
    (
        "N9: xss[return].len() built-in colliding with mut self",
        "struct M {\n    n: i64\n    fn len(mut self) -> i64 {\n        self.n += 1\n        self.n\n    }\n}\nfn go(b: bool) -> i64 {\n    let xss = [[1]]\n    xss[if b { return 0 } else { 0 }].len()\n}\nfn main() {\n    print(go(true))\n    let mut m = M(n: 0)\n    print(m.len())\n}",
        1,
    ),
    (
        "N10a: xs[return].eq(1) generated op colliding with mut self",
        "struct M {\n    n: i64\n    fn eq(mut self, other: i64) -> bool {\n        self.n += other\n        self.n == other\n    }\n}\nfn go(b: bool) -> bool {\n    let xs = [1]\n    xs[if b { return false } else { 0 }].eq(1)\n}\nfn main() {\n    print(go(true))\n    let mut m = M(n: 0)\n    print(m.eq(1))\n}",
        1,
    ),
    (
        "N10b: xs[return].less(2) generated op colliding with mut self",
        "struct M {\n    n: i64\n    fn less(mut self, other: i64) -> bool {\n        self.n += other\n        self.n < other\n    }\n}\nfn go(b: bool) -> bool {\n    let xs = [1]\n    xs[if b { return false } else { 0 }].less(2)\n}\nfn main() {\n    print(go(true))\n    let mut m = M(n: 0)\n    print(m.less(2))\n}",
        1,
    ),
    (
        "N11a: xss[exit1][exit2].push() nested index",
        "struct B {\n    fn push(self) {}\n}\nfn go(b1: bool, b2: bool) {\n    let xss = [[B()]]\n    xss[if b1 { return } else { 0 }][if b2 { return } else { 0 }].push()\n}\nfn main() { go(true, false) }",
        2,
    ),
    (
        "N11b: make().xss[exit1][exit2].push() nested index on temp",
        "struct B {\n    fn push(self) {}\n}\nstruct S {\n    xss: [[B]]\n}\nfn make() -> S { S(xss: [[B()]]) }\nfn go(b1: bool, b2: bool) {\n    make().xss[if b1 { return } else { 0 }][if b2 { return } else { 0 }].push()\n}\nfn main() { go(true, false) }",
        2,
    ),
    (
        "N12: make().xs[exit1].ys[exit2].push() temp field-index chain",
        "struct B {\n    fn push(self) {}\n}\nstruct Inner {\n    ys: [B]\n}\nstruct Outer {\n    xs: [Inner]\n}\nfn make() -> Outer { Outer(xs: [Inner(ys: [B()])]) }\nfn go(b1: bool, b2: bool) {\n    make().xs[if b1 { return } else { 0 }].ys[if b2 { return } else { 0 }].push()\n}\nfn main() { go(true, false) }",
        2,
    ),
    (
        "N13a: self.xs[return].push() in plain self",
        "struct B {\n    fn push(self) {}\n}\nstruct H {\n    xs: [B]\n    fn act(self, b: bool) {\n        self.xs[if b { return } else { 0 }].push()\n    }\n}\nfn main() {\n    let h = H(xs: [B()])\n    h.act(true)\n}",
        1,
    ),
    (
        "N13b: self.xs[return].bump() in mut self calling plain self",
        "struct B {\n    fn bump(self) {}\n}\nstruct M {\n    n: i64\n    fn bump(mut self) { self.n += 1 }\n}\nstruct H {\n    xs: [B]\n    tag: i64\n    fn act(mut self, b: bool) {\n        self.xs[if b { return } else { 0 }].bump()\n        self.tag += 1\n    }\n}\nfn main() {\n    let mut h = H(xs: [B()], tag: 0)\n    h.act(true)\n    print(h.tag)\n    let mut m = M(n: 0)\n    m.bump()\n    print(m.n)\n}",
        1,
    ),
    (
        "N14a: xs[return].push() on [T: Pusher]",
        "interface Pusher {\n    fn push(self)\n}\nstruct B: Pusher {\n    fn push(self) {}\n}\nfn go<T: Pusher>(xs: [T], b: bool) {\n    xs[if b { return } else { 0 }].push()\n}\nfn main() { go([B()], true) }",
        1,
    ),
    (
        "N14b: xs[return].push() on [any Pusher]",
        "interface Pusher {\n    fn push(self)\n}\nstruct B: Pusher {\n    fn push(self) {}\n}\nfn go(xs: [any Pusher], b: bool) {\n    xs[if b { return } else { 0 }].push()\n}\nfn main() {\n    let xs: [any Pusher] = [B()]\n    go(xs, true)\n}",
        1,
    ),
    (
        "N15a: cs[return].push() on class",
        "struct C {\n    fn push(self) {}\n}\nfn go(b: bool) {\n    let cs = [C()]\n    cs[if b { return } else { 0 }].push()\n}\nfn main() { go(true) }",
        1,
    ),
    (
        "N15b: es[return].push() on enum",
        "enum E {\n    A\n    fn push(self) {}\n}\nfn go(b: bool) {\n    let es = [E.A]\n    es[if b { return } else { 0 }].push()\n}\nfn main() { go(true) }",
        1,
    ),
    (
        "N16a: xs[o ?? return].push()",
        "struct B {\n    fn push(self) {}\n}\nfn go(o: i64?) {\n    let xs = [B()]\n    xs[o ?? return].push()\n}\nfn main() { go(None) }",
        1,
    ),
    (
        "N16b: xs[match k { ... }].push()",
        "struct B {\n    fn push(self) {}\n}\nfn go(k: i64) {\n    let xs = [B()]\n    xs[match k {\n        0 => return\n        _ => 0\n    }].push()\n}\nfn main() { go(0) }",
        1,
    ),
    (
        "N16c: xs[{ let Some(i) = o else { return }; i }].push()",
        "struct B {\n    fn push(self) {}\n}\nfn go(o: i64?) {\n    let xs = [B()]\n    xs[{\n        let Some(i) = o else { return }\n        i\n    }].push()\n}\nfn main() { go(None) }",
        1,
    ),
    (
        "N17: xs[exit1].push(exit2)",
        "struct B {\n    fn push(self, x: i64) -> i64 { x }\n}\nfn go(b1: bool, b2: bool) -> i64 {\n    let xs = [B()]\n    xs[if b1 { return 0 } else { 0 }].push(if b2 { return 1 } else { 2 })\n}\nfn main() { print(go(true, false)) }",
        1,
    ),
    (
        "N18: take(Token(), xs[exit].push())",
        "struct Token {\n    v: i64\n}\nstruct B {\n    fn push(self) -> i64 { 1 }\n}\nfn take(t: Token, x: i64) -> i64 { t.v + x }\nfn go(b: bool) -> i64 {\n    let xs = [B()]\n    take(Token(v: 2), xs[if b { return 0 } else { 0 }].push())\n}\nfn main() { print(go(true)) }",
        1,
    ),
];

/// An exiting index on a `.push()` or `mut self`-colliding receiver spills its base into a `let`
/// before indexing, leaves zero unused warnings, and passes MIR certification.
#[test]
fn exiting_index_on_parked_receiver_should_spill_in_tir() {
    judge_unused();
    let mut failed = Vec::new();
    for (row, src, spills) in EXITING_INDEX_PARKED_ROWS {
        let (program, ds) = checked(src);
        if !ds.is_empty() {
            failed.push(format!("row `{row}`: diagnostics {ds:?}"));
            continue;
        }
        let Some(program) = program else {
            failed.push(format!("row `{row}`: missing tir"));
            continue;
        };
        let printed = program.to_string();
        let found_spills = printed.matches("(index #").count();
        if !printed.contains("(let #") || found_spills != spills {
            failed.push(format!(
                "row `{row}`: found {found_spills} `(index #` spills, wanted {spills}, in {printed}"
            ));
        }
    }
    assert!(
        failed.is_empty(),
        "{} red rows:\n{}",
        failed.len(),
        failed.join("\n")
    );
    for (row, src, _) in EXITING_INDEX_PARKED_ROWS {
        let (program, ds) = crate::front_end::front_end_with("", src);
        assert!(ds.is_empty(), "row `{row}`: {ds:?}");
        let program = program.expect("clean row should pass mono");
        drop(crate::mir::build(&program));
    }
}

/// Array `push`, `mut self` calls, compound assignments, `mut` arguments, and non-exiting
/// indexes keep their existing lowering and MIR certification.
#[test]
fn parked_receiver_controls_should_stay_unchanged() {
    judge_unused();
    let rows = [
        (
            "U1a: xs[exit].push(2) array push, unchanged",
            "fn go(b: bool) {\n    let mut xss = [[1]]\n    xss[if b { return } else { 0 }].push(2)\n    print(xss)\n}\nfn main() { go(true) }",
            false,
        ),
        (
            "U1b: os[exit]?.push(2) optional array push, unchanged",
            "fn go(b: bool) {\n    let mut os: [[i64]?] = [[1]]\n    os[if b { return } else { 0 }]?.push(2)\n    print(os)\n}\nfn main() { go(true) }",
            false,
        ),
        (
            "U2: xs[exit].bump() mut self method, unchanged",
            "struct B {\n    n: i64\n    fn bump(mut self) { self.n += 1 }\n}\nfn go(b: bool) {\n    let mut xs = [B(n: 0)]\n    xs[if b { return } else { 0 }].bump()\n    print(xs[0].n)\n}\nfn main() { go(true) }",
            false,
        ),
        (
            "U3a: xs[exit] += 1 compound assign, unchanged",
            "fn go(b: bool) {\n    let mut xs = [1]\n    xs[if b { return } else { 0 }] += 1\n    print(xs)\n}\nfn main() { go(true) }",
            false,
        ),
        (
            "U3b: inc(mut xs[exit]) mut arg, unchanged",
            "fn inc(mut x: i64) { x += 1 }\nfn go(b: bool) {\n    let mut xs = [1]\n    inc(mut xs[if b { return } else { 0 }])\n    print(xs)\n}\nfn main() { go(true) }",
            false,
        ),
        (
            "U4a: xs[0].push() non-exiting index does not spill, unchanged",
            "struct B {\n    fn push(self) {}\n}\nfn go() {\n    let xs = [B()]\n    xs[0].push()\n}\nfn main() { go() }",
            true,
        ),
        (
            "U4b: make().xs[0].push() non-exiting temp index does not spill, unchanged",
            "struct B {\n    fn push(self) {}\n}\nstruct S {\n    xs: [B]\n}\nfn make() -> S { S(xs: [B()]) }\nfn go() {\n    make().xs[0].push()\n}\nfn main() { go() }",
            true,
        ),
    ];
    for (row, src, forbid_any_let) in rows {
        let (program, ds) = checked(src);
        assert!(ds.is_empty(), "row `{row}`: {ds:?}");
        let printed = program.expect("clean row should have tir").to_string();
        assert!(!printed.contains("(index #"), "row `{row}`: {printed}");
        if forbid_any_let {
            assert!(!printed.contains("(let #"), "row `{row}`: {printed}");
        }
        let (program, ds) = crate::front_end::front_end_with("", src);
        assert!(ds.is_empty(), "row `{row}`: {ds:?}");
        let program = program.expect("clean row should pass mono");
        drop(crate::mir::build(&program));
    }
}

/// Deep chains of exiting indexes on a `.push()` receiver keep `PATH_STEPS` linear in depth.
#[test]
fn deep_exiting_index_chain_on_parked_receiver_should_check_linearly() {
    let steps = |depth: usize| {
        let chain = ".xs[if b { return } else { 0 }]".repeat(depth);
        let src = format!(
            "struct T {{\n    xs: [T]\n    fn push(self) {{}}\n}}\nfn go(b: bool) {{\n    let t = T(xs: [])\n    t{chain}.push()\n}}\nfn main() {{ go(true) }}"
        );
        PATH_STEPS.set(0);
        let (_, ds) = checked(&src);
        assert!(ds.is_empty(), "{ds:?}");
        PATH_STEPS.get()
    };
    assert_near_linear(steps(10), steps(20), steps(30));
}

#[test]
fn safe_field_write_on_failed_optional_should_report_mismatch_only() {
    // GIVEN a safe field write on a failed optional struct expression whose type stays `C?`
    let src = "struct C {\n    v: i64\n}\nfn main() {\n    let x: C? = None\n    (if 1 { x } else { None })?.v = 1\n}\n";
    // WHEN the checker checks the program
    // THEN the checker reports only E0032
    codes(src, &[(Code::Mismatch, (6, 9))]);
}

#[test]
fn place_optional_chains_spilled_pop_and_self_writes_should_check_or_report() {
    let valid = "\
struct Inner { x: i64 }
struct Outer { inner: Inner; arr: [i64] }
struct Node { next: Node?; x: i64 }
extend Node {
    fn good(mut self) { self.next?.x = 1 }
}
fn idx() -> i64 { 0 }
fn main() {
    let mut a = [[1, 2]]
    let _ = a[idx()].pop()
    let mut os: [Outer?] = [Outer(inner: Inner(x: 1), arr: [10])]
    os[idx()]?.inner?.x += idx()
    let mut o: Outer? = Outer(inner: Inner(x: 1), arr: [10])
    o?.inner?.x = 2
    let mut a2: [i64]? = [10]
    a2?.push(20)
    let mut n = Node(next: Node(next: None, x: 0), x: 1)
    n.good()
}
";
    let (prog, ds) = checked(valid);
    assert!(prog.is_some(), "valid places: {ds:?}");
    assert!(errors(valid, &ds).is_empty(), "valid places: {ds:?}");

    let err_cases: &[(&str, &str, &[Code])] = &[
        (
            "compound assign some type mismatch",
            "struct Outer { x: i64 }\nfn main() { let mut o: Outer? = Outer(x: 1); o?.x += \"bad\" }\n",
            &[Code::Mismatch],
        ),
        (
            "temporary safe element assign and range write",
            "struct S { x: i64 }\nfn make() -> S? { None }\nfn mk_arr() -> [i64] { [1, 2] }\nfn main() { make()?.x = 1; mk_arr()[0..1] = [2] }\n",
            &[Code::AssignToExpression, Code::AssignToExpression],
        ),
        (
            "immutable safe struct method push",
            "struct Stack { n: i64 }\nextend Stack { fn push(mut self, x: i64) { self.n = x } }\nstruct S { st: Stack }\nfn main() { let s: S? = None; s?.st?.push(1) }\n",
            &[Code::AssignToImmutable],
        ),
        (
            "optional array index push and wrong arity push on immutable optional",
            "fn main() { let a: [[i64]]? = None; a[0].push(1); let b: [i64]? = [1]; b.push() }\n",
            &[
                Code::MayBeNone,
                Code::AssignToImmutable,
                Code::MayBeNone,
                Code::AssignToImmutable,
                Code::ArgumentCount,
            ],
        ),
        (
            "optional non-struct safe field assign",
            "fn main() { let mut n: i64? = 1; n?.x = 2 }\n",
            &[Code::NoMember],
        ),
        (
            "immutable self safe field assign and mut call, plus self outside method",
            "struct Node { next: Node?; x: i64 }\nextend Node {\n    fn good(mut self) { self.next?.x = 1 }\n    fn bad(self) { self.next?.x = 1 }\n    fn bad_call(self) { self.next?.good() }\n}\nfn main() { self.x = 1 }\n",
            &[
                Code::AssignToImmutable,
                Code::AssignToImmutable,
                Code::SelfOutsideMethod,
            ],
        ),
    ];
    for &(row, src, want) in err_cases {
        let (_, ds) = checked(src);
        let got: Vec<Code> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(Diagnostic::code)
            .collect();
        assert_eq!(got, want, "row `{row}`: {ds:?}");
    }
}

#[test]
fn place_try_unread_chain_and_nested_parked_writes_should_check_or_report() {
    let valid = "\
struct B { c: i64; opt: i64? }
struct A { b: B }
fn idx() -> i64 { 0 }
fn main() {
    // Non-optional `b` inside `a?.b?.c = 1` hits `base_opt == false` (`place.rs:2972`).
    let mut a: A? = A(b: B(c: 1, opt: None))
    a?.b?.c = 2
    a?.b?.opt = 3
    // Spilled index in `arr[idx()]?.c = 1` and `arr[idx()]?.c += 1`.
    let mut arr: [B?] = [B(c: 1, opt: None)]
    arr[idx()]?.c = 4
    arr[idx()]?.c += 5
    // Nested parked array write (`take_parked` span mismatch).
    let mut xs = [[1, 2]]
    let mut idxs = [0]
    xs[idxs.pop() ?? 0].push(9)
    // Non-local base spilled index read.
    let _ = [10, 20][idx()]
}
";
    let (prog, ds) = checked(valid);
    assert!(prog.is_some(), "valid places batch2: {ds:?}");
    assert!(errors(valid, &ds).is_empty(), "valid places batch2: {ds:?}");

    let err_cases: &[(&str, &str, &[Code])] = &[
        (
            "const optional and enum variant safe field assign",
            "struct Box { x: i64 }\nconst CONST_OPT: Box? = None\nenum E { V(Box) }\nfn main() { CONST_OPT?.x = 1; E.V(Box(x: 1))?.x = 2 }\n",
            &[Code::ConstantType, Code::SafeAccessNotOptional, Code::EnumField],
        ),
        (
            "try_unread_chain Err paths through temporary root, field, index, spilled index, and safe chain",
            "\
struct Inner { xs: [i64]; x: i64 }
struct Outer { inner: Inner; opt_inner: Inner?; arr: [Inner?] }
fn mk() -> Outer? { Some(Outer(inner: Inner(xs: [1], x: 1), opt_inner: Some(Inner(xs: [1], x: 1)), arr: [Some(Inner(xs: [1], x: 1))])) }
fn mk_plain() -> Outer { Outer(inner: Inner(xs: [1], x: 1), opt_inner: Some(Inner(xs: [1], x: 1)), arr: [Some(Inner(xs: [1], x: 1))]) }
fn mk_inner() -> Inner? { Some(Inner(xs: [1], x: 1)) }
fn idx() -> i64 { 0 }
fn main() {
    mk()?.inner?.xs.push(1)
    mk_plain().opt_inner?.xs.push(2)
    mk_plain().arr[0]?.xs.push(3)
    mk_plain().arr[idx()]?.xs.push(4)
    mk_inner()?.xs.push(5)
    mk()?.inner?.x = 6
    mk_plain().arr[0]?.x = 7
    mk_plain().arr[idx()]?.x = 8
}
",
            &[
                Code::AssignToExpression,
                Code::AssignToExpression,
                Code::AssignToExpression,
                Code::AssignToExpression,
                Code::AssignToExpression,
                Code::AssignToExpression,
                Code::AssignToExpression,
                Code::AssignToExpression,
            ],
        ),
    ];
    for &(row, src, want) in err_cases {
        let (_, ds) = checked(src);
        let got: Vec<Code> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(Diagnostic::code)
            .collect();
        assert_eq!(got, want, "row `{row}`: {ds:?}");
    }
}

#[test]
fn question_result_should_be_a_temporary() {
    // GIVEN result values holding a struct with fields, an array, and a struct with `mut self`
    with_prelude();
    let header = "\
struct S {
    count: i64
    items: [i64]
}
struct M {
    count: i64
    fn m(mut self) {
        self.count += 1
    }
}
fn take_mut_arr(mut xs: [i64]) {
    xs.push(1)
}
fn take_mut_i64(mut x: i64) {
    x += 1
}
";
    // WHEN mutating, passing `mut`, pushing, or calling `mut self` through `r?`
    // THEN each reports the temporary-value diagnostic at `target`
    let err_rows = [
        (
            "row 1: struct field write",
            "fn f(r: S | string) -> unit | string {\n    r?.count = 1\n}\n",
            Code::AssignToExpression,
            "r?.count",
        ),
        (
            "row 2: struct compound write",
            "fn f(r: S | string) -> unit | string {\n    r?.count += 1\n}\n",
            Code::AssignToExpression,
            "r?.count",
        ),
        (
            "row 3: struct field mut arg",
            "fn f(r: S | string) -> unit | string {\n    take_mut_arr(mut r?.items)\n}\n",
            Code::MutArgumentNotPlace,
            "r?.items",
        ),
        (
            "row 4: array push",
            "fn f(r: [i64] | string) -> unit | string {\n    r?.push(1)\n}\n",
            Code::AssignToExpression,
            "r?",
        ),
        (
            "row 5: array element write",
            "fn f(r: [i64] | string) -> unit | string {\n    r?[0] = 1\n}\n",
            Code::AssignToExpression,
            "r?[0]",
        ),
        (
            "row 6: array element mut arg",
            "fn f(r: [i64] | string) -> unit | string {\n    take_mut_i64(mut r?[0])\n}\n",
            Code::MutArgumentNotPlace,
            "r?[0]",
        ),
        (
            "row 7: struct mut self method",
            "fn f(r: M | string) -> unit | string {\n    r?.m()\n}\n",
            Code::AssignToExpression,
            "r?",
        ),
    ];
    for (name, body, code, under) in err_rows {
        let src = format!("{header}{body}fn main() {{}}\n");
        let (_, ds) = crate::front_end::checked(&src);
        assert_eq!(ds.len(), 1, "{name}: {ds:?}");
        assert_eq!(ds[0].code(), code, "{name}: {ds:?}");
        assert_eq!(
            &src[ds[0].span().range()],
            under,
            "{name}: {:?}",
            ds[0].span()
        );
        assert!(ds[0].fixes().is_empty(), "{name}: {:?}", ds[0].fixes());
    }

    // WHEN binding `let mut v = r?` and mutating `v.count`
    // THEN it checks clean
    let ok_src = format!(
        "{header}fn f(r: S | string) -> unit | string {{\n    let mut v = r?\n    v.count = 1\n    let _ = v.count\n}}\nfn main() {{}}\n"
    );
    let (_, ds) = checked(&ok_src);
    assert!(ds.is_empty(), "row 8: {ds:?}");
}

#[test]
fn non_struct_result_field_write_and_mut_arg_should_report_without_panicking() {
    // GIVEN results whose success type is not a struct (`i64`, `i64?`, and enum `E`)
    with_prelude();
    let header = "\
enum E {
    A
}
fn take_mut_i64(mut x: i64) {
    x += 1
}
";
    // WHEN writing or passing `mut` through `r?.x`
    // THEN the checker reports the field error without panicking or offering fixes
    let rows = [
        (
            "int field write",
            "fn f(r: i64 | string) -> unit | string {\n    r?.x = 1\n}\n",
            Code::NoMember,
            "x",
        ),
        (
            "int field mut arg",
            "fn f(r: i64 | string) -> unit | string {\n    take_mut_i64(mut r?.x)\n}\n",
            Code::NoMember,
            "x",
        ),
        (
            "optional int field write",
            "fn f(r: i64? | string) -> unit | string {\n    r?.x = 1\n}\n",
            Code::NoMember,
            "x",
        ),
        (
            "enum field write",
            "fn f(r: E | string) -> unit | string {\n    r?.x = 1\n}\n",
            Code::EnumField,
            "x",
        ),
    ];
    for (name, body, code, under) in rows {
        let src = format!("{header}{body}fn main() {{}}\n");
        let (_, ds) = crate::front_end::checked(&src);
        assert_eq!(ds.len(), 1, "{name}: {ds:?}");
        assert_eq!(ds[0].code(), code, "{name}: {ds:?}");
        assert_eq!(
            &src[ds[0].span().range()],
            under,
            "{name}: {:?}",
            ds[0].span()
        );
        assert!(ds[0].fixes().is_empty(), "{name}: {:?}", ds[0].fixes());
    }
}

#[test]
fn result_question_pop_should_report_temporary_value() {
    // GIVEN an array result `r: [i64] | string` and an optional array `o: [i64]?`
    with_prelude();
    let rows = [
        (
            "result array pop",
            "fn f(r: [i64] | string) -> i64? | string {\n    r?.pop()\n}\nfn main() {}\n",
            Code::AssignToExpression,
            "r?",
        ),
        (
            "optional array pop",
            "fn f(o: [i64]?) -> i64? {\n    o?.pop()\n}\nfn main() {}\n",
            Code::MayBeNone,
            "o",
        ),
    ];
    // WHEN calling `pop()` through `?.`
    // THEN the result reports E0021 on `r?` while the optional keeps E0062 on `o`
    for (name, src, code, under) in rows {
        let (_, ds) = crate::front_end::checked(src);
        assert_eq!(ds.len(), 1, "{name}: {ds:?}");
        assert_eq!(ds[0].code(), code, "{name}: {ds:?}");
        assert_eq!(
            &src[ds[0].span().range()],
            under,
            "{name}: {:?}",
            ds[0].span()
        );
        assert!(ds[0].fixes().is_empty(), "{name}: {:?}", ds[0].fixes());
    }
}

#[test]
fn optional_payload_result_writes_should_offer_no_noop_fix() {
    // GIVEN results whose success type is an optional struct, array, or `mut self` struct
    with_prelude();
    let header = "\
struct S {
    x: i64
}
struct M {
    x: i64
    fn m(mut self) {
        self.x += 1
    }
}
";
    // WHEN writing a field, calling `push`, or calling a `mut self` method through `r?.`
    // THEN E0062 offers no fix instead of a no-op `?.` edit
    let rows = [
        (
            "optional struct field write",
            "fn f(r: S? | string) -> unit | string {\n    r?.x = 1\n}\n",
        ),
        (
            "optional array push",
            "fn f(r: [i64]? | string) -> unit | string {\n    r?.push(1)\n}\n",
        ),
        (
            "optional struct mut self method",
            "fn f(r: M? | string) -> unit | string {\n    r?.m()\n}\n",
        ),
    ];
    for (name, body) in rows {
        let src = format!("{header}{body}fn main() {{}}\n");
        let (_, ds) = crate::front_end::checked(&src);
        assert_eq!(ds.len(), 1, "{name}: {ds:?}");
        assert_eq!(ds[0].code(), Code::MayBeNone, "{name}: {ds:?}");
        assert!(ds[0].fixes().is_empty(), "{name}: {:?}", ds[0].fixes());
    }
}
