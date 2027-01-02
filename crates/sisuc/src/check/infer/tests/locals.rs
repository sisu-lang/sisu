use super::*;

fn test_ident(name: &str, span: Span) -> ast::Ident {
    ast::Ident {
        name: Symbol::intern(name),
        span,
    }
}

fn declare_open(
    c: &mut Checker<'_>,
    name: &str,
    make: impl FnOnce(&mut Table) -> Type,
    mutable: bool,
    span: Span,
) -> Type {
    let ident = test_ident(name, span);
    let kind = if mutable {
        crate::check::BindingKind::Var
    } else {
        crate::check::BindingKind::Let
    };
    let mark = c.table.enter_close();
    let ty = make(&mut c.table);
    let _ = c.declare(&ident, Some(ty), kind, mutable.then_some(span));
    c.table.close_held(mark);
    ty
}

#[test]
fn compound_assign_should_close_a_local_int_and_drain_touched() {
    let src = "fn main() {\n    n += 1\n    v[0] += 1\n}\n";
    let program = parse_ok(src);
    let Some(ast::Item::Function(main)) = program.items.first() else {
        panic!("the program should start with `main`");
    };
    let n_span = nth(src, "n", 1);
    let v_span = nth(src, "v", 0);
    with_checker(src, |c| {
        c.body.state.scopes.push(FxHashMap::default());
        let any_n = declare_open(c, "n", |t| t.fresh(Kind::Any, n_span), true, n_span);
        let mut any_v = Type::UNIT;
        declare_open(
            c,
            "v",
            |t| {
                any_v = t.fresh(Kind::Any, v_span);
                Type::array(any_v)
            },
            true,
            v_span,
        );
        assert_eq!(c.table.touched, Vec::<u32>::new());

        drop(c.block(&main.body, Expectation::None));
        assert!(
            c.diagnostics.is_empty(),
            "{:?}",
            c.diagnostics
                .iter()
                .map(Diagnostic::code)
                .collect::<Vec<_>>()
        );
        assert!(
            c.table.closed_int(any_n),
            "name compound assign should close the local Int root"
        );
        assert!(
            c.table.closed_int(any_v),
            "indexed compound assign should close the local Int root"
        );
        assert!(c.table.unify(any_n, Type::F64).is_none());
        assert!(c.table.unify(any_v, Type::F64).is_none());
        assert_eq!(
            c.table.touched,
            Vec::<u32>::new(),
            "compound assign should drain touched entries"
        );
    });
}

#[test]
fn operand_and_close_should_close_a_local_int_and_drain_touched() {
    let src = "fn main() {\n    let a = if c { 1 } else { 2 }\n    let b = 1\n    v[0] = [if c { 1 } else { 2 }; { let f: f64 = v[0][0]; 3 }]\n    o = Some(if c { 1 } else { 2 })\n}\n";
    let program = parse_ok(src);
    let Some(ast::Item::Function(main)) = program.items.first() else {
        panic!("the program should start with `main`");
    };
    let ast::StmtKind::Let { init: if_expr, .. } = &main.body.stmts[0].kind else {
        panic!("the first statement should be `let`");
    };
    let ast::StmtKind::Let { init: lit_expr, .. } = &main.body.stmts[1].kind else {
        panic!("the second statement should be `let`");
    };
    let span = Span::new(0, 1);
    with_checker(src, |c| {
        c.body.state.scopes.push(FxHashMap::default());
        declare_open(c, "c", |_| Type::BOOL, false, span);
        let mark = c.table.enter_close();
        let local_a = c.table.fresh(Kind::Any, span);
        c.table.mark_local(local_a);
        c.table.close_held(mark);
        let (checked, mismatched) =
            c.operand(if_expr, Expectation::Required(local_a, Origin::None));
        assert!(checked.is_ok() && !mismatched);
        assert!(
            c.table.closed_int(local_a),
            "operand should close an unmarked Int unified with a local Any"
        );
        assert_eq!(c.table.touched, Vec::<u32>::new());

        // Direct `settled` / `close` call outside `operand`.
        let mark = c.table.enter_close();
        let local_b = c.table.fresh(Kind::Any, span);
        c.table.mark_local(local_b);
        let unmarked_int = c.table.fresh(Kind::Int, lit_expr.span);
        c.table.close_held(mark);
        let lit_tir = tir::Expr::new(ExprKind::Int(1), unmarked_int, lit_expr.span);
        let (settled, mismatched) = c.settled(
            lit_expr,
            Ok(lit_tir),
            Expectation::Required(local_b, Origin::None),
        );
        assert!(settled.is_ok() && !mismatched);
        assert!(
            c.table.closed_int(local_b),
            "direct settled should close an unmarked Int unified with a local Any"
        );
        assert_eq!(c.table.touched, Vec::<u32>::new());

        // `array_fill` closes the element before checking the length expression.
        let mut local_c = Type::UNIT;
        let mut local_d = Type::UNIT;
        declare_open(
            c,
            "v",
            |t| {
                local_c = t.fresh(Kind::Any, span);
                Type::array(Type::array(local_c))
            },
            true,
            span,
        );
        declare_open(
            c,
            "o",
            |t| {
                local_d = t.fresh(Kind::Any, span);
                Type::optional(local_d)
            },
            true,
            span,
        );
        let fill_block = ast::Block {
            stmts: vec![main.body.stmts[2].clone()],
            span: main.body.stmts[2].span,
        };
        drop(c.block(&fill_block, Expectation::None));
        assert!(
            c.table.first_conflict_in(local_c).is_some(),
            "array fill should close its element before checking len, so f64 disagrees"
        );
        let codes: Vec<Code> = c.diagnostics.iter().map(Diagnostic::code).collect();
        assert_eq!(codes, [Code::Mismatch]);
        assert_eq!(c.table.touched, Vec::<u32>::new());

        // `Some(...)` settles its payload against a local optional root.
        let some_block = ast::Block {
            stmts: vec![main.body.stmts[3].clone()],
            span: main.body.stmts[3].span,
        };
        drop(c.block(&some_block, Expectation::None));
        assert!(
            c.table.closed_int(local_d),
            "Some should close an unmarked Int unified with a local optional payload"
        );
        assert_eq!(c.table.touched, Vec::<u32>::new());
    });
}

#[test]
fn break_value_should_keep_a_local_int_open_under_a_bare_variable() {
    let src = "fn main() {\n    a = loop {\n        if c {\n            break v[0] + 1\n        }\n        break 2.5\n    }\n    o = loop {\n        if c {\n            break v2[0] + 1\n        }\n        break 2.5\n    }\n}\n";
    let program = parse_ok(src);
    let Some(ast::Item::Function(main)) = program.items.first() else {
        panic!("the program should start with `main`");
    };
    let span = Span::new(0, 1);
    with_checker(src, |c| {
        c.body.state.scopes.push(FxHashMap::default());
        declare_open(c, "c", |_| Type::BOOL, false, span);
        let mut any_v = Type::UNIT;
        let mut any_v2 = Type::UNIT;
        let mut any_o = Type::UNIT;
        declare_open(
            c,
            "v",
            |t| {
                any_v = t.fresh(Kind::Any, span);
                Type::array(any_v)
            },
            true,
            span,
        );
        let any_a = declare_open(c, "a", |t| t.fresh(Kind::Any, span), true, span);
        declare_open(
            c,
            "v2",
            |t| {
                any_v2 = t.fresh(Kind::Any, span);
                Type::array(any_v2)
            },
            true,
            span,
        );
        declare_open(
            c,
            "o",
            |t| {
                any_o = t.fresh(Kind::Any, span);
                Type::optional(any_o)
            },
            true,
            span,
        );
        assert_eq!(c.table.touched, Vec::<u32>::new());

        drop(c.block(&main.body, Expectation::None));
        assert!(
            c.diagnostics.is_empty(),
            "{:?}",
            c.diagnostics
                .iter()
                .map(Diagnostic::code)
                .collect::<Vec<_>>()
        );
        assert_eq!(c.table.default_open(any_v), Type::F64);
        assert_eq!(c.table.default_open(any_a), Type::F64);
        assert_eq!(c.table.resolve(any_v), c.table.resolve(any_a));
        assert_eq!(c.table.default_open(any_v2), Type::F64);
        assert_eq!(c.table.default_open(any_o), Type::F64);
        assert_eq!(c.table.resolve(any_v2), c.table.resolve(any_o));
        assert!(c.table.is_open_float(any_v));
        assert!(c.table.is_open_float(any_v2));
        assert_eq!(c.table.touched, Vec::<u32>::new());
    });
}

#[test]
fn mark_local_should_not_touch_an_already_local_root() {
    let mut table = Table::default();
    let mark = table.enter_close();
    let local = table.fresh(Kind::Any, at(0));
    let other = table.fresh(Kind::Any, at(1));
    table.mark_local(local);
    assert!(table.unify(other, local).is_some());
    table.close_held(mark);
    assert_eq!(table.touched, Vec::<u32>::new());

    // `other` is not in `local_marked`, while its union root already has `of_local == true`.
    table.mark_local(other);
    assert_eq!(
        table.touched,
        Vec::<u32>::new(),
        "mark_local should not push an already-local root to touched"
    );
}

#[test]
fn for_while_let_and_let_else_bindings_should_close_before_later_code() {
    let src = "fn main() {\n    for y in xs {\n        let f: f64 = y\n    }\n    while let y = opt_w {\n        let f: f64 = y\n    }\n    let y = opt_e else {\n        return\n    }\n}\n";
    let program = parse_ok(src);
    let Some(ast::Item::Function(main)) = program.items.first() else {
        panic!("the program should start with `main`");
    };
    let span = Span::new(0, 1);
    with_checker(src, |c| {
        c.body.state.scopes.push(FxHashMap::default());
        c.body.state.ret = Some(Type::UNIT);
        // Insert unmarked `Int` roots so the scrutinees mimic stage-2 open expressions.
        let mark = c.table.enter_close();
        let for_int = c.table.fresh(Kind::Int, span);
        let while_int = c.table.fresh(Kind::Int, span);
        let else_int = c.table.fresh(Kind::Int, span);
        c.table.close_held(mark);
        c.insert_local(
            &test_ident("xs", span),
            Some(Type::array(for_int)),
            crate::check::BindingKind::Let,
            None,
        );
        c.insert_local(
            &test_ident("opt_w", span),
            Some(Type::optional(while_int)),
            crate::check::BindingKind::Let,
            None,
        );
        c.insert_local(
            &test_ident("opt_e", span),
            Some(Type::optional(else_int)),
            crate::check::BindingKind::Let,
            None,
        );
        assert_eq!(c.table.touched, Vec::<u32>::new());

        drop(c.block(&main.body, Expectation::None));
        assert!(
            c.table.closed_int(for_int),
            "for binding should close before its body runs"
        );
        assert!(
            c.table.closed_int(while_int),
            "while let binding should close before its body runs"
        );
        assert!(
            c.table.closed_int(else_int),
            "let else binding should close before later statements run"
        );
        let codes: Vec<Code> = c.diagnostics.iter().map(Diagnostic::code).collect();
        assert_eq!(codes, [Code::Mismatch, Code::Mismatch]);
        assert_eq!(
            c.table.touched,
            Vec::<u32>::new(),
            "for, while let and let else should drain touched"
        );
    });
}

fn declare_any_array(c: &mut Checker<'_>, name: &str, mutable: bool, span: Span) -> Type {
    let mut elem = Type::UNIT;
    declare_open(
        c,
        name,
        |t| {
            elem = t.fresh(Kind::Any, span);
            Type::array(elem)
        },
        mutable,
        span,
    );
    elem
}

#[test]
fn loop_break_should_carry_touched_roots_to_the_loop_join() {
    let src = "fn main() {\n    let a = loop {\n        if c {\n            break v1[0] + 1\n        }\n        break 2.5\n    }\n    let b = loop {\n        if c {\n            break v2[0] + 1\n        }\n    }\n    if c {\n        break v3[0] + 1\n    }\n}\n";
    let program = parse_ok(src);
    let Some(ast::Item::Function(main)) = program.items.first() else {
        panic!("the program should start with `main`");
    };
    let ast::StmtKind::Let {
        init: second_loop, ..
    } = &main.body.stmts[1].kind
    else {
        panic!("the second statement should be `let`");
    };
    let span = Span::new(0, 1);
    with_checker(src, |c| {
        c.body.state.scopes.push(FxHashMap::default());
        declare_open(c, "c", |_| Type::BOOL, false, span);
        let any_v1 = declare_any_array(c, "v1", false, span);
        let any_v2 = declare_any_array(c, "v2", false, span);
        let any_v3 = declare_any_array(c, "v3", false, span);

        // First loop fails if `take_touched` is deleted from `break_value`.
        let first = ast::Block {
            stmts: vec![main.body.stmts[0].clone()],
            span: main.body.stmts[0].span,
        };
        drop(c.block(&first, Expectation::None));
        assert!(
            c.diagnostics.is_empty(),
            "{:?}",
            c.diagnostics
                .iter()
                .map(Diagnostic::code)
                .collect::<Vec<_>>()
        );
        assert_eq!(c.table.default_open(any_v1), Type::F64);
        assert!(c.table.is_open_float(any_v1));

        // Second loop uses an open `Required` target so `close_join` keeps `Int` open, and
        // fails if `push_touched` is deleted from `loop_expr`.
        let mark = c.table.enter_close();
        let target = c.table.fresh(Kind::Any, span);
        c.table.close_held(mark);
        let checked = c.expr(second_loop, Expectation::Required(target, Origin::None));
        assert!(checked.is_ok());
        assert!(
            c.diagnostics.is_empty(),
            "{:?}",
            c.diagnostics
                .iter()
                .map(Diagnostic::code)
                .collect::<Vec<_>>()
        );
        assert!(
            c.table.closed_int(any_v2),
            "loop_expr should close carried break entries at its join"
        );

        // Inside an open loop frame, `break` carries its touched root instead of closing it.
        let frame = crate::check::LoopFrame::new(
            crate::check::LoopKind::Loop,
            span,
            None,
            Expectation::None,
        );
        c.body
            .state
            .loops
            .push(crate::check::LoopContext::Body(frame));
        let third = ast::Block {
            stmts: vec![main.body.stmts[2].clone()],
            span: main.body.stmts[2].span,
        };
        drop(c.block(&third, Expectation::None));
        assert!(
            !c.table.closed_int(any_v3),
            "break statement should keep its local Int open until loop_expr finishes"
        );
        let Some(crate::check::LoopContext::Body(frame)) = c.body.state.loops.pop() else {
            panic!("the test loop frame should sit on the stack");
        };
        assert_ne!(
            frame.touched,
            Vec::<u32>::new(),
            "break_value should carry touched roots on the loop frame"
        );
    });
}

#[test]
fn rollback_should_undo_take_touched_and_push_touched() {
    let mut table = Table::default();
    let setup = table.enter_close();
    let a = table.fresh(Kind::Int, at(0));
    let b = table.fresh(Kind::Int, at(1));
    table.close_held(setup);
    assert_eq!(table.touched, Vec::<u32>::new());

    let mark = table.enter_close();
    table.mark_local(a);
    assert_eq!(table.touched.len(), 1);

    let snap = table.snapshot();
    let taken = table.take_touched(mark);
    assert_eq!(taken.len(), 1);
    assert_eq!(table.touched, Vec::<u32>::new());
    table.mark_local(b);
    table.push_touched(taken);
    assert_eq!(table.touched.len(), 2);

    table.rollback(snap);
    assert_eq!(table.touched.len(), 1);
    assert!(!table.holds_local(b));
    table.close_held(mark);
    assert!(table.closed_int(a));
    assert!(!table.closed_int(b));
    assert_eq!(table.touched, Vec::<u32>::new());

    // Rollback of `push_touched` alone removes only the pushed entries.
    let carry_mark = table.enter_close();
    let c = table.fresh(Kind::Int, at(2));
    table.mark_local(c);
    let carried = table.take_touched(carry_mark);
    assert_eq!(table.touched, Vec::<u32>::new());
    let push_snap = table.snapshot();
    table.push_touched(carried);
    assert_ne!(table.touched, Vec::<u32>::new());
    table.rollback(push_snap);
    assert_eq!(table.touched, Vec::<u32>::new());
    table.close_held(carry_mark);
    assert!(!table.closed_int(c));
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table-driven cases cover every compound open join shape in one test"
)]
fn joins_under_compound_open_required_types_should_keep_local_ints_open() {
    let rows = [
        (
            "loop fill first",
            "arr = loop { if c { break [v[0] + 1; 2] }; break [2.5; 2] }",
            0u8,
        ),
        (
            "loop float first",
            "arr = loop { if c { break [2.5; 2] }; break [v[0] + 1; 2] }",
            0,
        ),
        (
            "if fill first",
            "arr = if c { [v[0] + 1; 2] } else { [2.5; 2] }",
            0,
        ),
        (
            "if float first",
            "arr = if c { [2.5; 2] } else { [v[0] + 1; 2] }",
            0,
        ),
        (
            "match fill first",
            "arr = match k { 0 => [v[0] + 1; 2]; _ => [2.5; 2] }",
            0,
        ),
        (
            "match float first",
            "arr = match k { 0 => [2.5; 2]; _ => [v[0] + 1; 2] }",
            0,
        ),
        (
            "nested array fill first",
            "arr2 = [[v[0] + 1; 2], [2.5; 2]]",
            1,
        ),
        (
            "nested array float first",
            "arr2 = [[2.5; 2], [v[0] + 1; 2]]",
            1,
        ),
        (
            "optional some fill first",
            "opt = if c { Some([v[0] + 1; 2]) } else { Some([2.5; 2]) }",
            2,
        ),
        (
            "optional some float first",
            "opt = if c { Some([2.5; 2]) } else { Some([v[0] + 1; 2]) }",
            2,
        ),
    ];
    let span = Span::new(0, 1);
    for (label, stmt, shape) in rows {
        let src = format!("fn main() {{\n    {stmt}\n}}\n");
        let program = parse_ok(&src);
        let Some(ast::Item::Function(main)) = program.items.first() else {
            panic!("the program should start with `main`");
        };
        with_checker(&src, |c| {
            c.body.state.scopes.push(FxHashMap::default());
            declare_open(c, "c", |_| Type::BOOL, false, span);
            declare_open(c, "k", |_| Type::I64, false, span);
            let (mut any_v, mut any_target) = (Type::UNIT, Type::UNIT);
            declare_open(
                c,
                "v",
                |t| {
                    any_v = t.fresh(Kind::Any, span);
                    Type::array(any_v)
                },
                true,
                span,
            );
            let (name, wrap): (&str, fn(Type) -> Type) = match shape {
                1 => ("arr2", |x| Type::array(Type::array(x))),
                2 => ("opt", |x| Type::optional(Type::array(x))),
                _ => ("arr", Type::array),
            };
            declare_open(
                c,
                name,
                |t| {
                    any_target = t.fresh(Kind::Any, span);
                    wrap(any_target)
                },
                true,
                span,
            );
            assert_eq!(c.table.touched, Vec::<u32>::new(), "{label}");

            drop(c.block(&main.body, Expectation::None));
            let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
            assert!(c.diagnostics.is_empty(), "{label}: {codes:?}");
            assert_eq!(c.table.default_open(any_v), Type::F64, "{label}");
            assert_eq!(c.table.default_open(any_target), Type::F64, "{label}");
            assert_eq!(
                c.table.resolve(any_v),
                c.table.resolve(any_target),
                "{label}"
            );
            assert!(c.table.is_open_float(any_v), "{label}");
            assert_eq!(c.table.touched, Vec::<u32>::new(), "{label}");
        });
    }
}

#[test]
fn close_open_in_should_keep_local_variables_open_and_close_non_local_ones() {
    let src = "struct Pair<A, B> {\n    a: A\n    b: B\n}\nfn main() {}\n";
    let span = Span::new(0, 1);
    with_checker(src, |c| {
        let pair = tir::StructId(0);
        let pair_of =
            |a: Type, b: Type| Type::intern(TypeKind::Struct(pair, TypeArgs::intern(&[a, b])));

        for expected in [Expectation::None, Expectation::Poisoned] {
            let local_int = c.table.fresh(Kind::Int, span);
            c.table.mark_local(local_int);
            let local_any = c.table.fresh(Kind::Any, span);
            c.table.mark_local(local_any);
            let free_int = c.table.fresh(Kind::Int, span);
            let free_any = c.table.fresh(Kind::Any, span);

            // Pure local Int stays open.
            let val = tir::Expr::new(ExprKind::Int(1), local_int, span);
            let got = c
                .close_open_in(Ok(val), span, expected)
                .ok()
                .expect("local Int should stay open");
            assert_eq!(got.ty, local_int);
            assert!(c.table.resolve(local_int).holds_infer());

            // Pure local Any stays open with no diagnostic; a poisoned context poisons it to
            // suppress cascading E0050 while leaving it unbound.
            let val = tir::Expr::new(ExprKind::None, Type::optional(local_any), span);
            let got = c
                .close_open_in(Ok(val), span, expected)
                .ok()
                .expect("local Any should stay open");
            assert_eq!(got.ty, Type::optional(local_any));
            assert!(c.table.resolve(local_any).holds_infer());
            assert_eq!(
                c.table.reported_open(local_any),
                expected == Expectation::Poisoned
            );

            // Mixed local Int and non-local Int closes only the non-local Int.
            let mixed_int = pair_of(local_int, free_int);
            let val = tir::Expr::new(ExprKind::Unit, mixed_int, span);
            let got = c
                .close_open_in(Ok(val), span, expected)
                .ok()
                .expect("mixed Int should succeed");
            assert_eq!(got.ty, pair_of(local_int, Type::I64));
            assert!(c.table.resolve(local_int).holds_infer());

            // Mixed local Any and non-local Any fails for the non-local root only.
            let before = c.diagnostics.len();
            let mixed_any = pair_of(local_any, free_any);
            let val = tir::Expr::new(ExprKind::Unit, mixed_any, span);
            assert!(c.close_open_in(Ok(val), span, expected).is_err());
            assert!(c.table.resolve(local_any).holds_infer());
            assert_eq!(
                c.table.reported_open(local_any),
                expected == Expectation::Poisoned
            );
            if expected == Expectation::None {
                assert_eq!(c.diagnostics.len(), before + 1);
                assert_eq!(
                    c.diagnostics.iter().last().expect("error").code().as_str(),
                    "E0050"
                );
            } else {
                assert_eq!(c.diagnostics.len(), before);
            }
        }
    });
}

#[test]
fn close_join_should_keep_local_variables_open() {
    let src = "struct Pair<A, B> {\n    a: A\n    b: B\n}\nfn main() {}\n";
    let span = Span::new(0, 1);
    with_checker(src, |c| {
        let pair = tir::StructId(0);
        let pair_of =
            |a: Type, b: Type| Type::intern(TypeKind::Struct(pair, TypeArgs::intern(&[a, b])));

        let local_int = c.table.fresh(Kind::Int, span);
        c.table.mark_local(local_int);
        let local_any = c.table.fresh(Kind::Any, span);
        c.table.mark_local(local_any);
        let free_int = c.table.fresh(Kind::Int, span);

        let got = c
            .close_join(local_int, (span, span), Expectation::None)
            .ok()
            .expect("local Int should stay open");
        assert_eq!(got, local_int);
        assert!(c.table.resolve(local_int).holds_infer());

        let got = c
            .close_join(Type::optional(local_any), (span, span), Expectation::None)
            .ok()
            .expect("local Any should stay open");
        assert_eq!(got, Type::optional(local_any));

        let mixed = pair_of(local_int, free_int);
        let got = c
            .close_join(mixed, (span, span), Expectation::None)
            .ok()
            .expect("mixed should close non-local Int");
        assert_eq!(got, pair_of(local_int, Type::I64));
        assert!(c.table.resolve(local_int).holds_infer());
        assert_eq!(c.table.resolve(free_int), Type::I64);
        assert!(c.diagnostics.is_empty());
    });
}

#[test]
fn operator_closes_should_keep_open_local_int_open() {
    let rows = [
        ("arithmetic", "let _a = n + 1"),
        ("comparison", "let _b = n > 5"),
        ("equality", "let _c = n == 5"),
        ("array equality", "let _d = [n] == [5]"),
        ("optional equality", "let _e = Some(n) == Some(5)"),
    ];
    let span = Span::new(0, 1);
    for (label, stmt) in rows {
        let src = format!("fn main() {{\n    {stmt}\n    let b: u8 = n\n}}\n");
        let program = parse_ok(&src);
        let Some(ast::Item::Function(main)) = program.items.first() else {
            panic!("the program should start with `main`");
        };
        with_checker(&src, |c| {
            c.body.state.scopes.push(FxHashMap::default());
            let mut local_n = Type::UNIT;
            declare_open(
                c,
                "n",
                |t| {
                    let mark = t.enter_close();
                    local_n = t.fresh(Kind::Int, span);
                    t.mark_local(local_n);
                    t.close_held(mark);
                    local_n
                },
                false,
                span,
            );
            drop(c.block(&main.body, Expectation::None));
            let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
            assert!(c.diagnostics.is_empty(), "{label}: {codes:?}");
            assert_eq!(c.table.resolve(local_n), Type::U8, "{label}");
        });
    }
}

#[test]
fn written_eq_conformance_should_dispatch_on_open_local_int() {
    let rows = [
        (
            "exact written conformance",
            "struct Box<T> {\n    v: T\n}\n\
             extend Box<i64>: Eq {\n    fn eq(self, other: Box<i64>) -> bool {\n        self.v == other.v\n    }\n}\n",
            "let _c = Box(v: n) == Box(v: 5)",
            Type::I64,
            None,
        ),
        (
            "generic written conformance",
            "struct Box<T> {\n    v: T\n}\n\
             extend<T: Eq> Box<T>: Eq {\n    fn eq(self, other: Box<T>) -> bool {\n        self.v == other.v\n    }\n}\n",
            "let _c = Box(v: n) == Box(v: 5)\n    let b: u8 = n",
            Type::U8,
            Some(Type::U8),
        ),
    ];
    let span = Span::new(0, 1);
    for (label, header, body, want_n, want_method_arg) in rows {
        let main_src = format!("fn main() {{\n    {body}\n}}\n");
        let program = parse_ok(&main_src);
        let Some(ast::Item::Function(main)) = program.items.first() else {
            panic!("the program should start with `main`");
        };
        crate::check::tests::joins::with_params(header, "", |c, _| {
            c.body.state.scopes.push(FxHashMap::default());
            let mut local_n = Type::UNIT;
            declare_open(
                c,
                "n",
                |t| {
                    let mark = t.enter_close();
                    local_n = t.fresh(Kind::Int, span);
                    t.mark_local(local_n);
                    t.close_held(mark);
                    local_n
                },
                false,
                span,
            );
            let checked = c.block(&main.body, Expectation::None);
            let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
            assert!(c.diagnostics.is_empty(), "{label}: {codes:?}");
            assert_eq!(c.table.resolve(local_n), want_n, "{label}");
            let tir_block = checked.ok().expect("block should check");
            let Some(tir::Stmt::Let { init, .. }) = tir_block.stmts.first() else {
                panic!("{label}: first statement should be `let _c`");
            };
            let ExprKind::Call { types, .. } = init.kind else {
                panic!("{label}: written `==` should lower to `ExprKind::Call`");
            };
            match want_method_arg {
                Some(want_arg) => {
                    assert_eq!(types.get().len(), 1, "{label}: expected one type argument");
                    assert_eq!(c.table.resolve(types.get()[0]), want_arg, "{label}");
                }
                None => {
                    assert!(
                        types.get().is_empty(),
                        "{label}: exact conformance takes no type arguments"
                    );
                }
            }
        });
    }
}

#[test]
fn operator_dispatch_should_settle_open_local_int_when_u8_lacks_same_dispatch() {
    let rows = [
        (
            "generic conformance with i64-only bound",
            "interface MyTrait {\n    fn tag(self) -> i64\n}\n\
             struct Wrap<T> {\n    x: T\n}\n\
             extend Wrap<i64>: MyTrait {\n    fn tag(self) -> i64 { self.x }\n}\n\
             struct Box<T> {\n    v: T\n}\n\
             extend<T: MyTrait> Box<T>: Eq {\n    fn eq(self, other: Box<T>) -> bool {\n        self.v.tag() == other.v.tag()\n    }\n}\n",
            "let _c = Box(v: Wrap(x: n)) == Box(v: Wrap(x: 5))\n    let _b: u8 = n",
        ),
        (
            "separate exact conformances for i64 and u8",
            "struct Box<T> {\n    v: T\n}\n\
             extend Box<i64>: Eq {\n    fn eq(self, other: Box<i64>) -> bool {\n        self.v == other.v\n    }\n}\n\
             extend Box<u8>: Eq {\n    fn eq(self, other: Box<u8>) -> bool {\n        self.v == other.v\n    }\n}\n",
            "let _c = Box(v: n) == Box(v: 5)\n    let _b: u8 = n",
        ),
    ];
    let span = Span::new(0, 1);
    for (label, decls, body) in rows {
        let main_src = format!("fn main() {{\n    {body}\n}}\n");
        let program = parse_ok(&main_src);
        let Some(ast::Item::Function(main)) = program.items.first() else {
            panic!("{label}: the program should start with `main`");
        };
        crate::check::tests::joins::with_params(decls, "", |c, _| {
            c.body.state.scopes.push(FxHashMap::default());
            let mut local_n = Type::UNIT;
            declare_open(
                c,
                "n",
                |t| {
                    let mark = t.enter_close();
                    local_n = t.fresh(Kind::Int, span);
                    t.mark_local(local_n);
                    t.close_held(mark);
                    local_n
                },
                false,
                span,
            );

            drop(c.block(&main.body, Expectation::None));
            let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
            assert_eq!(codes, vec![Code::Mismatch], "{label}");
            assert!(
                c.table.first_conflict_in(local_n).is_some(),
                "{label}: disagreeing `u8` use should report S9 conflict on `n`"
            );
        });
    }
}

#[test]
fn generic_closes_should_keep_open_locals_open_and_record_waits() {
    #[derive(Clone, Copy)]
    enum Expect {
        Wait,
        LocalN(Type),
        LocalV(Type),
    }
    let header = "struct Pair<A, B> {\n    a: A\n    b: B\n}\n\
        fn id<T>(x: T) -> T { x }\n\
        fn ignore<T>(_x: T) -> i64 { 0 }\n\
        fn len_of<T>(xs: [T]) -> i64 { xs.len() }\n\
        fn pair<T>(a: T, _b: T) -> T { a }\n\
        fn keep_pair<A, B>(_x: A, _y: B, _p: Pair<A, B>) -> i64 { 0 }\n";
    let rows = [
        (
            "ignore required",
            "let m: i64 = ignore(n)\n    let b: u8 = n",
            Expect::LocalN(Type::U8),
        ),
        (
            "ignore member",
            "let _xs = [ignore(n), 1]\n    let b: u8 = n",
            Expect::LocalN(Type::U8),
        ),
        (
            "len_of required",
            "let m: i64 = len_of(v)\n    v.push(1)",
            Expect::LocalV(Type::I64),
        ),
        (
            "len_of member",
            "let _xs = [len_of(v), 1]\n    v.push(1)",
            Expect::LocalV(Type::I64),
        ),
        (
            "late join",
            "let _z = pair(n, if c { 3 } else { 4 })\n    let b: u8 = n",
            Expect::LocalN(Type::U8),
        ),
        (
            "late argument with local int",
            "let _z = keep_pair(n, 1, if c { Pair(a: 2, b: 3) } else { Pair(a: 4, b: 5) })\n    let b: u8 = n",
            Expect::LocalN(Type::U8),
        ),
        ("id none records wait", "id(v)", Expect::Wait),
    ];
    let span = Span::new(0, 1);
    for (label, body, expect) in rows {
        let main_src = format!("fn main() {{\n    {body}\n}}\n");
        let program = parse_ok(&main_src);
        let Some(ast::Item::Function(main)) = program.items.first() else {
            panic!("the program should start with `main`");
        };
        crate::check::tests::joins::with_params(header, "", |c, _| {
            c.body.state.scopes.push(FxHashMap::default());
            declare_open(c, "c", |_| Type::BOOL, false, span);
            let mut local_n = Type::UNIT;
            declare_open(
                c,
                "n",
                |t| {
                    let mark = t.enter_close();
                    local_n = t.fresh(Kind::Int, span);
                    t.mark_local(local_n);
                    t.close_held(mark);
                    local_n
                },
                false,
                span,
            );
            let mut local_v = Type::UNIT;
            declare_open(
                c,
                "v",
                |t| {
                    local_v = t.fresh(Kind::Any, span);
                    Type::array(local_v)
                },
                true,
                span,
            );
            drop(c.block(&main.body, Expectation::None));
            let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
            assert!(c.diagnostics.is_empty(), "{label}: {codes:?}");
            match expect {
                Expect::Wait => {
                    assert!(
                        !c.table_state.waits.is_empty(),
                        "{label}: wait should be recorded"
                    );
                    assert!(c.table.resolve(local_v).holds_infer(), "{label}");
                }
                Expect::LocalN(want) => {
                    assert_eq!(c.table.resolve(local_n), want, "{label}");
                }
                Expect::LocalV(want) => {
                    assert_eq!(c.table.default_open(local_v), want, "{label}");
                }
            }
        });
    }
}

#[test]
fn close_call_should_not_cascade_or_poison_local_on_mixed_roots() {
    let header = "struct Pair<A, B> {\n    a: A\n    b: B\n}\n\
        fn make_pair<U, V, W>(a: U, b: V, _c: W) -> Pair<U, V> {\n    Pair(a: a, b: b)\n}\n\
        fn outer<T>(_x: T) -> i64 {\n    0\n}\n";
    let rows = [
        (
            "nested mixed with poisoned non-local",
            "let _r = outer(make_pair(v, None, None))",
        ),
        (
            "direct mixed non-member close",
            "let _r = outer(Pair(a: v, b: None))",
        ),
    ];
    let span = Span::new(0, 1);
    for (label, body) in rows {
        let main_src = format!("fn main() {{\n    {body}\n}}\n");
        let program = parse_ok(&main_src);
        let Some(ast::Item::Function(main)) = program.items.first() else {
            panic!("the program should start with `main`");
        };
        crate::check::tests::joins::with_params(header, "", |c, _| {
            c.body.state.scopes.push(FxHashMap::default());
            let mut local_v = Type::UNIT;
            declare_open(
                c,
                "v",
                |t| {
                    local_v = t.fresh(Kind::Any, span);
                    Type::array(local_v)
                },
                true,
                span,
            );
            drop(c.block(&main.body, Expectation::None));
            let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
            assert_eq!(codes, [Code::CannotInfer], "{label}: {codes:?}");
            assert!(
                !c.table.reported_open(local_v),
                "{label}: local root should stay unpoisoned"
            );
        });
    }
}

#[test]
fn open_waits_should_leave_local_roots_unpoisoned_and_quiet() {
    let header = "struct Pair<A, B> {\n    a: A\n    b: B\n}\n\
        fn id<T>(x: T) -> T {\n    x\n}\n";
    let span = Span::new(0, 1);
    let run = |body: &str, check: &dyn Fn(&Checker<'_>, Type)| {
        let main_src = format!("fn main() {{\n    {body}\n}}\n");
        let program = parse_ok(&main_src);
        let Some(ast::Item::Function(main)) = program.items.first() else {
            panic!("the program should start with `main`");
        };
        crate::check::tests::joins::with_params(header, "", |c, _| {
            c.body.state.scopes.push(FxHashMap::default());
            declare_open(c, "c", |_| Type::BOOL, false, span);
            let mut local_v = Type::UNIT;
            declare_open(
                c,
                "v",
                |t| {
                    local_v = t.fresh(Kind::Any, span);
                    Type::array(local_v)
                },
                true,
                span,
            );
            drop(c.block(&main.body, Expectation::None));
            check(c, local_v);
        });
    };

    // `open_waits` reports the mixed wait and keeps the local root unpoisoned.
    run(
        "let _ = if c { id(Pair(a: v, b: None)) } else { Pair(a: v, b: None) }",
        &|c, local_v| {
            let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
            assert_eq!(codes, [Code::CannotInfer], "open_waits mixed: {codes:?}");
            assert!(
                !c.table.reported_open(local_v),
                "open_waits mixed: local root should stay unpoisoned"
            );
        },
    );

    // `close_open_in` does not report a recorded wait on a local root.
    run("if c { id(v) } else { v }", &|c, local_v| {
        let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
        assert!(codes.is_empty(), "open_waits local only: {codes:?}");
        assert!(
            !c.table_state.waits.is_empty(),
            "open_waits local only: wait stays"
        );
        assert!(
            !c.table.reported_open(local_v),
            "open_waits local only: local root should stay unpoisoned"
        );
    });
}

#[test]
fn open_waits_should_keep_unrelated_open_waits_and_prune_settled_waits() {
    let header = "struct Box<T> {\n    v: T\n}\n\
        struct Two<A, B> {\n    a: A\n    b: B\n}\n\
        struct Wrap<A, B, C> {\n    r: Two<A, B>\n    b: Box<C>\n}\n\
        fn id<T>(x: T) -> T {\n    x\n}\n\
        fn make<T>() -> T {\n    panic(\"\")\n}\n\
        fn make_box<T>() -> Box<T> {\n    panic(\"\")\n}\n";
    let span = Span::new(0, 1);
    let run = |body: &str, check: &dyn Fn(&Checker<'_>)| {
        let main_src = format!("fn main() {{\n    {body}\n}}\n");
        let program = parse_ok(&main_src);
        let Some(ast::Item::Function(main)) = program.items.first() else {
            panic!("the program should start with `main`");
        };
        crate::check::tests::joins::with_params(header, "", |c, _| {
            c.body.state.ret = Some(Type::UNIT);
            c.body.state.scopes.push(FxHashMap::default());
            declare_open(
                c,
                "v",
                |t| Type::array(t.fresh(Kind::Any, span)),
                true,
                span,
            );
            drop(c.block(&main.body, Expectation::None));
            check(c);
        });
    };

    // `open_waits` keeps an unrelated local-root wait inside `within` when closing a
    // non-local open value, and drops an already-settled wait in the same span.
    run("return { let _u = id(v); make_box() }", &|c| {
        let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
        assert_eq!(codes, [Code::CannotInfer], "unrelated wait: {codes:?}");
        assert_eq!(
            c.table_state.waits.len(),
            1,
            "unrelated local wait should stay in `table_state.waits`"
        );
    });

    run("return { let _s = [make(), \"x\"]; make_box() }", &|c| {
        let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
        assert_eq!(codes, [Code::CannotInfer], "settled wait: {codes:?}");
        assert!(
            c.table_state.waits.is_empty(),
            "settled wait should be pruned from `table_state.waits`"
        );
    });

    // Poisoning the second parameter of `Two(a: make(), b: make())` removes its root from
    // `roots`, so inner `make()` does not cascade E0050. `make_box()` stays in `roots` and
    // drains from `waits`, leaving only the two poisoned inner `make()` entries.
    run(
        "return Wrap(r: Two(a: make(), b: make()), b: make_box())",
        &|c| {
            let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
            assert_eq!(
                codes,
                [Code::CannotInfer, Code::CannotInfer],
                "multi-param sibling wait: {codes:?}"
            );
            assert_eq!(
                c.table_state.waits.len(),
                2,
                "only the two poisoned inner `make()` waits should remain in `table_state.waits`"
            );
        },
    );
}

#[test]
fn report_waiting_calls_should_leave_local_roots_unpoisoned() {
    let header = "struct Box<T> {\n    v: T\n}\n\
        struct Pair<A, B> {\n    a: A\n    b: B\n}\n\
        fn mk<A, B>(a: A, b: B) -> Box<Pair<A, B>> {\n    Box(v: Pair(a: a, b: b))\n}\n\
        fn take_box<X>(_b: Box<X>) -> i64 {\n    0\n}\n";
    let main_src = "fn main() {\n    let _r = take_box(mk(v, None))\n}\n";
    let program = parse_ok(main_src);
    let Some(ast::Item::Function(main)) = program.items.first() else {
        panic!("the program should start with `main`");
    };
    let span = Span::new(0, 1);
    crate::check::tests::joins::with_params(header, "", |c, _| {
        c.body.state.scopes.push(FxHashMap::default());
        let mut local_v = Type::UNIT;
        declare_open(
            c,
            "v",
            |t| {
                local_v = t.fresh(Kind::Any, span);
                Type::array(local_v)
            },
            true,
            span,
        );
        drop(c.block(&main.body, Expectation::None));
        let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
        assert_eq!(
            codes,
            [Code::CannotInfer],
            "report_waiting_calls mixed: {codes:?}"
        );
        assert!(
            !c.table.reported_open(local_v),
            "report_waiting_calls mixed: local root should stay unpoisoned"
        );
    });
}

#[test]
fn report_waiting_calls_should_ignore_local_only_waits() {
    let header = "struct Pair<A, B> {\n    a: A\n    b: B\n}\n\
        fn id<T>(x: T) -> T {\n    x\n}\n\
        fn take_two<X, Y>(_a: X, _b: Y) -> i64 {\n    0\n}\n";
    let main_src = "fn main() {\n    let _r = take_two(id(x: v), Pair(a: v, b: None))\n}\n";
    let program = parse_ok(main_src);
    let Some(ast::Item::Function(main)) = program.items.first() else {
        panic!("the program should start with `main`");
    };
    let span = Span::new(0, 1);
    crate::check::tests::joins::with_params(header, "", |c, _| {
        c.body.state.scopes.push(FxHashMap::default());
        let mut local_v = Type::UNIT;
        declare_open(
            c,
            "v",
            |t| {
                local_v = t.fresh(Kind::Any, span);
                Type::array(local_v)
            },
            true,
            span,
        );
        drop(c.block(&main.body, Expectation::None));
        let e0050: Vec<_> = c
            .diagnostics
            .iter()
            .filter(|d| d.code() == Code::CannotInfer)
            .collect();
        assert_eq!(e0050.len(), 1, "report_waiting_calls local wait: {e0050:?}");
        assert_eq!(
            e0050[0].span(),
            nth(main_src, "take_two", 0),
            "report_waiting_calls should blame `take_two`, not local-only `id`"
        );
        assert!(
            !c.table.reported_open(local_v),
            "report_waiting_calls local wait: local root should stay unpoisoned"
        );
    });
}

#[test]
fn unify_use_should_return_conflict_when_variable_disagrees() {
    let mut table = Table::default();
    let var = table.fresh(Kind::Int, at(0));
    table.mark_local(var);
    let mark = table.enter_close();
    let other = table.fresh(Kind::Int, at(1));
    assert!(table.unify(var, other).is_some());
    table.close_held(mark);
    let use_at = at(10);
    let err = table
        .unify_use(var, Type::F64, use_at)
        .expect_err("a closed Int should not unify with f64");
    let conflict = err.expect("disagreement on a variable should produce UseConflict");
    assert_eq!(conflict.at, use_at);
    assert_eq!(conflict.ty, Type::F64);
    assert!(
        matches!(table.shallow(var).kind(), TypeKind::Infer(root) if root == conflict.var),
        "conflict var should be the open root"
    );
    // Once bound to `u8`, a later use wanting `i64` also returns `UseConflict`.
    assert!(table.unify_use(var, Type::U8, at(15)).is_ok());
    let second_at = at(20);
    let err = table
        .unify_use(var, Type::I64, second_at)
        .expect_err("a bound variable should not unify with a different type");
    let conflict = err.expect("disagreement on a bound variable should produce UseConflict");
    assert_eq!(conflict.at, second_at);
    assert_eq!(conflict.ty, Type::I64);
    // Two concrete types disagree without a variable.
    assert_eq!(table.unify_use(Type::I64, Type::STRING, at(30)), Err(None));
}

#[test]
fn unify_use_should_report_conflict_for_compound_bound_and_open_literal() {
    let mut table = Table::default();
    // Compound bound type `[Int]` vs `string` keeps `UseConflict` on the bound local.
    let local_v = table.fresh(Kind::Any, at(0));
    table.mark_local(local_v);
    let elem = table.fresh(Kind::Int, at(1));
    assert!(table.unify_use(local_v, Type::array(elem), at(2)).is_ok());
    let TypeKind::Infer(v_id) = local_v.kind() else {
        panic!("`local_v` should be an inference variable");
    };
    let v_root = InferId(table.find(v_id.0));
    let conflict = table
        .unify_use(local_v, Type::STRING, at(10))
        .expect_err("`[Int]` should not unify with `string`")
        .expect("compound bound mismatch should produce UseConflict");
    assert_eq!(conflict.var, v_root);
    assert_eq!(conflict.at, at(10));
    assert_eq!(conflict.ty, Type::STRING);

    // A local bound to `string` against a non-local open `Int` blames the local.
    let local_x = table.fresh(Kind::Any, at(15));
    table.mark_local(local_x);
    assert!(table.unify_use(local_x, Type::STRING, at(16)).is_ok());
    let TypeKind::Infer(x_id) = local_x.kind() else {
        panic!("`local_x` should be an inference variable");
    };
    let x_root = InferId(table.find(x_id.0));
    let lit = table.fresh(Kind::Int, at(20));

    let lr = table
        .unify_use(local_x, lit, at(21))
        .expect_err("bound local `string` should not unify with open `Int`")
        .expect("S9 mismatch (local left) should produce UseConflict");
    assert_eq!(lr.var, x_root);
    assert_eq!(lr.at, at(21));
    assert_eq!(lr.ty, lit);

    let rl = table
        .unify_use(lit, local_x, at(22))
        .expect_err("open `Int` should not unify with bound local `string`")
        .expect("S9 mismatch (local right) should produce UseConflict");
    assert_eq!(rl.var, x_root);
    assert_eq!(rl.at, at(22));
    assert_eq!(rl.ty, lit);
}

#[test]
fn unify_use_should_preserve_enclosing_conflict_for_nested_compound_bound() {
    let two = |a: Type, b: Type| {
        Type::intern(TypeKind::Struct(
            tir::StructId(0),
            TypeArgs::intern(&[a, b]),
        ))
    };
    let root_of = |table: &Table, ty: Type| {
        let TypeKind::Infer(id) = ty.kind() else {
            panic!("expected an inference variable");
        };
        InferId(table.find(id.0))
    };

    // `local_v` bound to `Two<?int, string>` vs `Two<?int2, bool>` blames `local_v`.
    let mut table = Table::default();
    let local_v = table.fresh(Kind::Any, at(0));
    table.mark_local(local_v);
    let int1 = table.fresh(Kind::Int, at(1));
    assert!(
        table
            .unify_use(local_v, two(int1, Type::STRING), at(2))
            .is_ok()
    );
    let v_root = root_of(&table, local_v);
    let int2 = table.fresh(Kind::Int, at(3));
    let rhs = two(int2, Type::BOOL);
    let conflict = table
        .unify_use(local_v, rhs, at(10))
        .expect_err("`Two<?int, string>` should not unify with `Two<?int2, bool>`")
        .expect("nested concrete mismatch inside bound local should produce UseConflict");
    assert_eq!(conflict.var, v_root);
    assert_eq!(conflict.at, at(10));
    assert_eq!(conflict.ty, rhs);

    // `local_v` bound to `[?int]` vs `[string]` blames `local_v` with `[string]`.
    let mut table = Table::default();
    let local_v = table.fresh(Kind::Any, at(0));
    table.mark_local(local_v);
    let elem = table.fresh(Kind::Int, at(1));
    assert!(table.unify_use(local_v, Type::array(elem), at(2)).is_ok());
    let v_root = root_of(&table, local_v);
    let want = Type::array(Type::STRING);
    let conflict = table
        .unify_use(local_v, want, at(11))
        .expect_err("`[?int]` should not unify with `[string]`")
        .expect("mismatch inside `[?int]` should blame `local_v`");
    assert_eq!(conflict.var, v_root);
    assert_eq!(conflict.at, at(11));
    assert_eq!(conflict.ty, want);

    // `local_v` bound to `[?int]` vs `[[string]]` blames `local_v` with `[[string]]`.
    let want_nested = Type::array(Type::array(Type::STRING));
    let conflict = table
        .unify_use(local_v, want_nested, at(12))
        .expect_err("`[?int]` should not unify with `[[string]]`")
        .expect("mismatch inside `[?int]` vs `[[string]]` should blame `local_v`");
    assert_eq!(conflict.var, v_root);
    assert_eq!(conflict.at, at(12));
    assert_eq!(conflict.ty, want_nested);

    // `Two<i64, local_v>` (with `local_v = i64`) vs `Two<i64, string>` blames `local_v`.
    let mut table = Table::default();
    let local_v = table.fresh(Kind::Any, at(0));
    table.mark_local(local_v);
    assert!(table.unify_use(local_v, Type::I64, at(1)).is_ok());
    let v_root = root_of(&table, local_v);
    let conflict = table
        .unify_use(
            two(Type::I64, local_v),
            two(Type::I64, Type::STRING),
            at(13),
        )
        .expect_err("`Two<i64, local_v>` should not unify with `Two<i64, string>`")
        .expect("inner bound local mismatch should produce UseConflict");
    assert_eq!(conflict.var, v_root);
    assert_eq!(conflict.at, at(13));
    assert_eq!(conflict.ty, Type::STRING);

    // `local_v` bound to `string?` vs `?int?` blames `local_v` with `?int?`.
    let mut table = Table::default();
    let local_v = table.fresh(Kind::Any, at(0));
    table.mark_local(local_v);
    assert!(
        table
            .unify_use(local_v, Type::optional(Type::STRING), at(1))
            .is_ok()
    );
    let v_root = root_of(&table, local_v);
    let lit = table.fresh(Kind::Int, at(2));
    let opt_lit = Type::optional(lit);
    let conflict = table
        .unify_use(local_v, opt_lit, at(14))
        .expect_err("`string?` should not unify with `?int?`")
        .expect("mismatch inside `Optional` bound local should blame `local_v`");
    assert_eq!(conflict.var, v_root);
    assert_eq!(conflict.at, at(14));
    assert_eq!(conflict.ty, opt_lit);

    // Non-local concrete `Two<i64, string>` vs `Two<i64, bool>` produces `Err(None)`.
    assert_eq!(
        table.unify_use(
            two(Type::I64, Type::STRING),
            two(Type::I64, Type::BOOL),
            at(15)
        ),
        Err(None)
    );
}

#[test]
fn rollback_should_undo_owner_use_spans_and_conflict() {
    let mut table = Table::default();
    let x = table.fresh(Kind::Any, at(0));
    let TypeKind::Infer(id) = table.resolve(x).kind() else {
        panic!("fresh variable should resolve to `Infer`");
    };
    let root_x = id.0;
    let sym_x = Symbol::intern("x");
    let sym_early = Symbol::intern("a");

    // Register owner inside snapshot and roll back.
    let s1 = table.snapshot();
    table.register_local(Type::optional(x), sym_x, at(10));
    assert_eq!(table.root_owner(root_x).map(|o| o.name), Some(sym_x));
    table.rollback(s1);
    assert_eq!(table.root_owner(root_x), None);

    // Register `x` permanently, then union with earlier `a`, set int_use, bind, and
    // conflict inside a snapshot, then roll back cleanly.
    table.register_local(Type::optional(x), sym_x, at(10));
    let a = table.fresh(Kind::Any, at(1));
    table.register_local(Type::optional(a), sym_early, at(2));
    let s2 = table.snapshot();
    assert!(table.unify_use(x, a, at(11)).is_ok());
    assert_eq!(table.root_owner(root_x).map(|o| o.name), Some(sym_early));
    let lit = table.fresh(Kind::Int, at(12));
    assert!(table.unify_use(x, lit, at(12)).is_ok());
    assert_eq!(table.root_first_use(root_x), Some(at(12)));
    assert!(table.unify_use(x, Type::U8, at(14)).is_ok());
    assert_eq!(table.root_first_use(root_x), Some(at(14)));
    table.set_conflict(root_x, 0);
    assert_eq!(table.root_conflict(root_x), Some(0));
    assert!(table.resolve(x).holds_infer());
    table.rollback(s2);

    assert_eq!(table.root_owner(root_x).map(|o| o.name), Some(sym_x));
    assert_eq!(table.root_first_use(root_x), None);
    assert_eq!(table.root_conflict(root_x), None);
    assert!(table.unify_use(x, Type::STRING, at(20)).is_ok());
    assert_eq!(table.resolve(x), Type::STRING);
    assert_eq!(table.root_first_use(root_x), Some(at(20)));
}

#[test]
fn register_local_should_walk_local_array_chain_linearly() {
    let measure = |n: usize| {
        let mut table = Table::default();
        let first = table.fresh(Kind::Int, at(0));
        let TypeKind::Infer(first_id) = first.kind() else {
            panic!("fresh variable should be an inference variable");
        };
        let sym0 = Symbol::intern("x0");
        MARK_LOCAL_STEPS.set(0);
        WALKED.set(0);
        let mut ty = first;
        table.register_local(ty, sym0, at(1));
        for i in 1..=n {
            ty = Type::array(ty);
            let sym = Symbol::intern(&format!("x{i}"));
            table.register_local(ty, sym, at(i + 1));
        }
        assert_eq!(table.root_owner(first_id.0).map(|o| o.name), Some(sym0));
        MARK_LOCAL_STEPS.get() + WALKED.get()
    };
    let (a, b, c) = (measure(40), measure(80), measure(120));
    crate::mir::tests::assert_near_linear_for("register_local steps: ", a, b, c);
}

#[test]
fn substitute_root_should_visit_shared_dag_linearly() {
    let pair = |a: Type, b: Type| {
        Type::intern(TypeKind::Struct(
            tir::StructId(0),
            TypeArgs::intern(&[a, b]),
        ))
    };
    let measure = |depth: usize| {
        let mut table = Table::default();
        let leaf = table.fresh(Kind::Any, at(0));
        let TypeKind::Infer(id) = leaf.kind() else {
            panic!("fresh variable should be an inference variable");
        };
        let mut dag = leaf;
        for _ in 0..depth {
            dag = pair(dag, dag);
        }
        SUBSTITUTE_ROOT_STEPS.set(0);
        let out = table.substitute_root(dag, id.0, Type::STRING);
        assert!(!out.holds_infer());
        SUBSTITUTE_ROOT_STEPS.get()
    };
    let (a, b, c) = (measure(8), measure(12), measure(16));
    crate::mir::tests::assert_near_linear_for("substitute_root DAG steps: ", a, b, c);
}

#[test]
fn find_mismatch_var_should_visit_shared_dag_linearly() {
    let pair = |a: Type, b: Type| {
        Type::intern(TypeKind::Struct(
            tir::StructId(0),
            TypeArgs::intern(&[a, b]),
        ))
    };
    let measure = |depth: usize| {
        let mut table = Table::default();
        let leaf = table.fresh(Kind::Any, at(0));
        table.register_local(leaf, Symbol::intern("p"), at(1));
        assert!(table.unify_use(leaf, Type::I64, at(2)).is_ok());
        let mut dag_a = leaf;
        let mut dag_b = Type::I64;
        for _ in 0..depth {
            dag_a = pair(dag_a, dag_a);
            dag_b = pair(dag_b, dag_b);
        }
        FIND_MISMATCH_STEPS.set(0);
        assert_eq!(table.find_mismatch_var(dag_a, dag_b), None);
        FIND_MISMATCH_STEPS.get()
    };
    let (a, b, c) = (measure(8), measure(12), measure(16));
    crate::mir::tests::assert_near_linear_for("find_mismatch_var DAG steps: ", a, b, c);
}

#[test]
fn find_mismatch_var_should_find_local_root_inside_assoc_type() {
    let assoc = |base: Type, arg: Type| {
        Type::intern(TypeKind::Assoc(
            base,
            tir::InterfaceId(0),
            TypeArgs::intern(&[arg]),
            0,
        ))
    };
    let mut table = Table::default();
    let a = table.fresh(Kind::Any, at(0));
    let b = table.fresh(Kind::Any, at(1));
    let TypeKind::Infer(id_a) = a.kind() else {
        panic!("fresh variable should be an inference variable");
    };
    let TypeKind::Infer(id_b) = b.kind() else {
        panic!("fresh variable should be an inference variable");
    };
    table.register_local(a, Symbol::intern("a"), at(2));
    table.register_local(b, Symbol::intern("b"), at(3));
    assert!(table.unify_use(a, Type::STRING, at(4)).is_ok());
    assert!(table.unify_use(b, Type::STRING, at(5)).is_ok());

    assert_eq!(
        table.find_mismatch_var(assoc(a, Type::I64), assoc(Type::BOOL, Type::I64)),
        Some((id_a.0, Type::BOOL))
    );
    assert_eq!(
        table.find_mismatch_var(assoc(Type::I64, b), assoc(Type::I64, Type::BOOL)),
        Some((id_b.0, Type::BOOL))
    );
}

#[test]
fn root_first_use_should_keep_int_use_when_bound_to_default_i64() {
    let mut table = Table::default();
    let x = table.fresh(Kind::Any, at(0));
    let TypeKind::Infer(id_x) = x.kind() else {
        panic!("fresh variable should be an inference variable");
    };
    let lit_x = table.fresh(Kind::Int, at(12));
    assert!(table.unify_use(x, lit_x, at(12)).is_ok());
    assert_eq!(table.root_first_use(id_x.0), Some(at(12)));
    assert!(table.unify_use(x, Type::I64, at(14)).is_ok());
    assert_eq!(table.root_first_use(id_x.0), Some(at(12)));

    let y = table.fresh(Kind::Any, at(20));
    let TypeKind::Infer(id_y) = y.kind() else {
        panic!("fresh variable should be an inference variable");
    };
    let lit_y = table.fresh(Kind::Int, at(22));
    assert!(table.unify_use(y, lit_y, at(22)).is_ok());
    assert!(table.unify_use(y, Type::U8, at(24)).is_ok());
    assert_eq!(table.root_first_use(id_y.0), Some(at(24)));
}

#[test]
fn register_local_should_keep_earliest_owner_through_aliases_and_containers() {
    let mut table = Table::default();
    let x = table.fresh(Kind::Any, at(0));
    let TypeKind::Infer(id) = x.kind() else {
        panic!("fresh variable should be an inference variable");
    };
    let opt = Type::optional(x);
    let sym_a = Symbol::intern("a");
    let sym_b = Symbol::intern("b");
    let sym_c = Symbol::intern("c");
    table.register_local(opt, sym_a, at(10));
    table.register_local(opt, sym_b, at(20));
    table.register_local(Type::array(opt), sym_c, at(30));
    assert_eq!(table.root_owner(id.0).map(|o| o.name), Some(sym_a));
}

#[test]
fn reverse_bind_should_walk_nested_locals_linearly() {
    let measure = |n: usize| {
        let mut table = Table::default();
        let mut receivers = Vec::with_capacity(n);
        for i in 0..n {
            let r = table.fresh(Kind::Any, at(i));
            let sym = Symbol::intern(&format!("r{i}"));
            table.register_local(Type::optional(r), sym, at(i));
            receivers.push(r);
        }
        let first = table.fresh(Kind::Int, at(n));
        let mut chain = Type::array(first);
        table.register_local(chain, Symbol::intern("x0"), at(n));
        for i in 1..n {
            chain = Type::array(chain);
            table.register_local(chain, Symbol::intern(&format!("x{i}")), at(n + i));
        }
        MARK_LOCAL_ENTRIES.set(0);
        MARK_LOCAL_STEPS.set(0);
        for (i, &r) in receivers.iter().enumerate().rev() {
            assert!(table.unify_use(r, chain, at(2 * n + i)).is_ok());
        }
        MARK_LOCAL_ENTRIES.get() + MARK_LOCAL_STEPS.get()
    };
    let (a, b, c) = (measure(40), measure(80), measure(120));
    crate::mir::tests::assert_near_linear_for("reverse bind steps: ", a, b, c);
}

#[test]
fn find_occurs_var_should_detect_cyclic_unification() {
    let mut table = Table::default();
    let elem = table.fresh(Kind::Any, at(0));
    let arr = Type::array(elem);
    table.register_local(arr, Symbol::intern("v"), at(0));
    let err = table
        .unify_use(elem, arr, at(10))
        .expect_err("self-containing array should fail occurs check")
        .expect("occurs check should produce UseConflict");
    assert_eq!(err.at, at(10));
    assert_eq!(err.ty, arr);
    assert_eq!(table.find_occurs_var(elem, arr), Some(err.var.0));
    assert_eq!(
        table.find_occurs_var(arr, Type::array(arr)),
        Some(err.var.0)
    );
}

#[test]
fn rollback_should_undo_mark_reported() {
    let mut table = Table::default();
    let elem = table.fresh(Kind::Any, at(0));
    table.register_local(Type::array(elem), Symbol::intern("v"), at(0));
    assert!(!table.reported_open(elem));
    assert!(table.holds_local_any(elem));

    let snap = table.snapshot();
    table.mark_reported(elem);
    assert!(table.reported_open(elem));
    assert!(!table.holds_local_any(elem));
    table.rollback(snap);

    assert!(!table.reported_open(elem));
    assert!(table.holds_local_any(elem));
}

#[test]
fn rollback_should_undo_reported_propagated_through_bind() {
    let mut table = Table::default();
    let outer = table.fresh(Kind::Any, at(0));
    let inner = table.fresh(Kind::Any, at(1));
    table.register_local(Type::array(outer), Symbol::intern("v"), at(0));
    table.mark_reported(outer);
    assert!(table.reported_open(outer));
    assert!(!table.reported_open(inner));

    let snap = table.snapshot();
    assert!(table.unify_use(outer, Type::array(inner), at(2)).is_ok());
    assert!(table.reported_open(inner));
    table.rollback(snap);

    assert!(!table.reported_open(inner));
    assert!(table.reported_open(outer));
}

#[test]
fn pair_reported_open_should_check_both_sides() {
    let mut table = Table::default();
    let left = table.fresh(Kind::Any, at(0));
    let right = table.fresh(Kind::Any, at(1));
    table.register_local(Type::optional(left), Symbol::intern("a"), at(0));
    table.register_local(Type::optional(right), Symbol::intern("b"), at(1));
    assert!(!table.pair_reported_open(left, right));

    let snap = table.snapshot();
    table.mark_reported(left);
    assert!(table.pair_reported_open(left, right));
    table.rollback(snap);

    table.mark_reported(right);
    assert!(table.pair_reported_open(left, right));
}

#[test]
fn rollback_should_undo_earliest_literal() {
    let mut table = Table::default();
    let mark = table.enter_close();
    let local = table.fresh(Kind::Int, at(10));
    table.register_local(local, Symbol::intern("n"), at(10));
    table.close_held(mark);
    assert_eq!(table.closed_int_literal(local), None);

    // Adding a literal inside a snapshot restores `None` on rollback.
    let s1 = table.snapshot();
    table.literal(local, literal(at(20), 5));
    assert_eq!(
        table.closed_int_literal(local).map(|c| c.span),
        Some(at(20))
    );
    table.rollback(s1);
    assert_eq!(table.closed_int_literal(local), None);

    // Adding an earlier literal on the same root restores the previous one on rollback.
    table.literal(local, literal(at(20), 5));
    let s2 = table.snapshot();
    table.literal(local, literal(at(5), 1));
    assert_eq!(table.closed_int_literal(local).map(|c| c.span), Some(at(5)));
    table.rollback(s2);
    assert_eq!(
        table.closed_int_literal(local).map(|c| c.span),
        Some(at(20))
    );

    // Unioning with a root that holds an earlier literal restores the old earliest on rollback.
    let other = table.fresh(Kind::Int, at(2));
    table.literal(other, literal(at(2), 9));
    let s3 = table.snapshot();
    assert!(table.unify(local, other).is_some());
    assert_eq!(table.closed_int_literal(local).map(|c| c.span), Some(at(2)));
    table.rollback(s3);
    assert_eq!(
        table.closed_int_literal(local).map(|c| c.span),
        Some(at(20))
    );
}

#[test]
fn written_walk_types_should_keep_open_flag_after_later_concrete_type() {
    // GIVEN a reported open `Kind::Any` variable followed by concrete `Type::I64`
    let mut table = Table::default();
    let open = table.fresh(Kind::Any, at(0));
    table.mark_reported(open);
    let mut types = [open, Type::I64];

    // WHEN `Written::walk_types` walks both types
    let written = Written::walk_types(&mut table, &mut |each| {
        for ty in &mut types {
            each(ty);
        }
    });

    // THEN `written.open` stays `true` and no duplicate unsettled error is queued
    assert!(written.open);
    assert_eq!(written.unsettled.len(), 0);
}

#[test]
fn poison_deferred_join_should_poison_only_non_local_and_deferred_join_roots() {
    let assoc_of = |base: Type| {
        Type::intern(TypeKind::Assoc(
            base,
            tir::InterfaceId(0),
            TypeArgs::intern(&[]),
            0,
        ))
    };
    let root_local = |table: &Table, ty: Type| {
        let TypeKind::Infer(id) = table.shallow(ty).kind() else {
            panic!("type should resolve to an open inference variable");
        };
        table.sets.root(id.0).local
    };

    let mut table = Table::default();

    // Unbound `DeferredJoin` -> poisoned.
    let unbound_def = table.fresh_deferred_join(at(0));
    assert_eq!(root_local(&table, unbound_def), LocalKind::DeferredJoin);
    table.poison_deferred_join(unbound_def);
    assert!(table.reported_open(unbound_def));

    // `DeferredJoin` united with `DeferredJoin` -> poisoned.
    let def_a = table.fresh_deferred_join(at(1));
    let def_b = table.fresh_deferred_join(at(2));
    assert!(table.unify(def_a, def_b).is_some());
    assert_eq!(root_local(&table, def_a), LocalKind::DeferredJoin);
    table.poison_deferred_join(def_a);
    assert!(table.reported_open(def_a));
    assert!(table.reported_open(def_b));

    // `DeferredJoin` united with `NonLocal` -> poisoned.
    let def_c = table.fresh_deferred_join(at(3));
    let non_local_a = table.fresh(Kind::Any, at(4));
    assert!(table.unify(def_c, non_local_a).is_some());
    assert_eq!(root_local(&table, non_local_a), LocalKind::DeferredJoin);
    table.poison_deferred_join(def_c);
    assert!(table.reported_open(non_local_a));

    // `DeferredJoin` bound to `Optional(NonLocal)` sets `DeferredJoin` and gets poisoned.
    let def_d = table.fresh_deferred_join(at(5));
    let non_local_b = table.fresh(Kind::Any, at(6));
    assert!(
        table
            .unify_use(def_d, Type::optional(non_local_b), at(7))
            .is_ok()
    );
    assert_eq!(root_local(&table, non_local_b), LocalKind::DeferredJoin);
    table.poison_deferred_join(def_d);
    assert!(table.reported_open(non_local_b));

    // `DeferredJoin` bound to `Assoc(UserLocal)` -> `UserLocal` stays unpoisoned.
    let def_e = table.fresh_deferred_join(at(8));
    let user_a = table.fresh(Kind::Any, at(9));
    table.register_local(user_a, Symbol::intern("a"), at(9));
    assert!(table.unify_use(def_e, assoc_of(user_a), at(10)).is_ok());
    assert_eq!(root_local(&table, user_a), LocalKind::UserLocal);
    table.poison_deferred_join(def_e);
    assert!(!table.reported_open(user_a));

    // `DeferredJoin` united with `UserLocal` -> merged root is `UserLocal` -> not poisoned.
    let def_f = table.fresh_deferred_join(at(11));
    let user_b = table.fresh(Kind::Any, at(12));
    table.register_local(user_b, Symbol::intern("b"), at(12));
    assert!(table.unify(def_f, user_b).is_some());
    assert_eq!(root_local(&table, def_f), LocalKind::UserLocal);
    table.poison_deferred_join(def_f);
    assert!(!table.reported_open(user_b));

    // `UserLocal` bound to `Optional(DeferredJoin)` -> promoted to `UserLocal` -> not poisoned.
    let def_g = table.fresh_deferred_join(at(13));
    let user_c = table.fresh(Kind::Any, at(14));
    table.register_local(user_c, Symbol::intern("c"), at(14));
    assert!(
        table
            .unify_use(user_c, Type::optional(def_g), at(15))
            .is_ok()
    );
    assert_eq!(root_local(&table, def_g), LocalKind::UserLocal);
    table.poison_deferred_join(def_g);
    assert!(!table.reported_open(def_g));

    // `register_local` leaves `DeferredJoin` alone and marks `NonLocal` as `UserLocal`.
    let def_h = table.fresh_deferred_join(at(16));
    let non_local_c = table.fresh(Kind::Any, at(17));
    table.register_local(def_h, Symbol::intern("u"), at(16));
    table.register_local(non_local_c, Symbol::intern("x"), at(17));
    assert_eq!(root_local(&table, def_h), LocalKind::DeferredJoin);
    assert_eq!(root_local(&table, non_local_c), LocalKind::UserLocal);
    table.poison_deferred_join(def_h);
    table.poison_deferred_join(non_local_c);
    assert!(table.reported_open(def_h));
    assert!(!table.reported_open(non_local_c));
}

#[test]
fn rollback_should_restore_deferred_join_after_promotion_and_local_memo() {
    let root_local = |table: &Table, ty: Type| {
        let TypeKind::Infer(id) = table.shallow(ty).kind() else {
            panic!("type should resolve to an open inference variable");
        };
        table.sets.root(id.0).local
    };

    let mut table = Table::default();
    let user = table.fresh(Kind::Any, at(0));
    table.register_local(user, Symbol::intern("a"), at(0));
    let def = table.fresh_deferred_join(at(1));
    let wrapped = Type::optional(def);
    // Mark `wrapped` as owned while `def` stays `DeferredJoin` (`promoted == false`).
    table.register_local(wrapped, Symbol::intern("u"), at(1));
    assert_eq!(root_local(&table, def), LocalKind::DeferredJoin);

    let touched_before = table.touched.len();
    let snap = table.snapshot();
    assert!(table.unify_use(user, wrapped, at(2)).is_ok());
    assert_eq!(root_local(&table, def), LocalKind::UserLocal);
    assert_eq!(
        table.touched.len(),
        touched_before,
        "promoting an already-local deferred join should not push to `touched`"
    );
    table.rollback(snap);

    // Rollback restores `DeferredJoin` (not `NonLocal`) and restores `local_marked`.
    assert_eq!(root_local(&table, def), LocalKind::DeferredJoin);
    assert!(table.holds_local(def));
    let snap_poison = table.snapshot();
    table.poison_deferred_join(def);
    assert!(table.reported_open(def));
    table.rollback(snap_poison);
    assert!(!table.reported_open(def));

    // A later bind promotes `def` even though `wrapped` is cached as `Owned` (`promoted: false`).
    assert!(table.unify_use(user, wrapped, at(3)).is_ok());
    assert_eq!(root_local(&table, def), LocalKind::UserLocal);
    table.poison_deferred_join(def);
    assert!(!table.reported_open(def));
}

#[test]
fn mark_local_as_should_preserve_promoted_flag_when_owner_arrives_later() {
    // GIVEN a deferred-join type already promoted without an owner (`promoted: true, owned: false`)
    let mut table = Table::default();
    let def = table.fresh_deferred_join(at(0));
    let wrapped = Type::optional(def);
    table.mark_local_as(wrapped, MarkLocal::Promote, None, None);

    // WHEN `register_local` later walks the same type with an owner and `MarkLocal::Local`
    table.register_local(wrapped, Symbol::intern("u"), at(1));

    // THEN `local_marked` keeps `promoted: true`, so a later `Promote` does not re-walk it
    MARK_LOCAL_STEPS.set(0);
    table.mark_local_as(wrapped, MarkLocal::Promote, None, None);
    assert_eq!(MARK_LOCAL_STEPS.get(), 0);
}

#[test]
fn promote_deferred_join_should_walk_shared_dag_linearly() {
    let pair = |a: Type, b: Type| {
        Type::intern(TypeKind::Struct(
            tir::StructId(0),
            TypeArgs::intern(&[a, b]),
        ))
    };
    let measure = |n: usize, reverse: bool| {
        let mut table = Table::default();
        let mut receivers = Vec::with_capacity(n);
        for i in 0..n {
            let r = table.fresh(Kind::Any, at(i));
            let sym = Symbol::intern(&format!("r{i}"));
            table.register_local(Type::optional(r), sym, at(i));
            receivers.push(r);
        }
        let leaf = table.fresh_deferred_join(at(n));
        let mut dag = leaf;
        for _ in 0..n {
            dag = pair(dag, dag);
        }
        // Pre-populate `local_marked` as `Owned` (`promoted: false`) before promotion binds.
        table.register_local(dag, Symbol::intern("u"), at(n));
        MARK_LOCAL_ENTRIES.set(0);
        MARK_LOCAL_STEPS.set(0);
        if reverse {
            for (i, &r) in receivers.iter().enumerate().rev() {
                assert!(table.unify_use(r, dag, at(2 * n + i)).is_ok());
            }
        } else {
            for (i, &r) in receivers.iter().enumerate() {
                assert!(table.unify_use(r, dag, at(2 * n + i)).is_ok());
            }
        }
        let steps = MARK_LOCAL_ENTRIES.get() + MARK_LOCAL_STEPS.get();
        table.poison_deferred_join(leaf);
        assert!(
            !table.reported_open(leaf),
            "shared DAG leaf should be promoted to `UserLocal`"
        );
        steps
    };
    let (a, b, c) = (measure(40, false), measure(80, false), measure(120, false));
    crate::mir::tests::assert_near_linear_for("promote deferred DAG asc: ", a, b, c);
    let (c_desc, b_desc, a_desc) = (measure(120, true), measure(80, true), measure(40, true));
    crate::mir::tests::assert_near_linear_for(
        "promote deferred DAG desc: ",
        a_desc,
        b_desc,
        c_desc,
    );
}
