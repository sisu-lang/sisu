use super::*;

#[test]
fn unify_use_normalizing_should_normalize_left_nested_assoc_and_match_assoc_heads() {
    // GIVEN concrete nested `Assoc` on the left, open `Assoc` pairs, and a bound infer conflict
    let mut table = Table::default();
    let box_id = tir::StructId(0);
    let i0 = tir::InterfaceId(0);
    let i1 = tir::InterfaceId(1);
    let assoc_i64 = Type::intern(TypeKind::Assoc(Type::I64, i0, TypeArgs::NONE, 0));
    let left_nested = Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[assoc_i64])));
    let right_plain = Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[Type::I64])));

    // WHEN `unify_use_normalizing` normalizes `assoc_i64` to `Type::I64`
    // THEN left-side nested concrete `Assoc` unifies with the plain struct
    assert!(
        table
            .unify_use_normalizing(left_nested, right_plain, at(0), |ty| {
                (ty == assoc_i64).then_some(Type::I64)
            })
            .is_ok()
    );

    // WHEN two open `Assoc` types meet without a non-`Assoc` binding, bare unification fails;
    // a sibling non-`Assoc` slot unions the bases and wakes the deferred `Assoc` pair
    let a = table.fresh(Kind::Any, at(1));
    let b = table.fresh(Kind::Any, at(2));
    let two_id = tir::StructId(1);
    let two = |x, y| Type::intern(TypeKind::Struct(two_id, TypeArgs::intern(&[x, y])));
    let assoc_a = Type::intern(TypeKind::Assoc(a, i0, TypeArgs::NONE, 0));
    let assoc_b = Type::intern(TypeKind::Assoc(b, i0, TypeArgs::NONE, 0));
    let assoc_other_iface = Type::intern(TypeKind::Assoc(b, i1, TypeArgs::NONE, 0));
    let assoc_other_item = Type::intern(TypeKind::Assoc(b, i0, TypeArgs::NONE, 1));
    assert!(
        table
            .unify_use_normalizing(assoc_a, assoc_other_iface, at(3), |_| None)
            .is_err()
    );
    assert!(
        table
            .unify_use_normalizing(assoc_a, assoc_other_item, at(4), |_| None)
            .is_err()
    );
    assert!(
        table
            .unify_use_normalizing(assoc_a, assoc_b, at(5), |_| None)
            .is_err()
    );
    assert_ne!(table.resolve(a), table.resolve(b));
    assert!(
        table
            .unify_use_normalizing(two(a, assoc_a), two(b, assoc_b), at(6), |_| None)
            .is_ok()
    );
    assert_eq!(table.resolve(a), table.resolve(b));
    assert_eq!(table.resolve(assoc_a), table.resolve(assoc_b));

    // WHEN a bound infer variable meets a non-`Assoc` compound open type
    // THEN `unify_use_normalizing` fails directly with `UseConflict` instead of deferring
    let bound_var = table.fresh(Kind::Any, at(6));
    assert!(table.unify(bound_var, Type::I64).is_some());
    let open_elem = table.fresh(Kind::Any, at(7));
    let open_box = Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[open_elem])));
    let conflict = table
        .unify_use_normalizing(bound_var, open_box, at(8), |_| None)
        .expect_err("bound i64 variable should conflict with Box<?a>");
    assert!(
        conflict.is_some(),
        "direct mismatch should keep conflict hint from raw left variable"
    );
}

#[test]
fn unify_work_item_should_report_infer_conflict_hints() {
    // GIVEN open variables where one root holds a conflict and another has kind `Any` or `Int`
    let mut table = Table::default();
    let x = table.fresh(Kind::Any, at(0));
    let y_any = table.fresh(Kind::Any, at(1));
    let y_int = table.fresh(Kind::Int, at(2));
    let x_conflict = table.fresh(Kind::Any, at(3));
    let y_conflict = table.fresh(Kind::Any, at(4));
    let root_of = |ty: Type| match ty.kind() {
        TypeKind::Infer(v) => v.0,
        _ => unreachable!("expected infer variable"),
    };
    table.set_conflict(root_of(x), 1);
    table.set_conflict(root_of(x_conflict), 2);
    table.set_conflict(root_of(y_conflict), 3);

    // WHEN unified in `unify_use`
    // THEN a conflicted `Any` unions with a clean `Any`, but conflicts with `Int` or another
    //      conflicted root in either order
    let snap = table.snapshot();
    assert!(table.unify_use(x, y_any, at(20)).is_ok());
    table.rollback(snap);

    assert!(table.unify_use(x, y_int, at(21)).is_err());
    assert!(table.unify_use(y_int, x, at(22)).is_err());
    assert!(table.unify_use(x_conflict, y_conflict, at(23)).is_err());
}

#[test]
fn keep_candidate_should_keep_bindings_and_drop_candidate_bounds() {
    // GIVEN a candidate snapshot with a waiting literal check and a speculative candidate bound
    let src = "fn main() {\n    let a = 300\n}\n";
    let span = nth(src, "300", 0);
    with_checker(src, |c| {
        let var = c.table.fresh(Kind::Int, span);
        c.table.literal(var, literal(span, 300));
        let mark = c.candidate_snapshot();
        let bound = c.apply_bound(
            &crate::check::interface::Bound::plain(tir::InterfaceId(0), TypeArgs::NONE, span),
            &[],
        );
        c.body.hints.candidate_bounds.push((var, bound));
        assert!(c.unify(var, Type::U8));

        // WHEN `keep_candidate` keeps the snapshot
        c.keep_candidate(mark);

        // THEN speculative `candidate_bounds` are truncated and ready table checks fire
        assert_eq!(c.body.hints.candidate_bounds.len(), mark.bounds);
        let reported: Vec<Code> = c.diagnostics.iter().map(Diagnostic::code).collect();
        assert_eq!(reported, [Code::IntegerDoesNotFit]);
    });
}

#[test]
fn table_held_contains_span_should_match_enclosing_entries_only() {
    let mut table = Table::default();
    assert!(!table.held_contains_span(Span::new(10, 20)));

    let dummy = Ok(tir::Expr::new(
        ExprKind::Int(1),
        Type::I64,
        Span::new(10, 20),
    ));
    table.hold(Span::new(10, 20), Type::I64, dummy);

    assert!(table.held_contains_span(Span::new(10, 20)));
    assert!(table.held_contains_span(Span::new(12, 18)));
    assert!(table.held_contains_span(Span::new(10, 15)));
    assert!(table.held_contains_span(Span::new(15, 20)));
    assert!(!table.held_contains_span(Span::new(0, 9)));
    assert!(!table.held_contains_span(Span::new(21, 30)));
    assert!(!table.held_contains_span(Span::new(9, 20)));
    assert!(!table.held_contains_span(Span::new(10, 21)));
    assert!(!table.held_contains_span(Span::new(5, 25)));
}

#[test]
fn unify_use_normalizing_should_not_drop_deferred_assoc_when_sibling_progresses() {
    let triple_id = tir::StructId(0);
    let box_id = tir::StructId(1);
    let a_ty = Type::intern(TypeKind::Struct(tir::StructId(2), TypeArgs::NONE));
    let b_ty = Type::intern(TypeKind::Struct(tir::StructId(3), TypeArgs::NONE));
    let i0 = tir::InterfaceId(0);
    let i1 = tir::InterfaceId(1);
    let triple = |x, y, z| Type::intern(TypeKind::Struct(triple_id, TypeArgs::intern(&[x, y, z])));
    let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
    let assoc = |base, iface| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, 0));

    // Slot order puts `(?U.Item, bool)` on `work` above `(?T, A)` so pass 1 defers it.
    let mut table = Table::default();
    let t = table.fresh(Kind::Any, at(0));
    let u = table.fresh(Kind::Any, at(1));
    let left = triple(t, assoc(t, i0), assoc(u, i0));
    let right = triple(a_ty, Type::STRING, Type::BOOL);
    let norm_a_str = |ty: Type| (ty == assoc(a_ty, i0)).then_some(Type::STRING);
    assert!(
        table
            .unify_use_normalizing(left, right, at(2), norm_a_str)
            .is_err(),
        "unbound sibling assoc must fail when another assoc progresses"
    );

    // Pass 1 defers `(?U.Item, bool)` before `(?T, A)`, and retry 1 pops it before `?U` binds.
    let mut table = Table::default();
    let t = table.fresh(Kind::Any, at(10));
    let u = table.fresh(Kind::Any, at(11));
    let left = triple(t, assoc(u, i0), assoc(t, i0));
    let right = triple(a_ty, Type::BOOL, boxed(u));
    let norm_chain = |ty: Type| {
        if ty == assoc(a_ty, i0) {
            Some(boxed(b_ty))
        } else if ty == assoc(b_ty, i0) {
            Some(Type::STRING)
        } else {
            None
        }
    };
    assert!(
        table
            .unify_use_normalizing(left, right, at(12), norm_chain)
            .is_err(),
        "multi-pass chained assoc mismatch must fail after second pass binds ?U"
    );

    let mut table = Table::default();
    let t = table.fresh(Kind::Any, at(20));
    let u = table.fresh(Kind::Any, at(21));
    let left = triple(t, assoc(u, i0), assoc(t, i0));
    let right = triple(a_ty, Type::STRING, boxed(u));
    assert!(
        table
            .unify_use_normalizing(left, right, at(22), norm_chain)
            .is_ok(),
        "multi-pass chained assoc match must succeed"
    );
    assert_eq!(table.resolve(u), b_ty);

    let mut table = Table::default();
    let t = table.fresh(Kind::Any, at(30));
    let u = table.fresh(Kind::Any, at(31));
    let v = table.fresh(Kind::Any, at(32));
    let left = triple(t, assoc(t, i0), assoc(u, i0));
    let right = triple(a_ty, Type::STRING, assoc(v, i1));
    assert!(
        table
            .unify_use_normalizing(left, right, at(33), norm_a_str)
            .is_err(),
        "different-head unbound sibling assoc pair must fail after sibling progress"
    );
}

#[test]
fn unify_use_normalizing_should_keep_assoc_forward_reversed_and_matching_head_controls() {
    let two_id = tir::StructId(0);
    let triple_id = tir::StructId(1);
    let a_ty = Type::intern(TypeKind::Struct(tir::StructId(2), TypeArgs::NONE));
    let b_ty = Type::intern(TypeKind::Struct(tir::StructId(3), TypeArgs::NONE));
    let i0 = tir::InterfaceId(0);
    let i1 = tir::InterfaceId(1);
    let two = |x, y| Type::intern(TypeKind::Struct(two_id, TypeArgs::intern(&[x, y])));
    let triple = |x, y, z| Type::intern(TypeKind::Struct(triple_id, TypeArgs::intern(&[x, y, z])));
    let assoc = |base, iface| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, 0));

    // Single-projection forward, unchanged.
    let mut table = Table::default();
    let t = table.fresh(Kind::Any, at(0));
    let norm_a_str = |ty: Type| (ty == assoc(a_ty, i0)).then_some(Type::STRING);
    let fwd = table.unify_use_normalizing(
        two(t, assoc(t, i0)),
        two(a_ty, Type::STRING),
        at(1),
        norm_a_str,
    );
    assert!(fwd.is_ok());
    assert_eq!(table.resolve(t), a_ty);

    // Single-projection reversed, unchanged.
    let mut table = Table::default();
    let t = table.fresh(Kind::Any, at(10));
    let rev = table.unify_use_normalizing(
        two(assoc(t, i0), t),
        two(Type::STRING, a_ty),
        at(11),
        norm_a_str,
    );
    assert!(rev.is_ok());
    assert_eq!(table.resolve(t), a_ty);

    // Bare duplicate matching-head `Assoc` pairs fail; a sibling base slot wakes both.
    let mut table = Table::default();
    let t = table.fresh(Kind::Any, at(20));
    let u = table.fresh(Kind::Any, at(21));
    let bare = table.unify_use_normalizing(
        two(assoc(t, i0), assoc(t, i0)),
        two(assoc(u, i0), assoc(u, i0)),
        at(22),
        |_| None,
    );
    assert!(bare.is_err());
    assert_ne!(table.resolve(t), table.resolve(u));
    let with_base = table.unify_use_normalizing(
        triple(t, assoc(t, i0), assoc(t, i0)),
        triple(u, assoc(u, i0), assoc(u, i0)),
        at(23),
        |_| None,
    );
    assert!(with_base.is_ok());
    assert_eq!(table.resolve(t), table.resolve(u));
    assert_eq!(table.resolve(assoc(t, i0)), table.resolve(assoc(u, i0)));

    // Bound different-head assoc mismatch and match, unchanged.
    let mut table = Table::default();
    let t = table.fresh(Kind::Any, at(30));
    let u = table.fresh(Kind::Any, at(31));
    let norm_mismatch = |ty: Type| {
        if ty == assoc(a_ty, i0) {
            Some(Type::STRING)
        } else if ty == assoc(b_ty, i1) {
            Some(Type::BOOL)
        } else {
            None
        }
    };
    assert!(
        table
            .unify_use_normalizing(
                triple(t, u, assoc(t, i0)),
                triple(a_ty, b_ty, assoc(u, i1)),
                at(32),
                norm_mismatch,
            )
            .is_err()
    );

    let mut table = Table::default();
    let t = table.fresh(Kind::Any, at(40));
    let u = table.fresh(Kind::Any, at(41));
    let norm_match = |ty: Type| {
        if ty == assoc(a_ty, i0) || ty == assoc(b_ty, i1) {
            Some(Type::STRING)
        } else {
            None
        }
    };
    assert!(
        table
            .unify_use_normalizing(
                triple(t, u, assoc(t, i0)),
                triple(a_ty, b_ty, assoc(u, i1)),
                at(42),
                norm_match,
            )
            .is_ok()
    );
    assert_eq!(table.resolve(t), a_ty);
    assert_eq!(table.resolve(u), b_ty);
}

#[test]
fn unify_use_normalizing_should_not_treat_assoc_as_injective() {
    let two_id = tir::StructId(0);
    let wrap_id = tir::StructId(1);
    let i0 = tir::InterfaceId(0);
    let two = |x, y| Type::intern(TypeKind::Struct(two_id, TypeArgs::intern(&[x, y])));
    let wrap = |x| Type::intern(TypeKind::Struct(wrap_id, TypeArgs::intern(&[x])));
    let assoc = |base| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::NONE, 0));
    let param_u = Type::intern(TypeKind::Param(Symbol::intern("U"), 0));

    // Bare matching-head open `Assoc` pairs must fail and keep both variables separate.
    let mut table = Table::default();
    let a = table.fresh(Kind::Any, at(0));
    let b = table.fresh(Kind::Any, at(1));
    assert!(
        table
            .unify_use_normalizing(assoc(a), assoc(b), at(2), |_| None)
            .is_err(),
        "bare matching-head Assoc pair must not unify injectively"
    );
    assert_ne!(table.resolve(a), table.resolve(b));

    // Bare open `Assoc` against symbolic `Param(U).Item` must fail and leave `?a` open.
    let mut table = Table::default();
    let a = table.fresh(Kind::Any, at(10));
    assert!(
        table
            .unify_use_normalizing(assoc(a), assoc(param_u), at(11), |_| None)
            .is_err(),
        "bare Assoc against symbolic param Assoc must not bind base"
    );
    assert_eq!(table.resolve(a), a);

    // Forwarding conformance `Wrap<U>.Item = U.Item` must wait for `(?t, Wrap<U>)` before
    // normalizing `?t.Item`.
    let mut table = Table::default();
    let t = table.fresh(Kind::Any, at(20));
    let wrapped_u = wrap(param_u);
    let norm_forward = |ty: Type| (ty == assoc(wrapped_u)).then_some(assoc(param_u));
    assert!(
        table
            .unify_use_normalizing(
                two(t, assoc(t)),
                two(wrapped_u, assoc(param_u)),
                at(21),
                norm_forward,
            )
            .is_ok(),
        "forwarding Assoc conformance must succeed regardless of slot order"
    );
    assert_eq!(table.resolve(t), wrapped_u);

    // Non-`Assoc` slot still binds `?a` to `?b` or `Param(U)` so sibling `Assoc` unifies.
    let mut table = Table::default();
    let a = table.fresh(Kind::Any, at(30));
    let b = table.fresh(Kind::Any, at(31));
    assert!(
        table
            .unify_use_normalizing(two(a, assoc(a)), two(b, assoc(b)), at(32), |_| None)
            .is_ok()
    );
    assert_eq!(table.resolve(a), table.resolve(b));

    let mut table = Table::default();
    let a = table.fresh(Kind::Any, at(40));
    assert!(
        table
            .unify_use_normalizing(
                two(a, assoc(a)),
                two(param_u, assoc(param_u)),
                at(41),
                |_| None,
            )
            .is_ok()
    );
    assert_eq!(table.resolve(a), param_u);
}

#[test]
fn unify_assoc_steps_should_scale_linearly_on_alternating_assoc_chain() {
    // Place `(?t_0, S_0)` at slot 0, even steps ascending, and odd steps descending so a
    // full-queue retry loop resolves only one step per pass.
    let measure = |k: usize, valid: bool| {
        let tuple_id = tir::StructId(0);
        let box_id = tir::StructId(1);
        let i0 = tir::InterfaceId(0);
        let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
        let assoc = |base| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::NONE, 0));
        let s_ty =
            |idx: usize| Type::intern(TypeKind::Struct(tir::StructId(idx + 2), TypeArgs::NONE));

        let mut table = Table::default();
        let vars: Vec<Type> = (0..k).map(|i| table.fresh(Kind::Any, at(i))).collect();
        let mut left_slots = Vec::with_capacity(k + 1);
        let mut right_slots = Vec::with_capacity(k + 1);

        left_slots.push(vars[0]);
        right_slots.push(s_ty(0));

        let push_step = |step: usize, left: &mut Vec<Type>, right: &mut Vec<Type>| {
            left.push(assoc(vars[step - 1]));
            if step == k {
                right.push(if valid { Type::STRING } else { Type::BOOL });
            } else {
                right.push(boxed(vars[step]));
            }
        };
        for step in (2..=k).step_by(2) {
            push_step(step, &mut left_slots, &mut right_slots);
        }
        for step in (1..k).step_by(2).rev() {
            push_step(step, &mut left_slots, &mut right_slots);
        }

        let left = Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(&left_slots)));
        let right = Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(&right_slots)));
        let mut map = FxHashMap::default();
        for step in 1..k {
            map.insert(assoc(s_ty(step - 1)), boxed(s_ty(step)));
        }
        map.insert(assoc(s_ty(k - 1)), Type::STRING);

        UNIFY_ASSOC_STEPS.set(0);
        let result = table.unify_use_normalizing(left, right, at(k), |ty| map.get(&ty).copied());
        assert_eq!(result.is_ok(), valid);
        if valid {
            assert_eq!(table.resolve(vars[k - 1]), s_ty(k - 1));
        }
        UNIFY_ASSOC_STEPS.get()
    };

    let (v20, v40, v60) = (measure(20, true), measure(40, true), measure(60, true));
    crate::mir::tests::assert_near_linear_for("alternating assoc chain (valid): ", v20, v40, v60);

    let (m20, m40, m60) = (measure(20, false), measure(40, false), measure(60, false));
    crate::mir::tests::assert_near_linear_for(
        "alternating assoc chain (late mismatch): ",
        m20,
        m40,
        m60,
    );
}

#[test]
fn unify_use_should_resolve_reversed_open_assoc_pairs() {
    // Reversed slot order pops `(?a, ?b)` before `(?a.Item, ?b.Item)` so `normalize_assoc_side`
    // must return `resolved` when `normalize` returns `None`.
    let rev_id = tir::StructId(0);
    let i0 = tir::InterfaceId(0);
    let rev = |b, a| Type::intern(TypeKind::Struct(rev_id, TypeArgs::intern(&[b, a])));
    let assoc = |base| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::NONE, 0));
    let param_u = Type::intern(TypeKind::Param(Symbol::intern("U"), 0));

    let mut table = Table::default();
    let t = table.fresh(Kind::Any, at(0));
    assert!(
        table
            .unify_use(rev(assoc(t), t), rev(assoc(param_u), param_u), at(1))
            .is_ok()
    );
    assert_eq!(table.resolve(t), param_u);

    let mut table = Table::default();
    let a = table.fresh(Kind::Any, at(10));
    let b = table.fresh(Kind::Any, at(11));
    assert!(
        table
            .unify_use(rev(assoc(a), a), rev(assoc(b), b), at(12))
            .is_ok()
    );
    assert_eq!(table.resolve(a), table.resolve(b));
    assert_eq!(table.resolve(assoc(a)), table.resolve(assoc(b)));
}

#[test]
fn unify_use_normalizing_should_forward_open_roots_on_multi_root_same_batch_bind() {
    // Pass 1 binds `?r = i64` first and `?t = Box<?u>` second in the same log batch while
    // slot 0 waits on both `?t` and `?r`; `?u` must still receive slot 0 for pass 2.
    let tuple_id = tir::StructId(0);
    let box_id = tir::StructId(1);
    let a_ty = Type::intern(TypeKind::Struct(tir::StructId(2), TypeArgs::NONE));
    let d_ty = Type::intern(TypeKind::Struct(tir::StructId(3), TypeArgs::NONE));
    let i0 = tir::InterfaceId(0);
    let i1 = tir::InterfaceId(1);
    let tuple = |xs: &[Type]| Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(xs)));
    let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
    let assoc_param =
        |base, arg| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::intern(&[arg]), 0));
    let assoc1 = |base| Type::intern(TypeKind::Assoc(base, i1, TypeArgs::NONE, 0));

    for (target, want_ok) in [(Type::STRING, true), (Type::BOOL, false)] {
        let mut table = Table::default();
        let t = table.fresh(Kind::Any, at(0));
        let r = table.fresh(Kind::Any, at(1));
        let u = table.fresh(Kind::Any, at(2));
        let d = table.fresh(Kind::Any, at(3));
        // LIFO pops right-to-left: defer slot 0 (`?t`, `?r`), defer slot 1 (`?d`), then bind
        // `?r = i64`, `?t = Box<?u>`, and `?d = D` in one pass.
        let left = tuple(&[d, t, r, assoc1(d), assoc_param(t, r)]);
        let right = tuple(&[d_ty, boxed(u), Type::I64, boxed(u), target]);
        let norm = |ty: Type| {
            if ty == assoc1(d_ty) {
                Some(boxed(a_ty))
            } else if ty == assoc_param(boxed(a_ty), Type::I64) {
                Some(Type::STRING)
            } else {
                None
            }
        };
        let res = table.unify_use_normalizing(left, right, at(10), norm);
        assert_eq!(res.is_ok(), want_ok);
        if want_ok {
            assert_eq!(table.resolve(u), a_ty);
            assert_eq!(table.resolve(t), boxed(a_ty));
            assert_eq!(table.resolve(r), Type::I64);
        }
    }
}

#[test]
fn unify_use_normalizing_should_reregister_when_assoc_normalizes_to_second_assoc() {
    // When an `Assoc` normalizes to a second open `Assoc(?u, I1)`, `defer_assoc` must
    // register the reused slot on `?u` because `(left, right) != raw`.
    let tuple_id = tir::StructId(0);
    let box_id = tir::StructId(1);
    let a_ty = Type::intern(TypeKind::Struct(tir::StructId(2), TypeArgs::NONE));
    let b_ty = Type::intern(TypeKind::Struct(tir::StructId(3), TypeArgs::NONE));
    let d_ty = Type::intern(TypeKind::Struct(tir::StructId(4), TypeArgs::NONE));
    let i0 = tir::InterfaceId(0);
    let i1 = tir::InterfaceId(1);
    let tuple = |xs: &[Type]| Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(xs)));
    let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
    let assoc0 = |base| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::NONE, 0));
    let assoc1 = |base| Type::intern(TypeKind::Assoc(base, i1, TypeArgs::NONE, 0));

    for (target, want_ok) in [(Type::STRING, true), (Type::BOOL, false)] {
        let mut table = Table::default();
        let t = table.fresh(Kind::Any, at(0));
        let u = table.fresh(Kind::Any, at(1));
        let d = table.fresh(Kind::Any, at(2));
        let left = tuple(&[d, t, assoc1(d), assoc0(t)]);
        let right = tuple(&[d_ty, a_ty, boxed(u), target]);
        let norm = |ty: Type| {
            if ty == assoc0(a_ty) {
                Some(assoc1(u))
            } else if ty == assoc1(d_ty) {
                Some(boxed(b_ty))
            } else if ty == assoc1(b_ty) {
                Some(Type::STRING)
            } else {
                None
            }
        };
        let res = table.unify_use_normalizing(left, right, at(10), norm);
        assert_eq!(res.is_ok(), want_ok);
        if want_ok {
            assert_eq!(table.resolve(u), b_ty);
        }
    }
}

#[test]
fn unify_use_normalizing_should_merge_waiters_across_union_sizes_and_chains() {
    // Union a smaller-rank variable with two waiters into a larger-rank variable with zero
    // waiters so `child_set.len() > parent_set.len()`, and chain unions before binding.
    let tuple_id = tir::StructId(0);
    let a_ty = Type::intern(TypeKind::Struct(tir::StructId(1), TypeArgs::NONE));
    let i0 = tir::InterfaceId(0);
    let i1 = tir::InterfaceId(1);
    let tuple = |xs: &[Type]| Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(xs)));
    let assoc = |base, iface| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, 0));

    let mut table = Table::default();
    let child = table.fresh(Kind::Any, at(0));
    let parent = table.fresh(Kind::Any, at(1));
    let pad = table.fresh(Kind::Any, at(2));
    // Grow `parent` to size 2 so `union(child, parent)` keeps `parent` as root.
    assert!(table.unify(parent, pad).is_some());
    let int_var = table.fresh(Kind::Int, at(3));
    // LIFO pops right-to-left: defer two `Assoc(child, ..)` slots (including `Kind::Int`),
    // union `child` into `parent`, then bind `parent = A`.
    let left = tuple(&[parent, child, int_var, assoc(child, i0)]);
    let right = tuple(&[a_ty, parent, assoc(child, i1), Type::STRING]);
    let norm = |ty: Type| {
        if ty == assoc(a_ty, i0) {
            Some(Type::STRING)
        } else if ty == assoc(a_ty, i1) {
            Some(Type::I64)
        } else {
            None
        }
    };
    assert!(
        table
            .unify_use_normalizing(left, right, at(10), norm)
            .is_ok()
    );
    assert_eq!(table.resolve(child), a_ty);
    assert_eq!(table.resolve(int_var), Type::I64);

    // Chained union `?x -> ?y -> ?z` followed by `?z = A` in one pass wakes `?x.Item`.
    let mut table = Table::default();
    let x = table.fresh(Kind::Any, at(20));
    let y = table.fresh(Kind::Any, at(21));
    let z = table.fresh(Kind::Any, at(22));
    let left = tuple(&[z, y, x, assoc(x, i0)]);
    let right = tuple(&[a_ty, z, y, Type::STRING]);
    assert!(
        table
            .unify_use_normalizing(left, right, at(30), norm)
            .is_ok()
    );
    assert_eq!(table.resolve(x), a_ty);

    // Disjoint waiters on both sides of a union merge without waking until the root binds.
    let mut table = Table::default();
    let lhs = table.fresh(Kind::Any, at(40));
    let rhs = table.fresh(Kind::Any, at(41));
    let left = tuple(&[rhs, lhs, assoc(rhs, i1), assoc(lhs, i0)]);
    let right = tuple(&[a_ty, rhs, Type::I64, Type::STRING]);
    assert!(
        table
            .unify_use_normalizing(left, right, at(50), norm)
            .is_ok()
    );
    assert_eq!(table.resolve(lhs), a_ty);
    // Reject when the merged child waiter disagrees after the parent root binds.
    let mut table = Table::default();
    let lhs = table.fresh(Kind::Any, at(60));
    let rhs = table.fresh(Kind::Any, at(61));
    let left = tuple(&[rhs, lhs, assoc(rhs, i1), assoc(lhs, i0)]);
    let right = tuple(&[a_ty, rhs, Type::I64, Type::BOOL]);
    assert!(
        table
            .unify_use_normalizing(left, right, at(70), norm)
            .is_err()
    );
}

#[test]
fn unify_use_normalizing_should_ignore_settled_tombstones_on_bind_and_union() {
    // Slot 0 settles in pass 2 while pass 2 binds or unions another root that lists slot 0.
    // This covers both tombstone checks (`deferred[idx].is_none()`).
    let tuple_id = tir::StructId(0);
    let box_id = tir::StructId(1);
    let two_id = tir::StructId(2);
    let a_ty = Type::intern(TypeKind::Struct(tir::StructId(3), TypeArgs::NONE));
    let d_ty = Type::intern(TypeKind::Struct(tir::StructId(4), TypeArgs::NONE));
    let i0 = tir::InterfaceId(0);
    let i1 = tir::InterfaceId(1);
    let tuple = |xs: &[Type]| Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(xs)));
    let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
    let two = |x, y| Type::intern(TypeKind::Struct(two_id, TypeArgs::intern(&[x, y])));
    let assoc_args =
        |base, args: &[Type]| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::intern(args), 0));
    let assoc1 = |base| Type::intern(TypeKind::Assoc(base, i1, TypeArgs::NONE, 0));

    // Tombstone on `Undo::Bind`: slot 0 settles via `?base = A`, then slot 1 binds `?arg`.
    let mut table = Table::default();
    let base = table.fresh(Kind::Any, at(0));
    let arg = table.fresh(Kind::Any, at(1));
    let trigger = table.fresh(Kind::Any, at(2));
    let left = tuple(&[trigger, base, assoc1(trigger), assoc_args(base, &[arg])]);
    let right = tuple(&[d_ty, a_ty, boxed(arg), Type::STRING]);
    let norm_bind = |ty: Type| match ty.kind() {
        TypeKind::Assoc(b, iface, _, 0) if b == a_ty && iface == i0 => Some(Type::STRING),
        TypeKind::Assoc(b, iface, _, 0) if b == d_ty && iface == i1 => Some(boxed(Type::I64)),
        _ => None,
    };
    assert!(
        table
            .unify_use_normalizing(left, right, at(10), norm_bind)
            .is_ok()
    );
    assert_eq!(table.resolve(arg), Type::I64);

    // Tombstone on `Undo::Union`: slot 0 settles via `?base = A`, then slot 1 unions `?lhs`
    // and `?rhs`, which both still hold tombstoned slot 0 in `waiting`.
    let mut table = Table::default();
    let base = table.fresh(Kind::Any, at(20));
    let lhs = table.fresh(Kind::Any, at(21));
    let rhs = table.fresh(Kind::Any, at(22));
    let trigger = table.fresh(Kind::Any, at(23));
    let left = tuple(&[
        trigger,
        base,
        assoc1(trigger),
        assoc_args(base, &[lhs, rhs]),
    ]);
    let right = tuple(&[d_ty, a_ty, two(lhs, rhs), Type::STRING]);
    let norm_union = |ty: Type| match ty.kind() {
        TypeKind::Assoc(b, iface, _, 0) if b == a_ty && iface == i0 => Some(Type::STRING),
        TypeKind::Assoc(b, iface, _, 0) if b == d_ty && iface == i1 => Some(two(lhs, lhs)),
        _ => None,
    };
    assert!(
        table
            .unify_use_normalizing(left, right, at(30), norm_union)
            .is_ok()
    );
    assert_eq!(table.resolve(lhs), table.resolve(rhs));
}

#[test]
fn unify_wake_steps_should_scale_linearly_on_shared_root_bound_to_multi_root_type() {
    // GIVEN `m` deferred waiters sharing `?root.Item` where `?root` binds to `_Big<?u_0..u_m>`
    // WHEN checked both with 1-pass settlement and with pass-2 binding of all `u_j`
    // THEN `UNIFY_WAKE_STEPS` scales linearly in `m`
    let big_id = tir::StructId(0);
    let lots_id = tir::StructId(1);
    let box_id = tir::StructId(2);
    let i0 = tir::InterfaceId(0);
    let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
    let big = |xs: &[Type]| Type::intern(TypeKind::Struct(big_id, TypeArgs::intern(xs)));
    let lots = |xs: &[Type]| Type::intern(TypeKind::Struct(lots_id, TypeArgs::intern(xs)));
    let assoc = |base| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::NONE, 0));

    let measure = |m: usize, bind_children: bool| -> usize {
        let mut table = Table::default();
        let root = table.fresh(Kind::Any, at(0));
        let child_vars: Vec<Type> = (0..m).map(|j| table.fresh(Kind::Any, at(j + 1))).collect();
        let value_vars: Vec<Type> = (0..m)
            .map(|j| table.fresh(Kind::Any, at(m + j + 1)))
            .collect();
        let big_open = big(&child_vars);
        let big_closed = big(&vec![Type::I64; m]);
        let trigger_slot = assoc(root);

        let mut left_fields = Vec::with_capacity(m + 2);
        let mut right_fields = Vec::with_capacity(m + 2);
        // Slot 0 pops last (LIFO), binding `?root` after all `m` waiters defer.
        left_fields.push(root);
        right_fields.push(big_open);
        if bind_children {
            // One extra slot binds all `u_j = i64` once `trigger` wakes on pass 2.
            let gate = table.fresh(Kind::Any, at(2 * m + 1));
            let gate_id = tir::InterfaceId(1);
            let gate_assoc = Type::intern(TypeKind::Assoc(gate, gate_id, TypeArgs::NONE, 0));
            left_fields.push(gate);
            right_fields.push(Type::I64);
            left_fields.push(gate_assoc);
            right_fields.push(big_open);
        }
        for &val in &value_vars {
            left_fields.push(trigger_slot);
            right_fields.push(boxed(val));
        }
        let left = lots(&left_fields);
        let right = lots(&right_fields);
        let gate_assoc_i64 = Type::intern(TypeKind::Assoc(
            Type::I64,
            tir::InterfaceId(1),
            TypeArgs::NONE,
            0,
        ));

        UNIFY_WAKE_STEPS.set(0);
        let result = table.unify_use_normalizing(left, right, at(3 * m), |ty| {
            if ty == gate_assoc_i64 {
                Some(big_closed)
            } else if bind_children {
                (ty == assoc(big_closed)).then_some(boxed(Type::I64))
            } else {
                (ty == assoc(big_open)).then_some(boxed(Type::I64))
            }
        });
        assert!(result.is_ok(), "m={m}, bind_children={bind_children}");
        assert_eq!(table.resolve(value_vars[m - 1]), Type::I64);
        UNIFY_WAKE_STEPS.get()
    };

    let (n20, n40, n60) = (measure(20, false), measure(40, false), measure(60, false));
    crate::mir::tests::assert_near_linear_for(
        "shared root multi-root bind (1-pass): ",
        n20,
        n40,
        n60,
    );
    let (b20, b40, b60) = (measure(20, true), measure(40, true), measure(60, true));
    crate::mir::tests::assert_near_linear_for(
        "shared root multi-root bind (2-pass): ",
        b20,
        b40,
        b60,
    );
}

#[test]
fn wake_deferred_assoc_should_merge_smaller_waiter_set_into_larger() {
    // GIVEN `parent` (size 1, 1 deferred key) and `child` (size 1, 20 deferred keys)
    // WHEN `unify_use_normalizing` unions `(parent, child)` so `parent` stays the union root
    // THEN `wake_deferred_assoc` iterates only the smaller 1-key set instead of the 20-key set
    let tuple_id = tir::StructId(0);
    let tuple = |xs: &[Type]| Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(xs)));
    let assoc_i = |base, iface| {
        Type::intern(TypeKind::Assoc(
            base,
            tir::InterfaceId(iface),
            TypeArgs::NONE,
            0,
        ))
    };

    let mut table = Table::default();
    let parent = table.fresh(Kind::Any, at(0));
    let child = table.fresh(Kind::Any, at(1));
    let child_keys = 20usize;

    let mut left_fields = Vec::with_capacity(child_keys + 2);
    let mut right_fields = Vec::with_capacity(child_keys + 2);
    // Slot 0 pops last (LIFO), unioning `(parent, child)` after all 21 keys defer.
    left_fields.push(parent);
    right_fields.push(child);
    left_fields.push(assoc_i(parent, 0));
    right_fields.push(Type::I64);
    for k in 1..=child_keys {
        left_fields.push(assoc_i(child, k));
        right_fields.push(Type::I64);
    }
    let left = tuple(&left_fields);
    let right = tuple(&right_fields);

    UNIFY_WAKE_STEPS.set(0);
    let result = table.unify_use_normalizing(left, right, at(100), |_| None);
    assert!(result.is_err());
    // 21 defer registrations + 1 union move + 1 Phase 2 visit of the moved parent.
    assert_eq!(UNIFY_WAKE_STEPS.get(), child_keys + 3);
}

#[test]
fn unify_pairs_should_reject_failed_bind_immediately_when_not_open_assoc() {
    // GIVEN a failed `bind` on a non-`Assoc` open type ahead of a second conflict
    // WHEN `unify_use_normalizing` runs with the variable on the left and on the right
    // THEN each call fails immediately on the first pair instead of deferring it
    let pair_id = tir::StructId(0);
    let pair = |a, b| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[a, b])));

    let mut left_table = Table::default();
    let int1 = left_table.fresh(Kind::Int, at(0));
    let int2 = left_table.fresh(Kind::Int, at(1));
    let any_elem = left_table.fresh(Kind::Any, at(2));
    let open_arr = Type::array(any_elem);
    let TypeKind::Infer(int1_var) = int1.kind() else {
        panic!("expected infer var");
    };
    let err = left_table
        .unify_use_normalizing(
            pair(int2, int1),
            pair(Type::STRING, open_arr),
            at(10),
            |_| None,
        )
        .expect_err("`?int = [?any]` should fail immediately");
    assert_eq!(err.map(|c| (c.var, c.ty)), Some((int1_var, open_arr)));

    let mut right_table = Table::default();
    let r_int1 = right_table.fresh(Kind::Int, at(20));
    let r_int2 = right_table.fresh(Kind::Int, at(21));
    let r_any_elem = right_table.fresh(Kind::Any, at(22));
    let r_open_arr = Type::array(r_any_elem);
    let TypeKind::Infer(r_int1_var) = r_int1.kind() else {
        panic!("expected infer var");
    };
    let err = right_table
        .unify_use_normalizing(
            pair(Type::STRING, r_open_arr),
            pair(r_int2, r_int1),
            at(30),
            |_| None,
        )
        .expect_err("`[?any] = ?int` should fail immediately");
    assert_eq!(err.map(|c| (c.var, c.ty)), Some((r_int1_var, r_open_arr)));
}

#[test]
fn unify_wake_steps_should_scale_linearly_on_staggered_shared_assoc_waves() {
    // `k` copies of `Wide<?t_0..t_{k-1}>.Item` paired with `bool` beside a `k`-wave chain
    // binding one `?t_j` per wave.
    let wide_id = tir::StructId(0);
    let lots_id = tir::StructId(1);
    let pair_id = tir::StructId(2);
    let i_wide = tir::InterfaceId(0);
    let i_chain = tir::InterfaceId(1);
    let wide = |xs: &[Type]| Type::intern(TypeKind::Struct(wide_id, TypeArgs::intern(xs)));
    let lots = |xs: &[Type]| Type::intern(TypeKind::Struct(lots_id, TypeArgs::intern(xs)));
    let pair = |a, b| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[a, b])));
    let tag = |j: usize| Type::intern(TypeKind::Struct(tir::StructId(10 + j), TypeArgs::NONE));
    let assoc = |base, iface| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, 0));

    let measure = |k: usize| -> (usize, usize) {
        let mut table = Table::default();
        let t_vars: Vec<Type> = (0..k).map(|j| table.fresh(Kind::Any, at(j))).collect();
        let c_vars: Vec<Type> = (0..k).map(|j| table.fresh(Kind::Any, at(k + j))).collect();
        let wide_open = wide(&t_vars);
        let wide_closed = wide(&vec![Type::I64; k]);
        let shared_assoc = assoc(wide_open, i_wide);

        let mut left_fields = Vec::with_capacity(2 * k + 1);
        let mut right_fields = Vec::with_capacity(2 * k + 1);
        // Index 0 pops last (LIFO), binding `?c_0 = Tag(0)` after every waiter defers.
        left_fields.push(c_vars[0]);
        right_fields.push(tag(0));
        for j in 0..k {
            left_fields.push(assoc(c_vars[j], i_chain));
            if j + 1 < k {
                right_fields.push(pair(t_vars[j], c_vars[j + 1]));
            } else {
                right_fields.push(pair(t_vars[j], Type::I64));
            }
        }
        for _ in 0..k {
            left_fields.push(shared_assoc);
            right_fields.push(Type::BOOL);
        }
        let left = lots(&left_fields);
        let right = lots(&right_fields);

        UNIFY_WAKE_STEPS.set(0);
        UNIFY_ASSOC_STEPS.set(0);
        let res = table.unify_use_normalizing(left, right, at(3 * k), |ty| {
            if ty == assoc(wide_closed, i_wide) {
                return Some(Type::BOOL);
            }
            if let TypeKind::Assoc(base, iface, _, 0) = ty.kind()
                && iface == i_chain
                && let TypeKind::Struct(tir::StructId(id), _) = base.kind()
                && id >= 10
                && id - 10 < k
            {
                let j = id - 10;
                return Some(if j + 1 < k {
                    pair(Type::I64, tag(j + 1))
                } else {
                    pair(Type::I64, Type::I64)
                });
            }
            None
        });
        assert!(res.is_ok(), "k={k}: {res:?}");
        assert_eq!(table.resolve(t_vars[k - 1]), Type::I64);
        (UNIFY_WAKE_STEPS.get(), UNIFY_ASSOC_STEPS.get())
    };

    let ((w20, a20), (w40, a40), (w60, a60)) = (measure(20), measure(40), measure(60));
    crate::mir::tests::assert_near_linear_for(
        "staggered shared assoc waves (wake): ",
        w20,
        w40,
        w60,
    );
    crate::mir::tests::assert_near_linear_for(
        "staggered shared assoc waves (assoc): ",
        a20,
        a40,
        a60,
    );
}

#[test]
fn unify_wake_steps_should_scale_linearly_on_distinct_assocs_sharing_multi_root_base() {
    // `m` distinct associated items `0..m` sharing one `Big<?u_0..u_{m-1}>` base, measured
    // under both 1-pass batch binding and `m`-wave staggered binding.
    let big_id = tir::StructId(0);
    let lots_id = tir::StructId(1);
    let pair_id = tir::StructId(2);
    let i_big = tir::InterfaceId(0);
    let i_chain = tir::InterfaceId(1);
    let big = |xs: &[Type]| Type::intern(TypeKind::Struct(big_id, TypeArgs::intern(xs)));
    let lots = |xs: &[Type]| Type::intern(TypeKind::Struct(lots_id, TypeArgs::intern(xs)));
    let pair = |a, b| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[a, b])));
    let tag = |j: usize| Type::intern(TypeKind::Struct(tir::StructId(10 + j), TypeArgs::NONE));
    let assoc_k = |base, k: u32| Type::intern(TypeKind::Assoc(base, i_big, TypeArgs::NONE, k));
    let assoc_chain = |base| Type::intern(TypeKind::Assoc(base, i_chain, TypeArgs::NONE, 0));

    let measure = |m: usize, staggered: bool| -> usize {
        let mut table = Table::default();
        let u_vars: Vec<Type> = (0..m).map(|j| table.fresh(Kind::Any, at(j))).collect();
        let big_open = big(&u_vars);
        let big_closed = big(&vec![Type::I64; m]);

        let mut left_fields = Vec::with_capacity(2 * m + 1);
        let mut right_fields = Vec::with_capacity(2 * m + 1);
        if staggered {
            let c_vars: Vec<Type> = (0..m).map(|j| table.fresh(Kind::Any, at(m + j))).collect();
            left_fields.push(c_vars[0]);
            right_fields.push(tag(0));
            for j in 0..m {
                left_fields.push(assoc_chain(c_vars[j]));
                if j + 1 < m {
                    right_fields.push(pair(u_vars[j], c_vars[j + 1]));
                } else {
                    right_fields.push(pair(u_vars[j], Type::I64));
                }
            }
        } else {
            for &u in &u_vars {
                left_fields.push(u);
                right_fields.push(Type::I64);
            }
        }
        for item in 0..m {
            left_fields.push(assoc_k(big_open, u32::try_from(item).unwrap()));
            right_fields.push(Type::BOOL);
        }
        let left = lots(&left_fields);
        let right = lots(&right_fields);

        UNIFY_WAKE_STEPS.set(0);
        let res = table.unify_use_normalizing(left, right, at(3 * m), |ty| {
            if let TypeKind::Assoc(base, iface, _, _) = ty.kind() {
                if iface == i_big && base == big_closed {
                    return Some(Type::BOOL);
                }
                if iface == i_chain
                    && let TypeKind::Struct(tir::StructId(id), _) = base.kind()
                    && id >= 10
                    && id - 10 < m
                {
                    let j = id - 10;
                    return Some(if j + 1 < m {
                        pair(Type::I64, tag(j + 1))
                    } else {
                        pair(Type::I64, Type::I64)
                    });
                }
            }
            None
        });
        assert!(res.is_ok(), "m={m}, staggered={staggered}: {res:?}");
        assert_eq!(table.resolve(u_vars[m - 1]), Type::I64);
        UNIFY_WAKE_STEPS.get()
    };

    let (b20, b40, b60) = (measure(20, false), measure(40, false), measure(60, false));
    crate::mir::tests::assert_near_linear_for(
        "distinct assocs sharing multi-root base (batch): ",
        b20,
        b40,
        b60,
    );
    let (s20, s40, s60) = (measure(20, true), measure(40, true), measure(60, true));
    crate::mir::tests::assert_near_linear_for(
        "distinct assocs sharing multi-root base (staggered): ",
        s20,
        s40,
        s60,
    );
}

#[test]
fn unify_use_normalizing_should_resolve_prebound_closed_assoc_returned_by_normalize() {
    // When `normalize` returns `Assoc(?u, I1)` and `?u` is already bound to closed `B`,
    // `normalize_assoc_side` must loop until it resolves `?u` and normalizes `Assoc(B, I1)`.
    let a_ty = Type::intern(TypeKind::Struct(tir::StructId(0), TypeArgs::NONE));
    let b_ty = Type::intern(TypeKind::Struct(tir::StructId(1), TypeArgs::NONE));
    let i0 = tir::InterfaceId(0);
    let i1 = tir::InterfaceId(1);
    let assoc0 = |base| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::NONE, 0));
    let assoc1 = |base| Type::intern(TypeKind::Assoc(base, i1, TypeArgs::NONE, 0));

    let mut table = Table::default();
    let u = table.fresh(Kind::Any, at(0));
    assert!(table.unify(u, b_ty).is_some());
    let norm = |ty: Type| {
        if ty == assoc0(a_ty) {
            Some(assoc1(u))
        } else if ty == assoc1(b_ty) {
            Some(Type::STRING)
        } else {
            None
        }
    };
    assert!(
        table
            .unify_use_normalizing(assoc0(a_ty), Type::STRING, at(1), norm)
            .is_ok()
    );
}

#[test]
fn drop_held_ranges_should_drop_disjoint_ranges_and_keep_gaps_and_tail() {
    let mut table = Table::default();
    assert!(table.drop_held_ranges(&[]).is_empty());

    for i in 0..6usize {
        let span = Span::new(i * 10, i * 10 + 5);
        table.hold(
            span,
            Type::I64,
            Ok(tir::Expr::placeholder(Type::I64, span, false, false)),
        );
    }
    // Drop [1..2] and [3..4], keeping prefix [0], gap [2], and two tail entries [4, 5].
    DROP_HELD_STEPS.set(0);
    let dropped = table.drop_held_ranges(&[1..2, 3..4]);
    assert_eq!(DROP_HELD_STEPS.get(), 5);
    assert_eq!(
        dropped.iter().map(|h| h.at.start()).collect::<Vec<_>>(),
        vec![10, 30]
    );
    assert_eq!(
        table.held.iter().map(|h| h.at.start()).collect::<Vec<_>>(),
        vec![0, 20, 40, 50]
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "checks every Table mutator that keeps held_index synchronized"
)]
fn held_index_should_stay_synced_across_table_mutations() {
    let mut table = Table::default();
    let mk_expr = |n: i128, s: usize| Ok(tir::Expr::new(ExprKind::Int(n), Type::I64, at(s)));

    // 1. fresh_held_id, hold_with_id, held_value, held_expr_mut
    let id0 = table.fresh_held_id();
    let id1 = table.fresh_held_id();
    let id2 = table.fresh_held_id();
    let id3 = table.fresh_held_id();
    assert_eq!((id0, id1, id2, id3), (0, 1, 2, 3));

    table.hold_with_id(id0, Span::new(0, 5), Type::I64, mk_expr(10, 0));
    table.hold_with_id(id1, Span::new(10, 15), Type::I64, mk_expr(20, 10));
    table.hold_with_id(id2, Span::new(20, 25), Type::I64, mk_expr(30, 20));
    assert!(table.held_value(id0).is_some_and(Result::is_ok));
    assert!(table.held_value(id3).is_none());
    *table
        .held_expr_mut(id1)
        .expect("live held argument should be mutable") =
        tir::Expr::new(ExprKind::Int(25), Type::I64, at(10));
    assert!(matches!(
        table.held_value(id1),
        Some(Ok(tir::Expr {
            kind: ExprKind::Int(25),
            ..
        }))
    ));

    // 2. Undo::Held rollback removes the rolled-back ID and keeps earlier entries indexed.
    let snap = table.snapshot();
    table.hold_with_id(id3, Span::new(30, 35), Type::I64, mk_expr(40, 30));
    assert!(table.held_value(id3).is_some());
    table.rollback(snap);
    assert!(table.held_value(id3).is_none());
    assert!(table.held_value(id2).is_some());

    // 3. drop_held_ranges removes dropped IDs and reindexes kept entries.
    let dropped = table.drop_held_ranges(std::slice::from_ref(&(0..1)));
    assert_eq!(dropped.len(), 1);
    assert_eq!(dropped[0].id, id0);
    assert!(table.held_value(id0).is_none());
    assert!(matches!(
        table.held_value(id1),
        Some(Ok(tir::Expr {
            kind: ExprKind::Int(25),
            ..
        }))
    ));
    assert!(matches!(
        table.held_value(id2),
        Some(Ok(tir::Expr {
            kind: ExprKind::Int(30),
            ..
        }))
    ));

    // 4. take_held_ready removes Ready/Drop entries and reindexes Wait entries; rehold keeps ID.
    let id4 = table.fresh_held_id();
    let id5 = table.fresh_held_id();
    table.hold_with_id(id4, Span::new(40, 45), Type::BOOL, mk_expr(50, 40));
    table.hold_with_id(id5, Span::new(50, 55), Type::STRING, mk_expr(60, 50));
    let (ready, drop_batch) = table.take_held_ready(None, |_, ty| {
        if ty == Type::BOOL {
            HeldReady::Drop
        } else if ty == Type::STRING {
            HeldReady::Wait
        } else {
            HeldReady::Ready(ty)
        }
    });
    assert_eq!(ready.len(), 2);
    assert_eq!(drop_batch.len(), 1);
    assert_eq!(drop_batch[0].id, id4);
    assert!(table.held_value(id1).is_none());
    assert!(table.held_value(id2).is_none());
    assert!(table.held_value(id4).is_none());
    assert!(matches!(
        table.held_value(id5),
        Some(Ok(tir::Expr {
            kind: ExprKind::Int(60),
            ..
        }))
    ));

    let mut ready_iter = ready.into_iter();
    let kept1 = ready_iter.next().expect("first ready entry should exist");
    let kept2 = ready_iter.next().expect("second ready entry should exist");
    table.rehold(kept1);
    table.rehold(kept2);
    assert!(matches!(
        table.held_value(id1),
        Some(Ok(tir::Expr {
            kind: ExprKind::Int(25),
            ..
        }))
    ));
    assert!(matches!(
        table.held_value(id2),
        Some(Ok(tir::Expr {
            kind: ExprKind::Int(30),
            ..
        }))
    ));

    // 5. drain_held clears the index; restore_held rebuilds it.
    let drained = table.drain_held();
    assert_eq!(drained.len(), 3);
    assert!(table.held_value(id1).is_none());
    assert!(table.held_value(id2).is_none());
    assert!(table.held_value(id5).is_none());
    table.restore_held(drained);
    assert!(matches!(
        table.held_value(id5),
        Some(Ok(tir::Expr {
            kind: ExprKind::Int(60),
            ..
        }))
    ));
    assert!(matches!(
        table.held_value(id1),
        Some(Ok(tir::Expr {
            kind: ExprKind::Int(25),
            ..
        }))
    ));
    assert!(matches!(
        table.held_value(id2),
        Some(Ok(tir::Expr {
            kind: ExprKind::Int(30),
            ..
        }))
    ));
}

#[test]
fn unify_use_normalizing_should_handle_prebound_open_and_duplicate_dag_children() {
    let tuple_id = tir::StructId(0);
    let pair_id = tir::StructId(1);
    let box_id = tir::StructId(2);
    let a_ty = Type::intern(TypeKind::Struct(tir::StructId(3), TypeArgs::NONE));
    let b_ty = Type::intern(TypeKind::Struct(tir::StructId(4), TypeArgs::NONE));
    let i0 = tir::InterfaceId(0);
    let i1 = tir::InterfaceId(1);
    let tuple = |xs: &[Type]| Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(xs)));
    let pair = |x, y| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[x, y])));
    let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
    let assoc0 = |base| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::NONE, 0));
    let assoc1 = |base| Type::intern(TypeKind::Assoc(base, i1, TypeArgs::NONE, 0));

    // 1. Pre-bound open `?u = Box<?v>` returned by `normalize`: `?v = B` must wake `Assoc`.
    let mut table = Table::default();
    let outer = table.fresh(Kind::Any, at(0));
    let inner = table.fresh(Kind::Any, at(1));
    assert!(table.unify(outer, boxed(inner)).is_some());
    let left = tuple(&[inner, assoc0(a_ty)]);
    let right = tuple(&[b_ty, Type::STRING]);
    let norm_prebound = |ty: Type| {
        if ty == assoc0(a_ty) {
            Some(assoc1(outer))
        } else if ty == assoc1(boxed(b_ty)) {
            Some(Type::STRING)
        } else {
            None
        }
    };
    assert!(
        table
            .unify_use_normalizing(left, right, at(2), norm_prebound)
            .is_ok()
    );
    assert_eq!(table.resolve(inner), b_ty);

    // 2. Duplicate `Infer` child `Pair<?x, ?x>`, duplicate compound `Pair<Box<?x>, Box<?x>>`,
    // `Array`, `Optional`, and closed child `Pair<i64, ?x>`.
    let mut table = Table::default();
    let var = table.fresh(Kind::Any, at(10));
    let left = tuple(&[
        var,
        assoc0(pair(var, var)),
        assoc0(pair(boxed(var), boxed(var))),
        assoc0(Type::array(var)),
        assoc0(Type::optional(var)),
        assoc0(pair(Type::I64, var)),
    ]);
    let right = tuple(&[
        Type::I64,
        Type::STRING,
        Type::STRING,
        Type::STRING,
        Type::STRING,
        Type::STRING,
    ]);
    let norm_dups = |ty: Type| {
        if ty == assoc0(pair(Type::I64, Type::I64))
            || ty == assoc0(pair(boxed(Type::I64), boxed(Type::I64)))
            || ty == assoc0(Type::array(Type::I64))
            || ty == assoc0(Type::optional(Type::I64))
        {
            Some(Type::STRING)
        } else {
            None
        }
    };
    assert!(
        table
            .unify_use_normalizing(left, right, at(11), norm_dups)
            .is_ok()
    );
}

#[test]
fn unify_use_normalizing_should_handle_sibling_binds_and_union_dups() {
    let tuple_id = tir::StructId(0);
    let pair_id = tir::StructId(1);
    let box_id = tir::StructId(2);
    let a_ty = Type::intern(TypeKind::Struct(tir::StructId(3), TypeArgs::NONE));
    let i0 = tir::InterfaceId(0);
    let i1 = tir::InterfaceId(1);
    let tuple = |xs: &[Type]| Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(xs)));
    let pair = |x, y| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[x, y])));
    let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
    let assoc0 = |base| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::NONE, 0));
    let assoc1 = |base| Type::intern(TypeKind::Assoc(base, i1, TypeArgs::NONE, 0));

    // Two sibling binds `?left = Box<?shared>` and `?right = Box<?shared>` in Wave 1, then
    // `?shared = i64` in Wave 2.
    let mut table = Table::default();
    let v_left = table.fresh(Kind::Any, at(20));
    let v_right = table.fresh(Kind::Any, at(21));
    let shared = table.fresh(Kind::Any, at(22));
    let other = table.fresh(Kind::Any, at(23));
    let gate = table.fresh(Kind::Any, at(24));
    let left = tuple(&[
        gate,
        v_left,
        v_right,
        assoc1(gate),
        assoc0(pair(v_left, v_right)),
        assoc0(pair(boxed(other), shared)),
    ]);
    let right = tuple(&[
        a_ty,
        boxed(shared),
        boxed(shared),
        pair(shared, other),
        Type::STRING,
        Type::BOOL,
    ]);
    let sibling_hits = Cell::new(0usize);
    let norm_sibling = |ty: Type| {
        if ty == assoc1(a_ty) {
            Some(pair(Type::I64, Type::I64))
        } else if ty == assoc0(pair(boxed(Type::I64), boxed(Type::I64))) {
            sibling_hits.set(sibling_hits.get() + 1);
            Some(Type::STRING)
        } else if ty == assoc0(pair(boxed(Type::I64), Type::I64)) {
            Some(Type::BOOL)
        } else {
            None
        }
    };
    assert!(
        table
            .unify_use_normalizing(left, right, at(25), norm_sibling)
            .is_ok()
    );
    assert_eq!(table.resolve(shared), Type::I64);
    assert_eq!(table.resolve(other), Type::I64);
    // Phase 1 must close `Pair` directly without falling back to Phase 2.
    assert_eq!(sibling_hits.get(), 1);

    // Union duplicate-child decrement: `Pair<?x, ?y>.Item` with `?x == ?y`, then `?y = i64`.
    let mut table = Table::default();
    let u_lhs = table.fresh(Kind::Any, at(30));
    let u_rhs = table.fresh(Kind::Any, at(31));
    let gate = table.fresh(Kind::Any, at(32));
    let left = tuple(&[gate, u_lhs, assoc1(gate), assoc0(pair(u_lhs, u_rhs))]);
    let right = tuple(&[a_ty, u_rhs, boxed(u_rhs), Type::STRING]);
    let union_hits = Cell::new(0usize);
    let norm_union_dup = |ty: Type| {
        if ty == assoc1(a_ty) {
            Some(boxed(Type::I64))
        } else if ty == assoc0(pair(Type::I64, Type::I64)) {
            union_hits.set(union_hits.get() + 1);
            Some(Type::STRING)
        } else {
            None
        }
    };
    assert!(
        table
            .unify_use_normalizing(left, right, at(33), norm_union_dup)
            .is_ok()
    );
    assert_eq!(table.resolve(u_lhs), Type::I64);
    assert_eq!(union_hits.get(), 1);
}

#[test]
fn unify_use_normalizing_should_handle_param_narrowing_and_partial_closes() {
    let tuple_id = tir::StructId(0);
    let pair_id = tir::StructId(1);
    let box_id = tir::StructId(2);
    let a_ty = Type::intern(TypeKind::Struct(tir::StructId(3), TypeArgs::NONE));
    let i0 = tir::InterfaceId(0);
    let i1 = tir::InterfaceId(1);
    let tuple = |xs: &[Type]| Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(xs)));
    let pair = |x, y| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[x, y])));
    let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
    let assoc0 = |base| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::NONE, 0));
    let assoc1 = |base| Type::intern(TypeKind::Assoc(base, i1, TypeArgs::NONE, 0));

    // Closed non-normalizable `Param(U)` paired with open `Assoc(?rhs, I0)` re-defers under
    // narrowed key `(None, Some(Assoc(?rhs, I0)))` and settles in Wave 2.
    let param_u = Type::intern(TypeKind::Param(Symbol::intern("U"), 0));
    let mut table = Table::default();
    let p_lhs = table.fresh(Kind::Any, at(40));
    let p_rhs = table.fresh(Kind::Any, at(41));
    let gate = table.fresh(Kind::Any, at(42));
    let left = tuple(&[gate, p_lhs, assoc1(gate), assoc0(p_lhs)]);
    let right = tuple(&[a_ty, param_u, boxed(p_rhs), assoc0(p_rhs)]);
    let norm_param = |ty: Type| (ty == assoc1(a_ty)).then_some(boxed(param_u));
    assert!(
        table
            .unify_use_normalizing(left, right, at(43), norm_param)
            .is_ok()
    );
    assert_eq!(table.resolve(p_rhs), param_u);

    // Intermediate `Box<?first>` closes in Wave 1 while sibling `?second` stays open until
    // Wave 2.
    let mut table = Table::default();
    let first = table.fresh(Kind::Any, at(50));
    let second = table.fresh(Kind::Any, at(51));
    let gate = table.fresh(Kind::Any, at(52));
    let left = tuple(&[
        gate,
        first,
        assoc1(gate),
        assoc0(pair(boxed(first), second)),
    ]);
    let right = tuple(&[a_ty, Type::I64, boxed(second), Type::STRING]);
    let norm_partial_close = |ty: Type| {
        if ty == assoc1(a_ty) {
            Some(boxed(Type::I64))
        } else if ty == assoc0(pair(boxed(Type::I64), Type::I64)) {
            Some(Type::STRING)
        } else {
            None
        }
    };
    assert!(
        table
            .unify_use_normalizing(left, right, at(53), norm_partial_close)
            .is_ok()
    );
    assert_eq!(table.resolve(second), Type::I64);
}

#[test]
fn unify_use_normalizing_should_wake_partial_conformance_and_diamond_in_phase_two() {
    let tuple_id = tir::StructId(0);
    let pair_id = tir::StructId(1);
    let box_id = tir::StructId(2);
    let i0 = tir::InterfaceId(0);
    let i1 = tir::InterfaceId(1);
    let tuple = |xs: &[Type]| Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(xs)));
    let pair = |x, y| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[x, y])));
    let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
    let assoc0 = |base| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::NONE, 0));
    let assoc1 = |base| Type::intern(TypeKind::Assoc(base, i1, TypeArgs::NONE, 0));

    // 1. Partial conformance on left side (`Pair<?first, i64>.Item -> string`) and right side
    // (`(string, Pair<i64, ?second>.Item)`), plus multi-hop BFS `Assoc(Box<Pair<...>>)`.
    let mut table = Table::default();
    let first = table.fresh(Kind::Any, at(0));
    let second = table.fresh(Kind::Any, at(1));
    let left = tuple(&[
        first,
        assoc0(pair(first, second)),
        Type::STRING,
        assoc0(boxed(pair(first, second))),
    ]);
    let right = tuple(&[
        Type::I64,
        Type::STRING,
        assoc0(pair(first, second)),
        Type::BOOL,
    ]);
    let norm_partial = |ty: Type| match ty.kind() {
        TypeKind::Assoc(base, iface, _, 0) if iface == i0 => match base.kind() {
            TypeKind::Struct(id, args)
                if id == pair_id && args.get().first() == Some(&Type::I64) =>
            {
                Some(Type::STRING)
            }
            TypeKind::Struct(id, args) if id == box_id => {
                if let TypeKind::Struct(inner_id, inner_args) = args.get()[0].kind()
                    && inner_id == pair_id
                    && inner_args.get().first() == Some(&Type::I64)
                {
                    Some(Type::BOOL)
                } else {
                    None
                }
            }
            _ => None,
        },
        _ => None,
    };
    assert!(
        table
            .unify_use_normalizing(left, right, at(2), norm_partial)
            .is_ok()
    );

    // 2. Diamond upward BFS dedup: both `Box<?lhs>` and `Box<?rhs>` are dirty and share
    // `Pair<Box<?lhs>, Box<?rhs>>`, so `visited.insert(parent)` hits both true and false.
    let mut table = Table::default();
    let d_lhs = table.fresh(Kind::Any, at(10));
    let d_rhs = table.fresh(Kind::Any, at(11));
    let d_inner1 = table.fresh(Kind::Any, at(12));
    let d_inner2 = table.fresh(Kind::Any, at(13));
    let left = tuple(&[d_lhs, d_rhs, assoc0(pair(boxed(d_lhs), boxed(d_rhs)))]);
    let right = tuple(&[boxed(d_inner1), boxed(d_inner2), Type::STRING]);
    let norm_diamond = |ty: Type| {
        (ty == assoc0(pair(boxed(boxed(d_inner1)), boxed(boxed(d_inner2))))).then_some(Type::STRING)
    };
    assert!(
        table
            .unify_use_normalizing(left, right, at(14), norm_diamond)
            .is_ok()
    );

    // 3. Settled 2-sided key whose open right side later becomes dirty in Phase 2 exercises
    // `key_waiters.contains_key(&key) == false`.
    let mut table = Table::default();
    let s_left = table.fresh(Kind::Any, at(20));
    let s_mid = table.fresh(Kind::Any, at(21));
    let s_open = table.fresh(Kind::Any, at(22));
    let gate = table.fresh(Kind::Any, at(23));
    let left = tuple(&[gate, s_left, assoc1(gate), assoc0(s_left)]);
    let right = tuple(&[
        Type::I64,
        Type::I64,
        boxed(s_mid),
        assoc0(pair(s_mid, s_open)),
    ]);
    let norm_settled = |ty: Type| {
        if ty == assoc1(Type::I64) {
            Some(boxed(Type::I64))
        } else if ty == assoc0(Type::I64) || ty == assoc0(pair(s_mid, s_open)) {
            Some(Type::STRING)
        } else {
            None
        }
    };
    assert!(
        table
            .unify_use_normalizing(left, right, at(24), norm_settled)
            .is_ok()
    );
}

#[test]
fn unify_use_normalizing_should_handle_phase_two_identity_occurs_and_union_eq() {
    let tuple_id = tir::StructId(0);
    let pair_id = tir::StructId(1);
    let box_id = tir::StructId(2);
    let i0 = tir::InterfaceId(0);
    let tuple = |xs: &[Type]| Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(xs)));
    let pair = |x, y| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[x, y])));
    let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
    let assoc0 = |base| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::NONE, 0));

    // 1. Identity guard in both `normalize_assoc_side` and Phase 2: `normalize(rl) == Some(rl)`
    // must terminate with `Err` instead of looping.
    let mut table = Table::default();
    let id_lhs = table.fresh(Kind::Any, at(30));
    let id_rhs = table.fresh(Kind::Any, at(31));
    let left = tuple(&[id_lhs, assoc0(pair(id_lhs, id_rhs))]);
    let right = tuple(&[Type::I64, Type::STRING]);
    assert!(
        table
            .unify_use_normalizing(left, right, at(32), Some)
            .is_err()
    );

    // 2. Occurs-check deferral `(?rec, Assoc(Box<?rec>, I0))` settled by `?rec = Pair<i64, ?y>`
    // in Phase 2 via partial conformance on `Box<Pair<i64, ?y>>`.
    let mut table = Table::default();
    let rec = table.fresh(Kind::Any, at(40));
    let elem = table.fresh(Kind::Any, at(41));
    let left = tuple(&[rec, rec]);
    let right = tuple(&[pair(Type::I64, elem), assoc0(boxed(rec))]);
    let norm_occurs = |ty: Type| {
        (ty == assoc0(boxed(pair(Type::I64, elem)))).then_some(pair(Type::I64, Type::STRING))
    };
    assert!(
        table
            .unify_use_normalizing(left, right, at(42), norm_occurs)
            .is_ok()
    );
    assert_eq!(table.resolve(elem), Type::STRING);

    // 3. Union equality `(?lhs.Item, ?rhs.Item)` settled by `?lhs == ?rhs` in Phase 2.
    let mut table = Table::default();
    let eq_lhs = table.fresh(Kind::Any, at(50));
    let eq_rhs = table.fresh(Kind::Any, at(51));
    let left = tuple(&[eq_lhs, assoc0(eq_lhs)]);
    let right = tuple(&[eq_rhs, assoc0(eq_rhs)]);
    assert!(
        table
            .unify_use_normalizing(left, right, at(52), |_| None)
            .is_ok()
    );

    // 4. No-progress Phase 2 on 2-sided key `(Assoc(?lhs, I0), Assoc(?rhs, I0))` where `?lhs`
    // unions with unrelated `?other`: `resolve(l) != resolve(r)` leaves the pair deferred.
    let mut table = Table::default();
    let np_lhs = table.fresh(Kind::Any, at(60));
    let np_rhs = table.fresh(Kind::Any, at(61));
    let np_other = table.fresh(Kind::Any, at(62));
    let left = tuple(&[np_lhs, assoc0(np_lhs)]);
    let right = tuple(&[np_other, assoc0(np_rhs)]);
    assert!(
        table
            .unify_use_normalizing(left, right, at(63), |_| None)
            .is_err()
    );
}

#[test]
fn unify_should_cover_assoc_wild_left_non_phase2_fn_arity_done_and_final_wake() {
    use crate::ast::ParamMode;

    let i0 = tir::InterfaceId(0);
    let pair_id = tir::StructId(0);
    let pair = |a, b| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[a, b])));
    let assoc0 = |base| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::NONE, 0));

    // 1. `ASSOC_WILD` on the left side (`L68`, `L598`).
    let mut table = Table::default();
    assert!(
        table
            .unify_use_with(
                Type::array(Type::assoc_wild()),
                Type::array(Type::I64),
                at(0),
                |_| None,
                |_, _, _| false
            )
            .is_ok()
    );

    // 2. Defer without Phase-2 watch (`can_normalize_open = false`), then union and bind.
    // Plus defer with Phase-2 watch on `Assoc(v_base, I, [v_arg])` and bind `v_arg` (`L359`).
    let mut table = Table::default();
    let v1 = table.fresh(Kind::Any, at(1));
    let v2 = table.fresh(Kind::Any, at(2));
    let v3 = table.fresh(Kind::Any, at(3));
    let left = Type::intern(TypeKind::Struct(
        pair_id,
        TypeArgs::intern(&[v1, v1, assoc0(v1)]),
    ));
    let right = Type::intern(TypeKind::Struct(
        pair_id,
        TypeArgs::intern(&[Type::array(v3), v2, Type::I64]),
    ));
    drop(table.unify_use_with(left, right, at(4), |_| None, |_, _, _| false));

    let mut table = Table::default();
    let v_base = table.fresh(Kind::Any, at(5));
    let v_arg = table.fresh(Kind::Any, at(6));
    let v_arr_elem = table.fresh(Kind::Any, at(7));
    let assoc_with_arg = Type::intern(TypeKind::Assoc(v_base, i0, TypeArgs::intern(&[v_arg]), 0));
    drop(table.unify_use_with(
        pair(v_arg, assoc_with_arg),
        pair(Type::array(v_arr_elem), Type::I64),
        at(8),
        |_| None,
        |_, _, _| true,
    ));

    // 3. Function unification with same modes / differing arity (`L671`).
    let mut table = Table::default();
    let ret_v = table.fresh(Kind::Any, at(9));
    let fn1 = Type::function(&[Type::I64], ret_v, &[ParamMode::Plain]);
    let fn2 = Type::function(
        &[Type::I64, Type::I64],
        ret_v,
        &[ParamMode::Plain, ParamMode::Plain],
    );
    assert!(table.unify(fn1, fn2).is_none());

    // 4. `rewatch_any_to_int` and `wake` skipping `ob.done` and stale `ob.at != root`.
    let mut table = Table::default();
    let a = table.fresh(Kind::Any, at(10));
    let b = table.fresh(Kind::Any, at(11));
    let int_v = table.fresh(Kind::Int, at(12));
    table.obligation(a, ObligationId(0));
    table.mark_obligation_done(0);
    table.obligation(pair(a, b), ObligationId(1));
    assert!(table.unify(a, int_v).is_some());
    assert!(table.unify(int_v, Type::I64).is_some());

    // 5. Conflicted root unified against `Array(ASSOC_WILD)` (`L881`).
    let mut table = Table::default();
    let c_var = table.fresh(Kind::Int, at(13));
    drop(table.unify_use(c_var, Type::STRING, at(14)));
    drop(table.unify_use_with(
        c_var,
        Type::array(Type::assoc_wild()),
        at(15),
        |_| None,
        |_, _, _| false,
    ));

    // 6. `set_track_final(true)` + `wake` moving obligation to another `Any` var (`L1005`).
    let mut table = Table::default();
    table.set_track_final(true);
    let fa = table.fresh(Kind::Any, at(16));
    let fb = table.fresh(Kind::Any, at(17));
    table.obligation(pair(fa, fb), ObligationId(2));
    assert!(table.unify(fa, Type::I64).is_some());
    drop(table.take_final_events());
    table.set_track_final(false);
}

#[test]
fn obligation_root_cursor_should_scale_linearly_on_any_to_int_transitions_and_restore_on_rollback()
{
    let i0 = tir::InterfaceId(0);
    let box_id = tir::StructId(0);
    let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));

    let measure = |n: usize| {
        let mut table = Table::default();
        let args: Vec<Type> = (0..n).map(|i| table.fresh(Kind::Any, at(i))).collect();
        let assoc = Type::intern(TypeKind::Assoc(Type::I64, i0, TypeArgs::intern(&args), 0));
        OBLIGATION_ROOT_VISITS.set(0);
        let snap = table.snapshot();
        table.obligation(assoc, ObligationId(0));
        drop(table.keep(snap));
        for (i, &arg) in args.iter().rev().enumerate() {
            let prev_at = table.obligations[0].at;
            let int_var = table.fresh(Kind::Int, at(1000 + i));
            assert!(table.unify(arg, int_var).is_some());
            if i + 1 < n {
                assert_ne!(
                    table.obligations[0].at, prev_at,
                    "step {i} should move the watched root"
                );
            }
        }
        OBLIGATION_ROOT_VISITS.get()
    };
    crate::mir::tests::assert_near_linear_for_at(
        "obligation root visits on Any->Int transitions: ",
        16,
        measure,
    );

    // Snapshot/rollback control: cursors and `at` restore cleanly.
    let mut table = Table::default();
    let a0 = table.fresh(Kind::Any, at(0));
    let a1 = table.fresh(Kind::Any, at(1));
    let int_arg = table.fresh(Kind::Int, at(2));
    let assoc = Type::intern(TypeKind::Assoc(
        Type::I64,
        i0,
        TypeArgs::intern(&[a0, a1, int_arg]),
        0,
    ));
    let snap0 = table.snapshot();
    table.obligation(assoc, ObligationId(0));
    drop(table.keep(snap0));
    let before_at = table.obligations[0].at;
    let before_any = table.obligations[0].any_cursor;
    let before_int = table.obligations[0].int_cursor;
    let before_dirty = table.obligations[0].dirty_any;
    let before_roots = table.obligations[0].roots.clone();

    let snap = table.snapshot();
    let int0 = table.fresh(Kind::Int, at(10));
    assert!(table.unify(a0, int0).is_some());
    let nested_b = table.fresh(Kind::Any, at(11));
    assert!(table.unify(a1, boxed(nested_b)).is_some());
    table.rollback(snap);

    assert_eq!(table.obligations[0].at, before_at);
    assert_eq!(table.obligations[0].any_cursor, before_any);
    assert_eq!(table.obligations[0].int_cursor, before_int);
    assert_eq!(table.obligations[0].dirty_any, before_dirty);
    assert_eq!(table.obligations[0].roots, before_roots);

    // `dirty_any` refill: binding a watched `Any` to `Box<?b?>` refills and watches `?b?`
    // before falling back to `int_arg`.
    let inner_b = table.fresh(Kind::Any, at(20));
    let TypeKind::Infer(inner_id) = inner_b.kind() else {
        unreachable!("fresh should return Infer");
    };
    assert!(table.unify(a0, boxed(inner_b)).is_some());
    assert!(table.unify(a1, Type::I64).is_some());
    assert_eq!(table.obligations[0].at, table.find(inner_id.0));
    assert!(!table.is_open_int(table.obligations[0].at));
}

#[test]
fn held_watch_should_wake_when_watched_root_unions_as_smaller_set_and_rolls_back() {
    let mut table = Table::default();
    // Build a larger `Int` set (`size == 2`) and a smaller `Any` watched root (`size == 1`).
    let big_int1 = table.fresh(Kind::Int, at(0));
    let big_int2 = table.fresh(Kind::Int, at(1));
    assert!(table.unify(big_int1, big_int2).is_some());
    let watched_any = table.fresh(Kind::Any, at(2));
    let TypeKind::Infer(watched_id) = watched_any.kind() else {
        unreachable!("fresh should return Infer");
    };
    let snap0 = table.snapshot();
    table.obligation(watched_any, ObligationId(0));
    drop(table.keep(snap0));

    table.set_track_final(true);
    assert!(table.unify(big_int1, watched_any).is_some());
    let events = table.take_final_events();
    assert!(
        events.bound.contains(&watched_id.0),
        "smaller watched Any root should appear in final_bound: {:?}",
        events.bound
    );
    assert!(
        events.int_woken.contains(&0),
        "obligation at smaller watched Any root should appear in int_woken: {:?}",
        events.int_woken
    );

    // Rolled-back union, bind, and obligation must leave all final-tracking vectors empty.
    let other_any = table.fresh(Kind::Any, at(3));
    let other_int = table.fresh(Kind::Int, at(4));
    let snap = table.snapshot();
    table.obligation(other_any, ObligationId(1));
    assert!(table.unify(other_any, other_int).is_some());
    assert!(table.unify(other_int, Type::I64).is_some());
    assert_ne!(table.final_bound, Vec::<u32>::new());
    assert_ne!(table.int_woken, Vec::<usize>::new());
    assert_ne!(table.final_done, Vec::<usize>::new());
    assert_ne!(table.final_added, Vec::<usize>::new());
    table.rollback(snap);
    assert_eq!(table.final_bound, Vec::<u32>::new());
    assert_eq!(table.int_woken, Vec::<usize>::new());
    assert_eq!(table.final_done, Vec::<usize>::new());
    assert_eq!(table.final_added, Vec::<usize>::new());
    assert_eq!(table.final_unions, Vec::<(u32, u32)>::new());
    table.set_track_final(false);
}

#[test]
fn obligation_rewatch_and_wake_should_handle_any_move_dirty_refill_cursors_rollback_and_int_woken()
{
    let i0 = tir::InterfaceId(0);
    let box_id = tir::StructId(0);
    let pair_id = tir::StructId(1);
    let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
    let pair = |x, y| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[x, y])));
    let root_of = |ty: Type| match ty.kind() {
        TypeKind::Infer(id) => id.0,
        _ => unreachable!("fresh should return Infer"),
    };

    // 1. `rewatch_any_to_int` moves obligation from `?a` to `?b` (`Undo::Move`) and rolls back.
    // `open_roots` pops args LIFO, so `[b, a]` visits `a` before `b`.
    let mut table = Table::default();
    let a = table.fresh(Kind::Any, at(0));
    let b = table.fresh(Kind::Any, at(1));
    let m = table.fresh(Kind::Int, at(2));
    let assoc = Type::intern(TypeKind::Assoc(Type::I64, i0, TypeArgs::intern(&[b, a]), 0));
    let snap0 = table.snapshot();
    table.obligation(assoc, ObligationId(0));
    drop(table.keep(snap0));
    assert_eq!(table.obligations[0].at, root_of(a));
    assert_eq!(table.obligations[0].any_cursor, 1);

    let snap = table.snapshot();
    assert!(table.unify(a, m).is_some());
    assert_eq!(table.obligations[0].at, root_of(b));
    assert_eq!(table.obligations[0].any_cursor, 2);
    table.rollback(snap);
    assert_eq!(table.obligations[0].at, root_of(a));
    assert_eq!(table.obligations[0].any_cursor, 1);

    // 2. `advance_any_cursor` sets `dirty_any` and refills when a non-watched root `?x` bound
    // to `Box<?inner>` before `?a` unioned with `?m: Int`.
    let mut table = Table::default();
    let a = table.fresh(Kind::Any, at(10));
    let x = table.fresh(Kind::Any, at(11));
    let inner = table.fresh(Kind::Any, at(12));
    let m = table.fresh(Kind::Int, at(13));
    let assoc = Type::intern(TypeKind::Assoc(Type::I64, i0, TypeArgs::intern(&[x, a]), 0));
    let snap0 = table.snapshot();
    table.obligation(assoc, ObligationId(0));
    drop(table.keep(snap0));
    assert_eq!(table.obligations[0].at, root_of(a));
    assert!(table.unify(x, boxed(inner)).is_some());
    assert!(!table.obligations[0].dirty_any);

    let snap = table.snapshot();
    assert!(table.unify(a, m).is_some());
    assert_eq!(table.obligations[0].at, table.find(root_of(inner)));
    assert!(!table.is_open_int(table.obligations[0].at));
    table.rollback(snap);
    assert_eq!(table.obligations[0].at, root_of(a));
    assert_eq!(table.obligations[0].any_cursor, 1);
    assert!(!table.obligations[0].dirty_any);

    // 3. `Undo::Cursors` rollback when `rewatch_any_to_int` advances `any_cursor` while
    // staying on `?a`.
    let mut table = Table::default();
    let a = table.fresh(Kind::Any, at(20));
    let int_arg = table.fresh(Kind::Int, at(21));
    let m = table.fresh(Kind::Int, at(22));
    let assoc = Type::intern(TypeKind::Assoc(
        Type::I64,
        i0,
        TypeArgs::intern(&[int_arg, a]),
        0,
    ));
    let snap0 = table.snapshot();
    table.obligation(assoc, ObligationId(0));
    drop(table.keep(snap0));
    assert_eq!(table.obligations[0].at, root_of(a));
    assert_eq!(table.obligations[0].any_cursor, 1);

    let snap = table.snapshot();
    assert!(table.unify(a, m).is_some());
    assert_eq!(table.obligations[0].at, root_of(a));
    assert_eq!(table.obligations[0].any_cursor, 2);
    table.rollback(snap);
    assert_eq!(table.obligations[0].at, root_of(a));
    assert_eq!(table.obligations[0].any_cursor, 1);

    // 4. `Table::wake` with `track_final = true` moves `Pair<?m, ?a>` to `?m` and pushes to
    // `int_woken`.
    let mut table = Table::default();
    let a = table.fresh(Kind::Any, at(30));
    let m = table.fresh(Kind::Int, at(31));
    let snap0 = table.snapshot();
    table.obligation(pair(m, a), ObligationId(0));
    drop(table.keep(snap0));
    assert_eq!(table.obligations[0].at, root_of(a));
    table.set_track_final(true);
    assert!(table.unify(a, Type::I64).is_some());
    assert_eq!(table.obligations[0].at, root_of(m));
    assert_eq!(table.take_final_events().int_woken, vec![0]);
    table.set_track_final(false);
}

#[test]
fn take_final_events_should_drain_all_five_queues_together() {
    // GIVEN a table with final tracking enabled and all five event queues populated
    let mut table = Table::default();
    let any_var = table.fresh(Kind::Any, at(0));
    let int_var = table.fresh(Kind::Int, at(1));
    table.set_track_final(true);
    table.obligation(any_var, ObligationId(0));
    assert!(table.unify(any_var, int_var).is_some());
    assert!(table.unify(int_var, Type::I64).is_some());

    // WHEN `take_final_events` drains the queues once
    let first = table.take_final_events();

    // THEN all five fields hold recorded events
    assert!(!first.unions.is_empty(), "expected union events");
    assert!(!first.added.is_empty(), "expected added events");
    assert!(!first.done.is_empty(), "expected done events");
    assert!(!first.bound.is_empty(), "expected bound events");
    assert!(!first.int_woken.is_empty(), "expected int_woken events");

    // WHEN `take_final_events` runs a second time
    let second = table.take_final_events();

    // THEN all five fields are empty
    assert!(second.unions.is_empty(), "expected empty unions");
    assert!(second.added.is_empty(), "expected empty added");
    assert!(second.done.is_empty(), "expected empty done");
    assert!(second.bound.is_empty(), "expected empty bound");
    assert!(second.int_woken.is_empty(), "expected empty int_woken");
}

#[test]
fn open_assocs_to_watch_should_collect_nested_base_and_interface_args() {
    let pair_id = tir::StructId(0);
    let box_id = tir::StructId(1);
    let concrete = Type::intern(TypeKind::Struct(tir::StructId(2), TypeArgs::NONE));
    let i0 = tir::InterfaceId(0);
    let i1 = tir::InterfaceId(1);
    let pair = |x, y| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[x, y])));
    let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
    let assoc = |base, iface, args: &[Type]| {
        Type::intern(TypeKind::Assoc(base, iface, TypeArgs::intern(args), 0))
    };

    // 1. Concrete base with open interface args watches only open args, not closed ones.
    let mut table = Table::default();
    let u = table.fresh(Kind::Any, at(0));
    let concrete_open_args = assoc(concrete, i0, &[Type::I64, u]);
    let pending = table.open_assocs_to_watch(concrete_open_args, Type::I64);
    assert_eq!(pending.any, vec![u]);
    assert_eq!(pending.ints, Vec::new());

    // 2. Non-var compound base `Box<?v>` with empty args watches the `Assoc` itself.
    let v = table.fresh(Kind::Any, at(1));
    let boxed_base_assoc = assoc(boxed(v), i0, &[]);
    let pending = table.open_assocs_to_watch(boxed_base_assoc, Type::I64);
    assert_eq!(pending.any, vec![boxed_base_assoc]);
    assert_eq!(pending.ints, Vec::new());

    // 3. Open var base with open interface arg watches the outer `Assoc`, not the arg alone.
    let base_var = table.fresh(Kind::Any, at(2));
    let open_base_and_arg = assoc(base_var, i0, &[u]);
    let pending = table.open_assocs_to_watch(open_base_and_arg, Type::I64);
    assert_eq!(pending.any, vec![open_base_and_arg]);
    assert_eq!(pending.ints, Vec::new());

    // 4. Closed `Assoc` sibling beside an open `Assoc` does not enter `pending`.
    let closed_assoc = assoc(concrete, i0, &[]);
    let open_assoc = assoc(v, i0, &[]);
    let pending = table.open_assocs_to_watch(pair(closed_assoc, open_assoc), Type::I64);
    assert_eq!(pending.any, vec![open_assoc]);
    assert_eq!(pending.ints, Vec::new());

    // 5. Closed `Assoc` base with open interface arg does not recurse into the closed base.
    let outer_closed_base = assoc(closed_assoc, i1, &[u]);
    DEFERRED_ASSOC_SCAN_NODES.set(0);
    let pending = table.open_assocs_to_watch(outer_closed_base, Type::I64);
    assert_eq!(DEFERRED_ASSOC_SCAN_NODES.get(), 1);
    assert_eq!(pending.any, vec![outer_closed_base]);
    assert_eq!(pending.ints, Vec::new());

    // 6. Nested open `Assoc` base pushes only the inner watch when it adds a new `ints` entry.
    // It falls back to the outer watch when the inner base was already seen.
    let m1 = table.fresh(Kind::Int, at(3));
    let m2 = table.fresh(Kind::Int, at(4));
    let inner_seen = assoc(m1, i0, &[]);
    let inner_new = assoc(m2, i0, &[]);
    let outer_new = assoc(inner_new, i1, &[]);
    let outer_seen = assoc(inner_seen, i1, &[]);
    let pending =
        table.open_assocs_to_watch(pair(open_assoc, inner_seen), pair(outer_new, outer_seen));
    assert_eq!(pending.any, vec![open_assoc]);
    assert_eq!(pending.ints, vec![inner_seen, inner_new, outer_seen]);

    // 7. Shared DAG containing an open `Assoc` visits each node once (linear scaling).
    let measure = |depth: usize| {
        let mut t = Table::default();
        let leaf_var = t.fresh(Kind::Any, at(10));
        let mut cur = assoc(leaf_var, i0, &[]);
        for _ in 0..depth {
            cur = pair(cur, cur);
        }
        DEFERRED_ASSOC_SCAN_NODES.set(0);
        let p = t.open_assocs_to_watch(cur, Type::I64);
        assert_eq!(p.any.len(), 1);
        DEFERRED_ASSOC_SCAN_NODES.get()
    };
    assert!(measure(24) < 500);
    crate::mir::tests::assert_near_linear_for_at("open_assocs_to_watch shared DAG", 4, measure);
}
