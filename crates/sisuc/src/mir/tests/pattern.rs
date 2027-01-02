use std::fmt::Write;

use super::*;
use crate::mir::lower::PROBED;

/// The function `name` of `program`.
fn func<'p>(program: &'p Program, name: &str) -> &'p Function {
    program
        .functions
        .iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("no function {name}"))
}

/// The local of `f` named `name`.
fn named(f: &Function, name: &str) -> LocalId {
    let at = f
        .locals
        .iter()
        .position(|local| local.name.as_deref() == Some(name))
        .unwrap_or_else(|| panic!("no local {name} in fn {}", f.name));
    LocalId(at)
}

/// The locals of `f` named `name`, in order.
fn all_named(f: &Function, name: &str) -> Vec<LocalId> {
    (0..f.locals.len())
        .filter(|&i| f.locals[i].name.as_deref() == Some(name))
        .map(LocalId)
        .collect()
}

/// The blocks of `f` whose terminator `pick` accepts.
fn blocks_where(f: &Function, pick: impl Fn(&Terminator) -> bool) -> Vec<BlockId> {
    (0..f.blocks.len())
        .filter(|&i| pick(&f.blocks[i].term))
        .map(BlockId)
        .collect()
}

/// The `else` block of the one `branch` on `cond`.
fn else_of_branch_on(f: &Function, cond: LocalId) -> BlockId {
    let found: Vec<_> = f
        .blocks
        .iter()
        .filter_map(|block| {
            if let Terminator::Branch {
                cond: Operand::Read(place),
                else_,
                ..
            } = &block.term
                && place.local == cond
            {
                Some(*else_)
            } else {
                None
            }
        })
        .collect();
    let [else_] = found[..] else {
        panic!("one branch on {cond:?} in fn {}, not {found:?}", f.name)
    };
    else_
}

/// The `switch` on `tried` that ends `block`, if one does: its arms, each with the value of
/// `tried` it takes, and its otherwise.
fn switch_on(
    f: &Function,
    block: BlockId,
    tried: LocalId,
) -> Option<(Vec<(i64, BlockId)>, BlockId)> {
    if let Terminator::SwitchValue {
        operand: Operand::Read(place),
        arms,
        otherwise: Some(otherwise),
    } = &f.blocks[block.0].term
        && place.local == tried
    {
        let arms = arms
            .iter()
            .map(|(key, to)| {
                let Const::Int(key, _) = key else {
                    panic!("a switch on `tried` should take integers, not {key:?}")
                };
                (*key, *to)
            })
            .collect();
        Some((arms, *otherwise))
    } else {
        None
    }
}

/// The dispatch block of the choice point `tried`: where its `tried = 0` jumps.
fn dispatch_of(f: &Function, tried: LocalId) -> BlockId {
    let starts: Vec<_> = f
        .blocks
        .iter()
        .filter_map(|block| {
            if let (
                Some(Statement::Assign {
                    dest: Some(dest),
                    value: Rvalue::Use(Operand::Const(Const::Int(0, _))),
                }),
                Terminator::Goto(to),
            ) = (block.stmts.last(), &block.term)
                && *dest == tried
            {
                Some(*to)
            } else {
                None
            }
        })
        .collect();
    let [dispatch] = starts[..] else {
        panic!("one `tried = 0` for {tried:?}, not {starts:?}")
    };
    dispatch
}

/// `if let` moves the optional into a temporary, and the `Some` edge moves the payload out of
/// it: no copy and no release of that temporary on either edge. An uncounted payload is read,
/// and its binding has nothing to release.
#[test]
fn ifsome_moves_the_payload() {
    let printed = lowered(
        "fn unwrap(p: string?) -> string {\n    let r = p\n    if let q = r { q } else { return \"none\" }\n}\n\
         fn count(m: i64?) -> i64 { if let q = m { q } else { 0 } }",
    );
    has(
        &printed,
        "count",
        &["if_present _ bb1 bb2", "q#1 = unwrap _"],
    );
    assert!(!function(&printed, "count").contains("release"));
    has(
        &printed,
        "unwrap",
        &[
            "_ = use r#1",
            "if_present _ bb1 bb2",
            "bb1:",
            "q#2 = unwrap move _",
        ],
    );
    let f = function(&printed, "unwrap");
    for absent in ["copy _", "release _", "release? _"] {
        assert!(!f.contains(absent), "`{absent}` in\n{f}");
    }
}

/// Three arms test in arm order, not tag order: each failure goes to the next arm's test, and
/// the last arm's failure is `unreachable`.
#[test]
fn arms_test_in_order() {
    let src = "enum E {\n    A(i64)\n    B(i64)\n    C(i64)\n}\n\
               fn f(e: E) -> i64 {\n    match e {\n        C(x) => x\n        A(y) => y\n        B(z) => z\n    }\n}";
    has(
        &lowered(src),
        "f",
        &[
            "switch tag _ [2: bb",
            "] otherwise bb",
            "switch tag _ [0: bb",
            "switch tag _ [1: bb",
        ],
    );
    let program = lowered_program(src);
    let f = func(&program, "f");
    let mut block = BlockId(0);
    for tag in [2, 0, 1] {
        let Terminator::SwitchTag {
            arms, otherwise, ..
        } = &f.blocks[block.0].term
        else {
            panic!("bb{} should test a tag", block.0)
        };
        assert_eq!(arms.iter().map(|(t, _)| *t).collect::<Vec<_>>(), [tag]);
        block = otherwise.expect("a tag test should have a failure edge");
    }
    assert!(matches!(f.blocks[block.0].term, Terminator::Unreachable));
}

/// A range tests both bounds and joins them with `and`; a `bool` pattern is a `branch`.
#[test]
fn range_and_bool_patterns() {
    let printed = lowered(
        "fn r(n: i64) -> i64 {\n    match n {\n        1..=5 => 1\n        _ => 0\n    }\n}\n\
         fn b(c: bool) -> i64 {\n    match c {\n        true => 1\n        false => 0\n    }\n}",
    );
    has(
        &printed,
        "r",
        &["_ = _ >= 1", "_ = _ <= 5", "_ = _ && _", "branch _ bb"],
    );
    has(&printed, "b", &["branch _ bb"]);
    assert!(!function(&printed, "b").contains("switch"));
}

/// A literal tests with a `switch` on the value, an `i64`, a `u8` or a string; a `char` range
/// compares with code points.
#[test]
fn literals_switch_on_the_value() {
    let printed = lowered(
        "fn f(n: i64, b: u8, ss: [string], c: char) -> i64 {\n\
             let x = match n {\n        3 => 1\n        _ => 0\n    }\n\
             let y = match b {\n        7 => 1\n        _ => 0\n    }\n\
             let z = match ss[0] {\n        \"hi\" => 1\n        _ => 0\n    }\n\
             let w = match c {\n        'a'..='z' => 1\n        _ => 0\n    }\n\
             x + y + z + w\n}",
    );
    has(
        &printed,
        "f",
        &[
            "switch _ [3: bb",
            "switch _ [7u8: bb",
            "switch _ [\"hi\": bb",
            "_ = _ >= 'a'",
            "_ = _ <= 'z'",
        ],
    );
}

#[test]
fn bindings_should_borrow_then_commit_takes_apart() {
    // GIVEN an owned `match` whose `Full` arm takes the scrutinee apart and whose `Empty` arm
    // leaves it unused.
    let src = "enum Box {\n    Full(string)\n    Empty\n}\n\
         fn f(bs: [Box], c: bool) -> string {\n    match bs[0] {\n        Full(x) => {\n            if c {\n                return x\n            }\n            x\n        }\n        Empty => \"\"\n    }\n}";
    // WHEN `mir::build` runs on `src`.
    let printed = built(src);
    // THEN `Full` borrows then takes apart, and only `Empty` releases the scrutinee.
    has(
        &printed,
        "f",
        &[
            "x#2 = borrow (_ as 0).0",
            "end x#2\n    take_apart _: x#2 = (_ as 0).0\n    branch c#1",
        ],
    );
    assert_eq!(function(&printed, "f").matches("release _").count(), 1);
    let program = lowered_program(src);
    let f = func(&program, "f");
    let Terminator::SwitchTag { place, .. } = &f.blocks[0].term else {
        panic!("bb0 should test the tag")
    };
    assert_eq!(
        f.owners[&named(f, "x")],
        place.local,
        "x borrows from the scrutinee"
    );
}

/// Without an `|`, a guard's false edge goes where the tag test's failure does: the next arm's
/// test. With one, it goes to the retry block, a `switch` on `tried`, not to the dispatch.
#[test]
fn guard_false_goes_to_next_arm_or_retry() {
    let program = lowered_program(
        "enum E {\n    S(string)\n    T(string)\n    U\n}\n\
         fn g(e: E, c: bool) -> i64 {\n    match e {\n        S(x) if c => 1\n        _ => 0\n    }\n}\n\
         fn h(e: E, c: bool) -> i64 {\n    match e {\n        S(x) | T(x) if c => 1\n        _ => 0\n    }\n}",
    );
    let g = func(&program, "g");
    let Terminator::SwitchTag {
        otherwise: Some(next_arm),
        ..
    } = g.blocks[0].term
    else {
        panic!("g's bb0 should test the tag")
    };
    assert_eq!(else_of_branch_on(g, named(g, "c")), next_arm);
    let h = func(&program, "h");
    let tried = named(h, "tried");
    let retry = else_of_branch_on(h, named(h, "c"));
    assert!(switch_on(h, retry, tried).is_some(), "bb{}", retry.0);
    assert_ne!(retry, dispatch_of(h, tried));
}

#[test]
fn failure_edge_should_end_bindings_without_releasing_them() {
    // GIVEN matches whose guards fail or `break` out of a loop while bindings are open.
    // WHEN lowering runs on both functions.
    let program = lowered_program(
        "enum P {\n    Two(string, string)\n    Zero\n}\n\
         fn f(p: P, c: bool) -> i64 {\n    match p {\n        Two(x, y) if c => 1\n        _ => 0\n    }\n}\n\
         fn g(ps: [P], c: bool) -> i64 {\n    for p in ps {\n        match p {\n            Two(x, y) if (if c { break } else { true }) => print(x)\n            _ => print(0)\n        }\n    }\n    0\n}",
    );
    // THEN both the fail edge and the `break` edge emit `End` for each binding and no
    // `ScopeRelease` for either binding.
    let fails = func(&program, "f");
    let bindings = [named(fails, "x"), named(fails, "y")];
    let next_arm = &fails.blocks[else_of_branch_on(fails, named(fails, "c")).0].stmts;
    assert!(
        matches!(next_arm[..], [Statement::End(first), Statement::End(second), ..] if [first, second] == bindings),
        "{next_arm:?}"
    );
    let breaks = func(&program, "g");
    let bindings = [named(breaks, "x"), named(breaks, "y")];
    let inside = &breaks.loops[0];
    let exits: Vec<_> = blocks_where(breaks, |term| {
        matches!(term, Terminator::Goto(to) if !inside.blocks.contains(to) && *to != inside.header)
    })
    .into_iter()
    .filter(|block| {
        breaks.blocks[block.0]
            .stmts
            .iter()
            .any(|stmt| matches!(stmt, Statement::End(_)))
    })
    .collect();
    let [exit] = exits[..] else {
        panic!("one `break` from the guard, not {exits:?}")
    };
    let stmts = &breaks.blocks[exit.0].stmts;
    assert!(
        matches!(stmts.as_slice(), [Statement::End(first), Statement::End(second)] if [*first, *second] == bindings),
        "{stmts:?}"
    );
}

/// The payload field that the alternative starting at `start` binds: `start` tests the tag of a
/// `T` and its match edge borrows one field of it.
fn borrowed_field(f: &Function, start: BlockId) -> usize {
    let Terminator::SwitchTag { arms, .. } = &f.blocks[start.0].term else {
        panic!("bb{} should test a `T`'s tag", start.0)
    };
    let [(_, matched)] = arms[..] else {
        panic!("bb{} should test one tag, not {arms:?}", start.0)
    };
    let Some(Statement::Assign {
        value: Rvalue::Borrow(place),
        ..
    }) = f.blocks[matched.0].stmts.first()
    else {
        panic!("bb{} should start with a binding's borrow", matched.0)
    };
    let Some(Projection::Payload { field, .. }) = place.projections.last() else {
        panic!("{place:?} should end in a payload field")
    };
    *field
}

/// Nested `|` tries alternatives in left-to-right expansion order: each dispatch tries its
/// alternatives in order, the guard's failure resumes the last choice point, and once that one
/// runs out it resumes the first. Each choice point has one `tried` and one dispatch block, and
/// the guard is one block.
#[test]
fn order_of_nested_alternatives() {
    let src = "enum Pair {\n    T(string, string)\n}\n\
               enum Ds {\n    D(Pair, Pair)\n    N\n}\n\
               fn see(a: string, b: string) -> bool { a == b }\n\
               fn f(d: Ds) -> i64 {\n    match d {\n        D(T(x, _) | T(_, x), T(y, _) | T(_, y)) if see(x, y) => 1\n        _ => 0\n    }\n}";
    assert_eq!(function(&lowered(src), "f").matches("call see(").count(), 1);
    let program = lowered_program(src);
    let f = func(&program, "f");
    let tried = all_named(f, "tried");
    let [first, last] = tried[..] else {
        panic!("one `tried` per choice point, not {tried:?}")
    };
    let guard = blocks_where(f, |term| matches!(term, Terminator::Branch { .. }));
    let [guard] = guard[..] else {
        panic!("one guard block, not {guard:?}")
    };
    let Terminator::Branch { else_: retry, .. } = f.blocks[guard.0].term else {
        unreachable!("`blocks_where` picked a branch")
    };
    let (_, exhausted) =
        switch_on(f, retry, last).expect("the guard's failure resumes the last choice point");
    let (_, last_exhausted) =
        switch_on(f, dispatch_of(f, last), last).expect("a dispatch switches on its `tried`");
    assert_eq!(exhausted, last_exhausted);
    assert!(
        switch_on(f, last_exhausted, first).is_some(),
        "the last choice point, run out, resumes the first"
    );
    assert_ne!(last_exhausted, dispatch_of(f, first));
    for tried in [first, last] {
        let (starts, _) = switch_on(f, dispatch_of(f, tried), tried).expect("a dispatch switches");
        let mut fields: Vec<_> = starts
            .iter()
            .map(|&(key, start)| (key, borrowed_field(f, start)))
            .collect();
        fields.sort_unstable();
        // `tried = 0` starts at `T(x, _)`, which binds field 0, and `tried = 1` at `T(_, x)`.
        assert_eq!(fields, [(0, 0), (1, 1)]);
    }
}

/// Whether a read in a guard reads a binding is one probe, not a scan of the open guards'
/// bindings: a guard that reads each of `wide` bindings probes once per read.
#[test]
fn wide_guard_probes_once_per_read() {
    let wide = 64;
    let names: Vec<_> = (0..wide).map(|i| format!("a{i}")).collect();
    let reads: Vec<_> = names.iter().map(|name| format!("keep({name})")).collect();
    let src = format!(
        "enum W {{\n    V({})\n    N\n}}\nfn keep(s: string) -> bool {{ true }}\n\
         fn f() -> i64 {{\n    let w = W.N\n    match w {{\n        V({}) if {} => 1\n        _ => 0\n    }}\n}}",
        vec!["string"; wide].join(", "),
        names.join(", "),
        reads.join(" && "),
    );
    let program = checked(&src);
    PROBED.set(0);
    let mir = lowered_of(&program);
    // One probe for `use w#0`, and one per binding the guard reads.
    assert_eq!(PROBED.get(), 1 + wide);
    let f = func(&mir, "f");
    let marked = f
        .blocks
        .iter()
        .flat_map(|block| &block.stmts)
        .filter(|stmt| {
            matches!(stmt, Statement::Assign { value: Rvalue::Call { args, .. }, .. }
                if matches!(args[..], [Operand::Guarded(_)]))
        })
        .count();
    assert_eq!(marked, wide, "each guard read is marked");
}

/// `enum_match`'s `Expr` and `eval`.
const EVAL: &str = "enum Expr {\n    Num(i64)\n    Add(Expr, Expr)\n    Mul(Expr, Expr)\n}\n\
    fn eval(e: Expr) -> i64 {\n    match e {\n        Num(n) => n\n        Add(a, b) => eval(a) + eval(b)\n        Mul(a, b) => (eval(a) * eval(b)) % 1_000_003\n    }\n}";

/// How many `end`s of `local` `block` holds.
fn ends(f: &Function, block: BlockId, local: LocalId) -> usize {
    f.blocks[block.0]
        .stmts
        .iter()
        .filter(|stmt| matches!(stmt, Statement::End(ended) if *ended == local))
        .count()
}

/// The blocks of `f` that leave an arm inside its one loop by `return`, `break` or `continue`
/// and end one of `locals` on the way.
fn arm_exits(f: &Function, locals: &[LocalId]) -> Vec<BlockId> {
    let inside = &f.loops[0];
    blocks_where(f, |term| match term {
        Terminator::Return(_) => true,
        Terminator::Goto(to) => *to == inside.header || !inside.blocks.contains(to),
        _ => false,
    })
    .into_iter()
    .filter(|&block| inside.blocks.contains(&block))
    .filter(|&block| locals.iter().any(|&local| ends(f, block, local) > 0))
    .collect()
}

/// `eval`'s `match e` tests the parameter in place, and its arms pass their bindings in place.
#[test]
fn match_on_a_borrowed_parameter_counts_nothing() {
    let printed = built(EVAL);
    has(
        &printed,
        "eval",
        &[
            "fn eval(e#0: borrow Expr)",
            "switch tag e#0",
            "a#2 = borrow (e#0 as 1).0",
            "call eval(a#2)",
        ],
    );
    let f = function(&printed, "eval");
    for absent in ["copy", "release"] {
        assert!(!f.contains(absent), "`{absent}` in\n{f}");
    }
}

/// The spec's `pick`: returning the binding consumes the optional it borrows from.
#[test]
fn binding_returned_from_a_borrowed_if_let_makes_the_parameter_owned() {
    let printed = built("fn pick(p: [i64]?) -> [i64] { if let q = p { q } else { [] } }");
    has(&printed, "pick", &["fn pick(p#0: [i64]?)", "unwrap move"]);
}

/// Returning a binding makes `e` owned, and `first` is lowered again in the owned form: the
/// commit takes `e` apart and moves the binding out.
#[test]
fn binding_returned_from_a_borrowed_match_makes_the_parameter_owned() {
    let printed = built(&format!(
        "{EVAL}\nfn first(e: Expr) -> Expr {{\n    match e {{\n        Add(a, b) => a\n        Mul(a, b) => b\n        Num(n) => Expr.Num(n)\n    }}\n}}"
    ));
    has(
        &printed,
        "first",
        &[
            "fn first(e#0: Expr)",
            "take_apart _: _ = token (_ as 1).0, _ = token (_ as 1).1, a#1 = (_ as 1).0, b#2 = (_ as 1).1\n",
        ],
    );
}

/// An `if let` that only reads its binding leaves the parameter borrowed: nothing copies or
/// releases the parameter, the optional's borrow or the binding, and `print` reads `s` in place.
/// `??` assigns its result on two paths, a join, which consumes the parameter.
#[test]
fn optional_read_in_both_arms_stays_borrowed() {
    let printed = built(
        "fn show(p: string?) {\n    if let s = p {\n        print(s)\n    } else {\n        print(\"none\")\n    }\n}\n\
         fn show_default(p: string?) {\n    print(p ?? \"none\")\n}",
    );
    has(
        &printed,
        "show",
        &["fn show(p#0: borrow string?)", "call print(s#1)"],
    );
    let show = function(&printed, "show");
    for line in show
        .lines()
        .filter(|line| line.contains("copy") || line.contains("release"))
    {
        assert!(
            !line.contains("p#0") && !line.contains("s#1"),
            "`{line}` in\n{show}"
        );
    }
    // The printer spells every temporary `_`: find the optional's borrow in the mir itself.
    let f = built_function(
        "fn show(p: string?) {\n    if let s = p {\n        print(s)\n    } else {\n        print(\"none\")\n    }\n}",
        "show",
    );
    let stmts = || f.blocks.iter().flat_map(|block| &block.stmts);
    let optional = stmts()
        .find_map(|stmt| match stmt {
            Statement::Assign {
                dest: Some(dest),
                value: Rvalue::Borrow(place),
            } if place.local == LocalId(0) => Some(*dest),
            _ => None,
        })
        .expect("`p` should be borrowed into a temporary");
    // Only borrows from it and its `end` name the optional: no copy, move or release.
    let mention = format!("{optional:?}");
    for stmt in stmts().filter(|stmt| format!("{stmt:?}").contains(&mention)) {
        assert!(
            matches!(
                stmt,
                Statement::Assign {
                    value: Rvalue::Borrow(_),
                    ..
                } | Statement::End(_)
            ),
            "{stmt:?} in {f:?}"
        );
    }
    has(&printed, "show_default", &["fn show_default(p#0: string?)"]);
}

/// `let k = e` moves `e` while `a` borrows from it, under the assumed flag. `e` comes out owned,
/// and `split` is lowered again in the owned form, which the certifier accepts.
#[test]
fn re_lowering_keeps_a_consumed_root_sound() {
    let printed = built(&format!(
        "{EVAL}\nfn split(e: Expr) -> i64 {{\n    match e {{\n        Add(a, b) => {{\n            let k = e\n            eval(a) + eval(k)\n        }}\n        Mul(a, b) => 0\n        Num(n) => n\n    }}\n}}"
    ));
    has(&printed, "split", &["fn split(e#0: Expr)"]);
}

/// Review Focus 3: an element is no borrowed place, so `if let` copies it.
#[test]
fn if_let_on_an_element_should_copy() {
    let printed = built("fn f(ss: [string?]) -> i64 { if let s = ss[0] { s.len() } else { 0 } }");
    has(&printed, "f", &["copy ss#0[0]", "s#1 = unwrap move"]);
}

/// Review Focus 2: each `return`, `break` and `continue` out of a borrowed arm ends that arm's
/// bindings once, and the certifier accepts `f`.
#[test]
fn borrowed_arm_exits_end_its_bindings() {
    let src = format!(
        "{EVAL}\nfn f(e: Expr, c: bool) -> i64 {{\n    let mut k = 0\n    while k < 3 {{\n        k += 1\n        match e {{\n            Add(a, b) => {{\n                if c {{\n                    return eval(a)\n                }}\n                break\n            }}\n            Mul(a, b) => {{\n                continue\n            }}\n            Num(n) => {{\n                k += n\n            }}\n        }}\n    }}\n    k\n}}"
    );
    has(&built(&src), "f", &["fn f(e#0: borrow Expr"]);
    let f = built_function(&src, "f");
    let (a, b) = (all_named(&f, "a"), all_named(&f, "b"));
    let arms = [[a[0], b[0]], [a[1], b[1]]];
    let exits = arm_exits(&f, &[a[0], b[0], a[1], b[1]]);
    assert_eq!(
        exits.len(),
        3,
        "a return, a break and a continue: {exits:?}"
    );
    for block in exits {
        let arm = arms
            .iter()
            .find(|arm| ends(&f, block, arm[0]) > 0)
            .unwrap_or_else(|| panic!("bb{} should end an arm's first binding", block.0));
        for &binding in arm {
            assert_eq!(ends(&f, block, binding), 1, "bb{}: {f:?}", block.0);
        }
    }
}

/// Review Focus 2: each `return` and `break` out of a borrowed `if let`'s `Some` arm ends the
/// binding and the optional once; an exit from the `None` arm ends the optional at most once.
#[test]
fn borrowed_if_let_exits_should_end_its_temporary() {
    let src = "fn g(t: string?, c: bool) -> i64 {\n    let mut k = 0\n    while k < 3 {\n        if let x = t {\n            if c {\n                return x.len()\n            }\n            break\n        } else {\n            if c {\n                continue\n            }\n            k += 1\n        }\n    }\n    k\n}";
    has(&built(src), "g", &["fn g(t#0: borrow string?"]);
    let g = built_function(src, "g");
    let x = named(&g, "x");
    let optional = g
        .blocks
        .iter()
        .flat_map(|block| &block.stmts)
        .find_map(|stmt| match stmt {
            Statement::Assign {
                dest: Some(dest),
                value: Rvalue::Borrow(place),
            } if place.local == LocalId(0) => Some(*dest),
            _ => None,
        })
        .expect("`t` should be borrowed into a temporary");
    let exits = arm_exits(&g, &[x, optional]);
    let some = exits
        .iter()
        .filter(|&&block| ends(&g, block, x) > 0)
        .count();
    assert_eq!(
        some, 2,
        "a return and a break from the `Some` arm: {exits:?}"
    );
    for block in exits {
        if ends(&g, block, x) > 0 {
            assert_eq!(ends(&g, block, x), 1, "bb{}: {g:?}", block.0);
            assert_eq!(ends(&g, block, optional), 1, "bb{}: {g:?}", block.0);
        } else {
            assert!(ends(&g, block, optional) <= 1, "bb{}: {g:?}", block.0);
        }
    }
}

/// A borrowed `if let` whose arms both return has no join: the `then` return ends the optional
/// once, and the `none` edge ends it once before `else` runs.
#[test]
fn borrowed_if_let_with_no_join_should_end_optional_twice() {
    let src = "fn size(q: string?) -> i64 {\n    if let s = q {\n        return s.len()\n    } else {\n        return 0\n    }\n}";
    has(&built(src), "size", &["fn size(q#0: borrow string?)"]);
    let f = built_function(src, "size");
    let optional = f
        .blocks
        .iter()
        .flat_map(|block| &block.stmts)
        .find_map(|stmt| match stmt {
            Statement::Assign {
                dest: Some(dest),
                value: Rvalue::Borrow(place),
            } if place.local == LocalId(0) => Some(*dest),
            _ => None,
        })
        .expect("`q` should be borrowed into a temporary");
    let returns = blocks_where(&f, |term| matches!(term, Terminator::Return(_)));
    assert_eq!(returns.len(), 2, "{f:?}");
    let all = (0..f.blocks.len())
        .map(|b| ends(&f, BlockId(b), optional))
        .sum::<usize>();
    assert_eq!(all, 2, "{f:?}");
}

// `let ... else`.

/// The temporary that borrows the parameter `o#0` of `f`.
fn borrow_of_parameter(f: &Function) -> LocalId {
    f.blocks
        .iter()
        .flat_map(|block| &block.stmts)
        .find_map(|stmt| match stmt {
            Statement::Assign {
                dest: Some(dest),
                value: Rvalue::Borrow(place),
            } if place.local == LocalId(0) => Some(*dest),
            _ => None,
        })
        .expect("the parameter should be borrowed into a temporary")
}

/// The ends of `local` in all of `f`.
fn all_ends(f: &Function, local: LocalId) -> usize {
    (0..f.blocks.len())
        .map(|block| ends(f, BlockId(block), local))
        .sum()
}

/// GIVEN `fn f(o: string?) -> i64 { let s = o else { return 0 }; print(s); 1 }`
/// WHEN it is lowered
/// THEN the borrow temporary and `s` have no `End` before the `print`; the path to `1` ends each
///   once, and the path through the `else` block ends the temporary once and `s` not at all
#[test]
fn let_else_borrow_should_end_at_the_end_of_the_block() {
    let src = "fn f(o: string?) -> i64 {\n    let s = o else { return 0 }\n    print(s)\n    1\n}";
    has(&built(src), "f", &["fn f(o#0: borrow string?)"]);
    let f = built_function(src, "f");
    let (optional, s) = (borrow_of_parameter(&f), named(&f, "s"));
    let (block, at) = (0..f.blocks.len())
        .find_map(|block| {
            let at = f.blocks[block].stmts.iter().position(|stmt| {
                matches!(
                    stmt,
                    Statement::Assign {
                        value: Rvalue::Print { .. },
                        ..
                    }
                )
            })?;
            Some((BlockId(block), at))
        })
        .expect("the program should print");
    let before = f.blocks[block.0].stmts[..at]
        .iter()
        .filter(|stmt| matches!(stmt, Statement::End(ended) if *ended == optional || *ended == s))
        .count();
    assert_eq!(before, 0, "nothing ends before the print: {f:?}");
    let returns = blocks_where(&f, |term| matches!(term, Terminator::Return(_)));
    assert_eq!(returns.len(), 2, "{f:?}");
    for &block in &returns {
        assert_eq!(ends(&f, block, optional), 1, "bb{}: {f:?}", block.0);
    }
    let through_block: Vec<_> = returns.iter().filter(|&&b| ends(&f, b, s) == 1).collect();
    assert_eq!(through_block.len(), 1, "one return ends `s`: {f:?}");
    assert_eq!(all_ends(&f, s), 1, "{f:?}");
    assert_eq!(all_ends(&f, optional), 2, "{f:?}");
}

/// GIVEN `enum P { Pair(string, i64); No }` and `fn f(p: P) -> i64` whose body is
///   `let Pair(s, 1) = p else { return 0 }` and then `s.len()`
/// WHEN it is lowered
/// THEN the path through the `else` block ends `s` once, and the path that binds it ends it
///   once, at the end of the function
///
/// The fail edge ends the pattern's names and closes the guards before the `else` block runs, so
/// a jump in the block has no guard binding left to end a second time.
#[test]
fn let_else_match_should_end_each_binding_once_on_the_else_path() {
    let src = "enum P {\n    Pair(string, i64)\n    No\n}\n\
               fn f(p: P) -> i64 {\n    let Pair(s, 1) = p else { return 0 }\n    s.len()\n}";
    has(&built(src), "f", &["fn f(p#0: borrow P"]);
    let f = built_function(src, "f");
    let s = named(&f, "s");
    let returns = blocks_where(&f, |term| matches!(term, Terminator::Return(_)));
    assert_eq!(returns.len(), 2, "{f:?}");
    for &block in &returns {
        assert_eq!(ends(&f, block, s), 1, "bb{}: {f:?}", block.0);
    }
    assert_eq!(all_ends(&f, s), 2, "{f:?}");
}

/// GIVEN `fn g(x: string)` and `fn f(o: string?) -> i64 { let s = o else { return 0 }; g(s); 1 }`
/// WHEN `f` is lowered and then passed through the passes
/// THEN the lowered operand of `g`'s argument is `Operand::Guarded(s)`, and `f`'s parameter is
///   borrowed, so the call passes `s` in place
#[test]
fn let_else_borrowed_last_use_should_not_move() {
    let src = "fn g(x: string) {\n    print(x)\n}\n\
               fn f(o: string?) -> i64 {\n    let s = o else { return 0 }\n    g(s)\n    1\n}";
    let mir = lowered_program(src);
    let f = func(&mir, "f");
    let s = named(f, "s");
    let guarded = f.blocks.iter().flat_map(|block| &block.stmts).any(|stmt| {
        matches!(stmt, Statement::Assign { value: Rvalue::Call { args, .. }, .. }
                if matches!(args[..], [Operand::Guarded(arg)] if arg == s))
    });
    assert!(guarded, "the argument should be `Guarded(s)`: {f:?}");
    let printed = built(src);
    has(&printed, "f", &["fn f(o#0: borrow string?)", "call g(s#1)"]);
}

/// GIVEN `fn f(o: string?) -> string { let mut n = o else { return "" }; n = n + "!"; n }`
/// WHEN it is lowered
/// THEN nothing borrows `o`, and `n` is not a borrowed binding
#[test]
fn let_mut_else_should_own_its_value() {
    let src = "fn f(o: string?) -> string {\n    let mut n = o else { return \"\" }\n    n = n + \"!\"\n    n\n}";
    let mir = lowered_program(src);
    let f = func(&mir, "f");
    let borrows = f
        .blocks
        .iter()
        .flat_map(|block| &block.stmts)
        .filter(|stmt| {
            matches!(stmt, Statement::Assign { value: Rvalue::Borrow(place), .. }
                if place.local == LocalId(0))
        })
        .count();
    assert_eq!(borrows, 0, "{f:?}");
    let n = named(f, "n");
    let borrowed_n = f.blocks.iter().flat_map(|block| &block.stmts).any(|stmt| {
        matches!(stmt, Statement::Assign { dest: Some(dest), value: Rvalue::Borrow(_) }
                if *dest == n)
    });
    assert!(!borrowed_n, "`n` should own its value: {f:?}");
}

/// GIVEN `enum Shape { Circle(string) Square }`, `fn make() -> Shape?`, and `fn f() -> i64` whose
///   body is `let Some(Circle(s)) = make() else { return 0 }` and then `s.len()`
/// WHEN it is lowered
/// THEN the pass edge copies `s` out of the temporary and releases it, and takes nothing apart
///
/// The scrutinee is a counted optional, not an enum, and `match` keeps the copying commit for it.
#[test]
fn let_else_on_an_optional_enum_should_keep_the_copying_commit() {
    let printed = built(
        "enum Shape {\n    Circle(string)\n    Square\n}\n\
         fn make() -> Shape? {\n    Some(Shape.Circle(\"c\"))\n}\n\
         fn f() -> i64 {\n    let Some(Circle(s)) = make() else { return 0 }\n    s.len()\n}",
    );
    let f = function(&printed, "f");
    assert!(!f.contains("take_apart"), "{f}");
    has(&printed, "f", &["s#0 = copy s#0", "release _"]);
}

// The take-apart commit.

const SWAP: &str = "enum Expr {\n    Num(i64)\n    Add(Expr, Expr)\n}\n\
    fn swap(e: Expr) -> Expr {\n    match e {\n        Add(l, r) => Expr.Add(r, l)\n        other => other\n    }\n}";

/// `match_take_apart.sisu`'s `Expr`, whose `Name` is variant 1 and `Add` variant 2.
const NAMED_EXPR: &str = "enum Expr {\n    Num(i64)\n    Name(string)\n    Add(Expr, Expr)\n}\n";

/// `SWAP`'s `Expr` and a function `f` whose `match e` has the arm `arm`, then `other => other`.
fn swap_arm(arm: &str) -> String {
    let enum_end = SWAP.find("fn swap").expect("SWAP should hold `swap`");
    format!(
        "{}fn f(e: Expr) -> Expr {{\n    match e {{\n        {arm}\n        other => other\n    }}\n}}",
        &SWAP[..enum_end]
    )
}

/// The `Add` arm borrows its bindings for the test, ends them, and takes the scrutinee apart:
/// two tokens and two moved bindings, so nothing copies a binding or releases the scrutinee.
/// The `other` arm moves the whole scrutinee into its binding.
#[test]
fn arm_takes_its_scrutinee_apart() {
    let printed = built(SWAP);
    has(
        &printed,
        "swap",
        &[
            "l#1 = borrow (_ as 1).0",
            "r#2 = borrow (_ as 1).1",
            "end l#1",
            "end r#2",
            "take_apart _: _ = token (_ as 1).0, _ = token (_ as 1).1, l#1 = (_ as 1).0, r#2 = (_ as 1).1",
            "variant Expr.Add(",
        ],
    );
    has(&printed, "swap", &["take_apart _: other#3 = _\n"]);
    let f = function(&printed, "swap");
    for absent in ["copy", "release"] {
        assert!(!f.contains(absent), "`{absent}` in\n{f}");
    }
}

/// `Num(n)` tests the first box and `r` binds the second: both are tokens, `r` moves the second
/// box's contents, and the uncounted `n` is no binding. The arm builds nothing, so it frees both.
#[test]
fn nested_pattern_tests_the_inner_box() {
    let printed = built(&swap_arm("Add(Num(n), r) => r"));
    has(
        &printed,
        "f",
        &[
            "take_apart _: _ = token (_ as 1).0, _ = token (_ as 1).1, r#2 = (_ as 1).1\n",
            "free _",
            "free _",
            "return",
        ],
    );
}

#[test]
fn unbound_field_is_left_in_the_rest() {
    let printed = built(&swap_arm("Add(l, _) => l"));
    has(
        &printed,
        "f",
        &["take_apart _: _ = token (_ as 1).0, l#1 = (_ as 1).0, rest _\n"],
    );
}

/// Review Focus 1: each alternative binds `s` at a different place, so the arm copies it.
#[test]
fn or_arm_keeps_the_copying_commit() {
    let printed = built(include_str!("../../../tests/run/match_take_apart.sisu"));
    let f = function(&printed, "either_name");
    assert!(!f.contains("take_apart"), "{f}");
    has(&printed, "either_name", &["s#1 = copy s#1", "release _"]);
}

/// `0 | 1` tests an uncounted value, so the arm still takes its scrutinee apart.
#[test]
fn or_on_uncounted_values_takes_apart() {
    let printed = built(&swap_arm("Add(l, Num(0 | 1)) => Expr.Add(l, Expr.Num(2))"));
    has(
        &printed,
        "f",
        &["take_apart _: _ = token (_ as 1).0, _ = token (_ as 1).1, l#1 = (_ as 1).0\n"],
    );
    let f = function(&printed, "f");
    assert!(!f.contains("copy l#1"), "{f}");
}

/// An `|` at a box that tests no box inside it: `Add(_, _)` leaves its boxes untested, and the
/// `0 | 1` inside `Num` tests an uncounted value. The arm takes its scrutinee apart, and the
/// box the `|` sits at stays in the rest.
#[test]
fn or_that_tests_no_box_takes_apart() {
    let printed = built(&swap_arm("Add(l, Num(0 | 1) | Add(_, _)) => l"));
    has(
        &printed,
        "f",
        &["take_apart _: _ = token (_ as 1).0, l#1 = (_ as 1).0, rest _\n"],
    );
}

/// An `|` below a variant whose alternatives bind `s` at different places: the arm copies `s`.
#[test]
fn or_below_a_variant_keeps_the_copying_commit() {
    let printed = built(&format!(
        "{NAMED_EXPR}fn f(e: Expr) -> string {{\n    match e {{\n        \
         Add(_, Name(s) | Add(Name(s), _)) => s\n        _ => \"\"\n    }}\n}}"
    ));
    let f = function(&printed, "f");
    assert!(!f.contains("take_apart"), "{f}");
    has(&printed, "f", &["s#1 = copy s#1"]);
}

/// Only an enum is taken apart: a string scrutinee's binding copies.
#[test]
fn string_scrutinee_keeps_the_copying_commit() {
    let printed = built(
        "fn f(s: string) -> string {\n    match s + \"\" {\n        \"a\" => \"b\"\n        t => t\n    }\n}",
    );
    let f = function(&printed, "f");
    assert!(!f.contains("take_apart"), "{f}");
    has(&printed, "f", &["t#1 = copy t#1"]);
}

/// GIVEN recursive enums with boxed `Chain?` and `Chain??` fields
/// WHEN `mir::build` runs on each pattern row
/// THEN `take_apart` emits reuse tokens without copying the binding, the rebuilding `variant`
/// consumes them in `into [...]`, and `mir::certify` passes
#[test]
fn boxed_optional_patterns_should_emit_tokens_and_reuse_boxes() {
    let rows = [
        (
            "Chain? bind",
            "Chain?",
            "Link(s, next) => Chain.Link(s, next)",
            1,
            1,
        ),
        (
            "Chain? Some(n)",
            "Chain?",
            "Link(s, Some(n)) => Chain.Link(s, Some(n))",
            1,
            1,
        ),
        (
            "Chain? Some(_)",
            "Chain?",
            "Link(_, Some(_)) => Chain.Link(\"x\", Some(Chain.End))",
            1,
            1,
        ),
        (
            "Chain? nested Some(Link)",
            "Chain?",
            "Link(s, Some(Link(t, tail))) => Chain.Link(s, Some(Chain.Link(t, tail)))",
            2,
            2,
        ),
        (
            "Chain?? bind",
            "Chain??",
            "Link(s, next) => Chain.Link(s, next)",
            1,
            1,
        ),
        (
            "Chain?? Some(inner)",
            "Chain??",
            "Link(s, Some(inner)) => Chain.Link(s, Some(inner))",
            1,
            1,
        ),
        (
            "Chain?? Some(Some(n))",
            "Chain??",
            "Link(s, Some(Some(n))) => Chain.Link(s, Some(Some(n)))",
            1,
            1,
        ),
    ];
    for (label, field_ty, arm, want_tokens, want_reuses) in rows {
        let src = format!(
            "enum Chain {{\n    End\n    Link(string, {field_ty})\n}}\n\
             fn f(c: Chain) -> Chain {{\n    match c {{\n        {arm}\n        other => other\n    }}\n}}\n"
        );
        let program = checked(&src);
        let mir = build(&program);
        let printed = print(&mir, &program);
        let f = function(&printed, "f");
        assert!(f.contains("take_apart"), "{label}:\n{f}");
        assert_eq!(f.matches(" = token ").count(), want_tokens, "{label}:\n{f}");
        assert!(
            f.lines()
                .all(|line| !line.contains(" = copy ") || line.contains(" = copy \"")),
            "{label}:\n{f}"
        );
        assert_eq!(
            f.matches(" into [-, _]").count(),
            want_reuses,
            "{label}:\n{f}"
        );
        assert!(!f.contains("free _"), "{label}:\n{f}");
        for func in &mir.functions {
            assert_eq!(crate::mir::certify::certify(func), Ok(()), "{label}");
        }
    }
}

#[test]
fn or_over_boxed_some_wildcard_should_keep_sibling_reuse_token() {
    // GIVEN an `|` alternative over `Some(_)` without counted bindings beside a boxed sibling.
    let src = "enum T {\n    Leaf\n    Cell(T?, i64)\n    Node(T, T)\n}\n\
        fn f(t: T) -> T {\n    match t {\n        Node(Cell(Some(_), _) | Leaf, r) => T.Node(T.Leaf, r)\n        other => other\n    }\n}\n";
    // WHEN `mir::build` runs on it.
    let program = checked(src);
    let mir = build(&program);
    let printed = print(&mir, &program);
    let f = function(&printed, "f");
    // THEN `take_apart` emits one token for `r`, and `T.Node` consumes it in `into [_, -]`.
    assert!(f.contains("take_apart"), "{f}");
    assert_eq!(f.matches(" = token ").count(), 1, "{f}");
    assert!(f.contains("into [_, -]"), "{f}");
    for func in &mir.functions {
        assert_eq!(crate::mir::certify::certify(func), Ok(()));
    }
}

/// Review Focus 2: `n` stays live past the first `match`, so its scrutinee is a copy, and `s`
/// moves out of the copy; the second `match` is `n`'s last use and moves it.
#[test]
fn binding_moves_from_a_copied_scrutinee() {
    let printed = built(&format!(
        "{NAMED_EXPR}fn f(n: Expr) -> Expr {{\n    let s = match n {{\n        Name(s) => s\n        _ => \"\"\n    }}\n    \
         match n {{\n        Name(t) => Expr.Name(s + t)\n        other => other\n    }}\n}}"
    ));
    has(
        &printed,
        "f",
        &[
            "_ = copy n#0",
            "take_apart _: s#1 = (_ as 1).0\n",
            "_ = move n#0",
        ],
    );
}

fn sibling_or_blocks(k: usize) -> usize {
    let fields = vec!["I"; k].join(", ");
    let args = (0..k)
        .map(|i| format!("I.A(open({i}))"))
        .collect::<Vec<_>>()
        .join(", ");
    let pats = (0..k)
        .map(|i| format!("I.A(f{i}) | I.B(f{i})"))
        .collect::<Vec<_>>()
        .join(", ");
    let body = (0..k)
        .map(|i| format!("f{i}.close()"))
        .collect::<Vec<_>>()
        .join(" + ");
    let source = format!(
        "struct File: NoCopy {{ name: string; fn close(move self) -> i64 {{ self.name.len() }} }}\n\
         enum I {{ A(File); B(File) }}\n\
         fn open(n: i64) -> File {{ File(name: \"f-{{n}}\") }}\n\
         enum Big {{ P({fields}) }}\n\
         fn main() {{\n    let b = Big.P({args})\n    let r = match move b {{ Big.P({pats}) => {body} }}\n    print(r)\n}}"
    );
    let printed = built(&source);
    function(&printed, "main").matches("\n  bb").count()
}

/// GIVEN a move-only variant with `k` sibling `Or` fields
/// WHEN MIR lowers `match move` for `k = 4`, `k = 8`, and `k = 16`
/// THEN basic block count grows linearly in `k`, not exponentially
#[test]
fn sibling_move_or_should_grow_linearly_in_blocks() {
    let b4 = sibling_or_blocks(4);
    let b8 = sibling_or_blocks(8);
    let b16 = sibling_or_blocks(16);
    assert!(b16 < 200, "b4={b4}, b8={b8}, b16={b16}");
    assert!(
        b16 - b8 <= 2 * (b8 - b4) + 16,
        "b4={b4}, b8={b8}, b16={b16}"
    );
}

#[test]
fn move_only_or_patterns_and_diverging_scrutinees_should_lower_and_certify() {
    let src = "\
struct File: NoCopy {
    name: string
    fn close(move self) -> i64 { self.name.len() }
}
enum Tree { Leaf(i64); Node(Tree?, i64) }
enum Mixed {
    A(i64, Tree?, File, i64)
    B(i64, Tree?, File, i64)
}
fn open() -> File { File(name: \"x\") }
fn mk_mixed() -> Mixed { Mixed.A(1, Tree.Leaf(2), open(), 1) }

fn or_and_struct_match() -> i64 {
    let r1 = match mk_mixed() {
        Mixed.A(n, Some(t), f, 1 | 2) | Mixed.B(n, Some(t), f, 3 | 4) => {
            let _ = t
            n + f.close()
        }
        Mixed.A(n, None, f, _) | Mixed.B(n, None, f, _) => n + f.close()
        Mixed.A(n, _, f, _) | Mixed.B(n, _, f, _) => n + f.close()
    }
    let opt_f: File? = open()
    let r2 = match move opt_f {
        Some(f) => f.close()
        None => 0
    }
    r1 + r2
}

fn diverging_scrutinee_and_guard(flag: bool, opts: [File?], arr: [Mixed]) -> i64 {
    let mut acc = 0
    if let f = opts[0] { acc += f.name.len() }
    if flag {
        if let f = opts[if flag { return 1 } else { 0 }] { acc += f.name.len() }
    }
    if flag {
        let f = opts[if flag { return 2 } else { 0 }] else { return 3 }
        acc += f.name.len()
    }
    if flag {
        let _ = match arr[if flag { return 4 } else { 0 }] {
            Mixed.A(n, _, _, _) | Mixed.B(n, _, _, _) => n
        }
    }
    if flag {
        if let Mixed.A(n, _, _, _) = arr[if flag { return 5 } else { 0 }] { acc += n }
    }
    acc + match 1 {
        v if { if flag { return 6 }; v == 1 } => v
        _ => 0
    }
}

fn main() {
    print(or_and_struct_match())
    print(diverging_scrutinee_and_guard(false, [open()], [mk_mixed()]))
}
";
    let printed = built(src);
    assert!(printed.contains("fn or_and_struct_match"), "{printed}");
    assert!(
        printed.contains("fn diverging_scrutinee_and_guard"),
        "{printed}"
    );
}

#[test]
fn recursive_copy_and_move_only_or_patterns_and_let_else_should_lower_and_certify() {
    let src = "\
struct File: NoCopy {
    s: string
    fn close(move self) -> i64 { self.s.len() }
}
struct IdxHolder { i: i64 }
enum Tree {
    Node(Tree, string)
    Alt(Tree, string)
    Opt(Tree?, string)
    Leaf(string)
}
enum MTree {
    Node(MTree)
    Alt(MTree)
    Leaf(File)
}
fn open() -> File { File(s: \"f\") }
fn mk_tree() -> Tree { Tree.Node(Tree.Node(Tree.Leaf(\"a\"), \"b\"), \"c\") }
fn mk_opt_tree() -> Tree { Tree.Opt(Tree.Opt(Tree.Leaf(\"d\"), \"e\"), \"f\") }
fn mk_mtree() -> MTree { MTree.Node(MTree.Leaf(open())) }

fn recursive_or_and_borrowed_places(arr: [File?], h: IdxHolder, move opt_mo: File?) -> i64 {
    let immut_i = 0
    let a1 = match arr[h.i] { Some(f) => f.s.len(); None => 0 }
    let a2 = match arr[immut_i] { Some(f) => f.s.len(); None => 0 }
    let Some(mf) = move opt_mo else { return a1 + a2 }
    let t1 = mk_tree()
    let r1 = match move t1 {
        Tree.Node(Tree.Node(Tree.Leaf(s), _), _) | Tree.Alt(Tree.Node(Tree.Leaf(s), _), _) => s.len()
        Tree.Node(sub, _) | Tree.Alt(sub, _) => match sub {
            Tree.Leaf(s) => s.len()
            _ => 0
        }
        _ => 0
    }
    let t2 = mk_opt_tree()
    let r2 = match move t2 {
        Tree.Opt(Some(Tree.Opt(Some(Tree.Leaf(s)), _)), _) | Tree.Node(Tree.Opt(Some(Tree.Leaf(s)), _), _) => s.len()
        _ => 0
    }
    let mt = mk_mtree()
    let r3 = match move mt {
        MTree.Node(sub) | MTree.Alt(sub) => match move sub {
            MTree.Leaf(f) => f.close()
            _ => 0
        }
        MTree.Leaf(f) => f.close()
    }
    let r4 = if h.i < 0 {
        match arr[if h.i < 0 { return 0 } else { 0 }] {
            Some(f) if (if h.i < 0 { return 1 } else { true }) => f.s.len()
            _ => 0
        }
    } else {
        match 1 {
            v if (if h.i < 0 { return 2 } else { v == 1 }) => v
            _ => 0
        }
    }
    a1 + a2 + mf.close() + r1 + r2 + r3 + r4
}

fn main() {
    print(recursive_or_and_borrowed_places([open()], IdxHolder(i: 0), open()))
}
";
    let printed = built(src);
    assert!(
        printed.contains("fn recursive_or_and_borrowed_places"),
        "{printed}"
    );
}

#[test]
fn is_alternatives_in_if_should_lower_without_tried_loop_or_bool_temp() {
    // GIVEN an `if` testing an `|` pattern and an `if` testing a counted temporary
    let src = "enum Tok { Plus; Minus; Num(i64) }\n\
        fn make() -> string? { Some(\"ok\") }\n\
        fn check(t: Tok) -> i64 {\n\
            let a = if t is Plus | Minus | Num(1..=10) { 1 } else { 0 }\n\
            let b = if make() is Some(_) { 2 } else { 0 }\n\
            a + b\n\
        }\n";
    // WHEN the program lowers to mir
    let program = lowered_program(src);
    let f = func(&program, "check");
    // THEN there is no `tried` backtracking local and no temporary assigned `Const::Bool(true)`
    assert!(
        all_named(f, "tried").is_empty(),
        "should emit no `tried` local"
    );
    let bool_true_assign = f.blocks.iter().flat_map(|b| &b.stmts).any(|stmt| {
        matches!(
            stmt,
            Statement::Assign {
                value: Rvalue::Use(Operand::Const(Const::Bool(true))),
                ..
            }
        )
    });
    assert!(
        !bool_true_assign,
        "should branch straight from `is` without materializing a `bool` temp"
    );
}

fn verify_checked(src: &str) -> tir::Program {
    let prelude = crate::front_end::prelude_program(crate::front_end::PRELUDE_SOURCE);
    let parsed = crate::parser::parse_ok(src);
    let (checked, diags) =
        crate::check::check_with_mode(&parsed, &prelude, src, &[], tir::CompileMode::Verify, false);
    assert!(diags.is_empty(), "{diags:?}");
    let mut checked = checked.expect("source should check");
    let _map = crate::coverage::number_program(&mut checked);
    crate::mono::instantiate_with_mode(checked, tir::CompileMode::Verify)
        .expect("source should monomorphize")
}

fn verify_mir(src: &str) -> Program {
    let mono = verify_checked(src);
    build_for_mode(&mono, tir::CompileMode::Verify)
}

#[test]
fn lower_let_chain_in_verify_mode_should_emit_clause_cover_points() {
    let src = "\
enum E { A(i64); B }
fn check(e: E, o: i64?, c: bool) -> i64 {
    if o is Some(_) && let A(x) = e && c {
        x
    } else {
        0
    }
}
@test
fn t() {
    assert(check(E.A(2), Some(1), true) == 2)
    assert(check(E.B, None, false) == 0)
}
";
    let mir = verify_mir(src);
    let f = func(&mir, "check");
    let covers = f
        .blocks
        .iter()
        .flat_map(|b| &b.stmts)
        .filter(|s| matches!(s, Statement::Cover(_)))
        .count();
    assert_eq!(covers, 7, "expected exact clause cover statements in {f:?}");
}

#[test]
fn cond_and_or_in_verify_mode_should_emit_short_circuit_and_fallthrough_cover_points() {
    // GIVEN `&&`, `||`, and nested `is` conditions compiled in `CompileMode::Verify`
    // WHEN MIR lowering runs `lower_cond_branch`
    // THEN each function emits `Statement::Cover` points for short-circuit and fall-through edges
    let src = "\
fn check_and(a: bool, b: bool) -> i64 {
    if a && b { 1 } else { 0 }
}
fn check_or(a: bool, b: bool) -> i64 {
    if a || b { 1 } else { 0 }
}
fn check_nested_is(x: i64, y: i64) -> i64 {
    if x is 1 && y is 2 {
        1
    } else if x is 3 || y is 4 {
        2
    } else {
        0
    }
}
@test
fn t() {
    assert(check_and(true, true) == 1)
    assert(check_or(false, true) == 1)
    assert(check_nested_is(1, 2) == 1)
}
";
    let mir = verify_mir(src);
    for (name, expected_covers) in [("check_and", 5), ("check_or", 5), ("check_nested_is", 9)] {
        let f = func(&mir, name);
        let covers = f
            .blocks
            .iter()
            .flat_map(|b| &b.stmts)
            .filter(|s| matches!(s, Statement::Cover(_)))
            .count();
        assert_eq!(
            covers, expected_covers,
            "expected {expected_covers} cover points in {name}, got {covers}:\n{f:?}"
        );
    }
}

fn release_count(f: &Function) -> usize {
    f.blocks
        .iter()
        .flat_map(|b| &b.stmts)
        .filter(|s| matches!(s, Statement::Release(_)))
        .count()
}

#[test]
fn cond_or_with_dying_strings_should_hoist_shared_edge_releases() {
    // GIVEN `k = 20` uncounted integer `||` tests and `m = 30` strings used only in `else`
    // WHEN MIR lowering and drop placement run
    // THEN shared releases entering `then` are hoisted instead of duplicated `k * m` times
    let k = 20;
    let m = 30;
    let mut src = String::from("fn prod(a: i64, seed: string) -> i64 {\n");
    for i in 0..m {
        let _ = writeln!(src, "    let s{i} = seed + \"{i}\"");
    }
    let cond = (0..k)
        .map(|i| format!("a == {i}"))
        .collect::<Vec<_>>()
        .join(" || ");
    let used = (0..m)
        .map(|i| format!("s{i}.len()"))
        .collect::<Vec<_>>()
        .join(" + ");
    let _ = writeln!(
        src,
        "    if {cond} {{\n        1\n    }} else {{\n        {used}\n    }}\n}}"
    );
    let _ = writeln!(src, "fn main() {{\n    print(prod(5, \"x\"))\n}}");

    let f = built_function(&src, "prod");
    let releases = release_count(&f);
    assert!(
        releases <= 2 * m + 10,
        "expected O(m) releases (<= {}), got {releases} (naive k*m = {})",
        2 * m + 10,
        k * m,
    );
}

#[test]
fn cond_and_no_else_with_dying_strings_should_hoist_shared_edge_releases() {
    // GIVEN `k = 20` uncounted integer `&&` tests with no `else` and `m = 30` strings used only
    // in `then`
    // WHEN MIR lowering and drop placement run
    // THEN false edges share a dedicated `else` block instead of `join` so releases hoist once
    let k = 20;
    let m = 30;
    let mut src = String::from("fn prod_and(a: i64, seed: string) -> i64 {\n");
    for i in 0..m {
        let _ = writeln!(src, "    let s{i} = seed + \"{i}\"");
    }
    let cond = (0..k)
        .map(|i| format!("a == {i}"))
        .collect::<Vec<_>>()
        .join(" && ");
    let used = (0..m)
        .map(|i| format!("s{i}.len()"))
        .collect::<Vec<_>>()
        .join(" + ");
    let _ = writeln!(
        src,
        "    let mut out = 0\n    if {cond} {{\n        out = {used}\n    }}\n    out\n}}"
    );
    let _ = writeln!(src, "fn main() {{\n    print(prod_and(5, \"x\"))\n}}");

    let f = built_function(&src, "prod_and");
    let releases = release_count(&f);
    assert!(
        releases <= 2 * m + 10,
        "expected O(m) releases (<= {}), got {releases} (naive k*m = {})",
        2 * m + 10,
        k * m,
    );
}

#[test]
fn cond_or_over_counted_strings_should_release_linearly() {
    // GIVEN `n = 20` string equality operands joined by `||`
    // WHEN MIR lowering and drop placement run
    // THEN the condition falls back to linear short-circuit lowering with O(n) releases
    let n = 20;
    let mut src = String::from("fn ors(seed: string) -> i64 {\n");
    for i in 0..n {
        let _ = writeln!(src, "    let s{i} = seed + \"{i}\"");
    }
    let cond = (0..n)
        .map(|i| format!("s{i} == \"a{i}\""))
        .collect::<Vec<_>>()
        .join(" || ");
    let _ = writeln!(src, "    if {cond} {{ 1 }} else {{ 0 }}\n}}");
    let _ = writeln!(src, "fn main() {{\n    print(ors(\"x\"))\n}}");

    let f = built_function(&src, "ors");
    let releases = release_count(&f);
    assert!(
        releases <= 4 * n,
        "expected O(n) releases (<= {}), got {releases} (quadratic n*(n-1)/2 = {})",
        4 * n,
        n * (n - 1) / 2,
    );
}

#[test]
fn cond_or_over_pop_places_should_release_linearly() {
    // GIVEN `n = 20` `[i64]` locals mutated via `pop()`, `push(1)`, or index write inside `||`
    // WHEN MIR lowering and drop placement run
    // THEN each condition detects counted places and releases linearly (`<= 4 * n`)
    let n = 20;
    let cases: [(&str, String); 3] = [
        (
            "pop",
            (0..n)
                .map(|i| format!("a{i}.pop() == None"))
                .collect::<Vec<_>>()
                .join(" || "),
        ),
        (
            "push",
            (0..n)
                .map(|i| format!("{{ a{i}.push(1)\n false }}"))
                .collect::<Vec<_>>()
                .join(" || "),
        ),
        (
            "assign",
            (0..n)
                .map(|i| format!("{{ a{i}[0] = 1\n false }}"))
                .collect::<Vec<_>>()
                .join(" || "),
        ),
    ];
    for (name, cond) in cases {
        let mut src = format!("fn ors_{name}(seed: i64) -> i64 {{\n");
        for i in 0..n {
            let _ = writeln!(src, "    let mut a{i} = [seed + {i}]");
        }
        let _ = writeln!(src, "    if {cond} {{ 1 }} else {{ 0 }}\n}}");
        let _ = writeln!(src, "fn main() {{\n    print(ors_{name}(1))\n}}");

        let f = built_function(&src, &format!("ors_{name}"));
        let releases = release_count(&f);
        assert!(
            releases <= 4 * n,
            "case `{name}`: expected O(n) releases (<= {}), got {releases} (quadratic n*(n+1)/2 = {})",
            4 * n,
            n * (n + 1) / 2,
        );
    }
}

#[test]
fn cond_leading_compound_in_let_chain_should_hoist_shared_edge_releases() {
    // GIVEN `k = 20` `||` tests inside `!(...)` as the leading clause of a `let`-chain and
    // `m = 30` dying strings consumed in the `let` clause
    // WHEN MIR lowering and drop placement run
    // THEN the leading compound clause merges its false edges into a dedicated fail block so
    // shared releases hoist once
    let k = 20;
    let m = 30;
    let mut src = String::from("fn take_arr(xs: [string]) -> i64? {\n    Some(xs.len())\n}\n");
    let _ = writeln!(src, "fn chain(a: i64, seed: string) -> i64 {{");
    for i in 0..m {
        let _ = writeln!(src, "    let s{i} = seed + \"{i}\"");
    }
    let inner = (0..k)
        .map(|i| format!("a == {i}"))
        .collect::<Vec<_>>()
        .join(" || ");
    let args = (0..m)
        .map(|i| format!("s{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let _ = writeln!(
        src,
        "    if !({inner}) && let Some(x) = take_arr([{args}]) {{\n        x\n    }} else {{\n        0\n    }}\n}}"
    );
    let _ = writeln!(src, "fn main() {{\n    print(chain(5, \"x\"))\n}}");

    let f = built_function(&src, "chain");
    let releases = release_count(&f);
    assert!(
        releases <= 2 * m + 10,
        "expected O(m) releases (<= {}), got {releases} (naive k*m = {})",
        2 * m + 10,
        k * m,
    );
}

fn cond_expr_mut<'a>(program: &'a mut tir::Program, name: &str) -> &'a mut tir::Expr {
    let f = program
        .functions
        .iter_mut()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("no function {name}"));
    let body = f.body.value.as_mut().expect("function should have a body");
    match &mut body.kind {
        tir::ExprKind::If { clauses, .. } => match &mut clauses[0] {
            tir::CondClause::Cond { expr, .. } => expr,
            other => panic!("expected Cond clause in {name}, got {other:?}"),
        },
        other => panic!("expected If body in {name}, got {other:?}"),
    }
}

#[test]
fn cond_diverging_should_lower_without_branch_or_unreachable_edges() {
    // GIVEN synthetic TIR conditions with a diverging `is` scrutinee and a diverging `&&` lhs
    // (which the front-end checker rejects with `NoValue`)
    // WHEN MIR lowering runs `lower_cond_branch` in `CompileMode::Verify`
    // THEN lowering emits the diverging terminator without unreachable branch blocks
    let src = "\
fn div_is(x: i64) -> i64 {
    if x is 1 { 1 } else { 0 }
}
fn div_and(a: bool, b: bool) -> i64 {
    if a && b { 1 } else { 0 }
}
@test
fn t() {
    assert(div_is(1) == 1)
    assert(div_and(true, true) == 1)
}
";
    let mut mono = verify_checked(src);
    if let tir::ExprKind::Is { scrutinee, .. } = &mut cond_expr_mut(&mut mono, "div_is").kind {
        let span = scrutinee.span;
        **scrutinee = tir::Expr::new(
            tir::ExprKind::Panic(Box::new(tir::Expr::new(
                tir::ExprKind::Str("x".into()),
                Type::STRING,
                span,
            ))),
            Type::UNIT,
            span,
        );
    } else {
        panic!("expected `is` condition in div_is");
    }
    let div_and_cond = cond_expr_mut(&mut mono, "div_and");
    if let tir::ExprKind::Binary { lhs, .. } = &mut div_and_cond.kind {
        let span = lhs.span;
        **lhs = tir::Expr::new(
            tir::ExprKind::Return(Some(Box::new(tir::Expr::new(
                tir::ExprKind::Int(0),
                Type::I64,
                span,
            )))),
            Type::UNIT,
            span,
        );
        let kind = std::mem::replace(&mut div_and_cond.kind, tir::ExprKind::Unit);
        *div_and_cond = tir::Expr::new(kind, div_and_cond.ty, div_and_cond.span);
    } else {
        panic!("expected `&&` condition in div_and");
    }
    if let Some(body) = mono
        .functions
        .iter_mut()
        .find(|f| f.name == "div_and")
        .and_then(|f| f.body.value.as_mut())
    {
        let kind = std::mem::replace(&mut body.kind, tir::ExprKind::Unit);
        **body = tir::Expr::new(kind, body.ty, body.span);
    }
    let mir = build_for_mode(&mono, tir::CompileMode::Verify);
    assert!(
        func(&mir, "div_is")
            .blocks
            .iter()
            .any(|b| matches!(b.term, Terminator::Panic { .. })),
        "div_is should terminate with Panic"
    );
    assert!(
        func(&mir, "div_and")
            .blocks
            .iter()
            .all(|b| !matches!(b.term, Terminator::Branch { .. })),
        "div_and should not emit a branch after diverging lhs"
    );
}

#[test]
fn cond_irrefutable_is_should_lower_without_failure_block() {
    // GIVEN synthetic TIR conditions with irrefutable `is _` patterns (which the front-end
    // checker rejects with `AlwaysMatches`)
    // WHEN MIR lowering runs `lower_cond_branch` in `CompileMode::Verify`
    // THEN lowering emits no value switch for the wildcard `is`
    let src = "\
fn always_is(x: i64) -> i64 {
    if x is 1 { 1 } else { 0 }
}
fn always_is_and(x: i64, b: bool) -> i64 {
    if x is 1 && b { 1 } else { 0 }
}
fn always_is_or(x: i64, b: bool) -> i64 {
    if x is 1 || b { 1 } else { 0 }
}
@test
fn t() {
    assert(always_is(1) == 1)
    assert(always_is_and(1, true) == 1)
    assert(always_is_or(1, false) == 1)
}
";
    let mut mono = verify_checked(src);
    if let tir::ExprKind::Is { pattern, .. } = &mut cond_expr_mut(&mut mono, "always_is").kind {
        pattern.kind = tir::PatternKind::Wild;
    } else {
        panic!("expected `is` condition in always_is");
    }
    for name in ["always_is_and", "always_is_or"] {
        if let tir::ExprKind::Binary { lhs, .. } = &mut cond_expr_mut(&mut mono, name).kind
            && let tir::ExprKind::Is { pattern, .. } = &mut lhs.kind
        {
            pattern.kind = tir::PatternKind::Wild;
        } else {
            panic!("expected `is` on lhs of binary condition in {name}");
        }
    }
    let mir = build_for_mode(&mono, tir::CompileMode::Verify);
    for name in ["always_is", "always_is_and", "always_is_or"] {
        let f = func(&mir, name);
        assert!(
            f.blocks
                .iter()
                .all(|b| !matches!(b.term, Terminator::SwitchValue { .. })),
            "{name} should not emit a switch for wildcard `is`"
        );
    }
}

#[test]
fn let_else_some_fail_edge_should_end_optional_before_else_block() {
    let src = "\
struct Handle: NoCopy { s: string }
struct BoxOpt { opt: Handle? }
fn run(mut p: BoxOpt) -> string {
    let mut out = \"filled\"
    for _ in 0..1 {
        let h = p.opt else {
            p.opt = Some(Handle(s: \"x\"))
            break
        }
        out = h.s
    }
    out
}
fn main() {
    let mut p = BoxOpt(opt: None)
    print(run(mut p))
    if let h = p.opt { print(h.s) }
}
";
    let f = built_function(src, "run");
    let (optional, none) = f
        .blocks
        .iter()
        .find_map(|block| match block.term {
            Terminator::IfPresent { optional, none, .. } => Some((optional, none)),
            _ => None,
        })
        .expect("`run` should branch on `IfPresent`");
    let stmts = &f.blocks[none.0].stmts;
    let end_at = stmts
        .iter()
        .position(|stmt| matches!(stmt, Statement::End(local) if *local == optional))
        .unwrap_or_else(|| panic!("fail edge bb{} should end {optional:?}:\n{f:?}", none.0));
    let write_at = stmts
        .iter()
        .position(|stmt| match stmt {
            Statement::Take { place, .. } | Statement::Store { place, .. } => {
                place.local == LocalId(0)
            }
            _ => false,
        })
        .unwrap_or_else(|| panic!("fail edge bb{} should write `p.opt`:\n{f:?}", none.0));
    assert!(
        end_at < write_at,
        "fail edge bb{} should end {optional:?} before writing `p.opt` (end={end_at}, write={write_at}):\n{f:?}",
        none.0,
    );
}
