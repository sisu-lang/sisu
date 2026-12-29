//! Unit tests for `mir::drops` on synthetic MIR functions.

use super::*;
use crate::mir::drops::{DROPS_STEPS, place};

fn release_locals(block: &Block) -> Vec<LocalId> {
    block
        .stmts
        .iter()
        .filter_map(|stmt| match stmt {
            Statement::Release(local) => Some(*local),
            Statement::Assign { .. }
            | Statement::Take { .. }
            | Statement::MoveOut { .. }
            | Statement::Store { .. }
            | Statement::Push { .. }
            | Statement::ScopeRelease(_)
            | Statement::MakeUnique { .. }
            | Statement::Check(_)
            | Statement::End(_)
            | Statement::TakeApart { .. }
            | Statement::Pop { .. }
            | Statement::Free(_)
            | Statement::RecordAssert
            | Statement::Cover(_) => None,
        })
        .collect()
}

fn free_locals(block: &Block) -> Vec<LocalId> {
    block
        .stmts
        .iter()
        .filter_map(|stmt| match stmt {
            Statement::Free(local) => Some(*local),
            Statement::Assign { .. }
            | Statement::Take { .. }
            | Statement::MoveOut { .. }
            | Statement::Store { .. }
            | Statement::Push { .. }
            | Statement::ScopeRelease(_)
            | Statement::MakeUnique { .. }
            | Statement::Check(_)
            | Statement::End(_)
            | Statement::TakeApart { .. }
            | Statement::Pop { .. }
            | Statement::Release(_)
            | Statement::RecordAssert
            | Statement::Cover(_) => None,
        })
        .collect()
}

fn consume(local: LocalId) -> Statement {
    Statement::Assign {
        dest: None,
        value: Rvalue::Use(Operand::Move(local)),
    }
}

fn len_read(dest: LocalId, local: LocalId) -> Statement {
    assign(dest, Rvalue::Len(read(local)))
}

fn borrow(dest: LocalId, local: LocalId) -> Statement {
    assign(dest, Rvalue::Borrow(whole(local)))
}

fn panic_term(msg: LocalId) -> Terminator {
    Terminator::Panic {
        message: Operand::Move(msg),
        span: Span::new(0, 0),
    }
}

fn count_drops_steps(function: &mut Function) -> usize {
    DROPS_STEPS.set(0);
    place(function);
    DROPS_STEPS.get()
}

#[test]
fn place_should_drop_unused_owned_def_and_dead_param() {
    // GIVEN an owned counted parameter `dead_param` that is never read,
    // an unused counted local `dead_local`, and an unused reuse token `dead_tok`.
    let mut b = Builder::new("f");
    let dead_param = b.param("dead_param", Type::STRING);
    let dead_local = b.local("dead_local", Type::array(Type::I64));
    let dead_tok = b.token("dead_tok", Type::STRING);
    let after = b.local("after", Type::I64);
    b.block(
        vec![
            fresh(dead_local),
            fresh(dead_tok),
            assign(after, Rvalue::Use(Operand::Const(Const::Int(1, Type::I64)))),
        ],
        ret(),
    );
    let mut function = b.finish();

    // WHEN `drops::place` runs on the function.
    place(&mut function);

    // THEN `dead_param` drops at entry of `bb0`, and `dead_local` and `dead_tok`
    // drop immediately after their definitions, before `after`.
    let stmts = &function.blocks[0].stmts;
    assert!(matches!(stmts[0], Statement::Release(l) if l == dead_param));
    assert!(matches!(stmts[2], Statement::Release(l) if l == dead_local));
    assert!(matches!(stmts[4], Statement::Free(l) if l == dead_tok));
    assert!(matches!(
        stmts[5],
        Statement::Assign {
            dest: Some(d),
            ..
        } if d == after
    ));
    assert_eq!(crate::mir::certify::certify(&function), Ok(()));
}

#[test]
fn place_should_drop_on_asymmetric_branch_and_split_critical_edge() {
    // GIVEN a copyable local `first` consumed on `then` and dead on `else`.
    // AND a copyable local `second` live in `bb3` and dead on critical edge `bb2 -> bb4`.
    let mut builder = Builder::new("f");
    let cond = builder.param("cond", Type::BOOL);
    let first = builder.local("x", Type::STRING);
    let second = builder.local("y", Type::STRING);
    builder.block(vec![fresh(first)], branch(cond, 1, 2));
    builder.block(vec![consume(first)], goto(4));
    builder.block(vec![fresh(second)], branch(cond, 3, 4));
    builder.block(vec![consume(second)], goto(4));
    builder.block(Vec::new(), ret());
    let mut function = builder.finish();

    // WHEN `drops::place` runs on the function.
    place(&mut function);

    // THEN `first` drops at the start of single-predecessor `bb2`.
    // AND `second` drops on a split block targeting `bb4` only from `bb2`'s false edge.
    assert_eq!(release_locals(&function.blocks[2]), vec![first]);
    assert_eq!(release_locals(&function.blocks[1]), []);
    assert_eq!(release_locals(&function.blocks[3]), []);
    assert_eq!(release_locals(&function.blocks[4]), []);
    let Terminator::Branch {
        then: bb2_then,
        else_: bb2_else,
        ..
    } = function.blocks[2].term
    else {
        panic!("bb2 should remain a branch terminator");
    };
    assert_eq!(bb2_then, BlockId(3));
    assert_eq!(bb2_else, BlockId(5));
    assert_eq!(release_locals(&function.blocks[5]), vec![second]);
    assert!(matches!(
        function.blocks[5].term,
        Terminator::Goto(BlockId(4))
    ));

    // GIVEN a back-edge targeting `bb0` where `loop_val` dies on the edge.
    let mut loop_builder = Builder::new("loop_entry");
    let loop_cond = loop_builder.param("c", Type::BOOL);
    let loop_val = loop_builder.local("z", Type::STRING);
    loop_builder.block(vec![fresh(loop_val)], branch(loop_cond, 0, 1));
    loop_builder.block(vec![consume(loop_val)], ret());
    let mut loop_fn = loop_builder.finish();

    // WHEN `drops::place` runs on the function with a back-edge to `bb0`.
    place(&mut loop_fn);

    // THEN `bb0` is not prepended with `Release(loop_val)`; a split block holds it instead.
    assert_eq!(release_locals(&loop_fn.blocks[0]), []);
    let Terminator::Branch {
        then: back_edge, ..
    } = loop_fn.blocks[0].term
    else {
        panic!("bb0 should remain a branch terminator");
    };
    assert_eq!(back_edge, BlockId(2));
    assert_eq!(release_locals(&loop_fn.blocks[2]), vec![loop_val]);
    assert!(matches!(
        loop_fn.blocks[2].term,
        Terminator::Goto(BlockId(0))
    ));
    assert_eq!(crate::mir::certify::certify(&function), Ok(()));
    assert_eq!(crate::mir::certify::certify(&loop_fn), Ok(()));
}

#[test]
fn place_should_drop_after_last_non_consuming_read_and_move_out() {
    // GIVEN a copyable local `arr` whose last use is a non-consuming `Len`.
    // AND a copyable local `moved` defined by `MoveOut` and used only on one branch.
    let mut builder = Builder::new("f");
    let cond = builder.param("cond", Type::BOOL);
    let src = builder.param("src", Type::STRING);
    let arr = builder.local("a", Type::array(Type::I64));
    let len = builder.local("n", Type::I64);
    let moved = builder.local("m", Type::STRING);
    builder.block(
        vec![
            fresh(arr),
            len_read(len, arr),
            Statement::MoveOut {
                dest: moved,
                place: Place {
                    local: src,
                    projections: vec![Projection::Payload {
                        variant: 0,
                        field: 0,
                    }],
                    borrow: false,
                    guard: false,
                },
            },
        ],
        branch(cond, 1, 2),
    );
    builder.block(vec![consume(moved)], ret());
    builder.block(Vec::new(), ret());
    let mut function = builder.finish();

    // WHEN `drops::place` runs on the function.
    place(&mut function);

    // THEN `arr` drops right after `len_read`, and `moved` drops on the dead `else` branch `bb2`.
    let stmts = &function.blocks[0].stmts;
    assert!(matches!(stmts[2], Statement::Release(local) if local == arr));
    assert_eq!(release_locals(&function.blocks[2]), vec![moved]);
    assert_eq!(release_locals(&function.blocks[1]), []);
    assert_eq!(crate::mir::certify::certify(&function), Ok(()));
}

#[test]
fn place_should_skip_borrowed_region_and_open_borrow_guards() {
    // GIVEN a local `x` borrowed by `b` in `bb0`, copied in `bb2`, and ended in `bb1`.
    // AND a local `s` with an open borrow entering an endless loop in `bb4`.
    let mut b = Builder::new("f");
    let cond = b.param("cond", Type::BOOL);
    let x = b.local("x", Type::STRING);
    let bind = b.local("bind", Type::STRING);
    let s = b.local("s", Type::STRING);
    let s_bind = b.local("s_bind", Type::STRING);
    let n = b.local("n", Type::I64);
    b.owner(bind, x);
    b.owner(s_bind, s);
    b.block(
        vec![
            fresh(x),
            borrow(bind, x),
            len_read(n, bind),
            fresh(s),
            borrow(s_bind, s),
        ],
        branch(cond, 1, 2),
    );
    b.block(vec![Statement::End(bind), Statement::End(s_bind)], ret());
    b.block(
        vec![
            assign(bind, Rvalue::Copy(whole(bind))),
            Statement::Release(x),
            len_read(n, bind),
        ],
        branch(cond, 3, 4),
    );
    b.block(vec![Statement::End(s_bind)], ret());
    b.block(Vec::new(), goto(4));
    let mut function = b.finish();

    // WHEN `drops::place` runs on the function.
    place(&mut function);

    // THEN `bind` skips dropping during its borrowed read in `bb0` and drops in `bb2`.
    // AND `x` stays alive while `bind` is open.
    // AND `s` skips dropping on entry to endless loop `bb4` while `s_bind` stays open.
    assert_eq!(release_locals(&function.blocks[0]), []);
    assert_eq!(release_locals(&function.blocks[1]), vec![x, s]);
    assert!(release_locals(&function.blocks[2]).contains(&bind));
    assert!(!release_locals(&function.blocks[2]).contains(&s));
    assert_eq!(release_locals(&function.blocks[3]), vec![s]);
    assert_eq!(release_locals(&function.blocks[4]), []);
    assert_eq!(crate::mir::certify::certify(&function), Ok(()));
}

#[test]
fn place_should_skip_if_present_none_edge_and_scope_release_locals() {
    // GIVEN an optional local `opt` tested by `IfPresent` with `some == none`,
    // a `ScopeRelease`-guarded local `guarded`, and a move-only non-token local `only`.
    let mut b = Builder::new("f");
    let opt = b.local("opt", Type::optional(Type::STRING));
    let guarded = b.local("guarded", Type::STRING);
    let only = b.local("only", Type::STRING);
    let tok = b.token("tok", Type::STRING);
    b.block(
        vec![fresh(opt), fresh(guarded), fresh(only), fresh(tok)],
        Terminator::IfPresent {
            optional: opt,
            some: BlockId(1),
            none: BlockId(1),
        },
    );
    b.block(vec![Statement::ScopeRelease(guarded)], ret());
    let mut function = b.finish();
    function.locals[only.0].move_only = true;
    function.locals[tok.0].move_only = true;

    // WHEN `drops::place` runs on the function.
    place(&mut function);

    // THEN `opt` drops only on a split `some` edge, never on `none`.
    // AND `guarded` and `only` get no `Release`. Move-only token `tok` gets `Free`.
    assert_eq!(free_locals(&function.blocks[0]), vec![tok]);
    assert_eq!(release_locals(&function.blocks[0]), []);
    assert_eq!(release_locals(&function.blocks[1]), []);
    let Terminator::IfPresent { some, none, .. } = function.blocks[0].term else {
        panic!("bb0 should remain an IfPresent terminator");
    };
    assert_eq!(none, BlockId(1));
    assert_eq!(some, BlockId(2));
    assert_eq!(release_locals(&function.blocks[2]), vec![opt]);
    assert!(matches!(
        function.blocks[2].term,
        Terminator::Goto(BlockId(1))
    ));
}

fn build_owned_exits(n: usize) -> Function {
    let mut b = Builder::new("owned_exits");
    let cond = b.param("cond", Type::BOOL);
    let len = b.local("len", Type::I64);
    let locals: Vec<LocalId> = (0..n)
        .map(|i| b.local(&format!("x{i}"), Type::array(Type::I64)))
        .collect();
    for (i, &local) in locals.iter().enumerate() {
        let check = i * 2;
        let ret_block = check + 1;
        let next = if i + 1 < n { (i + 1) * 2 } else { 2 * n };
        b.block(
            vec![fresh(local), len_read(len, local)],
            branch(cond, ret_block, next),
        );
        b.block(vec![], Terminator::Return(Some(read(len))));
    }
    b.block(vec![], ret());
    b.finish()
}

fn build_panics_shape(n: usize) -> Function {
    let mut b = Builder::new("panics");
    let cond = b.param("cond", Type::BOOL);
    let msg = b.local("msg", Type::STRING);
    let locals: Vec<LocalId> = (0..n)
        .map(|i| b.local(&format!("p{i}"), Type::STRING))
        .collect();
    for (i, &local) in locals.iter().enumerate() {
        let check = i * 4;
        let abort_pre = check + 1;
        let panic_block = check + 2;
        let use_block = check + 3;
        let next = if i + 1 < n { (i + 1) * 4 } else { 4 * n };
        b.block(vec![fresh(local)], branch(cond, abort_pre, use_block));
        b.block(vec![], goto(panic_block));
        b.block(vec![fresh(msg)], panic_term(msg));
        b.block(vec![consume(local)], goto(next));
    }
    b.block(vec![], ret());
    b.finish()
}

fn build_matches_shape(n: usize) -> Function {
    let mut b = Builder::new("matches");
    let cond = b.param("cond", Type::BOOL);
    let out = b.local("out", Type::I64);
    let scruts: Vec<LocalId> = (0..n)
        .map(|i| b.local(&format!("s{i}"), Type::STRING))
        .collect();
    let binds: Vec<LocalId> = (0..n)
        .map(|i| b.local(&format!("b{i}"), Type::STRING))
        .collect();
    for i in 0..n {
        b.owner(binds[i], scruts[i]);
    }
    for i in 0..n {
        let head = i * 4;
        let fail = head + 1;
        let pass = head + 2;
        let unreach = head + 3;
        let next = if i + 1 < n { (i + 1) * 4 } else { 4 * n };
        b.block(
            vec![
                fresh(scruts[i]),
                borrow(binds[i], scruts[i]),
                len_read(out, binds[i]),
            ],
            branch(cond, pass, fail),
        );
        b.block(vec![Statement::End(binds[i])], goto(next));
        b.block(
            vec![
                assign(binds[i], Rvalue::Copy(whole(binds[i]))),
                Statement::Release(scruts[i]),
                len_read(out, binds[i]),
            ],
            branch(cond, next, unreach),
        );
        b.block(vec![], Terminator::Unreachable);
    }
    b.block(vec![], ret());
    b.finish()
}

fn build_single_edge_many_locals(local_count: usize) -> (Function, Vec<LocalId>) {
    let mut builder = Builder::new("single_edge_many_locals");
    let cond = builder.param("cond", Type::BOOL);
    let locals: Vec<LocalId> = (0..local_count)
        .map(|i| builder.local(&format!("v{i}"), Type::STRING))
        .collect();
    let entry: Vec<Statement> = locals.iter().map(|&local| fresh(local)).collect();
    let uses: Vec<Statement> = locals.iter().map(|&local| consume(local)).collect();
    builder.block(entry, branch(cond, 1, 2));
    builder.block(uses, ret());
    builder.block(Vec::new(), ret());
    let expected: Vec<LocalId> = locals.into_iter().rev().collect();
    (builder.finish(), expected)
}

fn build_wide_branch_shape(arm_count: usize) -> (Function, Vec<LocalId>) {
    let mut builder = Builder::new("wide_branch");
    let tag = builder.param("tag", Type::I64);
    // Fixed number of locals created in non-sorted order to stress descending edge ordering.
    let first = builder.local("a", Type::STRING);
    let second = builder.local("c", Type::STRING);
    let third = builder.local("d", Type::STRING);
    let arms: Vec<(Const, BlockId)> = (0..arm_count)
        .map(|i| {
            let i64_val = i64::try_from(i).expect("arm index should fit in i64");
            (Const::Int(i64_val, Type::I64), BlockId(i + 1))
        })
        .collect();
    builder.block(
        vec![fresh(first), fresh(second), fresh(third)],
        Terminator::SwitchValue {
            operand: read(tag),
            arms,
            otherwise: Some(BlockId(arm_count + 1)),
        },
    );
    for _ in 0..arm_count {
        builder.block(vec![], ret());
    }
    builder.block(vec![consume(first), consume(second), consume(third)], ret());
    (builder.finish(), vec![third, second, first])
}

#[test]
fn place_should_run_linearly_on_owned_exits_panics_matches_and_wide_branches() {
    // GIVEN four synthetic MIR shapes at power-of-two sizes:
    // owned exits, sequential panics, exhaustive matches with open borrows, and wide branches.
    // WHEN `drops::place` runs on each shape.
    // THEN `DROPS_STEPS` passes `assert_near_linear_at` on every shape.
    // AND panic blocks get no edge drops. Wide-branch edges drop in descending `LocalId` order.
    assert_near_linear_for_at("owned_exits: ", 16, |n| {
        let mut f = build_owned_exits(n);
        let steps = count_drops_steps(&mut f);
        assert_eq!(crate::mir::certify::certify(&f), Ok(()));
        steps
    });
    assert_near_linear_for_at("panics: ", 16, |n| {
        let mut f = build_panics_shape(n);
        let steps = count_drops_steps(&mut f);
        for i in 0..n {
            assert_eq!(
                release_locals(&f.blocks[i * 4 + 1]),
                [],
                "abort predecessor bb{} should receive no edge drop",
                i * 4 + 1
            );
            assert_eq!(
                release_locals(&f.blocks[i * 4 + 2]),
                [],
                "panic block bb{} should receive no edge drop",
                i * 4 + 2
            );
        }
        assert_eq!(crate::mir::certify::certify(&f), Ok(()));
        steps
    });
    assert_near_linear_for_at("matches: ", 16, |n| {
        let mut f = build_matches_shape(n);
        let steps = count_drops_steps(&mut f);
        for i in 0..n {
            assert_eq!(
                release_locals(&f.blocks[i * 4 + 3]),
                [],
                "unreachable block bb{} should receive no edge drop",
                i * 4 + 3
            );
        }
        assert_eq!(crate::mir::certify::certify(&f), Ok(()));
        steps
    });
    assert_near_linear_for_at("wide_branch: ", 16, |n| {
        let (mut f, expected_order) = build_wide_branch_shape(n);
        let steps = count_drops_steps(&mut f);
        for block in &f.blocks[1..=n] {
            assert_eq!(release_locals(block), expected_order);
        }
        assert_eq!(crate::mir::certify::certify(&f), Ok(()));
        steps
    });
    assert_near_linear_for_at("single_edge_many_locals: ", 16, |n| {
        let (mut f, expected_order) = build_single_edge_many_locals(n);
        let steps = count_drops_steps(&mut f);
        assert_eq!(release_locals(&f.blocks[2]), expected_order);
        assert_eq!(crate::mir::certify::certify(&f), Ok(()));
        steps
    });
}

#[test]
fn place_should_propagate_ownedness_through_read_only_blocks() {
    // GIVEN a local `bind` with a `BorrowDef` in `bb0` and an `OwnedDef` in `bb1`.
    // AND read-only block `bb2` branches to consume (`bb3`) or dead return (`bb4`).
    let mut builder = Builder::new("owned_readonly_branch");
    let cond = builder.param("cond", Type::BOOL);
    let src = builder.local("src", Type::STRING);
    let bind = builder.local("bind", Type::STRING);
    let len = builder.local("len", Type::I64);
    builder.block(vec![fresh(src), borrow(bind, src)], goto(1));
    builder.block(
        vec![
            assign(bind, Rvalue::Copy(whole(bind))),
            Statement::Release(src),
        ],
        goto(2),
    );
    builder.block(vec![len_read(len, bind)], branch(cond, 3, 4));
    builder.block(vec![consume(bind)], ret());
    builder.block(Vec::new(), ret());
    let mut branch_fn = builder.finish();

    // WHEN `drops::place` runs on the function.
    place(&mut branch_fn);

    // THEN `bind` releases on the dead branch `bb4` and `certify` passes.
    assert_eq!(release_locals(&branch_fn.blocks[4]), vec![bind]);
    assert_eq!(crate::mir::certify::certify(&branch_fn), Ok(()));

    // GIVEN a second read-only block `bb3` that reads `bind` before returning.
    let mut chain_builder = Builder::new("owned_readonly_chain");
    let chain_src = chain_builder.local("src", Type::STRING);
    let chain_bind = chain_builder.local("bind", Type::STRING);
    let chain_len = chain_builder.local("len", Type::I64);
    chain_builder.block(
        vec![fresh(chain_src), borrow(chain_bind, chain_src)],
        goto(1),
    );
    chain_builder.block(
        vec![
            assign(chain_bind, Rvalue::Copy(whole(chain_bind))),
            Statement::Release(chain_src),
        ],
        goto(2),
    );
    chain_builder.block(vec![len_read(chain_len, chain_bind)], goto(3));
    chain_builder.block(vec![len_read(chain_len, chain_bind)], ret());
    let mut chain_fn = chain_builder.finish();

    // WHEN `drops::place` runs on the chain.
    place(&mut chain_fn);

    // THEN `chain_bind` releases after the last read in `bb3` and `certify` passes.
    assert_eq!(release_locals(&chain_fn.blocks[3]), vec![chain_bind]);
    assert_eq!(crate::mir::certify::certify(&chain_fn), Ok(()));

    // GIVEN a block that reads `bind` and then consumes `bind`.
    let mut consume_builder = Builder::new("owned_read_then_consume");
    let cons_src = consume_builder.local("src", Type::STRING);
    let cons_bind = consume_builder.local("bind", Type::STRING);
    let cons_len = consume_builder.local("len", Type::I64);
    consume_builder.block(vec![fresh(cons_src), borrow(cons_bind, cons_src)], goto(1));
    consume_builder.block(
        vec![
            assign(cons_bind, Rvalue::Copy(whole(cons_bind))),
            Statement::Release(cons_src),
        ],
        goto(2),
    );
    consume_builder.block(
        vec![len_read(cons_len, cons_bind), consume(cons_bind)],
        goto(3),
    );
    consume_builder.block(Vec::new(), ret());
    let mut consume_fn = consume_builder.finish();

    // WHEN `drops::place` runs on the function.
    place(&mut consume_fn);

    // THEN no drop propagates past the consume and `certify` passes.
    assert_eq!(release_locals(&consume_fn.blocks[2]), []);
    assert_eq!(release_locals(&consume_fn.blocks[3]), []);
    assert_eq!(crate::mir::certify::certify(&consume_fn), Ok(()));
}

#[test]
fn place_should_release_scoped_local_before_shared_abort_block() {
    // GIVEN a loop-scoped local (`scope = bb2`) exiting to shared `bb4: Panic`.
    // AND a second entry from `bb1` into `bb4`.
    let mut builder = Builder::new("shared_abort_escape");
    let cond = builder.param("cond", Type::BOOL);
    let msg = builder.local("msg", Type::STRING);
    let scoped = builder.local("scoped", Type::STRING);
    builder.scope(scoped, BlockId(2));
    builder.block(Vec::new(), branch(cond, 1, 2));
    builder.block(Vec::new(), goto(4));
    builder.block(vec![fresh(scoped)], branch(cond, 3, 5));
    builder.block(Vec::new(), goto(4));
    builder.block(vec![fresh(msg)], panic_term(msg));
    builder.block(vec![consume(scoped)], ret());
    let mut shared_fn = builder.finish();

    // WHEN `drops::place` runs on the function.
    place(&mut shared_fn);

    // THEN `scoped` releases before entering shared `bb4` and `certify` passes.
    assert_eq!(release_locals(&shared_fn.blocks[3]), vec![scoped]);
    assert_eq!(release_locals(&shared_fn.blocks[4]), []);
    assert_eq!(crate::mir::certify::certify(&shared_fn), Ok(()));

    // GIVEN a loop-scoped local branching to a private multi-hop abort chain.
    let mut priv_builder = Builder::new("private_abort");
    let p_cond = priv_builder.param("cond", Type::BOOL);
    let p_msg = priv_builder.local("msg", Type::STRING);
    let p_scoped = priv_builder.local("scoped", Type::STRING);
    priv_builder.scope(p_scoped, BlockId(1));
    priv_builder.block(Vec::new(), goto(1));
    priv_builder.block(vec![fresh(p_scoped)], branch(p_cond, 2, 4));
    priv_builder.block(Vec::new(), goto(3));
    priv_builder.block(vec![fresh(p_msg)], panic_term(p_msg));
    priv_builder.block(vec![consume(p_scoped)], ret());
    let mut priv_fn = priv_builder.finish();

    // WHEN `drops::place` runs on the function.
    place(&mut priv_fn);

    // THEN no drop is inserted into the private abort chain and `certify` passes.
    assert_eq!(release_locals(&priv_fn.blocks[2]), []);
    assert_eq!(release_locals(&priv_fn.blocks[3]), []);
    assert_eq!(crate::mir::certify::certify(&priv_fn), Ok(()));

    // GIVEN a function-scoped local (`scope = bb0`) branching to a shared `Unreachable`.
    let mut fn_builder = Builder::new("func_scope_shared_abort");
    let f_cond = fn_builder.param("cond", Type::BOOL);
    let f_local = fn_builder.local("f_local", Type::STRING);
    fn_builder.block(vec![fresh(f_local)], branch(f_cond, 1, 2));
    fn_builder.block(Vec::new(), goto(3));
    fn_builder.block(vec![consume(f_local)], branch(f_cond, 3, 4));
    fn_builder.block(Vec::new(), Terminator::Unreachable);
    fn_builder.block(Vec::new(), ret());
    let mut func_fn = fn_builder.finish();

    // WHEN `drops::place` runs on the function.
    place(&mut func_fn);

    // THEN no drop is inserted into shared `Unreachable` and `certify` passes.
    assert_eq!(release_locals(&func_fn.blocks[1]), []);
    assert_eq!(release_locals(&func_fn.blocks[3]), []);
    assert_eq!(crate::mir::certify::certify(&func_fn), Ok(()));
}

fn build_many_borrows_one_root(child_count: usize) -> Function {
    let mut builder = Builder::new("many_borrows");
    let root = builder.local("root", Type::STRING);
    let children: Vec<LocalId> = (0..child_count)
        .map(|i| builder.local(&format!("b{i}"), Type::STRING))
        .collect();
    for &child in &children {
        builder.owner(child, root);
    }
    let mut entry = vec![fresh(root)];
    for &child in &children {
        entry.push(borrow(child, root));
    }
    let ends: Vec<Statement> = children
        .iter()
        .map(|&child| Statement::End(child))
        .collect();
    builder.block(entry, goto(1));
    builder.block(ends, ret());
    builder.finish()
}

#[test]
fn place_should_walk_many_borrow_children_in_one_block_linearly() {
    // GIVEN one root with `m` borrowed bindings opened in `bb0` and ended in `bb1`.
    // WHEN `drops::place` runs at power-of-two sizes.
    // THEN `DROPS_STEPS` passes `assert_near_linear_for_at` and `certify` passes.
    assert_near_linear_for_at("many_borrows: ", 16, |n| {
        let mut function = build_many_borrows_one_root(n);
        let steps = count_drops_steps(&mut function);
        assert_eq!(crate::mir::certify::certify(&function), Ok(()));
        steps
    });

    // GIVEN two overlapping borrows and a redundant close in one block.
    let mut builder = Builder::new("overlapping_borrows");
    let root = builder.local("root", Type::STRING);
    let first_bind = builder.local("first_bind", Type::STRING);
    let second_bind = builder.local("second_bind", Type::STRING);
    builder.owner(first_bind, root);
    builder.owner(second_bind, root);
    builder.block(
        vec![
            fresh(root),
            borrow(first_bind, root),
            borrow(second_bind, root),
            Statement::End(first_bind),
            Statement::End(first_bind),
            Statement::End(second_bind),
        ],
        ret(),
    );
    let mut overlap_fn = builder.finish();

    // WHEN `drops::place` runs on the function.
    place(&mut overlap_fn);

    // THEN `root` stays alive after the first `End`, does not underflow on the duplicate close,
    // and drops right after `End(second_bind)`.
    let stmts = &overlap_fn.blocks[0].stmts;
    assert!(matches!(stmts[5], Statement::End(local) if local == second_bind));
    assert!(matches!(stmts[6], Statement::Release(local) if local == root));
    assert_eq!(stmts.len(), 7);

    // GIVEN a borrow child that enters `bb1` open and closes via `Effect::Assign` after a read
    // of `x` before a panic.
    let mut entry_builder = Builder::new("entry_open_assign_close");
    let ex = entry_builder.local("x", Type::STRING);
    let ebind = entry_builder.local("bind", Type::STRING);
    let en = entry_builder.local("n", Type::I64);
    let emsg = entry_builder.local("msg", Type::STRING);
    entry_builder.owner(ebind, ex);
    entry_builder.block(vec![fresh(ex), borrow(ebind, ex)], goto(1));
    entry_builder.block(
        vec![
            len_read(en, ex),
            assign(ebind, Rvalue::Copy(whole(ebind))),
            fresh(emsg),
        ],
        panic_term(emsg),
    );
    let mut entry_fn = entry_builder.finish();

    // WHEN `drops::place` runs on the function.
    place(&mut entry_fn);

    // THEN `ex` does not drop in `bb1` while `ebind` enters open, and `certify` passes.
    assert!(!release_locals(&entry_fn.blocks[1]).contains(&ex));
    assert_eq!(crate::mir::certify::certify(&entry_fn), Ok(()));

    // GIVEN a duplicate open of the same borrow child in one block.
    let mut dup_builder = Builder::new("duplicate_open");
    let dx = dup_builder.local("x", Type::STRING);
    let dbind = dup_builder.local("bind", Type::STRING);
    dup_builder.owner(dbind, dx);
    dup_builder.block(
        vec![
            fresh(dx),
            borrow(dbind, dx),
            borrow(dbind, dx),
            Statement::End(dbind),
        ],
        ret(),
    );
    let mut dup_fn = dup_builder.finish();

    // WHEN `drops::place` runs on the function.
    place(&mut dup_fn);

    // THEN `dx` releases once after `End(dbind)` and `certify` passes.
    assert_eq!(release_locals(&dup_fn.blocks[0]), vec![dx]);
    assert_eq!(crate::mir::certify::certify(&dup_fn), Ok(()));
}

#[test]
fn place_should_not_panic_on_read_consumed_and_leave_error_for_certify() {
    // GIVEN a counted local passed as `Operand::Read` in a consuming position.
    let mut builder = Builder::new("read_consumed");
    let value = builder.local("value", Type::STRING);
    builder.block(
        vec![
            fresh(value),
            Statement::Assign {
                dest: None,
                value: Rvalue::Use(read(value)),
            },
        ],
        ret(),
    );
    let mut function = builder.finish();

    // WHEN `drops::place` runs on the invalid MIR.
    place(&mut function);

    // THEN `drops::place` does not panic and `certify` reports `Rule::Consume`.
    assert_eq!(
        crate::mir::certify::certify(&function).map_err(|violation| violation.rule),
        Err(crate::mir::certify::Rule::Consume)
    );
}

#[test]
fn unused_copyable_binding_should_release_before_later_call() {
    // GIVEN a function that binds an unused copyable array before a later call.
    let src = "fn work() -> i64 { 1 }\n\
         fn f() -> i64 {\n    let xs = [1, 2, 3]\n    work()\n}";
    // WHEN `mir::build` runs on it.
    let printed = built(src);
    let f = function(&printed, "f");
    // THEN `Release` of `xs` appears before the later call and no `ScopeRelease` names it.
    let release_at = f.find("release xs#").expect("xs should be released");
    let call_at = f.find("call work()").expect("work should be called");
    assert!(release_at < call_at, "{f}");
    assert!(!f.contains("release?"), "{f}");
}

#[test]
fn asymmetric_branch_should_release_on_dead_edge_without_flagged() {
    // GIVEN a copyable array consumed on `then` and unused on `else`.
    let src = "fn keep(p: [i64]) {\n    let kept = p\n}\n\
         fn f(xs: [i64], c: bool) {\n    if c {\n        keep(xs)\n    } else {\n        print(1)\n    }\n}";
    // WHEN `mir::build` runs on it.
    let program = checked(src);
    let mir = build(&program);
    let f = mir
        .functions
        .iter()
        .find(|func| func.name == "f")
        .expect("f should exist");
    let printed = function(&print(&mir, &program), "f");
    // THEN `Release` of `xs` runs on the `else` branch before `print(1)`, with no `ScopeRelease`
    // and `flagged` false for `xs`.
    let release_at = printed.find("release xs#0").expect("xs should release");
    let print_at = printed.find("call print(1)").expect("else should print");
    assert!(release_at < print_at, "{printed}");
    assert!(!printed.contains("release?"), "{printed}");
    assert!(!flagged(f)[0], "xs should not be flagged");
}

#[test]
fn dead_owned_param_should_release_at_entry() {
    // GIVEN a function with an owned copyable `move` parameter that is never read.
    let src = "fn f(move xs: [i64]) -> i64 {\n    print(1)\n    2\n}";
    // WHEN `mir::build` runs on it.
    let printed = built(src);
    let f = function(&printed, "f");
    // THEN `Release` of `xs` appears at the start of `bb0` before the body runs.
    assert!(
        f.contains("bb0:\n    release xs#0\n    call print(1)"),
        "{f}"
    );
}

#[test]
fn match_tail_call_should_release_sibling_and_free_tokens_before_call() {
    // GIVEN a recursive function matching an owned recursive enum and tail-calling `walk(l)`.
    let src = "enum Tree {\n    Leaf(string)\n    Node(Tree, string, Tree)\n}\n\
         fn walk(t: Tree) -> string {\n    match t {\n        Leaf(s) => s\n        Node(l, s, r) => walk(l)\n    }\n}";
    // WHEN `mir::build` runs on it.
    let printed = built(src);
    let f = function(&printed, "walk");
    // THEN sibling releases and token frees appear before `call walk`, with none after it.
    let call_at = f.find("call walk(").expect("walk should tail-call itself");
    let before = &f[..call_at];
    let after_start = &f[call_at..];
    let after_end = after_start.find("\n  bb").unwrap_or(after_start.len());
    let after = &after_start[..after_end];
    assert_eq!(before.matches("free _").count(), 2, "{f}");
    assert!(before.contains("release r#"), "{f}");
    assert!(!after.contains("release"), "{f}");
    assert!(!after.contains("free"), "{f}");
}

#[test]
fn move_only_local_should_keep_lexical_release_after_later_call() {
    // GIVEN a function binding an unused move-only struct before a later call.
    let src = "struct Owned: NoCopy {\n    text: string\n}\n\
         fn work() -> i64 { 1 }\n\
         fn f() -> i64 {\n    let o = Owned(text: \"x\")\n    let n = work()\n    n\n}";
    // WHEN `mir::build` runs on it.
    let printed = built(src);
    let f = function(&printed, "f");
    // THEN `Release` of `o` appears after the later call at lexical scope exit.
    let call_at = f.find("call work()").expect("work should be called");
    let release_at = f.find("release o#").expect("o should be released");
    assert!(call_at < release_at, "{f}");
}

#[test]
fn if_present_none_edge_should_not_release_owned_optional() {
    // GIVEN `if let` and `let ... else` over an owned optional returned by `make_opt`.
    let src = "fn make_opt() -> string? { Some(\"hi\") }\n\
         fn use_it(s: string) { print(s.len()) }\n\
         fn work() { print(0) }\n\
         fn f() {\n    if let x = make_opt() { use_it(x) } else { work() }\n}\n\
         fn g() {\n    let mut x = make_opt() else { return }\n    use_it(x)\n}";
    // WHEN `mir::build` runs and `certify` checks both functions.
    let program = checked(src);
    let mir = build(&program);
    let printed = print(&mir, &program);
    for name in ["f", "g"] {
        let func = mir
            .functions
            .iter()
            .find(|fun| fun.name == name)
            .expect("function should exist");
        assert_eq!(crate::mir::certify::certify(func), Ok(()), "fn {name}");
        let Terminator::IfPresent { optional, none, .. } = func.blocks[0].term else {
            panic!(
                "bb0 of {name} should end in IfPresent:\n{}",
                function(&printed, name)
            );
        };
        // THEN the `none` edge contains no `Release` of `optional`.
        assert!(
            !release_locals(&func.blocks[none.0]).contains(&optional),
            "fn {name}:\n{}",
            function(&printed, name)
        );
    }
}

#[test]
fn uncounted_match_binding_should_not_block_loop_exit_releases() {
    // GIVEN loop `match`es where a guard exits before a later arm binds an uncounted `i64`.
    // ALSO include a guard-fail uncounted binding and a counted-binding neighbour.
    let src = "enum E {\n    A(string)\n    B(i64)\n}\n\
         fn on_break(es: [E], c: bool) {\n    for e in es {\n        match e {\n            \
         A(_) if (if c { break } else { true }) => {}\n            B(n) => print(n)\n            \
         _ => {}\n        }\n    }\n}\n\
         fn on_continue(es: [E], c: bool) {\n    for e in es {\n        match e {\n            \
         A(_) if (if c { continue } else { true }) => {}\n            B(n) => print(n)\n            \
         _ => {}\n        }\n    }\n}\n\
         fn on_return(es: [E], c: bool) {\n    for e in es {\n        match e {\n            \
         A(_) if (if c { return } else { true }) => {}\n            B(n) => print(n)\n            \
         _ => {}\n        }\n    }\n}\n\
         fn guard_fail_uncounted(e: E) {\n    match e {\n        B(n) if n > 0 => print(n)\n        \
         _ => print(0)\n    }\n}\n\
         enum C {\n    A(string)\n    B(string)\n}\n\
         fn counted_binding_neighbour(cs: [C], c: bool) {\n    for x in cs {\n        match x {\n            \
         A(_) if (if c { break } else { true }) => {}\n            B(s) => print(s)\n            \
         _ => {}\n        }\n    }\n}";

    // WHEN `mir::build` runs on all five functions.
    let program = checked(src);
    let mir = build(&program);

    // THEN every function certifies cleanly, and `on_break` releases its scrutinee before exit.
    for func in &mir.functions {
        assert_eq!(
            crate::mir::certify::certify(func),
            Ok(()),
            "fn {}",
            func.name
        );
    }
    let printed = print(&mir, &program);
    let on_break = function(&printed, "on_break");
    assert!(on_break.contains("release _"), "{on_break}");
}

#[test]
fn if_without_else_should_split_critical_edge_for_release() {
    // GIVEN a copyable array consumed inside an `if` with no `else`.
    let src = "fn consume(xs: [i64]) -> i64 {\n    let kept = xs\n    kept.len()\n}\n\
         fn f(c: bool) -> i64 {\n    let xs = [1, 2, 3]\n    let mut n = 0\n    \
         if c {\n        n = consume(xs)\n    }\n    n\n}";

    // WHEN `mir::build` runs on it.
    let program = checked(src);
    let mir = build(&program);
    let f = mir
        .functions
        .iter()
        .find(|func| func.name == "f")
        .expect("f should exist");
    let printed = print(&mir, &program);
    let f_text = function(&printed, "f");

    // THEN the false edge of `bb0` targets a split block that releases `xs` and jumps to the join.
    assert_eq!(crate::mir::certify::certify(f), Ok(()), "{f_text}");
    let xs = LocalId(
        f.locals
            .iter()
            .position(|l| l.name.as_deref() == Some("xs"))
            .expect("xs local should exist"),
    );
    let Terminator::Branch {
        then: then_bb,
        else_: else_bb,
        ..
    } = f.blocks[0].term
    else {
        panic!("bb0 should end in Branch:\n{f_text}");
    };
    let Terminator::Goto(then_next) = f.blocks[then_bb.0].term else {
        panic!("then branch should jump to join:\n{f_text}");
    };
    assert_ne!(else_bb, then_next, "critical edge should split:\n{f_text}");
    assert_eq!(release_locals(&f.blocks[else_bb.0]), vec![xs], "{f_text}");
    assert_eq!(f.blocks[else_bb.0].stmts.len(), 1, "{f_text}");
    assert!(
        matches!(f.blocks[else_bb.0].term, Terminator::Goto(target) if target == then_next),
        "{f_text}"
    );
    assert!(!f_text.contains("release?"), "{f_text}");
}

#[test]
fn last_non_consuming_store_should_release_before_reassignment() {
    // GIVEN a mutable copyable array written by element store and then reassigned.
    let src = "fn f() {\n    let mut a = [1, 2]\n    a[0] = 9\n    a = [3, 4]\n    print(a[0])\n}";

    // WHEN `mir::build` runs on it.
    let program = checked(src);
    let mir = build(&program);
    let f = mir
        .functions
        .iter()
        .find(|func| func.name == "f")
        .expect("f should exist");
    let printed = function(&print(&mir, &program), "f");

    // THEN `a` releases right after `a[0] = 9` and before `a = [3, 4]`, with no `ScopeRelease`.
    assert_eq!(crate::mir::certify::certify(f), Ok(()), "{printed}");
    let store_at = printed.find("a#0[0] = 9").expect("store should exist");
    let release_at = printed
        .find("release a#0")
        .expect("release of a should exist");
    let reassign_at = printed
        .find("a#0 = move ")
        .expect("reassignment of a should exist");
    assert!(store_at < release_at, "{printed}");
    assert!(release_at < reassign_at, "{printed}");
    assert!(!printed.contains("release?"), "{printed}");
}

#[test]
fn match_binding_borrowed_in_guard_should_not_release_on_fail() {
    // GIVEN an owned `match` whose guard borrows `s` and whose body ignores `s`.
    let src = "enum Msg {\n    Text(string)\n    Other(string)\n}\n\
         fn f(move m: Msg) -> i64 {\n    match m {\n        \
         Text(s) if s.len() > 2 => 99\n        Other(s) => s.len()\n        _ => 0\n    }\n}";

    // WHEN `mir::build` runs on it.
    let program = checked(src);
    let mir = build(&program);
    let f = mir
        .functions
        .iter()
        .find(|func| func.name == "f")
        .expect("f should exist");
    let printed = function(&print(&mir, &program), "f");

    // THEN `s` ends (no release) on guard fail, and releases after commit on the arm.
    assert_eq!(crate::mir::certify::certify(f), Ok(()), "{printed}");
    assert!(printed.contains("end s#"), "{printed}");
    assert!(printed.contains("release s#"), "{printed}");
    let guard_branch = f
        .blocks
        .iter()
        .find(|block| {
            block.stmts.iter().any(|stmt| {
                matches!(
                    stmt,
                    Statement::Assign {
                        value: Rvalue::Borrow(_),
                        ..
                    }
                )
            })
        })
        .expect("guard borrow block should exist");
    let Terminator::Branch { else_, .. } = guard_branch.term else {
        panic!("guard borrow block should end in Branch:\n{printed}");
    };
    let s_locals: Vec<LocalId> = f
        .locals
        .iter()
        .enumerate()
        .filter_map(|(i, l)| (l.name.as_deref() == Some("s")).then_some(LocalId(i)))
        .collect();
    for rel in release_locals(&f.blocks[else_.0]) {
        assert!(
            !s_locals.contains(&rel),
            "guard-fail block should not release `s`:\n{printed}"
        );
    }
    for block in &f.blocks {
        let end_at = block.stmts.iter().position(
            |stmt| matches!(stmt, Statement::End(l) if f.locals[l.0].name.as_deref() == Some("s")),
        );
        if let Some(end_at) = end_at {
            assert!(
                !block.stmts[..end_at].iter().any(
                    |stmt| matches!(stmt, Statement::Release(l) if f.locals[l.0].name.as_deref() == Some("s"))
                ),
                "block should not release `s` before ending its borrow:\n{printed}"
            );
        }
    }
}

#[test]
fn moved_out_take_temp_should_keep_guarded_scope_release() {
    // GIVEN a struct with a move-only field moved out on one branch and a copyable field written
    // on another branch.
    let src = "struct File: NoCopy {\n    name: string\n    fn close(move self) -> i64 { self.name.len() }\n}\n\
         struct Holder {\n    file: File\n    tag: string\n}\n\
         fn f(move h: Holder, drop_file: bool) -> i64 {\n    let mut h = move h\n    \
         let mut n = 0\n    if drop_file {\n        let f = move h.file\n        n = f.close()\n    \
         } else {\n        h.tag = \"updated\"\n        n = h.tag.len()\n    }\n    n\n}";

    // WHEN `mir::build` runs on it.
    let program = checked(src);
    let mir = build(&program);
    let f = mir
        .functions
        .iter()
        .find(|func| func.name == "f")
        .expect("f should exist");
    let printed = function(&print(&mir, &program), "f");

    // THEN the `Take` temporary from `h.tag = ...` keeps its guarded `ScopeRelease`.
    assert_eq!(crate::mir::certify::certify(f), Ok(()), "{printed}");
    let move_out_roots: Vec<LocalId> = f
        .blocks
        .iter()
        .flat_map(|b| &b.stmts)
        .filter_map(|stmt| match stmt {
            Statement::MoveOut { place, .. } => Some(place.local),
            Statement::Assign { .. }
            | Statement::Take { .. }
            | Statement::Store { .. }
            | Statement::Push { .. }
            | Statement::Pop { .. }
            | Statement::Release(_)
            | Statement::ScopeRelease(_)
            | Statement::MakeUnique { .. }
            | Statement::Check(_)
            | Statement::End(_)
            | Statement::TakeApart { .. }
            | Statement::Free(_)
            | Statement::RecordAssert
            | Statement::Cover(_) => None,
        })
        .collect();
    let take_temps: Vec<LocalId> = f
        .blocks
        .iter()
        .flat_map(|b| &b.stmts)
        .filter_map(|stmt| match stmt {
            Statement::Take { dest, place } if move_out_roots.contains(&place.local) => Some(*dest),
            Statement::Assign { .. }
            | Statement::Take { .. }
            | Statement::MoveOut { .. }
            | Statement::Store { .. }
            | Statement::Push { .. }
            | Statement::Pop { .. }
            | Statement::Release(_)
            | Statement::ScopeRelease(_)
            | Statement::MakeUnique { .. }
            | Statement::Check(_)
            | Statement::End(_)
            | Statement::TakeApart { .. }
            | Statement::Free(_)
            | Statement::RecordAssert
            | Statement::Cover(_) => None,
        })
        .collect();
    assert!(
        !take_temps.is_empty(),
        "expected Take on MoveOut root:\n{printed}"
    );
    let has_guarded =
        f.blocks.iter().flat_map(|b| &b.stmts).any(
            |stmt| matches!(stmt, Statement::ScopeRelease(local) if take_temps.contains(local)),
        );
    assert!(
        has_guarded,
        "Take temporary should keep ScopeRelease:\n{printed}"
    );
}

#[test]
fn mut_call_store_back_temp_should_keep_scope_release() {
    // GIVEN a `mut` call with an out-of-range store-back skip and a counted safe `mut` call.
    let src = "struct Editor {\n    label: string\n    \
         fn append(self, mut a: [i64], mut b: [i64], v: i64) {\n        \
         a.push(v)\n        b.push(self.label.len())\n    }\n}\n\
         fn shrink_and_edit(mut outer: [[i64]], mut inner: [i64]) {\n    \
         let _ = outer.pop()\n    inner.push(9)\n}\n\
         fn f(i: i64, j: i64, ed: Editor?) -> i64 {\n    let mut grid = [[[1, 2]]]\n    \
         shrink_and_edit(mut grid[i], mut grid[j][0])\n    let mut rows = [[5]]\n    \
         ed?.append(mut rows[i], mut rows[j], 6)\n    grid.len() + rows[0].len()\n}";

    // WHEN `mir::build` runs on it.
    let program = checked(src);
    let mir = build(&program);
    let f = mir
        .functions
        .iter()
        .find(|func| func.name == "f")
        .expect("f should exist");
    let printed = function(&print(&mir, &program), "f");

    // THEN the store-back temporaries keep `ScopeRelease`, and `f` certifies cleanly.
    assert_eq!(crate::mir::certify::certify(f), Ok(()), "{printed}");
    assert!(printed.contains("release? _"), "{printed}");
}

#[test]
fn panicking_and_looping_guards_should_not_release_borrowed_scrutinee() {
    // GIVEN owned `match`es whose guards borrow a binding and panic or loop forever.
    let src = "enum Msg {\n    Text(string)\n    Empty\n}\n\
         fn panicking_guard(move m: Msg) -> i64 {\n    match m {\n        \
         Text(s) if ({ if s.len() > 0 { panic(\"boom: {s}\") }; true }) => s.len()\n        \
         _ => 0\n    }\n}\n\
         fn looping_guard(move m: Msg) -> i64 {\n    match m {\n        \
         Text(s) if ({ if s.len() > 0 { loop {} }; true }) => s.len()\n        \
         _ => 0\n    }\n}";

    // WHEN `mir::build` runs on both functions.
    let program = checked(src);
    let mir = build(&program);
    let printed = print(&mir, &program);

    // THEN neither function releases the scrutinee or borrowed binding while the guard is open.
    for name in ["panicking_guard", "looping_guard"] {
        let func = mir
            .functions
            .iter()
            .find(|fun| fun.name == name)
            .expect("function should exist");
        let text = function(&printed, name);
        assert_eq!(
            crate::mir::certify::certify(func),
            Ok(()),
            "fn {name}:\n{text}"
        );
        let (borrow_bb, scrutinee, binding) = func
            .blocks
            .iter()
            .enumerate()
            .find_map(|(i, block)| {
                block.stmts.iter().find_map(|stmt| match stmt {
                    Statement::Assign {
                        dest: Some(dest),
                        value: Rvalue::Borrow(place),
                    } => Some((i, place.local, *dest)),
                    Statement::Assign { .. }
                    | Statement::Take { .. }
                    | Statement::MoveOut { .. }
                    | Statement::Store { .. }
                    | Statement::Push { .. }
                    | Statement::Pop { .. }
                    | Statement::Release(_)
                    | Statement::ScopeRelease(_)
                    | Statement::MakeUnique { .. }
                    | Statement::Check(_)
                    | Statement::End(_)
                    | Statement::TakeApart { .. }
                    | Statement::Free(_)
                    | Statement::RecordAssert
                    | Statement::Cover(_) => None,
                })
            })
            .unwrap_or_else(|| panic!("guard borrow should exist in {name}:\n{text}"));
        let Terminator::Branch { then, .. } = func.blocks[borrow_bb].term else {
            panic!("guard borrow block bb{borrow_bb} in {name} should end in Branch:\n{text}");
        };
        let mut cursor = then;
        for _ in 0..=func.blocks.len() {
            let block = &func.blocks[cursor.0];
            let releases = release_locals(block);
            assert!(
                !releases.contains(&scrutinee) && !releases.contains(&binding),
                "bb{} in {name} should not release borrowed scrutinee or binding:\n{text}",
                cursor.0
            );
            match block.term {
                Terminator::Goto(next) if next != cursor => cursor = next,
                Terminator::Panic { .. } | Terminator::Goto(_) => break,
                _ => panic!("expected Panic or loop Goto from guard branch in {name}:\n{text}"),
            }
        }
    }
}

#[test]
fn move_out_or_binding_should_release_on_dead_branch() {
    // GIVEN a move-only enum holding an inline copyable `string` matched by an `Or` arm.
    let src = "struct File: NoCopy {\n    name: string\n    fn close(move self) -> i64 { self.name.len() }\n}\n\
         enum Entry {\n    A(string, File)\n    B(string, File)\n}\n\
         fn f(move e: Entry, use_s: bool) -> i64 {\n    match move e {\n        \
         Entry.A(s, f) | Entry.B(s, f) => {\n            let extra = if use_s { s.len() } else { 0 }\n            \
         extra + f.close()\n        }\n    }\n}";

    // WHEN `mir::build` runs on it.
    let program = checked(src);
    let mir = build(&program);
    let f = mir
        .functions
        .iter()
        .find(|func| func.name == "f")
        .expect("f should exist");
    let printed = function(&print(&mir, &program), "f");

    // THEN `s` is defined by `MoveOut` and released on the dead `else` branch.
    assert_eq!(crate::mir::certify::certify(f), Ok(()), "{printed}");
    let s_local = f
        .blocks
        .iter()
        .flat_map(|b| &b.stmts)
        .find_map(|stmt| match stmt {
            Statement::MoveOut { dest, .. } if f.locals[dest.0].name.as_deref() == Some("s") => {
                Some(*dest)
            }
            Statement::Assign { .. }
            | Statement::Take { .. }
            | Statement::MoveOut { .. }
            | Statement::Store { .. }
            | Statement::Push { .. }
            | Statement::Pop { .. }
            | Statement::Release(_)
            | Statement::ScopeRelease(_)
            | Statement::MakeUnique { .. }
            | Statement::Check(_)
            | Statement::End(_)
            | Statement::TakeApart { .. }
            | Statement::Free(_)
            | Statement::RecordAssert
            | Statement::Cover(_) => None,
        })
        .expect("`s` should be defined by MoveOut");
    assert!(
        f.blocks
            .iter()
            .any(|b| release_locals(b).contains(&s_local)),
        "`s` should be released:\n{printed}"
    );
    let use_branch = f
        .blocks
        .iter()
        .find(|b| matches!(b.term, Terminator::Branch { .. }))
        .and_then(|b| match b.term {
            Terminator::Branch { then, else_, .. }
                if release_locals(&f.blocks[else_.0]).contains(&s_local)
                    || release_locals(&f.blocks[then.0]).contains(&s_local) =>
            {
                Some((then, else_))
            }
            Terminator::Branch { .. }
            | Terminator::Goto(_)
            | Terminator::Return(_)
            | Terminator::Panic { .. }
            | Terminator::AssertPanic { .. }
            | Terminator::IfPresent { .. }
            | Terminator::SwitchValue { .. }
            | Terminator::SwitchTag { .. }
            | Terminator::TestPresent { .. }
            | Terminator::TestPresentChain { .. }
            | Terminator::Unreachable => None,
        });
    assert!(
        use_branch.is_some(),
        "`s` should release on the dead branch of `if use_s`:\n{printed}"
    );
}

#[test]
fn place_should_handle_owned_param_with_later_borrow_def() {
    // GIVEN an owned parameter `p` that is not mentioned in `bb0`.
    // AND `bb1` consumes `p` while `bb2` redefines `p` as a borrow of `root`.
    let mut b = Builder::new("owned_param_borrow_def");
    let cond = b.param("cond", Type::BOOL);
    let p = b.param("p", Type::STRING);
    let root = b.local("root", Type::STRING);
    b.owner(p, root);
    b.block(vec![], branch(cond, 1, 2));
    b.block(vec![consume(p)], ret());
    b.block(vec![fresh(root), borrow(p, root), Statement::End(p)], ret());
    let mut f = b.finish();

    // WHEN `drops::place` runs.
    place(&mut f);

    // THEN `p` is released on entry to `bb2` before `root` is dropped after `End(p)`.
    assert_eq!(release_locals(&f.blocks[2]), [p, root]);
    assert_eq!(release_locals(&f.blocks[1]), []);
}

#[test]
fn place_should_ignore_child_rebind_in_block_without_root_mention() {
    // GIVEN a borrow child `child` opened from `root` in `bb0`.
    // AND `bb1` redefines `child` as owned without mentioning `root`.
    let mut b = Builder::new("child_rebind_no_root");
    let cond = b.param("cond", Type::BOOL);
    let cond2 = b.param("cond2", Type::BOOL);
    let root = b.local("root", Type::STRING);
    let child = b.local("child", Type::STRING);
    b.owner(child, root);
    b.block(vec![fresh(root), borrow(child, root)], branch(cond, 1, 2));
    b.block(vec![fresh(child), consume(child)], branch(cond2, 3, 4));
    b.block(vec![Statement::End(child)], goto(3));
    b.block(vec![consume(root)], ret());
    b.block(vec![], ret());
    let mut f = b.finish();

    // WHEN `drops::place` runs.
    place(&mut f);

    // THEN `bb4` receives the release of `root` after `bb1` closes `child`'s borrow.
    assert_eq!(release_locals(&f.blocks[4]), vec![root]);
    assert_eq!(crate::mir::certify::certify(&f), Ok(()));
}

#[test]
fn place_should_release_before_reassignment_in_aborting_block() {
    // GIVEN copyable `let mut` locals reassigned before `panic` directly, in a nested
    // aborting branch, and in an inner scope.
    let cases = [
        (
            "direct",
            "fn f(c: bool) -> string {\n\
                 let mut s = \"a\"\n\
                 if c {\n\
                     s = \"b\"\n\
                     panic(\"boom\")\n\
                 }\n\
                 s\n\
             }",
        ),
        (
            "read_by_panic",
            "fn f(c: bool) -> string {\n\
                 let mut s = \"a\"\n\
                 if c {\n\
                     s = \"b\"\n\
                     panic(s)\n\
                 }\n\
                 s\n\
             }",
        ),
        (
            "nested_abort",
            "fn f(c1: bool, c2: bool) -> string {\n\
                 let mut s = \"a\"\n\
                 if c1 {\n\
                     if c2 {\n\
                         s = \"b\"\n\
                         panic(\"b\")\n\
                     } else {\n\
                         panic(\"c\")\n\
                     }\n\
                 }\n\
                 s\n\
             }",
        ),
        (
            "inner_scope",
            "fn f(c1: bool, c2: bool) {\n\
                 if c1 {\n\
                     let mut s = \"a\"\n\
                     if c2 {\n\
                         s = \"b\"\n\
                         panic(\"b\")\n\
                     }\n\
                     print(s)\n\
                 }\n\
             }",
        ),
    ];

    // WHEN `mir::build` runs on each program.
    // THEN `certify` accepts every function.
    for (name, src) in cases {
        let program = checked(src);
        let mir = build(&program);
        let f = mir
            .functions
            .iter()
            .find(|func| func.name == "f")
            .expect("f should exist");
        let printed = function(&print(&mir, &program), "f");
        assert_eq!(
            crate::mir::certify::certify(f),
            Ok(()),
            "{name}:\n{printed}"
        );
    }
}

#[test]
fn optional_compound_assign_should_certify_with_edge_release() {
    // GIVEN optional compound assignments whose right side reassigns a copyable local.
    let cases = [
        (
            "string_append_array_keep",
            "struct S { s: string }\n\
             fn f(mut o: S?) -> [i64] {\n\
                 let mut keep = [1, 2]\n\
                 o?.s += {\n\
                     keep = [3]\n\
                     \"!\"\n\
                 }\n\
                 keep\n\
             }",
        ),
        (
            "int_add_array_keep",
            "struct S { n: i64 }\n\
             fn f(mut o: S?) -> [i64] {\n\
                 let mut keep = [1, 2]\n\
                 o?.n += {\n\
                     keep = [3]\n\
                     1\n\
                 }\n\
                 keep\n\
             }",
        ),
        (
            "int_add_string_keep",
            "struct S { n: i64 }\n\
             fn f(mut o: S?) -> string {\n\
                 let mut keep = \"a\"\n\
                 o?.n += {\n\
                     keep = \"b\"\n\
                     1\n\
                 }\n\
                 keep\n\
             }",
        ),
        (
            "nested_string_append",
            "struct Inner { s: string }\n\
             struct Outer { inner: Inner? }\n\
             fn f(mut o: Outer?) -> [i64] {\n\
                 let mut keep = [1, 2]\n\
                 o?.inner?.s += {\n\
                     keep = [3]\n\
                     \"!\"\n\
                 }\n\
                 keep\n\
             }",
        ),
    ];

    // WHEN `mir::build` runs on each program.
    // THEN `certify` accepts every function.
    for (name, src) in cases {
        let program = checked(src);
        let mir = build(&program);
        let f = mir
            .functions
            .iter()
            .find(|func| func.name == "f")
            .expect("f should exist");
        let printed = function(&print(&mir, &program), "f");
        assert_eq!(
            crate::mir::certify::certify(f),
            Ok(()),
            "{name}:\n{printed}"
        );
    }
}

#[test]
fn place_should_skip_joined_abort_for_inner_scoped_local() {
    // GIVEN an inner-scoped local (`scope = bb1`) after an early return (`bb6`).
    // AND `bb1` branches to a joined panic path (`bb2` -> `bb3`/`bb4` -> `bb5: Panic`).
    let mut b = Builder::new("joined_abort_inner_scope");
    let stop = b.param("stop", Type::BOOL);
    let cond = b.param("cond", Type::BOOL);
    let msg = b.local("msg", Type::STRING);
    let live = b.local("live", Type::array(Type::I64));
    b.scope(live, BlockId(1));
    b.block(Vec::new(), branch(stop, 6, 1));
    b.block(vec![fresh(live)], branch(cond, 2, 7));
    b.block(Vec::new(), branch(stop, 3, 4));
    b.block(Vec::new(), goto(5));
    b.block(Vec::new(), goto(5));
    b.block(vec![fresh(msg)], panic_term(msg));
    b.block(Vec::new(), ret());
    b.block(vec![consume(live)], ret());
    let mut f = b.finish();

    // WHEN `drops::place` runs on the function.
    place(&mut f);

    // THEN no drop is inserted on the joined panic path and `certify` passes.
    for bb in [2, 3, 4, 5] {
        assert_eq!(release_locals(&f.blocks[bb]), [], "bb{bb}");
    }
    assert_eq!(crate::mir::certify::certify(&f), Ok(()));
}

#[test]
fn place_should_not_release_root_read_in_block_that_borrow_crosses() {
    // GIVEN a root `x` borrowed by `bind` in `bb0`.
    // AND `bb2` reads `x` while `bind` stays open across all of `bb2` until `bb3`.
    let mut b = Builder::new("f");
    let cond = b.param("cond", Type::BOOL);
    let x = b.local("x", Type::STRING);
    let bind = b.local("bind", Type::STRING);
    let n = b.local("n", Type::I64);
    b.owner(bind, x);
    b.block(vec![fresh(x), borrow(bind, x)], branch(cond, 1, 2));
    b.block(vec![Statement::End(bind)], ret());
    b.block(vec![len_read(n, x)], goto(3));
    b.block(vec![len_read(n, bind)], goto(3));
    let mut function = b.finish();

    // WHEN `drops::place` runs on the function.
    place(&mut function);

    // THEN `bb2` does not release `x` and `certify` passes.
    assert_eq!(release_locals(&function.blocks[2]), []);
    assert_eq!(crate::mir::certify::certify(&function), Ok(()));
}

#[test]
fn place_should_release_scoped_local_before_earlier_shared_abort_block() {
    // GIVEN shared abort `bb1` has a lower dominator pre-order number than `scope = bb2`.
    // AND `hi <= last(bb2)` holds while `pre(bb2) <= lo` is false.
    let mut b = Builder::new("shared_abort_lower_pre");
    let c1 = b.param("c1", Type::BOOL);
    let c2 = b.param("c2", Type::BOOL);
    let x = b.local("x", Type::array(Type::I64));
    let msg = b.local("msg", Type::STRING);
    b.scope(x, BlockId(2));
    b.block(Vec::new(), branch(c1, 1, 2));
    b.block(vec![fresh(msg)], panic_term(msg));
    b.block(vec![fresh(x)], branch(c2, 1, 3));
    b.block(vec![consume(x)], ret());
    let mut f = b.finish();

    // WHEN `drops::place` runs on the function.
    place(&mut f);

    // THEN `x` releases before escaping into `bb1` and `certify` passes.
    assert_eq!(crate::mir::certify::certify(&f), Ok(()));
}

#[test]
fn place_should_release_before_borrow_def_in_aborting_block() {
    // GIVEN an owned local overwritten by `Rvalue::Borrow` inside an always-aborting block.
    let mut b = Builder::new("borrow_def_in_abort");
    let cond = b.param("cond", Type::BOOL);
    let root = b.param("root", Type::STRING);
    let bind = b.local("bind", Type::STRING);
    let msg = b.local("msg", Type::STRING);
    b.owner(bind, root);
    b.block(vec![fresh(bind)], branch(cond, 1, 2));
    b.block(vec![borrow(bind, root), fresh(msg)], panic_term(msg));
    b.block(vec![consume(bind)], ret());
    let mut f = b.finish();

    // WHEN `drops::place` runs on the function.
    place(&mut f);

    // THEN `bind` releases before entering the aborting borrow and `certify` passes.
    assert_eq!(crate::mir::certify::certify(&f), Ok(()));
}
