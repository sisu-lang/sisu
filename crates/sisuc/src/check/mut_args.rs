//! `mut` arguments: the place, its type, the overlap of two places, and the call's desugaring
//! (ADR 0043).

use std::borrow::Borrow;
use std::fmt;
use std::hash::{Hash, Hasher};

use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};

use super::expr::{fits, local};
use super::generic::mark;
use super::place::{Chain, Change, CheckedPlace, Path, PathStep, build, place_root};
use super::reports::Reported;
use super::{Checked, Checker, Expectation, Poisoned, SelfType, block_expr, type_of};
use crate::ast;
use crate::diagnostic::{
    ChainForm, ChainLabel, DiagnosticKind, Immutable, MissingFix, NotMutForm, NotPlace,
    ReceiverForm, SliceOf,
};
use crate::parser::{is_place, is_range_target};
use crate::source::Span;
use crate::symbol::Symbol;
use crate::tir::{self, ExprKind, LocalId, Type, TypeArgs, TypeKind};

#[cfg(test)]
thread_local! {
    /// How many steps of a `mut` place's path the overlap check has hashed or compared on this
    /// thread: the work of `twice`.
    pub(super) static MUT_KEY_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many deferred `mut` argument checks and `Int`-fallback steps have run on this thread.
    pub(super) static DEFERRED_CHECK_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Counts one step that `twice` hashes or compares.
fn tick() {
    #[cfg(test)]
    MUT_KEY_STEPS.set(MUT_KEY_STEPS.get() + 1);
}

/// Whether the argument `arg` is a `mut` argument that the call checks as a place. A labeled one
/// is E0055 already, and is checked as a value.
pub(super) fn marked(arg: &ast::Arg) -> bool {
    arg.mut_keyword.is_some() && arg.label.is_none()
}

/// The `mut` flags and the parameter names that a call of `args` keeps of its callee's, for its
/// `MutSite`. Only a callee with a `mut` parameter, or a call with a `mut` argument, pays for
/// a site: the others get nothing.
pub(super) fn site_of(
    modes: &[ast::ParamMode],
    names: &[ast::Ident],
    args: &[ast::Arg],
) -> (Vec<bool>, Vec<ast::Ident>) {
    let has_mut = modes.iter().any(|m| m.is_mut());
    if !has_mut && !args.iter().any(|arg| arg.mut_keyword.is_some()) {
        return (Vec::new(), Vec::new());
    }
    (
        if has_mut {
            modes.iter().map(|m| m.is_mut()).collect()
        } else {
            Vec::new()
        },
        names.to_vec(),
    )
}

/// What a call path knows of its callee, for the reports about its `mut` arguments.
pub(super) struct MutSite<'a> {
    /// The callee as an error names it.
    pub(super) callee: &'a str,
    /// Whether each parameter is `mut`.
    pub(super) muts: &'a [bool],
    /// The name of each parameter. A site that has a `mut` parameter, or a call with a `mut`
    /// argument, always has them all (`site_of`), so a `mut` position has its name.
    pub(super) names: &'a [ast::Ident],
}

/// A `mut` argument that checked, until its call takes it (`Checker::take_mut_parts`).
pub(super) struct MutPart {
    path: Path,
    /// The local that stands for the argument in the call.
    temp: LocalId,
    ty: Type,
    /// The place as written.
    span: Span,
    /// Span of the argument including its `mut` keyword when written.
    arg_span: Span,
    /// The name at the root of the place as written, when it is a name.
    root: Option<Symbol>,
    /// True when this part is the receiver of a `?.` `mut self` call.
    safe: bool,
}

/// The types of the place of a `mut` argument, for E0170.
pub(super) struct PlaceShape {
    /// The type that the place stores.
    pub(super) write: Type,
    /// The type that the place reads as: a `?.` of its root field makes it an optional.
    pub(super) read: Type,
    chain: Option<Chain>,
    /// The pre-resolution type of the place, used for `UsesDisagree` conflict reporting.
    pub(super) raw_ty: Option<Type>,
}

/// A deferred `mut` argument check waiting on an open associated type.
pub(super) struct DeferredMutArg {
    pub(super) arg_span: Span,
    pub(super) param_name: Option<Symbol>,
    pub(super) param_declared: Option<Span>,
    pub(super) position: usize,
    pub(super) callee: Box<str>,
    /// `[want, write]`.
    pub(super) tys: [Type; 2],
    pub(super) read: Type,
    pub(super) declared_as: Type,
    pub(super) raw_ty: Option<Type>,
    pub(super) pending: super::infer::PendingWatches,
}

impl DeferredMutArg {
    pub(super) fn from_site(
        arg_span: Span,
        (write, read, raw_ty): (Type, Type, Option<Type>),
        (want, declared_as): (Type, Type),
        (site, at): (&MutSite<'_>, usize),
        pending: super::infer::PendingWatches,
    ) -> Self {
        let param_name = site.names.get(at).map(|n| n.name);
        let param_declared = site
            .names
            .get(at)
            .map(|n| n.span)
            .filter(|span| !span.in_prelude());
        Self {
            arg_span,
            param_name,
            param_declared,
            position: at + 1,
            callee: Box::from(site.callee),
            tys: [want, write],
            read,
            declared_as,
            raw_ty,
            pending,
        }
    }
}

/// The `mut` arguments of a call that checked.
#[derive(Default)]
pub(super) struct MutParts {
    /// The parts of the arguments that have `mut`, each with its key, in argument order.
    marked: Vec<(MutPart, MutPlaceKey)>,
    /// What the check of each argument at a `mut` parameter that has no `mut` found, by its place
    /// among the arguments, in argument order. A value that is no place is not here.
    unmarked: Vec<(usize, MarkCheck)>,
    /// The `mut self` method that the call runs, when the first of `marked` is its receiver.
    receiver: Option<Symbol>,
    /// That method, when the call names one and not a requirement: E0171 at its receiver exists
    /// only because it takes `mut self`.
    func: Option<tir::FuncId>,
}

/// What `marks` keeps of a place that an argument names.
pub(super) struct Kept {
    key: MutPlaceKey,
    /// The type that the place stores, when it is known.
    ty: Option<Type>,
    /// Whether the place goes through `?.`.
    chain: bool,
}

/// What the one check of an argument at a `mut` parameter, with no `mut` on it, found.
pub(super) enum MarkCheck {
    /// A place that can change.
    Place(Kept),
    /// Why a place that the argument names cannot be passed `mut`, and what is kept of it when it
    /// has a path.
    NotPlace(NotPlace, Option<Kept>),
    /// A place with an error in it, which reported itself.
    Failed,
}

/// A callee as the reports about the `mut` markers of its arguments name it.
#[derive(Clone, Copy)]
pub(super) enum Callee<'a> {
    /// A function or method of the program or the prelude: the parameter names it has.
    Written(&'a MutSite<'a>),
    /// A built-in, by the name that the call writes: `print`, `xs.push`.
    Unnamed(&'a dyn fmt::Display),
    /// An accepted `wrapping:` integer conversion, which refuses `mut` even though it is labeled.
    Wrapping(&'a dyn fmt::Display),
    /// A constructor, written `shown`: a class's, or a variant's when `class` is false. Its
    /// arguments carry a label when `labeled`.
    Construct {
        shown: &'a dyn fmt::Display,
        labeled: bool,
    },
}

/// The root of a `mut` place.
#[derive(Clone, Copy, Debug)]
pub(super) enum RootKey {
    Local(LocalId),
}

/// One step of a `mut` place's path: a field, or an index. `Unknown` is an index that a call can
/// change, or one that is not a literal or a local.
#[derive(Clone, Copy, Debug)]
pub(super) enum Step {
    Field(usize),
    Literal(i128),
    /// A `let` local or a plain parameter, which no argument can change.
    Local(LocalId),
    Some,
    Unknown,
}

// `twice` gives an `Unknown` step a fresh id and never looks it up, so these stay reflexive. Each
// hash and each compare is one counted step.
impl Hash for RootKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        tick();
        let RootKey::Local(id) = self;
        id.hash(state);
    }
}

impl PartialEq for RootKey {
    fn eq(&self, other: &Self) -> bool {
        tick();
        let (RootKey::Local(a), RootKey::Local(b)) = (self, other);
        a == b
    }
}

impl Eq for RootKey {}

impl Hash for Step {
    fn hash<H: Hasher>(&self, state: &mut H) {
        tick();
        std::mem::discriminant(self).hash(state);
        match self {
            Step::Field(index) => index.hash(state),
            Step::Literal(n) => n.hash(state),
            Step::Local(id) => id.hash(state),
            Step::Some | Step::Unknown => {}
        }
    }
}

impl PartialEq for Step {
    fn eq(&self, other: &Self) -> bool {
        tick();
        match (self, other) {
            (Step::Field(a), Step::Field(b)) => a == b,
            (Step::Literal(a), Step::Literal(b)) => a == b,
            (Step::Local(a), Step::Local(b)) => a == b,
            (Step::Some, Step::Some) | (Step::Unknown, Step::Unknown) => true,
            _ => false,
        }
    }
}

impl Eq for Step {}

/// The place of a `mut` argument as the overlap check sees it: its root and each step of the
/// path.
pub(super) struct MutPlaceKey {
    root: RootKey,
    steps: Vec<Step>,
}

/// How two `mut` places relate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Overlap {
    /// The same place.
    Same,
    /// One holds the other.
    Inside,
}

/// The first earlier key that each key meets, as `(earlier, later, how)`: one at most for each
/// later key.
///
/// The work is linear in the length of the paths: each prefix gets an id from a map that is keyed
/// by the id of its parent and its step, so a path of length L costs L lookups.
pub(super) fn twice<K: Borrow<MutPlaceKey>>(keys: &[K]) -> Vec<(usize, usize, Overlap)> {
    // Sized up front, so that growing a map never hashes its keys again.
    let total: usize = keys.iter().map(|k| k.borrow().steps.len()).sum();
    let mut roots: FxHashMap<RootKey, usize> =
        FxHashMap::with_capacity_and_hasher(keys.len(), FxBuildHasher);
    let mut steps: FxHashMap<(usize, Step), usize> =
        FxHashMap::with_capacity_and_hasher(total, FxBuildHasher);
    // The first key of each full id, and of each proper prefix that its key holds.
    let mut whole: FxHashMap<usize, usize> = FxHashMap::default();
    let mut held: FxHashMap<usize, usize> = FxHashMap::default();
    let mut next = 0;
    let mut fresh = || {
        next += 1;
        next
    };
    let mut found = Vec::new();
    for (later, key) in keys.iter().enumerate() {
        let key = key.borrow();
        let mut id = *roots.entry(key.root).or_insert_with(&mut fresh);
        let mut prefixes = vec![id];
        for &step in &key.steps {
            id = match step {
                Step::Unknown => fresh(),
                step => *steps.entry((id, step)).or_insert_with(&mut fresh),
            };
            prefixes.push(id);
        }
        let length = key.steps.len();
        let inside = &prefixes[..length];
        let earlier = [
            whole.get(&id).map(|&i| (i, Overlap::Same)),
            held.get(&id).map(|&i| (i, Overlap::Inside)),
        ]
        .into_iter()
        .flatten()
        .chain(
            inside
                .iter()
                .filter_map(|p| whole.get(p).map(|&i| (i, Overlap::Inside))),
        )
        .min_by_key(|&(i, _)| i);
        if let Some((first, how)) = earlier {
            found.push((first, later, how));
        }
        whole.entry(id).or_insert(later);
        for &p in inside {
            held.entry(p).or_insert(later);
        }
    }
    found
}

impl PlaceShape {
    /// Whether the place stores `ty`.
    pub(super) fn writes(&self, ty: Type) -> bool {
        self.write == ty
    }

    /// Whether the place goes through `?.`.
    pub(super) fn has_chain(&self) -> bool {
        self.chain.is_some()
    }
}

impl CheckedPlace {
    /// The types of the place, which stores `write`.
    fn shape(&mut self, write: Type) -> PlaceShape {
        PlaceShape {
            write,
            read: self.value_ty().unwrap_or(write),
            chain: self.chain.take(),
            raw_ty: self.raw_ty,
        }
    }
}

impl Checker<'_> {
    /// Stamps the root of each `mut` argument of `args` as written, for every call: a `mut`
    /// argument counts as a write whatever the call then gets wrong. A call that fails to resolve
    /// checks its arguments as values, so this runs before it, and W0002 does not warn on the
    /// local as the cascade of the call's error.
    pub(super) fn stamp_marked(&mut self, args: &[ast::Arg]) {
        for arg in args.iter().filter(|arg| arg.mut_keyword.is_some()) {
            self.body.memos.mut_values.insert(arg.value.span);
            self.stamp_push(&arg.value);
            self.copy_written(&arg.value, arg.value.span, false);
        }
    }

    /// Stamps each argument of `args` at a `mut` parameter of `muts`, for every call whose callee
    /// is known. A value at a `mut` parameter gets the help of a place. A call that fails early
    /// checks its arguments as values, so this runs before the call tests the count and the types.
    /// `muts` can be shorter than `args`, when the count is wrong.
    pub(super) fn stamp_mut_params(
        args: &[ast::Arg],
        modes: &[ast::ParamMode],
        mut_values: &mut FxHashSet<Span>,
    ) {
        for (arg, _) in args.iter().zip(modes).filter(|&(_, m)| m.is_mut()) {
            mut_values.insert(arg.value.span);
        }
    }

    /// The place that the `mut` argument `arg` names: a `let mut` local or `mut` parameter, a
    /// `mut` field of a class object, or an element of one. Why it is none otherwise, with no
    /// report: the caller reports E0169. The range index of a slice comes first. The place
    /// stamps its root binding as written, so a local that is passed `mut` counts as assigned.
    /// A `?.` along the path is a place (ADR 0037), and `chain` records it. A place that cannot
    /// change gives its key too, when it has a path.
    pub(super) fn mut_place(
        &mut self,
        arg: &ast::Expr,
    ) -> Result<CheckedPlace, (NotPlace, Option<Kept>)> {
        if is_range_target(arg) {
            // As a `push` onto a range does: the bound alone is reported, with no warning that
            // the root is never reassigned.
            self.stamp_push(arg);
            let (ty, failed) = self.checked_alone(arg);
            if failed.is_some() {
                return Ok(CheckedPlace::failed(failed));
            }
            let slice = if ty == Some(Type::STRING) {
                SliceOf::String
            } else {
                SliceOf::Array
            };
            return Err((NotPlace::Range(slice), None));
        }
        if matches!(arg.kind, ast::ExprKind::SelfValue) {
            // Outside a method there is no `self` to pass: E0041 says so.
            if self.body.types.self_type == SelfType::Absent {
                let (_, failed) = self.checked_alone(arg);
                return Ok(CheckedPlace::failed(failed));
            }
            // A `mut self` is a place: its write goes back through slot 0.
            if self.body.state.self_mode.is_mut() {
                return Ok(self.place(arg.span, arg, Change::MutArg));
            }
            if self.body.state.self_mode.is_move() {
                let declared = match self.body.state.owner {
                    Some(super::unused_names::Owner::Func(func)) => self.signatures[func.0]
                        .self_span
                        .unwrap_or(self.signatures[func.0].span),
                    _ => arg.span,
                };
                return Err((NotPlace::Immutable(Immutable::MoveSelf { declared }), None));
            }
            let take = self.self_take();
            return Err((NotPlace::SelfValue(take), None));
        }
        let root = place_root(arg);
        if let ast::ExprKind::Name(name) = root.kind
            && self.lookup(name).is_none()
            && self.names.constant(name).is_none()
            && self.is_function(name)
        {
            if matches!(self.names.function(name), Some(super::Declared::Known(_)))
                && matches!(
                    self.meaning(name, super::names::Site::value(false)),
                    super::names::Resolved::Item(super::names::ItemId::Function(_))
                )
            {
                self.checked_alone(arg);
                return Err((NotPlace::Temporary, None));
            }
            // A non-`fn` built-in or poisoned function keeps its own error.
            let (_, failed) = self.checked_alone(arg);
            let failed = failed.or_else(|| self.use_poison(name, root.span));
            return Ok(CheckedPlace::failed(failed));
        }
        if !is_place(arg) {
            // A value that is not a place is never one: E0169 does not depend on its type or its
            // errors. The value is checked for its own mistakes first, and they stay.
            self.checked_alone(arg);
            return Err((NotPlace::Temporary, None));
        }
        let mut place = self.place(arg.span, arg, Change::MutArg);
        // A part of a value that a call gives is lost after the call.
        if place.temporary.is_some() {
            return Err((NotPlace::Temporary, None));
        }
        if let Some(cause) = place.refused.take() {
            let kept = place.path.as_ref().map(|path| Kept {
                key: self.mut_key(path),
                ty: place.ty,
                chain: place.guard.is_some(),
            });
            return Err((NotPlace::Immutable(cause), kept));
        }
        if place.guard.is_some() {
            place.chain = Some(Chain {
                name: self.chain_head(arg),
            });
        }
        Ok(place)
    }

    /// The type of the expression `arg`, checked on its own for its own mistakes, and the token
    /// of its failure, when it failed. The range arm uses both. The `get` of a string uses only
    /// the token.
    /// The function, `self` and temporary arms use only the check: the function and `self` arms
    /// report its errors alone, and the temporary arm adds E0169.
    ///
    /// It failed when it reported an error. It failed too when its type is unknown and an error
    /// was reported before it: its type comes from a local that failed. With no earlier error, an
    /// unknown type is no failure, so the report is made.
    /// A parse error counts as an earlier error: a use of an item that did not parse is untyped.
    /// The limit: a parse error anywhere in the file hides the E0032 of an untyped value that has
    /// no error, such as `[]` or `None`. This holds also for a parse error after the use. The
    /// E0032 comes back when the parse error is repaired.
    pub(super) fn checked_alone(&mut self, arg: &ast::Expr) -> (Option<Type>, Option<Reported>) {
        let errors = self.diagnostics.errors();
        let checked = self.expr(arg, Expectation::Poisoned);
        let ty = type_of(&checked);
        let earlier = errors > 0 || !self.parse_errors.is_empty();
        let failed = self.diagnostics.errors() > errors || ty.is_none() && earlier;
        let failed = failed.then(|| match checked {
            Err(poisoned) => poisoned.reported(),
            // An error inside a value that did not fail: the count holds it.
            Ok(_) => self.proof(arg.span), // proof: quiet reader
        });
        (ty, failed)
    }

    /// The text before the first `?.` of the place `e`, when it is on one line.
    /// An index above a `?.` is E0062 before this runs, so the walk stops at the first index.
    fn chain_head(&self, mut e: &ast::Expr) -> Option<String> {
        let mut head = e;
        loop {
            match &e.kind {
                ast::ExprKind::Field { base, safe, .. } => {
                    if *safe {
                        head = base;
                    }
                    e = base;
                }
                _ => {
                    return self
                        .one_line(head.span)
                        .then(|| self.source.text(head.span).to_string());
                }
            }
        }
    }

    /// The root binding whose declaration E0166 or E0169 names for the argument `e`.
    fn refused_name(&self, e: &ast::Expr) -> String {
        let root = place_root(e);
        match &root.kind {
            ast::ExprKind::Name(name) => name.to_string(),
            _ => self.source.text(root.span).to_string(),
        }
    }

    /// The place of the argument `arg`, which is passed `mut`, with E0169 reported when it is
    /// none. `Err` holds the token of the E0169, or of the part of the place that failed.
    fn mut_place_reported(&mut self, arg: &ast::Expr) -> Result<CheckedPlace, Reported> {
        match self.mut_place(arg) {
            Ok(place) if place.path.is_some() => Ok(place),
            // A part of it failed, and reported itself.
            Ok(place) => Err(place
                .reported
                .expect("a place with no path should have failed")),
            Err((cause, _)) => {
                let name = self.refused_name(arg);
                Err(self.error(DiagnosticKind::MutArgumentNotPlace {
                    at: arg.span,
                    name,
                    cause,
                }))
            }
        }
    }

    /// The type of the parameter, `want`, and the type of the place of a `mut` argument at `at`.
    /// `Err` holds the token of the error that left one of them with no type.
    fn mut_arg_types(
        &mut self,
        want: Option<Type>,
        place: &CheckedPlace,
        at: Span,
    ) -> Result<(Type, Type), Reported> {
        match (want, place.ty) {
            (Some(want), Some(have)) => Ok((want, have)),
            (_, None) => Err(place
                .reported
                .expect("a place with no type should have failed")),
            // A parameter with no type has the error of its declaration.
            (None, Some(_)) => {
                Err((place.reported).unwrap_or_else(|| self.proof(at))) // proof: declaration
            }
        }
    }

    /// Emits E0170 (`DiagnosticKind::MutArgumentType`), materializing names only on error.
    fn mut_argument_type_diag(
        &mut self,
        at: Span,
        (name, declared, position, callee): (Option<Symbol>, Option<Span>, usize, String),
        (found, want, declared_as): (Type, Type, Type),
        chain: Option<ChainForm>,
    ) -> Reported {
        let promotes = chain.is_none()
            && !matches!(found.kind(), TypeKind::Optional(_))
            && matches!(want.kind(), TypeKind::Optional(_))
            && want.without_optionals() == found;
        let d = DiagnosticKind::MutArgumentType {
            at,
            arg: self.source.text(at).to_string(),
            name: name.map(|n| n.to_string()),
            position,
            callee,
            found: self.type_name(found),
            want: self.type_name(want),
            declared,
            declared_as: self.type_name(declared_as),
            promotes,
            chain,
        };
        self.error(d)
    }

    /// Reports E0170 for the `mut` argument `arg` at place `at`, whose place has the types of
    /// `shape` and whose parameter has the type `want` once inference is done. `declared_as` is
    /// the parameter's type as it is declared. The proof of the report.
    pub(super) fn report_mut_type(
        &mut self,
        arg: &ast::Expr,
        shape: &PlaceShape,
        (site, at): (&MutSite<'_>, usize),
        (want, declared_as): (Type, Type),
    ) -> Reported {
        let name = site.names.get(at).map(|n| n.name);
        let declared = site
            .names
            .get(at)
            .map(|n| n.span)
            .filter(|span| !span.in_prelude());
        let shape_write = self.table.default_open(shape.write);
        let shape_read = self.table.default_open(shape.read);
        let want = self.table.default_open(want);
        let declared_as = self.table.default_open(declared_as);
        // A type that still names a parameter says nothing for a `?.` place, which no parameter
        // type fits: the place's own write type stands for the parameter's.
        let want = if shape.chain.is_some() && (want.has_param() || want.holds_hole()) {
            shape_write
        } else {
            want
        };
        let chain = shape.chain.as_ref().map(|chain| {
            let label = if want == shape_write && want == shape_read {
                ChainLabel::NoPlace {
                    head: chain.name.clone(),
                }
            } else if want == shape_write {
                ChainLabel::WriteType
            } else if want == shape_read {
                ChainLabel::WritesNone {
                    field: match &arg.kind {
                        ast::ExprKind::Field { name, .. } => name.name.to_string(),
                        _ => String::new(),
                    },
                }
            } else {
                ChainLabel::Other
            };
            let shown = self
                .one_line(arg.span)
                .then(|| self.source.text(arg.span).to_string());
            ChainForm { shown, label }
        });
        self.mut_argument_type_diag(
            arg.span,
            (name, declared, at + 1, site.callee.to_string()),
            (shape_read, want, declared_as),
            chain,
        )
    }

    /// The temp that stands for the `mut` argument `arg` in its call, and the part that the call
    /// takes with it, which goes to `parts`. The temp is the argument's value in the call.
    pub(super) fn mut_slot(
        &mut self,
        arg: &ast::Arg,
        place: CheckedPlace,
        parts: &mut MutParts,
    ) -> tir::Expr {
        let ty = place
            .ty
            .expect("a place that a `mut` argument takes should have a type");
        let path = place
            .path
            .expect("a place that a `mut` argument takes should have a path");
        let arg_span = arg
            .mut_keyword
            .map_or(arg.value.span, |kw| kw.to(arg.value.span));
        self.slot(&arg.value, arg_span, (path, ty), parts)
    }

    /// The temp that stands for the receiver `receiver` of a call of the `mut self` method
    /// `method`, and the call's parts. `func` is the method when the call names one. The
    /// receiver's place is `path` of type `ty`, and its part comes first. `safe` marks a `?.`
    /// receiver.
    pub(super) fn receiver_slot(
        &mut self,
        receiver: &ast::Expr,
        (method, func): (Symbol, Option<tir::FuncId>),
        path: Path,
        ty: Type,
        safe: bool,
    ) -> (tir::Expr, MutParts) {
        let mut parts = MutParts {
            receiver: Some(method),
            func,
            ..MutParts::default()
        };
        let temp = self.slot_inner(receiver, receiver.span, (path, ty), &mut parts, safe);
        (temp, parts)
    }

    /// The temp that stands for the place `path` of type `ty`, written `value`, in its call. The
    /// part that the call takes with it goes to `parts`.
    fn slot(
        &mut self,
        value: &ast::Expr,
        arg_span: Span,
        (path, ty): (Path, Type),
        parts: &mut MutParts,
    ) -> tir::Expr {
        self.slot_inner(value, arg_span, (path, ty), parts, false)
    }

    fn slot_inner(
        &mut self,
        value: &ast::Expr,
        arg_span: Span,
        (path, ty): (Path, Type),
        parts: &mut MutParts,
        safe: bool,
    ) -> tir::Expr {
        let key = self.mut_key(&path);
        let temp = self.fresh(ty);
        let span = value.span;
        let root = match place_root(value).kind {
            ast::ExprKind::Name(name) => Some(name),
            _ => None,
        };
        parts.marked.push((
            MutPart {
                path,
                temp,
                ty,
                span,
                arg_span,
                root,
                safe,
            },
            key,
        ));
        local(temp, ty, span)
    }

    /// Queues a deferred `mut` argument check watching `watch`.
    pub(super) fn defer_mut_arg(&mut self, watch: Type, entry: DeferredMutArg) {
        let id = super::infer::ObligationId(self.table_state.obligations.len());
        self.table_state
            .obligations
            .push(super::generic::DeferredCheck::MutArg(entry));
        let snapshot = self.table.snapshot();
        self.table.obligation(watch, id);
        self.keep_snapshot(snapshot);
    }

    /// Re-checks a deferred `mut` argument once its watched open associated type settles.
    pub(super) fn report_mut_arg(&mut self, id: super::infer::ObligationId) {
        #[cfg(test)]
        DEFERRED_CHECK_STEPS.set(DEFERRED_CHECK_STEPS.get() + 1);
        if self.advance_deferred_watches(id) {
            return;
        }
        let (arg_span, entry_want, entry_write, entry_read, entry_declared_as, raw_ty) =
            match self.table_state.obligations.get(id.0) {
                Some(super::generic::DeferredCheck::MutArg(entry)) => (
                    entry.arg_span,
                    entry.tys[0],
                    entry.tys[1],
                    entry.read,
                    entry.declared_as,
                    entry.raw_ty,
                ),
                Some(
                    super::generic::DeferredCheck::Bound(_)
                    | super::generic::DeferredCheck::Copy(_)
                    | super::generic::DeferredCheck::Display(_)
                    | super::generic::DeferredCheck::TiedArg(_)
                    | super::generic::DeferredCheck::BinaryOp(_)
                    | super::generic::DeferredCheck::Compare(_)
                    | super::generic::DeferredCheck::Equal(_)
                    | super::generic::DeferredCheck::Join(_),
                )
                | None => return,
            };
        let Some(want) = self.normalize_for_deferred(entry_want) else {
            return;
        };
        let Some(write) = self.normalize_for_deferred(entry_write) else {
            return;
        };
        let mut pending = self.table.open_assocs_to_watch(want, write);
        if let Some(watch) = pending.take_next(&self.table) {
            if self.table.pair_reported_open(want, write) {
                return;
            }
            if let Some(super::generic::DeferredCheck::MutArg(stored)) =
                self.table_state.obligations.get_mut(id.0)
            {
                stored.tys = [want, write];
                stored.read = write;
                stored.pending = pending;
            }
            let snapshot = self.table.snapshot();
            self.table.obligation(watch, id);
            self.keep_snapshot(snapshot);
            return;
        }
        if write == want
            || ((write.holds_infer() || want.holds_infer())
                && self.unify_use(write, want, arg_span).is_ok())
        {
            return;
        }
        if self
            .try_report_use_conflict(arg_span, raw_ty, None, write, want)
            .is_some()
        {
            return;
        }
        let read = self.normalize_for_deferred(entry_read).unwrap_or(write);
        if write.holds_infer() {
            self.table.poison(write);
        }
        if want.holds_infer() {
            self.table.poison(want);
        }
        let found = self.table.default_open(read);
        let want = self.table.default_open(want);
        let declared_as = self.table.default_open(entry_declared_as);
        let (param_name, param_declared, position, callee) =
            match self.table_state.obligations.get(id.0) {
                Some(super::generic::DeferredCheck::MutArg(entry)) => (
                    entry.param_name,
                    entry.param_declared,
                    entry.position,
                    entry.callee.to_string(),
                ),
                Some(
                    super::generic::DeferredCheck::Bound(_)
                    | super::generic::DeferredCheck::Copy(_)
                    | super::generic::DeferredCheck::Display(_)
                    | super::generic::DeferredCheck::TiedArg(_)
                    | super::generic::DeferredCheck::BinaryOp(_)
                    | super::generic::DeferredCheck::Compare(_)
                    | super::generic::DeferredCheck::Equal(_)
                    | super::generic::DeferredCheck::Join(_),
                )
                | None => return,
            };
        let _reported = self.mut_argument_type_diag(
            arg_span,
            (param_name, param_declared, position, callee),
            (found, want, declared_as),
            None,
        );
    }

    /// The `mut` argument `arg` at place `at` of a call that `site` describes, whose parameter
    /// has type `want`: its place, with exactly that type. Reports E0169 or E0170 when it fails.
    pub(super) fn mut_arg(
        &mut self,
        arg: &ast::Arg,
        at: usize,
        want: Option<Type>,
        (site, parts): (&MutSite<'_>, &mut MutParts),
    ) -> Checked {
        let mut place = self
            .mut_place_reported(&arg.value)
            .map_err(Poisoned::untyped)?;
        let (want, have) =
            (self.mut_arg_types(want, &place, arg.value.span)).map_err(Poisoned::untyped)?;
        let (want, have) = if place.chain.is_none() {
            let Some(want) = self.normalize_for_deferred(want) else {
                return Ok(self.mut_slot(arg, place, parts));
            };
            let Some(have) = self.normalize_for_deferred(have) else {
                return Ok(self.mut_slot(arg, place, parts));
            };
            let mut pending = self.table.open_assocs_to_watch(want, have);
            if let Some(watch) = pending.take_next(&self.table) {
                if !self.table.pair_reported_open(want, have) {
                    let read = place.value_ty().unwrap_or(have);
                    let entry = DeferredMutArg::from_site(
                        arg.value.span,
                        (have, read, place.raw_ty),
                        (want, want),
                        (site, at),
                        pending,
                    );
                    self.defer_mut_arg(watch, entry);
                }
                return Ok(self.mut_slot(arg, place, parts));
            }
            (want, have)
        } else {
            (want, have)
        };
        if place.chain.is_some()
            || (want != have && self.unify_use(have, want, arg.value.span).is_err())
        {
            if place.chain.is_none()
                && let Some(reported) =
                    self.try_report_use_conflict(arg.value.span, place.raw_ty, None, have, want)
            {
                return mark((Err(Poisoned::untyped(reported)), true));
            }
            if have.holds_infer() {
                self.table.poison(have);
            }
            let shown_have = self.table.default_open(have);
            let shape = place.shape(shown_have);
            let reported = self.report_mut_type(&arg.value, &shape, (site, at), (want, want));
            return mark((Err(Poisoned::untyped(reported)), true));
        }
        Ok(self.mut_slot(arg, place, parts))
    }

    /// `mut_arg` for a generic call: the place's type binds the parameters in `pattern` before
    /// other arguments do. `Checker::mut_final` checks the exact type after inference, because
    /// open inference variables and associated types can settle later.
    #[expect(
        clippy::too_many_lines,
        reason = "keeps place check, open-assoc fallback, and E0170 reporting together"
    )]
    pub(super) fn infer_mut_arg(
        &mut self,
        call: &mut super::generic::Inference<'_>,
        arg: &ast::Arg,
        at: usize,
        (pattern, site): (Option<Type>, &MutSite<'_>),
        parts: &mut MutParts,
    ) -> Checked {
        let mut place = self
            .mut_place_reported(&arg.value)
            .map_err(Poisoned::untyped)?;
        let (pattern, have) =
            (self.mut_arg_types(pattern, &place, arg.value.span)).map_err(Poisoned::untyped)?;
        let shape = place.shape(have);
        if shape.chain.is_some() {
            // The place's write type binds, so that the report names the type written back, and
            // no parameter is left open (E0050).
            let _ = self.bind_param(call, pattern, shape.write, arg.value.span);
            call.mut_shapes.push((at, shape));
            // `mut_final` reports the place against the parameter's type once inference is done.
            let at = arg.value.span;
            let reported = (place.reported).unwrap_or_else(|| self.proof(at)); // proof: held misfit
            return mark((Err(Poisoned::untyped(reported)), true));
        }
        let mut opt_p = pattern;
        let mut opt_h = self.table.resolve(have);
        while let (TypeKind::Optional(pi), TypeKind::Optional(hi)) = (opt_p.kind(), opt_h.kind()) {
            opt_p = pi;
            opt_h = self.table.resolve(hi);
        }
        if matches!(opt_p.kind(), TypeKind::Optional(_))
            && matches!(opt_h.kind(), TypeKind::Assoc(..))
            && super::assoc::open_assoc_to_watch(&self.table, opt_h).is_some()
        {
            call.bindings.fresh.clear();
            for i in super::generic::params_named(pattern, super::generic::Reach::OutsideAssoc) {
                if let Some(slot) = call.bindings.found.get_mut(i)
                    && slot.is_none()
                {
                    *slot = Some(self.table.fresh(super::infer::Kind::Any, arg.value.span));
                    call.bindings.fresh.push(i);
                }
            }
            self.report_fresh(call, arg.value.span);
            call.mut_shapes.push((at, shape));
            return Ok(self.mut_slot(arg, place, parts));
        }
        if !self.bind_param(call, pattern, have, arg.value.span) {
            if super::assoc::open_assoc_to_watch(&self.table, have).is_some() {
                let touched =
                    super::generic::params_named(pattern, super::generic::Reach::OutsideAssoc);
                #[cfg(test)]
                super::generic::BIND_PARAM_SLOTS_VISITED
                    .set(super::generic::BIND_PARAM_SLOTS_VISITED.get() + 1 + touched.len());
                let snapshot = self.table.snapshot();
                let saved: Vec<_> = touched
                    .iter()
                    .filter_map(|&i| {
                        call.bindings
                            .found
                            .get(i)
                            .map(|&found| (i, found, call.origin.raw(i)))
                    })
                    .collect();
                let saved_fresh = call.bindings.fresh.len();
                let saved_kept = call.bindings.kept;
                let resolved_have = self.table.resolve(have);
                let mut opened = Vec::new();
                let opened_have =
                    self.table
                        .open_open_assocs(resolved_have, arg.value.span, &mut opened);
                if self.bind_param(call, pattern, opened_have, arg.value.span) {
                    for (fresh_var, original_assoc) in opened {
                        if self.table.is_open_any(fresh_var) {
                            let _ = self.unify_use(fresh_var, original_assoc, arg.value.span);
                        }
                    }
                    for &i in &touched {
                        if let Some(Some(ty)) = call.bindings.found.get_mut(i) {
                            *ty = self.table.resolve(*ty);
                        }
                    }
                    for &i in &call.bindings.fresh[saved_fresh..] {
                        if let Some(Some(ty)) = call.bindings.found.get_mut(i) {
                            *ty = self.table.resolve(*ty);
                        }
                    }
                    self.keep_snapshot(snapshot);
                    call.mut_shapes.push((at, shape));
                    return Ok(self.mut_slot(arg, place, parts));
                }
                for (i, found, origin) in saved {
                    call.bindings.found[i] = found;
                    call.origin.restore(i, origin);
                }
                call.bindings.fresh.truncate(saved_fresh);
                call.bindings.kept = saved_kept;
                self.table.rollback(snapshot);
            }
            let want = if let TypeKind::Optional(inner) = pattern.kind()
                && !matches!(inner.kind(), TypeKind::Optional(_))
                && let resolved = self.table.default_open(have)
                && !resolved.holds_infer()
            {
                let _ = call.bindings.unify(inner, resolved);
                let want = self.printed(&call.bindings, pattern);
                call.bindings.undo_fresh();
                want
            } else {
                self.printed(&call.bindings, pattern)
            };
            if let Some(reported) =
                self.report_occurs_conflict(arg.value.span, want, place.raw_ty.unwrap_or(have))
            {
                return mark((Err(Poisoned::untyped(reported)), true));
            }
            let reported = self.report_mut_type(&arg.value, &shape, (site, at), (want, pattern));
            return mark((Err(Poisoned::untyped(reported)), true));
        }
        call.mut_shapes.push((at, shape));
        Ok(self.mut_slot(arg, place, parts))
    }

    /// The argument `arg`, at the `mut` parameter `at`, when it has no `mut` and names a place.
    /// Its one check, with no report, goes to `parts` for `marks`.
    ///
    /// With `bind`, a generic call and the parameter's type, the place binds the type parameters
    /// that the type names, as `mut` would. No other argument then fails against a type that the
    /// place has not bound. A type that does not fit is for E0166 to say.
    ///
    /// The result is the failed argument, or `None` for a value, which the call checks as it
    /// checks any other.
    pub(super) fn unmarked_place(
        &mut self,
        arg: &ast::Arg,
        at: usize,
        parts: &mut MutParts,
        bind: Option<(&mut super::generic::Inference<'_>, Option<Type>)>,
    ) -> Option<Checked> {
        if arg.label.is_some() || !is_place(&arg.value) && !self.is_self_place(&arg.value) {
            return None;
        }
        let mut failed = None;
        let check = match self.mut_place(&arg.value) {
            Ok(place) => {
                if let Some(key) = place.path.as_ref().map(|path| self.mut_key(path)) {
                    MarkCheck::Place(Kept {
                        key,
                        ty: place.ty,
                        chain: place.chain.is_some(),
                    })
                } else {
                    failed = place.reported;
                    MarkCheck::Failed
                }
            }
            Err((cause, kept)) => MarkCheck::NotPlace(cause, kept),
        };
        // A `let` local or a field that cannot change binds as a place does: with `mut`, it would.
        let kept = match &check {
            MarkCheck::Place(kept) | MarkCheck::NotPlace(NotPlace::Immutable(_), Some(kept)) => {
                Some(kept)
            }
            _ => None,
        };
        if let (
            Some((call, Some(pattern))),
            Some(Kept {
                ty: Some(have),
                chain: false,
                ..
            }),
        ) = (bind, kept)
        {
            let _ = self.bind_param(call, pattern, *have, arg.value.span);
        }
        // A place that failed has reported itself. Else E0166, which `marks` reports, is the
        // report.
        let reported = match (&check, failed) {
            (MarkCheck::Failed, Some(reported)) => reported,
            _ => self.proof(arg.value.span), // proof: held misfit
        };
        parts.unmarked.push((at, check));
        // The call keeps its result type: the result meets its context or is E0032 as usual.
        Some(Err(Poisoned::untyped(reported)))
    }

    /// The argument `arg` at the `mut` parameter `at` of a call that `site` describes, whose type
    /// is `want`: checked as a place, with `mut` (`mut_arg`) or without it (`unmarked_place`).
    /// `None` is a value with no `mut`, which the call checks as it checks any other.
    pub(super) fn mut_argument(
        &mut self,
        arg: &ast::Arg,
        at: usize,
        want: Option<Type>,
        (site, parts): (&MutSite<'_>, &mut MutParts),
    ) -> Option<Checked> {
        if marked(arg) {
            Some(self.mut_arg(arg, at, want, (site, parts)))
        } else {
            self.unmarked_place(arg, at, parts, None)
        }
    }

    /// Reports each argument of `args` that has `mut`, and whose parameter is not `mut` or does
    /// not exist (E0167): `callee` says how the call names it. A label on a function's argument
    /// is E0055 already, and is not checked for its marker.
    pub(super) fn refuse_mut(&mut self, args: &[ast::Arg], callee: Callee<'_>) {
        for (i, arg) in args.iter().enumerate() {
            let Some(at) = arg.mut_keyword else { continue };
            if arg.label.is_some()
                && !matches!(
                    callee,
                    Callee::Construct { labeled: true, .. } | Callee::Wrapping(_)
                )
            {
                continue;
            }
            let form = match &callee {
                Callee::Written(site) if site.muts.get(i) == Some(&true) => continue,
                Callee::Written(site) => match site.names.get(i) {
                    Some(name) => NotMutForm::Written {
                        name: name.name.to_string(),
                        callee: site.callee.to_string(),
                        declared: Some(name.span).filter(|span| !span.in_prelude()),
                    },
                    None => NotMutForm::Unnamed {
                        position: i + 1,
                        callee: site.callee.to_string(),
                    },
                },
                Callee::Unnamed(name) | Callee::Wrapping(name) => NotMutForm::Unnamed {
                    position: i + 1,
                    callee: name.to_string(),
                },
                Callee::Construct { shown, .. } => NotMutForm::Variant {
                    shown: shown.to_string(),
                },
            };
            // The fix removes `mut` and the spaces and tabs after it, up to the next token.
            let next = (arg.label.as_ref())
                .map(|label| label.span.start())
                .filter(|&start| start >= at.end())
                .unwrap_or_else(|| arg.value.span.start());
            let gap = self.source.text(Span::new(at.end(), next));
            let fix_end = at.end() + gap.len() - gap.trim_start_matches([' ', '\t']).len();
            self.error(DiagnosticKind::MutMarkerNotMut { at, fix_end, form });
        }
    }

    /// Reports each argument of `args` that has `mut` where `site` has no `mut` parameter
    /// (E0167), and each that has none where it has one (E0166). `parts` holds the check of each
    /// argument of the second kind that names a place, and `params` are the types of the
    /// parameters, which `list` makes the types they have once the call is checked (`None` when
    /// it failed). `result` is the type that the call's context expects and the type of its
    /// result: a fix or a help is offered only when the result meets its context. It checks
    /// nothing itself.
    pub(super) fn marks(
        &mut self,
        args: &[ast::Arg],
        parts: &mut MutParts,
        site: &MutSite<'_>,
        (params, list): (&[Option<Type>], Option<TypeArgs>),
        result: (Option<Type>, Option<Type>),
    ) {
        self.refuse_mut(args, Callee::Written(site));
        if !site.muts.contains(&true) {
            return;
        }
        let wants = self.final_params(params, list, parts);
        let meets = self.result_meets(result);
        let checks = std::mem::take(&mut parts.unmarked);
        // A place that `mut` would pass twice with another gets no fix: both fixes together are
        // E0171. `twice` names the later key of a pair and the first one that it meets; the
        // reverse order names the other keys.
        let mut keys: Vec<&MutPlaceKey> = parts.marked.iter().map(|(_, key)| key).collect();
        let at: Vec<Option<usize>> = checks
            .iter()
            .map(|(_, check)| match check {
                MarkCheck::Place(Kept { key, .. })
                | MarkCheck::NotPlace(_, Some(Kept { key, .. })) => {
                    keys.push(key);
                    Some(keys.len() - 1)
                }
                _ => None,
            })
            .collect();
        let mut related = vec![false; keys.len()];
        if keys.len() > 1 && !checks.is_empty() {
            for (first, later, _) in twice(&keys) {
                related[first] = true;
                related[later] = true;
            }
            keys.reverse();
            let end = keys.len() - 1;
            for (first, later, _) in twice(&keys) {
                related[end - first] = true;
                related[end - later] = true;
            }
        }
        let mut checks = checks.into_iter().zip(at).peekable();
        for (i, arg) in args.iter().enumerate() {
            if !site.muts[i] || arg.mut_keyword.is_some() || arg.label.is_some() {
                continue;
            }
            let found = checks.next_if(|((place, _), _)| *place == i);
            let related = found
                .as_ref()
                .and_then(|(_, key)| *key)
                .is_some_and(|key| related[key]);
            let want = wants.get(i).copied().flatten();
            let check = found.map(|((_, check), _)| check);
            let fix = self.missing_fix(arg, check, (related || !meets, want));
            let param = site.names.get(i);
            self.error(DiagnosticKind::MutMarkerMissing {
                at: arg.value.span,
                name: param.map(|p| p.name.to_string()),
                position: i + 1,
                callee: site.callee.to_string(),
                declared: param.map(|p| p.span).filter(|span| !span.in_prelude()),
                fix,
            });
        }
    }

    /// Whether the result of a call, of type `got`, meets the type `want` that its context
    /// expects. A context that is unknown or holds a hole expects nothing.
    pub(super) fn result_meets(&mut self, (want, got): (Option<Type>, Option<Type>)) -> bool {
        let (Some(want), Some(got)) = (want, got) else {
            return true;
        };
        let (want, got) = (self.table.resolve(want), self.table.resolve(got));
        if want.holds_hole()
            || fits(want, got)
            || fits(want, self.table.default_open(got))
            || self.converts_to_any(got, want)
        {
            return true;
        }
        if want.holds_infer() {
            let snapshot = self.table.snapshot();
            let ok = self.conversion(got, want).is_some();
            self.table.rollback(snapshot);
            return ok;
        }
        false
    }

    fn kept_fits(&mut self, kept: &Kept, related: bool, want: Option<Type>) -> bool {
        if related || kept.chain {
            return false;
        }
        let (Some(have), Some(want)) = (kept.ty, want) else {
            return false;
        };
        if have == want {
            return true;
        }
        let snapshot = self.table.snapshot();
        let ok = self.table.unify(have, want).is_some();
        self.table.rollback(snapshot);
        ok
    }

    /// What the report of the missing `mut` of `arg` offers. `check` is the check of the argument,
    /// `related` whether another `mut` place of the call meets it or the result misses its
    /// context, and `want` the parameter's type. A fix or a help is offered only when following
    /// it gives a valid call.
    fn missing_fix(
        &mut self,
        arg: &ast::Arg,
        check: Option<MarkCheck>,
        (related, want): (bool, Option<Type>),
    ) -> MissingFix {
        match check {
            // A place of a call that failed before it checked its arguments: nothing is known.
            None if is_place(&arg.value) || self.is_self_place(&arg.value) => MissingFix::NoFix,
            Some(MarkCheck::Place(kept)) if self.kept_fits(&kept, related, want) => MissingFix::Add,
            Some(MarkCheck::Failed | MarkCheck::Place(_)) => MissingFix::NoFix,
            Some(MarkCheck::NotPlace(NotPlace::Immutable(cause), kept)) => {
                let fits = kept
                    .as_ref()
                    .is_some_and(|kept| self.kept_fits(kept, related, want));
                match cause {
                    Immutable::Let { .. } if !fits => MissingFix::NoFix,
                    Immutable::Let { .. } => {
                        let name = self.refused_name(&arg.value);
                        let shown = arg.value.span;
                        let arg = if self.one_line(shown) {
                            self.source.text(shown).to_string()
                        } else {
                            name.clone()
                        };
                        MissingFix::Let { name, arg }
                    }
                    _ => MissingFix::Copy,
                }
            }
            None | Some(MarkCheck::NotPlace(..)) => MissingFix::Copy,
        }
    }

    /// The type of each of `params` once the call that gave `list` is checked: only when an
    /// argument at a `mut` parameter has no `mut`, which `marks` compares with its place.
    pub(super) fn final_params(
        &self,
        params: &[Option<Type>],
        list: Option<TypeArgs>,
        parts: &MutParts,
    ) -> Vec<Option<Type>> {
        let Some(list) = list.filter(|_| !parts.unmarked.is_empty()) else {
            return Vec::new();
        };
        params
            .iter()
            .map(|param| {
                let ty = self.subst((*param)?, list.get())?;
                self.normalize(ty)
            })
            .collect()
    }

    /// Reports each `mut` argument of a call whose place is the place of an earlier one, or
    /// holds it, or is held by it (E0171). Gives the parts, in argument order.
    pub(super) fn mut_overlaps(&mut self, taken: MutParts) -> Vec<MutPart> {
        let (method, func) = (taken.receiver, taken.func);
        let (parts, keys): (Vec<MutPart>, Vec<MutPlaceKey>) = taken.marked.into_iter().unzip();
        for (first, second, how) in twice(&keys) {
            let (a, b) = (&parts[first], &parts[second]);
            // The longer path is the one inside.
            let first_inside = keys[first].steps.len() > keys[second].steps.len();
            let (shown, inside) = match how {
                Overlap::Same => (self.source.text(b.span).to_string(), None),
                Overlap::Inside => {
                    let (inner, outer) = if first_inside { (a, b) } else { (b, a) };
                    (
                        self.source.text(inner.span).to_string(),
                        Some(self.source.text(outer.span).to_string()),
                    )
                }
            };
            // The receiver is the first part, so it is never the later one.
            let receiver = method.filter(|_| first == 0).map(|method| {
                let form = match how {
                    Overlap::Same => ReceiverForm::Same,
                    Overlap::Inside if first_inside => ReceiverForm::ReceiverInside,
                    Overlap::Inside => ReceiverForm::ArgumentInside,
                };
                (method, form)
            });
            if receiver.is_some()
                && let Some(func) = func
            {
                self.unused_mut.needs_mut_self.insert(func);
            }
            self.error(DiagnosticKind::MutPlaceTwice {
                first: a.span,
                second: b.span,
                shown,
                inside,
                receiver,
            });
        }
        parts
    }

    /// The key of the place `path`.
    fn mut_key(&self, path: &Path) -> MutPlaceKey {
        let root = RootKey::Local(path.root);
        let steps = path
            .steps
            .iter()
            .map(|step| match step {
                PathStep::Field(index) => Step::Field(*index),
                PathStep::Index(index) => self.index_step(index),
                PathStep::Some(_) => Step::Some,
            })
            .collect();
        MutPlaceKey { root, steps }
    }

    /// The step of the index `e`: a literal, or a local that no argument can change.
    fn index_step(&self, e: &tir::Expr) -> Step {
        match &e.kind {
            ExprKind::Int(n) => Step::Literal(*n),
            ExprKind::Local(id) if !self.body.state.locals[id.0].mutable => Step::Local(*id),
            _ => Step::Unknown,
        }
    }

    /// `e`, or a hidden `let` of it, pushed to `lets`, and a read of that: the value that step 1
    /// of the call keeps. A literal and an immutable local stay as they are, which nothing can
    /// change.
    fn hide(&mut self, e: tir::Expr, lets: &mut Vec<tir::Stmt>) -> tir::Expr {
        let fixed = match &e.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::None => true,
            ExprKind::Local(id) => !self.body.state.locals[id.0].mutable,
            _ => false,
        };
        if fixed {
            return e;
        }
        let (ty, span) = (e.ty, e.span);
        let temp = self.fresh(ty);
        lets.push(tir::Stmt::Let {
            local: temp,
            init: e,
        });
        local(temp, ty, span)
    }

    /// Like `hide`, but also binds an immutable local when `hide_locals` is true.
    /// A later `move` in the same call then cannot empty it before this index runs.
    fn hide_index(
        &mut self,
        e: tir::Expr,
        lets: &mut Vec<tir::Stmt>,
        hide_locals: bool,
    ) -> tir::Expr {
        if hide_locals && matches!(e.kind, ExprKind::Local(_)) {
            let (ty, span) = (e.ty, e.span);
            let temp = self.fresh(ty);
            lets.push(tir::Stmt::Let {
                local: temp,
                init: e,
            });
            return local(temp, ty, span);
        }
        self.hide(e, lets)
    }

    /// The test that every index of `place` is in range now, or `None` for a place with no index.
    /// The test of an index is `index < len(array)`. The tests join with `&&`, from the root
    /// outwards. So each array is read only after the indexes before it passed. Each array after
    /// the first is a `let` in the block of the test that reads it. So the path is read once. The
    /// block releases these arrays before the store-back. So the store-back finds them unique.
    fn indexes_in_range(&mut self, place: &tir::Place, at: Span) -> Option<tir::Expr> {
        // The steps from the root outwards: an index, or `Err` with a struct field.
        let mut steps = Vec::new();
        let mut root = place;
        loop {
            root = match root {
                tir::Place::Index { base, index } => {
                    steps.push(Ok(index));
                    &**base
                }
                tir::Place::StructField { base, index } => {
                    steps.push(Err(*index));
                    &**base
                }
                _ => break,
            };
        }
        steps.reverse();
        let count = steps.iter().filter(|step| step.is_ok()).count();
        let mut array = self.read(root.clone(), at);
        // `arrays[k]` is the array that `indexes[k]` indexes: the root's, then one `let` each.
        let (mut indexes, mut arrays, mut lets) = (Vec::new(), Vec::new(), Vec::new());
        for step in steps {
            let index = match step {
                Ok(index) => index,
                Err(field) => {
                    let ty = (self.field_type(array.ty, field))
                        .expect("a place whose type is known should have typed fields");
                    let read = ExprKind::StructField {
                        base: Box::new(array),
                        index: field,
                    };
                    array = tir::Expr::new(read, ty, at);
                    continue;
                }
            };
            indexes.push(index);
            if indexes.len() == count {
                arrays.push(array);
                break;
            }
            let TypeKind::Array(element) = array.ty.kind() else {
                panic!("an indexed place should hold an array, as `element` checked")
            };
            let next = self.fresh(element);
            let read = ExprKind::Index {
                base: Box::new(array.clone()),
                index: Box::new(index.clone()),
            };
            lets.push(tir::Stmt::Let {
                local: next,
                init: tir::Expr::new(read, element, at),
            });
            arrays.push(array);
            array = local(next, element, at);
        }
        let mut tests: Vec<tir::Expr> = indexes
            .iter()
            .zip(arrays)
            .map(|(index, array)| {
                let len = tir::Expr::new(ExprKind::Len(Box::new(array)), Type::I64, at);
                let test = ExprKind::Compare {
                    operands: vec![(*index).clone(), len],
                    ops: vec![ast::CompareOp::Lt],
                    cover: Vec::new(),
                };
                tir::Expr::new(test, Type::BOOL, at)
            })
            .collect();
        let mut guard = tests.pop()?;
        while let (Some(test), Some(array)) = (tests.pop(), lets.pop()) {
            let rest = block_expr(vec![array], Some(guard), Type::BOOL, at);
            let both = ExprKind::Binary {
                op: tir::BinaryOp::And,
                lhs: Box::new(test),
                rhs: Box::new(rest),
                cover: None,
            };
            guard = tir::Expr::new(both, Type::BOOL, at);
        }
        Some(guard)
    }

    /// The call `call`, of a callee that has the `mut` parameters whose arguments are `parts`,
    /// as a `MutCall` in a block that binds the values of step 1, in written order: each
    /// argument that is no `mut` argument, and the root and the indexes of each `mut` argument.
    /// `call` reads the temp of each part where its argument is. The block ends in the call.
    ///
    /// The copy-in of a part keeps the class objects along its place, then reads the place from
    /// the last one. The store-back is `place = temp` on those objects, and only when every index
    /// of the place is in range then: a write to an element that is gone is lost.
    #[expect(
        clippy::too_many_lines,
        reason = "one loop keeps argument order across lets, copy-ins, take marks, and store-backs"
    )]
    pub(super) fn mut_call(&mut self, mut call: tir::Expr, parts: Vec<MutPart>) -> tir::Expr {
        let (call_ty, span) = (call.ty, call.span);
        let safe_receiver = parts.first().is_some_and(|part| part.safe);
        let result_ty = if safe_receiver {
            super::as_optional(call_ty)
        } else {
            call_ty
        };
        // The copy-in reads the place, and a result can carry that value out: `exchange` returns
        // it. So the call reads the root local. A call with no result keeps the rule that a
        // `mut` argument is a write (`stamp_marked`).
        let unit_dropped =
            safe_receiver && call_ty == Type::UNIT && self.body.hints.flags.dropped == Some(span);
        if result_ty != Type::UNIT && !unit_dropped {
            for name in parts.iter().filter_map(|part| part.root) {
                if let Some(binding) = self.lookup(name) {
                    binding.read = true;
                }
            }
        }
        let is_move_self_call = matches!(&call.kind, ExprKind::Call { func, .. }
            if self.signatures.get(func.0).is_some_and(|sig| sig.self_mode.is_move()));
        let (mut callee_slot, args) = if let ExprKind::Call { args, .. }
        | ExprKind::InterfaceCall { args, .. } = &mut call.kind
        {
            (None, args)
        } else if let ExprKind::CallValue { callee, args, .. } = &mut call.kind {
            (Some(callee), args)
        } else {
            unreachable!("a call with `mut` arguments should be a call of a function or a method")
        };
        let mut pre_lets = Vec::new();
        let mut lets = Vec::new();
        let mut safe_place: Option<tir::Place> = None;
        let mut safe_cover: Option<Box<tir::BranchCover>> = None;
        let mut root_parts: FxHashMap<LocalId, Vec<usize>> = FxHashMap::default();
        let mut root_order: Vec<LocalId> = Vec::new();
        let mut root_ok: FxHashMap<LocalId, bool> = FxHashMap::default();
        let mut root_has_some: FxHashSet<LocalId> = FxHashSet::default();
        let mut move_only_parts: Vec<bool> = Vec::with_capacity(parts.len());
        let arg_base = usize::from(callee_slot.is_some());
        let last_move = {
            let mut look = parts.iter().peekable();
            let mut last = callee_slot
                .as_ref()
                .is_some_and(|c| c.has_move())
                .then_some(0);
            for (i, arg) in args.iter().enumerate() {
                let own = matches!(arg.kind, ExprKind::Local(id) if look.peek().is_some_and(|p| p.temp == id));
                if let Some(part) = look.next_if(|_| own) {
                    if part.path.has_move() {
                        last = Some(arg_base + i);
                    }
                } else if arg.has_move() {
                    last = Some(arg_base + i);
                }
            }
            last
        };
        let mut parts = parts.into_iter().peekable();
        let (mut muts, mut back) = (Vec::new(), Vec::new());
        let mut rebound = Vec::with_capacity(args.len());
        let mut saw_unhidden_move_only = false;
        if let Some(callee) = callee_slot.as_mut() {
            let keep_inline = super::stmt::is_move_only_place_read(self, callee)
                || (last_move.is_some_and(|lm| 0 < lm) && super::stmt::is_place_read(self, callee));
            if keep_inline {
                saw_unhidden_move_only = true;
            } else {
                let dummy = tir::Expr::new(ExprKind::Unit, Type::UNIT, callee.span);
                let orig = std::mem::replace(callee.as_mut(), dummy);
                ***callee = self.hide(orig, &mut lets);
            }
        }
        for (i, arg) in std::mem::take(args).into_iter().enumerate() {
            let pos = arg_base + i;
            let own = matches!(arg.kind, ExprKind::Local(id) if parts.peek().is_some_and(|p| p.temp == id));
            let Some(part) = parts.next_if(|_| own) else {
                if super::stmt::is_move_only_place_read(self, &arg)
                    || (is_move_self_call && i == 0 && super::stmt::is_place_read(self, &arg))
                    || (last_move.is_some_and(|lm| pos < lm)
                        && super::stmt::is_place_read(self, &arg))
                {
                    saw_unhidden_move_only = true;
                    rebound.push(arg);
                } else if saw_unhidden_move_only {
                    // Keep later non-mut args inline so they cannot run ahead of unhidden reads.
                    rebound.push(arg);
                } else {
                    rebound.push(self.hide(arg, &mut lets));
                }
                continue;
            };
            let MutPart {
                path,
                temp,
                ty: part_ty,
                span: at,
                arg_span,
                safe,
                ..
            } = part;
            let local_root = Some(path.root);
            let has_some = path.has_some();
            let has_steps = !path.steps.is_empty();
            let (shape, operands) = path.split();
            let mut bound = Vec::new();
            let hide_locals = last_move.is_some_and(|lm| arg_base + i <= lm);
            if safe {
                // Step 1 binds the receiver's own indexes before the first `?.` test.
                for index in operands {
                    bound.push(self.hide_index(index, &mut pre_lets, hide_locals));
                }
                safe_cover = shape
                    .first_some_span()
                    .map(|op| Box::new(super::place::optional_chain_cover(at, span, op)));
                let place = build(shape.path(bound));
                let read = local(temp, part_ty, at);
                safe_place = Some(place);
                back.push(tir::Stmt::Expr(tir::Expr::new(
                    ExprKind::Unit,
                    Type::UNIT,
                    at,
                )));
                let resolved_ty = self.table.resolve(part_ty);
                let move_only = self.is_move_only(resolved_ty);
                let candidate = has_steps
                    && (move_only
                        || resolved_ty.may_be_counted(&self.lowered_enums, &self.lowered_structs));
                let idx = muts.len();
                move_only_parts.push(move_only && has_steps);
                if let Some(id) = local_root {
                    let list = root_parts.entry(id).or_insert_with(|| {
                        root_order.push(id);
                        Vec::new()
                    });
                    list.push(idx);
                    if has_some {
                        root_has_some.insert(id);
                    }
                    let ok = root_ok.entry(id).or_insert(true);
                    *ok &= candidate;
                }
                muts.push(tir::MutArg {
                    setup: Vec::new(),
                    temp,
                    read,
                    take: false,
                    span: arg_span,
                });
                rebound.push(arg);
                continue;
            }
            if has_steps && last_move.is_some_and(|lm| arg_base + i < lm) {
                saw_unhidden_move_only = true;
            }
            let mut setup = Vec::new();
            for index in operands {
                let dst = if saw_unhidden_move_only {
                    &mut setup
                } else {
                    &mut lets
                };
                bound.push(self.hide_index(index, dst, hide_locals));
            }
            let place = build(shape.path(bound));
            let read = self.read(place.clone(), at);
            let in_range = self.indexes_in_range(&place, at);
            let store = tir::Stmt::Assign {
                place,
                value: local(temp, part_ty, at),
                span: at,
                cover: None,
            };
            back.push(match in_range {
                None => store,
                Some(cond) => {
                    let then_block = tir::Block {
                        stmts: vec![store],
                        value: None,
                        ty: Type::UNIT,
                    };
                    let guarded = ExprKind::If {
                        cond: Box::new(cond),
                        then_block,
                        else_block: None,
                        cover: None,
                    };
                    tir::Stmt::Expr(tir::Expr::new(guarded, Type::UNIT, at))
                }
            });
            let resolved_ty = self.table.resolve(part_ty);
            let move_only = self.is_move_only(resolved_ty);
            let candidate = has_steps
                && (move_only
                    || resolved_ty.may_be_counted(&self.lowered_enums, &self.lowered_structs));
            let idx = muts.len();
            move_only_parts.push(move_only && has_steps);
            if let Some(id) = local_root {
                let list = root_parts.entry(id).or_insert_with(|| {
                    root_order.push(id);
                    Vec::new()
                });
                list.push(idx);
                let ok = root_ok.entry(id).or_insert(true);
                *ok &= candidate;
            }
            muts.push(tir::MutArg {
                setup,
                temp,
                read,
                take: false,
                span: arg_span,
            });
            rebound.push(arg);
        }
        // Keep `apart_pairs` free of `Some` steps when a safe receiver shares a root with another
        // `mut` argument.
        for id in &root_has_some {
            if root_parts[id].len() > 1 {
                root_ok.insert(*id, false);
            }
        }
        let apart = mark_taken_parts(
            &mut muts,
            &root_order,
            &root_parts,
            &root_ok,
            &move_only_parts,
        );
        *args = rebound;
        // An argument that can leave is in a hidden `let` now, so the call itself cannot leave.
        let is_move_self = matches!(
            call.kind,
            ExprKind::Call { func, .. }
                if self.signatures.get(func.0).is_some_and(|sig| sig.self_mode.is_move())
        );
        call.refresh_exits();
        if is_move_self {
            call.mark_has_move();
        }
        let back = tir::Block {
            stmts: back,
            value: None,
            ty: Type::UNIT,
        };
        let (outer_lets, safe) = if let Some(place) = safe_place {
            (
                pre_lets,
                Some(Box::new(tir::SafeReceiver {
                    place,
                    lets: tir::Block {
                        stmts: lets,
                        value: None,
                        ty: Type::UNIT,
                    },
                    plain: None,
                    cover: safe_cover,
                })),
            )
        } else {
            (lets, None)
        };
        let call = tir::Expr::new(
            ExprKind::MutCall {
                call: Box::new(call),
                muts,
                back: Box::new(back),
                apart,
                safe,
            },
            result_ty,
            span,
        );
        if outer_lets.is_empty() {
            call
        } else {
            block_expr(outer_lets, Some(call), result_ty, span)
        }
    }
}

/// One bound step of a candidate `mut` place path, from the root outwards.
enum BoundStep<'a> {
    Field(usize),
    Index(&'a tir::Expr),
}

/// Extracts the bound steps of `read` from a local root outwards.
fn bound_steps(mut read: &tir::Expr) -> Vec<BoundStep<'_>> {
    let mut steps = Vec::new();
    loop {
        if let ExprKind::StructField { base, index } = &read.kind {
            steps.push(BoundStep::Field(*index));
            read = base;
        } else if let ExprKind::Index { base, index } = &read.kind {
            steps.push(BoundStep::Index(index));
            read = base;
        } else {
            break;
        }
    }
    steps.reverse();
    steps
}

/// Returns the index operand pairs needed to separate two bound paths on one root.
/// Returns `None` when a field or differing integer literal keeps them apart.
fn apart_pairs(lhs: &tir::Expr, rhs: &tir::Expr) -> Option<Vec<(tir::Expr, tir::Expr)>> {
    tick();
    let a_steps = bound_steps(lhs);
    let b_steps = bound_steps(rhs);
    let mut pairs = Vec::new();
    for (sa, sb) in a_steps.iter().zip(&b_steps) {
        match (sa, sb) {
            (BoundStep::Field(fa), BoundStep::Field(fb)) => {
                if fa != fb {
                    return None;
                }
            }
            (BoundStep::Index(ea), BoundStep::Index(eb)) => {
                if let (ExprKind::Int(na), ExprKind::Int(nb)) = (&ea.kind, &eb.kind) {
                    if na != nb {
                        return None;
                    }
                } else if !matches!(
                    (&ea.kind, &eb.kind),
                    (ExprKind::Local(la), ExprKind::Local(lb)) if la == lb
                ) {
                    pairs.push(((*ea).clone(), (*eb).clone()));
                }
            }
            _ => {
                unreachable!("two paths from one root with equal prefixes should match step kinds")
            }
        }
    }
    (!pairs.is_empty()).then_some(pairs)
}

/// Marks every candidate root with 1 to 6 `mut` parts as taken.
/// Returns the index-test entries for marked pairs on one root that no step keeps apart.
fn mark_taken_parts(
    muts: &mut [tir::MutArg],
    root_order: &[LocalId],
    root_parts: &FxHashMap<LocalId, Vec<usize>>,
    root_ok: &FxHashMap<LocalId, bool>,
    move_only_parts: &[bool],
) -> Vec<tir::ApartTest> {
    let mut apart = Vec::new();
    for root in root_order {
        let indices = &root_parts[root];
        let ok = root_ok.get(root).copied().unwrap_or(false);
        // shortcut: more than 6 mut arguments on one root let copyable ones copy in to cap the
        // pair compare at 15 pairs; raise the limit when such calls are common.
        let copyable_take = ok && indices.len() <= 6;
        for &idx in indices {
            if copyable_take || move_only_parts[idx] {
                muts[idx].take = true;
            }
        }
        if !copyable_take {
            continue;
        }
        for (pos, &first) in indices.iter().enumerate() {
            for &second in &indices[pos + 1..] {
                if move_only_parts[first] || move_only_parts[second] {
                    continue;
                }
                if let Some(pairs) = apart_pairs(&muts[first].read, &muts[second].read) {
                    apart.push(tir::ApartTest {
                        first,
                        second,
                        pairs,
                    });
                }
            }
        }
    }
    for (idx, m) in muts.iter_mut().enumerate() {
        if move_only_parts[idx] {
            m.take = true;
        }
    }
    apart
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;
    use crate::check::tests::joins::with_params;
    use crate::diagnostic::{Diagnostic, DiagnosticKind};

    /// GIVEN a `MutSite` with no parameter names and a `mut` argument at index 2
    /// WHEN `DeferredMutArg::from_site` and `Checker::report_mut_type` build diagnostics
    /// THEN both record the 1-based position `3`
    #[test]
    fn mut_site_without_names_should_report_one_based_position() {
        let muts = [false, false, true];
        let site = MutSite {
            callee: "anon",
            muts: &muts,
            names: &[],
        };
        let arg_span = Span::new(6, 7);
        let entry = DeferredMutArg::from_site(
            arg_span,
            (Type::I64, Type::I64, None),
            (Type::STRING, Type::STRING),
            (&site, 2),
            crate::check::infer::PendingWatches::default(),
        );
        assert_eq!(entry.position, 3);
        assert_eq!(entry.param_name, None);
        assert_eq!(entry.param_declared, None);

        let diag = with_params("const x = 1\n", "", |c, _| {
            let arg = ast::Expr {
                kind: ast::ExprKind::Name(Symbol::intern("x")),
                span: arg_span,
            };
            let shape = PlaceShape {
                write: Type::I64,
                read: Type::I64,
                raw_ty: None,
                chain: None,
            };
            let _ = c.report_mut_type(&arg, &shape, (&site, 2), (Type::STRING, Type::STRING));
            std::mem::take(&mut c.diagnostics)
                .finish()
                .into_iter()
                .next()
        });
        let expected: Diagnostic = DiagnosticKind::MutArgumentType {
            at: arg_span,
            arg: String::from("x"),
            name: None,
            position: 3,
            callee: String::from("anon"),
            found: String::from("i64"),
            want: String::from("string"),
            declared: None,
            declared_as: String::from("string"),
            promotes: false,
            chain: None,
        }
        .into();
        assert_eq!(diag, Some(expected));
    }
}
