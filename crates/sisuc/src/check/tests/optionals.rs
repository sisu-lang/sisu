//! Optionals of optionals: each operation takes one layer at a time.

use super::*;
use crate::front_end::{PRELUDE_SOURCE, prelude_program};

/// `body` on lines 2 on of `fn g` over `x: i64??`, `w: i64?`, `c: bool`, `a: C?`, `aa: C??`,
/// and `p, q: Node??`. Declares `struct C { b: i64?? }`, `struct Node`, and an empty `main`.
fn with_body(body: &str) -> String {
    format!(
        "fn g(x: i64??, w: i64?, c: bool, a: C?, aa: C??, p: Node??, q: Node??) {{\n    {body}\n}}\nstruct C {{\n    b: i64??\n}}\nstruct Node {{\n    n: i64\n}}\nfn main() {{}}"
    )
}

/// The type of the first expression of `src`'s `tir` that is written as `text`, as a program
/// writes it. `src` checks clean.
pub(super) fn type_at(src: &str, text: &str) -> String {
    let (program, ds) = checked(src);
    assert!(ds.is_empty(), "{ds:?}");
    let program = program.expect("a program without diagnostics should have a tir");
    let mut exprs = Vec::new();
    for function in &program.functions {
        function.body.exprs(&mut exprs);
    }
    let found = exprs
        .into_iter()
        .find(|e| &src[e.span.range()] == text)
        .unwrap_or_else(|| panic!("`{text}` should be an expression of {src}"));
    program.type_name(found.ty)
}

/// Conversion wraps one layer, `??`, `if let` and `?.` take one off, and a join or `==` takes
/// the side with more layers.
#[test]
fn one_layer_should_be_taken_at_a_time() {
    for (body, text, ty) in [
        ("let r: i64?? = None", "None", "i64??"),
        ("let y: i64? = 5\n    let r: i64?? = y", "y", "i64??"),
        ("let r = x ?? 5", "x ?? 5", "i64?"),
        ("let r = x ?? None", "x ?? None", "i64?"),
        ("let r = (x ?? None) ?? 0", "(x ?? None) ?? 0", "i64"),
        ("if let v = x {\n        let r = v\n    }", "v", "i64?"),
        (
            "while let v = x {\n        let r = v\n        break\n    }",
            "v",
            "i64?",
        ),
        ("let r = a?.b", "a?.b", "i64??"),
        ("let r = x == None", "None", "i64??"),
        (
            "let r = if c { w } else { None }",
            "if c { w } else { None }",
            "i64?",
        ),
        ("let r = [w, None]", "[w, None]", "[i64?]"),
        // Each spelling of `None` takes its type from the other side, or brings its own.
        (
            "let r = [Some(1), Option.None]",
            "[Some(1), Option.None]",
            "[i64?]",
        ),
        ("let r = [Option.None, w]", "[Option.None, w]", "[i64?]"),
        (
            "let r = [w, Option<i64>.None]",
            "[w, Option<i64>.None]",
            "[i64?]",
        ),
        ("let r = x == Option.None", "Option.None", "i64??"),
        ("let r = Option.None == x", "Option.None", "i64??"),
        (
            "let r = Option<i64?>.None == x",
            "Option<i64?>.None",
            "i64??",
        ),
        ("let r = w == 5", "5", "i64?"),
        ("let r = x == w", "w", "i64??"),
        ("let r = w == x", "w", "i64??"),
        (
            "let r = if c { w } else { x }",
            "if c { w } else { x }",
            "i64??",
        ),
        (
            "let r = if c { x } else { w }",
            "if c { x } else { w }",
            "i64??",
        ),
    ] {
        assert_eq!(type_at(&with_body(body), text), ty, "{body}");
    }
}

/// A value converts through one `?` only, and the side of `??` or `==` with fewer layers is held
/// to the other. A help names the rule where the types differ only in layers.
/// `tests/diagnostics/E0032-nested-optional` pins the wording.
#[test]
fn a_value_should_convert_through_one_layer_only() {
    // Each row: the body, the E0032, its label, and whether the help names the layers. A join
    // names the first member of its type.
    type Row = (
        &'static str,
        (usize, usize, &'static str),
        &'static [(usize, usize)],
        bool,
    );
    let rows: [Row; 8] = [
        ("let r: i64?? = 5", (2, 20, "5"), &[(2, 12)], true),
        ("let r: i64??? = 5", (2, 21, "5"), &[(2, 12)], true),
        // A `??` of two closed sides reports at its head, as a join does (ADR 0052).
        (
            "let r = x ?? \"a\"",
            (2, 15, "??"),
            &[(2, 13), (2, 18)],
            false,
        ),
        ("let r = x == 5", (2, 18, "5"), &[], true),
        // A join of three depths: the `i64` is two layers below the join, in either order. An
        // array reports at its head, with a label at each element and no help, as a `match`
        // does (ADR 0052).
        (
            "let n = 1\n    let r = [n, w, x]",
            (3, 13, "["),
            &[(3, 14), (3, 17), (3, 20)],
            false,
        ),
        (
            "let n = 1\n    let r = [x, w, n]",
            (3, 13, "["),
            &[(3, 14), (3, 17), (3, 20)],
            false,
        ),
        // A `match` reports at its head, with a label at each arm and no help (spec, Diagnostics).
        (
            "let n = 1\n    let r = match n {\n        0 => n\n        1 => w\n        _ => x\n    }",
            (3, 13, "match"),
            &[(4, 14), (5, 14), (6, 14)],
            false,
        ),
        (
            "let n = 1\n    let r = match n {\n        0 => x\n        1 => w\n        _ => n\n    }",
            (3, 13, "match"),
            &[(4, 14), (5, 14), (6, 14)],
            false,
        ),
    ];
    for (body, at, secondary, layers) in rows {
        let d = diagnostic(&with_body(body), Code::Mismatch, at, secondary);
        assert_eq!(d.help().is_some(), layers, "{body}");
    }
}

/// `?.` on an optional of an optional asks for a layer to be peeled, with no fix.
#[test]
fn an_optional_of_an_optional_should_be_peeled_first() {
    let src = with_body("let r = aa?.b");
    let d = diagnostic(&src, Code::MayBeNone, (2, 13, "aa"), &[]);
    assert_eq!(fixes(&src, &d), []);
    // A member that does not exist is reported with the optional, and one that does is not.
    codes(
        &with_body("let r = aa?.nope"),
        &[(Code::MayBeNone, (2, 13)), (Code::NoMember, (2, 17))],
    );
    codes(&with_body("let r = aa?.b"), &[(Code::MayBeNone, (2, 13))]);
}

/// `Option<T>` is `T?`, and `Some`, `Option.Some`, `Option.None` and `Option<T>.None` build one.
#[test]
fn option_should_spell_an_optional() {
    for (body, text, ty) in [
        ("let r: Option<i64> = 5", "5", "i64?"),
        ("let r: Option<i64?> = None", "None", "i64??"),
        ("let r = Some(5)", "Some(5)", "i64?"),
        ("let r: i64?? = Some(None)", "Some(None)", "i64??"),
        ("let r = Some(Some(5))", "Some(Some(5))", "i64??"),
        ("let r = Some(w)", "Some(w)", "i64??"),
        ("let r = Option.Some(5)", "Option.Some(5)", "i64?"),
        ("let r: i64? = Option.None", "Option.None", "i64?"),
        ("let r = Option<i64>.None", "Option<i64>.None", "i64?"),
        ("let r = Option<i64>.Some(5)", "Option<i64>.Some(5)", "i64?"),
        // The expected payload types the literals inside, as a conversion's does.
        (
            "let r: u8? = Some(if c { 1 } else { 2 })",
            "Some(if c { 1 } else { 2 })",
            "u8?",
        ),
    ] {
        assert_eq!(type_at(&with_body(body), text), ty, "{body}");
    }
    clean("fn f(x: i64?) -> Option<i64> {\n    x\n}\nfn main() {}");
}

/// `src` checked with the embedded prelude, which declares `Option`.
fn with_prelude(src: &str) -> tir::Program {
    let prelude = prelude_program(PRELUDE_SOURCE);
    let (program, ds) = check(&parse_ok(src), &prelude, src, &[]);
    assert!(ds.is_empty(), "{ds:?}");
    program.expect("a program without diagnostics should have a tir")
}

/// `Some(5)` is the conversion of `5`, and the prelude's `Option` makes no enum of its own.
#[test]
fn some_should_lower_as_the_conversion_does() {
    let main =
        |init: &str| format!("fn main() {{\n    let x: i64? = {init}\n    print(x ?? 0)\n}}");
    let converted = with_prelude(&main("5"));
    for init in ["Some(5)", "Option.Some(5)"] {
        let spelled = with_prelude(&main(init));
        assert_eq!(spelled.to_string(), converted.to_string(), "{init}");
        assert!(spelled.enums.iter().all(|e| e.name != "Option"), "{init}");
    }
}

/// `Option.None()` holds nothing: the fix removes the parentheses, and it is unsafe when they hold
/// anything.
#[test]
fn a_none_that_is_called_should_get_the_fix_that_removes_the_parentheses() {
    for (body, parens, safe) in [
        ("let r: i64? = Option.None()", "()", true),
        ("let r: i64? = Option.None(1)", "(1)", false),
        (
            "let r: i64? = Option.None(// 1\n    )",
            "(// 1\n    )",
            false,
        ),
    ] {
        let src = with_body(body);
        let d = diagnostic(&src, Code::VariantForm, (2, 30, parens), &[]);
        let [(is_safe, edits)] = &fixes(&src, &d)[..] else {
            panic!("`{body}` should have one fix");
        };
        assert_eq!((*is_safe, edits.len()), (safe, 1), "{body}");
    }
}

/// A wrong use of `Option` or `Some` gets the code of the rule it breaks, at the user's text.
/// `tests/diagnostics/E0050-some` and `E0050-option-some` pin the wording for `Some(None)`.
#[test]
fn a_wrong_use_of_option_or_some_should_be_reported() {
    for (body, code, at) in [
        (
            "let r = Some(1, 2)",
            Code::ArgumentCount,
            (2, 13, "Some(1, 2)"),
        ),
        ("let r = Some", Code::VariantForm, (2, 13, "Some")),
        (
            "let r: Option<i64, i64> = None",
            Code::TypeArguments,
            (2, 18, "<i64, i64>"),
        ),
        (
            "let r: Option = None",
            Code::TypeArguments,
            (2, 12, "Option"),
        ),
        ("let r = Some(None)", Code::CannotInfer, (2, 13, "Some")),
        (
            "let r = Option.Some(None)",
            Code::CannotInfer,
            (2, 13, "Option.Some"),
        ),
        ("let r = Option.Some", Code::VariantForm, (2, 20, "Some")),
        ("let r = Option.map", Code::UnknownVariant, (2, 20, "map")),
        (
            "let r = Option.map(1)",
            Code::UnknownVariant,
            (2, 20, "map"),
        ),
        (
            "let r = Option<i64, i64>.None",
            Code::TypeArguments,
            (2, 19, "<i64, i64>"),
        ),
        // The type arguments of a variant go on `Option`, as on an enum.
        (
            "let r = Option.Some<Missing>(5)",
            Code::TypeArguments,
            (2, 24, "<Missing>"),
        ),
        (
            "let r = Option<i64>.Some<Missing>(5)",
            Code::TypeArguments,
            (2, 29, "<Missing>"),
        ),
        (
            "let r = Option.None<i64>()",
            Code::TypeArguments,
            (2, 24, "<i64>"),
        ),
        // A written type argument is not overridden by the expected type.
        (
            "let r: u8? = Some<i64>(5)",
            Code::Mismatch,
            (2, 18, "Some<i64>(5)"),
        ),
        // The call fails with its label, so it gives no value to mismatch.
        (
            "let r: i64 = Some(a: 1)",
            Code::LabeledArgument,
            (2, 23, "a"),
        ),
    ] {
        let written: &[_] = if code == Code::Mismatch && body.starts_with("let r:") {
            &[(2, 12)]
        } else {
            &[]
        };
        diagnostic(&with_body(body), code, at, written);
    }
    // The default joins the payload `i64?` of `x`: `Some(None)` is its optional, an `i64??`, as
    // `o ?? Some(1)` is a `u8?` beside a `u8?` (Task 5d-2).
    assert_eq!(
        type_at(&with_body("let _r = x ?? Some(None)"), "x ?? Some(None)"),
        "i64??"
    );
}

/// `body` on lines 2 on of `fn g` over `o`, `s`, `oo`, `h`, `k`, `p`, and `l`.
/// Declares enums `Shape`, `Holder`, `Num`, and `Light`. Also declares `struct Pile` with `pop`,
/// and an empty `main`.
fn with_shapes(body: &str) -> String {
    format!(
        "fn g(o: i64?, s: Shape?, oo: i64??, h: Holder, k: Num, p: Pile, l: Light??) {{\n    {body}\n}}\nenum Shape {{\n    Circle(f64)\n    Square(f64)\n}}\nenum Holder {{\n    V(Shape?)\n}}\nenum Num {{\n    N(i64?)\n}}\nenum Light {{\n    On\n    Off\n}}\nstruct Pile {{\n    items: [i64]\n    fn pop(self) -> i64? {{ None }}\n}}\nfn main() {{}}"
    )
}

/// At an optional position, `Some(p)` and `None` match the optional itself, a variant, literal
/// or range pattern matches the value inside, an `|` takes the rule for each alternative, and a
/// name or `_` covers the whole optional; only the top of an `if let` or `while let` unwraps.
#[test]
fn a_pattern_on_an_optional_should_match_the_optional_or_the_value_inside() {
    for (body, text, ty) in [
        (
            "let r = match o {\n        Some(0) => 1\n        Some(n) => n\n        None => 0\n    }",
            "n",
            "i64",
        ),
        (
            "let r = match o {\n        0 => 1\n        None => 2\n        _ => 3\n    }",
            "2",
            "i64",
        ),
        (
            "let r = match s {\n        Circle(r) => r\n        Square(w) => w\n        None => 0.0\n    }",
            "w",
            "f64",
        ),
        (
            "let r = match oo {\n        Some(Some(n)) => n\n        Some(None) => 1\n        None => 0\n    }",
            "n",
            "i64",
        ),
        ("let r = match o {\n        _ => 0\n    }", "0", "i64"),
        (
            "let r = match o {\n        Some(n) => n\n        x => x ?? 0\n    }",
            "x",
            "i64?",
        ),
        (
            "if let Circle(r) = s {\n        let t = r\n    }",
            "r",
            "f64",
        ),
        ("if let Some(n) = o {\n        let t = n\n    }", "n", "i64"),
        ("if let y = o {\n        let t = y\n    }", "y", "i64"),
        (
            "while let Some(n) = p.pop() {\n        let t = n\n    }",
            "n",
            "i64",
        ),
        (
            "let r = match h {\n        V(None) => 0\n        V(Some(q)) => {\n            let t = q\n            1\n        }\n    }",
            "q",
            "Shape",
        ),
        (
            "let r = match h {\n        V(Circle(r)) => r\n        _ => 0.0\n    }",
            "r",
            "f64",
        ),
        ("let r = match h {\n        V(z) => z\n    }", "z", "Shape?"),
        (
            "let r = match o {\n        0..=9 => 1\n        10 | 11 => 2\n        Some(_) => 3\n        None => 4\n    }",
            "4",
            "i64",
        ),
        (
            "let r = match o {\n        Some(0) | None => 1\n        _ => 2\n    }",
            "1",
            "i64",
        ),
        (
            "let r = match k {\n        N(1..=3 | None) => 1\n        _ => 2\n    }",
            "1",
            "i64",
        ),
        (
            "let r = match o {\n        Option.Some(m) => m\n        None => 0\n    }",
            "m",
            "i64",
        ),
        (
            "let r = match l {\n        On => 1\n        Off => 2\n        Some(None) => 3\n        None => 4\n    }",
            "3",
            "i64",
        ),
    ] {
        assert_eq!(type_at(&with_shapes(body), text), ty, "{body}");
    }
}

/// The branches of an `if`, an `if let` and a `match` rank as the elements of an array do. A
/// branch that waits for a type and is no optional by its syntax takes the type of the others as
/// it is. A branch whose value is a `None` through a block or `dbg` makes the type optional.
#[test]
fn a_branch_that_waits_should_take_the_type_of_the_others() {
    super::with_prelude();
    let decls = "fn id<T>(x: T) -> T { x }\n";
    for statement in [
        "let _a = if c { id([]) } else { [1.0] }",
        "let _a = if c { ({ None }) } else { 1 }",
        "let _a = if c { 1 } else { ({ None }) }",
        "let _a = if let v = y { ({ None }) } else { 1 }",
        "let _a = if let v = y { ({ 1 }) } else { x }",
        "let _a = match c {\n        true => dbg(None)\n        false => 1\n    }",
        "let _a = match c {\n        true => { 1 }\n        false => x\n    }",
        // A value that is no `None` keeps the optional of a branch that is.
        "let _a = if c { x } else { y }",
        "let _a = if c { x } else { 1 }",
        "let _a = if c { x } else { if c { 1 } else { None } }",
        "let _a = if c { [1] } else { [] }",
        // A call that makes an optional by itself keeps it, as it did.
        "let _a = if c { x } else { id(None) }",
        "let _a = if c { id(None) } else { x }",
        "let _a = match c {\n        true => x\n        false => id(None)\n    }",
    ] {
        let src = format!(
            "{decls}fn main() {{\n    let c = true\n    let x: u8 = 3\n    let y: u8? = 4\n    {statement}\n}}"
        );
        clean_row(statement, &src);
    }
}

/// `c?.v` on a `Node??` is E0062 again, so a `.` on it has no `?.` fix.
#[test]
fn dot_on_double_optional_should_have_no_safe_access_fix() {
    let src = "struct Node {\n    v: i64\n}\nfn f(c: Node??) {\n    print(c.v)\n}\nfn main() {}";
    let d = diagnostic(src, Code::MayBeNone, (5, 11, "c"), &[]);
    assert_eq!(fixes(src, &d), []);
}

/// The codes of the errors of `src`, sorted by the start of their span. A warning, such as the
/// W0003 of `todo`, is left out.
fn error_codes(src: &str) -> Vec<Code> {
    let mut ds = diags(src);
    ds.sort_by_key(|d| (d.span().start(), d.code().as_str()));
    ds.iter()
        .map(Diagnostic::code)
        .filter(|code| code.severity() == Severity::Error)
        .collect()
}

/// A program with the locals `c`, `d` and `u` and the generic `pick`, then `statement` in `main`.
fn with_exit_body(statement: &str) -> String {
    format!(
        "fn pick<T>(a: T, b: T) -> T {{ a }}\nfn main() {{\n    let c = true\n    let d = false\n    let x: i64?? = None\n    let u: i64? = 1\n    {statement}\n}}"
    )
}

/// Each form that never ends, as the `else` block of an `if`.
const EXITS: [&str; 7] = [
    "todo(\"x\")",
    "panic(\"x\")",
    "loop { }",
    "return",
    "if c { todo(\"x\") } else { panic(\"x\") }",
    "print(\"a\"); todo(\"x\")",
    "({ return })",
];

/// A value that never ends gives no type, so `if c { None } else { <exit> }` acts as a plain
/// `None` at each place. Both forms give the same errors.
#[test]
fn a_none_beside_an_exit_should_act_as_a_plain_none() {
    super::with_prelude();
    let positions = [
        "let _ = $",
        "let _ = [1, $]",
        "let _ = [$, 1]",
        "let _ = pick(1, $)",
        "let _ = pick($, 1)",
        "let _ = if d { 1 } else { $ }",
        "let _ = if d { $ } else { 1 }",
        "let _ = match d { true => 1; false => $ }",
        "let _ = $ ?? 1",
        "let _ = x ?? $ ?? 1",
        "let _: i64? = $",
        "print($)",
    ];
    let mut unequal = Vec::new();
    for position in positions {
        // An operator takes the `if` in parentheses.
        let place = |value: &str| {
            let value = if position.contains("??") {
                format!("({value})")
            } else {
                value.to_owned()
            };
            with_exit_body(&position.replace('$', &value))
        };
        let plain = error_codes(&place("None"));
        for exit in EXITS {
            let beside = error_codes(&place(&format!("if c {{ None }} else {{ {exit} }}")));
            if beside != plain {
                unequal.push(format!(
                    "position `{position}`, exit `{exit}`: {beside:?}, but a plain `None` gives {plain:?}"
                ));
            }
        }
    }
    assert!(unequal.is_empty(), "{}", unequal.join("\n"));
}

/// A value beside an exit acts as the value alone. These calls took their type from the `if`
/// that holds the exit, not from the exit's branch, and all compiled. The plain form is valid:
/// the join of a call is free of order, and one value takes one wrap (S25).
#[test]
fn a_value_beside_an_exit_should_act_as_the_value_alone() {
    super::with_prelude();
    for (with_exit, plain) in [
        (
            "let _: i64?? = pick(1, if c { Some(1) } else { todo(\"x\") })",
            "let _: i64?? = pick(1, Some(1))",
        ),
        (
            "let _ = pick(Some(1), if c { Some(Some(1)) } else { todo(\"x\") })",
            "let _ = pick(Some(1), Some(Some(1)))",
        ),
        (
            "let _ = pick(if c { Some(Some(1)) } else { todo(\"x\") }, u)",
            "let _ = pick(Some(Some(1)), u)",
        ),
    ] {
        assert_eq!(error_codes(&with_exit_body(with_exit)), [], "{with_exit}");
        assert_eq!(error_codes(&with_exit_body(plain)), [], "{plain}");
    }
}

/// A `break` that leaves a `loop` gives its value, so the branch is a value.
#[test]
fn a_loop_with_a_break_should_give_its_branch_a_type() {
    super::with_prelude();
    let value = "if c { None } else { loop { break 1 } }";
    assert_eq!(
        type_at(&with_body(&format!("let r = {value}")), value),
        "i64?"
    );
    // The `loop` also gives a branch a type when a call takes the `if`.
    let src = format!(
        "fn id<T>(a: T) -> T {{ a }}\n{}",
        with_exit_body("let _ = id(if c { None } else { loop { break 1 } })")
    );
    assert!(error_codes(&src).is_empty(), "{src}");
}

/// A `loop` whose `break` gives no value is a `unit`, so the `None` beside it is a `unit?`: the
/// `if` checks clean.
#[test]
fn a_none_beside_a_loop_with_no_value_should_join_to_an_optional_unit() {
    super::with_prelude();
    for statement in [
        "let _ = if c { None } else { loop { break } }",
        "let _ = if c { None } else { outer: loop { loop { break outer } } }",
    ] {
        let src = with_exit_body(statement);
        let found = errors(&src, &diags(&src));
        assert_eq!(found, [], "{statement}");
    }
}

/// A `None` beside an exit that gives no type still has no type to take: the same error as a
/// `let _ = None`, at the `None`.
#[test]
fn a_none_beside_an_exit_should_keep_its_true_errors() {
    super::with_prelude();
    let rows: [(&str, &[(Code, &str)]); 4] = [
        (
            "let _ = if c { None } else { todo(\"x\") }",
            &[(Code::CannotInfer, "None"), (Code::TodoLeft, "todo")],
        ),
        (
            "let _ = if c { None } else { panic(\"x\") }",
            &[(Code::CannotInfer, "None")],
        ),
        (
            "let _ = if c { None } else { loop { } }",
            &[(Code::CannotInfer, "None")],
        ),
        (
            "let _ = if c { todo(\"x\") } else { None }",
            &[(Code::TodoLeft, "todo"), (Code::CannotInfer, "None")],
        ),
    ];
    for (statement, expected) in rows {
        codes_texts(&with_exit_body(statement), statement, expected);
    }
}

/// A position, the codes of a plain `None` there, and the codes of the `if` with each of `EXITS`.
type SpellingRow<'a> = (&'a str, &'a [Code], [&'a [Code]; 7]);

/// A rule on how `None` is written (`1 == None` is E0044) does not reach an `if` that holds a
/// `None`: the `if` is no bare `None`.
#[test]
fn a_rule_on_the_spelling_of_none_should_not_reach_an_if() {
    super::with_prelude();
    assert_eq!(
        error_codes(&with_exit_body("let _ = 1 == None")),
        [Code::NeverNone]
    );
    // Each row: the position, the codes of a plain `None` there, and the codes of the `if` with
    // each exit. A side of `==` or `!=` that holds an exit gives no type, so the other side
    // decides.
    let rows: [SpellingRow<'_>; 4] = [
        ("let _ = 1 == $", &[Code::NeverNone], [&[]; 7]),
        ("let _ = $ == 1", &[Code::NeverNone], [&[]; 7]),
        ("let _ = $ != 1", &[Code::NeverNone], [&[]; 7]),
        ("let _ = u == $", &[], [&[]; 7]),
    ];
    for (position, plain, beside) in rows {
        let place = |value: &str| with_exit_body(&position.replace('$', value));
        assert_eq!(error_codes(&place("None")), plain, "{position}");
        for (exit, expected) in EXITS.into_iter().zip(beside) {
            let value = format!("(if c {{ None }} else {{ {exit} }})");
            assert_eq!(
                error_codes(&place(&value)),
                expected,
                "{position}, exit `{exit}`"
            );
        }
    }
}

/// A block that a statement before its tail makes never is a `never` member of the join. So the
/// `None` beside it joins with the `1` of the other branch. Each program is valid, and warns of
/// its dead code.
#[test]
fn a_block_made_never_before_its_tail_should_join_as_never() {
    super::with_prelude();
    // The wanted codes of each row, in the order of their numbers.
    for (statement, wanted) in [
        (
            "let _ = if d { 1 } else if c { None } else { todo(\"x\"); print(\"a\") }",
            [Code::UnreachableCode, Code::TodoLeft].as_slice(),
        ),
        (
            "let _ = if d { 1 } else if c { None } else { while true { } }",
            &[Code::WhileTrue],
        ),
        (
            "let _ = if d { 1 } else if c { None } else { loop { }; print(\"a\") }",
            &[Code::UnreachableCode],
        ),
    ] {
        let mut codes: Vec<_> = diags(&with_exit_body(statement))
            .iter()
            .map(Diagnostic::code)
            .collect();
        codes.sort_by_key(|code| code.as_str());
        assert_eq!(codes, wanted, "{statement}");
    }
    let src = "fn f(c: bool, d: bool) -> i64 {\n    let _ = if d { 1 } else if c { None } else { return 1; let y = 1 }\n    2\n}\nfn main() {\n    print(f(true, false))\n}";
    assert_eq!(error_codes(src), []);
    assert!(
        diags(src).iter().any(|d| d.code() == Code::UnreachableCode),
        "the dead `let` should warn"
    );
}

/// GIVEN a `??` whose left side is not optional
/// WHEN the program is checked
/// THEN E0048 offers a safe fix that removes the `??` and its default, which never runs
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one row for each default that gets the fix, and each that gets none"
)]
fn a_default_of_a_value_that_is_not_optional_should_offer_its_removal() {
    let row = |id, body: &'static str, reports| FixRow {
        id,
        src: format!("fn main() {{\n    let a = 3\n    let o: i64? = None\n    {body}\n}}"),
        reports,
    };
    let remove = |at: Needle, from, to, after| {
        vec![
            Report::new(Code::CoalesceNotOptional, at)
                .fix(true, 1, (from, to))
                .after(after),
        ]
    };
    let none = |at: Needle| Report::new(Code::CoalesceNotOptional, at);
    fix_rows(&[
        row(
            "C1",
            "print(a ?? 4)",
            remove(("print(", "a"), "a ?? 4", "a", After::Clean),
        ),
        row(
            "C2",
            "print(o ?? 1 ?? 2)",
            remove(("o ?? ", "1"), "1 ?? 2", "1", After::Clean),
        ),
        row(
            "C3",
            "print((a) ?? 4)",
            remove(("print(", "(a)"), "(a) ?? 4", "(a)", After::Clean),
        ),
        row(
            "C4",
            "let s: string = a ?? \"x\"",
            remove(
                ("string = ", "a"),
                "a ?? \"x\"",
                "a",
                After::Errors(&[Code::Mismatch]),
            ),
        ),
        row(
            "C5",
            "print(a ?? aa)",
            vec![
                none(("print(", "a")),
                Report::new(Code::BindingNotFound, ("?? ", "aa")).fix(false, 1, ("?? aa", "?? a")),
            ],
        ),
        // `??` groups to the right: the outer E0048 holds the inner one, so only the inner one
        // has a fix.
        row(
            "C6",
            "print(a ?? 4 ?? 5)",
            vec![
                none(("print(", "a")),
                Report::new(Code::CoalesceNotOptional, ("?? ", "4"))
                    .fix(true, 1, ("4 ?? 5", "4"))
                    .after(After::Errors(&[Code::CoalesceNotOptional])),
            ],
        ),
        row(
            "C7",
            "print(a ?? { let z: u8 = 300; 1 })",
            vec![
                none(("print(", "a")),
                Report::new(Code::IntegerDoesNotFit, ("z: u8 = ", "300")).help(true),
            ],
        ),
        // The fix stays inside a group.
        row(
            "C9",
            "print((a ?? 4))",
            remove(("print((", "a"), "a ?? 4", "a", After::Clean),
        ),
        // The default has only a warning, which the fix would remove with the default.
        row(
            "C8",
            "print(a ?? { let mut z = 1; z })",
            vec![none(("print(", "a"))],
        ),
        // A jump in the default types its loop and changes how the code flows: the fix would
        // delete it, so the default gets no fix.
        row(
            "C10",
            "loop { let x = a ?? break; print(x) }",
            vec![none(("x = ", "a"))],
        ),
        row(
            "C11",
            "let v = loop { let x = a ?? break 5; print(x) }; print(v)",
            vec![none(("x = ", "a"))],
        ),
        row(
            "C12",
            "let v = loop { let x = a ?? break \"s\"; if x > 1 { break 5 } }; print(v)",
            // The `break` values do not join: E0032 at the `loop`, with a label at each value
            // (ADR 0052).
            vec![
                Report::new(Code::Mismatch, ("v = ", "loop"))
                    .secondary(&[("?? break ", "\"s\""), ("{ break ", "5")]),
                none(("x = ", "a")),
            ],
        ),
        row(
            "C13",
            "for i in 0..3 { let x = a ?? continue; print(x + i) }",
            vec![none(("x = ", "a"))],
        ),
        row(
            "C14",
            "let x = a ?? return; print(x)",
            vec![none(("x = ", "a"))],
        ),
        row(
            "C15",
            "loop { let x = a ?? { if a > 1 { break }; 1 }; print(x) }",
            vec![none(("x = ", "a"))],
        ),
        // A loop of its own in the default also gets no fix: the rule reads `exits`, which is
        // true for a jump at any depth.
        row(
            "C16",
            "loop { let x = a ?? { loop { break }; 1 }; print(x); break }",
            vec![none(("x = ", "a"))],
        ),
        // A default that never finishes, with no jump, keeps its fix.
        row(
            "C17",
            "print(a ?? panic(\"x\"))",
            remove(("print(", "a"), "a ?? panic(\"x\")", "a", After::Clean),
        ),
        // A poisoned default has no `tir` to read, so it gets no fix. It follows an earlier
        // error, or only the left side could give it a type, as for `[]` and `None`.
        row(
            "C18",
            "let y = nope; print(a ?? y)",
            vec![
                Report::new(Code::BindingNotFound, ("y = ", "nope")),
                none(("print(", "a")),
            ],
        ),
        row(
            "C19",
            "let y = nope; loop { let x = a ?? { if a > 1 { break }; y }; print(x) }",
            vec![
                Report::new(Code::BindingNotFound, ("y = ", "nope")),
                none(("x = ", "a")),
            ],
        ),
        row(
            "C20",
            "let xs = [1]; print(xs ?? [])",
            vec![none(("print(", "xs"))],
        ),
        row("C21", "print(a ?? None)", vec![none(("print(", "a"))]),
        // A left side that ends in `}` gets no fix: in a `let ... else`, the value would then
        // end in `}` (E0173). The rule reads the text, so it holds outside a `let ... else` too.
        row(
            "C22",
            "let Some(v) = { a } ?? 0 else { return }; print(v)",
            vec![none(("Some(v) = ", "{ a }"))],
        ),
        row(
            "C23",
            "let Some(v) = if a > 1 { a } else { 2 } ?? 0 else { return }; print(v)",
            vec![none(("Some(v) = ", "if a > 1 { a } else { 2 }"))],
        ),
        row(
            "C24",
            "let Some(v) = match a { _ => a } ?? 0 else { return }; print(v)",
            vec![none(("Some(v) = ", "match a { _ => a }"))],
        ),
        row("C25", "print({ a } ?? 4)", vec![none(("print(", "{ a }"))]),
        row(
            "C26",
            "let Some(v) = (a) ?? 0 else { return }; print(v)",
            remove(
                ("Some(v) = ", "(a)"),
                "(a) ?? 0",
                "(a)",
                After::Errors(&[Code::UnwrapNeedsOptional]),
            ),
        ),
    ]);
}

/// An exiting argument inside a `?.` `mut self` default blocks the E0048 removal fix.
/// A non-exiting `?.` `mut self` default keeps the removal fix.
#[test]
fn safe_mut_call_with_exit_in_coalesce_default_should_offer_no_e0048_fix() {
    let header = "\
struct H: NoCopy { s: string }
struct Box { x: i64 }
extend Box {
    fn bump(mut self, v: i64) -> i64 {
        self.x += v
        self.x
    }
    fn bump_with(mut self, h: H, v: i64) -> i64 {
        self.x += h.s.len() + v
        self.x
    }
    fn bump_mut(mut self, h: H, mut n: i64) -> i64 {
        n += 1
        self.x += h.s.len() + n
        self.x
    }
}
";
    let with_fn = |body: &str| format!("{header}{body}\nfn main() {{}}");

    fix_rows(&[
        FixRow {
            id: "exit in safe.lets blocks E0048 removal fix",
            src: with_fn(
                "fn f(mut b: Box?) -> i64 {\n    let r = loop {\n        let _ = 1 ?? b?.bump(if true { break 9 } else { 1 })\n        break 0\n    }\n    r\n}",
            ),
            reports: vec![Report::new(Code::CoalesceNotOptional, ("let _ = ", "1"))],
        },
        FixRow {
            id: "exit in call.args after NoCopy arg blocks E0048 removal fix",
            src: with_fn(
                "fn f(mut b: Box?) -> i64 {\n    let h = H(s: \"a\")\n    let r = loop {\n        let _ = 1 ?? b?.bump_with(h, if true { break 9 } else { 1 })\n        break 0\n    }\n    r\n}",
            ),
            reports: vec![Report::new(Code::CoalesceNotOptional, ("let _ = ", "1"))],
        },
        FixRow {
            id: "exit in muts.setup sibling mut index after NoCopy arg blocks E0048 removal fix",
            src: with_fn(
                "fn f(mut b: Box?, mut xs: [i64]) -> i64 {\n    let h = H(s: \"a\")\n    let r = loop {\n        let _ = 1 ?? b?.bump_mut(h, mut xs[if true { break 9 } else { 0 }])\n        break 0\n    }\n    r\n}",
            ),
            reports: vec![Report::new(Code::CoalesceNotOptional, ("let _ = ", "1"))],
        },
    ]);

    fix_rows(&[FixRow {
        id: "safe mut call without exit offers removal fix, unchanged",
        src: with_fn("fn f(mut b: Box?) -> i64 {\n    let _ = 1 ?? b?.bump(2)\n    0\n}"),
        reports: vec![
            Report::new(Code::CoalesceNotOptional, ("let _ = ", "1"))
                .fix(true, 1, ("1 ?? b?.bump(2)", "1"))
                .after(After::Clean),
        ],
    }]);
}
