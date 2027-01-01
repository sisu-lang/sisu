//! Interface values: `any I` is written after an interface, converts from an object, conforms to
//! its interface and the interfaces that it inherits, and is called through its interface.

use std::fmt::Write as _;

use super::*;

/// The interfaces and structs that the rows name. A row's program follows it, so a position in a
/// row is counted from the end of this text: `lines` gives the number of its lines.
const DECLS: &str = "interface Shape {\n    fn area(self) -> f64\n}\ninterface Named {\n    fn name(self) -> string\n}\ninterface Solid: Named {\n    fn volume(self) -> f64\n}\nstruct Circle: Shape {\n    r: f64\n    fn area(self) -> f64 { self.r }\n}\nstruct Rect: Shape {\n    w: f64\n    fn area(self) -> f64 { self.w }\n}\nstruct Cube: Solid {\n    s: f64\n    fn name(self) -> string { \"cube\" }\n    fn volume(self) -> f64 { self.s }\n}\nstruct Kelvin {\n    k: f64\n}\nstruct Celsius: Convert<Kelvin> {\n    c: f64\n    fn convert(self) -> Kelvin { Kelvin(k: self.c) }\n}\n";

/// In the body of an alias, E0147 has help only where `any` can name the interface: an alias takes
/// no bound. The fixtures `E0147-alias`, `E0147-alias-optional` and `E0147-alias-not-any` pin the
/// texts.
#[test]
fn an_interface_in_an_alias_should_have_help_only_where_any_names_it() {
    for (row, alias, help) in [
        ("a plain name", "type S = Shape", true),
        ("a name with `?`", "type S = Shape?", true),
        ("an interface that cannot be `any`", "type S = Eq", false),
    ] {
        let src = format!("{DECLS}{alias}\nfn main() {{}}");
        let ds = diags(&src);
        assert_eq!(ds.len(), 1, "row `{row}`: {ds:?}");
        assert_eq!(ds[0].code(), Code::InterfaceAsType, "row `{row}`");
        assert_eq!(ds[0].help().is_some(), help, "row `{row}`");
    }
}

/// A chain where each interface inherits the two before it has `2^n` paths and `n` interfaces:
/// the walk reads each interface once, however many times `any` names the last one.
#[test]
fn can_be_any_should_read_each_interface_once() {
    let mut src = String::from(
        "interface I1 {\n    fn f1(self)\n}\ninterface I2: I1 {\n    fn f2(self)\n}\n",
    );
    for k in 3..=30 {
        writeln!(
            src,
            "interface I{k}: I{}, I{} {{\n    fn f{k}(self)\n}}",
            k - 1,
            k - 2
        )
        .expect("writing to a string should not fail");
    }
    src.push_str("fn main() {\n");
    for _ in 0..10 {
        src.push_str("    let x: any I30 = 5\n");
    }
    src.push_str("}\n");
    crate::check::any::ANY_VISITS.set(0);
    let ds = diags(&src);
    // `5` conforms to none of them, so each annotation reports that, and no other.
    assert_eq!(ds.len(), 10, "{ds:?}");
    assert!(ds.iter().all(|d| d.code() == Code::NotConform));
    // Each of the thirty interfaces joins the closure of `any I30` once and is read for its
    // reason once; `lang.sisu`'s `Error` (which inherits `Display`) accounts for the other 4.
    assert_eq!(
        crate::check::any::ANY_VISITS.get(),
        64,
        "each of the thirty interfaces should be read twice, plus `Error` and `Display` from `lang.sisu`"
    );
}

/// A conversion makes a table that only `mono` reaches, so a program that converts and calls
/// nothing still goes through `mono`, as one that calls a method on an `any` value does.
#[test]
fn a_conversion_should_make_the_program_go_through_mono() {
    for (row, src) in [
        (
            "a conversion alone",
            "fn main() {\n    let s: any Shape = Circle(r: 1.0)\n}",
        ),
        (
            "a call on an `any` value",
            "fn main() {\n    let s: any Shape = Circle(r: 1.0)\n    let a = s.area()\n}",
        ),
    ] {
        let (program, ds) = checked(&format!("{DECLS}{src}"));
        assert!(ds.is_empty(), "{row}: {ds:?}");
        let program = program.expect("a program that checks has a typed tree");
        assert!(program.instantiates, "{row}");
    }
}

/// A written `any` type needs the layout of its table, which only `mono` gives, so a program that
/// names one and converts nothing still goes through `mono`.
#[test]
fn a_written_any_type_should_make_the_program_go_through_mono() {
    for (row, src) in [
        ("a local", "fn main() {\n    let o: (any Shape)? = None\n}"),
        ("an array", "fn main() {\n    let xs: [any Shape] = []\n}"),
        ("a parameter", "fn f(s: any Shape) {}\nfn main() {}"),
        (
            "a field",
            "struct H {\n    s: (any Shape)?\n}\nfn main() {}",
        ),
        ("a payload", "enum E {\n    A(any Shape)\n}\nfn main() {}"),
        (
            "an alias",
            "type S = any Shape\nfn main() {\n    let o: S? = None\n}",
        ),
        (
            "a type argument",
            "fn main() {\n    let xs: [[any Shape]] = []\n}",
        ),
    ] {
        let (program, ds) = checked(&format!("{DECLS}{src}"));
        assert!(
            ds.iter().all(|d| d.code().severity() != Severity::Error),
            "{row}: {ds:?}"
        );
        let program = program.expect("a program that checks has a typed tree");
        assert!(program.instantiates, "{row}");
    }
}

/// An object and an `any` type that it converts to join to the `any` type, at every site that
/// joins: the arms of an `if` and a `match`, the `break` values of a loop, an array literal. The
/// values that came before convert too.
#[test]
fn a_join_should_make_the_any_type_where_one_side_converts_to_it() {
    let sites = [
        ("an `if`", "if c { {x} } else { {y} }"),
        (
            "a `match`",
            "match n {\n        0 => {x}\n        _ => {y}\n    }",
        ),
        (
            "a `loop`",
            "loop {\n        if c { break {x} }\n        break {y}\n    }",
        ),
        ("an array literal", "[{x}, {y}][0]"),
    ];
    let pairs = [
        ("an `any` value, then an object", "s", "Rect(w: 1.0)"),
        ("an object, then an `any` value", "Rect(w: 1.0)", "s"),
        ("an `any` value, then an optional one", "s", "o"),
        (
            "an optional `any` value, then an object",
            "o",
            "Circle(r: 1.0)",
        ),
        (
            "an object, then an optional `any` value",
            "Circle(r: 1.0)",
            "o",
        ),
        (
            "an `any` that inherits, then the one it inherits",
            "x",
            "n2",
        ),
        (
            "an `any` that is inherited, then the one that inherits",
            "n2",
            "x",
        ),
        (
            "an object of the inheriting interface, then an `any`",
            "Cube(s: 1.0)",
            "n2",
        ),
    ];
    let locals = [
        ("s", "let s: any Shape = Circle(r: 1.0)\n    "),
        ("o", "let o: (any Shape)? = None\n    "),
        ("x", "let x: any Solid = Cube(s: 1.0)\n    "),
        ("n2", "let n2: any Named = x\n    "),
    ];
    for (site, shape) in sites {
        let mut header = String::new();
        for (name, text) in [("c", "let c = true\n    "), ("n", "let n = 1\n    ")] {
            if shape.contains(&format!(" {name} ")) {
                header.push_str(text);
            }
        }
        for (pair, x, y) in pairs {
            let mut body = header.clone();
            for (name, text) in locals {
                if [x, y].contains(&name) || (name == "x" && [x, y].contains(&"n2")) {
                    body.push_str(text);
                }
            }
            let join = shape.replace("{x}", x).replace("{y}", y);
            let src = format!("fn main() {{\n    {body}let r = {join}\n}}");
            clean_row(&format!("{site}: {pair}"), &format!("{DECLS}{src}"));
        }
    }
}

/// The join does not depend on the order of its members: every order of a class, a second class
/// and an `any` value, of a class, an `any` value and a `None`, of two `any` values and an
/// object, of two `any` values and a `Some` of an object, of an `any` value, a `Some` of an
/// object and a `None`, and of an `any` value, a `Some` of an `any` value that converts to it
/// and an object, joins at every site that joins. An `else if` chain nests its joins, and
/// the join is the `any` type, not its optional, where no member is optional. A chain of joins
/// that each hold an `any` member is checked once for each branch.
#[test]
fn a_join_should_not_depend_on_the_order_of_its_members() {
    let sites = [
        (
            "a `match`",
            "match n {\n        0 => {1}\n        1 => {2}\n        _ => {3}\n    }",
        ),
        (
            "an `else if` chain",
            "if c { {1} } else if d { {2} } else { {3} }",
        ),
        ("an array literal", "[{1}, {2}, {3}][0]"),
        (
            "a `loop`",
            "loop {\n        if c { break {1} }\n        if d { break {2} }\n        break {3}\n    }",
        ),
    ];
    let (array, loops) = (sites[2].0, sites[3].0);
    // A `None` joins without an expected type everywhere but in a loop, whose values do not. A
    // `Some` of an object joins an `any` type only as a branch: an array literal and a loop do
    // not join a `Some` of an object with an `any` value of another type. A set with no `None`
    // is read where its `any` type is expected. Each set lists the sites where it does not join.
    let sets: [([&str; 3], &str, &str, &[&str]); 7] = [
        (
            ["Circle(r: 1.0)", "Rect(w: 1.0)", "s"],
            "",
            "\n    let t: any Shape = r",
            &[],
        ),
        (["Circle(r: 1.0)", "s", "None"], ": (any Shape)?", "", &[]),
        (["Circle(r: 1.0)", "s", "None"], "", "", &[loops]),
        (
            ["x", "Cube(s: 1.0)", "n2"],
            "",
            "\n    let t: any Named = r",
            &[],
        ),
        (
            ["x", "Some(Tag())", "n2"],
            "",
            "\n    let t: (any Named)? = r",
            &[array, loops],
        ),
        (
            ["s", "Some(Circle(r: 1.0))", "None"],
            "",
            "\n    let t: (any Shape)? = r",
            &[array, loops],
        ),
        (
            ["n2", "Some(x)", "Cube(s: 1.0)"],
            "",
            "\n    let t: (any Named)? = r",
            &[array, loops],
        ),
    ];
    // `Tag` conforms to `Named` only, so it does not convert to `x`, an `any Solid`.
    let tag = "struct Tag: Named {\n    fn name(self) -> string { \"tag\" }\n}\n";
    for (site, shape) in sites {
        for (members, ann, read, skip) in sets {
            if skip.contains(&site) {
                continue;
            }
            for order in [
                [0, 1, 2],
                [0, 2, 1],
                [1, 0, 2],
                [1, 2, 0],
                [2, 0, 1],
                [2, 1, 0],
            ] {
                let [x, y, z] = order.map(|i| members[i]);
                let join = shape.replace("{1}", x).replace("{2}", y).replace("{3}", z);
                let src = format!(
                    "fn main() {{\n    let c = true\n    let d = false\n    let n = 1\n    let s: any Shape = Circle(r: 1.0)\n    let x: any Solid = Cube(s: 1.0)\n    let n2: any Named = x\n    let r{ann} = {join}{read}\n}}"
                );
                clean_row(
                    &format!("{site}: {x}, {y}, {z}"),
                    &format!("{DECLS}{tag}{src}"),
                );
            }
        }
    }
}

/// Each branch of a join is checked once, however deep the joins nest: the expressions checked
/// grow in step with the source. A branch checked again when an `any` member widens the join would
/// double them at each level.
#[test]
fn nested_joins_with_an_any_member_should_check_each_branch_once() {
    let checks = |depth: usize| {
        let mut join = "Circle(r: 1.0)".to_owned();
        for level in 0..depth {
            // The `any` member comes first on every other level, so it is the sibling type below
            // it.
            join = if level % 2 == 0 {
                format!("if c {{ Circle(r: 1.0) }} else if d {{ s }} else {{ {join} }}")
            } else {
                format!("if c {{ s }} else if d {{ Circle(r: 1.0) }} else {{ {join} }}")
            };
        }
        let src = format!(
            "{DECLS}fn main() {{\n    let c = true\n    let d = false\n    let s: any Shape = Circle(r: 1.0)\n    let r = {join}\n}}"
        );
        EXPR_CHECKS.set(0);
        assert!(checked(&src).0.is_some(), "{src}");
        EXPR_CHECKS.get()
    };
    assert_near_linear(checks(4), checks(8), checks(12));
}

/// The type `E` of the earlier branch in the parity cases, each with the value that a local of
/// that type starts from.
const PARITY_TYPES: [(&str, &str); 8] = [
    ("any Display", "1"),
    ("(any Display)?", "Some(7)"),
    ("any Shape", "Circle(r: 1.0)"),
    ("[any Display]", "[d]"),
    ("[any Display]?", "[d]"),
    ("i64", "1"),
    ("i64?", "Some(5)"),
    ("string", "\"z\""),
];

/// The values of the later branch in the parity cases. The last one is two values, `[]` beside
/// `2`, which the later array holds as `[[], 2]`.
const PARITY_VALUES: [&[&str]; 15] = [
    &["d"],
    &["o"],
    &["x"],
    &["2"],
    &["\"a\""],
    &["Some(2)"],
    &["Some(d)"],
    &["None"],
    &["[]"],
    &["s"],
    &["Circle(r: 2.0)"],
    &["Some(Circle(r: 2.0))"],
    &["[d]"],
    &["Some([d])"],
    &["[]", "2"],
];

/// The joins of the parity cases: an `if`, a `match` and a `loop` of `break`s.
#[derive(Clone, Copy, Debug, PartialEq)]
enum JoinForm {
    If,
    Match,
    Loop,
}

/// The join `form` of the `members`, each a value in source order, and where each member is in
/// it, as byte ranges.
fn join_of(form: JoinForm, members: &[String]) -> (String, Vec<Range<usize>>) {
    let last = members.len() - 1;
    let mut text = String::new();
    let mut ranges = Vec::new();
    for (i, member) in members.iter().enumerate() {
        let before = match (form, i) {
            (JoinForm::If, 0) => "if c { ",
            (JoinForm::If, i) if i == last => " } else { ",
            (JoinForm::If, _) => " } else if c { ",
            (JoinForm::Match, 0) => "match n { 0 => ",
            (JoinForm::Match, i) if i == last => "; _ => ",
            (JoinForm::Match, _) => "; 1 => ",
            (JoinForm::Loop, 0) => "loop {\n        if c { break ",
            (JoinForm::Loop, i) if i == last => " }\n        break ",
            (JoinForm::Loop, _) => " }\n        if c { break ",
        };
        text.push_str(before);
        ranges.push(text.len()..text.len() + member.len());
        text.push_str(member);
    }
    text.push_str(match form {
        JoinForm::If | JoinForm::Match => " }",
        JoinForm::Loop => "\n    }",
    });
    (text, ranges)
}

/// What checking a parity program found: the start and code of each error, and the types of the
/// locals `r`, the join, and `w`, of the written type the join is compared with, when it checked.
struct ParityRun {
    errors: Vec<(usize, Code)>,
    types: Option<(Type, Type)>,
}

/// Checks `let r = <join>` after locals of each value's type, with `e` of the type `ty`, made
/// from `init`, and `w` of the type `written`. The ranges of the members are counted in `src`.
fn parity_run(
    (ty, init): (&str, &str),
    written: &str,
    join: &(String, Vec<Range<usize>>),
) -> (String, Vec<Range<usize>>, ParityRun) {
    let head = format!(
        "{DECLS}fn main() {{\n    let c = true\n    let n = 1\n    let d: any Display = 1\n    let o: (any Display)? = Some(7)\n    let x: i64? = Some(5)\n    let s: any Shape = Circle(r: 1.0)\n    let e: {ty} = {init}\n    let w: {written} = []\n    let r = "
    );
    let src = format!("{head}{}\n}}", join.0);
    let ranges = (join.1.iter())
        .map(|r| r.start + head.len()..r.end + head.len())
        .collect();
    let (program, ds) = checked(&src);
    let errors = (ds.iter())
        .filter(|d| d.severity() == Severity::Error)
        .map(|d| (d.span().start(), d.code()))
        .collect();
    let types = program.and_then(|p| {
        let main = p.functions.iter().find(|f| f.name == "main")?;
        let local = |name: &str| {
            (main.locals.iter())
                .find(|l| l.name.as_deref() == Some(name))
                .map(|l| l.ty)
        };
        Some((local("r")?, local("w")?))
    });
    (src, ranges, ParityRun { errors, types })
}

/// A branch array in a join with no written type joins as its elements would beside those of the
/// earlier branch array, of type `E`. An element is a value position of the join (spec,
/// the unify rule). `if c { [e] } else { [v] }` checks clean exactly when `if c { e } else { v }`
/// does, and then has its type in an array. Else each error is where the scalar join blames: at
/// the element of the member it blames, or at the head of the join (ADR 0052), with its code.
/// The same holds in a `match` and a `loop`, and one level deeper.
#[test]
fn a_branch_array_should_join_as_its_elements_would_in_a_scalar_join() {
    let mut failures = Vec::new();
    let mut cases = 0;
    for (ty, init) in PARITY_TYPES {
        for values in PARITY_VALUES {
            for form in [JoinForm::If, JoinForm::Match, JoinForm::Loop] {
                let scalar_members: Vec<String> = std::iter::once("e".to_string())
                    .chain(values.iter().map(ToString::to_string))
                    .collect();
                let (scalar_src, ranges, scalar) = parity_run(
                    (ty, init),
                    &format!("[{ty}]"),
                    &join_of(form, &scalar_members),
                );
                // The member that each error of the scalar join is at, its code, and its line and
                // column. For an error at the head, the array program has the same ones.
                let blamed: Vec<(Option<usize>, Code, (usize, usize))> = (scalar.errors.iter())
                    .map(|&(at, code)| {
                        let k = ranges.iter().position(|r| r.contains(&at));
                        (k, code, line_col(&scalar_src, at))
                    })
                    .collect();
                for depth in [1, 2] {
                    cases += 1;
                    let (open, close) = ("[".repeat(depth), "]".repeat(depth));
                    let members = [
                        format!("{open}e{close}"),
                        format!("{open}{}{close}", values.join(", ")),
                    ];
                    let written = format!("{open}{ty}{close}");
                    let (src, ranges, array) =
                        parity_run((ty, init), &written, &join_of(form, &members));
                    // Where the element of member `k` of the scalar join is in the array program.
                    let element = |k: usize| {
                        let at = if k == 0 {
                            ranges[0].start + depth
                        } else {
                            let before: usize = values[..k - 1].iter().map(|v| v.len() + 2).sum();
                            ranges[1].start + depth + before
                        };
                        at..at + scalar_members[k].len()
                    };
                    let fine = if scalar.errors.is_empty() {
                        // Clean exactly when the scalar join is, of its type in as many arrays.
                        let want = (scalar.types)
                            .map(|(r, _)| (0..depth).fold(r, |ty, _| Type::array(ty)));
                        array.errors.is_empty() && array.types.map(|(r, _)| r) == want
                    } else {
                        // Each error is where the scalar join blames: at the element of a member,
                        // or at the head of the join (ADR 0052), with the same code.
                        !array.errors.is_empty()
                            && array.errors.iter().all(|&(at, code)| {
                                blamed.iter().any(|&(k, c, head)| {
                                    c == code
                                        && k.map_or_else(
                                            || line_col(&src, at) == head,
                                            |k| element(k).contains(&at),
                                        )
                                })
                            })
                    };
                    if !fine {
                        let found = |run: &ParityRun, src: &str| -> Vec<_> {
                            (run.errors.iter())
                                .map(|&(at, code)| (code, line_col(src, at)))
                                .collect()
                        };
                        failures.push(format!(
                            "E `{ty}`, values `{}`, {form:?}, depth {depth}: the scalar join blames {blamed:?}; the array has errors {:?} and type {:?}",
                            values.join(", "),
                            found(&array, &src),
                            array.types.map(|(r, _)| r),
                        ));
                    }
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {cases} cases fail:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// The locals of the `Some` rows beside an `any` value, before the row's own lines, which start
/// at line 10.
const SOME_BESIDE_ANY_LOCALS: &str = "fn main() {\n    let c = true\n    let d: any Display = 1\n    let o: (any Display)? = Some(7)\n    let x: i64? = Some(5)\n    let y: i64? = None\n    let s: any Shape = Circle(r: 1.0)\n    let so: (any Shape)? = Some(Circle(r: 1.0))\n    let cx: Circle? = Some(Circle(r: 3.0))\n";

/// Beside `h`, of an optional `any` type, a `Some` checks clean when its argument converts to
/// the `any` type. An `if`, a `match`, a `loop`, an array in an `if` and a `??` join by rule A
/// (ADR 0052).
/// The array is a nested join of the `if`. The candidate `h` with `?` added takes a `Some` whose
/// argument converts to `h`. Then the join of the branches is an optional of an optional. Any
/// other value is a mismatch at the head.
#[test]
fn a_some_beside_an_any_should_build_only_when_its_argument_is_not_optional() {
    let builds: [(&str, &[&str], &[&str]); 2] = [
        (
            "o",
            &["Some(d)", "Some(2)"],
            &["Some(Some(2))", "Some(o)", "Some(Some(Circle(r: 2.0)))"],
        ),
        (
            "so",
            &["Some(s)", "Some(Circle(r: 2.0))"],
            &["Some(Some(Circle(r: 2.0)))", "Some(so)"],
        ),
    ];
    let rejected = [
        "Some(x)",
        "Some(y)",
        "Some(Some(2))",
        "Some(o)",
        "Some(cx)",
        "Some(Some(Circle(r: 2.0)))",
        "Some(so)",
    ];
    let mut failures = Vec::new();
    let mut cases = 0;
    for (h, good, lifted) in builds {
        let values = (good.iter()).map(|&v| (v, true));
        for (value, clean) in values.chain(rejected.iter().map(|&v| (v, false))) {
            for (form, branches) in [
                (format!("if c {{ {h} }} else {{ {value} }}"), true),
                (format!("match c {{ true => {h}; false => {value} }}"), true),
                (format!("{h} ?? {value}"), false),
                (
                    format!("loop {{ if c {{ break {h} }}; break {value} }}"),
                    true,
                ),
                (format!("if c {{ [{h}] }} else {{ [{value}] }}"), true),
            ] {
                cases += 1;
                let src = format!("{DECLS}{SOME_BESIDE_ANY_LOCALS}    let r = {form}\n}}");
                let clean = clean || branches && lifted.contains(&value);
                // The join of an `if`, a `match`, a `loop` or a `??` reports at its head: the first
                // word of `form`, or the `??` (Task 5d-2).
                let (start, value) = if branches {
                    (src.rfind(&form), form.split(' ').next().unwrap_or_default())
                } else if form.contains(" ?? ") {
                    (src.rfind(" ?? ").map(|at| at + 1), "??")
                } else {
                    (src.rfind(value), value)
                };
                let start = start.expect("the program should hold the value");
                let (_, ds) = checked(&src);
                let errors: Vec<_> = (ds.iter())
                    .filter(|d| d.severity() == Severity::Error)
                    .map(|d| (d.code(), d.span().start()))
                    .collect();
                let fine = if clean {
                    errors.is_empty()
                } else {
                    !errors.is_empty()
                        && (errors.iter()).all(|&(code, at)| {
                            code == Code::Mismatch && (start..start + value.len()).contains(&at)
                        })
                };
                if !fine {
                    let found: Vec<_> = (errors.iter())
                        .map(|&(code, at)| (code, line_col(&src, at)))
                        .collect();
                    failures.push(format!("`{form}`: errors {found:?}"));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {cases} cases fail:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// A failing conversion to an `any` type: the program, the error's position and text, and each
/// secondary label as (line, column, source text under it).
type LabelRow<'a> = (
    &'a str,
    String,
    (usize, usize, &'a str),
    Vec<(usize, usize, &'a str)>,
);

/// The interface `Sh` and its enum `En`, three lines. A row's lines continue from line 4.
const SH: &str =
    "interface Sh { fn n(self) -> i64 }\nenum En: Sh { A\n    fn n(self) -> i64 { 1 } }\n";

/// The start of `main` with a valid `let _x`, a bool `c` and an `any` value `s`: lines 4 to 7.
const WITH_CS: &str =
    "fn main() {\n    let c = true\n    let _x: any Sh = En.A\n    let s: any Sh = En.A\n";

/// The start of `main` with a valid `let _x`: lines 4 and 5.
const WITH_X: &str = "fn main() {\n    let _x: any Sh = En.A\n";

/// The interfaces and classes of issue 377, then `main` up to line 17.
const NAMED: &str = "interface Named {\n    fn name(self) -> string\n}\n\nstruct Dog: Named {\n    fn name(self) -> string { \"dog\" }\n}\n\nstruct Cat: Named {\n    fn name(self) -> string { \"cat\" }\n}\n\nfn show(n: any Named) -> string { n.name() }\n\nfn main() {\n    let c = true\n    let n: any Named = Cat()\n";

/// The rows of `a_conversion_that_fails_should_label_where_its_any_type_comes_from`, from the
/// rows of one place each: the `any` type is declared, a parameter, a return, a field, a payload,
/// an assignment, or the member that gives a join its type.
#[expect(
    clippy::too_many_lines,
    reason = "one row for each place that an `any` type comes from"
)]
fn label_rows() -> Vec<LabelRow<'static>> {
    let sh = |body: &str| format!("{SH}{body}");
    vec![
        (
            "a let",
            sh("fn main() {\n    let _x: any Sh = 1\n}"),
            (5, 22, "1"),
            vec![(5, 13, "any Sh")],
        ),
        (
            "a second let of the type",
            sh(&format!("{WITH_X}    let _y: any Sh = 2\n}}")),
            (6, 22, "2"),
            vec![(6, 13, "any Sh")],
        ),
        (
            "a let of an optional",
            sh(&format!("{WITH_X}    let _y: (any Sh)? = 1\n}}")),
            (6, 25, "1"),
            vec![(6, 13, "(any Sh)?")],
        ),
        (
            "a parameter",
            sh(&format!(
                "fn f(s: any Sh) -> i64 {{ s.n() }}\n{WITH_X}    print(f(1))\n}}"
            )),
            (7, 13, "1"),
            vec![(4, 9, "any Sh")],
        ),
        (
            "a return",
            sh(&format!(
                "fn f() -> any Sh {{ 1 }}\n{WITH_X}    print(f().n())\n}}"
            )),
            (4, 20, "1"),
            vec![(4, 11, "any Sh")],
        ),
        (
            "a return statement",
            sh(&format!(
                "fn f(c: bool) -> any Sh {{\n    if c {{ return 1 }}\n    En.A\n}}\n{WITH_X}    print(f(true).n())\n}}"
            )),
            (5, 19, "1"),
            vec![(4, 18, "any Sh")],
        ),
        (
            "a field",
            sh(&format!(
                "struct P {{ s: any Sh }}\n{WITH_X}    let _p = P(s: 1)\n}}"
            )),
            (7, 19, "1"),
            vec![(4, 15, "any Sh")],
        ),
        (
            "a payload",
            sh(&format!(
                "enum Bo {{ B(any Sh) }}\n{WITH_X}    let _b = Bo.B(1)\n}}"
            )),
            (7, 19, "1"),
            vec![(4, 13, "any Sh")],
        ),
        (
            "an assignment",
            sh(&format!(
                "{WITH_X}    let mut y: any Sh = En.A\n    y = 1\n    print(y.n())\n}}"
            )),
            (7, 9, "1"),
            vec![(6, 13, "y")],
        ),
        (
            "an `if` join, the `any` value first",
            sh(&format!("{WITH_CS}    let _a = if c {{ s }} else {{ 1 }}\n}}")),
            (8, 14, "if"),
            vec![(8, 21, "s"), (8, 32, "1")],
        ),
        (
            "an `if` join, the `any` value last",
            sh(&format!("{WITH_CS}    let _b = if c {{ 1 }} else {{ s }}\n}}")),
            (8, 14, "if"),
            vec![(8, 21, "1"), (8, 32, "s")],
        ),
        (
            "a `match` join",
            sh(&format!(
                "{WITH_CS}    let _a = match c {{ true => s; false => 1 }}\n}}"
            )),
            (8, 14, "match"),
            vec![(8, 32, "s"), (8, 44, "1")],
        ),
        (
            "an array join, the `any` value first",
            sh("fn main() {\n    let _x: any Sh = En.A\n    let s: any Sh = En.A\n    let _a = [s, 1]\n}"),
            (7, 14, "["),
            vec![(7, 15, "s"), (7, 18, "1")],
        ),
        (
            "an array join, the `any` value last",
            sh("fn main() {\n    let _x: any Sh = En.A\n    let s: any Sh = En.A\n    let _a = [1, s]\n}"),
            (7, 14, "["),
            vec![(7, 15, "1"), (7, 18, "s")],
        ),
        (
            "a loop join",
            sh(&format!(
                "{WITH_CS}    let _a = loop {{ if c {{ break s }}; break 1 }}\n}}"
            )),
            (8, 14, "loop"),
            vec![(8, 34, "s"), (8, 45, "1")],
        ),
        (
            "a `??` join, at its operator",
            sh("fn main() {\n    let _x: any Sh = En.A\n    let o: (any Sh)? = None\n    let _a = o ?? 1\n}"),
            (7, 16, "??"),
            vec![(7, 14, "o"), (7, 19, "1")],
        ),
        (
            "an `if` under a written type",
            sh("fn main() {\n    let c = true\n    let _x: any Sh = En.A\n    let _a: any Sh = if c { En.A } else { 1 }\n}"),
            (7, 43, "1"),
            vec![(7, 13, "any Sh")],
        ),
        (
            "an array of the type, the first",
            sh("fn main() {\n    let _x: [any Sh] = [1]\n}"),
            (5, 25, "1"),
            vec![(5, 13, "[any Sh]")],
        ),
        (
            "an array of the type, the second",
            sh("fn main() {\n    let _x: [any Sh] = [En.A]\n    let _y: [any Sh] = [2]\n}"),
            (6, 25, "2"),
            vec![(6, 13, "[any Sh]")],
        ),
        (
            "a `Some` branch",
            sh(&format!(
                "{WITH_CS}    let _a = if c {{ Some(s) }} else {{ 1 }}\n}}"
            )),
            (8, 14, "if"),
            vec![(8, 26, "s"), (8, 38, "1")],
        ),
        (
            "a parameter of a generic function",
            sh(&format!(
                "fn f<T>(a: T, s: any Sh) -> T {{ a }}\n{WITH_X}    print(f(1, 2))\n}}"
            )),
            (7, 16, "2"),
            vec![(4, 18, "any Sh")],
        ),
        (
            "an optional parameter",
            sh(&format!(
                "fn f(s: (any Sh)?) -> i64 {{ 0 }}\n{WITH_X}    print(f(1))\n}}"
            )),
            (7, 13, "1"),
            vec![(4, 9, "(any Sh)?")],
        ),
        (
            "an array parameter",
            sh(&format!(
                "fn f(s: [any Sh]) -> i64 {{ 0 }}\n{WITH_X}    print(f([1]))\n}}"
            )),
            (7, 14, "1"),
            vec![(4, 9, "[any Sh]")],
        ),
        (
            "an `else if` branch",
            sh(&format!(
                "{WITH_CS}    let _a = if c {{ 1 }} else if c {{ s }} else {{ En.A }}\n}}"
            )),
            (8, 14, "if"),
            vec![(8, 21, "1"), (8, 37, "s"), (8, 48, "En.A")],
        ),
        (
            "a loop that gives a `Some` of an object",
            sh(&format!(
                "struct D {{}}\n{WITH_CS}    let _a = loop {{ if c {{ break s }}; break Some(D()) }}\n}}"
            )),
            (9, 14, "loop"),
            vec![(9, 34, "s"), (9, 50, "D()")],
        ),
        (
            "an array join of a `Some` of an object",
            sh(&format!(
                "struct D {{}}\n{WITH_CS}    let _a = [s, Some(D())]\n}}"
            )),
            (9, 14, "["),
            vec![(9, 15, "s"), (9, 23, "D()")],
        ),
        (
            "an `else if` chain whose seed gives the type",
            sh(&format!(
                "struct D {{}}\n{WITH_CS}    let _a = if c {{ s }} else if c {{ D() }} else {{ 1 }}\n}}"
            )),
            (9, 14, "if"),
            vec![(9, 21, "s"), (9, 37, "D()"), (9, 50, "1")],
        ),
        (
            "a loop whose later break gives the type",
            sh(&format!(
                "struct D {{}}\n{WITH_CS}    let _a = loop {{ if c {{ break D() }}; break s }}\n}}"
            )),
            (9, 14, "loop"),
            vec![(9, 34, "D()"), (9, 47, "s")],
        ),
        (
            "an array whose wider `any` value comes first",
            "interface Sh { fn n(self) -> i64 }\ninterface Wi: Sh {}\nenum En: Wi, Sh { A\n    fn n(self) -> i64 { 1 } }\nstruct D {}\nfn main() {\n    let w: any Wi = En.A\n    let s: any Sh = En.A\n    let _a = [w, s, D()]\n}".to_string(),
            (9, 14, "["),
            vec![(9, 15, "w"), (9, 18, "s"), (9, 21, "D()")],
        ),
        (
            "a loop that the sibling of an `if` hints",
            sh(&format!(
                "struct D {{}}\nstruct K: Sh {{ fn n(self) -> i64 {{ 1 }} }}\n{WITH_CS}    let _a = if c {{ s }} else {{ loop {{ if c {{ break D() }}; break K() }} }}\n}}"
            )),
            (10, 14, "if"),
            vec![(10, 21, "s"), (10, 52, "D()"), (10, 65, "K()")],
        ),
        (
            "a loop that a sibling of the same type hints",
            sh(&format!(
                "struct D {{}}\n{WITH_CS}    let _a = if c {{ s }} else {{ loop {{ if c {{ break s }}; break D() }} }}\n}}"
            )),
            (9, 14, "if"),
            vec![(9, 21, "s"), (9, 52, "s"), (9, 63, "D()")],
        ),
        (
            "a branch that a sibling of the same type hints",
            sh(&format!(
                "struct D {{}}\n{WITH_CS}    let _a = [s, if c {{ s }} else {{ D() }}]\n}}"
            )),
            (9, 14, "["),
            vec![(9, 15, "s"), (9, 25, "s"), (9, 36, "D()")],
        ),
        (
            "a match arm that a sibling of the same type hints",
            sh(&format!(
                "struct D {{}}\n{WITH_CS}    let _a = [s, match c {{ true => s; false => D() }}]\n}}"
            )),
            (9, 14, "["),
            vec![(9, 15, "s"), (9, 36, "s"), (9, 48, "D()")],
        ),
        (
            "two branches of one type, the nearer one gives it",
            sh(&format!(
                "struct D {{}}\n{WITH_CS}    let _a = if c {{ s }} else if c {{ s }} else {{ D() }}\n}}"
            )),
            (9, 14, "if"),
            vec![(9, 21, "s"), (9, 37, "s"), (9, 48, "D()")],
        ),
        (
            "two elements of one type, the first gives it",
            sh(&format!(
                "struct D {{}}\n{WITH_CS}    let _a = [s, s, D()]\n}}"
            )),
            (9, 14, "["),
            vec![(9, 15, "s"), (9, 18, "s"), (9, 21, "D()")],
        ),
        (
            "an array in a branch beside an array of an `any` value",
            sh(&format!(
                "struct D {{}}\n{WITH_CS}    let _a = if c {{ [s] }} else {{ [1] }}\n}}"
            )),
            (9, 14, "if"),
            vec![(9, 22, "s"), (9, 35, "1")],
        ),
        (
            "a generic payload, which has no label as its twin has none",
            sh("struct Bx<T> { v: T }\nfn main() {\n    let _x: any Sh = En.A\n    let _b: Bx<any Sh> = Bx(v: 1)\n}"),
            (7, 32, "1"),
            vec![],
        ),
        (
            "the first let of an array type in issue 645",
            "interface Sh {}\nstruct C {}\nfn main() {\n    let _x: [any Sh] = [1]\n}".to_string(),
            (4, 25, "1"),
            vec![(4, 13, "[any Sh]")],
        ),
        (
            "the second let of an array type in issue 645",
            "interface Sh {}\nstruct C {}\nstruct K: Sh {}\nfn main() {\n    let _x: [any Sh] = [K()]\n    let _y: [any Sh] = [C()]\n}".to_string(),
            (6, 25, "C()"),
            vec![(6, 13, "[any Sh]")],
        ),
        (
            "an `if` join of an `any` parameter of another function, issue 377",
            format!("{NAMED}    let _a = if c {{ n }} else {{ 1 }}\n    print(show(n))\n}}"),
            (18, 14, "if"),
            vec![(18, 21, "n"), (18, 32, "1")],
        ),
        (
            "an `if` join of a `Some`, issue 377",
            format!("{NAMED}    let _b = if c {{ Some(n) }} else {{ 1 }}\n    print(show(n))\n}}"),
            (18, 14, "if"),
            vec![(18, 26, "n"), (18, 38, "1")],
        ),
    ]
}

/// Every conversion to an `any` type that fails with E0154 labels the place that the `any` type
/// comes from: the same fact as the E0032 of the same place, or no label when that has none. It
/// does not label the first place in the file that writes the same `any` type. An `if`, a
/// `match`, an array literal, a `loop` or a `??` whose members do not join gives E0032 at its
/// head. It has a label for each member, and a nested join reports at the outer head (ADR 0052).
/// A red run lists each red row.
#[test]
fn a_conversion_that_fails_should_label_where_its_any_type_comes_from() {
    let mut red = Vec::new();
    for (row, src, (line, col, text), secondary) in label_rows() {
        let (_, ds) = checked(&src);
        let found: Vec<_> = ds
            .iter()
            .map(|d| {
                let labels: Vec<_> = d
                    .secondary()
                    .iter()
                    .map(|(span, _)| {
                        let (line, col) = at(&src, *span);
                        (line, col, &src[span.range()])
                    })
                    .collect();
                (d.code(), at(&src, d.span()), &src[d.span().range()], labels)
            })
            .collect();
        // The join of an `if`, a `match`, an array literal, a `loop` or a `??` has no direction:
        // E0032 at its head (ADR 0052). A nested join reports at the head of the outer one.
        let code = if matches!(text, "if" | "match" | "[" | "loop" | "??") {
            Code::Mismatch
        } else {
            Code::NotConform
        };
        let wanted = vec![(code, (line, col), text, secondary)];
        if found != wanted {
            red.push(format!(
                "row `{row}`:\n  found {found:?}\n  wanted {wanted:?}"
            ));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}
