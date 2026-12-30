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
