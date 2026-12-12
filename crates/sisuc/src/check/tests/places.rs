//! Element places: their lowering, the temps of compound operators, the spill, and which roots
//! may be written.

use super::*;

/// `class C` with a `mut` array field and a method that writes into it.
const C: &str =
    "class C {\n    mut cells: [i64]\n    fn set(self, i: i64) { self.cells[i] = 0 }\n}\n";

#[test]
fn lowers_element_writes() {
    let rows = [
        (
            "fn f() {\n    let mut xs = [0]\n    xs[0] = 9\n}\nfn main() {}".to_owned(),
            "(= (index xs#0 0) 9)",
        ),
        (
            "fn f(y: i64, x: i64) {\n    let mut grid = [[false]]\n    grid[y][x] = true\n}\nfn main() {}"
                .to_owned(),
            "(= (index (index grid#2 y#0) x#1) true)",
        ),
        (
            format!("{C}fn main() {{}}"),
            "(= (index (. self#0 cells) i#1) 0)",
        ),
    ];
    for (src, part) in rows {
        contains(&src, &[part]);
    }
}

/// Each index, and a field root's base, is bound once, unless it is an immutable local; the root
/// binding is not.
#[test]
fn lowers_compound_element_writes() {
    let rows = [
        (
            "fn f(i: i64) {\n    let mut xs = [0]\n    xs[i] += 1\n}\nfn main() {}".to_owned(),
            "(block (= (index xs#1 i#0) (+ (index xs#1 i#0) 1)))",
        ),
        (
            "fn f(i: i64) {\n    let mut j = i\n    let mut xs = [0]\n    xs[j] += 1\n    j += 1\n}\nfn main() {}"
                .to_owned(),
            "(block (let #3 j#1) (= (index xs#2 #3) (+ (index xs#2 #3) 1)))",
        ),
        (
            format!("{C}fn g() {{\n    let c = C(cells: [0])\n    c.cells[0] += 1\n}}\nfn main() {{}}"),
            "(block (let #1 0) (= (index (. c#0 cells) #1) (+ (index (. c#0 cells) #1) 1)))",
        ),
        (
            "fn n() -> i64 { 0 }\nfn g() {\n    let mut grid = [[0]]\n    grid[n()][n()] += 1\n}\nfn main() {}"
                .to_owned(),
            "(block (let #1 (call n)) (let #2 (call n)) (= (index (index grid#0 #1) #2) (+ (index (index grid#0 #1) #2) 1)))",
        ),
        (
            format!(
                "{C}fn make() -> C {{ C(cells: [0]) }}\nfn g() {{\n    make().cells[0] += 1\n}}\nfn main() {{}}"
            ),
            "(block (let #0 (call make)) (let #1 0) (= (index (. #0 cells) #1) (+ (index (. #0 cells) #1) 1)))",
        ),
    ];
    for (src, part) in rows {
        contains(&src, &[part]);
    }
}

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

/// `a` is counted and the value can exit, so the place's operands are bound before it runs.
#[test]
fn spills_an_element_write() {
    contains(
        "class A {\n    mut f: [i64]\n}\nfn g(a: A, i: i64, c: bool) -> i64 {\n    a.f[i] = if c { return 0 } else { 1 }\n    0\n}\nfn main() {}",
        &[
            "(block (let #3 a#0) (let #4 i#1) (let #5 (if c#2 (block (return 0)) (block 1))) (= (index (. #3 f) #4) #5))",
        ],
    );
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

/// `class P` with a `mut` string field.
const P: &str = "class P {\n    mut name: string\n}\n";

/// `+=` and `= +` on a field or an element whose `+` reads the same place append to it.
#[test]
fn recognises_appends() {
    let printed = lowered(&format!(
        "{P}fn k() -> i64 {{ 0 }}\nfn f(p: P, i: i64, t: string) {{\n    let mut names = [\"a\"]\n    p.name += \"x\"\n    p.name = p.name + \"x\"\n    names[i] += \"x\"\n    names[0] = names[0] + \"x\"\n    names[k()] += t\n}}\nfn main() {{}}"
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
fn does_not_recognise() {
    let printed = lowered(&format!(
        "{P}fn f() -> i64 {{ 0 }}\nfn g(p: P, q: P, c: bool) {{\n    let mut names = [\"a\"]\n    p.name = q.name + \"x\"\n    names[0] = names[1] + \"x\"\n    names[f()] = names[f()] + \"x\"\n    p.name = \"x\" + p.name\n    p.name += (if c {{ return }} else {{ \"x\" }})\n}}\nfn main() {{}}"
    ));
    assert!(!printed.contains("(append"), "{printed}");
    assert!(
        printed.contains(
            "(= (. p#0 name) (concat (. q#1 name) \"x\")) (= (index names#3 0) (concat (index names#3 1) \"x\")) (= (index names#3 (call f)) (concat (index names#3 (call f)) \"x\")) (= (. p#0 name) (concat \"x\" (. p#0 name))) (block (block (let #6 p#0) (let #7 (block (let #4 (. p#0 name)) (let #5 (if c#2 (block (return)) (block \"x\"))) (concat #4 #5))) (= (. #6 name) #7)))"
        ),
        "{printed}"
    );
}

/// "The same place" follows a chain of fields and an index inside a field root's base.
#[test]
fn same_place_through_fields_and_elements() {
    let printed = lowered(
        "class Q {\n    mut name: string\n}\nclass P {\n    q: Q\n    r: Q\n}\nfn f(p: P, ps: [P], i: i64, j: i64, q: Q) {\n    p.q.name = p.q.name + \"x\"\n    ps[i].q.name = ps[i].q.name + \"x\"\n    p.q.name = p.r.name + \"x\"\n    ps[i].q.name = ps[j].q.name + \"x\"\n    p.q.name = q.name + \"x\"\n}\nfn main() {}",
    );
    assert!(
        printed.contains(
            "(append (. (. p#0 q) name) \"x\") (append (. (. (index ps#1 i#2) q) name) \"x\") (= (. (. p#0 q) name) (concat (. (. p#0 r) name) \"x\")) (= (. (. (index ps#1 i#2) q) name) (concat (. (. (index ps#1 j#3) q) name) \"x\")) (= (. (. p#0 q) name) (concat (. q#4 name) \"x\"))"
        ),
        "{printed}"
    );
}

/// "The same place" follows struct fields, and a class field whose object a struct field holds:
/// the same fields of the same root append, and another field or another root does not.
#[test]
fn writes_through_struct_fields_should_append_only_to_the_same_place() {
    let printed = lowered(
        "struct In {\n    a: string\n}\nstruct S {\n    a: string\n    b: string\n    i: In\n    \
         j: In\n}\nclass Q {\n    mut name: string\n}\nstruct H {\n    q: Q\n    r: Q\n}\n\
         fn f(mut s: S, h: H) {\n    s.a = s.a + \"x\"\n    s.a = s.b + \"x\"\n    \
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
fn element_type_is_expected_of_the_value() {
    contains(
        "fn f() {\n    let mut xs: [[i64]] = [[1]]\n    xs[0] = []\n}\nfn main() {}",
        &["(= (index xs#0 0) (array))"],
    );
    contains(
        "fn f(i: i64) {\n    let mut bytes: [u8] = [0]\n    bytes[i] += 1\n}\nfn main() {}",
        &["(+ (index bytes#1 i#0) 1u8)"],
    );
}

/// `let` does not reach into the class objects an array holds.
#[test]
fn field_of_an_element_of_a_let_array() {
    clean("class N {\n    mut v: i64\n}\nfn main() {\n    let a = [N(v: 1)]\n    a[0].v = 2\n}");
}

#[test]
fn element_of_a_field_of_a_call() {
    clean(&format!(
        "{C}fn make() -> C {{ C(cells: [0]) }}\nfn main() {{\n    make().cells[0] = 1\n}}"
    ));
}

#[test]
fn element_write_counts_as_reassigning() {
    clean("fn main() {\n    let mut xs = [0]\n    xs[0] = 1\n}");
}

#[test]
fn element_of_a_let() {
    let src = "fn main() {\n    let xs = [0]\n    xs[0] = 1\n}";
    let d = diagnostic(src, Code::AssignToImmutable, (3, 5, "xs[0] = 1"), &[(2, 9)]);
    fix_removes_its_code(src, &d);
}

#[test]
fn element_of_a_parameter() {
    diagnostic(
        "fn f(xs: [i64]) { xs[0] = 1 }\nfn main() {}",
        Code::AssignToImmutable,
        (1, 19, "xs[0] = 1"),
        &[(1, 6)],
    );
}

#[test]
fn element_of_an_if_let_binding() {
    diagnostic(
        "fn f(m: [i64]?) { if let xs = m { xs[0] = 1 } }\nfn main() {}",
        Code::AssignToImmutable,
        (1, 35, "xs[0] = 1"),
        &[(1, 26)],
    );
}

#[test]
fn element_of_a_for_variable() {
    diagnostic(
        "fn f(grid: [[i64]]) { for row in grid { row[0] = 1 } }\nfn main() {}",
        Code::AssignToImmutable,
        (1, 41, "row[0] = 1"),
        &[(1, 27)],
    );
}

#[test]
fn element_of_a_while_let_binding() {
    diagnostic(
        "fn f(m: [i64]?) { while let xs = m { xs[0] = 1 } }\nfn main() {}",
        Code::AssignToImmutable,
        (1, 38, "xs[0] = 1"),
        &[(1, 29)],
    );
}

#[test]
fn element_of_a_bare_field() {
    diagnostic(
        "class C {\n    cells: [i64]\n    fn set(self) { self.cells[0] = 1 }\n}\nfn main() {}",
        Code::AssignToImmutable,
        (3, 20, "self.cells[0] = 1"),
        &[(2, 5)],
    );
}

#[test]
fn element_value_of_the_wrong_type() {
    codes(
        "fn main() {\n    let mut xs = [0]\n    xs[0] = true\n}",
        &[(Code::Mismatch, (3, 13))],
    );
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

#[test]
fn element_of_a_non_array() {
    diagnostic(
        "fn main() {\n    let mut n = 1\n    n[0] = 2\n}",
        Code::CannotIndex,
        (3, 5, "n"),
        &[],
    );
}

/// An unknown root is reported once, and nothing more about the write.
#[test]
fn element_of_an_unknown_name() {
    codes(
        "fn main() {\n    nope[0] = 1\n}",
        &[(Code::BindingNotFound, (2, 5))],
    );
}

#[test]
fn element_index_of_the_wrong_type() {
    diagnostic(
        "fn f(b: u8) {\n    let mut xs = [0]\n    xs[b] = 1\n}\nfn main() {}",
        Code::Mismatch,
        (3, 8, "b"),
        &[],
    );
}

/// A compound assignment to an element or a field reports what the same statement on a local of
/// the same type reports: the same codes, at the same places relative to the target.
#[test]
fn compound_assignment_reports_as_a_local_would() {
    let types = [
        "string", "string?", "bool", "i64", "i64?", "f64", "f64?", "u8",
    ];
    let values = ["'x'", "c", "1", "\"s\"", "1.5", "true"];
    for ty in types {
        for op in ["+=", "-=", "*="] {
            for value in values {
                let reported = |place: &str, binding: &str| {
                    let src = format!(
                        "class P {{\n    mut f: {ty}\n}}\nfn f(c: char, p: P) {{\n    {binding}\n    {place} {op} {value}\n}}\nfn main() {{}}"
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

/// `class Bag` with a `mut` and a plain array field, and a function that makes one.
const BAG: &str = "class Bag {\n    mut items: [i64]\n    kept: [i64]\n}\nfn make() -> Bag { Bag(items: [1], kept: [1]) }\n";

/// A `push` onto a place that can change checks clean. The places are a `let mut` local, a `mut`
/// field, an element of either, and a call's `mut` field. An optional element type wraps the
/// argument. The first rows read `reassigned` and `written`, so neither warns.
#[test]
fn push_should_check_clean_onto_a_place_that_can_change() {
    for (row, src) in [
        (
            "let mut local",
            "fn main() {\n    let mut xs = [1]\n    xs.push(2)\n    print(xs)\n}".to_owned(),
        ),
        (
            "mut field of self",
            "class Bag {\n    mut items: [i64]\n    fn add(self, x: i64) { self.items.push(x) }\n}\nfn main() {}"
                .to_owned(),
        ),
        (
            "element of a local",
            "fn main() {\n    let mut xss = [[1]]\n    xss[0].push(2)\n}".to_owned(),
        ),
        (
            "element of an array in a mut field",
            "class Rows {\n    mut grid: [[i64]]\n    fn add(self, x: i64) { self.grid[0].push(x) }\n}\nfn main() {}"
                .to_owned(),
        ),
        (
            "optional element type",
            "fn main() {\n    let mut xs: [i64?] = [None]\n    xs.push(1)\n    xs.push(None)\n}".to_owned(),
        ),
        (
            "the Stack of the spec",
            "class Stack<T> {\n    mut items: [T]\n    fn push(self, x: T) { self.items.push(x) }\n}\nfn main() {}"
                .to_owned(),
        ),
        (
            "mut field of a call",
            format!("{BAG}fn main() {{\n    make().items.push(2)\n}}"),
        ),
    ] {
        clean_row(row, &src);
    }
}

/// The operands of the place are bound in source order and spilled as an element write's are.
/// They are the base, the indexes and the value. One `push` keeps the place.
#[test]
fn push_should_lower_to_a_statement_over_its_place() {
    let rows = [
        (
            "fn main() {\n    let mut xs = [1]\n    xs.push(2)\n}".to_owned(),
            "(push xs#0 2)",
        ),
        (
            "fn main() {\n    let mut xss = [[1]]\n    xss[0].push(2)\n}".to_owned(),
            "(push (index xss#0 0) 2)",
        ),
        (
            format!("{BAG}fn main() {{\n    make().items.push(2)\n}}"),
            "(push (. (call make) items) 2)",
        ),
        (
            "fn main() {\n    let mut xs: [i64?] = [None]\n    xs.push(1)\n}".to_owned(),
            "(push xs#0 (wrap 1))",
        ),
        // The object is counted and the argument can exit, so both are bound before it runs.
        (
            "class A {\n    mut f: [i64]\n}\nfn g(a: A, c: bool) -> i64 {\n    a.f.push(if c { return 0 } else { 1 })\n    0\n}\nfn main() {}"
                .to_owned(),
            "(block (let #2 a#0) (let #3 (if c#1 (block (return 0)) (block 1))) (push (. #2 f) #3))",
        ),
    ];
    for (src, part) in rows {
        contains(&src, &[part]);
    }
}

/// A `?.push` writes the optional the place stores, with a `Some` step. A `?.` that only chains
/// what an earlier `?.` made optional adds none: the place of `c?.items?.push` over `items:
/// [i64]` is the field of the object that `?.` binds. The object is bound where it is present.
#[test]
fn push_through_a_safe_access_should_lower_to_a_some_step_of_a_stored_optional() {
    let class = "class C {\n    mut items: [i64]\n    mut maybe: [i64]?\n}\n";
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
            format!("{class}fn f(c: C?) {{ c?.items?.push(1) }}\nfn main() {{}}"),
            "(if-some #1 c#0 (block (block (push (. #1 items) 1))) (block))",
            "(some (. #1 items))",
        ),
        (
            format!("{class}fn f(c: C?) {{ c?.maybe?.push(1) }}\nfn main() {{}}"),
            "(if-some #1 c#0 (block (block (push (some (. #1 maybe)) 1))) (block))",
            "",
        ),
        (
            format!("{class}fn f(c: C) {{ c.maybe?.push(1) }}\nfn main() {{}}"),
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

/// A row of `push_rows`: its name, its source and the diagnostics it gives.
type PushRow<'a> = (&'a str, &'a str, Vec<(Code, (usize, usize))>);

/// `codes_row` for each of `rows`.
fn push_rows(rows: &[PushRow<'_>]) {
    for (row, src, expected) in rows {
        codes_row(row, src, expected);
    }
}

/// A receiver that cannot change is E0001 at the receiver.
#[test]
fn push_should_report_a_receiver_that_cannot_change() {
    push_rows(&[
        (
            "let local",
            "fn main() {\n    let xs = [1]\n    xs.push(2)\n}",
            vec![(Code::AssignToImmutable, (3, 5))],
        ),
        (
            "field without mut",
            "class C {\n    items: [i64]\n    fn add(self) { self.items.push(1) }\n}\nfn main() {}",
            vec![(Code::AssignToImmutable, (3, 20))],
        ),
        (
            "parameter",
            "fn f(xs: [i64]) { xs.push(1) }\nfn main() {}",
            vec![(Code::AssignToImmutable, (1, 19))],
        ),
        (
            "element of a let",
            "fn main() {\n    let xss = [[1]]\n    xss[0].push(2)\n}",
            vec![(Code::AssignToImmutable, (3, 5))],
        ),
    ]);
}

/// A receiver that is no place is E0021 there.
#[test]
fn push_should_report_a_receiver_that_is_no_place() {
    push_rows(&[
        (
            "call result",
            "fn f() -> [i64] { [1] }\nfn main() { f().push(1) }",
            vec![(Code::AssignToExpression, (2, 13))],
        ),
        (
            "literal",
            "fn main() { [1].push(2) }",
            vec![(Code::AssignToExpression, (1, 13))],
        ),
        (
            "element of a call",
            "fn f() -> [[i64]] { [[1]] }\nfn main() { f()[0].push(1) }",
            vec![(Code::AssignToExpression, (2, 13))],
        ),
        (
            "element of a call, two levels",
            "fn make() -> [[i64]] { [[1]] }\nfn main() { make()[0].push(2) }",
            vec![(Code::AssignToExpression, (2, 13))],
        ),
        (
            "element of a literal",
            "fn main() { [[1]][0].push(2) }",
            vec![(Code::AssignToExpression, (1, 13))],
        ),
    ]);
}

/// The value of a `push` is `unit`, which a `let` may bind.
#[test]
fn push_should_give_a_unit() {
    push_rows(&[(
        "value of the call",
        "fn main() {\n    let mut xs = [1]\n    let r = xs.push(1)\n}",
        vec![],
    )]);
}

/// A receiver that is no array leaves `push` to the method lookup, which finds no method of a
/// `string`.
#[test]
fn push_should_be_no_method_of_a_string() {
    push_rows(&[(
        "string receiver",
        "fn main() {\n    let s = \"a\"\n    s.push('a')\n}",
        vec![(Code::NoMember, (3, 7))],
    )]);
}

/// A `?.push` onto an optional array writes the place: a `let mut` local, an element, a field of
/// an object that `?.` takes out of an optional, and a field of `self`. It checks clean, and a
/// class with a `push` method of its own keeps its `?.` call.
#[test]
fn push_should_check_clean_through_a_safe_access() {
    for (row, src) in [
        (
            "let mut optional array",
            "fn main() {\n    let mut xs: [i64]? = [1]\n    xs?.push(2)\n    print(xs ?? [])\n}",
        ),
        (
            "array field of an optional object, as the fix of E0062 writes it",
            "class C {\n    mut items: [i64]\n}\nfn f(c: C?) { c?.items?.push(1) }\nfn main() {}",
        ),
        (
            "optional array field of an optional object",
            "class C {\n    mut items: [i64]?\n}\nfn f(c: C?) { c?.items?.push(1) }\nfn main() {}",
        ),
        (
            "optional array field of an object",
            "class C {\n    mut items: [i64]?\n}\nfn f(c: C) { c.items?.push(1) }\nfn main() {}",
        ),
        (
            "optional array field of self",
            "class C {\n    mut maybe: [i64]?\n    fn add(self) { self.maybe?.push(1) }\n}\nfn main() {}",
        ),
        (
            "optional element of an array",
            "fn main() {\n    let mut gs: [[i64]?] = [[1], None]\n    gs[0]?.push(2)\n    print(gs[1] ?? [])\n}",
        ),
        (
            "chain of optional objects",
            "class C {\n    mut next: C?\n    mut items: [i64]\n}\nfn f(c: C?) { c?.next?.items?.push(1) }\nfn main() {}",
        ),
        (
            "field of a call's optional object",
            "class C {\n    mut items: [i64]\n}\nfn make() -> C? { None }\nfn main() { make()?.items?.push(1) }",
        ),
        (
            "optional class with a push method of its own",
            "class Pile {\n    mut n: i64\n    fn push(self, x: i64) { self.n += x }\n}\nfn f(p: Pile?) { p?.push(1) }\nfn main() {}",
        ),
        (
            "class with a push method of its own, in a field of an optional object",
            "class Pile {\n    mut n: i64\n    fn push(self, x: i64) { self.n += x }\n}\nclass Heap {\n    mut pile: Pile\n}\nfn f(h: Heap?) { h?.pile?.push(1) }\nfn main() {}",
        ),
    ] {
        clean_row(row, src);
    }
}

/// A place that `?.push` writes reports what a `push` reports, once and at the place: a `let` or
/// a parameter that cannot change, a field without `mut`, a receiver that is a temporary, a value
/// that is used and an argument of the wrong type.
#[test]
fn push_should_report_a_mistake_through_a_safe_access() {
    push_rows(&[
        (
            "let optional array",
            "fn main() {\n    let xs: [i64]? = [1]\n    xs?.push(2)\n}",
            vec![(Code::AssignToImmutable, (3, 5))],
        ),
        (
            "parameter optional array",
            "fn f(m: [i64]?) { m?.push(1) }\nfn main() {}",
            vec![(Code::AssignToImmutable, (1, 19))],
        ),
        (
            "element of a parameter",
            "fn f(m: [[i64]?]) { m[0]?.push(1) }\nfn main() {}",
            vec![(Code::AssignToImmutable, (1, 21))],
        ),
        (
            "field without mut",
            "class C {\n    items: [i64]\n}\nfn f(c: C?) { c?.items?.push(1) }\nfn main() {}",
            vec![(Code::AssignToImmutable, (4, 15))],
        ),
        (
            "call result",
            "fn f() -> [i64]? { [1] }\nfn main() { f()?.push(1) }",
            vec![(Code::AssignToExpression, (2, 13))],
        ),
        (
            "value of the call",
            "fn main() {\n    let mut xs: [i64]? = [1]\n    let r = xs?.push(1)\n}",
            vec![],
        ),
        (
            "argument of the wrong type",
            "fn main() {\n    let mut xs: [i64]? = [1]\n    xs?.push(\"a\")\n}",
            vec![(Code::Mismatch, (3, 14))],
        ),
        (
            "type arguments",
            "fn main() {\n    let mut xs: [i64]? = [1]\n    xs?.push<i64>(1)\n}",
            vec![(Code::TypeArguments, (3, 13))],
        ),
        (
            "object that is no optional",
            "class C {\n    mut items: [i64]\n}\nfn f(c: C) { c?.items?.push(1) }\nfn main() {}",
            vec![(Code::SafeAccessNotOptional, (4, 14))],
        ),
        (
            "array field read without `?.`",
            "class C {\n    mut items: [i64]\n}\nfn f(c: C?) { c?.items.push(1) }\nfn main() {}",
            vec![(Code::MayBeNone, (4, 15))],
        ),
        (
            "index of an optional array",
            "class C {\n    mut rows: [[i64]]\n}\nfn f(c: C?) { c?.rows[0]?.push(1) }\nfn main() {}",
            // The element of `c?.rows` is an `[i64]`, which `?.` has no optional to take off.
            vec![
                (Code::MayBeNone, (4, 15)),
                (Code::SafeAccessNotOptional, (4, 15)),
            ],
        ),
    ]);
}

/// A `?.` on a receiver that is no optional is reported by the `?.`, and the failed receiver
/// leaves nothing more to say about the `push`.
#[test]
fn push_should_leave_a_safe_access_on_no_optional_to_its_own_error() {
    push_rows(&[(
        "safe call on an array that is no optional",
        "fn f(m: [i64]) { m?.push(1) }\nfn main() {}",
        vec![(Code::SafeAccessNotOptional, (1, 18))],
    )]);
}

/// Every place that a `push` names is written, whatever else the call gets wrong, so its `let
/// mut` is reassigned and gets no W0002: a call that is the argument of a call that takes an
/// `i64`, and an index that is not found, as in an element write.
#[test]
fn push_should_write_its_place_whatever_else_it_gets_wrong() {
    push_rows(&[
        (
            "argument of a call that takes an i64",
            "fn h(a: i64) {}\nfn main() {\n    let mut xs = [1]\n    h(xs.push(1))\n    print(xs)\n}",
            vec![(Code::NoValue, (4, 7))],
        ),
        (
            "element as the argument of a generic call",
            "fn f<T>(x: T, y: T) {}\nfn main() {\n    let mut xss = [[1]]\n    f(xss[0].push(1), 2)\n    print(xss)\n}",
            vec![(Code::NoValue, (4, 7))],
        ),
        (
            "name that is not found",
            "fn main() {\n    let y = nope.push(1)\n}",
            vec![(Code::BindingNotFound, (2, 13))],
        ),
        (
            "function that is not found",
            "fn main() {\n    let y = undefined_fn().push(1)\n}",
            vec![(Code::FunctionNotFound, (2, 13))],
        ),
        (
            "name that is not found, in an argument",
            "fn main() {\n    print(nope.push(1))\n}",
            vec![(Code::BindingNotFound, (2, 11))],
        ),
        (
            "field that is not found",
            "class C {\n    mut n: i64\n}\nfn main() {\n    let c = C(n: 1)\n    let y = c.nope.push(1)\n}",
            vec![(Code::NoMember, (6, 15))],
        ),
        (
            "index that is not found",
            "fn main() {\n    let mut xss = [[1]]\n    xss[nope].push(1)\n    print(xss)\n}",
            vec![(Code::BindingNotFound, (3, 9))],
        ),
    ]);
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

/// A `break` in a `push` leaves a `loop` that gives an `i64?`. The loop's join wraps the value.
/// It does so when the `break` is in the pushed value, in the pushed value of a `?.push`, and when
/// it is in the index of the array.
#[test]
fn push_should_wrap_a_break_in_its_value_and_in_its_index() {
    contains(
        "fn main() {\n    let mut xs = [1]\n    let y: i64? = loop {\n        xs.push(if true { break 1 } else { 2 })\n        break None\n    }\n    print(y ?? 0)\n}",
        &["(push xs#0 (if true (block (break (wrap 1))) (block 2)))"],
    );
    contains(
        "fn main() {\n    let mut xs: [i64]? = [1]\n    let y: i64? = loop {\n        xs?.push(if true { break 1 } else { 2 })\n        break None\n    }\n    print(y ?? 0)\n}",
        &["(push (some xs#0) (if true (block (break (wrap 1))) (block 2)))"],
    );
    contains(
        "fn main() {\n    let mut xss = [[5]]\n    let z: i64? = loop {\n        xss[if true { break 2 } else { 0 }].push(3)\n        break None\n    }\n    print(z ?? 0)\n}",
        &["(push (index xss#0 (if true (block (break (wrap 2))) (block 0))) 3)"],
    );
}

/// A block that holds a `?.push` is asked whether it can leave, and the answer reads through the
/// `Some` step of the place. The block here is the value that a field appends to, which the check
/// of an append asks.
#[test]
fn push_through_a_safe_access_should_stay_in_the_value_that_a_field_appends() {
    contains(
        "class T {\n    mut text: string\n}\nfn f(t: T) {\n    let mut xs: [i64]? = [1]\n    t.text += {\n        xs?.push(1)\n        \"x\"\n    }\n}\nfn main() {}",
        &["(push (some xs#1) 1)"],
    );
}

/// A method named `push` of a class writes no binding, so the receiver `let mut` is never
/// reassigned, as for any other method.
#[test]
fn a_class_push_should_not_stamp_its_receiver() {
    codes(
        "class Pile {\n    mut n: i64\n    fn push(self, x: i64) { self.n += x }\n}\nfn main() {\n    let mut p = Pile(n: 0)\n    p.push(1)\n    print(p.n)\n}",
        &[(Code::NeverReassigned, (6, 13))],
    );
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
    let m = "class M { mut items: [i64] }\n";
    let rows = [
        (
            "safe field",
            format!("{m}fn f(m: M?) {{\n    m?.items[0] = 2\n}}\nfn main() {{}}"),
            "m?.items",
            true,
        ),
        (
            "compound",
            format!("{m}fn f(m: M?) {{\n    m?.items[0] += 2\n}}\nfn main() {{}}"),
            "m?.items",
            true,
        ),
        (
            "nested array",
            "class M { mut items: [[i64]] }\nfn f(m: M?) {\n    m?.items[0][1] = 2\n}\nfn main() {}"
                .to_owned(),
            "m?.items",
            true,
        ),
        (
            "two safe fields",
            format!(
                "{m}class O {{ mut m: M? }}\nfn f(o: O?) {{\n    o?.m?.items[0] = 2\n}}\nfn main() {{}}"
            ),
            "o?.m?.items",
            true,
        ),
        (
            "object over two lines",
            format!(
                "{m}fn get(a: i64) -> M? {{ None }}\nfn main() {{\n    get(\n        1\n    )?.items[0] = 2\n}}"
            ),
            "get(\n        1\n    )?.items",
            false,
        ),
        (
            "local",
            "fn main() {\n    let mut xs: [i64]? = [1]\n    xs[0] = 2\n}".to_owned(),
            "xs",
            false,
        ),
        (
            "plain field",
            "class N { mut items: [i64]? }\nfn main() {\n    let n = N(items: [1])\n    n.items[0] = 2\n}"
                .to_owned(),
            "n.items",
            false,
        ),
        (
            "safe field of an optional array",
            "class M { mut items: [i64]? }\nfn f(m: M?) {\n    m?.items[0] = 2\n}\nfn main() {}"
                .to_owned(),
            "m?.items",
            false,
        ),
        (
            "read",
            format!("{m}fn f(m: M?) {{\n    print(m?.items[0])\n}}\nfn main() {{}}"),
            "m?.items",
            true,
        ),
    ];
    for (row, src, text, helps) in rows {
        let start = src.rfind(text).expect("the row should hold its target");
        let line = src[..start].matches('\n').count() + 1;
        let col = start - src[..start].rfind('\n').map_or(0, |n| n + 1) + 1;
        let d = diagnostic_row(row, &src, Code::MayBeNone, (line, col, text), &[]);
        assert_eq!(d.help().is_some(), helps, "row `{row}`");
        assert!(d.fixes().is_empty(), "row `{row}`");
    }
}

/// A `push` on a receiver that is no array is a change of the place, as an assignment of the
/// wrong type is: its failure says nothing about `mut`, so W0002 stays silent.
#[test]
fn a_failed_push_should_count_as_a_change_of_its_receiver() {
    let rows: [(&str, &str, &[Wanted]); 6] = [
        (
            "optional array",
            "fn main() {\n    let mut xs: [i64]? = [1]\n    xs.push(2)\n}",
            &[(Code::MayBeNone, (3, 5))],
        ),
        (
            "optional array with a bad value",
            "fn main() {\n    let mut xs: [i64]? = [1]\n    xs.push(\"s\")\n}",
            &[(Code::MayBeNone, (3, 5)), (Code::Mismatch, (3, 13))],
        ),
        (
            "optional array with two arguments",
            "fn main() {\n    let mut xs: [i64]? = [1]\n    xs.push(2, 3)\n}",
            &[(Code::MayBeNone, (3, 5)), (Code::ArgumentCount, (3, 5))],
        ),
        (
            "element that is an optional array",
            "fn main() {\n    let mut xss: [[i64]?] = [[1]]\n    xss[0].push(2)\n}",
            &[(Code::MayBeNone, (3, 5))],
        ),
        (
            "string",
            "fn main() {\n    let mut s = \"a\"\n    s.push(\"b\")\n}",
            &[(Code::NoMember, (3, 7))],
        ),
        (
            "integer",
            "fn main() {\n    let mut n = 1\n    n.push(2)\n}",
            &[(Code::NoMember, (3, 7))],
        ),
    ];
    for (row, src, wanted) in rows {
        codes_row(row, src, wanted);
    }
}

/// A `push` on a class, an enum, a type parameter or an associated type may be a method of its
/// own, which writes nothing, and so does a method that is not found: `let mut` is never
/// reassigned.
#[test]
fn a_push_that_may_be_a_method_should_not_stamp_its_receiver() {
    let pile = "class Pile {\n    mut n: i64\n    fn push(self, x: i64) { self.n += x }\n}\n";
    codes(
        &format!(
            "{pile}fn main() {{\n    let mut p: Pile? = Pile(n: 0)\n    p?.push(1)\n    print(p?.n ?? 0)\n}}"
        ),
        &[(Code::NeverReassigned, (6, 13))],
    );
    codes(
        "interface P { fn push(self, x: i64) }\nfn g<U: P>(u: U) {\n    let mut v = u\n    v.push(1)\n}\nfn main() {}",
        &[(Code::NeverReassigned, (3, 13))],
    );
    codes(
        "enum E { A; B }\nfn main() {\n    let mut e = E.A\n    e.push(1)\n}",
        &[(Code::NeverReassigned, (3, 13)), (Code::NoMember, (4, 7))],
    );
    codes(
        "class C { v: i64 }\nfn main() {\n    let mut c = C(v: 1)\n    c.nope(2)\n}",
        &[(Code::NeverReassigned, (3, 13)), (Code::NoMember, (4, 7))],
    );
}

/// An optional that holds no array is no optional array: its element place is `CannotIndex`.
#[test]
fn an_element_target_of_an_optional_number_should_not_be_an_optional_array() {
    codes(
        "fn main() {\n    let mut n: i64? = 1\n    n[0] = 2\n}",
        &[(Code::CannotIndex, (3, 5))],
    );
}

/// A `.push` through `?.` is a place as `?.push` is, so E0062 comes first, then the write rule.
#[test]
fn dot_push_through_safe_access_should_check_the_write_rule() {
    codes(
        "class Node {\n    ys: [i64]\n}\nfn f(c: Node?) {\n    c?.ys.push(1)\n}\nfn main() {}",
        &[(Code::MayBeNone, (5, 5)), (Code::AssignToImmutable, (5, 5))],
    );
}

/// The array is in a place that cannot change: its E0001 comes after E0062.
#[test]
fn dot_push_on_optional_local_should_report_the_held_write() {
    codes(
        "fn f(xs: [i64]?) {\n    xs.push(1)\n}\nfn main() {}",
        &[(Code::MayBeNone, (2, 5)), (Code::AssignToImmutable, (2, 5))],
    );
}

/// The local is no `?.` and no field, so only the element check is new: E0062, then E0032.
#[test]
fn dot_push_on_optional_array_should_check_the_element() {
    codes(
        "fn main() {\n    let mut xs: [i64]? = None\n    xs.push(\"a\")\n}",
        &[(Code::MayBeNone, (3, 5)), (Code::Mismatch, (3, 13))],
    );
}

/// The receiver is a call, which stores nothing: E0062, then E0021.
/// The argument is checked with no expected element type.
#[test]
fn dot_push_on_optional_temporary_should_report_the_temporary() {
    codes(
        "fn mko() -> [i64]? { None }\nfn main() {\n    mko().push(\"a\")\n}",
        &[
            (Code::MayBeNone, (3, 5)),
            (Code::AssignToExpression, (3, 5)),
        ],
    );
}

/// A failed receiver of array type is still a temporary: E0021, then E0033 for `nope` in the call.
#[test]
fn push_on_failed_array_receiver_should_report_the_temporary() {
    codes(
        "fn g(n: i64) -> [string] {\n    []\n}\nfn main() {\n    g(nope).push(\"a\")\n}",
        &[
            (Code::AssignToExpression, (5, 5)),
            (Code::BindingNotFound, (5, 7)),
        ],
    );
}

/// A compound write to a field whose declared type fails with E0030 adds no error of its own:
/// the declaration's error is the only one. A plain `=` does not read the field, so it would not
/// need the token of the declaration's error.
#[test]
fn write_to_a_field_with_no_type_should_report_only_the_declaration() {
    codes(
        "class C {\n    mut f: Nope\n}\nfn main() {\n    let c = C(f: 1)\n    c.f += 2\n}",
        &[(Code::UnknownType, (2, 12))],
    );
}

/// `p.a = p.b + "x"` reads another field of the same object, so it is no append to `p.a`.
#[test]
fn concat_of_another_field_of_the_same_object_should_not_be_an_append() {
    let printed = lowered(
        "class P {\n    mut a: string\n    mut b: string\n}\nfn f(p: P) {\n    p.a = p.b + \"x\"\n}\nfn main() {}",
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

const EXITING_INDEX_PARKED_ROWS: [(&str, &str, usize); 29] = [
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
        "N4a: c.xs[return].push() on class field",
        "struct B {\n    fn push(self) {}\n}\nclass C {\n    xs: [B]\n}\nfn go(b: bool) {\n    let c = C(xs: [B()])\n    c.xs[if b { return } else { 0 }].push()\n}\nfn main() { go(true) }",
        1,
    ),
    (
        "N4b: make_c().xs[return].push() on class temp",
        "struct B {\n    fn push(self) {}\n}\nclass C {\n    xs: [B]\n}\nfn make_c() -> C { C(xs: [B()]) }\nfn go(b: bool) {\n    make_c().xs[if b { return } else { 0 }].push()\n}\nfn main() { go(true) }",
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
        "N7c: c.os[return]?.push()",
        "struct B {\n    fn push(self) {}\n}\nclass C {\n    os: [B?]\n}\nfn go(b: bool) {\n    let c = C(os: [B()])\n    c.os[if b { return } else { 0 }]?.push()\n}\nfn main() { go(true) }",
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
        "class C {\n    fn push(self) {}\n}\nfn go(b: bool) {\n    let cs = [C()]\n    cs[if b { return } else { 0 }].push()\n}\nfn main() { go(true) }",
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
        "class Token {\n    v: i64\n}\nstruct B {\n    fn push(self) -> i64 { 1 }\n}\nfn take(t: Token, x: i64) -> i64 { t.v + x }\nfn go(b: bool) -> i64 {\n    let xs = [B()]\n    take(Token(v: 2), xs[if b { return 0 } else { 0 }].push())\n}\nfn main() { print(go(true)) }",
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
fn safe_field_write_on_failed_optional_should_report_may_be_none() {
    // GIVEN a safe field write on a failed optional expression whose type stays `C?`
    let src = "class C {\n    mut v: i64\n}\nfn main() {\n    let x: C? = None\n    (if 1 { x } else { None })?.v = 1\n}\n";
    // WHEN the checker checks the program
    // THEN the checker reports E0062 beside E0032 (pre-existing place.rs:1519 defect kept pinned)
    codes(src, &[(Code::MayBeNone, (6, 5)), (Code::Mismatch, (6, 9))]);
}
