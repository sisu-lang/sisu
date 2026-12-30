//! Arrays: literals and their element join, `[v; n]`, indexing, `len()`, `sum()`,
//! `contains()`, and the rules that keep arrays values.

use super::*;

#[test]
fn fill() {
    contains(
        "fn f(n: i64) { let a = [0; n] }\nfn main() {}",
        &["(array-fill 0 n#0)"],
    );
    contains(
        "fn main() {\n    let b: [u8] = [0; 4]\n    let a: [i64?] = [5; 2]\n}",
        &["(array-fill 0u8 4)", "(array-fill (wrap 5) 2)"],
    );
}

#[test]
fn index_an_optional_array() {
    let d = diagnostic(
        "fn f(m: [i64]?) { print(m[0]) }\nfn main() {}",
        Code::MayBeNone,
        (1, 25, "m"),
        &[],
    );
    assert!(d.fixes().is_empty(), "{d:?}");
}

#[test]
fn len_is_not_a_field() {
    let src = "fn f(xs: [i64]) { print(xs.len) }\nfn main() {}";
    let d = diagnostic(src, Code::MethodNotField, (1, 28, "len"), &[]);
    assert_eq!(fixes(src, &d), [(true, vec![(1, 31, "", "()".to_owned())])]);
    fix_removes_its_code(src, &d);
}

#[test]
fn len_of_an_optional_array() {
    let src = "fn f(m: [i64]?) { print(m.len()) }\nfn main() {}";
    let d = diagnostic(src, Code::MayBeNone, (1, 25, "m"), &[]);
    assert_eq!(
        fixes(src, &d),
        [(false, vec![(1, 26, ".", "?.".to_owned())])]
    );
    applied(src, &d);
}

/// The one diagnostic of `src`, the idiom at `pos`: whether its one fix is safe, and `src`
/// with it applied. A safe fix leaves a program that checks clean.
fn idiom(src: &str, pos: (usize, usize, &str)) -> (bool, String) {
    let d = diagnostic(src, Code::MethodAsFunction, pos, &[]);
    let [fix] = d.fixes() else {
        panic!("one fix: {d:?}")
    };
    let safe = fix.safe();
    let result = applied(src, &d);
    if safe {
        clean(&result);
    }
    (safe, result)
}

#[test]
fn len_as_function_is_the_idiom() {
    assert_eq!(
        idiom(
            "fn f(xs: [i64]) -> i64 { len(xs) }\nfn main() {}",
            (1, 26, "len")
        ),
        (
            true,
            "fn f(xs: [i64]) -> i64 { xs.len() }\nfn main() {}".to_owned()
        )
    );
}

#[test]
fn contains_written_as_a_function_should_offer_the_method_call() {
    with_prelude();
    assert_eq!(
        idiom(
            "fn f(xs: [i64]) -> bool { contains(xs, 2) }\nfn main() {}",
            (1, 27, "contains")
        ),
        (
            true,
            "fn f(xs: [i64]) -> bool { xs.contains(2) }\nfn main() {}".to_owned()
        )
    );
}

#[test]
fn idiom_wraps_an_operator_receiver() {
    assert_eq!(
        idiom(
            "fn f(a: [i64]?, b: [i64]) -> i64 { len(a ?? b) }\nfn main() {}",
            (1, 36, "len")
        ),
        (
            true,
            "fn f(a: [i64]?, b: [i64]) -> i64 { (a ?? b).len() }\nfn main() {}".to_owned()
        )
    );
}

/// A parenthesised receiver keeps its parentheses, so the wrap may leave redundant ones; the
/// fix is still safe and the result checks clean.
#[test]
fn idiom_keeps_a_parenthesised_operator_receiver() {
    let (safe, _) = idiom(
        "fn f(m: [i64]?) -> i64 { len((m ?? [1])) }\nfn main() {}",
        (1, 26, "len"),
    );
    assert!(safe);
}

/// The receivers that take `.len()` as written; a parenthesised one keeps its parentheses.
#[test]
fn len_idiom_should_leave_postfix_receivers_unwrapped() {
    let pre = "struct Box {\n    xs: [i64]\n\n    fn all(self) -> [i64] {\n        self.xs\n    }\n}\nfn make() -> [i64] { [1] }\nfn f(b: Box, g: [[i64]], m: [i64]?) {\n    print(";
    for (arg, receiver) in [
        ("b.xs", "b.xs"),
        ("make()", "make()"),
        ("b.all()", "b.all()"),
        ("g[0]", "g[0]"),
        ("[1, 2]", "[1, 2]"),
        ("[0; 3]", "[0; 3]"),
        ("(g[0])", "(g[0])"),
    ] {
        let src = format!("{pre}len({arg}))\n}}\nfn main() {{}}");
        let (safe, result) = idiom(&src, (10, 11, "len"));
        assert!(safe, "{arg}");
        assert_eq!(
            result,
            format!("{pre}{receiver}.len())\n}}\nfn main() {{}}"),
            "{arg}"
        );
    }
}

/// An array whose own check failed is not known to be one, so the call falls back to "cannot
/// find function"; an argument whose check failed makes the fix unsafe.
#[test]
fn a_poisoned_operand_should_leave_the_idiom_unsafe_or_unfound() {
    with_prelude();
    codes(
        "fn f(x: i64) -> [i64] { [x] }\nfn main() {\n    print(len(f(nope)))\n}",
        &[
            (Code::FunctionNotFound, (3, 11)),
            (Code::BindingNotFound, (3, 17)),
        ],
    );
    let src = "fn id(x: i64) -> i64 { x }\nfn main() {\n    print(contains([1], id(nope)))\n}";
    codes(
        src,
        &[
            (Code::MethodAsFunction, (3, 11)),
            (Code::BindingNotFound, (3, 28)),
        ],
    );
    assert!(!diags(src)[0].fixes()[0].safe());
}

/// The rewrite keeps a comment between the name and the array, or after the array. A comment
/// before the array puts it in parentheses, so that the comment's line break stays inside them.
#[test]
fn the_idiom_should_keep_a_comment_and_be_safe() {
    with_prelude();
    for (src, pos, fixed) in [
        (
            "fn f(xs: [i64]) -> i64 {\n    len( // the list\n        xs)\n}\nfn main() {}",
            (2, 5, "len"),
            "fn f(xs: [i64]) -> i64 {\n    ( // the list\n        xs).len()\n}\nfn main() {}",
        ),
        (
            "fn f(xs: [i64]) -> bool {\n    contains(xs, // the value\n        2)\n}\nfn main() {}",
            (2, 5, "contains"),
            "fn f(xs: [i64]) -> bool {\n    xs.contains( // the value\n        2)\n}\nfn main() {}",
        ),
    ] {
        assert_eq!(idiom(src, pos), (true, fixed.to_owned()), "{src}");
    }
    // Without the comment, the same multi-line call stays safe.
    let src = "fn f(xs: [i64]) -> i64 {\n    len(\n        xs)\n}\nfn main() {}";
    assert!(idiom(src, (2, 5, "len")).0);
}

#[test]
fn the_idiom_should_be_unsafe_with_a_wrong_number_of_arguments() {
    with_prelude();
    assert_eq!(
        idiom(
            "fn f(xs: [i64]) -> i64 { len(xs, 1) }\nfn main() {}",
            (1, 26, "len")
        ),
        (
            false,
            "fn f(xs: [i64]) -> i64 { xs.len(1) }\nfn main() {}".to_owned()
        )
    );
    assert_eq!(
        idiom(
            "fn f(xs: [i64]) -> bool { contains(xs) }\nfn main() {}",
            (1, 27, "contains")
        ),
        (
            false,
            "fn f(xs: [i64]) -> bool { xs.contains() }\nfn main() {}".to_owned()
        )
    );
}

#[test]
fn the_idiom_should_be_unsafe_with_an_argument_of_the_wrong_type() {
    with_prelude();
    assert_eq!(
        idiom(
            "fn f(xs: [i64]) -> bool { contains(xs, true) }\nfn main() {}",
            (1, 27, "contains")
        ),
        (
            false,
            "fn f(xs: [i64]) -> bool { xs.contains(true) }\nfn main() {}".to_owned()
        )
    );
}

#[test]
fn the_idiom_should_be_safe_with_a_literal_that_fits_a_u8_array() {
    with_prelude();
    assert_eq!(
        idiom(
            "fn f(bs: [u8]) -> bool { contains(bs, 1) }\nfn main() {}",
            (1, 26, "contains")
        ),
        (
            true,
            "fn f(bs: [u8]) -> bool { bs.contains(1) }\nfn main() {}".to_owned()
        )
    );
}

#[test]
fn the_idiom_should_be_safe_for_a_u8_argument_and_unsafe_for_an_i64_one() {
    with_prelude();
    for (param, col, safe) in [("n: i64", 34, false), ("n: u8", 33, true)] {
        let src = format!("fn f(bs: [u8], {param}) -> bool {{ contains(bs, n) }}\nfn main() {{}}");
        assert_eq!(idiom(&src, (1, col, "contains")).0, safe, "{param}");
    }
}

#[test]
fn the_idiom_should_be_unsafe_with_a_literal_out_of_u8_range() {
    with_prelude();
    // The argument is checked against the method's parameter, as for any method of the prelude,
    // so the literal that does not fit is reported beside the idiom.
    let src = "fn f(bs: [u8]) -> bool { contains(bs, 256) }\nfn main() {}";
    codes(
        src,
        &[
            (Code::MethodAsFunction, (1, 26)),
            (Code::IntegerDoesNotFit, (1, 39)),
        ],
    );
    assert!(!diags(src)[0].fixes()[0].safe());
}

#[test]
fn sum_written_as_a_function_should_offer_the_method_call() {
    with_prelude();
    assert_eq!(
        idiom(
            "fn f(xs: [i64]) -> i64 { sum(xs) }\nfn main() {}",
            (1, 26, "sum")
        ),
        (
            true,
            "fn f(xs: [i64]) -> i64 { xs.sum() }\nfn main() {}".to_owned()
        )
    );
}

/// The source of `main`, whose `let` takes `n` layers of `open`, `1` and `close` around `1`.
fn nested_layers(n: usize, (open, close): (&str, &str)) -> String {
    format!(
        "fn main() {{\n    let a = {}1{}\n    print(\"{{a.len()}}\")\n}}\n",
        open.repeat(n),
        close.repeat(n)
    )
}

/// The expressions that `without_value` visits when `main` is checked, whose `let` takes `n`
/// nested layers of `layer` around `1`.
fn nested_array_walk_steps(n: usize, layer: (&str, &str)) -> usize {
    let src = nested_layers(n, layer);
    VALUE_WALK_STEPS.set(0);
    let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
    assert!(errors(&src, &ds).is_empty(), "{n} layers of {layer:?}");
    VALUE_WALK_STEPS.get()
}

#[test]
fn nested_array_literal_should_cost_linear_value_walk_steps() {
    // GIVEN `let a = [[...[1]...]]` and `let a = [[...[1; 2]...; 2]; 2]` of 48, 96 and 144 layers
    for (row, layer) in [("literal", ("[", "]")), ("fill", ("[", "; 2]"))] {
        // WHEN each is checked
        let steps = [48, 96, 144].map(|n| nested_array_walk_steps(n, layer));
        // THEN no layer walks the layers inside it again, so the steps grow linearly
        assert_near_linear_for(&format!("row `{row}`: "), steps[0], steps[1], steps[2]);
    }
}

/// The expressions that `without_value` visits when `src` is checked cleanly.
fn value_walk_steps(row: &str, n: usize, src: &str) -> (usize, usize) {
    VALUE_WALK_STEPS.set(0);
    BRANCH_FREE_STEPS.set(0);
    let (_, ds) = checked_with(PRELUDE_SOURCE, src);
    assert!(errors(src, &ds).is_empty(), "row `{row}` at depth {n}");
    (VALUE_WALK_STEPS.get(), BRANCH_FREE_STEPS.get())
}

#[test]
fn nested_some_and_dbg_should_cost_linear_value_walk_steps() {
    type DepthSource = fn(usize) -> String;
    let rows: [(&str, bool, DepthSource); 11] = [
        ("nested Some", false, |n| {
            let expr = format!("{}g(){}", "Some(".repeat(n), ")".repeat(n));
            format!("fn g() {{}}\nfn main() {{\n    let _a = {expr}\n}}\n")
        }),
        ("member join nested Some", true, |n| {
            let expr = format!(
                "{}if c {{ g() }} else {{ g() }}{}",
                "Some(".repeat(n),
                ")".repeat(n)
            );
            format!(
                "fn g() {{}}\nfn main() {{\n    let c = true\n    let _a = [{expr}, None]\n}}\n"
            )
        }),
        ("plain dbg", false, |n| {
            let expr = format!("{}g(){}", "dbg(".repeat(n), ")".repeat(n));
            format!("fn g() {{}}\nfn main() {{\n    let _a = {expr}\n}}\n")
        }),
        ("alternating dbg and block", false, |n| {
            let expr = format!("{}g(){}", "dbg({ ".repeat(n), " })".repeat(n));
            format!("fn g() {{}}\nfn main() {{\n    let _a = {expr}\n}}\n")
        }),
        ("lifted dbg", false, |n| {
            let expr = format!("{}g(){}", "dbg(".repeat(n), ")".repeat(n));
            format!("fn g() {{}}\nfn main() {{\n    let _y: unit? = {expr}\n}}\n")
        }),
        ("nested array of dbg", true, |n| {
            let expr = format!("{}dbg(g()){}", "[".repeat(n), "]".repeat(n));
            format!("fn g() {{}}\nfn main() {{\n    let _a = {expr}\n}}\n")
        }),
        ("nested array of dbg with no-else if", true, |n| {
            let expr = format!("{}dbg(if c {{ g() }}){}", "[".repeat(n), "]".repeat(n));
            format!("fn g() {{}}\nfn main() {{\n    let c = true\n    let _a = {expr}\n}}\n")
        }),
        ("nested array fill of dbg with no-else if", true, |n| {
            let expr = format!("{}dbg(if c {{ g() }}){}", "[".repeat(n), "; 2]".repeat(n));
            format!("fn g() {{}}\nfn main() {{\n    let c = true\n    let _a = {expr}\n}}\n")
        }),
        ("nested array of open if-else", true, |n| {
            let expr = format!(
                "{}if c {{ g() }} else {{ g() }}{}",
                "[".repeat(n),
                "]".repeat(n)
            );
            format!("fn g() {{}}\nfn main() {{\n    let c = true\n    let _a = {expr}\n}}\n")
        }),
        ("nested array fill of open if-else", true, |n| {
            let expr = format!(
                "{}[[if c {{ g() }} else {{ g() }}]]{}",
                "[".repeat(n),
                "; 2]".repeat(n)
            );
            format!("fn g() {{}}\nfn main() {{\n    let c = true\n    let _a = {expr}\n}}\n")
        }),
        ("nested loop inside Some", false, |n| {
            let expr = format!(
                "Some({}if c {{ g() }} else {{ g() }}{})",
                "loop { break ".repeat(n),
                " }".repeat(n)
            );
            format!("fn g() {{}}\nfn main() {{\n    let c = true\n    let _a = {expr}\n}}\n")
        }),
    ];
    let mut red = Vec::new();
    let mut check = |label: String, counts: [usize; 3]| {
        if let Err(err) = std::panic::catch_unwind(|| {
            assert_near_linear_for(&label, counts[0], counts[1], counts[2]);
        }) {
            let msg = (err.downcast_ref::<String>().map(String::as_str))
                .or_else(|| err.downcast_ref::<&str>().copied())
                .unwrap_or("non-linear count");
            red.push(msg.to_string());
        }
    };
    for (row, has_array, build) in rows {
        let steps = [16, 32, 48].map(|n| value_walk_steps(row, n, &build(n)));
        check(
            format!("row `{row}` (VALUE_WALK_STEPS): "),
            [steps[0].0, steps[1].0, steps[2].0],
        );
        if has_array {
            check(
                format!("row `{row}` (BRANCH_FREE_STEPS): "),
                [steps[0].1, steps[1].1, steps[2].1],
            );
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// Counts `VALUE_WALK_STEPS`, `BRANCH_FREE_STEPS`, and `join::SETTLED` for one clean check.
fn settled_demand_steps(row: &str, n: usize, src: &str) -> (usize, usize, usize) {
    VALUE_WALK_STEPS.set(0);
    BRANCH_FREE_STEPS.set(0);
    join::SETTLED.set(0);
    let (_, ds) = checked_with(PRELUDE_SOURCE, src);
    assert!(errors(src, &ds).is_empty(), "row `{row}` at depth {n}");
    (
        VALUE_WALK_STEPS.get(),
        BRANCH_FREE_STEPS.get(),
        join::SETTLED.get(),
    )
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table covers every settled-demand chain shape"
)]
fn settled_demand_chains_should_cost_linear_value_walk_steps() {
    type DepthSource = fn(usize) -> String;
    // Smallest depth showing repeated fast-exit or descent is 2.
    // Depths [16, 32, 48] give an 8x to 24x margin for 1-level-per-step chains.
    // Depths [8, 16, 24] give a 4x to 12x margin for alternating chains while staying below the
    // parser nesting cap.
    let rows: [(&str, [usize; 3], bool, DepthSource); 11] = [
        ("else-if chain of unit", [16, 32, 48], false, |n| {
            let mut expr = "if c { g() }".to_string();
            for _ in 1..n {
                expr.push_str(" else if c { g() }");
            }
            expr.push_str(" else { g() }");
            format!("fn g() {{}}\nfn main() {{\n    let c = true\n    let _u: unit = {expr}\n}}\n")
        }),
        (
            "else block-wrapped if chain of unit",
            [16, 32, 48],
            false,
            |n| {
                let mut expr = "g()".to_string();
                for _ in 0..n {
                    expr = format!("if c {{ g() }} else {{ ({{ {expr} }}) }}");
                }
                format!(
                    "fn g() {{}}\nfn main() {{\n    let c = true\n    let _u: unit = {expr}\n}}\n"
                )
            },
        ),
        ("alternating dbg array", [16, 32, 48], true, |n| {
            let expr = format!("{}g(){}", "dbg([".repeat(n), "])".repeat(n));
            format!("fn g() {{}}\nfn main() {{\n    let _a = {expr}\n}}\n")
        }),
        ("alternating no-else dbg if-else", [8, 16, 24], false, |n| {
            let mut expr = "g()".to_string();
            for _ in 0..n {
                expr = format!("if c {{ dbg(if c {{ {expr} }} else {{ g() }}) }}");
            }
            format!("fn g() {{}}\nfn main() {{\n    let c = true\n    let _u: unit = {expr}\n}}\n")
        }),
        (
            "alternating no-else coalesce if-else",
            [8, 16, 24],
            false,
            |n| {
                let mut expr = "g()".to_string();
                for _ in 0..n {
                    expr = format!("if c {{ o ?? (if c {{ {expr} }} else {{ g() }}) }}");
                }
                format!(
                    "fn g() {{}}\nfn main() {{\n    let c = true\n    let o: unit? = None\n    let _u: unit = {expr}\n}}\n"
                )
            },
        ),
        (
            "alternating no-else loop if-else",
            [8, 16, 24],
            false,
            |n| {
                let mut expr = "g()".to_string();
                for _ in 0..n {
                    expr = format!(
                        "if c {{ loop {{ if c {{ break if c {{ {expr} }} else {{ g() }} }} else {{ break g() }} }} }}"
                    );
                }
                format!(
                    "fn g() {{}}\nfn main() {{\n    let c = true\n    let _u: unit = {expr}\n}}\n"
                )
            },
        ),
        (
            "nested loop in no-else if with clean leaf",
            [16, 32, 48],
            false,
            |n| {
                let mut expr = "g()".to_string();
                for _ in 0..n {
                    expr = format!("loop {{ break {expr} }}");
                }
                format!(
                    "fn g() {{}}\nfn main() {{\n    let c = true\n    let _u: unit = if c {{ {expr} }}\n}}\n"
                )
            },
        ),
        (
            "nested loop in no-else if with unit-if leaf",
            [16, 32, 48],
            false,
            |n| {
                let mut expr = "if c { g() }".to_string();
                for _ in 0..n {
                    expr = format!("loop {{ break {expr} }}");
                }
                format!(
                    "fn g() {{}}\nfn main() {{\n    let c = true\n    let _u: unit = if c {{ {expr} }}\n}}\n"
                )
            },
        ),
        ("nested array of no-else if loop", [16, 32, 48], true, |n| {
            let expr = format!(
                "{}if c {{ loop {{ break g() }} }}{}",
                "[".repeat(n),
                "]".repeat(n)
            );
            format!("fn g() {{}}\nfn main() {{\n    let c = true\n    let _a = {expr}\n}}\n")
        }),
        (
            "nested array of open loop in if-else",
            [16, 32, 48],
            true,
            |n| {
                let left = format!("{}loop {{ break g() }}{}", "[".repeat(n), "]".repeat(n));
                let right = format!("{}g(){}", "[".repeat(n), "]".repeat(n));
                format!(
                    "fn g() {{}}\nfn main() {{\n    let c = true\n    let _a = if c {{ {left} }} else {{ {right} }}\n}}\n"
                )
            },
        ),
        ("nested if-else in no-else if", [16, 32, 48], false, |n| {
            let mut expr = "g()".to_string();
            for _ in 0..n {
                expr = format!("if c {{ {expr} }} else {{ g() }}");
            }
            format!(
                "fn g() {{}}\nfn main() {{\n    let c = true\n    let _u: unit = if c {{ {expr} }}\n}}\n"
            )
        }),
    ];
    let mut red = Vec::new();
    let mut check = |label: String, counts: [usize; 3]| {
        if let Err(err) = std::panic::catch_unwind(|| {
            assert_near_linear_for(&label, counts[0], counts[1], counts[2]);
        }) {
            let msg = (err.downcast_ref::<String>().map(String::as_str))
                .or_else(|| err.downcast_ref::<&str>().copied())
                .unwrap_or("non-linear count");
            red.push(msg.to_string());
        }
    };
    for (row, depths, has_array, build) in rows {
        let steps = depths.map(|n| settled_demand_steps(row, n, &build(n)));
        check(
            format!("row `{row}` (VALUE_WALK_STEPS): "),
            [steps[0].0, steps[1].0, steps[2].0],
        );
        if has_array {
            check(
                format!("row `{row}` (BRANCH_FREE_STEPS): "),
                [steps[0].1, steps[1].1, steps[2].1],
            );
        }
        check(
            format!("row `{row}` (join::SETTLED): "),
            [steps[0].2, steps[1].2, steps[2].2],
        );
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// The value positions that `converts_at` visits when `main` is checked, whose `let` takes `n`
/// nested layers around `[1]`, each beside a `[]`.
fn beside_empty_converts_steps(n: usize) -> usize {
    let mut value = "[1]".to_string();
    for _ in 0..n {
        value = format!("[{value}, []]");
    }
    let src = format!("fn main() {{\n    let a = {value}\n    print(\"{{a.len()}}\")\n}}\n");
    join::CONVERTS_STEPS.set(0);
    let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
    assert!(errors(&src, &ds).is_empty(), "{n} layers");
    join::CONVERTS_STEPS.get()
}

#[test]
fn nested_array_beside_an_empty_array_should_cost_linear_converts_steps() {
    // GIVEN `let a = [[[[1], []], []], ...]` of 40, 80 and 120 layers
    // WHEN each is checked
    let steps = [40, 80, 120].map(beside_empty_converts_steps);
    // THEN the join tests one candidate, not one for each `[]`, so the steps grow linearly
    assert_near_linear(steps[0], steps[1], steps[2]);
}

/// GIVEN an array literal and an `if` whose values differ, each in parentheses with a comment
/// before its head
/// WHEN the program is checked
/// THEN the E0032 of each is at its `[` or its `if`, not at the comment
#[test]
fn the_head_of_a_join_in_parentheses_should_be_its_bracket_or_keyword() {
    let src = "fn main() {\n    let c = [1].len() == 2\n    let x = (\n        // the rows\n        \
               [1, \"s\"])\n    let y = (\n        // the branches\n        \
               (if c { 1 } else { \"s\" }))\n    print(x.len())\n}\n";
    let heads: Vec<_> = found(src)
        .iter()
        .map(|(code, at, _)| (*code, *at))
        .collect();
    assert_eq!(heads, [(Code::Mismatch, (5, 9)), (Code::Mismatch, (8, 10))]);
}
