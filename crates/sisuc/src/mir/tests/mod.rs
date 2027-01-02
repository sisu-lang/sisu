use super::*;

mod certify;
mod drops;
mod elaborate;
pub(crate) mod hoist;
mod lower;
mod mut_call;
mod nonneg;
mod ownership;
mod pairs;
mod params;
mod pattern;
mod reuse;
mod shifts;
mod structs;

/// A program whose `f` holds every kind of expression and statement lowering handles.
pub(super) const EVERY_KIND: &str = "enum E {\n    V(i64)\n    W\n}\n\
    fn g(x: i64) -> i64 { x }\n\
    fn name() -> string { \"n\" }\n\
    fn f(n: i64, xs: [i64], s: string, cs: [char], c: bool, x: f64, k: char) {\n\
        let v = E.V(2)\n\
        let w: i64? = g(3)\n\
        let none: i64? = None\n\
        let b = u8(n)\n\
        print(x.abs())\n\
        print(-n)\n\
        print(1.5 * x)\n\
        print(k == 'a')\n\
        print(s != \"t\")\n\
        print(1 < xs[0] < 3)\n\
        print(c && xs.len() > 0)\n\
        print(c || false)\n\
        print(xs.contains(2))\n\
        print([4; 2].sum())\n\
        print(s.words().len())\n\
        let ws = s.words()\n\
        let bs = s.bytes()\n\
        let chs = s.chars()\n\
        print(string(cs))\n\
        print(\"{x:>8}\")\n\
        let line = read_line()\n\
        eprint(1)\n\
        name()\n\
        for i in 0..2 {\n\
            if c { continue }\n\
            print(i)\n\
        }\n\
    }";

/// Code after a `return`, an endless loop, a function that always panics, an `if` whose
/// branches both return and a `match` whose last arm is `_`.
pub(super) const UNREACHABLE_CODE: &str = "fn f() -> i64 { panic(\"x\") }\n\
     fn g() {\n    loop {\n    }\n}\n\
     fn h(c: bool) -> i64 { if c { return 1 } else { return 2 } }\n\
     fn r() -> i64 {\n    return 1\n    print(2)\n    3\n}\n\
     fn m(c: bool) -> i64 {\n    match c {\n        true => 1\n        _ => 0\n    }\n}";

/// The typed tree of `src`, which checks without an error, with an empty `main` added when it
/// has none, as `mono` instantiates it for `build`.
fn checked(src: &str) -> tir::Program {
    let src = if src.contains("fn main") {
        src.to_owned()
    } else {
        format!("{src}\nfn main() {{}}")
    };
    let (program, diagnostics) = crate::front_end::front_end(&src);
    program.unwrap_or_else(|| panic!("{diagnostics:?}"))
}

/// The mir of `program` as lowering leaves it under the assumed flags, before any pass.
pub(super) fn lowered_of(program: &tir::Program) -> Program {
    let main = program.entry.or_else(|| {
        program
            .functions
            .iter()
            .position(|f| f.name == "main")
            .map(FuncId)
    });
    lower(program, &super::params::assumed(program, main))
}

/// The mir of `src` as lowering leaves it under the assumed flags, before any pass.
pub(super) fn lowered_program(src: &str) -> Program {
    lowered_of(&checked(src))
}

/// The printed mir of `src` as lowering leaves it under the assumed flags, before any pass.
pub(super) fn lowered(src: &str) -> String {
    let program = checked(src);
    print(&lowered_of(&program), &program)
}

/// The printed mir of `src` as `build` gives it, with its copies, moves and releases placed.
pub(super) fn built(src: &str) -> String {
    let program = checked(src);
    print(&build(&program), &program)
}

/// The mir of `src` as `build` gives it, and its function `name`.
pub(super) fn built_function(src: &str, name: &str) -> Function {
    build(&checked(src))
        .functions
        .into_iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("no function {name}"))
}

/// The printed function `name`, from its `fn` line through its closing `}`, with every
/// temporary written `_`.
pub(super) fn function(printed: &str, name: &str) -> String {
    let head = format!("fn {name}(");
    let start = printed
        .match_indices(&head)
        .map(|(at, _)| at)
        .find(|&at| at == 0 || printed[..at].ends_with('\n'))
        .unwrap_or_else(|| panic!("no function {name} in {printed}"));
    let rest = &printed[start..];
    let end = rest.find("\n}").map_or(rest.len(), |at| at + 2);
    normalized(&rest[..end])
}

/// `text` with each temporary, `_` and digits not inside a name, written `_`.
fn normalized(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut previous = ' ';
    while let Some(c) = chars.next() {
        out.push(c);
        let in_name = previous.is_alphanumeric() || previous == '_';
        if c == '_' && !in_name {
            while chars.next_if(char::is_ascii_digit).is_some() {}
        }
        previous = c;
    }
    out
}

/// Asserts that function `name` of `printed` holds each of `parts` in order, each after the
/// previous one, once its temporaries are normalized.
pub(super) fn has(printed: &str, name: &str, parts: &[&str]) {
    let f = function(printed, name);
    let mut from = 0;
    for part in parts {
        let at = f[from..]
            .find(part)
            .unwrap_or_else(|| panic!("`{part}` after byte {from} of\n{f}"));
        from += at + part.len();
    }
}

/// The blocks of `f` that no path of successors from `bb0` reaches.
pub(super) fn unreachable_blocks(f: &Function) -> Vec<BlockId> {
    let mut seen = vec![false; f.blocks.len()];
    let mut stack = vec![BlockId(0)];
    while let Some(block) = stack.pop() {
        if std::mem::replace(&mut seen[block.0], true) {
            continue;
        }
        stack.extend(f.blocks[block.0].term.successors());
    }
    (0..f.blocks.len())
        .filter(|&i| !seen[i])
        .map(BlockId)
        .collect()
}

/// Builds a `Function` by hand, for mir that lowering cannot produce. Each local's scope is
/// `bb0` until `scope` moves it; a block's terminator may name blocks not built yet.
pub(crate) struct Builder {
    function: Function,
}

impl Builder {
    pub(crate) fn new(name: &str) -> Self {
        Builder {
            function: Function {
                name: name.to_owned(),
                params: 0,
                borrowed: Vec::new(),
                muts: Vec::new(),
                move_params: Vec::new(),
                ret: Type::UNIT,
                is_test: false,
                prelude: false,
                inlining: tir::Inlining::Default,
                quiet: false,
                fixed: false,
                raw_receiver: false,
                env: Vec::new(),
                locals: Vec::new(),
                blocks: Vec::new(),
                loops: Vec::new(),
                owners: FxHashMap::default(),
            },
        }
    }

    /// Marks the function as the prelude's: only such a function can be quiet.
    pub(crate) fn prelude(&mut self) {
        self.function.prelude = true;
    }

    /// A parameter, declared before any other local.
    pub(crate) fn param(&mut self, name: &str, ty: Type) -> LocalId {
        assert_eq!(
            self.function.params,
            self.function.locals.len(),
            "parameters should come first"
        );
        self.function.params += 1;
        self.function.borrowed.push(false);
        self.function.muts.push(false);
        self.local(name, ty)
    }

    /// Marks `param` borrowed.
    pub(crate) fn borrowed(&mut self, param: LocalId) {
        self.function.borrowed[param.0] = true;
    }

    /// A named local of `ty`: counted when `ty` is, and never when it is an enum or an optional
    /// of one, which has no declaration here.
    pub(crate) fn local(&mut self, name: &str, ty: Type) -> LocalId {
        self.function.locals.push(Local {
            name: Some(name.to_owned()),
            ty,
            counted: ty.inline_type().is_none() && ty.is_counted(&[], &[]),
            move_only: false,
            scope: BlockId(0),
            token: false,
        });
        LocalId(self.function.locals.len() - 1)
    }

    /// A reuse token named `name`, which holds a box of the enum `ty`.
    pub(crate) fn token(&mut self, name: &str, ty: Type) -> LocalId {
        let token = self.local(name, ty);
        let local = &mut self.function.locals[token.0];
        local.counted = true;
        local.token = true;
        token
    }

    pub(crate) fn scope(&mut self, local: LocalId, block: BlockId) {
        self.function.locals[local.0].scope = block;
    }

    /// Records `binding` as a `match` binding that borrows from `owner`.
    pub(crate) fn owner(&mut self, binding: LocalId, owner: LocalId) {
        self.function.owners.insert(binding, owner);
    }

    pub(crate) fn add_loop(&mut self, pre_header: BlockId, header: BlockId, blocks: Vec<BlockId>) {
        self.function.loops.push(Loop {
            pre_header,
            header,
            blocks,
        });
    }

    /// The next block, `bb{n}` for the `n` blocks built before it.
    pub(crate) fn block(&mut self, stmts: Vec<Statement>, term: Terminator) -> BlockId {
        self.function.blocks.push(Block { stmts, term });
        BlockId(self.function.blocks.len() - 1)
    }

    pub(crate) fn finish(self) -> Function {
        self.function
    }
}

// Statements and operands for hand-built mir, written short.

pub(super) fn whole(local: LocalId) -> Place {
    Place {
        local,
        projections: Vec::new(),
        borrow: false,
        guard: false,
    }
}

pub(super) fn read(local: LocalId) -> Operand {
    Operand::Read(whole(local))
}

pub(super) fn assign(dest: LocalId, value: Rvalue) -> Statement {
    Statement::Assign {
        dest: Some(dest),
        value,
    }
}

/// `dest = call fresh()`: an owned value.
pub(super) fn fresh(dest: LocalId) -> Statement {
    assign(
        dest,
        Rvalue::Call {
            func: FuncId(0),
            args: Vec::new(),
            borrowed: Vec::new(),
            span: Span::new(0, 0),
            quiet: false,
        },
    )
}

/// `dest = copy "x"`.
pub(super) fn literal(dest: LocalId) -> Statement {
    assign(dest, Rvalue::CopyStr("x".into()))
}

pub(super) fn goto(block: usize) -> Terminator {
    Terminator::Goto(BlockId(block))
}

pub(super) fn branch(cond: LocalId, then: usize, else_: usize) -> Terminator {
    Terminator::Branch {
        cond: read(cond),
        then: BlockId(then),
        else_: BlockId(else_),
    }
}

pub(super) fn ret() -> Terminator {
    Terminator::Return(None)
}

/// Asserts that `one`, `two` and `three`, the reads for inputs of size `n`, `2n` and `3n`,
/// grow no faster than `n` times a slowly growing factor: the second step adds at most a tenth
/// more than the first. The wavelet matrix and its queries add one bit level per doubling of the
/// depths they hold, a few percent from `2n` to `3n`; quadratic work makes the second step two
/// thirds larger. A binary search fails it for about half of all `n`: it reads about
/// `n * ceil(log2 n)`, and that steps up when a power of two falls between `2n` and `3n`. Use
/// `assert_subquadratic` for a search.
pub(crate) fn assert_near_linear(one: usize, two: usize, three: usize) {
    assert_near_linear_for("", one, two, three);
}

/// Asserts that `one` and `two`, the reads for inputs of size `n` and `2n`, grow slower than
/// `n^2`: `two` is at most three times `one`. Linear work gives 2 and quadratic work 4. A
/// binary search of `n * (c + k)` reads, with `c = ceil(log2 n)`, gives `2(c + k + 1)/(c + k)`:
/// below 3 when `c + k` is above 2, so `n` must be above 4 when `k` is 0. A count of 0 fails, so
/// a walk that ticks no counter cannot pass.
pub(crate) fn assert_subquadratic(one: usize, two: usize) {
    assert_subquadratic_for("", one, two);
}

/// `assert_subquadratic` for a table row: a failure message starts with `row`.
pub(crate) fn assert_subquadratic_for(row: &str, one: usize, two: usize) {
    assert!(
        one > 0 && two > 0,
        "{row}a count is 0: {one} reads for n, {two} for 2n"
    );
    assert!(
        two <= 3 * one,
        "{row}{one} reads for n, {two} for 2n: more than three times"
    );
}

/// `assert_near_linear` for a table row: a failure message starts with `row`.
pub(crate) fn assert_near_linear_for(row: &str, one: usize, two: usize, three: usize) {
    assert!(one > 0, "{row}the first count is 0");
    let (first, second) = (two - one, three - two);
    assert!(
        second <= first + first / 10,
        "{row}{one}, {two}, {three} reads: the second step adds {second}, the first {first}"
    );
}

/// Asserts that `measure` grows near-linearly across `n`, `2n`, `3n`, `8n` and `16n`.
/// `n` must be a power of two so `O(n log n)` crosses a `log2` boundary between `2n` and `3n`.
/// Checking `8n..16n` also catches real `O(n log n)` sorts and lightly diluted `O(n log n)`
/// growth.
pub(crate) fn assert_near_linear_at(n: usize, measure: impl FnMut(usize) -> usize) {
    assert_near_linear_for_at("", n, measure);
}

/// `assert_near_linear_at` for a table row: a failure message starts with `row`.
pub(crate) fn assert_near_linear_for_at(
    row: &str,
    n: usize,
    mut measure: impl FnMut(usize) -> usize,
) {
    assert!(
        n.is_power_of_two(),
        "{row}base size {n} should be a power of two so O(n log n) crosses a log2 boundary between 2n and 3n"
    );
    let m1 = measure(n);
    let m2 = measure(2 * n);
    let m3 = measure(3 * n);
    assert_near_linear_for(row, m1, m2, m3);
    let m8 = measure(8 * n);
    let m16 = measure(16 * n);
    assert!(
        m16 >= m8,
        "{row}{m8}, {m16} reads: count should not shrink from 8n to 16n"
    );
    let first = u128::try_from(m2 - m1).expect("step count should fit in u128");
    let wide = u128::try_from(m16 - m8).expect("step count should fit in u128");
    assert!(
        wide <= 8 * first + (8 * first) / 10,
        "{row}{m1}, {m2}, {m8}, {m16} reads: the wide step 8n..16n adds {wide}, against 8 * {first}"
    );
}

/// An interface `Shape`, the struct `Circle` that conforms to it, and `Tag`, an interface
/// with an argument that `Label` conforms to: the interface values of the `any` rows.
pub(super) const ANY_SHAPE: &str = "interface Shape {\n    fn area(self) -> f64\n}\n\
    struct Circle: Shape {\n    r: f64\n    n: string\n    fn area(self) -> f64 { self.r }\n}\n\
    interface Tag {\n    fn mark(self, s: string) -> string\n}\n\
    struct Label: Tag {\n    n: string\n    fn mark(self, s: string) -> string { s }\n}\n";

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table test covers each Statement, Rvalue and Store operand row"
)]
fn statement_clobbers_should_classify_each_statement_and_rvalue_kind() {
    let mut b = Builder::new("f");
    let plain = b.local("n", Type::I64);
    let counted = b.local("s", Type::STRING);
    let token = b.token("tok", Type::STRING);
    let function = b.finish();
    let span = Span::new(0, 0);
    let one = || Operand::Const(Const::Int(1, Type::I64));
    let projected = Place {
        local: counted,
        projections: vec![Projection::StructField { index: 0 }],
        borrow: false,
        guard: false,
    };
    let assign_none = |value| Statement::Assign { dest: None, value };
    let rows: &[(&str, Statement, bool)] = &[
        (
            "non-quiet call",
            assign_none(Rvalue::Call {
                func: FuncId(0),
                args: Vec::new(),
                borrowed: Vec::new(),
                span,
                quiet: false,
            }),
            true,
        ),
        (
            "quiet call",
            assign_none(Rvalue::Call {
                func: FuncId(0),
                args: Vec::new(),
                borrowed: Vec::new(),
                span,
                quiet: true,
            }),
            false,
        ),
        (
            "dynamic call",
            assign_none(Rvalue::DynCall {
                interface: tir::InterfaceId(0),
                iargs: tir::TypeArgs::NONE,
                method: 0,
                args: vec![read(counted)],
                modes: vec![tir::DynArgMode::Owned],
            }),
            true,
        ),
        (
            "equal that calls written eq",
            assign(
                plain,
                Rvalue::Equal {
                    negated: false,
                    lhs: one(),
                    rhs: one(),
                    calls: true,
                    none: None,
                },
            ),
            true,
        ),
        (
            "equal without written eq",
            assign(
                plain,
                Rvalue::Equal {
                    negated: false,
                    lhs: one(),
                    rhs: one(),
                    calls: false,
                    none: None,
                },
            ),
            false,
        ),
        (
            "print that calls written to_string",
            assign_none(Rvalue::Print {
                stream: Stream::Stdout,
                operand: one(),
                calls: true,
            }),
            true,
        ),
        (
            "print without written to_string",
            assign_none(Rvalue::Print {
                stream: Stream::Stdout,
                operand: one(),
                calls: false,
            }),
            false,
        ),
        (
            "dbg that calls written to_string",
            assign_none(Rvalue::Dbg {
                at: span,
                text: "1".into(),
                operand: one(),
                calls: true,
            }),
            true,
        ),
        (
            "dbg without written to_string",
            assign_none(Rvalue::Dbg {
                at: span,
                text: "1".into(),
                operand: one(),
                calls: false,
            }),
            false,
        ),
        (
            "interpolate that calls written to_string",
            assign(
                counted,
                Rvalue::Interpolate {
                    parts: vec![one()],
                    formats: Vec::new(),
                    calls: true,
                },
            ),
            true,
        ),
        (
            "interpolate without written to_string",
            assign(
                counted,
                Rvalue::Interpolate {
                    parts: vec![one()],
                    formats: Vec::new(),
                    calls: false,
                },
            ),
            false,
        ),
        ("use", assign(plain, Rvalue::Use(one())), false),
        ("copy", assign(counted, Rvalue::Copy(whole(counted))), false),
        (
            "copy_str",
            assign(counted, Rvalue::CopyStr("x".into())),
            false,
        ),
        (
            "borrow",
            assign(counted, Rvalue::Borrow(whole(counted))),
            false,
        ),
        ("unwrap", assign(plain, Rvalue::Unwrap(one())), false),
        (
            "struct",
            assign(
                plain,
                Rvalue::Struct {
                    id: StructId(0),
                    args: Vec::new(),
                    reuse: Vec::new(),
                },
            ),
            false,
        ),
        (
            "variant",
            assign(
                plain,
                Rvalue::Variant {
                    id: EnumId(0),
                    variant: 0,
                    args: Vec::new(),
                    reuse: Vec::new(),
                },
            ),
            false,
        ),
        (
            "array_lit",
            assign(counted, Rvalue::ArrayLit(Vec::new())),
            false,
        ),
        (
            "array_fill",
            assign(
                counted,
                Rvalue::ArrayFill {
                    value: one(),
                    len: one(),
                    span,
                },
            ),
            false,
        ),
        (
            "slice",
            assign(
                counted,
                Rvalue::Slice {
                    base: read(counted),
                    start: None,
                    end: None,
                    inclusive: false,
                    safe: false,
                    span,
                },
            ),
            false,
        ),
        ("wrap", assign(plain, Rvalue::Wrap(one())), false),
        (
            "to_any",
            assign(counted, Rvalue::ToAny(Operand::Move(counted))),
            false,
        ),
        (
            "trim",
            assign(counted, Rvalue::Trim(Operand::Move(counted))),
            false,
        ),
        (
            "concat",
            assign(
                counted,
                Rvalue::Concat {
                    lhs: Operand::Move(counted),
                    rhs: Operand::Move(counted),
                },
            ),
            false,
        ),
        ("read_line", assign(counted, Rvalue::ReadLine), false),
        ("out", assign(plain, Rvalue::Out { index: 0 }), false),
        (
            "set_out",
            assign_none(Rvalue::SetOut {
                index: 0,
                value: one(),
            }),
            false,
        ),
        (
            "chars",
            assign(counted, Rvalue::Chars(read(counted))),
            false,
        ),
        (
            "bytes",
            assign(counted, Rvalue::Bytes(read(counted))),
            false,
        ),
        (
            "words",
            assign(counted, Rvalue::Words(read(counted))),
            false,
        ),
        (
            "from_chars",
            assign(counted, Rvalue::FromChars(read(counted))),
            false,
        ),
        ("len", assign(plain, Rvalue::Len(read(counted))), false),
        (
            "len_words",
            assign(plain, Rvalue::LenWords(read(counted))),
            false,
        ),
        (
            "convert",
            assign(
                plain,
                Rvalue::Convert {
                    operand: one(),
                    wrapping: false,
                },
            ),
            false,
        ),
        (
            "math",
            assign(
                plain,
                Rvalue::Math {
                    op: MathOp::Abs,
                    operands: vec![one()],
                },
            ),
            false,
        ),
        (
            "unary",
            assign(
                plain,
                Rvalue::Unary {
                    op: UnaryOp::Neg,
                    operand: one(),
                    span,
                },
            ),
            false,
        ),
        (
            "binary",
            assign(
                plain,
                Rvalue::Binary {
                    op: BinaryOp::Add,
                    lhs: one(),
                    rhs: one(),
                    span,
                },
            ),
            false,
        ),
        (
            "compare",
            assign(
                plain,
                Rvalue::Compare {
                    op: CompareOp::Lt,
                    lhs: one(),
                    rhs: one(),
                },
            ),
            false,
        ),
        (
            "take into counted local",
            Statement::Take {
                dest: counted,
                place: whole(counted),
            },
            true,
        ),
        (
            "take into uncounted local",
            Statement::Take {
                dest: plain,
                place: whole(plain),
            },
            false,
        ),
        (
            "store of moved counted local",
            Statement::Store {
                place: whole(counted),
                value: Operand::Move(counted),
                reuse: None,
            },
            true,
        ),
        (
            "store of moved uncounted local",
            Statement::Store {
                place: whole(plain),
                value: Operand::Move(plain),
                reuse: None,
            },
            false,
        ),
        (
            "store of whole counted read",
            Statement::Store {
                place: whole(counted),
                value: read(counted),
                reuse: None,
            },
            true,
        ),
        (
            "store of whole uncounted read",
            Statement::Store {
                place: whole(plain),
                value: read(plain),
                reuse: None,
            },
            false,
        ),
        (
            "store of projected read",
            Statement::Store {
                place: whole(plain),
                value: Operand::Read(projected),
                reuse: None,
            },
            false,
        ),
        (
            "store of counted None",
            Statement::Store {
                place: whole(counted),
                value: Operand::Const(Const::None {
                    ty: Type::optional(Type::STRING),
                    counted: true,
                }),
                reuse: None,
            },
            true,
        ),
        (
            "store of uncounted None",
            Statement::Store {
                place: whole(plain),
                value: Operand::Const(Const::None {
                    ty: Type::optional(Type::I64),
                    counted: false,
                }),
                reuse: None,
            },
            false,
        ),
        (
            "store of scalar const",
            Statement::Store {
                place: whole(plain),
                value: one(),
                reuse: None,
            },
            false,
        ),
        (
            "store of scalar const with reuse token",
            Statement::Store {
                place: whole(plain),
                value: one(),
                reuse: Some(token),
            },
            true,
        ),
        (
            "store of use operand",
            Statement::Store {
                place: whole(counted),
                value: Operand::Use(counted),
                reuse: None,
            },
            false,
        ),
        (
            "store of guarded operand",
            Statement::Store {
                place: whole(counted),
                value: Operand::Guarded(counted),
                reuse: None,
            },
            false,
        ),
        (
            "make_unique",
            Statement::MakeUnique {
                place: whole(counted),
                start: UniqueStart::Root,
            },
            true,
        ),
        (
            "push",
            Statement::Push {
                place: whole(counted),
                value: one(),
                at: span,
            },
            true,
        ),
        ("release", Statement::Release(counted), false),
        ("scope release", Statement::ScopeRelease(counted), false),
        ("check", Statement::Check(whole(counted)), false),
        ("end", Statement::End(counted), false),
        (
            "take_apart",
            Statement::TakeApart {
                scrutinee: counted,
                tokens: Vec::new(),
                bindings: Vec::new(),
                rest: Vec::new(),
            },
            false,
        ),
        ("free", Statement::Free(token), false),
    ];
    for (row, stmt, expected) in rows {
        assert_eq!(stmt.clobbers(&function), *expected, "row `{row}`");
    }
}

#[test]
fn assert_near_linear_at_should_pass_on_linear_growth() {
    assert_near_linear_at(16, |k| 3 * k);
}

#[test]
#[should_panic(expected = "the second step adds")]
fn assert_near_linear_at_should_fail_on_discrete_n_log_n_growth() {
    assert_near_linear_at(16, |k| k * k.next_power_of_two().trailing_zeros() as usize);
}

#[test]
#[should_panic(expected = "the second step adds")]
fn assert_near_linear_at_should_fail_on_smooth_n_log_n_growth() {
    assert_near_linear_at(16, |k| {
        let k_f64 = f64::from(u32::try_from(k).expect("small test size should fit in u32"));
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "small positive test product fits in usize"
        )]
        {
            (k_f64 * k_f64.log2()).round() as usize
        }
    });
}

#[test]
#[should_panic(expected = "should be a power of two")]
fn assert_near_linear_at_should_reject_non_power_of_two_base() {
    assert_near_linear_at(20, |k| k);
}

#[test]
#[should_panic(expected = "row x: base size 0 should be a power of two")]
fn assert_near_linear_for_at_should_prefix_row_and_reject_zero_base() {
    assert_near_linear_for_at("row x: ", 0, |k| k);
}

fn sort_comparisons(k: usize, unstable: bool) -> usize {
    let mut state = 0x1234_5678u32;
    let mut items: Vec<u32> = (0..k)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state
        })
        .collect();
    let mut cmp = 0usize;
    let by = |a: &u32, b: &u32| {
        cmp += 1;
        a.cmp(b)
    };
    if unstable {
        items.sort_unstable_by(by);
    } else {
        items.sort_by(by);
    }
    cmp
}

#[test]
#[should_panic(expected = "the wide step")]
fn assert_near_linear_at_should_fail_on_sort_by_comparisons() {
    assert_near_linear_at(32, |k| sort_comparisons(k, false));
}

#[test]
#[should_panic(expected = "the wide step")]
fn assert_near_linear_at_should_fail_on_diluted_sort_by_comparisons() {
    assert_near_linear_at(32, |k| sort_comparisons(k, false) + 4 * k);
}

#[test]
#[should_panic(expected = "the wide step")]
fn assert_near_linear_at_should_fail_on_sort_unstable_by_comparisons() {
    assert_near_linear_at(32, |k| sort_comparisons(k, true));
}

#[test]
#[should_panic(expected = "the wide step")]
fn assert_near_linear_at_should_fail_on_diluted_sort_unstable_by_comparisons() {
    assert_near_linear_at(32, |k| sort_comparisons(k, true) + 4 * k);
}

#[test]
fn mir_build_should_emit_record_assert_only_in_verify_mode() {
    let prelude = crate::front_end::prelude_program(crate::front_end::PRELUDE_SOURCE);
    let cases = [
        (tir::CompileMode::Program, "fn main() { assert(true) }", 0),
        (
            tir::CompileMode::Test,
            "@test\nfn check() { assert(true) }",
            0,
        ),
        (
            tir::CompileMode::Verify,
            "@test\nfn check() { assert(true) }",
            1,
        ),
    ];
    for (mode, src, want) in cases {
        let parsed = crate::parser::parse_ok(src);
        let (checked, diags) =
            crate::check::check_with_mode(&parsed, &prelude, src, &[], mode, false);
        assert!(diags.is_empty(), "{mode:?}: {diags:?}");
        let checked = checked.expect("source should check");
        let mono =
            crate::mono::instantiate_with_mode(checked, mode).expect("source should monomorphize");
        let mir = build_for_mode(&mono, mode);
        let count = mir
            .functions
            .iter()
            .flat_map(|f| &f.blocks)
            .flat_map(|b| &b.stmts)
            .filter(|s| matches!(s, Statement::RecordAssert))
            .count();
        assert_eq!(count, want, "mode {mode:?}");
    }
}

// GIVEN a multi-clause `if let` chain with a distinct `else` marker and a recursive enum rewrite
// WHEN MIR is lowered and built
// THEN the `else` marker appears once and box reuse keeps `take_apart` and valid certification
#[test]
fn let_chain_should_share_else_block_and_preserve_enum_box_reuse() {
    let src = "\
enum List {
    Link(i64, List)
    Empty
}

fn check_shared_else(o1: i64?, o2: i64?) -> i64 {
    if let a = o1 && a > 0 && let b = o2 {
        a + b
    } else {
        987654
    }
}

fn bump(l: List) -> List {
    if let Link(v, rest) = l && v >= 0 {
        List.Link(v + 1, bump(rest))
    } else {
        List.Empty
    }
}

fn main() {
    print(check_shared_else(None, Some(1)))
    print(check_shared_else(Some(2), Some(3)))
    match bump(List.Link(1, List.Empty)) {
        Link(v, _) => print(v)
        Empty => print(0)
    }
}";
    let program = checked(src);
    let mir = build(&program);
    for f in &mir.functions {
        assert_eq!(super::certify::certify(f), Ok(()), "certify {}", f.name);
    }
    let printed = print(&mir, &program);
    let shared_fn = function(&printed, "check_shared_else");
    assert_eq!(
        shared_fn.matches("987654").count(),
        1,
        "expected one shared else block:\n{shared_fn}"
    );
    let bump_fn = function(&printed, "bump");
    assert_eq!(
        bump_fn.matches("take_apart ").count(),
        1,
        "expected exact take_apart count in bump:\n{bump_fn}"
    );
    assert!(
        bump_fn.contains(" into [-,") || bump_fn.contains(" into [_,"),
        "expected box reuse in bump:\n{bump_fn}"
    );
}

// GIVEN a 250-link `else if let` chain within `MAX_DEPTH = 256`
// WHEN it is checked on the compiler stack and lowered on a 64 KiB thread
// THEN iterative lowering completes without overflowing the small stack
#[test]
fn deep_else_if_let_chain_should_lower_iteratively_on_small_stack() {
    let mut src = String::from("fn f(o: i64?) -> i64 {\n    if let x0 = o { x0 }");
    for i in 1..=250 {
        use std::fmt::Write as _;
        let _ = write!(src, " else if let x{i} = o {{ x{i} }}");
    }
    src.push_str(" else { 0 }\n}\nfn main() { print(f(None)) }");
    let program = crate::on_compiler_stack(|| checked(&src));
    let main = program.entry.or_else(|| {
        program
            .functions
            .iter()
            .position(|f| f.name == "main")
            .map(FuncId)
    });
    let flags = super::params::assumed(&program, main);
    let handle = std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(move || lower(&program, &flags))
        .expect("spawns 64 KiB stack thread");
    let mir = handle.join().expect("lowering fits on 64 KiB stack");
    assert!(
        mir.functions.iter().any(|f| f.name == "f"),
        "expected lowered function `f`"
    );
}
