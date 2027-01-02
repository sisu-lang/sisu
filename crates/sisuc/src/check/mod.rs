//! The checker: signatures, scopes, names and types. It lowers the program to `tir` as it
//! checks, and records every error instead of stopping at the first.

mod alias;
mod any;
mod array;
mod assoc;
mod attribute;
mod bound;
mod branch;
mod call;
mod closure;
mod conform;
mod constant;
mod cycle;
mod enums;
mod exhaust;
mod expectation;
mod expr;
mod extend;
mod fail;
mod generic;
mod infer;
#[cfg(test)]
pub(crate) use infer::test_infer_type;
mod interface;
mod iterate;
mod join;
mod member;
mod moves;
mod mut_args;
mod names;
mod number;
mod operator;
mod optional;
mod parts;
mod pattern;
mod place;
mod prelude;
mod range;
mod recursion;
mod reports;
mod stmt;
mod string;
mod structs;
mod unused_names;
mod use_kind;
mod use_report;

use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::{BTreeMap, VecDeque};
use std::iter::Peekable;
use std::ops::Range;
use std::rc::Rc;
use std::slice;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::ast;
use crate::conformance::{self, StuckChoices};
use crate::diagnostic::{
    BuiltIn, Code, Definition, Diagnostic, DiagnosticKind, Earlier, Expected, MainForm,
    MismatchFix, OptionalUnwrap, Severity, TestForm, UnknownForm, suggestion,
};
use crate::front_end::PreludeProgram;
use crate::payload_limit;
use crate::source::{self, Span};
use crate::symbol::Symbol;
use crate::tir::{self, Type, TypeArgs, TypeKind};
use crate::types::{Head, write_type};
use alias::{AliasInfo, Aliases, FieldType, UseCheck};
use assoc::{Choice, Choices, Named};
use attribute::{Deprecation, Facts, Target};
use constant::{ConstInfo, ConstantSite};
#[cfg(any(test, feature = "fuzz"))]
pub(crate) use constant::{bit_not_int, fold_int_binary};
use enums::{EnumInfo, HoldsTable, reserved_name};
use expectation::{Expectation, Origin};
use extend::Extension;
use infer::{WriteBack, Written};
use interface::{
    AppliedBound, Bounds, InterfaceInfo, PendingBound, Required, Scope, Slot, Waiting,
};
use names::{ConstantId, ItemId, NameMaps, Position, Resolved};
use prelude::PRELUDE;
use reports::{Diagnostics, Reported};
pub(crate) use unused_names::is_judged;
use unused_names::{Owner, Pending, Use, Used};

/// An expression whose rule failed; its diagnostic is recorded. `ty` is its type when it is
/// still known: a `let` with a declared type keeps that type. Else the value is untyped: it
/// matches every type and draws no further diagnostic.
///
/// Poison spreads to sibling operands by one rule. Take a homogeneous operator (`+ - * / %
/// && ||`, comparison chains). Once an operand is untyped, the later operands are still
/// checked for their own errors, but not against the operator's type. Call and constructor
/// arguments are each checked against their own parameter, so one bad argument does not
/// excuse another.
///
/// A failed call keeps the result type that its callee fixes: a function, a method, a
/// constructor, a variant, a built-in method or a prelude function. The receiver's type
/// arguments and the written ones are put in the result (`Checker::fixed_result`).
///
/// A callee whose result names a parameter that only the arguments bind gives an untyped value,
/// as `dbg`, `get` and a conversion do. So does a call whose written type arguments fail. So
/// does a call that gives a bound to its own parameter, when that bound fails or no list is
/// written. The corrected call is untyped then (`Checker::failed_counted_call`).
///
/// A construction of a generic class or variant keeps the type that its written list, or its
/// alias, fixes. It is untyped when that list fails, or fails a bound.
///
/// A generic call that cannot meet its context is untyped too, but it keeps the type it found
/// in `found`. A block, a branch and a safe call keep that field for the code that uses the value.
/// A poisoned value is typed only when the source states its type apart from the failed part
/// (the form table of ADR 0049). Each reader reads a typed poisoned value as any value of that
/// type.
struct Poisoned {
    ty: Option<Type>,
    /// Whether the expected type passed down was rejected. It is rejected by a `None` that is not
    /// optional, a number that does not fit, or an array with such an element. A block or `if`
    /// whose value is one is rejected too. The rule that passed it failed, so its expression is
    /// untyped too, where an untyped operand would excuse it. A number that does not fit (E0040,
    /// E0042 or E0104) counts as a mismatch, as a value of another type does.
    mismatch: bool,
    /// What a generic call found for its result, which cannot meet the call's context. Only a
    /// report reads it. Every other check sees an untyped value. It stays apart from `ty`:
    /// `settled_by` and the joins of `coalesce` and `break_value` read it after the call
    /// returned, when no expected type went down to the call. S18 pins it.
    found: Option<Misfit>,
    /// A generic call in the value kept its E0050, which is its only report. The value is
    /// untyped, and an operator with such an operand adds no report for its default type. Three
    /// A failed `break` or `continue` outside a loop makes the value `never`, and that jump has
    /// its own report. In a block, it is the statement that ends the block. In an `if` or a
    /// `match`, it is at least one branch (see `join`). The flow keeps the `never`, as a jump
    /// statement does; a place that reads the value takes it as untyped (`read_jump`).
    jumped: bool,
    /// The span of a failed `if` without an `else` whose branch has a value, as in `if 1 { 2 }`,
    /// and whether it is an `if let`. Such an `if` has no value, so a use of it is E0043 (see
    /// `missing_value`).
    valueless: Option<(Span, bool)>,
    /// The value is an untyped `Some` that failed, so it is optional whatever its payload. A join
    /// with no required type that leaves such a member out is optional too. It is poison of `ty?`,
    /// where `ty` is the type of the members that state one. So a later `??` does not report that
    /// the join is not optional. A block tail, a branch and an untyped join that leaves such a
    /// member out pass the mark on. An array does not, as `[Some(..)]` is not optional.
    /// `SpanMemos::failed_some_spans` is the record that W0015 reads. It cannot reach a member of a
    /// join.
    failed_some: bool,
    /// The proof of the report, or of the promise, that made the value poisoned.
    reported: Reported,
}

/// The result type of a generic call that cannot meet its context (see `report_unbound`). The
/// type names the callee's unbound parameters, so it is never a value's type. The code that uses
/// the value reports the mismatch with it, as it does for a callee that is not generic. `entry`
/// is the place of the call's E0050 in `Checker::misfits`, which that report cancels. It is not the
/// type of a poisoned value: a value with it is untyped, and only the readers of `found` see it.
#[derive(Clone, Copy)]
struct Misfit {
    ty: Type,
    entry: usize,
}

impl Poisoned {
    /// A failed expression whose type is not known, poisoned by the report `reported` proves.
    fn untyped(reported: Reported) -> Self {
        Self::new(None, reported)
    }

    /// A failed expression whose type is still known.
    fn typed(ty: Type, reported: Reported) -> Self {
        Self::new(Some(ty), reported)
    }

    /// A failed expression of type `ty`, when it has one.
    fn new(ty: Option<Type>, reported: Reported) -> Self {
        Self {
            ty,
            mismatch: false,
            found: None,
            jumped: false,
            valueless: None,
            failed_some: false,
            reported,
        }
    }

    /// The proof of the report that made the value poisoned.
    fn reported(&self) -> Reported {
        self.reported
    }
}

/// Whether `checked` is an untyped `Some` that failed (see `Poisoned::failed_some`).
fn is_failed_some<T>(checked: &Result<T, Poisoned>) -> bool {
    matches!(
        checked,
        Err(Poisoned {
            ty: None,
            failed_some: true,
            ..
        })
    )
}

/// Whether a failed `break` or `continue` makes `checked` `never` (see `Poisoned::jumped`).
fn is_jumped<T>(checked: &Result<T, Poisoned>) -> bool {
    matches!(checked, Err(Poisoned { jumped: true, .. }))
}

type Checked = Result<tir::Expr, Poisoned>;
type CheckedBlock = Result<tir::Block, Poisoned>;

/// What holds methods: a class or an enum, or, for the prelude's `extend` blocks, every array
/// type together, or a numeric type.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Holder {
    Struct(tir::StructId),
    Enum(tir::EnumId),
    Interface(tir::InterfaceId),
    Array,
    String,
    Number(crate::number::NumberType),
}

/// The parts of a class or a struct declaration that pass 2 reads.
#[derive(Clone, Copy)]
struct HolderDecl<'a> {
    name: &'a ast::Ident,
    type_params: &'a [ast::TypeParam],
    assoc: &'a [ast::AssocChoice],
    members: &'a [ast::Member],
    broken_methods: &'a [ast::Ident],
}

impl<'a> HolderDecl<'a> {
    fn of_struct(s: &'a ast::Struct) -> Self {
        Self {
            name: &s.name,
            type_params: &s.type_params,
            assoc: &s.assoc,
            members: &s.members,
            broken_methods: &s.broken_methods,
        }
    }
}

/// The type parameters of a declaration with the bounds of each.
type ParamBounds = (Vec<Symbol>, Vec<Bounds>);

/// A type of `None` is `Error`: its error is reported where the signature names it.
struct Signature {
    /// `f`, or `P.m` for a method.
    name: String,
    /// The type parameters in scope: a method's owner's, then its own.
    type_params: Vec<Symbol>,
    /// How many of `type_params` are the function's own, the last ones.
    own: usize,
    /// The bounds of each of the function's own type parameters.
    bounds: Vec<Bounds>,
    /// Without a method's `self`.
    params: Vec<Option<Type>>,
    /// How each of `params` receives its value.
    modes: Vec<ast::ParamMode>,
    /// How a method of a struct or an enum receives `self`. A class method's `mut self` or
    /// `move self` is E0018, and leaves this `Plain`.
    self_mode: ast::ParamMode,
    /// The `self` of a method, where a fix writes `mut` before it.
    self_span: Option<Span>,
    /// The name of each of `params`.
    param_names: Vec<ast::Ident>,
    ret: Option<Type>,
    /// The interface of each `any` type that the parameter and return types write, with the
    /// span as written: the function records them as uses.
    anys: Vec<(tir::InterfaceId, Span)>,
    /// Each parameter's type as written, when the function is not generic and the type names an
    /// alias: a mismatch shows it so.
    param_shown: Vec<Option<Rc<str>>>,
    /// The return type as written, under the same rule.
    ret_shown: Option<Rc<str>>,
    /// Where each of `params` writes its type: a mismatch with one points there.
    param_spans: Vec<Span>,
    /// Where the return type is written; none when the function writes none.
    ret_span: Option<Span>,
    /// The name's span.
    span: Span,
    /// `fn` through the end of the signature, before the body.
    header: Span,
    /// The interface, with its arguments, of the `extend` block that declares a method.
    conformance: Option<(tir::InterfaceId, TypeArgs)>,
    /// The place among `Checker.extensions` of the `extend` block that declares a method, if the
    /// checker takes the block: its target and bounds are the owner's.
    extension: Option<usize>,
    /// What the checker extracted from the function's or method's attributes.
    facts: Facts,
}

/// What a function, class, constant or method name stands for: the first intact item of that
/// name, or a poisoned one: an item that holds a syntax error, or that the checker rejected. A
/// poisoned name wins over an intact one, and every use of it is poisoned without a diagnostic:
/// its item's error is reported already, and the token proves it.
#[derive(Clone, Copy)]
enum Declared<T> {
    Known(T),
    Poisoned(Reported),
}

/// The name of the top-level item `item`; an `extend` block has none of its own.
fn item_name(item: &ast::Item) -> Option<&ast::Ident> {
    match item {
        ast::Item::Struct(s) => Some(&s.name),
        ast::Item::Function(f) => Some(&f.name),
        ast::Item::Enum(e) => Some(&e.name),
        ast::Item::Const(c) => Some(&c.name),
        ast::Item::Interface(interface) => Some(&interface.name),
        ast::Item::Alias(alias) => Some(&alias.name),
        ast::Item::Extend(_) => None,
    }
}

/// The kind of definition that a broken item of `kind` is. An `extend` block defines no name.
fn broken_definition(kind: ast::BrokenKind) -> Option<Definition> {
    match kind {
        ast::BrokenKind::Function => Some(Definition::Function),
        ast::BrokenKind::Struct => Some(Definition::Struct),
        ast::BrokenKind::Interface => Some(Definition::Interface),
        ast::BrokenKind::Enum => Some(Definition::Enum),
        ast::BrokenKind::Constant => Some(Definition::Constant),
        ast::BrokenKind::Alias => Some(Definition::Alias),
        ast::BrokenKind::Extend => None,
    }
}

struct ClassInfo {
    name: ast::Ident,
    type_params: Vec<Symbol>,
    /// Whether a type parameter is written with a bound.
    bounded: bool,
    /// The bounds of each of `type_params`; empty when `bounded` is false.
    bounds: Vec<Bounds>,
    /// The first field of each name, in declaration order.
    fields: Vec<FieldInfo>,
    /// Each field's index in `fields`, by name.
    index: FxHashMap<Symbol, usize>,
    /// The first method of each name, and every broken one.
    methods: FxHashMap<Symbol, Declared<tir::FuncId>>,
    /// Whether a field is named `to_string`.
    names_to_string: bool,
    /// The associated types the declaration's body chooses.
    assoc: Rc<Choices>,
    /// For a struct: where a type first names it, outside its own declaration
    /// (`Checker::note_struct_named`).
    named: Option<Span>,
    /// Whether a struct declares `NoCopy`.
    no_copy: bool,
    /// Its `@deprecated` attribute, if valid.
    pub(super) deprecated: Option<Deprecation>,
}

impl ClassInfo {
    /// A class with no field, bound, method or choice of associated type yet.
    fn new(name: ast::Ident, type_params: Vec<Symbol>, bounded: bool) -> Self {
        Self {
            name,
            type_params,
            bounded,
            bounds: Vec::new(),
            fields: Vec::new(),
            index: FxHashMap::default(),
            methods: FxHashMap::default(),
            names_to_string: false,
            assoc: Rc::default(),
            named: None,
            no_copy: false,
            deprecated: None,
        }
    }

    /// Adds a field after the ones it has. The caller checks that no field has its name.
    fn add_field(&mut self, field: FieldInfo) {
        self.index.insert(field.name.name, self.fields.len());
        self.fields.push(field);
    }

    /// The index in `fields` of the field called `name`, if the class has one.
    fn field(&self, name: Symbol) -> Option<usize> {
        #[cfg(test)]
        FIELD_LOOKUPS.set(FIELD_LOOKUPS.get() + 1);
        self.index.get(&name).copied()
    }
}

struct FieldInfo {
    name: ast::Ident,
    /// Where the field's type is written.
    ty_span: Span,
    /// The class and enum types written in the field's type, each with its span.
    inner: Vec<(Type, Span)>,
    /// `None` is `Error`.
    ty: Option<Type>,
    /// The type as written, when the struct is not generic and the type names an alias.
    shown: Option<Rc<str>>,
}

#[derive(Clone, Copy, PartialEq)]
enum BindingKind {
    Let,
    Var,
    Param,
    MoveParam,
    /// Bound by an `if let` or a `while let`: the keyword.
    Unwrapped(&'static str),
    /// Captured by value from an enclosing scope inside a closure.
    Capture {
        closure_at: Span,
    },
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is a separate fact, set by a different statement or expression"
)]
struct Binding {
    local: tir::LocalId,
    /// `None` is `Error`.
    ty: Option<Type>,
    kind: BindingKind,
    span: Span,
    /// The `mut` of a `let mut`; `Some` only when `kind` is `Var`, which a repeated parameter
    /// is without one.
    keyword: Option<Span>,
    reassigned: bool,
    /// Whether the binding visible where it was declared, in any scope, is a `let mut`.
    shadows_mut: bool,
    /// `BodyState::writes` at the last write rooted at the binding; 0 for none.
    written: u32,
    /// Whether W0011 names the binding, which then gets no W0002: its fix would keep the loop.
    loop_named: bool,
    /// Whether an expression reads the binding's value.
    read: bool,
    /// Whether the binding is a `mut` parameter, whose store-back reads it.
    mut_param: bool,
    /// The `mut self` methods whose calls write the binding, which these writes do not count as
    /// reassigned: the W0002 fix of one makes its calls read the binding.
    mut_self_writers: Vec<tir::FuncId>,
    /// A pattern made this local to hide a poisoned name: it is no value.
    hides_name: bool,
    /// Where each later alternative of an or-pattern binds the name again.
    also: Vec<Span>,
    /// The type of the annotation as written, when it names an alias.
    shown: Option<Rc<str>>,
    /// For a `let mut` that copies a place: what W0016 needs of its uses.
    copy: Option<unused_names::Copied>,
}

/// Which part of a loop the code being checked is in.
enum LoopContext {
    /// The body, where `break` and `continue` act on the loop.
    Body(LoopFrame),
    /// A `while` condition or a `for` source, which is not part of the body.
    Header {
        keyword: Span,
        label: Option<ast::Ident>,
    },
    /// A closure body boundary: `break` and `continue` cannot cross it.
    Closure { has_loop: bool },
}

/// The kind of a loop: only a `loop` gives a value through `break`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LoopKind {
    Loop,
    While,
    WhileLet,
    For,
}

impl LoopKind {
    /// The keyword that starts the loop, as a diagnostic names it.
    fn keyword(self) -> &'static str {
        match self {
            LoopKind::Loop => "loop",
            LoopKind::While => "while",
            LoopKind::WhileLet => "while let",
            LoopKind::For => "for",
        }
    }
}

/// Where a stashed expression with nested `break`s lives while it waits to move back into its
/// tree.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum BreakStashKind {
    Slot { owner: usize, slot: usize },
    Held { id: u32 },
}

/// One open stashed expression (`break` value or held argument), linked to the enclosing open
/// stash around it.
#[derive(Clone, Copy)]
struct BreakNode {
    kind: BreakStashKind,
    depth: usize,
    parent: Option<usize>,
}

/// One entry in `SpanMemos::ahead`: key `(span, is_block)`, kept work, `invalid_jump`, and
/// broken `loop` targets.
type AheadEntry = ((Span, bool), Option<generic::Ahead>, bool, Vec<usize>);

/// The open stashed expressions being checked, and every `BreakNode` created in this body.
#[derive(Default)]
struct BreakStashes {
    active: Vec<usize>,
    nodes: Vec<BreakNode>,
    /// Start offsets in `ahead_breaks` for active `check_ahead` frames.
    ahead_marks: Vec<usize>,
    /// Loop targets broken inside active `check_ahead` frames, split off per `Ahead` entry.
    ahead_breaks: Vec<usize>,
}

impl BreakStashes {
    /// Records `target` in the innermost active `check_ahead` frame if not already last there.
    fn record_ahead_break(&mut self, target: usize) {
        if let Some(&mark) = self.ahead_marks.last()
            && self.ahead_breaks[mark..].last() != Some(&target)
        {
            self.ahead_breaks.push(target);
        }
    }
}

/// One `break` slot in a `LoopFrame` before its value moves back into the loop body.
enum BreakSlot {
    Empty,
    Value(Span, Checked),
    Inline,
}

/// A loop whose body is being checked, and what the `break`s that target it have given.
struct LoopFrame {
    kind: LoopKind,
    keyword: Span,
    label: Option<ast::Ident>,
    /// Whether a jump has named `label`.
    label_used: bool,
    /// Whether a `break` has targeted it.
    broken: bool,
    /// The type the position around a `loop` expects; `Poisoned` when that position failed.
    expected: Expectation,
    /// The value of each `break` with a value, in the order that the `break`s were reached, with
    /// the `break`'s span: the members of the loop's join. A slot is kept before its value is
    /// checked, so a `break` inside that value comes after it. A `never` value stays inline in
    /// its `break`: its slot becomes `Inline`.
    values: Vec<BreakSlot>,
    /// Whether a `break` inside a nested loop has targeted it, so its values lie in one.
    crossed: bool,
    /// The first bare `break`.
    bare: Option<Span>,
    /// The token of the error that failed the loop: a failed jump, loop label or `break` value
    /// in it. It then has no type.
    failed: Option<Reported>,
    /// Node IDs in `BodyState::break_stashes.nodes` whose stashed value holds a `break` for this
    /// loop.
    stashed: Vec<usize>,
    /// Touched roots carried from this loop's `break` values to its join (rule J).
    touched: Vec<u32>,
}

impl LoopFrame {
    fn new(
        kind: LoopKind,
        keyword: Span,
        label: Option<ast::Ident>,
        expected: Expectation,
    ) -> Self {
        Self {
            kind,
            keyword,
            label,
            label_used: false,
            broken: false,
            expected,
            values: Vec::new(),
            crossed: false,
            bare: None,
            failed: None,
            stashed: Vec::new(),
            touched: Vec::new(),
        }
    }
}

/// A held report of `Checker::interface_as_type`.
struct DeferredAsType {
    interface: tir::InterfaceId,
    name: String,
    /// The type as written.
    written: String,
    at: Span,
    /// The number of `?` after the name.
    layers: usize,
    /// Whether the name is in an alias body.
    alias: bool,
    /// Whether the name is `Error`, written as the error type of a result.
    error_type: bool,
}

/// The program's text and the positions the lexer and parser found in it; never changes.
#[derive(Clone, Copy)]
pub(in crate::check) struct Source<'src> {
    /// The text the user's spans index.
    user: source::Source<'src>,
    /// The text the prelude's spans index.
    prelude: source::Source<'src>,
    /// Where each comment starts. This list, `quotes`, `breaks` and `newlines` hold the user's
    /// file only, so for a span of the prelude they find no comment, no literal and one line.
    /// Only diagnostics read them.
    comments: &'src [usize],
    /// Where each string literal starts, in order.
    quotes: &'src [usize],
    /// Where each line break is, in order.
    breaks: &'src [usize],
    /// Where each line break that ends a statement is, in order.
    newlines: &'src [usize],
    /// Where the expression in parentheses starts, by where its `(` starts.
    parens: &'src FxHashMap<usize, usize>,
}

impl<'src> Source<'src> {
    /// The span of `len` bytes at the head of the expression `span`, past the parentheses that
    /// its span holds (see the parser): the `[` of an array literal, the `if` of an `if`.
    fn head(&self, span: Span, len: usize) -> Span {
        let start = span.start();
        let start = self.parens.get(&start).copied().unwrap_or(start);
        Span::new(start, start + len)
    }

    /// The span of the first token matching `needle` inside `gap`.
    /// Skips whitespace and `//` line comments so comments cannot match a keyword or operator.
    fn token_in_gap(&self, gap: Span, needle: &str) -> Span {
        let text = self.text(gap);
        let bytes = text.as_bytes();
        let is_word = needle
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_');
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i].is_ascii_whitespace() {
                i += 1;
                continue;
            }
            if text[i..].starts_with("//") {
                i += text[i..].find('\n').map_or(text.len() - i, |n| n + 1);
                continue;
            }
            if text[i..].starts_with(needle) {
                let end = i + needle.len();
                let boundary = !is_word
                    || bytes
                        .get(end)
                        .is_none_or(|b| !b.is_ascii_alphanumeric() && *b != b'_');
                if boundary {
                    return Span::new(gap.start() + i, gap.start() + end);
                }
            }
            let step = text[i..].chars().next().map_or(1, char::len_utf8);
            i += step;
        }
        gap
    }

    /// The text that `span` covers.
    fn text(&self, span: Span) -> &'src str {
        self.holding(span.start()).text(span)
    }

    /// The type that `span` covers, on one line: see `source::Source::type_text`.
    fn type_text(&self, span: Span) -> Cow<'src, str> {
        self.holding(span.start()).type_text(span)
    }

    /// The text that `span` covers, on one line and with no comment: see
    /// `source::Source::line_text`.
    fn line_text(&self, span: Span) -> String {
        self.holding(span.start())
            .line_text(span, self.comments, self.newlines)
            .into_owned()
    }

    /// `span` as one line, to quote in a message or a help. It is `None` when a line break stays,
    /// as in a block with statements: see `line_text`.
    fn quote(&self, span: Span) -> Option<String> {
        let text = self.line_text(span);
        (!text.contains('\n')).then_some(text)
    }

    /// The parts of `span` that a removal deletes so that each comment in it stays: see
    /// `source::Source::removal_parts`.
    fn removal_parts(&self, span: Span) -> Vec<Span> {
        self.holding(span.start())
            .removal_parts(self.comments, span)
    }

    /// The text between the offsets of `range`, which lie in one text.
    fn slice(&self, range: Range<usize>) -> &'src str {
        self.holding(range.start).slice(range)
    }

    /// Whether `span` holds no line break, which a string literal cannot hold. A comment inside
    /// it would end at one, so it holds no comment either, and fits inside `{}`.
    fn one_line(&self, span: Span) -> bool {
        let next = self.breaks.partition_point(|&b| b < span.start());
        self.breaks.get(next).is_none_or(|&b| b >= span.end())
    }

    /// The text from offset `from` to the end of the text that holds it.
    fn rest(&self, from: usize) -> &'src str {
        self.holding(from).rest(from)
    }

    /// The text that holds offset `at`: the prelude's from `PRELUDE_BASE` on, else the user's.
    /// A span of the prelude must never index the user's text, or the other way round.
    fn holding(&self, at: usize) -> source::Source<'src> {
        if Span::new(at, at).in_prelude() {
            self.prelude
        } else {
            self.user
        }
    }
}

#[cfg(test)]
thread_local! {
    /// How many comment starts `comment_in` has read on this thread, in its search and in the
    /// check after it.
    pub(super) static COMMENT_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many tokens the walk of a skipped `break` value has read on this thread.
    pub(super) static SKIP_TOKEN_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many expressions `Checker::expr` has checked on this thread.
    pub(super) static EXPR_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many expressions `without_value` has visited on this thread.
    pub(super) static VALUE_WALK_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many expressions `array_branches` has visited on this thread.
    pub(super) static BRANCH_FREE_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many unary `-` and operator expressions `int_literal` has walked on this thread, those
    /// it answers from `body.memos.int_literals` not counted.
    pub(super) static INT_LITERAL_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many nested loops the walk that puts back a loop's `break` values has entered.
    pub(crate) static WRAP_LOOPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many `break` values their loop's join has converted, in loops that no nested `break`
    /// crosses, on this thread.
    pub(crate) static WIDENED_BREAKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many calls written `.push` have read a place of a type that is no array, on this
    /// thread.
    pub(crate) static OWN_PUSH_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many steps of a struct path `try_unread`, `is_path`, `read_pushed`, `struct_walk` and
    /// `first_safe` have walked on this thread.
    pub(super) static PATH_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many `known_int` evaluations missed the per-table cache on this thread.
    pub(super) static SHIFT_FOLD_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times `pushed_value` has been called on this thread.
    pub(crate) static PUSHED_VALUES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many type parameter names have been indexed or looked up on this thread.
    pub(super) static PARAM_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many users of an alias `unknown_alias` has visited on this thread.
    pub(super) static ALIAS_USER_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times `binding` has walked the open scopes for a name on this thread.
    pub(super) static BINDING_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many inherited interfaces the check for a requirement that an interface declares
    /// again has visited on this thread.
    pub(super) static INHERIT_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many candidate results a call that picks among conformance blocks has read.
    pub(super) static PICK_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many interfaces the closures of a type's conformances have put in a visited set, read
    /// as an inherited one, or traced back to the interface that inherits them.
    pub(super) static CLOSURE_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many calls the lookups of a class's field by name have made. The tick counts calls of
    /// the one lookup helper, `ClassInfo::field`, and not the steps inside it.
    pub(super) static FIELD_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many methods of the prelude's blocks of built-in types a report of an unknown method
    /// has read on this thread.
    pub(super) static PRELUDE_NAME_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many interface candidates `lookup_interface_extension` has probed on this thread.
    pub(super) static EXTENSION_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times `conforms` has looked for the conformance of a class or an enum, not
    /// counting an answer it kept.
    pub(super) static CONFORMS_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The most steps `conforms` may count on this thread: the step that passes it panics, so a
    /// test of a query that would take too many steps fails at once.
    pub(super) static CONFORMS_BUDGET: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
    /// The depth at which `conforms` stops on this thread. A test lowers it: a query that goes
    /// `CONFORMS_DEPTH_LIMIT` deep takes about a second in a debug build.
    pub(super) static CONFORMS_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(interface::CONFORMS_DEPTH_LIMIT) };
    /// How many times `failing_leaf` has read a class or an enum for the part that fails, not
    /// counting an answer it kept.
    pub(super) static LEAF_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many steps `blocked_part` has taken, one for each written conformance it goes into.
    pub(super) static BLOCKED_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many conformances and choices the checks of the choices have read, or looked up by
    /// the name of an associated type, on this thread.
    pub(super) static CHOICE_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times a bound that writes an associated type of a parameter has been tried.
    pub(super) static BOUND_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many declarations of associated types `names_of` has built for an interface, with the
    /// ones it inherits, on this thread.
    pub(super) static DECLARED_BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many declarations of an interface `probe_associated` has read, on this thread.
    pub(super) static PROBE_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many types `nesting` has visited on this thread, including those it took from its memo.
    pub(super) static NESTING_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many scopes (type parameters with their bounds) have been kept on this thread.
    pub(super) static SCOPES_KEPT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many closure entries have been indexed, and how many entries of an interface have been
    /// read for the name of an associated type, on this thread.
    pub(super) static LOOKUP_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The points of the checker that this thread has reached since `Walk::program` cleared them.
    pub(crate) static POINTS: std::cell::RefCell<FxHashSet<&'static str>> = std::cell::RefCell::default();
}

/// Records that the checker reached `point` on this thread.
#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn reached(point: &'static str) {
    POINTS.with_borrow_mut(|points| {
        points.insert(point);
    });
}

#[expect(
    clippy::zero_sized_map_values,
    reason = "the map holds the proof of a report for each key, and a set cannot hold it"
)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent checker-wide flags"
)]
struct Checker<'src> {
    /// The program's text and the positions found in it.
    source: Source<'src>,
    /// The top-level names, and the items that they stand for.
    names: NameMaps,
    /// The names of the prelude's free functions, which no item of the user's may take
    /// (`collect_names`).
    prelude_functions: FxHashSet<Symbol>,
    /// Indexed by `FuncId`, so a duplicate function has a signature of its own.
    signatures: Vec<Signature>,
    /// Indexed by `StructId`, so a duplicate struct has fields and methods of its own.
    structs: Vec<ClassInfo>,
    /// Indexed by `EnumId`, so a duplicate enum has variants of its own.
    enums: Vec<EnumInfo>,
    /// Indexed by `InterfaceId`, so a duplicate interface has requirements of its own.
    interfaces: Vec<InterfaceInfo>,
    /// Default requirement bodies declared in `lang.sisu`: `(interface, req_idx, name, func)`.
    default_requirements: Vec<(tir::InterfaceId, usize, Symbol, tir::FuncId)>,
    /// For each method that meets a requirement, its interfaces: a call of it uses them.
    meets: FxHashMap<tir::FuncId, Vec<tir::InterfaceId>>,
    /// The methods that a conformance names for a requirement, also those that do not meet it. A
    /// `mut` parameter of one is the requirement's, or E0152 reports it: W0002 leaves it alone.
    named_for_requirement: FxHashSet<tir::FuncId>,
    /// The methods named for a requirement whose `self` is plain. They keep their plain `self`, so
    /// a change through it gets the help to copy `self`, not the fix "take `mut self`".
    plain_self_requirement: FxHashSet<tir::FuncId>,
    /// The name of each method that takes `mut self`. A method call of one of these names checks
    /// its receiver as a place, and decides when the method resolves.
    mut_self_names: FxHashSet<Symbol>,
    /// For each method name, the interfaces that declare a requirement of it.
    declaring: FxHashMap<Symbol, Vec<tir::InterfaceId>>,
    /// Method names that two or more interfaces or conformances can answer.
    ambiguous_methods: FxHashSet<Symbol>,
    /// For each name of an associated type, the interfaces that declare one of it, with its place
    /// among theirs.
    declaring_assoc: FxHashMap<Symbol, Vec<(tir::InterfaceId, usize)>>,
    /// The place of the associated type of a name among those of an interface, if it declares one.
    assoc_at: FxHashMap<(tir::InterfaceId, Symbol), usize>,
    /// The bound checks of types resolved before every conformance is known; `None` once they
    /// run, and later types are checked as they are resolved.
    pending_bounds: Option<Vec<PendingBound>>,
    /// The type parameters in scope where a pending check was queued.
    scopes: Vec<Scope>,
    /// The pending checks while `run_pending_bounds` runs them.
    waiting: Option<Waiting>,
    /// Where each bound is written whose closure went past the limit and was reported.
    wide_reported: FxHashSet<Span>,
    /// The interfaces written where a type belongs before every interface has its requirements:
    /// the report waits to say whether the interface can be `any`.
    deferred_as_type: Vec<DeferredAsType>,
    /// Why each interface cannot be `any`, `None` when it can (`why_not_any`).
    any_roots: FxHashMap<tir::InterfaceId, Option<any::AnyReason>>,
    /// The same for each interface with its arguments in the walk of one root (`entry_reason`).
    any_entries: FxHashMap<(tir::InterfaceId, TypeArgs), Option<any::AnyReason>>,
    /// The interfaces that each `any` type conforms to (`any_interfaces`).
    any_closures: FxHashMap<Type, any::AnyClosure>,
    /// A buffer for the walk of an interface closure, kept from one closure to the next.
    closure_seen: FxHashSet<(tir::InterfaceId, TypeArgs)>,
    /// Each `extend` block whose target is a class or an enum, in source order.
    extensions: Vec<Extension>,
    /// For each class or enum and method name, the blocks that hold a method of that name, and
    /// the method, so that a method call reads only the blocks that hold its name.
    extension_methods: FxHashMap<(Holder, Symbol), Vec<(usize, tir::FuncId)>>,
    /// The methods that the prelude's blocks give an array or an `i64`, each with its holder and
    /// block. A report of an unknown method reads these, not the methods of every block.
    builtin_methods: Vec<(Holder, Symbol, usize)>,
    /// Interface-extension index, head-disjoint map, and concrete receiver caches.
    extension_index: extend::ExtensionIndex,
    /// The names of the types that a broken `extend` block, or a block of a conformance that
    /// failed, may have given methods to. Each name holds the proof of its report. A method no one
    /// finds on them is poisoned.
    broken_extensions: FxHashMap<Symbol, Reported>,
    /// The methods that a block of an intact target lost to a syntax error.
    broken_extension_methods: FxHashMap<(Holder, Symbol), Reported>,
    /// The names of the methods of each `extend` block whose target the checker rejected. Such a
    /// block may have given any type a method of its name, so a call of that name on any type is
    /// poisoned, with no report. The set holds names, not types. The target can be a type
    /// parameter, which stands for every type. It can also be a type that `Holder` does not
    /// name, such as `f64`, `string` or `bool`. The block's own error is in the program. So the
    /// set can hide a report on another type that has a member of the same name: a missing
    /// method (E0063), a field that is not a method (E0058), or a variant that is not a method
    /// (E0120). That costs nothing. Each name holds the proof of the block's report.
    rejected_methods: FxHashMap<Symbol, Reported>,
    /// The methods of the conformance blocks that cover the receiver of the call being found, with
    /// the block's interface and its arguments for the receiver: a buffer that `find_method` fills
    /// and clears per call.
    candidates: Vec<(tir::FuncId, tir::InterfaceId, TypeArgs)>,
    /// Every conformance of a class or an enum to an interface.
    conformances: tir::Conformances,
    /// The type parameters of each conformance that has bounded ones, with their bounds, by
    /// interface and place among the interface's: the class's or the block's.
    conformance_bounds: FxHashMap<(tir::InterfaceId, usize), ParamBounds>,
    /// Where each choice that writes an associated type or a type parameter is written, by
    /// conformance (interface and place among the interface's) and place of the associated type
    /// among the interface's.
    choice_ats: FxHashMap<tir::ChoicePlace, Span>,
    /// The choices that `normalize` found to need their own associated type, or too many steps,
    /// each with the first type found for it and why; reported once all bodies are checked (see
    /// `report_loops`).
    loops: std::cell::RefCell<StuckChoices>,
    /// The associated types that a bound of each interface gives its type, with the ones that the
    /// interfaces it inherits declare, indexed by name: built when first asked for, once every
    /// interface has its inheritance (`interfaces_resolved`), and kept for the program.
    declared: std::cell::RefCell<FxHashMap<tir::InterfaceId, Rc<interface::Names>>>,
    /// Whether pass 1b is done: every interface has its inheritance, so what an interface
    /// declares will not change.
    interfaces_resolved: bool,
    /// Scratch state for Pass 1b (`interface_signatures`), dropped once every interface resolves.
    pass1b: Option<interface::InterfacePass>,
    /// The types that `probe_associated` has probed for a bound, by interface and arguments: a
    /// type is probed once for a bound, however many calls ask.
    probed_types: FxHashSet<(Type, tir::InterfaceId, TypeArgs)>,
    /// The associated types that `probe_associated` has normalized: two bounds that inherit one
    /// interface give it once.
    probed_assoc: FxHashSet<Type>,
    /// How many associated types the probe of the bound being checked may still normalize.
    probe_budget: usize,
    /// The answers of `conforms` for a type with no type parameter, which no body changes.
    conformed: FxHashMap<(Type, tir::InterfaceId, TypeArgs), bool>,
    /// The part that makes a class or an enum with no type parameter fail an interface (`None`
    /// when it holds), as `failing_leaf` found it.
    leaves: LeafAnswers,
    /// The classes and enums whose queries went past `CONFORMS_DEPTH_LIMIT` and were reported.
    too_deep: FxHashSet<Holder>,
    /// The language interfaces, found by name once the prelude's names are collected.
    lang: tir::LangInterfaces,
    /// The state of the root query of `conforms` that is open, if one is.
    open: conformance::Open,
    /// By enum, then struct, whether the declaration has the never-built error.
    unbuilt: Vec<bool>,
    /// By `EnumId`, and then by `StructId` after the enums, whether the enum or struct grows
    /// (`enum Nest<T> { End\n Next(Nest<[T]>) }`, E0140) or cannot be built (the never-built
    /// error). The generated rule answers `true` for it with no part query, so its own error is
    /// its only diagnostic.
    marked: Vec<bool>,
    /// Whether the type of a field of a class or a payload of an enum holds an associated type:
    /// the choices of the associated types matter to the cycles only then. Set before the marks.
    holds_assoc: bool,
    /// The place among `extensions` of the first block that covers the receiver of the call being
    /// found and whose bounds fail, when `conforming_methods` finds no method for it, with that
    /// block's method of the called name.
    failed_block: Option<(usize, tir::FuncId)>,
    /// The enums as `tir` holds them, with their boxes and countedness; bodies are checked
    /// after they are lowered.
    lowered_enums: Vec<tir::Enum>,
    /// The structs, lowered with the enums.
    lowered_structs: Vec<tir::Struct>,
    /// While a field's or payload's type resolves, the class and enum types in it and where each
    /// is written; `None` otherwise.
    written: Option<Vec<(Type, Span)>>,
    /// Indexed by `ConstantId`, which is the source order among the constants.
    const_infos: Vec<ConstInfo>,
    /// The type aliases, which share the namespace of the items above.
    aliases: Aliases,
    /// What a value of each enum and struct may hold, for W0011.
    holds_table: HoldsTable,
    /// Whether any type parameter in the program writes a `NoCopy` bound.
    has_no_copy_bounds: bool,
    diagnostics: Diagnostics,
    /// The spans of the parser's errors, sorted by start.
    parse_errors: Vec<Span>,
    /// The body being checked.
    body: Body,
    /// The inference variables of the top-level function being checked (see `with_table`).
    table: infer::Table,
    /// Per-table checker state swapped in `with_table` and snapshotted in `sibling_waits`.
    table_state: TableState,
    /// While `signature` resolves the parameter and return types: the interface of each `any`
    /// type they write, with the span as written. `record` keeps a use here when the body has
    /// no owner, because a signature is resolved outside a body. No other body is resolved while
    /// it is `Some`: `resolve_aliases` resolves each alias body before `collect_signatures`.
    signature_anys: Option<Vec<(tir::InterfaceId, Span)>>,
    /// While `extend_target` resolves the target of an `extend` block: where the target starts.
    /// The type that it names is the block's own, so it is no name of that type for W0012.
    extend_head: Option<usize>,
    /// Each use of an item that a function, method or constant has, in check order.
    uses: Vec<Use>,
    /// Each binding of a function or a method that nothing reads, in check order.
    pending: Vec<Pending>,
    /// Deferred W0002 warnings and function-value usage tracked across bodies.
    unused_mut: UnusedMut,
    /// The `mut self` names of the calls that `call_shape` did not rank: the context of such a
    /// call gives it no type, which can be E0050. The W0002 fix of a method of the name is unsafe.
    unranked_mut_self: FxHashSet<Symbol>,
    /// Whether a type argument was recorded: see `tir::Program::instantiates`.
    instantiates: bool,
    /// Closure ID allocation and lifted closure functions for the current program.
    closures: closure::ClosureState,
    /// Each `dbg` or `assert` call: the body that holds it, if any, the type of its operand, its
    /// span, and which construct shows it. W0013 reads them: neither counts as a field read.
    dbg_shown: Vec<(Option<Owner>, Type, Span, crate::diagnostic::ShownBy)>,
    /// Each place where generated code shows a value of a type with `Display` or `Eq`: the body
    /// that holds it, if any, the type, and the interface. W0013 reads them: a struct that is
    /// shown has each of its fields read.
    read_shown: Vec<(Option<Owner>, Type, tir::InterfaceId)>,
    /// How many classes, enums and functions the user's items declare.
    prelude: tir::ItemCounts,
    /// By the span of an expression, how the program wrote it when the typed tree does not say
    /// so (`Lowered`): the cycle check reads it for its labels.
    spellings: FxHashMap<Span, Lowered>,
}

/// Deferred W0002 state collected while checking bodies and emitted after all bodies finish.
#[derive(Default)]
struct UnusedMut {
    /// Each `mut self` that W0002 warns about: method, name, span of `self`, and fix span.
    selves: Vec<(tir::FuncId, Symbol, Span, Span)>,
    /// Methods whose W0002 fix would hide a call error or W0014.
    needs_mut_self: FxHashSet<tir::FuncId>,
    /// Functions referenced as values anywhere in the program; W0002 skips their `mut` params.
    used_as_value: FxHashSet<tir::FuncId>,
    /// Deferred W0002 warnings for `mut` parameters until every body has checked.
    params: Vec<(tir::FuncId, Diagnostic)>,
}

/// Per-table checker state swapped in `with_table` and snapshotted in `sibling_waits`.
#[derive(Default)]
struct TableState {
    /// Guard for `with_body`'s invariant that no table is active.
    active: bool,
    /// Deferred bound and `mut` argument checks of `table`'s function, by `ObligationId`, each
    /// waiting for the types that it names (see `Table::obligation`).
    obligations: Vec<generic::DeferredCheck>,
    /// FIFO queue of ready waiting checks drained iteratively to keep O(1) stack depth.
    pending_waiting: VecDeque<infer::Waiting>,
    /// Whether `Checker::drain_waiting` is actively draining `pending_waiting`.
    draining_waiting: bool,
    /// The E0050 of each generic call of `table`'s function whose result cannot meet its context
    /// (see `Misfit`). A report that uses the result takes its entry. `with_table` reports each
    /// entry left, for the table of a function or of a constant, when its code ends.
    misfits: Vec<Option<Diagnostic>>,
    /// The span of the expression that an untyped `let` or a `unit`-function `return` currently
    /// allows to keep open variables.
    open_let_span: Option<Span>,
    /// The binding text (`x` or `mut x`) for each open untyped `let` initializer span, so an
    /// unsettled E0050 at end of function still names the binding.
    let_bindings: FxHashMap<Span, String>,
    /// Unused-value warning batches whose expression held an inference variable, deferred until
    /// `write_back_with_locals` settles the types.
    unused_values: Vec<Vec<stmt::Unused>>,
    /// `PrintsOptional` warnings for expressions whose payload still held an unsettled `Any`,
    /// deferred until `write_back_with_locals` settles or poisons them.
    deferred_prints: Vec<(Type, Span, Option<String>)>,
    /// Interpolation format specs on open locals deferred until `write_back_with_locals` settles
    /// them.
    deferred_formats: Vec<string::DeferredFormat>,
    /// Arithmetic operators on open `Any` locals deferred until `write_back_with_locals` settles
    /// them.
    deferred_ops: Vec<operator::DeferredOp>,
    /// Deferred shift-amount range checks and mask elisions waiting for an open integer receiver
    /// to settle.
    deferred_shifts: Vec<operator::DeferredShift>,
    /// Settled members from deferred unannotated joins waiting for final `put_back_many`.
    deferred_join_placed: Vec<(Span, tir::Expr)>,
    /// Spans of deferred-join placeholders whose held member is a move-only place read.
    deferred_move_only_reads: FxHashSet<Span>,
    /// Insertion log for `deferred_move_only_reads` so speculative rollbacks undo new entries.
    deferred_move_only_log: Vec<Span>,
    /// Memoized known integer constant evaluations keyed by expression span.
    known_ints: FxHashMap<Span, Option<(i128, crate::number::IntType)>>,
    /// Insertion log for `known_ints` so speculative rollbacks undo new entries in O(1) each.
    known_int_log: Vec<Span>,
    /// The E0050 of each generic call that kept a parameter open, by the call's span. Each entry
    /// holds the parameter's variable and its report data (see `OpenParam`). An outer call reports
    /// it when it settles no type for the parameter (see `report_waiting_calls`). The key is
    /// `wait_key` of the span, outer call first, then in source order.
    waits: BTreeMap<WaitKey, Vec<(Type, generic::OpenParam)>>,
    /// The spans of the calls in `waits` with a labeled argument: each reports its wait at any
    /// place of the call around it, as on `main`.
    labeled_waits: FxHashSet<Span>,
    /// Active `UsesDisagree` conflict records, indexed by `Root::conflict`.
    use_conflicts: Vec<use_report::UseConflictRecord>,
    /// Log of `use_conflicts` indices appended to, so `restore` rolls back speculative appends.
    conflict_appends: Vec<usize>,
    /// Active write targets (`x = value`, `v.push(arg)`, inner `Some(...)`).
    write_targets: Vec<use_report::WriteTarget>,
    /// Pending E0050-at-use reports waiting for a possible later settling use to add a fix.
    open_uses: Vec<use_report::PendingOpenUse>,
    /// Untyped `let` metadata keyed by binding name span for E0050-at-use help and fixes.
    local_lets: FxHashMap<Span, use_report::LocalLetInfo>,
    /// Insertion log for `local_lets` so speculative rollbacks remove newly added entries.
    local_let_log: Vec<Span>,
    /// Disjoint maximal spans of dropped held arguments (`start -> end`).
    dropped_held: BTreeMap<usize, usize>,
    /// Active join-pick guide `(target_span, guide_type, mode)`.
    pick_guide: Option<(Span, Type, PickMode)>,
    /// Expression-level pre-`default_open` type of each `Expectation::Member` join.
    pick_join_tys: FxHashMap<Span, Type>,
    /// Insertion log for `pick_join_tys` so speculative rollbacks undo new entries.
    pick_join_log: Vec<Span>,
    /// Syntactic memo of whether an expression mentions any ambiguous method name.
    mentions_ambiguous: FxHashMap<Span, bool>,
    /// Memo of whether a waiting expression relies only on an outer pick guide.
    pure_pick_wait: FxHashMap<Span, bool>,
    /// Active enclosing scope frames while checking a closure body.
    capture_frames: Vec<closure::CaptureFrame>,
    /// Checked closures waiting for the enclosing function's `write_back` before lifting.
    pending_closures: Vec<closure::PendingClosure>,
    /// Monotonic counter for `<enclosing>.closure.<n>` names within one table.
    next_closure_num: usize,
    /// Unannotated closure parameter spans mapped to their names for E0199 reporting.
    closure_params: FxHashMap<Span, Symbol>,
    /// Memo of whether an expression cannot settle a sibling's pick guide.
    pick_neutral: FxHashMap<Span, bool>,
}

/// Snapshot of `TableState` saved before a speculative check.
struct TableStateMark {
    obligations: usize,
    misfits: usize,
    unused_values: usize,
    deferred_prints: usize,
    deferred_formats: usize,
    deferred_ops: usize,
    deferred_shifts: usize,
    deferred_join_placed: usize,
    deferred_move_only_log: usize,
    known_int_log: usize,
    use_conflicts: usize,
    conflict_appends: usize,
    write_targets: usize,
    open_uses: usize,
    local_let_log: usize,
    waits: BTreeMap<WaitKey, Vec<(Type, generic::OpenParam)>>,
    labeled_waits: FxHashSet<Span>,
    let_bindings: FxHashMap<Span, String>,
    open_let_span: Option<Span>,
    dropped_held: BTreeMap<usize, usize>,
    pick_guide: Option<(Span, Type, PickMode)>,
    pick_join_log: usize,
}

/// How a context pick guide matches optional return types.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PickMode {
    /// Match the target type, or its payload when the target is optional.
    Exact,
    /// Also match one extra optional layer after the target and its payload.
    AllowOptional,
    /// On a non-safe call, match one extra optional layer before falling back to payload.
    PreferOptional,
}

impl PickMode {
    pub(super) fn allows_optional(self) -> bool {
        matches!(self, Self::AllowOptional | Self::PreferOptional)
    }

    /// Downgrades `PreferOptional` when stepping inside a container (`Some`, `[...]`, `[v; n]`).
    pub(super) fn inside_container(self) -> Self {
        match self {
            Self::PreferOptional => Self::AllowOptional,
            other => other,
        }
    }
}

impl TableState {
    /// Saves the table state and resets `waits`, `labeled_waits`, `let_bindings`, `open_let_span`,
    /// `dropped_held`, and `pick_guide` with `take` for a speculative check.
    fn take_for_speculation(&mut self) -> TableStateMark {
        TableStateMark {
            obligations: self.obligations.len(),
            misfits: self.misfits.len(),
            unused_values: self.unused_values.len(),
            deferred_prints: self.deferred_prints.len(),
            deferred_formats: self.deferred_formats.len(),
            deferred_ops: self.deferred_ops.len(),
            deferred_shifts: self.deferred_shifts.len(),
            deferred_join_placed: self.deferred_join_placed.len(),
            deferred_move_only_log: self.deferred_move_only_log.len(),
            known_int_log: self.known_int_log.len(),
            use_conflicts: self.use_conflicts.len(),
            conflict_appends: self.conflict_appends.len(),
            write_targets: self.write_targets.len(),
            open_uses: self.open_uses.len(),
            local_let_log: self.local_let_log.len(),
            waits: std::mem::take(&mut self.waits),
            labeled_waits: std::mem::take(&mut self.labeled_waits),
            let_bindings: std::mem::take(&mut self.let_bindings),
            open_let_span: self.open_let_span.take(),
            dropped_held: std::mem::take(&mut self.dropped_held),
            pick_guide: self.pick_guide.take(),
            pick_join_log: self.pick_join_log.len(),
        }
    }

    fn restore(&mut self, mark: TableStateMark) {
        self.obligations.truncate(mark.obligations);
        self.misfits.truncate(mark.misfits);
        self.unused_values.truncate(mark.unused_values);
        self.deferred_prints.truncate(mark.deferred_prints);
        self.deferred_formats.truncate(mark.deferred_formats);
        self.deferred_ops.truncate(mark.deferred_ops);
        self.deferred_shifts.truncate(mark.deferred_shifts);
        self.deferred_join_placed
            .truncate(mark.deferred_join_placed);
        for span in self
            .deferred_move_only_log
            .drain(mark.deferred_move_only_log..)
            .rev()
        {
            self.deferred_move_only_reads.remove(&span);
        }
        for span in self.known_int_log.drain(mark.known_int_log..).rev() {
            self.known_ints.remove(&span);
        }
        for id in self.conflict_appends.drain(mark.conflict_appends..).rev() {
            if id < mark.use_conflicts
                && let Some((_, name)) = self.use_conflicts[id].others.pop()
            {
                self.use_conflicts[id].seen.remove(&name);
            }
        }
        self.use_conflicts.truncate(mark.use_conflicts);
        self.write_targets.truncate(mark.write_targets);
        self.open_uses.truncate(mark.open_uses);
        for span in self.local_let_log.drain(mark.local_let_log..).rev() {
            self.local_lets.remove(&span);
        }
        self.waits = mark.waits;
        self.labeled_waits = mark.labeled_waits;
        self.let_bindings = mark.let_bindings;
        self.open_let_span = mark.open_let_span;
        self.dropped_held = mark.dropped_held;
        self.pick_guide = mark.pick_guide;
        for span in self.pick_join_log.drain(mark.pick_join_log..).rev() {
            self.pick_join_tys.remove(&span);
        }
    }
}

/// What the typed tree forgets about an expression that the checker lowered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lowered {
    /// A method call (`x.eq(y)` or `x.to_string()`) on a type whose conformance the compiler
    /// writes, lowered to the node of the operator.
    Method,
    /// An operator, `==` or `<` for example, on a type with a written conformance, lowered to a
    /// call of its method. It is a call through the language interface given.
    Operator(tir::InterfaceId, &'static str),
}

/// The entries of the closure of a type parameter or an associated type, by interface.
#[derive(Default)]
struct ClosureIndex {
    /// How many entries of the closure are indexed.
    done: usize,
    /// For each interface, its entries with their places in the closure.
    by_interface: FxHashMap<tir::InterfaceId, Vec<(usize, TypeArgs)>>,
}

/// The part that makes a class or an enum fail an interface (`None` when it holds), as
/// `failing_leaf` found it, by the type, the interface and its arguments. Each answer is final:
/// any walk may use it.
type LeafKey = (Type, tir::InterfaceId, TypeArgs);
type LeafAnswers = FxHashMap<LeafKey, Option<Type>>;

/// What `self` and `Self` mean in the code being checked.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum SelfType {
    /// Outside a method: `self` and `Self` are errors (E0041, E0149).
    #[default]
    Absent,
    /// In a block that failed (its target, its interface or its parameters): the block reports it,
    /// so `self` and `Self` give no error.
    Failed,
    Known(Type),
}

impl SelfType {
    /// The type, unless there is none or it failed.
    fn known(self) -> Option<Type> {
        match self {
            Self::Known(ty) => Some(ty),
            Self::Absent | Self::Failed => None,
        }
    }
}

/// The return type of a generic call, and a list by type parameter. At each parameter that one
/// argument alone decides, the list has that argument's span and type (see `SpanMemos::lone_args`).
type LoneArgs = (Type, Vec<Option<(Span, Type)>>);

/// The key of a call in `Checker::waits`: its start, then its end from the last. A call inside
/// another call sorts after it.
type WaitKey = (usize, Reverse<usize>);

/// The `WaitKey` of the call at `span`.
fn wait_key(span: Span) -> WaitKey {
    (span.start(), Reverse(span.end()))
}

/// The generic scope and bound caches of a declaration or body being checked.
#[derive(Default)]
pub(super) struct TypeScope {
    /// The type parameters in scope, which `resolve` finds before any other type.
    type_params: Vec<Symbol>,
    /// Where in `type_params` each name first is, so a lookup does not scan them.
    type_param_at: FxHashMap<Symbol, usize>,
    /// The bounds of the type parameters in scope, by place; a place past the end has none.
    bounds: Vec<Bounds>,
    /// The places of the type parameters that are unknown in this body: a closure past
    /// `BOUND_CLOSURE_LIMIT` (reported as E0157), or a bound that failed (reported where it is
    /// written). They conform to every interface, and a method call on them is untyped.
    unknown: Vec<usize>,
    /// The interfaces each type parameter conforms to, by place, once found (`param_interfaces`).
    conforming: Vec<Option<Vec<(tir::InterfaceId, TypeArgs)>>>,
    /// The interfaces each associated type of a type parameter conforms to through the bounds of
    /// its declaration, once found (`assoc_interfaces`). The bounds of the type parameters in scope
    /// do not change them, so a body keeps them as it goes. The signature of an interface clears
    /// them after the bounds of its associated types that name a member.
    assoc_conforming: FxHashMap<Type, Vec<(tir::InterfaceId, TypeArgs)>>,
    /// The associated types that are unknown in this body, for the same two causes as `unknown`.
    unknown_assoc: FxHashSet<Type>,
    /// The requirements of the bounds of each type parameter or associated type by name, once
    /// indexed (`required`). All these caches change with the bounds, and a body's are cleared
    /// with it.
    required: FxHashMap<Type, FxHashMap<Symbol, Vec<Required>>>,
    /// For each type parameter or associated type, how many entries of its closure are indexed,
    /// and the entries by interface, each with its place in the closure (`index_closure`).
    named: FxHashMap<Type, ClosureIndex>,
    /// The associated types that a bare name stands for: the interface's own in an interface,
    /// the conformance's choices in a class, an enum or an `extend` block. `None` is `Error`.
    assoc: Rc<Choices>,
    /// The names of the associated types whose choices are being resolved: a choice cannot name
    /// one of them.
    choosing: Vec<Symbol>,
    /// The checks that the body of the alias being resolved leaves to each use of the alias, in
    /// order; `None` outside an alias body, where a type parameter is an alias's parameter, with
    /// no name.
    alias: Option<Vec<UseCheck>>,
    /// The answers of `conforms` for a type that holds a type parameter: they change with the
    /// bounds, and a body's are cleared with them.
    conformed: FxHashMap<(Type, tir::InterfaceId, TypeArgs), bool>,
    /// The answers of `failing_leaf` for a type that holds a type parameter, as `conformed` keeps
    /// the answers of `conforms`: they change with the bounds, and are cleared with them.
    leaves: LeafAnswers,
    /// Memoized `(receiver, method)` interface extension lookups for receivers holding a type
    /// parameter. Never caches keys with `holds_infer()`.
    extension_memo: FxHashMap<(Type, Symbol), extend::ExtensionLookup>,
    /// Cached transitive conformances for receivers holding a type parameter.
    /// Never caches keys with `holds_infer()`.
    extension_receivers: FxHashMap<Type, Rc<extend::ReceiverInterfaces>>,
    /// Where in `Checker.scopes` the type parameters now in scope are, once a check waits.
    scope: Option<usize>,
    /// What `self` is in the code being checked (see `SelfType`); when known, `self` is local 0.
    self_type: SelfType,
}

impl TypeScope {
    /// Puts `params` in scope with empty bounds, in place of the current type parameters. Call
    /// this only for an unbounded alias, or before `declare_bounds` or `set_bounds` (such as
    /// `enter_interface`). Call `set_type_scope` for any other scope.
    fn set_type_params(&mut self, params: &[Symbol]) {
        self.forget_bounds(0);
        self.type_params.clear();
        self.type_params.extend_from_slice(params);
        self.type_param_at.clear();
        // Backwards, so a repeated name keeps its first place, as the scan it replaces did.
        for (i, &name) in params.iter().enumerate().rev() {
            #[cfg(test)]
            PARAM_STEPS.set(PARAM_STEPS.get() + 1);
            self.type_param_at.insert(name, i);
        }
    }

    /// Puts `params` and their `bounds` in scope, in place of the current type parameters.
    fn set_type_scope(&mut self, params: &[Symbol], bounds: Vec<Bounds>) {
        self.set_type_params(params);
        self.set_bounds(0, bounds);
    }

    /// Removes all type parameters and their bounds from scope.
    fn clear_type_params(&mut self) {
        self.set_type_params(&[]);
    }

    /// Puts `params` after the type parameters in scope; a name in scope keeps its place.
    fn push_type_params(&mut self, params: &[Symbol]) {
        self.forget_bounds(self.type_params.len());
        for &name in params {
            #[cfg(test)]
            PARAM_STEPS.set(PARAM_STEPS.get() + 1);
            self.type_param_at
                .entry(name)
                .or_insert(self.type_params.len());
            self.type_params.push(name);
        }
    }

    /// Drops the type parameters after the first `len`, which `push_type_params` added.
    fn truncate_type_params(&mut self, len: usize) {
        self.forget_bounds(len);
        for at in (len..self.type_params.len()).rev() {
            if self.type_param_at.get(&self.type_params[at]) == Some(&at) {
                self.type_param_at.remove(&self.type_params[at]);
            }
        }
        self.type_params.truncate(len);
    }

    /// Drops the bounds from the place `first` on, and what was found from them.
    fn forget_bounds(&mut self, first: usize) {
        self.bounds.truncate(first);
        self.conforming.clear();
        self.unknown.clear();
        self.required.clear();
        self.named.clear();
        self.conformed.clear();
        self.leaves.clear();
        self.extension_memo.clear();
        self.extension_receivers.clear();
        self.scope = None;
    }

    /// Gives the type parameters from the place `first` on their `bounds`.
    fn set_bounds(&mut self, first: usize, bounds: Vec<Bounds>) {
        self.forget_bounds(first);
        self.bounds.resize(first, Bounds::default());
        self.bounds.extend(bounds);
    }
}

/// Span-keyed caches kept while checking one body.
#[derive(Default)]
#[expect(
    clippy::zero_sized_map_values,
    reason = "the map holds the proof of a report for each key, and a set cannot hold it"
)]
pub(super) struct SpanMemos {
    /// The type that each expression is checked against as its declaration writes it, by the
    /// expression's span, when the type names an alias: a mismatch shows the alias.
    shown: FxHashMap<Span, (Type, Rc<str>)>,
    /// Where each call of a value, `a<b, c>(d)`, that has been reported starts, with the token of
    /// the report: comparisons misread as a call change the count of the arguments of the call
    /// they are an argument of, which is then not reported.
    misread: FxHashMap<usize, Reported>,
    /// The spans of the `??` whose own join settled each side to the type of the whole. A join
    /// around one does not walk into it when that type takes the target as it is (see
    /// `Checker::settled_join`).
    settled_joins: FxHashSet<Span>,
    /// The spans of the `Match` nodes lowered from `?`, so move checking demands `OwnPostfix` on
    /// their scrutinees and keeps their bindings owned.
    try_matches: FxHashSet<Span>,
    /// The spans of the `Return(Err(e))` nodes lowered from `fail`, so move checking accepts a
    /// bare local move-only error operand like `return e`.
    fail_returns: FxHashSet<Span>,
    /// The method names, by span, of the calls that `call_of_rejected_method` answered. Such a
    /// call has no report, but its member is unknown: a list of type arguments on it is not
    /// reported (`method_call_expr`).
    rejected_calls: FxHashSet<Span>,
    /// The span of the method name of each lookup that failed and was reported at the name.
    /// The method is missing, or it is a field or a variant (`report_lookup_failure`). The
    /// check of a `.` on an optional reads it, to report E0062 only when the member is found.
    failed_lookups: FxHashSet<Span>,
    /// The span of each `Some` that gave an error: it is never `None`, whatever type the error
    /// gives it, so printing it gets no W0015 (`warn_if_optional`).
    failed_some_spans: FxHashSet<Span>,
    /// The span of each argument value that is written with `mut`, or is at a `mut` parameter of
    /// a callee that the call knows. `expr` checks such a value as the base of an index
    /// (`indexed`). The `?.` fix of an E0062 in it leads to a path that is no place (E0170).
    mut_values: FxHashSet<Span>,
    /// Work ranking arguments did ahead of its turn, innermost last, by the span it was done
    /// for and whether that is a block's; `None` once used. Then whether the work made a `break`
    /// or `continue` outside a loop: using the work sets `invalid_jump` again.
    ahead: Vec<AheadEntry>,
    /// Where in `ahead` the last work kept for each span and kind is.
    ahead_at: FxHashMap<(Span, bool), usize>,
    /// What `rank_value` answered for each expression, by its span, and whether ranking it
    /// cleared `fit`. A span is checked in one scope only (there are no closures yet), so the
    /// answer holds for every call that ranks it.
    ranked: FxHashMap<Span, (generic::Ranked, bool)>,
    /// What `takes_member_mode` answered for each expression, by its span and `carried_only` mode.
    /// The kept answer keeps nested walks linear in depth.
    members: FxHashMap<(Span, bool), Option<Expectation>>,
    /// What `int_literal` answered for each unary `-` and operator, by its span. The answer
    /// depends only on the node, and no two operator nodes have one span.
    int_literals: FxHashMap<Span, bool>,
    /// For a loop, by its span: the first valueless and unlifted no-`else` `if` spans carried by
    /// its `break` values. The values stay in the loop body, where `without_value` does not walk.
    loop_branches: FxHashMap<Span, expr::LoopBranches>,
    /// Branch status of each array literal and array fill (see `array_branches`). `without_value`
    /// skips `Clean` and `Open` arrays; `settle_at_span_in` refreshes `Open` ones.
    array_branches: FxHashMap<Span, expr::ArrayBranches>,
    /// The return type of a generic call, by the call's span. With it, at the index of each bare
    /// type parameter that one argument alone decides, that argument's span and type. A list by
    /// index keeps the note and the look-up of a parameter in constant time. The directed report of
    /// a call whose result misfits goes to such an argument, as on `main`. In `id(id(mk2()))`, it
    /// is at `mk2()`. In `g(py(true, none()))` at `Two<i64?, i64>`, with `py<X, Y>(y: Y, x: X) ->
    /// Two<X, Y>`, it is at `true` (see `Checker::blamed_part`).
    lone_args: FxHashMap<Span, LoneArgs>,
    /// What `contextual_need` answered for each expression, by its span.
    contextual_needs: FxHashMap<Span, Option<closure::ContextualNeed>>,
    /// Sibling guide types peeked from each held-back join expression, by its span.
    sibling_guides: FxHashMap<Span, closure::SiblingGuides>,
}

/// State that lives for one function, method or constant body.
#[derive(Default)]
pub(super) struct BodyState {
    /// The function, method or constant whose body this is; `None` for none, such as a signature.
    owner: Option<Owner>,
    /// Whether this body belongs to the prelude or hidden prelude.
    prelude: bool,
    scopes: Vec<FxHashMap<Symbol, Binding>>,
    locals: Vec<tir::Local>,
    /// `None` is `Error`.
    ret: Option<Type>,
    /// The return type as the function writes it, when it names an alias (see `SpanMemos::shown`).
    ret_shown: Option<Rc<str>>,
    /// Loops open around the code being checked, innermost last: what a `break` would act on.
    loops: Vec<LoopContext>,
    /// Open outer `break` values and the `BreakNode` table that links them.
    break_stashes: BreakStashes,
    /// Where each loop label is declared that a failed jump or a reused loop label names, which
    /// is not reported unused: its own error is.
    failed_labels: FxHashSet<Span>,
    /// The constant whose value is being checked, where interpolation is not known and a
    /// conversion that can fail is an error.
    in_constant: Option<ConstantSite>,
    /// How many writes the body has checked; a binding's `written` is this count at its last.
    writes: u32,
    /// `writes` at the last write rooted at `self`; 0 for none.
    self_written: u32,
    /// For a method of a struct or an enum (`Signature.self_mode`): how its body receives `self`.
    self_mode: ast::ParamMode,
    /// How many `break`, `continue`, `return`, `panic` and `todo` the body has checked.
    exits: u32,
    /// How many W0005 (a comparison with `f64.nan`) the body has reported.
    nans: u32,
    /// Whether the body has a `todo`, which keeps its parameters from W0014.
    todo: bool,
    /// Set by a `break` or `continue` outside a loop; `scoped_block` reads it per statement.
    invalid_jump: bool,
    /// Hidden `let mut` locals produced by `for` over `Iterator` values, mapped to the loop
    /// variable name for `check::moves` `MoveRequired` helps.
    for_iter_sources: FxHashMap<tir::LocalId, Symbol>,
    /// Active `Local`s captured from outer scopes inside the current closure body.
    captures: FxHashMap<Symbol, Binding>,
    /// Collected `return` expressions while checking a closure whose return type is inferred.
    infer_returns: Option<Vec<closure::InferredReturn>>,
    /// The last string literal that is `never` because a part is: its span, and the span of the
    /// first such part, which E0043, E0138 and E0061 underline (see `Checker::never_at`).
    never_part: Option<(Span, Span)>,
}

/// Downward-scoped `Copy` hints saved and restored by `Checker::with_expr_flags`. Direct writes to
/// flags (such as `dropped` or `indexed`) last until the nearest enclosing `with_expr_flags`
/// returns.
#[derive(Clone, Copy, Default)]
pub(super) struct ExprFlags {
    /// The safe method call being checked: `receiver?.method(...)` at this span.
    safe_call: Option<Span>,
    /// For `r?.member` where `r` is a result `S? | E`: `(receiver.span, q_span)`, so E0062 writes
    /// the safe fix `(r?)?.member` instead of replacing `?.` with `?.`.
    result_try_q: Option<(Span, Span)>,
    /// The `Some(...)` call span and direct payload span currently being checked.
    pub(super) some_payload: Option<(Span, Span)>,
    /// The argument that its call checks late at a place that is not a bare type parameter. A part
    /// of that place is still open. A result there that clashes with a known part is E0032, as on
    /// `main` (see `Checker::known_context`).
    late_argument: Option<Span>,
    /// The span of the expression or block being checked whose value no code uses: a statement,
    /// the body of a loop or of a `unit` function, or a branch or arm of such a value. A join
    /// there wraps a branch with no value to lift, as nothing reads it (see `Checker::join`).
    dropped: Option<Span>,
    /// Set while a join whose value no code uses settles its members: a member with no value to
    /// lift is wrapped, not E0043 (see `Checker::lift`).
    dropped_join: bool,
    /// The bare name right after an unlabeled `break`, which may be a misspelled loop label, and
    /// the byte where that `break` starts: only there does E0033 offer the open loop labels.
    label_typo: Option<(Span, usize)>,
    /// Where the value of the unlabeled `break` being checked starts: the parser reads an open
    /// loop label there as the `break`'s label, so a fix must not write one there.
    break_start: Option<usize>,
    /// Where the initializer of a `let` is, whose annotation failed: a constructor there does not
    /// check its bounds, as its errors would follow from the annotation's.
    failed_let: Option<Span>,
    /// Whether an index follows the expression being checked in its chain (field bases, method
    /// receivers, indexed bases). A `?.` that fixes a `.` there leads to an index on an optional.
    indexed: bool,
    /// The span and the change of the write whose chain holds the expression being checked: its
    /// field bases and indexed bases up to the written place. A `?.` on a struct value there
    /// leads to a write that part 1 cannot make.
    write_chain: Option<(Span, place::Change)>,
    /// The initializer of the `let` being checked, and what that `let` writes before its type
    /// (`mut`, then the name): E0050 and E0156 use this in their help. Last, the span of the
    /// name when the `let` has no type annotation, after which a join fix writes a type.
    let_init: Option<(Span, Symbol, bool, Option<Span>)>,
    /// The target of the compound assignment being checked, whose reads are not reads: they
    /// only give the value back to the target.
    quiet: Option<Span>,
}

/// Short-lived expression hints and join-candidate state active during expression checking.
#[derive(Default)]
pub(super) struct ExprHints {
    /// Downward-scoped `Copy` flags saved and restored by `Checker::with_expr_flags`.
    flags: ExprFlags,
    /// The receiver of a `push` that `push_receiver` checked as a place, at its span, until the
    /// method call takes it.
    pushed: Option<(Span, place::CheckedPlace)>,
    /// Open-form bounds that the active join candidate collects for
    /// `Checker::candidate_bounds_hold`.
    candidate_bounds: Vec<(Type, AppliedBound)>,
}

/// What checking one body needs: a function's, a method's, or a constant's initialiser.
#[derive(Default)]
struct Body {
    /// The generic scope and bound caches active while checking this body.
    types: TypeScope,
    /// State that lives for one function, method or constant body.
    state: BodyState,
    /// Short-lived expression hints and join-candidate state.
    hints: ExprHints,
    /// Span-keyed caches kept while checking this body.
    memos: SpanMemos,
}

/// Whether the parser marked an item, or a method of one, as broken.
fn parser_marked(program: &ast::Program, items: &[&ast::Item]) -> bool {
    !program.broken.is_empty()
        || items.iter().any(|item| match item {
            ast::Item::Struct(s) => !s.broken_methods.is_empty(),
            ast::Item::Enum(e) => !e.broken_methods.is_empty(),
            ast::Item::Extend(extend) => !extend.broken_methods.is_empty(),
            // The checker reads no requirement that an interface lost to a syntax error: a call of
            // one finds no method and gets an error of its own, so no promise rests on the mark.
            ast::Item::Function(_)
            | ast::Item::Const(_)
            | ast::Item::Alias(_)
            | ast::Item::Interface(_) => false,
        })
}

/// Diagnostics sorted by span start (stable); the program only when none is an error. `parsed`
/// holds the parser's diagnostics, sorted by span start: their errors count against a function too.
/// The items of `prelude` follow those of `program`, so that every id of a user's item is what it
/// would be without a prelude. The prelude has no broken item, and no diagnostic should point into
/// it: `front_end` takes one that does for an internal error. `source` is the user's text, and
/// `prelude` holds the prelude's. The prelude's `Option` is no item here: it defines the optional
/// type, which has no enum.
#[inline(never)]
#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn check<'src>(
    program: &'src ast::Program,
    prelude: &'src PreludeProgram,
    source: &'src str,
    parsed: &[Diagnostic],
) -> (Option<tir::Program>, Vec<Diagnostic>) {
    check_with_mode(
        program,
        prelude,
        source,
        parsed,
        tir::CompileMode::Program,
        false,
    )
}

/// `check`, applying `mode` to `main` presence requirements.
// `scripts/scaling.py` reads this function's instruction count.
#[inline(never)]
#[expect(
    clippy::too_many_lines,
    reason = "orchestrates full checking pipeline, closure lifting, and post-check warnings"
)]
pub(crate) fn check_with_mode<'src>(
    program: &'src ast::Program,
    prelude: &'src PreludeProgram,
    source: &'src str,
    parsed: &[Diagnostic],
    mode: tir::CompileMode,
    has_broken_test_attr: bool,
) -> (Option<tir::Program>, Vec<Diagnostic>) {
    let mut checker = Checker::new(program, source, &prelude.text);
    checker.parse_errors = error_spans(parsed);
    debug_assert_eq!(
        checker.parse_errors.is_empty(),
        !parsed.iter().any(|d| d.severity() == Severity::Error),
        "every parser error should be recorded in `parse_errors`"
    );
    let option =
        |item: &&ast::Item| matches!(item, ast::Item::Enum(e) if e.name.name == Symbol::OPTION);
    let items: Vec<&ast::Item> = (program.items.iter())
        .chain(prelude.program.items.iter().filter(|item| !option(item)))
        .collect();
    let (declared, defaults) = checker.declare_items(&items, program.items.len(), &program.broken);
    checker.fold_constants(&items);
    (checker.lowered_enums, checker.lowered_structs) = checker.lower_types();
    for d in payload_limit::diagnostics(&checker.lowered_enums, &checker.lowered_structs, &[]) {
        checker.diagnostics.error(d);
    }
    let failing_main = checker.check_main(&declared, &program.broken, mode, has_broken_test_attr);
    checker.closures.reset(declared.len() + defaults.len());
    // Every body is checked, so this collects into a `Vec` before it gives up on a `None`.
    let mut functions: Vec<_> = (declared.iter().enumerate())
        .map(|(i, &(f, owner))| checker.method_or_function(f, tir::FuncId(i), owner))
        .collect();
    let self_param_ty = Type::intern(TypeKind::Param(Symbol::intern("Self"), 0));
    functions.extend((defaults.iter().enumerate()).map(|(i, f)| {
        checker.method_or_function(
            f,
            tir::FuncId(declared.len() + i),
            SelfType::Known(self_param_ty),
        )
    }));
    let lifted = std::mem::take(&mut checker.closures.lifted);
    functions.extend(lifted);
    let unbuilt = std::mem::take(&mut checker.unbuilt);
    checker.instantiation_cycles(&functions, &unbuilt);
    checker.report_loops();
    debug_assert!(
        checker.table_state.misfits.is_empty() && checker.table_state.waits.is_empty(),
        "a misfit or a wait was kept outside a table, so no report of it would stand"
    );
    let broken = parser_marked(program, &items);
    debug_assert!(
        checker.diagnostics.promises_kept(broken),
        "a promise of an error was not kept"
    );
    let mut diagnostics = std::mem::take(&mut checker.diagnostics).finish();
    diagnostics.sort_by_key(order);
    let errors = error_spans(&diagnostics);
    // A function with an error of its own is skipped, so that its errors stand alone.
    let warnings: Vec<Diagnostic> = functions
        .iter()
        .take(declared.len())
        .enumerate()
        .filter_map(|(i, function)| {
            let (f, owner) = declared[i];
            let function = function.as_ref()?;
            if starts_in(&errors, f.span) || starts_in(&checker.parse_errors, f.span) {
                return None;
            }
            let calls = recursion::unconditional(function, tir::FuncId(i))?;
            let kind = if owner == SelfType::Absent {
                Definition::Function
            } else {
                Definition::Method
            };
            Some(
                DiagnosticKind::UnconditionalRecursion {
                    kind,
                    name: f.name.name.to_string(),
                    at: f.name.span,
                    calls,
                }
                .into(),
            )
        })
        .collect();
    diagnostics.extend(warnings);
    let failed = diagnostics.iter().any(|d| d.severity() == Severity::Error);
    // A use in a failed expression may not be recorded, so an error stops the pass. Only the
    // parser sees an item that fails to parse.
    if !failed && !parsed.iter().any(|d| d.severity() == Severity::Error) {
        diagnostics.extend(checker.unused());
    } else {
        diagnostics.extend(checker.unjudged());
    }
    // The pass above marks each method whose W0002 fix would take a W0014 away.
    diagnostics.extend(checker.unused_mut_selves());
    diagnostics.extend(checker.unused_mut_params());
    diagnostics.sort_by_key(order);
    let failing_main_info = match (failing_main, failed) {
        (Some(main_id), false) => functions[main_id.0]
            .as_ref()
            .and_then(|main_fn| checker.failing_main_info(main_fn.ret))
            .map(|info| (main_id, info)),
        _ => None,
    };
    let interfaces = checker.lowered_interfaces();
    let (enums, structs) = (checker.lowered_enums, checker.lowered_structs);
    let (instantiates, prelude, lang) = (
        checker.instantiates || checker.closures.has_closures(),
        checker.prelude,
        checker.lang,
    );
    let (conformances, choice_ats) = (checker.conformances, checker.choice_ats);
    let entry = failing_main_info.and_then(|(main_id, (err_ty, result_id, ok_v, err_v))| {
        let main_fn = functions[main_id.0].as_ref()?;
        let entry_fn = fail::build_entry(main_id, main_fn, err_ty, (result_id, ok_v, err_v), lang);
        let id = tir::FuncId(functions.len());
        functions.push(Some(entry_fn));
        Some(id)
    });
    let program = functions
        .into_iter()
        .collect::<Option<_>>()
        .filter(|_| !failed)
        .map(|functions| tir::Program {
            structs,
            enums,
            functions,
            instantiates,
            entry,
            fast_path: false,
            prelude,
            interfaces,
            conformances,
            choice_ats,
            lang,
            any_layouts: Vec::new(),
            any_tables: Vec::new(),
        });
    #[cfg(debug_assertions)]
    program.iter().for_each(tir::assert_exit_flags);
    // A use of a broken item poisons without a diagnostic of its own.
    debug_assert!(
        program.is_some() | failed | broken,
        "a missing program implies an error diagnostic or a broken item or method"
    );
    (program, diagnostics)
}

/// `check` over a program with no prelude but the language interfaces, for the tests of what
/// follows the checker: the prelude's templates would stay in a program that `mono` has not run
/// on.
#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn check_alone(
    program: &ast::Program,
    source: &str,
    parsed: &[Diagnostic],
) -> (Option<tir::Program>, Vec<Diagnostic>) {
    check(
        program,
        &crate::front_end::prelude_program(""),
        source,
        parsed,
    )
}

/// The key that orders diagnostics: where each starts, and at one start each E0062 before the
/// rest, whichever check ran first.
fn order(diagnostic: &Diagnostic) -> (usize, bool) {
    (
        diagnostic.span().start(),
        diagnostic.code() != Code::MayBeNone,
    )
}

/// The spans of the errors in `diagnostics`, sorted by start. Omits `NoMain`'s synthetic empty
/// span at offset 0 so it is not inside a function that starts the file.
fn error_spans(diagnostics: &[Diagnostic]) -> Vec<Span> {
    let mut spans: Vec<Span> = diagnostics
        .iter()
        .filter(|d| d.severity() == Severity::Error && d.code() != Code::NoMain)
        .map(Diagnostic::span)
        .collect();
    if !spans.is_sorted_by_key(|span| span.start()) {
        spans.sort_by_key(|span| span.start());
    }
    spans
}

/// Whether a span of `spans`, which is sorted by start, starts inside `span`.
fn starts_in(spans: &[Span], span: Span) -> bool {
    let first = spans.partition_point(|s| s.start() < span.start());
    spans.get(first).is_some_and(|s| s.start() < span.end())
}

/// The type of a checked expression; `None` is `Error`.
fn type_of(checked: &Checked) -> Option<Type> {
    match checked {
        Ok(e) => Some(e.ty),
        Err(p) => p.ty,
    }
}

/// The type of `checked`, or the proof of the report that left it untyped.
fn known_type(checked: &Checked) -> Result<Type, Reported> {
    match checked {
        Ok(e) => Ok(e.ty),
        Err(p) => p.ty.ok_or(p.reported),
    }
}

/// The type of a checked block; `None` is `Error`.
fn block_type(checked: &CheckedBlock) -> Option<Type> {
    match checked {
        Ok(b) => Some(b.ty),
        Err(p) => p.ty,
    }
}

impl<'src> Checker<'src> {
    /// `ty`, the type of a local that the body read, with each inference variable that has a
    /// type replaced by it. A local's type is resolved here, so no `.kind()` site resolves it on
    /// its own.
    fn resolve_local(&self, ty: Type) -> Type {
        self.table.resolve(ty)
    }

    /// The resolved type of the local `id` of the body.
    fn local_type(&self, id: tir::LocalId) -> Type {
        self.resolve_local(self.body.state.locals[id.0].ty)
    }

    /// The one way to build a checker; `check` and the tests call it.
    #[expect(
        clippy::zero_sized_map_values,
        reason = "the map holds the proof of a report for each key, and a set cannot hold it"
    )]
    fn new(
        program: &'src ast::Program,
        source: &'src str,
        prelude_text: &'src str,
    ) -> Checker<'src> {
        // `comment_in` searches this list by position, so it must stay in source order. The check
        // is here, once, because it reads the whole list.
        debug_assert!(
            program.comments.is_sorted(),
            "the comment starts are not in order"
        );
        Checker {
            source: Source {
                user: source::Source::new(source, 0),
                prelude: source::Source::new(prelude_text, source::PRELUDE_BASE as usize),
                comments: &program.comments,
                quotes: &program.quotes,
                breaks: &program.breaks,
                newlines: &program.newlines,
                parens: &program.parens,
            },
            names: NameMaps::default(),
            prelude_functions: FxHashSet::default(),
            signatures: Vec::new(),
            structs: Vec::new(),
            enums: Vec::new(),
            interfaces: Vec::new(),
            default_requirements: Vec::new(),
            meets: FxHashMap::default(),
            named_for_requirement: FxHashSet::default(),
            plain_self_requirement: FxHashSet::default(),
            mut_self_names: FxHashSet::default(),
            declaring: FxHashMap::default(),
            ambiguous_methods: FxHashSet::default(),
            declaring_assoc: FxHashMap::default(),
            assoc_at: FxHashMap::default(),
            pending_bounds: Some(Vec::new()),
            scopes: Vec::new(),
            waiting: None,
            wide_reported: FxHashSet::default(),
            deferred_as_type: Vec::new(),
            any_roots: FxHashMap::default(),
            any_entries: FxHashMap::default(),
            any_closures: FxHashMap::default(),
            closure_seen: FxHashSet::default(),
            extensions: Vec::new(),
            extension_methods: FxHashMap::default(),
            builtin_methods: Vec::new(),
            extension_index: extend::ExtensionIndex::default(),
            broken_extensions: FxHashMap::default(),
            broken_extension_methods: FxHashMap::default(),
            rejected_methods: FxHashMap::default(),
            candidates: Vec::new(),
            conformances: tir::Conformances::default(),
            conformance_bounds: FxHashMap::default(),
            choice_ats: FxHashMap::default(),
            loops: std::cell::RefCell::default(),
            declared: std::cell::RefCell::default(),
            interfaces_resolved: false,
            pass1b: None,
            probed_types: FxHashSet::default(),
            probed_assoc: FxHashSet::default(),
            probe_budget: 0,
            conformed: FxHashMap::default(),
            leaves: FxHashMap::default(),
            too_deep: FxHashSet::default(),
            lang: tir::LangInterfaces::default(),
            open: conformance::Open::default(),
            unbuilt: Vec::new(),
            marked: Vec::new(),
            holds_assoc: false,
            failed_block: None,
            lowered_enums: Vec::new(),
            lowered_structs: Vec::new(),
            spellings: FxHashMap::default(),
            written: None,
            const_infos: Vec::new(),
            aliases: Aliases::default(),
            holds_table: HoldsTable::default(),
            has_no_copy_bounds: false,
            diagnostics: Diagnostics::default(),
            parse_errors: Vec::new(),
            body: Body::default(),
            table: infer::Table::default(),
            table_state: TableState::default(),
            signature_anys: None,
            extend_head: None,
            uses: Vec::new(),
            pending: Vec::new(),
            unused_mut: UnusedMut::default(),
            unranked_mut_self: FxHashSet::default(),
            instantiates: false,
            closures: closure::ClosureState::default(),
            dbg_shown: Vec::new(),
            read_shown: Vec::new(),
            prelude: tir::ItemCounts::default(),
        }
    }

    /// Runs `f` with `self.body.hints.flags` updated by `update`, then restores the outer flags.
    fn with_expr_flags<R>(
        &mut self,
        update: impl FnOnce(&mut ExprFlags),
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let outer = self.body.hints.flags;
        update(&mut self.body.hints.flags);
        let result = f(self);
        self.body.hints.flags = outer;
        result
    }

    /// Checks with `body` as the current body, then restores the one before it, and returns
    /// `f`'s result with the finished body (its `locals` become the function's).
    fn with_body<R>(&mut self, body: Body, f: impl FnOnce(&mut Self) -> R) -> (R, Body) {
        debug_assert!(
            !self.table_state.active,
            "with_body must enclose with_table, not run inside an active table"
        );
        let outer = std::mem::replace(&mut self.body, body);
        let result = f(self);
        let body = std::mem::replace(&mut self.body, outer);
        (result, body)
    }

    /// Checks a closure body by swapping only `BodyState` and `ExprHints`, keeping the outer
    /// `TypeScope`, `SpanMemos`, `Checker.table`, and `table_state`.
    fn with_inner_body<R>(
        &mut self,
        state: BodyState,
        f: impl FnOnce(&mut Self) -> R,
    ) -> (R, Body) {
        let outer_state = std::mem::replace(&mut self.body.state, state);
        let outer_hints = std::mem::take(&mut self.body.hints);
        let result = f(self);
        let state = std::mem::replace(&mut self.body.state, outer_state);
        let hints = std::mem::replace(&mut self.body.hints, outer_hints);
        (
            result,
            Body {
                types: TypeScope::default(),
                state,
                hints,
                memos: SpanMemos::default(),
            },
        )
    }

    /// Keeps `body` live across `with_table`'s end-of-table passes.
    fn with_body_table<R: WriteBack>(
        &mut self,
        body: Body,
        f: impl FnOnce(&mut Self) -> R,
    ) -> (R, Body) {
        self.with_body(body, |c| c.with_table(f))
    }

    /// Checks with a fresh inference table, then puts the type of each variable in `result`
    /// (`infer::WriteBack`). It reports each waiting generic call and each `Any` variable that no
    /// type reached (E0050), drains deferred unused-value warnings, and restores the table before
    /// it. A misfit that no report used gives its E0050. A top-level function, a method and the
    /// value of a constant call it. No other code takes the table, and each of them has its own
    /// variables.
    #[expect(
        clippy::too_many_lines,
        reason = "tears down one inference table with write-back, deferred passes, and closure lifting"
    )]
    fn with_table<R: WriteBack>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let outer = std::mem::take(&mut self.table);
        let outer_state = std::mem::take(&mut self.table_state);
        self.table_state.active = true;
        let shown_from = (self.dbg_shown.len(), self.read_shown.len());
        let errors = self.diagnostics.errors();
        let mut result = f(self);
        let mut pending_closures = std::mem::take(&mut self.table_state.pending_closures);
        for d in std::mem::take(&mut self.table_state.misfits)
            .into_iter()
            .flatten()
        {
            self.diagnostics.error(d);
        }
        // A held argument that no join put back goes back in place now.
        self.settle_final_held(result.is_ok(), |placed| {
            result.each_root_mut(&mut |e| {
                join::put_back_many(e, placed);
            });
            for pc in &mut pending_closures {
                pc.each_root_mut(&mut |e| {
                    join::put_back_many(e, placed);
                });
            }
        });
        self.report_held_conflicts();
        self.report_left_waiting();
        // Report one E0050 per waiting call whose local parameter never settled before
        // `write_back_with_locals`, outer call first then in source order, and poison its other
        // parameters.
        for waits in std::mem::take(&mut self.table_state.waits).into_values() {
            for (var, open) in &waits {
                if self.table.holds_local_any(*var) {
                    self.error(open.kind(true));
                    for &(var, _) in &waits {
                        self.table.poison(var);
                    }
                    break;
                }
            }
        }
        let mut table = std::mem::replace(&mut self.table, outer);
        let unused_batches = std::mem::take(&mut self.table_state.unused_values);
        let deferred_prints = std::mem::take(&mut self.table_state.deferred_prints);
        let deferred_formats = std::mem::take(&mut self.table_state.deferred_formats);
        let deferred_ops = std::mem::take(&mut self.table_state.deferred_ops);
        let deferred_shifts = std::mem::take(&mut self.table_state.deferred_shifts);
        if !table.is_empty() {
            let mut combined = closure::WithClosures {
                result: &mut result,
                closures: &mut pending_closures,
            };
            let written = combined.write_back_with_locals(&mut table, &mut self.body.state.locals);
            self.drain_waiting(written.waiting);
            let mut unsettled = written.unsettled;
            let drained = table.drain_unsettled_locals();
            if !drained.is_empty() {
                unsettled.extend(drained);
                infer::dedup_unsettled(&mut unsettled);
            }
            for item in unsettled {
                let _reported = self.report_unsettled(item);
            }
            self.normalize_table_outputs(&mut table, &mut combined, written.has_assoc, shown_from);
            self.flush_open_uses(&table);
            if !deferred_formats.is_empty() {
                self.finish_deferred_formats(&table, deferred_formats, |walk| {
                    combined.each_root_mut(&mut |e| walk(e));
                });
            }
            if !deferred_ops.is_empty() {
                self.finish_deferred_ops(&table, deferred_ops, &mut combined);
            }
            if !deferred_shifts.is_empty() {
                self.finish_deferred_shifts(&table, deferred_shifts, |walk_expr, walk_stmt| {
                    combined.each_root_mut(&mut |e| walk_expr(e));
                    combined.each_stmt_mut(&mut |s| walk_stmt(s));
                });
            }
            for batch in unused_batches {
                self.report_deferred_unused(&table, batch);
            }
            for (ty, at, value) in deferred_prints {
                let resolved = self.normalize_concrete(table.default_open(ty));
                if !resolved.holds_infer() && !table.reported_open(ty) {
                    if matches!(resolved.kind(), TypeKind::Optional(_)) {
                        self.warn(DiagnosticKind::PrintsOptional {
                            value,
                            at,
                            result: false,
                            pass_up: false,
                        });
                    } else if self.result_args(resolved).is_some() {
                        let pass_up = self.would_pass_up(resolved);
                        self.warn(DiagnosticKind::PrintsOptional {
                            value,
                            at,
                            result: true,
                            pass_up,
                        });
                    }
                }
            }
            debug_assert!(
                !written.open
                    | (self.diagnostics.errors() > 0)
                    | !self.parse_errors.is_empty()
                    | !self.loops.borrow().is_empty(),
                "no inference variable should be left in a program that reported no error"
            );
        }
        self.finish_pending_closures(&table, pending_closures);
        debug_assert!(
            table.held_empty() | !result.is_ok() | (self.diagnostics.errors() > errors),
            "each held argument with a type should be put back in its call"
        );
        debug_assert!(
            self.table_state.dropped_held.is_empty()
                | !result.is_ok()
                | (self.diagnostics.errors() > 0)
                | !self.parse_errors.is_empty()
                | !self.loops.borrow().is_empty(),
            "no held argument should be dropped in a program that reported no error"
        );
        self.flush_use_conflicts();
        self.table_state = outer_state;
        result
    }

    /// Drains settled deferred-join members into `placed` in chronological order.
    pub(super) fn drain_deferred_join_placed(
        &mut self,
        placed: &mut FxHashMap<Span, VecDeque<tir::Expr>>,
    ) {
        for (at, expr) in std::mem::take(&mut self.table_state.deferred_join_placed) {
            placed.entry(at).or_default().push_back(expr);
        }
    }

    /// Settles remaining held arguments at the end of a body and puts them back in one pass.
    fn settle_final_held(
        &mut self,
        ok: bool,
        put_all: impl FnOnce(&mut FxHashMap<Span, VecDeque<tir::Expr>>),
    ) {
        let mut placed: FxHashMap<Span, VecDeque<tir::Expr>> = FxHashMap::default();
        self.drain_deferred_join_placed(&mut placed);
        self.settle_final_held_in(ok, &mut placed);
        // shortcut: `pick_watch_root_from` watches one root per slot, so pass 2 handles one pass-1
        // unlock. Upgrade to multi-root watches in `join.rs` if deeper chains arise.
        if !self.table.held_empty() {
            self.settle_final_held_in(ok, &mut placed);
        }
        self.drain_deferred_join_placed(&mut placed);
        if !placed.is_empty() {
            put_all(&mut placed);
            for at in placed.keys().copied() {
                debug_assert!(
                    (self.diagnostics.errors() > 0)
                        | !self.parse_errors.is_empty()
                        | self.is_dropped_held(at)
                        | self.table.held_contains_span(at),
                    "every settled held argument in a clean body should be placed back in its call"
                );
            }
        }
    }

    /// Records `at` as a dropped held-argument span, keeping `dropped_held` disjoint and maximal.
    pub(super) fn record_dropped_held(&mut self, at: Span) {
        if self.is_dropped_held(at) {
            return;
        }
        let mut covered = Vec::new();
        for (&start, &end) in self.table_state.dropped_held.range(at.start()..=at.end()) {
            if end <= at.end() {
                covered.push(start);
            }
        }
        for start in covered {
            self.table_state.dropped_held.remove(&start);
        }
        self.table_state.dropped_held.insert(at.start(), at.end());
    }

    /// Whether `at` lies inside a dropped held-argument span.
    fn is_dropped_held(&self, at: Span) -> bool {
        self.table_state
            .dropped_held
            .range(..=at.start())
            .next_back()
            .is_some_and(|(_, &end)| at.end() <= end)
    }

    fn normalize_table_outputs<R: WriteBack>(
        &mut self,
        table: &mut infer::Table,
        result: &mut R,
        written_has_assoc: bool,
        shown_from: (usize, usize),
    ) {
        // The warnings read the shown types after the table is gone. Run after
        // `drain_unsettled_locals` so `dbg(v)` / `print(v)` cannot mark an unsettled open
        // local as reported before `drain_unsettled_locals` sees it.
        let shown_written = {
            let (dbg, read) = (
                &mut self.dbg_shown[shown_from.0..],
                &mut self.read_shown[shown_from.1..],
            );
            Written::walk_types(table, &mut |each| {
                for shown in dbg.iter_mut() {
                    each(&mut shown.1);
                }
                for shown in read.iter_mut() {
                    each(&mut shown.1);
                }
            })
        };
        if written_has_assoc {
            if result.walks_locals() {
                for i in 0..self.body.state.locals.len() {
                    let ty = self.body.state.locals[i].ty;
                    if ty.has_assoc()
                        && let Some(normal) = self.normalize(ty)
                    {
                        self.body.state.locals[i].ty = normal;
                    }
                }
            }
            result.each_type_mut(&mut |ty| {
                if ty.has_assoc()
                    && let Some(normal) = self.normalize(*ty)
                {
                    *ty = normal;
                }
            });
        }
        if shown_written.has_assoc {
            for i in shown_from.0..self.dbg_shown.len() {
                let ty = self.dbg_shown[i].1;
                if ty.has_assoc()
                    && let Some(normal) = self.normalize(ty)
                {
                    self.dbg_shown[i].1 = normal;
                }
            }
            for i in shown_from.1..self.read_shown.len() {
                let ty = self.read_shown[i].1;
                if ty.has_assoc()
                    && let Some(normal) = self.normalize(ty)
                {
                    self.read_shown[i].1 = normal;
                }
            }
        }
    }

    /// The type that `checked`, a failed generic call, found for its result and could not meet
    /// its context with (see `Misfit`), while no report has used it. A block gives its value's.
    fn misfit_type<T>(&self, checked: &Result<T, Poisoned>) -> Option<Type> {
        let misfit = checked.as_ref().err()?.found?;
        let open = self
            .table_state
            .misfits
            .get(misfit.entry)
            .is_some_and(Option::is_some);
        open.then_some(misfit.ty)
    }

    /// Marks the misfit of `checked`, if any, as reported: its E0050 is dropped.
    fn settle_misfit<T>(&mut self, checked: &Result<T, Poisoned>) {
        if let Err(Poisoned {
            found: Some(misfit),
            ..
        }) = checked
            && let Some(entry) = self.table_state.misfits.get_mut(misfit.entry)
        {
            *entry = None;
        }
    }
}

impl Checker<'_> {
    /// Passes 1 to 2b: the names, the signatures, the declarations that a query for a generated
    /// conformance must not expand, and every conformance. Returns each function with the type of
    /// a method's `self`.
    fn declare_items<'a>(
        &mut self,
        items: &[&'a ast::Item],
        user_items: usize,
        broken: &[ast::Broken],
    ) -> (Vec<(&'a ast::Function, SelfType)>, Vec<ast::Function>) {
        self.collect_names(items, user_items, broken);
        self.lang = self.language_interfaces();
        self.conformances
            .set_iterator_iterable(self.lang.iterator, self.lang.iterable);
        self.mark_no_copy_structs(items, user_items);
        self.resolve_aliases();
        self.interface_signatures(items);
        let declared = self.collect_signatures(items);
        let defaults = self.collect_default_methods(items);
        // The first queries for a generated conformance come before the bodies, in
        // `conformances`, so the enums that a query must not expand are known first: those that
        // grow, and those no value can be built of. Each has its own error, which stands alone.
        // The enums that grow are marked in `conformances`, once the choices of the associated
        // types are recorded, which a growth through an associated type needs.
        self.unbuilt = self.never_built();
        self.marked = self.unbuilt.clone();
        self.read_declared_bounds();
        self.holds_table = self.holds_table();
        let (move_only_structs, move_only_enums) = self.holds_table.move_only_flags();
        self.conformances
            .set_move_only(move_only_structs, move_only_enums);
        self.conformances(items);
        self.collect_ambiguous_methods();
        (declared, defaults)
    }

    /// Registers `lang.sisu` default requirement bodies as standalone generic methods and stores
    /// their `FuncId`s on `RequirementInfo::default`.
    fn collect_default_methods(&mut self, items: &[&ast::Item]) -> Vec<ast::Function> {
        let mut defaults = Vec::new();
        for item in items {
            let ast::Item::Interface(interface) = item else {
                continue;
            };
            if !crate::front_end::in_lang(interface.name.span) {
                continue;
            }
            let Some(iface_idx) =
                (self.interfaces.iter()).position(|info| info.name.span == interface.name.span)
            else {
                continue;
            };
            let iface_id = tir::InterfaceId(iface_idx);
            for (r, req) in interface.methods.iter().enumerate() {
                let Some(body) = req.default_body.clone() else {
                    continue;
                };
                let func = tir::FuncId(self.signatures.len());
                let info = &self.interfaces[iface_id.0];
                let req_info = &info.requirements[r];
                let mut type_params = info.type_params.clone();
                type_params.extend_from_slice(&req_info.own);
                self.signatures.push(Signature {
                    name: format!("{}.{}", info.name.name, req.name.name),
                    type_params,
                    own: req_info.own.len(),
                    bounds: req_info.bounds.clone(),
                    params: req_info.params.clone(),
                    modes: req_info.modes.clone(),
                    self_mode: if req_info.self_mut.is_some() {
                        ast::ParamMode::Mut
                    } else {
                        ast::ParamMode::Plain
                    },
                    self_span: Some(req.self_param),
                    param_names: req_info.param_names.clone(),
                    ret: req_info.ret,
                    anys: Vec::new(),
                    param_shown: vec![None; req_info.params.len()],
                    ret_shown: None,
                    param_spans: req_info.params_at.clone(),
                    ret_span: req_info.ret_at,
                    span: req.name.span,
                    header: req.span,
                    conformance: None,
                    extension: None,
                    facts: Facts::default(),
                });
                self.interfaces[iface_id.0].requirements[r].default = Some(func);
                self.default_requirements
                    .push((iface_id, r, req.name.name, func));
                defaults.push(ast::Function {
                    attrs: req.attrs.clone(),
                    name: req.name.clone(),
                    type_params: req.type_params.clone(),
                    angles: req.angles,
                    self_param: Some(req.self_param),
                    mut_self: req.mut_self.clone(),
                    params: req.params.clone(),
                    ret: req.ret.clone(),
                    body,
                    span: req.span,
                });
            }
        }
        defaults
    }

    /// Collects every method name that two or more interfaces or conformances can answer.
    fn collect_ambiguous_methods(&mut self) {
        for (&name, ifaces) in &self.declaring {
            if ifaces.len() >= 2 {
                self.ambiguous_methods.insert(name);
            }
        }
        for info in &self.interfaces {
            if info.type_params.len() > 1 {
                for requirement in &info.requirements {
                    self.ambiguous_methods.insert(requirement.name.name);
                }
            }
        }
    }

    /// Returns the active join-pick guide for `span`, when it matches.
    pub(super) fn pick_guide(&self, span: Span) -> Option<(Type, PickMode)> {
        self.table_state
            .pick_guide
            .and_then(|(target, ty, mode)| (target == span).then_some((ty, mode)))
    }

    /// Runs `f` with `pick_guide` set to `guide`, then restores the outer guide.
    pub(super) fn with_pick_guide<R>(
        &mut self,
        guide: Option<(Span, Type, PickMode)>,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let outer = self.table_state.pick_guide;
        self.table_state.pick_guide = guide;
        let result = f(self);
        self.table_state.pick_guide = outer;
        result
    }

    /// Runs `f` with `open_let_span` set to `span`, then restores the outer value.
    pub(super) fn with_open_let<R>(
        &mut self,
        span: Option<Span>,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let outer = self.table_state.open_let_span;
        self.table_state.open_let_span = span;
        let result = f(self);
        self.table_state.open_let_span = outer;
        result
    }

    /// Runs `f` inside a speculative checkpoint and rolls back `table`, `diagnostics`,
    /// `body.state.locals`, `table_state`, `dbg_shown`, `read_shown`, and `pending`.
    pub(super) fn speculate<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let snapshot = self.table.snapshot();
        let reports = self.diagnostics.mark();
        let locals = self.body.state.locals.len();
        let state_mark = self.table_state.take_for_speculation();
        let dbg_shown = self.dbg_shown.len();
        let read_shown = self.read_shown.len();
        let pending = self.pending.len();
        let out = f(self);
        self.table.rollback(snapshot);
        self.diagnostics.drop_since(reports);
        self.body.state.locals.truncate(locals);
        self.table_state.restore(state_mark);
        self.dbg_shown.truncate(dbg_shown);
        self.read_shown.truncate(read_shown);
        self.pending.truncate(pending);
        out
    }

    /// Records the pre-`default_open` type of an `Expectation::Member` join at `span`.
    pub(super) fn record_pick_join_ty(&mut self, span: Span, ty: Option<Type>) {
        if let Some(ty) = ty
            && !self.table_state.pick_join_tys.contains_key(&span)
        {
            self.table_state.pick_join_tys.insert(span, ty);
            self.table_state.pick_join_log.push(span);
        }
    }

    /// The language interfaces: the prelude's `Display`, `Eq`, `Ord`, `NoCopy`, `Iterator`,
    /// `Iterable`, and `Range`. A prelude that lacks one is the compiler's fault:
    /// `prelude_program` puts them in every prelude.
    fn language_interfaces(&self) -> tir::LangInterfaces {
        let find = |name: &str| {
            let at = (self.interfaces.iter())
                .position(|info| info.name.span.in_prelude() && info.name.name.as_str() == name);
            tir::InterfaceId(at.expect("the prelude should declare the language interfaces"))
        };
        let find_struct = |name: &str| {
            let at = (self.structs.iter())
                .position(|info| info.name.span.in_prelude() && info.name.name.as_str() == name);
            tir::StructId(at.expect("the prelude should declare Range"))
        };
        tir::LangInterfaces {
            display: find("Display"),
            eq: find("Eq"),
            ord: find("Ord"),
            no_copy: find("NoCopy"),
            iterator: find("Iterator"),
            iterable: find("Iterable"),
            error: find("Error"),
            convert: find("Convert"),
            range: find_struct("Range"),
        }
    }

    /// Whether `interface` is the prelude language interface `expected` named `name`.
    fn is_lang_interface(
        &self,
        interface: tir::InterfaceId,
        expected: tir::InterfaceId,
        name: &str,
    ) -> bool {
        interface == expected
            && self
                .interfaces
                .get(interface.0)
                .is_some_and(|info| info.name.span.in_prelude() && info.name.name.as_str() == name)
    }

    /// Whether `interface` is the language interface `Iterator`.
    pub(super) fn is_iterator(&self, interface: tir::InterfaceId) -> bool {
        self.is_lang_interface(interface, self.lang.iterator, "Iterator")
    }

    /// Whether `interface` is the language interface `Iterable`.
    pub(super) fn is_iterable(&self, interface: tir::InterfaceId) -> bool {
        self.is_lang_interface(interface, self.lang.iterable, "Iterable")
    }

    /// Whether `ty` is `Range<i64>` from `lang.sisu`, or `Range` over an open integer inference
    /// variable, unifying that variable with `i64` on match.
    pub(super) fn match_range_i64(&mut self, ty: Type) -> bool {
        let ty = self.table.resolve(ty);
        let TypeKind::Struct(id, args) = ty.kind() else {
            return false;
        };
        if id != self.lang.range
            || !self
                .structs
                .get(id.0)
                .is_some_and(|s| s.name.span.in_prelude() && s.name.name.as_str() == "Range")
        {
            return false;
        }
        let [arg] = args.get() else {
            return false;
        };
        let arg = self.table.resolve(*arg);
        if arg == Type::I64 {
            return true;
        }
        self.table.is_open_int_ty(arg) && self.unify(arg, Type::I64)
    }

    /// Whether `interface` is the language interface `NoCopy`. Checks the declaration name and
    /// prelude origin so unit tests that skip `language_interfaces()` do not match user id 0.
    pub(super) fn is_no_copy(&self, interface: tir::InterfaceId) -> bool {
        self.is_lang_interface(interface, self.lang.no_copy, "NoCopy")
    }

    /// Marks every struct whose conformance list names `NoCopy`, unless a type parameter shadows
    /// it. Also notes whether any user item writes a `NoCopy` bound on a type parameter.
    fn mark_no_copy_structs(&mut self, items: &[&ast::Item], user_items: usize) {
        let mut next = 0;
        for (idx, item) in items.iter().enumerate() {
            let user = idx < user_items;
            let item_has_bound = match item {
                ast::Item::Struct(s) => {
                    let id = next;
                    next += 1;
                    let shadowed = s
                        .type_params
                        .iter()
                        .any(|p| p.name.name.as_str() == "NoCopy");
                    if !shadowed && s.conforms.iter().any(is_no_copy_name) {
                        self.structs[id].no_copy = true;
                        self.holds_table.has_no_copy_structs = true;
                    }
                    user && (type_params_have_no_copy(&s.type_params)
                        || s.members.iter().any(|m| {
                            matches!(
                                m,
                                ast::Member::Method(f) if type_params_have_no_copy(&f.type_params)
                            )
                        }))
                }
                ast::Item::Enum(e) => {
                    user && (type_params_have_no_copy(&e.type_params)
                        || e.methods
                            .iter()
                            .any(|f| type_params_have_no_copy(&f.type_params)))
                }
                ast::Item::Interface(i) => {
                    user && i
                        .methods
                        .iter()
                        .any(|r| type_params_have_no_copy(&r.type_params))
                }
                ast::Item::Extend(e) => {
                    user && (type_params_have_no_copy(&e.type_params)
                        || e.methods
                            .iter()
                            .any(|f| type_params_have_no_copy(&f.type_params)))
                }
                ast::Item::Function(f) => user && type_params_have_no_copy(&f.type_params),
                ast::Item::Const(_) | ast::Item::Alias(_) => false,
            };
            self.has_no_copy_bounds |= item_has_bound;
        }
    }

    /// The interfaces as `tir` names them.
    fn lowered_interfaces(&self) -> Vec<tir::Interface> {
        (self.interfaces.iter())
            .map(|info| tir::Interface {
                name: info.name.name.to_string(),
                methods: (info.requirements.iter())
                    .map(|requirement| requirement.name.name.to_string())
                    .collect(),
                assoc: (info.assoc.iter())
                    .map(|assoc| assoc.name.name.to_string())
                    .collect(),
                inherits: (info.inherits.iter())
                    .map(|bound| (bound.interface, bound.args))
                    .collect(),
                move_params: (info.requirements.iter())
                    .map(|requirement| requirement.modes.iter().map(|m| m.is_move()).collect())
                    .collect(),
            })
            .collect()
    }

    /// Records a coded error.
    fn error(&mut self, kind: DiagnosticKind) -> Reported {
        self.diagnostics.error(kind)
    }

    /// Records a coded warning.
    fn warn(&mut self, kind: DiagnosticKind) {
        self.diagnostics.warn(kind);
    }

    /// Records a promise made at `at`. An error in the list keeps it, wherever the error is, and
    /// so does a parser mark (see `Diagnostics::promises_kept`).
    fn proof(&mut self, at: Span) -> Reported {
        self.diagnostics.proof(at)
    }

    /// The token of a use at `at` of a binding with no type. Its error was reported where it was
    /// bound: its initializer's, its declared type's, or an E0050. No binding holds that token.
    fn untyped_binding(&mut self, at: Span) -> Reported {
        self.proof(at) // proof: binding
    }

    /// The token of a value at `at` that a `Poisoned` expectation gives no type. The reader of
    /// the value stays quiet. The error of the context was reported before, or the caller
    /// reports it after: `checked_alone` gives no error before, and in `g(mut [])` its caller
    /// reports E0169.
    fn poisoned_context(&mut self, at: Span) -> Reported {
        self.proof(at) // proof: quiet reader
    }

    /// Pass 1: gives every class a `ClassId` and every enum an `EnumId`, and records the first
    /// function, class, enum and constant of each name, so that types, calls and uses can name
    /// any of them. They share a namespace. `FuncId`s run in source order, a class's or an
    /// enum's methods at its place.
    /// The first `user_items` of `items` are the user's: `self.prelude` is where the rest start.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per kind of item, so the names of all of them are collected in one place"
    )]
    fn collect_names(&mut self, items: &[&ast::Item], user_items: usize, broken: &[ast::Broken]) {
        for item in &items[user_items..] {
            match item {
                ast::Item::Interface(interface)
                    if crate::front_end::in_lang(interface.name.span) =>
                {
                    self.names
                        .add_lang_name(interface.name.name, BuiltIn::Interface);
                }
                ast::Item::Struct(s) if crate::front_end::in_lang(s.name.span) => {
                    self.names.add_lang_name(s.name.name, BuiltIn::Type);
                }
                _ => {}
            }
        }
        self.prelude_functions = prelude_function_names(items[user_items..].iter().copied());
        let mut first = FxHashMap::default();
        // The top-level items that a prelude function's name rejected, and the items that
        // redeclare a name of the program.
        let mut rejected = Vec::new();
        let mut next_function = 0;
        let mut waiting = broken.iter().peekable();
        for (at, item) in items.iter().enumerate() {
            if at == user_items {
                // No broken item is in the prelude, and its items must see their names in `first`.
                self.take_broken(&mut waiting, None, &mut first);
                self.prelude = self.item_counts(next_function);
            } else if let Some(name) = item_name(item) {
                self.take_broken(&mut waiting, Some(name.span.start()), &mut first);
            }
            match item {
                ast::Item::Struct(s) => {
                    next_function += self.collect_struct(s, &mut first, &mut rejected);
                }
                ast::Item::Function(f) => {
                    if !self.built_in(&f.name)
                        && self.first_callable(
                            &mut first,
                            &mut rejected,
                            Definition::Function,
                            &f.name,
                        )
                    {
                        self.names
                            .add_function(f.name.name, tir::FuncId(next_function));
                    }
                    next_function += 1;
                }
                ast::Item::Enum(e) => {
                    let facts = self.attributes(&e.attrs, Target::Enum, &e.name);
                    let type_params = self.type_params(&[], &e.type_params);
                    let id = tir::EnumId(self.enums.len());
                    self.enums.push(EnumInfo {
                        name: e.name.clone(),
                        type_params,
                        bounded: e.type_params.iter().any(|p| !p.bounds.is_empty()),
                        bounds: Vec::new(),
                        variants: Vec::new(),
                        index: FxHashMap::default(),
                        methods: FxHashMap::default(),
                        assoc: Rc::default(),
                        named: None,
                        deprecated: facts.deprecated,
                    });
                    if !self.built_in(&e.name)
                        && self.first_callable(&mut first, &mut rejected, Definition::Enum, &e.name)
                    {
                        self.names.add_enum(e.name.name, id);
                    }
                    next_function += e.methods.len();
                }
                ast::Item::Const(c) => {
                    let facts = self.attributes(&c.attrs, Target::Const, &c.name);
                    let id = ConstantId(self.const_infos.len());
                    self.const_infos
                        .push(ConstInfo::new(c.name.span, facts.deprecated));
                    if !self.built_in(&c.name)
                        && self.first_callable(
                            &mut first,
                            &mut rejected,
                            Definition::Constant,
                            &c.name,
                        )
                    {
                        self.names.add_constant(c.name.name, id);
                    }
                }
                ast::Item::Interface(interface) => {
                    let facts =
                        self.attributes(&interface.attrs, Target::Interface, &interface.name);
                    let mut type_params = self.type_params(&[], &interface.type_params);
                    type_params.insert(0, Symbol::intern("Self"));
                    let id = tir::InterfaceId(self.interfaces.len());
                    self.interfaces.push(InterfaceInfo {
                        name: interface.name.clone(),
                        type_params,
                        inherits: Vec::new(),
                        inherits_at: Vec::new(),
                        inherits_failed: false,
                        requirements: Vec::new(),
                        bounds: Vec::new(),
                        assoc: Vec::new(),
                        deprecated: facts.deprecated,
                    });
                    self.index_assoc(interface, id);
                    let name = &interface.name;
                    if !self.built_in(name)
                        && self.first_callable(
                            &mut first,
                            &mut rejected,
                            Definition::Interface,
                            name,
                        )
                    {
                        self.names.add_interface(name.name, id);
                    }
                }
                ast::Item::Alias(alias) => self.declare_alias(alias, &mut first, &mut rejected),
                ast::Item::Extend(extend) => {
                    if !extend.attrs.is_empty() {
                        let decl = ast::Ident {
                            name: Symbol::intern(&extend.target.to_string()),
                            span: extend.target.bare,
                        };
                        self.attributes(&extend.attrs, Target::Extend, &decl);
                    }
                    next_function += extend.methods.len();
                }
            }
        }
        if user_items == items.len() {
            self.prelude = self.item_counts(next_function);
        }
        // After the loop: the prelude's own items, which come last, would take the names back.
        for (kind, name, reported) in rejected {
            self.names.poison_language(name, reported);
            self.names.poison(kind, name, reported);
        }
        self.poison_broken(broken);
    }

    /// Records the alias `alias`, and its name as the first function, class, enum, constant or
    /// alias of that name, which `first` holds. `rejected` holds the names that a prelude function
    /// takes and the names that the program declares twice.
    fn declare_alias(
        &mut self,
        alias: &ast::AliasDecl,
        first: &mut FxHashMap<Symbol, (Span, Definition)>,
        rejected: &mut Vec<(Definition, Symbol, Reported)>,
    ) {
        let facts = self.attributes(&alias.attrs, Target::Alias, &alias.name);
        let id = self.aliases.infos.len();
        self.aliases
            .infos
            .push(AliasInfo::new(alias, facts.deprecated));
        // Its parameters are names of types, as a function's are.
        let mut params = FxHashMap::default();
        for param in &alias.params {
            if !self.built_in(param) {
                self.first_definition(&mut params, Definition::Type, None, param);
            }
        }
        if !self.built_in(&alias.name)
            && self.first_callable(first, rejected, Definition::Alias, &alias.name)
        {
            self.names.add_alias(alias.name.name, id);
        }
    }

    /// Records, for each name, the interfaces that declare an associated type of it, and its place
    /// among theirs: the first associated type of each name that `interface`, whose id is `id`,
    /// declares. They are known before any type resolves, as a type alias may name one.
    fn index_assoc(&mut self, interface: &ast::Interface, id: tir::InterfaceId) {
        let mut named = FxHashSet::default();
        for assoc in &interface.assoc {
            if named.insert(assoc.name.name) {
                let k = named.len() - 1;
                (self.declaring_assoc.entry(assoc.name.name).or_default()).push((id, k));
                self.assoc_at.insert((id, assoc.name.name), k);
            }
        }
    }

    /// Gives each broken item in `waiting` whose name starts before `before` (all of them when it
    /// is `None`) the checks of an intact item: a name that the language or the prelude takes, and
    /// a name that another item has. `first` holds the first item of each name. The broken items
    /// come in source order, and `collect_names` takes each one just before the first intact item
    /// that starts after it, so that a duplicate is reported against the first item of its name.
    fn take_broken(
        &mut self,
        waiting: &mut Peekable<slice::Iter<'_, ast::Broken>>,
        before: Option<usize>,
        first: &mut FxHashMap<Symbol, (Span, Definition)>,
    ) {
        while let Some(broken) =
            waiting.next_if(|b| before.is_none_or(|at| b.name.span.start() < at))
        {
            let Some(kind) = broken_definition(broken.kind) else {
                // Its target is intact, and its parse error already fails the program. A method
                // call on the target that finds no method is poisoned.
                let reported = self.proof(broken.name.span); // proof: parser mark
                self.broken_extensions.insert(broken.name.name, reported);
                continue;
            };
            if !(self.built_in(&broken.name) || self.prelude_taken(kind, &broken.name).is_some()) {
                if redeclares(first, &broken.name)
                    && let Some(reported) = self.report_redeclared(first, kind, None, &broken.name)
                {
                    self.names.poison_language(broken.name.name, reported);
                } else {
                    self.first_definition(first, kind, None, &broken.name);
                }
            }
        }
    }

    /// Poisons the name of each broken item.
    fn poison_broken(&mut self, broken: &[ast::Broken]) {
        for broken in broken {
            if let Some(kind) = broken_definition(broken.kind) {
                let reported = self.proof(broken.name.span); // proof: parser mark
                self.names.poison(kind, broken.name.name, reported);
            }
        }
    }

    /// Whether `name` is a built-in type's, which no class, function, enum, constant or interface
    /// may take; reports it when it is. A built-in type keeps its name, also when the prelude
    /// declares it, as `Option` and `Result`. A language interface's name is reported too, and so
    /// is a name of milestone 8's constructors (`Some`, `Ok`, `Err`), but the item still takes
    /// it, so that its uses do not cascade. The prelude's own declarations take the language
    /// interfaces' names as well, in the interface names.
    fn built_in(&mut self, name: &ast::Ident) -> bool {
        let kind = if built_in_type(name.name.as_str()).is_some() {
            Some(BuiltIn::Type)
        } else if !name.span.in_prelude() {
            self.names
                .lang_name(name.name)
                .or_else(|| (name.name.as_str() == "IoError").then_some(BuiltIn::Type))
        } else {
            None
        };
        if let Some(kind) = kind {
            self.error(DiagnosticKind::BuiltInName {
                name: name.name.to_string(),
                at: name.span,
                kind,
            });
        } else if self.reserved(name) {
            return matches!(reserved_name(name.name), Some(BuiltIn::Type));
        }
        matches!(kind, Some(BuiltIn::Type))
    }

    /// Whether `name` is the first function, class, enum, interface, constant or alias of its name;
    /// reports it when not. A name that a prelude function takes, and a name that another item of
    /// the program has, is added to `rejected`, for `collect_names` to poison.
    fn first_callable(
        &mut self,
        first: &mut FxHashMap<Symbol, (Span, Definition)>,
        rejected: &mut Vec<(Definition, Symbol, Reported)>,
        kind: Definition,
        name: &ast::Ident,
    ) -> bool {
        if let Some(reported) = self.prelude_taken(kind, name) {
            rejected.push((kind, name.name, reported));
            return false;
        }
        if redeclares(first, name)
            && let Some(reported) = self.report_redeclared(first, kind, None, name)
        {
            rejected.push((kind, name.name, reported));
            return false;
        }
        self.first_definition(first, kind, None, name)
    }

    /// Whether `name` is a prelude function's, which no top-level item of `kind` may take;
    /// reports it when it is, and gives the token of that report.
    fn prelude_taken(&mut self, kind: Definition, name: &ast::Ident) -> Option<Reported> {
        // A function the prelude's code writes is taken too, but not in the prelude's own code.
        let written = !name.span.in_prelude() && self.prelude_functions.contains(&name.name);
        let taken = written || PRELUDE.contains(&name.name.as_str());
        taken.then(|| self.error(defined_twice(kind, name, Earlier::BuiltIn)))
    }

    /// Whether `name` is the first of its name in `first`, which it joins with its `kind`;
    /// reports it when not. `owner` is the class whose members `first` holds.
    fn first_definition(
        &mut self,
        first: &mut FxHashMap<Symbol, (Span, Definition)>,
        kind: Definition,
        owner: Option<&str>,
        name: &ast::Ident,
    ) -> bool {
        if let Some(&(span, _)) = first.get(&name.name) {
            // A user's item took the prelude's name first. For a constructor name, `BuiltInName`
            // has said so. A language interface still takes its name, which only the prelude's
            // code reads. A built-in type never gets here: `built_in` keeps a user item of its
            // name out of `first`, as `first_callable` does for a prelude function.
            if name.span.in_prelude() && !span.in_prelude() {
                return self.names.is_lang_name(name.name);
            }
            self.report_redeclared(first, kind, owner, name);
            return false;
        }
        first.insert(name.name, (name.span, kind));
        true
    }

    /// Reports `name` as defined twice when `first` holds an item of its name, and gives the
    /// token of that report. `owner` is the class whose members `first` holds.
    fn report_redeclared(
        &mut self,
        first: &FxHashMap<Symbol, (Span, Definition)>,
        kind: Definition,
        owner: Option<&str>,
        name: &ast::Ident,
    ) -> Option<Reported> {
        let &(span, first_kind) = first.get(&name.name)?;
        let first = Earlier::At {
            span,
            kind: first_kind,
            owner: owner.map(str::to_string),
        };
        Some(self.error(defined_twice(kind, name, first)))
    }

    /// How many enums, structs and functions are declared so far, `functions` being the count of
    /// functions.
    fn item_counts(&self, functions: usize) -> tir::ItemCounts {
        tir::ItemCounts {
            structs: self.structs.len(),
            enums: self.enums.len(),
            funcs: functions,
        }
    }

    /// Pass 2: each struct's fields, each enum's variants and every signature, in `FuncId`
    /// order. Returns each function with the type of a method's `self`. A struct's fields and
    /// methods share a namespace.
    fn collect_signatures<'a>(
        &mut self,
        items: &[&'a ast::Item],
    ) -> Vec<(&'a ast::Function, SelfType)> {
        let mut declared = Vec::new();
        let mut next_enum = 0;
        let mut next_struct = 0;
        for item in items {
            match item {
                ast::Item::Function(f) => {
                    self.signature(
                        f,
                        f.name.name.to_string(),
                        &[],
                        Vec::new(),
                        Target::Function,
                    );
                    declared.push((f, SelfType::Absent));
                }
                ast::Item::Enum(e) => {
                    self.enum_signatures(e, tir::EnumId(next_enum), &mut declared);
                    next_enum += 1;
                }
                ast::Item::Extend(extend) => {
                    self.extend_signatures(extend, &mut declared);
                }
                ast::Item::Struct(s) => {
                    let id = tir::StructId(next_struct);
                    next_struct += 1;
                    let decl = HolderDecl::of_struct(s);
                    self.holder_signatures(Holder::Struct(id), decl, &mut declared);
                }
                ast::Item::Const(_) | ast::Item::Alias(_) | ast::Item::Interface(_) => {}
            }
        }
        declared
    }

    /// Pass 2 for the class or struct `holder`, declared as `decl`: its bounds, its choices, its
    /// fields and the signatures of its methods, which go to `declared` with `self`'s type. Its
    /// fields and methods share a namespace.
    fn holder_signatures<'a>(
        &mut self,
        holder: Holder,
        decl: HolderDecl<'a>,
        declared: &mut Vec<(&'a ast::Function, SelfType)>,
    ) {
        let owner_name = decl.name.name.as_str();
        let owner = self.holder_info(holder).type_params.clone();
        let receiver = Type::intern(match holder {
            Holder::Struct(id) => TypeKind::Struct(id, own_args(&owner)),
            Holder::Enum(_)
            | Holder::Interface(_)
            | Holder::Array
            | Holder::String
            | Holder::Number(_) => {
                unreachable!("`collect_signatures` should pass only a struct")
            }
        });
        self.body.types.self_type = SelfType::Known(receiver);
        self.body.types.set_type_params(&owner);
        let bounds = self.declare_bounds(
            0,
            Vec::new(),
            decl.type_params,
            interface::NoCopySite::Allowed,
        );
        if self.holder_info(holder).bounded {
            self.holder_info(holder).bounds = bounds;
        }
        // The choices come before the fields and the signatures, which may name them.
        self.holder_info(holder).assoc = self.declare_choices(decl.assoc, owner_name);
        self.body.types.clear_type_params();
        let mut first = FxHashMap::default();
        let mut scoped = false;
        for member in decl.members {
            match member {
                ast::Member::Field(field) => {
                    self.attributes(&field.attrs, Target::Field, &field.name);
                    // The parameters stay in scope from one field to the next, and a method takes
                    // them out.
                    if !scoped {
                        let bounds = self.holder_info(holder).bounds.clone();
                        self.body.types.set_type_scope(&owner, bounds);
                        scoped = true;
                    }
                    let from = self.queued();
                    let FieldType { ty, inner, shown } = self.resolve_field(&field.ty);
                    let queued = from..self.queued();
                    if self.first_definition(
                        &mut first,
                        Definition::Field,
                        Some(owner_name),
                        &field.name,
                    ) {
                        let at = self.holder_info(holder).fields.len();
                        let slot = match holder {
                            Holder::Struct(id) => Slot::StructField(id, at),
                            Holder::Enum(_)
                            | Holder::Interface(_)
                            | Holder::Array
                            | Holder::String
                            | Holder::Number(_) => {
                                unreachable!("`collect_signatures` should pass only a struct")
                            }
                        };
                        self.keep_at(queued, slot);
                        let info = self.holder_info(holder);
                        // `names_to_string_field` reads this flag, not the fields.
                        if field.name.name.as_str() == "to_string" {
                            info.names_to_string = true;
                        }
                        info.add_field(FieldInfo {
                            name: field.name.clone(),
                            ty_span: field.ty.span,
                            inner,
                            ty,
                            shown,
                        });
                    }
                }
                ast::Member::Method(method) => {
                    scoped = false;
                    let func = tir::FuncId(self.signatures.len());
                    if self.first_definition(
                        &mut first,
                        Definition::Method,
                        Some(owner_name),
                        &method.name,
                    ) {
                        (self.holder_info(holder).methods)
                            .insert(method.name.name, Declared::Known(func));
                    }
                    let name = format!("{owner_name}.{}", method.name.name);
                    let bounds = self.holder_info(holder).bounds.clone();
                    self.signature(method, name, decl.type_params, bounds, Target::Method);
                    declared.push((method, SelfType::Known(receiver)));
                }
            }
        }
        self.body.types.clear_type_params();
        for method in decl.broken_methods {
            let reported = self.proof(method.span); // proof: parser mark
            (self.holder_info(holder).methods).insert(method.name, Declared::Poisoned(reported));
        }
        self.body.types.self_type = SelfType::Absent;
        self.body.types.assoc = Rc::default();
    }

    /// The table entry of the class or struct `holder`.
    pub(super) fn holder_info(&mut self, holder: Holder) -> &mut ClassInfo {
        match holder {
            Holder::Struct(id) => &mut self.structs[id.0],
            Holder::Enum(_)
            | Holder::Interface(_)
            | Holder::Array
            | Holder::String
            | Holder::Number(_) => {
                unreachable!("`collect_signatures` should pass only a struct")
            }
        }
    }

    /// `f`'s signature, named `name`, where `owner` are the type parameters of a method's class
    /// or enum, with `owner_bounds` their bounds.
    fn signature(
        &mut self,
        f: &ast::Function,
        name: String,
        owner: &[ast::TypeParam],
        owner_bounds: Vec<Bounds>,
        target: Target,
    ) {
        let facts = self.attributes(&f.attrs, target, &f.name);
        let type_params = self.type_params(owner, &f.type_params);
        self.body.types.set_type_scope(&type_params, owner_bounds);
        // Record `any` interfaces named in bounds as well as parameters and return type.
        self.signature_anys = Some(Vec::new());
        let bounds = self.declare_bounds(
            owner.len(),
            Vec::new(),
            &f.type_params,
            interface::NoCopySite::Allowed,
        );
        let func = tir::FuncId(self.signatures.len());
        // A mismatch shows an alias as written only where the type is the declaration's own: it
        // names no type parameter, which a call can give another type.
        let (params, param_shown): (Vec<_>, Vec<_>) = (f.params.iter().enumerate())
            .map(|(i, p)| {
                let from = self.queued();
                let uses = self.aliases.uses;
                let ty = self.resolve(&p.ty).ok();
                self.keep_at(from..self.queued(), Slot::Param(func, i));
                let shown = self.shown_text(&p.ty, uses);
                (ty, shown.filter(|_| ty.is_some_and(|ty| !ty.has_param())))
            })
            .unzip();
        let from = self.queued();
        let uses = self.aliases.uses;
        let ret = f
            .ret
            .as_ref()
            .map_or(Some(Type::UNIT), |ty| self.resolve(ty).ok());
        let ret_shown = (f.ret.as_ref())
            .and_then(|ty| self.shown_text(ty, uses))
            .filter(|_| ret.is_some_and(|ty| !ty.has_param()));
        self.keep_at(from..self.queued(), Slot::Ret(func));
        if target == Target::Function
            && let Some(test) = &facts.test
        {
            self.check_test_signature(f, ret, test.attr);
        }
        let anys = self.signature_anys.take().unwrap_or_default();
        self.body.types.clear_type_params();
        let self_mode = f
            .mut_self
            .as_ref()
            .map_or(ast::ParamMode::Plain, |m| m.mode);
        if self_mode.is_mut() {
            self.mut_self_names.insert(f.name.name);
        }
        self.signatures.push(Signature {
            name,
            type_params,
            own: f.type_params.len(),
            bounds,
            params,
            modes: f.params.iter().map(|p| p.mode).collect(),
            self_mode,
            self_span: f.self_param,
            param_names: f.params.iter().map(|p| p.name.clone()).collect(),
            ret,
            anys,
            param_shown,
            ret_shown,
            param_spans: f.params.iter().map(|p| p.ty.span).collect(),
            ret_span: f.ret.as_ref().map(|ty| ty.span),
            span: f.name.span,
            header: Span::new(f.span.start(), f.body.span.start()),
            conformance: None,
            extension: None,
            facts,
        });
    }

    /// Validates a `@test` function's name, type parameters, parameters, and return type.
    fn check_test_signature(&mut self, f: &ast::Function, ret: Option<Type>, attr: Span) {
        if f.name.name.as_str() == "main" {
            self.error(DiagnosticKind::TestOnMain {
                at: f.name.span,
                attr,
            });
            return;
        }
        if !f.type_params.is_empty() {
            self.error(DiagnosticKind::TestSignature {
                at: f.angles,
                attr,
                form: TestForm::TypeParams,
            });
        }
        if !f.params.is_empty() {
            let at = self.params_span(f);
            self.error(DiagnosticKind::TestSignature {
                at,
                attr,
                form: TestForm::Params,
            });
        }
        if let Some(ret_expr) = &f.ret
            && ret.is_some_and(|ty| ty != Type::UNIT)
        {
            self.error(DiagnosticKind::TestSignature {
                at: ret_expr.span,
                attr,
                form: TestForm::ReturnType,
            });
        }
    }

    /// The `(...)` span of `f`'s non-empty parameter list, skipping whitespace and `//` comments.
    fn params_span(&self, f: &ast::Function) -> Span {
        let first = f
            .params
            .first()
            .expect("caller should pass a non-empty parameter list");
        let last = f
            .params
            .last()
            .expect("caller should pass a non-empty parameter list");
        let src = if f.angles.in_prelude() {
            self.source.prelude
        } else {
            self.source.user
        };
        let skip_trivia = |mut at: usize| -> usize {
            loop {
                let rest = src.rest(at);
                at += rest.bytes().take_while(u8::is_ascii_whitespace).count();
                let rest = src.rest(at);
                if rest.starts_with("//") {
                    at += rest.find('\n').map_or(rest.len(), |n| n + 1);
                } else {
                    break;
                }
            }
            at
        };
        let open = skip_trivia(f.angles.end());
        if src.rest(open).starts_with('(') {
            let at = skip_trivia(last.ty.span.end());
            if src.rest(at).starts_with(')') {
                return Span::new(open, at + 1);
            }
        }
        first.name.span.to(last.ty.span)
    }

    /// Reports a missing `main`, or one that takes anything but nothing or one `[string]`, or
    /// that returns a value. A `main` rejected as defined twice is not missing, and a type in
    /// its signature that did not resolve is not wrong: each error is reported already.
    ///
    /// Returns the `FuncId` of `main` when it returns `unit | E`.
    fn check_main(
        &mut self,
        declared: &[(&ast::Function, SelfType)],
        broken: &[ast::Broken],
        mode: tir::CompileMode,
        has_broken_test_attr: bool,
    ) -> Option<tir::FuncId> {
        let has_test = self.signatures[..self.prelude.funcs]
            .iter()
            .any(|sig| sig.facts.test.is_some())
            || broken.iter().any(|item| item.has_test)
            || has_broken_test_attr;
        match self.names.function(Symbol::intern("main")) {
            None => {
                let needed = match mode {
                    tir::CompileMode::Program => true,
                    tir::CompileMode::Check => !has_test,
                    tir::CompileMode::Test | tir::CompileMode::Verify => false,
                };
                if needed {
                    self.error(DiagnosticKind::NoMain);
                }
                None
            }
            Some(Declared::Poisoned(_)) => None,
            Some(Declared::Known(id)) => {
                let main = declared[id.0].0;
                if !main.type_params.is_empty() {
                    self.main_type_params(main);
                    return None;
                }
                let Signature { params, ret, .. } = &self.signatures[id.0];
                if params.iter().any(Option::is_none) || ret.is_none() {
                    return None;
                }
                let args = Some(Type::array(Type::STRING));
                let takes = params.is_empty() || *params == [args];
                let valid_ret = ret.is_some_and(|ty| {
                    ty == Type::UNIT || self.result_args(ty).is_some_and(|(ok, _)| ok == Type::UNIT)
                });
                if !takes || !valid_ret {
                    let at = if takes {
                        main.ret.as_ref().map_or(main.name.span, |ty| ty.span)
                    } else {
                        main.name.span
                    };
                    self.error(DiagnosticKind::MainSignature {
                        at,
                        form: MainForm::Signature { ret_wrong: takes },
                    });
                    None
                } else if *ret != Some(Type::UNIT) {
                    Some(id)
                } else {
                    None
                }
            }
        }
    }

    /// `resolve`, and the applied names written in `ty`, each with its span.
    fn resolve_written(&mut self, ty: &ast::TypeExpr) -> (Option<Type>, Vec<(Type, Span)>) {
        self.written = Some(Vec::new());
        let resolved = self.resolve(ty).ok();
        (resolved, self.written.take().unwrap_or_default())
    }

    /// `Err`, reported at the name without its `?`, for an unknown type, and for type arguments
    /// that do not fit. The aliases in `ty` are replaced, within the limits of an alias: the depth
    /// of the type, and the size of the work that the outermost written type causes.
    fn resolve(&mut self, ty: &ast::TypeExpr) -> Result<Type, Reported> {
        let outermost = self.begin_written();
        let uses = self.aliases.uses;
        let resolved = self.resolve_type(ty);
        let resolved = self.alias_limits(ty, resolved, uses);
        if outermost {
            return self.end_written(ty, resolved);
        }
        resolved
    }

    /// `resolve` without the limits of aliases.
    fn resolve_type(&mut self, ty: &ast::TypeExpr) -> Result<Type, Reported> {
        let named = match &ty.kind {
            ast::TypeKind::Array(element) => Type::array(self.resolve(element)?),
            ast::TypeKind::Applied(applied) => {
                self.named_type(ty, applied.name, &applied.args, applied.angles)?
            }
            ast::TypeKind::Name(name) => self.named_type(ty, *name, &[], ty.span)?,
            ast::TypeKind::SelfType => match self.body.types.self_type {
                SelfType::Known(declared) => declared,
                SelfType::Failed => return Err(self.proof(ty.bare)), // proof: declaration
                SelfType::Absent => {
                    return Err(self.error(DiagnosticKind::SelfOutside { at: ty.bare }));
                }
            },
            ast::TypeKind::Member { base, name } => self.member_type(ty, base, name)?,
            ast::TypeKind::Any(interface) => self.resolve_any(interface)?,
            ast::TypeKind::Result { ok, errs } => self.result_type(ok, errs)?,
            ast::TypeKind::Function { params, ret } => {
                let mut param_tys = Vec::with_capacity(params.len());
                let mut modes = Vec::with_capacity(params.len());
                for param in params {
                    param_tys.push(self.resolve(&param.ty)?);
                    modes.push(param.mode);
                }
                let ret_ty = self.resolve(ret)?;
                Type::function(&param_tys, ret_ty, &modes)
            }
        };
        // Only an applied name or a result can be an instance that grows: a plain name has no
        // arguments. Arguments on a parameter or a built-in type are E0137, and no instance has
        // that type. Without `?`: the type that grows is the instance, not the optional of it.
        if let Some(written) = &mut self.written {
            match &ty.kind {
                ast::TypeKind::Applied(applied) => {
                    written.push((named, Span::new(ty.span.start(), applied.angles.end())));
                }
                ast::TypeKind::Result { .. } => written.push((named, ty.bare)),
                _ => {}
            }
        }
        Ok((0..ty.optional).fold(named, |ty, _| optional_of(ty)))
    }

    /// The prelude's `Result` enum id, when present and valid.
    pub(super) fn result_id(&self) -> Option<tir::EnumId> {
        match self.names.enum_id(Symbol::RESULT) {
            Some(Declared::Known(id)) => Some(id),
            _ => None,
        }
    }

    /// Whether `id` is the prelude's `Result` enum.
    pub(super) fn is_result(&self, id: tir::EnumId) -> bool {
        self.result_id() == Some(id)
    }

    /// The `(ok, err)` types when `ty` is an instance of the prelude's `Result`.
    pub(super) fn result_args(&self, ty: Type) -> Option<(Type, Type)> {
        let TypeKind::Enum(id, args) = ty.kind() else {
            return None;
        };
        if !self.is_result(id) {
            return None;
        }
        let &[ok, err] = args.get() else {
            return None;
        };
        Some((ok, err))
    }

    /// The type that one wrapper makes a `want`: the payload of `T?`, or the success of `T | E`.
    /// Where `want` is expected, a value of this type gets that wrapper (see `wrap_payload`).
    pub(super) fn one_layer(&self, want: Type) -> Option<Type> {
        one_layer_with(want, self.result_id())
    }

    /// `one_layer(want)` paired with the `Conversion` step that wraps it (`Wrap` or `Ok(want)`).
    pub(super) fn one_wrap(&self, want: Type) -> Option<(Type, any::Conversion)> {
        let payload = self.one_layer(want)?;
        let step = if matches!(want.kind(), TypeKind::Optional(_)) {
            any::Conversion::Wrap
        } else {
            any::Conversion::Ok(want)
        };
        Some((payload, step))
    }

    /// Resolves the target type inside `Conversion::Ok`, leaving other steps unchanged.
    pub(super) fn resolve_step(&self, step: any::Conversion) -> any::Conversion {
        match step {
            any::Conversion::Ok(want) => any::Conversion::Ok(self.table.resolve(want)),
            other => other,
        }
    }

    /// The number of leading optional or result wrapper layers on `ty`.
    pub(super) fn wrapper_depth(&self, mut ty: Type) -> usize {
        let mut depth = 0;
        loop {
            ty = self.table.resolve(ty);
            let Some(inner) = self.one_layer(ty) else {
                return depth;
            };
            depth += 1;
            ty = inner;
        }
    }

    /// `e`, a value of `one_layer(want)`, in the one wrapper that makes it a `want`: `Some` for an
    /// optional, `Ok` for a result.
    pub(super) fn wrap_payload(&self, e: tir::Expr, want: Type) -> tir::Expr {
        let TypeKind::Enum(id, _) = want.kind() else {
            return wrap(e, want);
        };
        if !self.is_result(id) {
            return wrap(e, want);
        }
        let (_, variant) = self
            .result_variant(Symbol::OK)
            .expect("a result type should come with the prelude's `Ok`");
        let span = e.span;
        let kind = tir::ExprKind::Variant {
            id,
            variant,
            args: vec![e],
        };
        tir::Expr::new(kind, want, span)
    }

    /// Makes a block of type `T` one of `ty`, the optional or the result of `T`, by wrapping its
    /// value. A block with no value is a `unit`: it gets a `unit` at `span` as its value first.
    pub(super) fn wrap_block(&self, block: &mut CheckedBlock, ty: Type, span: Span) {
        match block {
            Ok(block) => {
                let value = (block.value.take()).map_or_else(
                    || tir::Expr::new(tir::ExprKind::Unit, Type::UNIT, span),
                    |value| *value,
                );
                block.value = Some(Box::new(self.wrap_payload(value, ty)));
                block.ty = ty;
            }
            Err(poisoned) => poisoned.ty = Some(ty),
        }
    }

    /// Builds `Result<ok, err>` when the prelude's `Result` enum is available.
    pub(super) fn result_instance(&self, ok: Type, err: Type) -> Option<Type> {
        let id = self.result_id()?;
        Some(Type::intern(TypeKind::Enum(
            id,
            TypeArgs::intern(&[ok, err]),
        )))
    }

    /// Resolves `ty` in the error position of a result, giving bare `Error` the error-type help.
    fn resolve_error_side(&mut self, ty: &ast::TypeExpr) -> Result<Type, Reported> {
        if let ast::TypeKind::Name(name) = &ty.kind
            && let Resolved::Item(ItemId::Interface(id)) =
                self.meaning(*name, names::Site::new(Position::Type, false))
            && id == self.lang.error
        {
            self.deprecated_item(ty.bare, Resolved::Item(ItemId::Interface(id)));
            return Err(self.interface_as_type(id, name.to_string(), ty, ty.bare, true));
        }
        self.resolve(ty)
    }

    /// The prelude's `Result<ok, err>`, which `ok | err` writes. A chain with more than one error
    /// type is reported at its second `|`, and its parts are resolved for their own errors only.
    fn result_type(
        &mut self,
        ok: &ast::TypeExpr,
        errs: &[(ast::TypeExpr, Span)],
    ) -> Result<Type, Reported> {
        let ok_type = self.resolve(ok);
        let err_types: Vec<Result<Type, Reported>> = errs
            .iter()
            .map(|(err, _)| self.resolve_error_side(err))
            .collect();
        if let [_, (second, bar), ..] = errs {
            return Err(self.error(DiagnosticKind::OneErrorType {
                second: bar.to(second.span),
            }));
        }
        let (ok_type, err_type) = (ok_type?, err_types[0]?);
        let Some(id) = self.result_id() else {
            return Err(self.proof(ok.span)); // proof: missing prelude `Result`
        };
        self.reaches_prelude(id.0 >= self.prelude.enums, ok.span);
        let ty = Type::intern(TypeKind::Enum(id, TypeArgs::intern(&[ok_type, err_type])));
        let err_expr = &errs[0].0;
        self.bounded(
            self.enums[id.0].bounded,
            ty,
            &[ok.clone(), err_expr.clone()],
        )?;
        Ok(ty)
    }

    /// Resolves enum type arguments for `id`, marking `Result`'s error argument so a bare `Error`
    /// there receives the error-type help.
    fn enum_args(
        &mut self,
        id: tir::EnumId,
        ident: &ast::Ident,
        declared: &[Symbol],
        args: &[ast::TypeExpr],
        angles: Span,
    ) -> Result<TypeArgs, Reported> {
        if !self.is_result(id) || args.len() != 2 {
            return self.type_args(ident, declared, args, angles);
        }
        let ok = self.resolve(&args[0]);
        let err = self.resolve_error_side(&args[1]);
        Ok(TypeArgs::intern(&[ok?, err?]))
    }

    /// The type `name`, written in `ty` with the type arguments `args` in `angles`.
    fn named_type(
        &mut self,
        ty: &ast::TypeExpr,
        name: Symbol,
        args: &[ast::TypeExpr],
        angles: Span,
    ) -> Result<Type, Reported> {
        // Built only for `type_args`, which reads it when `args` do not fit: most names have
        // none, and their declarations take none.
        let ident = || ast::Ident {
            name,
            span: Span::new(ty.span.start(), ty.span.start() + name.as_str().len()),
        };
        // A type parameter or a built-in type is not generic.
        let plain = |c: &mut Self, ty| {
            if args.is_empty() {
                return Ok(ty);
            }
            c.type_args(&ident(), &[], args, angles).map(|_| ty)
        };
        let answer = if ident().span.in_prelude()
            && let Some(ty) = built_in_type(name.as_str())
        {
            Resolved::BuiltinType(ty)
        } else {
            self.meaning(name, names::Site::new(Position::Type, false))
        };
        self.deprecated_item(ident().span, answer);
        match answer {
            Resolved::TypeParam(i) => {
                let i =
                    u32::try_from(i).expect("a declaration should have fewer than 2^32 parameters");
                // The body of an alias names its parameters by place alone.
                let name = if self.body.types.alias.is_some() {
                    Symbol::intern("")
                } else {
                    name
                };
                plain(self, Type::intern(TypeKind::Param(name, i)))
            }
            Resolved::AssocType => match self.assoc_named(name, ident().span) {
                Named::Type(ty) => plain(self, ty),
                Named::Failed | Named::Unknown => Err(self.proof(ident().span)), // proof: declaration
            },
            // A broken name poisons every use, a built-in type's too. Its own error is reported,
            // and so are the errors of the arguments that the use writes.
            Resolved::Poisoned(_, reported) => {
                self.resolve_args(args);
                Err(self.poison_token(reported, ident().span))
            }
            Resolved::Item(ItemId::Alias(id)) => self.alias(id, ty, name, args, angles),
            Resolved::Item(ItemId::Interface(id)) => {
                Err(self.interface_as_type(id, name.to_string(), ty, ident().span, false))
            }
            Resolved::BuiltinType(named) => plain(self, named),
            Resolved::Item(ItemId::Struct(id)) => {
                self.reaches_prelude(id.0 >= self.prelude.structs, ident().span);
                self.note_struct_named(id, ty, ident().span);
                let list = if args.is_empty() && self.structs[id.0].type_params.is_empty() {
                    TypeArgs::NONE
                } else {
                    let declared = self.structs[id.0].type_params.clone();
                    self.type_args(&ident(), &declared, args, angles)?
                };
                let ty = Type::intern(TypeKind::Struct(id, list));
                self.bounded(self.structs[id.0].bounded, ty, args)?;
                Ok(ty)
            }
            Resolved::Item(ItemId::Enum(id)) => {
                self.reaches_prelude(id.0 >= self.prelude.enums, ident().span);
                self.note_enum_named(id, ty, ident().span);
                let list = if args.is_empty() && self.enums[id.0].type_params.is_empty() {
                    TypeArgs::NONE
                } else {
                    let declared = self.enums[id.0].type_params.clone();
                    self.enum_args(id, &ident(), &declared, args, angles)?
                };
                let ty = Type::intern(TypeKind::Enum(id, list));
                self.bounded(self.enums[id.0].bounded, ty, args)?;
                Ok(ty)
            }
            // `Option<T>` is `T?`: the prelude's declaration of it makes no enum.
            Resolved::OptionType => {
                let args = self.type_args(&ident(), &[Symbol::intern("T")], args, angles)?;
                Ok(optional_of(args.get()[0]))
            }
            _ => {
                let types =
                    ["i64", "u8", "f64", "bool", "char", "string"].map(|ty| (ty, Definition::Type));
                let classes = self.class_names();
                let enums = (self.names.enum_names()).map(|e| (e.as_str(), Definition::Enum));
                let interfaces =
                    (self.names.interface_names()).map(|i| (i.as_str(), Definition::Interface));
                let aliases = self.alias_candidates();
                let candidates = (types.into_iter().chain(classes).chain(enums))
                    .chain(interfaces)
                    .chain(aliases);
                Err(self.error(DiagnosticKind::UnknownType {
                    name: name.to_string(),
                    at: ident().span,
                    form: UnknownForm::Name {
                        suggestion: suggestion(name.as_str(), candidates),
                    },
                }))
            }
        }
    }

    /// Whether any type visible here can be move-only (a `NoCopy` struct exists or a `<T: NoCopy>`
    /// parameter is in scope).
    pub(super) fn may_have_move_only(&self) -> bool {
        self.holds_table.has_no_copy_structs || self.body.types.bounds.iter().any(|b| b.no_copy)
    }

    /// Checks that the applied type `ty` meets the bounds of its struct or enum, including
    /// implicit copy requirements on plain type parameters. `written` are its arguments as written.
    fn bounded(
        &mut self,
        bounded: bool,
        ty: Type,
        written: &[ast::TypeExpr],
    ) -> Result<(), Reported> {
        if written.is_empty() {
            return Ok(());
        }
        if !bounded && !self.holds_table.has_no_copy_structs && !self.has_no_copy_bounds {
            return Ok(());
        }
        // In an alias body, a type that names a parameter waits for each use of the alias.
        if self.body.types.alias.is_some() && ty.has_param() {
            return self.make_check(UseCheck::Applied(ty), Span::new(0, 0));
        }
        if !bounded && !self.may_have_move_only() {
            return Ok(());
        }
        self.check_applied(ty, written.iter().map(|arg| arg.span).collect())
    }

    /// `function`, except that a method of a block that failed has a failed `self` and is not
    /// checked: the block's own error says what is wrong.
    fn method_or_function(
        &mut self,
        f: &ast::Function,
        id: tir::FuncId,
        owner: SelfType,
    ) -> Option<tir::Function> {
        if owner == SelfType::Failed {
            return None;
        }
        self.function(f, id, owner.known())
    }

    /// Checks `f`'s body against its own signature, `id`. The function, unless its return type
    /// is `Error` or its body failed; an `Error` parameter still yields one, and `check` drops
    /// it for the error behind it.
    /// A method, of the class or enum `owner`, gets `self` as its first local.
    #[expect(
        clippy::too_many_lines,
        reason = "one pass over a function: its signature, locals, body and result"
    )]
    fn function(
        &mut self,
        f: &ast::Function,
        id: tir::FuncId,
        owner: Option<Type>,
    ) -> Option<tir::Function> {
        let sig = &self.signatures[id.0];
        let (name, param_types, ret) = (sig.name.clone(), sig.params.clone(), sig.ret);
        let anys = sig.anys.clone();
        let (conformance, prelude) = (sig.conformance, sig.span.in_prelude());
        let inlining = sig.facts.inlining;
        let test = sig.facts.test.clone();
        // The parameters of a method's owner: its class's, or its `extend` block's.
        let owner_params = sig.type_params.len() - sig.own;
        let ret_shown = sig.ret_shown.clone();
        let self_mode = sig.self_mode;
        let param_modes = sig.modes.clone();
        let mut fresh = Body {
            types: TypeScope {
                self_type: owner.map_or(SelfType::Absent, SelfType::Known),
                ..TypeScope::default()
            },
            state: BodyState {
                owner: Some(Owner::Func(id)),
                prelude,
                ret,
                ret_shown,
                self_mode,
                ..BodyState::default()
            },
            ..Body::default()
        };
        fresh.types.assoc = self.assoc_scope(id, owner);
        // The method's own bounds come after the places of its owner's parameters, which have none
        // when the class or enum is not bounded.
        let mut bounds = match sig.extension {
            Some(at) => self.extensions[at].bounds.clone(),
            None => self.owner_bounds(owner),
        };
        bounds.resize(owner_params, Bounds::default());
        bounds.extend(sig.bounds.iter().cloned());
        fresh.types.set_type_scope(&sig.type_params, bounds);
        let mut params = Vec::new();
        let (body, state) = self.with_body_table(fresh, |c| {
            // The signature's bounds name interfaces for this function. The bounds of a block's
            // parameters are named once, by the block (`record_block_bounds`).
            for place in owner_params..c.body.types.bounds.len() {
                for bound in c.body.types.bounds[place].list.clone() {
                    c.record(Used::Interface(bound.interface), bound.at);
                }
            }
            // So do the `any` types in its parameter and return types, each as written.
            for (interface, at) in anys {
                c.record(Used::Interface(interface), at);
            }
            c.body.state.scopes.push(FxHashMap::default());
            // `self` is a keyword, so it needs no binding: `ExprKind::SelfValue` reads local 0.
            // A `mut self` is a `mut` parameter in slot 0, passed by in-out pointer.
            let receiver = owner.map(|ty| {
                c.body.state.locals.push(tir::Local {
                    name: Some("self".into()),
                    ty,
                    mutable: self_mode.is_mut(),
                });
                tir::LocalId(0)
            });
            params = receiver
                .into_iter()
                .chain(f.params.iter().zip(param_types).map(|(p, ty)| {
                    if p.mode.is_mut() {
                        c.declare_mut_param(&p.name, ty)
                    } else if p.mode.is_move() {
                        c.declare(&p.name, ty, BindingKind::MoveParam, None)
                    } else {
                        c.declare(&p.name, ty, BindingKind::Param, None)
                    }
                }))
                .collect();
            // A `unit` function discards its body's value, so it expects none.
            let expected = match ret {
                None => Expectation::Poisoned,
                Some(Type::UNIT) => Expectation::None,
                Some(ret) => Expectation::Required(ret, c.returns()),
            };
            c.show_value(&f.body, ret);
            if ret == Some(Type::UNIT) {
                c.body.hints.flags.dropped = Some(f.body.span);
            }
            let mut body = c.block(&f.body, expected);
            if let (Some(Type::UNIT), Ok(checked)) = (ret, &body) {
                c.discard_tail(&f.body, checked);
            }
            if let Some(want) = ret
                && want != Type::UNIT
                && let Some(got) = block_type(&body)
                && got != want
                && got != Type::NEVER
                && got != Type::UNIT
                && (got.holds_infer() || got.has_assoc())
                && let Some(steps) = c.conversion_at(got, want, value_span(&f.body))
            {
                match &mut body {
                    Ok(done) => {
                        if let Some(value) = done.value.take() {
                            match c.apply(*value, &steps) {
                                Ok(mut converted) => {
                                    converted.ty = c.table.resolve(converted.ty);
                                    done.ty = converted.ty;
                                    done.value = Some(Box::new(converted));
                                }
                                Err(failed) => body = Err(failed),
                            }
                        } else {
                            done.ty = c.table.resolve(done.ty);
                        }
                    }
                    Err(failed) => {
                        failed.ty = failed.ty.map(|ty| c.table.resolve(ty));
                    }
                }
            }
            if let Some(want) = ret {
                c.any_block(&mut body, want, value_span(&f.body), c.returns());
            }
            if let Some(want) = ret
                && let Some(payload) = c.one_layer(want)
                && block_type(&body).map(|ty| c.resolved(ty)) == Some(payload)
            {
                // A `unit` body is a value of a `unit?` function only when it ends in one: a
                // valueless `if` is E0043, and an empty body or an `if` without an `else` gets
                // E0031, as an `i64?` body does. An `if` without an `else` lower down in the
                // value is E0043 (see `lift_block`). A `unit | E` body that reaches its end
                // succeeds.
                let valueless = (body.as_ref().ok())
                    .and_then(|block| block.value.as_deref())
                    .and_then(|e| c.valueless(e));
                let result = !matches!(want.kind(), TypeKind::Optional(_));
                if let Some((at, if_let)) = valueless {
                    body = Err(Poisoned::untyped(c.no_value(at, expr::no_else(if_let))));
                } else if payload != Type::UNIT
                    || result
                    || tail(&f.body).is_some_and(|e| !without_else(e))
                {
                    c.lift_block(&mut body, want, value_span(&f.body));
                }
            }
            c.pop_scope();
            if let Some(mut_self) = &f.mut_self {
                c.warn_unused_mut_self((id, f.name.name), mut_self);
            }
            // The value's mismatch runs before `with_table` tears down the table, so tail uses
            // report S9 conflicts and suppress post-conflict cascades. `with_table` reports each
            // misfit left, so the one that mismatch uses is taken now.
            let misfit = (c.misfit_type(&body))
                .filter(|&found| ret.is_some_and(|ret| ret != Type::UNIT && ret != found));
            if misfit.is_some() {
                c.settle_misfit(&body);
            }
            let raw_got = body
                .as_ref()
                .ok()
                .and_then(|b| b.value.as_deref())
                .and_then(|v| c.raw_expr_type(v));
            let got = block_type(&body).or(misfit).map(|ty| c.resolved(ty));
            match (ret, got) {
                (Some(want), Some(got))
                    if want != Type::UNIT && got != Type::NEVER && got != want =>
                {
                    if got == Type::UNIT {
                        let end = f.body.span.end();
                        let value = body.as_ref().ok().and_then(|b| b.value.as_deref());
                        let tail = tail(&f.body).map(|e| {
                            (
                                e.span,
                                c.no_value_cause(e, value, (Type::UNIT, Some(want)), false),
                            )
                        });
                        c.diagnostics.error(DiagnosticKind::BodyHasNoValue {
                            function: f.name.name.to_string(),
                            want: c.type_name(want),
                            at: Span::new(end - 1, end),
                            tail,
                        });
                    } else if c
                        .try_report_use_conflict(value_span(&f.body), raw_got, None, got, want)
                        .is_none()
                    {
                        let origin = Origin::Returns {
                            function: Origin::id(id.0),
                        };
                        let shown = c.shown_against(got, want);
                        let d = c.mismatch(value_span(&f.body), tail(&f.body), want, shown, origin);
                        if got.holds_infer() {
                            c.table.poison(got);
                        }
                        c.diagnostics.error(d);
                    }
                }
                _ => {}
            }
            ret.and_then(|_| body.ok())
        });
        let type_params = state
            .types
            .type_params
            .iter()
            .map(Symbol::to_string)
            .collect();
        let cover_header = (!prelude).then(|| {
            let raw = Span::new(f.span.start(), f.body.span.start());
            let trimmed = self.source.text(raw).trim_end().len();
            Span::new(raw.start(), raw.start() + trimmed)
        });
        let cover_body = (!prelude).then_some(f.body.span);
        let body = body?;
        let needs_move_check = self_mode.is_move()
            || param_modes.iter().any(|m| m.is_move())
            || self.holds_table.has_no_copy_structs
            || state.types.bounds.iter().any(|b| b.no_copy)
            || tir::block_has_move(&body);
        let mut move_params = Vec::with_capacity(params.len());
        if owner.is_some() {
            move_params.push(self_mode.is_move());
        }
        move_params.extend(param_modes.iter().map(|m| m.is_move()));
        let func = tir::Function {
            name,
            span: f.name.span,
            owner,
            conformance,
            method: owner.map(|_| f.name.name.to_string()),
            type_params,
            owner_params,
            prelude,
            inlining,
            test,
            cover_entry: None,
            cover_header,
            cover_body,
            params,
            ret: ret?,
            locals: state.state.locals,
            body,
            needs_move_check,
            move_params,
            env: Vec::new(),
            is_closure: false,
        };
        if func.needs_move_check {
            let saved_bounds = std::mem::replace(&mut self.body.types.bounds, state.types.bounds);
            let saved_memos = std::mem::replace(&mut self.body.memos, state.memos);
            self.check_moves(
                id,
                &func,
                f,
                &param_modes,
                self_mode,
                &state.state.for_iter_sources,
            );
            self.body.memos = saved_memos;
            self.body.types.bounds = saved_bounds;
        }
        Some(func)
    }

    /// The bounds of the type parameters of the class or enum `owner`, a method's `self`; empty
    /// for a function, and when none is bounded.
    fn owner_bounds(&self, owner: Option<Type>) -> Vec<Bounds> {
        match owner.map(Type::kind) {
            Some(TypeKind::Struct(id, _)) => self.structs[id.0].bounds.clone(),
            Some(TypeKind::Enum(id, _)) => self.enums[id.0].bounds.clone(),
            _ => Vec::new(),
        }
    }

    /// The structs, as candidates for a name.
    fn class_names(&self) -> impl Iterator<Item = (&str, Definition)> {
        (self.names.struct_names()).map(|s| (s.as_str(), Definition::Struct))
    }

    /// The variant `name`, at `span`, written without its enum: `None` when a binding or an item
    /// takes the name, or no enum has such a variant. Returns the unique `(EnumId, variant)` when
    /// one enum declares the variant.
    fn bare_variant(
        &self,
        name: Symbol,
        span: Span,
    ) -> Option<(Diagnostic, Option<(tir::EnumId, usize)>)> {
        let item = self
            .body
            .state
            .scopes
            .iter()
            .any(|scope| scope.contains_key(&name))
            || self.names.struct_id(name).is_some()
            || self.names.function(name).is_some()
            || self.names.enum_id(name).is_some()
            || self.names.interface(name).is_some()
            || self.names.alias(name).is_some()
            || self.names.constant(name).is_some();
        if item {
            return None;
        }
        let ids = self.variant_of(name);
        if ids.is_empty() {
            return None;
        }
        let only = (ids.len() == 1).then(|| ids[0]);
        let enums: Vec<String> = ids
            .iter()
            .map(|&(id, _)| self.enums[id.0].name.name.to_string())
            .collect();
        let at_start = self.starts_break_value(span);
        let labelled = enums
            .iter()
            .filter(|e| at_start && self.is_open_label(e))
            .cloned()
            .collect();
        let diagnostic = DiagnosticKind::BareVariant {
            name: name.to_string(),
            enums,
            labelled,
            in_constant: self.body.state.in_constant.is_some(),
            at: span,
        }
        .into();
        Some((diagnostic, only))
    }

    /// Whether `at` starts the value of an unlabeled `break`. A fix that writes a name from `at`
    /// on, a parenthesized name's span included, must not write an open loop label there.
    pub(super) fn starts_break_value(&self, at: Span) -> bool {
        self.body.hints.flags.break_start == Some(at.start())
    }

    /// Whether `name` is an open loop label. After an unlabeled `break`, the parser reads it as
    /// the `break`'s label, so a fix does not write it where the value starts.
    pub(super) fn is_open_label(&self, name: &str) -> bool {
        self.open_labels().any(|l| l.name.as_str() == name)
    }

    /// "cannot find binding `name`", offering the closest binding of any open scope, and of any
    /// open loop label right after an unlabeled `break`. A type's name, built in or a class's or
    /// an enum's, is in scope, but as a type: that is reported instead. So is a function's name.
    /// Reports the error, and gives its token.
    fn not_found(&mut self, name: Symbol, span: Span) -> Reported {
        let site = names::Site::value(true);
        if let Some(wrong) = self.wrong_kind(name, span, site, self.meaning(name, site)) {
            return self.error(wrong);
        }
        let at_start = self.starts_break_value(span);
        let bindings = self
            .body
            .state
            .scopes
            .iter()
            .flat_map(|scope| scope.keys())
            .map(|binding| (binding.as_str(), Definition::Binding))
            .filter(|(binding, _)| !(at_start && self.is_open_label(binding)));
        let labels = self
            .open_labels()
            .filter(|_| {
                self.body
                    .hints
                    .flags
                    .label_typo
                    .is_some_and(|(at, _)| at == span)
            })
            .map(|label| (label.name.as_str(), Definition::LoopLabel));
        let suggestion = suggestion(name.as_str(), bindings.chain(labels));
        let meant = (suggestion.as_ref())
            .filter(|found| found.kind == Definition::LoopLabel)
            .map(|found| found.name.clone());
        let wrap = match (&meant, self.body.hints.flags.label_typo) {
            (Some(_), Some((_, start))) => self.wrap_break(span, start),
            _ => None,
        };
        let reported = self.error(DiagnosticKind::BindingNotFound {
            name: name.to_string(),
            at: span,
            suggestion,
            wrap,
        });
        if let Some(meant) = meant {
            // Only a bare name after `break` offers a loop label: a misspelled loop label is one
            // mistake, which neither the loop label's warning nor its loop's type reports again.
            self.break_meant(&meant, reported);
        }
        reported
    }

    /// `break_start`, the start of the `break` whose label is at `label`, when the label ends the
    /// head of an `if`, an `else if`, an `if let` or a `match`: a `{` follows it on its line. The
    /// parser then takes the `{` as the value of the `break`, so a fix of the label must wrap the
    /// `break` in parentheses.
    pub(super) fn wrap_break(&self, label: Span, break_start: usize) -> Option<usize> {
        // The lexer skips these characters between two tokens of a line.
        self.source
            .rest(label.end())
            .trim_start_matches([' ', '\t', '\r'])
            .starts_with('{')
            .then_some(break_start)
    }

    /// Whether `e` is a call of a conversion that can fail: `u8(...)`, `char(...)`, or `i64(...)`,
    /// which can fail only from an `f64`, the one argument that makes it an optional. A call of an
    /// alias of one of these types is one too.
    fn can_fail(&self, e: &ast::Expr) -> bool {
        let ast::ExprKind::Call { callee, .. } = &e.kind else {
            return false;
        };
        self.built_in_of(callee.name)
            .is_some_and(crate::number::can_fail_to)
    }

    fn is_hidden_struct(&self, id: tir::StructId) -> bool {
        self.structs
            .get(id.0)
            .is_some_and(|s| s.name.span.in_prelude() && s.name.name.as_str().starts_with('$'))
    }

    fn is_hidden_iterator(&self, ty: Type) -> bool {
        matches!(
            ty.kind(),
            TypeKind::Struct(id, args) if self.is_hidden_struct(id) && !args.get().is_empty()
        )
    }

    pub(super) fn same_iterator_name(
        &self,
        want: Type,
        got: Type,
        want_name: &str,
        got_name: &str,
    ) -> bool {
        want != got
            && self.is_hidden_iterator(want)
            && self.is_hidden_iterator(got)
            && want_name == got_name
    }

    fn type_name(&self, ty: Type) -> String {
        let is_hidden = |id: tir::StructId| self.is_hidden_struct(id);
        crate::types::format_shown_type(ty, &|head| self.head(head), &is_hidden)
    }

    fn holds_hidden_name(&self, ty: Type) -> bool {
        let is_hidden = |id: tir::StructId| self.is_hidden_struct(id);
        crate::types::holds_hidden_name(ty, &is_hidden)
    }

    /// Where the function `f` writes its return type, and the type as written, when it writes
    /// one.
    fn written_ret(&self, f: tir::FuncId) -> Option<(Span, String)> {
        let sig = &self.signatures[f.0];
        let shown = match &sig.ret_shown {
            Some(shown) => shown.to_string(),
            None => self.type_name(sig.ret?),
        };
        Some((sig.ret_span?, shown))
    }

    /// The name of `ty` as a program writes it, or `None` when a fix cannot write `ty`.
    /// Returns `None` for open or hole types, `never`, hidden `$` types, cut names, and names over
    /// `NAME_LIMIT`.
    fn whole_type_name(&self, ty: Type) -> Option<String> {
        if ty.holds_infer() || ty.holds_hole() || ty == Type::NEVER || self.holds_hidden_name(ty) {
            return None;
        }
        let mut name = String::new();
        let cut = write_type(&mut name, ty, |head| self.head(head));
        (!cut && name.len() <= crate::types::NAME_LIMIT).then_some(name)
    }

    /// The declared name of a class or an enum.
    fn head(&self, head: Head) -> &'static str {
        match head {
            Head::Struct(id) => self.structs[id.0].name.name.as_str(),
            Head::Enum(id) => self.enums[id.0].name.name.as_str(),
            Head::Interface(id) => self.interfaces[id.0].name.name.as_str(),
            Head::Assoc(interface, k) => self.interfaces[interface.0].assoc[k as usize]
                .name
                .name
                .as_str(),
            Head::Array => "[]",
            Head::String => "string",
        }
    }

    /// "expected `want`, found `got`" at `span`, where `source` is the expression found, when
    /// known. Between `u8`, `i64` and `char` it offers to convert `source`, unless that is an
    /// `if`: an `else if` is one, and `else u8(if ...)` does not parse. A conversion to `u8` or
    /// `char` gives an optional, so it is offered only where one is expected. `origin` is where
    /// `want` comes from.
    fn mismatch(
        &mut self,
        span: Span,
        source: Option<&ast::Expr>,
        want: Type,
        got: Type,
        origin: Origin,
    ) -> Diagnostic {
        let want = self.table.default_open(want);
        let got = self.table.default_open(got);
        let optional_unwrap = optional_unwrap(want, got, source.is_some_and(|e| self.can_fail(e)));
        let want_name = self.want_name(span, want);
        let got_name = self.type_name(got);
        let same_iterator_name = self.same_iterator_name(want, got, &want_name, &got_name);
        // A value two wrappers short, one of them `Ok`, gets the outer one written. Two `?`
        // layers keep the help of `layers` instead.
        let wrap = (self.one_layer(want))
            .filter(|&inner| self.one_layer(inner) == Some(got) && !beyond_one_layer(want, got))
            .zip(source)
            .map(|(_, e)| MismatchFix::Wrap {
                wrapper: if matches!(want.kind(), TypeKind::Optional(_)) {
                    "Some"
                } else {
                    "Ok"
                },
                value: e.span,
            });
        let pass_up = self
            .result_args(got)
            .filter(|&(ok, _)| ok == want || self.one_layer(want) == Some(ok))
            .filter(|_| self.would_pass_up(got))
            .map(|_| {
                let text = source.and_then(|e| {
                    let quoted = self.source.quote(e.span)?;
                    Some(if expr::postfix(e) {
                        format!("{quoted}?")
                    } else {
                        format!("({quoted})?")
                    })
                });
                MismatchFix::PassUp(text)
            });
        DiagnosticKind::Mismatch {
            want: Expected::Types(vec![want_name]),
            got: got_name,
            at: span,
            origin: self.origin_fact(origin),
            fix: crate::number::widening_conversion(want, got)
                .zip(source.filter(|e| {
                    !matches!(
                        e.kind,
                        ast::ExprKind::If { .. } | ast::ExprKind::Match { .. }
                    )
                }))
                .and_then(|(to, e)| {
                    format_conversion(self.source, to, e.span).map(MismatchFix::Convert)
                })
                .or(wrap)
                .or_else(|| self.wrap_in_closure_help(source, want, got))
                .or(pass_up),
            optional_unwrap,
            layers: beyond_one_layer(want, got),
            same_iterator_name,
        }
        .into()
    }
}

/// Unwrap help when `got` is `want?` and `want` is expected.
pub(super) fn optional_unwrap(want: Type, got: Type, conversion: bool) -> OptionalUnwrap {
    if matches!(got.kind(), TypeKind::Optional(p) if p == want) {
        if conversion {
            OptionalUnwrap::Conversion
        } else {
            OptionalUnwrap::Plain
        }
    } else {
        OptionalUnwrap::None
    }
}

/// `params` as the arguments of their own declaration: `<T, U>` as `Param`s.
fn own_args(params: &[Symbol]) -> TypeArgs {
    let list: Vec<Type> = (0..)
        .zip(params)
        .map(|(i, &name)| Type::intern(TypeKind::Param(name, i)))
        .collect();
    TypeArgs::intern(&list)
}

/// Formats a conversion call around the one-line operand text at `operand`.
pub(in crate::check) fn format_conversion(
    source: Source<'_>,
    to: &str,
    operand: Span,
) -> Option<String> {
    let text = source.quote(operand)?;
    Some(format!("{to}({text})"))
}

/// The type a built-in type name names.
pub(crate) fn built_in_type(name: &str) -> Option<Type> {
    if let Some(ty) = crate::number::active_by_name(name) {
        return Some(ty);
    }
    match name {
        "bool" => Some(Type::BOOL),
        "char" => Some(Type::CHAR),
        "string" => Some(Type::STRING),
        "unit" => Some(Type::UNIT),
        _ => None,
    }
}

/// Whether `name` is the second top-level item of its name that the program writes. `first` holds
/// the first item of each name. The prelude's item of a name that the program took is no
/// redeclaration.
fn redeclares(first: &FxHashMap<Symbol, (Span, Definition)>, name: &ast::Ident) -> bool {
    first.contains_key(&name.name) && !name.span.in_prelude()
}

/// `T` for a `T?`, else `ty`.
fn payload(ty: Type) -> Type {
    match ty.kind() {
        TypeKind::Optional(payload) => payload,
        _ => ty,
    }
}

/// The value that `e` gives: the tail of each block that ends in a value, through each such
/// block, and `e` itself for any other expression.
fn block_value(mut e: &ast::Expr) -> &ast::Expr {
    while let ast::ExprKind::Block(block) = &e.kind
        && let Some(value) = tail(block)
    {
        e = value;
    }
    e
}

/// The expression a block ends in, if it ends in one: its value. A jump is no value.
fn tail(block: &ast::Block) -> Option<&ast::Expr> {
    match block.stmts.last() {
        Some(ast::Stmt {
            kind: ast::StmtKind::Expr(e),
            ..
        }) if !e.is_jump() => Some(e),
        _ => None,
    }
}

/// Whether `e` is an `if` or an `if let` without an `else`.
fn without_else(e: &ast::Expr) -> bool {
    matches!(
        e.kind,
        ast::ExprKind::If {
            else_block: None,
            ..
        }
    )
}

/// Where a block's value comes from: its last statement, or the block itself when empty.
fn value_span(block: &ast::Block) -> Span {
    block.stmts.last().map_or(block.span, |s| s.span)
}

/// A `Block` expression of `stmts` then `value`, of type `ty`.
fn block_expr(stmts: Vec<tir::Stmt>, value: Option<tir::Expr>, ty: Type, span: Span) -> tir::Expr {
    let block = tir::Block {
        stmts,
        value: value.map(Box::new),
        ty,
    };
    tir::Expr::new(tir::ExprKind::Block(block), ty, span)
}

/// `ty?`: one more layer, also on an optional.
fn optional_of(ty: Type) -> Type {
    Type::optional(ty)
}

/// `ty` when it is an optional, else `ty?`: the type a `None` or a value beside `ty` takes.
fn as_optional(ty: Type) -> Type {
    match ty.kind() {
        TypeKind::Optional(_) => ty,
        _ => Type::optional(ty),
    }
}

/// Whether `ty` is `inner` with two or more `?` layers added: a conversion wraps one only.
fn beyond_one_layer(ty: Type, inner: Type) -> bool {
    let TypeKind::Optional(mut ty) = ty.kind() else {
        return false;
    };
    while let TypeKind::Optional(payload) = ty.kind() {
        if payload == inner {
            return true;
        }
        ty = payload;
    }
    false
}

/// The type that one wrapper makes a `want`: the payload of `T?`, or the success of `T | E` when
/// `result` is the prelude's `Result` enum id.
pub(super) fn one_layer_with(want: Type, result: Option<tir::EnumId>) -> Option<Type> {
    if let TypeKind::Optional(payload) = want.kind() {
        Some(payload)
    } else if let TypeKind::Enum(id, args) = want.kind()
        && result == Some(id)
    {
        args.get().first().copied()
    } else {
        None
    }
}

/// `e`, of type `T`, where its optional `ty` is expected.
fn wrap(e: tir::Expr, ty: Type) -> tir::Expr {
    let span = e.span;
    tir::Expr::new(tir::ExprKind::Wrap(Box::new(e)), ty, span)
}

/// The names of the free functions among the prelude's `items`.
pub(crate) fn prelude_function_names<'a>(
    items: impl IntoIterator<Item = &'a ast::Item>,
) -> FxHashSet<Symbol> {
    items
        .into_iter()
        .filter_map(|item| match item {
            ast::Item::Function(f) => Some(f.name.name),
            _ => None,
        })
        .collect()
}

/// Whether `ty` is a plain reference to the name `NoCopy`.
fn is_no_copy_name(ty: &ast::TypeExpr) -> bool {
    ty.optional == 0 && matches!(&ty.kind, ast::TypeKind::Name(n) if n.as_str() == "NoCopy")
}

/// Whether any type parameter in `params` writes a `NoCopy` bound.
fn type_params_have_no_copy(params: &[ast::TypeParam]) -> bool {
    params.iter().any(|p| p.bounds.iter().any(is_no_copy_name))
}

/// `kind` is the second definition's; `first` is the earlier one.
fn defined_twice(kind: Definition, name: &ast::Ident, first: Earlier) -> DiagnosticKind {
    defined_twice_help(kind, name, first, None)
}

/// `defined_twice` with optional rule-specific help.
fn defined_twice_help(
    kind: Definition,
    name: &ast::Ident,
    first: Earlier,
    help: Option<crate::diagnostic::DefinedTwiceHelp>,
) -> DiagnosticKind {
    DiagnosticKind::DefinedTwice {
        kind,
        name: name.name.to_string(),
        at: name.span,
        first,
        help,
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) mod tests;
