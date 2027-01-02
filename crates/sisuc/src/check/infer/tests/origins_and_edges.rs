use super::*;

#[test]
fn fresh_literal_should_preserve_origin_across_union_and_rollback() {
    let mut table = Table::default();
    let synth = table.fresh(Kind::Any, at(1));
    let lit = table.fresh_literal(Literal::EmptyArray, at(10));
    assert_eq!(table.literal_origin(root_of(&table, synth)), None);
    assert_eq!(
        table.literal_origin(root_of(&table, lit)),
        Some(LiteralOrigin {
            span: at(10),
            literal: Literal::EmptyArray,
        })
    );

    // Union prefers a real literal over an earlier synthetic span, even when `size(synth) >
    // size(lit)`, in both argument orders.
    for swap in [false, true] {
        let mut t = Table::default();
        let s1 = t.fresh(Kind::Any, at(1));
        let s2 = t.fresh(Kind::Any, at(2));
        let s3 = t.fresh(Kind::Any, at(3));
        assert!(t.unify(s1, s2).is_some());
        assert!(t.unify(s1, s3).is_some());
        let arr = t.fresh_literal(Literal::EmptyArray, at(20));
        let snap = t.snapshot();
        if swap {
            assert!(t.unify(arr, s1).is_some());
        } else {
            assert!(t.unify(s1, arr).is_some());
        }
        assert_eq!(
            t.literal_origin(root_of(&t, s1)),
            Some(LiteralOrigin {
                span: at(20),
                literal: Literal::EmptyArray,
            })
        );
        // Rollback restores `None` on the larger synthetic set.
        t.rollback(snap);
        assert_eq!(t.literal_origin(root_of(&t, s1)), None);
        assert_eq!(
            t.literal_origin(root_of(&t, arr)),
            Some(LiteralOrigin {
                span: at(20),
                literal: Literal::EmptyArray,
            })
        );
    }

    // Union of two literals keeps the earliest source span in both orders, and rollback
    // restores `Some(later)`.
    for swap in [false, true] {
        let mut t = Table::default();
        let earlier = t.fresh_literal(Literal::EmptyArray, at(5));
        let later = t.fresh_literal(Literal::None, at(15));
        let snap = t.snapshot();
        if swap {
            assert!(t.unify(later, earlier).is_some());
        } else {
            assert!(t.unify(earlier, later).is_some());
        }
        assert_eq!(
            t.literal_origin(root_of(&t, later)),
            Some(LiteralOrigin {
                span: at(5),
                literal: Literal::EmptyArray,
            })
        );
        t.rollback(snap);
        assert_eq!(
            t.literal_origin(root_of(&t, later)),
            Some(LiteralOrigin {
                span: at(15),
                literal: Literal::None,
            })
        );
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "covers each propagation, deduplication, and snapshot rollback path"
)]
fn bind_should_propagate_literal_origin_across_hops_unions_and_snapshots() {
    let pair_id = tir::EnumId(0);
    let pair = |x, y| Type::intern(TypeKind::Enum(pair_id, TypeArgs::intern(&[x, y])));
    let iface = tir::InterfaceId(0);
    let assoc = |base, arg| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::intern(&[arg]), 0));

    // 1. Single-hop and multi-hop bind (`?0 := ?1?`, `?1 := ?2?`).
    let mut table = Table::default();
    let first = table.fresh_literal(Literal::EmptyArray, at(10));
    let second = table.fresh(Kind::Any, at(2));
    let third = table.fresh(Kind::Any, at(1));
    assert!(table.unify(first, Type::optional(second)).is_some());
    assert!(table.unify(second, Type::optional(third)).is_some());
    assert_eq!(
        table.literal_origin(root_of(&table, third)),
        Some(LiteralOrigin {
            span: at(10),
            literal: Literal::EmptyArray,
        })
    );

    // 2. Bind-after-flush while `open == 0`.
    let fourth = table.fresh(Kind::Any, at(0));
    assert!(table.unify(third, Type::optional(fourth)).is_some());
    assert_eq!(
        table.literal_origin(root_of(&table, fourth)),
        Some(LiteralOrigin {
            span: at(10),
            literal: Literal::EmptyArray,
        })
    );

    // 3. Multi-hop bind overwriting a later literal origin before flush.
    let mut t = Table::default();
    let arr = t.fresh_literal(Literal::EmptyArray, at(10));
    let none = t.fresh_literal(Literal::None, at(20));
    let inner = t.fresh(Kind::Any, at(3));
    assert!(t.unify(arr, Type::optional(inner)).is_some());
    assert!(t.unify(inner, Type::optional(none)).is_some());
    assert_eq!(
        t.literal_origin(root_of(&t, none)),
        Some(LiteralOrigin {
            span: at(10),
            literal: Literal::EmptyArray,
        })
    );

    // 3b. Union-after-bind before flush propagates through the unified open root.
    let mut t = Table::default();
    let arr = t.fresh_literal(Literal::EmptyArray, at(10));
    let inner = t.fresh(Kind::Any, at(3));
    let unbound_other = t.fresh(Kind::Any, at(1));
    assert!(t.unify(arr, Type::optional(inner)).is_some());
    assert!(t.unify(inner, unbound_other).is_some());
    assert_eq!(
        t.literal_origin(root_of(&t, unbound_other)),
        Some(LiteralOrigin {
            span: at(10),
            literal: Literal::EmptyArray,
        })
    );

    // 4. Worklist ascending sort and `earliest.and_modify`: push later
    // `Pair<?shared?, ?other>` before earlier `?shared?`, plus duplicate
    // `Pair<?shared?, ?other>` with earlier origin.
    let mut t = Table::default();
    let shared = t.fresh(Kind::Any, at(1));
    let other = t.fresh(Kind::Any, at(2));
    let shared_opt = Type::optional(shared);
    let shared_pair = pair(shared_opt, other);
    let late_outer = t.fresh_literal(Literal::None, at(30));
    let mid_outer = t.fresh_literal(Literal::EmptyArray, at(20));
    let early_shared = t.fresh_literal(Literal::None, at(5));
    assert!(t.unify(late_outer, shared_pair).is_some());
    assert!(t.unify(mid_outer, shared_pair).is_some());
    assert!(t.unify(early_shared, shared_opt).is_some());
    assert_eq!(
        t.literal_origin(root_of(&t, shared)),
        Some(LiteralOrigin {
            span: at(5),
            literal: Literal::None,
        })
    );
    assert_eq!(
        t.literal_origin(root_of(&t, other)),
        Some(LiteralOrigin {
            span: at(20),
            literal: Literal::EmptyArray,
        })
    );

    // 5. `TypeKind::Assoc` propagation reaches open variables in both `base` and `args`.
    let mut t = Table::default();
    let src = t.fresh_literal(Literal::EmptyArray, at(12));
    let base = t.fresh(Kind::Any, at(1));
    let arg = t.fresh(Kind::Any, at(2));
    assert!(t.unify(src, assoc(base, arg)).is_some());
    let expected = Some(LiteralOrigin {
        span: at(12),
        literal: Literal::EmptyArray,
    });
    assert_eq!(t.literal_origin(root_of(&t, base)), expected);
    assert_eq!(t.literal_origin(root_of(&t, arg)), expected);

    // 6. `Pair<?1, ?2>` fan-out deduplicates in `Written::walk_types`,
    // `drain_unsettled_locals`, and `collect_unsettled`.
    let mut t = Table::default();
    let arr = t.fresh_literal(Literal::EmptyArray, at(10));
    let p1 = t.fresh(Kind::Any, at(2));
    let p2 = t.fresh(Kind::Any, at(3));
    assert!(t.unify(arr, pair(p1, p2)).is_some());
    let mut expr = tir::Expr::new(ExprKind::Unit, pair(p1, p2), at(0));
    let written = expr.write_back_all(&mut t);
    assert_eq!(
        written.unsettled,
        [Unsettled {
            origin: at(10),
            literal: Some(Literal::EmptyArray),
        }]
    );

    let mut t = Table::default();
    let arr = t.fresh_literal(Literal::EmptyArray, at(10));
    t.mark_local(arr);
    let p1 = t.fresh(Kind::Any, at(2));
    let p2 = t.fresh(Kind::Any, at(3));
    assert!(t.unify(arr, pair(p1, p2)).is_some());
    assert_eq!(
        t.drain_unsettled_locals(),
        [Unsettled {
            origin: at(10),
            literal: Some(Literal::EmptyArray),
        }]
    );

    let mut t = Table::default();
    let arr = t.fresh_literal(Literal::EmptyArray, at(10));
    let p1 = t.fresh(Kind::Any, at(2));
    let p2 = t.fresh(Kind::Any, at(3));
    assert!(t.unify(arr, pair(p1, p2)).is_some());
    assert_eq!(
        t.unsettled(pair(p1, p2)),
        [Unsettled {
            origin: at(10),
            literal: Some(Literal::EmptyArray),
        }]
    );

    // 7. Separate local-only and non-local-only rollback of `PendingLiteralOrigin` kills
    // swapping the `local` flag in `Table::rollback`.
    let mut t = Table::default();
    let pre_non_local = t.fresh_literal(Literal::EmptyArray, at(5));
    let pre_nl_target = t.fresh(Kind::Any, at(1));
    assert!(
        t.unify(pre_non_local, Type::optional(pre_nl_target))
            .is_some()
    );
    let snap_local = t.snapshot();
    let local_arr = t.fresh_literal(Literal::None, at(10));
    t.mark_local(local_arr);
    let local_target = t.fresh(Kind::Any, at(2));
    assert!(t.unify(local_arr, Type::optional(local_target)).is_some());
    t.rollback(snap_local);
    assert_eq!(t.literal_origin(root_of(&t, local_target)), None);
    assert_eq!(
        t.literal_origin(root_of(&t, pre_nl_target)),
        Some(LiteralOrigin {
            span: at(5),
            literal: Literal::EmptyArray,
        })
    );

    let mut t = Table::default();
    let pre_local = t.fresh_literal(Literal::EmptyArray, at(5));
    t.mark_local(pre_local);
    let pre_local_target = t.fresh(Kind::Any, at(1));
    assert!(
        t.unify(pre_local, Type::optional(pre_local_target))
            .is_some()
    );
    let snap_nl = t.snapshot();
    let nl_arr = t.fresh_literal(Literal::None, at(10));
    let nl_target = t.fresh(Kind::Any, at(2));
    assert!(t.unify(nl_arr, Type::optional(nl_target)).is_some());
    t.rollback(snap_nl);
    assert_eq!(t.literal_origin(root_of(&t, nl_target)), None);
    assert_eq!(
        t.literal_origin(root_of(&t, pre_local_target)),
        Some(LiteralOrigin {
            span: at(5),
            literal: Literal::EmptyArray,
        })
    );

    // 8. Snapshot-open flush preserves pre-snapshot pending entries across rollback (both
    // non-local and local queues).
    let mut t = Table::default();
    let pre = t.fresh_literal(Literal::EmptyArray, at(10));
    let pre_target = t.fresh(Kind::Any, at(2));
    assert!(t.unify(pre, Type::optional(pre_target)).is_some());
    let snap = t.snapshot();
    let inside = t.fresh_literal(Literal::None, at(5));
    let inside_target = t.fresh(Kind::Any, at(3));
    assert!(t.unify(inside, Type::optional(inside_target)).is_some());
    // Flush while snapshot is open: sees both entries, but must not drop pre-snapshot queue.
    assert_eq!(
        t.literal_origin(root_of(&t, inside_target)),
        Some(LiteralOrigin {
            span: at(5),
            literal: Literal::None,
        })
    );
    t.rollback(snap);
    assert_eq!(t.literal_origin(root_of(&t, inside_target)), None);
    assert_eq!(
        t.literal_origin(root_of(&t, pre_target)),
        Some(LiteralOrigin {
            span: at(10),
            literal: Literal::EmptyArray,
        })
    );

    let mut t = Table::default();
    let pre_local = t.fresh_literal(Literal::EmptyArray, at(10));
    t.mark_local(pre_local);
    let pre_local_target = t.fresh(Kind::Any, at(2));
    assert!(
        t.unify(pre_local, Type::optional(pre_local_target))
            .is_some()
    );
    let snap = t.snapshot();
    let inside_local = t.fresh_literal(Literal::None, at(5));
    t.mark_local(inside_local);
    let inside_local_target = t.fresh(Kind::Any, at(3));
    assert!(
        t.unify(inside_local, Type::optional(inside_local_target))
            .is_some()
    );
    assert_eq!(
        t.literal_origin(root_of(&t, inside_local_target)),
        Some(LiteralOrigin {
            span: at(5),
            literal: Literal::None,
        })
    );
    t.rollback(snap);
    assert_eq!(t.literal_origin(root_of(&t, inside_local_target)), None);
    assert_eq!(
        t.literal_origin(root_of(&t, pre_local_target)),
        Some(LiteralOrigin {
            span: at(10),
            literal: Literal::EmptyArray,
        })
    );

    // 9. Local pending binds stay un-flushed during `unsettled_non_local`.
    let mut t = Table::default();
    let local_arr = t.fresh_literal(Literal::EmptyArray, at(10));
    t.mark_local(local_arr);
    let local_inner = t.fresh(Kind::Any, at(2));
    assert!(t.unify(local_arr, Type::optional(local_inner)).is_some());
    let non_local = t.fresh_literal(Literal::None, at(20));
    LITERAL_ORIGIN_FLUSH_STEPS.set(0);
    assert_eq!(
        t.unsettled_non_local(non_local),
        [Unsettled {
            origin: at(20),
            literal: Some(Literal::None),
        }]
    );
    assert_eq!(LITERAL_ORIGIN_FLUSH_STEPS.get(), 0);
    assert_eq!(
        t.literal_origin(root_of(&t, local_inner)),
        Some(LiteralOrigin {
            span: at(10),
            literal: Literal::EmptyArray,
        })
    );

    // 10. `set_literal_origin` returning `false` skips descending into `bound` for equal or
    // later origins while still descending when improving from `None` or a later origin.
    let mut t = Table::default();
    let mid = t.fresh(Kind::Any, at(1));
    let leaf = t.fresh(Kind::Any, at(2));
    let mut deep = leaf;
    for _ in 0..8 {
        deep = Type::array(deep);
    }
    assert!(t.unify(mid, deep).is_some());
    let first = t.fresh_literal(Literal::None, at(20));
    assert!(t.unify(first, Type::optional(mid)).is_some());
    assert_eq!(
        t.literal_origin(root_of(&t, leaf)),
        Some(LiteralOrigin {
            span: at(20),
            literal: Literal::None,
        })
    );
    let same = t.fresh_literal(Literal::EmptyArray, at(20));
    let later = t.fresh_literal(Literal::EmptyArray, at(30));
    assert!(t.unify(same, Type::optional(mid)).is_some());
    assert!(t.unify(later, Type::optional(mid)).is_some());
    LITERAL_ORIGIN_FLUSH_STEPS.set(0);
    t.flush_pending_literal_origins(true);
    assert_eq!(LITERAL_ORIGIN_FLUSH_STEPS.get(), 2);
    assert_eq!(
        t.literal_origin(root_of(&t, leaf)),
        Some(LiteralOrigin {
            span: at(20),
            literal: Literal::None,
        })
    );
    let earlier = t.fresh_literal(Literal::EmptyArray, at(5));
    assert!(t.unify(earlier, Type::optional(mid)).is_some());
    LITERAL_ORIGIN_FLUSH_STEPS.set(0);
    assert_eq!(
        t.literal_origin(root_of(&t, leaf)),
        Some(LiteralOrigin {
            span: at(5),
            literal: Literal::EmptyArray,
        })
    );
    assert!(LITERAL_ORIGIN_FLUSH_STEPS.get() > 8);

    // 11. Mixed `Pair<Array^k(?local), ?non_local>` defers the local subtree during
    // `!include_local` without peeling it, then propagates it on full flush.
    let mut t = Table::default();
    let local_leaf = t.fresh(Kind::Any, at(1));
    t.mark_local(local_leaf);
    let mut arr_local = local_leaf;
    for _ in 0..8 {
        arr_local = Type::array(arr_local);
    }
    let non_local_leaf = t.fresh(Kind::Any, at(2));
    let mixed = pair(arr_local, non_local_leaf);
    let src = t.fresh_literal(Literal::EmptyArray, at(10));
    assert!(t.unify(src, mixed).is_some());
    LITERAL_ORIGIN_FLUSH_STEPS.set(0);
    assert_eq!(
        t.unsettled_non_local(mixed),
        [Unsettled {
            origin: at(10),
            literal: Some(Literal::EmptyArray),
        }]
    );
    assert_eq!(LITERAL_ORIGIN_FLUSH_STEPS.get(), 3);
    assert_eq!(
        t.slots[root_of(&t, local_leaf) as usize].literal_origin,
        None
    );
    assert_eq!(
        t.literal_origin(root_of(&t, local_leaf)),
        Some(LiteralOrigin {
            span: at(10),
            literal: Literal::EmptyArray,
        })
    );
}

#[test]
fn report_unsettled_should_emit_cannot_infer_at_use_when_literal_origin_is_absent() {
    let src = "fn main() {\n    let x = 1\n}\n";
    let origin = nth(src, "x", 0);
    with_checker(src, |c| {
        let _ = c.report_unsettled(Unsettled {
            origin,
            literal: None,
        });
        let got: Vec<&Diagnostic> = c.diagnostics.iter().collect();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].code(), Code::CannotInfer);
        assert_eq!(got[0].span(), origin);
        assert!(got[0].label().is_none());
        assert!(got[0].help().is_none());
        assert_eq!(got[0].fixes(), []);
    });
}

#[test]
fn open_literal_hint_should_read_tracked_literal_origin_without_text_sniffing() {
    let mut table = Table::default();
    let synth = table.fresh(Kind::Any, at(1));
    assert_eq!(
        table.open_literal_hint(Type::array(synth)),
        Some(Literal::EmptyArray)
    );
    assert_eq!(
        table.open_literal_hint(Type::optional(synth)),
        Some(Literal::None)
    );
    assert_eq!(table.open_literal_hint(synth), None);

    let arr_elem = table.fresh_literal(Literal::EmptyArray, at(10));
    assert_eq!(table.open_literal_hint(arr_elem), Some(Literal::EmptyArray));

    let none_payload = table.fresh_literal(Literal::None, at(20));
    assert_eq!(table.open_literal_hint(none_payload), Some(Literal::None));

    // Propagated through a generic struct argument too.
    let box_id = tir::StructId(0);
    let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
    let bound_var = table.fresh(Kind::Any, at(2));
    assert!(table.unify(arr_elem, boxed(bound_var)).is_some());
    assert_eq!(
        table.open_literal_hint(boxed(bound_var)),
        Some(Literal::EmptyArray)
    );

    let local_arr = table.fresh_literal(Literal::EmptyArray, at(30));
    table.mark_local(local_arr);
    let local_bound = table.fresh(Kind::Any, at(3));
    assert!(table.unify(local_arr, boxed(local_bound)).is_some());
    assert_eq!(
        table.open_literal_hint(boxed(local_bound)),
        Some(Literal::EmptyArray)
    );
}

#[test]
fn flush_pending_literal_origins_should_scale_linearly_and_skip_closed_programs() {
    // Closed program: no unsettled variable, so flush never runs.
    LITERAL_ORIGIN_FLUSH_STEPS.set(0);
    let closed = "fn main() {\n    let a = []\n    if let x = a[0] {\n        let y: i64 = x\n        print(y)\n    }\n}\n";
    let (_, ds) = crate::check::tests::checked(closed);
    assert!(ds.is_empty(), "{ds:?}");
    assert_eq!(LITERAL_ORIGIN_FLUSH_STEPS.get(), 0);

    let pair_id = tir::StructId(0);
    let pair = |x, y| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[x, y])));

    // 1. Nesting depth `d`: linear steps when flushing a deep optional chain.
    crate::mir::tests::assert_near_linear_for_at("literal origin depth: ", 32, |d| {
        let mut table = Table::default();
        let root = table.fresh_literal(Literal::EmptyArray, at(10));
        let leaf = table.fresh(Kind::Any, at(1));
        let mut nested = leaf;
        for _ in 0..d {
            nested = Type::optional(nested);
        }
        assert!(table.unify(root, nested).is_some());
        LITERAL_ORIGIN_FLUSH_STEPS.set(0);
        let origin = table.literal_origin(root_of(&table, leaf));
        assert_eq!(
            origin,
            Some(LiteralOrigin {
                span: at(10),
                literal: Literal::EmptyArray,
            })
        );
        let steps = LITERAL_ORIGIN_FLUSH_STEPS.get();
        assert!(steps >= d);
        steps
    });

    // 2. Shared DAG `Pair<T_{i-1}, T_{i-1}>` of depth `d` with `d` open locals binding into it.
    crate::mir::tests::assert_near_linear_for_at("literal origin shared DAG: ", 32, |d| {
        let mut table = Table::default();
        let leaf = table.fresh(Kind::Any, at(1));
        let mut layers = Vec::with_capacity(d + 1);
        layers.push(leaf);
        for i in 0..d {
            let prev = layers[i];
            layers.push(pair(prev, prev));
        }
        for (i, &layer) in layers.iter().enumerate() {
            let lit = table.fresh_literal(Literal::EmptyArray, at(10 + i));
            assert!(table.unify(lit, layer).is_some());
        }
        LITERAL_ORIGIN_FLUSH_STEPS.set(0);
        let origin = table.literal_origin(root_of(&table, leaf));
        assert_eq!(
            origin,
            Some(LiteralOrigin {
                span: at(10),
                literal: Literal::EmptyArray,
            })
        );
        let steps = LITERAL_ORIGIN_FLUSH_STEPS.get();
        assert!(steps >= d);
        steps
    });

    // 3. Wide collection of `w` independent open elements.
    crate::mir::tests::assert_near_linear_for_at("literal origin width: ", 32, |w| {
        let mut table = Table::default();
        let mut last = Type::I64;
        for i in 0..w {
            let lit = table.fresh_literal(Literal::EmptyArray, at(100 + i));
            let target = table.fresh(Kind::Any, at(1));
            assert!(table.unify(lit, Type::optional(target)).is_some());
            last = target;
        }
        LITERAL_ORIGIN_FLUSH_STEPS.set(0);
        let origin = table.literal_origin(root_of(&table, last));
        assert_eq!(
            origin,
            Some(LiteralOrigin {
                span: at(100 + w - 1),
                literal: Literal::EmptyArray,
            })
        );
        let steps = LITERAL_ORIGIN_FLUSH_STEPS.get();
        assert!(steps >= w);
        steps
    });
}

#[test]
fn flush_pending_literal_origins_should_scale_linearly_across_repeated_flushes() {
    use std::fmt::Write;

    let measure = |src: &str, want_errors: usize| {
        LITERAL_ORIGIN_FLUSH_STEPS.set(0);
        let (_, ds) = crate::check::tests::checked(src);
        assert_eq!(ds.len(), want_errors, "{ds:?}");
        assert!(ds.iter().all(|d| d.code() == Code::CannotInfer), "{ds:?}");
        LITERAL_ORIGIN_FLUSH_STEPS.get()
    };

    // 1. Forward local bind chain interleaved with non-local E0050 flushes.
    crate::mir::tests::assert_near_linear_for_at("repeated flush forward: ", 32, |n| {
        let mut src = String::from("fn main() {\n    let a0 = []\n");
        for i in 1..=n {
            let prev = i - 1;
            let _ = writeln!(src, "    let mut a{i} = []");
            let _ = writeln!(src, "    a{i}.push(a{prev})");
            src.push_str("    let _ = ([]) == ([])\n");
        }
        src.push_str("}\n");
        let steps = measure(&src, n + 1);
        assert!(steps >= n);
        steps
    });

    // 2. Reverse local bind chain interleaved with non-local E0050 flushes.
    crate::mir::tests::assert_near_linear_for_at("repeated flush reverse: ", 32, |n| {
        let mut src = String::from("fn main() {\n");
        for i in 0..n {
            let _ = writeln!(src, "    let mut a{i} = []");
        }
        let _ = writeln!(src, "    let a{n} = []");
        for i in (0..n).rev() {
            let next = i + 1;
            let _ = writeln!(src, "    a{i}.push(a{next})");
            src.push_str("    let _ = ([]) == ([])\n");
        }
        src.push_str("}\n");
        let steps = measure(&src, n + 1);
        assert!(steps >= n);
        steps
    });

    // 3. Non-local bind into a growing local chain interleaved with non-local flushes.
    crate::mir::tests::assert_near_linear_for_at("non-local into local chain: ", 32, |n| {
        let mut src = String::from("fn main() {\n    let a0 = []\n");
        for i in 1..=n {
            let prev = i - 1;
            let _ = writeln!(src, "    let mut a{i} = []");
            let _ = writeln!(src, "    a{i}.push(a{prev})");
            let _ = writeln!(src, "    let _ = [a{i}, []]");
            src.push_str("    let _ = ([]) == ([])\n");
        }
        src.push_str("}\n");
        let steps = measure(&src, n + 1);
        assert!(steps >= n);
        steps
    });

    // 4. Repeated non-local `None ?? None` statements flush linearly.
    crate::mir::tests::assert_near_linear_for_at("repeated non-local coalesce: ", 32, |n| {
        let mut src = String::from("fn main() {\n");
        for _ in 0..n {
            src.push_str("    let _ = None ?? None\n");
        }
        src.push_str("}\n");
        let steps = measure(&src, n);
        assert!(steps >= n);
        steps
    });

    // 5. Local bind chain interleaved with non-local `None ?? None` flushes stays linear.
    crate::mir::tests::assert_near_linear_for_at("local chain with non-local bind: ", 32, |n| {
        let mut src = String::from("fn main() {\n    let a0 = []\n");
        for i in 1..=n {
            let prev = i - 1;
            let _ = writeln!(src, "    let mut a{i} = []");
            let _ = writeln!(src, "    a{i}.push(a{prev})");
            src.push_str("    let _ = None ?? None\n");
        }
        src.push_str("}\n");
        let steps = measure(&src, n + 1);
        assert!(steps >= n);
        steps
    });

    // 6. Distinct pending origins in independent blocks stay linear in `n`.
    let measure_distinct = |n: usize| {
        let mut src = String::from("fn main() {\n");
        for _ in 0..n {
            src.push_str("    let _ = { let mut a = []; a.push(None) }\n");
        }
        src.push_str("}\n");
        let steps = measure(&src, n);
        assert!(steps >= n);
        steps
    };
    crate::mir::tests::assert_near_linear_for_at(
        "distinct pending origins: ",
        32,
        measure_distinct,
    );
    let s32 = measure_distinct(32);
    let s256 = measure_distinct(256);
    assert!(
        s256 <= 9 * s32,
        "8x more distinct pending origins took {s256} steps vs {s32}, over 9x"
    );
}

#[test]
fn sort_work_by_origin_start_should_order_all_u32_bytes_in_linear_time() {
    let entry = |id: u32, start: u32, literal: Literal| {
        (
            Type::intern(TypeKind::Infer(InferId(id))),
            LiteralOrigin {
                span: Span::new(start as usize, start as usize),
                literal,
            },
        )
    };

    // Empty and single-entry vectors skip sorting with zero ticks.
    LITERAL_ORIGIN_FLUSH_STEPS.set(0);
    let mut empty: Vec<(Type, LiteralOrigin)> = Vec::new();
    sort_work_by_origin_start(&mut empty);
    assert_eq!(empty, []);
    assert_eq!(LITERAL_ORIGIN_FLUSH_STEPS.get(), 0);

    let single_item = entry(0, 42, Literal::EmptyArray);
    let mut single = vec![single_item];
    sort_work_by_origin_start(&mut single);
    assert_eq!(single, [single_item]);
    assert_eq!(LITERAL_ORIGIN_FLUSH_STEPS.get(), 0);

    // Pairs differing in each u32 byte, cross-byte inversions, and a sign-bit crossing pair.
    let mut pairs = vec![
        entry(1, 0x0000_0002, Literal::EmptyArray),
        entry(2, 0x0000_0001, Literal::None),
        entry(3, 0x0000_0200, Literal::EmptyArray),
        entry(4, 0x0000_0100, Literal::None),
        entry(5, 0x0002_0000, Literal::EmptyArray),
        entry(6, 0x0001_0000, Literal::None),
        entry(7, 0x0200_0000, Literal::EmptyArray),
        entry(8, 0x0100_0000, Literal::None),
        entry(9, 0x0000_0201, Literal::EmptyArray),
        entry(10, 0x0000_0102, Literal::None),
        entry(11, 0x0201_0000, Literal::EmptyArray),
        entry(12, 0x0102_0000, Literal::None),
        entry(13, 0xC000_0000, Literal::EmptyArray),
        entry(14, 0x7FFF_FFFF, Literal::None),
        // Equal-key entries keep their original order with distinct types.
        entry(15, 0x0001_0000, Literal::EmptyArray),
        entry(16, 0x0001_0000, Literal::None),
    ];
    let mut expected_pairs = pairs.clone();
    expected_pairs.sort_by_key(|&(_, o)| o.span.start());
    sort_work_by_origin_start(&mut pairs);
    assert_eq!(pairs, expected_pairs);

    // Bit-reversed offsets exercise all four bytes and stay linear in `n`.
    let measure_sort = |n: usize| {
        let mut work: Vec<(Type, LiteralOrigin)> = (0..n)
            .map(|i| {
                let id = u32::try_from(i).expect("small test index should fit in u32");
                let start = id.reverse_bits() >> 1;
                let lit = if i % 2 == 0 {
                    Literal::EmptyArray
                } else {
                    Literal::None
                };
                entry(id, start, lit)
            })
            .collect();
        let mut expected = work.clone();
        expected.sort_by_key(|&(_, o)| o.span.start());
        LITERAL_ORIGIN_FLUSH_STEPS.set(0);
        sort_work_by_origin_start(&mut work);
        assert_eq!(work, expected);
        let steps = LITERAL_ORIGIN_FLUSH_STEPS.get();
        assert!(steps >= n);
        steps
    };
    crate::mir::tests::assert_near_linear_for_at("radix sort work: ", 32, measure_sort);
    let s32 = measure_sort(32);
    let s1024 = measure_sort(1024);
    assert!(
        s1024 <= 35 * s32,
        "32x larger work list took {s1024} steps vs {s32}, over 35x"
    );
}

#[test]
fn dedup_unsettled_should_sort_by_span_and_keep_first_per_origin() {
    let entry = |start: u32, end: u32, literal: Option<Literal>| Unsettled {
        origin: Span::new(start as usize, end as usize),
        literal,
    };

    DEDUP_UNSETTLED_STEPS.set(0);
    let mut empty = Vec::new();
    dedup_unsettled(&mut empty);
    assert_eq!(empty, []);
    assert_eq!(DEDUP_UNSETTLED_STEPS.get(), 0);

    let single_item = entry(42, 50, Some(Literal::EmptyArray));
    let mut single = vec![single_item];
    dedup_unsettled(&mut single);
    assert_eq!(single, [single_item]);
    assert_eq!(DEDUP_UNSETTLED_STEPS.get(), 0);

    // Multi-byte spans cross all four bytes, including equal starts with distinct ends.
    // Duplicate origins appear in both payload orders so keeping the first entry is pinned.
    let mut items = vec![
        entry(0x0000_0002, 0x0000_0003, None),
        entry(0x0000_0001, 0x0000_0002, Some(Literal::EmptyArray)),
        entry(0x0000_0001, 0x0000_0002, None),
        entry(0x0000_0200, 0x0000_0201, None),
        entry(0x0000_0100, 0x0000_0101, None),
        entry(0x0002_0000, 0x0002_0001, None),
        entry(0x0001_0000, 0x0200_0000, None),
        entry(0x0001_0000, 0x0001_0200, None),
        entry(0x0001_0000, 0x0001_0002, None),
        entry(0x0001_0000, 0x0001_0001, Some(Literal::None)),
        entry(0x0001_0000, 0x0100_0000, Some(Literal::EmptyArray)),
        entry(0x0200_0000, 0x0200_0001, None),
        entry(0x0100_0000, 0x0100_0001, None),
        entry(0xC000_0000, 0xC000_0001, None),
        entry(0x7FFF_FFFF, 0x8000_0000, None),
        entry(0x7FFF_FFFF, 0x8000_0000, Some(Literal::EmptyArray)),
    ];
    let expected = vec![
        entry(0x0000_0001, 0x0000_0002, Some(Literal::EmptyArray)),
        entry(0x0000_0002, 0x0000_0003, None),
        entry(0x0000_0100, 0x0000_0101, None),
        entry(0x0000_0200, 0x0000_0201, None),
        entry(0x0001_0000, 0x0001_0001, Some(Literal::None)),
        entry(0x0001_0000, 0x0001_0002, None),
        entry(0x0001_0000, 0x0001_0200, None),
        entry(0x0001_0000, 0x0100_0000, Some(Literal::EmptyArray)),
        entry(0x0001_0000, 0x0200_0000, None),
        entry(0x0002_0000, 0x0002_0001, None),
        entry(0x0100_0000, 0x0100_0001, None),
        entry(0x0200_0000, 0x0200_0001, None),
        entry(0x7FFF_FFFF, 0x8000_0000, None),
        entry(0xC000_0000, 0xC000_0001, None),
    ];
    DEDUP_UNSETTLED_STEPS.set(0);
    dedup_unsettled(&mut items);
    assert_eq!(items, expected);
    assert!(DEDUP_UNSETTLED_STEPS.get() > 0);
}

#[test]
fn dedup_unsettled_should_scale_linearly() {
    crate::mir::tests::assert_near_linear_at(32, |n| {
        let mut items: Vec<Unsettled> = (0..n)
            .map(|i| {
                let id = u32::try_from(i).expect("small test index should fit in u32");
                let start = id.reverse_bits() >> 1;
                let end = start + (id % 5) + 1;
                let literal = (i % 2 == 0).then_some(Literal::EmptyArray);
                Unsettled {
                    origin: Span::new(start as usize, end as usize),
                    literal,
                }
            })
            .collect();
        let mut expected = items.clone();
        expected.sort_by_key(|u| (u.origin.start(), u.origin.end()));
        expected.dedup_by_key(|u| u.origin);
        DEDUP_UNSETTLED_STEPS.set(0);
        dedup_unsettled(&mut items);
        assert_eq!(items, expected);
        let steps = DEDUP_UNSETTLED_STEPS.get();
        assert!(steps >= n);
        steps
    });
}

#[test]
fn clash_helpers_should_handle_associated_types_arrays_and_nominal_mismatches() {
    let mut table = Table::default();
    let hole = Type::intern(TypeKind::Param(Symbol::intern("?"), 99));
    let v = table.fresh(Kind::Any, at(1));
    let iface0 = tir::InterfaceId(0);
    let iface1 = tir::InterfaceId(1);
    let assoc_opt = Type::intern(TypeKind::Assoc(
        Type::optional(v),
        iface0,
        TypeArgs::intern(&[Type::optional(Type::I64)]),
        0,
    ));
    let assoc_stripped = Type::intern(TypeKind::Assoc(
        hole,
        iface0,
        TypeArgs::intern(&[Type::I64]),
        0,
    ));
    let mut strip_memo = FxHashMap::default();
    assert_eq!(
        strip_optionals(assoc_opt, Some(hole), &mut strip_memo),
        assoc_stripped
    );

    let mut mask_memo = FxHashMap::default();
    assert_eq!(
        open_infer_mask(assoc_opt, hole, &mut mask_memo),
        Type::intern(TypeKind::Assoc(
            hole,
            iface0,
            TypeArgs::intern(&[Type::UNIT]),
            0,
        ))
    );

    let mut fill_memo = FxHashMap::default();
    let assoc_same = Type::intern(TypeKind::Assoc(
        Type::I64,
        iface0,
        TypeArgs::intern(&[Type::I64]),
        0,
    ));
    let assoc_other_iface = Type::intern(TypeKind::Assoc(
        Type::I64,
        iface1,
        TypeArgs::intern(&[Type::I64]),
        0,
    ));
    let assoc_other_index = Type::intern(TypeKind::Assoc(
        Type::I64,
        iface0,
        TypeArgs::intern(&[Type::I64]),
        1,
    ));
    assert!(can_fill_clash(
        &table,
        assoc_opt,
        assoc_same,
        hole,
        &mut fill_memo
    ));
    assert!(!can_fill_clash(
        &table,
        assoc_opt,
        assoc_other_iface,
        hole,
        &mut fill_memo
    ));
    assert!(!can_fill_clash(
        &table,
        assoc_opt,
        assoc_other_index,
        hole,
        &mut fill_memo
    ));
    assert!(!can_fill_clash(
        &table,
        assoc_opt,
        Type::I64,
        hole,
        &mut fill_memo
    ));
    assert!(!can_fill_clash(
        &table,
        Type::array(Type::I64),
        Type::I64,
        hole,
        &mut fill_memo
    ));
    let c0 = Type::intern(TypeKind::Struct(tir::StructId(0), TypeArgs::NONE));
    let c1 = Type::intern(TypeKind::Struct(tir::StructId(1), TypeArgs::NONE));
    assert!(!can_fill_clash(&table, c0, c1, hole, &mut fill_memo));
}

#[test]
fn occurs_and_mismatch_walks_should_recurse_through_associated_and_nominal_types() {
    let mut table = Table::default();
    let v = table.fresh(Kind::Any, at(1));
    let v_root = match v.kind() {
        TypeKind::Infer(id) => id.0,
        _ => unreachable!("fresh should return an infer variable"),
    };
    let iface0 = tir::InterfaceId(0);
    let iface1 = tir::InterfaceId(1);
    let assoc_a = Type::intern(TypeKind::Assoc(
        v,
        iface0,
        TypeArgs::intern(&[Type::I64]),
        0,
    ));
    let assoc_b = Type::intern(TypeKind::Assoc(
        Type::array(v),
        iface0,
        TypeArgs::intern(&[Type::I64]),
        0,
    ));
    let assoc_arg_a = Type::intern(TypeKind::Assoc(
        Type::I64,
        iface0,
        TypeArgs::intern(&[v]),
        0,
    ));
    let assoc_arg_b = Type::intern(TypeKind::Assoc(
        Type::I64,
        iface0,
        TypeArgs::intern(&[Type::array(v)]),
        0,
    ));
    let assoc_other = Type::intern(TypeKind::Assoc(
        Type::I64,
        iface1,
        TypeArgs::intern(&[Type::I64]),
        0,
    ));
    assert_eq!(table.find_occurs_var(assoc_a, assoc_b), Some(v_root));
    assert_eq!(
        table.find_occurs_var(assoc_arg_a, assoc_arg_b),
        Some(v_root)
    );
    assert_eq!(table.find_occurs_var(assoc_a, assoc_other), None);
    assert_eq!(table.find_occurs_var(assoc_a, Type::I64), None);

    let any_a = Type::intern(TypeKind::Any(iface0, TypeArgs::intern(&[v])));
    let any_b = Type::intern(TypeKind::Any(iface0, TypeArgs::intern(&[Type::array(v)])));
    let any_other = Type::intern(TypeKind::Any(iface1, TypeArgs::intern(&[Type::I64])));
    assert_eq!(table.find_occurs_var(any_a, any_b), Some(v_root));
    assert_eq!(table.find_occurs_var(any_a, any_other), None);

    let replaced = table.substitute_root(assoc_a, v_root, Type::STRING);
    assert_eq!(
        replaced,
        Type::intern(TypeKind::Assoc(
            Type::STRING,
            iface0,
            TypeArgs::intern(&[Type::I64]),
            0,
        ))
    );
    let param = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
    assert_eq!(table.substitute_root(param, v_root, Type::STRING), param);
    assert_eq!(
        table.default_open_as(Type::I64, NumberType::Int(IntType::I64)),
        Type::I64
    );
}

#[test]
fn default_open_as_should_respect_rule_j_and_isolate_memo_slots() {
    // GIVEN an open Int variable, a closed Integer variable, and all ten NumberTypes
    let mut table = Table::default();
    let v_int = table.fresh(Kind::Int, at(1));
    let v_closed = table.fresh(Kind::Integer, at(2));
    let v_local = table.fresh(Kind::Int, at(3));
    table.mark_local(v_local);
    let all_ints = [
        IntType::I8,
        IntType::I16,
        IntType::I32,
        IntType::I64,
        IntType::U8,
        IntType::U16,
        IntType::U32,
        IntType::U64,
    ];
    let all_floats = [FloatType::F32, FloatType::F64];

    // WHEN every NumberType and fixed Open slot is queried twice across both variables
    // THEN each slot returns its own type without cross-slot memo pollution
    for _ in 0..2 {
        assert_eq!(table.resolve(v_int), v_int, "Open::Keep");
        assert_eq!(table.default_open(v_int), Type::I64, "Open::Default");
        assert_eq!(
            table.default_non_local(v_int),
            Type::I64,
            "Open::DefaultNonLocal"
        );
        assert_eq!(
            table.default_open(v_local),
            Type::I64,
            "Open::Default on local"
        );
        assert_eq!(
            table.default_non_local(v_local),
            v_local,
            "Open::DefaultNonLocal on local"
        );
        assert_eq!(
            table.key(v_int),
            Type::intern(TypeKind::Infer(InferId(u32::MAX))),
            "Open::Key on Int"
        );
        assert_eq!(
            table.key(v_closed),
            Type::intern(TypeKind::Infer(InferId(u32::MAX - 2))),
            "Open::Key on Integer"
        );
        assert_eq!(table.pick_type(v_int), v_int, "Open::Pick on Int");
        assert_eq!(
            table.pick_type(v_closed),
            Type::I64,
            "Open::Pick on Integer"
        );
        for int in all_ints {
            assert_eq!(
                table.default_open_as(v_int, NumberType::Int(int)),
                int.ty(),
                "v_int as {int:?}"
            );
            assert_eq!(
                table.default_open_as(v_closed, NumberType::Int(int)),
                int.ty(),
                "v_closed as {int:?}"
            );
        }
        for float in all_floats {
            assert_eq!(
                table.default_open_as(v_int, NumberType::Float(float)),
                float.ty(),
                "v_int as {float:?}"
            );
            assert_eq!(
                table.default_open_as(v_closed, NumberType::Float(float)),
                Type::I64,
                "v_closed as {float:?} must stay i64 under Rule J"
            );
        }
    }
}

#[test]
fn kind_float_lattice_should_enforce_numeric_rules() {
    // GIVEN fresh `Int`, `Integer`, `Float`, and `Any` variables
    let mut table = Table::default();
    let v_int = table.fresh(Kind::Int, at(1));
    let v_float = table.fresh(Kind::Float, at(2));
    let v_any = table.fresh(Kind::Any, at(3));
    let v_closed = table.fresh(Kind::Integer, at(4));

    // WHEN checking `Open` modes and `Open::Key` distinctness
    // THEN each slot returns distinct keys and defaults `Kind::Float` to `f64`
    assert_eq!(table.default_open(v_float), Type::F64);
    assert_eq!(table.default_non_local(v_float), Type::F64);
    assert_eq!(table.pick_type(v_float), Type::F64);
    assert_eq!(
        table.default_open_as(v_float, NumberType::Float(FloatType::F32)),
        Type::F32
    );
    assert_eq!(
        table.default_open_as(v_float, NumberType::Int(IntType::I32)),
        Type::F64
    );
    assert_eq!(
        table.key(v_float),
        Type::intern(TypeKind::Infer(InferId(u32::MAX - 3)))
    );
    assert_ne!(table.key(v_float), table.key(v_int));
    assert_ne!(table.key(v_float), table.key(v_closed));
    assert_ne!(table.key(v_float), table.key(v_any));

    // WHEN unifying `Float + Any` and `Int + Float`
    // THEN both narrow to `Kind::Float`
    assert!(table.unify(v_float, v_any).is_some());
    assert!(table.unify(v_int, v_float).is_some());
    assert_eq!(table.default_open(v_int), Type::F64);
    assert_eq!(table.default_open(v_any), Type::F64);
    assert_eq!(
        table.default_open_as(v_int, NumberType::Float(FloatType::F32)),
        Type::F32
    );

    // WHEN unifying `Integer + Float`
    // THEN unification fails without merging the roots
    assert!(table.unify(v_closed, v_float).is_none());

    // WHEN `Written::settle` defaults a `Kind::Float` with an attached `Int` literal check
    // THEN the literal check is drained with `Type::F64`
    let mut table2 = Table::default();
    let i_var = table2.fresh(Kind::Int, at(10));
    table2.literal(i_var, literal(at(10), 9_007_199_254_740_993));
    let f_var = table2.fresh(Kind::Float, at(11));
    assert!(table2.unify(i_var, f_var).is_some());
    let mut target = f_var;
    let written = Written::walk_types(&mut table2, &mut |each| each(&mut target));
    assert_eq!(target, Type::F64);
    assert!(written.waiting.iter().any(|w| matches!(
        w,
        Waiting::Literal { ty, .. } if *ty == Type::F64
    )));
}

#[test]
fn table_queries_should_handle_concrete_poisoned_and_snapshot_states() {
    let mut table = Table::default();
    assert!(!table.closed_int(Type::I64));
    assert_eq!(table.first_use_of(Type::I64), None);
    assert_eq!(table.local_settled_uses(Type::I64), []);
    assert_eq!(table.non_local_open_roots(Type::I64), Vec::<u32>::new());
    assert!(!table.reported_open_non_local(Type::I64));
    table.mark_reported(Type::I64);

    let v = table.fresh(Kind::Any, at(1));
    let int_v = table.fresh(Kind::Int, at(2));
    let int_closed = table.fresh(Kind::Integer, at(3));
    assert!(!table.closed_int(v));
    assert!(table.closed_int(int_closed));
    assert_eq!(table.closed_int_literal(int_v), None);
    assert_eq!(table.closed_int_literal(int_closed), None);

    table.mark_reported(v);
    table.mark_reported(v);
    table.mark_reported(int_v);
    assert!(table.reported_open(v));
    assert_ne!(table.non_local_open_roots(v), Vec::<u32>::new());
    assert_eq!(table.unsettled_non_local_roots(v), Vec::<u32>::new());

    let p = table.fresh(Kind::Any, at(4));
    table.poison(p);
    assert!(table.reported_open_non_local(p));

    // Reversed occurs check (variable on right) and `Kind::Int` non-occurs.
    let r = table.fresh(Kind::Any, at(5));
    let r_root = match r.kind() {
        TypeKind::Infer(id) => id.0,
        _ => unreachable!("fresh should return an infer variable"),
    };
    assert_eq!(table.find_occurs_var(Type::array(r), r), Some(r_root));
    assert_eq!(table.find_occurs_var(int_v, Type::array(int_v)), None);
    assert_eq!(table.find_occurs_var(Type::array(int_v), int_v), None);
    assert_eq!(table.find_occurs_var(Type::I64, Type::STRING), None);

    // Associated type with same interface and different index does not match.
    let iface0 = tir::InterfaceId(0);
    let a0 = Type::intern(TypeKind::Assoc(r, iface0, TypeArgs::NONE, 0));
    let a1 = Type::intern(TypeKind::Assoc(Type::array(r), iface0, TypeArgs::NONE, 1));
    assert_eq!(table.find_occurs_var(a0, a1), None);
    assert_eq!(table.find_mismatch_var(a0, a1), None);

    // Pending owners flush keeps earliest declaration and works while a snapshot is open.
    let shared = table.fresh(Kind::Any, at(10));
    let late = LocalOwner {
        name: Symbol::intern("late"),
        ty: shared,
        decl: at(20),
    };
    let early = LocalOwner {
        name: Symbol::intern("early"),
        ty: shared,
        decl: at(10),
    };
    table.mark_local_as(shared, MarkLocal::Local, Some(late), None);
    let snap = table.snapshot();
    table.mark_local_as(shared, MarkLocal::Local, Some(early), None);
    assert_eq!(
        table.first_open_any_owner(shared).map(|(_, owner)| owner),
        Some(early)
    );
    table.rollback(snap);

    // `settle` is idempotent on repeat calls at the same span.
    table.settle(at(30));
    table.settle(at(30));
    assert!(table.settled(at(30)));
}

#[test]
fn table_rollback_wake_and_write_back_should_handle_held_obligations_and_poisoned_misfits() {
    let mut table = Table::default();
    let v1 = table.fresh(Kind::Any, at(1));
    let v2 = table.fresh(Kind::Any, at(2));
    let int_v = table.fresh(Kind::Integer, at(3));

    // Rollback removes a held argument recorded inside the snapshot.
    let snap = table.snapshot();
    let ok_expr = tir::Expr::new(ExprKind::Int(1), Type::I64, at(4));
    table.hold(at(4), v1, Ok(ok_expr));
    assert!(!table.held_empty());
    table.rollback(snap);
    assert!(table.held_empty());

    // `open_literal_hint` reads tracked literal origins on bare infer variables, and
    // `closed_int_literal` returns `None` once bound.
    assert_eq!(table.open_literal_hint(v1), None);
    let arr_lit = table.fresh_literal(Literal::EmptyArray, at(5));
    let none_lit = table.fresh_literal(Literal::None, at(6));
    assert_eq!(table.open_literal_hint(arr_lit), Some(Literal::EmptyArray));
    assert_eq!(table.open_literal_hint(none_lit), Some(Literal::None));
    assert!(table.unify(int_v, Type::I64).is_some());
    assert_eq!(table.closed_int_literal(int_v), None);

    // `unify` defers an open `Assoc` on the right when binding hits an occurs check, then fails
    // once the deferred pair cannot make progress.
    let iface = tir::InterfaceId(0);
    let right_assoc = Type::intern(TypeKind::Assoc(v2, iface, TypeArgs::NONE, 0));
    assert!(table.unify(v2, right_assoc).is_none());

    // `wake` skips obligations that already moved to another variable or finished.
    let wake_snap = table.snapshot();
    let w1 = table.fresh(Kind::Any, at(10));
    let w2 = table.fresh(Kind::Any, at(11));
    let pair_ty = Type::intern(TypeKind::Struct(
        tir::StructId(0),
        TypeArgs::intern(&[w1, w2]),
    ));
    table.obligation(pair_ty, ObligationId(0));
    // Binding `w1` moves the obligation to `w2`, leaving a stale slot on `w1`.
    assert!(table.unify(w1, Type::I64).is_some());
    // Binding `w2` finishes the obligation.
    assert!(table.unify(w2, Type::I64).is_some());
    assert_ne!(table.ready_since(wake_snap), []);

    // `WriteBack` walks both `Ok(expr)` and `Err(Poisoned)` with `ty` and `found` misfit.
    let a = table.fresh(Kind::Any, at(20));
    let b = table.fresh(Kind::Any, at(21));
    assert!(table.unify(a, Type::I64).is_some());
    assert!(table.unify(b, Type::STRING).is_some());
    let mut ok_res: Checked = Ok(tir::Expr::new(ExprKind::Int(1), a, at(22)));
    let mut roots = 0;
    ok_res.each_root_mut(&mut |_| roots += 1);
    assert_eq!(roots, 1);
    let mut types_seen = 0;
    ok_res.each_type_mut(&mut |_| types_seen += 1);
    assert_eq!(types_seen, 1);
    drop(ok_res.write_back_all(&mut table));

    let mut reports = crate::check::reports::Diagnostics::default();
    let reported = reports.error(DiagnosticKind::ArithmeticOnChar { at: at(23) });
    let mut err_res: Checked = Err(Poisoned {
        found: Some(crate::check::Misfit { ty: b, entry: 0 }),
        ..Poisoned::typed(a, reported)
    });
    err_res.each_root_mut(&mut |_| roots += 1);
    assert_eq!(roots, 1);
    let mut err_types = 0;
    err_res.each_type_mut(&mut |_| err_types += 1);
    assert_eq!(err_types, 2);
    drop(err_res.write_back_all(&mut table));
    if let Err(p) = &err_res {
        assert_eq!(p.ty, Some(Type::I64));
        assert_eq!(p.found.as_ref().map(|m| m.ty), Some(Type::STRING));
    }
}

#[test]
fn table_filters_occurs_and_write_back_edges_should_handle_all_states() {
    let mut table = Table::default();
    let any_v = table.fresh(Kind::Any, at(1));
    let int_v = table.fresh(Kind::Int, at(2));
    let poisoned_v = table.fresh(Kind::Any, at(3));
    let reported_v = table.fresh(Kind::Any, at(4));
    let local_v = table.fresh(Kind::Any, at(5));
    table.poison(poisoned_v);
    table.mark_reported(reported_v);
    table.mark_local_as(
        local_v,
        MarkLocal::Local,
        Some(LocalOwner {
            name: Symbol::intern("loc"),
            ty: local_v,
            decl: at(5),
        }),
        None,
    );

    // `unsettled_non_local_roots` filters out Int, poisoned, reported, and local variables.
    let mixed = Type::intern(TypeKind::Struct(
        tir::StructId(0),
        TypeArgs::intern(&[any_v, int_v, poisoned_v, reported_v, local_v]),
    ));
    assert_eq!(table.unsettled_non_local_roots(mixed).len(), 1);
    assert!(!table.reported_open_non_local(any_v));

    // `first_open_any_owner` ignores Int and poisoned variables.
    assert_eq!(table.first_open_any_owner(int_v), None);
    assert_eq!(table.first_open_any_owner(poisoned_v), None);

    // `local_settled_uses` deduplicates distinct variables sharing one unified root.
    let dup_a = table.fresh(Kind::Any, at(6));
    let dup_b = table.fresh(Kind::Any, at(7));
    table.mark_local_as(
        dup_a,
        MarkLocal::Local,
        Some(LocalOwner {
            name: Symbol::intern("dup"),
            ty: dup_a,
            decl: at(6),
        }),
        None,
    );
    assert!(table.unify(dup_a, dup_b).is_some());
    assert!(table.unify_use(dup_a, Type::I64, at(8)).is_ok());
    let dup_pair = Type::intern(TypeKind::Struct(
        tir::StructId(1),
        TypeArgs::intern(&[dup_a, dup_b]),
    ));
    assert_eq!(table.local_settled_uses(dup_pair).len(), 1);

    // `find_occurs_var` returns `None` for identical types and for already-conflicted roots.
    let conf_v = table.fresh(Kind::Any, at(8));
    let conf_root = match conf_v.kind() {
        TypeKind::Infer(id) => id.0,
        _ => unreachable!("fresh should return an infer variable"),
    };
    assert_eq!(table.find_occurs_var(conf_v, conf_v), None);
    table.set_conflict(conf_root, 0);
    assert_eq!(table.find_occurs_var(conf_v, Type::array(conf_v)), None);
    assert_eq!(table.find_occurs_var(Type::array(conf_v), conf_v), None);

    // `find_mismatch_var` returns `None` for a local root with no first use or differing Assoc
    // interfaces.
    assert_eq!(table.find_mismatch_var(local_v, Type::STRING), None);
    let a0 = Type::intern(TypeKind::Assoc(
        any_v,
        tir::InterfaceId(0),
        TypeArgs::NONE,
        0,
    ));
    let a1 = Type::intern(TypeKind::Assoc(
        Type::I64,
        tir::InterfaceId(1),
        TypeArgs::NONE,
        0,
    ));
    assert_eq!(table.find_mismatch_var(a0, a1), None);

    // `WriteBack::each_type_mut` handles `None` and untyped `Err(Poisoned)` without panicking.
    let mut none_expr: Option<tir::Expr> = None;
    let mut seen = 0;
    none_expr.each_type_mut(&mut |_| seen += 1);
    let mut reports = crate::check::reports::Diagnostics::default();
    let reported = reports.error(DiagnosticKind::ArithmeticOnChar { at: at(9) });
    let mut untyped_err: Checked = Err(Poisoned::untyped(reported));
    untyped_err.each_type_mut(&mut |_| seen += 1);
    assert_eq!(seen, 0);
}

#[test]
fn table_clash_rollback_pending_owners_and_literal_edges_should_handle_all_states() {
    let mut table = Table::default();
    let int_v = table.fresh(Kind::Int, at(2));
    // `can_fill_clash` handles mismatched Assoc bases and nominal-vs-primitive skeletons.
    let hole = Type::intern(TypeKind::Param(
        Symbol::intern("_"),
        crate::types::HOLE_INDEX,
    ));
    let assoc_i = Type::intern(TypeKind::Assoc(
        Type::I64,
        tir::InterfaceId(0),
        TypeArgs::NONE,
        0,
    ));
    let assoc_s = Type::intern(TypeKind::Assoc(
        Type::STRING,
        tir::InterfaceId(0),
        TypeArgs::NONE,
        0,
    ));
    let mut memo = FxHashMap::default();
    assert!(!can_fill_clash(&table, assoc_i, assoc_s, hole, &mut memo));
    let nominal_s = Type::intern(TypeKind::Struct(tir::StructId(0), TypeArgs::NONE));
    assert!(!can_fill_clash(
        &table,
        nominal_s,
        Type::I64,
        hole,
        &mut memo
    ));

    // `unify_use` with empty `Span::new(0, 0)` does not record a bound use.
    let zero_v = table.fresh(Kind::Any, at(10));
    assert!(table.unify_use(zero_v, Type::I64, Span::new(0, 0)).is_ok());

    // Rollback of `Undo::Held` when the held entry was already dropped before rollback.
    let held_snap = table.snapshot();
    let held_v = table.fresh(Kind::Any, at(11));
    table.hold(
        at(11),
        held_v,
        Ok(tir::Expr::new(ExprKind::Int(1), Type::I64, at(11))),
    );
    drop(table.drop_held_ranges(std::slice::from_ref(&(0..1))));
    table.rollback(held_snap);
    assert!(table.held_empty());

    // Pending owners flush picks the earlier declaration when both arrive under a snapshot.
    let pend_v = table.fresh(Kind::Any, at(12));
    let late_owner = LocalOwner {
        name: Symbol::intern("late2"),
        ty: pend_v,
        decl: at(30),
    };
    let early_owner = LocalOwner {
        name: Symbol::intern("early2"),
        ty: pend_v,
        decl: at(15),
    };
    let pend_snap = table.snapshot();
    table.mark_local_as(pend_v, MarkLocal::Local, Some(late_owner), None);
    table.mark_local_as(pend_v, MarkLocal::Local, Some(early_owner), None);
    assert_eq!(
        table.first_open_any_owner(pend_v).map(|(_, owner)| owner),
        Some(early_owner)
    );
    table.rollback(pend_snap);

    // `reported_open_non_local` returns false for a non-local `Kind::Int` (no `Any` roots).
    assert!(!table.reported_open_non_local(int_v));

    // `unify` with a closed `Assoc` on the right fails without deferring.
    let closed_int = table.fresh(Kind::Int, at(13));
    assert!(table.unify(closed_int, assoc_i).is_none());
}

#[test]
fn table_mismatch_conflict_preference_and_literal_order_should_handle_edge_cases() {
    let mut table = Table::default();
    // `find_mismatch_var` returns `None` when a bound local root has no recorded `first_use`.
    let unbound_use_v = table.fresh(Kind::Any, at(14));
    table.mark_local_as(
        unbound_use_v,
        MarkLocal::Local,
        Some(LocalOwner {
            name: Symbol::intern("nou"),
            ty: unbound_use_v,
            decl: at(14),
        }),
        None,
    );
    assert!(table.unify(unbound_use_v, Type::I64).is_some());
    assert_eq!(table.find_mismatch_var(unbound_use_v, Type::STRING), None);

    // `find_occurs_var` short-circuits via `seen` on repeated non-occurring pairs.
    let w = table.fresh(Kind::Any, at(15));
    let rep_l = Type::intern(TypeKind::Struct(
        tir::StructId(2),
        TypeArgs::intern(&[w, w]),
    ));
    let rep_r = Type::intern(TypeKind::Struct(
        tir::StructId(2),
        TypeArgs::intern(&[Type::I64, Type::I64]),
    ));
    assert_eq!(table.find_occurs_var(rep_l, rep_r), None);

    // `pick_conflict` prefers a local conflict over a non-local one when unifying a pair.
    let nl_v = table.fresh(Kind::Any, at(16));
    let loc_v = table.fresh(Kind::Any, at(17));
    table.mark_local_as(
        loc_v,
        MarkLocal::Local,
        Some(LocalOwner {
            name: Symbol::intern("pref"),
            ty: loc_v,
            decl: at(17),
        }),
        None,
    );
    assert!(table.unify(nl_v, Type::I64).is_some());
    assert!(table.unify_use(loc_v, Type::I64, at(18)).is_ok());
    let p_l = Type::intern(TypeKind::Struct(
        tir::StructId(3),
        TypeArgs::intern(&[nl_v, loc_v]),
    ));
    let p_r = Type::intern(TypeKind::Struct(
        tir::StructId(3),
        TypeArgs::intern(&[Type::STRING, Type::BOOL]),
    ));
    assert!(table.unify_use(p_l, p_r, at(19)).is_err());

    // `Table::literal` keeps the earlier literal span when a later literal joins the same var.
    let lit_mark = table.enter_close();
    let lit_v = table.fresh(Kind::Int, at(20));
    table.register_local(lit_v, Symbol::intern("lv"), at(20));
    table.close_held(lit_mark);
    table.literal(lit_v, literal(at(20), 1));
    table.literal(lit_v, literal(at(30), 2));
    assert_eq!(
        table.closed_int_literal(lit_v).map(|c| c.span),
        Some(at(20))
    );
}
