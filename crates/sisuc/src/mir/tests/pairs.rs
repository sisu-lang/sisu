//! Pair removal: a copy that is only read within its block, and then released there, becomes a
//! borrow, and its release becomes `end`s. Each `_kept` test is a copy that must stay.

use super::*;

const REPEATS: &str = "fn repeats() -> i64 {\n    let xs = [\"a\", \"b\", \"a\"]\n    let mut n = 0\n    for i in 0..xs.len() {\n        for j in 0..i {\n            if xs[i] == xs[j] { n += 1 }\n        }\n    }\n    n\n}\n\
    fn main() {\n    print(repeats())\n}";

/// `compare`'s inner loop: both elements are borrowed, so the comparison retains nothing.
#[test]
fn elements_compared_in_a_loop_are_borrowed() {
    let f = function(&built(REPEATS), "repeats");
    assert_eq!(f.matches("= borrow xs#0[").count(), 2, "{f}");
    assert!(!f.contains("= copy xs#0["), "{f}");
    assert_eq!(f.matches("\n    end _").count(), 2, "{f}");
    // Only the array's release is left.
    assert_eq!(f.matches("release ").count(), 1, "{f}");
}

/// Review Focus 3: the index changes right after the copy; the borrow reads the element once.
#[test]
fn for_loop_element_should_be_borrowed() {
    let printed = built(
        "fn long_words(ws: [string]) -> i64 {\n    let mut n = 0\n    for w in ws { if w.len() > 4 { n += 1 } }\n    n\n}",
    );
    has(
        &printed,
        "long_words",
        &[
            "w#2 = borrow ws#0[_]",
            "_ = borrow w#2",
            "end _\n    end w#2",
        ],
    );
    let f = function(&printed, "long_words");
    assert!(!f.contains("w#2 = copy"), "{f}");
    assert_eq!(f.matches("\n    end ").count(), 3, "{f}");
    // The loop reads the borrowed `ws` in place, so no release is left.
    assert_eq!(f.matches("release ").count(), 0, "{f}");
}

/// The spec's case: the root is moved, then assigned, while the copy is open.
#[test]
fn copy_of_a_reassigned_root_is_kept() {
    let printed = built(
        "fn name(k: i64) -> string { \"n{k}\" }\n\
         fn reassigned(k: i64) {\n    let mut x = name(k)\n    let t = x\n    print(x)\n    x = name(k + 1)\n    print(t)\n    print(x)\n}",
    );
    let f = function(&printed, "reassigned");
    assert!(f.contains("t#2 = copy x#1"), "{f}");
    assert!(!f.contains("borrow x#1"), "{f}");
}

/// `contains<string>` is quiet because the `==` of two strings calls no written method: the
/// element `s` is a borrow across it, and the element `t` stays a copy across the user's `has`.
#[test]
fn copy_should_become_a_borrow_across_a_quiet_prelude_call() {
    let printed = built(
        "fn has(xs: [string], t: string) -> bool { xs.len() > t.len() }\n\
         fn main() {\n    let names = [\"a {1}\", \"b\"]\n    let s = names[1]\n\
             let found = [\"b\"].contains(s)\n    print(found)\n    print(s)\n\
             let t = names[0]\n    let other = has(names, t)\n    print(other)\n    print(t)\n\
             print(names.len())\n}",
    );
    has(
        &printed,
        "main",
        &[
            "s#1 = borrow names#0[1]",
            "call [string].contains(",
            "end s#1",
        ],
    );
    has(&printed, "main", &["t#3 = copy names#0[0]", "call has("]);
}

/// Review Focus 1: copy-on-write must still copy, so the copy that is written stays.
#[test]
fn copy_of_an_array_that_is_written_is_kept() {
    let printed = built(
        "fn arr(xs: [i64]) -> i64 {\n    let mut ys = xs\n    ys[0] = 5\n    ys[0] + xs[0]\n}",
    );
    let f = function(&printed, "arr");
    assert!(f.contains("ys#1 = copy xs#0"), "{f}");
    assert!(f.contains("make_unique ys#1"), "{f}");
}

/// Review Focus 5: a copy that a call consumes is not a pair, and neither is the result.
#[test]
fn copy_moved_into_a_call_is_kept() {
    let printed = built(
        "fn keep(s: string) -> string {\n    print(s)\n    s\n}\n\
         fn moved(s: string) {\n    let t = s\n    let u = keep(t)\n    print(u)\n    print(s)\n}",
    );
    let f = function(&printed, "moved");
    assert!(f.contains("t#1 = copy s#0"), "{f}");
}

/// ir-2: a row read through a nested index is borrowed, both for its length and for each
/// element, so the loop retains nothing.
#[test]
fn row_of_a_nested_index_is_borrowed() {
    let f = function(
        &built(
            "fn total_index(g: [[i64]]) -> i64 {\n    let mut s = 0\n    for i in 0..g.len() {\n        for j in 0..g[i].len() {\n            s += g[i][j]\n        }\n    }\n    s\n}",
        ),
        "total_index",
    );
    assert_eq!(f.matches("= borrow g#0[").count(), 2, "{f}");
    assert!(!f.contains("= copy g#0["), "{f}");
    // The grid is a borrowed parameter, so nothing is released.
    assert!(f.contains("g#0: borrow [[i64]]"), "{f}");
    assert!(!f.contains("release "), "{f}");
}

/// A program with no written method keeps pair removal, and prints no `[calls]`.
#[test]
fn equal_without_a_written_eq_should_not_be_flagged() {
    let printed = built("fn main() {\n    let same = [1] == [1]\n    print(same)\n}");
    let f = function(&printed, "main");
    assert!(f.contains("=="), "{f}");
    assert!(!f.contains("[calls]"), "{f}");
}

/// GIVEN a copy of `xs` that a slice takes, and a release of the slice
/// WHEN pair removal reads the block
/// THEN the copy becomes a borrow and the slice reads it in place: the slice holds no count, so
/// it ends and has no release
#[test]
fn a_copy_moved_into_a_slice_should_become_a_borrow() {
    let printed = built(
        "fn f(xs: [i64]) -> i64 {\n    let t = xs[1..]\n    t.len() + xs.len()\n}\nfn main() {\n    print(f([1, 2, 3]))\n}",
    );
    has(
        &printed,
        "f",
        &["= borrow xs#0", "t#1 = slice _[1..]", "end t#1"],
    );
    let f = function(&printed, "f");
    assert!(!f.contains("= copy xs#0"), "{f}");
    assert!(!f.contains("release t#1"), "{f}");
}

/// The issue's program: each slice of the borrowed `xs` took a copy and a release.
#[test]
fn slice_of_a_borrowed_array_should_keep_no_copy_and_no_release() {
    let printed = built(
        "fn q(xs: [string]) -> i64 { xs[1..].len() + xs[..1].len() }\nfn main() {\n    print(q([\"a\", \"b\"]))\n}",
    );
    let f = function(&printed, "q");
    assert_eq!(f.matches("= borrow xs#0").count(), 2, "{f}");
    assert_eq!(f.matches("slice _[1..]").count(), 1, "{f}");
    assert_eq!(f.matches("slice _[..1]").count(), 1, "{f}");
    assert_eq!(f.matches("\n    end ").count(), 4, "{f}");
    assert!(!f.contains("= copy xs#0"), "{f}");
    assert!(!f.contains("release "), "{f}");
}

/// Each bound form, with a bound that a lost bound or a lost `inclusive` would change.
#[test]
fn each_bound_form_of_a_slice_should_become_a_borrow() {
    let printed = built(
        "fn q(xs: [string], a: i64, b: i64) -> i64 {\n    xs[a..b].len() + xs[a..=b].len() + xs[..b].len() + xs[a..].len()\n}\nfn main() {\n    print(q([\"a\", \"b\", \"c\", \"d\"], 1, 2))\n}",
    );
    let f = function(&printed, "q");
    for slice in [
        "slice _[a#1..b#2]",
        "slice _[a#1..=b#2]",
        "slice _[..b#2]",
        "slice _[a#1..]",
    ] {
        assert_eq!(f.matches(slice).count(), 1, "{slice} in\n{f}");
    }
    assert_eq!(f.matches("= borrow xs#0").count(), 4, "{f}");
    assert!(!f.contains("= copy"), "{f}");
    assert!(!f.contains("release "), "{f}");
}

#[test]
fn slice_of_a_string_should_become_a_borrow() {
    let printed = built(
        "fn q(s: string) -> i64 { s[1..].len() + s[..1].len() }\nfn main() {\n    print(q(\"abc\"))\n}",
    );
    let f = function(&printed, "q");
    assert_eq!(f.matches("= borrow s#0").count(), 2, "{f}");
    assert_eq!(f.matches("slice _[1..]").count(), 1, "{f}");
    assert_eq!(f.matches("slice _[..1]").count(), 1, "{f}");
    assert!(!f.contains("= copy s#0"), "{f}");
    assert!(!f.contains("release "), "{f}");
}

/// The first slice moves into the second, so the chain has two slices and ends last first.
#[test]
fn slice_of_a_slice_should_become_a_chain_of_borrows() {
    let printed = built(
        "fn q(xs: [string]) -> i64 { xs[1..][..2].len() }\nfn main() {\n    print(q([\"a\", \"b\", \"c\", \"d\"]))\n}",
    );
    has(
        &printed,
        "q",
        &["= borrow xs#0", "slice _[1..]", "slice _[..2]"],
    );
    let f = function(&printed, "q");
    assert_eq!(f.matches("\n    end ").count(), 3, "{f}");
    assert!(!f.contains("= copy xs#0"), "{f}");
    assert!(!f.contains("release "), "{f}");
}

/// A place the slice reads through an element is borrowed too.
#[test]
fn slice_through_a_field_or_an_element_should_become_a_borrow() {
    let f = function(
        &built("fn q(rows: [[string]]) -> i64 { rows[0][1..].len() }"),
        "q",
    );
    assert!(f.contains("= borrow rows#0["), "{f}");
    assert!(f.contains("slice _[1..]"), "{f}");
    assert!(!f.contains("= copy rows#0["), "{f}");
    assert_eq!(f.matches("release ").count(), 0, "{f}");
}

/// `y` copies the slice `t`, so `y` keeps its own count and escapes. `t` and the borrow of `xs`
/// end before `xs` moves out at its last use.
#[test]
fn copy_of_a_slice_that_borrows_should_keep_its_own_count() {
    let printed = built(
        "fn copied(xs: [string]) -> [string] {\n    let t = xs[1..]\n    let y = t\n    print(t.len())\n    print(xs.len())\n    y\n}\nfn main() {\n    print(copied([\"a\", \"b\"]))\n}",
    );
    has(
        &printed,
        "copied",
        &[
            "= borrow xs#0",
            "t#1 = slice _[1..]",
            "y#2 = copy t#1",
            "end t#1",
            "end _",
            "_ = move xs#0",
            "return move _",
        ],
    );
    let f = function(&printed, "copied");
    assert!(!f.contains("= copy xs#0"), "{f}");
    assert!(f.contains("= move y#2"), "{f}");
}

/// Each program holds a slice of a copy that a borrow would make wrong, or that the pass cannot
/// borrow: the root changes while the slice lives, the slice is written, escapes or crosses a
/// block, or it is `safe`. The copy proves that each row opens a candidate, and the row must
/// keep it and the `slice move`.
#[test]
fn slice_should_stay_a_move_where_a_borrow_is_wrong() {
    let rows = [
        (
            "root assigned",
            "fn a() -> string {\n    let mut xs = [\"a\", \"b\".to_string() + \"c\"]\n    let t = xs[1..]\n    print(xs.len())\n    xs = [\"z\"]\n    print(xs.len())\n    t[0]\n}",
            "a",
        ),
        (
            "root pushed",
            "fn f() {\n    let mut xs = [\"a\", \"b\".to_string() + \"c\"]\n    let t = xs[1..]\n    xs.push(\"z\")\n    print(t.len())\n    print(t[0])\n}",
            "f",
        ),
        (
            "root element written",
            "fn f() {\n    let mut xs = [\"a\", \"b\".to_string() + \"c\"]\n    let t = xs[1..]\n    xs[1] = \"z\"\n    print(t[0])\n    print(xs[1])\n}",
            "f",
        ),
        (
            "mut argument",
            "fn g(mut a: [string]) { a = [\"z\"] }\nfn f() {\n    let mut xs = [\"a\", \"b\".to_string() + \"c\"]\n    let t = xs[1..]\n    g(mut xs)\n    print(t[0])\n}",
            "f",
        ),
        (
            "bound with a mut argument",
            "fn g(mut a: [string]) -> i64 {\n    a = [\"z\"]\n    0\n}\nfn f() {\n    let mut xs = [\"a\", \"b\".to_string() + \"c\"]\n    print(xs[g(mut xs)..].len())\n    print(xs.len())\n}",
            "f",
        ),
        (
            "slice written",
            "fn f() {\n    let xs = [\"a\", \"b\".to_string() + \"c\"]\n    let mut t = xs[1..]\n    t[0] = \"z\"\n    print(t[0])\n    print(xs[1])\n}",
            "f",
        ),
        (
            "slice pushed",
            "fn f() {\n    let xs = [\"a\", \"b\".to_string() + \"c\", \"d\"]\n    let mut t = xs[..1]\n    t.push(\"z\")\n    print(t[1])\n    print(xs[1])\n}",
            "f",
        ),
        (
            "reassigned slice",
            "fn b(xs: [string]) -> i64 {\n    let mut t = xs[1..]\n    t = t[1..]\n    print(xs.len())\n    t.len()\n}",
            "b",
        ),
        (
            "safe slice, one block",
            "fn safe_one_block(s: string) -> bool { s.get(1..) == None }",
            "safe_one_block",
        ),
        (
            "safe slice, root live",
            "fn safeslice(s: string) -> i64 {\n    let o = s.get(1..)\n    print(s.len())\n    (o ?? \"\").len()\n}",
            "safeslice",
        ),
        (
            "returned",
            "fn returned(xs: [string]) -> [string] {\n    let t = xs[1..]\n    print(xs.len())\n    t\n}",
            "returned",
        ),
        (
            "across blocks",
            "fn blocks(xs: [string], c: bool) -> i64 {\n    let t = xs[1..]\n    if c { print(t.len()) }\n    print(xs.len())\n    t.len()\n}",
            "blocks",
        ),
        (
            "for over a slice",
            "fn forloop(xs: [string]) -> i64 {\n    let mut n = 0\n    for x in xs[1..] { n += x.len() }\n    n + xs.len()\n}",
            "forloop",
        ),
    ];
    for (name, src, at) in rows {
        // A panic inside the certifier names no row, so the row is named first.
        eprintln!("row: {name}");
        let f = function(&built(src), at);
        let copy = f
            .find("= copy")
            .unwrap_or_else(|| panic!("{name}: no copy in\n{f}"));
        let moved = [f.find("slice move"), f.find("slice? move")]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or_else(|| panic!("{name}: no `slice move` in\n{f}"));
        assert!(copy < moved, "{name}: the copy should come first in\n{f}");
        assert!(
            !f.contains("slice _[") && !f.contains("slice? _["),
            "{name}: the slice should stay a move in\n{f}"
        );
    }
}

/// `t = copy xs[0]`, a read of `t`, and `release t` in one block of a function over `xs`, an
/// array of `ty`, with `t` of the type `ty`.
fn pair_candidate(ty: Type) -> Builder {
    let mut b = Builder::new("f");
    let xs = b.param("xs", Type::array(ty));
    let t = b.local("t", ty);
    b.block(
        vec![
            assign(t, Rvalue::Copy(first(xs))),
            Statement::Assign {
                dest: None,
                value: Rvalue::Print {
                    stream: Stream::Stdout,
                    operand: read(t),
                    calls: false,
                },
            },
            Statement::Release(t),
            Statement::Release(xs),
        ],
        ret(),
    );
    b
}

/// Runs the pass on the function of `b` and gives it back.
fn pair_removed(b: Builder) -> Function {
    let mut function = b.finish();
    crate::mir::pairs::remove_pairs(&mut function);
    function
}

/// Runs the pass on the function of `b`, and checks that it changed no statement.
fn assert_unchanged(b: Builder) {
    let mut function = b.finish();
    let before = format!("{:?}", function.blocks);
    crate::mir::pairs::remove_pairs(&mut function);
    assert_eq!(
        format!("{:?}", function.blocks),
        before,
        "no statement should change"
    );
    assert!(function.owners.is_empty(), "no copy should become a borrow");
}

/// `local[0]`.
fn first(local: LocalId) -> Place {
    Place {
        projections: vec![Projection::Index {
            index: Operand::Const(Const::Int(0, Type::I64)),
            span: Span::new(0, 0),
        }],
        ..whole(local)
    }
}

/// GIVEN a copy `t = copy xs[0]` that is read and then released, once with a counted `t` and once
/// with an uncounted one
/// WHEN the pairs are removed
/// THEN only the counted copy becomes a borrow: an uncounted copy holds no reference to pair
#[test]
fn remove_pairs_should_keep_a_copy_into_an_uncounted_local() {
    let counted = pair_removed(pair_candidate(Type::STRING));
    let stmts = &counted.blocks[0].stmts;
    assert!(
        matches!(
            stmts[0],
            Statement::Assign {
                value: Rvalue::Borrow(_),
                ..
            }
        ),
        "a counted copy should become a borrow: {stmts:?}"
    );
    assert!(
        stmts.iter().any(|stmt| matches!(stmt, Statement::End(_))),
        "the release of a counted copy should become an end: {stmts:?}"
    );
    assert_unchanged(pair_candidate(Type::I64));
}

/// GIVEN a copy into `t`, and a second copy into `t` before the release of `t`
/// WHEN the pairs are removed
/// THEN no copy becomes a borrow: an open member that is assigned again keeps its copy and its
/// release. No lowering assigns a local twice in a pair, so the mir is by hand
#[test]
fn remove_pairs_should_keep_two_copies_into_one_local() {
    let mut b = Builder::new("f");
    let xs = b.param("xs", Type::array(Type::STRING));
    let ys = b.param("ys", Type::array(Type::STRING));
    let t = b.local("t", Type::STRING);
    b.block(
        vec![
            assign(t, Rvalue::Copy(first(xs))),
            assign(t, Rvalue::Copy(first(ys))),
            Statement::Release(t),
            Statement::Release(xs),
            Statement::Release(ys),
        ],
        ret(),
    );
    assert_unchanged(b);
}

/// GIVEN a copy `t = copy xs[0]`, then `u = slice move m[t..]` that consumes `t` as a bound
/// WHEN the pairs are removed
/// THEN nothing changes: a step that consumes another member than the one it moves invalidates
/// the candidate. No lowering gives a slice a counted bound
#[test]
fn remove_pairs_should_keep_a_copy_that_a_slice_bound_consumes() {
    let mut b = Builder::new("f");
    let xs = b.param("xs", Type::array(Type::STRING));
    let m = b.local("m", Type::array(Type::STRING));
    let t = b.local("t", Type::STRING);
    let u = b.local("u", Type::array(Type::STRING));
    b.block(
        vec![
            fresh(m),
            assign(t, Rvalue::Copy(first(xs))),
            assign(
                u,
                Rvalue::Slice {
                    base: Operand::Move(m),
                    start: Some(Operand::Move(t)),
                    end: None,
                    inclusive: false,
                    safe: false,
                    span: Span::new(0, 0),
                },
            ),
            Statement::Release(t),
            Statement::Release(u),
            Statement::Release(xs),
        ],
        ret(),
    );
    assert_unchanged(b);
}

/// GIVEN `f(mut s.xs, s)` and `f(mut s.xs, s.xs)` where the second argument reads the root or
/// its field beside a take of `s.xs`
/// WHEN the mir is built
/// THEN the copy of `s` and the copy of `s.xs` stay copies across the take
#[test]
fn copy_should_stay_a_copy_across_a_take_of_its_root() {
    let printed = built(
        "struct S { xs: [i64] }\n\
         fn read_whole(mut xs: [i64], whole: S) {\n    xs.push(2)\n    print(whole.xs)\n}\n\
         fn read_field(mut xs: [i64], old: [i64]) {\n    xs.push(3)\n    print(old)\n}\n\
         fn whole_beside() {\n    let mut s = S(xs: [1])\n    read_whole(mut s.xs, s)\n    print(s.xs)\n}\n\
         fn field_beside() {\n    let mut s = S(xs: [1])\n    read_field(mut s.xs, s.xs)\n    print(s.xs)\n}",
    );
    let whole_fn = function(&printed, "whole_beside");
    assert!(whole_fn.contains("= copy s#0\n"), "{whole_fn}");
    assert!(!whole_fn.contains("= borrow s#0"), "{whole_fn}");
    let field_fn = function(&printed, "field_beside");
    assert!(field_fn.contains("= copy s#0.xs\n"), "{field_fn}");
    assert!(!field_fn.contains("= borrow s#0"), "{field_fn}");
}

#[test]
fn copy_should_stay_a_copy_across_a_chain_write_to_its_optional() {
    let printed = built(
        "struct Item { name: string }\n\
         fn main() {\n\
             let mut o: Item? = Item(name: \"a{1}\")\n\
             let saved = o\n\
             o?.name = \"y\"\n\
             print(saved?.name ?? \"\")\n\
         }",
    );
    let main_fn = function(&printed, "main");
    assert!(!main_fn.contains("= borrow o#0"), "{main_fn}");
    assert!(main_fn.contains("= copy o#0\n"), "{main_fn}");
}
