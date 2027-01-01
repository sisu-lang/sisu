use super::*;

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "covers defaulting, DAG memoization, and poison_any_in"
)]
fn normalize_open_defaulting_and_poison_any_in_should_preserve_params_and_scale() {
    let mut table = Table::default();
    let mut all = tir::Conformances::default();
    let loops = RefCell::new(FxHashMap::default());
    let iface_exact = tir::InterfaceId(0);
    let iface_wrap = tir::InterfaceId(1);
    let iface_pair = tir::InterfaceId(2);
    let iface_param_open = tir::InterfaceId(3);
    let s_box = tir::StructId(0);
    let s_wrap = tir::StructId(1);
    let s_pair = tir::StructId(2);
    let p0 = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
    let box_of = |t| Type::intern(TypeKind::Struct(s_box, TypeArgs::intern(&[t])));
    let wrap_of = |a, b| Type::intern(TypeKind::Struct(s_wrap, TypeArgs::intern(&[a, b])));
    let pair_of = |a, b| Type::intern(TypeKind::Struct(s_pair, TypeArgs::intern(&[a, b])));

    // Exact conformance records open integer roots from both target and interface arguments.
    all.add(
        iface_exact,
        tir::Conformance {
            type_params: 0,
            target: box_of(Type::I64),
            args: TypeArgs::intern(&[Type::I64]),
            methods: Vec::new(),
            assoc: vec![Some(Type::U8)],
            bounds: Vec::new(),
            no_copy: Vec::new(),
        },
    );
    let t_root = table.fresh(Kind::Int, at(1));
    let a_root = table.fresh(Kind::Int, at(2));
    let exact_assoc = Type::intern(TypeKind::Assoc(
        box_of(t_root),
        iface_exact,
        TypeArgs::intern(&[a_root]),
        0,
    ));
    let (norm, used) = table
        .normalize_open_defaulting(&all, &loops, exact_assoc)
        .expect("exact defaulting should match");
    assert_eq!(norm, Type::U8);
    assert_eq!(
        used,
        vec![table.open_roots(t_root)[0], table.open_roots(a_root)[0]]
    );

    // Generic `Wrap<i64, B>` defaults only the concrete `i64` slot and keeps `B` open.
    all.add(
        iface_wrap,
        tir::Conformance {
            type_params: 1,
            target: wrap_of(Type::I64, p0),
            args: TypeArgs::NONE,
            methods: Vec::new(),
            assoc: vec![Some(p0)],
            bounds: Vec::new(),
            no_copy: Vec::new(),
        },
    );
    let k = table.fresh(Kind::Int, at(3));
    let y = table.fresh(Kind::Int, at(4));
    let wrap_assoc = Type::intern(TypeKind::Assoc(
        wrap_of(k, y),
        iface_wrap,
        TypeArgs::NONE,
        0,
    ));
    let (norm, used) = table
        .normalize_open_defaulting(&all, &loops, wrap_assoc)
        .expect("generic wrap defaulting should match");
    assert_eq!(norm, y);
    assert_eq!(used, vec![table.open_roots(k)[0]]);

    // `Pair<T, T>` keeps equal roots open, defaults distinct roots, and rejects `u8`.
    all.add(
        iface_pair,
        tir::Conformance {
            type_params: 1,
            target: pair_of(p0, p0),
            args: TypeArgs::NONE,
            methods: Vec::new(),
            assoc: vec![Some(p0)],
            bounds: Vec::new(),
            no_copy: Vec::new(),
        },
    );
    let a = table.fresh(Kind::Int, at(5));
    let b = table.fresh(Kind::Int, at(6));
    let same_assoc = Type::intern(TypeKind::Assoc(
        pair_of(a, a),
        iface_pair,
        TypeArgs::NONE,
        0,
    ));
    let (norm, used) = table
        .normalize_open_defaulting(&all, &loops, same_assoc)
        .expect("identical roots should match without defaulting");
    assert_eq!(norm, a);
    assert_eq!(used, Vec::<u32>::new());

    let diff_assoc = Type::intern(TypeKind::Assoc(
        pair_of(a, b),
        iface_pair,
        TypeArgs::NONE,
        0,
    ));
    let (norm, used) = table
        .normalize_open_defaulting(&all, &loops, diff_assoc)
        .expect("distinct open ints should default both roots");
    assert_eq!(norm, a);
    assert_eq!(used, vec![table.open_roots(a)[0], table.open_roots(b)[0]]);

    let bad_assoc = Type::intern(TypeKind::Assoc(
        pair_of(a, Type::U8),
        iface_pair,
        TypeArgs::NONE,
        0,
    ));
    assert!(
        table
            .normalize_open_defaulting(&all, &loops, bad_assoc)
            .is_none()
    );

    // Depth-26 shared DAG stays linear via `seen_eq`.
    let mut dag_a = a;
    let mut dag_b = b;
    for _ in 0..26 {
        dag_a = pair_of(dag_a, dag_a);
        dag_b = pair_of(dag_b, dag_b);
    }
    let dag_assoc = Type::intern(TypeKind::Assoc(
        pair_of(dag_a, dag_b),
        iface_pair,
        TypeArgs::NONE,
        0,
    ));
    crate::check::join::HELD_FINAL_STEPS.set(0);
    assert!(
        table
            .normalize_open_defaulting(&all, &loops, dag_assoc)
            .is_some()
    );
    assert!(
        crate::check::join::HELD_FINAL_STEPS.get() < 200,
        "depth-26 shared DAG should stay linear: {}",
        crate::check::join::HELD_FINAL_STEPS.get()
    );

    // `open_assoc_to_watch` rejects a `Param`-bearing assoc that still holds an open variable.
    all.add(
        iface_param_open,
        tir::Conformance {
            type_params: 1,
            target: pair_of(p0, Type::U8),
            args: TypeArgs::NONE,
            methods: Vec::new(),
            assoc: vec![Some(Type::I64)],
            bounds: Vec::new(),
            no_copy: Vec::new(),
        },
    );
    let open_param_assoc = Type::intern(TypeKind::Assoc(
        pair_of(p0, a),
        iface_param_open,
        TypeArgs::NONE,
        0,
    ));
    assert!(
        table
            .normalize_open_defaulting(&all, &loops, open_param_assoc)
            .is_none()
    );

    // `poison_any_in` skips visited DAG subtrees and reports newly poisoned live `Any` roots.
    let any1 = table.fresh(Kind::Any, at(7));
    let any2 = table.fresh(Kind::Any, at(8));
    let int1 = table.fresh(Kind::Int, at(9));
    let r_any1 = table.open_roots(any1)[0];
    let r_any2 = table.open_roots(any2)[0];
    let shared = pair_of(any1, int1);
    let outer = pair_of(shared, any2);
    let mut seen = FxHashSet::default();
    let mut newly = Vec::new();
    table.poison_any_in(shared, &mut seen, |r| newly.push(r));
    assert_eq!(newly, vec![r_any1]);
    assert!(table.reported_open(any1));
    assert!(!table.reported_open(int1));

    newly.clear();
    table.poison_any_in(outer, &mut seen, |r| newly.push(r));
    assert_eq!(newly, vec![r_any2]);
    assert!(table.reported_open(any2));
}

#[test]
fn holds_open_any_and_live_any_dag_should_distinguish_live_poisoned_and_reported_roots() {
    let mut table = Table::default();
    let live = table.fresh(Kind::Any, at(1));
    let poisoned = table.fresh(Kind::Any, at(2));
    let reported = table.fresh(Kind::Any, at(3));
    let int_var = table.fresh(Kind::Int, at(4));

    table.poison_any(poisoned);
    table.mark_reported(reported);

    let mut dag = LiveAnyDag::default();
    assert!(table.holds_open_any(live));
    assert!(dag.register(&table, live));

    assert!(table.holds_open_any(poisoned));
    assert!(!dag.register(&table, poisoned));

    assert!(table.holds_open_any(reported));
    assert!(!dag.register(&table, reported));

    assert!(!table.holds_open_any(int_var));
    assert!(!dag.register(&table, int_var));
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "checks every defaulting pattern branch in one table setup"
)]
fn normalize_open_defaulting_should_match_and_reject_conformance_patterns() {
    let mut table = Table::default();
    let mut all = tir::Conformances::default();
    let loops = RefCell::new(FxHashMap::default());
    let s_box = tir::StructId(0);
    let s_wrap = tir::StructId(1);
    let s_pair = tir::StructId(2);
    let p0 = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
    let box_of = |t| Type::intern(TypeKind::Struct(s_box, TypeArgs::intern(&[t])));
    let box_two = |a, b| Type::intern(TypeKind::Struct(s_box, TypeArgs::intern(&[a, b])));
    let wrap_of = |a, b| Type::intern(TypeKind::Struct(s_wrap, TypeArgs::intern(&[a, b])));
    let pair_of = |a, b| Type::intern(TypeKind::Struct(s_pair, TypeArgs::intern(&[a, b])));
    let assoc = |base, iface, args| Type::intern(TypeKind::Assoc(base, iface, args, 0));

    let int_a = table.fresh(Kind::Int, at(1));
    let int_b = table.fresh(Kind::Int, at(2));
    let any_a = table.fresh(Kind::Any, at(3));
    let r_int_a = table.open_roots(int_a)[0];

    // Non-nominal target returns None from `find_defaulting`.
    let iface_exact = tir::InterfaceId(0);
    let mut used = Vec::new();
    let mut cache = DefaultingCache::default();
    assert_eq!(
        table.find_defaulting(
            &all,
            iface_exact,
            Type::I64,
            TypeArgs::NONE,
            &mut used,
            &mut cache,
        ),
        None
    );
    assert_eq!(used, Vec::<u32>::new());

    // Exact conformance skips open `Any` in either target or interface arguments.
    all.add(
        iface_exact,
        tir::Conformance {
            type_params: 0,
            target: box_of(Type::I64),
            args: TypeArgs::intern(&[Type::I64]),
            methods: Vec::new(),
            assoc: vec![Some(Type::U8)],
            bounds: Vec::new(),
            no_copy: Vec::new(),
        },
    );
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            assoc(box_of(any_a), iface_exact, TypeArgs::intern(&[int_a]))
        ),
        None
    );
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            assoc(box_of(int_a), iface_exact, TypeArgs::intern(&[any_a]))
        ),
        None
    );

    // Generic conformance checks interface argument count, argument elements, and bound params.
    let iface_args = tir::InterfaceId(1);
    all.add(
        iface_args,
        tir::Conformance {
            type_params: 1,
            target: box_of(p0),
            args: TypeArgs::intern(&[Type::I64]),
            methods: Vec::new(),
            assoc: vec![Some(p0)],
            bounds: Vec::new(),
            no_copy: Vec::new(),
        },
    );
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            assoc(box_of(int_a), iface_args, TypeArgs::NONE)
        ),
        None
    );
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            assoc(box_of(int_a), iface_args, TypeArgs::intern(&[Type::U8]))
        ),
        None
    );
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            assoc(box_of(int_a), iface_args, TypeArgs::intern(&[any_a]))
        ),
        None
    );

    let iface_unused = tir::InterfaceId(2);
    all.add(
        iface_unused,
        tir::Conformance {
            type_params: 2,
            target: box_of(p0),
            args: TypeArgs::NONE,
            methods: Vec::new(),
            assoc: vec![Some(p0)],
            bounds: Vec::new(),
            no_copy: Vec::new(),
        },
    );
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            assoc(box_of(int_a), iface_unused, TypeArgs::NONE)
        ),
        None
    );

    // Array and optional patterns match open ints and reject mismatched kinds or elements.
    let iface_arr = tir::InterfaceId(3);
    all.add(
        iface_arr,
        tir::Conformance {
            type_params: 1,
            target: wrap_of(Type::array(Type::I64), p0),
            args: TypeArgs::NONE,
            methods: Vec::new(),
            assoc: vec![Some(p0)],
            bounds: Vec::new(),
            no_copy: Vec::new(),
        },
    );
    let (norm, used) = table
        .normalize_open_defaulting(
            &all,
            &loops,
            assoc(
                wrap_of(Type::array(int_a), Type::U8),
                iface_arr,
                TypeArgs::NONE,
            ),
        )
        .expect("array pattern should match open int element");
    assert_eq!(norm, Type::U8);
    assert_eq!(used, vec![r_int_a]);
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            assoc(
                wrap_of(Type::optional(int_a), Type::U8),
                iface_arr,
                TypeArgs::NONE
            )
        ),
        None
    );
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            assoc(
                wrap_of(Type::array(any_a), Type::U8),
                iface_arr,
                TypeArgs::NONE
            )
        ),
        None
    );

    let iface_opt = tir::InterfaceId(4);
    all.add(
        iface_opt,
        tir::Conformance {
            type_params: 1,
            target: wrap_of(Type::optional(Type::I64), p0),
            args: TypeArgs::NONE,
            methods: Vec::new(),
            assoc: vec![Some(p0)],
            bounds: Vec::new(),
            no_copy: Vec::new(),
        },
    );
    let (norm, used) = table
        .normalize_open_defaulting(
            &all,
            &loops,
            assoc(
                wrap_of(Type::optional(int_a), Type::U8),
                iface_opt,
                TypeArgs::NONE,
            ),
        )
        .expect("optional pattern should match open int payload");
    assert_eq!(norm, Type::U8);
    assert_eq!(used, vec![r_int_a]);
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            assoc(
                wrap_of(Type::optional(any_a), Type::U8),
                iface_opt,
                TypeArgs::NONE
            )
        ),
        None
    );
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            assoc(
                wrap_of(Type::array(int_a), Type::U8),
                iface_opt,
                TypeArgs::NONE
            )
        ),
        None
    );

    // Nominal patterns reject non-nominal, wrong-head, and wrong-arity arguments.
    let iface_nom = tir::InterfaceId(5);
    all.add(
        iface_nom,
        tir::Conformance {
            type_params: 1,
            target: wrap_of(box_of(Type::I64), p0),
            args: TypeArgs::NONE,
            methods: Vec::new(),
            assoc: vec![Some(p0)],
            bounds: Vec::new(),
            no_copy: Vec::new(),
        },
    );
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            assoc(
                wrap_of(Type::array(int_a), Type::U8),
                iface_nom,
                TypeArgs::NONE
            )
        ),
        None
    );
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            assoc(
                wrap_of(pair_of(int_a, int_b), Type::U8),
                iface_nom,
                TypeArgs::NONE
            )
        ),
        None
    );
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            assoc(
                wrap_of(box_two(int_a, int_b), Type::U8),
                iface_nom,
                TypeArgs::NONE
            )
        ),
        None
    );

    // Scalar patterns reject open `Any`, open `Int` on non-`i64`, and nominal types holding
    // open variables.
    let iface_i64 = tir::InterfaceId(6);
    all.add(
        iface_i64,
        tir::Conformance {
            type_params: 1,
            target: wrap_of(Type::I64, p0),
            args: TypeArgs::NONE,
            methods: Vec::new(),
            assoc: vec![Some(p0)],
            bounds: Vec::new(),
            no_copy: Vec::new(),
        },
    );
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            assoc(wrap_of(any_a, Type::U8), iface_i64, TypeArgs::NONE)
        ),
        None
    );
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            assoc(wrap_of(box_of(int_a), Type::U8), iface_i64, TypeArgs::NONE)
        ),
        None
    );

    let iface_u8 = tir::InterfaceId(7);
    all.add(
        iface_u8,
        tir::Conformance {
            type_params: 1,
            target: wrap_of(Type::U8, p0),
            args: TypeArgs::NONE,
            methods: Vec::new(),
            assoc: vec![Some(p0)],
            bounds: Vec::new(),
            no_copy: Vec::new(),
        },
    );
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            assoc(wrap_of(int_a, Type::U8), iface_u8, TypeArgs::NONE)
        ),
        None
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "checks every repeated-parameter matching branch on Pair<T, T>"
)]
fn normalize_open_defaulting_should_match_and_reject_repeated_type_params() {
    let mut table = Table::default();
    let mut all = tir::Conformances::default();
    let loops = RefCell::new(FxHashMap::default());
    let iface_pair = tir::InterfaceId(0);
    let iface_a = tir::InterfaceId(1);
    let iface_b = tir::InterfaceId(2);
    let s_box = tir::StructId(0);
    let s_other = tir::StructId(1);
    let s_pair = tir::StructId(2);
    let p0 = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
    let box_of = |t| Type::intern(TypeKind::Struct(s_box, TypeArgs::intern(&[t])));
    let box_two = |a, b| Type::intern(TypeKind::Struct(s_box, TypeArgs::intern(&[a, b])));
    let other_of = |t| Type::intern(TypeKind::Struct(s_other, TypeArgs::intern(&[t])));
    let pair_of = |a, b| Type::intern(TypeKind::Struct(s_pair, TypeArgs::intern(&[a, b])));
    let pair_item = |a, b| {
        Type::intern(TypeKind::Assoc(
            pair_of(a, b),
            iface_pair,
            TypeArgs::NONE,
            0,
        ))
    };

    all.add(
        iface_pair,
        tir::Conformance {
            type_params: 1,
            target: pair_of(p0, p0),
            args: TypeArgs::NONE,
            methods: Vec::new(),
            assoc: vec![Some(Type::U8)],
            bounds: Vec::new(),
            no_copy: Vec::new(),
        },
    );

    let int_a = table.fresh(Kind::Int, at(1));
    let int_b = table.fresh(Kind::Int, at(2));
    let any_a = table.fresh(Kind::Any, at(3));
    let float_a = table.fresh(Kind::Float, at(4));
    let float_b = table.fresh(Kind::Float, at(5));
    let closed_int = table.fresh(Kind::Integer, at(6));
    let r_a = table.open_roots(int_a)[0];
    let r_b = table.open_roots(int_b)[0];
    let root_float_a = table.open_roots(float_a)[0];
    let root_float_b = table.open_roots(float_b)[0];

    // Nested equal child (`a == b`) matches while sibling open ints default.
    let (norm, used) = table
        .normalize_open_defaulting(
            &all,
            &loops,
            pair_item(pair_of(Type::I64, int_a), pair_of(Type::I64, int_b)),
        )
        .expect("nested equal children should match");
    assert_eq!(norm, Type::U8);
    assert_eq!(used, vec![r_a, r_b]);

    // Concrete child mismatch (`!a.holds_infer() && !b.holds_infer()`) rejects.
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            pair_item(pair_of(Type::U8, int_a), pair_of(Type::BOOL, int_b)),
        ),
        None
    );

    // `(Infer(int), i64)` and `(i64, Infer(int))` default the int root; `Any` rejects.
    let (norm, used) = table
        .normalize_open_defaulting(&all, &loops, pair_item(int_a, Type::I64))
        .expect("open int should match i64");
    assert_eq!(norm, Type::U8);
    assert_eq!(used, vec![r_a]);

    let (norm, used) = table
        .normalize_open_defaulting(&all, &loops, pair_item(Type::I64, int_b))
        .expect("i64 should match open int");
    assert_eq!(norm, Type::U8);
    assert_eq!(used, vec![r_b]);

    assert_eq!(
        table.normalize_open_defaulting(&all, &loops, pair_item(any_a, Type::I64)),
        None
    );
    assert_eq!(
        table.normalize_open_defaulting(&all, &loops, pair_item(int_a, any_a)),
        None
    );
    assert_eq!(
        table.normalize_open_defaulting(&all, &loops, pair_item(any_a, int_a)),
        None
    );

    // `(Infer(float), f64)` and `(f64, Infer(float))` default the float root; `f32`, `i64`,
    // and `Kind::Integer` vs `f64` reject.
    let (norm, used) = table
        .normalize_open_defaulting(&all, &loops, pair_item(float_a, Type::F64))
        .expect("open float should match f64");
    assert_eq!(norm, Type::U8);
    assert_eq!(used, vec![root_float_a]);

    let (norm, used) = table
        .normalize_open_defaulting(&all, &loops, pair_item(Type::F64, float_b))
        .expect("f64 should match open float");
    assert_eq!(norm, Type::U8);
    assert_eq!(used, vec![root_float_b]);

    assert_eq!(
        table.normalize_open_defaulting(&all, &loops, pair_item(float_a, Type::F32)),
        None
    );
    assert_eq!(
        table.normalize_open_defaulting(&all, &loops, pair_item(float_a, Type::I64)),
        None
    );
    assert_eq!(
        table.normalize_open_defaulting(&all, &loops, pair_item(closed_int, Type::F64)),
        None
    );
    // Directly cover `match_defaulting_type` matching open float to `f64` and rejecting
    // open float against `f32` and open closed integer against `f64`.
    assert_eq!(
        table.matches_defaulting(Type::F64, TypeArgs::NONE, 0, float_a, TypeArgs::NONE),
        Some((TypeArgs::NONE, vec![root_float_a]))
    );
    assert_eq!(
        table.matches_defaulting(Type::F32, TypeArgs::NONE, 0, float_a, TypeArgs::NONE),
        None
    );
    assert_eq!(
        table.matches_defaulting(Type::F64, TypeArgs::NONE, 0, closed_int, TypeArgs::NONE),
        None
    );

    // Array and optional wrappers recurse through `types_match_defaulting`.
    let (norm, used) = table
        .normalize_open_defaulting(
            &all,
            &loops,
            pair_item(Type::array(int_a), Type::array(Type::I64)),
        )
        .expect("matching arrays should default open int");
    assert_eq!(norm, Type::U8);
    assert_eq!(used, vec![r_a]);

    let (norm, used) = table
        .normalize_open_defaulting(
            &all,
            &loops,
            pair_item(Type::optional(int_a), Type::optional(Type::I64)),
        )
        .expect("matching optionals should default open int");
    assert_eq!(norm, Type::U8);
    assert_eq!(used, vec![r_a]);

    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            pair_item(Type::array(int_a), Type::optional(Type::I64)),
        ),
        None
    );

    // Nominal mismatches reject non-nominal, wrong-head, and wrong-arity peers.
    assert_eq!(
        table.normalize_open_defaulting(&all, &loops, pair_item(box_of(int_a), Type::I64)),
        None
    );
    assert_eq!(
        table.normalize_open_defaulting(&all, &loops, pair_item(box_of(int_a), other_of(int_a)),),
        None
    );
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            pair_item(box_of(int_a), box_two(int_a, int_b)),
        ),
        None
    );

    // Param-rooted `Assoc` pairs match when interface, slot, base, and args match.
    let assoc_ty = |base, iface, args, k| Type::intern(TypeKind::Assoc(base, iface, args, k));
    let base_open = pair_of(p0, int_a);
    let base_i64 = pair_of(p0, Type::I64);
    let base_u8 = pair_of(p0, Type::U8);
    let a_open = assoc_ty(base_open, iface_a, TypeArgs::intern(&[int_b]), 0);
    let a_i64 = assoc_ty(base_i64, iface_a, TypeArgs::intern(&[Type::I64]), 0);
    let (norm, used) = table
        .normalize_open_defaulting(&all, &loops, pair_item(a_open, a_i64))
        .expect("matching assoc types should default base and arg ints");
    assert_eq!(norm, Type::U8);
    assert_eq!(used, vec![r_a, r_b]);

    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            pair_item(
                a_open,
                assoc_ty(base_i64, iface_b, TypeArgs::intern(&[Type::I64]), 0)
            ),
        ),
        None
    );
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            pair_item(
                a_open,
                assoc_ty(base_i64, iface_a, TypeArgs::intern(&[Type::I64]), 1)
            ),
        ),
        None
    );
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            pair_item(a_open, assoc_ty(base_i64, iface_a, TypeArgs::NONE, 0)),
        ),
        None
    );
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            pair_item(
                a_open,
                assoc_ty(base_u8, iface_a, TypeArgs::intern(&[Type::I64]), 0)
            ),
        ),
        None
    );
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            pair_item(
                a_open,
                assoc_ty(base_i64, iface_a, TypeArgs::intern(&[Type::U8]), 0)
            ),
        ),
        None
    );
}

#[test]
fn poison_any_in_should_record_only_unpoisoned_unreported_roots() {
    let mut table = Table::default();
    let a = table.fresh(Kind::Any, at(1));
    let b = table.fresh(Kind::Any, at(2));
    let c = table.fresh(Kind::Any, at(3));
    let root_a = table.open_roots(a)[0];
    let root_b = table.open_roots(b)[0];
    let root_c = table.open_roots(c)[0];

    table.poison_any(b);
    table.mark_reported(c);

    let mut newly_a = Vec::new();
    table.poison_any_in(a, &mut FxHashSet::default(), |r| newly_a.push(r));
    assert_eq!(newly_a, vec![root_a]);
    assert!(table.is_root_poisoned(root_a));

    let mut newly_b = Vec::new();
    table.poison_any_in(b, &mut FxHashSet::default(), |r| newly_b.push(r));
    assert_eq!(newly_b, Vec::<u32>::new());
    assert!(table.is_root_poisoned(root_b));

    let mut newly_c = Vec::new();
    table.poison_any_in(c, &mut FxHashSet::default(), |r| newly_c.push(r));
    assert_eq!(newly_c, Vec::<u32>::new());
    assert!(table.is_root_poisoned(root_c));
}

#[test]
fn outside_roots_should_exclude_watched_and_preserve_order() {
    assert_eq!(outside_roots(&[2, 5], &[5, 3, 2, 7, 3, 1]), vec![3, 7, 1]);
    assert_eq!(outside_roots(&[], &[4, 4, 2]), vec![4, 2]);
}

#[test]
fn live_any_dag_should_deduplicate_children_and_propagate_multi_hop_poison() {
    let mut table = Table::default();
    let s_pair = tir::StructId(0);
    let e_box = tir::EnumId(0);
    let c_box = tir::StructId(0);
    let iface = tir::InterfaceId(0);
    let a = table.fresh(Kind::Any, at(1));
    let b = table.fresh(Kind::Any, at(2));
    let dead = table.fresh(Kind::Any, at(3));
    let int_v = table.fresh(Kind::Int, at(4));
    table.poison_any(dead);
    let root_a = table.open_roots(a)[0];
    let root_b = table.open_roots(b)[0];
    let root_dead = table.open_roots(dead)[0];

    let dup_pair = Type::intern(TypeKind::Struct(s_pair, TypeArgs::intern(&[a, a])));
    let arr_a = Type::array(a);
    let opt_dead = Type::optional(dead);
    let enum_b = Type::intern(TypeKind::Enum(e_box, TypeArgs::intern(&[b, Type::I64])));
    let class_node = Type::intern(TypeKind::Struct(
        c_box,
        TypeArgs::intern(&[dup_pair, enum_b]),
    ));
    let any_node = Type::intern(TypeKind::Any(iface, TypeArgs::intern(&[arr_a, int_v])));
    let assoc_node = Type::intern(TypeKind::Assoc(
        a,
        iface,
        TypeArgs::intern(&[a, opt_dead]),
        0,
    ));
    let top = Type::intern(TypeKind::Struct(
        s_pair,
        TypeArgs::intern(&[class_node, assoc_node]),
    ));

    let mut dag = LiveAnyDag::default();
    assert!(!dag.register(&table, Type::I64));
    assert!(!dag.register(&table, Type::array(Type::I64)));
    let closed_compound = Type::array(Type::optional(Type::I64));
    crate::check::join::HELD_FINAL_STEPS.set(0);
    WALKED.set(0);
    assert!(!dag.register(&table, closed_compound));
    assert_eq!(crate::check::join::HELD_FINAL_STEPS.get(), 0);
    assert_eq!(WALKED.get(), 0);
    assert!(!dag.register(&table, opt_dead));
    // Second call hits cached zero count.
    assert!(!dag.register(&table, opt_dead));
    assert!(dag.register(&table, any_node));
    assert!(dag.register(&table, top));
    // Second call hits cached non-zero count.
    assert!(dag.register(&table, top));

    // Poisoning an unregistered root is a no-op.
    let mut dead_types = VecDeque::new();
    dag.poison_root(root_dead, &mut dead_types);
    assert!(dead_types.is_empty());

    // Poisoning `a` kills `dup_pair`, `arr_a`, `any_node`, and `assoc_node`,
    // while `class_node` and `top` stay live because `enum_b` (`b`) is still live.
    dag.poison_root(root_a, &mut dead_types);
    let mut killed = Vec::new();
    while let Some(ty) = dead_types.pop_front() {
        killed.push(ty);
        dag.propagate_dead(ty, &mut dead_types);
    }
    assert!(killed.contains(&a));
    assert!(killed.contains(&dup_pair));
    assert!(killed.contains(&arr_a));
    assert!(killed.contains(&any_node));
    assert!(killed.contains(&assoc_node));
    assert!(!killed.contains(&class_node));
    assert!(!killed.contains(&top));

    // Poisoning `b` now kills `enum_b`, `class_node`, and `top`.
    dag.poison_root(root_b, &mut dead_types);
    killed.clear();
    while let Some(ty) = dead_types.pop_front() {
        killed.push(ty);
        dag.propagate_dead(ty, &mut dead_types);
    }
    assert!(killed.contains(&b));
    assert!(killed.contains(&enum_b));
    assert!(killed.contains(&class_node));
    assert!(killed.contains(&top));
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "covers every GenericPatTrie branch, cache hit, min-k clash, and budget cap"
)]
fn generic_pat_trie_should_index_all_pattern_kinds_and_preserve_first_match_order() {
    let mut table = Table::default();
    let mut all = tir::Conformances::default();
    let loops = RefCell::new(FxHashMap::default());
    let mut cache = DefaultingCache::default();
    let s_pair = tir::StructId(0);
    let s_box = tir::StructId(1);
    let e_wrap = tir::EnumId(0);
    let c_wrap = tir::StructId(0);
    let iface_tag = tir::InterfaceId(1);
    let iface = tir::InterfaceId(0);
    let iface_clash = tir::InterfaceId(2);
    let iface_budget = tir::InterfaceId(3);
    let p0 = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
    let pair_of = |a, b| Type::intern(TypeKind::Struct(s_pair, TypeArgs::intern(&[a, b])));
    let box_of = |t| Type::intern(TypeKind::Struct(s_box, TypeArgs::intern(&[t])));
    let enum_of = |t| Type::intern(TypeKind::Enum(e_wrap, TypeArgs::intern(&[t])));
    let class_of = |t| Type::intern(TypeKind::Struct(c_wrap, TypeArgs::intern(&[t])));
    let any_of = |t| Type::intern(TypeKind::Any(iface_tag, TypeArgs::intern(&[t])));
    let param_assoc = Type::intern(TypeKind::Assoc(p0, iface_tag, TypeArgs::NONE, 0));
    let assoc = |base, id, args| Type::intern(TypeKind::Assoc(base, id, args, 0));

    // Cover array, optional, enum, class, any, parametric Assoc arg, and args-length mismatch.
    for (target, args, out) in [
        (
            pair_of(Type::array(p0), Type::I64),
            TypeArgs::NONE,
            Type::U8,
        ),
        (
            pair_of(Type::optional(p0), Type::I64),
            TypeArgs::NONE,
            Type::BOOL,
        ),
        (pair_of(enum_of(p0), Type::I64), TypeArgs::NONE, Type::CHAR),
        (
            pair_of(class_of(p0), Type::I64),
            TypeArgs::NONE,
            Type::STRING,
        ),
        (pair_of(any_of(p0), Type::I64), TypeArgs::NONE, Type::F64),
        (
            pair_of(p0, Type::BOOL),
            TypeArgs::intern(&[param_assoc]),
            Type::I64,
        ),
        (pair_of(p0, p0), TypeArgs::intern(&[Type::U8]), Type::UNIT),
    ] {
        all.add(
            iface,
            tir::Conformance {
                type_params: 1,
                target,
                args,
                methods: Vec::new(),
                assoc: vec![Some(out)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
    }

    let x1 = table.fresh(Kind::Int, at(1));
    let x2 = table.fresh(Kind::Int, at(2));
    let x3 = table.fresh(Kind::Int, at(3));
    let x4 = table.fresh(Kind::Int, at(4));
    let x5 = table.fresh(Kind::Int, at(5));
    let x6 = table.fresh(Kind::Int, at(6));
    let x7 = table.fresh(Kind::Int, at(7));
    let r1 = table.open_roots(x1)[0];
    let r2 = table.open_roots(x2)[0];

    // Array, optional, enum, class, any queries.
    assert_eq!(
        table.normalize_open_defaulting_with(
            &all,
            &loops,
            assoc(pair_of(Type::array(Type::U8), x1), iface, TypeArgs::NONE),
            &mut cache,
        ),
        Some((Type::U8, vec![r1]))
    );
    // Same defaulted query hits `cache.selected` (`Some(k)`).
    assert_eq!(
        table.normalize_open_defaulting_with(
            &all,
            &loops,
            assoc(pair_of(Type::array(Type::U8), x2), iface, TypeArgs::NONE),
            &mut cache,
        ),
        Some((Type::U8, vec![r2]))
    );
    assert_eq!(
        table.normalize_open_defaulting_with(
            &all,
            &loops,
            assoc(pair_of(Type::optional(Type::U8), x3), iface, TypeArgs::NONE),
            &mut cache,
        ),
        Some((Type::BOOL, vec![table.open_roots(x3)[0]]))
    );
    assert_eq!(
        table.normalize_open_defaulting_with(
            &all,
            &loops,
            assoc(pair_of(enum_of(Type::U8), x4), iface, TypeArgs::NONE),
            &mut cache,
        ),
        Some((Type::CHAR, vec![table.open_roots(x4)[0]]))
    );
    assert_eq!(
        table.normalize_open_defaulting_with(
            &all,
            &loops,
            assoc(pair_of(class_of(Type::U8), x5), iface, TypeArgs::NONE),
            &mut cache,
        ),
        Some((Type::STRING, vec![table.open_roots(x5)[0]]))
    );
    assert_eq!(
        table.normalize_open_defaulting_with(
            &all,
            &loops,
            assoc(pair_of(any_of(Type::U8), x6), iface, TypeArgs::NONE),
            &mut cache,
        ),
        Some((Type::F64, vec![table.open_roots(x6)[0]]))
    );
    // Parametric `Assoc` in `c.args` routes through `exact` and matches identical `T.Item`.
    assert_eq!(
        table.normalize_open_defaulting_with(
            &all,
            &loops,
            assoc(
                pair_of(x7, Type::BOOL),
                iface,
                TypeArgs::intern(&[param_assoc]),
            ),
            &mut cache,
        ),
        Some((Type::I64, Vec::new()))
    );
    // Repeated param (`Pair<T, T>`) matches with matching args; wrong args length returns None.
    let x8 = table.fresh(Kind::Int, at(8));
    let x9 = table.fresh(Kind::Int, at(9));
    assert_eq!(
        table.normalize_open_defaulting_with(
            &all,
            &loops,
            assoc(pair_of(x8, x9), iface, TypeArgs::intern(&[Type::U8])),
            &mut cache,
        ),
        Some((
            Type::UNIT,
            vec![table.open_roots(x8)[0], table.open_roots(x9)[0]]
        ))
    );
    // Miss caches `None`, and second identical query hits cached `None`.
    let miss_ty = assoc(pair_of(Type::BOOL, Type::STRING), iface, TypeArgs::NONE);
    assert_eq!(
        table.normalize_open_defaulting_with(&all, &loops, miss_ty, &mut cache),
        None
    );
    assert_eq!(
        table.normalize_open_defaulting_with(&all, &loops, miss_ty, &mut cache),
        None
    );
    // Querying missing array / optional / nominal children exercises None structural lookups.
    let miss_struct = assoc(
        pair_of(Type::array(Type::I64), Type::STRING),
        iface,
        TypeArgs::NONE,
    );
    assert_eq!(
        table.normalize_open_defaulting_with(&all, &loops, miss_struct, &mut cache),
        None
    );
    assert_eq!(
        table.normalize_open_defaulting_with(
            &all,
            &loops,
            assoc(
                pair_of(Type::optional(Type::I64), Type::STRING),
                iface,
                TypeArgs::NONE
            ),
            &mut cache,
        ),
        None
    );
    assert_eq!(
        table.normalize_open_defaulting_with(
            &all,
            &loops,
            assoc(pair_of(box_of(Type::I64), Type::I64), iface, TypeArgs::NONE),
            &mut cache,
        ),
        None
    );

    // Clashing conformances preserve minimum `k` even when `exact` runs before `wild`.
    // `k = 0` uses `wild` at slot 0; `k = 1` uses `exact[i64]` at slot 0.
    // `query` visits `exact` (`k = 1`), then `wild` (`k = 0`), then `k = 2` (`k >= best_k`).
    for (pat, out) in [
        (pair_of(p0, Type::I64), Type::U8),
        (pair_of(Type::I64, p0), Type::BOOL),
        (pair_of(p0, p0), Type::CHAR),
    ] {
        all.add(
            iface_clash,
            tir::Conformance {
                type_params: 1,
                target: pat,
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: vec![Some(out)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
    }
    let c1 = table.fresh(Kind::Int, at(10));
    let c2 = table.fresh(Kind::Int, at(11));
    assert_eq!(
        table.normalize_open_defaulting_with(
            &all,
            &loops,
            assoc(pair_of(c1, c2), iface_clash, TypeArgs::NONE),
            &mut cache,
        ),
        Some((Type::U8, vec![table.open_roots(c2)[0]]))
    );

    // Deep parametric target exceeds `MAX_PAT_TRIE_NODES` and falls back to `wild` cleanly.
    let mut deep_pat = p0;
    let mut deep_got = table.fresh(Kind::Int, at(12));
    for _ in 0..=MAX_PAT_TRIE_NODES {
        deep_pat = box_of(deep_pat);
        deep_got = box_of(deep_got);
    }
    all.add(
        iface_budget,
        tir::Conformance {
            type_params: 1,
            target: deep_pat,
            args: TypeArgs::NONE,
            methods: Vec::new(),
            assoc: vec![Some(Type::U8)],
            bounds: Vec::new(),
            no_copy: Vec::new(),
        },
    );
    assert_eq!(
        table.normalize_open_defaulting_with(
            &all,
            &loops,
            assoc(deep_got, iface_budget, TypeArgs::NONE),
            &mut cache,
        ),
        Some((Type::U8, Vec::new()))
    );
}

#[test]
fn generic_pat_trie_should_cap_expansion_budget_for_array_optional_and_nominal() {
    let p0 = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
    let mut arr = p0;
    let mut opt = p0;
    let mut nom = p0;
    for _ in 0..70 {
        arr = Type::array(arr);
        opt = Type::optional(opt);
        nom = Type::intern(TypeKind::Struct(tir::StructId(0), TypeArgs::intern(&[nom])));
    }
    for ty in [arr, opt, nom] {
        let mut trie = GenericPatTrie::default();
        crate::check::join::HELD_FINAL_STEPS.set(0);
        trie.insert(ty, TypeArgs::NONE, 0);
        assert_eq!(
            crate::check::join::HELD_FINAL_STEPS.get(),
            MAX_PAT_TRIE_NODES + 1
        );
    }
}

#[test]
fn held_watched_and_outside_should_split_want_and_value_roots() {
    let mut table = Table::default();
    let a = table.fresh(Kind::Int, at(1));
    let b = table.fresh(Kind::Int, at(2));
    let (watched, outside) = table.held_watched_and_outside(a, &[a, b]);
    assert_eq!(watched, vec![table.find_root(0)]);
    assert_eq!(outside, vec![table.find_root(1)]);
    assert_ne!(watched, outside);
}

#[test]
fn leaf_part_and_leaf_fits_should_handle_nested_arrays_params_and_nominals() {
    let hole = Symbol::intern("T");
    let param = Type::intern(TypeKind::Param(hole, MARK_INDEX));
    let other = Type::intern(TypeKind::Param(Symbol::intern("U"), MARK_INDEX));
    let assoc_t = Type::intern(TypeKind::Assoc(
        param,
        tir::InterfaceId(0),
        TypeArgs::NONE,
        0,
    ));
    let struct0 = |arg| Type::intern(TypeKind::Struct(tir::StructId(0), TypeArgs::intern(&[arg])));
    let struct1 = |arg| Type::intern(TypeKind::Struct(tir::StructId(1), TypeArgs::intern(&[arg])));

    let mut table = Table::default();
    let open = table.fresh(Kind::Any, at(1));

    // `leaf_part` accepts `Optional(Param)` with `Array` and rejects other params or scalars.
    assert_eq!(
        leaf_part(
            &table,
            None,
            Type::optional(param),
            hole,
            Type::array(Type::I64),
            1
        ),
        Some(Type::array(Type::I64))
    );
    assert_eq!(
        leaf_part(
            &table,
            None,
            Type::optional(other),
            hole,
            Type::array(Type::I64),
            1
        ),
        None
    );
    assert_eq!(
        leaf_part(&table, None, Type::optional(param), hole, Type::I64, 1),
        None
    );

    // `leaf_fits_exact` via `depth == 0` checks nested array shape and open `Infer` elements.
    assert!(leaf_fits(Type::I64, Type::STRING, 0));
    assert!(!leaf_fits(Type::array(Type::optional(param)), Type::I64, 0));
    assert!(!leaf_fits(
        Type::array(Type::optional(param)),
        Type::array(Type::I64),
        0
    ));
    assert!(leaf_fits(
        Type::array(Type::optional(param)),
        Type::array(Type::optional(Type::I64)),
        0
    ));
    assert!(leaf_fits(
        Type::optional(Type::array(param)),
        Type::array(open),
        0
    ));

    // `leaf_fits` at `depth > 0` covers concrete places, open leaves, params, and nominals.
    assert!(leaf_fits(Type::I64, Type::STRING, 1));
    assert!(leaf_fits(param, open, 1));
    assert!(leaf_fits(param, Type::I64, 1));
    assert!(leaf_fits(assoc_t, Type::I64, 1));
    assert!(leaf_fits(Type::optional(param), Type::array(Type::I64), 1));
    assert!(!leaf_fits(Type::optional(param), Type::I64, 1));
    assert!(leaf_fits(struct0(param), struct0(Type::I64), 1));
    assert!(!leaf_fits(struct0(param), struct1(Type::I64), 1));

    // Decrementing `depth` in `Optional`/`Optional` and `Optional`/`Array` arms stops inner
    // peeling once `depth == 0`.
    let opt_arr_opt_arr_param = Type::optional(Type::array(Type::optional(Type::array(param))));
    let opt_arr_arr_i64 = Type::optional(Type::array(Type::array(Type::I64)));
    assert_eq!(
        leaf_part(
            &table,
            None,
            opt_arr_opt_arr_param,
            hole,
            opt_arr_arr_i64,
            1
        ),
        None
    );
    assert!(!leaf_fits(opt_arr_opt_arr_param, opt_arr_arr_i64, 1));

    let opt_arr_arr_opt_arr_param =
        Type::optional(Type::array(Type::array(Type::optional(Type::array(param)))));
    let arr_arr_arr_i64 = Type::array(Type::array(Type::array(Type::I64)));
    assert!(!leaf_fits(opt_arr_arr_opt_arr_param, arr_arr_arr_i64, 1));
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "covers symbolic Assoc defaulting and each guard"
)]
fn normalize_open_defaulting_should_default_symbolic_assoc_ints_and_preserve_guards() {
    let mut table = Table::default();
    let all = tir::Conformances::default();
    let loops = RefCell::new(FxHashMap::default());
    let iface_source = tir::InterfaceId(0);
    let iface_wrap = tir::InterfaceId(1);
    let iface_tag = tir::InterfaceId(2);
    let iface_other = tir::InterfaceId(3);
    let iface_any = tir::InterfaceId(4);
    let s_pair = tir::StructId(0);
    let c_box = tir::StructId(0);
    let e_maybe = tir::EnumId(0);
    let p_t = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
    let p_w = Type::intern(TypeKind::Param(Symbol::intern("W"), 1));
    let p_u = Type::intern(TypeKind::Param(Symbol::intern("U"), 2));
    let pair_of = |a, b| Type::intern(TypeKind::Struct(s_pair, TypeArgs::intern(&[a, b])));
    let assoc = |base, iface, args: &[Type]| {
        Type::intern(TypeKind::Assoc(base, iface, TypeArgs::intern(args), 0))
    };

    // Guard assertions: non-Int, non-param-rooted, and unresolved open-Assoc args stay `None`.
    let any_var = table.fresh(Kind::Any, at(1));
    let guard_int = table.fresh(Kind::Int, at(2));
    let guard_x = table.fresh(Kind::Int, at(3));
    let guard_y = table.fresh(Kind::Int, at(4));
    let open_non_param = assoc(pair_of(p_t, guard_int), iface_other, &[]);
    for (row, ty) in [
        (
            "param_assoc_with_any_arg, unchanged",
            assoc(p_t, iface_source, &[any_var]),
        ),
        (
            "non_param_nominal_base_with_int_arg, unchanged",
            assoc(pair_of(p_t, Type::I64), iface_source, &[guard_x]),
        ),
        (
            "closed_non_param_assoc_base_with_int_arg, unchanged",
            assoc(
                assoc(pair_of(p_t, Type::I64), iface_wrap, &[]),
                iface_source,
                &[guard_x],
            ),
        ),
        (
            "non_param_assoc_base_closed_by_symbolic_arg, unchanged",
            assoc(
                assoc(
                    pair_of(p_t, Type::I64),
                    iface_wrap,
                    &[assoc(p_t, iface_source, &[guard_y])],
                ),
                iface_source,
                &[guard_x],
            ),
        ),
        (
            "unresolved_open_assoc_arg, unchanged",
            assoc(p_t, iface_source, &[open_non_param]),
        ),
        (
            "unresolved_open_assoc_in_pair_arg, unchanged",
            assoc(p_t, iface_source, &[pair_of(open_non_param, guard_x)]),
        ),
        (
            "unresolved_open_assoc_in_array_arg, unchanged",
            assoc(p_t, iface_source, &[Type::array(open_non_param)]),
        ),
        (
            "unresolved_open_assoc_in_optional_arg, unchanged",
            assoc(p_t, iface_source, &[Type::optional(open_non_param)]),
        ),
        ("open_non_param_assoc_top, unchanged", open_non_param),
    ] {
        assert_eq!(
            table.normalize_open_defaulting(&all, &loops, ty),
            None,
            "guard `{row}` should return None"
        );
    }

    // Direct symbolic `Assoc` on a type parameter defaults its open integer argument.
    let x1 = table.fresh(Kind::Int, at(10));
    assert_eq!(
        table.normalize_open_defaulting(&all, &loops, assoc(p_t, iface_source, &[x1])),
        Some((
            assoc(p_t, iface_source, &[Type::I64]),
            vec![table.open_roots(x1)[0]],
        ))
    );

    // Chained symbolic `Assoc` defaults both outer and inner open integer arguments.
    let y2 = table.fresh(Kind::Int, at(11));
    let x2 = table.fresh(Kind::Int, at(12));
    let nested_open = assoc(assoc(p_w, iface_wrap, &[y2]), iface_source, &[x2]);
    let nested_want = assoc(
        assoc(p_w, iface_wrap, &[Type::I64]),
        iface_source,
        &[Type::I64],
    );
    assert_eq!(
        table.normalize_open_defaulting(&all, &loops, nested_open),
        Some((
            nested_want,
            vec![table.open_roots(y2)[0], table.open_roots(x2)[0]],
        ))
    );

    // Chained symbolic `Assoc` with empty outer args re-interns when its base changes.
    let y2b = table.fresh(Kind::Int, at(18));
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            assoc(assoc(p_w, iface_wrap, &[y2b]), iface_source, &[]),
        ),
        Some((
            assoc(assoc(p_w, iface_wrap, &[Type::I64]), iface_source, &[]),
            vec![table.open_roots(y2b)[0]],
        ))
    );

    // Chained symbolic `Assoc` with a closed inner `Assoc` base defaults the outer argument.
    let x3 = table.fresh(Kind::Int, at(13));
    let closed_inner = assoc(p_w, iface_wrap, &[]);
    assert_eq!(
        table.normalize_open_defaulting(&all, &loops, assoc(closed_inner, iface_source, &[x3]),),
        Some((
            assoc(closed_inner, iface_source, &[Type::I64]),
            vec![table.open_roots(x3)[0]],
        ))
    );

    // Symbolic `Assoc` nested inside another symbolic `Assoc` argument defaults the inner arg.
    let x4 = table.fresh(Kind::Int, at(14));
    assert_eq!(
        table.normalize_open_defaulting(
            &all,
            &loops,
            assoc(p_u, iface_tag, &[assoc(p_t, iface_source, &[x4])]),
        ),
        Some((
            assoc(p_u, iface_tag, &[assoc(p_t, iface_source, &[Type::I64])]),
            vec![table.open_roots(x4)[0]],
        ))
    );

    // Sibling open integer outside symbolic `Assoc` stays open.
    let x5 = table.fresh(Kind::Int, at(15));
    let y5 = table.fresh(Kind::Int, at(16));
    assert_eq!(
        table
            .normalize_open_defaulting(&all, &loops, pair_of(assoc(p_t, iface_source, &[x5]), y5),),
        Some((
            pair_of(assoc(p_t, iface_source, &[Type::I64]), y5),
            vec![table.open_roots(x5)[0]],
        ))
    );

    // `Array`, `Optional`, `Class`, `Enum`, and `Any` wrappers default the inner `Assoc`.
    let x6 = table.fresh(Kind::Int, at(17));
    let r_x6 = table.open_roots(x6)[0];
    let inner_open = assoc(p_t, iface_source, &[x6]);
    let inner_done = assoc(p_t, iface_source, &[Type::I64]);
    for (row, open_wrap, done_wrap) in [
        ("array", Type::array(inner_open), Type::array(inner_done)),
        (
            "optional",
            Type::optional(inner_open),
            Type::optional(inner_done),
        ),
        (
            "struct",
            Type::intern(TypeKind::Struct(c_box, TypeArgs::intern(&[inner_open]))),
            Type::intern(TypeKind::Struct(c_box, TypeArgs::intern(&[inner_done]))),
        ),
        (
            "enum",
            Type::intern(TypeKind::Enum(e_maybe, TypeArgs::intern(&[inner_open]))),
            Type::intern(TypeKind::Enum(e_maybe, TypeArgs::intern(&[inner_done]))),
        ),
        (
            "any",
            Type::intern(TypeKind::Any(iface_any, TypeArgs::intern(&[inner_open]))),
            Type::intern(TypeKind::Any(iface_any, TypeArgs::intern(&[inner_done]))),
        ),
    ] {
        assert_eq!(
            table.normalize_open_defaulting(&all, &loops, open_wrap),
            Some((done_wrap, vec![r_x6])),
            "wrapper `{row}` should default inner symbolic Assoc"
        );
    }

    // Closed symbolic `Assoc` skips `default_symbolic_assoc_ints`.
    let closed_symbolic = assoc(p_t, iface_source, &[Type::I64]);
    crate::check::join::HELD_FINAL_STEPS.set(0);
    assert_eq!(
        table.normalize_open_defaulting(&all, &loops, closed_symbolic),
        Some((closed_symbolic, Vec::new()))
    );
    assert_eq!(crate::check::join::HELD_FINAL_STEPS.get(), 0);

    // Closed `Array` and `Optional` wrapping symbolic `Assoc` skip descending.
    let closed_arr = Type::array(closed_symbolic);
    let closed_opt = Type::optional(closed_symbolic);
    for (row, closed_wrap) in [("array", closed_arr), ("optional", closed_opt)] {
        crate::check::join::HELD_FINAL_STEPS.set(0);
        assert_eq!(
            table.normalize_open_defaulting(&all, &loops, pair_of(closed_wrap, inner_open)),
            Some((pair_of(closed_wrap, inner_done), vec![r_x6])),
            "closed `{row}` wrapper should short-circuit"
        );
        // Outer `Pair`, closed wrapper, and open `Assoc` take 3 steps without descending.
        assert_eq!(
            crate::check::join::HELD_FINAL_STEPS.get(),
            3,
            "closed `{row}` wrapper should not descend into inner Assoc"
        );
    }

    // Closed nominal wrapping symbolic `Assoc` skips descending.
    let closed_pair = pair_of(closed_symbolic, Type::I64);
    crate::check::join::HELD_FINAL_STEPS.set(0);
    assert_eq!(
        table.normalize_open_defaulting(&all, &loops, pair_of(closed_pair, inner_open)),
        Some((pair_of(closed_pair, inner_done), vec![r_x6]))
    );
    assert_eq!(crate::check::join::HELD_FINAL_STEPS.get(), 3);
}

#[test]
fn default_symbolic_assoc_ints_should_scale_linearly() {
    let all = tir::Conformances::default();
    let loops = RefCell::new(FxHashMap::default());
    let iface_source = tir::InterfaceId(0);
    let s_pair = tir::StructId(0);
    let p_t = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
    let pair_of = |a, b| Type::intern(TypeKind::Struct(s_pair, TypeArgs::intern(&[a, b])));
    let assoc = |base, args: &[Type]| {
        Type::intern(TypeKind::Assoc(
            base,
            iface_source,
            TypeArgs::intern(args),
            0,
        ))
    };

    crate::mir::tests::assert_near_linear_for_at("nested symbolic assoc chain: ", 32, |d| {
        let mut table = Table::default();
        let mut ty = p_t;
        let mut want = p_t;
        for i in 0..d {
            let x = table.fresh(Kind::Int, at(i));
            ty = assoc(ty, &[x]);
            want = assoc(want, &[Type::I64]);
        }
        crate::check::join::HELD_FINAL_STEPS.set(0);
        let (norm, used) = table
            .normalize_open_defaulting(&all, &loops, ty)
            .expect("nested symbolic assoc chain should default");
        assert_eq!(norm, want);
        assert_eq!(used.len(), d);
        crate::check::join::HELD_FINAL_STEPS.get()
    });

    crate::mir::tests::assert_near_linear_for_at("shared concrete DAG args: ", 16, |n| {
        let mut table = Table::default();
        let mut dag = Type::I64;
        for _ in 0..n {
            dag = pair_of(dag, dag);
        }
        let calls: Vec<_> = (0..n)
            .map(|i| {
                let x = table.fresh(Kind::Int, at(i));
                (
                    assoc(p_t, &[pair_of(dag, x)]),
                    assoc(p_t, &[pair_of(dag, Type::I64)]),
                    table.open_roots(x)[0],
                )
            })
            .collect();
        crate::check::join::HELD_FINAL_STEPS.set(0);
        for (ty, want, root) in calls {
            let (norm, used) = table
                .normalize_open_defaulting(&all, &loops, ty)
                .expect("symbolic assoc with concrete DAG arg should default");
            assert_eq!(norm, want);
            assert_eq!(used, vec![root]);
        }
        crate::check::join::HELD_FINAL_STEPS.get()
    });

    crate::mir::tests::assert_near_linear_for_at("shared open assoc DAG: ", 16, |d| {
        let mut table = Table::default();
        let x = table.fresh(Kind::Int, at(0));
        let root = table.open_roots(x)[0];
        let mut ty = assoc(p_t, &[x]);
        let mut want = assoc(p_t, &[Type::I64]);
        for _ in 0..d {
            ty = pair_of(ty, ty);
            want = pair_of(want, want);
        }
        crate::check::join::HELD_FINAL_STEPS.set(0);
        let (norm, used) = table
            .normalize_open_defaulting(&all, &loops, ty)
            .expect("shared open assoc DAG should default");
        assert_eq!(norm, want);
        assert_eq!(used, vec![root]);
        crate::check::join::HELD_FINAL_STEPS.get()
    });
}

#[test]
fn default_symbolic_assoc_ints_should_not_overflow_small_stack() {
    const STACK: usize = 64 * 1024;
    // Without `ensure_stack`, 1,500 levels abort with stack overflow on this 64 KiB stack.
    let levels = 1_500;
    let (done, want, count) = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || {
            let mut table = Table::default();
            let iface = tir::InterfaceId(0);
            let p_t = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
            let mut ty = p_t;
            let mut want = p_t;
            for i in 0..levels {
                let x = table.fresh(Kind::Int, at(i));
                ty = Type::intern(TypeKind::Assoc(ty, iface, TypeArgs::intern(&[x]), 0));
                want = Type::intern(TypeKind::Assoc(
                    want,
                    iface,
                    TypeArgs::intern(&[Type::I64]),
                    0,
                ));
            }
            let mut used = Vec::new();
            let done = table.default_symbolic_assoc_ints(ty, &mut used);
            (done, want, used.len())
        })
        .expect("the thread should start")
        .join()
        .expect("the walk should not panic");
    assert_eq!(done, want);
    assert_eq!(count, levels);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "defaulting edge cases share one table of synthetic types"
)]
fn defaulting_helpers_should_handle_function_trie_wild_and_matching_edges() {
    use crate::ast::ParamMode;

    let mut table = Table::default();
    let i0 = tir::InterfaceId(0);
    let i1 = tir::InterfaceId(1);
    let s0 = tir::StructId(0);
    let s1 = tir::StructId(1);
    let pair = |a, b| Type::intern(TypeKind::Struct(s0, TypeArgs::intern(&[a, b])));
    let p0 = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
    let fn_p0 = Type::function(&[p0], Type::I64, &[ParamMode::Plain]);
    let fn_i64 = Type::function(&[Type::I64], Type::I64, &[ParamMode::Plain]);
    let fn_two = Type::function(
        &[Type::I64, Type::I64],
        Type::I64,
        &[ParamMode::Plain, ParamMode::Plain],
    );
    let fn_mut = Type::function(&[Type::I64], Type::I64, &[ParamMode::Mut]);
    let fn_bool = Type::function(&[Type::BOOL], Type::I64, &[ParamMode::Plain]);

    // 1. `GenericPatTrie` insert + query with `TypeKind::Function`.
    let mut trie = GenericPatTrie::default();
    trie.insert(fn_p0, TypeArgs::NONE, 0);
    let mut out = Vec::new();
    let mut pending = vec![fn_i64];
    trie.query(&mut pending, &mut |k| out.push(k));
    assert_eq!(out, vec![0]);

    // 2. `open_assoc_to_watch` and `open_assocs_to_watch` edges.
    let v_base = table.fresh(Kind::Any, at(0));
    let v_arg = table.fresh(Kind::Any, at(1));
    let assoc_open_both = Type::intern(TypeKind::Assoc(v_base, i0, TypeArgs::intern(&[v_arg]), 0));
    assert!(table.open_assoc_to_watch(assoc_open_both).is_some());
    let assoc_i64_v = Type::intern(TypeKind::Assoc(
        Type::I64,
        i0,
        TypeArgs::intern(&[v_arg]),
        0,
    ));
    let assoc_i64_v2 = Type::intern(TypeKind::Assoc(
        Type::I64,
        i1,
        TypeArgs::intern(&[v_arg]),
        0,
    ));
    let fn_ret_assoc = Type::function(&[Type::I64], assoc_i64_v, &[ParamMode::Plain]);
    assert!(table.open_assoc_to_watch(fn_ret_assoc).is_some());
    let mut pw = table.open_assocs_to_watch(assoc_i64_v, assoc_i64_v2);
    assert!(pw.take_next(&table).is_some());
    assert!(pw.take_next(&table).is_none());

    // 3. `fill_assoc_wild` edges.
    let arr_wild = Type::array(Type::assoc_wild());
    assert_eq!(
        Table::fill_assoc_wild(arr_wild, Type::array(Type::I64)),
        Some(Type::array(Type::I64))
    );
    assert_eq!(Table::fill_assoc_wild(arr_wild, Type::I64), None);
    let s0_wild = Type::intern(TypeKind::Struct(
        s0,
        TypeArgs::intern(&[Type::assoc_wild()]),
    ));
    let s1_i64 = Type::intern(TypeKind::Struct(s1, TypeArgs::intern(&[Type::I64])));
    assert_eq!(Table::fill_assoc_wild(s0_wild, s1_i64), None);
    let fn_wild = Type::function(&[Type::assoc_wild()], Type::I64, &[ParamMode::Plain]);
    assert_eq!(Table::fill_assoc_wild(fn_wild, fn_i64), None);
    assert_eq!(
        Table::fill_assoc_wild(
            pair(arr_wild, arr_wild),
            pair(Type::array(Type::I64), Type::array(Type::I64))
        ),
        Some(pair(Type::array(Type::I64), Type::array(Type::I64)))
    );

    // 4. `open_open_assocs` on closed assoc + non-assoc + open assoc.
    let closed_assoc = Type::intern(TypeKind::Assoc(Type::I64, i0, TypeArgs::NONE, 0));
    let mut opened = Vec::new();
    let _ = table.open_open_assocs(
        Type::intern(TypeKind::Struct(
            s0,
            TypeArgs::intern(&[assoc_i64_v, Type::I64, closed_assoc]),
        )),
        at(2),
        &mut opened,
    );
    assert_eq!(opened.len(), 1);

    // 5. `assoc_and_outside_roots` duplicate outside root after union.
    let u1 = table.fresh(Kind::Int, at(3));
    let u2 = table.fresh(Kind::Int, at(4));
    assert!(table.unify(u1, u2).is_some());
    let (inside, outside) = table.assoc_and_outside_roots(&[u1, u2]);
    assert_eq!(inside, Vec::<u32>::new());
    assert_eq!(outside.len(), 1);

    // 6. `default_symbolic_assoc_ints` on `Function` holding open symbolic `Assoc`.
    let sym_int = table.fresh(Kind::Int, at(5));
    let sym_assoc = Type::intern(TypeKind::Assoc(p0, i0, TypeArgs::intern(&[sym_int]), 0));
    let fn_sym = Type::function(&[sym_assoc], Type::I64, &[ParamMode::Plain]);
    let mut used = Vec::new();
    let done_fn = table.default_symbolic_assoc_ints(fn_sym, &mut used);
    assert_eq!(
        done_fn,
        Type::function(
            &[Type::intern(TypeKind::Assoc(
                p0,
                i0,
                TypeArgs::intern(&[Type::I64]),
                0
            ))],
            Type::I64,
            &[ParamMode::Plain]
        )
    );

    // 7. `matches_defaulting` & `types_match_defaulting` edge cases.
    let one_arg = TypeArgs::intern(&[Type::I64]);
    let two_args = TypeArgs::intern(&[Type::I64, Type::I64]);
    assert!(
        table
            .matches_defaulting(Type::I64, one_arg, 0, Type::I64, two_args)
            .is_none()
    );
    assert!(
        table
            .matches_defaulting(
                Type::I64,
                one_arg,
                0,
                Type::I64,
                TypeArgs::intern(&[Type::BOOL])
            )
            .is_none()
    );
    assert!(
        table
            .matches_defaulting(Type::I64, TypeArgs::NONE, 0, Type::BOOL, TypeArgs::NONE)
            .is_none()
    );
    // `Pair(p0, [p0])` vs `Pair(bool, [i64])` and `Pair(p0, p0?)` vs `Pair(bool, i64?)`.
    assert!(
        table
            .matches_defaulting(
                pair(p0, Type::array(p0)),
                TypeArgs::NONE,
                1,
                pair(Type::BOOL, Type::array(Type::I64)),
                TypeArgs::NONE
            )
            .is_none()
    );
    assert!(
        table
            .matches_defaulting(
                pair(p0, Type::optional(p0)),
                TypeArgs::NONE,
                1,
                pair(Type::BOOL, Type::optional(Type::I64)),
                TypeArgs::NONE
            )
            .is_none()
    );
    let s0_one = Type::intern(TypeKind::Struct(s0, TypeArgs::intern(&[p0])));
    let s0_two = Type::intern(TypeKind::Struct(s0, two_args));
    assert!(
        table
            .matches_defaulting(s0_one, TypeArgs::NONE, 1, Type::I64, TypeArgs::NONE)
            .is_none()
    );
    assert!(
        table
            .matches_defaulting(s0_one, TypeArgs::NONE, 1, s1_i64, TypeArgs::NONE)
            .is_none()
    );
    assert!(
        table
            .matches_defaulting(s0_one, TypeArgs::NONE, 1, s0_two, TypeArgs::NONE)
            .is_none()
    );
    assert!(
        table
            .matches_defaulting(fn_p0, TypeArgs::NONE, 1, fn_mut, TypeArgs::NONE)
            .is_none()
    );
    assert!(
        table
            .matches_defaulting(fn_p0, TypeArgs::NONE, 1, fn_two, TypeArgs::NONE)
            .is_none()
    );
    assert!(
        table
            .matches_defaulting(
                pair(p0, fn_p0),
                TypeArgs::NONE,
                1,
                pair(Type::BOOL, fn_i64),
                TypeArgs::NONE
            )
            .is_none()
    );

    // `types_match_defaulting`: `(i64, float_var)`, `(f64, int_var)`, and `Function` pairs.
    let float_v = table.fresh(Kind::Float, at(6));
    let int_v = table.fresh(Kind::Int, at(7));
    let mut state = DefaultMatchState {
        slots: Vec::new(),
        used: Vec::new(),
        seen_pat: FxHashSet::default(),
        seen_eq: FxHashSet::default(),
    };
    assert!(!table.types_match_defaulting(Type::I64, float_v, &mut state));
    assert!(!table.types_match_defaulting(Type::F64, int_v, &mut state));
    let fn_int_v = Type::function(&[int_v], Type::I64, &[ParamMode::Plain]);
    assert!(!table.types_match_defaulting(fn_int_v, fn_mut, &mut state));
    assert!(!table.types_match_defaulting(fn_int_v, fn_two, &mut state));
    assert!(!table.types_match_defaulting(fn_int_v, fn_bool, &mut state));
    assert!(table.types_match_defaulting(fn_int_v, fn_i64, &mut state));
}

#[test]
fn leaf_part_should_handle_result_and_array_layers() {
    // GIVEN a result enum id, a hole parameter, another parameter, and an open variable
    let hole = Symbol::intern("T");
    let param = Type::intern(TypeKind::Param(hole, MARK_INDEX));
    let other = Type::intern(TypeKind::Param(Symbol::intern("U"), MARK_INDEX));
    let res_id = tir::EnumId(99);
    let res = |ok| {
        Type::intern(TypeKind::Enum(
            res_id,
            TypeArgs::intern(&[ok, Type::STRING]),
        ))
    };
    let mut table = Table::default();
    let open = table.fresh(Kind::Any, at(1));

    // WHEN `leaf_part` matches result, array, optional, and mismatched inner types
    // THEN matching layers return the leaf and mismatched layers return `None`
    assert_eq!(
        leaf_part(&table, Some(res_id), res(param), hole, res(Type::I64), 1),
        Some(Type::I64)
    );
    assert_eq!(
        leaf_part(
            &table,
            Some(res_id),
            res(param),
            hole,
            Type::array(Type::I64),
            1
        ),
        Some(Type::array(Type::I64))
    );
    assert_eq!(
        leaf_part(&table, Some(res_id), res(param), hole, open, 1),
        None
    );
    assert_eq!(
        leaf_part(
            &table,
            Some(res_id),
            res(other),
            hole,
            Type::optional(Type::I64),
            1
        ),
        None
    );
    assert_eq!(
        leaf_part(
            &table,
            Some(res_id),
            res(open),
            hole,
            Type::optional(Type::I64),
            1
        ),
        None
    );
}
