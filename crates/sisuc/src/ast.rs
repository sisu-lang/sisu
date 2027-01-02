//! The syntax tree, and its S-expression printer used by `--emit ast` and the parser tests.

use std::fmt;
use std::sync::Arc;

use rustc_hash::FxHashMap;

use crate::lexer::Float;
use crate::source::Span;
use crate::symbol::Symbol;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Program {
    pub(crate) items: Vec<Item>,
    /// The named items that hold a syntax error, which the checker treats as declared.
    pub(crate) broken: Vec<Broken>,
    /// Where each comment starts, so that a fix does not delete one as if it were safe.
    pub(crate) comments: Vec<usize>,
    /// Where each string literal starts, at its opening quote, so that a fix can tell one from
    /// a literal in parentheses, whose span starts at the `(`.
    pub(crate) quotes: Vec<usize>,
    /// Where each line break is, so that a fix does not wrap one in a string literal.
    pub(crate) breaks: Vec<usize>,
    /// Where each line break that ends a statement is, so that a help keeps a block as written.
    pub(crate) newlines: Vec<usize>,
    /// Where the expression in parentheses starts, by where its `(` starts: the span of the
    /// expression holds the parentheses. In `((x))` both find `x`.
    pub(crate) parens: FxHashMap<usize, usize>,
}

/// A function, class, enum, constant, alias, interface or `extend` block that holds a syntax
/// error, so only its name survives. An `extend` block is named by its target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Broken {
    pub(crate) name: Ident,
    pub(crate) kind: BrokenKind,
    pub(crate) has_test: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BrokenKind {
    Function,
    Struct,
    Enum,
    Constant,
    Alias,
    Interface,
    Extend,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Item {
    Function(Function),
    Struct(Struct),
    Enum(Enum),
    Const(Const),
    Alias(AliasDecl),
    Interface(Interface),
    Extend(Extend),
}

/// A type parameter and its bounds: `T`, or `T: Shape & Same`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TypeParam {
    pub(crate) name: Ident,
    /// The interfaces after the `:`, as types; empty when none is written.
    pub(crate) bounds: Vec<TypeExpr>,
}

/// `@name` or `@name(label: value)` above a declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Attribute {
    /// `json.derive` is two segments.
    pub(crate) path: Vec<Ident>,
    pub(crate) args: Vec<AttrArg>,
    /// `(` through `)` when written: `@deprecated()` has `Some` and no args.
    pub(crate) parens: Option<Span>,
    /// `@` through the name, or through `)`.
    pub(crate) span: Span,
}

/// One argument of an attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AttrArg {
    /// `None` only for the mistake `@deprecated("...")`.
    pub(crate) label: Option<Ident>,
    pub(crate) value: AttrValue,
    pub(crate) span: Span,
    pub(crate) value_span: Span,
}

/// The value of an attribute argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AttrValue {
    Str(String),
    Int(u64),
    Bool(bool),
    /// Only for the mistake `@inline(always)`; no attribute takes one.
    Word(Ident),
}

/// `type Item = i64`, the choice of an associated type in a class, an enum or an `extend` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AssocChoice {
    pub(crate) attrs: Vec<Attribute>,
    pub(crate) name: Ident,
    pub(crate) ty: TypeExpr,
}

/// `type Item` or `type Item: Same & Named`, an associated type of an interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AssocType {
    pub(crate) attrs: Vec<Attribute>,
    pub(crate) name: Ident,
    pub(crate) bounds: Vec<TypeExpr>,
}

/// `interface Name<T>: Inherited { type Item; fn name(self) -> T }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Interface {
    pub(crate) attrs: Vec<Attribute>,
    pub(crate) name: Ident,
    /// `<T, U>` after the name; empty when the interface is not generic.
    pub(crate) type_params: Vec<TypeParam>,
    /// The interfaces after the `:`, as types.
    pub(crate) inherits: Vec<TypeExpr>,
    pub(crate) assoc: Vec<AssocType>,
    pub(crate) methods: Vec<Requirement>,
    /// The names of the requirements that hold a syntax error; the interface itself is intact.
    pub(crate) broken_methods: Vec<Ident>,
    /// `interface` through `}`.
    pub(crate) span: Span,
}

/// `extend<T> Target: Interface { type Item = i64; fn name(self) {} }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Extend {
    pub(crate) attrs: Vec<Attribute>,
    /// The `extend` keyword.
    pub(crate) keyword: Span,
    /// `<T, U>` after `extend`; empty when there are none.
    pub(crate) type_params: Vec<TypeParam>,
    /// `<` through `>` of `type_params`; empty, after `extend`, when there are none.
    pub(crate) angles: Span,
    /// The type the block extends, as written; the checker says whether it can be.
    pub(crate) target: TypeExpr,
    /// The type after the `:`, as written.
    pub(crate) interface: Option<TypeExpr>,
    pub(crate) assoc: Vec<AssocChoice>,
    pub(crate) methods: Vec<Function>,
    /// The names of the methods that hold a syntax error; the block itself is intact.
    pub(crate) broken_methods: Vec<Ident>,
    /// `extend` through `}`.
    pub(crate) span: Span,
}

/// `type Name<A, B> = T`, at the top level: another name for a type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AliasDecl {
    pub(crate) attrs: Vec<Attribute>,
    pub(crate) name: Ident,
    /// The names in `<A, B>`; empty when the alias takes none. They take no bounds.
    pub(crate) params: Vec<Ident>,
    pub(crate) ty: TypeExpr,
    /// `type` through the end of `ty`.
    pub(crate) span: Span,
}

/// `const name: ty = value`, at the top level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Const {
    pub(crate) attrs: Vec<Attribute>,
    pub(crate) name: Ident,
    pub(crate) ty: Option<TypeExpr>,
    pub(crate) value: Expr,
}

/// `struct Name { members }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Struct {
    pub(crate) attrs: Vec<Attribute>,
    /// The `struct` keyword.
    pub(crate) keyword: Span,
    pub(crate) name: Ident,
    /// `<T, U>` after the name; empty when the struct is not generic.
    pub(crate) type_params: Vec<TypeParam>,
    /// The interfaces after the `:`, as types.
    pub(crate) conforms: Vec<TypeExpr>,
    pub(crate) assoc: Vec<AssocChoice>,
    pub(crate) members: Vec<Member>,
    /// The names of the methods that hold a syntax error; the struct itself is intact.
    pub(crate) broken_methods: Vec<Ident>,
}

/// `enum Name { variants, then methods }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Enum {
    pub(crate) attrs: Vec<Attribute>,
    pub(crate) name: Ident,
    /// `<T, U>` after the name; empty when the enum is not generic.
    pub(crate) type_params: Vec<TypeParam>,
    /// The interfaces after the `:`, as types.
    pub(crate) conforms: Vec<TypeExpr>,
    pub(crate) assoc: Vec<AssocChoice>,
    pub(crate) variants: Vec<Variant>,
    pub(crate) methods: Vec<Function>,
    /// The names of the methods that hold a syntax error; the enum itself is intact.
    pub(crate) broken_methods: Vec<Ident>,
}

/// A variant and its payload, if it has parentheses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Variant {
    pub(crate) attrs: Vec<Attribute>,
    pub(crate) name: Ident,
    pub(crate) payload: Option<Vec<PayloadField>>,
}

/// One field of a variant's payload, with its label if it has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PayloadField {
    pub(crate) label: Option<Ident>,
    pub(crate) ty: TypeExpr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Member {
    Field(FieldDecl),
    Method(Function),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FieldDecl {
    pub(crate) attrs: Vec<Attribute>,
    pub(crate) mutable: bool,
    pub(crate) name: Ident,
    pub(crate) ty: TypeExpr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Function {
    pub(crate) attrs: Vec<Attribute>,
    pub(crate) name: Ident,
    /// `<T, U>` after the name; empty when the function is not generic.
    pub(crate) type_params: Vec<TypeParam>,
    /// `<` through `>` of `type_params`; empty, after the name, when there are none.
    pub(crate) angles: Span,
    /// The `self` token of a method's first parameter.
    pub(crate) self_param: Option<Span>,
    /// The `mut self` of a method of an `extend` block, which the checker reports once it knows
    /// whether the target is a class or an enum. A declaration's parser reports it at once.
    pub(crate) mut_self: Option<MutSelf>,
    pub(crate) params: Vec<Param>,
    pub(crate) ret: Option<TypeExpr>,
    pub(crate) body: Block,
    /// `fn` through `}`.
    pub(crate) span: Span,
}

/// How a parameter or `self` receives its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub(crate) enum ParamMode {
    #[default]
    Plain,
    Mut,
    Move,
}

impl ParamMode {
    pub(crate) fn is_mut(self) -> bool {
        self == ParamMode::Mut
    }

    pub(crate) fn is_move(self) -> bool {
        self == ParamMode::Move
    }
}

/// A `mut` or `move` in front of a method's `self`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MutSelf {
    pub(crate) mode: ParamMode,
    pub(crate) keyword: Span,
    pub(crate) receiver: Span,
    /// The `: Type` after `self`, if written. Removing the `mut` is a safe fix only without it.
    pub(crate) annotation: Option<Span>,
}

/// A method of an interface: a signature, with an optional default body in `lang.sisu`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Requirement {
    pub(crate) attrs: Vec<Attribute>,
    pub(crate) name: Ident,
    /// `<T, U>` after the name; empty when the requirement is not generic.
    pub(crate) type_params: Vec<TypeParam>,
    /// `<` through `>` of `type_params`; empty, after the name, when there are none.
    pub(crate) angles: Span,
    pub(crate) self_param: Span,
    /// The `mut` in front of `self`, if written: the requirement changes the value it is called on.
    pub(crate) mut_self: Option<MutSelf>,
    pub(crate) params: Vec<Param>,
    pub(crate) ret: Option<TypeExpr>,
    /// A default body, accepted by the parser only in the prelude and by the checker only in
    /// `lang.sisu`.
    pub(crate) default_body: Option<Block>,
    /// `fn` through the return type.
    pub(crate) span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ident {
    pub(crate) name: Symbol,
    pub(crate) span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Param {
    pub(crate) name: Ident,
    pub(crate) ty: TypeExpr,
    /// How the parameter receives its value: plain, `mut` or `move`.
    pub(crate) mode: ParamMode,
}

/// A parameter type in a function type, such as `mut [i64]` or `move File`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FnParamType {
    pub(crate) mode: ParamMode,
    pub(crate) ty: TypeExpr,
}

/// A type as written, and how many `?` follow it: each is one optional layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TypeExpr {
    pub(crate) kind: TypeKind,
    pub(crate) optional: u16,
    /// The name, or `[` through `]`, then through the last `?`, if any.
    pub(crate) span: Span,
    /// The type without its `?`: `span` when `optional` is 0. A line break may lie before a `?`.
    pub(crate) bare: Span,
}

impl TypeExpr {
    /// Adds to `out` each associated type of another type that the type writes, as the name of
    /// the type it goes through and the first name after it: `S.Item.Key` adds `S` and `Item`.
    pub(crate) fn member_roots<'a>(&'a self, out: &mut Vec<(Symbol, &'a Ident)>) {
        match &self.kind {
            TypeKind::Member { base, name } => match &base.kind {
                TypeKind::Name(root) => out.push((*root, name)),
                _ => base.member_roots(out),
            },
            TypeKind::Applied(applied) => {
                for arg in &applied.args {
                    arg.member_roots(out);
                }
            }
            TypeKind::Array(element) | TypeKind::Any(element) => element.member_roots(out),
            TypeKind::Result { ok, errs } => {
                ok.member_roots(out);
                for (err, _) in errs {
                    err.member_roots(out);
                }
            }
            TypeKind::Function { params, ret } => {
                for param in params {
                    param.ty.member_roots(out);
                }
                ret.member_roots(out);
            }
            TypeKind::Name(_) | TypeKind::SelfType => {}
        }
    }

    /// Whether the type, or an argument or element of it, is an associated type of another
    /// type, as `S.Item`.
    pub(crate) fn names_member(&self) -> bool {
        match &self.kind {
            TypeKind::Member { .. } => true,
            TypeKind::Applied(applied) => applied.args.iter().any(TypeExpr::names_member),
            TypeKind::Array(element) | TypeKind::Any(element) => element.names_member(),
            TypeKind::Result { ok, errs } => {
                ok.names_member() || errs.iter().any(|(err, _)| err.names_member())
            }
            TypeKind::Function { params, ret } => {
                params.iter().any(|param| param.ty.names_member()) || ret.names_member()
            }
            TypeKind::Name(_) | TypeKind::SelfType => false,
        }
    }

    /// Whether the type, or a part of it, is an associated type of `Self` or of a local name, as
    /// `Self.Item`. A part is an argument or an element. A name is local when `local` holds.
    pub(crate) fn names_local_member(&self, local: &impl Fn(Symbol) -> bool) -> bool {
        match &self.kind {
            TypeKind::Member { base, .. } => {
                let mut root = &base.kind;
                while let TypeKind::Member { base, .. } = root {
                    root = &base.kind;
                }
                match root {
                    TypeKind::SelfType => true,
                    TypeKind::Name(name) => local(*name),
                    _ => false,
                }
            }
            TypeKind::Applied(applied) => {
                applied.args.iter().any(|arg| arg.names_local_member(local))
                    || applied
                        .bindings
                        .iter()
                        .any(|binding| binding.ty.names_local_member(local))
            }
            TypeKind::Array(element) | TypeKind::Any(element) => element.names_local_member(local),
            TypeKind::Result { ok, errs } => {
                ok.names_local_member(local)
                    || errs.iter().any(|(err, _)| err.names_local_member(local))
            }
            TypeKind::Function { params, ret } => {
                params
                    .iter()
                    .any(|param| param.ty.names_local_member(local))
                    || ret.names_local_member(local)
            }
            TypeKind::Name(_) | TypeKind::SelfType => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TypeKind {
    Name(Symbol),
    /// `Name<A, B>`, boxed as rare, so a plain name's `TypeExpr` stays small.
    Applied(Box<Applied>),
    /// `[T]`; the element type may itself be optional or an array.
    Array(Box<TypeExpr>),
    /// `Self`.
    SelfType,
    /// `Base.Name`, an associated type, as in `S.Item`; `Base` may be another one.
    Member {
        base: Box<TypeExpr>,
        name: Ident,
    },
    /// `any I` or `any I<A>`, a value of any type that conforms to the interface. The inner type
    /// is the interface, a `Name` or an `Applied`, with no `?`.
    Any(Box<TypeExpr>),
    /// `ok | A`: a result. It holds the success `ok` and each error type with the span of the `|`
    /// before it. A chain `i64 | A | B` is one flat node, and only parentheses nest.
    Result {
        ok: Box<TypeExpr>,
        errs: Vec<(TypeExpr, Span)>,
    },
    /// `(T1, T2) -> R`, with a `ParamMode` on each parameter type.
    Function {
        params: Vec<FnParamType>,
        ret: Box<TypeExpr>,
    },
}

/// `Item = T` in a bound or `extend` interface target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AssocBinding {
    pub(crate) name: Ident,
    pub(crate) ty: TypeExpr,
    /// `name` through the end of `ty`.
    pub(crate) span: Span,
}

/// `Name<A, B, Item = T>`; at least one argument or binding. `angles` is `<` through `>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Applied {
    pub(crate) name: Symbol,
    pub(crate) args: Vec<TypeExpr>,
    pub(crate) bindings: Vec<AssocBinding>,
    pub(crate) angles: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Block {
    pub(crate) stmts: Vec<Stmt>,
    /// `{` through `}`.
    pub(crate) span: Span,
}

/// One clause of an `if` or `while` header: a boolean expression or `let pattern = value`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CondClause {
    Cond(Expr),
    Let {
        let_kw: Span,
        pattern: Pattern,
        value: Expr,
    },
}

impl CondClause {
    /// The expression evaluated by this clause (`cond` or `value`).
    pub(crate) fn expr(&self) -> &Expr {
        match self {
            CondClause::Cond(expr) | CondClause::Let { value: expr, .. } => expr,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stmt {
    pub(crate) kind: StmtKind,
    pub(crate) span: Span,
}

impl Stmt {
    /// Whether this is an expression statement that is a jump (see `Expr::is_jump`).
    pub(crate) fn is_jump(&self) -> bool {
        matches!(&self.kind, StmtKind::Expr(e) if e.is_jump())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StmtKind {
    Let {
        /// The `mut` keyword of a `let mut`.
        mutable: Option<Span>,
        name: Ident,
        ty: Option<TypeExpr>,
        init: Expr,
    },
    /// `let pattern = value else { else_block }`, or `let mut name = value else { ... }`.
    /// `else_block` is `None` when the `let` has no `else`: the checker reports it
    /// (`RefutablePattern`, or the error of the pattern or the value).
    LetElse {
        /// The `mut` keyword of a `let mut`.
        mutable: Option<Span>,
        pattern: Pattern,
        value: Expr,
        else_block: Option<Block>,
    },
    /// `while clauses { body }`; `keyword` is the `while` token's span. Each loop's `label` is
    /// its loop label.
    While {
        label: Option<Ident>,
        keyword: Span,
        clauses: Vec<CondClause>,
        body: Block,
    },
    /// `for name in source { body }`.
    For {
        label: Option<Ident>,
        keyword: Span,
        name: Ident,
        source: ForSource,
        body: Block,
    },
    /// `target` is a `Name` or a `Field`.
    Assign {
        target: Expr,
        value: Expr,
    },
    /// `target op= value`; the checker lowers a name to `target = target op value`, and a
    /// field `a.f` to `Block { let t = a; Assign { t.f, t.f op value } }`.
    /// `op_span` is the `op=` token's.
    CompoundAssign {
        op: BinaryOp,
        op_span: Span,
        target: Expr,
        value: Expr,
    },
    Expr(Expr),
}

/// What a `for` walks: an array, or a range, which the checker takes only with both bounds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ForSource {
    Array(Expr),
    Range(Range),
}

/// `start..end`, `start..=end` when `inclusive`, and the forms with a bound left out: `start..`,
/// `..end`, `..=end` and `..`. `span` covers the whole range. Only the checker rejects a missing
/// bound, where the range is not an index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Range {
    pub(crate) start: Option<Box<Expr>>,
    pub(crate) end: Option<Box<Expr>>,
    pub(crate) inclusive: bool,
    pub(crate) span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Expr {
    pub(crate) kind: ExprKind,
    pub(crate) span: Span,
}

impl Expr {
    /// Whether this is a `return`, a `break` or a `continue`: it has the type `never`, and a
    /// block that ends in one has no value.
    pub(crate) fn is_jump(&self) -> bool {
        matches!(
            self.kind,
            ExprKind::Return { .. } | ExprKind::Break { .. } | ExprKind::Continue { .. }
        )
    }
}

/// Signed value of an integer literal in `i64::MIN..=u64::MAX`, or `None` when outside that range.
pub(crate) fn signed_int(magnitude: Option<u64>, negative: Option<Span>) -> Option<i128> {
    let mag = i128::from(magnitude?);
    if negative.is_some() {
        let value = -mag;
        (value >= i128::from(i64::MIN)).then_some(value)
    } else {
        Some(mag)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ExprKind {
    /// An integer literal: its magnitude (`None` above `u64::MAX`), the span of its digits token,
    /// and the span of the leading `-` when negative. The expression's span can be wider: a
    /// parenthesized literal's starts at `(`, and a negative literal's at the `-`.
    Int {
        magnitude: Option<u64>,
        literal: Span,
        negative: Option<Span>,
    },
    /// A float literal.
    Float(Float),
    Bool(bool),
    /// A `char` literal, decoded.
    Char(char),
    /// A byte literal (`b'a'`), decoded.
    Byte(u8),
    /// A byte string literal (`b"..."`, `br"..."`, `br#"..."#`), decoded.
    ByteStr(Arc<[u8]>),
    /// A string literal, or a text piece of an interpolation, decoded.
    Str(String),
    /// A string literal with interpolations: its text pieces as `Str` parts, without empty ones,
    /// and its expressions, in order.
    Interpolate(Vec<Part>),
    Name(Symbol),
    /// `types` are the type arguments of `f<i64>(x)`; empty when none is written. `angles` is
    /// `<` through `>`, or empty after the callee.
    Call {
        callee: Ident,
        types: Vec<TypeExpr>,
        angles: Span,
        args: Vec<Arg>,
    },
    /// `Tree<i64>` before a `.`, as in `Tree<i64>.Leaf`; `angles` is `<` through `>`.
    Applied {
        name: Ident,
        types: Vec<TypeExpr>,
        angles: Span,
    },
    /// `todo` or `todo(args)`; bare `todo` has no args. `keyword` is the `todo` token's span,
    /// which parentheses around the expression do not widen.
    Todo {
        keyword: Span,
        args: Vec<Arg>,
    },
    SelfValue,
    NoneLit,
    /// Contextual enum or optional variant shorthand (`.Variant`, `.None`, `.Some(x)`).
    DotVariant {
        dot: Span,
        name: Ident,
        args: Option<(Vec<Arg>, Span)>,
    },
    /// `safe` is `base?.name`.
    Field {
        base: Box<Expr>,
        name: Ident,
        safe: bool,
    },
    /// `safe` is `receiver?.method(args)`; `parens` is the span of `(args)`; `types` are the
    /// type arguments of `receiver.method<i64>(args)`, empty when none is written, and `angles`
    /// is `<` through `>`, or empty after the method.
    MethodCall {
        receiver: Box<Expr>,
        method: Ident,
        types: Vec<TypeExpr>,
        angles: Span,
        args: Vec<Arg>,
        parens: Span,
        safe: bool,
    },
    Unary {
        op: UnaryOp,
        operand: Box<Expr>,
    },
    /// `move operand`, a prefix operator.
    Move {
        keyword: Span,
        operand: Box<Expr>,
    },
    /// `op_span` is the operator token's.
    Binary {
        op: BinaryOp,
        op_span: Span,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    /// A chain `a < b <= c`; `operands.len() == ops.len() + 1` and `op_spans.len() == ops.len()`.
    Compare {
        operands: Vec<Expr>,
        ops: Vec<CompareOp>,
        op_spans: Vec<Span>,
    },
    /// `lhs ?? rhs`.
    Coalesce {
        op_span: Span,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    /// `[a, b]`.
    ArrayLit(Vec<Expr>),
    /// `[value; len]`.
    ArrayFill {
        value: Box<Expr>,
        len: Box<Expr>,
    },
    /// `base[index]`; `index` is a `Range` for a range index.
    Index {
        base: Box<Expr>,
        index: Box<Expr>,
    },
    /// `a..b` and its forms. The checker accepts it as a `for` source, an index or a string's
    /// `get` argument.
    Range(Range),
    /// `if clauses { then } else { else }`; `else if` and `else if let` fold into an `else_block`
    /// holding one `Expr` statement with the inner `if`.
    If {
        clauses: Vec<CondClause>,
        then_block: Block,
        else_block: Option<Block>,
    },
    /// `match scrutinee { arms }`. `keyword` is the `match` token's span, which parentheses
    /// around the expression do not widen, and `close` its `}`'s.
    Match {
        keyword: Span,
        scrutinee: Box<Expr>,
        arms: Vec<Arm>,
        close: Span,
    },
    /// `scrutinee is pattern`.
    Is {
        scrutinee: Box<Expr>,
        is_span: Span,
        pattern: Box<Pattern>,
    },
    /// `loop { body }`; `keyword` is the `loop` token's span. `breaks`: whether a `break` in the
    /// body leaves this loop, by its label or as the innermost loop.
    Loop {
        label: Option<Ident>,
        keyword: Span,
        body: Block,
        breaks: bool,
    },
    /// `{ ... }` where an expression belongs: its value is its last expression.
    Block(Block),
    /// `return`, or `return value`. Like `Break` and `Continue`, it has the type `never`.
    /// `keyword` is the `return` token's span, which parentheses around the expression do not
    /// widen.
    Return {
        keyword: Span,
        value: Option<Box<Expr>>,
    },
    /// `fail operand`, which returns a failure from the enclosing function.
    /// `keyword` is the `fail` token's span, which parentheses around the expression do not widen.
    Fail {
        keyword: Span,
        operand: Box<Expr>,
    },
    /// `operand?`, postfix try operator at call strength.
    Try {
        question: Span,
        operand: Box<Expr>,
    },
    /// `break`, or `break value`, which only a `loop` takes. `keyword` is the `break` token's
    /// span, which parentheses around the expression do not widen.
    Break {
        label: Option<Ident>,
        keyword: Span,
        value: Option<Box<Expr>>,
    },
    Continue {
        label: Option<Ident>,
    },
    /// `x => body`, `(a, b) => body`, or `() => body`.
    Closure(Box<Closure>),
}

/// A closure expression: `x => body`, `(a, b) => body`, or `() => body`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Closure {
    pub(crate) params: Vec<ClosureParam>,
    /// The parameter list span, including parentheses when written.
    pub(crate) params_span: Span,
    /// The `=>` token.
    pub(crate) arrow: Span,
    pub(crate) body: Expr,
}

/// One parameter of a closure: `[mut | move] name [: Type]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClosureParam {
    pub(crate) mode: ParamMode,
    pub(crate) name: Ident,
    pub(crate) ty: Option<TypeExpr>,
}

/// One line of a `match`: `pattern ["if" guard] => body`. The guard covers every alternative of
/// the pattern. The parser wraps a body that is a statement (an assignment, `return`, `break` or
/// `continue`) in a block holding it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Arm {
    pub(crate) pattern: Pattern,
    pub(crate) guard: Option<Expr>,
    pub(crate) body: Expr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pattern {
    pub(crate) kind: PatternKind,
    pub(crate) span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PatternKind {
    /// `_`.
    Wild,
    /// A bare name: a binding, or a variant of the enum expected there; the checker decides.
    Name(Ident),
    /// `None`.
    None,
    /// `Num(p, ...)`, `Expr.Num(p, ...)` or `Expr.Idle`. `parens` is the span of `(` through
    /// `)`, so that `Idle()`, which has `fields: []`, differs from `Expr.Idle`, which has none.
    Variant {
        qualifier: Option<Ident>,
        name: Ident,
        fields: Vec<Pattern>,
        parens: Option<Span>,
    },
    /// `0`, `-1`, `'a'`, `"yes"`, `true`.
    Literal(Literal),
    /// `start..end`, or `start..=end` when `inclusive`.
    Range {
        start: Bound,
        end: Bound,
        inclusive: bool,
    },
    /// `p | q | ...`: at least two alternatives, none of them an `Or`.
    Or(Vec<Pattern>),
}

/// A literal in a pattern, or at the end of a range pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Literal {
    /// `magnitude` is unsigned (`None` above `u64::MAX`). `text` spans the digits as written.
    /// `negative` spans the leading `-` when present, so `-0` holds `Some(0)` and `Some(-)`.
    Int {
        magnitude: Option<u64>,
        text: Span,
        negative: Option<Span>,
    },
    Char(char),
    Byte(u8),
    Str(String),
    Bool(bool),
}

/// One end of a range pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Bound {
    Literal(Literal),
    /// A bare name, which the checker reports: no range takes a binding.
    Name(Ident),
}

/// A part of an interpolation: a text piece, or an expression with the format spec it may have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Part {
    pub(crate) value: Expr,
    pub(crate) spec: Option<FormatSpec>,
    /// Whether the part's spec had an error, which the parser reported.
    pub(crate) bad_spec: bool,
}

/// A format spec, `#` or `[<^>][width][.precision]`, and its span, from its `:`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FormatSpec {
    pub(crate) align: Option<Align>,
    pub(crate) width: Option<u16>,
    pub(crate) precision: Option<u8>,
    /// The spec is `#`, which has no alignment, width or precision.
    pub(crate) pretty: bool,
    pub(crate) span: Span,
}

/// A format spec's alignment: `<`, `>` or `^`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Align {
    Left,
    Right,
    Center,
}

impl Align {
    /// The character that writes it.
    pub(crate) fn char(self) -> char {
        match self {
            Align::Left => '<',
            Align::Right => '>',
            Align::Center => '^',
        }
    }
}

impl fmt::Display for Part {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some(spec) = self.spec else {
            return self.value.fmt(f);
        };
        write!(f, "(fmt {} \"", self.value)?;
        if spec.pretty {
            f.write_str("#")?;
        }
        if let Some(align) = spec.align {
            write!(f, "{}", align.char())?;
        }
        if let Some(width) = spec.width {
            write!(f, "{width}")?;
        }
        if let Some(precision) = spec.precision {
            write!(f, ".{precision}")?;
        }
        f.write_str("\")")
    }
}

/// A call argument; the checker decides where a label belongs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Arg {
    pub(crate) label: Option<Ident>,
    /// The `:` after the label: `Some` when `label` is.
    pub(crate) colon: Option<Span>,
    /// The `mut` before the value, or before the label (`mut cells: xs`).
    pub(crate) mut_keyword: Option<Span>,
    pub(crate) value: Expr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnaryOp {
    Neg,
    Not,
    BitNot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    And,
    Or,
    Eq,
    Ne,
}

impl BinaryOp {
    /// The operator as the program writes it.
    pub(crate) fn text(self) -> &'static str {
        match self {
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            BinaryOp::Rem => "%",
            BinaryOp::BitAnd => "&",
            BinaryOp::BitOr => "|",
            BinaryOp::BitXor => "^",
            BinaryOp::Shl => "<<",
            BinaryOp::Shr => ">>",
            BinaryOp::And => "&&",
            BinaryOp::Or => "||",
            BinaryOp::Eq => "==",
            BinaryOp::Ne => "!=",
        }
    }

    /// Whether `self` is a bitwise or shift operator.
    pub(crate) fn is_bitwise(self) -> bool {
        matches!(
            self,
            BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor | BinaryOp::Shl | BinaryOp::Shr
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CompareOp {
    Lt,
    Le,
    Gt,
    Ge,
}

impl CompareOp {
    /// `<` and `<=` run one way, `>` and `>=` the other.
    pub(crate) fn is_less(self) -> bool {
        matches!(self, CompareOp::Lt | CompareOp::Le)
    }

    /// The operator as the program writes it.
    pub(crate) fn text(self) -> &'static str {
        match self {
            CompareOp::Lt => "<",
            CompareOp::Le => "<=",
            CompareOp::Gt => ">",
            CompareOp::Ge => ">=",
        }
    }
}

impl fmt::Display for UnaryOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            UnaryOp::Neg => "-",
            UnaryOp::Not => "!",
            UnaryOp::BitNot => "~",
        })
    }
}

impl fmt::Display for BinaryOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text())
    }
}

impl fmt::Display for CompareOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text())
    }
}

impl fmt::Display for TypeExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            TypeKind::Name(name) => f.write_str(name.as_str())?,
            TypeKind::Applied(applied) => {
                write!(f, "{}", applied.name)?;
                if !applied.args.is_empty() || !applied.bindings.is_empty() {
                    f.write_str("<")?;
                    let mut first = true;
                    for arg in &applied.args {
                        if !first {
                            f.write_str(", ")?;
                        }
                        first = false;
                        write!(f, "{arg}")?;
                    }
                    for binding in &applied.bindings {
                        if !first {
                            f.write_str(", ")?;
                        }
                        first = false;
                        write!(f, "{} = {}", binding.name.name, binding.ty)?;
                    }
                    f.write_str(">")?;
                }
            }
            TypeKind::Array(element) => write!(f, "[{element}]")?,
            TypeKind::SelfType => f.write_str("Self")?,
            TypeKind::Member { base, name } => write!(f, "{base}.{}", name.name)?,
            // Parentheses only where a `?` follows: `any I?` is not written.
            TypeKind::Any(interface) if self.optional > 0 => write!(f, "(any {interface})")?,
            TypeKind::Any(interface) => write!(f, "any {interface}")?,
            TypeKind::Result { ok, errs } => {
                // Parentheses around a result in a `?` or beside a `|` are part of the type.
                if self.optional > 0 {
                    f.write_str("(")?;
                }
                write_side(f, ok)?;
                for (err, _) in errs {
                    f.write_str(" | ")?;
                    write_side(f, err)?;
                }
                if self.optional > 0 {
                    f.write_str(")")?;
                }
            }
            TypeKind::Function { params, ret } => {
                if self.optional > 0 {
                    f.write_str("(")?;
                }
                f.write_str("(")?;
                for (i, param) in params.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    match param.mode {
                        ParamMode::Plain => {}
                        ParamMode::Mut => f.write_str("mut ")?,
                        ParamMode::Move => f.write_str("move ")?,
                    }
                    write!(f, "{}", param.ty)?;
                }
                write!(f, ") -> {ret}")?;
                if self.optional > 0 {
                    f.write_str(")")?;
                }
            }
        }
        for _ in 0..self.optional {
            f.write_str("?")?;
        }
        Ok(())
    }
}

/// Writes each `CondClause` after a space.
fn fmt_cond_clauses(f: &mut fmt::Formatter<'_>, clauses: &[CondClause]) -> fmt::Result {
    for clause in clauses {
        match clause {
            CondClause::Cond(expr) => write!(f, " {expr}")?,
            CondClause::Let { pattern, value, .. } => write!(f, " (let {pattern} {value})")?,
        }
    }
    Ok(())
}

/// Writes a side of a `|`, in parentheses when it is a result or a function type.
fn write_side(f: &mut fmt::Formatter<'_>, side: &TypeExpr) -> fmt::Result {
    if matches!(
        side.kind,
        TypeKind::Result { .. } | TypeKind::Function { .. }
    ) && side.optional == 0
    {
        write!(f, "({side})")
    } else {
        write!(f, "{side}")
    }
}

/// Writes each item after a space.
fn spaced<T: fmt::Display>(f: &mut fmt::Formatter<'_>, items: &[T]) -> fmt::Result {
    items.iter().try_for_each(|item| write!(f, " {item}"))
}

/// `<a, b>` to write after a name, or nothing for an empty list.
pub(crate) struct Angled<'a, T>(&'a [T]);

impl<T: fmt::Display> fmt::Display for Angled<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some((first, rest)) = self.0.split_first() else {
            return Ok(());
        };
        write!(f, "<{first}")?;
        for item in rest {
            write!(f, ", {item}")?;
        }
        f.write_str(">")
    }
}

pub(crate) fn angled<T>(items: &[T]) -> Angled<'_, T> {
    Angled(items)
}

/// `: A & B` after a name, or nothing for an empty list.
struct Bounds<'a>(&'a [TypeExpr]);

impl fmt::Display for Bounds<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some((first, rest)) = self.0.split_first() else {
            return Ok(());
        };
        write!(f, ": {first}")?;
        rest.iter().try_for_each(|bound| write!(f, " & {bound}"))
    }
}

/// ` (: A B)` after a name, or nothing for an empty list: the interfaces a declaration lists.
struct Listed<'a>(&'a [TypeExpr]);

impl fmt::Display for Listed<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            return Ok(());
        }
        f.write_str(" (:")?;
        spaced(f, self.0)?;
        f.write_str(")")
    }
}

impl fmt::Display for TypeParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.name.name, Bounds(&self.bounds))
    }
}

/// Writes a declaration node as `(@ <attr>... <node>)` when it carries attributes.
fn write_with_attrs(
    f: &mut fmt::Formatter<'_>,
    attrs: &[Attribute],
    write_node: impl FnOnce(&mut fmt::Formatter<'_>) -> fmt::Result,
) -> fmt::Result {
    if attrs.is_empty() {
        return write_node(f);
    }
    f.write_str("(@")?;
    spaced(f, attrs)?;
    f.write_str(" ")?;
    write_node(f)?;
    f.write_str(")")
}

impl fmt::Display for Attribute {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = |f: &mut fmt::Formatter<'_>| {
            for (i, segment) in self.path.iter().enumerate() {
                if i > 0 {
                    f.write_str(".")?;
                }
                f.write_str(segment.name.as_str())?;
            }
            Ok(())
        };
        if self.parens.is_none() {
            return path(f);
        }
        f.write_str("(")?;
        path(f)?;
        spaced(f, &self.args)?;
        f.write_str(")")
    }
}

impl fmt::Display for AttrArg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.label {
            Some(label) => write!(f, "({} {})", label.name, self.value),
            None => self.value.fmt(f),
        }
    }
}

impl fmt::Display for AttrValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AttrValue::Str(s) => write!(f, "{s:?}"),
            AttrValue::Int(n) => write!(f, "{n}"),
            AttrValue::Bool(b) => write!(f, "{b}"),
            AttrValue::Word(w) => f.write_str(w.name.as_str()),
        }
    }
}

impl fmt::Display for AssocChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_with_attrs(f, &self.attrs, |f| {
            write!(f, "(type {} {})", self.name.name, self.ty)
        })
    }
}

impl fmt::Display for AssocType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_with_attrs(f, &self.attrs, |f| {
            write!(f, "(type {}{})", self.name.name, Bounds(&self.bounds))
        })
    }
}

impl fmt::Display for Requirement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_with_attrs(f, &self.attrs, |f| {
            write!(
                f,
                "(fn {}{} (self",
                self.name.name,
                angled(&self.type_params)
            )?;
            for p in &self.params {
                write!(f, " ({} {})", p.name.name, p.ty)?;
            }
            let ret = self
                .ret
                .as_ref()
                .map_or_else(|| "unit".to_string(), ToString::to_string);
            write!(f, ") {ret})")
        })
    }
}

impl fmt::Display for Interface {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_with_attrs(f, &self.attrs, |f| {
            write!(
                f,
                "(interface {}{}{}",
                self.name.name,
                angled(&self.type_params),
                Listed(&self.inherits)
            )?;
            spaced(f, &self.assoc)?;
            spaced(f, &self.methods)?;
            f.write_str(")")
        })
    }
}

impl fmt::Display for Extend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_with_attrs(f, &self.attrs, |f| {
            write!(f, "(extend{} {}", angled(&self.type_params), self.target)?;
            if let Some(interface) = &self.interface {
                write!(f, ": {interface}")?;
            }
            spaced(f, &self.assoc)?;
            spaced(f, &self.methods)?;
            f.write_str(")")
        })
    }
}

impl fmt::Display for Ident {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name.as_str())
    }
}

impl fmt::Display for Program {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, item) in self.items.iter().enumerate() {
            if i > 0 {
                f.write_str("\n")?;
            }
            match item {
                Item::Function(function) => write!(f, "{function}")?,
                Item::Struct(s) => write!(f, "{s}")?,
                Item::Enum(e) => write!(f, "{e}")?,
                Item::Interface(interface) => write!(f, "{interface}")?,
                Item::Extend(extend) => write!(f, "{extend}")?,
                Item::Alias(alias) => write!(f, "{alias}")?,
                Item::Const(c) => write_with_attrs(f, &c.attrs, |f| {
                    write!(f, "(const {}", c.name.name)?;
                    if let Some(ty) = &c.ty {
                        write!(f, " {ty}")?;
                    }
                    write!(f, " {})", c.value)
                })?,
            }
        }
        Ok(())
    }
}

impl fmt::Display for AliasDecl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_with_attrs(f, &self.attrs, |f| {
            write!(
                f,
                "(type {}{} {})",
                self.name.name,
                angled(&self.params),
                self.ty
            )
        })
    }
}

impl fmt::Display for Struct {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            attrs,
            name,
            type_params,
            conforms,
            assoc,
            members,
            ..
        } = self;
        write_with_attrs(f, attrs, |f| {
            write_type_item(f, "struct", name, type_params, conforms, assoc, members)
        })
    }
}

/// The form of a class or a struct: `(word Name<T>: Shape assoc members)`.
fn write_type_item(
    f: &mut fmt::Formatter<'_>,
    word: &str,
    name: &Ident,
    type_params: &[TypeParam],
    conforms: &[TypeExpr],
    assoc: &[AssocChoice],
    members: &[Member],
) -> fmt::Result {
    write!(
        f,
        "({word} {}{}{}",
        name.name,
        angled(type_params),
        Listed(conforms)
    )?;
    spaced(f, assoc)?;
    for member in members {
        match member {
            Member::Field(field) => {
                f.write_str(" ")?;
                write_with_attrs(f, &field.attrs, |f| {
                    let keyword = if field.mutable { "mut " } else { "" };
                    write!(f, "({keyword}{} {})", field.name.name, field.ty)
                })?;
            }
            Member::Method(method) => write!(f, " {method}")?,
        }
    }
    f.write_str(")")
}

impl fmt::Display for Enum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_with_attrs(f, &self.attrs, |f| {
            write!(
                f,
                "(enum {}{}{}",
                self.name.name,
                angled(&self.type_params),
                Listed(&self.conforms)
            )?;
            spaced(f, &self.assoc)?;
            for variant in &self.variants {
                f.write_str(" ")?;
                write_with_attrs(f, &variant.attrs, |f| match &variant.payload {
                    None => write!(f, "{}", variant.name.name),
                    Some(fields) => {
                        write!(f, "({}", variant.name.name)?;
                        for field in fields {
                            match &field.label {
                                Some(label) => write!(f, " ({} {})", label.name, field.ty)?,
                                None => write!(f, " {}", field.ty)?,
                            }
                        }
                        f.write_str(")")
                    }
                })?;
            }
            for method in &self.methods {
                write!(f, " {method}")?;
            }
            f.write_str(")")
        })
    }
}

impl fmt::Display for ClosureParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.mode {
            ParamMode::Plain => {}
            ParamMode::Mut => f.write_str("mut ")?,
            ParamMode::Move => f.write_str("move ")?,
        }
        f.write_str(self.name.name.as_str())?;
        if let Some(ty) = &self.ty {
            write!(f, ": {ty}")?;
        }
        Ok(())
    }
}

impl fmt::Display for Arm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "(arm {}", self.pattern)?;
        if let Some(guard) = &self.guard {
            write!(f, " (if {guard})")?;
        }
        write!(f, " {})", self.body)
    }
}

impl fmt::Display for Literal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Literal::Int {
                magnitude,
                negative,
                ..
            } => {
                let sign = if negative.is_some() { "-" } else { "" };
                match signed_int(*magnitude, *negative) {
                    Some(value) => write!(f, "{sign}{}", value.unsigned_abs()),
                    None => write!(f, "{sign}<overflow>"),
                }
            }
            Literal::Char(c) => write!(f, "{c:?}"),
            Literal::Byte(b) => write!(f, "b'\\x{b:02x}'"),
            Literal::Str(s) => write!(f, "{s:?}"),
            Literal::Bool(b) => write!(f, "{b}"),
        }
    }
}

impl fmt::Display for Bound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Bound::Literal(literal) => literal.fmt(f),
            Bound::Name(name) => f.write_str(name.name.as_str()),
        }
    }
}

impl fmt::Display for Pattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            PatternKind::Wild => f.write_str("_"),
            PatternKind::Name(name) => f.write_str(name.name.as_str()),
            PatternKind::None => f.write_str("None"),
            PatternKind::Variant {
                qualifier,
                name,
                fields,
                parens,
            } => {
                let path = match qualifier {
                    Some(qualifier) => format!("{}.{}", qualifier.name, name.name),
                    None => name.name.to_string(),
                };
                // Without parentheses, a qualified variant has no payload to show.
                if parens.is_none() {
                    return f.write_str(&path);
                }
                write!(f, "({path}")?;
                if fields.is_empty() {
                    f.write_str(" ()")?;
                }
                spaced(f, fields)?;
                f.write_str(")")
            }
            PatternKind::Literal(literal) => literal.fmt(f),
            PatternKind::Range {
                start,
                end,
                inclusive,
            } => {
                let op = if *inclusive { "..=" } else { ".." };
                write!(f, "({op} {start} {end})")
            }
            PatternKind::Or(alternatives) => {
                f.write_str("(|")?;
                spaced(f, alternatives)?;
                f.write_str(")")
            }
        }
    }
}

impl fmt::Display for Arg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(label) = &self.label {
            write!(f, "(: {} ", label.name)?;
        }
        if self.mut_keyword.is_some() {
            write!(f, "(mut {})", self.value)?;
        } else {
            write!(f, "{}", self.value)?;
        }
        if self.label.is_some() {
            f.write_str(")")?;
        }
        Ok(())
    }
}

impl fmt::Display for Function {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_with_attrs(f, &self.attrs, |f| {
            write!(f, "(fn {}{} (", self.name.name, angled(&self.type_params))?;
            let params = self.params.iter().map(|p| match p.mode {
                ParamMode::Move => format!("(move {} {})", p.name.name, p.ty),
                ParamMode::Plain | ParamMode::Mut => format!("({} {})", p.name.name, p.ty),
            });
            let self_part = self.self_param.map(|_| match &self.mut_self {
                Some(m) if m.mode.is_move() => "(move self)".to_string(),
                _ => "self".to_string(),
            });
            let all: Vec<String> = self_part.into_iter().chain(params).collect();
            f.write_str(&all.join(" "))?;
            let ret = self
                .ret
                .as_ref()
                .map_or_else(|| "unit".to_string(), ToString::to_string);
            write!(f, ") {ret} {})", self.body)
        })
    }
}

impl fmt::Display for Block {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("(block")?;
        spaced(f, &self.stmts)?;
        f.write_str(")")
    }
}

impl fmt::Display for Stmt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            StmtKind::Let {
                mutable,
                name,
                ty,
                init,
            } => {
                let keyword = if mutable.is_some() { "let mut" } else { "let" };
                write!(f, "({keyword} {}", name.name)?;
                if let Some(ty) = ty {
                    write!(f, " {ty}")?;
                }
                write!(f, " {init})")
            }
            StmtKind::LetElse {
                mutable,
                pattern,
                value,
                else_block,
            } => {
                let mutable = if mutable.is_some() { "mut " } else { "" };
                write!(f, "(let-else {mutable}{pattern} {value}")?;
                match else_block {
                    Some(block) => write!(f, " {block})"),
                    None => f.write_str(")"),
                }
            }
            StmtKind::While {
                label,
                clauses,
                body,
                ..
            } => match clauses.as_slice() {
                [CondClause::Cond(cond)] => write!(f, "(while{} {cond} {body})", Label(label)),
                [CondClause::Let { pattern, value, .. }] => {
                    write!(f, "(while-let{} {pattern} {value} {body})", Label(label))
                }
                _ => {
                    write!(f, "(while{} (&&", Label(label))?;
                    fmt_cond_clauses(f, clauses)?;
                    write!(f, ") {body})")
                }
            },
            StmtKind::For {
                label,
                name,
                source,
                body,
                ..
            } => {
                write!(f, "(for{} {} ", Label(label), name.name)?;
                match source {
                    ForSource::Array(e) => write!(f, "{e} {body})"),
                    ForSource::Range(range) => write!(f, "{range} {body})"),
                }
            }
            StmtKind::Assign { target, value } => write!(f, "(= {target} {value})"),
            StmtKind::CompoundAssign {
                op, target, value, ..
            } => {
                write!(f, "({op}= {target} {value})")
            }
            StmtKind::Expr(e) => write!(f, "{e}"),
        }
    }
}

/// A range as the tree prints it: `(.. 0 3)`, and `_` for a bound left out.
impl fmt::Display for Range {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let op = if self.inclusive { "..=" } else { ".." };
        write!(f, "({op} ")?;
        match &self.start {
            Some(start) => write!(f, "{start} ")?,
            None => f.write_str("_ ")?,
        }
        match &self.end {
            Some(end) => write!(f, "{end})"),
            None => f.write_str("_)"),
        }
    }
}

/// A loop label as the tree prints it after its loop's keyword or its jump's: ` :name`.
struct Label<'a>(&'a Option<Ident>);

impl fmt::Display for Label<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(label) => write!(f, " :{}", label.name),
            None => Ok(()),
        }
    }
}

/// The access operator as the tree prints it.
pub(crate) fn dot(safe: bool) -> &'static str {
    if safe { "?." } else { "." }
}

impl fmt::Display for Expr {
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per node kind, so the printed form reads in one place"
    )]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            ExprKind::Int {
                magnitude,
                negative,
                ..
            } => match signed_int(*magnitude, *negative) {
                Some(value) => write!(f, "{value}"),
                None if negative.is_some() => f.write_str("-<overflow>"),
                None => f.write_str("<overflow>"),
            },
            ExprKind::Float(x) => write!(f, "{x}"),
            ExprKind::Bool(b) => write!(f, "{b}"),
            ExprKind::Char(c) => write!(f, "{c:?}"),
            ExprKind::Byte(b) => write!(f, "b'\\x{b:02x}'"),
            ExprKind::ByteStr(bs) => write!(f, "b\"{}\"", bs.escape_ascii()),
            ExprKind::Str(s) => write!(f, "{s:?}"),
            ExprKind::Interpolate(parts) => {
                f.write_str("(interp")?;
                spaced(f, parts)?;
                f.write_str(")")
            }
            ExprKind::Name(name) => f.write_str(name.as_str()),
            ExprKind::Call {
                callee,
                types,
                args,
                ..
            } => {
                write!(f, "(call {}{}", callee.name, angled(types))?;
                spaced(f, args)?;
                f.write_str(")")
            }
            ExprKind::Applied { name, types, .. } => write!(f, "{}{}", name.name, angled(types)),
            ExprKind::Todo { args, .. } => {
                f.write_str("(todo")?;
                spaced(f, args)?;
                f.write_str(")")
            }
            ExprKind::SelfValue => f.write_str("self"),
            ExprKind::NoneLit => f.write_str("None"),
            ExprKind::DotVariant { name, args, .. } => match args {
                None => write!(f, ".{}", name.name),
                Some((args, _)) => {
                    write!(f, "(.{}", name.name)?;
                    spaced(f, args)?;
                    f.write_str(")")
                }
            },
            ExprKind::Field { base, name, safe } => {
                write!(f, "({} {base} {})", dot(*safe), name.name)
            }
            ExprKind::MethodCall {
                receiver,
                method,
                types,
                args,
                safe,
                ..
            } => {
                write!(
                    f,
                    "(call ({} {receiver} {}{})",
                    dot(*safe),
                    method.name,
                    angled(types)
                )?;
                spaced(f, args)?;
                f.write_str(")")
            }
            ExprKind::Unary { op, operand } => write!(f, "({op} {operand})"),
            ExprKind::Move { operand, .. } => write!(f, "(move {operand})"),
            ExprKind::Binary { op, lhs, rhs, .. } => write!(f, "({op} {lhs} {rhs})"),
            ExprKind::Coalesce { lhs, rhs, .. } => write!(f, "(?? {lhs} {rhs})"),
            ExprKind::Compare { operands, ops, .. } => {
                // `(< a b <= c)`: the first operator leads, the rest sit between operands.
                write!(f, "({} {} {}", ops[0], operands[0], operands[1])?;
                for (op, operand) in ops[1..].iter().zip(&operands[2..]) {
                    write!(f, " {op} {operand}")?;
                }
                f.write_str(")")
            }
            ExprKind::ArrayLit(elements) => {
                f.write_str("(array")?;
                spaced(f, elements)?;
                f.write_str(")")
            }
            ExprKind::ArrayFill { value, len } => write!(f, "(array-fill {value} {len})"),
            ExprKind::Index { base, index } => write!(f, "(index {base} {index})"),
            ExprKind::Range(range) => range.fmt(f),
            ExprKind::If {
                clauses,
                then_block,
                else_block,
            } => {
                match clauses.as_slice() {
                    [CondClause::Cond(cond)] => write!(f, "(if {cond} {then_block}")?,
                    [CondClause::Let { pattern, value, .. }] => {
                        write!(f, "(if-let {pattern} {value} {then_block}")?;
                    }
                    _ => {
                        f.write_str("(if (&&")?;
                        fmt_cond_clauses(f, clauses)?;
                        write!(f, ") {then_block}")?;
                    }
                }
                if let Some(else_block) = else_block {
                    write!(f, " {else_block}")?;
                }
                f.write_str(")")
            }
            ExprKind::Match {
                scrutinee, arms, ..
            } => {
                write!(f, "(match {scrutinee}")?;
                spaced(f, arms)?;
                f.write_str(")")
            }
            ExprKind::Is {
                scrutinee, pattern, ..
            } => write!(f, "(is {scrutinee} {pattern})"),
            ExprKind::Loop { label, body, .. } => write!(f, "(loop{} {body})", Label(label)),
            ExprKind::Return { value: None, .. } => f.write_str("(return)"),
            ExprKind::Return { value: Some(e), .. } => write!(f, "(return {e})"),
            ExprKind::Fail { operand, .. } => write!(f, "(fail {operand})"),
            ExprKind::Try { operand, .. } => write!(f, "(try {operand})"),
            ExprKind::Break {
                label, value: None, ..
            } => write!(f, "(break{})", Label(label)),
            ExprKind::Break {
                label,
                value: Some(value),
                ..
            } => write!(f, "(break{} {value})", Label(label)),
            ExprKind::Continue { label } => write!(f, "(continue{})", Label(label)),
            ExprKind::Block(block) => write!(f, "{block}"),
            ExprKind::Closure(closure) => {
                f.write_str("(closure (")?;
                for (i, param) in closure.params.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    param.fmt(f)?;
                }
                write!(f, ") {})", closure.body)
            }
        }
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;

    fn sp() -> Span {
        Span::new(0, 0)
    }

    fn ident(name: &str) -> Ident {
        Ident {
            name: Symbol::intern(name),
            span: sp(),
        }
    }

    fn ty(name: &str) -> TypeExpr {
        TypeExpr {
            kind: TypeKind::Name(Symbol::intern(name)),
            optional: 0,
            span: sp(),
            bare: sp(),
        }
    }

    fn expr(kind: ExprKind) -> Expr {
        Expr { kind, span: sp() }
    }

    fn name(n: &str) -> Expr {
        expr(ExprKind::Name(Symbol::intern(n)))
    }

    fn int(n: i64) -> Expr {
        expr(ExprKind::Int {
            magnitude: Some(n.unsigned_abs()),
            literal: sp(),
            negative: (n < 0).then(sp),
        })
    }

    fn stmt(kind: StmtKind) -> Stmt {
        Stmt { kind, span: sp() }
    }

    fn block(stmts: Vec<Stmt>) -> Block {
        Block { stmts, span: sp() }
    }

    fn param(name: &str, ty_name: &str) -> Param {
        Param {
            name: ident(name),
            ty: ty(ty_name),
            mode: ParamMode::Plain,
        }
    }

    fn func(name: &str, params: Vec<Param>, ret: Option<TypeExpr>, body: Block) -> Function {
        Function {
            attrs: Vec::new(),
            name: ident(name),
            type_params: Vec::new(),
            angles: sp(),
            self_param: None,
            mut_self: None,
            params,
            ret,
            body,
            span: sp(),
        }
    }

    #[test]
    fn display_should_print_a_function_with_a_let_and_a_call() {
        let main = func(
            "main",
            vec![],
            None,
            block(vec![
                stmt(StmtKind::Let {
                    mutable: None,
                    name: ident("x"),
                    ty: None,
                    init: int(1),
                }),
                stmt(StmtKind::Expr(expr(ExprKind::Call {
                    callee: ident("print"),
                    types: Vec::new(),
                    angles: sp(),
                    args: vec![Arg {
                        label: None,
                        colon: None,
                        mut_keyword: None,
                        value: name("x"),
                    }],
                }))),
            ]),
        );
        assert_eq!(
            main.to_string(),
            "(fn main () unit (block (let x 1) (call print x)))"
        );
    }

    #[test]
    fn fail_and_try_should_display_as_s_expressions() {
        let fail_expr = expr(ExprKind::Fail {
            keyword: sp(),
            operand: Box::new(name("x")),
        });
        let try_expr = expr(ExprKind::Try {
            operand: Box::new(name("x")),
            question: sp(),
        });
        assert_eq!(fail_expr.to_string(), "(fail x)");
        assert_eq!(try_expr.to_string(), "(try x)");
    }

    #[test]
    fn float_should_display_shortest_f64_text() {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "test helper builds both rounded fields from a literal"
        )]
        let float = |x: f64| {
            expr(ExprKind::Float(Float {
                f64: x,
                f32: x as f32,
            }))
        };
        assert_eq!(float(1.5).to_string(), "1.5");
        assert_eq!(float(1e16).to_string(), "1e16");
        assert_eq!(float(0.1).to_string(), "0.1");
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "builds a single fixture covering every AST node"
    )]
    fn display_should_print_every_node() {
        let cmp = expr(ExprKind::Compare {
            operands: vec![name("a"), name("b"), name("c")],
            ops: vec![CompareOp::Lt, CompareOp::Le],
            op_spans: vec![sp(), sp()],
        });
        let is_prime = func(
            "is_prime",
            vec![param("n", "i64")],
            Some(ty("bool")),
            block(vec![
                stmt(StmtKind::Let {
                    mutable: Some(sp()),
                    name: ident("d"),
                    ty: Some(ty("i64")),
                    init: expr(ExprKind::Unary {
                        op: UnaryOp::Neg,
                        operand: Box::new(int(2)),
                    }),
                }),
                stmt(StmtKind::Assign {
                    target: name("d"),
                    value: expr(ExprKind::Binary {
                        op: BinaryOp::Add,
                        op_span: sp(),
                        lhs: Box::new(name("d")),
                        rhs: Box::new(int(1)),
                    }),
                }),
                stmt(StmtKind::While {
                    label: None,
                    keyword: sp(),
                    clauses: vec![CondClause::Cond(cmp.clone())],
                    body: block(vec![]),
                }),
                stmt(StmtKind::Expr(expr(ExprKind::If {
                    clauses: vec![CondClause::Cond(expr(ExprKind::Unary {
                        op: UnaryOp::Not,
                        operand: Box::new(expr(ExprKind::Bool(true))),
                    }))],
                    then_block: block(vec![stmt(StmtKind::Expr(expr(ExprKind::Return {
                        keyword: Span::new(0, 0),
                        value: None,
                    })))]),
                    else_block: Some(block(vec![stmt(StmtKind::Expr(expr(ExprKind::Return {
                        keyword: Span::new(0, 0),
                        value: Some(Box::new(cmp)),
                    })))])),
                }))),
            ]),
        );
        let second = func("g", vec![], None, block(vec![]));
        let shape = Enum {
            attrs: Vec::new(),
            name: ident("Shape"),
            type_params: Vec::new(),
            conforms: Vec::new(),
            assoc: Vec::new(),
            variants: vec![
                Variant {
                    attrs: Vec::new(),
                    name: ident("Dot"),
                    payload: None,
                },
                Variant {
                    attrs: Vec::new(),
                    name: ident("Rect"),
                    payload: Some(vec![
                        PayloadField {
                            label: Some(ident("w")),
                            ty: ty("i64"),
                        },
                        PayloadField {
                            label: None,
                            ty: ty("i64"),
                        },
                    ]),
                },
            ],
            methods: vec![func("area", vec![], None, block(vec![]))],
            broken_methods: Vec::new(),
        };
        let program = Program {
            items: vec![
                Item::Function(is_prime),
                Item::Enum(shape),
                Item::Function(second),
            ],
            broken: Vec::new(),
            comments: Vec::new(),
            quotes: Vec::new(),
            breaks: Vec::new(),
            newlines: Vec::new(),
            parens: FxHashMap::default(),
        };
        assert_eq!(
            program.to_string(),
            "(fn is_prime ((n i64)) bool (block (let mut d i64 (- 2)) (= d (+ d 1)) \
             (while (< a b <= c) (block)) \
             (if (! true) (block (return)) (block (return (< a b <= c))))))\n\
             (enum Shape Dot (Rect (w i64) i64) (fn area () unit (block)))\n\
             (fn g () unit (block))"
        );
    }

    #[test]
    fn expr_should_fit_within_192_bytes() {
        let size = size_of::<Expr>();
        assert!(size <= 192, "ast::Expr grew to {size} bytes (limit 192)");
    }

    #[test]
    fn function_type_should_walk_member_queries_and_display() {
        // GIVEN a function type with plain, mut, and move parameters referencing `Self.Item`
        let member = |name: &str| TypeExpr {
            kind: TypeKind::Member {
                base: Box::new(TypeExpr {
                    kind: TypeKind::SelfType,
                    optional: 0,
                    span: Span::new(0, 0),
                    bare: Span::new(0, 0),
                }),
                name: ident(name),
            },
            optional: 0,
            span: Span::new(0, 0),
            bare: Span::new(0, 0),
        };
        let named_member = |root: &str, name: &str| TypeExpr {
            kind: TypeKind::Member {
                base: Box::new(ty(root)),
                name: ident(name),
            },
            optional: 0,
            span: Span::new(0, 0),
            bare: Span::new(0, 0),
        };
        let fn_ty = TypeExpr {
            kind: TypeKind::Function {
                params: vec![
                    FnParamType {
                        mode: ParamMode::Plain,
                        ty: ty("i64"),
                    },
                    FnParamType {
                        mode: ParamMode::Mut,
                        ty: member("A"),
                    },
                    FnParamType {
                        mode: ParamMode::Move,
                        ty: ty("bool"),
                    },
                ],
                ret: Box::new(member("B")),
            },
            optional: 1,
            span: Span::new(0, 0),
            bare: Span::new(0, 0),
        };
        let named_fn_ty = TypeExpr {
            kind: TypeKind::Function {
                params: vec![FnParamType {
                    mode: ParamMode::Plain,
                    ty: named_member("S", "A"),
                }],
                ret: Box::new(named_member("R", "B")),
            },
            optional: 0,
            span: Span::new(0, 0),
            bare: Span::new(0, 0),
        };
        // WHEN queried for member roots, membership, local membership, and Display
        let mut roots = Vec::new();
        named_fn_ty.member_roots(&mut roots);
        // THEN parameter and return members are found and formatted
        assert_eq!(roots.len(), 2);
        assert!(fn_ty.names_member());
        assert!(fn_ty.names_local_member(&|_| false));
        assert_eq!(
            fn_ty.to_string(),
            "((i64, mut Self.A, move bool) -> Self.B)?"
        );
    }

    #[test]
    fn result_type_should_walk_members_and_format_parentheses() {
        // GIVEN result types with member roots, local members, optional wraps, and nested sides
        let ident = |name: &str| Ident {
            name: Symbol::intern(name),
            span: Span::new(0, 0),
        };
        let ty = |name: &str| TypeExpr {
            kind: TypeKind::Name(Symbol::intern(name)),
            optional: 0,
            span: Span::new(0, 0),
            bare: Span::new(0, 0),
        };
        let self_member = |name: &str| TypeExpr {
            kind: TypeKind::Member {
                base: Box::new(TypeExpr {
                    kind: TypeKind::SelfType,
                    optional: 0,
                    span: Span::new(0, 0),
                    bare: Span::new(0, 0),
                }),
                name: ident(name),
            },
            optional: 0,
            span: Span::new(0, 0),
            bare: Span::new(0, 0),
        };
        let named_member = |base: &str, name: &str| TypeExpr {
            kind: TypeKind::Member {
                base: Box::new(ty(base)),
                name: ident(name),
            },
            optional: 0,
            span: Span::new(0, 0),
            bare: Span::new(0, 0),
        };
        let result = |ok: TypeExpr, err: TypeExpr, optional: u16| TypeExpr {
            kind: TypeKind::Result {
                ok: Box::new(ok),
                errs: vec![(err, Span::new(0, 0))],
            },
            optional,
            span: Span::new(0, 0),
            bare: Span::new(0, 0),
        };
        let roots_ty = result(named_member("S", "A"), named_member("E", "B"), 0);
        let err_member_ty = result(ty("i64"), self_member("E"), 0);
        let ok_member_ty = result(self_member("A"), ty("string"), 0);
        let opt_ty = result(ty("i64"), ty("string"), 1);
        let fn_ty = TypeExpr {
            kind: TypeKind::Function {
                params: Vec::new(),
                ret: Box::new(ty("i64")),
            },
            optional: 0,
            span: Span::new(0, 0),
            bare: Span::new(0, 0),
        };
        let nested_ty = result(result(ty("i64"), ty("string"), 0), fn_ty, 0);
        // WHEN queried for member roots, membership, local membership, and Display
        let mut roots = Vec::new();
        roots_ty.member_roots(&mut roots);
        // THEN both sides contribute roots, membership flags, and required parentheses
        assert_eq!(roots.len(), 2);
        assert!(ok_member_ty.names_member());
        assert!(err_member_ty.names_member());
        assert!(ok_member_ty.names_local_member(&|_| false));
        assert!(err_member_ty.names_local_member(&|_| false));
        assert!(!opt_ty.names_member());
        assert!(!opt_ty.names_local_member(&|_| false));
        assert_eq!(opt_ty.to_string(), "(i64 | string)?");
        assert_eq!(nested_ty.to_string(), "(i64 | string) | (() -> i64)");
    }
}
