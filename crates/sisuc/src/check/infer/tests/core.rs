use super::*;

#[test]
fn int_should_unify_with_each_number_type_only() {
    let mut table = Table::default();
    for ty in [Type::I64, Type::U8, Type::F64] {
        let var = table.fresh(Kind::Int, at(0));
        assert!(table.unify(var, ty).is_some(), "{ty:?}");
        assert_eq!(table.resolve(var), ty);
    }
    let other = table.fresh(Kind::Int, at(1));
    let var = table.fresh(Kind::Int, at(2));
    assert!(table.unify(var, other).is_some(), "an Int and an Int");
    for ty in [
        Type::STRING,
        Type::BOOL,
        Type::optional(Type::I64),
        Type::array(Type::I64),
    ] {
        let var = table.fresh(Kind::Int, at(3));
        assert!(table.unify(var, ty).is_none(), "{ty:?}");
        assert_eq!(
            table.resolve(var),
            var,
            "a refused unify leaves the variable open"
        );
    }
}

#[test]
fn any_should_refuse_a_type_that_holds_it() {
    let mut table = Table::default();
    let a = table.fresh(Kind::Any, at(0));
    assert!(table.unify(a, Type::array(a)).is_none());
    assert_eq!(table.resolve(a), a);
    // The check reads through a bound variable: `B = [A]` then `A = B` is `A = [A]`.
    let b = table.fresh(Kind::Any, at(1));
    assert!(table.unify(b, Type::array(a)).is_some());
    assert!(table.unify(a, b).is_none());
    assert_eq!(table.resolve(a), a);
    assert!(table.unify(a, Type::array(Type::I64)).is_some());
    assert_eq!(table.resolve(b), Type::array(Type::array(Type::I64)));
}

#[test]
fn rollback_should_remove_each_bind_since_the_snapshot() {
    let mut table = Table::default();
    let a = table.fresh(Kind::Any, at(0));
    let b = table.fresh(Kind::Any, at(1));
    let snapshot = table.snapshot();
    assert!(table.unify(a, Type::I64).is_some());
    assert!(table.unify(b, a).is_some());
    assert_eq!(table.resolve(b), Type::I64);
    table.rollback(snapshot);
    assert_eq!(table.resolve(a), a);
    assert_eq!(table.resolve(b), b);
    // `b` is free again: it can take another type and leave `a` open.
    assert!(table.unify(b, Type::STRING).is_some());
    assert_eq!(table.resolve(a), a);
}

#[test]
fn write_back_should_make_an_open_int_i64() {
    let mut table = Table::default();
    let var = table.fresh(Kind::Int, at(0));
    let mut ty = Type::array(var);
    assert_eq!(write_back(&mut table, &mut ty), []);
    assert_eq!(ty, Type::array(Type::I64));
}

#[test]
fn write_back_should_make_an_int_literal_that_settles_to_f64_a_float() {
    let mut table = Table::default();
    let var = table.fresh(Kind::Int, at(0));
    let mut expr = tir::Expr::new(ExprKind::Int(3), var, at(0));
    assert!(table.unify(var, Type::F64).is_some());
    let written = expr.write_back_all(&mut table);
    assert!(written.unsettled.is_empty() && !written.open);
    assert_eq!(expr.ty, Type::F64);
    assert!(matches!(expr.kind, ExprKind::Float(x) if x.to_bits() == 3.0_f64.to_bits()));
}

#[test]
fn write_back_should_return_one_unsettled_per_open_any() {
    let mut table = Table::default();
    let later = table.fresh(Kind::Any, at(10));
    let earlier = table.fresh(Kind::Any, at(5));
    let apart = table.fresh(Kind::Any, at(20));
    assert!(table.unify(later, earlier).is_some());
    let mut types = [Type::array(later), earlier, Type::optional(apart), later];
    let unsettled: Vec<Vec<Unsettled>> = types
        .iter_mut()
        .map(|ty| write_back(&mut table, ty))
        .collect();
    // The two that unified are one entry, at the first origin in the source, once.
    assert_eq!(
        unsettled,
        [
            vec![Unsettled {
                origin: at(5),
                literal: None,
            }],
            vec![],
            vec![Unsettled {
                origin: at(20),
                literal: None,
            }],
            vec![]
        ]
    );
    assert!(types.iter().all(|ty| ty.holds_infer()));
}

#[test]
fn unsettled_should_name_each_open_any_set_once() {
    let mut table = Table::default();
    let later = table.fresh(Kind::Any, at(10));
    let earlier = table.fresh(Kind::Any, at(5));
    let other = table.fresh(Kind::Any, at(20));
    let int = table.fresh(Kind::Int, at(1));
    assert!(table.unify(later, earlier).is_some());
    let ty = holding(&[Type::optional(later), other, int]);
    // Each set is named at its first origin, in source order; an `Int` is not named.
    assert_eq!(
        table.unsettled(ty),
        [
            Unsettled {
                origin: at(5),
                literal: None,
            },
            Unsettled {
                origin: at(20),
                literal: None,
            },
        ]
    );
    // Both sets were poisoned: each is named once, and `write_back` reports none.
    assert_eq!(table.unsettled(earlier), []);
    assert_eq!(table.unsettled(other), []);
    let mut written = ty;
    assert_eq!(write_back(&mut table, &mut written), []);
}

#[test]
fn unify_of_two_closed_types_should_take_no_snapshot() {
    let mut table = Table::default();
    SNAPSHOTS.set(0);
    assert_eq!(table.unify(Type::I64, Type::I64), Some(Vec::new()));
    assert_eq!(table.unify(Type::optional(Type::I64), Type::U8), None);
    assert_eq!(SNAPSHOTS.get(), 0);
}

#[test]
fn poisoned_variable_should_report_nothing() {
    let mut table = Table::default();
    let any = table.fresh(Kind::Any, at(0));
    let int = table.fresh(Kind::Int, at(1));
    table.literal(int, literal(at(1), 300));
    table.poison(Type::array(any));
    table.poison(int);
    let mut ty = any;
    assert_eq!(write_back(&mut table, &mut ty), []);
    // A literal that a failed use reached waits for nothing.
    assert_eq!(table.unify(int, Type::U8), Some(Vec::new()));
}

#[test]
fn waiting_literal_check_should_report_once_after_a_union() {
    let src = "fn main() {\n    let a = 300\n    let b = 300\n}\n";
    let (first, second) = (nth(src, "300", 0), nth(src, "300", 1));
    with_checker(src, |c| {
        let (a, b) = (
            c.table.fresh(Kind::Int, first),
            c.table.fresh(Kind::Int, second),
        );
        c.table.literal(a, literal(first, 300));
        c.table.literal(b, literal(second, 300));
        assert!(c.unify(a, b));
        assert!(c.diagnostics.is_empty(), "no type yet, so no report");
        assert!(c.unify(a, Type::U8));
        let reported: Vec<(Code, Span)> =
            c.diagnostics.iter().map(|d| (d.code(), d.span())).collect();
        assert_eq!(
            reported,
            [
                (Code::IntegerDoesNotFit, first),
                (Code::IntegerDoesNotFit, second)
            ]
        );
        assert!(c.unify(b, Type::U8));
        assert_eq!(
            c.diagnostics.len(),
            2,
            "a second unify reports nothing more"
        );
    });
}

#[test]
fn negative_literal_should_report_e0042_when_it_settles_to_u8() {
    let src = "fn main() {\n    let a = -9223372036854775808\n}\n";
    let span = nth(src, "-9223372036854775808", 0);
    with_checker(src, |c| {
        let var = c.table.fresh(Kind::Int, span);
        c.table.literal(
            var,
            LiteralCheck {
                span,
                literal: span,
                value: i128::from(i64::MIN),
                negative: Some(span),
            },
        );
        assert!(c.unify(var, Type::U8));
        let reported: Vec<(Code, Span)> =
            c.diagnostics.iter().map(|d| (d.code(), d.span())).collect();
        assert_eq!(reported, [(Code::NegatedU8, span)]);
    });
}

#[test]
fn wide_literal_should_report_e0104_when_it_settles_to_f64() {
    let src = "fn main() {\n    let a = 9007199254740993\n}\n";
    let span = nth(src, "9007199254740993", 0);
    with_checker(src, |c| {
        let var = c.table.fresh(Kind::Int, span);
        c.table.literal(var, literal(span, 9_007_199_254_740_993));
        assert!(c.unify(var, Type::F64));
        let reported: Vec<(Code, Span)> =
            c.diagnostics.iter().map(|d| (d.code(), d.span())).collect();
        assert_eq!(reported, [(Code::NotExactlyF64, span)]);
    });
}

/// The diagnostics of the value of the first `let` of `main` in `src`, by code, span and fix:
/// checked as a join member that `ty` then settles when `member`, else under the type `ty`.
fn literal_reports(src: &str, ty: Type, member: bool) -> Vec<(Code, Span, Vec<Fix>)> {
    let program = parse_ok(src);
    let Some(ast::Item::Function(main)) = program.items.first() else {
        panic!("the program should start with `main`");
    };
    let ast::StmtKind::Let { init, .. } = &main.body.stmts[0].kind else {
        panic!("`main` should start with a `let`");
    };
    with_checker(src, |c| {
        if member {
            let Ok(value) = c.expr(init, Expectation::Member) else {
                panic!("the member should check");
            };
            assert!(c.unify(value.ty, ty));
        } else {
            drop(c.expr(init, Expectation::Required(ty, Origin::None)));
        }
        (c.diagnostics.iter())
            .map(|d| (d.code(), d.span(), d.fixes().to_vec()))
            .collect()
    })
}

#[test]
fn negated_member_literal_should_report_e0104_at_its_operand() {
    // The `-` stands outside the token, and the fix writes the operand only.
    let src = "fn main() {\n    let x: f64 = -9007199254740993\n}\n";
    let member = literal_reports(src, Type::F64, true);
    let [(code, span, _)] = &member[..] else {
        panic!("one diagnostic should be reported, not {}", member.len());
    };
    assert_eq!(
        (*code, *span),
        (Code::NotExactlyF64, nth(src, "9007199254740993", 0))
    );
    assert_eq!(member, literal_reports(src, Type::F64, false));
}

#[test]
fn member_literal_in_parentheses_should_name_its_token() {
    // The parentheses stand outside the token: E0040 covers them, and its text does not.
    let src = "fn main() {\n    let x: u8 = (300)\n}\n";
    let program = parse_ok(src);
    let Some(ast::Item::Function(main)) = program.items.first() else {
        panic!("the program should start with `main`");
    };
    let ast::StmtKind::Let { init, .. } = &main.body.stmts[0].kind else {
        panic!("`main` should start with a `let`");
    };
    with_checker(src, |c| {
        let Ok(value) = c.expr(init, Expectation::Member) else {
            panic!("the member should check");
        };
        let ready = c
            .table
            .unify(value.ty, Type::U8)
            .expect("the literal should take `u8`");
        let [Waiting::Literal { check, .. }] = ready[..] else {
            panic!("the literal's check should be ready");
        };
        assert_eq!(c.source.text(check.literal), "300");
    });
    let member = literal_reports(src, Type::U8, true);
    assert_eq!(member.len(), 1, "E0040 should be reported once");
    assert_eq!(member, literal_reports(src, Type::U8, false));
}

#[test]
fn obligation_on_a_type_with_no_open_variable_should_be_ready_at_once() {
    let mut table = Table::default();
    let a = table.fresh(Kind::Any, at(0));
    assert!(table.unify(a, Type::I64).is_some());
    let snapshot = table.snapshot();
    // `[A]` holds no open variable: `A` has its type.
    table.obligation(Type::array(a), ObligationId(1));
    let ready = Waiting::Obligation {
        id: ObligationId(1),
        ty: Type::array(Type::I64),
    };
    assert_eq!(table.keep(snapshot), [ready]);
}

#[test]
fn waiting_check_inside_a_rolled_back_snapshot_should_report_nothing() {
    let mut table = Table::default();
    let var = table.fresh(Kind::Int, at(0));
    table.literal(var, literal(at(0), 300));
    let snapshot = table.snapshot();
    assert_eq!(table.unify(var, Type::U8), Some(Vec::new()));
    table.rollback(snapshot);
    let snapshot = table.snapshot();
    assert_eq!(
        table.keep(snapshot),
        Vec::new(),
        "the rollback took the queued check"
    );
    // Kept, the check is returned once, and the variable has its type.
    let snapshot = table.snapshot();
    assert_eq!(table.unify(var, Type::U8), Some(Vec::new()));
    let ready = table.keep(snapshot);
    assert_eq!(
        ready,
        [Waiting::Literal {
            check: literal(at(0), 300),
            ty: Type::U8,
            use_at: None,
        }]
    );
    assert_eq!(table.unify(var, Type::U8), Some(Vec::new()));
}

#[test]
fn waiting_negation_inside_a_rolled_back_snapshot_should_not_leak() {
    let mut table = Table::default();
    let var = table.fresh(Kind::Int, at(0));
    table.register_local(var, Symbol::intern("n"), at(0));
    let snapshot = table.snapshot();
    table.negation(var, at(4));
    table.rollback(snapshot);
    let ready = table
        .unify_use(var, Type::U8, at(8))
        .expect("the variable should take `u8`");
    assert!(ready.is_empty(), "rolled-back negation should not fire");
}

#[test]
fn obligation_should_wait_for_the_last_variable() {
    let mut table = Table::default();
    let (a, b) = (table.fresh(Kind::Any, at(0)), table.fresh(Kind::Any, at(1)));
    table.obligation(Type::array(a), ObligationId(7));
    table.obligation(Type::optional(b), ObligationId(8));
    table.obligation(
        Type::intern(TypeKind::Struct(
            tir::StructId(0),
            TypeArgs::intern(&[a, b]),
        )),
        ObligationId(9),
    );
    let ready = table.unify(a, Type::I64).expect("A should unify");
    assert_eq!(
        ready,
        [Waiting::Obligation {
            id: ObligationId(7),
            ty: Type::array(Type::I64)
        }]
    );
    let ready = table.unify(b, Type::STRING).expect("B should unify");
    assert_eq!(ready.len(), 2);
}

#[test]
fn default_open_should_show_an_open_int_as_i64() {
    let mut table = Table::default();
    let int = table.fresh(Kind::Int, at(0));
    let any = table.fresh(Kind::Any, at(1));
    let shown = table.default_open(Type::array(Type::optional(int)));
    assert_eq!(shown, Type::array(Type::optional(Type::I64)));
    assert_eq!(table.default_open(Type::array(any)), Type::array(any));
    // It binds nothing: the literal can still settle to `u8`.
    assert!(table.unify(int, Type::U8).is_some());
}

/// The write-back of the one type `ty`: the walk of a function, over that type alone.
fn write_back(table: &mut Table, ty: &mut Type) -> Vec<Unsettled> {
    let mut written = Written::default();
    written.settle(table, *ty);
    written.put(table, ty);
    written.unsettled
}

/// A seeded random run of `fresh`, `unify`, `poison`, `mark_local`, `enter_close`,
/// `close_held`, `snapshot`, `rollback` and `keep`. After each step, `resolve`, `default_open`,
/// `key`, `pick_type` and `holds_local` match an empty-memo walk. So no memo entry outlives a
/// change that it read. A rollback can make an unread old entry valid again.
#[test]
fn rebuilt_types_should_match_a_rebuild_with_an_empty_memo() {
    for seed in 1..=100_u64 {
        let mut state = seed;
        let mut next = |below: usize| {
            // xorshift64: the run is the same for each seed.
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            usize::try_from(state % below as u64).expect("the value should fit a usize")
        };
        let mut table = Table::default();
        let (mut vars, mut types, mut open, mut closes) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for step in 0..120 {
            match next(11) {
                0 | 1 => {
                    let kind = if next(3) == 0 { Kind::Int } else { Kind::Any };
                    vars.push(table.fresh(kind, at(step)));
                }
                2..=4 if !vars.is_empty() => {
                    let a = random_type(&mut next, &vars, 3);
                    let b = random_type(&mut next, &vars, 3);
                    types.extend([a, b]);
                    drop(table.unify(a, b));
                }
                5 if !vars.is_empty() => table.poison(vars[next(vars.len())]),
                6 => open.push(table.snapshot()),
                7 if !vars.is_empty() => {
                    let ty = random_type(&mut next, &vars, 3);
                    types.push(ty);
                    table.mark_local(ty);
                }
                8 => closes.push(table.enter_close()),
                9 => {
                    if let Some(mark) = closes.pop()
                        && mark.0 <= table.touched.len()
                    {
                        table.close_held(mark);
                    }
                }
                _ => match open.pop() {
                    Some(snapshot) if next(2) == 0 => {
                        table.rollback(snapshot);
                        closes.retain(|mark| mark.0 <= table.touched.len());
                    }
                    Some(snapshot) => {
                        drop(table.keep(snapshot));
                    }
                    None => {}
                },
            }
            let read: Vec<Type> = (types.iter().chain(&vars))
                .filter(|_| next(2) == 0)
                .copied()
                .collect();
            for ty in read {
                for (open, read) in [
                    (Open::Keep, table.resolve(ty)),
                    (Open::Default, table.default_open(ty)),
                    (Open::DefaultNonLocal, table.default_non_local(ty)),
                    (Open::Key, table.key(ty)),
                    (Open::Pick, table.pick_type(ty)),
                ] {
                    let fresh = table
                        .rebuild_in(ty, open, &mut Memo::default(), &mut None)
                        .expect("unbounded rebuild should not hit a budget")
                        .0;
                    assert_eq!(read, fresh, "seed {seed}, step {step}");
                }
                let holds = table.holds_local(ty);
                let fresh_flags = table.open_flags_in(ty, &mut LocalMemo::default()).0;
                let fresh_holds = (fresh_flags & OPEN_LOCAL) != 0;
                let direct_holds = table
                    .open_roots(ty)
                    .iter()
                    .any(|&root| table.sets.root(root).of_local());
                assert_eq!(holds, fresh_holds, "holds memo seed {seed}, step {step}");
                assert_eq!(holds, direct_holds, "holds direct seed {seed}, step {step}");
                let non_local = table.holds_non_local(ty);
                let direct_non_local = table
                    .open_roots(ty)
                    .iter()
                    .any(|&root| !table.sets.root(root).of_local());
                assert_eq!(
                    non_local, direct_non_local,
                    "non_local direct seed {seed}, step {step}"
                );
            }
        }
    }
}

/// A rollback puts back the stamp that a variable had when the snapshot was taken, not an
/// older one. So an entry that a change before the snapshot made stale stays stale.
#[test]
fn rollback_should_keep_an_entry_stale_that_a_change_before_it_made_stale() {
    let mut table = Table::default();
    let (a, c) = (table.fresh(Kind::Any, at(0)), table.fresh(Kind::Int, at(1)));
    let ty = Type::array(a);
    assert_eq!(table.default_open(ty), ty);
    // `a` stays the root, and its set is an `Int` now.
    table.unify(a, c).expect("two variables should unify");
    let snapshot = table.snapshot();
    table.poison(a);
    table.rollback(snapshot);
    assert_eq!(table.default_open(ty), Type::array(Type::I64));
}

/// A random type of at most `depth` levels over the variables `vars`.
fn random_type(next: &mut impl FnMut(usize) -> usize, vars: &[Type], depth: u32) -> Type {
    let pick = if depth == 0 { next(3) } else { next(7) };
    match pick {
        0 => vars[next(vars.len())],
        1 => Type::I64,
        2 => Type::BOOL,
        3 => Type::array(random_type(next, vars, depth - 1)),
        4 => Type::optional(random_type(next, vars, depth - 1)),
        _ => holding(&[
            random_type(next, vars, depth - 1),
            random_type(next, vars, depth - 1),
        ]),
    }
}

#[test]
fn write_back_should_report_each_independent_any_set_of_a_type() {
    let mut table = Table::default();
    let (a, b) = (table.fresh(Kind::Any, at(3)), table.fresh(Kind::Any, at(8)));
    let mut expr = tir::Expr::new(ExprKind::Unit, holding(&[a, b]), at(0));
    let written = expr.write_back_all(&mut table);
    assert_eq!(
        written.unsettled,
        [
            Unsettled {
                origin: at(3),
                literal: None,
            },
            Unsettled {
                origin: at(8),
                literal: None,
            },
        ]
    );
}

/// The obligation visits that settling `n` independent obligations costs.
fn obligation_visits(n: usize) -> usize {
    let mut table = Table::default();
    let vars: Vec<Type> = (0..n).map(|i| table.fresh(Kind::Any, at(i))).collect();
    for (i, &var) in vars.iter().enumerate() {
        table.obligation(Type::array(var), ObligationId(i));
    }
    OBLIGATION_VISITS.set(0);
    for &var in &vars {
        let ready = table.unify(var, Type::I64).expect("A should unify");
        assert_eq!(ready.len(), 1, "a bind readies its own obligation only");
    }
    OBLIGATION_VISITS.get()
}

#[test]
fn bind_should_visit_only_its_own_obligations() {
    // Each bind looks at its own obligation: the work stays linear in the obligations.
    assert!(obligation_visits(100) <= 200);
    assert!(obligation_visits(200) <= 400);
}

#[test]
fn bind_should_wake_an_obligation_of_a_variable_that_is_no_root() {
    let mut table = Table::default();
    let [a, c, d] = [0, 1, 2].map(|i| table.fresh(Kind::Any, at(i)));
    table.obligation(Type::array(a), ObligationId(1));
    assert!(table.unify(c, d).is_some());
    // `a` joins the bigger set, so it is no root now.
    assert!(table.unify(a, c).is_some());
    let ready = table.unify(c, Type::I64).expect("C should unify");
    assert_eq!(ready.len(), 1);
}

#[test]
fn rollback_should_put_a_moved_obligation_back() {
    let mut table = Table::default();
    let (a, b) = (table.fresh(Kind::Any, at(0)), table.fresh(Kind::Any, at(1)));
    table.obligation(holding(&[a, b]), ObligationId(1));
    // One of the two binds moves the obligation, whichever variable it waits at.
    for var in [a, b] {
        let snapshot = table.snapshot();
        assert!(table.unify(var, Type::I64).is_some());
        table.rollback(snapshot);
    }
    let mut ready = table.unify(a, Type::I64).expect("A should unify");
    ready.extend(table.unify(b, Type::I64).expect("B should unify"));
    assert_eq!(ready.len(), 1);
}

/// The types that writing back `n` nested inferred types rebuilds: `A_0` is `i64` and each
/// `A_i` is `[A_(i-1)]`, and each of them is the type of a node.
fn rebuilds(n: usize) -> usize {
    let mut table = Table::default();
    let vars: Vec<Type> = (0..n).map(|i| table.fresh(Kind::Any, at(i))).collect();
    assert!(table.unify(vars[0], Type::I64).is_some());
    for pair in vars.windows(2) {
        assert!(table.unify(pair[1], Type::array(pair[0])).is_some());
    }
    let nodes = vars
        .iter()
        .map(|&var| tir::Expr::new(ExprKind::Unit, var, at(0)))
        .collect();
    let mut expr = tir::Expr::new(ExprKind::ArrayLit(nodes), Type::UNIT, at(0));
    REBUILDS.set(0);
    WALKED.set(0);
    let written = expr.write_back_all(&mut table);
    assert!(!written.open);
    REBUILDS.get()
}

#[test]
fn settle_should_walk_each_type_once_for_a_function() {
    rebuilds(200);
    assert!(WALKED.get() <= 4 * 200, "{}", WALKED.get());
}

#[test]
fn write_back_should_rebuild_each_type_once_for_a_function() {
    assert!(rebuilds(100) <= 400, "{}", rebuilds(100));
    assert!(rebuilds(200) <= 800, "{}", rebuilds(200));
}

#[test]
fn rollback_should_restore_a_union() {
    let mut table = Table::default();
    let (a, b) = (table.fresh(Kind::Any, at(0)), table.fresh(Kind::Any, at(1)));
    let snapshot = table.snapshot();
    assert!(table.unify(a, b).is_some());
    assert!(table.unify(a, Type::I64).is_some());
    table.rollback(snapshot);
    assert!(table.unify(a, Type::STRING).is_some());
    assert!(table.unify(b, Type::I64).is_some());
    assert_eq!(table.resolve(a), Type::STRING);
    assert_eq!(table.resolve(b), Type::I64);
}

#[test]
fn rollback_should_undo_a_union_under_a_longer_path() {
    // A walk inside the snapshot must not halve a path through the union that is undone.
    let mut table = Table::default();
    let [one, two, three, four, five] = [0, 1, 2, 3, 4].map(|i| table.fresh(Kind::Any, at(i)));
    assert!(table.unify(one, two).is_some());
    assert!(table.unify(three, four).is_some());
    assert!(table.unify(four, five).is_some());
    let snapshot = table.snapshot();
    assert!(table.unify(two, three).is_some());
    assert_eq!(table.resolve(two), table.resolve(five));
    table.rollback(snapshot);
    assert!(table.unify(three, Type::I64).is_some());
    assert!(
        table.resolve(two).holds_infer(),
        "`two` is not in the set of `three` any more"
    );
    assert_eq!(table.resolve(two), table.resolve(one));
    assert_eq!(table.resolve(five), Type::I64);
}

#[test]
fn failed_unify_should_leave_no_partial_bind() {
    let mut table = Table::default();
    let a = table.fresh(Kind::Any, at(0));
    let class =
        |args: &[Type]| Type::intern(TypeKind::Struct(tir::StructId(0), TypeArgs::intern(args)));
    // `A` binds to `i64` before the second pair, `i64` and `string`, fails.
    assert!(
        table
            .unify(class(&[Type::I64, a]), class(&[Type::STRING, Type::I64]))
            .is_none()
    );
    assert_eq!(table.resolve(a), a);
}

#[test]
fn rollback_should_undo_a_poison() {
    let mut table = Table::default();
    let int = table.fresh(Kind::Int, at(0));
    table.literal(int, literal(at(0), 300));
    let snapshot = table.snapshot();
    table.poison(int);
    table.rollback(snapshot);
    assert_eq!(table.unify(int, Type::U8).map(|ready| ready.len()), Some(1));
}

#[test]
fn union_should_keep_the_poison_of_either_set() {
    let mut table = Table::default();
    let (a, b) = (table.fresh(Kind::Int, at(0)), table.fresh(Kind::Int, at(1)));
    table.literal(a, literal(at(0), 300));
    table.literal(b, literal(at(1), 300));
    table.poison(a);
    assert!(table.unify(b, a).is_some());
    assert_eq!(table.unify(a, Type::U8), Some(Vec::new()));
}

#[test]
fn rollback_should_make_a_done_obligation_wait_again() {
    let mut table = Table::default();
    let a = table.fresh(Kind::Any, at(0));
    table.obligation(Type::array(a), ObligationId(1));
    let snapshot = table.snapshot();
    assert_eq!(table.unify(a, Type::I64), Some(Vec::new()));
    table.rollback(snapshot);
    let ready = table.unify(a, Type::I64).expect("A should unify");
    assert_eq!(ready.len(), 1);
}

#[test]
fn rollback_should_remove_a_check_made_in_the_snapshot() {
    let mut table = Table::default();
    let (int, any) = (table.fresh(Kind::Int, at(0)), table.fresh(Kind::Any, at(1)));
    let snapshot = table.snapshot();
    table.literal(int, literal(at(0), 300));
    table.obligation(Type::array(any), ObligationId(1));
    table.rollback(snapshot);
    assert_eq!(table.unify(int, Type::U8), Some(Vec::new()));
    assert_eq!(table.unify(any, Type::I64), Some(Vec::new()));
}

#[test]
fn type_that_holds_a_variable_should_count_as_maybe_counted() {
    // The checker asks before `write_back`: no answer here may panic.
    let mut table = Table::default();
    let var = table.fresh(Kind::Int, at(0));
    assert!(var.is_counted(&[], &[]));
}

#[test]
fn checker_keep_should_report_the_checks_that_the_table_gives_back() {
    let src = "fn main() {\n    let a = 300\n}\n";
    let span = nth(src, "300", 0);
    with_checker(src, |c| {
        let var = c.table.fresh(Kind::Int, span);
        c.table.literal(var, literal(span, 300));
        let snapshot = c.table.snapshot();
        assert!(c.unify(var, Type::U8));
        assert!(c.diagnostics.is_empty(), "the check waits for the snapshot");
        c.keep_snapshot(snapshot);
        let reported: Vec<Code> = c.diagnostics.iter().map(Diagnostic::code).collect();
        assert_eq!(reported, [Code::IntegerDoesNotFit]);
    });
}

#[test]
fn int_of_a_pending_join_should_stay_open_to_f64() {
    let mut table = Table::default();
    let mark = table.enter_close();
    let var = table.fresh(Kind::Int, at(0));
    table.close_held(mark);
    assert!(!table.closed_int(var));
    assert!(table.unify(var, Type::F64).is_some());
    assert_eq!(table.resolve(var), Type::F64);
}

#[test]
fn closed_int_should_not_unify_with_f64() {
    let mut table = Table::default();
    let mark = table.enter_close();
    let var = table.fresh(Kind::Int, at(0));
    table.mark_local(var);
    table.close_held(mark);
    assert!(table.closed_int(var));
    assert!(table.unify(var, Type::F64).is_none());
    assert!(table.closed_int(var));
    assert!(table.unify(var, Type::I64).is_some());
    assert_eq!(table.resolve(var), Type::I64);
}

#[test]
fn closed_int_should_unify_with_u8() {
    let mut table = Table::default();
    let mark = table.enter_close();
    let var = table.fresh(Kind::Int, at(0));
    table.literal(var, literal(at(0), 300));
    table.mark_local(var);
    table.close_held(mark);
    assert!(table.closed_int(var));
    let other = table.fresh(Kind::Int, at(1));
    assert!(table.unify(var, other).is_some());
    assert!(table.closed_int(other));
    assert!(table.unify(other, Type::F64).is_none());
    let ready = table
        .unify(var, Type::U8)
        .expect("closed Int should take u8");
    assert_eq!(ready.len(), 1);
    assert_eq!(table.resolve(var), Type::U8);
    assert_eq!(table.resolve(other), Type::U8);
}

#[test]
fn int_of_an_open_join_should_stay_open_to_f64() {
    let mut table = Table::default();
    let mark = table.enter_close();
    let var = table.fresh(Kind::Int, at(0));
    table.mark_local(var);
    assert!(table.holds_local(var));
    assert!(!table.closed_int(var));
    let snapshot = table.snapshot();
    assert!(table.unify(var, Type::F64).is_some());
    assert_eq!(table.resolve(var), Type::F64);
    table.rollback(snapshot);
    table.close_held(mark);
    assert!(table.closed_int(var));
    assert!(table.unify(var, Type::F64).is_none());
}

#[test]
fn pick_type_should_read_only_a_closed_int_as_i64() {
    let mut table = Table::default();
    let open_bare = table.fresh(Kind::Int, at(0));
    let open_any = table.fresh(Kind::Any, at(1));
    let mark = table.enter_close();
    let closed = table.fresh(Kind::Int, at(2));
    table.mark_local(closed);
    table.close_held(mark);
    let unclosed_local = table.fresh(Kind::Int, at(3));
    table.mark_local(unclosed_local);
    assert_eq!(table.pick_type(closed), Type::I64);
    assert_eq!(table.pick_type(Type::array(closed)), Type::array(Type::I64));
    assert_eq!(
        table.pick_type(Type::optional(closed)),
        Type::optional(Type::I64)
    );
    assert_eq!(table.pick_type(open_bare), open_bare);
    assert_eq!(table.pick_type(unclosed_local), unclosed_local);
    assert_eq!(table.pick_type(open_any), open_any);
    assert_eq!(
        table.pick_type(Type::array(open_bare)),
        Type::array(open_bare)
    );
}

#[test]
fn inner_close_should_not_close_its_parents_literal() {
    let mut table = Table::default();
    let outer = table.enter_close();
    let parent = table.fresh(Kind::Int, at(0));
    table.mark_local(parent);
    let inner = table.enter_close();
    let child = table.fresh(Kind::Int, at(1));
    table.mark_local(child);
    table.close_held(inner);
    assert!(table.closed_int(child));
    assert!(!table.closed_int(parent));
    let snapshot = table.snapshot();
    assert!(table.unify(parent, Type::F64).is_some());
    table.rollback(snapshot);
    table.close_held(outer);
    assert!(table.closed_int(parent));
    assert!(table.unify(parent, Type::F64).is_none());
}

#[test]
fn union_after_a_close_should_close_at_the_next() {
    let mut table = Table::default();
    let first = table.enter_close();
    let local = table.fresh(Kind::Any, at(0));
    table.mark_local(local);
    table.close_held(first);
    assert!(table.holds_local(local));
    assert!(!table.closed_int(local));
    let next = table.enter_close();
    let lit = table.fresh(Kind::Int, at(1));
    assert!(table.unify(local, lit).is_some());
    assert!(!table.closed_int(local));
    let snapshot = table.snapshot();
    assert!(table.unify(local, Type::F64).is_some());
    table.rollback(snapshot);
    table.close_held(next);
    assert!(table.closed_int(local));
    assert!(table.closed_int(lit));
    assert!(table.unify(local, Type::F64).is_none());
    assert!(table.unify(local, Type::U8).is_some());
}

#[test]
fn bind_of_a_local_root_should_mark_its_parts() {
    let mut table = Table::default();
    let v1 = table.fresh(Kind::Any, at(0));
    let v2 = table.fresh(Kind::Any, at(1));
    table.mark_local(v1);
    table.mark_local(v2);
    let mark = table.enter_close();
    let n1 = table.fresh(Kind::Int, at(2));
    let n2 = table.fresh(Kind::Int, at(3));
    // Bind with the local root on the left and on the right.
    assert!(table.unify(v1, Type::optional(n1)).is_some());
    assert!(table.unify(Type::array(n2), v2).is_some());
    assert!(table.holds_local(n1));
    assert!(table.holds_local(n2));
    assert!(!table.closed_int(n1));
    assert!(!table.closed_int(n2));
    table.close_held(mark);
    assert!(table.closed_int(n1));
    assert!(table.closed_int(n2));
    assert!(table.unify(n1, Type::F64).is_none());
    assert!(table.unify(n2, Type::F64).is_none());
}

#[test]
fn rollback_should_take_back_the_local_mark() {
    let mut table = Table::default();
    let a = table.fresh(Kind::Int, at(0));
    let holder = table.fresh(Kind::Any, at(1));
    table.mark_local(holder);
    let inner = table.fresh(Kind::Int, at(2));
    let snapshot = table.snapshot();
    let mark = table.enter_close();
    table.mark_local(a);
    assert!(table.unify(holder, Type::optional(inner)).is_some());
    assert!(table.holds_local(a));
    assert!(table.holds_local(inner));
    table.close_held(mark);
    assert!(table.closed_int(a));
    assert!(table.closed_int(inner));
    table.rollback(snapshot);
    assert!(!table.holds_local(a));
    assert!(!table.holds_local(inner));
    assert!(!table.closed_int(a));
    assert!(!table.closed_int(inner));
    // Closing now must not close `a` or `inner` because neither is held by a local.
    let after = table.enter_close();
    let other = table.fresh(Kind::Int, at(3));
    assert!(table.unify(a, other).is_some());
    table.close_held(after);
    assert!(!table.closed_int(a));
    // Marking `a` again must still work because the memo entry was rolled back too.
    let again = table.enter_close();
    table.mark_local(a);
    table.close_held(again);
    assert!(table.closed_int(a));
}

#[test]
fn carried_entries_should_close_at_their_join() {
    let mut table = Table::default();
    let local = table.fresh(Kind::Any, at(0));
    table.mark_local(local);
    let loop_mark = table.enter_close();
    let stmt_mark = table.enter_close();
    let val_mark = table.enter_close();
    let lit = table.fresh(Kind::Int, at(1));
    assert!(table.unify(local, lit).is_some());
    let carried = table.take_touched(val_mark);
    table.close_held(stmt_mark);
    assert!(!table.closed_int(local));
    let snapshot = table.snapshot();
    assert!(table.unify(local, Type::F64).is_some());
    table.rollback(snapshot);
    table.push_touched(carried);
    table.close_held(loop_mark);
    assert!(table.closed_int(local));
    assert!(table.unify(local, Type::F64).is_none());
}

#[test]
fn local_array_chain_should_walk_each_type_once_in_mark_local_and_holds_local() {
    let measure = |n: usize| {
        let mut table = Table::default();
        let mut local_ty = table.fresh(Kind::Int, at(0));
        let mut bare_ty = table.fresh(Kind::Int, at(1));
        MARK_LOCAL_ENTRIES.set(0);
        MARK_LOCAL_STEPS.set(0);
        HOLDS_LOCAL_STEPS.set(0);
        table.mark_local(local_ty);
        assert!(table.holds_local(local_ty));
        assert!(!table.holds_local(bare_ty));
        for _ in 0..n {
            local_ty = Type::array(local_ty);
            bare_ty = Type::array(bare_ty);
            table.mark_local(local_ty);
            assert!(table.holds_local(local_ty));
            assert!(!table.holds_local(bare_ty));
        }
        (
            MARK_LOCAL_ENTRIES.get(),
            MARK_LOCAL_STEPS.get(),
            HOLDS_LOCAL_STEPS.get(),
        )
    };
    let (a, b, c) = (measure(40), measure(80), measure(120));
    crate::mir::tests::assert_near_linear_for("mark_local entries: ", a.0, b.0, c.0);
    crate::mir::tests::assert_near_linear_for("mark_local steps: ", a.1, b.1, c.1);
    crate::mir::tests::assert_near_linear_for("holds_local steps: ", a.2, b.2, c.2);
}

#[test]
fn open_lets_then_closes_should_walk_linearly_in_keeps_open() {
    use std::fmt::Write;
    let measure = |k: usize| {
        let mut src = String::from("fn main() {\n    let c = true\n    print(\"{c}\")\n");
        for i in 0..k {
            let _ = writeln!(src, "    let _x{i:05} = 1");
        }
        for _ in 0..k {
            src.push_str("    print(if c { 1 } else { 2 })\n");
        }
        src.push_str("}\n");
        HOLDS_LOCAL_STEPS.set(0);
        VISITS.set(0);
        WALKED.set(0);
        let (_, ds) = crate::check::tests::checked(&src);
        assert!(ds.is_empty(), "{ds:?}");
        let steps = HOLDS_LOCAL_STEPS.get() + VISITS.get() + WALKED.get();
        assert!(
            steps >= k,
            "closes should visit at least one inference entry per close"
        );
        steps
    };
    let (a, b, c) = (measure(40), measure(80), measure(120));
    crate::mir::tests::assert_near_linear_for("open lets then closes steps: ", a, b, c);
}

#[test]
fn open_pair_nest_should_read_close_held_entries_linearly() {
    let measure = |k: usize| {
        let mut pair = String::from("x");
        for _ in 0..=k {
            pair = format!("Pair(a: {pair}, b: 1)");
        }
        let src = format!(
            "struct Pair<A, B> {{\n    a: A\n    b: B\n}}\nfn main() {{\n    let x = 1\n    let v = {pair}\n    let _first = v.a\n    print(v.b)\n}}\n"
        );
        CLOSE_HELD_ENTRIES.set(0);
        let (_, ds) = crate::check::tests::checked(&src);
        assert!(ds.is_empty(), "{ds:?}");
        CLOSE_HELD_ENTRIES.get()
    };
    let (a, b, c) = (measure(10), measure(20), measure(30));
    crate::mir::tests::assert_near_linear_for("close_held entries: ", a, b, c);
}

#[test]
fn closed_int_operand_beside_f64_should_fail_join_operands_without_panicking() {
    let src = "fn main() {\n    let a = 1 + 1.5\n}\n";
    let program = parse_ok(src);
    let Some(ast::Item::Function(main)) = program.items.first() else {
        panic!("the program should start with `main`");
    };
    let ast::StmtKind::Let { init, .. } = &main.body.stmts[0].kind else {
        panic!("the first statement should be `let`");
    };
    let ast::ExprKind::Binary {
        lhs, rhs, op_span, ..
    } = &init.kind
    else {
        panic!("the initializer should be binary");
    };
    for closed_first in [true, false] {
        with_checker(src, |c| {
            let mark = c.table.enter_close();
            let closed = c.table.fresh(Kind::Int, lhs.span);
            c.table.mark_local(closed);
            c.table.close_held(mark);
            let int_val = tir::Expr::new(ExprKind::Int(1), closed, lhs.span);
            let float_val = tir::Expr::new(ExprKind::Float(1.5), Type::F64, rhs.span);
            let (exprs, mut values) = if closed_first {
                ([lhs.as_ref(), rhs.as_ref()], [Ok(int_val), Ok(float_val)])
            } else {
                ([rhs.as_ref(), lhs.as_ref()], [Ok(float_val), Ok(int_val)])
            };
            let joined = c.join_operands(
                crate::check::join::JoinForm::Operator,
                *op_span,
                (&exprs, &mut values),
                None,
                |_, _, _| None,
            );
            assert!(
                joined.is_err(),
                "closed Int beside f64 (closed_first={closed_first}) should fail join"
            );
            let codes: Vec<Code> = c.diagnostics.iter().map(Diagnostic::code).collect();
            assert!(codes.contains(&Code::Mismatch), "{codes:?}");
        });
    }
}

#[test]
fn closed_int_operand_beside_u8_should_unify_in_join_operands() {
    let src = "fn main() {\n    let a = 1 + 2\n}\n";
    let program = parse_ok(src);
    let Some(ast::Item::Function(main)) = program.items.first() else {
        panic!("the program should start with `main`");
    };
    let ast::StmtKind::Let { init, .. } = &main.body.stmts[0].kind else {
        panic!("the first statement should be `let`");
    };
    let ast::ExprKind::Binary {
        lhs, rhs, op_span, ..
    } = &init.kind
    else {
        panic!("the initializer should be binary");
    };
    with_checker(src, |c| {
        let mark = c.table.enter_close();
        let closed = c.table.fresh(Kind::Int, lhs.span);
        c.table.mark_local(closed);
        c.table.close_held(mark);
        let mut values = [
            Ok(tir::Expr::new(ExprKind::Int(1), closed, lhs.span)),
            Ok(tir::Expr::new(ExprKind::Int(2), Type::U8, rhs.span)),
        ];
        let joined = c.join_operands(
            crate::check::join::JoinForm::Operator,
            *op_span,
            (&[lhs.as_ref(), rhs.as_ref()], &mut values),
            None,
            |_, _, _| None,
        );
        assert_eq!(joined.ok(), Some(Type::U8));
        assert_eq!(c.table.resolve(closed), Type::U8);
    });
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "inference and shape edge cases share one table setup"
)]
fn infer_and_shape_helpers_should_cover_obligation_owner_watch_and_function_edges() {
    use crate::ast::ParamMode;
    use crate::check::infer::shape::{
        AlphaMap, LiveAnyDag, alpha_eq_args, can_fill_clash, has_multiple_hole_places, leaf_fits,
        leaf_fits_exact, subst_partial_args, subst_sparse,
    };

    // 1. `infer.rs` edges: `mark_obligation_done` (track_final false & true), `narrow_to_integer`
    // on non-Infer, `take_touched` empty inside snapshot, `unsettled` after `mark_reported`,
    // `set_owner` ordering, `Undo::LocalMemo { was: Some(..) }` rollback.
    let mut table = Table::default();
    let v_ob1 = table.fresh(Kind::Any, at(0));
    let v_ob2 = table.fresh(Kind::Any, at(1));
    table.obligation(v_ob1, ObligationId(0));
    table.mark_obligation_done(0);
    table.set_track_final(true);
    table.obligation(v_ob2, ObligationId(1));
    table.mark_obligation_done(1);
    drop(table.take_final_events());
    table.set_track_final(false);

    table.narrow_to_integer(Type::I64);

    let snap = table.snapshot();
    let mark = table.enter_close();
    assert_eq!(table.take_touched(mark), Vec::<u32>::new());
    table.rollback(snap);

    let v_rep = table.fresh(Kind::Any, at(2));
    table.mark_reported(v_rep);
    assert_eq!(table.unsettled(v_rep), Vec::new());

    let v_own = table.fresh(Kind::Any, at(3));
    table.register_local(v_own, Symbol::intern("later"), at(10));
    table.register_local(v_own, Symbol::intern("earlier"), at(5));
    assert_eq!(
        table.first_open_any_owner(v_own).map(|(_, o)| o.decl),
        Some(at(5))
    );

    let v_loc = table.fresh(Kind::Int, at(4));
    let arr_loc = Type::array(v_loc);
    table.mark_local(arr_loc);
    let snap2 = table.snapshot();
    let v_other = table.fresh(Kind::Any, at(5));
    assert!(table.unify(v_loc, v_other).is_some());
    table.mark_local(arr_loc);
    table.rollback(snap2);

    // 2. `shape.rs` edges: `alpha_eq_args`, `PendingWatches`, `leaf_fits_exact`, `leaf_fits`,
    // `has_multiple_hole_places`, `can_fill_clash`, `subst_partial_args`, `LiveAnyDag`, and
    // `subst_sparse`.
    let i0 = tir::InterfaceId(0);
    let assoc_i64 = Type::intern(TypeKind::Assoc(Type::I64, i0, TypeArgs::NONE, 0));
    let assoc_bool = Type::intern(TypeKind::Assoc(Type::BOOL, i0, TypeArgs::NONE, 0));
    assert!(!alpha_eq_args(
        TypeArgs::intern(&[assoc_i64]),
        TypeArgs::intern(&[assoc_bool]),
        &mut AlphaMap::default(),
    ));
    let fn_i64_bool = Type::function(&[Type::I64], Type::BOOL, &[ParamMode::Plain]);
    let fn_bool_bool = Type::function(&[Type::BOOL], Type::BOOL, &[ParamMode::Plain]);
    let fn_two = Type::function(
        &[Type::I64, Type::I64],
        Type::BOOL,
        &[ParamMode::Plain, ParamMode::Plain],
    );
    let fn_mut = Type::function(&[Type::I64], Type::BOOL, &[ParamMode::Mut]);
    assert!(!alpha_eq_args(
        TypeArgs::intern(&[fn_i64_bool]),
        TypeArgs::intern(&[fn_bool_bool]),
        &mut AlphaMap::default(),
    ));

    let mut pw = PendingWatches::default();
    let w_any = table.fresh(Kind::Any, at(6));
    let w_int = table.fresh(Kind::Int, at(7));
    pw.any.push(w_any);
    assert!(table.unify(w_any, Type::array(w_int)).is_some());
    // `w_any` now holds only `Int` -> demotes to `self.ints` and returns `Some`.
    assert!(pw.take_next(&table).is_some());
    // `watching` is still unbound -> `advance_after_settled` returns `None`.
    assert_eq!(pw.advance_after_settled(&table), None);

    let hole = Symbol::intern("H");
    let p_hole = Type::intern(TypeKind::Param(hole, MARK_INDEX));
    let fn_hole = Type::function(&[p_hole], Type::I64, &[ParamMode::Plain]);
    let fn_hole2 = Type::function(
        &[p_hole, p_hole],
        Type::I64,
        &[ParamMode::Plain, ParamMode::Plain],
    );
    assert!(!leaf_fits_exact(fn_hole, fn_two));
    assert!(!leaf_fits_exact(Type::I64, Type::BOOL));
    assert!(leaf_fits(fn_hole, fn_i64_bool, 1));
    assert!(!leaf_fits(fn_hole, fn_mut, 1));
    assert!(!leaf_fits(fn_hole, fn_two, 1));
    assert!(has_multiple_hole_places(fn_hole2, hole));

    let mut clash_memo = FxHashMap::default();
    let hole_ty = Type::intern(TypeKind::Struct(tir::StructId(999), TypeArgs::NONE));
    assert!(!can_fill_clash(
        &table,
        fn_i64_bool,
        fn_two,
        hole_ty,
        &mut clash_memo
    ));
    assert!(!can_fill_clash(
        &table,
        fn_i64_bool,
        fn_bool_bool,
        hole_ty,
        &mut clash_memo
    ));

    let p0 = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
    let fn_p0 = Type::function(&[p0], p0, &[ParamMode::Plain]);
    let partial = subst_partial_args(TypeArgs::intern(&[fn_p0]), &[Some(Type::I64)]);
    assert_eq!(
        partial,
        TypeArgs::intern(&[Type::function(&[Type::I64], Type::I64, &[ParamMode::Plain])])
    );

    let mut dag = LiveAnyDag::default();
    let open_any = table.fresh(Kind::Any, at(8));
    let fn_open = Type::function(&[open_any], Type::I64, &[ParamMode::Plain]);
    assert!(dag.register(&table, fn_open));

    let mut bindings = FxHashMap::default();
    bindings.insert(0usize, Type::I64);
    let assoc_p0 = Type::intern(TypeKind::Assoc(p0, i0, TypeArgs::intern(&[p0]), 0));
    assert_eq!(
        subst_sparse(assoc_p0, &bindings),
        Type::intern(TypeKind::Assoc(
            Type::I64,
            i0,
            TypeArgs::intern(&[Type::I64]),
            0
        ))
    );
    assert_eq!(
        subst_sparse(fn_p0, &bindings),
        Type::function(&[Type::I64], Type::I64, &[ParamMode::Plain])
    );
}
