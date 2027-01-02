//! The certifier: hand-built mir for each violation, the programs the spec names as accepted,
//! and the cost of a region.

use super::*;
use crate::mir::certify::range::RangeMin;
use crate::mir::certify::wavelet::Wavelet;
use crate::mir::certify::{
    EMPTY, OWNED, READS, Rule, Violation, certify, certify_in, scope_release_states,
};
use crate::mir::elaborate::flagged;
use crate::source::Span;
use crate::tir::{TypeArgs, TypeKind};

// Statements and operands, written short.

/// `(local as 0).0`, a `match` binding's place.
fn payload(local: LocalId) -> Place {
    Place {
        projections: vec![Projection::Payload {
            variant: 0,
            field: 0,
        }],
        ..whole(local)
    }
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

/// `push place, value`.
fn pushing(place: Place, value: Operand) -> Statement {
    Statement::Push {
        place,
        value,
        at: Span::new(0, 0),
    }
}

/// `make_unique place` from the root.
fn make_unique(place: Place) -> Statement {
    Statement::MakeUnique {
        place,
        start: UniqueStart::Root,
    }
}

/// `call f(args)`, with a `unit` result, and `borrowed` the argument flags.
fn call(args: Vec<Operand>, borrowed: Vec<bool>) -> Statement {
    Statement::Assign {
        dest: None,
        value: Rvalue::Call {
            func: FuncId(0),
            args,
            borrowed,
            span: Span::new(0, 0),
            quiet: false,
        },
    }
}

/// `print(op)`: a borrowed operand, whose helper calls a written `to_string` when `calls`.
fn printing(op: Operand, calls: bool) -> Statement {
    Statement::Assign {
        dest: None,
        value: Rvalue::Print {
            stream: Stream::Stdout,
            operand: op,
            calls,
        },
    }
}

/// `dbg(op)`: a borrowed operand, whose helper calls a written `to_string` when `calls`.
fn debugging(op: Operand, calls: bool) -> Statement {
    Statement::Assign {
        dest: None,
        value: Rvalue::Dbg {
            at: Span::new(0, 0),
            text: "s".into(),
            operand: op,
            calls,
        },
    }
}

/// `print(op)`, which calls no written method.
fn show(op: Operand) -> Statement {
    printing(op, false)
}

fn borrow(binding: LocalId, owner: LocalId) -> Statement {
    assign(binding, Rvalue::Borrow(payload(owner)))
}

/// The commit of a binding: `b = copy b`.
fn commit(binding: LocalId) -> Statement {
    assign(binding, Rvalue::Copy(whole(binding)))
}

fn rejects(f: &Function, block: usize, local: LocalId, rule: Rule) {
    assert_eq!(
        certify(f),
        Err(Violation {
            block: BlockId(block),
            local,
            rule
        })
    );
}

/// Builds `src` and certifies each of its functions.
fn certifies(src: &str) -> Program {
    let program = build(&checked(src));
    for f in &program.functions {
        assert_eq!(certify(f), Ok(()), "fn {}", f.name);
    }
    program
}

/// How many statements of `f` borrow into `binding`.
fn borrows(f: &Function, binding: LocalId) -> usize {
    f.blocks
        .iter()
        .flat_map(|block| &block.stmts)
        .filter(|stmt| {
            matches!(stmt, Statement::Assign { dest: Some(dest), value: Rvalue::Borrow(_) } if *dest == binding)
        })
        .count()
}

/// Whether block `at` of `f` starts with `end binding`.
fn starts_with_end(f: &Function, at: BlockId, binding: LocalId) -> bool {
    matches!(f.blocks[at.0].stmts.first(), Some(Statement::End(local)) if *local == binding)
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

// The spec's certifier tests.

#[test]
fn missing_release() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    b.block(vec![literal(s)], ret());
    rejects(&b.finish(), 0, s, Rule::Return);
}

#[test]
fn double_release() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    b.block(
        vec![literal(s), Statement::Release(s), Statement::Release(s)],
        ret(),
    );
    rejects(&b.finish(), 0, s, Rule::Consume);
}

/// A release leaves the freed pointer in the slot, so a scope release after it would free it
/// again; a move leaves the slot null, which a scope release skips.
#[test]
fn scope_release_after_a_release() {
    for first in [Statement::Release, Statement::ScopeRelease] {
        let mut b = Builder::new("f");
        let s = b.local("s", Type::STRING);
        b.block(
            vec![literal(s), first(s), Statement::ScopeRelease(s)],
            ret(),
        );
        rejects(&b.finish(), 0, s, Rule::Consume);
    }
}

/// A move needs an owned local: one moved or released before is rejected.
#[test]
fn move_after_a_move_or_a_release() {
    for moved in [false, true] {
        let mut b = Builder::new("f");
        let s = b.local("s", Type::STRING);
        let t = b.local("t", Type::STRING);
        let u = b.local("u", Type::STRING);
        let mut body = vec![literal(s)];
        if moved {
            body.extend([
                assign(u, Rvalue::Use(Operand::Move(s))),
                Statement::Release(u),
            ]);
        } else {
            body.push(Statement::Release(s));
        }
        body.extend([
            assign(t, Rvalue::Use(Operand::Move(s))),
            Statement::Release(t),
        ]);
        b.block(body, ret());
        rejects(&b.finish(), 0, s, Rule::Consume);
    }
}

/// A scope release of a moved local frees nothing and leaves the slot null, so another may follow.
#[test]
fn scope_release_twice_after_a_move() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    let t = b.local("t", Type::STRING);
    b.block(
        vec![
            literal(s),
            assign(t, Rvalue::Use(Operand::Move(s))),
            Statement::Release(t),
            Statement::ScopeRelease(s),
            Statement::ScopeRelease(s),
        ],
        ret(),
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// `release? s` before an assignment, as lowering emits it, leaves `s` free to assign.
#[test]
fn assignment_after_a_scope_release() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    b.block(
        vec![
            literal(s),
            Statement::ScopeRelease(s),
            literal(s),
            Statement::ScopeRelease(s),
        ],
        ret(),
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// `s`, scoped at the loop body `bb2`, is released there and comes back round the loop to
/// `bb2`'s scope release still holding the freed pointer.
#[test]
fn released_local_comes_back_to_a_scope_release() {
    let mut b = Builder::new("f");
    let c = b.param("c", Type::BOOL);
    let s = b.local("s", Type::STRING);
    b.scope(s, BlockId(2));
    b.block(vec![], goto(1));
    b.block(vec![], branch(c, 2, 3));
    b.block(
        vec![
            Statement::ScopeRelease(s),
            literal(s),
            Statement::Release(s),
        ],
        goto(1),
    );
    b.block(vec![], ret());
    rejects(&b.finish(), 2, s, Rule::Consume);
}

#[test]
fn read_after_move() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    let t = b.local("t", Type::STRING);
    b.block(
        vec![
            literal(s),
            assign(t, Rvalue::Use(Operand::Move(s))),
            show(read(s)),
            Statement::Release(t),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, s, Rule::Read);
}

/// A `dbg` reads its operand as `print` does, so a moved-out local is rejected.
#[test]
fn dbg_should_be_rejected_when_it_reads_a_moved_out_local() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    let t = b.local("t", Type::STRING);
    b.block(
        vec![
            literal(s),
            assign(t, Rvalue::Use(Operand::Move(s))),
            debugging(read(s), false),
            Statement::Release(t),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, s, Rule::Read);
}

/// A `panic` waives only rule 4.
#[test]
fn read_after_move_before_a_panic() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    let m = b.local("m", Type::STRING);
    b.block(
        vec![literal(s), Statement::Release(s), show(read(s)), literal(m)],
        Terminator::Panic {
            message: Operand::Move(m),
            span: Span::new(0, 0),
        },
    );
    rejects(&b.finish(), 0, s, Rule::Read);
}

#[test]
fn borrowed_binding_outlives_its_scrutinee() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    let x = b.local("x", Type::STRING);
    b.owner(x, s);
    b.block(
        vec![
            fresh(s),
            borrow(x, s),
            Statement::Release(s),
            Statement::End(x),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, x, Rule::Borrow);
}

/// A value made in each iteration and never released reaches the loop head owned, and the next
/// assignment breaks rule 5.
#[test]
fn leak_on_a_loop_back_edge() {
    let mut b = Builder::new("f");
    let c = b.param("c", Type::BOOL);
    let s = b.local("s", Type::STRING);
    b.scope(s, BlockId(1));
    b.block(vec![], goto(1));
    b.block(vec![fresh(s)], branch(c, 1, 2));
    b.block(vec![Statement::Release(s)], ret());
    rejects(&b.finish(), 1, s, Rule::Assign);
}

#[test]
fn owned_and_empty_join_then_release() {
    let mut b = Builder::new("f");
    let c = b.param("c", Type::BOOL);
    let s = b.local("s", Type::STRING);
    b.block(vec![], branch(c, 1, 2));
    b.block(vec![fresh(s)], goto(3));
    b.block(vec![], goto(3));
    b.block(vec![Statement::Release(s)], ret());
    rejects(&b.finish(), 3, s, Rule::Consume);
}

#[test]
fn assignment_to_an_owned_local() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    b.block(vec![fresh(s), fresh(s), Statement::Release(s)], ret());
    rejects(&b.finish(), 0, s, Rule::Assign);
}

#[test]
fn copy_never_released() {
    let mut b = Builder::new("f");
    let p = b.param("p", Type::STRING);
    let t = b.local("t", Type::STRING);
    b.block(
        vec![assign(t, Rvalue::Copy(whole(p))), Statement::Release(p)],
        ret(),
    );
    rejects(&b.finish(), 0, t, Rule::Return);
}

/// `f(a[0], move a)`: the first operand reads `a` in place, and the second moves it.
#[test]
fn borrowed_operand_whose_owner_a_later_sibling_consumes() {
    let mut b = Builder::new("f");
    let a = b.param("a", Type::array(Type::I64));
    b.block(
        vec![call(
            vec![Operand::Read(first(a)), Operand::Move(a)],
            vec![false, false],
        )],
        ret(),
    );
    rejects(&b.finish(), 0, a, Rule::Borrow);
}

/// `f(s)` passes `s` without a copy or a move, so `f` and `s` would both own its reference.
#[test]
fn consuming_argument_read_in_place() {
    let mut b = Builder::new("f");
    let s = b.param("s", Type::STRING);
    b.block(
        vec![call(vec![read(s)], vec![false]), Statement::Release(s)],
        ret(),
    );
    rejects(&b.finish(), 0, s, Rule::Consume);
}

/// `a[0] = s` stores `s` without a copy or a move.
#[test]
fn stored_value_read_in_place_should_be_rejected() {
    let mut b = Builder::new("f");
    let a = b.param("a", Type::array(Type::STRING));
    let s = b.param("s", Type::STRING);
    let old = b.local("old", Type::STRING);
    b.block(
        vec![
            Statement::Take {
                dest: old,
                place: first(a),
            },
            Statement::Store {
                place: first(a),
                value: read(s),
                reuse: None,
            },
            Statement::Release(old),
            Statement::Release(s),
            Statement::Release(a),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, s, Rule::Consume);
}

/// A push writes its place as a store does: a local that moved out holds nothing to push onto.
#[test]
fn push_onto_a_moved_out_local_should_be_rejected() {
    let mut b = Builder::new("f");
    let a = b.param("a", Type::array(Type::STRING));
    let t = b.local("t", Type::array(Type::STRING));
    let s = b.local("s", Type::STRING);
    b.block(
        vec![
            assign(t, Rvalue::Use(Operand::Move(a))),
            literal(s),
            pushing(whole(a), Operand::Move(s)),
            Statement::Release(t),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, a, Rule::Read);
}

/// A push consumes its value, as a store does: the value is gone after it.
#[test]
fn read_of_the_pushed_value_after_the_push_should_be_rejected() {
    let mut b = Builder::new("f");
    let a = b.param("a", Type::array(Type::STRING));
    let s = b.local("s", Type::STRING);
    b.block(
        vec![
            literal(s),
            pushing(whole(a), Operand::Move(s)),
            show(read(s)),
            Statement::Release(a),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, s, Rule::Read);
}

/// A push writes a borrowed array, which holds no count, so a shared block would be written.
#[test]
fn push_onto_a_borrowed_array_should_be_rejected() {
    let mut b = Builder::new("f");
    let a = b.param("a", Type::array(Type::STRING));
    let s = b.local("s", Type::STRING);
    let c = b.local("c", Type::array(Type::STRING));
    b.block(
        vec![
            assign(c, Rvalue::Borrow(whole(a))),
            literal(s),
            pushing(whole(c), Operand::Move(s)),
            Statement::End(c),
            Statement::Release(a),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, c, Rule::WriteBorrowed);
}

/// `a[0] = t` with the old element taken and never released.
#[test]
fn store_whose_taken_old_value_is_never_released_should_be_rejected() {
    let mut b = Builder::new("f");
    let a = b.param("a", Type::array(Type::STRING));
    let t = b.local("t", Type::STRING);
    let old = b.local("old", Type::STRING);
    b.block(
        vec![
            literal(t),
            Statement::Take {
                dest: old,
                place: first(a),
            },
            Statement::Store {
                place: first(a),
                value: Operand::Move(t),
                reuse: None,
            },
            Statement::Release(a),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, old, Rule::Return);
}

#[test]
fn take_with_no_store() {
    let mut b = Builder::new("f");
    let a = b.param("a", Type::array(Type::STRING));
    let old = b.local("old", Type::STRING);
    b.block(
        vec![
            Statement::Take {
                dest: old,
                place: first(a),
            },
            Statement::Release(old),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, a, Rule::Take);
}

/// A `None` stored into `a[0]` counts whatever its depth, and for an optional of a counted enum
/// too: on a `[string??]` or a `[F?]`, for an `F` that holds a `string`, the store needs a `take`
/// of the old element, which then certifies once the taken value is released.
#[test]
fn nested_or_enum_none_stored_should_need_a_take() {
    let f = Type::intern(TypeKind::Enum(EnumId(0), TypeArgs::NONE));
    for element in [
        Type::optional(Type::optional(Type::STRING)),
        Type::optional(f),
    ] {
        let none = |a| Statement::Store {
            place: first(a),
            value: Operand::Const(Const::None {
                ty: element,
                counted: true,
            }),
            reuse: None,
        };
        let mut b = Builder::new("f");
        let a = b.param("a", Type::array(element));
        b.block(vec![none(a), Statement::Release(a)], ret());
        rejects(&b.finish(), 0, a, Rule::Take);
        let mut b = Builder::new("f");
        let a = b.param("a", Type::array(element));
        let old = b.local("old", element);
        b.function.locals[old.0].counted = true;
        b.block(
            vec![
                Statement::Take {
                    dest: old,
                    place: first(a),
                },
                none(a),
                Statement::Release(old),
                Statement::Release(a),
            ],
            ret(),
        );
        assert_eq!(certify(&b.finish()), Ok(()), "{element:?}");
    }
}

#[test]
fn two_stores_after_one_take_should_be_rejected() {
    let mut b = Builder::new("f");
    let a = b.param("a", Type::array(Type::STRING));
    let t = b.local("t", Type::STRING);
    let u = b.local("u", Type::STRING);
    let old = b.local("old", Type::STRING);
    let store = |value| Statement::Store {
        place: first(a),
        value: Operand::Move(value),
        reuse: None,
    };
    b.block(
        vec![
            literal(t),
            literal(u),
            Statement::Take {
                dest: old,
                place: first(a),
            },
            store(t),
            store(u),
            Statement::Release(old),
            Statement::Release(a),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, a, Rule::Take);
}

/// The guard reads its bindings, and its `break` ends them before it leaves the loop.
#[test]
fn break_inside_a_guard() {
    let program = certifies(
        "enum P {\n    Two(string, string)\n    Zero\n}\n\
         fn g(ps: [P], c: bool) -> i64 {\n    for p in ps {\n        match p {\n            Two(x, y) if (if c { break } else { true }) => print(x)\n            _ => print(0)\n        }\n    }\n    0\n}",
    );
    let g = &program.functions[0];
    assert!(g.blocks.iter().any(|block| {
        block
            .stmts
            .iter()
            .any(|stmt| matches!(stmt, Statement::End(local) if *local == named(g, "x")))
    }));
}

/// `break outer` from a `loop` in a guard ends the guard's bindings, which the outer loop's frame
/// holds no part of: the `loop`'s own frame starts inside the guard, so ending only what that
/// frame holds would leave `x` and `y` borrowed past the edge.
#[test]
fn labeled_break_from_guard_ends_its_borrows() {
    let program = certifies(
        "enum P {\n    Two(string, string)\n    Zero\n}\n\
         fn g(ps: [P], c: bool) -> i64 {\n    outer: for q in ps {\n        for p in ps {\n            match p {\n                Two(x, y) if (loop { if c { break outer }; break true }) => print(x)\n                _ => print(0)\n            }\n        }\n    }\n    0\n}",
    );
    let g = &program.functions[0];
    let (x, y) = (named(g, "x"), named(g, "y"));
    // The `break outer` edge ends both bindings and leaves both loops.
    assert!(g.blocks.iter().any(|block| {
        matches!(block.stmts.as_slice(),
            [Statement::End(first), Statement::End(second), ..] if (*first, *second) == (x, y))
            && matches!(block.term, Terminator::Goto(to) if !g.loops[0].blocks.contains(&to))
    }));
}

/// `break outer` in an argument releases the arguments already evaluated: the first `make()`.
#[test]
fn jump_out_of_half_built_call() {
    let program = certifies(
        "fn make() -> string { \"m\" }\n\
         fn g(a: string, b: string) {}\n\
         fn f(c: bool, xs: [i64]) {\n    outer: for x in xs {\n        for y in xs {\n            g(make(), { if c { break outer }; make() })\n        }\n    }\n}",
    );
    let f = &program.functions[2];
    assert_eq!(f.name, "f");
    // The block that holds the first `make()` branches on `c`; its `then` releases that result
    // and leaves both loops.
    let (first, then) = f
        .blocks
        .iter()
        .find_map(|block| match (block.stmts.last(), &block.term) {
            (
                Some(Statement::Assign {
                    dest: Some(dest),
                    value: Rvalue::Call { .. },
                }),
                Terminator::Branch { then, .. },
            ) => Some((*dest, *then)),
            _ => None,
        })
        .expect("the first argument's call should end the block that branches on `c`");
    let then = &f.blocks[then.0];
    assert!(
        then.stmts
            .iter()
            .any(|stmt| matches!(stmt, Statement::Release(l) if *l == first)),
        "{then:?}"
    );
    assert!(matches!(then.term, Terminator::Goto(to) if !f.loops[0].blocks.contains(&to)));
}

/// The second alternative assigns `a` again, from the other field, while the first's borrow is
/// still in place: a retry keeps the binding borrowed.
#[test]
fn second_alternative_reassigns_its_binding() {
    let program = certifies(
        "enum Two {\n    Pair(string, string)\n    Single(string)\n}\n\
         fn keep(a: string) -> bool { a == \"x\" }\n\
         fn f(t: Two) -> string {\n    match t {\n        Pair(a, _) | Pair(_, a) if keep(a) => a\n        _ => \"\"\n    }\n}",
    );
    let f = &program.functions[1];
    assert_eq!(borrows(f, named(f, "a")), 2);
}

/// `order` from `tests/run/match_alternatives.sisu` with `string` fields, and an `|` of two
/// alternatives that bind one name from different fields.
#[test]
fn order_and_pair_alternatives() {
    let program = certifies(
        "enum Pair {\n    T(string, string)\n}\n\
         enum Ds {\n    D(Pair, Pair)\n    N\n}\n\
         fn see(a: string, b: string) -> bool { a == b }\n\
         fn order(d: Ds) -> string {\n    match d {\n        D(T(x, _) | T(_, x), T(y, _) | T(_, y)) if see(x, y) => \"seen\"\n        _ => \"none taken\"\n    }\n}\n\
         enum Two {\n    Pair(string, string)\n    Single(string)\n}\n\
         fn pick(t: Two) -> string {\n    match t {\n        Pair(a, _) | Pair(_, a) => a\n        Single(s) => s\n    }\n}",
    );
    let names: Vec<&str> = program.functions.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["see", "order", "pick", "main"]);
    // Each name is bound once per alternative that binds it.
    let order = &program.functions[1];
    assert_eq!(borrows(order, named(order, "x")), 2);
    assert_eq!(borrows(order, named(order, "y")), 2);
    let pick = &program.functions[2];
    assert_eq!(borrows(pick, named(pick, "a")), 2);
}

#[test]
fn read_of_a_binding_after_its_arm_fails() {
    let mut b = Builder::new("f");
    let c = b.param("c", Type::BOOL);
    let s = b.local("s", Type::STRING);
    let x = b.local("x", Type::STRING);
    b.owner(x, s);
    b.block(vec![fresh(s), borrow(x, s)], branch(c, 1, 2));
    b.block(
        vec![Statement::End(x), show(read(x)), Statement::Release(s)],
        ret(),
    );
    b.block(vec![Statement::End(x), Statement::Release(s)], ret());
    rejects(&b.finish(), 1, x, Rule::Read);
}

#[test]
fn scope_release_of_an_ended_binding() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    let x = b.local("x", Type::STRING);
    b.owner(x, s);
    b.block(
        vec![
            fresh(s),
            borrow(x, s),
            Statement::End(x),
            Statement::ScopeRelease(x),
            Statement::Release(s),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, x, Rule::Consume);
}

#[test]
fn read_between_take_and_store_should_be_rejected() {
    let mut b = Builder::new("f");
    let a = b.param("a", Type::array(Type::STRING));
    let t = b.local("t", Type::STRING);
    let old = b.local("old", Type::STRING);
    b.block(
        vec![
            literal(t),
            Statement::Take {
                dest: old,
                place: first(a),
            },
            show(read(a)),
            Statement::Store {
                place: first(a),
                value: Operand::Move(t),
                reuse: None,
            },
            Statement::Release(old),
            Statement::Release(a),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, a, Rule::Take);
}

/// `old = take a[i]; i = 1; a[i] = move t`: the store would fill an element other than the
/// one taken.
#[test]
fn index_changed_between_take_and_store_should_be_rejected() {
    let mut b = Builder::new("f");
    let a = b.param("a", Type::array(Type::STRING));
    let i = b.param("i", Type::I64);
    let t = b.local("t", Type::STRING);
    let old = b.local("old", Type::STRING);
    let at_i = Place {
        projections: vec![Projection::Index {
            index: read(i),
            span: Span::new(0, 0),
        }],
        ..whole(a)
    };
    b.block(
        vec![
            literal(t),
            Statement::Take {
                dest: old,
                place: at_i.clone(),
            },
            assign(i, Rvalue::Use(Operand::Const(Const::Int(1, Type::I64)))),
            Statement::Store {
                place: at_i,
                value: Operand::Move(t),
                reuse: None,
            },
            Statement::Release(old),
            Statement::Release(a),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, i, Rule::Take);
}

/// `old = take a[k[0]]; k[0] = 1; a[k[0]] = move t`: a store into the index's array moves the
/// address too.
#[test]
fn index_array_stored_between_take_and_store_should_be_rejected() {
    let mut b = Builder::new("f");
    let a = b.param("a", Type::array(Type::STRING));
    let k = b.param("k", Type::array(Type::I64));
    let t = b.local("t", Type::STRING);
    let old = b.local("old", Type::STRING);
    let at_k = Place {
        projections: vec![Projection::Index {
            index: Operand::Read(first(k)),
            span: Span::new(0, 0),
        }],
        ..whole(a)
    };
    b.block(
        vec![
            literal(t),
            Statement::Take {
                dest: old,
                place: at_k.clone(),
            },
            Statement::Store {
                place: first(k),
                value: Operand::Const(Const::Int(1, Type::I64)),
                reuse: None,
            },
            Statement::Store {
                place: at_k,
                value: Operand::Move(t),
                reuse: None,
            },
            Statement::Release(old),
            Statement::Release(k),
            Statement::Release(a),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, k, Rule::Take);
}

/// `x` is borrowed on one path into `bb3` and empty on the other; `read` reads it there.
fn borrowed_or_empty(read_it: bool) -> (Function, LocalId) {
    let mut b = Builder::new("f");
    let c = b.param("c", Type::BOOL);
    let s = b.local("s", Type::STRING);
    let x = b.local("x", Type::STRING);
    b.owner(x, s);
    b.block(vec![fresh(s)], branch(c, 1, 2));
    b.block(vec![borrow(x, s)], goto(3));
    b.block(vec![], goto(3));
    let mut join = vec![Statement::End(x), Statement::Release(s)];
    if read_it {
        join.insert(0, show(read(x)));
    }
    b.block(join, ret());
    (b.finish(), x)
}

#[test]
fn borrowed_or_empty_then_read() {
    let (f, x) = borrowed_or_empty(true);
    rejects(&f, 3, x, Rule::Read);
}

#[test]
fn borrowed_or_empty_left_unread() {
    assert_eq!(certify(&borrowed_or_empty(false).0), Ok(()));
}

/// Three predecessors carry `x` borrowed, empty and owned into a `release? x`. `order[k]` is
/// where the predecessor of kind `k` sits among `bb1` to `bb3`. With `intermediate`, the
/// borrowed and the empty one meet in a join of their own first.
fn three_way_join(order: [usize; 3], intermediate: bool) -> (Function, BlockId, LocalId) {
    let mut b = Builder::new("f");
    let n = b.param("n", Type::I64);
    let s = b.local("s", Type::STRING);
    let x = b.local("x", Type::STRING);
    b.owner(x, s);
    b.block(
        vec![fresh(s)],
        Terminator::SwitchValue {
            operand: read(n),
            arms: vec![
                (Const::Int(0, Type::I64), BlockId(1)),
                (Const::Int(1, Type::I64), BlockId(2)),
            ],
            otherwise: Some(BlockId(3)),
        },
    );
    let (inner, outer) = if intermediate { (4, 5) } else { (4, 4) };
    for at in 0..3 {
        let kind = order
            .iter()
            .position(|&o| o == at)
            .expect("`order` should be a permutation");
        let (stmts, to) = match kind {
            0 => (vec![borrow(x, s)], inner),
            1 => (vec![], inner),
            _ => (vec![fresh(x)], outer),
        };
        b.block(stmts, goto(to));
    }
    if intermediate {
        b.block(vec![], goto(outer));
    }
    let join = b.block(
        vec![Statement::ScopeRelease(x), Statement::Release(s)],
        ret(),
    );
    (b.finish(), join, x)
}

/// The verdict at a join does not depend on the order of its predecessors, or on a join
/// between them.
#[test]
fn join_of_borrowed_empty_and_owned() {
    let orders = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    for intermediate in [false, true] {
        for order in orders {
            let (f, join, x) = three_way_join(order, intermediate);
            assert_eq!(
                certify(&f),
                Err(Violation {
                    block: join,
                    local: x,
                    rule: Rule::Consume
                }),
                "{order:?}, intermediate {intermediate}"
            );
        }
    }
}

/// `let x = a(); loop { read x }`: the loop head's back edge starts unreached, so `x` is owned
/// there and never maybe-empty.
#[test]
fn read_in_a_loop_of_a_local_assigned_before() {
    let mut b = Builder::new("f");
    let x = b.local("x", Type::STRING);
    b.block(vec![fresh(x)], goto(1));
    b.block(vec![show(read(x))], goto(1));
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// `Two(x, 1)`: the pattern binds `x`, then its literal test fails, and the failure
/// edge ends `x`.
#[test]
fn pattern_fails_after_a_binding() {
    let program = certifies(
        "enum P {\n    Two(string, i64)\n    Zero\n}\n\
         fn f(p: P) -> string {\n    match p {\n        Two(x, 1) => x\n        _ => \"\"\n    }\n}",
    );
    let f = &program.functions[0];
    let x = named(f, "x");
    // The block that binds `x` tests the literal, and its failure edge ends `x`.
    assert!(f.blocks.iter().any(|block| {
        block.stmts.iter().any(|stmt| {
            matches!(stmt, Statement::Assign { dest: Some(dest), value: Rvalue::Borrow(_) } if *dest == x)
        }) && matches!(block.term, Terminator::SwitchValue { otherwise: Some(to), .. } if starts_with_end(f, to, x))
    }));
}

#[test]
fn alternative_with_a_guard() {
    let program = certifies(
        "enum E {\n    S(string)\n    T(string)\n}\n\
         fn h(e: E, c: bool) -> i64 {\n    match e {\n        S(x) | T(x) if c => 1\n        _ => 0\n    }\n}",
    );
    let h = &program.functions[0];
    let x = named(h, "x");
    assert_eq!(borrows(h, x), 2);
    // The guard's failure edge retries the next alternative, and after the last it ends `x`.
    assert!(h.blocks.iter().any(|block| {
        matches!(block.term, Terminator::Branch { else_, .. } if matches!(
            h.blocks[else_.0].term,
            Terminator::SwitchValue { otherwise: Some(to), .. } if starts_with_end(h, to, x)
        ))
    }));
}

/// `s` enters the loop owned; each iteration releases what it may hold, reassigns it and moves
/// it, so the head joins owned and empty and the `release?` accepts that.
#[test]
fn local_enters_a_loop_owned_then_is_reassigned_and_moved() {
    let mut b = Builder::new("f");
    let c = b.param("c", Type::BOOL);
    let s = b.local("s", Type::STRING);
    b.block(vec![fresh(s)], goto(1));
    b.block(vec![], branch(c, 2, 3));
    b.block(
        vec![
            Statement::ScopeRelease(s),
            fresh(s),
            call(vec![Operand::Move(s)], vec![false]),
        ],
        goto(1),
    );
    b.block(vec![Statement::ScopeRelease(s)], ret());
    assert_eq!(certify(&b.finish()), Ok(()));
}

// The brief's own cases.

#[test]
fn borrow_not_ended_across_blocks() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    let x = b.local("x", Type::STRING);
    b.owner(x, s);
    b.block(vec![literal(s), borrow(x, s)], goto(1));
    b.block(vec![Statement::Release(s)], ret());
    rejects(&b.finish(), 1, x, Rule::Borrow);
}

/// `a[0] = 1` on an `[i64]`: an uncounted element holds no reference to take.
#[test]
fn scalar_store_should_need_no_take() {
    let mut b = Builder::new("f");
    let a = b.param("a", Type::array(Type::I64));
    b.block(
        vec![
            Statement::Store {
                place: first(a),
                value: Operand::Const(Const::Int(1, Type::I64)),
                reuse: None,
            },
            Statement::Release(a),
        ],
        ret(),
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// `a[0] = None` on an array of optional strings, objects or arrays overwrites the element's
/// reference, so it needs a `take`.
#[test]
fn none_stored_with_no_take_should_be_rejected() {
    for payload in [
        Type::STRING,
        Type::intern(TypeKind::Struct(StructId(0), TypeArgs::NONE)),
        Type::array(Type::I64),
    ] {
        let mut b = Builder::new("f");
        let a = b.param("a", Type::array(Type::optional(payload)));
        b.block(
            vec![
                Statement::Store {
                    place: first(a),
                    value: Operand::Const(Const::None {
                        ty: Type::optional(payload),
                        counted: true,
                    }),
                    reuse: None,
                },
                Statement::Release(a),
            ],
            ret(),
        );
        assert_eq!(
            certify(&b.finish()),
            Err(Violation {
                block: BlockId(0),
                local: a,
                rule: Rule::Take
            }),
            "{payload:?}"
        );
    }
}

/// The tag test fails before the arm assigns its binding, and the failure edge ends it.
#[test]
fn end_of_an_unassigned_binding() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    let x = b.local("x", Type::STRING);
    b.owner(x, s);
    b.block(
        vec![fresh(s)],
        Terminator::SwitchTag {
            place: whole(s),
            arms: vec![(0, BlockId(1))],
            otherwise: Some(BlockId(2)),
        },
    );
    b.block(
        vec![
            borrow(x, s),
            commit(x),
            Statement::ScopeRelease(s),
            Statement::Release(x),
        ],
        ret(),
    );
    b.block(vec![Statement::End(x), Statement::ScopeRelease(s)], ret());
    assert_eq!(certify(&b.finish()), Ok(()));
}

#[test]
fn end_of_an_owned_binding() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    let x = b.local("x", Type::STRING);
    b.owner(x, s);
    b.block(
        vec![
            fresh(s),
            borrow(x, s),
            commit(x),
            Statement::Release(s),
            Statement::End(x),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, x, Rule::End);
}

/// The `return` arm of Task 2's program, with the binding's release, which elaboration made a
/// plain `release` since `c` is owned there, taken off its edge.
#[test]
fn committed_binding_released_on_every_exit() {
    let src = include_str!("../../../tests/run/committed_binding_leaves_loop_once.sisu");
    let mut program = certifies(src);
    let walk = program
        .functions
        .iter_mut()
        .find(|f| f.name == "walk")
        .expect("the program should have `walk`");
    let c = named(walk, "c");
    let exit = walk
        .blocks
        .iter()
        .position(|block| {
            matches!(block.term, Terminator::Return(_))
                && block
                    .stmts
                    .iter()
                    .any(|stmt| matches!(stmt, Statement::Release(local) if *local == c))
        })
        .expect("the `return` arm should release `c` on its way out");
    walk.blocks[exit]
        .stmts
        .retain(|stmt| !matches!(stmt, Statement::Release(local) if *local == c));
    rejects(walk, exit, c, Rule::Return);
}

/// Hand-built: the lowering releases a fresh value before the back edge, so no source program
/// leaks on it.
#[test]
fn leak_on_the_back_edge_of_an_endless_loop() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    b.scope(s, BlockId(1));
    b.block(vec![], goto(1));
    b.block(vec![fresh(s)], goto(1));
    b.add_loop(BlockId(0), BlockId(1), vec![BlockId(1)]);
    rejects(&b.finish(), 1, s, Rule::Assign);
}

/// `bb0: branch c bb1 bb2`, `bb1: s = call fresh(); goto bb2`, `bb2: goto bb0`, with `s`
/// scoped to `bb1`: it leaves its scope owned.
fn branch_of_an_endless_loop(recorded: bool) -> (Function, LocalId) {
    let mut b = Builder::new("f");
    let c = b.param("c", Type::BOOL);
    let s = b.local("s", Type::STRING);
    b.scope(s, BlockId(1));
    b.block(vec![], branch(c, 1, 2));
    b.block(vec![fresh(s)], goto(2));
    b.block(vec![], goto(0));
    if recorded {
        // The entry falls into the loop, so it is its own pre-header.
        b.add_loop(
            BlockId(0),
            BlockId(0),
            vec![BlockId(0), BlockId(1), BlockId(2)],
        );
    }
    (b.finish(), s)
}

#[test]
fn leak_from_a_branch_of_an_endless_loop() {
    let (f, s) = branch_of_an_endless_loop(true);
    rejects(&f, 1, s, Rule::Escape);
}

/// The certifier finds the cycle by itself: `Function::loops` serves only the hoist.
#[test]
fn leak_round_an_unrecorded_cycle() {
    let (f, s) = branch_of_an_endless_loop(false);
    assert!(f.loops.is_empty());
    rejects(&f, 1, s, Rule::Escape);
}

/// The spec's `unwrap`: the `Some` edge moves the payload out, and the `None` edge leaves the
/// optional empty.
#[test]
fn ifsome_certifies() {
    let program =
        certifies("fn unwrap(p: string?) -> string { if let q = p { q } else { \"none\" } }");
    let unwrap = &program.functions[0];
    let presence = unwrap
        .blocks
        .iter()
        .filter(|block| matches!(block.term, Terminator::IfPresent { .. }))
        .count();
    assert_eq!(presence, 1);
}

#[test]
fn unreachable_code_certifies() {
    let program = certifies(UNREACHABLE_CODE);
    assert_eq!(program.functions.len(), 6);
}

/// `owners[b] = s`, `owners[c] = b`: `c`'s root is `s`. `releases_root` releases `s` while
/// `c` is still borrowed.
fn borrow_chain(releases_root: bool) -> (Function, LocalId) {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    let x = b.local("b", Type::STRING);
    let c = b.local("c", Type::STRING);
    b.owner(x, s);
    b.owner(c, x);
    let ends = if releases_root {
        [Statement::End(x), Statement::Release(s), Statement::End(c)]
    } else {
        [Statement::End(c), Statement::End(x), Statement::Release(s)]
    };
    let mut stmts = vec![fresh(s), borrow(x, s), borrow(c, x)];
    stmts.extend(ends);
    b.block(stmts, ret());
    (b.finish(), c)
}

#[test]
fn borrow_chain_root_released() {
    let (f, c) = borrow_chain(true);
    rejects(&f, 0, c, Rule::Borrow);
}

#[test]
fn borrow_chain_root_live() {
    assert_eq!(certify(&borrow_chain(false).0), Ok(()));
}

// Rule 3's other clauses: a write to a borrow's root ends it, and so does a clobber when it
// borrows through a field or an element.

/// `local.0`, a struct field.
fn field(local: LocalId) -> Place {
    Place {
        projections: vec![Projection::StructField { index: 0 }],
        ..whole(local)
    }
}

/// `local.0`, a field that is not `mut`.
fn fixed(local: LocalId) -> Place {
    Place {
        projections: vec![Projection::StructField { index: 0 }],
        ..whole(local)
    }
}

/// `place = 1`: a store of no reference, with no `take`.
fn store_int(place: Place) -> Statement {
    Statement::Store {
        place,
        value: Operand::Const(Const::Int(1, Type::I64)),
        reuse: None,
    }
}

fn object() -> Type {
    Type::intern(TypeKind::Struct(StructId(0), TypeArgs::NONE))
}

/// `b = borrow xs` in one block, then `make_unique xs` and a read of `b` in the next: the
/// write comes before `b`'s first mention in its block, while `b` is borrowed on entry.
#[test]
fn borrow_should_end_by_a_write_before_its_first_mention_in_a_block() {
    let mut b = Builder::new("f");
    let xs = b.param("xs", Type::array(Type::I64));
    let x = b.local("b", Type::array(Type::I64));
    b.owner(x, xs);
    b.block(vec![assign(x, Rvalue::Borrow(whole(xs)))], goto(1));
    b.block(
        vec![
            make_unique(whole(xs)),
            show(read(x)),
            Statement::End(x),
            Statement::Release(xs),
        ],
        ret(),
    );
    rejects(&b.finish(), 1, x, Rule::Borrow);
}

/// `b = borrow xs`, then `make_unique xs` or `xs[0] = 1`, then a read of `b`: copy-on-write
/// may give `xs` a new buffer and release the one `b` reads.
#[test]
fn borrow_should_end_by_a_write_to_its_root() {
    for store in [false, true] {
        let label = if store { "xs[0] = 1" } else { "make_unique xs" };
        let mut b = Builder::new("f");
        let xs = b.param("xs", Type::array(Type::I64));
        let x = b.local("b", Type::array(Type::I64));
        b.owner(x, xs);
        let write = if store {
            store_int(first(xs))
        } else {
            make_unique(whole(xs))
        };
        b.block(
            vec![
                assign(x, Rvalue::Borrow(whole(xs))),
                write,
                show(read(x)),
                Statement::End(x),
                Statement::Release(xs),
            ],
            ret(),
        );
        assert_eq!(
            certify(&b.finish()),
            Err(Violation {
                block: BlockId(0),
                local: x,
                rule: Rule::Borrow
            }),
            "{label}"
        );
    }
}

/// `b = borrow xs[0]`, then a call, which can replace the element.
#[test]
fn borrow_through_an_element_is_ended_by_a_call() {
    let mut b = Builder::new("f");
    let xs = b.param("xs", Type::array(Type::STRING));
    let x = b.local("b", Type::STRING);
    b.owner(x, xs);
    b.block(
        vec![
            assign(x, Rvalue::Borrow(first(xs))),
            call(vec![], vec![]),
            show(read(x)),
            Statement::End(x),
            Statement::Release(xs),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, x, Rule::Borrow);
}

/// `call` with a `quiet` callee.
fn quiet_call() -> Statement {
    Statement::Assign {
        dest: None,
        value: Rvalue::Call {
            func: FuncId(0),
            args: Vec::new(),
            borrowed: Vec::new(),
            span: Span::new(0, 0),
            quiet: true,
        },
    }
}

/// The borrow of `borrow_through_an_element_is_ended_by_a_call` across a call of a quiet
/// function, which replaces no element: the certifier accepts it.
#[test]
fn borrow_through_an_element_should_survive_a_quiet_call() {
    let mut b = Builder::new("f");
    let xs = b.param("xs", Type::array(Type::STRING));
    let x = b.local("b", Type::STRING);
    b.owner(x, xs);
    b.block(
        vec![
            assign(x, Rvalue::Borrow(first(xs))),
            quiet_call(),
            show(read(x)),
            Statement::End(x),
            Statement::Release(xs),
        ],
        ret(),
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// `n` borrows of `xs` start and end, then `n` writes to `xs` follow, then the same locals
/// borrow `xs` again. No borrow is live across a write, and each region tests the writes with
/// one query per gap between its events, so the reads grow near linearly with `n`.
#[test]
fn certify_should_read_root_kills_across_ended_borrows_linearly() {
    let reads = |n: usize| {
        let mut b = Builder::new("f");
        let xs = b.param("xs", Type::array(Type::I64));
        let locals: Vec<_> = (0..n)
            .map(|i| {
                let x = b.local(&format!("b_{i}"), Type::array(Type::I64));
                b.owner(x, xs);
                x
            })
            .collect();
        let mut stmts = Vec::new();
        for &x in &locals {
            stmts.extend([assign(x, Rvalue::Borrow(whole(xs))), Statement::End(x)]);
        }
        stmts.extend((0..n).map(|_| make_unique(whole(xs))));
        for &x in &locals {
            stmts.extend([assign(x, Rvalue::Borrow(whole(xs))), Statement::End(x)]);
        }
        stmts.push(Statement::Release(xs));
        b.block(stmts, ret());
        READS.set(0);
        assert_eq!(certify(&b.finish()), Ok(()));
        READS.get()
    };
    assert_near_linear(reads(100), reads(200), reads(300));
}

/// `b = borrow xs`, `make_unique xs`, `show b`: the write to the root lies between two events
/// of the region, so the query for that gap finds it.
#[test]
fn certify_should_reject_a_root_write_between_two_events_of_a_borrow() {
    let mut b = Builder::new("f");
    let xs = b.param("xs", Type::array(Type::I64));
    let x = b.local("b", Type::array(Type::I64));
    b.owner(x, xs);
    b.block(
        vec![
            assign(x, Rvalue::Borrow(whole(xs))),
            make_unique(whole(xs)),
            show(read(x)),
            Statement::End(x),
            Statement::Release(xs),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, x, Rule::Borrow);
}

/// `b = borrow xs`, then `release xs` as the last statement: the write lies after the
/// region's last event, so the test after the loop finds it.
#[test]
fn certify_should_reject_a_root_write_after_the_last_event_of_a_borrow() {
    let mut b = Builder::new("f");
    let xs = b.param("xs", Type::array(Type::I64));
    let x = b.local("b", Type::array(Type::I64));
    b.owner(x, xs);
    b.block(
        vec![assign(x, Rvalue::Borrow(whole(xs))), Statement::Release(xs)],
        ret(),
    );
    rejects(&b.finish(), 0, x, Rule::Borrow);
}

/// `u = borrow t` with `t = borrow xs[0]`: `u` reads the element too, so a call after `t` ends
/// still ends `u`.
#[test]
fn chain_member_keeps_its_heads_clobbers() {
    let mut b = Builder::new("f");
    let xs = b.param("xs", Type::array(Type::STRING));
    let t = b.local("t", Type::STRING);
    let u = b.local("u", Type::STRING);
    b.owner(t, xs);
    b.owner(u, xs);
    b.block(
        vec![
            assign(t, Rvalue::Borrow(first(xs))),
            assign(u, Rvalue::Borrow(whole(t))),
            Statement::End(t),
            call(vec![], vec![]),
            show(read(u)),
            Statement::End(u),
            Statement::Release(xs),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, u, Rule::Borrow);
}

/// `b = borrow xs[0]`, then a call at the end of `bb0`, and the read in `bb1`: the gap after
/// `b`'s last event in `bb0` holds the call.
#[test]
fn clobber_after_the_last_event_of_a_block() {
    let mut b = Builder::new("f");
    let xs = b.param("xs", Type::array(Type::STRING));
    let x = b.local("b", Type::STRING);
    b.owner(x, xs);
    b.block(
        vec![assign(x, Rvalue::Borrow(first(xs))), call(vec![], vec![])],
        goto(1),
    );
    b.block(
        vec![show(read(x)), Statement::End(x), Statement::Release(xs)],
        ret(),
    );
    rejects(&b.finish(), 0, x, Rule::Borrow);
}

/// `b = borrow xs[0]` in `bb0`, a call in `bb1`, which does not mention `b`, and the read in
/// `bb2`: `bb0` covers `bb1`, so the call is found there.
#[test]
fn clobber_in_a_covered_block() {
    let mut b = Builder::new("f");
    let xs = b.param("xs", Type::array(Type::STRING));
    let x = b.local("b", Type::STRING);
    b.owner(x, xs);
    b.block(vec![assign(x, Rvalue::Borrow(first(xs)))], goto(1));
    b.block(vec![call(vec![], vec![])], goto(2));
    b.block(
        vec![show(read(x)), Statement::End(x), Statement::Release(xs)],
        ret(),
    );
    rejects(&b.finish(), 1, x, Rule::Borrow);
}

/// `p.0 = 1` stores no reference, so it frees nothing a borrow of `o.0` reads.
#[test]
fn borrow_through_a_field_survives_an_uncounted_store() {
    let mut b = Builder::new("f");
    let o = b.param("o", object());
    let p = b.param("p", object());
    let x = b.local("b", Type::STRING);
    b.owner(x, o);
    b.block(
        vec![
            assign(x, Rvalue::Borrow(field(o))),
            store_int(field(p)),
            show(read(x)),
            Statement::End(x),
            Statement::Release(o),
            Statement::Release(p),
        ],
        ret(),
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// A `match` binding borrows a payload of its scrutinee, which no call can replace.
#[test]
fn borrow_through_a_payload_survives_a_call() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    let x = b.local("b", Type::STRING);
    b.owner(x, s);
    b.block(
        vec![
            fresh(s),
            borrow(x, s),
            call(vec![], vec![]),
            show(read(x)),
            Statement::End(x),
            Statement::Release(s),
        ],
        ret(),
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// A call cannot replace a whole local it is not handed.
#[test]
fn borrow_of_a_whole_local_survives_a_call() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    let x = b.local("b", Type::STRING);
    b.owner(x, s);
    b.block(
        vec![
            fresh(s),
            assign(x, Rvalue::Borrow(whole(s))),
            call(vec![], vec![]),
            show(read(x)),
            Statement::End(x),
            Statement::Release(s),
        ],
        ret(),
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// The counted-store case above, with the borrow through a field that is not `mut`. The borrow's
/// place decides stability, whatever field the store writes: no store can replace the field the
/// borrow reads, so the store does not end the borrow.
#[test]
fn borrow_through_a_fixed_field_should_survive_a_counted_store() {
    let mut b = Builder::new("f");
    let o = b.param("o", object());
    let p = b.param("p", object());
    let x = b.local("b", Type::STRING);
    let value = b.local("s", Type::STRING);
    let old = b.local("_t", Type::STRING);
    b.owner(x, o);
    b.block(
        vec![
            fresh(value),
            Statement::Take {
                dest: old,
                place: fixed(p),
            },
            assign(x, Rvalue::Borrow(fixed(o))),
            Statement::Store {
                place: fixed(p),
                value: Operand::Move(value),
                reuse: None,
            },
            Statement::Release(old),
            show(read(x)),
            Statement::End(x),
            Statement::Release(o),
            Statement::Release(p),
        ],
        ret(),
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// `b = borrow o.0` with `o.0` not `mut`: a call cannot replace the field.
#[test]
fn borrow_through_a_fixed_field_survives_a_call() {
    let mut b = Builder::new("f");
    let o = b.param("o", object());
    let x = b.local("b", Type::STRING);
    b.owner(x, o);
    b.block(
        vec![
            assign(x, Rvalue::Borrow(fixed(o))),
            call(vec![], vec![]),
            show(read(x)),
            Statement::End(x),
            Statement::Release(o),
        ],
        ret(),
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// `s = borrow o.0`, an optional field that is not `mut`, then `b = borrow (s as some)`: both
/// steps are stable, so a call ends neither borrow. `o` is a borrowed parameter, as `self` is in
/// `self.left?.check()`.
#[test]
fn borrow_through_a_some_survives_a_call() {
    let mut b = Builder::new("f");
    let o = b.param("o", object());
    b.borrowed(o);
    let s = b.local("s", Type::optional(object()));
    let x = b.local("b", object());
    b.owner(s, o);
    b.owner(x, s);
    b.block(
        vec![
            assign(s, Rvalue::Borrow(fixed(o))),
            assign(
                x,
                Rvalue::Borrow(Place {
                    projections: vec![Projection::Some],
                    ..whole(s)
                }),
            ),
            call(vec![], vec![]),
            show(read(x)),
            Statement::End(x),
            Statement::End(s),
        ],
        ret(),
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

// Borrowed parameters, and the arguments a call borrows.

/// `p` is borrowed from the caller for the whole body, so it may reach `return` borrowed.
#[test]
fn borrowed_parameter_reaches_return_borrowed() {
    let mut b = Builder::new("f");
    let p = b.param("p", Type::array(Type::I64));
    b.borrowed(p);
    b.block(vec![show(read(p))], ret());
    assert_eq!(certify(&b.finish()), Ok(()));
}

#[test]
fn scope_release_of_a_borrowed_parameter_is_rejected() {
    let mut b = Builder::new("f");
    let p = b.param("p", Type::array(Type::I64));
    b.borrowed(p);
    b.block(vec![Statement::ScopeRelease(p)], ret());
    rejects(&b.finish(), 0, p, Rule::Consume);
}

#[test]
fn move_of_a_borrowed_parameter_is_rejected() {
    let mut b = Builder::new("f");
    let p = b.param("p", Type::array(Type::I64));
    b.borrowed(p);
    let t = b.local("t", Type::array(Type::I64));
    b.block(
        vec![
            assign(t, Rvalue::Use(Operand::Move(p))),
            Statement::Release(t),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, p, Rule::Consume);
}

/// A move into a borrowed position hands nothing on: `t` is still owned at `return`.
#[test]
fn move_into_a_borrowed_position_leaks() {
    let mut b = Builder::new("f");
    let t = b.local("t", Type::array(Type::I64));
    b.block(
        vec![fresh(t), call(vec![Operand::Move(t)], vec![true])],
        ret(),
    );
    rejects(&b.finish(), 0, t, Rule::Return);
}

#[test]
fn read_at_a_borrowed_position_is_accepted() {
    let mut b = Builder::new("f");
    let t = b.local("t", Type::array(Type::I64));
    b.block(
        vec![
            fresh(t),
            call(vec![read(t)], vec![true]),
            Statement::Release(t),
        ],
        ret(),
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// An owned position consumes its argument, and a read in place hands on a reference `t` keeps.
#[test]
fn read_at_an_owned_position_is_rejected() {
    let mut b = Builder::new("f");
    let t = b.local("t", Type::array(Type::I64));
    b.block(vec![fresh(t), call(vec![read(t)], vec![false])], ret());
    rejects(&b.finish(), 0, t, Rule::Consume);
}

/// The certifier reads mir after the ownership pass, where no `use` is left: one there is a bug.
#[test]
#[should_panic(expected = "the ownership pass should leave no `use` and no guard mark")]
fn certify_should_panic_on_use_operand_after_ownership() {
    let mut b = Builder::new("f");
    let s = b.param("s", Type::STRING);
    let t = b.local("t", Type::STRING);
    b.block(
        vec![
            assign(t, Rvalue::Use(Operand::Use(s))),
            Statement::Release(t),
        ],
        ret(),
    );
    let _ = certify(&b.finish());
}

/// `make_unique b` with `b` a borrow of the array `xs` finds the buffer unique, though `xs`
/// holds it too, and so writes into `xs` in place.
#[test]
fn write_into_a_borrowed_array_should_be_rejected() {
    let mut b = Builder::new("f");
    let xs = b.param("xs", Type::array(Type::I64));
    let x = b.local("b", Type::array(Type::I64));
    b.owner(x, xs);
    b.block(
        vec![
            assign(x, Rvalue::Borrow(whole(xs))),
            make_unique(whole(x)),
            Statement::End(x),
            Statement::Release(xs),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, x, Rule::WriteBorrowed);
}

#[test]
fn borrow_through_an_index_should_end_at_a_counted_store() {
    let mut b = Builder::new("f");
    let o = b.param("o", Type::array(Type::STRING));
    let p = b.param("p", Type::array(Type::STRING));
    let x = b.local("b", Type::STRING);
    let value = b.local("s", Type::STRING);
    let old = b.local("_t", Type::STRING);
    b.owner(x, o);
    b.block(
        vec![
            fresh(value),
            Statement::Take {
                dest: old,
                place: first(p),
            },
            assign(x, Rvalue::Borrow(first(o))),
            Statement::Store {
                place: first(p),
                value: Operand::Move(value),
                reuse: None,
            },
            Statement::Release(old),
            show(read(x)),
            Statement::End(x),
            Statement::Release(o),
            Statement::Release(p),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, x, Rule::Borrow);
}

#[test]
fn borrow_through_an_index_should_end_by_make_unique() {
    let mut b = Builder::new("f");
    let o = b.param("o", Type::array(Type::array(Type::I64)));
    let p = b.param("p", Type::array(Type::array(Type::I64)));
    let x = b.local("b", Type::array(Type::I64));
    b.owner(x, o);
    b.block(
        vec![
            assign(x, Rvalue::Borrow(first(o))),
            make_unique(first(p)),
            show(read(x)),
            Statement::End(x),
            Statement::Release(o),
            Statement::Release(p),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, x, Rule::Borrow);
}

#[test]
fn payload_of_an_unstable_borrow_should_keep_its_clobbers() {
    let mut b = Builder::new("f");
    let o = b.param("o", Type::array(Type::STRING));
    // `Builder::local` cannot count an enum without the enum table, so `t` is retyped below.
    let t = b.local("t", Type::STRING);
    let u = b.local("u", Type::STRING);
    b.owner(t, o);
    b.owner(u, o);
    b.block(
        vec![
            assign(t, Rvalue::Borrow(first(o))),
            borrow(u, t),
            Statement::End(t),
            call(vec![], vec![]),
            show(read(u)),
            Statement::End(u),
            Statement::Release(o),
        ],
        ret(),
    );
    let mut function = b.finish();
    function.locals[t.0].ty = Type::intern(TypeKind::Enum(EnumId(0), TypeArgs::NONE));
    rejects(&function, 0, u, Rule::Borrow);
}

#[test]
fn instability_should_reach_a_borrow_in_an_earlier_block() {
    let mut b = Builder::new("f");
    let o = b.param("o", Type::array(Type::STRING));
    let t = b.local("t", Type::STRING);
    let u = b.local("u", Type::STRING);
    b.owner(t, o);
    b.owner(u, o);
    b.block(vec![], goto(2));
    b.block(
        vec![
            assign(u, Rvalue::Borrow(whole(t))),
            Statement::End(t),
            call(vec![], vec![]),
            show(read(u)),
            Statement::End(u),
            Statement::Release(o),
        ],
        ret(),
    );
    b.block(vec![assign(t, Rvalue::Borrow(first(o)))], goto(1));
    rejects(&b.finish(), 1, u, Rule::Borrow);
}

#[test]
fn borrow_through_an_index_should_end_at_a_counted_take() {
    let mut b = Builder::new("f");
    let o = b.param("o", Type::array(Type::STRING));
    let p = b.param("p", Type::array(Type::STRING));
    let x = b.local("b", Type::STRING);
    let value = b.local("s", Type::STRING);
    let old = b.local("_t", Type::STRING);
    b.owner(x, o);
    b.block(
        vec![
            fresh(value),
            assign(x, Rvalue::Borrow(first(o))),
            Statement::Take {
                dest: old,
                place: first(p),
            },
            Statement::Release(old),
            show(read(x)),
            Statement::End(x),
            Statement::Store {
                place: first(p),
                value: Operand::Move(value),
                reuse: None,
            },
            Statement::Release(o),
            Statement::Release(p),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, x, Rule::Borrow);
}

#[test]
fn borrow_across_a_flagged_equal_should_be_rejected() {
    let case = |calls: bool| {
        let mut b = Builder::new("f");
        let o = b.param("o", Type::array(Type::STRING));
        let x = b.local("b", Type::STRING);
        let same = b.local("same", Type::BOOL);
        b.owner(x, o);
        let one = || Operand::Const(Const::Int(1, Type::I64));
        b.block(
            vec![
                assign(x, Rvalue::Borrow(first(o))),
                assign(
                    same,
                    Rvalue::Equal {
                        negated: false,
                        lhs: one(),
                        rhs: one(),
                        calls,
                        none: None,
                    },
                ),
                show(read(x)),
                Statement::End(x),
                Statement::Release(o),
            ],
            ret(),
        );
        (b.finish(), x)
    };
    let (flagged, x) = case(true);
    rejects(&flagged, 0, x, Rule::Borrow);
    let (plain, _) = case(false);
    assert_eq!(certify(&plain), Ok(()));
}

#[test]
fn borrow_across_a_flagged_print_should_be_rejected() {
    let case = |calls: bool| {
        let mut b = Builder::new("f");
        let o = b.param("o", Type::array(Type::STRING));
        let x = b.local("b", Type::STRING);
        b.owner(x, o);
        b.block(
            vec![
                assign(x, Rvalue::Borrow(first(o))),
                printing(read(o), calls),
                show(read(x)),
                Statement::End(x),
                Statement::Release(o),
            ],
            ret(),
        );
        (b.finish(), x)
    };
    let (flagged, x) = case(true);
    rejects(&flagged, 0, x, Rule::Borrow);
    let (plain, _) = case(false);
    assert_eq!(certify(&plain), Ok(()));
}

#[test]
fn borrow_across_a_flagged_dbg_should_be_rejected() {
    let case = |calls: bool| {
        let mut b = Builder::new("f");
        let o = b.param("o", Type::array(Type::STRING));
        let x = b.local("b", Type::STRING);
        b.owner(x, o);
        b.block(
            vec![
                assign(x, Rvalue::Borrow(first(o))),
                debugging(read(o), calls),
                show(read(x)),
                Statement::End(x),
                Statement::Release(o),
            ],
            ret(),
        );
        (b.finish(), x)
    };
    let (flagged, x) = case(true);
    rejects(&flagged, 0, x, Rule::Borrow);
    let (plain, _) = case(false);
    assert_eq!(certify(&plain), Ok(()));
}

#[test]
fn a_read_after_a_conversion_to_any_should_be_rejected() {
    let mut b = Builder::new("f");
    let c = b.param("c", Type::STRING);
    let s = b.local("s", any_value());
    b.block(
        vec![
            assign(s, Rvalue::ToAny(Operand::Move(c))),
            show(read(c)),
            Statement::Release(s),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, c, Rule::Read);
}

#[test]
fn a_borrow_through_an_index_should_end_at_a_call_through_a_table() {
    let mut b = Builder::new("f");
    let o = b.param("o", Type::array(Type::STRING));
    let s = b.param("s", any_value());
    let x = b.local("b", Type::STRING);
    b.owner(x, o);
    b.block(
        vec![
            assign(x, Rvalue::Borrow(first(o))),
            dyn_call(vec![read(s)]),
            show(read(x)),
            Statement::End(x),
            Statement::Release(o),
            Statement::Release(s),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, x, Rule::Borrow);
}

// Writes through `Some`: each `Some` in the path of a `push` or a `make_unique` needs a test.

/// `local` and then `projections`.
fn path(local: LocalId, projections: Vec<Projection>) -> Place {
    Place {
        projections,
        ..whole(local)
    }
}

fn items() -> Projection {
    Projection::StructField { index: 0 }
}

/// The field a struct holds a second optional array in.
fn other() -> Projection {
    Projection::StructField { index: 1 }
}

/// `xs.Some`, the array an optional `xs` holds.
fn some(xs: LocalId) -> Place {
    path(xs, vec![Projection::Some])
}

/// `c.Some.items`, the optional array of a `C?`.
fn some_items(c: LocalId) -> Place {
    path(c, vec![Projection::Some, items()])
}

/// `c.Some.items.Some`, the array in it.
fn some_items_some(c: LocalId) -> Place {
    path(c, vec![Projection::Some, items(), Projection::Some])
}

/// `push place, 1`.
fn push_one(place: Place) -> Statement {
    pushing(place, Operand::Const(Const::Int(1, Type::I64)))
}

/// `stmts`, then the releases of `owned`.
fn released(mut stmts: Vec<Statement>, owned: &[LocalId]) -> Vec<Statement> {
    stmts.extend(owned.iter().map(|&local| Statement::Release(local)));
    stmts
}

/// `test place`, with the present edge to `some`.
fn test(place: Place, some: usize, none: usize) -> Terminator {
    Terminator::TestPresent {
        place,
        some: BlockId(some),
        none: BlockId(none),
    }
}

/// A row of a table over the owned parameters `xs` and `ys`, both `[i64]?`: a label, the
/// blocks, and the block where the write is unproved, if it is.
type Optionals = (
    &'static str,
    fn(&mut Builder, LocalId, LocalId),
    Option<usize>,
);

/// A row of a table over the owned parameter `c`, a `C?`: as `Optionals`.
type Classes = (&'static str, fn(&mut Builder, LocalId), Option<usize>);

fn certifies_or_leaves_unproved(
    f: &Function,
    local: LocalId,
    unproved: Option<usize>,
    label: &str,
) {
    match unproved {
        None => assert_eq!(certify(f), Ok(()), "{label}"),
        Some(block) => assert_eq!(
            certify(f),
            Err(Violation {
                block: BlockId(block),
                local,
                rule: Rule::Unproved
            }),
            "{label}"
        ),
    }
}

/// The rows where a test proves the write, and so the function certifies.
fn proved_through_some() -> [Optionals; 3] {
    [
        (
            "push in the present block",
            |b, xs, ys| {
                b.block(vec![], test(whole(xs), 1, 2));
                b.block(released(vec![push_one(some(xs))], &[xs, ys]), ret());
                b.block(released(vec![], &[xs, ys]), ret());
            },
            None,
        ),
        (
            "checks and make_unique of the path between the test and the push",
            |b, xs, ys| {
                let stmts = vec![
                    Statement::Check(some(xs)),
                    make_unique(some(xs)),
                    push_one(some(xs)),
                ];
                b.block(vec![], test(whole(xs), 1, 2));
                b.block(released(stmts, &[xs, ys]), ret());
                b.block(released(vec![], &[xs, ys]), ret());
            },
            None,
        ),
        (
            "make_unique in the present block",
            |b, xs, ys| {
                b.block(vec![], test(whole(xs), 1, 2));
                b.block(released(vec![make_unique(some(xs))], &[xs, ys]), ret());
                b.block(released(vec![], &[xs, ys]), ret());
            },
            None,
        ),
    ]
}

/// The rows where no test proves the write on a chain of present edges.
fn unproved_through_some() -> [Optionals; 8] {
    [
        (
            "push with no test",
            |b, xs, ys| {
                b.block(released(vec![push_one(some(xs))], &[xs, ys]), ret());
            },
            Some(0),
        ),
        (
            "make_unique with no test",
            |b, xs, ys| {
                b.block(released(vec![make_unique(some(xs))], &[xs, ys]), ret());
            },
            Some(0),
        ),
        (
            "push in the absent block",
            |b, xs, ys| {
                b.block(vec![], test(whole(xs), 1, 2));
                b.block(released(vec![], &[xs, ys]), ret());
                b.block(released(vec![push_one(some(xs))], &[xs, ys]), ret());
            },
            Some(2),
        ),
        (
            "push after the present block joins another block",
            |b, xs, ys| {
                b.block(vec![], test(whole(xs), 1, 2));
                b.block(vec![], goto(3));
                b.block(vec![], goto(3));
                b.block(released(vec![push_one(some(xs))], &[xs, ys]), ret());
            },
            Some(3),
        ),
        (
            // The test comes last in block order: a check that reads only the last entry
            // would take it for the one entry.
            "push in a present block that another block also enters",
            |b, xs, ys| {
                b.block(vec![], test(whole(ys), 1, 2));
                b.block(vec![], goto(3));
                b.block(vec![], test(whole(xs), 3, 4));
                b.block(released(vec![push_one(some(xs))], &[xs, ys]), ret());
                b.block(released(vec![], &[xs, ys]), ret());
            },
            Some(3),
        ),
        (
            "push in the entry block, which a present edge also enters",
            |b, xs, ys| {
                b.block(vec![push_one(some(xs))], goto(1));
                b.block(vec![], test(whole(xs), 0, 2));
                b.block(released(vec![], &[xs, ys]), ret());
            },
            Some(0),
        ),
        (
            "call between the test and the push",
            |b, xs, ys| {
                let stmts = vec![call(vec![], vec![]), push_one(some(xs))];
                b.block(vec![], test(whole(xs), 1, 2));
                b.block(released(stmts, &[xs, ys]), ret());
                b.block(released(vec![], &[xs, ys]), ret());
            },
            Some(1),
        ),
        (
            "test of another place",
            |b, xs, ys| {
                b.block(vec![], test(whole(ys), 1, 2));
                b.block(released(vec![push_one(some(xs))], &[xs, ys]), ret());
                b.block(released(vec![], &[xs, ys]), ret());
            },
            Some(1),
        ),
    ]
}

/// The rows where a statement between the test and the write, or before an unproved write,
/// leaves it unproved: it may change an optional, or it proves nothing of this path.
fn unproved_by_statements() -> [Optionals; 6] {
    [
        (
            // The first write would stop the walk of the second, and has no proof itself.
            "make_unique of the path with no test, then a push",
            |b, xs, ys| {
                let stmts = vec![make_unique(some(xs)), push_one(some(xs))];
                b.block(released(stmts, &[xs, ys]), ret());
            },
            Some(0),
        ),
        (
            "make_unique of another place, with no test",
            |b, xs, ys| {
                let stmts = vec![make_unique(whole(ys)), push_one(some(xs))];
                b.block(released(stmts, &[xs, ys]), ret());
            },
            Some(0),
        ),
        (
            "make_unique of another optional's array before the push",
            |b, xs, ys| {
                let stmts = vec![make_unique(some(ys)), push_one(some(xs))];
                b.block(vec![], test(whole(ys), 1, 2));
                b.block(released(stmts, &[xs, ys]), ret());
                b.block(released(vec![], &[xs, ys]), ret());
            },
            Some(1),
        ),
        (
            "assignment to the root between the test and the push",
            |b, xs, ys| {
                let stmts = vec![
                    assign(xs, Rvalue::Use(Operand::Move(ys))),
                    push_one(some(xs)),
                ];
                b.block(vec![], test(whole(xs), 1, 2));
                b.block(released(stmts, &[xs]), ret());
                b.block(released(vec![], &[xs, ys]), ret());
            },
            Some(1),
        ),
        (
            "release of write root between the test and the push",
            |b, xs, ys| {
                let stmts = vec![Statement::Release(xs), push_one(some(xs))];
                b.block(vec![], test(whole(xs), 1, 2));
                b.block(released(stmts, &[ys]), ret());
                b.block(released(vec![], &[xs, ys]), ret());
            },
            Some(1),
        ),
        (
            "push between the test and the push",
            |b, xs, ys| {
                let stmts = vec![push_one(some(xs)), push_one(some(xs))];
                b.block(vec![], test(whole(xs), 1, 2));
                b.block(released(stmts, &[xs, ys]), ret());
                b.block(released(vec![], &[xs, ys]), ret());
            },
            Some(1),
        ),
    ]
}

/// A write through `Some` is proved by a `TestPresent` of the path up to it, on a present edge
/// into a block with no other predecessor. A missing test, the absent edge, a join, a call
/// between the test and the write and a test of another place each leave it unproved.
#[test]
fn write_through_some_should_need_a_presence_test_of_its_path() {
    for (label, build, unproved) in proved_through_some()
        .into_iter()
        .chain(unproved_through_some())
        .chain(unproved_by_statements())
    {
        let mut b = Builder::new("f");
        let xs = b.param("xs", Type::optional(Type::array(Type::I64)));
        let ys = b.param("ys", Type::optional(Type::array(Type::I64)));
        build(&mut b, xs, ys);
        certifies_or_leaves_unproved(&b.finish(), xs, unproved, label);
    }
}

/// The rows of a path that the tests and statements before the write do not name.
fn unproved_by_another_path() -> [Classes; 3] {
    [
        (
            "make_unique of another path of the same root, with no test of this one",
            |b, c| {
                b.block(vec![], test(whole(c), 1, 3));
                let stmts = vec![
                    make_unique(some_items(c)),
                    push_one(path(c, vec![Projection::Some, other(), Projection::Some])),
                ];
                b.block(released(stmts, &[c]), ret());
                b.block(vec![], ret());
                b.block(released(vec![], &[c]), ret());
            },
            Some(1),
        ),
        (
            // The proved `make_unique` is long enough to reach the write's last `Some`, but it
            // names the field `items` where the write names `other`.
            "make_unique of the same length through another field, with a test of that one",
            |b, c| {
                b.block(vec![], test(whole(c), 1, 3));
                b.block(vec![], test(some_items(c), 2, 3));
                let stmts = vec![
                    make_unique(some_items_some(c)),
                    push_one(path(c, vec![Projection::Some, other(), Projection::Some])),
                ];
                b.block(released(stmts, &[c]), ret());
                b.block(released(vec![], &[c]), ret());
            },
            Some(2),
        ),
        (
            "tests of another kind of projection",
            |b, c| {
                // The test names a field where the write has an index.
                b.block(vec![], test(whole(c), 1, 3));
                b.block(vec![], test(some_items(c), 2, 3));
                let element = path(
                    c,
                    vec![Projection::Some, index(read(c), 0), Projection::Some],
                );
                b.block(released(vec![push_one(element)], &[c]), ret());
                b.block(released(vec![], &[c]), ret());
            },
            Some(2),
        ),
    ]
}

/// `c.Some.items.Some` has two `Some`: one test for each, on two present edges in a row, and
/// each block between them holds nothing but `check` and `make_unique` statements of the path.
/// In every row `bb2` writes and `bb3` is the absent block.
#[test]
fn write_through_two_optionals_should_need_a_test_for_each() {
    let rows: [Classes; 7] = [
        (
            "both tests",
            |b, c| {
                b.block(vec![], test(whole(c), 1, 3));
                b.block(vec![], test(some_items(c), 2, 3));
                b.block(released(vec![push_one(some_items_some(c))], &[c]), ret());
                b.block(released(vec![], &[c]), ret());
            },
            None,
        ),
        (
            "no test of c",
            |b, c| {
                b.block(vec![], goto(1));
                b.block(vec![], test(some_items(c), 2, 3));
                b.block(released(vec![push_one(some_items_some(c))], &[c]), ret());
                b.block(released(vec![], &[c]), ret());
            },
            Some(2),
        ),
        (
            "no test of c.Some.items",
            |b, c| {
                b.block(vec![], test(whole(c), 1, 3));
                b.block(vec![], goto(2));
                b.block(released(vec![push_one(some_items_some(c))], &[c]), ret());
                b.block(released(vec![], &[c]), ret());
            },
            Some(2),
        ),
        (
            // The test of `c` comes last in block order, as in the table above.
            "another block also enters the middle block",
            |b, c| {
                b.block(vec![], test(whole(c), 4, 1));
                b.block(vec![], test(some_items(c), 2, 3));
                b.block(released(vec![push_one(some_items_some(c))], &[c]), ret());
                b.block(released(vec![], &[c]), ret());
                b.block(vec![], test(whole(c), 1, 3));
            },
            Some(2),
        ),
        (
            "call in the middle block",
            |b, c| {
                b.block(vec![], test(whole(c), 1, 3));
                b.block(vec![call(vec![], vec![])], test(some_items(c), 2, 3));
                b.block(released(vec![push_one(some_items_some(c))], &[c]), ret());
                b.block(released(vec![], &[c]), ret());
            },
            Some(2),
        ),
        (
            "tests in the wrong order",
            |b, c| {
                b.block(vec![], test(some_items(c), 1, 3));
                b.block(vec![], test(whole(c), 2, 3));
                b.block(released(vec![push_one(some_items_some(c))], &[c]), ret());
                b.block(released(vec![], &[c]), ret());
            },
            Some(2),
        ),
        (
            "make_unique of the path first",
            |b, c| {
                b.block(vec![], test(whole(c), 1, 3));
                b.block(vec![], test(some_items(c), 2, 3));
                let stmts = vec![make_unique(some_items_some(c))];
                b.block(released(stmts, &[c]), ret());
                b.block(released(vec![], &[c]), ret());
            },
            None,
        ),
    ];
    for (label, build, unproved) in rows.into_iter().chain(unproved_by_another_path()) {
        let mut b = Builder::new("f");
        let c = b.param("c", Type::optional(object()));
        build(&mut b, c);
        certifies_or_leaves_unproved(&b.finish(), c, unproved, label);
    }
}

/// A chain of proofs runs through the statements Task 4's lowering puts between a test and its
/// write: the `make_unique` of an ancestor array, the `check` and `make_unique` per index
/// level of `walk`, and the copy of an argument that ownership places.
#[test]
fn proof_chain_should_pass_the_statements_that_keep_the_optionals() {
    type Row = (&'static str, fn(&mut Builder));
    let rows: [Row; 3] = [
        ("make_unique of the ancestor array", |b| {
            // `groups[0]?.push(2)`: bb0 tests `groups[0]`, then `groups` is made unique.
            let groups = b.param(
                "groups",
                Type::array(Type::optional(Type::array(Type::I64))),
            );
            let element = first(groups).projections;
            let mut item = element.clone();
            item.push(Projection::Some);
            b.block(vec![], test(path(groups, element), 1, 2));
            let stmts = vec![make_unique(whole(groups)), push_one(path(groups, item))];
            b.block(released(stmts, &[groups]), ret());
            b.block(released(vec![], &[groups]), ret());
        }),
        ("check and make_unique per index level", |b| {
            // `xss?[0].push(1)`: `walk` checks the index, then makes each level unique.
            let xss = b.param("xss", Type::optional(Type::array(Type::array(Type::I64))));
            let element = first(xss).projections;
            let mut item = vec![Projection::Some];
            item.extend(element);
            b.block(vec![], test(whole(xss), 1, 2));
            let stmts = vec![
                Statement::Check(path(xss, item.clone())),
                make_unique(some(xss)),
                push_one(path(xss, item)),
            ];
            b.block(released(stmts, &[xss]), ret());
            b.block(released(vec![], &[xss]), ret());
        }),
        ("copy of the argument", |b| {
            // `xs?.push(s)` with `s` used later: ownership places `t = copy s` before the push.
            let xs = b.param("xs", Type::optional(Type::array(Type::STRING)));
            let s = b.param("s", Type::STRING);
            let t = b.local("t", Type::STRING);
            b.block(vec![], test(whole(xs), 1, 2));
            let stmts = vec![
                assign(t, Rvalue::Copy(whole(s))),
                pushing(some(xs), Operand::Move(t)),
            ];
            b.block(released(stmts, &[xs, s]), ret());
            b.block(released(vec![], &[xs, s]), ret());
        }),
    ];
    for (label, build) in rows {
        let mut b = Builder::new("f");
        build(&mut b);
        assert_eq!(certify(&b.finish()), Ok(()), "{label}");
    }
}

/// The index operand of a row of `proof_of_an_indexed_place_should_follow_its_index_local`,
/// from its locals `i`, `j` and `ws`.
type Index = fn(LocalId, LocalId, LocalId) -> Operand;

/// A row of that test: a label, the test's index, the write's index, the write's span, whether
/// `i` is assigned between them, and the block where the write is unproved, if it is.
type IndexRow = (&'static str, Index, Index, usize, bool, Option<usize>);

/// A proof names storage, not source: two index places that differ only in the span where they
/// panic match, as do a read and a move of one local, two with different index locals do not,
/// and an assignment to an index local between the test and the write, at any depth, leaves the
/// write unproved.
#[test]
fn proof_of_an_indexed_place_should_follow_its_index_local() {
    let zero = |_, _, _| Operand::Const(Const::Int(0, Type::I64));
    let nested = |i, _, ws| Operand::Read(path(ws, vec![index(read(i), 0)]));
    let rows: [IndexRow; 9] = [
        (
            "same index and span",
            |i, _, _| read(i),
            |i, _, _| read(i),
            0,
            false,
            None,
        ),
        (
            "another span",
            |i, _, _| read(i),
            |i, _, _| read(i),
            7,
            false,
            None,
        ),
        (
            "another index local",
            |_, j, _| read(j),
            |i, _, _| read(i),
            0,
            false,
            Some(1),
        ),
        (
            "index local assigned",
            |i, _, _| read(i),
            |i, _, _| read(i),
            0,
            true,
            Some(1),
        ),
        (
            "moved index",
            |i, _, _| read(i),
            |i, _, _| Operand::Move(i),
            0,
            false,
            None,
        ),
        ("constant index", zero, zero, 0, false, None),
        (
            "constant against local",
            zero,
            |i, _, _| read(i),
            0,
            false,
            Some(1),
        ),
        ("nested index", nested, nested, 0, false, None),
        (
            "nested index local assigned",
            nested,
            nested,
            0,
            true,
            Some(1),
        ),
    ];
    for (label, tested, written, span, assigned, unproved) in rows {
        let mut b = Builder::new("f");
        let zs = b.param("zs", Type::array(Type::optional(Type::array(Type::I64))));
        let ws = b.param("ws", Type::array(Type::I64));
        let i = b.param("i", Type::I64);
        let j = b.param("j", Type::I64);
        let at = path(zs, vec![index(tested(i, j, ws), 0)]);
        let mut to = path(zs, vec![index(written(i, j, ws), span)]);
        to.projections.push(Projection::Some);
        let mut stmts = vec![];
        if assigned {
            stmts.push(assign(
                i,
                Rvalue::Use(Operand::Const(Const::Int(0, Type::I64))),
            ));
        }
        stmts.push(push_one(to));
        b.block(vec![], test(at, 1, 2));
        b.block(released(stmts, &[zs, ws]), ret());
        b.block(released(vec![], &[zs, ws]), ret());
        certifies_or_leaves_unproved(&b.finish(), zs, unproved, label);
    }
}

/// `[index]`, with a span at `at`.
fn index(index: Operand, at: usize) -> Projection {
    Projection::Index {
        index,
        span: Span::new(at, at + 1),
    }
}

/// `n` writes behind a chain of proofs, all in one block, as a long `push` run does: a walk
/// that scans back to the chain's start for each write is quadratic. Both inputs read near
/// linearly with `n`: `n` writes to one path behind two present edges, and `n` writes to
/// `n` different elements of an array behind one test.
#[test]
fn proof_walk_should_read_linearly() {
    let one_path = |n: usize| {
        let mut b = Builder::new("f");
        let c = b.param("c", Type::optional(object()));
        b.block(vec![], test(whole(c), 1, 3));
        b.block(vec![], test(some_items(c), 2, 3));
        let mut stmts: Vec<Statement> = (0..n).map(|_| make_unique(some_items_some(c))).collect();
        stmts.extend([push_one(some_items_some(c)), Statement::Release(c)]);
        b.block(stmts, ret());
        b.block(released(vec![], &[c]), ret());
        b.finish()
    };
    let elements = |n: usize| {
        let mut b = Builder::new("f");
        let xs = b.param("xs", Type::optional(Type::array(Type::array(Type::I64))));
        b.block(vec![], test(whole(xs), 1, 2));
        let mut stmts: Vec<Statement> = (0..n)
            .map(|k| {
                let at = i64::try_from(k).expect("a count should fit");
                let element = Projection::Index {
                    index: Operand::Const(Const::Int(at, Type::I64)),
                    span: Span::new(0, 0),
                };
                make_unique(path(xs, vec![Projection::Some, element]))
            })
            .collect();
        stmts.push(Statement::Release(xs));
        b.block(stmts, ret());
        b.block(released(vec![], &[xs]), ret());
        b.finish()
    };
    let builds: [&dyn Fn(usize) -> Function; 2] = [&one_path, &elements];
    for build in builds {
        let reads = |n: usize| {
            let f = build(n);
            READS.set(0);
            assert_eq!(certify(&f), Ok(()));
            READS.get()
        };
        assert_near_linear(reads(100), reads(200), reads(300));
    }
}

/// A `push` onto a borrowed `[i64]?` through `Some` writes a value the borrow does not own.
#[test]
fn push_through_some_should_not_write_a_borrowed_optional_array() {
    let mut b = Builder::new("f");
    let xs = b.param("xs", Type::optional(Type::array(Type::I64)));
    b.borrowed(xs);
    b.block(vec![], test(whole(xs), 1, 2));
    b.block(vec![push_one(some(xs))], ret());
    b.block(vec![], ret());
    rejects(&b.finish(), 1, xs, Rule::WriteBorrowed);
}

// One case for each check the cases above leave alone.

/// `s` is scoped to `bb1`, which does not dominate `bb2`, where `s` is used.
#[test]
fn mention_outside_its_scope() {
    let mut b = Builder::new("f");
    let c = b.param("c", Type::BOOL);
    let s = b.local("s", Type::STRING);
    b.scope(s, BlockId(1));
    b.block(vec![], branch(c, 1, 2));
    b.block(vec![], goto(2));
    b.block(vec![fresh(s), Statement::Release(s)], ret());
    rejects(&b.finish(), 2, s, Rule::Scope);
}

/// `s` is released after `x`'s last effect in the block, while `x` still borrows from it.
#[test]
fn scrutinee_released_after_its_binding_borrows() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    let x = b.local("x", Type::STRING);
    b.owner(x, s);
    b.block(vec![fresh(s), borrow(x, s), Statement::Release(s)], goto(1));
    b.block(vec![Statement::End(x)], ret());
    rejects(&b.finish(), 0, x, Rule::Borrow);
}

/// A committed binding borrowed again, which drops the reference it owns.
#[test]
fn borrow_into_an_owned_binding() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    let x = b.local("x", Type::STRING);
    b.owner(x, s);
    b.block(
        vec![
            fresh(s),
            borrow(x, s),
            commit(x),
            borrow(x, s),
            Statement::End(x),
            Statement::Release(s),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, x, Rule::Assign);
}

/// `x` is declared before `s`, so it is checked first; `s` leaks too, but only `x` is
/// still borrowed at the `return`.
#[test]
fn borrow_reaches_a_return() {
    let mut b = Builder::new("f");
    let x = b.local("x", Type::STRING);
    let s = b.local("s", Type::STRING);
    b.owner(x, s);
    b.block(vec![fresh(s), borrow(x, s)], ret());
    rejects(&b.finish(), 0, x, Rule::Unended);
}

/// `x` is scoped to `bb1` and leaves it borrowed.
#[test]
fn borrow_leaves_its_scope() {
    let mut b = Builder::new("f");
    let c = b.param("c", Type::BOOL);
    let x = b.local("x", Type::STRING);
    let s = b.local("s", Type::STRING);
    b.owner(x, s);
    b.scope(x, BlockId(1));
    b.block(vec![fresh(s)], branch(c, 1, 2));
    b.block(vec![borrow(x, s)], goto(2));
    b.block(vec![Statement::Release(s)], ret());
    rejects(&b.finish(), 1, x, Rule::Unended);
}

/// `bb1` mentions no `s`, so `bb0`'s set covers it, and its `return` finds `s` owned.
#[test]
fn return_on_a_branch_that_skips_the_release() {
    let mut b = Builder::new("f");
    let c = b.param("c", Type::BOOL);
    let s = b.local("s", Type::STRING);
    b.block(vec![fresh(s)], branch(c, 1, 2));
    b.block(vec![], ret());
    b.block(vec![Statement::Release(s)], ret());
    rejects(&b.finish(), 1, s, Rule::Return);
}

/// `s` is scoped to `bb1`; `bb2` mentions no `s`, so `bb1`'s set covers it, and its edge to
/// `bb4` leaves the scope with `s` owned.
#[test]
fn exit_from_a_block_that_skips_the_release() {
    let mut b = Builder::new("f");
    let c = b.param("c", Type::BOOL);
    let s = b.local("s", Type::STRING);
    b.scope(s, BlockId(1));
    b.block(vec![], branch(c, 1, 4));
    b.block(vec![fresh(s)], branch(c, 2, 3));
    b.block(vec![], goto(4));
    b.block(vec![Statement::Release(s)], goto(4));
    b.block(vec![], ret());
    rejects(&b.finish(), 2, s, Rule::Escape);
}

// The certifier's contracts, one test each.

/// `bb3` dominates neither `bb2`'s path through `bb1` nor `bb2`, so `s`, scoped at `bb3`, may not
/// be mentioned in `bb2`. Lengauer and Tarjan's relative dominator decides `bb2`'s here.
#[test]
fn dominators_of_intersecting_paths() {
    let mut b = Builder::new("f");
    let c = b.param("c", Type::BOOL);
    let s = b.local("s", Type::STRING);
    b.scope(s, BlockId(3));
    b.block(vec![], branch(c, 3, 1));
    b.block(vec![], goto(2));
    b.block(vec![fresh(s), Statement::Release(s)], ret());
    b.block(vec![], branch(c, 1, 2));
    rejects(&b.finish(), 2, s, Rule::Scope);
}

/// `old = take a[0]; a[0][1] = 5`: a store inside the taken element.
#[test]
fn store_inside_a_taken_place_should_be_rejected() {
    let mut b = Builder::new("f");
    let a = b.param("a", Type::array(Type::array(Type::I64)));
    let t = b.local("t", Type::array(Type::I64));
    let old = b.local("old", Type::array(Type::I64));
    let mut inner = first(a);
    inner.projections.push(Projection::Index {
        index: Operand::Const(Const::Int(1, Type::I64)),
        span: Span::new(0, 0),
    });
    b.block(
        vec![
            fresh(t),
            Statement::Take {
                dest: old,
                place: first(a),
            },
            Statement::Store {
                place: inner,
                value: Operand::Const(Const::Int(5, Type::I64)),
                reuse: None,
            },
            Statement::Store {
                place: first(a),
                value: Operand::Move(t),
                reuse: None,
            },
            Statement::Release(old),
            Statement::Release(a),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, a, Rule::Take);
}

/// `old = take o.0; u = copy o.1`: two fields of one object do not overlap.
#[test]
fn read_of_a_field_beside_a_taken_one_should_stay_valid() {
    let mut b = Builder::new("f");
    let o = b.param(
        "o",
        Type::intern(TypeKind::Struct(StructId(0), TypeArgs::NONE)),
    );
    let t = b.local("t", Type::STRING);
    let u = b.local("u", Type::STRING);
    let old = b.local("old", Type::STRING);
    let field = |index| Place {
        projections: vec![Projection::StructField { index }],
        ..whole(o)
    };
    b.block(
        vec![
            literal(t),
            Statement::Take {
                dest: old,
                place: field(0),
            },
            assign(u, Rvalue::Copy(field(1))),
            Statement::Store {
                place: field(0),
                value: Operand::Move(t),
                reuse: None,
            },
            Statement::Release(old),
            Statement::Release(u),
            Statement::Release(o),
        ],
        ret(),
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// A parameter is owned from the start, so one never mentioned still owes its release.
#[test]
fn unmentioned_parameter_reaches_a_return() {
    let mut b = Builder::new("f");
    let s = b.param("s", Type::STRING);
    b.block(vec![], ret());
    rejects(&b.finish(), 0, s, Rule::Return);
}

/// A local lowering never reached, scoped in dead code after a `return`, is never checked: its
/// scope block is in no region.
#[test]
fn unmentioned_local_is_ignored() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    b.scope(s, BlockId(1));
    b.block(vec![], ret());
    b.block(vec![], ret());
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// Sol's case: `x` leaves `bb2` ended, and no path comes back to `bb2`. With `covered`, it
/// leaves from `bb4`, a block of `bb2`'s that does not mention `x`.
#[test]
fn ended_binding_leaves_and_never_comes_back() {
    for covered in [false, true] {
        let mut b = Builder::new("f");
        let c = b.param("c", Type::BOOL);
        let s = b.param("s", Type::STRING);
        let x = b.local("x", Type::STRING);
        b.scope(x, BlockId(2));
        b.owner(x, s);
        b.block(vec![], goto(1));
        b.block(vec![], branch(c, 2, 3));
        b.block(
            vec![Statement::ScopeRelease(x), borrow(x, s), Statement::End(x)],
            goto(if covered { 4 } else { 3 }),
        );
        b.block(vec![Statement::Release(s)], ret());
        b.block(vec![], goto(3));
        assert_eq!(certify(&b.finish()), Ok(()), "covered {covered}");
    }
}

/// `bb4`, below `x`'s scope block `bb3`, joins `bb2`, a block as deep as `bb3` beside it and
/// before it in the dominator tree's pre-order. `bb2` stays out of the region, so `bb3`, first
/// in it, still takes the empty `x` from outside.
#[test]
fn join_beside_the_scope_block_stays_outside() {
    let mut b = Builder::new("f");
    let c = b.param("c", Type::BOOL);
    let x = b.local("x", Type::STRING);
    b.scope(x, BlockId(3));
    b.block(vec![], goto(1));
    b.block(vec![], branch(c, 3, 2));
    b.block(vec![], ret());
    b.block(vec![show(read(x))], goto(4));
    b.block(vec![show(read(x))], goto(2));
    rejects(&b.finish(), 3, x, Rule::Read);
}

/// A loop whose body `bb2` borrows into `x` and ends it. With `release`, `bb2` also scope-releases
/// `x` first, which the ended value that comes back round the loop breaks. With `covered`, the
/// back edge leaves from `bb4`, a block of `bb2`'s that does not mention `x`.
fn ended_binding_comes_back(release: bool, covered: bool) -> (Function, LocalId) {
    let mut b = Builder::new("f");
    let c = b.param("c", Type::BOOL);
    let s = b.param("s", Type::STRING);
    let x = b.local("x", Type::STRING);
    b.scope(x, BlockId(2));
    b.owner(x, s);
    b.block(vec![], goto(1));
    b.block(vec![], branch(c, 2, 3));
    let mut body = vec![borrow(x, s), Statement::End(x)];
    if release {
        body.insert(0, Statement::ScopeRelease(x));
    }
    b.block(body, goto(if covered { 4 } else { 1 }));
    b.block(vec![Statement::Release(s)], ret());
    b.block(vec![], goto(1));
    (b.finish(), x)
}

#[test]
fn ended_binding_comes_back_to_a_scope_release() {
    for covered in [false, true] {
        let (f, x) = ended_binding_comes_back(true, covered);
        assert_eq!(
            certify(&f),
            Err(Violation {
                block: BlockId(2),
                local: x,
                rule: Rule::Consume
            }),
            "covered {covered}"
        );
    }
}

#[test]
fn ended_binding_comes_back_to_a_borrow() {
    for covered in [false, true] {
        assert_eq!(
            certify(&ended_binding_comes_back(false, covered).0),
            Ok(()),
            "covered {covered}"
        );
    }
}

/// Sol's case: `x`, scoped at `bb1`, leaves it ended into the loop `bb2`, `bb4`. The back edge
/// `bb4` to `bb2` meets the tree at `bb1`'s depth, but it re-enters only `bb2`, a block below
/// `bb1`, so no ended `x` comes back to `bb1`'s scope release.
#[test]
fn edge_to_a_block_below_the_scope_block_does_not_come_back() {
    let mut b = Builder::new("f");
    let c = b.param("c", Type::BOOL);
    let s = b.param("s", Type::STRING);
    let x = b.local("x", Type::STRING);
    b.scope(x, BlockId(1));
    b.owner(x, s);
    b.block(vec![], branch(c, 1, 5));
    b.block(
        vec![Statement::ScopeRelease(x), borrow(x, s), Statement::End(x)],
        branch(c, 2, 3),
    );
    b.block(vec![], goto(4));
    b.block(vec![], goto(4));
    b.block(vec![], branch(c, 2, 5));
    b.block(vec![Statement::Release(s)], ret());
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// `o` is empty on the `None` edge, so the read there is a use after consume.
#[test]
fn read_on_the_none_edge() {
    let mut b = Builder::new("f");
    let o = b.local("o", Type::optional(Type::STRING));
    b.block(
        vec![fresh(o)],
        Terminator::IfPresent {
            optional: o,
            some: BlockId(1),
            none: BlockId(2),
        },
    );
    b.block(vec![Statement::Release(o)], ret());
    b.block(vec![show(read(o))], ret());
    rejects(&b.finish(), 2, o, Rule::Read);
}

/// `o` keeps its value on the `Some` edge, so a `return` there leaks it.
#[test]
fn leak_on_the_some_edge() {
    let mut b = Builder::new("f");
    let o = b.local("o", Type::optional(Type::STRING));
    b.block(
        vec![fresh(o)],
        Terminator::IfPresent {
            optional: o,
            some: BlockId(1),
            none: BlockId(2),
        },
    );
    b.block(vec![show(read(o))], ret());
    b.block(vec![], ret());
    rejects(&b.finish(), 1, o, Rule::Return);
}

/// A presence test reads `o` in place and moves nothing, so `o` is still owned on both edges:
/// a read and a release there certify, and a `return` without the release leaks.
#[test]
fn test_present_should_leave_its_place_owned_on_both_edges() {
    for leak in [None, Some(1), Some(2)] {
        let mut b = Builder::new("f");
        let o = b.local("o", Type::optional(Type::STRING));
        b.block(
            vec![fresh(o)],
            Terminator::TestPresent {
                place: whole(o),
                some: BlockId(1),
                none: BlockId(2),
            },
        );
        for edge in [1, 2] {
            let mut stmts = vec![show(read(o))];
            if leak != Some(edge) {
                stmts.push(Statement::Release(o));
            }
            b.block(stmts, ret());
        }
        let f = b.finish();
        match leak {
            None => assert_eq!(certify(&f), Ok(())),
            Some(edge) => rejects(&f, edge, o, Rule::Return),
        }
    }
}

/// A binding under `Some` in the middle of a path borrows as one under a payload does, from an
/// owned scrutinee and from a borrowed one.
#[test]
fn a_borrow_through_a_mid_path_some_should_certify() {
    let program = certifies(
        "enum Shape {\n    Circle(string)\n    Square(i64)\n}\nfn f(s: Shape?) -> i64 {\n    match s {\n        Circle(r) => r.len()\n        Square(n) => n\n        None => 0\n    }\n}\nfn g() -> i64 {\n    let s: Shape? = Shape.Circle(\"ab\")\n    match s {\n        Circle(r) => r.len()\n        _ => 0\n    }\n}",
    );
    for name in ["f", "g"] {
        let f = program
            .functions
            .iter()
            .find(|f| f.name == name)
            .expect("the program should have the function");
        let r = named(f, "r");
        let mid_path = f.blocks.iter().flat_map(|block| &block.stmts).any(|stmt| {
            matches!(stmt, Statement::Assign { dest: Some(dest), value: Rvalue::Borrow(place) }
                if *dest == r && place.projections.first() == Some(&Projection::Some)
                    && place.projections.len() == 2)
        });
        assert!(mid_path, "fn {name} should borrow `r` through `Some`");
    }
}

/// `release x` of a borrowed binding, and of an ended one: neither owns a reference.
#[test]
fn release_of_a_borrowed_or_ended_binding() {
    for ended in [false, true] {
        let mut b = Builder::new("f");
        let s = b.local("s", Type::STRING);
        let x = b.local("x", Type::STRING);
        b.owner(x, s);
        let mut stmts = vec![fresh(s), borrow(x, s), Statement::Release(x)];
        if ended {
            stmts.insert(2, Statement::End(x));
        }
        stmts.push(Statement::Release(s));
        b.block(stmts, ret());
        assert_eq!(
            certify(&b.finish()),
            Err(Violation {
                block: BlockId(0),
                local: x,
                rule: Rule::Consume
            }),
            "ended {ended}"
        );
    }
}

/// `bb1` is unreachable, so its double release is never run.
#[test]
fn dead_block_is_ignored() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    b.block(vec![fresh(s), Statement::Release(s)], ret());
    b.block(vec![Statement::Release(s), Statement::Release(s)], ret());
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// The presence branch in `bb0` makes `bb2` a node before `bb1`'s events and `bb2`'s own are
/// seen; `bb2` still applies only its own.
#[test]
fn none_target_applies_its_own_events() {
    let mut b = Builder::new("f");
    let o = b.param("o", Type::optional(Type::STRING));
    b.block(
        vec![],
        Terminator::IfPresent {
            optional: o,
            some: BlockId(1),
            none: BlockId(2),
        },
    );
    b.block(vec![Statement::Release(o)], ret());
    b.block(vec![fresh(o), Statement::Release(o)], ret());
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// `bb2` and `bb3` hold `s` owned without mentioning it; only `bb3` leaves `s`'s region.
#[test]
fn escape_names_the_block_that_leaves() {
    let mut b = Builder::new("f");
    let c = b.param("c", Type::BOOL);
    let s = b.local("s", Type::STRING);
    b.scope(s, BlockId(1));
    b.block(vec![], branch(c, 1, 4));
    b.block(vec![fresh(s)], goto(2));
    b.block(vec![], goto(3));
    b.block(vec![], goto(4));
    b.block(vec![], ret());
    rejects(&b.finish(), 3, s, Rule::Escape);
}

/// At a `panic` the program ends, so a value still owned there is no leak.
#[test]
fn owned_value_at_a_panic() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    let m = b.local("m", Type::STRING);
    b.block(
        vec![fresh(s), literal(m)],
        Terminator::Panic {
            message: Operand::Move(m),
            span: Span::new(0, 0),
        },
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// Only rule 4 is waived at a `panic`: a double release before one is still an error.
#[test]
fn double_release_before_a_panic() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    let m = b.local("m", Type::STRING);
    b.block(
        vec![
            fresh(s),
            Statement::Release(s),
            Statement::Release(s),
            literal(m),
        ],
        Terminator::Panic {
            message: Operand::Move(m),
            span: Span::new(0, 0),
        },
    );
    rejects(&b.finish(), 0, s, Rule::Consume);
}

/// `certified`, the check `build` runs in a debug build, panics on the first violation with a
/// message naming the function, the block, the local and the rule.
#[test]
#[should_panic(expected = "mir certifier: fn f, bb0, s#0: may still own a reference at `return`")]
fn violation_message_should_name_where_and_what() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    b.block(vec![fresh(s)], ret());
    certified(&b.finish(), &[]);
}

/// The message of a write through `Some` that no test proves names the missing proof.
#[test]
#[should_panic(
    expected = "mir certifier: fn f, bb0, xs#0: a write through `Some` that no presence test on a chain of present edges proves"
)]
fn unproved_write_message_should_name_the_missing_proof() {
    let mut b = Builder::new("f");
    let xs = b.param("xs", Type::optional(Type::array(Type::I64)));
    b.block(released(vec![push_one(some(xs))], &[xs]), ret());
    certified(&b.finish(), &[]);
}

/// Every range of a pseudo-random array, and of a falling one, against a scan: its least
/// value, and the positions whose values lie in a range.
#[test]
fn range_queries_match_a_scan() {
    let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
    let values: Vec<u32> = (0..300)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            u32::try_from(seed % 40).expect("a value under 40 should fit")
        })
        .collect();
    // Falling values put each range's least at its end, where a query that reads past the
    // range finds a lesser one.
    for values in [values.clone(), (0..600).rev().collect()] {
        let least = RangeMin::new(values.clone());
        for from in 0..values.len() {
            for to in from..values.len() {
                let at = least.argmin(from, to);
                assert!((from..=to).contains(&at), "{from}..={to}");
                assert_eq!(least.min(from, to), values[at], "{from}..={to}");
                assert_eq!(
                    Some(&values[at]),
                    values[from..=to].iter().min(),
                    "{from}..={to}"
                );
            }
        }
    }
    let wavelet = Wavelet::new(&values, &(0..values.len()).collect::<Vec<_>>());
    let mut stack = Vec::new();
    for (low, high) in [(0, 39), (5, 9), (12, 12), (39, 50), (3, 2)] {
        for from in (0..=values.len()).step_by(7) {
            for to in (from..=values.len()).step_by(5) {
                let mut found = Vec::new();
                wavelet.report(from, to, low, high, &mut stack, |at| found.push(at));
                found.sort_unstable();
                let expected: Vec<usize> = (from..to)
                    .filter(|&at| (low..=high).contains(&values[at]))
                    .collect();
                assert_eq!(found, expected, "{from}..{to} in {low}..={high}");
            }
        }
    }
}

/// The scope release of each `s_i` sits in the function's last block, after every later `if`.
/// Each `s_i`'s region is its own block and that last one, so the reads grow near linearly
/// with the locals.
#[test]
fn scope_release_gap_is_sparse() {
    let source = |n: usize| {
        let body = (0..n)
            .map(|i| {
                format!("    let s_{i} = \"x\"\n    print(s_{i})\n    if c {{ print({i}) }}\n")
            })
            .collect::<Vec<_>>()
            .concat();
        format!("fn f(c: bool) {{\n{body}}}")
    };
    let edges = |n: usize| {
        let program = build(&checked(&source(n)));
        let f = &program.functions[0];
        let locals = f
            .locals
            .iter()
            .filter(|local| {
                local
                    .name
                    .as_deref()
                    .is_some_and(|name| name.starts_with("s_"))
            })
            .count();
        assert_eq!(locals, n);
        READS.set(0);
        assert_eq!(certify(f), Ok(()));
        READS.get()
    };
    let n = 100;
    assert_near_linear(edges(n), edges(2 * n), edges(3 * n));
}

#[test]
fn scope_release_states_should_be_sparse() {
    // GIVEN `n` move-only locals each moved on one branch of an `if`.
    let source = |n: usize| {
        let body = (0..n)
            .map(|i| {
                format!("    let s_{i} = Owned(text: \"x\")\n    if c {{ keep(move s_{i}) }}\n")
            })
            .collect::<Vec<_>>()
            .concat();
        format!(
            "struct Owned: NoCopy {{\n    text: string\n}}\nfn keep(move s: Owned) {{}}\nfn f(c: bool) {{\n{body}}}"
        )
    };
    // WHEN `scope_release_states` runs on `f` at increasing sizes.
    let reads = |n: usize| {
        let program = build(&checked(&source(n)));
        let f = program
            .functions
            .iter()
            .find(|f| f.name == "f")
            .expect("the program should have `f`");
        READS.set(0);
        assert_eq!(scope_release_states(f, &flagged(f)).len(), n);
        READS.get()
    };
    // THEN only locals named by a scope release are walked, so reads grow near linearly.
    let n = 100;
    assert_near_linear(reads(n), reads(2 * n), reads(3 * n));
}

/// `while D_n {} print(s)`, with `D_0 = c` and `D_{n+1} = { while D_n {} c }`: block `k` of
/// the nesting has every loop head around it in its dominance frontier, so storing every
/// block's frontier grows as `n^2`. The reads grow near linearly with the levels.
#[test]
fn nested_loop_conditions_should_read_linearly() {
    crate::on_compiler_stack(|| {
        let source = |n: usize| {
            let mut cond = "c".to_owned();
            for _ in 0..n {
                cond = format!("{{\n        while {cond} {{}}\n        c\n    }}");
            }
            format!("fn f(c: bool, s: string) {{\n    while {cond} {{}}\n    print(s)\n}}")
        };
        let reads = |n: usize| {
            let program = build(&checked(&source(n)));
            let f = &program.functions[0];
            assert_eq!(f.loops.len(), n + 1);
            READS.set(0);
            assert_eq!(certify(f), Ok(()));
            READS.get()
        };
        assert_near_linear(reads(10), reads(20), reads(30));
    });
}

/// A chain of `n` blocks that each read the parameter `s`, then a switch back to every one of
/// them: each chain block is a join with an edge from the switch, so a frontier search that
/// searched a subtree twice would find those edges again, `n` of them each time. The exit is
/// also reached from `bb0`, so the switch is the last block of every chain block's subtree.
#[test]
fn switch_back_to_every_block_reads_linearly() {
    let reads = |n: usize| {
        let mut b = Builder::new("f");
        let c = b.param("c", Type::BOOL);
        let key = b.param("key", Type::I64);
        let s = b.param("s", Type::STRING);
        b.block(vec![show(read(s))], branch(c, 1, n + 1));
        for i in 1..n {
            b.block(vec![show(read(s))], goto(i + 1));
        }
        let arms = (0..n)
            .map(|i| {
                let value = i64::try_from(i).expect("a block number should fit an i64");
                (Const::Int(value, Type::I64), BlockId(i))
            })
            .collect();
        b.block(
            vec![],
            Terminator::SwitchValue {
                operand: read(key),
                arms,
                otherwise: Some(BlockId(n + 1)),
            },
        );
        b.block(vec![Statement::Release(s)], ret());
        let f = b.finish();
        READS.set(0);
        assert_eq!(certify(&f), Ok(()));
        READS.get()
    };
    assert_near_linear(reads(100), reads(200), reads(300));
}

/// `n` calls, then `n` short borrows of `xs[0]`, all in one block: a walk over the block's
/// clobbers for each borrow is quadratic. The reads grow near linearly with `n`.
#[test]
fn clobbers_before_many_borrows_read_linearly() {
    let reads = |n: usize| {
        let mut b = Builder::new("f");
        let xs = b.param("xs", Type::array(Type::STRING));
        let mut stmts: Vec<Statement> = (0..n).map(|_| call(vec![], vec![])).collect();
        for i in 0..n {
            let x = b.local(&format!("b_{i}"), Type::STRING);
            b.owner(x, xs);
            stmts.extend([
                assign(x, Rvalue::Borrow(first(xs))),
                show(read(x)),
                Statement::End(x),
            ]);
        }
        stmts.push(Statement::Release(xs));
        b.block(stmts, ret());
        let f = b.finish();
        READS.set(0);
        assert_eq!(certify(&f), Ok(()));
        READS.get()
    };
    assert_near_linear(reads(100), reads(200), reads(300));
}

/// `n` writes to `xs`, then `n` short borrows of `xs`, all in one block, as pair removal makes
/// of `xs[0] = i` lines and then `print(xs == xs)` lines: a walk over the root's kills from
/// the block's start for each borrow is quadratic. The reads grow near linearly with `n`.
#[test]
fn root_writes_before_many_borrows_should_read_linearly() {
    let reads = |n: usize| {
        let mut b = Builder::new("f");
        let xs = b.param("xs", Type::array(Type::STRING));
        let mut stmts: Vec<Statement> = (0..n).map(|_| make_unique(whole(xs))).collect();
        for i in 0..n {
            let x = b.local(&format!("b_{i}"), Type::array(Type::STRING));
            b.owner(x, xs);
            stmts.extend([
                assign(x, Rvalue::Borrow(whole(xs))),
                show(read(x)),
                Statement::End(x),
            ]);
        }
        stmts.push(Statement::Release(xs));
        b.block(stmts, ret());
        let f = b.finish();
        READS.set(0);
        assert_eq!(certify(&f), Ok(()));
        READS.get()
    };
    assert_near_linear(reads(100), reads(200), reads(300));
}

/// `t = borrow o.0; u = borrow t; end u; end t`, `n` times in one block: `t` is a seed `n`
/// times over, and `t`'s `n` edges are walked once, not once per seed. The reads grow near
/// linearly with `n`.
#[test]
fn repeated_borrows_into_one_local_read_linearly() {
    let reads = |n: usize| {
        let mut b = Builder::new("f");
        let o = b.param("o", object());
        let t = b.local("t", Type::STRING);
        let u = b.local("u", Type::STRING);
        b.owner(t, o);
        b.owner(u, o);
        let mut stmts = Vec::new();
        for _ in 0..n {
            stmts.extend([
                assign(t, Rvalue::Borrow(field(o))),
                assign(u, Rvalue::Borrow(whole(t))),
                Statement::End(u),
                Statement::End(t),
            ]);
        }
        stmts.push(Statement::Release(o));
        b.block(stmts, ret());
        let function = b.finish();
        READS.set(0);
        assert_eq!(certify(&function), Ok(()));
        READS.get()
    };
    assert_near_linear(reads(100), reads(200), reads(300));
}

// The ported timeout tests, now through lowering, the ownership pass and the certifier, sized
// to check correctness; counted tests pin their cost.

/// `match e` over `variants` variants, each arm `V{i}(s) {guard} => s`, with `head` before it.
fn wide_match(
    variants: usize,
    params: &str,
    head: &str,
    guard: impl Fn(usize) -> String,
) -> String {
    let variant_list = (0..variants)
        .map(|i| format!("    V{i}(string)\n"))
        .collect::<Vec<_>>()
        .concat();
    let arms = (0..variants)
        .map(|i| format!("        V{i}(s){} => s\n", guard(i)))
        .collect::<Vec<_>>()
        .concat();
    format!(
        "enum E {{\n{variant_list}}}\nfn f(e: E{params}) -> string {{\n{head}    match e {{\n{arms}        _ => \"\"\n    }}\n}}"
    )
}

/// How often the printed mir of `src` moves an `s`.
fn moves_of_s(src: &str) -> usize {
    let program = checked(src);
    print(&build(&program), &program).matches("move s#").count()
}

/// The counted tests `wide_guard_probes_once_per_read` (lowering) and
/// `liveness_reads_grow_linearly` (ownership) pin the cost of these passes.
#[test]
fn many_guarded_arms_mark_last_uses() {
    const VARIANTS: usize = 100;
    let src = wide_match(VARIANTS, ", keep: bool", "", |_| " if keep".to_owned());
    // Each arm's `s` is read once, in its body, so every read is its last use.
    assert_eq!(moves_of_s(&src), VARIANTS);
}

/// The counted tests `liveness_reads_grow_linearly` (ownership) and
/// `scope_release_gap_is_sparse` (certifier) pin the cost of these passes.
#[test]
fn many_guards_of_distinct_locals_mark_last_uses() {
    const VARIANTS: usize = 100;
    let locals = (0..VARIANTS)
        .map(|i| format!("    let g{i} = c\n"))
        .collect::<Vec<_>>()
        .concat();
    let src = wide_match(VARIANTS, ", c: bool", &locals, |i| format!(" if g{i}"));
    assert_eq!(moves_of_s(&src), VARIANTS);
}

/// A guard walked again inside each guard around it is exponential in the depth, so this test
/// hangs instead of failing; its keep-alive override is in `.config/nextest.toml`.
#[test]
fn nested_guards_should_mark_last_uses() {
    crate::on_compiler_stack(|| {
        const DEPTH: usize = 48;
        let guard = (0..DEPTH).fold("c".to_owned(), |inner, _| {
            format!("match c {{\n true if {inner} => true\n _ => false\n }}")
        });
        let src = format!(
            "enum E {{\n    V(string)\n    W\n}}\nfn f(e: E, c: bool) -> string {{\n    match e {{\n        V(s) if {guard} => s\n        _ => \"\"\n    }}\n}}"
        );
        assert_eq!(moves_of_s(&src), 1);
    });
}

/// `match e` over `variants` variants, each arm `V{i}(s) => s`. Arm `i`'s test hangs off arm
/// `i - 1`'s failure edge, and the join has one predecessor per arm.
fn many_arms(variants: usize) -> String {
    let variant_list = (0..variants)
        .map(|i| format!("    V{i}(string)\n"))
        .collect::<Vec<_>>()
        .concat();
    let arms = (0..variants)
        .map(|i| format!("        V{i}(s) => s\n"))
        .collect::<Vec<_>>()
        .concat();
    format!(
        "enum E {{\n{variant_list}}}\nfn f(e: E) -> string {{\n    match e {{\n{arms}    }}\n}}"
    )
}

/// `arm_chain_reads_linearly` pins the cost of this shape.
#[test]
fn many_arms_mark_last_uses() {
    const VARIANTS: usize = 100;
    // Each arm's `s` is read once, so every read is its last use.
    assert_eq!(moves_of_s(&many_arms(VARIANTS)), VARIANTS);
}

/// The dominators of an arm chain: iterative dominators, or a dominator search without path
/// compression, are quadratic in the arms. The reads grow near linearly with them.
#[test]
fn arm_chain_reads_linearly() {
    let reads = |n: usize| {
        let program = build(&checked(&many_arms(n)));
        let f = &program.functions[0];
        READS.set(0);
        assert_eq!(certify(f), Ok(()));
        READS.get()
    };
    assert_near_linear(reads(100), reads(200), reads(300));
}

// Reuse tokens and `take_apart`.

/// `e`, an owned parameter of enum 0. `Builder::local` never counts an enum, so it is counted
/// here, as an enum with a box is.
pub(super) fn enum_param(b: &mut Builder) -> LocalId {
    let e = b.param("e", Type::intern(TypeKind::Enum(EnumId(0), TypeArgs::NONE)));
    b.function.locals[e.0].counted = true;
    e
}

/// A token of enum 0.
pub(super) fn token(b: &mut Builder) -> LocalId {
    b.token(
        "tok",
        Type::intern(TypeKind::Enum(EnumId(0), TypeArgs::NONE)),
    )
}

/// `take_apart scrutinee: tok = token (scrutinee as 0).0`, and each of `bindings` moved from
/// the same place.
pub(super) fn take_apart(scrutinee: LocalId, tok: LocalId, bindings: &[LocalId]) -> Statement {
    Statement::TakeApart {
        scrutinee,
        tokens: vec![(tok, payload(scrutinee))],
        bindings: bindings.iter().map(|&b| (b, payload(scrutinee))).collect(),
        rest: Vec::new(),
    }
}

/// Each iteration builds `x` and takes it apart, and the `continue` edge scope releases the
/// token, which would release the box's contents again.
#[test]
fn token_scope_released_on_a_continue_edge_is_rejected() {
    let mut b = Builder::new("f");
    let c = b.param("c", Type::BOOL);
    let x = b.local("x", Type::intern(TypeKind::Enum(EnumId(0), TypeArgs::NONE)));
    b.function.locals[x.0].counted = true;
    let tok = token(&mut b);
    b.scope(x, BlockId(1));
    b.scope(tok, BlockId(1));
    b.block(vec![], goto(1));
    b.block(
        vec![
            assign(
                x,
                Rvalue::Variant {
                    id: EnumId(0),
                    variant: 0,
                    args: Vec::new(),
                    reuse: Vec::new(),
                },
            ),
            take_apart(x, tok, &[]),
        ],
        branch(c, 2, 3),
    );
    b.block(vec![Statement::ScopeRelease(tok)], goto(1));
    b.block(vec![Statement::Free(tok)], ret());
    b.add_loop(BlockId(0), BlockId(1), vec![BlockId(1), BlockId(2)]);
    rejects(&b.finish(), 2, tok, Rule::Token);
}

#[test]
fn free_of_a_freed_token_is_rejected() {
    let mut b = Builder::new("f");
    let e = enum_param(&mut b);
    let tok = token(&mut b);
    b.block(
        vec![
            take_apart(e, tok, &[]),
            Statement::Free(tok),
            Statement::Free(tok),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, tok, Rule::Token);
}

/// A free of an empty token leaves it empty, as a scope release does, so a second free on the
/// same path frees `null` again.
#[test]
fn free_of_an_empty_token_leaves_it_empty() {
    let mut b = Builder::new("f");
    let tok = token(&mut b);
    b.block(vec![Statement::Free(tok), Statement::Free(tok)], ret());
    assert_eq!(certify(&b.finish()), Ok(()));
}

#[test]
fn token_leaked_on_one_path_is_rejected() {
    let mut b = Builder::new("f");
    let e = enum_param(&mut b);
    let c = b.param("c", Type::BOOL);
    let tok = token(&mut b);
    b.block(vec![take_apart(e, tok, &[])], branch(c, 1, 2));
    b.block(vec![Statement::Free(tok)], ret());
    b.block(vec![], ret());
    rejects(&b.finish(), 2, tok, Rule::Return);
}

/// The token is owned where the `match` took `e` apart and empty where it released `e`: the
/// `free` sees {owned, empty}, which its helper's `null` test covers.
#[test]
fn free_of_a_token_that_may_be_empty_is_accepted() {
    let mut b = Builder::new("f");
    let e = enum_param(&mut b);
    let c = b.param("c", Type::BOOL);
    let tok = token(&mut b);
    b.block(vec![], branch(c, 1, 2));
    b.block(vec![take_apart(e, tok, &[])], goto(3));
    b.block(vec![Statement::Release(e)], goto(3));
    b.block(vec![Statement::Free(tok)], ret());
    let f = b.finish();
    assert_eq!(certify(&f), Ok(()));
    let named: Vec<bool> = (0..f.locals.len()).map(|i| i == tok.0).collect();
    assert_eq!(
        scope_release_states(&f, &named).get(&(BlockId(3), 0)),
        Some(&(OWNED | EMPTY))
    );
}

#[test]
fn free_of_a_local_that_is_not_a_token_is_rejected() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    b.block(vec![literal(s), Statement::Free(s)], ret());
    rejects(&b.finish(), 0, s, Rule::Token);
}

/// `take_apart` consumes `e`, so a binding still borrowing from it breaks rule 3: lowering ends
/// each binding's borrow first.
#[test]
fn take_apart_while_a_binding_borrows_is_rejected() {
    let function = |end_first: bool| {
        let mut b = Builder::new("f");
        let e = enum_param(&mut b);
        let x = b.local("x", Type::STRING);
        let tok = token(&mut b);
        b.owner(x, e);
        let mut stmts = vec![borrow(x, e)];
        if end_first {
            stmts.push(Statement::End(x));
        }
        stmts.extend([
            take_apart(e, tok, &[x]),
            Statement::Release(x),
            Statement::Free(tok),
        ]);
        b.block(stmts, ret());
        (b.finish(), x)
    };
    let (f, x) = function(false);
    rejects(&f, 0, x, Rule::Borrow);
    assert_eq!(certify(&function(true).0), Ok(()));
}

/// `dest = variant V(_) into [tok]`, a construction of enum 0 that builds into `tok`.
pub(super) fn reused(dest: LocalId, tok: LocalId) -> Statement {
    assign(
        dest,
        Rvalue::Variant {
            id: EnumId(0),
            variant: 0,
            args: vec![Operand::Const(Const::Int(1, Type::I64))],
            reuse: vec![Some(tok)],
        },
    )
}

/// `take_apart e: tok = ..`, then `x = variant V(1) into [tok]`, then `free tok`.
pub(super) fn free_after_reuse() -> (Function, LocalId) {
    let mut b = Builder::new("f");
    let e = enum_param(&mut b);
    let x = b.local("x", Type::intern(TypeKind::Enum(EnumId(0), TypeArgs::NONE)));
    let tok = token(&mut b);
    b.block(
        vec![
            take_apart(e, tok, &[]),
            reused(x, tok),
            Statement::Free(tok),
        ],
        ret(),
    );
    (b.finish(), tok)
}

/// The construction empties the token, so the `free` sees {empty}.
#[test]
fn free_after_reuse_is_accepted() {
    let (f, tok) = free_after_reuse();
    assert_eq!(certify(&f), Ok(()));
    let named: Vec<bool> = (0..f.locals.len()).map(|i| i == tok.0).collect();
    assert_eq!(
        scope_release_states(&f, &named).get(&(BlockId(0), 2)),
        Some(&EMPTY)
    );
}

#[test]
fn reuse_of_a_token_twice_is_rejected() {
    let mut b = Builder::new("f");
    let e = enum_param(&mut b);
    let x = b.local("x", Type::intern(TypeKind::Enum(EnumId(0), TypeArgs::NONE)));
    let y = b.local("y", Type::intern(TypeKind::Enum(EnumId(0), TypeArgs::NONE)));
    let tok = token(&mut b);
    b.block(
        vec![
            take_apart(e, tok, &[]),
            reused(x, tok),
            reused(y, tok),
            Statement::Free(tok),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, tok, Rule::Consume);
}

// `any`: a conversion consumes its operand, and a call through a table reads its receiver in place
// and consumes its other arguments.

/// An `any` type, of the interface with id 0.
fn any_value() -> Type {
    Type::intern(TypeKind::Any(tir::InterfaceId(0), TypeArgs::NONE))
}

/// `call_through(args)`: the call of the first requirement of interface 0 through a table, with
/// a `unit` result.
fn dyn_call(args: Vec<Operand>) -> Statement {
    let muts = vec![false; args.len()];
    dyn_call_muts(args, muts)
}

/// `dyn_call` with the given `mut` flags, one for each of `args`.
fn dyn_call_muts(args: Vec<Operand>, muts: Vec<bool>) -> Statement {
    Statement::Assign {
        dest: None,
        value: Rvalue::DynCall {
            interface: tir::InterfaceId(0),
            iargs: TypeArgs::NONE,
            method: 0,
            modes: muts
                .into_iter()
                .map(|m| {
                    if m {
                        tir::DynArgMode::Mut
                    } else {
                        tir::DynArgMode::Owned
                    }
                })
                .collect(),
            args,
        },
    }
}

/// A call through a table leaves its receiver live: a later read and its release are accepted.
#[test]
fn a_call_through_a_table_should_leave_its_receiver_live() {
    let mut b = Builder::new("f");
    let s = b.param("s", any_value());
    b.block(
        vec![
            dyn_call(vec![read(s)]),
            show(read(s)),
            Statement::Release(s),
        ],
        ret(),
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// An argument of a call through a table is consumed, so a read after the call needs a copy
/// before it: without one, `t` is gone.
#[test]
fn a_read_of_an_owned_argument_after_a_call_through_a_table_should_be_rejected() {
    let mut b = Builder::new("f");
    let s = b.param("s", any_value());
    let t = b.local("t", Type::STRING);
    b.block(
        vec![
            literal(t),
            dyn_call(vec![read(s), Operand::Move(t)]),
            show(read(t)),
            Statement::Release(s),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, t, Rule::Read);
}

// The `out` of a `mut` argument follows its call.

/// `dest = out index`.
fn out(dest: LocalId, index: usize) -> Statement {
    assign(dest, Rvalue::Out { index })
}

/// GIVEN a block with an `out 0` and no call before it
/// WHEN the function is certified
/// THEN it is rejected for the `out`'s destination
#[test]
fn out_with_no_call_should_be_rejected() {
    let mut b = Builder::new("f");
    let t = b.local("t", Type::I64);
    b.block(vec![out(t, 0)], ret());
    rejects(&b.finish(), 0, t, Rule::Out);
}

/// GIVEN `call f(t)`, a second call, and then `t = out 0`
/// WHEN the function is certified, once with a `Call` and once with a `DynCall` as the second
/// THEN it is rejected: the nearest call before the `out` is the second, which does not take `t`
#[test]
fn out_after_a_second_call_should_be_rejected() {
    let int = |n| Operand::Const(Const::Int(n, Type::I64));
    for second in [
        call(vec![int(1)], vec![false]),
        dyn_call(vec![int(1), int(2)]),
    ] {
        let mut b = Builder::new("f");
        let t = b.local("t", Type::I64);
        b.block(
            vec![
                assign(t, Rvalue::Use(int(0))),
                call(vec![read(t)], vec![false]),
                second,
                out(t, 0),
            ],
            ret(),
        );
        rejects(&b.finish(), 0, t, Rule::Out);
    }
}

/// GIVEN `dyn_call s(t)` and then `t = out 1`, whose `DynCall` flags the index 1 as `mut`, or
/// does not
/// WHEN the function is certified
/// THEN it is accepted with the flag, and rejected without it: codegen gives an out slot only to
/// a flagged argument, so an `out` of an unflagged one would read a slot that does not exist
#[test]
fn out_of_a_dyn_call_argument_should_need_its_flag() {
    for (flagged, accepted) in [(true, true), (false, false)] {
        let mut b = Builder::new("f");
        let s = b.param("s", any_value());
        let t = b.local("t", Type::I64);
        b.block(
            vec![
                assign(t, Rvalue::Use(Operand::Const(Const::Int(0, Type::I64)))),
                dyn_call_muts(vec![read(s), read(t)], vec![false, flagged]),
                out(t, 1),
                Statement::Release(s),
            ],
            ret(),
        );
        if accepted {
            assert_eq!(certify(&b.finish()), Ok(()), "flagged: {flagged}");
        } else {
            rejects(&b.finish(), 0, t, Rule::Out);
        }
    }
}

/// GIVEN `dyn_call move s` with `muts[0] == true`, followed by `s = out 0` and `release s`
/// WHEN the function is certified
/// THEN it is accepted: the call consumes `s` and `out 0` restores ownership of it
#[test]
fn dyn_call_with_mut_receiver_should_consume_and_accept_out_zero() {
    let mut b = Builder::new("f");
    let s = b.param("s", any_value());
    b.block(
        vec![
            dyn_call_muts(vec![Operand::Move(s)], vec![true]),
            out(s, 0),
            Statement::Release(s),
        ],
        ret(),
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// GIVEN `dyn_call move s` with `muts[0] == true` and no `out 0` before reading `s`
/// WHEN the function is certified
/// THEN it is rejected for reading `s` after the call consumed it
#[test]
fn dyn_call_with_mut_receiver_should_reject_read_without_out_zero() {
    let mut b = Builder::new("f");
    let s = b.param("s", any_value());
    b.block(
        vec![
            dyn_call_muts(vec![Operand::Move(s)], vec![true]),
            show(read(s)),
            Statement::Release(s),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, s, Rule::Read);
}

/// GIVEN `dyn_call s` (read, not moved) with `muts[0] == true`, followed by `s = out 0` and
/// `release s`
/// WHEN the function is certified
/// THEN it is rejected for `Rule::Consume`: a `mut` receiver must be moved into the call
#[test]
fn dyn_call_with_mut_receiver_should_reject_read_operand() {
    let mut b = Builder::new("f");
    let s = b.param("s", any_value());
    b.block(
        vec![
            dyn_call_muts(vec![read(s)], vec![true]),
            out(s, 0),
            Statement::Release(s),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, s, Rule::Consume);
}

/// GIVEN `dyn_call s` with `muts[0] == false`, followed by `s = out 0`
/// WHEN the function is certified
/// THEN it is rejected for `Rule::Out`: an unflagged receiver has no out slot
#[test]
fn out_zero_of_a_dyn_call_should_need_its_flag() {
    let mut b = Builder::new("f");
    let s = b.param("s", any_value());
    b.block(
        vec![
            dyn_call_muts(vec![read(s)], vec![false]),
            out(s, 0),
            Statement::Release(s),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, s, Rule::Out);
}

/// GIVEN `call f(move s)` and then `s = out 0`, where `f` takes its parameter with `mut`, or
/// without it
/// WHEN the function is certified with `f` among the program's functions
/// THEN it is accepted with `mut`, and rejected without it: codegen gives an out slot only to a
/// `mut` parameter, as for a call through a table
#[test]
fn out_of_a_call_argument_should_need_a_mut_parameter() {
    for mutable in [true, false] {
        let mut callee = Builder::new("f");
        callee.param("x", Type::STRING);
        let mut callee = callee.finish();
        callee.muts[0] = mutable;
        let mut b = Builder::new("g");
        let s = b.local("s", Type::STRING);
        b.block(
            vec![
                literal(s),
                call(vec![Operand::Move(s)], vec![false]),
                out(s, 0),
                Statement::Release(s),
            ],
            ret(),
        );
        let found = certify_in(&b.finish(), &[callee]);
        if mutable {
            assert_eq!(found, Ok(()));
        } else {
            let want = Violation {
                block: BlockId(0),
                local: s,
                rule: Rule::Out,
            };
            assert_eq!(found, Err(want));
        }
    }
}

/// GIVEN `call f(move s)`, a `release r` and then `s = out 0`
/// WHEN the function is certified
/// THEN it is accepted: a release stands between a call and its `out`, where a moved temporary
/// passed to a borrowed parameter is released after the call
#[test]
fn out_after_a_release_should_be_accepted() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    let r = b.local("r", Type::STRING);
    b.block(
        vec![
            literal(s),
            literal(r),
            call(vec![Operand::Move(s)], vec![false]),
            Statement::Release(r),
            out(s, 0),
            Statement::Release(s),
        ],
        ret(),
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// GIVEN `call f(move s, move u)` and then `s = out 0`, `u = out 1`
/// WHEN the function is certified
/// THEN it is accepted: one `out` may follow another
#[test]
fn out_after_another_out_should_be_accepted() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    let u = b.local("u", Type::STRING);
    b.block(
        vec![
            literal(s),
            literal(u),
            call(vec![Operand::Move(s), Operand::Move(u)], vec![false, false]),
            out(s, 0),
            out(u, 1),
            Statement::Release(s),
            Statement::Release(u),
        ],
        ret(),
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// GIVEN `call f(move s)` and then `u = out 0`, where `u` is not the argument
/// WHEN the function is certified
/// THEN it is rejected for `u`
#[test]
fn out_for_another_local_should_be_rejected() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    let u = b.local("u", Type::STRING);
    b.block(
        vec![
            literal(s),
            call(vec![Operand::Move(s)], vec![false]),
            out(u, 0),
            Statement::Release(u),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, u, Rule::Out);
}

/// GIVEN `b = borrow r`, `call f(move s)`, `end b` and then `s = out 0`
/// WHEN the function is certified
/// THEN it is accepted: pair removal turns the `release` after a call into an `end`
#[test]
fn out_after_an_end_should_be_accepted() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    let r = b.local("r", Type::STRING);
    let alias = b.local("alias", Type::STRING);
    b.owner(alias, r);
    b.block(
        vec![
            literal(s),
            literal(r),
            assign(alias, Rvalue::Borrow(whole(r))),
            call(vec![Operand::Move(s)], vec![false]),
            Statement::End(alias),
            out(s, 0),
            Statement::Release(s),
            Statement::Release(r),
        ],
        ret(),
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// `slice base[..]`, with the bounds left out.
fn slice_of(base: Operand, safe: bool) -> Rvalue {
    Rvalue::Slice {
        base,
        start: None,
        end: None,
        inclusive: false,
        safe,
        span: Span::new(0, 0),
    }
}

/// `xs`, a parameter that `t` borrows, and `d`, a slice that reads `t` in place. Both are
/// bound to `xs`.
fn slice_rig() -> (Builder, LocalId, LocalId, LocalId) {
    let mut b = Builder::new("f");
    let xs = b.param("xs", Type::array(Type::I64));
    let t = b.local("t", Type::array(Type::I64));
    let d = b.local("d", Type::array(Type::I64));
    b.owner(t, xs);
    b.owner(d, xs);
    (b, xs, t, d)
}

/// GIVEN `t = borrow xs` and `d = slice t` that reads the whole local `t`, and then `end d` and
/// `end t`
/// WHEN the function is certified
/// THEN it is accepted: the slice holds no count, so nothing releases it
#[test]
fn certify_should_accept_a_slice_that_borrows_its_base() {
    let (mut b, xs, t, d) = slice_rig();
    b.block(
        vec![
            assign(t, Rvalue::Borrow(whole(xs))),
            assign(d, slice_of(read(t), false)),
            show(read(d)),
            Statement::End(d),
            Statement::End(t),
            Statement::Release(xs),
        ],
        ret(),
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// GIVEN a slice that reads the borrow `t` in place, and a `release` of the slice
/// WHEN the function is certified
/// THEN it rejects the release of `d`: a slice that borrows holds no count to release
#[test]
fn certify_should_reject_a_release_of_a_slice_that_borrows() {
    let (mut b, xs, t, d) = slice_rig();
    b.block(
        vec![
            assign(t, Rvalue::Borrow(whole(xs))),
            assign(d, slice_of(read(t), false)),
            Statement::Release(d),
            Statement::End(t),
            Statement::Release(xs),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, d, Rule::Consume);
}

/// GIVEN a slice that reads the borrow `t` in place, and a `use move` of the slice
/// WHEN the function is certified
/// THEN it rejects the move of `d`: a slice that borrows is no owner to move from
#[test]
fn certify_should_reject_a_move_of_a_slice_that_borrows() {
    let (mut b, xs, t, d) = slice_rig();
    let u = b.local("u", Type::array(Type::I64));
    b.block(
        vec![
            assign(t, Rvalue::Borrow(whole(xs))),
            assign(d, slice_of(read(t), false)),
            assign(u, Rvalue::Use(Operand::Move(d))),
            Statement::Release(u),
            Statement::End(t),
            Statement::Release(xs),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, d, Rule::Consume);
}

/// GIVEN a `safe` slice that reads the whole local `t`: it releases its base when a check fails
/// WHEN the function is certified
/// THEN it rejects the read of `t`, which the slice would consume
#[test]
fn certify_should_reject_a_safe_slice_that_reads_a_whole_local() {
    let (mut b, xs, t, d) = slice_rig();
    b.block(
        vec![
            assign(t, Rvalue::Borrow(whole(xs))),
            assign(d, slice_of(read(t), true)),
            Statement::Release(d),
            Statement::End(t),
            Statement::Release(xs),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, t, Rule::Consume);
}

/// GIVEN a slice of a borrow of `xs`, and a `make_unique xs` while the slice is read after it
/// WHEN the function is certified
/// THEN it rejects the read of `d`: the slice borrows from `xs`, so a write to `xs` ends it
#[test]
fn certify_should_reject_a_root_write_while_a_slice_borrows() {
    let (mut b, xs, t, d) = slice_rig();
    b.block(
        vec![
            assign(t, Rvalue::Borrow(whole(xs))),
            assign(d, slice_of(read(t), false)),
            Statement::End(t),
            make_unique(whole(xs)),
            show(read(d)),
            Statement::End(d),
            Statement::Release(xs),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, d, Rule::Borrow);
}

/// GIVEN `t = borrow xs[0]` through an element, a slice of `t`, and a call before the slice is read
/// WHEN the function is certified
/// THEN it rejects the read of `d`: the call can replace the element, so the slice keeps the
/// clobbers of its base
#[test]
fn slice_that_borrows_should_keep_its_bases_clobbers() {
    let mut b = Builder::new("f");
    let xs = b.param("xs", Type::array(Type::array(Type::I64)));
    let t = b.local("t", Type::array(Type::I64));
    let d = b.local("d", Type::array(Type::I64));
    b.owner(t, xs);
    b.owner(d, xs);
    b.block(
        vec![
            assign(t, Rvalue::Borrow(first(xs))),
            assign(d, slice_of(read(t), false)),
            Statement::End(t),
            call(vec![], vec![]),
            show(read(d)),
            Statement::End(d),
            Statement::Release(xs),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, d, Rule::Borrow);
}

/// GIVEN a slice whose base reads the element `xs[0]`, which is a projection, and a `release` of
/// the slice
/// WHEN the function is certified
/// THEN it is accepted: only a whole local makes a slice borrow. No lowering makes this form; the
/// row holds the check on projections
#[test]
fn certify_should_not_take_a_slice_through_a_projection_as_a_borrow() {
    let mut b = Builder::new("f");
    let xs = b.param("xs", Type::array(Type::array(Type::I64)));
    let d = b.local("d", Type::array(Type::I64));
    b.block(
        vec![
            assign(d, slice_of(Operand::Read(first(xs)), false)),
            Statement::Release(d),
            Statement::Release(xs),
        ],
        ret(),
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// GIVEN a slice that reads the borrow `t` in place, and a `make_unique` of the slice
/// WHEN the function is certified
/// THEN it rejects the write through `d`: a slice that borrows shares the block of `xs`
#[test]
fn certify_should_reject_a_write_through_a_slice_that_borrows() {
    let (mut b, xs, t, d) = slice_rig();
    b.block(
        vec![
            assign(t, Rvalue::Borrow(whole(xs))),
            assign(d, slice_of(read(t), false)),
            make_unique(whole(d)),
            Statement::End(d),
            Statement::End(t),
            Statement::Release(xs),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, d, Rule::WriteBorrowed);
}

/// GIVEN a string `s` scoped at `bb1`, a block that no edge reaches, and a release of `s` in `bb0`
/// WHEN the function is certified
/// THEN it rejects the release with the scope rule: a scope block that never runs holds no
/// region, so it dominates nothing
#[test]
fn certify_should_reject_a_mention_when_the_scope_block_is_unreachable() {
    let mut b = Builder::new("f");
    let s = b.local("s", Type::STRING);
    b.scope(s, BlockId(1));
    b.block(vec![fresh(s), Statement::Release(s)], ret());
    b.block(vec![], ret());
    rejects(&b.finish(), 0, s, Rule::Scope);
}

/// GIVEN a block that consumes `s` in place and then `t` in place
/// WHEN the function is certified
/// THEN it reports `s`: of two violations in one block, the first one wins
#[test]
fn certify_should_report_the_first_violation_of_a_block() {
    let mut b = Builder::new("f");
    let s = b.param("s", Type::STRING);
    let t = b.param("t", Type::STRING);
    b.block(
        vec![
            call(vec![read(s)], vec![false]),
            call(vec![read(t)], vec![false]),
            Statement::Release(s),
            Statement::Release(t),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, s, Rule::Consume);
}

/// GIVEN a borrow that has no destination, whose result nothing keeps
/// WHEN the function is certified
/// THEN it is accepted: no local borrows from `xs`, so no edge or unstable mark follows. No
/// lowering makes this form; the row holds the check on the destination
#[test]
fn certify_should_accept_a_borrow_that_has_no_destination() {
    let mut b = Builder::new("f");
    let xs = b.param("xs", Type::array(Type::STRING));
    b.block(
        vec![
            Statement::Assign {
                dest: None,
                value: Rvalue::Borrow(first(xs)),
            },
            Statement::Release(xs),
        ],
        ret(),
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// GIVEN a store of the element `ys[0]` of an `i64` array into `xs[0]`, with no `take`
/// WHEN the function is certified
/// THEN it is accepted: a read of a place with a projection is no counted value, though the
/// local `ys` is counted, so the store needs no `take`
#[test]
fn certify_should_not_ask_a_take_for_a_store_of_an_element_read() {
    let mut b = Builder::new("f");
    let xs = b.param("xs", Type::array(Type::I64));
    let ys = b.param("ys", Type::array(Type::I64));
    b.block(
        vec![
            Statement::Store {
                place: first(xs),
                value: Operand::Read(first(ys)),
                reuse: None,
            },
            Statement::Release(xs),
            Statement::Release(ys),
        ],
        ret(),
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// GIVEN one call with `n` `mut` arguments `mut s_k.xs` on `n` struct locals
/// WHEN the certifier checks Rule 6 on the built function
/// THEN the open-take lookups grow in proportion to `n`
#[test]
fn open_takes_should_cost_one_lookup_per_mention() {
    use std::fmt::Write as _;
    let steps = |n: usize| {
        let mut decls = String::new();
        let mut params = String::new();
        let mut body = String::new();
        let mut args = String::new();
        let mut prints = String::new();
        for i in 0..n {
            if i > 0 {
                params.push_str(", ");
                args.push_str(", ");
            }
            writeln!(decls, "    let mut s{i} = S(xs: [0])").unwrap();
            write!(params, "mut x{i}: [i64]").unwrap();
            writeln!(body, "    x{i}[0] = 1").unwrap();
            write!(args, "mut s{i}.xs").unwrap();
            writeln!(prints, "    print(s{i}.xs)").unwrap();
        }
        let src = format!(
            "struct S {{ xs: [i64] }}\n\
             fn many({params}) {{\n{body}}}\n\
             fn main() {{\n{decls}    many({args})\n{prints}}}"
        );
        let program = checked(&src);
        let mir = build(&program);
        let main_fn = mir
            .functions
            .iter()
            .find(|f| f.name == "main")
            .expect("main exists");
        crate::mir::certify::TAKE_STEPS.set(0);
        assert_eq!(certify_in(main_fn, &mir.functions), Ok(()));
        crate::mir::certify::TAKE_STEPS.get()
    };
    assert_near_linear_at(16, steps);
}

/// GIVEN a block that takes `xs[i]`, stores back to `xs[i]`, and then assigns `i = 1`
/// WHEN the function is certified
/// THEN it is accepted because the store removed `i` from the open-take index count
#[test]
fn certify_should_allow_writing_an_index_local_after_its_store() {
    let mut b = Builder::new("f");
    let xs = b.param("xs", Type::array(Type::STRING));
    let i = b.local("i", Type::I64);
    let t = b.local("t", Type::STRING);
    let place = Place {
        projections: vec![Projection::Index {
            index: Operand::Read(whole(i)),
            span: Span::new(0, 0),
        }],
        ..whole(xs)
    };
    b.block(
        vec![
            assign(i, Rvalue::Use(Operand::Const(Const::Int(0, Type::I64)))),
            Statement::Take {
                dest: t,
                place: place.clone(),
            },
            Statement::Store {
                place,
                value: Operand::Move(t),
                reuse: None,
            },
            assign(i, Rvalue::Use(Operand::Const(Const::Int(1, Type::I64)))),
            Statement::Release(xs),
        ],
        ret(),
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

fn at_index(local: LocalId, index: Operand) -> Place {
    Place {
        projections: vec![Projection::Index {
            index,
            span: Span::new(0, 0),
        }],
        ..whole(local)
    }
}

fn ne_i64(lhs: Operand, rhs: Operand) -> Rvalue {
    Rvalue::Equal {
        negated: true,
        lhs,
        rhs,
        calls: false,
        none: None,
    }
}

/// GIVEN two takes `xs[0]` and `xs[1]` in one block with different integer constants
/// WHEN the function is certified
/// THEN it is accepted: different constant indexes are apart
#[test]
fn takes_of_two_literal_elements_should_certify() {
    let mut b = Builder::new("f");
    let xs = b.param("xs", Type::array(Type::STRING));
    let t0 = b.local("t0", Type::STRING);
    let t1 = b.local("t1", Type::STRING);
    let p0 = at_index(xs, Operand::Const(Const::Int(0, Type::I64)));
    let p1 = at_index(xs, Operand::Const(Const::Int(1, Type::I64)));
    b.block(
        vec![
            Statement::Take {
                dest: t0,
                place: p0.clone(),
            },
            Statement::Take {
                dest: t1,
                place: p1.clone(),
            },
            Statement::Store {
                place: p0,
                value: Operand::Move(t0),
                reuse: None,
            },
            Statement::Store {
                place: p1,
                value: Operand::Move(t1),
                reuse: None,
            },
            Statement::Release(xs),
        ],
        ret(),
    );
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// Builds the certified function for two element takes `xs[i]` and `xs[j]` behind `i != j`.
#[expect(
    clippy::too_many_lines,
    reason = "one arm per guard mutation row keeps all variants in one builder"
)]
fn guarded_two_takes(variant: &str) -> Function {
    let mut builder = Builder::new("f");
    let xs = builder.param("xs", Type::array(Type::STRING));
    let i = builder.param("i", Type::I64);
    let j = builder.param("j", Type::I64);
    let other_a = builder.param("p", Type::I64);
    let other_b = builder.param("q", Type::I64);
    let cond = builder.local("cond", Type::BOOL);
    let t0 = builder.local("t0", Type::STRING);
    let t1 = builder.local("t1", Type::STRING);
    let pi = at_index(xs, read(i));
    let pj = at_index(xs, read(j));
    if variant == "entry_block_loop" {
        builder.block(
            vec![
                Statement::Take {
                    dest: t0,
                    place: pi.clone(),
                },
                Statement::Take {
                    dest: t1,
                    place: pj.clone(),
                },
                Statement::Store {
                    place: pi,
                    value: Operand::Move(t0),
                    reuse: None,
                },
                Statement::Store {
                    place: pj,
                    value: Operand::Move(t1),
                    reuse: None,
                },
            ],
            Terminator::Goto(BlockId(1)),
        );
        builder.block(
            vec![assign(cond, ne_i64(read(i), read(j)))],
            Terminator::Branch {
                cond: read(cond),
                then: BlockId(0),
                else_: BlockId(2),
            },
        );
        builder.block(vec![Statement::Release(xs)], ret());
        return builder.finish();
    }
    let mut entry_stmts = match variant {
        "other_operands" => vec![assign(cond, ne_i64(read(other_a), read(other_b)))],
        "same_operand" => vec![assign(cond, ne_i64(read(i), read(i)))],
        "assign_i_after" => vec![
            assign(cond, ne_i64(read(i), read(j))),
            assign(i, Rvalue::Use(read(j))),
        ],
        "store_i_in_pred" => vec![
            assign(cond, ne_i64(read(i), read(j))),
            Statement::Store {
                place: first(i),
                value: Operand::Const(Const::Int(1, Type::I64)),
                reuse: None,
            },
        ],
        "store_cond_in_pred" => vec![
            assign(cond, ne_i64(read(i), read(j))),
            Statement::Store {
                place: first(cond),
                value: Operand::Const(Const::Bool(true)),
                reuse: None,
            },
        ],
        "self_clobber_i" => vec![assign(i, ne_i64(read(i), read(j)))],
        "reassign_cond" => vec![
            assign(cond, ne_i64(read(i), read(j))),
            assign(cond, Rvalue::Use(Operand::Const(Const::Bool(true)))),
        ],
        "or_with_other" => {
            let lhs_cond = builder.local("a", Type::BOOL);
            let rhs_cond = builder.local("c", Type::BOOL);
            vec![
                assign(lhs_cond, ne_i64(read(i), read(j))),
                assign(rhs_cond, ne_i64(read(other_a), read(other_b))),
                assign(
                    cond,
                    Rvalue::Binary {
                        op: BinaryOp::Or,
                        lhs: read(lhs_cond),
                        rhs: read(rhs_cond),
                        span: Span::new(0, 0),
                    },
                ),
            ]
        }
        _ => vec![assign(cond, ne_i64(read(i), read(j)))],
    };
    let branch_cond = match variant {
        "const_true" => {
            entry_stmts.clear();
            Operand::Const(Const::Bool(true))
        }
        "self_clobber_i" => read(i),
        _ => read(cond),
    };
    let (then_bb, else_bb) = match variant {
        "false_successor" => (BlockId(2), BlockId(1)),
        "same_successor" => (BlockId(1), BlockId(1)),
        _ => (BlockId(1), BlockId(2)),
    };
    builder.block(
        entry_stmts,
        Terminator::Branch {
            cond: branch_cond,
            then: then_bb,
            else_: else_bb,
        },
    );
    let mut take_stmts = vec![Statement::Take {
        dest: t0,
        place: pi.clone(),
    }];
    if variant == "assign_j_between" {
        take_stmts.push(assign(j, Rvalue::Use(read(i))));
    } else if variant == "store_j_between" {
        take_stmts.push(Statement::Store {
            place: first(j),
            value: Operand::Const(Const::Int(1, Type::I64)),
            reuse: None,
        });
    }
    take_stmts.extend([
        Statement::Take {
            dest: t1,
            place: pj.clone(),
        },
        Statement::Store {
            place: pi,
            value: Operand::Move(t0),
            reuse: None,
        },
        Statement::Store {
            place: pj,
            value: Operand::Move(t1),
            reuse: None,
        },
        Statement::Release(xs),
    ]);
    builder.block(take_stmts, ret());
    let (else_stmts, else_term) = if variant == "second_pred" {
        (vec![], Terminator::Goto(BlockId(1)))
    } else {
        (vec![Statement::Release(xs)], ret())
    };
    builder.block(else_stmts, else_term);
    builder.finish()
}

/// GIVEN two takes `xs[i]` and `xs[j]` in `bb1`, whose only predecessor `bb0` branches on `i != j`
/// WHEN the function is certified
/// THEN it is accepted
#[test]
fn takes_of_two_elements_behind_their_test_should_certify() {
    let func = guarded_two_takes("valid");
    assert_eq!(certify(&func), Ok(()));
}

/// GIVEN the guarded two-element take function changed in one way per row
/// WHEN each mutated function is certified
/// THEN every row is rejected with `Rule::Take`
#[test]
fn takes_of_two_elements_without_a_test_should_break_rule_6() {
    let variants = [
        "const_true",
        "other_operands",
        "false_successor",
        "same_successor",
        "assign_i_after",
        "store_i_in_pred",
        "store_cond_in_pred",
        "self_clobber_i",
        "assign_j_between",
        "store_j_between",
        "second_pred",
        "or_with_other",
        "reassign_cond",
        "same_operand",
        "entry_block_loop",
    ];
    for variant in variants {
        let func = guarded_two_takes(variant);
        let Err(err) = certify(&func) else {
            panic!("row `{variant}` should fail");
        };
        assert_eq!(err.rule, Rule::Take, "row `{variant}`: {err:?}");
    }
}

/// GIVEN `t0 = take a[i]`, `t1 = take xs[a[j]]`, and a later Rule 6 violation on `ys`
/// WHEN the function is certified behind `i != j`
/// THEN Rule 6 rejects `a` (the read of `a[j]` inside the second take's index), not `ys`
#[test]
fn take_index_read_behind_guard_should_break_rule_6() {
    let mut builder = Builder::new("f");
    let arr = builder.param("a", Type::array(Type::I64));
    let xs = builder.param("xs", Type::array(Type::STRING));
    let ys = builder.param("ys", Type::array(Type::STRING));
    let idx_a = builder.param("i", Type::I64);
    let idx_b = builder.param("j", Type::I64);
    let cond = builder.local("cond", Type::BOOL);
    let taken_a = builder.local("t0", Type::I64);
    let taken_x = builder.local("t1", Type::STRING);
    let taken_y0 = builder.local("t2", Type::STRING);
    let taken_y1 = builder.local("t3", Type::STRING);
    let taken_place = at_index(arr, read(idx_a));
    let index_place = at_index(arr, read(idx_b));
    let p_xs = at_index(xs, Operand::Read(index_place));
    let other_slot = at_index(ys, Operand::Const(Const::Int(0, Type::I64)));
    builder.block(
        vec![assign(cond, ne_i64(read(idx_a), read(idx_b)))],
        Terminator::Branch {
            cond: read(cond),
            then: BlockId(1),
            else_: BlockId(2),
        },
    );
    builder.block(
        vec![
            Statement::Take {
                dest: taken_a,
                place: taken_place.clone(),
            },
            Statement::Take {
                dest: taken_x,
                place: p_xs.clone(),
            },
            Statement::Take {
                dest: taken_y0,
                place: other_slot.clone(),
            },
            Statement::Take {
                dest: taken_y1,
                place: other_slot.clone(),
            },
            Statement::Store {
                place: taken_place,
                value: Operand::Read(whole(taken_a)),
                reuse: None,
            },
            Statement::Store {
                place: p_xs,
                value: Operand::Move(taken_x),
                reuse: None,
            },
            Statement::Store {
                place: other_slot.clone(),
                value: Operand::Move(taken_y0),
                reuse: None,
            },
            Statement::Store {
                place: other_slot,
                value: Operand::Move(taken_y1),
                reuse: None,
            },
            Statement::Release(arr),
            Statement::Release(xs),
            Statement::Release(ys),
        ],
        ret(),
    );
    builder.block(
        vec![
            Statement::Release(arr),
            Statement::Release(xs),
            Statement::Release(ys),
        ],
        ret(),
    );
    let Err(err) = certify(&builder.finish()) else {
        panic!("index read of taken array should fail Rule 6");
    };
    assert_eq!(
        err,
        Violation {
            block: BlockId(1),
            local: arr,
            rule: Rule::Take,
        }
    );
}

/// GIVEN `n` distinct roots each with two runtime-indexed takes behind one `And` chain of guards
/// WHEN the certifier checks Rule 6 on the function
/// THEN `TAKE_STEPS` grows linearly in `n`
#[test]
fn open_guarded_takes_should_scale_linearly() {
    let steps = |count: usize| {
        let mut builder = Builder::new("f");
        let mut roots = Vec::with_capacity(count);
        let mut pairs = Vec::with_capacity(count);
        let mut entry = Vec::new();
        let mut prev_cond: Option<LocalId> = None;
        for num in 0..count {
            roots.push(builder.param(&format!("r{num}"), Type::array(Type::STRING)));
            let lhs = builder.param(&format!("i{num}"), Type::I64);
            let rhs = builder.param(&format!("j{num}"), Type::I64);
            pairs.push((lhs, rhs));
        }
        for (num, &(lhs, rhs)) in pairs.iter().enumerate() {
            let cmp = builder.local(&format!("c{num}"), Type::BOOL);
            entry.push(assign(cmp, ne_i64(read(lhs), read(rhs))));
            prev_cond = Some(match prev_cond {
                None => cmp,
                Some(acc) => {
                    let combined = builder.local(&format!("a{num}"), Type::BOOL);
                    entry.push(assign(
                        combined,
                        Rvalue::Binary {
                            op: BinaryOp::And,
                            lhs: read(acc),
                            rhs: read(cmp),
                            span: Span::new(0, 0),
                        },
                    ));
                    combined
                }
            });
        }
        let cond = prev_cond.expect("at least one guard");
        builder.block(
            entry,
            Terminator::Branch {
                cond: read(cond),
                then: BlockId(1),
                else_: BlockId(2),
            },
        );
        let mut take_stmts = Vec::new();
        let mut stores = Vec::new();
        let mut else_releases = Vec::new();
        for (&root, &(lhs, rhs)) in roots.iter().zip(&pairs) {
            let p0 = at_index(root, read(lhs));
            let p1 = at_index(root, read(rhs));
            let t0 = builder.local("t0", Type::STRING);
            let t1 = builder.local("t1", Type::STRING);
            take_stmts.push(Statement::Take {
                dest: t0,
                place: p0.clone(),
            });
            take_stmts.push(Statement::Take {
                dest: t1,
                place: p1.clone(),
            });
            stores.push(Statement::Store {
                place: p0,
                value: Operand::Move(t0),
                reuse: None,
            });
            stores.push(Statement::Store {
                place: p1,
                value: Operand::Move(t1),
                reuse: None,
            });
            else_releases.push(Statement::Release(root));
        }
        take_stmts.extend(stores);
        take_stmts.extend(roots.iter().copied().map(Statement::Release));
        builder.block(take_stmts, ret());
        builder.block(else_releases, ret());
        let func = builder.finish();
        crate::mir::certify::TAKE_STEPS.set(0);
        assert_eq!(certify(&func), Ok(()));
        crate::mir::certify::TAKE_STEPS.get()
    };
    assert_near_linear_at(16, steps);
}

/// Builds a two-dimensional index place `root[outer][inner]`.
fn at_two_indexes(root: LocalId, outer: Operand, inner: Operand) -> Place {
    Place {
        projections: vec![
            Projection::Index {
                index: outer,
                span: Span::new(0, 0),
            },
            Projection::Index {
                index: inner,
                span: Span::new(0, 0),
            },
        ],
        ..whole(root)
    }
}

/// GIVEN `n` 2D roots `g_m[i][k_m]` vs `g_m[j][l_m]` sharing one outer index pair `(i, j)`
/// WHEN the certifier checks Rule 6 with `And` of `(i != j) || (k_m != l_m)`
/// THEN `TAKE_STEPS` grows linearly in `n`
#[test]
fn shared_outer_index_2d_guarded_takes_should_scale_linearly() {
    let steps = |count: usize| {
        let mut builder = Builder::new("f");
        let outer_a = builder.param("i", Type::I64);
        let outer_b = builder.param("j", Type::I64);
        let mut roots = Vec::with_capacity(count);
        let mut inners = Vec::with_capacity(count);
        let mut prev_cond: Option<LocalId> = None;
        for num in 0..count {
            roots.push(builder.param(&format!("g{num}"), Type::array(Type::array(Type::STRING))));
            let inner_a = builder.param(&format!("k{num}"), Type::I64);
            let inner_b = builder.param(&format!("l{num}"), Type::I64);
            inners.push((inner_a, inner_b));
        }
        let outer_cmp = builder.local("outer", Type::BOOL);
        let mut entry = vec![assign(outer_cmp, ne_i64(read(outer_a), read(outer_b)))];
        for (num, &(inner_a, inner_b)) in inners.iter().enumerate() {
            let inner_cmp = builder.local(&format!("ik{num}"), Type::BOOL);
            let clause = builder.local(&format!("cl{num}"), Type::BOOL);
            entry.push(assign(inner_cmp, ne_i64(read(inner_a), read(inner_b))));
            entry.push(assign(
                clause,
                Rvalue::Binary {
                    op: BinaryOp::Or,
                    lhs: read(outer_cmp),
                    rhs: read(inner_cmp),
                    span: Span::new(0, 0),
                },
            ));
            prev_cond = Some(match prev_cond {
                None => clause,
                Some(acc) => {
                    let combined = builder.local(&format!("a{num}"), Type::BOOL);
                    entry.push(assign(
                        combined,
                        Rvalue::Binary {
                            op: BinaryOp::And,
                            lhs: read(acc),
                            rhs: read(clause),
                            span: Span::new(0, 0),
                        },
                    ));
                    combined
                }
            });
        }
        let cond = prev_cond.expect("at least one guard");
        builder.block(
            entry,
            Terminator::Branch {
                cond: read(cond),
                then: BlockId(1),
                else_: BlockId(2),
            },
        );
        let mut take_stmts = Vec::new();
        let mut stores = Vec::new();
        let mut else_releases = Vec::new();
        for (&root, &(inner_a, inner_b)) in roots.iter().zip(&inners) {
            let p0 = at_two_indexes(root, read(outer_a), read(inner_a));
            let p1 = at_two_indexes(root, read(outer_b), read(inner_b));
            let t0 = builder.local("t0", Type::STRING);
            let t1 = builder.local("t1", Type::STRING);
            take_stmts.push(Statement::Take {
                dest: t0,
                place: p0.clone(),
            });
            take_stmts.push(Statement::Take {
                dest: t1,
                place: p1.clone(),
            });
            stores.push(Statement::Store {
                place: p0,
                value: Operand::Move(t0),
                reuse: None,
            });
            stores.push(Statement::Store {
                place: p1,
                value: Operand::Move(t1),
                reuse: None,
            });
            else_releases.push(Statement::Release(root));
        }
        take_stmts.extend(stores);
        take_stmts.extend(roots.iter().copied().map(Statement::Release));
        builder.block(take_stmts, ret());
        builder.block(else_releases, ret());
        let func = builder.finish();
        crate::mir::certify::TAKE_STEPS.set(0);
        assert_eq!(certify(&func), Ok(()));
        crate::mir::certify::TAKE_STEPS.get()
    };
    assert_near_linear_at(16, steps);
}

fn logic_op(op: BinaryOp, lhs: LocalId, rhs: LocalId) -> Rvalue {
    Rvalue::Binary {
        op,
        lhs: read(lhs),
        rhs: read(rhs),
        span: Span::new(0, 0),
    }
}

/// GIVEN `n` `And` clauses sharing one growing `Or` chain in reverse order, plus non-`And` shared
/// `Or` wrappers
/// WHEN the certifier checks Rule 6 on takes guarded by the root pair
/// THEN `certify` succeeds and `TAKE_STEPS` grows linearly in `n`
#[test]
fn shared_or_chain_guarded_takes_should_scale_linearly() {
    let steps = |count: usize| {
        let mut builder = Builder::new("f");
        let root = builder.param("xs", Type::array(Type::STRING));
        let idx_a = builder.param("i", Type::I64);
        let idx_b = builder.param("j", Type::I64);
        let mut extras = Vec::with_capacity(count);
        for num in 0..count {
            extras.push((
                builder.param(&format!("p{num}"), Type::I64),
                builder.param(&format!("q{num}"), Type::I64),
            ));
        }
        let base = builder.local("o0", Type::BOOL);
        let mut entry = vec![assign(base, ne_i64(read(idx_a), read(idx_b)))];
        let mut chain = vec![base];
        for (num, &(lhs, rhs)) in extras.iter().enumerate() {
            let cmp = builder.local(&format!("c{num}"), Type::BOOL);
            let or_node = builder.local(&format!("o{}", num + 1), Type::BOOL);
            let prev = *chain.last().expect("chain starts with base");
            entry.push(assign(cmp, ne_i64(read(lhs), read(rhs))));
            entry.push(assign(or_node, logic_op(BinaryOp::Or, prev, cmp)));
            chain.push(or_node);
        }
        // Build `And` in reverse order (`o_m && ... && o_0`) and include non-`And` wrappers over
        // the shared `Or` chain to stress both `seen_and` and cross-clause `visited_or`.
        let mut clauses: Vec<LocalId> = chain.iter().copied().rev().collect();
        for (num, &shared) in chain[1..].iter().rev().enumerate() {
            let wrap_cmp = builder.local(&format!("w{num}"), Type::BOOL);
            let wrap = builder.local(&format!("x{num}"), Type::BOOL);
            let (lhs, rhs) = extras[num];
            entry.push(assign(wrap_cmp, ne_i64(read(lhs), read(rhs))));
            entry.push(assign(wrap, logic_op(BinaryOp::Or, shared, wrap_cmp)));
            clauses.insert(0, wrap);
        }
        let mut prev_cond = clauses[0];
        for (num, &clause) in clauses.iter().enumerate().skip(1) {
            let combined = builder.local(&format!("a{num}"), Type::BOOL);
            entry.push(assign(combined, logic_op(BinaryOp::And, prev_cond, clause)));
            prev_cond = combined;
        }
        builder.block(
            entry,
            Terminator::Branch {
                cond: read(prev_cond),
                then: BlockId(1),
                else_: BlockId(2),
            },
        );
        let (p0, p1) = (at_index(root, read(idx_a)), at_index(root, read(idx_b)));
        let (t0, t1) = (
            builder.local("t0", Type::STRING),
            builder.local("t1", Type::STRING),
        );
        let take_block = vec![
            Statement::Take {
                dest: t0,
                place: p0.clone(),
            },
            Statement::Take {
                dest: t1,
                place: p1.clone(),
            },
            Statement::Store {
                place: p0,
                value: Operand::Move(t0),
                reuse: None,
            },
            Statement::Store {
                place: p1,
                value: Operand::Move(t1),
                reuse: None,
            },
            Statement::Release(root),
        ];
        builder.block(take_block, ret());
        builder.block(vec![Statement::Release(root)], ret());
        let func = builder.finish();
        crate::mir::certify::TAKE_STEPS.set(0);
        assert_eq!(certify(&func), Ok(()));
        crate::mir::certify::TAKE_STEPS.get()
    };
    assert_near_linear_at(16, steps);
}

/// GIVEN `n` roots `g_m[i]`/`g_m[j]` guarded by one `Or` chain of `n` duplicate `i != j` leaves
/// WHEN the certifier checks Rule 6 on the function
/// THEN `certify` succeeds and `TAKE_STEPS` grows linearly in `n`
#[test]
fn duplicate_or_leaves_guarded_takes_should_scale_linearly() {
    let steps = |count: usize| {
        let mut builder = Builder::new("f");
        let idx_a = builder.param("i", Type::I64);
        let idx_b = builder.param("j", Type::I64);
        let mut roots = Vec::with_capacity(count);
        for num in 0..count {
            roots.push(builder.param(&format!("g{num}"), Type::array(Type::STRING)));
        }
        let mut entry = Vec::new();
        let mut prev: Option<LocalId> = None;
        for num in 0..count {
            let cmp = builder.local(&format!("c{num}"), Type::BOOL);
            entry.push(assign(cmp, ne_i64(read(idx_a), read(idx_b))));
            prev = Some(match prev {
                None => cmp,
                Some(acc) => {
                    let or_node = builder.local(&format!("o{num}"), Type::BOOL);
                    entry.push(assign(or_node, logic_op(BinaryOp::Or, acc, cmp)));
                    or_node
                }
            });
        }
        let cond = prev.expect("at least one leaf");
        builder.block(
            entry,
            Terminator::Branch {
                cond: read(cond),
                then: BlockId(1),
                else_: BlockId(2),
            },
        );
        let mut body = Vec::new();
        let mut else_releases = Vec::new();
        for &root in &roots {
            let p0 = at_index(root, read(idx_a));
            let p1 = at_index(root, read(idx_b));
            let (t0, t1) = (
                builder.local("t0", Type::STRING),
                builder.local("t1", Type::STRING),
            );
            body.push(Statement::Take {
                dest: t0,
                place: p0.clone(),
            });
            body.push(Statement::Take {
                dest: t1,
                place: p1.clone(),
            });
            body.push(Statement::Store {
                place: p0,
                value: Operand::Move(t0),
                reuse: None,
            });
            body.push(Statement::Store {
                place: p1,
                value: Operand::Move(t1),
                reuse: None,
            });
            else_releases.push(Statement::Release(root));
        }
        body.extend(roots.iter().copied().map(Statement::Release));
        builder.block(body, ret());
        builder.block(else_releases, ret());
        let func = builder.finish();
        crate::mir::certify::TAKE_STEPS.set(0);
        assert_eq!(certify(&func), Ok(()));
        crate::mir::certify::TAKE_STEPS.get()
    };
    assert_near_linear_at(16, steps);
}

/// GIVEN `n` duplicate `And` clauses `c_m = (i != j)` where block `B` overwrites `c_m` after
/// root `m`'s takes
/// WHEN the certifier checks Rule 6 on the function
/// THEN `certify` succeeds and `TAKE_STEPS` grows linearly in `n`
#[test]
fn killed_duplicate_and_clauses_should_scale_linearly() {
    let steps = |count: usize| {
        let mut builder = Builder::new("f");
        let idx_a = builder.param("i", Type::I64);
        let idx_b = builder.param("j", Type::I64);
        let mut roots = Vec::with_capacity(count);
        for num in 0..count {
            roots.push(builder.param(&format!("g{num}"), Type::array(Type::STRING)));
        }
        let mut entry = Vec::new();
        let mut clauses = Vec::with_capacity(count);
        let mut prev: Option<LocalId> = None;
        for num in 0..count {
            let cmp = builder.local(&format!("c{num}"), Type::BOOL);
            entry.push(assign(cmp, ne_i64(read(idx_a), read(idx_b))));
            clauses.push(cmp);
            prev = Some(match prev {
                None => cmp,
                Some(acc) => {
                    let and_node = builder.local(&format!("a{num}"), Type::BOOL);
                    entry.push(assign(and_node, logic_op(BinaryOp::And, acc, cmp)));
                    and_node
                }
            });
        }
        let cond = prev.expect("at least one clause");
        builder.block(
            entry,
            Terminator::Branch {
                cond: read(cond),
                then: BlockId(1),
                else_: BlockId(2),
            },
        );
        let mut body = Vec::new();
        let mut else_releases = Vec::new();
        for (&root, &clause) in roots.iter().zip(&clauses) {
            let p0 = at_index(root, read(idx_a));
            let p1 = at_index(root, read(idx_b));
            let (t0, t1) = (
                builder.local("t0", Type::STRING),
                builder.local("t1", Type::STRING),
            );
            body.push(Statement::Take {
                dest: t0,
                place: p0.clone(),
            });
            body.push(Statement::Take {
                dest: t1,
                place: p1.clone(),
            });
            body.push(Statement::Store {
                place: p0,
                value: Operand::Move(t0),
                reuse: None,
            });
            body.push(Statement::Store {
                place: p1,
                value: Operand::Move(t1),
                reuse: None,
            });
            body.push(assign(
                clause,
                Rvalue::Use(Operand::Const(Const::Bool(false))),
            ));
            else_releases.push(Statement::Release(root));
        }
        body.extend(roots.iter().copied().map(Statement::Release));
        builder.block(body, ret());
        builder.block(else_releases, ret());
        let func = builder.finish();
        crate::mir::certify::TAKE_STEPS.set(0);
        assert_eq!(certify(&func), Ok(()));
        crate::mir::certify::TAKE_STEPS.get()
    };
    assert_near_linear_at(16, steps);
}

#[test]
#[expect(clippy::too_many_lines, reason = "table of proof cases through `Some`")]
fn store_and_take_through_some_should_require_a_presence_test() {
    let rows: [Optionals; 6] = [
        (
            "store without test",
            |b, xs, rhs| {
                let stmts = vec![Statement::Store {
                    place: some(xs),
                    value: Operand::Const(Const::Int(1, Type::I64)),
                    reuse: None,
                }];
                b.block(released(stmts, &[xs, rhs]), ret());
            },
            Some(0),
        ),
        (
            "store with test",
            |b, xs, rhs| {
                b.block(vec![], test(whole(xs), 1, 2));
                let stmts = vec![Statement::Store {
                    place: some(xs),
                    value: Operand::Const(Const::Int(1, Type::I64)),
                    reuse: None,
                }];
                b.block(released(stmts, &[xs, rhs]), ret());
                b.block(released(vec![], &[xs, rhs]), ret());
            },
            None,
        ),
        (
            "take without test",
            |b, xs, rhs| {
                let old = b.local("old", Type::STRING);
                b.block(
                    vec![Statement::Take {
                        dest: old,
                        place: some(xs),
                    }],
                    Terminator::Goto(BlockId(1)),
                );
                b.block(vec![], test(whole(xs), 2, 3));
                let stmts = vec![Statement::Store {
                    place: some(xs),
                    value: Operand::Move(old),
                    reuse: None,
                }];
                b.block(released(stmts, &[xs, rhs]), ret());
                b.block(released(vec![Statement::Release(old)], &[xs, rhs]), ret());
            },
            Some(0),
        ),
        (
            "take, release old, concat, and store with test",
            |b, xs, rhs| {
                let old = b.local("old", Type::STRING);
                let copy = b.local("copy", Type::STRING);
                let joined = b.local("joined", Type::STRING);
                b.block(vec![], test(whole(xs), 1, 2));
                let stmts = vec![
                    assign(copy, Rvalue::Copy(some(xs))),
                    Statement::Take {
                        dest: old,
                        place: some(xs),
                    },
                    Statement::Release(old),
                    assign(
                        joined,
                        Rvalue::Concat {
                            lhs: Operand::Move(copy),
                            rhs: Operand::Move(rhs),
                        },
                    ),
                    Statement::Store {
                        place: some(xs),
                        value: Operand::Move(joined),
                        reuse: None,
                    },
                ];
                b.block(released(stmts, &[xs]), ret());
                b.block(released(vec![], &[xs, rhs]), ret());
            },
            None,
        ),
        (
            "unrelated release before store keeps proof",
            |b, xs, rhs| {
                b.block(vec![], test(whole(xs), 1, 2));
                let stmts = vec![
                    Statement::Release(rhs),
                    Statement::Store {
                        place: some(xs),
                        value: Operand::Const(Const::Int(1, Type::I64)),
                        reuse: None,
                    },
                ];
                b.block(released(stmts, &[xs]), ret());
                b.block(released(vec![], &[xs, rhs]), ret());
            },
            None,
        ),
        (
            "release of write root before store fails proof",
            |b, xs, rhs| {
                b.block(vec![], test(whole(xs), 1, 2));
                let stmts = vec![
                    Statement::Release(xs),
                    Statement::Store {
                        place: some(xs),
                        value: Operand::Const(Const::Int(1, Type::I64)),
                        reuse: None,
                    },
                ];
                b.block(released(stmts, &[rhs]), ret());
                b.block(released(vec![], &[xs, rhs]), ret());
            },
            Some(1),
        ),
    ];
    for (label, build, unproved) in rows {
        let mut b = Builder::new("f");
        let ty = if label.contains("take") {
            Type::optional(Type::STRING)
        } else {
            Type::optional(Type::I64)
        };
        let xs = b.param("xs", ty);
        let rhs = b.param("rhs", Type::STRING);
        build(&mut b, xs, rhs);
        certifies_or_leaves_unproved(&b.finish(), xs, unproved, label);
    }
}

#[test]
fn keeps_proofs_should_allow_unrelated_free_and_reject_released_index() {
    // GIVEN a present-tested optional write with an unrelated token `Free`.
    let mut free_ok = Builder::new("f");
    let xs = free_ok.param("xs", Type::optional(Type::I64));
    let tok = free_ok.token("tok", Type::STRING);
    free_ok.block(vec![fresh(tok)], test(whole(xs), 1, 2));
    free_ok.block(
        vec![
            Statement::Free(tok),
            Statement::Store {
                place: some(xs),
                value: Operand::Const(Const::Int(1, Type::I64)),
                reuse: None,
            },
            Statement::Release(xs),
        ],
        ret(),
    );
    free_ok.block(vec![Statement::Free(tok), Statement::Release(xs)], ret());

    // WHEN `certify` runs.
    // THEN the unrelated `Free` keeps the proof.
    assert_eq!(certify(&free_ok.finish()), Ok(()));

    // GIVEN a present-tested element-optional write where the index local is released first.
    let mut idx_bad = Builder::new("f");
    let arr = idx_bad.param("arr", Type::array(Type::optional(Type::I64)));
    let idx = idx_bad.param("idx", Type::I64);
    let place = Place {
        projections: vec![
            Projection::Index {
                index: Operand::Read(whole(idx)),
                span: Span::new(0, 0),
            },
            Projection::Some,
        ],
        ..whole(arr)
    };
    let tested = Place {
        projections: vec![place.projections[0].clone()],
        ..whole(arr)
    };
    idx_bad.block(vec![], test(tested, 1, 2));
    idx_bad.block(
        vec![
            Statement::Release(idx),
            Statement::Store {
                place,
                value: Operand::Const(Const::Int(1, Type::I64)),
                reuse: None,
            },
            Statement::Release(arr),
        ],
        ret(),
    );
    idx_bad.block(vec![Statement::Release(arr)], ret());

    // WHEN `certify` runs.
    // THEN releasing the index local fails the proof with `Rule::Unproved`.
    rejects(&idx_bad.finish(), 1, arr, Rule::Unproved);
}

#[test]
fn restores_proved_take_should_accept_take_call_out_store_and_reject_release_or_overlap() {
    let xs_id = LocalId(0);
    let valid_fn = || {
        let mut b = Builder::new("f");
        let xs = b.param("xs", Type::optional(Type::STRING));
        let taken = b.local("taken", Type::STRING);
        let trimmed = b.local("trimmed", Type::STRING);
        b.block(vec![], test(whole(xs), 1, 2));
        b.block(
            vec![
                Statement::Take {
                    dest: taken,
                    place: some(xs),
                },
                call(vec![Operand::Move(taken)], vec![false]),
                assign(taken, Rvalue::Out { index: 0 }),
                assign(trimmed, Rvalue::Trim(Operand::Move(taken))),
                Statement::Store {
                    place: some(xs),
                    value: Operand::Move(trimmed),
                    reuse: None,
                },
                Statement::Release(xs),
            ],
            ret(),
        );
        b.block(vec![Statement::Release(xs)], ret());
        b.finish()
    };
    assert_eq!(certify(&valid_fn()), Ok(()));

    let released_between = || {
        let mut b = Builder::new("f");
        let xs = b.param("xs", Type::optional(Type::STRING));
        let taken = b.local("taken", Type::STRING);
        b.block(vec![], test(whole(xs), 1, 2));
        b.block(
            vec![
                Statement::Take {
                    dest: taken,
                    place: some(xs),
                },
                Statement::Release(xs),
                Statement::Store {
                    place: some(xs),
                    value: Operand::Move(taken),
                    reuse: None,
                },
            ],
            ret(),
        );
        b.block(vec![Statement::Release(xs)], ret());
        b.finish()
    };
    assert_eq!(
        certify(&released_between()),
        Err(Violation {
            block: BlockId(1),
            local: xs_id,
            rule: Rule::Unproved,
        })
    );

    let overlap_take = || {
        let mut b = Builder::new("f");
        let xs = b.param("xs", Type::optional(Type::STRING));
        let taken = b.local("taken", Type::STRING);
        let taken2 = b.local("taken2", Type::STRING);
        b.block(vec![], test(whole(xs), 1, 2));
        b.block(
            vec![
                Statement::Take {
                    dest: taken,
                    place: some(xs),
                },
                Statement::Take {
                    dest: taken2,
                    place: whole(xs),
                },
                Statement::Store {
                    place: some(xs),
                    value: Operand::Move(taken),
                    reuse: None,
                },
                Statement::Release(taken2),
            ],
            ret(),
        );
        b.block(vec![Statement::Release(xs)], ret());
        b.finish()
    };
    rejects(&overlap_take(), 1, xs_id, Rule::Unproved);
}

#[test]
fn proved_should_keep_proofs_across_trim_and_check_copy_and_read() {
    let mut trim_ok = Builder::new("f");
    let xs = trim_ok.param("xs", Type::optional(Type::STRING));
    let other = trim_ok.param("other", Type::STRING);
    let trimmed = trim_ok.local("trimmed", Type::STRING);
    let out = trim_ok.local("out", Type::STRING);
    trim_ok.block(vec![], test(whole(xs), 1, 2));
    trim_ok.block(
        vec![
            assign(trimmed, Rvalue::Trim(Operand::Move(other))),
            assign(out, Rvalue::Copy(some(xs))),
            Statement::Release(trimmed),
            Statement::Release(out),
            Statement::Release(xs),
        ],
        ret(),
    );
    trim_ok.block(
        vec![Statement::Release(other), Statement::Release(xs)],
        ret(),
    );
    assert_eq!(certify(&trim_ok.finish()), Ok(()));

    let mut unproved_copy = Builder::new("f");
    let xs = unproved_copy.param("xs", Type::optional(Type::STRING));
    let out = unproved_copy.local("out", Type::STRING);
    unproved_copy.block(
        vec![
            assign(out, Rvalue::Copy(some(xs))),
            Statement::Release(out),
            Statement::Release(xs),
        ],
        ret(),
    );
    rejects(&unproved_copy.finish(), 0, xs, Rule::Unproved);

    let mut unproved_read = Builder::new("f");
    let xs = unproved_read.param("xs", Type::optional(Type::I64));
    let out = unproved_read.local("out", Type::I64);
    unproved_read.block(
        vec![assign(out, Rvalue::Use(Operand::Read(some(xs))))],
        ret(),
    );
    rejects(&unproved_read.finish(), 0, xs, Rule::Unproved);
}

/// GIVEN an outer boxed optional tested before one or more inner `TestPresent` blocks
/// WHEN `MakeUnique` targets the outer `Some` projection
/// THEN empty single-entry inner test blocks pass, and non-empty, self-none, and merge
/// predecessors fail with `Rule::Unproved`
#[test]
#[expect(clippy::too_many_lines, reason = "table of outer-some proof cases")]
fn make_unique_through_boxed_some_should_skip_empty_inner_test_blocks() {
    let inner_place = |root: LocalId| Place {
        projections: vec![Projection::Some, Projection::StructField { index: 0 }],
        ..whole(root)
    };
    let deeper_place = |root: LocalId| Place {
        projections: vec![
            Projection::Some,
            Projection::StructField { index: 0 },
            Projection::Some,
            Projection::StructField { index: 0 },
        ],
        ..whole(root)
    };
    let test_both = |place: Place, some_bb: usize, none_bb: usize| Terminator::TestPresent {
        place,
        some: BlockId(some_bb),
        none: BlockId(none_bb),
    };
    let done = |root: LocalId| (vec![Statement::Release(root)], ret());

    // Positive: one empty single-entry inner TestPresent block.
    {
        let mut b = Builder::new("f");
        let root = b.param("root", Type::optional(Type::STRING));
        b.block(vec![], test_both(whole(root), 1, 3));
        b.block(vec![], test_both(inner_place(root), 2, 3));
        b.block(
            vec![make_unique(some(root)), Statement::Release(root)],
            ret(),
        );
        b.block(done(root).0, done(root).1);
        assert_eq!(certify(&b.finish()), Ok(()));
    }

    // Positive: two empty single-entry inner TestPresent blocks.
    {
        let mut b = Builder::new("f");
        let root = b.param("root", Type::optional(Type::STRING));
        b.block(vec![], test_both(whole(root), 1, 4));
        b.block(vec![], test_both(inner_place(root), 2, 4));
        b.block(vec![], test_both(deeper_place(root), 3, 4));
        b.block(
            vec![make_unique(some(root)), Statement::Release(root)],
            ret(),
        );
        b.block(done(root).0, done(root).1);
        assert_eq!(certify(&b.finish()), Ok(()));
    }

    // Positive: matching outer TestPresent block has non-empty statements.
    {
        let mut b = Builder::new("f");
        let root = b.param("root", Type::optional(Type::STRING));
        let tmp = b.local("tmp", Type::STRING);
        b.block(
            vec![literal(tmp), Statement::Release(tmp)],
            test_both(whole(root), 1, 3),
        );
        b.block(vec![], test_both(inner_place(root), 2, 3));
        b.block(
            vec![make_unique(some(root)), Statement::Release(root)],
            ret(),
        );
        b.block(done(root).0, done(root).1);
        assert_eq!(certify(&b.finish()), Ok(()));
    }

    // Negative: intervening inner TestPresent block is non-empty.
    {
        let mut b = Builder::new("f");
        let root = b.param("root", Type::optional(Type::STRING));
        let tmp = b.local("tmp", Type::STRING);
        b.block(vec![], test_both(whole(root), 1, 3));
        b.block(
            vec![literal(tmp), Statement::Release(tmp)],
            test_both(inner_place(root), 2, 3),
        );
        b.block(
            vec![make_unique(some(root)), Statement::Release(root)],
            ret(),
        );
        b.block(done(root).0, done(root).1);
        rejects(&b.finish(), 2, root, Rule::Unproved);
    }

    // Negative: inner TestPresent takes its `none` edge to the write block.
    {
        let mut b = Builder::new("f");
        let root = b.param("root", Type::optional(Type::STRING));
        b.block(vec![], test_both(whole(root), 1, 3));
        b.block(vec![], test_both(inner_place(root), 3, 2));
        b.block(
            vec![make_unique(some(root)), Statement::Release(root)],
            ret(),
        );
        b.block(done(root).0, done(root).1);
        rejects(&b.finish(), 2, root, Rule::Unproved);
    }

    // Negative: matching outer TestPresent has `some == none == block`.
    {
        let mut b = Builder::new("f");
        let root = b.param("root", Type::optional(Type::STRING));
        b.block(vec![], test_both(whole(root), 1, 1));
        b.block(
            vec![make_unique(some(root)), Statement::Release(root)],
            ret(),
        );
        rejects(&b.finish(), 1, root, Rule::Unproved);
    }

    // Negative: multi-entry merge block before MakeUnique.
    {
        let mut b = Builder::new("f");
        let root = b.param("root", Type::optional(Type::STRING));
        b.block(vec![], test_both(whole(root), 1, 2));
        b.block(vec![], test_both(inner_place(root), 3, 4));
        b.block(vec![], test_both(inner_place(root), 3, 4));
        b.block(
            vec![make_unique(some(root)), Statement::Release(root)],
            ret(),
        );
        b.block(done(root).0, done(root).1);
        rejects(&b.finish(), 3, root, Rule::Unproved);
    }
}

/// GIVEN a `TestPresentChain` covering outer optionals followed by an inner `TestPresent`
/// WHEN a write targets the inner `Some` projection
/// THEN the certifier accepts the write because the chain proves every outer `Some`
#[test]
fn test_present_chain_before_inner_test_present_should_prove_outer_some() {
    let mut b = Builder::new("f");
    let root = b.param("root", Type::optional(Type::STRING));
    let chain_place = Place {
        projections: vec![Projection::Some, Projection::StructField { index: 0 }],
        ..whole(root)
    };
    let inner_place = Place {
        projections: vec![
            Projection::Some,
            Projection::StructField { index: 0 },
            Projection::Some,
            Projection::StructField { index: 0 },
        ],
        ..whole(root)
    };
    let write_place = Place {
        projections: vec![
            Projection::Some,
            Projection::StructField { index: 0 },
            Projection::Some,
            Projection::StructField { index: 0 },
            Projection::Some,
        ],
        ..whole(root)
    };
    b.block(
        vec![],
        Terminator::TestPresentChain {
            place: chain_place,
            some: BlockId(1),
            none: BlockId(3),
            cover: Vec::new(),
        },
    );
    b.block(
        vec![],
        Terminator::TestPresent {
            place: inner_place,
            some: BlockId(2),
            none: BlockId(3),
        },
    );
    b.block(
        vec![make_unique(write_place), Statement::Release(root)],
        ret(),
    );
    b.block(vec![Statement::Release(root)], ret());
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// GIVEN `TestPresentChain` terminators in positive and negative configurations
/// WHEN the certifier checks writes through `Some`
/// THEN exact matches, shorter prefixes, and empty chain skips pass, and invalid chains fail
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of TestPresentChain proof cases"
)]
fn test_present_chain_should_enforce_prefix_and_edge_rules() {
    let field_some = |root: LocalId| Place {
        projections: vec![Projection::Some, Projection::StructField { index: 0 }],
        ..whole(root)
    };
    let field_some_some = |root: LocalId| Place {
        projections: vec![
            Projection::Some,
            Projection::StructField { index: 0 },
            Projection::Some,
        ],
        ..whole(root)
    };
    let deep_field = |root: LocalId| Place {
        projections: vec![
            Projection::Some,
            Projection::StructField { index: 0 },
            Projection::Some,
            Projection::StructField { index: 0 },
        ],
        ..whole(root)
    };
    let chain = |place: Place, some_bb: usize, none_bb: usize| Terminator::TestPresentChain {
        place,
        some: BlockId(some_bb),
        none: BlockId(none_bb),
        cover: Vec::new(),
    };

    // Positive: exact match on chain's final optional slot.
    {
        let mut b = Builder::new("f");
        let root = b.param("root", Type::optional(Type::STRING));
        b.block(vec![], chain(field_some(root), 1, 2));
        b.block(
            vec![make_unique(field_some_some(root)), Statement::Release(root)],
            ret(),
        );
        b.block(vec![Statement::Release(root)], ret());
        assert_eq!(certify(&b.finish()), Ok(()));
    }

    // Positive: shorter MakeUnique prefix ending before an interior `Projection::Some`.
    {
        let mut b = Builder::new("f");
        let root = b.param("root", Type::optional(Type::STRING));
        b.block(vec![], chain(deep_field(root), 1, 2));
        b.block(
            vec![make_unique(field_some_some(root)), Statement::Release(root)],
            ret(),
        );
        b.block(vec![Statement::Release(root)], ret());
        assert_eq!(certify(&b.finish()), Ok(()));
    }

    // Positive: empty single-entry intervening `TestPresentChain` is skipped for outer `Some`.
    {
        let mut b = Builder::new("f");
        let root = b.param("root", Type::optional(Type::STRING));
        let other = b.param("other", Type::optional(Type::STRING));
        b.block(
            vec![],
            Terminator::TestPresent {
                place: whole(root),
                some: BlockId(1),
                none: BlockId(3),
            },
        );
        b.block(vec![], chain(deep_field(other), 2, 3));
        b.block(
            vec![
                make_unique(some(root)),
                Statement::Release(root),
                Statement::Release(other),
            ],
            ret(),
        );
        b.block(
            vec![Statement::Release(root), Statement::Release(other)],
            ret(),
        );
        assert_eq!(certify(&b.finish()), Ok(()));
    }

    // Negative: `place.projections[k]` is not `Projection::Some`.
    {
        let mut b = Builder::new("f");
        let root = b.param("root", Type::optional(Type::STRING));
        let non_some = Place {
            projections: vec![
                Projection::Some,
                Projection::StructField { index: 0 },
                Projection::StructField { index: 1 },
            ],
            ..whole(root)
        };
        b.block(vec![], chain(non_some, 1, 2));
        b.block(
            vec![make_unique(field_some_some(root)), Statement::Release(root)],
            ret(),
        );
        b.block(vec![Statement::Release(root)], ret());
        rejects(&b.finish(), 1, root, Rule::Unproved);
    }

    // Negative: wrong local.
    {
        let mut b = Builder::new("f");
        let root = b.param("root", Type::optional(Type::STRING));
        let other = b.param("other", Type::optional(Type::STRING));
        b.block(vec![], chain(field_some(other), 1, 2));
        b.block(
            vec![
                make_unique(field_some_some(root)),
                Statement::Release(root),
                Statement::Release(other),
            ],
            ret(),
        );
        b.block(
            vec![Statement::Release(root), Statement::Release(other)],
            ret(),
        );
        rejects(&b.finish(), 1, root, Rule::Unproved);
    }

    // Negative: wrong prefix projection.
    {
        let mut b = Builder::new("f");
        let root = b.param("root", Type::optional(Type::STRING));
        let wrong = Place {
            projections: vec![Projection::Some, Projection::StructField { index: 1 }],
            ..whole(root)
        };
        b.block(vec![], chain(wrong, 1, 2));
        b.block(
            vec![make_unique(field_some_some(root)), Statement::Release(root)],
            ret(),
        );
        b.block(vec![Statement::Release(root)], ret());
        rejects(&b.finish(), 1, root, Rule::Unproved);
    }

    // Negative: `none` edge jumps to the write block.
    {
        let mut b = Builder::new("f");
        let root = b.param("root", Type::optional(Type::STRING));
        b.block(vec![], chain(field_some(root), 2, 1));
        b.block(
            vec![make_unique(field_some_some(root)), Statement::Release(root)],
            ret(),
        );
        b.block(vec![Statement::Release(root)], ret());
        rejects(&b.finish(), 1, root, Rule::Unproved);
    }

    // Negative: `some == none` jumps to the write block.
    {
        let mut b = Builder::new("f");
        let root = b.param("root", Type::optional(Type::STRING));
        b.block(vec![], chain(field_some(root), 1, 1));
        b.block(
            vec![make_unique(field_some_some(root)), Statement::Release(root)],
            ret(),
        );
        rejects(&b.finish(), 1, root, Rule::Unproved);
    }

    // Negative: non-empty intervening `TestPresentChain` stops backward skip.
    {
        let mut b = Builder::new("f");
        let root = b.param("root", Type::optional(Type::STRING));
        let other = b.param("other", Type::optional(Type::STRING));
        let tmp = b.local("tmp", Type::STRING);
        b.block(
            vec![],
            Terminator::TestPresent {
                place: whole(root),
                some: BlockId(1),
                none: BlockId(3),
            },
        );
        b.block(
            vec![literal(tmp), Statement::Release(tmp)],
            chain(deep_field(other), 2, 3),
        );
        b.block(
            vec![
                make_unique(some(root)),
                Statement::Release(root),
                Statement::Release(other),
            ],
            ret(),
        );
        b.block(
            vec![Statement::Release(root), Statement::Release(other)],
            ret(),
        );
        rejects(&b.finish(), 2, root, Rule::Unproved);
    }
}

/// GIVEN a `Branch` guard `i != j` followed by an empty `TestPresentChain` block
/// WHEN two overlapping `Take` statements run on `xs[i]` and `xs[j]`
/// THEN Rule 6 walks past the empty chain block and accepts the takes
#[test]
fn take_guard_should_walk_past_empty_test_present_chain() {
    let mut b = Builder::new("f");
    let xs = b.param("xs", Type::array(Type::STRING));
    let i = b.param("i", Type::I64);
    let j = b.param("j", Type::I64);
    let opt = b.param("opt", Type::optional(Type::STRING));
    let cond = b.local("cond", Type::BOOL);
    let t0 = b.local("t0", Type::STRING);
    let t1 = b.local("t1", Type::STRING);
    let pi = at_index(xs, read(i));
    let pj = at_index(xs, read(j));
    let chain_place = Place {
        projections: vec![Projection::Some, Projection::StructField { index: 0 }],
        ..whole(opt)
    };
    b.block(
        vec![assign(cond, ne_i64(read(i), read(j)))],
        Terminator::Branch {
            cond: read(cond),
            then: BlockId(1),
            else_: BlockId(3),
        },
    );
    b.block(
        vec![],
        Terminator::TestPresentChain {
            place: chain_place,
            some: BlockId(2),
            none: BlockId(3),
            cover: Vec::new(),
        },
    );
    b.block(
        vec![
            Statement::Take {
                dest: t0,
                place: pi.clone(),
            },
            Statement::Take {
                dest: t1,
                place: pj.clone(),
            },
            Statement::Store {
                place: pi,
                value: Operand::Move(t0),
                reuse: None,
            },
            Statement::Store {
                place: pj,
                value: Operand::Move(t1),
                reuse: None,
            },
            Statement::Release(opt),
            Statement::Release(xs),
        ],
        ret(),
    );
    b.block(vec![Statement::Release(opt), Statement::Release(xs)], ret());
    assert_eq!(certify(&b.finish()), Ok(()));
}

/// GIVEN an uncounted store carrying a reuse token without a preceding `Take`
/// WHEN `certify` checks the function
/// THEN Rule 6 rejects the store with `Rule::Take`
#[test]
fn store_with_reuse_token_without_take_should_be_rejected() {
    let mut b = Builder::new("f");
    let a = b.param("a", Type::array(Type::I64));
    let tok = token(&mut b);
    b.block(
        vec![
            Statement::Store {
                place: first(a),
                value: Operand::Const(Const::Int(1, Type::I64)),
                reuse: Some(tok),
            },
            Statement::Release(a),
        ],
        ret(),
    );
    rejects(&b.finish(), 0, a, Rule::Take);

    let mut ok = Builder::new("ok");
    let a = ok.param("a", Type::array(Type::I64));
    let tok = token(&mut ok);
    ok.block(
        vec![
            Statement::Take {
                dest: tok,
                place: first(a),
            },
            Statement::Store {
                place: first(a),
                value: Operand::Const(Const::Int(1, Type::I64)),
                reuse: Some(tok),
            },
            Statement::Release(a),
        ],
        ret(),
    );
    assert_eq!(certify(&ok.finish()), Ok(()));
}

#[test]
fn rule_display_and_take_guard_edge_cases_should_certify_or_reject() {
    // Exercise `Rule::fmt` for every rule variant.
    let all_rules = [
        Rule::Scope,
        Rule::Consume,
        Rule::Read,
        Rule::Borrow,
        Rule::Return,
        Rule::Assign,
        Rule::WriteBorrowed,
        Rule::Unproved,
        Rule::Take,
        Rule::End,
        Rule::Unended,
        Rule::Escape,
        Rule::Token,
        Rule::Out,
    ];
    for rule in all_rules {
        assert!(!rule.to_string().is_empty(), "rule {rule:?} should format");
    }

    // 2D multi-index `Or` guard (`(i != k) || (j != l)`) via Sisu source (`by_exact` in certify).
    let grid_src = "\
fn swap_i(mut a: i64, mut b: i64) { let t = a; a = b; b = t }
struct BoxOpt { a: i64; b: i64 }
fn run(mut grid: [[i64]], i: i64, j: i64, k: i64, l: i64, mut s: BoxOpt) {
    swap_i(mut grid[i][j], mut grid[k][l])
    swap_i(mut s.a, mut s.b)
}
fn main() {
    let mut g = [[1, 2], [3, 4]]
    let mut s = BoxOpt(a: 1, b: 2)
    run(mut g, 0, 1, 1, 0, mut s)
}
";
    let printed = built(grid_src);
    assert!(printed.contains("fn run"), "{printed}");

    // Positive twin: restoring the taken element before returning certifies cleanly.
    let mut b_ok = Builder::new("closed_take_return");
    let a_ok = b_ok.param("a", Type::array(Type::I64));
    let t_ok = b_ok.local("t", Type::I64);
    b_ok.block(
        vec![
            Statement::Take {
                dest: t_ok,
                place: first(a_ok),
            },
            Statement::Store {
                place: first(a_ok),
                value: read(t_ok),
                reuse: None,
            },
        ],
        Terminator::Return(Some(Operand::Move(a_ok))),
    );
    assert_eq!(certify(&b_ok.finish()), Ok(()));

    // Terminator reading an open-taken place must be rejected by Rule::Take.
    let mut b = Builder::new("open_take_return");
    let a = b.param("a", Type::array(Type::I64));
    let t = b.local("t", Type::I64);
    b.block(
        vec![Statement::Take {
            dest: t,
            place: first(a),
        }],
        Terminator::Return(Some(Operand::Move(a))),
    );
    rejects(&b.finish(), 0, a, Rule::Take);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "covers unstable borrow diamonds, proof kills, takes, and GuardParser edge cases"
)]
fn certify_should_handle_unstable_diamonds_proof_kills_takes_and_guard_parser_edges() {
    type GuardPredFn<'a> = dyn Fn(
            &mut Builder,
            LocalId,
            LocalId,
            LocalId,
            LocalId,
            LocalId,
            LocalId,
        ) -> (Vec<Statement>, LocalId)
        + 'a;
    type GuardPlaceFn<'a> = dyn Fn(LocalId, LocalId, LocalId, LocalId) -> Place + 'a;
    type GuardStmtFn<'a> = dyn Fn(LocalId, LocalId) -> Vec<Statement> + 'a;

    let idx_place = |local: LocalId, idx: Operand| Place {
        projections: vec![Projection::Index {
            index: idx,
            span: Span::new(0, 0),
        }],
        ..whole(local)
    };
    let ne_rvalue = |lhs: Operand, rhs: Operand| Rvalue::Equal {
        negated: true,
        lhs,
        rhs,
        calls: false,
        none: None,
    };
    let and_rvalue = |lhs: Operand, rhs: Operand| Rvalue::Binary {
        op: BinaryOp::And,
        lhs,
        rhs,
        span: Span::new(0, 0),
    };
    let or_rvalue = |lhs: Operand, rhs: Operand| Rvalue::Binary {
        op: BinaryOp::Or,
        lhs,
        rhs,
        span: Span::new(0, 0),
    };

    // 1. Two unstable borrows assigned to one local + diamond unstable borrow graph (L398, L422).
    {
        let mut b = Builder::new("unstable_diamond");
        let xs = b.param("xs", Type::array(Type::STRING));
        let a = b.local("a", Type::STRING);
        let b1 = b.local("b1", Type::STRING);
        let c1 = b.local("c1", Type::STRING);
        let d = b.local("d", Type::STRING);
        b.owner(a, xs);
        b.owner(b1, a);
        b.owner(c1, a);
        b.owner(d, b1);
        b.block(
            vec![
                assign(a, Rvalue::Borrow(first(xs))),
                Statement::End(a),
                assign(
                    a,
                    Rvalue::Borrow(idx_place(xs, Operand::Const(Const::Int(1, Type::I64)))),
                ),
                assign(b1, Rvalue::Borrow(whole(a))),
                assign(c1, Rvalue::Borrow(whole(a))),
                assign(d, Rvalue::Borrow(whole(b1))),
                Statement::End(d),
                assign(d, Rvalue::Borrow(whole(c1))),
                call(vec![], vec![]),
                show(read(d)),
                Statement::End(d),
                Statement::End(c1),
                Statement::End(b1),
                Statement::End(a),
                Statement::Release(xs),
            ],
            ret(),
        );
        rejects(&b.finish(), 0, a, Rule::Borrow);
    }

    // 2. `keeps_proofs` for `Statement::Take` before `Store` through `Some` (L762-765) and
    // shallower `TestPresentChain` before deeper `Some.Some` store (L834).
    for case in 0..5 {
        let mut b = Builder::new("proof_kills");
        let arr = b.param("arr", Type::array(Type::optional(object())));
        let other = b.param("other", Type::array(Type::I64));
        let idx = b.param("idx", Type::I64);
        let opt_obj = b.param("opt_obj", Type::optional(Type::optional(Type::I64)));
        let arr_arr =
            (case == 0).then(|| b.param("aa", Type::array(Type::array(Type::optional(object())))));
        let t = b.local("t", Type::I64);
        let store_target = Place {
            projections: vec![
                Projection::Index {
                    index: read(idx),
                    span: Span::new(0, 0),
                },
                Projection::Some,
                Projection::StructField { index: 0 },
            ],
            ..whole(arr)
        };
        match case {
            0 => {
                // Take overwrites `write.local` -> kills proof (L762).
                let arr_arr = arr_arr.expect("case 0 should allocate aa");
                b.block(
                    vec![],
                    Terminator::TestPresent {
                        place: Place {
                            projections: vec![Projection::Index {
                                index: read(idx),
                                span: Span::new(0, 0),
                            }],
                            ..whole(arr)
                        },
                        some: BlockId(1),
                        none: BlockId(2),
                    },
                );
                b.block(
                    vec![
                        Statement::Release(arr),
                        Statement::Take {
                            dest: arr,
                            place: first(arr_arr),
                        },
                        store_int(store_target),
                        Statement::Store {
                            place: first(arr_arr),
                            value: Operand::Move(arr),
                            reuse: None,
                        },
                        Statement::Release(arr_arr),
                        Statement::Release(other),
                    ],
                    ret(),
                );
                b.block(
                    vec![
                        Statement::Release(arr_arr),
                        Statement::Release(arr),
                        Statement::Release(other),
                    ],
                    ret(),
                );
                rejects(&b.finish(), 1, arr, Rule::Unproved);
            }
            1 => {
                // Take overwrites `idx` -> kills proof (L763).
                b.block(
                    vec![],
                    Terminator::TestPresent {
                        place: Place {
                            projections: vec![Projection::Index {
                                index: read(idx),
                                span: Span::new(0, 0),
                            }],
                            ..whole(arr)
                        },
                        some: BlockId(1),
                        none: BlockId(2),
                    },
                );
                b.block(
                    vec![
                        Statement::Take {
                            dest: idx,
                            place: first(other),
                        },
                        store_int(store_target),
                        Statement::Store {
                            place: first(other),
                            value: Operand::Const(Const::Int(0, Type::I64)),
                            reuse: None,
                        },
                        Statement::Release(arr),
                        Statement::Release(other),
                    ],
                    ret(),
                );
                b.block(
                    vec![Statement::Release(arr), Statement::Release(other)],
                    ret(),
                );
                rejects(&b.finish(), 1, arr, Rule::Unproved);
            }
            2 => {
                // Unrelated Take on `other[0]` keeps proof (L764).
                b.block(
                    vec![],
                    Terminator::TestPresent {
                        place: Place {
                            projections: vec![Projection::Index {
                                index: read(idx),
                                span: Span::new(0, 0),
                            }],
                            ..whole(arr)
                        },
                        some: BlockId(1),
                        none: BlockId(2),
                    },
                );
                b.block(
                    vec![
                        Statement::Take {
                            dest: t,
                            place: first(other),
                        },
                        store_int(store_target),
                        Statement::Store {
                            place: first(other),
                            value: read(t),
                            reuse: None,
                        },
                        Statement::Release(arr),
                        Statement::Release(other),
                    ],
                    ret(),
                );
                b.block(
                    vec![Statement::Release(arr), Statement::Release(other)],
                    ret(),
                );
                assert_eq!(certify(&b.finish()), Ok(()));
            }
            3 => {
                // Take on `arr[idx].Some.field` (longer than proof) keeps proof (L765).
                b.block(
                    vec![],
                    Terminator::TestPresent {
                        place: Place {
                            projections: vec![Projection::Index {
                                index: read(idx),
                                span: Span::new(0, 0),
                            }],
                            ..whole(arr)
                        },
                        some: BlockId(1),
                        none: BlockId(2),
                    },
                );
                b.block(
                    vec![
                        Statement::Take {
                            dest: t,
                            place: store_target.clone(),
                        },
                        store_int(store_target),
                        Statement::Release(arr),
                        Statement::Release(other),
                    ],
                    ret(),
                );
                b.block(
                    vec![Statement::Release(arr), Statement::Release(other)],
                    ret(),
                );
                assert_eq!(certify(&b.finish()), Ok(()));
            }
            _ => {
                // Shallower `TestPresentChain` followed by deeper `Some.Some` store (L834).
                b.block(
                    vec![],
                    Terminator::TestPresentChain {
                        place: whole(opt_obj),
                        some: BlockId(1),
                        none: BlockId(2),
                        cover: vec![],
                    },
                );
                b.block(
                    vec![
                        store_int(Place {
                            projections: vec![Projection::Some, Projection::Some],
                            ..whole(opt_obj)
                        }),
                        Statement::Release(arr),
                        Statement::Release(other),
                    ],
                    ret(),
                );
                b.block(
                    vec![Statement::Release(arr), Statement::Release(other)],
                    ret(),
                );
                rejects(&b.finish(), 1, opt_obj, Rule::Unproved);
            }
        }
    }

    // 3. `restores_proved_take` invalidation by Take or Assign to root or index.
    // Also covers `takes` terminator scan and `BlockTakes` helpers.
    for kind in 0..4 {
        let mut b = Builder::new("restore_kill");
        let a = b.param("a", Type::array(Type::I64));
        let other = b.param("other", Type::array(Type::I64));
        let idx = b.param("idx", Type::I64);
        let aa = (kind == 2).then(|| b.param("aa", Type::array(Type::array(Type::I64))));
        let t = b.local("t", Type::I64);
        let p = idx_place(a, read(idx));
        let mut stmts = vec![Statement::Take {
            dest: t,
            place: p.clone(),
        }];
        match kind {
            0 => stmts.push(Statement::Take {
                dest: idx,
                place: first(other),
            }),
            1 => stmts.push(assign(
                idx,
                Rvalue::Use(Operand::Const(Const::Int(1, Type::I64))),
            )),
            2 => stmts.push(Statement::Take {
                dest: a,
                place: first(aa.expect("kind 2 should allocate aa")),
            }),
            _ => stmts.push(assign(
                a,
                Rvalue::Use(Operand::Const(Const::Int(0, Type::I64))),
            )),
        }
        stmts.push(Statement::Store {
            place: p,
            value: read(t),
            reuse: None,
        });
        b.block(stmts, ret());
        assert!(certify(&b.finish()).is_err(), "kind={kind} should fail");
    }

    // `takes` terminator scan: non-overlapping arg, overlapping arg, then extra arg.
    {
        let mut b = Builder::new("term_take_scan");
        let o = b.param("o", object());
        let y = b.param("y", Type::I64);
        let t = b.local("t", Type::I64);
        let f0 = Place {
            projections: vec![Projection::StructField { index: 0 }],
            ..whole(o)
        };
        let f1 = Place {
            projections: vec![Projection::StructField { index: 1 }],
            ..whole(o)
        };
        b.block(
            vec![
                Statement::Take {
                    dest: t,
                    place: f0.clone(),
                },
                call(
                    vec![Operand::Read(f1), Operand::Read(f0), read(y)],
                    vec![false, false, false],
                ),
                Statement::Release(o),
            ],
            ret(),
        );
        rejects(&b.finish(), 0, o, Rule::Take);
    }

    // 4. `TakeGuard::parse`, `separates`, and `GuardParser` edge cases.
    let run_guarded_take = |build_pred: &GuardPredFn<'_>,
                            p1: &GuardPlaceFn<'_>,
                            p2: &GuardPlaceFn<'_>,
                            pre_stmts: &GuardStmtFn<'_>,
                            post_stmts: &GuardStmtFn<'_>| {
        let mut builder = Builder::new("guard_case");
        let arr = builder.param("a", Type::array(Type::array(Type::I64)));
        let idx_i = builder.param("i", Type::I64);
        let idx_j = builder.param("j", Type::I64);
        let idx_k = builder.param("k", Type::I64);
        let idx_l = builder.param("l", Type::I64);
        let flag = builder.param("flag", Type::BOOL);
        let obj = builder.param("obj", object());
        let t1 = builder.local("t1", Type::I64);
        let t2 = builder.local("t2", Type::I64);
        let (pred_stmts, cond) = build_pred(&mut builder, idx_i, idx_j, idx_k, idx_l, flag, obj);
        builder.block(pred_stmts, branch(cond, 1, 2));
        let place1 = p1(arr, idx_i, idx_j, idx_k);
        let place2 = p2(arr, idx_i, idx_j, idx_l);
        let mut body = pre_stmts(idx_i, cond);
        body.push(Statement::Take {
            dest: t1,
            place: place1.clone(),
        });
        body.push(Statement::Take {
            dest: t2,
            place: place2.clone(),
        });
        body.extend(post_stmts(idx_i, cond));
        body.push(Statement::Store {
            place: place1,
            value: read(t1),
            reuse: None,
        });
        body.push(Statement::Store {
            place: place2,
            value: read(t2),
            reuse: None,
        });
        body.push(Statement::Release(arr));
        body.push(Statement::Release(obj));
        builder.block(body, ret());
        builder.block(
            vec![Statement::Release(arr), Statement::Release(obj)],
            ret(),
        );
        certify(&builder.finish())
    };

    let arr1d = |a: LocalId, idx: LocalId| idx_place(a, read(idx));
    let arr2d = |a: LocalId, x: LocalId, y: LocalId| Place {
        projections: vec![
            Projection::Index {
                index: read(x),
                span: Span::new(0, 0),
            },
            Projection::Index {
                index: read(y),
                span: Span::new(0, 0),
            },
        ],
        ..whole(a)
    };
    let noop = |_: LocalId, _: LocalId| Vec::new();

    // 4a. `a[j]` taken before `a[i]` (j > i -> L1245) + `cond = c1 && c2` with cond overwrite
    // after taking (L1157) and before taking (L1200, L1208).
    let pred_and = |b: &mut Builder, i, j, k, l, _flag, _obj| {
        let c1 = b.local("c1", Type::BOOL);
        let c2 = b.local("c2", Type::BOOL);
        let cond = b.local("cond", Type::BOOL);
        (
            vec![
                assign(c1, ne_rvalue(read(i), read(j))),
                assign(c2, ne_rvalue(read(k), read(l))),
                assign(cond, and_rvalue(read(c1), read(c2))),
            ],
            cond,
        )
    };
    assert_eq!(
        run_guarded_take(
            &pred_and,
            &|a, _, j, _| arr1d(a, j),
            &|a, i, _, _| arr1d(a, i),
            &noop,
            &|_i, cond| vec![assign(
                cond,
                Rvalue::Use(Operand::Const(Const::Bool(false)))
            )],
        ),
        Ok(())
    );
    assert!(
        run_guarded_take(
            &pred_and,
            &|a, i, _, _| arr1d(a, i),
            &|a, _, j, _| arr1d(a, j),
            &|_i, cond| vec![assign(
                cond,
                Rvalue::Use(Operand::Const(Const::Bool(false)))
            )],
            &noop,
        )
        .is_err()
    );
    // 4b. Overwrite `i` before taking `a[i]` and `a[j]` (L1362).
    assert!(
        run_guarded_take(
            &pred_and,
            &|a, i, _, _| arr1d(a, i),
            &|a, _, j, _| arr1d(a, j),
            &|i, _cond| vec![assign(
                i,
                Rvalue::Use(Operand::Const(Const::Int(0, Type::I64)))
            )],
            &noop,
        )
        .is_err()
    );
    // 4c. 2D take `a[i][k]` and `a[j][l]` with only `i != j` (`by_exact` misses, `by_single` hits),
    // plus `a[i][k]` and `a[i][l]` (`xa == xb`).
    assert_eq!(
        run_guarded_take(
            &pred_and,
            &|a, i, _, k| arr2d(a, i, k),
            &|a, _, j, l| arr2d(a, j, l),
            &noop,
            &noop,
        ),
        Ok(())
    );
    assert_eq!(
        run_guarded_take(
            &pred_and,
            &|a, i, _, k| arr2d(a, i, k),
            &|a, i, _, l| arr2d(a, i, l),
            &noop,
            &noop,
        ),
        Ok(())
    );

    // 4d. Adversarial `GuardParser` predecessor blocks (L1404, 1425, 1436, 1439, 1479, 1482,
    // 1491, 1502, 1505, 1511, 1523, 1556).
    let pred_cases: Vec<Box<GuardPredFn<'_>>> = vec![
        // L1404 (`pos >= before`) + L1425 (shared `And` child `c && c`).
        Box::new(|b, i, j, _k, _l, _f, _obj| {
            let c1 = b.local("c1", Type::BOOL);
            let c2 = b.local("c2", Type::BOOL);
            let cond = b.local("cond", Type::BOOL);
            (
                vec![
                    assign(c1, ne_rvalue(read(i), read(j))),
                    assign(c2, and_rvalue(read(c1), read(c1))),
                    assign(cond, and_rvalue(read(c2), read(c1))),
                    assign(c1, Rvalue::Use(Operand::Const(Const::Bool(true)))),
                ],
                cond,
            )
        }),
        // L1436, L1439, L1556 (non-local `And` operands `true && c` and `c && true`).
        Box::new(|b, i, j, _k, _l, _f, _obj| {
            let c1 = b.local("c1", Type::BOOL);
            let c2 = b.local("c2", Type::BOOL);
            let cond = b.local("cond", Type::BOOL);
            (
                vec![
                    assign(c1, ne_rvalue(read(i), read(j))),
                    assign(c2, and_rvalue(Operand::Const(Const::Bool(true)), read(c1))),
                    assign(
                        cond,
                        and_rvalue(read(c2), Operand::Const(Const::Bool(true))),
                    ),
                ],
                cond,
            )
        }),
        // L1479 (`bad_or`) + L1482 (`!seen_or.insert`) + L1523 (`index_atom` None).
        Box::new(|b, i, j, _k, _l, _f, obj| {
            let bad = b.local("bad", Type::BOOL);
            let eq = b.local("eq", Type::BOOL);
            let o1 = b.local("o1", Type::BOOL);
            let o2 = b.local("o2", Type::BOOL);
            let cond = b.local("cond", Type::BOOL);
            (
                vec![
                    assign(bad, ne_rvalue(Operand::Read(field(obj)), read(i))),
                    assign(o1, or_rvalue(read(bad), read(bad))),
                    assign(eq, ne_rvalue(read(i), read(j))),
                    assign(o2, or_rvalue(read(eq), read(eq))),
                    assign(cond, and_rvalue(read(o1), read(o2))),
                ],
                cond,
            )
        }),
        // Shared `Or` across 2 `And` clauses plus non-local and unmodified-None `Or` operands.
        Box::new(|b, i, j, k, l, flag, _obj| {
            let e1 = b.local("e1", Type::BOOL);
            let e2 = b.local("e2", Type::BOOL);
            let shared = b.local("shared", Type::BOOL);
            let c1 = b.local("c1", Type::BOOL);
            let c2 = b.local("c2", Type::BOOL);
            let o_const = b.local("o_const", Type::BOOL);
            let or_param_left = b.local("o_pl", Type::BOOL);
            let or_param_right = b.local("o_pr", Type::BOOL);
            let t1 = b.local("t1", Type::BOOL);
            let t2 = b.local("t2", Type::BOOL);
            let cond = b.local("cond", Type::BOOL);
            (
                vec![
                    assign(e1, ne_rvalue(read(i), read(j))),
                    assign(e2, ne_rvalue(read(k), read(l))),
                    assign(shared, or_rvalue(read(e1), read(e2))),
                    assign(c1, or_rvalue(read(shared), read(e1))),
                    assign(c2, or_rvalue(read(shared), read(e2))),
                    assign(
                        o_const,
                        or_rvalue(Operand::Const(Const::Bool(true)), read(e1)),
                    ),
                    assign(or_param_left, or_rvalue(read(flag), read(e1))),
                    assign(or_param_right, or_rvalue(read(e1), read(flag))),
                    assign(t1, and_rvalue(read(c1), read(c2))),
                    assign(t2, and_rvalue(read(o_const), read(or_param_left))),
                    assign(cond, and_rvalue(read(t1), read(or_param_right))),
                    assign(t1, and_rvalue(read(cond), read(t2))),
                ],
                t1,
            )
        }),
    ];
    for pred in &pred_cases {
        let _ = run_guarded_take(
            pred.as_ref(),
            &|a, i, _, _| arr1d(a, i),
            &|a, _, j, _| arr1d(a, j),
            &noop,
            &noop,
        );
    }

    // 5. `TakeGuard::parse` predecessor terminator edges (L1291, L1299), non-whole-local index
    // (L1251, L1358), field+index `separates` (L1357), and `IfPresent` exiting a loop (L2228).
    {
        let mut b = Builder::new("pred_edges");
        let a = b.param("a", Type::array(Type::I64));
        let obj = b.param("obj", object());
        let opt = b.param("opt", Type::optional(Type::I64));
        let t1 = b.local("t1", Type::I64);
        let t2 = b.local("t2", Type::I64);
        // L1291: `TestPresent` with non-empty stmts entering via `none` edge.
        b.block(
            vec![assign(
                t1,
                Rvalue::Use(Operand::Const(Const::Int(0, Type::I64))),
            )],
            Terminator::TestPresent {
                place: whole(opt),
                some: BlockId(2),
                none: BlockId(1),
            },
        );
        b.block(
            vec![
                Statement::Take {
                    dest: t1,
                    place: idx_place(a, Operand::Read(field(obj))),
                },
                Statement::Take {
                    dest: t2,
                    place: first(a),
                },
                Statement::Release(a),
                Statement::Release(obj),
            ],
            ret(),
        );
        b.block(vec![Statement::Release(a), Statement::Release(obj)], ret());
        rejects(&b.finish(), 1, a, Rule::Take);
    }
    {
        // L1299: `Branch` with projected `cond = obj.0` and `then == else_`.
        let mut b = Builder::new("branch_proj");
        let a = b.param("a", Type::array(Type::I64));
        let obj = b.param("obj", object());
        let t1 = b.local("t1", Type::I64);
        let t2 = b.local("t2", Type::I64);
        b.block(
            vec![],
            Terminator::Branch {
                cond: Operand::Read(field(obj)),
                then: BlockId(1),
                else_: BlockId(1),
            },
        );
        b.block(
            vec![
                Statement::Take {
                    dest: t1,
                    place: first(a),
                },
                Statement::Take {
                    dest: t2,
                    place: first(a),
                },
                Statement::Release(a),
                Statement::Release(obj),
            ],
            ret(),
        );
        rejects(&b.finish(), 1, a, Rule::Take);
    }
    {
        // L1357: `a.0[i]` and `a.0[j]` (`(Field, Field)` before `(Index, Index)`).
        let mut b = Builder::new("field_then_index");
        let obj = b.param("obj", object());
        let i = b.param("i", Type::I64);
        let j = b.param("j", Type::I64);
        let cond = b.local("cond", Type::BOOL);
        let t1 = b.local("t1", Type::I64);
        let t2 = b.local("t2", Type::I64);
        let p_i = Place {
            projections: vec![
                Projection::StructField { index: 0 },
                Projection::Index {
                    index: read(i),
                    span: Span::new(0, 0),
                },
            ],
            ..whole(obj)
        };
        let p_j = Place {
            projections: vec![
                Projection::StructField { index: 0 },
                Projection::Index {
                    index: read(j),
                    span: Span::new(0, 0),
                },
            ],
            ..whole(obj)
        };
        b.block(
            vec![assign(cond, ne_rvalue(read(i), read(j)))],
            branch(cond, 1, 2),
        );
        b.block(
            vec![
                Statement::Take {
                    dest: t1,
                    place: p_i.clone(),
                },
                Statement::Take {
                    dest: t2,
                    place: p_j.clone(),
                },
                Statement::Store {
                    place: p_i,
                    value: read(t1),
                    reuse: None,
                },
                Statement::Store {
                    place: p_j,
                    value: read(t2),
                    reuse: None,
                },
                Statement::Release(obj),
            ],
            ret(),
        );
        b.block(vec![Statement::Release(obj)], ret());
        assert_eq!(certify(&b.finish()), Ok(()));
    }
    {
        // L2228: `IfPresent` inside a loop whose `none` edge exits the loop.
        let mut b = Builder::new("if_present_loop_exit");
        let opt = b.param("opt", Type::optional(Type::I64));
        b.block(vec![], goto(1));
        b.block(
            vec![],
            Terminator::IfPresent {
                optional: opt,
                some: BlockId(1),
                none: BlockId(2),
            },
        );
        b.block(vec![], ret());
        b.add_loop(BlockId(0), BlockId(1), vec![BlockId(1)]);
        assert_eq!(certify(&b.finish()), Ok(()));
    }
}

fn assert_certify_row(label: &str, f: &Function, expected: &Result<(), Violation>) {
    assert_eq!(&certify(f), expected, "row `{label}`");
}

fn place_with(local: LocalId, projections: Vec<Projection>) -> Place {
    Place {
        projections,
        ..whole(local)
    }
}

fn field_at(local: LocalId, index: usize) -> Place {
    place_with(local, vec![Projection::StructField { index }])
}

fn const_index(value: i64) -> Projection {
    Projection::Index {
        index: Operand::Const(Const::Int(value, Type::I64)),
        span: Span::new(0, 0),
    }
}

fn local_index(local: LocalId) -> Projection {
    Projection::Index {
        index: read(local),
        span: Span::new(0, 0),
    }
}

fn counted_param(b: &mut Builder, name: &str, ty: Type) -> LocalId {
    let local = b.param(name, ty);
    b.function.locals[local.0].counted = true;
    local
}

fn counted_local(b: &mut Builder, name: &str, ty: Type) -> LocalId {
    let local = b.local(name, ty);
    b.function.locals[local.0].counted = true;
    local
}

fn mark_move_only(f: &mut Function, locals: &[LocalId]) {
    for &local in locals {
        f.locals[local.0].move_only = true;
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of disjoint field and element write cases under live borrows"
)]
fn disjoint_field_writes_under_live_borrow_should_certify() {
    type Row = (&'static str, fn() -> Function);
    let rows: [Row; 14] = [
        ("same-block disjoint struct field write", || {
            let mut b = Builder::new("same_block_disjoint");
            let root = counted_param(&mut b, "root", object());
            let t = b.local("t", Type::STRING);
            b.owner(t, root);
            b.block(
                vec![
                    assign(t, Rvalue::Borrow(field_at(root, 0))),
                    store_int(field_at(root, 1)),
                    show(read(t)),
                    Statement::End(t),
                    Statement::Release(root),
                ],
                ret(),
            );
            b.finish()
        }),
        ("dominated-block disjoint struct field write", || {
            let mut b = Builder::new("cover_disjoint");
            let c = b.param("c", Type::BOOL);
            let root = counted_param(&mut b, "root", object());
            let t = b.local("t", Type::STRING);
            b.owner(t, root);
            b.block(
                vec![assign(t, Rvalue::Borrow(field_at(root, 0)))],
                branch(c, 1, 2),
            );
            b.block(vec![store_int(field_at(root, 1))], goto(2));
            b.block(
                vec![show(read(t)), Statement::End(t), Statement::Release(root)],
                ret(),
            );
            b.finish()
        }),
        ("nested struct field disjoint write", || {
            let mut b = Builder::new("nested_disjoint");
            let root = counted_param(&mut b, "root", object());
            let t = b.local("t", Type::STRING);
            b.owner(t, root);
            b.block(
                vec![
                    assign(
                        t,
                        Rvalue::Borrow(place_with(
                            root,
                            vec![
                                Projection::StructField { index: 0 },
                                Projection::StructField { index: 0 },
                            ],
                        )),
                    ),
                    store_int(place_with(
                        root,
                        vec![
                            Projection::StructField { index: 0 },
                            Projection::StructField { index: 1 },
                        ],
                    )),
                    store_int(field_at(root, 1)),
                    show(read(t)),
                    Statement::End(t),
                    Statement::Release(root),
                ],
                ret(),
            );
            b.finish()
        }),
        ("chained borrows with owner shortcut to root", || {
            let mut b = Builder::new("chained_shortcut");
            let root = counted_param(&mut b, "root", object());
            let t = counted_local(&mut b, "t", object());
            let u = b.local("u", Type::STRING);
            b.owner(t, root);
            b.owner(u, root);
            b.block(
                vec![
                    assign(t, Rvalue::Borrow(field_at(root, 0))),
                    assign(u, Rvalue::Borrow(field_at(t, 0))),
                    store_int(field_at(root, 1)),
                    show(read(u)),
                    Statement::End(u),
                    Statement::End(t),
                    Statement::Release(root),
                ],
                ret(),
            );
            b.finish()
        }),
        ("unsafe slice borrow chain across disjoint write", || {
            let mut b = Builder::new("unsafe_slice_disjoint");
            let root = counted_param(&mut b, "root", object());
            let t = b.local("t", Type::array(Type::I64));
            let s = b.local("s", Type::array(Type::I64));
            b.owner(t, root);
            b.owner(s, root);
            b.block(
                vec![
                    assign(t, Rvalue::Borrow(field_at(root, 0))),
                    assign(s, slice_of(read(t), false)),
                    store_int(field_at(root, 1)),
                    show(read(s)),
                    Statement::End(s),
                    Statement::End(t),
                    Statement::Release(root),
                ],
                ret(),
            );
            b.finish()
        }),
        ("or-pattern same-parent merge across disjoint write", || {
            let mut b = Builder::new("or_pattern_merge");
            let c = b.param("c", Type::BOOL);
            let root = counted_param(&mut b, "root", object());
            let t = b.local("t", Type::STRING);
            b.owner(t, root);
            b.block(vec![], branch(c, 1, 2));
            b.block(
                vec![assign(
                    t,
                    Rvalue::Borrow(place_with(
                        root,
                        vec![
                            Projection::StructField { index: 0 },
                            Projection::Payload {
                                variant: 0,
                                field: 1,
                            },
                        ],
                    )),
                )],
                goto(3),
            );
            b.block(
                vec![assign(
                    t,
                    Rvalue::Borrow(place_with(
                        root,
                        vec![
                            Projection::StructField { index: 0 },
                            Projection::Payload {
                                variant: 1,
                                field: 0,
                            },
                        ],
                    )),
                )],
                goto(3),
            );
            b.block(
                vec![
                    store_int(field_at(root, 1)),
                    show(read(t)),
                    Statement::End(t),
                    Statement::Release(root),
                ],
                ret(),
            );
            b.finish()
        }),
        (
            "move-only make_unique with disjoint const index in 1d array",
            || {
                let mut b = Builder::new("mo_1d_const_index");
                let xs = b.param("xs", Type::array(object()));
                let t = counted_local(&mut b, "t", object());
                b.owner(t, xs);
                b.block(
                    vec![
                        assign(t, Rvalue::Borrow(place_with(xs, vec![const_index(0)]))),
                        make_unique(place_with(xs, vec![const_index(1)])),
                        store_int(place_with(xs, vec![const_index(1)])),
                        show(read(t)),
                        Statement::End(t),
                        Statement::Release(xs),
                    ],
                    ret(),
                );
                let mut f = b.finish();
                mark_move_only(&mut f, &[xs, t]);
                f
            },
        ),
        (
            "move-only make_unique with disjoint const index in field array",
            || {
                let mut b = Builder::new("mo_field_array_const_index");
                let root = counted_param(&mut b, "root", object());
                let t = counted_local(&mut b, "t", object());
                b.owner(t, root);
                b.block(
                    vec![
                        assign(
                            t,
                            Rvalue::Borrow(place_with(
                                root,
                                vec![Projection::StructField { index: 0 }, const_index(0)],
                            )),
                        ),
                        make_unique(place_with(
                            root,
                            vec![Projection::StructField { index: 0 }, const_index(1)],
                        )),
                        store_int(place_with(
                            root,
                            vec![Projection::StructField { index: 0 }, const_index(1)],
                        )),
                        show(read(t)),
                        Statement::End(t),
                        Statement::Release(root),
                    ],
                    ret(),
                );
                let mut f = b.finish();
                mark_move_only(&mut f, &[root, t]);
                f
            },
        ),
        (
            "move-only make_unique with disjoint inner const index in 2d array",
            || {
                let mut b = Builder::new("mo_2d_inner_const_index");
                let grid = b.param("grid", Type::array(Type::array(object())));
                let t = counted_local(&mut b, "t", object());
                b.owner(t, grid);
                b.block(
                    vec![
                        assign(
                            t,
                            Rvalue::Borrow(place_with(grid, vec![const_index(0), const_index(0)])),
                        ),
                        make_unique(place_with(grid, vec![const_index(0), const_index(1)])),
                        store_int(place_with(grid, vec![const_index(0), const_index(1)])),
                        show(read(t)),
                        Statement::End(t),
                        Statement::Release(grid),
                    ],
                    ret(),
                );
                let mut f = b.finish();
                mark_move_only(&mut f, &[grid, t]);
                f
            },
        ),
        (
            "move-only make_unique with disjoint outer const index in 2d array",
            || {
                let mut b = Builder::new("mo_2d_outer_const_index");
                let grid = b.param("grid", Type::array(Type::array(object())));
                let t = counted_local(&mut b, "t", object());
                b.owner(t, grid);
                b.block(
                    vec![
                        assign(
                            t,
                            Rvalue::Borrow(place_with(grid, vec![const_index(0), const_index(0)])),
                        ),
                        make_unique(place_with(grid, vec![const_index(1), const_index(0)])),
                        store_int(place_with(grid, vec![const_index(1), const_index(0)])),
                        show(read(t)),
                        Statement::End(t),
                        Statement::Release(grid),
                    ],
                    ret(),
                );
                let mut f = b.finish();
                mark_move_only(&mut f, &[grid, t]);
                f
            },
        ),
        (
            "copyable make_unique on disjoint field array while sibling field borrowed",
            || {
                let mut b = Builder::new("copyable_disjoint_make_unique");
                let root = counted_param(&mut b, "root", object());
                let t = b.local("t", Type::STRING);
                b.owner(t, root);
                b.block(
                    vec![
                        assign(t, Rvalue::Borrow(field_at(root, 0))),
                        make_unique(place_with(
                            root,
                            vec![Projection::StructField { index: 1 }, const_index(0)],
                        )),
                        store_int(place_with(
                            root,
                            vec![Projection::StructField { index: 1 }, const_index(0)],
                        )),
                        show(read(t)),
                        Statement::End(t),
                        Statement::Release(root),
                    ],
                    ret(),
                );
                b.finish()
            },
        ),
        (
            "disjoint field write on root with no whole-root kill before panic",
            || {
                let mut b = Builder::new("no_whole_kills_panic");
                let root = counted_param(&mut b, "root", object());
                let t = b.local("t", Type::STRING);
                let msg = b.local("msg", Type::STRING);
                b.owner(t, root);
                b.block(
                    vec![
                        assign(t, Rvalue::Borrow(field_at(root, 0))),
                        store_int(field_at(root, 1)),
                        show(read(t)),
                        Statement::End(t),
                        literal(msg),
                    ],
                    Terminator::Panic {
                        message: Operand::Move(msg),
                        span: Span::new(0, 0),
                    },
                );
                b.finish()
            },
        ),
        (
            "move-only make_unique on const index while dynamic-index child field borrowed",
            || {
                let mut b = Builder::new("mo_const_mu_dyn_child_borrow");
                let xs = b.param("xs", Type::array(object()));
                let i = b.param("i", Type::I64);
                let x = counted_local(&mut b, "x", object());
                b.owner(x, xs);
                b.block(
                    vec![
                        assign(
                            x,
                            Rvalue::Borrow(place_with(
                                xs,
                                vec![local_index(i), Projection::StructField { index: 0 }],
                            )),
                        ),
                        make_unique(place_with(xs, vec![const_index(0)])),
                        show(read(x)),
                        Statement::End(x),
                        Statement::Release(xs),
                    ],
                    ret(),
                );
                let mut f = b.finish();
                mark_move_only(&mut f, &[xs, x]);
                f
            },
        ),
        (
            "dynamic-index field borrow stays disjoint when ended const-index borrow enters const group",
            || {
                let mut b = Builder::new("dyn_field_borrow_with_const_group");
                let xs = b.param("xs", Type::array(object()));
                let i = b.param("i", Type::I64);
                let b1 = b.local("b1", Type::STRING);
                let b2 = b.local("b2", Type::STRING);
                b.owner(b1, xs);
                b.owner(b2, xs);
                b.block(
                    vec![
                        assign(b1, Rvalue::Borrow(place_with(xs, vec![const_index(0)]))),
                        Statement::End(b1),
                        assign(
                            b2,
                            Rvalue::Borrow(place_with(
                                xs,
                                vec![local_index(i), Projection::StructField { index: 1 }],
                            )),
                        ),
                        store_int(place_with(
                            xs,
                            vec![local_index(i), Projection::StructField { index: 0 }],
                        )),
                        show(read(b2)),
                        Statement::End(b2),
                        Statement::Release(xs),
                    ],
                    ret(),
                );
                b.finish()
            },
        ),
    ];
    for (label, build) in rows {
        let f = build();
        assert_certify_row(label, &f, &Ok(()));
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "five scaling shapes for path-aware borrow kill queries"
)]
fn certify_should_scale_linearly_on_live_borrows_across_disjoint_writes() {
    // Base 16 is 8x the smallest non-trivial size (2) so linear and superlinear growth
    // separate cleanly.
    assert_near_linear_for_at(
        "same-block live borrows across disjoint writes: ",
        16,
        |n| {
            let mut b = Builder::new("same_block_scale");
            let root = counted_param(&mut b, "root", object());
            let mut borrows = Vec::with_capacity(n);
            let mut stmts = Vec::with_capacity(4 * n + 1);
            for i in 0..n {
                let t = b.local(&format!("t{i}"), Type::STRING);
                b.owner(t, root);
                stmts.push(assign(t, Rvalue::Borrow(field_at(root, 0))));
                borrows.push(t);
            }
            for _ in 0..n {
                stmts.push(store_int(field_at(root, 1)));
            }
            for t in borrows {
                stmts.push(show(read(t)));
                stmts.push(Statement::End(t));
            }
            stmts.push(Statement::Release(root));
            b.block(stmts, ret());
            let f = b.finish();
            READS.set(0);
            assert_eq!(certify(&f), Ok(()));
            READS.get()
        },
    );

    // Base 16 is 8x the smallest two-block cover chain (2).
    assert_near_linear_for_at(
        "dominated-block live borrows across disjoint writes: ",
        16,
        |n| {
            let mut b = Builder::new("cover_scale");
            let root = counted_param(&mut b, "root", object());
            let mut borrows = Vec::with_capacity(n);
            let mut entry = Vec::with_capacity(n);
            for i in 0..n {
                let t = b.local(&format!("t{i}"), Type::STRING);
                b.owner(t, root);
                entry.push(assign(t, Rvalue::Borrow(field_at(root, 0))));
                borrows.push(t);
            }
            b.block(entry, goto(1));
            for i in 0..n {
                b.block(vec![store_int(field_at(root, 1))], goto(i + 2));
            }
            let mut exit = Vec::with_capacity(2 * n + 1);
            for t in borrows {
                exit.push(show(read(t)));
                exit.push(Statement::End(t));
            }
            exit.push(Statement::Release(root));
            b.block(exit, ret());
            let f = b.finish();
            READS.set(0);
            assert_eq!(certify(&f), Ok(()));
            READS.get()
        },
    );

    // Base 16 is 8x the smallest interleaved pair (2).
    assert_near_linear_for_at(
        "same-block ended borrows across overlapping writes: ",
        16,
        |n| {
            let mut b = Builder::new("overlap_scale");
            let root = counted_param(&mut b, "root", object());
            let mut stmts = Vec::with_capacity(4 * n + 1);
            for i in 0..n {
                let t = b.local(&format!("t{i}"), Type::STRING);
                b.owner(t, root);
                stmts.push(assign(t, Rvalue::Borrow(field_at(root, 0))));
                stmts.push(show(read(t)));
                stmts.push(Statement::End(t));
                stmts.push(store_int(field_at(root, 0)));
            }
            stmts.push(Statement::Release(root));
            b.block(stmts, ret());
            let f = b.finish();
            READS.set(0);
            assert_eq!(certify(&f), Ok(()));
            READS.get()
        },
    );

    // Base 16 is 8x the smallest chain of depth 2.
    assert_near_linear_for_at(
        "deep borrow chain with top-level disjoint write: ",
        16,
        |n| {
            let mut b = Builder::new("deep_chain_shallow_write");
            let root = counted_param(&mut b, "root", object());
            let mut chain = Vec::with_capacity(n);
            let mut stmts = Vec::with_capacity(3 * n + 2);
            let mut parent = root;
            for i in 0..n {
                let node = counted_local(&mut b, &format!("b{i}"), object());
                b.owner(node, root);
                stmts.push(assign(node, Rvalue::Borrow(field_at(parent, 0))));
                chain.push(node);
                parent = node;
            }
            stmts.push(store_int(field_at(root, 1)));
            for &node in chain.iter().rev() {
                stmts.push(show(read(node)));
                stmts.push(Statement::End(node));
            }
            stmts.push(Statement::Release(root));
            b.block(stmts, ret());
            let f = b.finish();
            READS.set(0);
            assert_eq!(certify(&f), Ok(()));
            READS.get()
        },
    );

    // Base 16 is 8x the smallest chain of depth 2 with a deep write.
    assert_near_linear_for_at(
        "deep borrow chain with leaf borrows and deep disjoint write: ",
        16,
        |n| {
            let mut b = Builder::new("deep_chain_deep_write");
            let root = counted_param(&mut b, "root", object());
            let mut chain = Vec::with_capacity(n);
            let mut leaves = Vec::with_capacity(n);
            let mut stmts = Vec::with_capacity(5 * n + 2);
            let mut parent = root;
            for i in 0..n {
                let node = counted_local(&mut b, &format!("b{i}"), object());
                let leaf = b.local(&format!("u{i}"), Type::STRING);
                b.owner(node, root);
                b.owner(leaf, root);
                stmts.push(assign(node, Rvalue::Borrow(field_at(parent, 0))));
                stmts.push(assign(leaf, Rvalue::Borrow(field_at(node, 2))));
                chain.push(node);
                leaves.push(leaf);
                parent = node;
            }
            for &node in chain.iter().rev() {
                stmts.push(Statement::End(node));
            }
            let mut deep_proj = vec![Projection::StructField { index: 0 }; n];
            deep_proj.push(Projection::StructField { index: 1 });
            stmts.push(store_int(place_with(root, deep_proj)));
            for leaf in leaves {
                stmts.push(show(read(leaf)));
                stmts.push(Statement::End(leaf));
            }
            stmts.push(Statement::Release(root));
            b.block(stmts, ret());
            let f = b.finish();
            READS.set(0);
            assert_eq!(certify(&f), Ok(()));
            READS.get()
        },
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "negative-control table with positive twin per row"
)]
fn overlapping_writes_under_live_borrow_should_stay_rejected() {
    // Each builder takes `end_before` (false = negative violation, true = positive twin).
    type Row = (&'static str, fn(bool) -> (Function, Violation));
    let rows: [Row; 30] = [
        (
            "pairs shortcut overlapping write, unchanged",
            |end_before| {
                let mut b = Builder::new("shortcut_overlap");
                let root = counted_param(&mut b, "root", object());
                let t = counted_local(&mut b, "t", object());
                let u = b.local("u", Type::STRING);
                b.owner(t, root);
                b.owner(u, root);
                let mut stmts = vec![
                    assign(t, Rvalue::Borrow(field_at(root, 0))),
                    assign(u, Rvalue::Borrow(field_at(t, 0))),
                ];
                if end_before {
                    stmts.extend([
                        Statement::End(u),
                        Statement::End(t),
                        store_int(field_at(root, 0)),
                    ]);
                } else {
                    stmts.extend([
                        store_int(field_at(root, 0)),
                        show(read(u)),
                        Statement::End(u),
                        Statement::End(t),
                    ]);
                }
                stmts.push(Statement::Release(root));
                b.block(stmts, ret());
                (
                    b.finish(),
                    Violation {
                        block: BlockId(0),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "pairs shortcut overlapping write with parent ended, unchanged",
            |end_before| {
                let mut b = Builder::new("shortcut_overlap_leaf");
                let root = counted_param(&mut b, "root", object());
                let t = counted_local(&mut b, "t", object());
                let u = b.local("u", Type::STRING);
                b.owner(t, root);
                b.owner(u, root);
                let mut stmts = vec![
                    assign(t, Rvalue::Borrow(field_at(root, 0))),
                    assign(u, Rvalue::Borrow(field_at(t, 0))),
                    Statement::End(t),
                ];
                if end_before {
                    stmts.extend([Statement::End(u), store_int(field_at(root, 0))]);
                } else {
                    stmts.extend([
                        store_int(field_at(root, 0)),
                        show(read(u)),
                        Statement::End(u),
                    ]);
                }
                stmts.push(Statement::Release(root));
                b.block(stmts, ret());
                (
                    b.finish(),
                    Violation {
                        block: BlockId(0),
                        local: u,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "unsafe slice borrow chain overlapping write, unchanged",
            |end_before| {
                let mut b = Builder::new("slice_overlap");
                let root = counted_param(&mut b, "root", object());
                let t = b.local("t", Type::array(Type::I64));
                let s = b.local("s", Type::array(Type::I64));
                b.owner(t, root);
                b.owner(s, root);
                let mut stmts = vec![
                    assign(t, Rvalue::Borrow(field_at(root, 0))),
                    assign(s, slice_of(read(t), false)),
                    Statement::End(t),
                ];
                if end_before {
                    stmts.extend([Statement::End(s), store_int(field_at(root, 0))]);
                } else {
                    stmts.extend([
                        store_int(field_at(root, 0)),
                        show(read(s)),
                        Statement::End(s),
                    ]);
                }
                stmts.push(Statement::Release(root));
                b.block(stmts, ret());
                (
                    b.finish(),
                    Violation {
                        block: BlockId(0),
                        local: s,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        ("overlapping same-field write, unchanged", |end_before| {
            let mut b = Builder::new("same_field_overlap");
            let root = counted_param(&mut b, "root", object());
            let t = b.local("t", Type::STRING);
            b.owner(t, root);
            let mut stmts = vec![assign(t, Rvalue::Borrow(field_at(root, 0)))];
            if end_before {
                stmts.extend([Statement::End(t), store_int(field_at(root, 0))]);
            } else {
                stmts.extend([
                    store_int(field_at(root, 0)),
                    show(read(t)),
                    Statement::End(t),
                ]);
            }
            stmts.push(Statement::Release(root));
            b.block(stmts, ret());
            (
                b.finish(),
                Violation {
                    block: BlockId(0),
                    local: t,
                    rule: Rule::Borrow,
                },
            )
        }),
        (
            "ancestor write while descendant borrowed, unchanged",
            |end_before| {
                let mut b = Builder::new("ancestor_write_overlap");
                let root = counted_param(&mut b, "root", object());
                let t = b.local("t", Type::STRING);
                b.owner(t, root);
                let mut stmts = vec![assign(
                    t,
                    Rvalue::Borrow(place_with(
                        root,
                        vec![
                            Projection::StructField { index: 0 },
                            Projection::StructField { index: 0 },
                        ],
                    )),
                )];
                if end_before {
                    stmts.extend([Statement::End(t), store_int(field_at(root, 0))]);
                } else {
                    stmts.extend([
                        store_int(field_at(root, 0)),
                        show(read(t)),
                        Statement::End(t),
                    ]);
                }
                stmts.push(Statement::Release(root));
                b.block(stmts, ret());
                (
                    b.finish(),
                    Violation {
                        block: BlockId(0),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "descendant write while ancestor borrowed, unchanged",
            |end_before| {
                let mut b = Builder::new("descendant_write_overlap");
                let root = counted_param(&mut b, "root", object());
                let t = counted_local(&mut b, "t", object());
                b.owner(t, root);
                let deep = place_with(
                    root,
                    vec![
                        Projection::StructField { index: 0 },
                        Projection::StructField { index: 0 },
                    ],
                );
                let mut stmts = vec![assign(t, Rvalue::Borrow(field_at(root, 0)))];
                if end_before {
                    stmts.extend([Statement::End(t), store_int(deep)]);
                } else {
                    stmts.extend([store_int(deep), show(read(t)), Statement::End(t)]);
                }
                stmts.push(Statement::Release(root));
                b.block(stmts, ret());
                (
                    b.finish(),
                    Violation {
                        block: BlockId(0),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "distinct enum payload variants in same union, unchanged",
            |end_before| {
                let mut b = Builder::new("payload_union_overlap");
                let root = counted_param(&mut b, "root", object());
                let t = b.local("t", Type::STRING);
                b.owner(t, root);
                let mut stmts = vec![assign(
                    t,
                    Rvalue::Borrow(place_with(
                        root,
                        vec![Projection::Payload {
                            variant: 0,
                            field: 0,
                        }],
                    )),
                )];
                let write = store_int(place_with(
                    root,
                    vec![Projection::Payload {
                        variant: 1,
                        field: 0,
                    }],
                ));
                if end_before {
                    stmts.extend([Statement::End(t), write]);
                } else {
                    stmts.extend([write, show(read(t)), Statement::End(t)]);
                }
                stmts.push(Statement::Release(root));
                b.block(stmts, ret());
                (
                    b.finish(),
                    Violation {
                        block: BlockId(0),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "dynamic index write while const index borrowed, unchanged",
            |end_before| {
                let mut b = Builder::new("dyn_write_const_borrow");
                let xs = b.param("xs", Type::array(object()));
                let i = b.param("i", Type::I64);
                let t = counted_local(&mut b, "t", object());
                b.owner(t, xs);
                let mut stmts = vec![assign(
                    t,
                    Rvalue::Borrow(place_with(xs, vec![const_index(0)])),
                )];
                let write = store_int(place_with(xs, vec![local_index(i)]));
                if end_before {
                    stmts.extend([Statement::End(t), write]);
                } else {
                    stmts.extend([write, show(read(t)), Statement::End(t)]);
                }
                stmts.push(Statement::Release(xs));
                b.block(stmts, ret());
                let mut f = b.finish();
                mark_move_only(&mut f, &[xs, t]);
                (
                    f,
                    Violation {
                        block: BlockId(0),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "const index write while dynamic index borrowed, unchanged",
            |end_before| {
                let mut b = Builder::new("const_write_dyn_borrow");
                let xs = b.param("xs", Type::array(object()));
                let i = b.param("i", Type::I64);
                let t = counted_local(&mut b, "t", object());
                b.owner(t, xs);
                let mut stmts = vec![assign(
                    t,
                    Rvalue::Borrow(place_with(xs, vec![local_index(i)])),
                )];
                let write = store_int(place_with(xs, vec![const_index(0)]));
                if end_before {
                    stmts.extend([Statement::End(t), write]);
                } else {
                    stmts.extend([write, show(read(t)), Statement::End(t)]);
                }
                stmts.push(Statement::Release(xs));
                b.block(stmts, ret());
                let mut f = b.finish();
                mark_move_only(&mut f, &[xs, t]);
                (
                    f,
                    Violation {
                        block: BlockId(0),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "push on move-only array while element borrowed, unchanged",
            |end_before| {
                let mut b = Builder::new("mo_push_overlap");
                let xs = b.param("xs", Type::array(object()));
                let t = counted_local(&mut b, "t", object());
                b.owner(t, xs);
                let mut stmts = vec![assign(
                    t,
                    Rvalue::Borrow(place_with(xs, vec![const_index(0)])),
                )];
                let write = pushing(whole(xs), Operand::Const(Const::Int(1, Type::I64)));
                if end_before {
                    stmts.extend([Statement::End(t), write]);
                } else {
                    stmts.extend([write, show(read(t)), Statement::End(t)]);
                }
                stmts.push(Statement::Release(xs));
                b.block(stmts, ret());
                let mut f = b.finish();
                mark_move_only(&mut f, &[xs, t]);
                (
                    f,
                    Violation {
                        block: BlockId(0),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "copyable make_unique on sibling element while element borrowed, unchanged",
            |end_before| {
                let mut b = Builder::new("copyable_make_unique_index");
                let root = counted_param(&mut b, "root", object());
                let t = b.local("t", Type::STRING);
                b.owner(t, root);
                let mut stmts = vec![assign(
                    t,
                    Rvalue::Borrow(place_with(
                        root,
                        vec![Projection::StructField { index: 0 }, const_index(0)],
                    )),
                )];
                let write = make_unique(place_with(
                    root,
                    vec![Projection::StructField { index: 0 }, const_index(1)],
                ));
                if end_before {
                    stmts.extend([Statement::End(t), write]);
                } else {
                    stmts.extend([write, show(read(t)), Statement::End(t)]);
                }
                stmts.push(Statement::Release(root));
                b.block(stmts, ret());
                (
                    b.finish(),
                    Violation {
                        block: BlockId(0),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "copyable make_unique through box while sibling field borrowed, unchanged",
            |end_before| {
                let mut b = Builder::new("copyable_make_unique_box");
                let root = counted_param(&mut b, "root", object());
                let t = b.local("t", Type::STRING);
                b.owner(t, root);
                let mut stmts = vec![assign(
                    t,
                    Rvalue::Borrow(place_with(
                        root,
                        vec![
                            Projection::StructField { index: 0 },
                            Projection::Box,
                            Projection::StructField { index: 0 },
                        ],
                    )),
                )];
                let write = make_unique(place_with(
                    root,
                    vec![
                        Projection::StructField { index: 0 },
                        Projection::Box,
                        Projection::StructField { index: 1 },
                        const_index(0),
                    ],
                ));
                if end_before {
                    stmts.extend([Statement::End(t), write]);
                } else {
                    stmts.extend([write, show(read(t)), Statement::End(t)]);
                }
                stmts.push(Statement::Release(root));
                b.block(stmts, ret());
                (
                    b.finish(),
                    Violation {
                        block: BlockId(0),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "copyable make_unique through some while sibling field borrowed, unchanged",
            |end_before| {
                let mut b = Builder::new("copyable_make_unique_some");
                let root = counted_param(&mut b, "root", object());
                let t = b.local("t", Type::STRING);
                b.owner(t, root);
                let mut entry = vec![assign(
                    t,
                    Rvalue::Borrow(place_with(
                        root,
                        vec![
                            Projection::StructField { index: 0 },
                            Projection::Some,
                            Projection::StructField { index: 0 },
                        ],
                    )),
                )];
                if end_before {
                    entry.push(Statement::End(t));
                }
                b.block(
                    entry,
                    Terminator::TestPresent {
                        place: field_at(root, 0),
                        some: BlockId(1),
                        none: BlockId(2),
                    },
                );
                let write = make_unique(place_with(
                    root,
                    vec![
                        Projection::StructField { index: 0 },
                        Projection::Some,
                        Projection::StructField { index: 1 },
                        const_index(0),
                    ],
                ));
                let mut some_stmts = vec![write];
                if !end_before {
                    some_stmts.extend([show(read(t)), Statement::End(t)]);
                }
                some_stmts.push(Statement::Release(root));
                b.block(some_stmts, ret());
                let mut none_stmts = Vec::new();
                if !end_before {
                    none_stmts.push(Statement::End(t));
                }
                none_stmts.push(Statement::Release(root));
                b.block(none_stmts, ret());
                (
                    b.finish(),
                    Violation {
                        block: BlockId(1),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "move-only make_unique on strict descendant field while whole struct borrowed, \
             unchanged",
            |end_before| {
                let mut b = Builder::new("mo_descendant_make_unique");
                let s = counted_param(&mut b, "s", object());
                let x = counted_local(&mut b, "x", object());
                b.owner(x, s);
                let mut stmts = vec![assign(x, Rvalue::Borrow(whole(s)))];
                let write = make_unique(field_at(s, 1));
                if end_before {
                    stmts.extend([Statement::End(x), write]);
                } else {
                    stmts.extend([write, show(read(x)), Statement::End(x)]);
                }
                stmts.push(Statement::Release(s));
                b.block(stmts, ret());
                let mut f = b.finish();
                mark_move_only(&mut f, &[s, x]);
                (
                    f,
                    Violation {
                        block: BlockId(0),
                        local: x,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "multi-block whole-root borrow with earlier field write and later release, unchanged",
            |end_before| {
                let mut b = Builder::new("multi_block_whole_order");
                let c = b.param("c", Type::BOOL);
                let root = counted_param(&mut b, "root", object());
                let x = counted_local(&mut b, "x", object());
                b.owner(x, root);
                b.block(vec![store_int(field_at(root, 0))], goto(1));
                b.block(
                    vec![assign(x, Rvalue::Borrow(whole(root)))],
                    branch(c, 2, 3),
                );
                if end_before {
                    b.block(vec![Statement::End(x), Statement::Release(root)], ret());
                } else {
                    b.block(
                        vec![Statement::Release(root), show(read(x)), Statement::End(x)],
                        ret(),
                    );
                }
                b.block(vec![Statement::End(x), Statement::Release(root)], ret());
                (
                    b.finish(),
                    Violation {
                        block: BlockId(2),
                        local: x,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "out-of-preorder dominated cover overlapping write, unchanged",
            |end_before| {
                let mut b = Builder::new("out_of_preorder_cover");
                let root = counted_param(&mut b, "root", object());
                let x = b.local("x", Type::STRING);
                b.owner(x, root);
                let deep = place_with(
                    root,
                    vec![
                        Projection::StructField { index: 0 },
                        Projection::StructField { index: 0 },
                    ],
                );
                // Chain `bb0 -> bb2 -> bb1` gives `pre(bb2) < pre(bb1)` while block index has
                // `1 < 2`, so `bb1`'s write enters `below.pres` before `bb2`'s.
                b.block(vec![assign(x, Rvalue::Borrow(field_at(root, 0)))], goto(2));
                let mut bb1 = Vec::new();
                if !end_before {
                    bb1.push(Statement::End(x));
                }
                bb1.extend([store_int(deep.clone()), Statement::Release(root)]);
                b.block(bb1, ret());
                let mut bb2 = Vec::new();
                if end_before {
                    bb2.push(Statement::End(x));
                }
                bb2.push(store_int(deep));
                b.block(bb2, goto(1));
                (
                    b.finish(),
                    Violation {
                        block: BlockId(2),
                        local: x,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "whole-root release while field borrowed, unchanged",
            |end_before| {
                let mut b = Builder::new("whole_release_overlap");
                let root = counted_param(&mut b, "root", object());
                let t = b.local("t", Type::STRING);
                b.owner(t, root);
                let mut stmts = vec![assign(t, Rvalue::Borrow(field_at(root, 0)))];
                if end_before {
                    stmts.extend([Statement::End(t), Statement::Release(root)]);
                } else {
                    stmts.extend([Statement::Release(root), Statement::End(t)]);
                }
                b.block(stmts, ret());
                (
                    b.finish(),
                    Violation {
                        block: BlockId(0),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "whole-root consume while field borrowed, unchanged",
            |end_before| {
                let mut b = Builder::new("whole_consume_overlap");
                let root = counted_param(&mut b, "root", object());
                let moved = counted_local(&mut b, "moved", object());
                let t = b.local("t", Type::STRING);
                b.owner(t, root);
                let mut stmts = vec![assign(t, Rvalue::Borrow(field_at(root, 0)))];
                if end_before {
                    stmts.extend([
                        Statement::End(t),
                        assign(moved, Rvalue::Use(Operand::Move(root))),
                    ]);
                } else {
                    stmts.extend([
                        assign(moved, Rvalue::Use(Operand::Move(root))),
                        Statement::End(t),
                    ]);
                }
                stmts.push(Statement::Release(moved));
                b.block(stmts, ret());
                (
                    b.finish(),
                    Violation {
                        block: BlockId(0),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "whole-root assign while field borrowed, unchanged",
            |end_before| {
                let mut b = Builder::new("whole_assign_overlap");
                let t = b.param("t", Type::STRING);
                let root = counted_local(&mut b, "root", object());
                b.borrowed(t);
                b.owner(t, root);
                let mut stmts = Vec::new();
                if end_before {
                    stmts.extend([Statement::End(t), fresh(root)]);
                } else {
                    stmts.extend([fresh(root), Statement::End(t)]);
                }
                stmts.push(Statement::Release(root));
                b.block(stmts, ret());
                (
                    b.finish(),
                    Violation {
                        block: BlockId(0),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "conflicting borrow parents fall back to whole root, unchanged",
            |end_before| {
                let mut b = Builder::new("conflicting_parents");
                let c = b.param("c", Type::BOOL);
                let a = counted_param(&mut b, "a", object());
                let other = counted_param(&mut b, "other", object());
                let t = b.local("t", Type::STRING);
                b.owner(t, a);
                b.block(vec![], branch(c, 1, 2));
                b.block(vec![assign(t, Rvalue::Borrow(field_at(a, 0)))], goto(3));
                b.block(vec![assign(t, Rvalue::Borrow(field_at(other, 0)))], goto(3));
                let mut exit = Vec::new();
                if end_before {
                    exit.extend([Statement::End(t), store_int(field_at(a, 1))]);
                } else {
                    exit.extend([store_int(field_at(a, 1)), show(read(t)), Statement::End(t)]);
                }
                exit.extend([Statement::Release(a), Statement::Release(other)]);
                b.block(exit, ret());
                (
                    b.finish(),
                    Violation {
                        block: BlockId(3),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        ("borrow cycle fallback, unchanged", |end_before| {
            let mut b = Builder::new("cycle_and_missing");
            let root = counted_param(&mut b, "root", object());
            let a = counted_param(&mut b, "a", object());
            let other = counted_param(&mut b, "other", object());
            b.borrowed(a);
            b.borrowed(other);
            b.owner(a, root);
            b.owner(other, root);
            let mut stmts = vec![
                assign(a, Rvalue::Borrow(field_at(other, 0))),
                assign(other, Rvalue::Borrow(field_at(a, 0))),
            ];
            if end_before {
                stmts.extend([
                    Statement::End(a),
                    Statement::End(other),
                    store_int(field_at(root, 1)),
                ]);
            } else {
                stmts.extend([
                    store_int(field_at(root, 1)),
                    Statement::End(a),
                    Statement::End(other),
                ]);
            }
            stmts.push(Statement::Release(root));
            b.block(stmts, ret());
            (
                b.finish(),
                Violation {
                    block: BlockId(0),
                    local: a,
                    rule: Rule::Borrow,
                },
            )
        }),
        (
            "three conflicting borrow parents stay whole-root fallback, unchanged",
            |end_before| {
                let mut b = Builder::new("three_conflicting_parents");
                let cond_a = b.param("c1", Type::BOOL);
                let cond_b = b.param("c2", Type::BOOL);
                let first_root = counted_param(&mut b, "a", object());
                let second_root = counted_param(&mut b, "other", object());
                let third_root = counted_param(&mut b, "third", object());
                let t = b.local("t", Type::STRING);
                b.owner(t, first_root);
                b.block(vec![], branch(cond_a, 1, 2));
                b.block(
                    vec![assign(t, Rvalue::Borrow(field_at(first_root, 0)))],
                    goto(5),
                );
                b.block(vec![], branch(cond_b, 3, 4));
                b.block(
                    vec![assign(t, Rvalue::Borrow(field_at(second_root, 0)))],
                    goto(5),
                );
                b.block(
                    vec![assign(t, Rvalue::Borrow(field_at(third_root, 0)))],
                    goto(5),
                );
                let mut exit = Vec::new();
                if end_before {
                    exit.extend([Statement::End(t), store_int(field_at(first_root, 1))]);
                } else {
                    exit.extend([
                        store_int(field_at(first_root, 1)),
                        show(read(t)),
                        Statement::End(t),
                    ]);
                }
                exit.extend([
                    Statement::Release(first_root),
                    Statement::Release(second_root),
                    Statement::Release(third_root),
                ]);
                b.block(exit, ret());
                (
                    b.finish(),
                    Violation {
                        block: BlockId(5),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "move-only root with copyable borrow rejects sibling make_unique, unchanged",
            |end_before| {
                let mut b = Builder::new("mo_root_copyable_local_mu");
                let root = counted_param(&mut b, "root", object());
                let t = b.local("t", Type::STRING);
                b.owner(t, root);
                let mut stmts = vec![assign(
                    t,
                    Rvalue::Borrow(place_with(
                        root,
                        vec![Projection::StructField { index: 0 }, const_index(0)],
                    )),
                )];
                let write = make_unique(place_with(
                    root,
                    vec![Projection::StructField { index: 0 }, const_index(1)],
                ));
                if end_before {
                    stmts.extend([Statement::End(t), write]);
                } else {
                    stmts.extend([write, show(read(t)), Statement::End(t)]);
                }
                stmts.push(Statement::Release(root));
                b.block(stmts, ret());
                let mut f = b.finish();
                mark_move_only(&mut f, &[root]);
                (
                    f,
                    Violation {
                        block: BlockId(0),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "copyable root with move-only borrow rejects sibling make_unique, unchanged",
            |end_before| {
                let mut b = Builder::new("copyable_root_mo_local_mu");
                let root = counted_param(&mut b, "root", object());
                let t = counted_local(&mut b, "t", object());
                b.owner(t, root);
                let mut stmts = vec![assign(
                    t,
                    Rvalue::Borrow(place_with(
                        root,
                        vec![Projection::StructField { index: 0 }, const_index(0)],
                    )),
                )];
                let write = make_unique(place_with(
                    root,
                    vec![Projection::StructField { index: 0 }, const_index(1)],
                ));
                if end_before {
                    stmts.extend([Statement::End(t), write]);
                } else {
                    stmts.extend([write, show(read(t)), Statement::End(t)]);
                }
                stmts.push(Statement::Release(root));
                b.block(stmts, ret());
                let mut f = b.finish();
                mark_move_only(&mut f, &[t]);
                (
                    f,
                    Violation {
                        block: BlockId(0),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "missing borrow def rejects whole-root push under trie, unchanged",
            |end_before| {
                let mut b = Builder::new("whole_cursor_exact_root_push");
                let root = counted_param(&mut b, "root", object());
                let t = b.param("t", Type::STRING);
                b.borrowed(t);
                b.owner(t, root);
                let push = pushing(whole(root), Operand::Const(Const::Int(1, Type::I64)));
                let mut stmts = Vec::new();
                if end_before {
                    stmts.extend([Statement::End(t), push]);
                } else {
                    stmts.extend([push, Statement::End(t)]);
                }
                stmts.extend([store_int(field_at(root, 1)), Statement::Release(root)]);
                b.block(stmts, ret());
                (
                    b.finish(),
                    Violation {
                        block: BlockId(0),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "at-cursor far ancestor write under live borrow, unchanged",
            |end_before| {
                let mut b = Builder::new("at_cursor_far_ancestor");
                let root = counted_param(&mut b, "root", object());
                let t = b.local("t", Type::STRING);
                b.owner(t, root);
                let mut stmts = vec![assign(
                    t,
                    Rvalue::Borrow(place_with(
                        root,
                        vec![
                            Projection::StructField { index: 0 },
                            Projection::StructField { index: 0 },
                        ],
                    )),
                )];
                if end_before {
                    stmts.extend([Statement::End(t), store_int(field_at(root, 0))]);
                } else {
                    stmts.extend([
                        store_int(field_at(root, 0)),
                        show(read(t)),
                        Statement::End(t),
                    ]);
                }
                stmts.push(store_int(place_with(
                    root,
                    vec![
                        Projection::StructField { index: 0 },
                        Projection::StructField { index: 0 },
                        Projection::StructField { index: 1 },
                    ],
                )));
                stmts.push(Statement::Release(root));
                b.block(stmts, ret());
                (
                    b.finish(),
                    Violation {
                        block: BlockId(0),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "off-cursor far ancestor write under live borrow, unchanged",
            |end_before| {
                let mut b = Builder::new("off_cursor_far_ancestor");
                let root = counted_param(&mut b, "root", object());
                let t = b.local("t", Type::STRING);
                b.owner(t, root);
                let mut stmts = vec![assign(
                    t,
                    Rvalue::Borrow(place_with(
                        root,
                        vec![
                            Projection::StructField { index: 0 },
                            Projection::StructField { index: 0 },
                            Projection::StructField { index: 0 },
                        ],
                    )),
                )];
                if end_before {
                    stmts.extend([Statement::End(t), store_int(field_at(root, 0))]);
                } else {
                    stmts.extend([
                        store_int(field_at(root, 0)),
                        show(read(t)),
                        Statement::End(t),
                    ]);
                }
                stmts.push(store_int(place_with(
                    root,
                    vec![
                        Projection::StructField { index: 0 },
                        Projection::StructField { index: 0 },
                        Projection::StructField { index: 1 },
                    ],
                )));
                stmts.push(Statement::Release(root));
                b.block(stmts, ret());
                (
                    b.finish(),
                    Violation {
                        block: BlockId(0),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "dynamic-index descendant write while const index borrowed, unchanged",
            |end_before| {
                let mut b = Builder::new("dyn_descendant_const_borrow");
                let xs = b.param("xs", Type::array(object()));
                let i = b.param("i", Type::I64);
                let t = counted_local(&mut b, "t", object());
                b.owner(t, xs);
                let mut stmts = vec![assign(
                    t,
                    Rvalue::Borrow(place_with(xs, vec![const_index(0)])),
                )];
                let write = store_int(place_with(
                    xs,
                    vec![local_index(i), Projection::StructField { index: 0 }],
                ));
                if end_before {
                    stmts.extend([Statement::End(t), write]);
                } else {
                    stmts.extend([write, show(read(t)), Statement::End(t)]);
                }
                stmts.push(Statement::Release(xs));
                b.block(stmts, ret());
                let mut f = b.finish();
                mark_move_only(&mut f, &[xs, t]);
                (
                    f,
                    Violation {
                        block: BlockId(0),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "repeated ancestor writes reject live descendant borrow, unchanged",
            |end_before| {
                let mut b = Builder::new("repeated_ancestor_writes");
                let root = counted_param(&mut b, "root", object());
                let t = b.local("t", Type::STRING);
                b.owner(t, root);
                let nested = place_with(
                    root,
                    vec![
                        Projection::StructField { index: 0 },
                        Projection::StructField { index: 0 },
                    ],
                );
                let mut stmts = vec![assign(t, Rvalue::Borrow(nested.clone()))];
                if end_before {
                    stmts.extend([Statement::End(t), store_int(field_at(root, 0))]);
                } else {
                    stmts.extend([
                        store_int(field_at(root, 0)),
                        show(read(t)),
                        Statement::End(t),
                    ]);
                }
                for _ in 0..9 {
                    stmts.push(store_int(field_at(root, 0)));
                }
                stmts.push(store_int(nested));
                stmts.push(Statement::Release(root));
                b.block(stmts, ret());
                (
                    b.finish(),
                    Violation {
                        block: BlockId(0),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "const-index descendant write while dynamic index borrowed, unchanged",
            |end_before| {
                let mut b = Builder::new("const_descendant_dyn_borrow");
                let xs = b.param("xs", Type::array(object()));
                let i = b.param("i", Type::I64);
                let t = counted_local(&mut b, "t", object());
                b.owner(t, xs);
                let mut stmts = vec![assign(
                    t,
                    Rvalue::Borrow(place_with(xs, vec![local_index(i)])),
                )];
                let write = store_int(place_with(
                    xs,
                    vec![const_index(0), Projection::StructField { index: 0 }],
                ));
                if end_before {
                    stmts.extend([Statement::End(t), write]);
                } else {
                    stmts.extend([write, show(read(t)), Statement::End(t)]);
                }
                stmts.push(Statement::Release(xs));
                b.block(stmts, ret());
                let mut f = b.finish();
                mark_move_only(&mut f, &[xs, t]);
                (
                    f,
                    Violation {
                        block: BlockId(0),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
    ];
    for (label, build) in rows {
        let (neg, expected) = build(false);
        assert_certify_row(label, &neg, &Err(expected));
        let (pos, _) = build(true);
        assert_certify_row(&format!("{label} (positive twin)"), &pos, &Ok(()));
    }

    // Separate row for a missing borrow definition (local in `owners` with no borrow def).
    let build_missing = |end_before: bool| {
        let mut b = Builder::new("missing_borrow_def");
        let root = counted_param(&mut b, "root", object());
        let t = b.param("t", Type::STRING);
        b.borrowed(t);
        b.owner(t, root);
        let mut stmts = Vec::new();
        if end_before {
            stmts.extend([Statement::End(t), store_int(field_at(root, 1))]);
        } else {
            stmts.extend([store_int(field_at(root, 1)), Statement::End(t)]);
        }
        stmts.push(Statement::Release(root));
        b.block(stmts, ret());
        (
            b.finish(),
            Violation {
                block: BlockId(0),
                local: t,
                rule: Rule::Borrow,
            },
        )
    };
    let (neg, expected) = build_missing(false);
    assert_certify_row(
        "missing borrow def falls back to whole root, unchanged",
        &neg,
        &Err(expected),
    );
    let (pos, _) = build_missing(true);
    assert_certify_row(
        "missing borrow def falls back to whole root, unchanged (positive twin)",
        &pos,
        &Ok(()),
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "five merged-path and payload-projection soundness cases with positive twins"
)]
fn merged_and_payload_borrow_writes_should_be_rejected() {
    type Row = (&'static str, fn(bool) -> (Function, Violation));
    let rows: [Row; 5] = [
        (
            "chained borrow after root-merged field borrow overlaps branch field write",
            |end_before| {
                let mut b = Builder::new("merged_root_chained_overlap");
                let c = b.param("c", Type::BOOL);
                let root = counted_param(&mut b, "root", object());
                let t = counted_local(&mut b, "t", object());
                let u = b.local("u", Type::STRING);
                b.owner(t, root);
                b.owner(u, root);
                b.block(vec![], branch(c, 1, 2));
                b.block(vec![assign(t, Rvalue::Borrow(field_at(root, 0)))], goto(3));
                b.block(vec![assign(t, Rvalue::Borrow(field_at(root, 2)))], goto(3));
                let mut exit = vec![assign(u, Rvalue::Borrow(field_at(t, 1))), Statement::End(t)];
                if end_before {
                    exit.extend([Statement::End(u), store_int(field_at(root, 0))]);
                } else {
                    exit.extend([
                        store_int(field_at(root, 0)),
                        show(read(u)),
                        Statement::End(u),
                    ]);
                }
                exit.push(Statement::Release(root));
                b.block(exit, ret());
                (
                    b.finish(),
                    Violation {
                        block: BlockId(3),
                        local: u,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "chained borrow after merged const-index borrow overlaps branch element field write",
            |end_before| {
                let mut b = Builder::new("merged_index_chained_overlap");
                let cond = b.param("c", Type::BOOL);
                let root = counted_param(&mut b, "root", object());
                let t = counted_local(&mut b, "t", object());
                let u = counted_local(&mut b, "u", object());
                b.owner(t, root);
                b.owner(u, root);
                b.block(vec![], branch(cond, 1, 2));
                b.block(
                    vec![assign(
                        t,
                        Rvalue::Borrow(place_with(
                            root,
                            vec![Projection::StructField { index: 3 }, const_index(0)],
                        )),
                    )],
                    goto(3),
                );
                b.block(
                    vec![assign(
                        t,
                        Rvalue::Borrow(place_with(
                            root,
                            vec![Projection::StructField { index: 3 }, const_index(1)],
                        )),
                    )],
                    goto(3),
                );
                let write = store_int(place_with(
                    root,
                    vec![
                        Projection::StructField { index: 3 },
                        const_index(0),
                        Projection::StructField { index: 1 },
                    ],
                ));
                let mut exit = vec![assign(u, Rvalue::Borrow(field_at(t, 1))), Statement::End(t)];
                if end_before {
                    exit.extend([Statement::End(u), write]);
                } else {
                    exit.extend([write, show(read(u)), Statement::End(u)]);
                }
                exit.push(Statement::Release(root));
                b.block(exit, ret());
                let mut func = b.finish();
                mark_move_only(&mut func, &[root, t, u]);
                (
                    func,
                    Violation {
                        block: BlockId(3),
                        local: u,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "chained borrow after merged payload depths overlaps nested payload field write",
            |end_before| {
                let mut b = Builder::new("merged_payload_chained_overlap");
                let c = b.param("c", Type::BOOL);
                let root = counted_param(&mut b, "root", object());
                let t = counted_local(&mut b, "t", object());
                let u = b.local("u", Type::STRING);
                b.owner(t, root);
                b.owner(u, root);
                b.block(vec![], branch(c, 1, 2));
                b.block(
                    vec![assign(
                        t,
                        Rvalue::Borrow(place_with(
                            root,
                            vec![
                                Projection::StructField { index: 0 },
                                Projection::Payload {
                                    variant: 0,
                                    field: 0,
                                },
                                Projection::Payload {
                                    variant: 0,
                                    field: 0,
                                },
                            ],
                        )),
                    )],
                    goto(3),
                );
                b.block(
                    vec![assign(
                        t,
                        Rvalue::Borrow(place_with(
                            root,
                            vec![
                                Projection::StructField { index: 0 },
                                Projection::Payload {
                                    variant: 0,
                                    field: 0,
                                },
                            ],
                        )),
                    )],
                    goto(3),
                );
                let write = store_int(place_with(
                    root,
                    vec![
                        Projection::StructField { index: 0 },
                        Projection::Payload {
                            variant: 0,
                            field: 0,
                        },
                        Projection::Payload {
                            variant: 0,
                            field: 0,
                        },
                        Projection::StructField { index: 1 },
                    ],
                ));
                let mut exit = vec![assign(u, Rvalue::Borrow(field_at(t, 1))), Statement::End(t)];
                if end_before {
                    exit.extend([Statement::End(u), write]);
                } else {
                    exit.extend([write, show(read(u)), Statement::End(u)]);
                }
                exit.push(Statement::Release(root));
                b.block(exit, ret());
                (
                    b.finish(),
                    Violation {
                        block: BlockId(3),
                        local: u,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "fields under different enum payload variants overlap in the same union",
            |end_before| {
                let mut b = Builder::new("payload_child_field_overlap");
                let root = counted_param(&mut b, "root", object());
                let t = b.local("t", Type::STRING);
                b.owner(t, root);
                let mut stmts = vec![assign(
                    t,
                    Rvalue::Borrow(place_with(
                        root,
                        vec![
                            Projection::Payload {
                                variant: 0,
                                field: 0,
                            },
                            Projection::StructField { index: 0 },
                        ],
                    )),
                )];
                let write = store_int(place_with(
                    root,
                    vec![
                        Projection::Payload {
                            variant: 1,
                            field: 0,
                        },
                        Projection::StructField { index: 1 },
                    ],
                ));
                if end_before {
                    stmts.extend([Statement::End(t), write]);
                } else {
                    stmts.extend([write, show(read(t)), Statement::End(t)]);
                }
                stmts.push(Statement::Release(root));
                b.block(stmts, ret());
                (
                    b.finish(),
                    Violation {
                        block: BlockId(0),
                        local: t,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "chained borrow after shorter-then-longer merged path overlaps deeper field write",
            |end_before| {
                let mut b = Builder::new("merged_shorter_then_longer_overlap");
                let c = b.param("c", Type::BOOL);
                let root = counted_param(&mut b, "root", object());
                let t = counted_local(&mut b, "t", object());
                let u = b.local("u", Type::STRING);
                b.owner(t, root);
                b.owner(u, root);
                b.block(vec![], branch(c, 1, 2));
                b.block(vec![assign(t, Rvalue::Borrow(field_at(root, 0)))], goto(3));
                b.block(
                    vec![assign(
                        t,
                        Rvalue::Borrow(place_with(
                            root,
                            vec![
                                Projection::StructField { index: 0 },
                                Projection::StructField { index: 1 },
                            ],
                        )),
                    )],
                    goto(3),
                );
                let write = store_int(place_with(
                    root,
                    vec![
                        Projection::StructField { index: 0 },
                        Projection::StructField { index: 1 },
                        Projection::StructField { index: 2 },
                    ],
                ));
                let mut exit = vec![assign(u, Rvalue::Borrow(field_at(t, 2))), Statement::End(t)];
                if end_before {
                    exit.extend([Statement::End(u), write]);
                } else {
                    exit.extend([write, show(read(u)), Statement::End(u)]);
                }
                exit.push(Statement::Release(root));
                b.block(exit, ret());
                (
                    b.finish(),
                    Violation {
                        block: BlockId(3),
                        local: u,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
    ];
    let mut failures = Vec::new();
    for (label, build) in rows {
        let (neg, expected) = build(false);
        let got = certify(&neg);
        if got != Err(expected) {
            failures.push(format!("row `{label}`: got {got:?}"));
        }
        let (pos, _) = build(true);
        assert_certify_row(&format!("{label} (positive twin)"), &pos, &Ok(()));
    }
    assert!(
        failures.is_empty(),
        "unexpected results:\n{}",
        failures.join("\n")
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "six move-only descendant make_unique soundness cases with positive twins"
)]
fn move_only_descendant_make_unique_writes_should_be_rejected() {
    type Row = (&'static str, fn(bool) -> (Function, Violation));
    let rows: [Row; 6] = [
        (
            "move-only whole array borrow overlaps descendant make_unique through index",
            |end_before| {
                let mut b = Builder::new("mo_whole_descendant_index_mu");
                let xs = b.param("xs", Type::array(object()));
                let x = counted_local(&mut b, "x", Type::array(object()));
                b.owner(x, xs);
                let mut stmts = vec![assign(x, Rvalue::Borrow(whole(xs)))];
                let write = make_unique(place_with(
                    xs,
                    vec![
                        const_index(0),
                        Projection::StructField { index: 0 },
                        const_index(0),
                    ],
                ));
                if end_before {
                    stmts.extend([Statement::End(x), write]);
                } else {
                    stmts.extend([write, show(read(x)), Statement::End(x)]);
                }
                stmts.push(Statement::Release(xs));
                b.block(stmts, ret());
                let mut f = b.finish();
                mark_move_only(&mut f, &[xs, x]);
                (
                    f,
                    Violation {
                        block: BlockId(0),
                        local: x,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "move-only element borrow overlaps descendant make_unique on element field",
            |end_before| {
                let mut b = Builder::new("mo_elem_descendant_mu");
                let xs = b.param("xs", Type::array(object()));
                let x = counted_local(&mut b, "x", object());
                b.owner(x, xs);
                let mut stmts = vec![assign(
                    x,
                    Rvalue::Borrow(place_with(xs, vec![const_index(0)])),
                )];
                let write = make_unique(place_with(
                    xs,
                    vec![
                        const_index(0),
                        Projection::StructField { index: 0 },
                        const_index(0),
                    ],
                ));
                if end_before {
                    stmts.extend([Statement::End(x), write]);
                } else {
                    stmts.extend([write, show(read(x)), Statement::End(x)]);
                }
                stmts.push(Statement::Release(xs));
                b.block(stmts, ret());
                let mut f = b.finish();
                mark_move_only(&mut f, &[xs, x]);
                (
                    f,
                    Violation {
                        block: BlockId(0),
                        local: x,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "move-only boxed field borrow overlaps descendant make_unique inside box",
            |end_before| {
                let mut b = Builder::new("mo_box_descendant_mu");
                let s = counted_param(&mut b, "s", object());
                let x = counted_local(&mut b, "x", object());
                b.owner(x, s);
                let mut stmts = vec![assign(
                    x,
                    Rvalue::Borrow(place_with(
                        s,
                        vec![Projection::StructField { index: 0 }, Projection::Box],
                    )),
                )];
                let write = make_unique(place_with(
                    s,
                    vec![
                        Projection::StructField { index: 0 },
                        Projection::Box,
                        Projection::StructField { index: 0 },
                        const_index(0),
                    ],
                ));
                if end_before {
                    stmts.extend([Statement::End(x), write]);
                } else {
                    stmts.extend([write, show(read(x)), Statement::End(x)]);
                }
                stmts.push(Statement::Release(s));
                b.block(stmts, ret());
                let mut f = b.finish();
                mark_move_only(&mut f, &[s, x]);
                (
                    f,
                    Violation {
                        block: BlockId(0),
                        local: x,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "move-only optional field borrow overlaps descendant make_unique through some",
            |end_before| {
                let mut b = Builder::new("mo_some_descendant_mu");
                let s = counted_param(&mut b, "s", object());
                let x = counted_local(&mut b, "x", object());
                b.owner(x, s);
                let mut entry = vec![assign(x, Rvalue::Borrow(field_at(s, 0)))];
                if end_before {
                    entry.push(Statement::End(x));
                }
                b.block(
                    entry,
                    Terminator::TestPresent {
                        place: field_at(s, 0),
                        some: BlockId(1),
                        none: BlockId(2),
                    },
                );
                let write = make_unique(place_with(
                    s,
                    vec![
                        Projection::StructField { index: 0 },
                        Projection::Some,
                        Projection::StructField { index: 0 },
                        const_index(0),
                    ],
                ));
                let mut some_stmts = vec![write];
                if !end_before {
                    some_stmts.extend([show(read(x)), Statement::End(x)]);
                }
                some_stmts.push(Statement::Release(s));
                b.block(some_stmts, ret());
                let mut none_stmts = Vec::new();
                if !end_before {
                    none_stmts.push(Statement::End(x));
                }
                none_stmts.push(Statement::Release(s));
                b.block(none_stmts, ret());
                let mut f = b.finish();
                mark_move_only(&mut f, &[s, x]);
                (
                    f,
                    Violation {
                        block: BlockId(1),
                        local: x,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "move-only const-index borrow overlaps dynamic-index descendant make_unique",
            |end_before| {
                let mut b = Builder::new("mo_wild_descendant_mu");
                let xs = b.param("xs", Type::array(object()));
                let i = b.param("i", Type::I64);
                let x = counted_local(&mut b, "x", object());
                b.owner(x, xs);
                let mut stmts = vec![assign(
                    x,
                    Rvalue::Borrow(place_with(xs, vec![const_index(0)])),
                )];
                let write = make_unique(place_with(
                    xs,
                    vec![
                        local_index(i),
                        Projection::StructField { index: 0 },
                        const_index(0),
                    ],
                ));
                if end_before {
                    stmts.extend([Statement::End(x), write]);
                } else {
                    stmts.extend([write, show(read(x)), Statement::End(x)]);
                }
                stmts.push(Statement::Release(xs));
                b.block(stmts, ret());
                let mut f = b.finish();
                mark_move_only(&mut f, &[xs, x]);
                (
                    f,
                    Violation {
                        block: BlockId(0),
                        local: x,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
        (
            "move-only dynamic-index borrow overlaps const-index descendant make_unique",
            |end_before| {
                let mut b = Builder::new("mo_dyn_borrow_const_descendant_mu");
                let xs = b.param("xs", Type::array(object()));
                let i = b.param("i", Type::I64);
                let x = counted_local(&mut b, "x", object());
                b.owner(x, xs);
                let mut stmts = vec![assign(
                    x,
                    Rvalue::Borrow(place_with(xs, vec![local_index(i)])),
                )];
                let write = make_unique(place_with(
                    xs,
                    vec![
                        const_index(0),
                        Projection::StructField { index: 0 },
                        const_index(0),
                    ],
                ));
                if end_before {
                    stmts.extend([Statement::End(x), write]);
                } else {
                    stmts.extend([write, show(read(x)), Statement::End(x)]);
                }
                stmts.push(Statement::Release(xs));
                b.block(stmts, ret());
                let mut f = b.finish();
                mark_move_only(&mut f, &[xs, x]);
                (
                    f,
                    Violation {
                        block: BlockId(0),
                        local: x,
                        rule: Rule::Borrow,
                    },
                )
            },
        ),
    ];
    let mut failures = Vec::new();
    for (label, build) in rows {
        let (neg, expected) = build(false);
        let got = certify(&neg);
        if got != Err(expected) {
            failures.push(format!("row `{label}`: got {got:?}"));
        }
        let (pos, _) = build(true);
        assert_certify_row(&format!("{label} (positive twin)"), &pos, &Ok(()));
    }
    assert!(
        failures.is_empty(),
        "unexpected results:\n{}",
        failures.join("\n")
    );
}

#[test]
fn certify_should_scale_linearly_on_leaf_borrows_under_ancestor_writes() {
    // Base 16 is 8x the smallest non-trivial chain depth (2, where `m = isqrt(n)` starts at 4).
    assert_near_linear_for_at(
        "n leaf borrows at depth isqrt(n) before ancestor writes at depths 1..=m: ",
        16,
        |n| {
            let m = n.isqrt();
            let mut b = Builder::new("ancestor_chain_leaf_borrows");
            let root = counted_param(&mut b, "root", object());
            let mut chain = Vec::with_capacity(m);
            let mut stmts = Vec::with_capacity(2 * m + 3 * n + m + 1);
            let mut parent = root;
            for i in 0..m {
                let node = counted_local(&mut b, &format!("b{i}"), object());
                b.owner(node, root);
                stmts.push(assign(node, Rvalue::Borrow(field_at(parent, 0))));
                chain.push(node);
                parent = node;
            }
            for i in 0..n {
                let leaf = b.local(&format!("u{i}"), Type::STRING);
                b.owner(leaf, root);
                stmts.push(assign(leaf, Rvalue::Borrow(field_at(parent, 1))));
                stmts.push(show(read(leaf)));
                stmts.push(Statement::End(leaf));
            }
            for &node in chain.iter().rev() {
                stmts.push(Statement::End(node));
            }
            for depth in 1..=m {
                stmts.push(store_int(place_with(
                    root,
                    vec![Projection::StructField { index: 0 }; depth],
                )));
            }
            stmts.push(Statement::Release(root));
            b.block(stmts, ret());
            let f = b.finish();
            READS.set(0);
            assert_eq!(certify(&f), Ok(()));
            READS.get()
        },
    );
}

#[test]
fn certify_should_scale_linearly_on_repeated_reads_under_ancestor_writes() {
    // Base 16 is 8x the smallest non-trivial chain depth (2, where `m = isqrt(n)` starts at 4).
    assert_near_linear_for_at(
        "1 borrow at depth isqrt(n) with n reads before ancestor writes at depths 1..=m: ",
        16,
        |n| {
            let m = n.isqrt();
            let mut b = Builder::new("ancestor_chain_many_reads");
            let root = counted_param(&mut b, "root", object());
            let mut chain = Vec::with_capacity(m);
            let mut stmts = Vec::with_capacity(2 * m + n + 2 + m + 1);
            let mut parent = root;
            for i in 0..m {
                let node = counted_local(&mut b, &format!("b{i}"), object());
                b.owner(node, root);
                stmts.push(assign(node, Rvalue::Borrow(field_at(parent, 0))));
                chain.push(node);
                parent = node;
            }
            let leaf = b.local("u", Type::STRING);
            b.owner(leaf, root);
            stmts.push(assign(leaf, Rvalue::Borrow(field_at(parent, 1))));
            for _ in 0..n {
                stmts.push(show(read(leaf)));
            }
            stmts.push(Statement::End(leaf));
            for &node in chain.iter().rev() {
                stmts.push(Statement::End(node));
            }
            for depth in 1..=m {
                stmts.push(store_int(place_with(
                    root,
                    vec![Projection::StructField { index: 0 }; depth],
                )));
            }
            stmts.push(Statement::Release(root));
            b.block(stmts, ret());
            let f = b.finish();
            READS.set(0);
            assert_eq!(certify(&f), Ok(()));
            READS.get()
        },
    );
}

#[test]
fn certify_should_scale_linearly_on_heavy_branching_ancestor_writes() {
    // Base 16 is 8x the smallest chain depth (2) where `d = isqrt(n)` starts at 4.
    assert_near_linear_for_at(
        "n root.0 stores with d-branching leaves and n total leaf reads: ",
        16,
        |n| {
            let d = n.isqrt();
            let mut b = Builder::new("heavy_branching_ancestor_writes");
            let root = counted_param(&mut b, "root", object());
            let mut chain = Vec::with_capacity(d);
            let mut stmts = Vec::with_capacity(3 * n + 4 * d + 1);
            let mut parent = root;
            for i in 0..d {
                let node = counted_local(&mut b, &format!("b{i}"), object());
                b.owner(node, root);
                stmts.push(assign(node, Rvalue::Borrow(field_at(parent, 0))));
                chain.push(node);
                parent = node;
            }
            for j in 0..d {
                let leaf = b.local(&format!("u{j}"), Type::STRING);
                b.owner(leaf, root);
                stmts.push(assign(leaf, Rvalue::Borrow(field_at(parent, j + 1))));
                let reads = n / d + usize::from(j < n % d);
                for _ in 0..reads {
                    stmts.push(show(read(leaf)));
                }
                stmts.push(Statement::End(leaf));
            }
            for &node in chain.iter().rev() {
                stmts.push(Statement::End(node));
            }
            for _ in 0..n {
                stmts.push(store_int(field_at(root, 0)));
            }
            for depth in 2..=d {
                stmts.push(store_int(place_with(
                    root,
                    vec![Projection::StructField { index: 0 }; depth],
                )));
            }
            for j in 0..d {
                let mut proj = vec![Projection::StructField { index: 0 }; d];
                proj.push(Projection::StructField { index: j + 1 });
                stmts.push(store_int(place_with(root, proj)));
            }
            stmts.push(Statement::Release(root));
            b.block(stmts, ret());
            let f = b.finish();
            READS.set(0);
            assert_eq!(certify(&f), Ok(()));
            READS.get()
        },
    );
}

#[test]
fn certify_should_scale_linearly_on_wild_head_dynamic_index_chains() {
    // Base 16 is 8x the smallest chain depth (2) where `m = isqrt(n)` starts at 4.
    assert_near_linear_for_at(
        "n leaf borrows below m chained const-index borrows with m dynamic-index stores: ",
        16,
        |n| {
            let m = n.isqrt();
            let mut b = Builder::new("wild_head_dynamic_index_chains");
            let root = counted_param(&mut b, "root", Type::array(object()));
            let idx = b.param("i", Type::I64);
            let mut chain = Vec::with_capacity(m);
            let mut stmts = Vec::with_capacity(3 * n + 3 * m + 2);
            let mut parent = root;
            for depth in 0..m {
                let node = counted_local(&mut b, &format!("b{depth}"), Type::array(object()));
                b.owner(node, root);
                stmts.push(assign(
                    node,
                    Rvalue::Borrow(place_with(parent, vec![const_index(0)])),
                ));
                chain.push(node);
                parent = node;
            }
            for j in 0..n {
                let leaf = b.local(&format!("u{j}"), Type::STRING);
                b.owner(leaf, root);
                stmts.push(assign(leaf, Rvalue::Borrow(field_at(parent, 1))));
                stmts.push(show(read(leaf)));
                stmts.push(Statement::End(leaf));
            }
            for &node in chain.iter().rev() {
                stmts.push(Statement::End(node));
            }
            for depth in 0..m {
                let mut proj = vec![const_index(0); depth];
                proj.push(local_index(idx));
                stmts.push(store_int(place_with(root, proj)));
            }
            stmts.push(store_int(place_with(root, vec![const_index(0); m])));
            stmts.push(Statement::Release(root));
            b.block(stmts, ret());
            let f = b.finish();
            READS.set(0);
            assert_eq!(certify(&f), Ok(()));
            READS.get()
        },
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "checks cross-local ordering, same-local ordering, DFS cover, and scope release filtering"
)]
fn certify_should_preserve_violation_order_for_deferred_trie_borrow_kills() {
    // 1. Earlier local's DFS `Rule::Borrow` beats later local's inline `Rule::Return`.
    let cross_local = |end_borrow_early: bool, release_owned: bool| {
        let mut builder = Builder::new("cross_local_dfs_vs_inline");
        let root = counted_param(&mut builder, "root", object());
        let borrow_local = builder.local("x", Type::STRING);
        let owned_local = builder.local("y", Type::STRING);
        builder.owner(borrow_local, root);
        let mut stmts = vec![assign(borrow_local, Rvalue::Borrow(field_at(root, 0)))];
        if end_borrow_early {
            stmts.extend([Statement::End(borrow_local), store_int(field_at(root, 0))]);
        } else {
            stmts.extend([
                store_int(field_at(root, 0)),
                show(read(borrow_local)),
                Statement::End(borrow_local),
            ]);
        }
        stmts.push(fresh(owned_local));
        if release_owned {
            stmts.push(Statement::Release(owned_local));
        }
        stmts.push(Statement::Release(root));
        builder.block(stmts, ret());
        (builder.finish(), borrow_local, owned_local)
    };
    let (func, borrow_local, _) = cross_local(false, false);
    rejects(&func, 0, borrow_local, Rule::Borrow);
    let (func, _, owned_local) = cross_local(true, false);
    rejects(&func, 0, owned_local, Rule::Return);
    let (func, _, _) = cross_local(true, true);
    assert_eq!(certify(&func), Ok(()));

    // 2. Same local's earlier DFS `Rule::Borrow` beats its later inline `Rule::Return`.
    let same_local = |commit_early: bool, release_local: bool| {
        let mut builder = Builder::new("same_local_dfs_vs_inline");
        let root = counted_param(&mut builder, "root", object());
        let borrow_local = builder.local("x", Type::STRING);
        builder.owner(borrow_local, root);
        let mut stmts = vec![assign(borrow_local, Rvalue::Borrow(field_at(root, 0)))];
        if commit_early {
            stmts.extend([commit(borrow_local), store_int(field_at(root, 0))]);
        } else {
            stmts.extend([store_int(field_at(root, 0)), commit(borrow_local)]);
        }
        if release_local {
            stmts.push(Statement::Release(borrow_local));
        }
        stmts.push(Statement::Release(root));
        builder.block(stmts, ret());
        (builder.finish(), borrow_local)
    };
    let (func, borrow_local) = same_local(false, false);
    rejects(&func, 0, borrow_local, Rule::Borrow);
    let (func, borrow_local) = same_local(true, false);
    rejects(&func, 0, borrow_local, Rule::Return);
    let (func, _) = same_local(true, true);
    assert_eq!(certify(&func), Ok(()));

    // 3. Dominated-block DFS `Cover` catches an exact root write in a covered block.
    let dfs_cover = |end_before: bool| {
        let mut builder = Builder::new("dfs_dominated_cover");
        let root = counted_param(&mut builder, "root", object());
        let borrow_local = builder.local("x", Type::STRING);
        builder.owner(borrow_local, root);
        builder.block(
            vec![assign(borrow_local, Rvalue::Borrow(field_at(root, 0)))],
            goto(2),
        );
        let mut bb1 = Vec::new();
        if !end_before {
            bb1.push(Statement::End(borrow_local));
        }
        bb1.push(Statement::Release(root));
        builder.block(bb1, ret());
        let mut bb2 = Vec::new();
        if end_before {
            bb2.push(Statement::End(borrow_local));
        }
        bb2.push(store_int(field_at(root, 0)));
        builder.block(bb2, goto(1));
        (builder.finish(), borrow_local)
    };
    let (func, borrow_local) = dfs_cover(false);
    rejects(&func, 2, borrow_local, Rule::Borrow);
    assert_eq!(certify(&dfs_cover(true).0), Ok(()));

    // 4. `scope_release_states` omits a named local that fails deferred DFS borrow checks.
    let scope_filter = |end_before: bool| {
        let mut builder = Builder::new("scope_release_dfs_filter");
        let cond = builder.param("c", Type::BOOL);
        let root = counted_param(&mut builder, "root", object());
        let borrow_local = builder.local("x", Type::STRING);
        builder.owner(borrow_local, root);
        builder.block(vec![], branch(cond, 1, 2));
        let mut bb1 = vec![assign(borrow_local, Rvalue::Borrow(field_at(root, 0)))];
        if end_before {
            bb1.extend([commit(borrow_local), store_int(field_at(root, 0))]);
        } else {
            bb1.extend([store_int(field_at(root, 0)), commit(borrow_local)]);
        }
        builder.block(bb1, goto(3));
        builder.block(vec![], goto(3));
        builder.block(
            vec![
                Statement::ScopeRelease(borrow_local),
                Statement::Release(root),
            ],
            ret(),
        );
        (builder.finish(), borrow_local)
    };
    let (bad, borrow_local) = scope_filter(false);
    let named: Vec<bool> = (0..bad.locals.len()).map(|i| i == borrow_local.0).collect();
    assert_eq!(
        scope_release_states(&bad, &named).get(&(BlockId(3), 0)),
        None
    );
    let (good, borrow_local) = scope_filter(true);
    assert_eq!(certify(&good), Ok(()));
    let named: Vec<bool> = (0..good.locals.len())
        .map(|i| i == borrow_local.0)
        .collect();
    assert_eq!(
        scope_release_states(&good, &named).get(&(BlockId(3), 0)),
        Some(&(OWNED | EMPTY))
    );
}

#[test]
fn certify_should_check_deep_trie_dfs_without_overflowing_small_stack() {
    // Depth 128 is 8x a shallow 16-level nesting and exercises the iterative DFS on 64 KiB.
    const DEPTH: usize = 128;
    let build_deep = |end_before: bool| {
        let mut b = Builder::new("deep_trie_dfs");
        let root = counted_param(&mut b, "root", object());
        let mut stmts = Vec::with_capacity(2 * DEPTH + 5);
        let mut chain = Vec::with_capacity(DEPTH);
        let mut parent = root;
        for i in 0..DEPTH {
            let node = counted_local(&mut b, &format!("b{i}"), object());
            b.owner(node, root);
            stmts.push(assign(node, Rvalue::Borrow(field_at(parent, 0))));
            chain.push(node);
            parent = node;
        }
        let leaf = b.local("u", Type::STRING);
        b.owner(leaf, root);
        stmts.push(assign(leaf, Rvalue::Borrow(field_at(parent, 1))));
        let ancestor_store = store_int(field_at(root, 0));
        let leaf_store = store_int(place_with(
            root,
            vec![Projection::StructField { index: 0 }; DEPTH],
        ));
        if end_before {
            stmts.push(Statement::End(leaf));
            for &node in chain.iter().rev() {
                stmts.push(Statement::End(node));
            }
            stmts.extend([ancestor_store, leaf_store]);
        } else {
            for &node in chain.iter().rev() {
                stmts.push(Statement::End(node));
            }
            stmts.extend([
                ancestor_store,
                leaf_store,
                show(read(leaf)),
                Statement::End(leaf),
            ]);
        }
        stmts.push(Statement::Release(root));
        b.block(stmts, ret());
        (b.finish(), leaf)
    };
    let (neg, leaf) = build_deep(false);
    let (pos, _) = build_deep(true);
    let handle = std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(move || {
            rejects(&neg, 0, leaf, Rule::Borrow);
            assert_eq!(certify(&pos), Ok(()));
        })
        .expect("spawning a 64 KiB test thread should succeed");
    handle
        .join()
        .expect("iterative trie DFS should finish within a 64 KiB stack");
}

#[test]
fn certify_should_reject_dynamic_index_borrow_below_leaf_field_write() {
    // Write only `root.0` so its trie node has zero children while `root.0[i]` lands in `off_any`.
    let build = |end_before: bool| {
        let mut b = Builder::new("off_any_leaf_field_write");
        let root = counted_param(&mut b, "root", object());
        let i = b.param("i", Type::I64);
        let x = b.local("x", Type::STRING);
        b.owner(x, root);
        let mut stmts = vec![assign(
            x,
            Rvalue::Borrow(place_with(
                root,
                vec![Projection::StructField { index: 0 }, local_index(i)],
            )),
        )];
        let write = store_int(field_at(root, 0));
        if end_before {
            stmts.extend([Statement::End(x), write]);
        } else {
            stmts.extend([write, show(read(x)), Statement::End(x)]);
        }
        stmts.push(Statement::Release(root));
        b.block(stmts, ret());
        (b.finish(), x)
    };
    let (neg, x) = build(false);
    rejects(&neg, 0, x, Rule::Borrow);
    assert_eq!(certify(&build(true).0), Ok(()));
}

#[test]
fn certify_should_report_earliest_block_across_write_and_make_unique_tries() {
    let nested_field = |root| {
        place_with(
            root,
            vec![
                Projection::StructField { index: 0 },
                Projection::StructField { index: 0 },
            ],
        )
    };
    let field_elem = |root| {
        place_with(
            root,
            vec![Projection::StructField { index: 0 }, const_index(0)],
        )
    };

    // Case A: pre-event `Interval` in `bb0` hits `make_unique`, before `Store` in `bb1`.
    let pre_event = |end_before: bool| {
        let mut b = Builder::new("trie_order_pre_event");
        let root = counted_param(&mut b, "root", object());
        let x = b.local("x", Type::STRING);
        b.owner(x, root);
        let mut bb0 = vec![assign(x, Rvalue::Borrow(nested_field(root)))];
        if end_before {
            bb0.extend([Statement::End(x), make_unique(field_elem(root))]);
        } else {
            bb0.extend([make_unique(field_elem(root)), Statement::End(x)]);
        }
        b.block(bb0, goto(1));
        let mut bb1 = vec![assign(x, Rvalue::Borrow(nested_field(root)))];
        if end_before {
            bb1.extend([Statement::End(x), store_int(field_at(root, 0))]);
        } else {
            bb1.extend([store_int(field_at(root, 0)), Statement::End(x)]);
        }
        bb1.push(Statement::Release(root));
        b.block(bb1, ret());
        (b.finish(), x)
    };
    let (neg, x) = pre_event(false);
    rejects(&neg, 0, x, Rule::Borrow);
    assert_eq!(certify(&pre_event(true).0), Ok(()));

    // Cases B and D: post-event `Interval` in `bb0` before `bb1`, in both trie orders.
    let two_block = |name, unique_first: bool, end_before: bool| {
        let mut b = Builder::new(name);
        let root = counted_param(&mut b, "root", object());
        let x = b.local("x", Type::STRING);
        b.owner(x, root);
        let (first_kill, second_kill) = if unique_first {
            (make_unique(field_elem(root)), store_int(field_at(root, 0)))
        } else {
            (store_int(field_at(root, 0)), make_unique(field_elem(root)))
        };
        let mut bb0 = vec![assign(x, Rvalue::Borrow(nested_field(root)))];
        if end_before {
            bb0.extend([Statement::End(x), first_kill]);
        } else {
            bb0.push(first_kill);
        }
        b.block(bb0, goto(1));
        let mut bb1 = vec![second_kill];
        if !end_before {
            bb1.push(Statement::End(x));
        }
        bb1.push(Statement::Release(root));
        b.block(bb1, ret());
        (b.finish(), x)
    };
    for (name, unique_first) in [
        ("trie_order_post_event", true),
        ("trie_order_write_before_unique", false),
    ] {
        let (neg, x) = two_block(name, unique_first, false);
        rejects(&neg, 0, x, Rule::Borrow);
        assert_eq!(certify(&two_block(name, unique_first, true).0), Ok(()));
    }

    // Case C: `Cover` over `bb1` hits `make_unique`, before `Store` in `bb2`.
    let cover_order = |end_before: bool| {
        let mut b = Builder::new("trie_order_cover");
        let cond = b.param("c", Type::BOOL);
        let root = counted_param(&mut b, "root", object());
        let x = b.local("x", Type::STRING);
        b.owner(x, root);
        let mut bb0 = vec![assign(x, Rvalue::Borrow(nested_field(root)))];
        if end_before {
            bb0.push(Statement::End(x));
        }
        b.block(bb0, branch(cond, 1, 2));
        b.block(vec![make_unique(field_elem(root))], goto(2));
        let mut bb2 = vec![store_int(field_at(root, 0))];
        if !end_before {
            bb2.push(Statement::End(x));
        }
        bb2.push(Statement::Release(root));
        b.block(bb2, ret());
        (b.finish(), x)
    };
    let (neg, x) = cover_order(false);
    rejects(&neg, 1, x, Rule::Borrow);
    assert_eq!(certify(&cover_order(true).0), Ok(()));
}

#[test]
fn set_out_should_accept_own_mut_param_move_and_read() {
    let mut b = Builder::new("f_move");
    let p = b.param("p", Type::STRING);
    b.block(
        vec![Statement::Assign {
            dest: None,
            value: Rvalue::SetOut {
                index: 0,
                value: Operand::Move(p),
            },
        }],
        ret(),
    );
    let mut f_move = b.finish();
    f_move.muts[0] = true;
    assert_eq!(certify(&f_move), Ok(()));

    let mut b = Builder::new("f_read");
    let n = b.param("n", Type::I64);
    b.block(
        vec![Statement::Assign {
            dest: None,
            value: Rvalue::SetOut {
                index: 0,
                value: read(n),
            },
        }],
        ret(),
    );
    let mut f_read = b.finish();
    f_read.muts[0] = true;
    assert_eq!(certify(&f_read), Ok(()));
}

#[test]
fn set_out_should_reject_invalid_forms() {
    let set_out = |dest, index, value| Statement::Assign {
        dest,
        value: Rvalue::SetOut { index, value },
    };
    let mut_fn =
        |name, ty, mutable, build_stmts: &dyn Fn(&mut Builder, LocalId) -> Vec<Statement>| {
            let mut b = Builder::new(name);
            let p = b.param("p", ty);
            let stmts = build_stmts(&mut b, p);
            b.block(stmts, ret());
            let mut f = b.finish();
            f.muts[0] = mutable;
            (f, p)
        };

    // Positive twin: `set_out 0 move p` with `muts[0] == true`.
    let (valid, _) = mut_fn("valid_move", Type::STRING, true, &|_, p| {
        vec![set_out(None, 0, Operand::Move(p))]
    });
    assert_eq!(certify(&valid), Ok(()));

    // Different local (`#1078` shape): `set_out 0 move tmp`.
    let mut b = Builder::new("other_local");
    let p = b.param("p", Type::STRING);
    let tmp = b.local("tmp", Type::STRING);
    b.block(
        vec![
            assign(tmp, Rvalue::Copy(whole(p))),
            set_out(None, 0, Operand::Move(tmp)),
            Statement::Release(p),
        ],
        ret(),
    );
    let mut f = b.finish();
    f.muts[0] = true;
    rejects(&f, 0, tmp, Rule::SetOut);

    // Different local on `Operand::Read`: `set_out 0 read other`.
    let mut b = Builder::new("read_of_other_local");
    let _p = b.param("p", Type::I64);
    let other = b.local("other", Type::I64);
    b.block(vec![set_out(None, 0, read(other))], ret());
    let mut f = b.finish();
    f.muts[0] = true;
    rejects(&f, 0, other, Rule::SetOut);

    // Projected read, non-`mut` parameter, out-of-bounds index, destination, `Use`, and `Const`.
    let (f, p) = mut_fn("projected_read", Type::I64, true, &|_, p| {
        vec![set_out(None, 0, Operand::Read(field_at(p, 0)))]
    });
    rejects(&f, 0, p, Rule::SetOut);

    let (f, p) = mut_fn("non_mut_param", Type::STRING, false, &|_, p| {
        vec![set_out(None, 0, Operand::Move(p))]
    });
    rejects(&f, 0, p, Rule::SetOut);

    let (f, p) = mut_fn("oob_index_move", Type::STRING, true, &|_, p| {
        vec![set_out(None, 5, Operand::Move(p))]
    });
    rejects(&f, 0, p, Rule::SetOut);

    let (f, p) = mut_fn("oob_index_at_len_const", Type::I64, true, &|_, _| {
        vec![set_out(None, 1, Operand::Const(Const::Int(1, Type::I64)))]
    });
    rejects(&f, 0, p, Rule::SetOut);

    let (f, p) = mut_fn("oob_index_const", Type::I64, true, &|_, _| {
        vec![set_out(None, 5, Operand::Const(Const::Int(1, Type::I64)))]
    });
    rejects(&f, 0, p, Rule::SetOut);

    let (f, p) = mut_fn("with_dest", Type::STRING, true, &|b, p| {
        let tmp = b.local("tmp", Type::I64);
        vec![set_out(Some(tmp), 0, Operand::Move(p))]
    });
    rejects(&f, 0, p, Rule::SetOut);

    let (f, p) = mut_fn("use_operand", Type::STRING, true, &|_, p| {
        vec![set_out(None, 0, Operand::Use(p))]
    });
    rejects(&f, 0, p, Rule::SetOut);

    let (f, p) = mut_fn("const_operand", Type::I64, true, &|_, _| {
        vec![set_out(None, 0, Operand::Const(Const::Int(1, Type::I64)))]
    });
    rejects(&f, 0, p, Rule::SetOut);

    // Non-zero in-bounds index (`0 < index < locals.len()`): fallback reports `LocalId(1)`.
    let mut b = Builder::new("const_operand_second_param");
    let _p0 = b.param("p0", Type::I64);
    let p1 = b.param("p1", Type::I64);
    b.block(
        vec![set_out(None, 1, Operand::Const(Const::Int(1, Type::I64)))],
        ret(),
    );
    let mut f = b.finish();
    f.muts[1] = true;
    rejects(&f, 0, p1, Rule::SetOut);

    // `SetOut` clears `call`, so `s = out 0` after `set_out` still fails `Rule::Out`.
    let (f, s) = mut_fn("out_after_set_out", Type::STRING, true, &|_, s| {
        vec![
            call(vec![Operand::Move(s)], vec![false]),
            set_out(None, 0, Operand::Move(s)),
            out(s, 0),
        ]
    });
    rejects(&f, 0, s, Rule::Out);

    let (f, _) = mut_fn("out_before_set_out", Type::STRING, true, &|_, s| {
        vec![
            call(vec![Operand::Move(s)], vec![false]),
            out(s, 0),
            set_out(None, 0, Operand::Move(s)),
        ]
    });
    assert_eq!(certify(&f), Ok(()));
}
