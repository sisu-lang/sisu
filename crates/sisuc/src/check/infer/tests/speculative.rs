use super::*;

#[test]
fn unify_speculative_should_roll_back_and_skip_binding_circle() {
    let pair_id = tir::StructId(0);
    let pair = |a, b| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[a, b])));
    let mut table = Table::default();
    let vars: Vec<Type> = (0..5).map(|i| table.fresh(Kind::Int, at(i))).collect();
    for &v in &vars[1..] {
        assert!(
            table.unify(vars[0], v).is_some(),
            "unioning open int variables should succeed"
        );
    }
    let v_ok = table.fresh(Kind::Int, at(10));

    BIND_CIRCLE_STEPS.set(0);
    let mut budget = 64;
    let ok = table.unify_speculative(
        pair(vars[0], v_ok),
        pair(Type::U8, Type::U8),
        &mut budget,
        |_, _| Ok(None),
        |_, _, _| true,
    );
    assert_eq!(ok, Some(true), "matching speculative trial should succeed");
    assert_eq!(
        BIND_CIRCLE_STEPS.get(),
        0,
        "speculative bind should skip the union-find circle"
    );
    assert!(
        table.resolve(vars[0]).holds_infer(),
        "successful speculative trial should roll back the shared root"
    );
    assert_eq!(
        table.resolve(v_ok),
        v_ok,
        "successful speculative trial should roll back the second variable"
    );

    // Arg 1 pops first (LIFO) and binds `vars[0] = u8` before arg 0 conflicts.
    BIND_CIRCLE_STEPS.set(0);
    let mut budget = 64;
    let conflict = table.unify_speculative(
        pair(Type::STRING, vars[0]),
        pair(Type::BOOL, Type::U8),
        &mut budget,
        |_, _| Ok(None),
        |_, _, _| true,
    );
    assert_eq!(
        conflict,
        Some(false),
        "conflicting speculative trial should return Some(false)"
    );
    assert_eq!(
        BIND_CIRCLE_STEPS.get(),
        0,
        "conflicting speculative bind should skip the union-find circle"
    );
    assert!(
        table.resolve(vars[0]).holds_infer(),
        "conflicting speculative trial should roll back partial binds"
    );

    BIND_CIRCLE_STEPS.set(0);
    assert!(
        table.unify(vars[0], Type::U8).is_some(),
        "normal unify should bind the shared circle"
    );
    assert_eq!(
        BIND_CIRCLE_STEPS.get(),
        5,
        "normal bind should walk all five circle nodes"
    );
}

#[test]
fn unify_speculative_should_stop_when_budget_runs_out() {
    let wide_id = tir::StructId(0);
    let iface = tir::InterfaceId(0);
    let wide = |xs: &[Type]| Type::intern(TypeKind::Struct(wide_id, TypeArgs::intern(xs)));
    let assoc = |base| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, 0));

    let mut table = Table::default();
    let v = table.fresh(Kind::Int, at(0));
    let mut zero_budget = 0;
    assert_eq!(
        table.unify_speculative(
            v,
            Type::U8,
            &mut zero_budget,
            |_, _| Ok(None),
            |_, _, _| true
        ),
        None,
        "zero budget should stop immediately"
    );
    assert_eq!(table.resolve(v), v, "zero budget should leave v unbound");

    let mut exact_budget = 1;
    assert_eq!(
        table.unify_speculative(
            v,
            Type::U8,
            &mut exact_budget,
            |_, _| Ok(None),
            |_, _, _| true
        ),
        Some(true),
        "exact budget of one should succeed for a single work item"
    );
    assert_eq!(exact_budget, 0, "exact budget should drain cleanly to zero");

    let vars: Vec<Type> = (0..10).map(|i| table.fresh(Kind::Int, at(i + 1))).collect();
    let wide_open = wide(&vars);
    let wide_closed = wide(&[Type::U8; 10]);
    UNIFY_WORK_STEPS.set(0);
    let mut budget = 5;
    assert_eq!(
        table.unify_speculative(
            wide_open,
            wide_closed,
            &mut budget,
            |_, _| Ok(None),
            |_, _, _| true,
        ),
        None,
        "wide nominal arguments should exhaust small budget before pairing"
    );
    assert_eq!(budget, 0, "exhausted nominal budget should reach zero");
    assert_eq!(
        UNIFY_WORK_STEPS.get(),
        1,
        "nominal budget check should stop after the outer pop"
    );

    // Unmemoized `assoc(wide_open)` misses `rebuilt` across all ten variables in `resolve`.
    let wide_assoc = assoc(wide_open);
    UNIFY_WAKE_STEPS.set(0);
    let mut budget = 5;
    assert_eq!(
        table.unify_speculative(
            wide_assoc,
            Type::STRING,
            &mut budget,
            |_, _| Ok(None),
            |_, _, _| true,
        ),
        None,
        "unmemoized assoc normalization should charge memo misses against budget"
    );
    assert_eq!(
        UNIFY_WAKE_STEPS.get(),
        0,
        "memo budget exhaustion should stop before defer_assoc registers waiters"
    );

    // Pre-resolve outside the snapshot so `memo_delta == 0` and all three `defer_assoc` sites
    // hit the `register_open_type` and `mark_phase2` budget checks.
    let _ = table.resolve(wide_assoc);
    let v_int = table.fresh(Kind::Int, at(20));
    for (row, left, right, start_budget) in [
        ("assoc_vs_string", wide_assoc, Type::STRING, 5usize),
        ("var_vs_assoc", v_int, wide_assoc, 5),
        ("assoc_vs_var", wide_assoc, v_int, 5),
        ("defer_mark_phase2", wide_assoc, Type::STRING, 12),
    ] {
        UNIFY_WAKE_STEPS.set(0);
        let mut b = start_budget;
        assert_eq!(
            table.unify_speculative(left, right, &mut b, |_, _| Ok(None), |_, _, _| true),
            None,
            "row `{row}` should stop when defer_assoc exhausts budget"
        );
        assert_eq!(b, 0, "row `{row}` should drain budget to zero");
        assert!(
            UNIFY_WAKE_STEPS.get() > 0,
            "row `{row}` should reach register_open_type before stopping"
        );
    }
}

#[test]
fn unify_speculative_should_stop_on_phase_two_and_wake_budget() {
    let pair_id = tir::StructId(0);
    let box_id = tir::StructId(1);
    let wide_id = tir::StructId(2);
    let iface = tir::InterfaceId(0);
    let pair = |a, b| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[a, b])));
    let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
    let wide = |xs: &[Type]| Type::intern(TypeKind::Struct(wide_id, TypeArgs::intern(xs)));
    let assoc = |base| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, 0));

    let mut table = Table::default();
    let root_var = table.fresh(Kind::Any, at(0));
    let root_assoc = assoc(root_var);
    let leaves: Vec<Type> = (0..6).map(|i| table.fresh(Kind::Int, at(i + 1))).collect();
    let wrapped: Vec<Type> = leaves.iter().copied().map(boxed).collect();
    let nested_open = wide(&wrapped);
    let _ = table.resolve(root_assoc);
    let _ = table.resolve(nested_open);

    // Arg 1 (`root_assoc`) pops first (LIFO) and defers before arg 0 binds `root_var`.
    let lhs = pair(root_var, root_assoc);
    let rhs = pair(nested_open, Type::STRING);

    // Budget 10 exhausts inside `wake_deferred_assoc -> register_open_type` (needs 18).
    let mut reg_budget = 10;
    assert_eq!(
        table.unify_speculative(lhs, rhs, &mut reg_budget, |_, _| Ok(None), |_, _, _| true),
        None,
        "budget 10 should stop inside wake_deferred_assoc register_open_type"
    );
    assert_eq!(reg_budget, 0, "register_open_type stop should drain budget");
    assert_eq!(
        table.resolve(root_var),
        root_var,
        "register_open_type stop should roll back root_var"
    );

    // Budget 20 passes `register_open_type` (18) and stops inside `mark_phase2` (needs 24).
    let mut phase2_budget = 20;
    assert_eq!(
        table.unify_speculative(
            lhs,
            rhs,
            &mut phase2_budget,
            |_, _| Ok(None),
            |_, _, _| true
        ),
        None,
        "budget 20 should stop inside wake_deferred_assoc mark_phase2"
    );
    assert_eq!(phase2_budget, 0, "mark_phase2 stop should drain budget");
    assert_eq!(
        table.resolve(root_var),
        root_var,
        "mark_phase2 stop should roll back root_var"
    );

    let mut full_budget = 64;
    assert_eq!(
        table.unify_speculative(lhs, rhs, &mut full_budget, |_, _| Ok(None), |_, _, _| true),
        Some(false),
        "sufficient budget should finish wake_deferred_assoc and report conflict"
    );
    assert!(full_budget > 0, "sufficient budget should keep remainder");
    assert_eq!(
        table.resolve(root_var),
        root_var,
        "completed speculative trial should leave root_var unbound"
    );
}

#[test]
fn for_each_open_child_budgeted_should_charge_arity_before_iterating() {
    let wide_id = tir::StructId(0);
    let iface = tir::InterfaceId(0);
    let wide = |xs: &[Type]| Type::intern(TypeKind::Struct(wide_id, TypeArgs::intern(xs)));

    let mut table = Table::default();
    let x0 = table.fresh(Kind::Int, at(0));
    let dup_wide = wide(&[x0; 8]);
    let closed_wide = wide(&[
        Type::I64,
        Type::I64,
        Type::I64,
        Type::I64,
        Type::I64,
        Type::I64,
        Type::I64,
        x0,
    ]);
    for (row, ty) in [("dup_open", dup_wide), ("mostly_closed", closed_wide)] {
        OPEN_CHILD_STEPS.set(0);
        let mut rem = 7;
        assert!(
            for_each_open_child_budgeted(ty, &mut Some(&mut rem), |_| {}).is_err(),
            "row `{row}` should stop before iterating eight children"
        );
        assert_eq!(rem, 0, "row `{row}` should drain budget");
        assert_eq!(
            OPEN_CHILD_STEPS.get(),
            0,
            "row `{row}` should inspect zero children when budget is short"
        );
        let mut rem = 8;
        let mut seen = 0usize;
        assert!(
            for_each_open_child_budgeted(ty, &mut Some(&mut rem), |_| seen += 1).is_ok(),
            "row `{row}` should succeed with exact arity budget"
        );
        assert_eq!(rem, 0);
        assert_eq!(OPEN_CHILD_STEPS.get(), 8);
        assert!(seen > 0);
    }

    let assoc_ty = Type::intern(TypeKind::Assoc(
        x0,
        iface,
        TypeArgs::intern(&[Type::I64, Type::I64, Type::I64]),
        0,
    ));
    OPEN_CHILD_STEPS.set(0);
    let mut rem = 3;
    assert!(for_each_open_child_budgeted(assoc_ty, &mut Some(&mut rem), |_| {}).is_err());
    assert_eq!(OPEN_CHILD_STEPS.get(), 0);
    let mut rem = 4;
    assert!(for_each_open_child_budgeted(assoc_ty, &mut Some(&mut rem), |_| {}).is_ok());
    assert_eq!(rem, 0);
    assert_eq!(OPEN_CHILD_STEPS.get(), 4);

    for ty in [Type::array(x0), Type::optional(x0)] {
        let mut rem = 0;
        assert!(for_each_open_child_budgeted(ty, &mut Some(&mut rem), |_| {}).is_err());
        let mut rem = 1;
        assert!(for_each_open_child_budgeted(ty, &mut Some(&mut rem), |_| {}).is_ok());
        assert_eq!(rem, 0);
    }
    let mut rem = 0;
    assert!(for_each_open_child_budgeted(Type::I64, &mut Some(&mut rem), |_| {}).is_ok());
}

#[test]
fn resolve_budgeted_should_charge_arity_and_memo_hits() {
    let wide_id = tir::StructId(0);
    let wide = |xs: &[Type]| Type::intern(TypeKind::Struct(wide_id, TypeArgs::intern(xs)));

    let mut table = Table::default();
    let mut rem = 0;
    assert_eq!(
        table
            .resolve_budgeted(Type::I64, &mut Some(&mut rem))
            .expect("closed resolve should not hit a budget"),
        Type::I64,
    );

    let vars: Vec<Type> = (1..=8).map(|i| table.fresh(Kind::Int, at(i))).collect();
    let cold_wide = wide(&vars);
    REBUILD_ARG_STEPS.set(0);
    let mut rem = 8;
    assert!(
        table
            .resolve_budgeted(cold_wide, &mut Some(&mut rem))
            .is_err()
    );
    assert_eq!(rem, 0);
    assert_eq!(REBUILD_ARG_STEPS.get(), 0);
    let mut rem = 17;
    assert_eq!(
        table
            .resolve_budgeted(cold_wide, &mut Some(&mut rem))
            .expect("exact resolve budget should succeed"),
        cold_wide,
    );
    assert_eq!(rem, 0);
    assert_eq!(REBUILD_ARG_STEPS.get(), 8);

    // Memo hit on `cold_wide` still charges 1 step before returning.
    VISITS.set(0);
    REBUILD_ARG_STEPS.set(0);
    let mut rem = 0;
    assert!(
        table
            .resolve_budgeted(cold_wide, &mut Some(&mut rem))
            .is_err()
    );
    assert_eq!(VISITS.get(), 0);
    let mut rem = 1;
    assert_eq!(
        table
            .resolve_budgeted(cold_wide, &mut Some(&mut rem))
            .expect("budget of one should pay for a memo hit"),
        cold_wide,
    );
    assert_eq!(rem, 0);
    assert_eq!(VISITS.get(), 1);
    assert_eq!(REBUILD_ARG_STEPS.get(), 0);
}

#[test]
fn resolve_and_normalize_budgeted_should_propagate_exhaustion_through_wrappers() {
    let wide_id = tir::StructId(0);
    let iface = tir::InterfaceId(0);
    let mut table = Table::default();
    let bound_var = table.fresh(Kind::Any, at(20));
    let bound_target = table.fresh(Kind::Int, at(21));
    assert!(table.unify(bound_var, Type::array(bound_target)).is_some());
    let inner_var = table.fresh(Kind::Int, at(22));
    for (row, ty) in [
        ("bound_var", bound_var),
        ("array", Type::array(inner_var)),
        ("optional", Type::optional(inner_var)),
        (
            "struct",
            Type::intern(TypeKind::Struct(wide_id, TypeArgs::intern(&[inner_var]))),
        ),
        (
            "enum",
            Type::intern(TypeKind::Enum(
                tir::EnumId(0),
                TypeArgs::intern(&[inner_var]),
            )),
        ),
        (
            "any",
            Type::intern(TypeKind::Any(iface, TypeArgs::intern(&[inner_var]))),
        ),
        (
            "assoc_base",
            Type::intern(TypeKind::Assoc(inner_var, iface, TypeArgs::NONE, 0)),
        ),
        (
            "assoc_args",
            Type::intern(TypeKind::Assoc(
                Type::I64,
                iface,
                TypeArgs::intern(&[inner_var]),
                0,
            )),
        ),
    ] {
        let mut rem = 1;
        let res = table.resolve_budgeted(ty, &mut Some(&mut rem));
        assert!(res.is_err(), "row `{row}` should stop on budget: {res:?}");
        assert_eq!(rem, 0, "row `{row}` should drain budget");
    }

    let loops = RefCell::new(crate::check::StuckChoices::default());
    let conformances = tir::Conformances::default();
    for ty in [
        Type::intern(TypeKind::Assoc(inner_var, iface, TypeArgs::NONE, 0)),
        Type::intern(TypeKind::Assoc(Type::I64, iface, TypeArgs::NONE, 0)),
    ] {
        let mut rem = 0;
        assert_eq!(
            crate::check::assoc::normalize_unify_budgeted(
                &conformances,
                &[],
                &[],
                &loops,
                ty,
                &mut Some(&mut rem),
            ),
            Err(BudgetExhausted),
        );
    }
}

#[test]
fn unify_speculative_should_stop_on_union_bind_closed_and_queue_wake_budget() {
    let pair_id = tir::StructId(0);
    let box_id = tir::StructId(1);
    let iface = tir::InterfaceId(0);
    let pair = |a, b| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[a, b])));
    let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
    let assoc_k = |base, k| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, k));

    // Closed bind + `closed_queue` + `queue_woken_keys` sweep across every stop point.
    let target = assoc_k(boxed(Type::U8), 0);
    let make_closed = || {
        let mut table = Table::default();
        let v0 = table.fresh(Kind::Int, at(0));
        let a = assoc_k(boxed(v0), 0);
        (table, v0, pair(v0, a), pair(Type::U8, Type::STRING))
    };
    let (mut table, _, lhs, rhs) = make_closed();
    let norm = |ty: Type, _: &mut Option<&mut usize>| Ok((ty == target).then_some(Type::STRING));
    let mut full = 256;
    assert_eq!(
        table.unify_speculative(lhs, rhs, &mut full, norm, |_, _, _| false),
        Some(true),
    );
    let exact = 256 - full;
    for start in 0..exact {
        // Fresh table per stop point so unchanged rollbacks do not warm `rebuilt` across probes.
        let (mut table, v0, lhs, rhs) = make_closed();
        let mut rem = start;
        assert_eq!(
            table.unify_speculative(lhs, rhs, &mut rem, norm, |_, _, _| false),
            None,
            "closed-wake budget {start} (exact {exact}) should stop cleanly"
        );
        assert_eq!(rem, 0);
        assert_eq!(table.resolve(v0), v0);
    }
    let (mut table, v0, lhs, rhs) = make_closed();
    let mut rem = exact;
    assert_eq!(
        table.unify_speculative(lhs, rhs, &mut rem, norm, |_, _, _| false),
        Some(true),
    );
    assert_eq!(rem, 0);
    assert_eq!(table.resolve(v0), v0);

    // `Undo::Union` merging deferred parents across every stop point.
    let make_union = || {
        let mut table = Table::default();
        let u0 = table.fresh(Kind::Any, at(1));
        let u1 = table.fresh(Kind::Any, at(2));
        let u_lhs = pair(
            u0,
            pair(
                pair(assoc_k(u0, 0), assoc_k(u0, 1)),
                pair(assoc_k(u1, 0), assoc_k(u1, 1)),
            ),
        );
        let u_rhs = pair(
            u1,
            pair(
                pair(Type::STRING, Type::STRING),
                pair(Type::STRING, Type::STRING),
            ),
        );
        (table, u0, u1, u_lhs, u_rhs)
    };
    let (mut table, _, _, u_lhs, u_rhs) = make_union();
    let mut full = 256;
    assert_eq!(
        table.unify_speculative(u_lhs, u_rhs, &mut full, |_, _| Ok(None), |_, _, _| true),
        Some(false),
    );
    let exact = 256 - full;
    for start in 0..exact {
        // Fresh table per stop point so unchanged rollbacks do not warm `rebuilt` across probes.
        let (mut table, u0, u1, u_lhs, u_rhs) = make_union();
        let mut rem = start;
        assert_eq!(
            table.unify_speculative(u_lhs, u_rhs, &mut rem, |_, _| Ok(None), |_, _, _| true),
            None,
            "union-wake budget {start} (exact {exact}) should stop cleanly"
        );
        assert_eq!(rem, 0);
        assert_ne!(table.resolve(u0), table.resolve(u1));
    }
}

#[test]
fn unify_speculative_should_stop_on_wake_dirty_assoc_and_final_conflict_budget() {
    let pair_id = tir::StructId(0);
    let iface = tir::InterfaceId(0);
    let pair = |a, b| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[a, b])));
    let assoc = |base| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, 0));

    // Phase-2 dirty wakeup through `queue`, `phase2_parents`, `assoc_keys`, `candidate_keys`,
    // `side_progress`, and budgeted `normalize`.
    let make_dirty = || {
        let mut table = Table::default();
        let v0 = table.fresh(Kind::Int, at(0));
        let v1 = table.fresh(Kind::Int, at(1));
        let a = assoc(pair(v0, v1));
        let partial = assoc(pair(Type::U8, v1));
        (
            table,
            v0,
            pair(v0, a),
            pair(Type::U8, Type::STRING),
            partial,
        )
    };
    let norm_budget = |partial: Type| {
        move |ty: Type, budget: &mut Option<&mut usize>| {
            spend_budget(budget, 1).map_err(|BudgetExhausted| UnifyStop::Budget)?;
            Ok((ty == partial).then_some(Type::STRING))
        }
    };
    let (mut table, _, lhs, rhs, partial) = make_dirty();
    let mut full = 256;
    assert_eq!(
        table.unify_speculative(lhs, rhs, &mut full, norm_budget(partial), |_, _, _| true),
        Some(true),
    );
    let exact = 256 - full;
    for start in 0..exact {
        // Fresh table per stop point so unchanged rollbacks do not warm `rebuilt` across probes.
        let (mut table, v0, lhs, rhs, partial) = make_dirty();
        let mut rem = start;
        assert_eq!(
            table.unify_speculative(lhs, rhs, &mut rem, norm_budget(partial), |_, _, _| true),
            None,
            "dirty-wake budget {start} (exact {exact}) should stop cleanly"
        );
        assert_eq!(rem, 0);
        assert_eq!(table.resolve(v0), v0);
    }
    let (mut table, _, lhs, rhs, partial) = make_dirty();
    let mut rem = exact;
    assert_eq!(
        table.unify_speculative(lhs, rhs, &mut rem, norm_budget(partial), |_, _, _| true),
        Some(true),
    );
    assert_eq!(rem, 0);

    // Two-sided `eq_progress` in `wake_dirty_assoc` (`Undo::Union` makes both sides equal).
    let make_eq = || {
        let mut table = Table::default();
        let (w0, w1, w2) = (
            table.fresh(Kind::Int, at(2)),
            table.fresh(Kind::Int, at(3)),
            table.fresh(Kind::Int, at(4)),
        );
        let (eq_lhs, eq_rhs) = (pair(w0, assoc(pair(w0, w2))), pair(w1, assoc(pair(w1, w2))));
        (table, w0, w1, eq_lhs, eq_rhs)
    };
    let (mut table, _, _, eq_lhs, eq_rhs) = make_eq();
    let mut full = 256;
    assert_eq!(
        table.unify_speculative(eq_lhs, eq_rhs, &mut full, |_, _| Ok(None), |_, _, _| true),
        Some(true),
    );
    let exact = 256 - full;
    for start in 0..exact {
        // Fresh table per stop point so unchanged rollbacks do not warm `rebuilt` across probes.
        let (mut table, w0, w1, eq_lhs, eq_rhs) = make_eq();
        let mut rem = start;
        assert_eq!(
            table.unify_speculative(eq_lhs, eq_rhs, &mut rem, |_, _| Ok(None), |_, _, _| true),
            None,
            "eq-progress budget {start} (exact {exact}) should stop cleanly"
        );
        assert_eq!(rem, 0);
        assert_ne!(table.resolve(w0), table.resolve(w1));
    }

    // Deferred conflict exit resolves both deferred sides under budget.
    let (mut table, v0, lhs, rhs, _) = make_dirty();
    let mut full = 256;
    assert_eq!(
        table.unify_speculative(lhs, rhs, &mut full, |_, _| Ok(None), |_, _, _| false),
        Some(false),
    );
    let exact = 256 - full;
    let mut rem = exact - 1;
    assert_eq!(
        table.unify_speculative(lhs, rhs, &mut rem, |_, _| Ok(None), |_, _, _| false),
        None,
        "deferred conflict resolve should stop cleanly one step short"
    );
    assert_eq!(rem, 0);
    assert_eq!(table.resolve(v0), v0);
}

#[test]
fn table_key_should_canonicalize_distinct_any_roots_apart_from_int_and_integer() {
    let mut table = Table::default();
    let any_a = table.fresh(Kind::Any, at(0));
    let any_b = table.fresh(Kind::Any, at(1));
    let int_v = table.fresh(Kind::Int, at(2));
    let integer_v = table.fresh(Kind::Integer, at(3));
    assert_eq!(
        table.key(any_a),
        table.key(any_b),
        "distinct Kind::Any roots should share one canonical key"
    );
    assert_ne!(
        table.key(any_a),
        table.key(int_v),
        "Kind::Any key should stay distinct from Kind::Int key"
    );
    assert_ne!(
        table.key(any_a),
        table.key(integer_v),
        "Kind::Any key should stay distinct from Kind::Integer key"
    );
}

#[test]
#[should_panic(expected = "a nested snapshot should end before its outer snapshot")]
fn rollback_should_panic_when_a_nested_snapshot_is_still_open() {
    let mut table = Table::default();
    let outer = table.snapshot();
    let _inner = table.snapshot();
    table.rollback(outer);
}

#[test]
fn leaf_fits_should_match_function_head_without_recursing() {
    use crate::ast::ParamMode;
    use crate::types::HOLE_INDEX;
    // GIVEN `(T?) -> unit`, `(_) -> unit`, and mode/arity mismatches
    let t = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
    let hole = Type::intern(TypeKind::Param(Symbol::intern("_"), HOLE_INDEX));
    let place = Type::function(&[Type::optional(t)], Type::UNIT, &[ParamMode::Plain]);
    let got = Type::function(&[hole], Type::UNIT, &[ParamMode::Plain]);
    let bad_mode = Type::function(&[hole], Type::UNIT, &[ParamMode::Mut]);
    let bad_arity = Type::function(&[], Type::UNIT, &[]);
    // WHEN checking `leaf_fits` and `leaf_fits_exact`
    // THEN matching head/mode/arity fits and mismatches do not
    assert!(leaf_fits(place, got, 0));
    assert!(leaf_fits_exact(place, got));
    assert!(!leaf_fits(place, bad_mode, 0));
    assert!(!leaf_fits(place, bad_arity, 0));
    assert!(!leaf_fits_exact(place, bad_mode));
    assert!(!leaf_fits_exact(place, bad_arity));
}

#[test]
fn function_types_should_work_in_infer_rewrite_and_assoc_helpers() {
    use crate::ast::ParamMode;
    use crate::tir::InterfaceId;
    use crate::types::HOLE_INDEX;
    // GIVEN function types holding params, infer vars, optionals, and associated types
    let mut table = Table::default();
    let a = table.fresh(Kind::Any, at(0));
    let b = table.fresh(Kind::Any, at(1));
    let p0 = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
    let hole = Type::intern(TypeKind::Param(Symbol::intern("_"), HOLE_INDEX));
    let assoc_a = Type::intern(TypeKind::Assoc(a, InterfaceId(0), TypeArgs::NONE, 0));
    let assoc_b = Type::intern(TypeKind::Assoc(b, InterfaceId(0), TypeArgs::NONE, 0));
    let fn_p = Type::function(&[p0], p0, &[ParamMode::Plain]);
    let fn_i64 = Type::function(&[Type::I64], Type::I64, &[ParamMode::Plain]);
    let fn_mut = Type::function(&[Type::I64], Type::I64, &[ParamMode::Mut]);
    let fn_opt = Type::function(&[Type::optional(a)], b, &[ParamMode::Plain]);
    let fn_infer = Type::function(&[a], b, &[ParamMode::Plain]);
    let fn_assoc = Type::function(&[assoc_a], assoc_b, &[ParamMode::Plain]);

    // WHEN rewritten through substitution, optional stripping, masking, and assoc walks
    let mut bindings = FxHashMap::default();
    bindings.insert(0, Type::I64);
    assert_eq!(
        subst_sparse_in(fn_p, &bindings, &mut FxHashMap::default()),
        fn_i64
    );
    assert_eq!(
        strip_optionals(fn_opt, Some(Type::I64), &mut FxHashMap::default()),
        fn_i64
    );
    assert_eq!(
        open_infer_mask(fn_infer, hole, &mut FxHashMap::default()),
        Type::function(&[hole], hole, &[ParamMode::Plain])
    );
    assert!(can_fill_clash(
        &table,
        fn_infer,
        fn_i64,
        hole,
        &mut FxHashMap::default()
    ));
    assert!(!can_fill_clash(
        &table,
        fn_infer,
        fn_mut,
        hole,
        &mut FxHashMap::default()
    ));
    let mut fallback = None;
    assert_eq!(
        table.open_assoc_walk(fn_assoc, &mut FxHashSet::default(), &mut fallback),
        Some(assoc_a)
    );
    let mut watches = PendingWatches::default();
    table.collect_open_assocs_in(
        fn_assoc,
        &mut FxHashSet::default(),
        &mut FxHashSet::default(),
        &mut watches,
    );
    assert!(watches.take_next(&table).is_some());
    assert_eq!(
        Table::open_all_assocs_in(fn_assoc, &mut FxHashMap::default()),
        Type::function(
            &[Type::assoc_wild()],
            Type::assoc_wild(),
            &[ParamMode::Plain]
        )
    );
    let mut opened = Vec::new();
    let _ = table.open_open_assocs_in(fn_assoc, at(0), &mut opened, &mut FxHashMap::default());
    assert_eq!(opened.len(), 2);
}

#[test]
fn function_types_should_work_in_infer_matching_and_trie_helpers() {
    use crate::ast::ParamMode;
    use crate::tir::InterfaceId;
    // GIVEN function types holding params, infer vars, and associated types
    let mut table = Table::default();
    let a = table.fresh(Kind::Any, at(0));
    let b = table.fresh(Kind::Any, at(1));
    let p0 = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
    let assoc_a = Type::intern(TypeKind::Assoc(a, InterfaceId(0), TypeArgs::NONE, 0));
    let assoc_b = Type::intern(TypeKind::Assoc(b, InterfaceId(0), TypeArgs::NONE, 0));
    let fn_p = Type::function(&[p0], p0, &[ParamMode::Plain]);
    let fn_i64 = Type::function(&[Type::I64], Type::I64, &[ParamMode::Plain]);
    let fn_bool = Type::function(&[Type::BOOL], Type::BOOL, &[ParamMode::Plain]);
    let fn_infer = Type::function(&[a], b, &[ParamMode::Plain]);
    let fn_assoc = Type::function(&[assoc_a], assoc_b, &[ParamMode::Plain]);

    // WHEN queried for assoc roots, defaulting matches, mismatch/occurs, and trie lookup
    let mut inside = FxHashSet::default();
    let mut outside = Vec::new();
    table.walk_assoc_roots(
        fn_assoc,
        false,
        &mut FxHashSet::default(),
        &mut inside,
        &mut outside,
    );
    assert_eq!(inside.len(), 2);
    let mut used_roots = Vec::new();
    let (_, _, has_open) = table.default_symbolic_assoc_ints_in(
        fn_assoc,
        &mut used_roots,
        &mut FxHashMap::default(),
        &mut FxHashSet::default(),
    );
    assert!(has_open);
    let mut state = DefaultMatchState {
        slots: vec![None; 1],
        used: Vec::new(),
        seen_pat: FxHashSet::default(),
        seen_eq: FxHashSet::default(),
    };
    assert!(table.match_defaulting_type(fn_p, fn_i64, &mut state));
    assert!(!table.match_defaulting_type(fn_p, Type::I64, &mut state));
    assert!(table.types_match_defaulting(fn_i64, fn_i64, &mut state));
    assert!(!table.types_match_defaulting(fn_i64, fn_bool, &mut state));
    let root_a = match a.kind() {
        TypeKind::Infer(id) => id.0,
        _ => unreachable!(),
    };
    assert_eq!(
        table.substitute_root_in(fn_infer, root_a, Type::I64, &mut FxHashMap::default()),
        Type::function(&[Type::I64], b, &[ParamMode::Plain])
    );
    let fn_i64_bool = Type::function(&[Type::I64], Type::BOOL, &[ParamMode::Plain]);
    let fn_a_a = Type::function(&[a], a, &[ParamMode::Plain]);
    assert!(
        table
            .find_mismatch_var_in(fn_a_a, fn_i64_bool, &mut FxHashSet::default())
            .is_none()
    );
    assert!(
        table
            .find_mismatch_var_in(
                Type::function(&[a], Type::BOOL, &[ParamMode::Plain]),
                fn_i64,
                &mut FxHashSet::default()
            )
            .is_none()
    );
    let rec_fn = Type::function(&[a], Type::I64, &[ParamMode::Plain]);
    let _ = table.find_occurs_var_in(a, rec_fn, &mut FxHashSet::default());
    let mut trie = GenericPatTrie::default();
    trie.insert(fn_i64, TypeArgs::NONE, 0);
    let mut hits = Vec::new();
    let mut pending = vec![fn_i64];
    trie.query(&mut pending, &mut |k| hits.push(k));
    assert_eq!(hits, [0]);
}
