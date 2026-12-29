//! The reuse pass: a construction builds a box into a token that every path into it holds.

use std::fmt::Write as _;

use super::*;
use crate::mir::reuse::{MAX_OPEN, available};

const MATCH_REUSE: &str = include_str!("../../../tests/run/match_reuse.sisu");

/// Function `name` of `printed` as printed, its temporaries' numbers kept.
fn raw<'a>(printed: &'a str, name: &str) -> &'a str {
    let start = printed
        .find(&format!("fn {name}("))
        .unwrap_or_else(|| panic!("no function {name} in {printed}"));
    let rest = &printed[start..];
    &rest[..rest.find("\n}").map_or(rest.len(), |at| at + 2)]
}

/// The tokens of `f`'s first `take_apart` with tokens, outermost first.
fn tokens(f: &str) -> Vec<&str> {
    let line = f
        .lines()
        .find(|line| line.contains(" = token "))
        .unwrap_or_else(|| panic!("no token in\n{f}"));
    line.split([':', ','])
        .filter(|part| part.contains(" = token "))
        .map(|part| part.trim().split(' ').next().unwrap_or(""))
        .collect()
}

#[test]
fn construction_takes_the_tokens() {
    let printed = built(include_str!("../../../tests/run/enum_alloc_rewrite.sisu"));
    has(
        &printed,
        "swap",
        &["variant Expr.Add(move r#2, move l#1) into [_, _]"],
    );
    let f = function(&printed, "swap");
    assert!(!f.contains("free"), "{f}");
}

#[test]
fn construction_in_a_loop_should_take_no_token() {
    // GIVEN `grow` in `match_reuse.sisu`, whose `Add` constructions stay out of token reuse.
    // WHEN `mir::build` runs on it.
    let printed = built(MATCH_REUSE);
    let f = function(&printed, "grow");
    // THEN neither `Add` takes a token, and both tokens are freed right after `take_apart`.
    assert!(!f.contains(" into ["), "{f}");
    has(
        &printed,
        "grow",
        &[
            "take_apart _: _ = token (_ as 2).0, _ = token (_ as 2).1, l#2 = (_ as 2).0, r#3 = (_ as 2).1\n    free _\n    free _",
            "= variant Expr.Add(move acc#4, move _)",
            "_ = variant Expr.Add(move acc#4, move r#3)\n    goto",
        ],
    );
    assert_eq!(f.matches("free _").count(), 2, "{f}");
}

/// The `Add(a, b)` path builds two `Add`s into the inner and outer tokens, the `other` arm one
/// into the outer tokens, so every `free` is gone.
#[test]
fn inner_match_takes_outer_tokens() {
    let printed = built(MATCH_REUSE);
    has(
        &printed,
        "rotate",
        &[
            "variant Expr.Add(move b#4, move c#2) into [_, _]",
            "variant Expr.Add(move a#3, move _) into [_, _]",
            "variant Expr.Add(move other#5, move c#2) into [_, _]",
        ],
    );
    let f = function(&printed, "rotate");
    assert_eq!(f.matches(" into [").count(), 3, "{f}");
    assert!(!f.contains("free"), "{f}");
}

/// A `Tree` box is larger than an `Expr` box, so a `Tree.Node` takes neither `Expr` token.
#[test]
fn token_of_another_enum_is_not_taken() {
    let printed = built(MATCH_REUSE);
    let f = function(&printed, "convert");
    assert!(!f.contains(" into ["), "{f}");
    assert_eq!(f.matches("free _").count(), 2, "{f}");
}

#[test]
fn join_should_offer_only_tokens_both_paths_hold() {
    // GIVEN `wrap` in `match_reuse.sisu`, where `Neg` takes the first token on one branch.
    // WHEN `mir::build` runs on it.
    let printed = built(MATCH_REUSE);
    let f = raw(&printed, "wrap");
    let [first, second] = tokens(f)[..] else {
        panic!("two tokens in\n{f}")
    };
    // THEN the first token frees at entry of the other branch, and `Add` takes the second token.
    for part in [
        format!("variant Expr.Neg(move l#2) into [{first}]"),
        format!("bb4:\n    free {first}\n    x#4 = move l#2"),
        format!("variant Expr.Add(move x#4, move r#3) into [{second}, -]\n    goto"),
    ] {
        assert!(f.contains(&part), "`{part}` in\n{f}");
    }
    assert_eq!(f.matches("free").count(), 1, "{f}");
}

#[test]
fn token_from_returning_sibling_match_should_be_reused_after_join() {
    // GIVEN a match on an owned enum where one arm returns and the other leaves a token unused.
    let src = "enum Expr {\n    Num(i64)\n    Neg(Expr)\n}\n\
         fn after(e: Expr) -> Expr {\n    let x = match e {\n        Neg(x) => x\n        \
         other => return other\n    }\n    Expr.Neg(x)\n}\n";
    // WHEN `mir::build` runs on it.
    let program = checked(src);
    let mir = build(&program);
    let printed = print(&mir, &program);
    let f = function(&printed, "after");
    // THEN the construction after the join reuses the token and certification passes.
    assert!(f.contains("variant Expr.Neg(move x#4) into [_]"), "{f}");
    assert!(!f.contains("free"), "{f}");
    for func in &mir.functions {
        assert_eq!(crate::mir::certify::certify(func), Ok(()));
    }
}

#[test]
fn inline_field_should_take_no_token() {
    // GIVEN `Wrap.W` holding its `Expr` inline outside `Expr`'s cycle.
    let src = "enum Expr {\n    Num(i64)\n    Neg(Expr)\n}\nenum Wrap {\n    W(Expr)\n}\n\
         fn wrap(e: Expr) -> Wrap {\n    match e {\n        Neg(x) => Wrap.W(x)\n        \
         other => Wrap.W(other)\n    }\n}\n";
    // WHEN `mir::build` runs on it.
    let printed = built(src);
    // THEN `Wrap.W` takes no token and the token frees right after `take_apart`.
    has(
        &printed,
        "wrap",
        &[
            "take_apart _: _ = token (_ as 1).0, x#1 = (_ as 1).0\n    free _\n    _ = variant Wrap.W(move x#1)",
        ],
    );
    assert!(!function(&printed, "wrap").contains(" into ["), "{printed}");
}

/// `Expr` holds itself through the generic `Two<Expr>`, whose box is on `Expr.Pair`'s field:
/// taking a `Pair(Both(a, b))` apart gives one token, from that box, which the new `Pair`
/// takes. `Both`'s fields are inline, so they move out as bindings and give none.
#[test]
fn generic_instantiation_box_should_give_a_token() {
    let printed = built(
        "enum Two<T> {\n    Both(T, T)\n}\nenum Expr {\n    Lit(i64)\n    Pair(Two<Expr>)\n}\n\
         fn swap(e: Expr) -> Expr {\n    match e {\n        Expr.Pair(Two.Both(a, b)) => \
         Expr.Pair(Two.Both(b, a))\n        other => other\n    }\n}\n",
    );
    let f = raw(&printed, "swap");
    assert_eq!(tokens(f).len(), 1, "{f}");
    has(&printed, "swap", &["variant Expr.Pair(move _) into [_]"]);
    assert!(!function(&printed, "swap").contains("free"), "{printed}");
}

/// Each of 40 nested `match`es takes two boxes apart, 80 tokens in all, yet no block is
/// offered more than `MAX_OPEN`, and the innermost blocks reach it.
#[test]
fn open_tokens_should_stay_bounded() {
    const DEPTH: usize = 40;
    let mut src = String::from(
        "enum Expr {\n    Num(i64)\n    Add(Expr, Expr)\n}\nfn f(e: Expr) -> Expr {\n",
    );
    let mut scrutinee = "e".to_owned();
    for level in 0..DEPTH {
        write!(src, "match {scrutinee} {{\nAdd(l{level}, r{level}) => ")
            .expect("writing to a `String` should not fail");
        scrutinee = format!("l{level}");
    }
    src.push_str(&scrutinee);
    for _ in 0..DEPTH {
        src.push_str("\nother => other\n}");
    }
    src.push_str("\n}");
    // The front end recurses once per nested `match`, so it runs on a stack of the compiler's
    // own size. Lower `e` as owned and check `available` before `drops::place` frees unused
    // tokens.
    let most = crate::on_compiler_stack(|| {
        let program = checked(&src);
        let modes: Vec<Vec<bool>> = program
            .functions
            .iter()
            .map(|f| vec![false; f.params.len()])
            .collect();
        let lowered = lower(&program, &modes);
        let f = lowered
            .functions
            .iter()
            .find(|f| f.name == "f")
            .expect("the program should hold `f`");
        available(f, &program).iter().map(Vec::len).max()
    });
    assert_eq!(most, Some(MAX_OPEN));
}

#[test]
fn token_used_on_one_branch_should_free_on_the_other() {
    // GIVEN `flip` in `match_take_apart.sisu`, which reuses both tokens on one branch and returns
    // early on the other.
    // WHEN `mir::build` runs on it.
    let printed = built(include_str!("../../../tests/run/match_take_apart.sisu"));
    // THEN both tokens free and both bindings release before the early-return `variant`.
    has(
        &printed,
        "flip",
        &[
            "free _\n    free _\n    release r#3\n    release l#2\n    _ = variant Expr.Num(0)\n    return move _",
            "variant Expr.Add(move r#3, move l#2) into [_, _]\n    goto",
        ],
    );
    assert_eq!(function(&printed, "flip").matches("free").count(), 2);
}

#[test]
fn literal_none_and_optional_sibling_should_yield_to_non_optional_boxed_field() {
    // GIVEN an enum with two optional boxed fields, one with an optional and non-optional pair,
    // and one with a single optional boxed field.
    // WHEN `mir::build` runs on `lit_none`, `dyn_opt`, and `only_none`.
    let program = checked(
        "enum OptPair {\n    Leaf\n    Pair(OptPair?, OptPair?)\n}\n\
         enum T {\n    Leaf\n    Node(T?, T)\n}\n\
         enum O {\n    Leaf\n    One(O?)\n}\n\
         fn lit_none(p: OptPair) -> OptPair {\n    match p {\n        Pair(_, Some(child)) => OptPair.Pair(None, Some(child))\n        _ => OptPair.Leaf\n    }\n}\n\
         fn dyn_opt(t: T, opt: T?) -> T {\n    match t {\n        Node(_, r) => T.Node(opt, r)\n        Leaf => T.Leaf\n    }\n}\n\
         fn only_none(o: O) -> O {\n    match o {\n        One(Some(_)) => O.One(None)\n        _ => O.Leaf\n    }\n}\n",
    );
    let mir = build(&program);
    let printed = print(&mir, &program);
    // THEN literal `None` skips pass 2, dynamic `opt` yields to non-optional `r`, and `only_none`
    // stays borrowed because literal `None` does not seed reuse.
    for name in ["lit_none", "dyn_opt"] {
        let f = raw(&printed, name);
        let [tok] = tokens(f)[..] else {
            panic!("one token in\n{f}");
        };
        assert!(f.contains(&format!("into [-, {tok}]")), "{f}");
    }
    assert!(
        raw(&printed, "only_none").starts_with("fn only_none(o#0: borrow O)"),
        "{printed}"
    );
    for func in &mir.functions {
        assert_eq!(crate::mir::certify::certify(func), Ok(()));
    }
}

#[test]
fn enum_held_boxed_struct_should_seed_owned_and_reuse_struct_box() {
    // GIVEN a mutually recursive struct `S` held boxed in `E.A.s`.
    // `seed_struct` reads `s.k.len()` without consuming `e` or `s`.
    let src = "struct S {\n    e: E\n    k: [string]\n}\n\
        enum E {\n    A(s: S, t: string)\n    B\n}\n\
        fn rebuild(e: E) -> E {\n    match e {\n        E.A(s, t) => E.A(s: s, t: t)\n        E.B => E.B\n    }\n}\n\
        fn seed_struct(e: E) -> E {\n    match e {\n        E.A(s, _) => E.A(s: S(e: E.B, k: []), t: if s.k.len() == 0 { \"a\" } else { \"b\" })\n        E.B => E.B\n    }\n}\n";
    // WHEN `mir::build` runs on `rebuild` and `seed_struct`.
    let program = checked(src);
    let mir = build(&program);
    let printed = print(&mir, &program);
    // THEN both seed `e` owned, emit an `S` token with no copy of `s`, and reuse it in `E.A`.
    for name in ["rebuild", "seed_struct"] {
        let f = raw(&printed, name);
        assert!(f.starts_with(&format!("fn {name}(e#0: E)")), "{f}");
        let [tok] = tokens(f)[..] else {
            panic!("one token in\n{f}");
        };
        assert!(!f.contains(" = copy s#"), "copy of `s` in\n{f}");
        assert!(f.contains(&format!("into [{tok}, -]")), "{f}");
        assert!(!f.contains("free "), "{f}");
    }
    for func in &mir.functions {
        assert_eq!(crate::mir::certify::certify(func), Ok(()));
    }
}

#[test]
fn struct_construction_should_reuse_boxed_field_tokens_and_seed_owned() {
    // GIVEN mutually recursive `Expr` and `Pair` with boxed fields.
    // `to_pair` extracts only uncounted `n: i64` and never consumes `e`.
    let src = "enum Expr {\n    Lit(i64)\n    Wrap(Pair)\n    Neg(Expr)\n}\n\
        struct Pair {\n    head: Expr\n    tail: Expr?\n}\n\
        fn to_pair(e: Expr) -> Pair {\n    match e {\n        Expr.Neg(Expr.Lit(n)) => Pair(head: Expr.Lit(n), tail: None)\n        _ => Pair(head: Expr.Lit(0), tail: None)\n    }\n}\n";
    // WHEN `mir::build` runs on `to_pair`.
    let program = checked(src);
    let mir = build(&program);
    let printed = print(&mir, &program);
    let f = raw(&printed, "to_pair");
    // THEN `e` is seeded owned, `struct Pair(...)` consumes the `Expr` token, and `certify`
    // passes.
    assert!(f.starts_with("fn to_pair(e#0: Expr)"), "{f}");
    let [tok] = tokens(f)[..] else {
        panic!("one token in\n{f}");
    };
    assert!(
        f.contains(&format!(", None) into [{tok}, -]")) && f.contains("struct Pair("),
        "{f}"
    );
    for func in &mir.functions {
        assert_eq!(crate::mir::certify::certify(func), Ok(()));
    }
}
