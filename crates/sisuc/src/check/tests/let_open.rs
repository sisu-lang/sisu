//! A `let` without a type keeps the open variables of its value until a settling use or the end
//! of the body settles them.

use super::joins::with_params;
use super::*;
use crate::check::stmt::BlockSoFar;

/// The open roots of the table in the type of the local `name`, as its binding holds it.
fn open_roots(c: &mut Checker<'_>, name: &str) -> usize {
    let ty = c
        .lookup(Symbol::intern(name))
        .expect("the local should be in scope")
        .ty;
    ty.map_or(0, |ty| c.table.open_roots(ty).len())
}

#[test]
fn let_without_a_type_should_keep_its_roots_open_across_non_settling_reads() {
    let src = "fn t() {\n    let x = 1\n    let a = [0; 3]\n    print(x)\n    print(a)\n    let _b: u8 = x\n    let _c: [u8] = a\n}\n";
    let block = {
        let full = format!("{src}fn probe() {{}}\nfn main() {{}}\n");
        let program = parse_ok(&full);
        let Some(ast::Item::Function(t)) = program.items.first() else {
            panic!("the first item should be `t`");
        };
        t.body.clone()
    };
    with_params(src, "", |c, _| {
        c.body.state.scopes.push(FxHashMap::default());
        let mut so_far = BlockSoFar::default();
        // GIVEN the two `let`s without a type, checked
        c.block_statements(&block, Expectation::None, &mut so_far, 2);
        // THEN before the first read, each local's type holds an open root of the table
        for name in ["x", "a"] {
            assert_ne!(open_roots(c, name), 0, "`{name}` before its first read");
        }
        // WHEN each local is read under no required type
        c.block_statements(&block, Expectation::None, &mut so_far, 4);
        // THEN each local still holds its open root
        for name in ["x", "a"] {
            assert_ne!(open_roots(c, name), 0, "`{name}` after a non-settling read");
        }
        // WHEN a typed `let` settles each local to `u8`
        c.block_statements(&block, Expectation::None, &mut so_far, 6);
        // THEN its type holds no open root
        for name in ["x", "a"] {
            assert_eq!(open_roots(c, name), 0, "`{name}` after a settling read");
        }
    });
}

#[test]
fn non_settling_read_should_keep_open_int_for_u8() {
    // GIVEN a local whose `let` gives an integer, read once under no required type
    let src = "fn main() {\n    let n = 7\n    print(n)\n    let _b: u8 = n\n}\n";
    // WHEN it is checked
    // THEN `u8` settles it with no error
    codes_row("a read that wants no type leaves `u8` open", src, &[]);
}

#[test]
fn integer_division_should_reject_f64_for_open_int() {
    // GIVEN an open integer local used in integer division and then read as `f64`
    let src = "fn main() {\n    let n = 7\n    print(n / 2)\n    let _f: f64 = n\n}\n";
    // WHEN it is checked
    // THEN `f64` reports E0032
    codes_row(
        "an integer division rejects `f64`",
        src,
        &[(Code::Mismatch, (4, 19))],
    );
}

#[test]
fn local_that_no_type_reaches_should_report_at_its_literal() {
    // GIVEN a `None` or a `[]` that a `let` without a type keeps unread
    let rows = [
        (
            "an unread `None` local",
            "fn main() {\n    let _x = None\n}\n",
            vec![(Code::CannotInfer, (2, 14))],
        ),
        (
            "an unread `[]` local",
            "fn main() {\n    let _x = []\n}\n",
            vec![(Code::CannotInfer, (2, 14))],
        ),
    ];
    for (row, src, expected) in rows {
        // WHEN it is checked
        // THEN each unread local gets E0050 at its literal
        codes_row(row, src, &expected);
    }
}

#[test]
fn conflicting_push_should_report_mismatch_at_second_push() {
    // GIVEN an open array local pushed with two different types
    let src = "fn main() {\n    let mut pushed = []\n    pushed.push('a')\n    pushed.push(\"b\")\n    print(pushed.len())\n}\n";
    // WHEN it is checked
    // THEN the conflicting second push gets E0032
    codes_row(
        "a local pushed twice, with two types",
        src,
        &[(Code::Mismatch, (4, 17))],
    );
}

#[test]
fn first_write_should_settle_open_int_to_u8() {
    // GIVEN a local whose `let` gives an integer, first written with a `u8`, whole and at an
    // element
    let rows = [
        (
            "a write of the local",
            "fn main() {\n    let b: u8 = 3\n    let mut w = 1\n    w = b\n    print(w)\n}\n",
        ),
        (
            "a write with the local at its root",
            "fn main() {\n    let b: u8 = 3\n    let mut a = [0; 3]\n    a[0] = b\n    print(a)\n}\n",
        ),
    ];
    for (row, src) in rows {
        // WHEN it is checked
        // THEN the write settles the open integer to `u8` with no error
        codes_row(row, src, &[]);
    }
}

#[test]
fn deferred_e0050_should_not_hide_later_checks() {
    // GIVEN an unread `None` or `[]` whose E0050 reports at the end of the body
    let rows = [
        (
            "an unread `None` in a `while` body: W0011 and E0050",
            "fn main() {\n    let i = 0\n    while i < 10 {\n        let _x = None\n    }\n}\n",
            vec![
                (Code::UnchangedLoopCondition, (3, 11)),
                (Code::CannotInfer, (4, 18)),
            ],
        ),
        (
            "an unread `[]` in a `while` body: W0011 and E0050",
            "fn main() {\n    let i = 0\n    while i < 10 {\n        let _x = []\n    }\n}\n",
            vec![
                (Code::UnchangedLoopCondition, (3, 11)),
                (Code::CannotInfer, (4, 18)),
            ],
        ),
        (
            "a `None` before the `get` of a string: E0050 and E0032",
            "fn main() {\n    let w = None\n    let s = \"abc\"\n    print(s.get(None))\n}\n",
            vec![(Code::CannotInfer, (2, 13)), (Code::Mismatch, (4, 17))],
        ),
        (
            "a `[]` before the `get` of a string: E0050 and E0032",
            "fn main() {\n    let w = []\n    let s = \"abc\"\n    print(s.get([]))\n}\n",
            vec![(Code::CannotInfer, (2, 13)), (Code::Mismatch, (4, 17))],
        ),
        (
            "a fill of `None` before the `get` of a string: E0050 and E0032",
            "fn main() {\n    let w = [None; 2]\n    let s = \"abc\"\n    print(s.get(None))\n}\n",
            vec![(Code::CannotInfer, (2, 14)), (Code::Mismatch, (4, 17))],
        ),
        (
            "a `None` in the argument of the `get` of a string: E0050 and E0032",
            "fn main() {\n    let s = \"abc\"\n    print(s.get({\n        let _z = None\n        None\n    }))\n}\n",
            vec![(Code::Mismatch, (3, 17)), (Code::CannotInfer, (4, 18))],
        ),
    ];
    for (row, src, expected) in rows {
        // WHEN it is checked
        // THEN both the deferred E0050 and the check on the surrounding code report
        codes_row(row, src, &expected);
    }
}

#[test]
fn coalesce_default_with_an_open_let_should_give_no_fix() {
    // GIVEN a `??` on a value that is not optional, whose default holds a `let` of a `None`
    let src = "fn main() {\n    let x = 1\n    print(x ?? {\n        let _z = None\n        2\n    })\n}\n";
    // WHEN it is checked
    codes_row(
        "",
        src,
        &[
            (Code::CoalesceNotOptional, (3, 11)),
            (Code::CannotInfer, (4, 18)),
        ],
    );
    // THEN the E0048 has no fix, as on `main`: an error in the default holds it back
    let ds = diags(src);
    assert!(ds[0].fixes().is_empty(), "{:?}", ds[0]);
}

#[test]
fn eq_none_on_an_open_local_should_report_cannot_infer() {
    // GIVEN an open `None` local first read in a `== None` test, then assigned `Some(n)`
    let src = "fn main() {\n    let mut best = None\n    for n in [3, 1, 2] {\n        if best == None {\n            best = Some(n)\n        }\n    }\n    print(best)\n}\n";
    // WHEN it is checked
    // THEN `best` is still open at `== None` (E0050) and settles before `print` (W0015)
    codes_row(
        "is6",
        src,
        &[
            (Code::CannotInfer, (4, 12)),
            (Code::PrintsOptional, (8, 11)),
        ],
    );
}

#[test]
fn generic_call_with_open_let_in_branch_should_infer() {
    // GIVEN a generic call whose branch argument holds `let acc = []`
    let src = "fn first<T>(xs: [T], d: T) -> T { d }\nfn main() {\n    let c = true\n    print(first(if c {\n        let acc = []\n        acc\n    } else {\n        []\n    }, \"x\"))\n}\n";
    // WHEN it is checked
    // THEN `acc` settles to `[string]` from `"x"` with no error
    codes_row("d2", src, &[]);
}

#[test]
fn unread_open_let_in_some_branch_should_report_both_e0050_and_w0015() {
    // GIVEN `Some` around a branch that holds an unread `let z = []`
    let src = "fn main() {\n    let c = true\n    let v = Some(if c {\n        let z = []\n        1\n    } else {\n        2\n    })\n    print(v)\n}\n";
    // WHEN it is checked
    // THEN `v` types as `i64?`, giving W0015 alongside the deferred E0050
    codes_row(
        "a3",
        src,
        &[
            (Code::CannotInfer, (4, 17)),
            (Code::PrintsOptional, (9, 11)),
        ],
    );
}

#[test]
fn unread_open_let_in_branch_should_keep_branch_mismatch() {
    // GIVEN a generic call whose branch holds an unread `let z = None`
    let src = "fn pick<T>(a: T, b: T) -> T { a }\nfn main() {\n    let r: i64 = pick(if true { let z = None\n        1 } else { \"b\" }, 1)\n}\n";
    // WHEN it is checked
    // THEN the deferred E0050 does not hide the branch E0032 at `"b"`
    codes_row(
        "s6",
        src,
        &[(Code::CannotInfer, (3, 41)), (Code::Mismatch, (4, 20))],
    );
}

#[test]
fn array_fill_of_none_with_bad_count_should_report_none_first() {
    // GIVEN an array fill of `None` whose count is a string
    let src = "fn main() {\n    let w = [None; \"a\"]\n    print(1)\n}\n";
    // WHEN it is checked
    // THEN it reports E0050 at `None` before E0032 at the count
    codes_row(
        "f1",
        src,
        &[(Code::CannotInfer, (2, 14)), (Code::Mismatch, (2, 20))],
    );
}

#[test]
fn array_fill_of_empty_array_with_bad_count_should_report_array_first() {
    // GIVEN an array fill of `[]` whose count is a boolean
    let src = "fn main() {\n    let w = [[]; true]\n}\n";
    // WHEN it is checked
    // THEN it reports E0050 at `[]` before E0032 at the count
    codes_row(
        "f2",
        src,
        &[(Code::CannotInfer, (2, 14)), (Code::Mismatch, (2, 18))],
    );
}

#[test]
fn field_access_on_open_array_element_should_report_cannot_infer() {
    // GIVEN a field read on an element of an open empty array
    let src = "fn main() {\n    let xs = []\n    let _ = xs[0].x\n}\n";
    // WHEN the checker checks the program
    // THEN it reports E0050 at the element receiver
    codes(src, &[(Code::CannotInfer, (3, 13))]);
}

#[test]
fn coalesce_open_array_element_with_shared_default_should_report_cannot_infer() {
    let rows = [
        (
            "open_array_elem_coalesce_elem",
            "fn main() {\n    let a = []\n    let b = a[0] ?? a[1]\n}\n",
            vec![(Code::CannotInfer, (3, 13))],
        ),
        (
            "open_array_elem_coalesce_self",
            "fn main() {\n    let a = []\n    let b = a[0] ?? a\n}\n",
            vec![(Code::CannotInfer, (3, 13))],
        ),
        (
            "open_array_elem_coalesce_nested_array",
            "fn main() {\n    let a = []\n    let b = a[0] ?? [a[1]]\n}\n",
            vec![(Code::CannotInfer, (3, 13))],
        ),
        (
            "open_array_elem_coalesce_some_elem",
            "fn main() {\n    let a = []\n    let b = a[0] ?? Some(a[1])\n}\n",
            vec![(Code::CannotInfer, (3, 13))],
        ),
        (
            "open_array_branch_lhs_coalesce_elem",
            "fn main() {\n    let a = []\n    let b = (if true { a[0] } else { a[0] }) ?? a[1]\n}\n",
            vec![(Code::CannotInfer, (3, 13))],
        ),
        (
            "open_array_elem_coalesce_chain",
            "fn main() {\n    let a = []\n    let b = a[0] ?? a[1] ?? a[2]\n}\n",
            vec![(Code::CannotInfer, (3, 13))],
        ),
        (
            "open_array_elem_coalesce_rhs_elem_plus_unknown",
            "fn main() {\n    let a = []\n    let b = a[0] ?? (a[1] + unknown_var)\n}\n",
            vec![
                (Code::CannotInfer, (3, 13)),
                (Code::BindingNotFound, (3, 29)),
            ],
        ),
        (
            "nested_coalesce_other_open_array",
            "fn main() {\n    let a = []\n    let b = a[0] ?? { let c = []; c[0] ?? c[1] }\n}\n",
            vec![(Code::CannotInfer, (3, 13)), (Code::CannotInfer, (3, 35))],
        ),
        (
            "nested_2d_open_array_elem_coalesce",
            "fn main() {\n    let a = [[]]\n    let b = a[0][0] ?? a[0][1]\n}\n",
            vec![(Code::CannotInfer, (3, 13))],
        ),
        (
            "if_let_open_array_elem_coalesce",
            "fn main() {\n    let a = []\n    if let v = a[0] ?? a[1] { let _ = v }\n}\n",
            vec![(Code::CannotInfer, (3, 16))],
        ),
        (
            "typed_let_open_array_elem_coalesce",
            "fn main() {\n    let a = []\n    let b: i64 = a[0] ?? a[1]\n    let _ = b\n}\n",
            vec![(Code::CannotInfer, (3, 18))],
        ),
    ];
    for (row, src, expected) in rows {
        codes_row(row, src, &expected);
    }
}

#[test]
fn coalesce_open_array_element_with_settling_use_should_offer_type_fix() {
    let row =
        |id: &'static str, src: &str, from: &'static str, to: &'static str, after: After| FixRow {
            id,
            src: src.to_string(),
            reports: vec![
                Report::new(Code::CannotInfer, ("let b = ", "a[0]"))
                    .fix(false, 1, (from, to))
                    .after(after),
            ],
        };
    fix_rows(&[
        row(
            "open_array_elem_coalesce_elem_then_push_opt",
            "fn main() {\n    let mut a = []\n    let b = a[0] ?? a[1]\n    a.push(Some(1))\n    let _ = b\n}\n",
            "let mut a = []",
            "let mut a: [i64?] = []",
            After::Clean,
        ),
        row(
            "open_array_elem_coalesce_elem_then_push_int",
            "fn main() {\n    let mut a = []\n    let b = a[0] ?? a[1]\n    a.push(1)\n    let _ = b\n}\n",
            "let mut a = []",
            "let mut a: [i64] = []",
            After::Errors(&[Code::CoalesceNotOptional]),
        ),
        row(
            "open_array_elem_coalesce_rhs_settles_opt",
            "fn main() {\n    let mut a = []\n    let b = a[0] ?? { a.push(Some(1)); 2 }\n    let _ = b\n}\n",
            "let mut a = []",
            "let mut a: [i64?] = []",
            After::Clean,
        ),
        row(
            "immutable_open_array_rhs_annot_settles_opt",
            "fn main() {\n    let a = []\n    let b = a[0] ?? { let _: [i64?] = a; 2 }\n    let _ = b\n}\n",
            "let a = []",
            "let a: [i64?] = []",
            After::Clean,
        ),
        row(
            "open_array_elem_coalesce_rhs_settles_int",
            "fn main() {\n    let mut a = []\n    let b = a[0] ?? { a.push(1); 2 }\n    let _ = b\n}\n",
            "let mut a = []",
            "let mut a: [i64] = []",
            After::Errors(&[Code::CoalesceNotOptional]),
        ),
        row(
            "generic_fn_open_array_elem_coalesce_elem_then_push_opt",
            "fn f<T>(x: T) {\n    let mut a = []\n    let b = a[0] ?? a[1]\n    a.push(Some(x))\n    let _ = b\n}\nfn main() {\n    f(1)\n}\n",
            "let mut a = []",
            "let mut a: [T?] = []",
            After::Clean,
        ),
    ]);
}

#[test]
fn coalesce_open_array_element_independent_errors_and_poison_should_stay_unchanged() {
    let rows = [
        (
            "open_array_elem_coalesce_unknown, unchanged",
            "fn main() {\n    let a = []\n    let b = a[0] ?? unknown_var\n}\n",
            vec![
                (Code::CannotInfer, (3, 13)),
                (Code::BindingNotFound, (3, 21)),
            ],
        ),
        (
            "open_array_elem_coalesce_rhs_break, unchanged",
            "fn main() {\n    let a = []\n    let x: i64 = loop { let _ = a[0] ?? break 1 }\n    let _ = x\n}\n",
            vec![(Code::CannotInfer, (3, 33))],
        ),
        (
            "failed_open_branch_lhs_coalesce_some, unchanged",
            "fn main() {\n    let a = []\n    let b: i64 = (if 1 { a[0] } else { a[0] }) ?? Some(1)\n    let _ = b\n}\n",
            vec![(Code::Mismatch, (3, 22))],
        ),
        (
            "unknown_call_with_open_coalesce_arg, unchanged",
            "fn main() {\n    let a = []\n    unknown(a[0], a[1] ?? a[2])\n}\n",
            vec![(Code::FunctionNotFound, (3, 5))],
        ),
        (
            "none_coalesce_open_array_elem, unchanged",
            "fn main() {\n    let a = []\n    let b = None ?? a[0]\n    let _ = b\n}\n",
            vec![(Code::CannotInfer, (2, 13))],
        ),
        (
            "non_local_empty_array_coalesce, unchanged",
            "fn main() {\n    let b = [][0] ?? [][0]\n    let _ = b\n}\n",
            vec![(Code::CannotInfer, (2, 13)), (Code::CannotInfer, (2, 22))],
        ),
        (
            "open_none_local_coalesce_self, unchanged",
            "fn main() {\n    let x = None\n    let b = x ?? x\n    let _ = b\n}\n",
            vec![(Code::CannotInfer, (2, 13))],
        ),
    ];
    for (row, src, expected) in rows {
        codes_row(row, src, &expected);
    }
}

#[test]
fn typed_optional_array_element_coalesce_should_check_clean() {
    clean_row(
        "typed_optional_array_elem_coalesce_elem, unchanged",
        "fn main() {\n    let a: [i64?] = []\n    let b = a[0] ?? a[1]\n    let _ = b\n}\n",
    );
}
