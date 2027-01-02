//! Interface declarations: their parameters, requirements and inheritance, the bounds that name
//! them, and the closure of the interfaces a bound inherits.

use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;

use rustc_hash::{FxHashMap, FxHashSet};

use super::attribute::{Deprecation, Target};
use super::extend::holder_of;
use super::names::{self, ItemId, Position, Resolved};
use super::reports::Reported;
use super::{
    BindingKind, Body, Checker, Choice, Choices, Definition, Holder, LeafAnswers, LeafKey, SelfType,
};
use crate::ast;
use crate::conformance::{CHOICE_DEPTH_LIMIT, Entered, Generated, ensure_stack, find, generated};
use crate::diagnostic::{
    AddBound, BlockNeed, BoundLabel, BoundSite, Definition as Kind, DiagnosticKind, ErrorSide,
    Implied, InheritedArgumentForm, Make, NoCopyReason, NoOperatorForm, NotConformForm,
    NotInterface, ProjectionInBindingForm, UnknownForm, WideKind,
};
use crate::graph::{components, cycle_through};
use crate::lang::Dispatch;
use crate::source::Span;
use crate::symbol::Symbol;
use crate::tir::{EnumId, FuncId, InterfaceId, StructId, Type, TypeArgs, TypeKind};
use crate::types::{Nominal, nominal};

/// The most interfaces that one bound, or one list of interfaces a type conforms to, may give
/// with the interfaces they inherit (see `conformance::BOUND_CLOSURE_LIMIT`).
pub(super) use crate::conformance::BOUND_CLOSURE_LIMIT;

/// Visitor callback for `Checker::for_each_applied_bound`.
pub(super) type AppliedBoundVisitor<'a, 'b> =
    dyn FnMut(&mut Checker<'a>, usize, Type, &Bound, &[Type]) -> bool + 'b;

/// Whether `for_each_applied_bound` includes `TypeKind::Any` beside nominal types.
#[derive(Clone, Copy)]
pub(super) enum AppliedScope {
    NominalOnly,
    NominalOrAny,
}

fn applied_bounds<'a>(this: &'a Checker<'_>, owner: Nominal) -> &'a [Bounds] {
    match owner {
        Nominal::Struct(id) => &this.structs[id.0].bounds,
        Nominal::Enum(id) => &this.enums[id.0].bounds,
        Nominal::Any(id) => &this.interfaces[id.0].bounds,
    }
}

/// What the report of a failed bound says besides the failure (see `Checker::bound_advice`).
pub(super) struct BoundAdvice {
    /// The part of the type that fails: the type itself, when no part does.
    pub(super) leaf: Type,
    pub(super) label: Option<BoundLabel>,
    /// The class or enum that the help shows how to give a conformance.
    pub(super) make: Option<Make>,
    pub(super) add: Option<AddBound>,
}

/// The state of one root walk of `Checker::leaf`: Tarjan's search for strongly connected
/// components. A type is on `stack` from the walk that reads it until its component closes;
/// `index` gives its place there. `low` is the least place that the open walk has cut against.
struct LeafWalk {
    index: FxHashMap<LeafKey, usize>,
    stack: Vec<LeafKey>,
    low: usize,
}

impl LeafWalk {
    fn new() -> Self {
        Self {
            index: FxHashMap::default(),
            stack: Vec::new(),
            low: usize::MAX,
        }
    }

    /// Puts `key` on the stack, and gives its place there.
    fn enter(&mut self, key: LeafKey) -> usize {
        let place = self.stack.len();
        self.stack.push(key);
        self.index.insert(key, place);
        place
    }
}

/// How many class or enum keys a query for a conformance may hold open, one inside the other. A
/// declaration that instantiates itself with a longer type argument each time, through a path that
/// the graph of instantiations does not see (`check/cycle.rs`), makes a query that has no end.
/// The query stops when more than this many are open, and reports E0140. The stack of the open
/// keys is on the heap, and the walk grows the call stack as it needs (`ensure_stack`), so the
/// value follows the memory that a query may use, not the call stack: 2^18 keys take about 40 MB,
/// and `mono` makes the same number of instances for a program that nests that deep, which is far
/// above any program.
pub(super) const CONFORMS_DEPTH_LIMIT: usize = 1 << 18;

/// Whether `part`, a part that `failing_leaf` found, is a type parameter or an associated type:
/// it fails for want of a bound, which the program can add.
fn is_parameter(part: Type) -> bool {
    matches!(part.kind(), TypeKind::Param(..) | TypeKind::Assoc(..))
}

/// `CONFORMS_DEPTH_LIMIT`; a test may lower it (`CONFORMS_DEPTH`).
fn depth_limit() -> usize {
    #[cfg(test)]
    return super::CONFORMS_DEPTH.get();
    #[cfg(not(test))]
    CONFORMS_DEPTH_LIMIT
}

/// How deep a type that `probe_associated` follows may nest its arguments: as many levels as a
/// walk of `normalize` follows choices, so the probe finds what `mono` would meet.
const PROBE_NESTING: usize = CHOICE_DEPTH_LIMIT;

/// How many associated types one bound's probe may normalize. Choices that each grow the type in
/// their own way make `2^n` types in `n` steps, so the nesting limit does not bound the work
/// alone. A chain of `PROBE_NESTING` levels with up to eight associated types in each fits.
const PROBE_BUDGET: usize = 8 * PROBE_NESTING;

pub(super) struct InterfaceInfo {
    pub(super) name: ast::Ident,
    /// `Self`, then the interface's own: `Self` is `Param(Self, 0)`.
    pub(super) type_params: Vec<Symbol>,
    /// The interfaces it inherits, each with arguments that are a parameter of this interface or
    /// name none. An inheritance that fails to resolve is not in the list.
    pub(super) inherits: Vec<Bound>,
    /// Where each of `inherits` is written.
    pub(super) inherits_at: Vec<Span>,
    /// Whether an inherited interface is not in `inherits`: it names no interface for certain, or
    /// an argument does not fit. A body reads the parameter as unknown then (`param_interfaces`).
    pub(super) inherits_failed: bool,
    /// The first requirement of each name, in declaration order.
    pub(super) requirements: Vec<RequirementInfo>,
    /// The bounds of each of `type_params`: `Self` conforms to the interface itself.
    pub(super) bounds: Vec<Bounds>,
    /// The first associated type of each name, in declaration order.
    pub(super) assoc: Vec<AssocInfo>,
    /// Its `@deprecated` attribute, if valid.
    pub(super) deprecated: Option<Deprecation>,
}

/// Scratch state for Pass 1b (`Checker::interface_signatures`), dropped once interfaces resolve.
pub(super) struct InterfacePass {
    pub(super) active: Option<InterfaceId>,
    pub(super) in_assoc_bound: bool,
    pub(super) in_on_demand: bool,
    pub(super) partial_assoc_read: bool,
    pub(super) assoc_epoch: usize,
    pub(super) resolving_assocs: usize,
    pub(super) current_assoc_entry: Option<(InterfaceId, usize, usize)>,
    pub(super) params: Vec<ParamsState>,
    pub(super) assocs: Vec<Vec<AssocBoundState>>,
    pub(super) pending_queued: Vec<Vec<std::ops::Range<usize>>>,
    pub(super) work_bodies: Vec<Option<Body>>,
    pub(super) work_body_epochs: Vec<usize>,
}

impl InterfacePass {
    fn new(interfaces: usize) -> Self {
        Self {
            active: None,
            in_assoc_bound: false,
            in_on_demand: false,
            partial_assoc_read: false,
            assoc_epoch: 0,
            resolving_assocs: 0,
            current_assoc_entry: None,
            params: (0..interfaces).map(|_| ParamsState::Done).collect(),
            assocs: (0..interfaces).map(|_| Vec::new()).collect(),
            pending_queued: vec![Vec::new(); interfaces],
            work_bodies: (0..interfaces).map(|_| None).collect(),
            work_body_epochs: vec![0; interfaces],
        }
    }
}

/// Resolution state of an interface's type parameter bounds during Pass 1b.
#[derive(Default)]
pub(super) enum ParamsState {
    #[default]
    Done,
    Pending(PendingParams),
    Resolving(ResolvingParams),
}

/// Active resolution state for an interface's member-bearing parameter bounds in Pass 1b.
pub(super) struct ResolvingParams {
    pending_ifaces: Vec<Vec<(usize, InterfaceId)>>,
    deferred_self: Vec<Vec<(usize, ast::TypeExpr)>>,
    pending_non_self: Vec<Vec<(usize, ast::TypeExpr)>>,
    active_param: Vec<bool>,
    resolved_on_demand: Vec<(usize, usize, Option<Bound>)>,
}

/// Deferred parameter-bound inputs for one interface during Pass 1b.
pub(super) struct PendingParams {
    params: Vec<ast::TypeParam>,
    found: Vec<Vec<Option<Bound>>>,
    members: Vec<(usize, usize)>,
}

/// Resolution state of one member-bearing associated-type bound in Pass 1b.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AssocEntryState {
    Pending,
    Resolving,
    Done,
}

/// One member-bearing bound of an associated type during Pass 1b.
struct AssocEntry {
    /// Original index in the written bounds, to preserve source order.
    order: usize,
    written: ast::TypeExpr,
    /// Declared interface named by the bound, if any.
    iface: Option<InterfaceId>,
    state: AssocEntryState,
    resolved: Option<Bound>,
}

/// Per-entry resolution state for an associated type with member-bearing bounds.
pub(super) struct AssocPending {
    /// Non-member bounds resolved in Loop 1, with original source indices.
    non_member: Vec<(usize, Bound)>,
    entries: Vec<AssocEntry>,
}

/// Resolution state of an associated type's bounds during Pass 1b.
#[derive(Default)]
pub(super) enum AssocBoundState {
    #[default]
    Done,
    Active(AssocPending),
}

/// An associated type of an interface.
pub(super) struct AssocInfo {
    pub(super) name: ast::Ident,
    /// The interfaces it conforms to, over the interface's parameters (`Self` first).
    pub(super) bounds: Bounds,
}

/// A requirement's signature, over the interface's parameters (`Self` first) and then its own.
#[derive(Clone)]
pub(super) struct RequirementInfo {
    pub(super) name: ast::Ident,
    /// `fn` through the return type.
    pub(super) span: Span,
    /// Its own type parameters.
    pub(super) own: Vec<Symbol>,
    /// Where each of `own` is written.
    pub(super) own_at: Vec<Span>,
    /// The bounds of each of `own`.
    pub(super) bounds: Vec<Bounds>,
    /// `mut ` in front of `self`, through the start of `self`, if written.
    pub(super) self_mut: Option<Span>,
    /// Without `self`; `None` is `Error`.
    pub(super) params: Vec<Option<Type>>,
    /// How each of `params` receives its value.
    pub(super) modes: Vec<ast::ParamMode>,
    /// The name of each of `params`.
    pub(super) param_names: Vec<ast::Ident>,
    /// Where the type of each of `params` is written.
    pub(super) params_at: Vec<Span>,
    /// `None` is `Error`; no return type is `unit`.
    pub(super) ret: Option<Type>,
    /// Where the return type is written, if it is.
    pub(super) ret_at: Option<Span>,
    /// Its `@deprecated` attribute, if valid.
    pub(super) deprecated: Option<Deprecation>,
    /// The default method body declared in `lang.sisu`, if any.
    pub(super) default: Option<FuncId>,
}

/// A bound `T: I<A, ...>`, a conformance or an inheritance: the interface and its arguments,
/// without `Self`, plus any associated type bindings `Assoc = Type`.
#[derive(Clone)]
pub(super) struct Bound {
    pub(super) interface: InterfaceId,
    pub(super) args: TypeArgs,
    pub(super) bindings: Option<Rc<[BoundBinding]>>,
    /// Where the bound is written.
    pub(super) at: Span,
}

impl Bound {
    pub(super) fn plain(interface: InterfaceId, args: TypeArgs, at: Span) -> Self {
        Bound {
            interface,
            args,
            bindings: None,
            at,
        }
    }

    pub(super) fn bindings_iter(&self) -> impl Iterator<Item = &BoundBinding> {
        self.bindings.as_deref().into_iter().flatten()
    }

    pub(super) fn binding_types(&self) -> impl Iterator<Item = Type> + '_ {
        self.bindings_iter()
            .flat_map(|eq| std::iter::once(eq.ty).chain(eq.iargs.get().iter().copied()))
    }

    pub(super) fn all_types(&self) -> impl Iterator<Item = Type> + '_ {
        self.args.get().iter().copied().chain(self.binding_types())
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static BOUND_OBLIGATION_STEPS: Cell<usize> = const { Cell::new(0) };
}

/// A bound whose interface arguments and bindings are already substituted into the caller's scope.
/// Private `args` prevents callers from passing this bound through `subst_args` again.
#[derive(Clone)]
pub(super) struct AppliedBound {
    pub(super) interface: InterfaceId,
    args: TypeArgs,
    bindings: Option<Rc<[BoundBinding]>>,
    /// Where the bound is written.
    pub(super) at: Span,
}

impl AppliedBound {
    pub(super) fn plain(interface: InterfaceId, at: Span) -> Self {
        Self {
            interface,
            args: TypeArgs::NONE,
            bindings: None,
            at,
        }
    }

    pub(super) fn binding_types(&self) -> impl Iterator<Item = Type> + '_ {
        self.bindings
            .as_deref()
            .into_iter()
            .flatten()
            .flat_map(|eq| std::iter::once(eq.ty).chain(eq.iargs.get().iter().copied()))
    }

    pub(super) fn all_types(&self) -> impl Iterator<Item = Type> + '_ {
        self.args.get().iter().copied().chain(self.binding_types())
    }

    pub(super) fn holds_infer(&self) -> bool {
        self.args.holds_infer() || self.binding_types().any(Type::holds_infer)
    }

    pub(super) fn watch_len(&self) -> usize {
        self.args.get().len()
            + self.bindings.as_deref().map_or(0, |list| {
                list.iter().map(|eq| 1 + eq.iargs.get().len()).sum()
            })
    }
}

/// Whether `NoCopy` is accepted in a bound position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NoCopySite {
    Allowed,
    Interface,
    Assoc,
}

/// An equality binding `Assoc = Type` written on a bound `T: I<..., Assoc = Type>`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct BoundBinding {
    /// The interface that declares the associated type (the bound's interface or an inherited one).
    pub(super) declarer: InterfaceId,
    /// Arguments of `declarer` in the enclosing scope's terms (without `Self`).
    pub(super) iargs: TypeArgs,
    /// Index of the associated type in `self.interfaces[declarer.0].assoc`.
    pub(super) k: usize,
    /// The type that `declarer.assoc[k]` is bound to (over the enclosing scope's params).
    pub(super) ty: Type,
    /// Span of `Assoc = Type`.
    pub(super) at: Span,
}

type BindingList = Option<Rc<[BoundBinding]>>;

fn same_bindings(a: Option<&[BoundBinding]>, b: Option<&[BoundBinding]>) -> bool {
    let (a, b) = (a.unwrap_or(&[]), b.unwrap_or(&[]));
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.declarer == y.declarer && x.iargs == y.iargs && x.k == y.k && x.ty == y.ty
        })
}

fn reduce_bound_list(reducer: &mut super::assoc::AssocReducer<'_, '_>, list: &mut [Bound]) -> bool {
    let mut changed = false;
    for bound in list {
        let (next_args, _) = reducer.reduce_args(bound.args);
        if next_args != bound.args {
            bound.args = next_args;
            changed = true;
        }
        if let Some(bindings) = &bound.bindings {
            let mut b_changed = false;
            let updated: Vec<BoundBinding> = bindings
                .iter()
                .map(|eq| {
                    let (iargs, _) = reducer.reduce_args(eq.iargs);
                    let ty = reducer.reduce(eq.ty);
                    b_changed |= iargs != eq.iargs || ty != eq.ty;
                    BoundBinding { iargs, ty, ..*eq }
                })
                .collect();
            if b_changed {
                bound.bindings = Some(updated.into());
                changed = true;
            }
        }
    }
    changed
}

/// Whether a binding lives on a type parameter bound or an associated type bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AssocBindingSite {
    TypeParam,
    AssocType(InterfaceId),
}

/// The bounds of one type parameter or associated type, as the checker stores them.
#[derive(Clone, Default)]
pub(super) struct Bounds {
    /// The bounds that name an interface, in source order.
    pub(super) list: Vec<Bound>,
    /// Whether a written bound named no interface for certain: `bound` returned `None`. The
    /// parameter is then unknown in each body (`param_interfaces`).
    pub(super) failed: bool,
    /// Whether the parameter carries a valid `NoCopy` bound.
    pub(super) no_copy: bool,
    /// Whether the parameter carried an invalid `NoCopy` bound (E0190) so uses give no E0187.
    pub(super) poisoned_no_copy: bool,
}

/// A requirement that a type parameter's bounds give: the interface that declares it, with its
/// arguments (without `Self`), and the requirement's place among the interface's.
#[derive(Clone, Copy)]
pub(super) struct Required {
    pub(super) interface: InterfaceId,
    pub(super) args: TypeArgs,
    pub(super) method: usize,
}

/// A bound check that waits for every conformance, in the scope `scope`.
pub(super) struct PendingBound {
    check: Check,
    scope: usize,
    /// Where the type that holds `ty` is kept, if it is kept: a type that fails the check is
    /// unknown there.
    place: Option<Slot>,
}

impl PendingBound {
    /// Normalizes every type and interface argument held by this pending check.
    pub(super) fn normalize_with(&mut self, norm_ty: &mut impl FnMut(Type) -> Type) {
        match &mut self.check {
            Check::Applied { ty, .. } => *ty = norm_ty(*ty),
            Check::Arguments { bound, this, .. } => {
                bound.args = normalize_args_with(bound.args, norm_ty);
                *this = norm_ty(*this);
            }
            Check::Conforms { ty, bound, .. } => {
                *ty = norm_ty(*ty);
                bound.args = normalize_args_with(bound.args, norm_ty);
            }
            Check::Any { bound } => {
                bound.args = normalize_args_with(bound.args, norm_ty);
            }
        }
    }
}

/// Normalizes `args` when it holds an associated type, keeping each argument via `norm_ty`.
pub(super) fn normalize_args_with(
    args: TypeArgs,
    norm_ty: &mut impl FnMut(Type) -> Type,
) -> TypeArgs {
    if !args.has_assoc() {
        return args;
    }
    let list: Vec<Type> = args.get().iter().map(|&arg| norm_ty(arg)).collect();
    TypeArgs::intern(&list)
}

/// Normalizes every bound's interface arguments in `bounds`.
pub(super) fn normalize_bounds_with(bounds: &mut [Bounds], norm_ty: &mut impl FnMut(Type) -> Type) {
    for param in bounds {
        for bound in &mut param.list {
            bound.args = normalize_args_with(bound.args, norm_ty);
        }
    }
}

/// What a pending bound check reads.
pub(super) enum Check {
    /// The applied class or enum type `ty`, each of whose arguments is written at the span of
    /// `ats`: each argument meets the bounds of its parameter.
    Applied { ty: Type, ats: Vec<Span> },
    /// The arguments of `bound`, each written at the span of `ats`, for the type `this` that
    /// has the interface: each argument meets the bounds of the interface's parameter.
    Arguments {
        bound: Bound,
        this: Type,
        ats: Vec<Span>,
    },
    /// The type `ty`, written at `at`, conforms to the interface of `bound`, which `ty` implies of
    /// the type written at `base`.
    Conforms {
        ty: Type,
        bound: Bound,
        at: Span,
        base: Span,
    },
    /// The interface of `bound`, which is written after `any`, can be `any`.
    Any { bound: Bound },
}

/// Where a resolved type is kept: the type of a parameter or a result of a signature, of a field,
/// of a payload of a variant, or of a requirement's parameter or result.
#[derive(Clone, Copy)]
pub(super) enum Slot {
    Param(FuncId, usize),
    Ret(FuncId),
    StructField(StructId, usize),
    Payload(EnumId, usize, usize),
    RequirementParam(InterfaceId, usize, usize),
    RequirementRet(InterfaceId, usize),
    /// The body of a type alias, by its place among the aliases.
    Alias(usize),
    /// A bound check queued during on-demand interface bound resolution.
    AssocBound,
}

/// The type parameters in scope where a pending check was queued, and their bounds.
#[derive(Clone)]
pub(super) struct Scope {
    params: Vec<Symbol>,
    bounds: Vec<Bounds>,
    self_type: SelfType,
}

impl Scope {
    /// Normalizes every bound's interface arguments in this scope.
    pub(super) fn normalize_bounds(&mut self, norm_ty: &mut impl FnMut(Type) -> Type) {
        normalize_bounds_with(&mut self.bounds, norm_ty);
    }
}

/// The pending bound checks while `run_pending_bounds` runs them. A query for a generated
/// conformance reads the payload types of an enum, and a payload that fails its check is unknown,
/// so the checks that keep a payload run when a query first reads it (`settle_payload`), or in
/// queue order, whichever comes first: the answer of a query does not depend on the order of the
/// declarations.
pub(super) struct Waiting {
    /// Each check not run yet; a check that runs is taken out.
    checks: Vec<Option<PendingBound>>,
    /// The scope of each check.
    scope_of: Vec<usize>,
    scopes: Vec<Scope>,
    /// The checks that keep each payload type, by their place in `checks`, until a query reads it.
    payloads: FxHashMap<(EnumId, usize, usize), Vec<usize>>,
}

/// How an operator runs for an operand type (`Checker::operation`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Operation {
    /// The operand type has the interface, and the operator is lowered this way.
    Run(Dispatch),
    /// The type has the interface only through the poison of a broken block: no code is made.
    Poison,
    /// The type has no such interface.
    Missing,
}

/// How a language interface holds for a type (`Checker::lang_path`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LangPath {
    /// A written conformance, the one at this place among the interface's, whose methods all exist.
    Written(usize),
    /// The compiler writes it.
    Generated,
    /// It holds only because a broken block may have given it, or because a conformance lacks
    /// methods and has its own error: no code is made from it.
    PoisonOnly,
    /// The type has no such conformance.
    None,
}

/// What the first loop of pass 1b (`Checker::interface_head`) keeps of one interface for the
/// second (`Checker::interface_signature`).
struct Head {
    /// The bound checks that the first loop queued for the interface.
    queued: std::ops::Range<usize>,
}

fn has_disallowed_resolved_assoc(ty: Type, site: AssocBindingSite) -> bool {
    fn visit(ty: Type, owner_iface: InterfaceId, seen: &mut FxHashSet<Type>) -> bool {
        if !ty.has_assoc() || !seen.insert(ty) {
            return false;
        }
        if let TypeKind::Assoc(base, iface, ..) = ty.kind()
            && !(matches!(base.kind(), TypeKind::Param(_, 0)) && iface == owner_iface)
        {
            return true;
        }
        let mut bad = false;
        let _ = ty.map_children(|child| {
            if !bad && visit(child, owner_iface, seen) {
                bad = true;
            }
            child
        });
        bad
    }
    if !ty.has_assoc() {
        return false;
    }
    let owner_iface = match site {
        AssocBindingSite::TypeParam => return true,
        AssocBindingSite::AssocType(iface) => iface,
    };
    let mut seen = FxHashSet::default();
    visit(ty, owner_iface, &mut seen)
}

impl<'src> Checker<'src> {
    /// Pass 1b, after every name is known: resolves each interface's inheritance, bounds and
    /// requirement signatures, then reports its inheritance cycles and the requirements that it
    /// declares again. The inheritance of every interface comes first (`interface_head`), and
    /// then the rest of each (`interface_signature`). `items` holds the interfaces in
    /// `InterfaceId` order.
    pub(super) fn interface_signatures(&mut self, items: &[&ast::Item]) {
        let interfaces: Vec<&ast::Interface> = items
            .iter()
            .filter_map(|item| match item {
                ast::Item::Interface(interface) => Some(interface),
                _ => None,
            })
            .collect();
        // First every inheritance list and non-member bounds, then signatures and on-demand member
        // bounds: a read of an associated type resolves any target interface bounds it needs.
        self.pass1b = Some(InterfacePass::new(self.interfaces.len()));
        let mut heads = Vec::with_capacity(interfaces.len());
        for (i, &interface) in interfaces.iter().enumerate() {
            // A fresh body: the parameters of a requirement are bound in it, and so are dropped.
            let (head, _) = self.with_body(Body::default(), |checker| {
                checker.interface_head(interface, InterfaceId(i))
            });
            heads.push(head);
        }
        for (i, (&interface, head)) in interfaces.iter().zip(heads).enumerate() {
            self.with_body(Body::default(), |checker| {
                checker.interface_signature(interface, InterfaceId(i), head);
            });
        }
        let pass1b = self
            .pass1b
            .take()
            .expect("pass1b should exist at end of interface_signatures");
        debug_assert!(
            pass1b
                .params
                .iter()
                .all(|state| matches!(state, ParamsState::Done)),
            "every interface parameter state should be Done after interface_signatures"
        );
        debug_assert!(
            pass1b
                .assocs
                .iter()
                .flatten()
                .all(|state| matches!(state, AssocBoundState::Done)),
            "every associated type state should be Done after interface_signatures"
        );
        let edges: Vec<Vec<usize>> = self
            .interfaces
            .iter()
            .map(|info| info.inherits.iter().map(|b| b.interface.0).collect())
            .collect();
        let component = components(&edges);
        self.inheritance_cycles(&interfaces, &edges, &component);
        self.inherited_requirements(&interfaces, &edges, &component);
        for (i, info) in self.interfaces.iter().enumerate() {
            for requirement in &info.requirements {
                (self.declaring.entry(requirement.name.name).or_default()).push(InterfaceId(i));
            }
        }
        self.interfaces_resolved = true;
        self.report_deferred_as_type();
    }

    /// Records the associated types of `interface`, whose id is `id` and whose parameters are
    /// `own` as arguments, and puts them in scope as bare names over `Self`. Gives the ones that
    /// are first of their name.
    fn declare_assoc<'a>(
        &mut self,
        interface: &'a ast::Interface,
        id: InterfaceId,
        own: TypeArgs,
    ) -> Vec<&'a ast::AssocType> {
        let mut named = FxHashMap::default();
        let mut declared = Vec::new();
        for assoc in &interface.assoc {
            self.attributes(&assoc.attrs, Target::AssocType, &assoc.name);
            let owner = Some(interface.name.name.as_str());
            if self.first_definition(&mut named, Kind::Type, owner, &assoc.name) {
                declared.push(assoc);
            }
        }
        self.interfaces[id.0].assoc = (declared.iter())
            .map(|assoc| AssocInfo {
                name: assoc.name.clone(),
                bounds: Bounds::default(),
            })
            .collect();
        self.put_assoc_in_scope(id, own);
        declared
    }

    /// Builds the bare-name choices for the associated types of `id` over `own`.
    fn assoc_choices(&self, id: InterfaceId, own: TypeArgs) -> Rc<Choices> {
        let this_type = Type::intern(TypeKind::Param(self.interfaces[id.0].type_params[0], 0));
        Rc::new(Choices::new(
            (self.interfaces[id.0].assoc.iter().enumerate())
                .map(|(k, assoc)| {
                    let k =
                        u32::try_from(k).expect("an interface should have fewer than 2^32 types");
                    let ty = Type::intern(TypeKind::Assoc(this_type, id, own, k));
                    Choice {
                        name: assoc.name.clone(),
                        ty: Some(ty),
                        at: assoc.name.span,
                    }
                })
                .collect(),
        ))
    }

    /// Puts the associated types of the interface `id`, whose parameters are `own` as arguments,
    /// in scope as bare names over `Self`. The report of a name declared twice is made once, by
    /// `declare_assoc`.
    fn put_assoc_in_scope(&mut self, id: InterfaceId, own: TypeArgs) {
        self.body.types.assoc = self.assoc_choices(id, own);
    }

    /// Puts the type parameters of the interface `id` and its `Self` in scope. Gives the bound
    /// that `Self` conforms to the interface itself, with the interface's parameters as the
    /// arguments.
    fn enter_interface(&mut self, interface: &ast::Interface, id: InterfaceId) -> Bound {
        let params = self.interfaces[id.0].type_params.clone();
        self.body.types.set_type_params(&params);
        self.body.types.self_type = SelfType::Known(Type::intern(TypeKind::Param(params[0], 0)));
        let own: Vec<Type> = (1..)
            .zip(&params[1..])
            .map(|(i, &name)| Type::intern(TypeKind::Param(name, i)))
            .collect();
        Bound {
            interface: id,
            args: TypeArgs::intern(&own),
            bindings: None,
            at: interface.name.span,
        }
    }

    /// The first loop of pass 1b for `interface`, whose id is `id`: its associated types, its
    /// inheritance list, and the bounds of its associated types that name no member. A read of
    /// an associated type goes through the inheritance and the bounds of other interfaces. So
    /// each of them is final before the second loop (`interface_signature`) reads one. The bounds
    /// of the parameters are not in scope yet. The checks that this queues take them in the
    /// second loop.
    #[expect(
        clippy::too_many_lines,
        reason = "associated types, inheritance and param/assoc NoCopy checks stay in one pass"
    )]
    fn interface_head(&mut self, interface: &ast::Interface, id: InterfaceId) -> Head {
        let from = self.queued();
        let this = self.enter_interface(interface, id);
        // The associated types come first: a bare name stands for one in the interface.
        let declared = self.declare_assoc(interface, id, this.args);
        self.body.types.set_bounds(
            0,
            vec![Bounds {
                list: vec![this.clone()],
                failed: false,
                no_copy: false,
                poisoned_no_copy: false,
            }],
        );
        self.inherit_list(interface, id, &declared);
        let mut found: Vec<Vec<Option<Bound>>> = (interface.type_params.iter())
            .map(|param| vec![None; param.bounds.len()])
            .collect();
        let mut members = Vec::new();
        for (i, param) in interface.type_params.iter().enumerate() {
            let place =
                u32::try_from(1 + i).expect("an interface should have fewer than 2^32 parameters");
            let param_ty = Some(Type::intern(TypeKind::Param(param.name.name, place)));
            for (j, ty) in param.bounds.iter().enumerate() {
                if ty.names_member() {
                    members.push((i, j));
                } else {
                    found[i][j] = self.bound(ty, param_ty);
                }
            }
        }
        let mut param_bounds = Vec::with_capacity(1 + interface.type_params.len());
        param_bounds.push(Bounds {
            list: vec![this],
            failed: false,
            no_copy: false,
            poisoned_no_copy: false,
        });
        for (row, param) in found.iter_mut().zip(&interface.type_params) {
            let mut no_copy = false;
            let mut poisoned_no_copy = false;
            let mut failed = false;
            let mut list = Vec::new();
            for (slot, ty) in row.iter_mut().zip(&param.bounds) {
                match slot {
                    Some(bound)
                        if self.take_no_copy(
                            bound,
                            NoCopySite::Interface,
                            &mut no_copy,
                            &mut poisoned_no_copy,
                        ) =>
                    {
                        *slot = None;
                    }
                    Some(bound) => list.push(bound.clone()),
                    None if !ty.names_member() => failed = true,
                    None => {}
                }
            }
            param_bounds.push(Bounds {
                list,
                failed,
                no_copy,
                poisoned_no_copy,
            });
        }
        self.interfaces[id.0].bounds.clone_from(&param_bounds);
        self.body.types.set_bounds(0, param_bounds);
        let param_state = if members.is_empty() {
            ParamsState::Done
        } else {
            ParamsState::Pending(PendingParams {
                params: interface.type_params.clone(),
                found,
                members,
            })
        };
        self.pass1b
            .as_mut()
            .expect("pass1b should be initialized during interface_head")
            .params[id.0] = param_state;
        let mut assoc_states = Vec::with_capacity(declared.len());
        for (k, assoc) in declared.iter().enumerate() {
            let ty = self.body.types.assoc.at(k).ty;
            let (mut non_member, entries, failed) = self.split_member_bounds(&assoc.bounds, ty);
            let mut no_copy = false;
            let mut poisoned_no_copy = false;
            let mut list = Vec::new();
            non_member.retain(|(_, bound)| {
                if self.take_no_copy(
                    bound,
                    NoCopySite::Assoc,
                    &mut no_copy,
                    &mut poisoned_no_copy,
                ) {
                    false
                } else {
                    list.push(bound.clone());
                    true
                }
            });
            self.interfaces[id.0].assoc[k].bounds = Bounds {
                list,
                failed,
                no_copy,
                poisoned_no_copy,
            };
            assoc_states.push(if entries.is_empty() {
                AssocBoundState::Done
            } else {
                AssocBoundState::Active(AssocPending {
                    non_member,
                    entries,
                })
            });
        }
        self.pass1b
            .as_mut()
            .expect("pass1b should be initialized during interface_head")
            .assocs[id.0] = assoc_states;
        Head {
            queued: from..self.queued(),
        }
    }

    /// Resolves non-member bounds in `written` for `target` and defers member-bearing entries.
    fn split_member_bounds(
        &mut self,
        written: &[ast::TypeExpr],
        target: Option<Type>,
    ) -> (Vec<(usize, Bound)>, Vec<AssocEntry>, bool) {
        let mut non_member = Vec::new();
        let mut entries = Vec::new();
        let mut failed = false;
        for (order, ty) in written.iter().enumerate() {
            if ty.names_member() {
                entries.push(AssocEntry {
                    order,
                    written: ty.clone(),
                    iface: self.written_interface(ty),
                    state: AssocEntryState::Pending,
                    resolved: None,
                });
            } else if let Some(bound) = self.bound(ty, target) {
                non_member.push((order, bound));
            } else {
                failed = true;
            }
        }
        (non_member, entries, failed)
    }

    /// Resolves the inheritance list of `interface`, whose id is `id` and whose associated types
    /// are `declared`. An entry that names an associated type of `Self`, of a parameter or of the
    /// interface is never fit: it is reported from its text, so that no read of a closure that is
    /// not final is made for it.
    fn inherit_list(
        &mut self,
        interface: &ast::Interface,
        id: InterfaceId,
        declared: &[&ast::AssocType],
    ) {
        let mut local = FxHashSet::default();
        if !interface.inherits.is_empty() {
            local.extend(interface.type_params.iter().map(|param| param.name.name));
            local.extend(declared.iter().map(|assoc| assoc.name.name));
        }
        let is_local = |name: Symbol| local.contains(&name);
        let mut inherits = Vec::new();
        let mut inherits_at = Vec::new();
        let mut inherits_failed = false;
        for ty in &interface.inherits {
            let found = if ty.names_local_member(&is_local) {
                self.report_inherited_member(ty, interface, &is_local);
                None
            } else {
                self.inherited(ty, interface)
            };
            if let Some(bound) = found {
                if self.is_no_copy(bound.interface) {
                    self.error(DiagnosticKind::NoCopyNotAllowed {
                        at: bound.at,
                        reason: NoCopyReason::InterfaceInherit,
                    });
                } else {
                    debug_assert!(
                        !bound.args.has_assoc(),
                        "an inherited interface should hold no associated type in its arguments"
                    );
                    inherits.push(bound);
                    inherits_at.push(ty.span);
                }
            } else {
                inherits_failed = true;
            }
        }
        self.interfaces[id.0].inherits = inherits;
        self.interfaces[id.0].inherits_at = inherits_at;
        self.interfaces[id.0].inherits_failed = inherits_failed;
    }

    /// Reports the entry `ty` of the inheritance list of `interface`, which names an associated
    /// type of `Self` or of a name that `is_local`: the entry is no interface, or an argument of
    /// it is no parameter, and a member is neither.
    fn report_inherited_member(
        &mut self,
        ty: &ast::TypeExpr,
        interface: &ast::Interface,
        is_local: &impl Fn(Symbol) -> bool,
    ) {
        if ty.optional > 0 {
            self.not_an_interface(ty, NotInterface::Optional);
            return;
        }
        match &ty.kind {
            ast::TypeKind::Applied(applied) => {
                for written in (applied.args.iter()).filter(|arg| arg.names_local_member(is_local))
                {
                    self.error(DiagnosticKind::InheritedArgument {
                        arg: written.to_string(),
                        interface: interface.name.name.to_string(),
                        at: written.span,
                        form: InheritedArgumentForm::BuiltParam,
                    });
                }
            }
            ast::TypeKind::Member { .. } => self.not_an_interface(ty, NotInterface::Assoc),
            ast::TypeKind::Array(_) => self.not_an_interface(ty, NotInterface::Array),
            ast::TypeKind::Any(_) => self.not_an_interface(ty, NotInterface::Any),
            ast::TypeKind::Result { .. } => self.not_an_interface(ty, NotInterface::Enum),
            ast::TypeKind::Function { .. } => self.not_an_interface(ty, NotInterface::Function),
            ast::TypeKind::Name(_) | ast::TypeKind::SelfType => {
                unreachable!("a name that is no member should not be reported as one")
            }
        }
    }

    /// Resolves the bounds, requirements and parameters of `interface`, whose id is `id`: the
    /// second loop of pass 1b, after `interface_head` has run for every interface. `head` is
    /// what the first loop kept for this one.
    #[expect(
        clippy::too_many_lines,
        reason = "resolves interface bounds, requirements, parameters, and attributes in one pass"
    )]
    fn interface_signature(&mut self, interface: &ast::Interface, id: InterfaceId, head: Head) {
        self.ensure_interface_params(id);
        for k in 0..self.interfaces[id.0].assoc.len() {
            self.ensure_assoc_bounds(id, k, None, false);
        }
        let this = self.enter_interface(interface, id);
        let bounds = self.interfaces[id.0].bounds.clone();
        self.body.types.set_bounds(0, bounds);
        self.put_assoc_in_scope(id, this.args);
        if self.resolve_interface_bound_bindings(interface, id) {
            let bounds = self.interfaces[id.0].bounds.clone();
            self.body.types.set_bounds(0, bounds);
        }
        // Checks queued in Loop 1 or during on-demand resolution waited without final bounds.
        self.rescope(head.queued);
        let pending_queued = self
            .pass1b
            .as_mut()
            .map_or_default(|pass1b| std::mem::take(&mut pass1b.pending_queued[id.0]));
        for range in pending_queued {
            self.rescope(range);
        }
        self.put_assoc_in_scope(id, this.args);
        let mut first = FxHashMap::default();
        // The names of the interface's parameters, and then the requirement's own: the scope of
        // the interface is set up once, and a requirement adds and removes only its own.
        let mut taken = FxHashMap::default();
        for param in &interface.type_params {
            taken
                .entry(param.name.name)
                .or_insert((param.name.span, Definition::Type));
        }
        let scope = self.body.types.type_params.len();
        for requirement in &interface.methods {
            let facts = self.attributes(&requirement.attrs, Target::Requirement, &requirement.name);
            let owner = interface.name.name.as_str();
            let first_of_name = self.first_definition(
                &mut first,
                Definition::Method,
                Some(owner),
                &requirement.name,
            );
            self.own_type_params(&mut taken, &requirement.type_params);
            let own: Vec<Symbol> = (requirement.type_params.iter())
                .map(|param| param.name.name)
                .collect();
            self.body.types.push_type_params(&own);
            // The bounds first, so that a type in the signature meets them.
            let bounds = self.declare_bounds(
                scope,
                Vec::new(),
                &requirement.type_params,
                NoCopySite::Allowed,
            );
            // A requirement has no body: its parameters are checked as a function's are.
            self.body.state.scopes.push(FxHashMap::default());
            let mut params = Vec::new();
            // The checks that each parameter's type queues, then the result's.
            let mut queued = Vec::new();
            for param in &requirement.params {
                let from = self.queued();
                let ty = self.resolve(&param.ty).ok().map(|ty| {
                    super::assoc::reduce_assoc_with(&self.interfaces, &self.body.types.bounds, ty)
                });
                queued.push(from..self.queued());
                params.push(ty);
                self.declare(&param.name, ty, BindingKind::Param, None);
            }
            self.pop_scope();
            let from = self.queued();
            let ret = requirement
                .ret
                .as_ref()
                .map_or(Some(Type::UNIT), |ret| self.resolve(ret).ok())
                .map(|ty| {
                    super::assoc::reduce_assoc_with(&self.interfaces, &self.body.types.bounds, ty)
                });
            let ret_queued = from..self.queued();
            self.body.types.truncate_type_params(scope);
            if requirement.mut_self.is_some() {
                self.mut_self_names.insert(requirement.name.name);
            }
            if let Some(body) = &requirement.default_body
                && !crate::front_end::in_lang(requirement.name.span)
            {
                self.error(DiagnosticKind::InterfaceBody {
                    at: body.span,
                    form: crate::diagnostic::InterfaceBodyForm::Body,
                });
            }
            if first_of_name {
                let r = self.interfaces[id.0].requirements.len();
                for (i, queued) in queued.into_iter().enumerate() {
                    self.keep_at(queued, Slot::RequirementParam(id, r, i));
                }
                self.keep_at(ret_queued, Slot::RequirementRet(id, r));
                self.interfaces[id.0].requirements.push(RequirementInfo {
                    name: requirement.name.clone(),
                    span: requirement.span,
                    own,
                    own_at: requirement
                        .type_params
                        .iter()
                        .map(|p| p.name.span)
                        .collect(),
                    bounds,
                    self_mut: (requirement.mut_self.as_ref())
                        .map(|m| Span::new(m.keyword.start(), m.receiver.start())),
                    params,
                    modes: requirement.params.iter().map(|p| p.mode).collect(),
                    param_names: requirement.params.iter().map(|p| p.name.clone()).collect(),
                    params_at: requirement.params.iter().map(|p| p.ty.span).collect(),
                    ret,
                    ret_at: requirement.ret.as_ref().map(|ret| ret.span),
                    deprecated: facts.deprecated,
                    default: None,
                });
            }
            for param in &requirement.type_params {
                if taken
                    .get(&param.name.name)
                    .is_some_and(|&(span, _)| span == param.name.span)
                {
                    taken.remove(&param.name.name);
                }
            }
        }
    }

    /// Builds a fresh `Body` for resolving member-bearing bounds of interface `id`.
    fn fresh_interface_body(&self, id: InterfaceId) -> Body {
        let params = &self.interfaces[id.0].type_params;
        let own: Vec<Type> = (1..)
            .zip(&params[1..])
            .map(|(i, &name)| Type::intern(TypeKind::Param(name, i)))
            .collect();
        let own = TypeArgs::intern(&own);
        let mut body = Body::default();
        body.types
            .set_type_scope(params, self.interfaces[id.0].bounds.clone());
        body.types.self_type = SelfType::Known(Type::intern(TypeKind::Param(params[0], 0)));
        body.types.assoc = self.assoc_choices(id, own);
        body
    }

    /// Clears stale associated-type caches in `self.body` for `(id, k)`.
    fn clear_assoc_caches_for(&mut self, id: InterfaceId, k: usize) {
        let matches_target = |ty: Type| matches!(ty.kind(), TypeKind::Assoc(_, iface, _, idx) if iface == id && idx as usize == k);
        self.body
            .types
            .assoc_conforming
            .retain(|&ty, _| !matches_target(ty));
        self.body.types.named.retain(|&ty, _| !matches_target(ty));
        self.body
            .types
            .unknown_assoc
            .retain(|&ty| !matches_target(ty));
        self.body.types.required.clear();
        self.body.types.conformed.clear();
        self.body.types.leaves.clear();
    }

    /// Updates `self.body` parameter bounds and clears caches for any parameter or assoc changed.
    fn sync_interface_body(&mut self, id: InterfaceId) {
        let target_bounds = &self.interfaces[id.0].bounds;
        if self.body.types.bounds.len() < target_bounds.len() {
            self.body
                .types
                .bounds
                .resize(target_bounds.len(), Bounds::default());
        }
        let mut changed = false;
        let bounds_key = |b: &Bounds| (b.list.len(), b.failed, b.no_copy, b.poisoned_no_copy);
        for (p, target) in target_bounds.iter().enumerate() {
            let current = &self.body.types.bounds[p];
            if bounds_key(current) != bounds_key(target) {
                self.body.types.bounds[p] = target.clone();
                if p < self.body.types.conforming.len() {
                    self.body.types.conforming[p] = None;
                }
                let place =
                    u32::try_from(p).expect("an interface should have fewer than 2^32 parameters");
                let param_ty = Type::intern(TypeKind::Param(self.body.types.type_params[p], place));
                self.body.types.named.remove(&param_ty);
                self.body.types.unknown.retain(|&u| u != p);
                changed = true;
            }
        }
        let pass1b = self.pass1b_mut();
        if pass1b.work_body_epochs[id.0] != pass1b.assoc_epoch {
            pass1b.work_body_epochs[id.0] = pass1b.assoc_epoch;
            self.body.types.assoc_conforming.clear();
            self.body
                .types
                .named
                .retain(|ty, _| !matches!(ty.kind(), TypeKind::Assoc(..)));
            self.body.types.unknown_assoc.clear();
            changed = true;
        }
        if changed {
            self.body.types.required.clear();
            self.body.types.conformed.clear();
            self.body.types.leaves.clear();
            self.body.types.scope = None;
        }
    }

    /// Returns the active Pass 1b scratch state.
    fn pass1b_mut(&mut self) -> &mut InterfacePass {
        self.pass1b
            .as_mut()
            .expect("pass1b should exist during Pass 1b")
    }

    /// Returns the active `AssocPending` state of `(id, k)`.
    fn active_assoc_mut(&mut self, id: InterfaceId, k: usize) -> &mut AssocPending {
        match &mut self.pass1b_mut().assocs[id.0][k] {
            AssocBoundState::Active(pending) => pending,
            AssocBoundState::Done => {
                unreachable!("active associated-type bound should be in Active state")
            }
        }
    }

    /// Returns the active `ResolvingParams` state of interface `id`.
    fn resolving_params_mut(&mut self, id: InterfaceId) -> &mut ResolvingParams {
        match &mut self.pass1b_mut().params[id.0] {
            ParamsState::Resolving(res) => res,
            _ => unreachable!("active interface parameter bounds should be Resolving"),
        }
    }

    /// Runs `f` inside `id`'s cached working `Body`, preserving alias limits and stack depth.
    fn with_interface_body<R>(&mut self, id: InterfaceId, f: impl FnOnce(&mut Self) -> R) -> R {
        let same = self
            .pass1b
            .as_ref()
            .is_some_and(|pass1b| pass1b.active == Some(id));
        if same {
            return ensure_stack(|| {
                self.isolate_written(|checker| {
                    checker.sync_interface_body(id);
                    f(checker)
                })
            });
        }
        ensure_stack(|| {
            self.isolate_written(|checker| {
                let (taken, prev_active) = {
                    let pass1b = checker
                        .pass1b
                        .as_mut()
                        .expect("pass1b should exist during with_interface_body");
                    (pass1b.work_bodies[id.0].take(), pass1b.active.replace(id))
                };
                let body = taken.unwrap_or_else(|| checker.fresh_interface_body(id));
                let (out, body) = checker.with_body(body, |checker| {
                    checker.sync_interface_body(id);
                    f(checker)
                });
                let pass1b = checker
                    .pass1b
                    .as_mut()
                    .expect("pass1b should still exist after with_interface_body");
                pass1b.active = prev_active;
                if pass1b.work_bodies[id.0].is_none() {
                    pass1b.work_bodies[id.0] = Some(body);
                }
                if let Some(caller_id) = prev_active {
                    checker.sync_interface_body(caller_id);
                }
                out
            })
        })
    }

    /// Claims unclaimed checks queued from `from` onward as `Slot::AssocBound` for `id`.
    fn claim_assoc_checks(&mut self, id: InterfaceId, from: usize) {
        let (Some(pending), Some(pass1b)) = (&mut self.pending_bounds, &mut self.pass1b) else {
            return;
        };
        let mut start = None;
        for (offset, check) in pending[from..].iter_mut().enumerate() {
            if check.place.is_none() {
                check.place = Some(Slot::AssocBound);
                start.get_or_insert(from + offset);
            } else if let Some(begin) = start.take() {
                pass1b.pending_queued[id.0].push(begin..from + offset);
            }
        }
        if let Some(begin) = start {
            pass1b.pending_queued[id.0].push(begin..pending.len());
        }
    }

    /// Whether `iface` (or an inherited interface) declares `name`.
    fn iface_declares_assoc(&self, iface: InterfaceId, name: Symbol) -> bool {
        let names = self.names_of(iface);
        names.wide || names.by_name.contains_key(&name)
    }

    /// Whether associated type `k` of `id` still has unresolved member-bearing bounds.
    pub(super) fn assoc_is_active(&self, id: InterfaceId, k: usize) -> bool {
        self.pass1b
            .as_ref()
            .is_some_and(|p| matches!(p.assocs[id.0][k], AssocBoundState::Active(_)))
    }

    /// Whether parameter `place` of `id` has a pending bound whose interface declares `name`.
    pub(super) fn pending_param_declares(
        &self,
        id: InterfaceId,
        place: usize,
        name: Symbol,
    ) -> bool {
        let Some(pass1b) = &self.pass1b else {
            return false;
        };
        match &pass1b.params[id.0] {
            ParamsState::Resolving(res) => {
                res.pending_ifaces.get(place - 1).is_some_and(|entries| {
                    entries
                        .iter()
                        .any(|&(_, iface)| self.iface_declares_assoc(iface, name))
                })
            }
            _ => false,
        }
    }

    /// Whether Pass 1b is currently resolving a member-bearing associated-type bound.
    pub(super) fn in_assoc_bound(&self) -> bool {
        self.pass1b.as_ref().is_some_and(|p| p.in_assoc_bound)
    }

    /// Whether Pass 1b is resolving a non-`Self` parameter bound on demand.
    pub(super) fn in_on_demand(&self) -> bool {
        self.pass1b.as_ref().is_some_and(|p| p.in_on_demand)
    }

    /// Records that a partial associated-type closure was read, so completion clears caches.
    pub(super) fn mark_partial_assoc_read(&mut self) {
        self.pass1b_mut().partial_assoc_read = true;
    }

    /// Whether `entry` can supply `wanted`, or any bound when `wanted` is `None`.
    fn assoc_entry_matches(&self, entry: &AssocEntry, wanted: Option<Symbol>) -> bool {
        let Some(name) = wanted else {
            return true;
        };
        #[cfg(test)]
        super::reached("assoc_entry_matches");
        entry
            .iface
            .is_none_or(|iface| self.iface_declares_assoc(iface, name))
    }

    /// Finds the next pending entry for `(id, k)` that matches `wanted` and skips `skip_entry`.
    fn next_pending_assoc_entry(
        &self,
        id: InterfaceId,
        k: usize,
        wanted: Option<Symbol>,
        skip_entry: Option<usize>,
    ) -> Option<(usize, ast::TypeExpr)> {
        let pass1b = self.pass1b.as_ref()?;
        let AssocBoundState::Active(pending) = &pass1b.assocs[id.0][k] else {
            return None;
        };
        for (idx, entry) in pending.entries.iter().enumerate() {
            if Some(idx) == skip_entry || entry.state != AssocEntryState::Pending {
                continue;
            }
            if self.assoc_entry_matches(entry, wanted) {
                return Some((idx, entry.written.clone()));
            }
        }
        None
    }

    /// Rebuilds `Bounds` for `(id, k)` in source order and invalidates partial closure caches.
    fn rebuild_assoc_bounds(&mut self, id: InterfaceId, k: usize) {
        let prev = &self.interfaces[id.0].assoc[k].bounds;
        let (mut failed, mut no_copy, mut poisoned_no_copy) =
            (prev.failed, prev.no_copy, prev.poisoned_no_copy);
        let (raw_list, partial_read) = {
            let pending = self.active_assoc_mut(id, k);
            let mut ordered = Vec::with_capacity(pending.non_member.len() + pending.entries.len());
            ordered.extend_from_slice(&pending.non_member);
            let mut all_done = true;
            for entry in &pending.entries {
                match entry.state {
                    AssocEntryState::Done => {
                        if let Some(bound) = &entry.resolved {
                            ordered.push((entry.order, bound.clone()));
                        } else {
                            failed = true;
                        }
                    }
                    AssocEntryState::Pending | AssocEntryState::Resolving => {
                        all_done = false;
                    }
                }
            }
            ordered.sort_by_key(|&(order, _)| order);
            let list: Vec<Bound> = ordered.into_iter().map(|(_, bound)| bound).collect();
            let pass1b = self.pass1b_mut();
            if all_done {
                pass1b.assocs[id.0][k] = AssocBoundState::Done;
            }
            let partial_read = pass1b.partial_assoc_read;
            if partial_read {
                pass1b.assoc_epoch += 1;
                pass1b.work_body_epochs[id.0] = pass1b.assoc_epoch;
            }
            (list, partial_read)
        };
        let mut list = Vec::with_capacity(raw_list.len());
        for bound in raw_list {
            if !self.take_no_copy(
                &bound,
                NoCopySite::Assoc,
                &mut no_copy,
                &mut poisoned_no_copy,
            ) {
                list.push(bound);
            }
        }
        self.interfaces[id.0].assoc[k].bounds = Bounds {
            list,
            failed,
            no_copy,
            poisoned_no_copy,
        };
        if partial_read {
            self.clear_assoc_caches_for(id, k);
        }
    }

    /// Resolves matching member-bearing bounds of `(id, k)` on demand.
    /// Returns `true` when another matching interface bound of `(id, k)` is actively resolving.
    pub(super) fn ensure_assoc_bounds(
        &mut self,
        id: InterfaceId,
        k: usize,
        wanted: Option<Symbol>,
        self_read: bool,
    ) -> bool {
        let Some(pass1b) = &self.pass1b else {
            return false;
        };
        if matches!(pass1b.assocs[id.0][k], AssocBoundState::Done) {
            return false;
        }
        let skip_entry = if self_read {
            pass1b
                .current_assoc_entry
                .filter(|&(eid, ek, _)| eid == id && ek == k)
                .map(|(_, _, idx)| idx)
        } else {
            None
        };
        if self
            .next_pending_assoc_entry(id, k, wanted, skip_entry)
            .is_some()
        {
            self.with_interface_body(id, |checker| {
                let ty = checker.body.types.assoc.at(k).ty;
                while let Some((entry_idx, written)) =
                    checker.next_pending_assoc_entry(id, k, wanted, skip_entry)
                {
                    let (saved_in_assoc, saved_entry) = {
                        checker.active_assoc_mut(id, k).entries[entry_idx].state =
                            AssocEntryState::Resolving;
                        let pass1b = checker.pass1b_mut();
                        pass1b.resolving_assocs += 1;
                        (
                            std::mem::replace(&mut pass1b.in_assoc_bound, true),
                            pass1b.current_assoc_entry.replace((id, k, entry_idx)),
                        )
                    };
                    let from = checker.queued();
                    let bound = checker.bound(&written, ty);
                    checker.claim_assoc_checks(id, from);
                    {
                        let pass1b = checker.pass1b_mut();
                        pass1b.current_assoc_entry = saved_entry;
                        pass1b.in_assoc_bound = saved_in_assoc;
                        pass1b.resolving_assocs -= 1;
                        let pending = checker.active_assoc_mut(id, k);
                        pending.entries[entry_idx].resolved.clone_from(&bound);
                        pending.entries[entry_idx].state = AssocEntryState::Done;
                    }
                    if bound.is_none() {
                        checker.interfaces[id.0].assoc[k].bounds.failed = true;
                    }
                    checker.rebuild_assoc_bounds(id, k);
                    let pass1b = checker.pass1b_mut();
                    if pass1b.resolving_assocs == 0 {
                        pass1b.partial_assoc_read = false;
                    }
                }
            });
        }
        let pass1b = self
            .pass1b
            .as_ref()
            .expect("pass1b should exist after ensure_assoc_bounds");
        let AssocBoundState::Active(pending) = &pass1b.assocs[id.0][k] else {
            return false;
        };
        pending.entries.iter().enumerate().any(|(idx, entry)| {
            Some(idx) != skip_entry
                && entry.state == AssocEntryState::Resolving
                && entry.iface.is_some()
                && self.assoc_entry_matches(entry, wanted)
        })
    }

    /// Resolves member-bearing parameter bounds on interface `id` via `resolve_member_bounds`.
    /// Returns `true` when `id`'s parameter bounds are already being resolved on the active stack.
    pub(super) fn ensure_interface_params(&mut self, id: InterfaceId) -> bool {
        let Some(pass1b) = self.pass1b.as_mut() else {
            return false;
        };
        match std::mem::take(&mut pass1b.params[id.0]) {
            ParamsState::Done => false,
            ParamsState::Resolving(res) => {
                pass1b.params[id.0] = ParamsState::Resolving(res);
                true
            }
            ParamsState::Pending(mut pending) => {
                let count = pending.params.len();
                let mut pending_ifaces = vec![Vec::new(); count];
                for &(i, j) in &pending.members {
                    if let Some(iface) = self.written_interface(&pending.params[i].bounds[j]) {
                        pending_ifaces[i].push((j, iface));
                    }
                }
                let pass1b = self
                    .pass1b
                    .as_mut()
                    .expect("pass1b should exist during ensure_interface_params");
                pass1b.params[id.0] = ParamsState::Resolving(ResolvingParams {
                    pending_ifaces,
                    deferred_self: vec![Vec::new(); count],
                    pending_non_self: vec![Vec::new(); count],
                    active_param: vec![false; count],
                    resolved_on_demand: Vec::new(),
                });
                let saved_in_assoc = std::mem::replace(&mut pass1b.in_assoc_bound, false);
                let saved_on_demand = std::mem::replace(&mut pass1b.in_on_demand, false);
                self.with_interface_body(id, |checker| {
                    let from = checker.queued();
                    checker.resolve_member_bounds(
                        1,
                        &pending.params,
                        &mut pending.found,
                        &pending.members,
                    );
                    checker.claim_assoc_checks(id, from);
                    let mut member_failed = vec![false; pending.found.len()];
                    for &(i, j) in &pending.members {
                        if pending.found[i][j].is_none() {
                            member_failed[i] = true;
                        }
                    }
                    for (i, row) in pending.found.into_iter().enumerate() {
                        let prev = &checker.interfaces[id.0].bounds[1 + i];
                        let failed = prev.failed || member_failed[i];
                        let no_copy = prev.no_copy;
                        let poisoned_no_copy = prev.poisoned_no_copy;
                        let list = row.into_iter().flatten().collect();
                        checker.interfaces[id.0].bounds[1 + i] = Bounds {
                            list,
                            failed,
                            no_copy,
                            poisoned_no_copy,
                        };
                    }
                    let bounds = checker.interfaces[id.0].bounds.clone();
                    checker.body.types.set_bounds(0, bounds);
                    checker
                        .pass1b
                        .as_mut()
                        .expect("pass1b should exist when finishing ensure_interface_params")
                        .params[id.0] = ParamsState::Done;
                });
                let pass1b = self.pass1b_mut();
                pass1b.in_assoc_bound = saved_in_assoc;
                pass1b.in_on_demand = saved_on_demand;
                false
            }
        }
    }

    /// Records `bound` (or failure) for parameter `place` on interface `id` and drops stale caches.
    fn push_interface_param_bound(&mut self, id: InterfaceId, place: usize, bound: Option<Bound>) {
        let is_some = bound.is_some();
        if let Some(bound) = bound {
            self.interfaces[id.0].bounds[place].list.push(bound.clone());
            self.body.types.bounds[place].list.push(bound);
        } else {
            self.interfaces[id.0].bounds[place].failed = true;
            self.body.types.bounds[place].failed = true;
            if !self.body.types.unknown.contains(&place) {
                self.body.types.unknown.push(place);
            }
        }
        if place < self.body.types.conforming.len() {
            self.body.types.conforming[place] = None;
        }
        let place32 =
            u32::try_from(place).expect("an interface should have fewer than 2^32 parameters");
        let param_ty = Type::intern(TypeKind::Param(self.body.types.type_params[place], place32));
        self.body.types.named.remove(&param_ty);
        if is_some && !self.body.types.bounds[place].failed {
            self.body.types.unknown.retain(|&u| u != place);
        }
        self.body.types.required.clear();
        self.body.types.conformed.clear();
        self.body.types.leaves.clear();
    }

    /// Resolves deferred or waiting member bounds of parameter `place` on `id` on demand.
    /// Returns `true` when `place` is already on the active resolution stack.
    pub(super) fn ensure_deferred_self_param(&mut self, id: InterfaceId, place: usize) -> bool {
        let Some(idx) = place.checked_sub(1) else {
            return false;
        };
        let (deferred, non_self) = {
            let Some(pass1b) = &mut self.pass1b else {
                return false;
            };
            let ParamsState::Resolving(res) = &mut pass1b.params[id.0] else {
                return false;
            };
            if res.active_param.get(idx).copied().unwrap_or(false) {
                return true;
            }
            let deferred = res
                .deferred_self
                .get_mut(idx)
                .map_or_default(std::mem::take);
            let non_self = res
                .pending_non_self
                .get_mut(idx)
                .map_or_default(std::mem::take);
            if deferred.is_empty() && non_self.is_empty() {
                return false;
            }
            res.active_param[idx] = true;
            (deferred, non_self)
        };
        let saved_in_assoc = self
            .pass1b
            .as_mut()
            .is_some_and(|p| std::mem::replace(&mut p.in_assoc_bound, false));
        let saved_on_demand = self
            .pass1b
            .as_mut()
            .is_some_and(|p| std::mem::replace(&mut p.in_on_demand, false));
        self.with_interface_body(id, |checker| {
            let name = checker.interfaces[id.0].type_params[place];
            let place32 =
                u32::try_from(place).expect("an interface should have fewer than 2^32 parameters");
            let this = Some(Type::intern(TypeKind::Param(name, place32)));
            for (entries, on_demand) in [(deferred, false), (non_self, true)] {
                if entries.is_empty() {
                    continue;
                }
                checker.pass1b_mut().in_on_demand = on_demand;
                for (j, written) in entries {
                    #[cfg(test)]
                    super::BOUND_STEPS.set(super::BOUND_STEPS.get() + 1);
                    let bound = checker.bound(&written, this);
                    checker.push_interface_param_bound(id, place, bound.clone());
                    let res = checker.resolving_params_mut(id);
                    res.pending_ifaces[idx].retain(|&(bj, _)| bj != j);
                    res.resolved_on_demand.push((idx, j, bound));
                }
            }
        });
        let pass1b = self.pass1b_mut();
        pass1b.in_assoc_bound = saved_in_assoc;
        pass1b.in_on_demand = saved_on_demand;
        self.resolving_params_mut(id).active_param[idx] = false;
        false
    }

    /// Resolves the bounds of `params`, which are in scope, and puts them in scope after `head`,
    /// the bounds of the parameters from the place `first` on that come before `params`. Gives
    /// all of them.
    ///
    /// A bound that names an associated type in its arguments, as `T: Convert<S.Item>`, needs the
    /// bounds of the parameter it is written through, which may come after it. So the bounds that
    /// name none are resolved first and put in scope, and then the others, each after the bounds
    /// it needs (see `resolve_member_bounds`). An associated type whose base has no bound that
    /// declares it is not found, and is reported once.
    ///
    /// A check of an applied type that a bound names waits for every conformance. It takes the
    /// scope when it is queued, which has no bound of `params` yet, so it takes the scope that has
    /// them all once they are in place.
    /// Handles `lang.no_copy` in a bound position: records `no_copy` or reports E0190 and
    /// returns `true` when the bound should be stripped from `Bounds::list`.
    fn take_no_copy(
        &mut self,
        bound: &Bound,
        site: NoCopySite,
        no_copy: &mut bool,
        poisoned_no_copy: &mut bool,
    ) -> bool {
        if !self.is_no_copy(bound.interface) {
            return false;
        }
        match site {
            NoCopySite::Allowed => *no_copy = true,
            NoCopySite::Interface => {
                *poisoned_no_copy = true;
                self.error(DiagnosticKind::NoCopyNotAllowed {
                    at: bound.at,
                    reason: NoCopyReason::InterfaceParam,
                });
            }
            NoCopySite::Assoc => {
                *poisoned_no_copy = true;
                self.error(DiagnosticKind::NoCopyNotAllowed {
                    at: bound.at,
                    reason: NoCopyReason::Assoc,
                });
            }
        }
        true
    }

    pub(super) fn declare_bounds(
        &mut self,
        first: usize,
        head: Vec<Bounds>,
        params: &[ast::TypeParam],
        site: NoCopySite,
    ) -> Vec<Bounds> {
        let queued = self.queued();
        let head_len = head.len();
        let at = first + head_len;
        debug_assert_eq!(
            at + params.len(),
            self.body.types.type_params.len(),
            "declare_bounds indices should align with body.types.type_params"
        );
        let mut found: Vec<Vec<Option<Bound>>> = (params.iter())
            .map(|param| vec![None; param.bounds.len()])
            .collect();
        let mut members = Vec::new();
        for (i, param) in params.iter().enumerate() {
            for (j, ty) in param.bounds.iter().enumerate() {
                if ty.names_member() {
                    members.push((i, j));
                } else {
                    found[i][j] = self.resolve_bound(at, params, i, j);
                }
            }
        }
        let mut no_copy_flags = vec![false; params.len()];
        let mut poisoned_flags = vec![false; params.len()];
        let mut failed_flags = vec![false; params.len()];
        for (i, (row, param)) in found.iter_mut().zip(params).enumerate() {
            for (slot, ty) in row.iter_mut().zip(&param.bounds) {
                match slot {
                    Some(bound)
                        if self.take_no_copy(
                            bound,
                            site,
                            &mut no_copy_flags[i],
                            &mut poisoned_flags[i],
                        ) =>
                    {
                        *slot = None;
                    }
                    None if !ty.names_member() => failed_flags[i] = true,
                    _ => {}
                }
            }
        }
        if !members.is_empty() {
            // The bounds so far are in scope, for the bounds that write an associated type. A
            // bound of a member that is not resolved yet is not a failure.
            let so_far = head
                .iter()
                .cloned()
                .chain(found.iter().enumerate().map(|(i, row)| Bounds {
                    list: row.iter().flatten().cloned().collect(),
                    failed: failed_flags[i],
                    no_copy: no_copy_flags[i],
                    poisoned_no_copy: poisoned_flags[i],
                }));
            self.body.types.set_bounds(first, so_far.collect());
            self.resolve_member_bounds(at, params, &mut found, &members);
            for &(i, j) in &members {
                match &found[i][j] {
                    Some(bound)
                        if self.take_no_copy(
                            bound,
                            site,
                            &mut no_copy_flags[i],
                            &mut poisoned_flags[i],
                        ) =>
                    {
                        found[i][j] = None;
                    }
                    None => failed_flags[i] = true,
                    _ => {}
                }
            }
        }
        let mut bounds = head;
        bounds.extend(found.into_iter().enumerate().map(|(i, row)| Bounds {
            failed: failed_flags[i],
            list: row.into_iter().flatten().collect(),
            no_copy: no_copy_flags[i],
            poisoned_no_copy: poisoned_flags[i],
        }));
        self.body.types.set_bounds(first, bounds.clone());
        self.resolve_param_bound_bindings(at, head_len, params, &mut bounds);
        self.body.types.set_bounds(first, bounds.clone());
        self.rescope(queued..self.queued());
        bounds
    }

    fn resolve_param_bound_bindings(
        &mut self,
        at: usize,
        head_len: usize,
        params: &[ast::TypeParam],
        bounds: &mut [Bounds],
    ) {
        let mut any_bindings = false;
        for (i, param) in params.iter().enumerate() {
            let place = u32::try_from(at + i)
                .expect("a declaration should have fewer than 2^32 parameters");
            let this = Type::intern(TypeKind::Param(param.name.name, place));
            any_bindings |= self.resolve_bindings_on_bounds(
                this,
                &param.bounds,
                &mut bounds[head_len + i],
                AssocBindingSite::TypeParam,
            );
        }
        if any_bindings {
            self.reduce_sibling_bounds(bounds, head_len);
        }
    }

    /// Attaches resolved `Assoc = Type` bindings directly onto each matching `Bound` in `target`,
    /// rejecting bindings on `NoCopy` bounds. Returns whether any binding or error was recorded.
    fn resolve_bindings_on_bounds(
        &mut self,
        this: Type,
        written_bounds: &[ast::TypeExpr],
        target: &mut Bounds,
        site: AssocBindingSite,
    ) -> bool {
        let mut changed = false;
        for ty in written_bounds {
            let ast::TypeKind::Applied(applied) = &ty.kind else {
                continue;
            };
            if applied.bindings.is_empty() {
                continue;
            }
            if let Some(pos) = target.list.iter().position(|b| b.at == ty.bare) {
                let bound = target.list[pos].clone();
                let (resolved, b_failed) =
                    self.resolve_bound_bindings(&bound, this, &applied.bindings, site);
                if !resolved.is_empty() {
                    target.list[pos].bindings = Some(resolved.into());
                }
                target.failed |= b_failed;
                changed = true;
            } else if matches!(
                self.meaning(applied.name, names::Site::new(Position::Bound, false)),
                Resolved::Item(ItemId::Interface(id)) if self.is_no_copy(id)
            ) {
                for binding in &applied.bindings {
                    self.error(DiagnosticKind::UnknownType {
                        name: binding.name.name.to_string(),
                        at: binding.name.span,
                        form: UnknownForm::NoAssociated {
                            base: applied.name.to_string(),
                            add: None,
                        },
                    });
                }
                target.failed = true;
                changed = true;
            }
        }
        changed
    }

    /// Reduces `bound.args`, `eq.iargs`, and `eq.ty` across sibling parameters to a fixpoint after
    /// every sibling's bindings are populated so chains in any order produce canonical bounds.
    fn reduce_sibling_bounds(&self, bounds: &mut [Bounds], head_len: usize) {
        for _ in 0..super::assoc::REDUCE_CHAIN_LIMIT {
            let snapshot = bounds.to_vec();
            let mut reducer = super::assoc::AssocReducer::new(&self.interfaces, &snapshot);
            let mut changed = false;
            for param_bounds in &mut bounds[head_len..] {
                changed |= reduce_bound_list(&mut reducer, &mut param_bounds.list);
            }
            if !changed {
                break;
            }
        }
    }

    /// Puts the checks `queued` in the scope now in place, which has the bounds that were not in
    /// scope when they were queued.
    pub(super) fn rescope(&mut self, queued: std::ops::Range<usize>) {
        if !queued.is_empty() {
            let scope = self.scope();
            let (skip, take) = (queued.start, queued.len());
            for check in (self.pending_bounds.iter_mut().flatten())
                .skip(skip)
                .take(take)
            {
                check.scope = scope;
            }
        }
    }

    /// The bound `j` of the parameter `i` of `params`, which start at the place `at`.
    fn resolve_bound(
        &mut self,
        at: usize,
        params: &[ast::TypeParam],
        i: usize,
        j: usize,
    ) -> Option<Bound> {
        let place =
            u32::try_from(at + i).expect("a declaration should have fewer than 2^32 parameters");
        let this = Some(Type::intern(TypeKind::Param(params[i].name.name, place)));
        self.bound(&params[i].bounds[j], this)
    }

    /// Whether `ty` writes an associated type through `Self`, such as `Self.A.Inner`.
    fn names_self_member(ty: &ast::TypeExpr) -> bool {
        match &ty.kind {
            ast::TypeKind::Member { base, .. } => Self::base_is_self(base),
            ast::TypeKind::Applied(applied) => applied.args.iter().any(Self::names_self_member),
            ast::TypeKind::Array(element) | ast::TypeKind::Any(element) => {
                Self::names_self_member(element)
            }
            ast::TypeKind::Result { ok, errs } => {
                Self::names_self_member(ok)
                    || errs.iter().any(|(err, _)| Self::names_self_member(err))
            }
            ast::TypeKind::Function { params, ret } => {
                params
                    .iter()
                    .any(|param| Self::names_self_member(&param.ty))
                    || Self::names_self_member(ret)
            }
            ast::TypeKind::Name(_) | ast::TypeKind::SelfType => false,
        }
    }

    fn base_is_self(base: &ast::TypeExpr) -> bool {
        match &base.kind {
            ast::TypeKind::SelfType => true,
            ast::TypeKind::Member { base, .. } => Self::base_is_self(base),
            ast::TypeKind::Applied(applied) => applied.args.iter().any(Self::names_self_member),
            ast::TypeKind::Array(element) | ast::TypeKind::Any(element) => {
                Self::names_self_member(element)
            }
            ast::TypeKind::Result { ok, errs } => {
                Self::names_self_member(ok)
                    || errs.iter().any(|(err, _)| Self::names_self_member(err))
            }
            ast::TypeKind::Function { params, ret } => {
                params
                    .iter()
                    .any(|param| Self::names_self_member(&param.ty))
                    || Self::names_self_member(ret)
            }
            ast::TypeKind::Name(_) => false,
        }
    }

    /// Resolves one deferred `Self`-member bound `(i, j)` of active interface `id`.
    fn resolve_deferred_self_entry(
        &mut self,
        id: InterfaceId,
        at: usize,
        i: usize,
        j: usize,
        name: Symbol,
        written: &ast::TypeExpr,
    ) -> Option<Bound> {
        #[cfg(test)]
        super::reached("resolve_deferred_self_entry");
        let res = self.resolving_params_mut(id);
        res.deferred_self[i].retain(|&(bj, _)| bj != j);
        res.active_param[i] = true;
        let pass1b = self.pass1b_mut();
        let saved_in_assoc = std::mem::replace(&mut pass1b.in_assoc_bound, false);
        let saved_on_demand = std::mem::replace(&mut pass1b.in_on_demand, false);
        let place = at + i;
        let place32 =
            u32::try_from(place).expect("a declaration should have fewer than 2^32 parameters");
        let this = Some(Type::intern(TypeKind::Param(name, place32)));
        let bound = self.bound(written, this);
        let pass1b = self.pass1b_mut();
        pass1b.in_assoc_bound = saved_in_assoc;
        pass1b.in_on_demand = saved_on_demand;
        let res = self.resolving_params_mut(id);
        res.active_param[i] = false;
        res.pending_ifaces[i].retain(|&(bj, _)| bj != j);
        self.push_interface_param_bound(id, place, bound.clone());
        bound
    }

    /// Moves bounds resolved on demand into `found`, marking their indices in `attempted` and
    /// `done_ms`.
    fn drain_on_demand(
        &mut self,
        id: InterfaceId,
        found: &mut [Vec<Option<Bound>>],
        member_index: &FxHashMap<(usize, usize), usize>,
        attempted: &mut [bool],
        done_ms: &mut Vec<usize>,
    ) {
        let drained = std::mem::take(&mut self.resolving_params_mut(id).resolved_on_demand);
        for (i, j, bound) in drained {
            found[i][j] = bound;
            let m = member_index[&(i, j)];
            attempted[m] = true;
            done_ms.push(m);
        }
    }

    /// Resolves one wave `now` of non-`Self` member bounds and adds them to scope.
    #[expect(
        clippy::too_many_arguments,
        reason = "wave resolution updates found, attempted, caches, and active-interface state"
    )]
    fn resolve_now_wave(
        &mut self,
        active_id: Option<InterfaceId>,
        at: usize,
        params: &[ast::TypeParam],
        found: &mut [Vec<Option<Bound>>],
        members: &[(usize, usize)],
        now: &[usize],
        attempted: &mut [bool],
        seen: &mut FxHashMap<usize, FxHashSet<(InterfaceId, TypeArgs)>>,
    ) {
        let mut wave = Vec::new();
        for &m in now {
            #[cfg(test)]
            super::BOUND_STEPS.set(super::BOUND_STEPS.get() + 1);
            attempted[m] = true;
            let (i, j) = members[m];
            if let Some(id) = active_id {
                let res = self.resolving_params_mut(id);
                res.active_param[i] = true;
                res.pending_non_self[i].retain(|&(bj, _)| bj != j);
            }
            found[i][j] = self.resolve_bound(at, params, i, j);
            if let Some(id) = active_id {
                let res = self.resolving_params_mut(id);
                res.active_param[i] = false;
                res.pending_ifaces[i].retain(|&(bj, _)| bj != j);
            }
            if let Some(bound) = &found[i][j] {
                wave.push((at + i, bound.clone()));
            } else {
                // At once: a later bound of this wave can read the parameter.
                self.body.types.bounds[at + i].failed = true;
                if let Some(id) = active_id {
                    self.interfaces[id.0].bounds[at + i].failed = true;
                }
            }
        }
        self.add_bounds(&wave, seen);
    }

    /// Initializes per-member `Self` flags, index map, and pending non-`Self` entries for `id`.
    fn init_member_resolution(
        &mut self,
        active_id: Option<InterfaceId>,
        params: &[ast::TypeParam],
        members: &[(usize, usize)],
    ) -> (Vec<bool>, FxHashMap<(usize, usize), usize>) {
        let is_self_member: Vec<bool> = members
            .iter()
            .map(|&(i, j)| active_id.is_some() && Self::names_self_member(&params[i].bounds[j]))
            .collect();
        let mut member_index = FxHashMap::default();
        if let Some(id) = active_id {
            for (m, &(i, j)) in members.iter().enumerate() {
                member_index.insert((i, j), m);
            }
            let res = self.resolving_params_mut(id);
            for (m, &(i, j)) in members.iter().enumerate() {
                if !is_self_member[m] {
                    res.pending_non_self[i].push((j, params[i].bounds[j].clone()));
                }
            }
        }
        (is_self_member, member_index)
    }

    /// Resolves into `found` the bounds `members` of `params`, as (parameter, place) pairs, that
    /// name an associated type of a parameter in their arguments. `found` holds the others, and
    /// `at` is the place of the first parameter. The bounds that `found` holds are in scope.
    ///
    /// An associated type `S.Item` holds the arguments of the bound of `S` that declares `Item`,
    /// so that bound resolves first. Interface names and argument text decide which bounds declare
    /// `Item` and which match. The resolution order is known before any bound resolves, and does
    /// not depend on parameter order. A bound waits for each declaration of its written name on
    /// other bounds. Thus resolution finds an ambiguity if two differ (E0156). A declaration that
    /// only the bound gives is no wait: then no other bound gives the type, and resolution
    /// reports it. The bounds resolve in waves. Each wave holds the bounds that wait for no one
    /// now. Its bounds enter scope together at its end, while a bound failure enters at once. Each
    /// bound and each name is read a fixed number of times.
    ///
    /// The remaining bounds wait for each other. Each bound on a loop reports E0030 at its
    /// associated type. Other bounds that wait for it stay unknown with no report of their own.
    fn resolve_member_bounds(
        &mut self,
        at: usize,
        params: &[ast::TypeParam],
        found: &mut [Vec<Option<Bound>>],
        members: &[(usize, usize)],
    ) {
        // The first place of each name, as `Body` finds a parameter.
        let place_of: FxHashMap<Symbol, usize> = (params.iter().enumerate().rev())
            .map(|(i, param)| (param.name.name, i))
            .collect();
        // For each bound, the associated types it writes, as the place of the parameter they go
        // through in the list and their name.
        let written: Vec<Vec<(usize, &ast::Ident)>> = members
            .iter()
            .map(|&(i, j)| {
                let mut roots = Vec::new();
                params[i].bounds[j].member_roots(&mut roots);
                (roots.into_iter())
                    .filter_map(|(root, name)| Some((*place_of.get(&root)?, name)))
                    .collect()
            })
            .collect();
        let mut waits = Waits::new(&written, params.len());
        self.find_declarers(params, found, members, &mut waits);
        let active_id = self.pass1b.as_ref().and_then(|pass1b| {
            let id = pass1b.active?;
            matches!(pass1b.params[id.0], ParamsState::Resolving(_)).then_some(id)
        });
        let (is_self_member, member_index) =
            self.init_member_resolution(active_id, params, members);
        let mut ready = waits.start();
        let mut deferred_indices = VecDeque::new();
        let mut attempted = vec![false; members.len()];
        let mut seen = FxHashMap::default();
        loop {
            let mut now = Vec::with_capacity(ready.len());
            for m in ready {
                if attempted[m] {
                    continue;
                }
                if is_self_member[m] {
                    let (i, j) = members[m];
                    let id = active_id.expect("Self member bound should have active interface");
                    self.resolving_params_mut(id).deferred_self[i]
                        .push((j, params[i].bounds[j].clone()));
                    deferred_indices.push_back(m);
                } else {
                    now.push(m);
                }
            }
            if !now.is_empty() {
                self.resolve_now_wave(
                    active_id,
                    at,
                    params,
                    found,
                    members,
                    &now,
                    &mut attempted,
                    &mut seen,
                );
                ready = waits.resolved(&now);
                continue;
            }
            let (Some(m), Some(id)) = (deferred_indices.pop_front(), active_id) else {
                break;
            };
            let mut done_ms = Vec::new();
            self.drain_on_demand(id, found, &member_index, &mut attempted, &mut done_ms);
            if !attempted[m] {
                #[cfg(test)]
                super::BOUND_STEPS.set(super::BOUND_STEPS.get() + 1);
                attempted[m] = true;
                let (i, j) = members[m];
                let written = params[i].bounds[j].clone();
                found[i][j] =
                    self.resolve_deferred_self_entry(id, at, i, j, params[i].name.name, &written);
                done_ms.push(m);
                self.drain_on_demand(id, found, &member_index, &mut attempted, &mut done_ms);
            }
            ready = waits.resolved(&done_ms);
        }
        if let Some(id) = active_id {
            let mut done_ms = Vec::new();
            self.drain_on_demand(id, found, &member_index, &mut attempted, &mut done_ms);
            if !done_ms.is_empty() {
                drop(waits.resolved(&done_ms));
            }
        }
        if waits.blocked.iter().all(|&blocked| blocked == 0) {
            return;
        }
        for (root, name) in waits.on_loops(&written) {
            self.error(DiagnosticKind::UnknownType {
                name: name.name.to_string(),
                at: name.span,
                form: UnknownForm::BoundsLoop {
                    base: params[root].name.name.to_string(),
                },
            });
        }
    }

    /// Fills `waits` with the declarations that the bounds of each parameter give to the keys
    /// that some bound writes through the parameter. `found` holds the bounds in scope. The
    /// names that an interface declares are read once for each interface, and each bound reads
    /// the shorter of that list and the keys of its parameter.
    fn find_declarers(
        &self,
        params: &[ast::TypeParam],
        found: &[Vec<Option<Bound>>],
        members: &[(usize, usize)],
        waits: &mut Waits,
    ) {
        let mut by_param: Vec<Vec<usize>> = vec![Vec::new(); params.len()];
        for (m, &(i, _)) in members.iter().enumerate() {
            by_param[i].push(m);
        }
        for (root, bounds) in by_param.iter().enumerate() {
            if !waits.is_root[root] {
                continue;
            }
            let scoped = (found[root].iter().enumerate()).filter_map(|(j, bound)| {
                Some((&params[root].bounds[j], bound.as_ref()?.interface, None))
            });
            let listed = bounds.iter().filter_map(|&m| {
                let (i, j) = members[m];
                let ty = &params[i].bounds[j];
                Some((ty, self.written_interface(ty)?, Some(m)))
            });
            for (ty, interface, giver) in scoped.chain(listed) {
                let Some(with) = self.written_arguments(ty, interface) else {
                    continue;
                };
                let (class, new) = waits.class(root, interface, with.clone(), giver);
                if !new {
                    continue;
                }
                let declared = self.names_of(interface);
                let keys = std::mem::take(&mut waits.keys_of[root]);
                let give = |waits: &mut Waits, key, name| {
                    for &at in declared.by_name.get(&name).into_iter().flatten() {
                        let declaration = declared.list[at];
                        let args = declaration.args.subst(&with);
                        waits.give(class, key, declaration.declarer, args);
                    }
                };
                if declared.wide {
                    // A name past the limit may be declared: the key waits for the bound, which
                    // is then reported, and the parameter is unknown for the bounds after it.
                    for &(name, key) in &keys {
                        #[cfg(test)]
                        super::BOUND_STEPS.set(super::BOUND_STEPS.get() + 1);
                        give(waits, key, name);
                        waits.give(class, key, interface, TypeArgs::intern(&with[1..]));
                    }
                } else if keys.len() <= declared.by_name.len() {
                    for &(name, key) in &keys {
                        #[cfg(test)]
                        super::BOUND_STEPS.set(super::BOUND_STEPS.get() + 1);
                        give(waits, key, name);
                    }
                } else {
                    for &name in declared.by_name.keys() {
                        #[cfg(test)]
                        super::BOUND_STEPS.set(super::BOUND_STEPS.get() + 1);
                        if let Some(&key) = waits.key_of.get(&(root, name)) {
                            give(waits, key, name);
                        }
                    }
                }
                waits.keys_of[root] = keys;
            }
        }
    }

    /// Adds each of `added`, a bound with the place of the type parameter that has it, to the
    /// bounds in scope. A closure that was found for the parameter before grows by the closure of
    /// the bound: `seen` keeps the entries of each such closure from one call to the next, so the
    /// work follows the closure of the bound and not the closure of the parameter. What was found
    /// from the bounds of the other parameters stays. The scope that was made stays too: whoever
    /// adds bounds in place makes it again when they are all in.
    fn add_bounds(
        &mut self,
        added: &[(usize, Bound)],
        seen: &mut FxHashMap<usize, FxHashSet<(InterfaceId, TypeArgs)>>,
    ) {
        self.body.types.required.clear();
        self.body.types.conformed.clear();
        self.body.types.leaves.clear();
        let active_interface = self.pass1b.as_ref().and_then(|pass1b| {
            let active_id = pass1b.active?;
            matches!(pass1b.params[active_id.0], ParamsState::Resolving(_)).then_some(active_id)
        });
        for (place, bound) in added {
            let place = *place;
            self.body.types.bounds[place].list.push(bound.clone());
            if let Some(active_id) = active_interface {
                self.interfaces[active_id.0].bounds[place]
                    .list
                    .push(bound.clone());
            }
            let Some(mut out) = self
                .body
                .types
                .conforming
                .get_mut(place)
                .and_then(Option::take)
            else {
                continue;
            };
            let seen = seen
                .entry(place)
                .or_insert_with(|| out.iter().copied().collect());
            let name = self.body.types.type_params[place];
            let place32 =
                u32::try_from(place).expect("a declaration should have fewer than 2^32 parameters");
            let receiver = Type::intern(TypeKind::Param(name, place32));
            // A closure that goes past the limit is reported where `read_declared_bounds` reads the
            // bound, for each bound that is declared. The bounds that wait for this parameter wait
            // for the bound that is past the limit too (see `Waits`), so none reads the closure
            // before it is made again.
            let before = out.len();
            let _ = self.extend_closure(
                receiver,
                std::slice::from_ref(bound),
                &mut out,
                seen,
                |_, _| {},
            );
            // Only the added entries are new: the scan follows them, not the whole closure.
            if self.closure_inherits_failed(&out[before..])
                && !self.body.types.unknown.contains(&place)
            {
                self.body.types.unknown.push(place);
            }
            self.body.types.conforming[place] = Some(out);
        }
    }

    /// The interface that `ty`, the bound of a parameter, names, if it names one that is declared.
    /// A bound that writes an associated type has arguments, so it is never a plain name.
    fn written_interface(&self, ty: &ast::TypeExpr) -> Option<InterfaceId> {
        #[cfg(test)]
        super::reached("written_interface");
        let ast::TypeKind::Applied(applied) = &ty.kind else {
            return None;
        };
        match self.meaning(applied.name, names::Site::new(Position::Bound, false)) {
            Resolved::Item(ItemId::Interface(id)) => Some(id),
            _ => None,
        }
    }

    /// The arguments that the bound `ty` of `interface` writes, led by the unit type for `Self`,
    /// each as a type parameter that its text names: two bounds that write the same text write
    /// the same type. `None` when their number is not the interface's.
    fn written_arguments(&self, ty: &ast::TypeExpr, interface: InterfaceId) -> Option<Vec<Type>> {
        let args = match &ty.kind {
            ast::TypeKind::Applied(applied) => &applied.args[..],
            _ => &[],
        };
        if args.len() + 1 != self.interfaces[interface.0].type_params.len() {
            return None;
        }
        let mut with = vec![Type::UNIT];
        with.extend(
            args.iter()
                .map(|arg| Type::intern(TypeKind::Param(Symbol::intern(&arg.to_string()), 0))),
        );
        Some(with)
    }

    /// The associated types that a bound of `interface` declares, with the ones that the interfaces
    /// it inherits declare. The arguments of a declaration are those of the interface that
    /// declares it, over the parameters of `interface`; `Self` stays the `Self` of `interface`,
    /// for the caller to replace with the type that has the bound. The walk stops at the closure
    /// limit, as the closure of a bound does (E0157): then `wide` is `true`, and the interfaces
    /// past the limit may declare any name.
    fn build_names(&self, interface: InterfaceId) -> Names {
        let params = &self.interfaces[interface.0].type_params;
        let this = Type::intern(TypeKind::Param(params[0], 0));
        let own: Vec<Type> = (1..)
            .zip(&params[1..])
            .map(|(i, &name)| Type::intern(TypeKind::Param(name, i)))
            .collect();
        let start = (interface, TypeArgs::intern(&own));
        let mut seen = FxHashSet::default();
        seen.insert(start);
        let mut walk = vec![start];
        let mut out = Vec::new();
        let mut with = Vec::new();
        let mut wide = false;
        let mut at = 0;
        while let Some(&(declarer, args)) = walk.get(at) {
            at += 1;
            #[cfg(test)]
            super::BOUND_STEPS.set(super::BOUND_STEPS.get() + 1);
            for (k, declared) in (0..).zip(&self.interfaces[declarer.0].assoc) {
                #[cfg(test)]
                super::DECLARED_BUILT.set(super::DECLARED_BUILT.get() + 1);
                out.push(Declaration {
                    name: declared.name.name,
                    declarer,
                    args,
                    k,
                });
            }
            with.clear();
            with.push(this);
            with.extend_from_slice(args.get());
            for (inherited, _) in self.inheritances(declarer) {
                let next = (inherited.interface, inherited.args.subst(&with));
                if walk.len() >= BOUND_CLOSURE_LIMIT {
                    wide |= !seen.contains(&next);
                } else if seen.insert(next) {
                    walk.push(next);
                }
            }
        }
        let mut by_name: FxHashMap<Symbol, Vec<usize>> = FxHashMap::default();
        for (at, declaration) in out.iter().enumerate() {
            by_name.entry(declaration.name).or_default().push(at);
        }
        Names {
            list: out,
            by_name,
            wide,
        }
    }

    /// What `build_names` finds for `interface`: built once for the program, as soon as every
    /// interface has its inheritance.
    pub(super) fn names_of(&self, interface: InterfaceId) -> Rc<Names> {
        if let Some(names) = self.declared.borrow().get(&interface) {
            return Rc::clone(names);
        }
        let names = Rc::new(self.build_names(interface));
        if self.interfaces_resolved {
            self.declared
                .borrow_mut()
                .insert(interface, Rc::clone(&names));
        }
        names
    }

    /// The interface `ty` names with its arguments, for the type `this` that has it, if that is
    /// known. `None`, reported, when it names no interface, or its arguments do not fit; `None`
    /// without a report for a broken name. The arguments are checked against the bounds of the
    /// interface's parameters once every conformance is known.
    pub(super) fn bound(&mut self, ty: &ast::TypeExpr, this: Option<Type>) -> Option<Bound> {
        let named = match &ty.kind {
            ast::TypeKind::Name(name) if ty.optional == 0 => Some((*name, &[][..], ty.span)),
            ast::TypeKind::Applied(applied) if ty.optional == 0 => {
                Some((applied.name, &applied.args[..], applied.angles))
            }
            _ => None,
        };
        if let Some((name, args, angles)) = named {
            match self.meaning(name, names::Site::new(Position::Bound, false)) {
                Resolved::Item(ItemId::Interface(id)) => {
                    let ident = ast::Ident {
                        name,
                        span: Span::new(ty.span.start(), ty.span.start() + name.as_str().len()),
                    };
                    self.deprecated_use(
                        ident.span,
                        super::attribute::DeprecatedDecl::Interface(id),
                    );
                    let declared = self.interfaces[id.0].type_params[1..].to_vec();
                    // An interface is copied by no one, so its arguments record no instantiation.
                    let written = args;
                    let args =
                        (self.type_args_of(&ident, &declared, written, angles, false)).ok()?;
                    let bound = Bound::plain(id, args, ty.bare);
                    if let (Some(this), false) = (this, written.is_empty()) {
                        let ats = written.iter().map(|arg| arg.span).collect();
                        self.check_arguments(bound.clone(), this, ats);
                    }
                    return Some(bound);
                }
                Resolved::Poisoned(..) => {
                    self.resolve_args(args);
                    return None;
                }
                _ => {}
            }
        }
        // An optional or an array of an interface is a type that is no interface. `resolve` would
        // say that the interface is no type, and advise a bound, which this already is.
        let shape = match &ty.kind {
            _ if ty.optional > 0 => Some(NotInterface::Optional),
            ast::TypeKind::Array(_) => Some(NotInterface::Array),
            ast::TypeKind::Result { .. } => Some(NotInterface::Enum),
            ast::TypeKind::Function { .. } => Some(NotInterface::Function),
            _ => None,
        };
        if let Some(kind) = shape
            && self.names_interface(ty)
        {
            self.not_an_interface(ty, kind);
            return None;
        }
        // Not an interface: `resolve` reports a name that is unknown or misused, and the rest is
        // a type that is no interface.
        let resolved = self.resolve(ty).ok()?;
        let kind = match resolved.kind() {
            TypeKind::Struct(..) => NotInterface::Struct,
            TypeKind::Enum(..) => NotInterface::Enum,
            TypeKind::Param(..) => NotInterface::TypeParam,
            TypeKind::Optional(..) => NotInterface::Optional,
            TypeKind::Array(..) => NotInterface::Array,
            TypeKind::Any(..) => NotInterface::Any,
            TypeKind::Assoc(..) => NotInterface::Assoc,
            TypeKind::Function(..) => NotInterface::Function,
            _ => NotInterface::BuiltIn,
        };
        self.not_an_interface(ty, kind);
        None
    }

    /// Reports the written type `ty`, which is a `kind` and no interface, at its name.
    fn not_an_interface(&mut self, ty: &ast::TypeExpr, kind: NotInterface) {
        self.error(DiagnosticKind::NotAnInterface {
            written: ty.to_string(),
            at: ty.span,
            kind,
        });
    }

    /// Whether `ty` is the name of a declared interface that no rejected or broken item poisons,
    /// with no `?` and no array around it.
    pub(super) fn is_interface_name(&self, ty: &ast::TypeExpr) -> bool {
        if ty.optional != 0 {
            return false;
        }
        let name = match &ty.kind {
            ast::TypeKind::Name(name) => *name,
            ast::TypeKind::Applied(applied) => applied.name,
            _ => return false,
        };
        if ty.bare.in_prelude() {
            return matches!(self.names.interface(name), Some(super::Declared::Known(_)));
        }
        self.names_interface(ty)
    }

    /// Whether the element of `ty`, past its arrays and its `?`, names a declared interface that
    /// no rejected or broken item poisons.
    fn names_interface(&self, ty: &ast::TypeExpr) -> bool {
        let name = match &ty.kind {
            ast::TypeKind::Array(element) => return self.names_interface(element),
            ast::TypeKind::Result { ok, errs } => {
                return self.names_interface(ok)
                    || errs.iter().any(|(err, _)| self.names_interface(err));
            }
            ast::TypeKind::Function { params, ret } => {
                return params.iter().any(|p| self.names_interface(&p.ty))
                    || self.names_interface(ret);
            }
            ast::TypeKind::Name(name) => *name,
            ast::TypeKind::Applied(applied) => applied.name,
            _ => return false,
        };
        matches!(
            self.meaning(name, names::Site::new(Position::Type, false)),
            Resolved::Item(ItemId::Interface(_))
        )
    }

    /// The interface that `ty`, in the inheritance list of `interface`, names. An argument that is
    /// built from a type parameter or names an associated type is reported, and so the inheritance
    /// is dropped: the closure of a bound copies arguments and never expands associated types.
    fn inherited(&mut self, ty: &ast::TypeExpr, interface: &ast::Interface) -> Option<Bound> {
        let bound = self.bound(ty, self.body.types.self_type.known())?;
        let ast::TypeKind::Applied(applied) = &ty.kind else {
            return Some(bound);
        };
        let mut fits = true;
        for (written, &arg) in applied.args.iter().zip(bound.args.get()) {
            let built_param = !matches!(arg.kind(), TypeKind::Param(..)) && arg.has_param();
            if built_param || arg.has_assoc() {
                let form = if built_param {
                    InheritedArgumentForm::BuiltParam
                } else if interface.type_params.is_empty() {
                    InheritedArgumentForm::Assoc
                } else {
                    InheritedArgumentForm::AssocGeneric
                };
                self.error(DiagnosticKind::InheritedArgument {
                    arg: written.to_string(),
                    interface: interface.name.name.to_string(),
                    at: written.span,
                    form,
                });
                fits = false;
            }
        }
        fits.then_some(bound)
    }

    /// Reports each cycle of inheritance once, on the first interface of its component in source
    /// order, at that interface's inheritance list.
    fn inheritance_cycles(
        &mut self,
        interfaces: &[&ast::Interface],
        edges: &[Vec<usize>],
        component: &[usize],
    ) {
        let mut size = vec![0; edges.len()];
        for &k in component {
            size[k] += 1;
        }
        let mut reported = vec![false; edges.len()];
        for (i, interface) in interfaces.iter().enumerate() {
            let cyclic = size[component[i]] > 1 || edges[i].contains(&i);
            if !cyclic || std::mem::replace(&mut reported[component[i]], true) {
                continue;
            }
            // An interface on a cycle inherits at least the next one on it.
            let (first, last) = (
                &interface.inherits[0],
                &interface.inherits[interface.inherits.len() - 1],
            );
            let through = cycle_through(edges, component, i)
                .into_iter()
                .map(|at| self.interfaces[at].name.name.to_string())
                .collect();
            self.error(DiagnosticKind::InheritanceCycle {
                name: interface.name.name.to_string(),
                at: first.span.to(last.span),
                through,
            });
        }
    }

    /// Reports each requirement that an interface declares and an interface it inherits has too.
    /// An interface on a cycle does not count the others on it: E0150 has reported them.
    ///
    /// Part of the third recorded exception to "A pass is linear in the program" (user,
    /// 2026-10-25; ruling F9 (a)): each interface reads the requirements of every interface it
    /// inherits, N interfaces by n inherited, which is the size of the report it may give. The
    /// walk follows `InterfaceId`s only, because a requirement's name does not depend on the
    /// arguments of the inheritance. To cap it would redesign the lookup, and cost a later change.
    fn inherited_requirements(
        &mut self,
        interfaces: &[&ast::Interface],
        edges: &[Vec<usize>],
        component: &[usize],
    ) {
        let mut seen = FxHashSet::default();
        let mut queue = Vec::new();
        let mut owners: FxHashMap<Symbol, (InterfaceId, Span)> = FxHashMap::default();
        let mut assoc_owners: FxHashMap<Symbol, (InterfaceId, Span)> = FxHashMap::default();
        for (i, interface) in interfaces.iter().enumerate() {
            seen.clear();
            seen.insert(i);
            queue.clear();
            queue.push(i);
            owners.clear();
            assoc_owners.clear();
            // Nearest first, so that the owner named is the nearest that has the requirement.
            let mut at = 0;
            while let Some(&n) = queue.get(at) {
                at += 1;
                for &inherited in &edges[n] {
                    if !seen.insert(inherited) {
                        continue;
                    }
                    #[cfg(test)]
                    super::INHERIT_VISITS.set(super::INHERIT_VISITS.get() + 1);
                    queue.push(inherited);
                    if component[inherited] == component[i] {
                        continue;
                    }
                    for requirement in &self.interfaces[inherited].requirements {
                        owners
                            .entry(requirement.name.name)
                            .or_insert((InterfaceId(inherited), requirement.name.span));
                    }
                    for assoc in &self.interfaces[inherited].assoc {
                        assoc_owners
                            .entry(assoc.name.name)
                            .or_insert((InterfaceId(inherited), assoc.name.span));
                    }
                }
            }
            let mut reports = Vec::new();
            for requirement in &self.interfaces[i].requirements {
                if let Some(&(owner, first)) = owners.get(&requirement.name.name) {
                    reports.push(DiagnosticKind::InheritedRequirement {
                        name: requirement.name.name.to_string(),
                        interface: interface.name.name.to_string(),
                        owner: self.interfaces[owner.0].name.name.to_string(),
                        at: requirement.name.span,
                        first,
                        assoc: false,
                    });
                }
            }
            for assoc in &self.interfaces[i].assoc {
                if let Some(&(owner, first)) = assoc_owners.get(&assoc.name.name) {
                    reports.push(DiagnosticKind::InheritedRequirement {
                        name: assoc.name.name.to_string(),
                        interface: interface.name.name.to_string(),
                        owner: self.interfaces[owner.0].name.name.to_string(),
                        at: assoc.name.span,
                        first,
                        assoc: true,
                    });
                }
            }
            for report in reports {
                self.error(report);
            }
        }
    }

    /// Whether the method `func` meets `requirement`: after `Self`, the interface's arguments
    /// and the method's own type parameters stand in for the requirement's (`base` holds the
    /// first two), it has the same parameter types, the same `mut` on each parameter and the same
    /// return type, and the same number of type parameters of its own, with the same bounds. A
    /// type that is `Error` matches any.
    pub(super) fn meets(&self, requirement: &RequirementInfo, func: FuncId, base: &[Type]) -> bool {
        let sig = &self.signatures[func.0];
        // `move self` meets no requirement. A `mut self` method meets only a `mut self`
        // requirement. A plain `self` method meets a plain or `mut self` requirement.
        let self_rejected = matches!(
            (sig.self_mode, requirement.self_mut),
            (ast::ParamMode::Move, _) | (ast::ParamMode::Mut, None)
        );
        if self_rejected
            || requirement.own.len() != sig.own
            || requirement.params.len() != sig.params.len()
        {
            return false;
        }
        let owner = sig.type_params.len() - sig.own;
        let mut with = base.to_vec();
        for (i, &name) in (owner..).zip(&sig.type_params[owner..]) {
            let i = u32::try_from(i).expect("a declaration should have fewer than 2^32 parameters");
            with.push(Type::intern(TypeKind::Param(name, i)));
        }
        // A requirement that names an associated type the conformance chooses no type for has its
        // own report, and meets any method.
        let differs = |want: Option<Type>, found: Option<Type>| match (want, found) {
            (Some(want), Some(found)) => self.subst(want, &with).is_some_and(|want| want != found),
            _ => false,
        };
        if requirement.modes != sig.modes
            || (requirement.params.iter().zip(&sig.params))
                .any(|(&want, &found)| differs(want, found))
            || differs(requirement.ret, sig.ret)
        {
            return false;
        }
        (requirement.bounds.iter().zip(&sig.bounds)).all(|(want, found)| {
            let want_list: Vec<_> = (want.list.iter())
                .map(|b| (b.interface, self.subst_args(b.args, &with)))
                .collect();
            let found_list: Vec<_> = (found.list.iter()).map(|b| (b.interface, b.args)).collect();
            let want_bindings: Vec<_> = want
                .list
                .iter()
                .flat_map(Bound::bindings_iter)
                .map(|b| {
                    (
                        b.declarer,
                        self.subst_args(b.iargs, &with),
                        b.k,
                        self.subst(b.ty, &with),
                    )
                })
                .collect();
            let found_bindings: Vec<_> = found
                .list
                .iter()
                .flat_map(Bound::bindings_iter)
                .map(|b| (b.declarer, b.iargs, b.k, Some(b.ty)))
                .collect();
            want.no_copy == found.no_copy
                && want_list.iter().all(|b| found_list.contains(b))
                && found_list.iter().all(|b| want_list.contains(b))
                && want_bindings.iter().all(|b| found_bindings.contains(b))
                && found_bindings.iter().all(|b| want_bindings.contains(b))
        })
    }

    /// Appends to `out` the interfaces of `bounds` and every interface they inherit, each
    /// `(interface, arguments)` once, where `receiver` is the type that meets the bounds. The
    /// arguments of an inherited interface are copied from the bound's, or from `receiver` for
    /// `Self`, or written without a parameter, so the closure never grows an argument. `seen` is
    /// a buffer for the walk, which the caller keeps from one closure to the next.
    ///
    /// The third recorded exception to "A pass is linear in the program" (user, 2026-10-25): a
    /// bound's closure is computed where it is declared and per body that has it, so a body costs
    /// the closure's size. The closure of arguments may double at each level of inheritance: an
    /// interface that inherits one twice, once with a parameter and once with a type, has the two
    /// as two entries. So the walk of each bound stops at `BOUND_CLOSURE_LIMIT` entries, and the
    /// caller reports E0157 at the bound.
    /// The check for E0034 does not read the closure, as it needs no arguments.
    ///
    /// `Err` holds the place in `bounds` of the bound whose interfaces went past the limit.
    pub(super) fn interfaces_of(
        &self,
        receiver: Type,
        bounds: &[Bound],
        out: &mut Vec<(InterfaceId, TypeArgs)>,
        seen: &mut FxHashSet<(InterfaceId, TypeArgs)>,
    ) -> Result<(), usize> {
        seen.clear();
        seen.extend(out.iter().copied());
        #[cfg(test)]
        super::CLOSURE_STEPS.set(super::CLOSURE_STEPS.get() + seen.len());
        self.extend_closure(receiver, bounds, out, seen, |_, _| {})
    }

    /// The interfaces that the type parameter at `place` in scope conforms to through its bounds,
    /// each with its arguments once, found when first asked for in a body.
    ///
    /// The third recorded exception to "A pass is linear in the program" (user, 2026-10-25; ruling
    /// F9 (b)): the closure is computed once for each body that has the bound, so a body costs
    /// the closure's size.
    pub(super) fn param_interfaces(&mut self, place: usize) -> &[(InterfaceId, TypeArgs)] {
        if let Some(id) = self.pass1b.as_ref().and_then(|pass1b| pass1b.active)
            && (1..self.interfaces[id.0].type_params.len()).contains(&place)
        {
            let _ = self.ensure_interface_params(id);
        }
        let body = &mut self.body;
        if body.types.conforming.len() <= place {
            body.types.conforming.resize(place + 1, None);
        }
        if self.body.types.conforming[place].is_none() {
            let mut out = Vec::new();
            let name = self.body.types.type_params[place];
            let receiver = Type::intern(TypeKind::Param(
                name,
                u32::try_from(place).expect("a declaration should have fewer than 2^32 parameters"),
            ));
            let bounds = self
                .body
                .types
                .bounds
                .get(place)
                .map_or(&[][..], |b| b.list.as_slice());
            let mut seen = std::mem::take(&mut self.closure_seen);
            let wide = self.interfaces_of(receiver, bounds, &mut out, &mut seen);
            self.closure_seen = seen;
            if let Err(k) = wide {
                self.too_wide(place, k);
            }
            let copyable = self
                .body
                .types
                .bounds
                .get(place)
                .is_none_or(|b| !b.no_copy && !b.poisoned_no_copy);
            if copyable
                && self.is_iterator(self.lang.iterator)
                && out.contains(&(self.lang.iterator, TypeArgs::NONE))
                && !out.contains(&(self.lang.iterable, TypeArgs::NONE))
            {
                out.push((self.lang.iterable, TypeArgs::NONE));
            }
            // The flag is final once its interface signature is done.
            if self.closure_inherits_failed(&out) && !self.body.types.unknown.contains(&place) {
                self.body.types.unknown.push(place);
            }
            self.body.types.conforming[place] = Some(out);
        }
        // Read on each call: a bound of the same wave can fail after the closure was found.
        let failed = self
            .body
            .types
            .bounds
            .get(place)
            .is_some_and(|bounds| bounds.failed);
        if failed && !self.body.types.unknown.contains(&place) {
            self.body.types.unknown.push(place);
        }
        self.body.types.conforming[place]
            .as_deref()
            .expect("the closure of a type parameter should be found by now")
    }

    /// Whether an interface of `closure` has an inheritance that failed (`inherits_failed`).
    pub(super) fn closure_inherits_failed(&self, closure: &[(InterfaceId, TypeArgs)]) -> bool {
        closure.iter().any(|(interface, _)| {
            #[cfg(test)]
            super::CLOSURE_STEPS.set(super::CLOSURE_STEPS.get() + 1);
            self.interfaces[interface.0].inherits_failed
        })
    }

    /// Reports the bound at place `k` among those of the type parameter at `place`, whose closure
    /// went past the limit: once for the bound, whatever bodies read it. The parameter is then
    /// unknown in this body: it conforms to every interface, and a method that its walk did not
    /// find draws no report.
    fn too_wide(&mut self, place: usize, k: usize) {
        self.body.types.unknown.push(place);
        let bound = &self.body.types.bounds[place].list[k];
        if self.wide_reported.insert(bound.at) {
            let text = self.source.type_text(bound.at);
            self.error(DiagnosticKind::BoundTooWide {
                kind: WideKind::Bound,
                written: format!("{}: {text}", self.body.types.type_params[place]),
                limit: BOUND_CLOSURE_LIMIT,
                at: bound.at,
            });
        }
    }

    /// Reports that the interface written at `at` in the list of `ty`, or in an `extend` block of
    /// it, gives more than `BOUND_CLOSURE_LIMIT` interfaces with those it inherits. The conformance
    /// is then unknown: `ty` has no report for what the walk did reach, as for a broken block.
    pub(super) fn too_wide_at(&mut self, ty: Type, at: Span) {
        let reported = self.error(DiagnosticKind::BoundTooWide {
            kind: WideKind::Conformance,
            written: format!("{}: {}", self.type_name(ty), self.source.type_text(at)),
            limit: BOUND_CLOSURE_LIMIT,
            at,
        });
        let holder =
            holder_of(ty).expect("a conformance's target should be a class, a struct or an enum");
        self.broken_extensions
            .insert(self.holder_name(holder), reported);
    }

    /// Reports once for the class, enum or struct `holder` that a query of `conforms` went past
    /// `CONFORMS_DEPTH_LIMIT` keys deep for (E0140). The report stands at its name, as the walk has
    /// no use to point at. It names the interface and the type of the root of the query.
    fn too_deep(&mut self, holder: Holder) {
        if !self.too_deep.insert(holder) {
            return;
        }
        let name = match holder {
            Holder::Enum(id) => &self.enums[id.0].name,
            Holder::Struct(id) => &self.structs[id.0].name,
            Holder::Array | Holder::String | Holder::Number(_) | Holder::Interface(_) => {
                unreachable!("a conforms query keys a struct or an enum")
            }
        };
        let (holder, at) = (name.name.to_string(), name.span);
        let (root, interface, args) = self
            .open
            .root()
            .expect("a query that is too deep should have a root");
        self.error(DiagnosticKind::ConformanceTooDeep {
            interface: self.bound_text(interface, args),
            root: self.type_name(root),
            limit: depth_limit(),
            holder,
            at,
        });
    }

    /// The requirements named `name` that the bounds of the type parameter or associated type `ty`
    /// give, each once, in the order of the bounds. The first ask for a type in a body indexes by
    /// name the requirements of its interfaces, and the rest read the index: a call costs a
    /// lookup, not a walk of the bounds.
    ///
    /// The third recorded exception to "A pass is linear in the program" (user, 2026-10-25; ruling
    /// F9 (e)): the candidates of a name are `n` for `n` interfaces of the bounds that declare it,
    /// and a call keeps them while it checks its arguments.
    pub(super) fn required(&mut self, ty: Type, name: Symbol) -> Vec<Required> {
        if !self.body.types.required.contains_key(&ty) {
            let entries = self.interfaces_for(ty);
            let mut by_name: FxHashMap<Symbol, Vec<Required>> = FxHashMap::default();
            for (interface, args) in entries {
                let requirements = &self.interfaces[interface.0].requirements;
                for (method, requirement) in requirements.iter().enumerate() {
                    #[cfg(test)]
                    super::CLOSURE_STEPS.set(super::CLOSURE_STEPS.get() + 1);
                    (by_name.entry(requirement.name.name).or_default()).push(Required {
                        interface,
                        args,
                        method,
                    });
                }
            }
            self.body.types.required.insert(ty, by_name);
        }
        (self.body.types.required[&ty].get(&name))
            .cloned()
            .unwrap_or_default()
    }

    /// Whether `ty` conforms to `interface` with `args` (without `Self`): a type parameter
    /// through its bounds and what they inherit, a class or an enum through its written
    /// conformance, and when none covers it, through the generated rule of a language interface
    /// (`conformance::generated`). A broken `extend` block may have given its target the
    /// conformance, so that holds. A type parameter that is unknown in this body (`is_unknown`)
    /// conforms to every interface.
    ///
    /// `Display` comes first: it holds for every type but `unit` and `never`, and reads no written
    /// conformance and no bound. A written `Eq` or `Ord` that covers a type decides, and when its
    /// bounds fail, the type has no such interface: no fallback to the generated rule. So every
    /// query nested here is a conjunction.
    ///
    /// An answer is kept by the type, the interface and its arguments, so a bound that several
    /// conformances share costs one answer for each type, not one for each way to it: with
    /// `extend<T: A & B> Box<T>: A` and `: B`, `Box^n<Leaf>: A` costs steps linear in `n`. The
    /// answer for a type that holds a type parameter changes with the bounds, so it is kept with
    /// the body (`TypeScope.conformed`).
    ///
    /// The fourth recorded exception to "A pass is linear in the program" (user, 2026-10-27;
    /// ruling F9): a query costs one step for each class or enum type that it forms (see
    /// `conformance::Open`). It decides each such type once for each interface and its arguments:
    /// a type with no type parameter once in the program, and a type that names one once in each
    /// body. An array or an optional adds
    /// one step for each of its levels where the query meets it. Each such type is a type that
    /// `mono` instantiates when the program uses it. The worst input is the branching chain of
    /// enums `E0<T>` … `En<T>`. Each `Ek` has the variants `A(E(k+1)<[T]>)` and
    /// `B(E(k+1)<T?>)`, so the chain forms 2^n types at its last level. `CONFORMS_STEPS` counts
    /// one step for each class or enum type. The search for the failing part on the error path
    /// (`failing_leaf`) keeps two caches split the same way (`leaves` and `TypeScope.leaves`). It
    /// decides each type once in the same way, and it has the same bound (user, 2026-10-31).
    /// `LEAF_STEPS` counts its steps.
    pub(super) fn conforms(&mut self, ty: Type, interface: InterfaceId, args: TypeArgs) -> bool {
        debug_assert!(
            !self.is_no_copy(interface),
            "`NoCopy` should be tracked via `Bounds::no_copy`, not `conforms`"
        );
        if interface == self.lang.display {
            return self.conforms_display(ty, args);
        }
        ensure_stack(|| match ty.kind() {
            TypeKind::Param(_, place) => {
                let place = place as usize;
                self.param_interfaces(place).contains(&(interface, args))
                    || self.body.types.unknown.contains(&place)
            }
            TypeKind::Assoc(..) => self.assoc_conforms(ty, interface, args),
            TypeKind::Any(..) => self.any_conforms(ty, interface, args),
            TypeKind::Enum(..) | TypeKind::Struct(..) => self.conforms_holder(ty, interface, args),
            TypeKind::Array(_) if self.is_iterable(interface) => {
                self.conforms_holder(ty, interface, args)
            }
            TypeKind::String if interface == self.lang.error => {
                find(&self.conformances, interface, ty, args)
                    .is_some_and(|(k, stands)| self.record_holds(interface, k, stands))
            }
            _ => match generated(self.lang, ty, interface) {
                Generated::Holds => true,
                Generated::Element(part) => {
                    !self.is_move_only(ty) && self.conforms(part, interface, args)
                }
                Generated::Fails | Generated::Payloads(..) | Generated::Fields(..) => false,
            },
        })
    }

    /// Whether `ty` conforms to `Display`, checking written conformances and bounds before
    /// falling back to the generated rule (which only copyable types receive).
    fn conforms_display(&mut self, ty: Type, args: TypeArgs) -> bool {
        let display = self.lang.display;
        if ty == Type::NEVER {
            return false;
        }
        if !self.is_move_only(ty) {
            return true;
        }
        if let TypeKind::Param(_, place) = ty.kind() {
            let place = place as usize;
            return self.param_interfaces(place).contains(&(display, args))
                || self.body.types.unknown.contains(&place);
        }
        match nominal(ty) {
            Some((Nominal::Enum(..) | Nominal::Struct(..), _)) => {
                find(&self.conformances, display, ty, args)
                    .is_some_and(|(k, stands)| self.record_holds(display, k, stands))
            }
            Some((Nominal::Any(..), _)) | None => false,
        }
    }

    /// Reports `CannotDisplay` at `at` when `ty` lacks `Display`.
    /// Defers the check when `ty` still holds an open inference variable.
    pub(super) fn check_display(&mut self, ty: Type, at: Span) -> bool {
        let resolved = self.table.resolve(ty);
        if resolved == Type::NEVER {
            return true;
        }
        if resolved.holds_infer() {
            if self.may_have_move_only() {
                self.record_display_obligation(resolved, at);
            }
            return true;
        }
        if self.conforms(resolved, self.lang.display, TypeArgs::NONE) {
            return true;
        }
        self.error(DiagnosticKind::CannotDisplay {
            ty: self.type_name(resolved),
            at,
            is_param: matches!(resolved.kind(), TypeKind::Param(..)),
            can_extend: matches!(resolved.kind(), TypeKind::Struct(..) | TypeKind::Enum(..)),
        });
        false
    }

    /// `conforms` for the class, enum or struct `ty`. It decides the key (`ty`, `interface`,
    /// `args`) as `conformance::Open` says: a key whose query is open or pending holds, and any
    /// other key is expanded once.
    fn conforms_holder(&mut self, ty: Type, interface: InterfaceId, args: TypeArgs) -> bool {
        let broken = holder_of(ty).is_some_and(|holder| {
            self.broken_extensions
                .contains_key(&self.holder_name(holder))
        });
        if broken {
            return true;
        }
        let key = (ty, interface, args);
        let kept = if ty.has_param() {
            self.body.types.conformed.get(&key)
        } else {
            self.conformed.get(&key)
        };
        if let Some(&answer) = kept {
            return answer;
        }
        match self.open.enter(key) {
            Entered::Open(number) | Entered::Pending(number) => {
                self.open.hit(number);
                return true;
            }
            Entered::New => {}
        }
        #[cfg(test)]
        {
            super::CONFORMS_STEPS.set(super::CONFORMS_STEPS.get() + 1);
            assert!(
                super::CONFORMS_STEPS.get() <= super::CONFORMS_BUDGET.get(),
                "conforms should stay within its budget of {} steps",
                super::CONFORMS_BUDGET.get()
            );
        }
        // A growing class and a marked enum have their own report, so a query that is too deep at
        // one gets no second report. It is expanded as before. For a marked enum, its written
        // conformance checks the types of its parameters, and with none it holds with no part
        // query. A class has no generated rule: only a written conformance reads its parts. A
        // marked struct is as a marked enum.
        let holder = super::extend::method_holder(ty)
            .expect("a key of this walk should be a class, enum, struct, or array");
        let own = match holder {
            Holder::Enum(id) => self.marked[id.0],
            Holder::Struct(id) => self.marked[self.enums.len() + id.0],
            Holder::Array | Holder::String => false,
            Holder::Number(_) | Holder::Interface(_) => {
                unreachable!("a conforms query keys a struct, enum, or array")
            }
        };
        let answer = if self.open.depth() > depth_limit() && !own {
            // The query holds, as it does for a marked enum: the report of `too_deep` is its only
            // diagnostic.
            self.too_deep(holder);
            true
        } else {
            self.conforms_expanded(ty, interface, args)
        };
        let mut done = self.open.leave(key, answer);
        if self.open.is_idle() {
            done.extend(self.open.settle());
        }
        for ((ty, interface, args), answer) in done {
            // A key that holds an inference variable means something in one table only.
            if ty.holds_infer() || args.holds_infer() {
                continue;
            }
            let kept = if ty.has_param() {
                &mut self.body.types.conformed
            } else {
                &mut self.conformed
            };
            kept.insert((ty, interface, args), answer);
        }
        answer
    }

    /// The answer for a key that `conforms_holder` has opened: the conformance that covers `ty`
    /// decides, with its bounds; when none does, the generated rule.
    fn conforms_expanded(&mut self, ty: Type, interface: InterfaceId, args: TypeArgs) -> bool {
        if let Some((k, stands)) = find(&self.conformances, interface, ty, args) {
            return self.record_holds(interface, k, stands);
        }
        if self.is_iterable(interface)
            && !self.is_move_only(ty)
            && self.conforms_holder(ty, self.lang.iterator, TypeArgs::NONE)
        {
            return true;
        }
        if interface == self.lang.eq && self.is_move_only(ty) {
            return false;
        }
        match generated(self.lang, ty, interface) {
            Generated::Holds => true,
            Generated::Fails | Generated::Element(_) => false,
            Generated::Payloads(id, own) => self.payloads_conform(id, own, interface),
            Generated::Fields(id, own) => self.fields_conform(id, own, interface),
        }
    }

    /// Whether each field type of the struct `id`, with `own` for its parameters, conforms to
    /// `interface`. A struct that grows, or that no value can be built of, holds with no part
    /// query, as such an enum does. A field that is an error, or whose associated type has no
    /// choice, has its report already, so it holds.
    fn fields_conform(&mut self, id: StructId, own: TypeArgs, interface: InterfaceId) -> bool {
        if self.marked[self.enums.len() + id.0] {
            return true;
        }
        (0..self.structs[id.0].fields.len()).all(|index| {
            let part = self.structs[id.0].fields[index].ty;
            (part.and_then(|part| self.subst(part, own.get())))
                .is_none_or(|part| self.conforms(part, interface, TypeArgs::NONE))
        })
    }

    /// Whether the conformance `k` of `interface` holds when its parameters stand for `stands`:
    /// each bound of each parameter holds for the type that stands for it.
    pub(super) fn record_holds(
        &mut self,
        interface: InterfaceId,
        k: usize,
        stands: TypeArgs,
    ) -> bool {
        self.record_holds_with(interface, k, stands, false)
    }

    /// `record_holds`, deferring parameters with open inference variables when `allow_open` is
    /// true. Only interface-extension discovery passes `allow_open = true`.
    pub(super) fn record_holds_with(
        &mut self,
        interface: InterfaceId,
        k: usize,
        stands: TypeArgs,
        allow_open: bool,
    ) -> bool {
        let Some((_, bounds)) = self.conformance_bounds.get(&(interface, k)) else {
            return true;
        };
        let bounds = bounds.clone();
        for (i, bounds) in bounds.iter().enumerate() {
            let on = if allow_open {
                self.table.resolve(stands.get()[i])
            } else {
                stands.get()[i]
            };
            if allow_open && on.holds_infer() {
                continue;
            }
            if !bounds.no_copy && !bounds.poisoned_no_copy && self.is_move_only(on) {
                return false;
            }
            for b in &bounds.list {
                let applied = self.apply_bound(b, stands.get());
                if !self.conforms_applied(on, &applied) {
                    return false;
                }
            }
        }
        true
    }

    /// Whether each payload type of each variant of the enum `id`, with `own` for its
    /// parameters, conforms to `interface`. An enum that grows, or that no value can be built of,
    /// holds with no part query: its own error is its only diagnostic. A payload that is an
    /// error, or whose associated type has no choice, has its report already, so it holds.
    fn payloads_conform(&mut self, id: EnumId, own: TypeArgs, interface: InterfaceId) -> bool {
        if self.marked[id.0] {
            return true;
        }
        for slot in self.payload_slots(id) {
            let Some(payload) = self.payload_type(id, slot) else {
                continue;
            };
            let Some(part) = self.subst(payload, own.get()) else {
                continue;
            };
            if !self.conforms(part, interface, TypeArgs::NONE) {
                return false;
            }
        }
        true
    }

    /// How the language interface `interface` holds for `ty`: through a written conformance, which
    /// is a call of its method; through the generated rule; through the poison of a broken block
    /// or a record that lacks methods, which has its own error; or not at all. A written `Eq` or
    /// `Ord` that covers `ty` decides, and when its bounds fail the type has none. `Display` is
    /// different: every type but `unit` and `never` has it, so when each written record fails its
    /// bounds, the path is the generated `Display`. Each record's bounds are asked as a root
    /// query of their own, so `conforms` reads none for `Display`.
    pub(super) fn lang_path(&mut self, ty: Type, interface: InterfaceId) -> LangPath {
        let args = TypeArgs::NONE;
        if let Some(holder) = holder_of(ty) {
            if self
                .broken_extensions
                .contains_key(&self.holder_name(holder))
            {
                return LangPath::PoisonOnly;
            }
            if let Some((k, stands)) = find(&self.conformances, interface, ty, args) {
                if self.record_holds(interface, k, stands) {
                    let met = self.conformances.get(interface, k).methods.len();
                    return if met == self.interfaces[interface.0].requirements.len() {
                        LangPath::Written(k)
                    } else {
                        LangPath::PoisonOnly
                    };
                }
                if interface != self.lang.display {
                    return LangPath::None;
                }
            }
        }
        if self.conforms(ty, interface, args) {
            LangPath::Generated
        } else {
            LangPath::None
        }
    }

    /// How an operator of the language interface `interface` (`Eq` or `Ord`) runs for the operand
    /// type `ty`: a type parameter that has the interface runs the generated node, which `mono`
    /// lowers again for its type argument; a class or an enum runs the method of its written
    /// conformance, or the generated node when it has none.
    pub(super) fn operation(&mut self, ty: Type, interface: InterfaceId) -> Operation {
        if matches!(ty.kind(), TypeKind::Param(..) | TypeKind::Assoc(..)) {
            let holds = self.conforms(ty, interface, TypeArgs::NONE);
            return if holds {
                Operation::Run(Dispatch::Generated)
            } else {
                Operation::Missing
            };
        }
        match self.lang_path(ty, interface) {
            LangPath::Written(k) => {
                let (_, stands) = find(&self.conformances, interface, ty, TypeArgs::NONE)
                    .expect("a written path should have a conformance that covers the type");
                let func = self.conformances.get(interface, k).methods[0].func();
                Operation::Run(Dispatch::Method {
                    func,
                    types: stands,
                })
            }
            LangPath::Generated => Operation::Run(Dispatch::Generated),
            LangPath::PoisonOnly => Operation::Poison,
            LangPath::None => Operation::Missing,
        }
    }

    /// Caches `answer` for `key` when neither the type nor its interface arguments hold an open
    /// inference variable.
    fn cache_leaf_answer(&mut self, key: (Type, InterfaceId, TypeArgs), answer: Option<Type>) {
        if !key.0.holds_infer() && !key.2.holds_infer() {
            self.leaves_of(key.0).entry(key).or_insert(answer);
        }
    }

    /// A part of `ty` that makes `ty` fail `interface` with `args` on its own, not always the
    /// first in the order of the generated rule: a class with no matching record, a type whose
    /// matching written record fails its bounds, or a type parameter whose bounds lack the
    /// interface. It is only for a type that `conforms` has found to fail; `ty` itself if the
    /// walk finds no part.
    ///
    /// The walk reads each type once. It finds the strongly connected components of the types it
    /// meets, as Tarjan's algorithm does (`LeafWalk`). The types of one component reach each
    /// other, so they share one answer, which the walk keeps when it closes the component. The
    /// root closes last, so each answer is final. The parameter that an answer names can depend on
    /// the order of the queries. Each such parameter is a true answer, and the help for E0139
    /// names one.
    pub(super) fn failing_leaf(
        &mut self,
        ty: Type,
        interface: InterfaceId,
        args: TypeArgs,
    ) -> Type {
        let key = (ty, interface, args);
        if let Some(&kept) = self.leaves_of(ty).get(&key) {
            return kept.unwrap_or(ty);
        }
        let found = self.leaf(ty, interface, args, &mut LeafWalk::new());
        self.cache_leaf_answer(key, found);
        found.unwrap_or(ty)
    }

    /// The part to change so that `leaf`, the part that `failing_leaf` gives, meets `interface`
    /// with `args`, and the interface it must meet. A class or an enum that writes a conformance
    /// whose bound fails is not the part to change: the part is inside it, behind that bound.
    /// The walk goes into a conformance only when each bound that fails leads to the same part,
    /// because one change to that part is then the whole fix. It goes on into that part while the
    /// part has a written conformance whose bound fails. `None` when `leaf` has no such
    /// conformance, when the bounds that fail of a conformance on the walk lead to different
    /// parts, or when the walk comes back to a part it has seen: `failing_leaf` goes into the
    /// payloads of an enum, which are not arguments of its type, so a part can reach itself.
    ///
    /// The walk takes one step for each written conformance it goes into, each with the cached
    /// answers of `conforms` and `failing_leaf` for each bound of that conformance. It runs on the
    /// path of an error only.
    pub(super) fn blocked_part(
        &mut self,
        leaf: Type,
        interface: InterfaceId,
        args: TypeArgs,
    ) -> Option<(Type, InterfaceId, TypeArgs, BindingList)> {
        let mut seen = FxHashSet::default();
        let mut part = (leaf, interface, args);
        let mut bindings = None;
        let mut blocked = false;
        while let Some((k, stands)) = find(&self.conformances, part.1, part.0, part.2)
            .filter(|&(k, stands)| !self.record_holds(part.1, k, stands))
        {
            if !seen.insert(part) {
                return None;
            }
            #[cfg(test)]
            super::BLOCKED_STEPS.set(super::BLOCKED_STEPS.get() + 1);
            let (_, bounds) = (self.conformance_bounds.get(&(part.1, k)))
                .expect("a conformance that a type does not meet should have bounds")
                .clone();
            let mut next: Option<((Type, InterfaceId, TypeArgs), BindingList)> = None;
            for (i, bound) in
                (bounds.iter().enumerate()).flat_map(|(i, b)| b.list.iter().map(move |b| (i, b)))
            {
                let applied = self.apply_bound(bound, stands.get());
                if self.conforms_applied(stands.get()[i], &applied) {
                    continue;
                }
                let args = self.resolve_applied_args(&applied);
                let step = (
                    self.failing_leaf(stands.get()[i], bound.interface, args),
                    bound.interface,
                    args,
                );
                let step_bindings = applied.bindings.clone();
                if next.as_ref().is_some_and(|(prev, prev_b)| {
                    *prev != step || !same_bindings(prev_b.as_deref(), step_bindings.as_deref())
                }) {
                    return None;
                }
                next = Some((step, step_bindings));
            }
            // A plain generic conformance that fails because a parameter lacks `NoCopy` has no
            // failing interface bound to walk.
            let (step, step_bindings) = next?;
            part = step;
            bindings = step_bindings;
            blocked = true;
        }
        blocked.then_some((part.0, part.1, part.2, bindings))
    }

    /// Closes the strongly connected component that is on `walk.stack` from `from`: each of its
    /// types takes `answer` as its final answer. Each of them reaches the type that closes the
    /// component, and so reaches all that the walk of that type reached. A type that already has
    /// a final answer of its own, a part that fails, keeps it.
    fn close_part(&mut self, walk: &mut LeafWalk, from: usize, answer: Option<Type>) {
        for key in walk.stack.drain(from..) {
            walk.index.remove(&key);
            self.cache_leaf_answer(key, answer);
        }
    }

    /// The report that `ty`, the type of the operand at `at`, has no `op`, which `interface` (`Eq`
    /// or `Ord`) gives. It is E0139, with the help to bound it, when the part to change is a type
    /// parameter: either the part that fails (`failing_leaf`), or the part behind a written
    /// conformance whose bound `add_bound` can write. Else it is `NoOperator`, which names the
    /// part, and helps only when the part has no conformance at all, a class or an enum that does
    /// not write one. A part with a conformance whose bound fails says which bound.
    pub(super) fn missing_operator(
        &mut self,
        at: Span,
        ty: Type,
        op: &str,
        interface: InterfaceId,
    ) -> DiagnosticKind {
        let leaf = self.failing_leaf(ty, interface, TypeArgs::NONE);
        // A part behind the bound of a written conformance is the part to change.
        let blocked = self.blocked_part(leaf, interface, TypeArgs::NONE);
        let (fix, wants, wants_args, wants_bindings) =
            blocked
                .clone()
                .unwrap_or((leaf, interface, TypeArgs::NONE, None));
        let add = self.add_bound_with(fix, wants, wants_bindings.as_deref());
        // A blocked parameter with no help to write keeps the `needs` label of E0159, which is
        // the only text that names the bound.
        if is_parameter(fix) && (blocked.is_none() || add.is_some()) {
            return DiagnosticKind::ParamLacks {
                ty: self.type_name(ty),
                op: op.to_string(),
                at,
                add,
            };
        }
        let record = find(&self.conformances, interface, leaf, TypeArgs::NONE);
        let needs = record
            .filter(|&(k, stands)| !self.record_holds(interface, k, stands))
            .and_then(|(k, stands)| self.failed_bound(interface, k, stands));
        // A class or an enum with no conformance can get one.
        let make = self.make_for(fix, wants, wants_args);
        let form = match make {
            _ if interface == self.lang.eq && matches!(ty.kind(), TypeKind::Any(..)) => {
                NoOperatorForm::Any
            }
            make => NoOperatorForm::Operator { make },
        };
        DiagnosticKind::NoOperator {
            ty: self.type_name(ty),
            op: op.to_string(),
            at,
            leaf: (leaf != ty).then(|| self.type_name(leaf)),
            form,
            needs,
        }
    }

    /// The part that makes the generated rule of `interface` fail for the enum or struct type
    /// `ty`, whatever record `ty` has itself: as `failing_leaf` finds it, `ty` if the walk finds
    /// none. `None` when the rule holds. It is for a conformance that the compiler would write, to
    /// say why it does not.
    pub(super) fn rule_failure(&mut self, ty: Type, interface: InterfaceId) -> Option<Type> {
        let key = (ty, interface, TypeArgs::NONE);
        let mut walk = LeafWalk::new();
        let leaf = match generated(self.lang, ty, interface) {
            Generated::Payloads(id, own) if !self.payloads_conform(id, own, interface) => {
                walk.enter(key);
                self.payloads_leaf(id, own, interface, &mut walk)
            }
            Generated::Fields(id, own) if !self.fields_conform(id, own, interface) => {
                walk.enter(key);
                self.fields_leaf(id, own, interface, &mut walk)
            }
            _ => return None,
        };
        // This walk reads the parts of `ty` and ignores its record, but another walk reads the
        // record of `ty` and stops there. A type that reaches `ty` is still on the stack, and its
        // answer is not the answer of another walk, so it is dropped. A part that closed before
        // `ty` does not reach `ty`, so its answers stay.
        Some(leaf.unwrap_or(ty))
    }

    /// The payload part of the enum `id`, with `own` for its parameters, that fails `interface` on
    /// its own, the first that is not a type parameter, else the first parameter; `None` when each
    /// holds. It ends where `payloads_conform` did: at a marked enum, and at an enum whose query
    /// was too deep, whose payloads no query read.
    fn payloads_leaf(
        &mut self,
        id: EnumId,
        own: TypeArgs,
        interface: InterfaceId,
        walk: &mut LeafWalk,
    ) -> Option<Type> {
        if self.marked[id.0] || self.too_deep.contains(&Holder::Enum(id)) {
            return None;
        }
        // A type parameter fails only for want of a bound, which the program can add. A part that
        // fails whatever the bounds is the better answer, so the first of those wins, in any order
        // of the slots; the first parameter is the answer only when no other part fails.
        let mut param = None;
        for slot in self.payload_slots(id) {
            let Some(payload) = self.payload_type(id, slot) else {
                continue;
            };
            let Some(part) = self.subst(payload, own.get()) else {
                continue;
            };
            let Some(found) = self.leaf(part, interface, TypeArgs::NONE, walk) else {
                continue;
            };
            if !is_parameter(found) {
                return Some(found);
            }
            param = param.or(Some(found));
        }
        param
    }

    /// The field part of the struct `id`, with `own` for its parameters, that fails `interface`
    /// on its own, as `payloads_leaf` finds a payload part; `None` when each holds.
    fn fields_leaf(
        &mut self,
        id: StructId,
        own: TypeArgs,
        interface: InterfaceId,
        walk: &mut LeafWalk,
    ) -> Option<Type> {
        if self.marked[self.enums.len() + id.0] || self.too_deep.contains(&Holder::Struct(id)) {
            return None;
        }
        let mut param = None;
        for index in 0..self.structs[id.0].fields.len() {
            let Some(field) = self.structs[id.0].fields[index].ty else {
                continue;
            };
            let Some(part) = self.subst(field, own.get()) else {
                continue;
            };
            let Some(found) = self.leaf(part, interface, TypeArgs::NONE, walk) else {
                continue;
            };
            if !is_parameter(found) {
                return Some(found);
            }
            param = param.or(Some(found));
        }
        param
    }

    /// The answers of `leaf` that `ty` uses: the body's for a type that names a type parameter,
    /// the checker's for any other.
    fn leaves_of(&mut self, ty: Type) -> &mut LeafAnswers {
        if ty.has_param() {
            &mut self.body.types.leaves
        } else {
            &mut self.leaves
        }
    }

    /// `failing_leaf` for one type; `None` when it holds, or when the walk is reading it already.
    fn leaf(
        &mut self,
        ty: Type,
        interface: InterfaceId,
        args: TypeArgs,
        walk: &mut LeafWalk,
    ) -> Option<Type> {
        ensure_stack(|| {
            match ty.kind() {
                TypeKind::Param(..) | TypeKind::Assoc(..) => {
                    (!self.conforms(ty, interface, args)).then_some(ty)
                }
                TypeKind::Enum(..) | TypeKind::Struct(..) => {
                    let broken = holder_of(ty).is_some_and(|holder| {
                        self.broken_extensions
                            .contains_key(&self.holder_name(holder))
                    });
                    if broken {
                        return None;
                    }
                    // A final answer is final in any walk, so it is read first: a type that this
                    // walk finished with a final answer is not a cut.
                    let key = (ty, interface, args);
                    if let Some(&kept) = self.leaves_of(ty).get(&key) {
                        return kept;
                    }
                    // A type on the stack is a cut: the walk is reading it, or has read it and not
                    // closed its component. It gives `None` and lowers `walk.low` to its place.
                    if let Some(&at) = walk.index.get(&key) {
                        walk.low = walk.low.min(at);
                        return None;
                    }
                    // The answer for a type with no type parameter changes with no body; one for
                    // a type that names a parameter changes with the bounds, so it is kept with
                    // the body (`TypeScope.leaves`), as `TypeScope.conformed` keeps the queries.
                    #[cfg(test)]
                    super::LEAF_STEPS.set(super::LEAF_STEPS.get() + 1);
                    let place = walk.enter(key);
                    let outer = std::mem::replace(&mut walk.low, place);
                    let found =
                        if let Some((k, stands)) = find(&self.conformances, interface, ty, args) {
                            (!self.record_holds(interface, k, stands)).then_some(ty)
                        } else {
                            match generated(self.lang, ty, interface) {
                                Generated::Holds => None,
                                Generated::Fails | Generated::Element(_) => Some(ty),
                                Generated::Payloads(id, own) => {
                                    self.payloads_leaf(id, own, interface, walk)
                                }
                                Generated::Fields(id, own) => {
                                    self.fields_leaf(id, own, interface, walk)
                                }
                            }
                        };
                    // A part that fails on its own is true for this type at once, whatever the
                    // walk cut. `None` and a parameter wait for the component: a cut hides what
                    // the type in progress reaches. The first type of the component closes it,
                    // when it ends with no cut against a type lower on the stack.
                    let low = walk.low;
                    walk.low = outer.min(low);
                    if found.is_some_and(|part| !is_parameter(part)) {
                        self.cache_leaf_answer(key, found);
                    }
                    if low == place {
                        self.close_part(walk, place, found);
                    }
                    found
                }
                _ => match generated(self.lang, ty, interface) {
                    Generated::Holds => None,
                    Generated::Fails | Generated::Payloads(..) | Generated::Fields(..) => Some(ty),
                    Generated::Element(part) => self.leaf(part, interface, args, walk),
                },
            }
        })
    }

    /// `interface` with `args`, as a program writes a bound.
    pub(super) fn bound_text(&self, interface: InterfaceId, args: TypeArgs) -> String {
        self.bound_with_bindings_text(interface, args, None)
    }

    /// `interface` with `args` and associated type `bindings`, as a program writes a bound.
    pub(super) fn bound_with_bindings_text(
        &self,
        interface: InterfaceId,
        args: TypeArgs,
        bindings: Option<&[BoundBinding]>,
    ) -> String {
        let name = self.interfaces[interface.0].name.name.as_str();
        let mut parts: Vec<String> = args.get().iter().map(|&ty| self.type_name(ty)).collect();
        for eq in bindings.into_iter().flatten() {
            let assoc = self.interfaces[eq.declarer.0].assoc[eq.k].name.name;
            parts.push(format!("{assoc} = {}", self.type_name(eq.ty)));
        }
        if parts.is_empty() {
            name.to_string()
        } else {
            format!("{name}<{}>", parts.join(", "))
        }
    }

    fn resolve_applied_arg(&self, arg: Type) -> Type {
        let arg = self.table.resolve(arg);
        self.normalize_resolved_for_deferred(arg).unwrap_or(arg)
    }

    fn resolve_applied_type_args(&self, args: TypeArgs) -> TypeArgs {
        let slice = args.get();
        #[cfg(test)]
        BOUND_OBLIGATION_STEPS.set(BOUND_OBLIGATION_STEPS.get() + slice.len());
        let mut resolved: Option<Vec<Type>> = None;
        for (idx, &arg) in slice.iter().enumerate() {
            let next = self.resolve_applied_arg(arg);
            if let Some(out) = &mut resolved {
                out.push(next);
            } else if next != arg {
                let mut out = Vec::with_capacity(slice.len());
                out.extend_from_slice(&slice[..idx]);
                out.push(next);
                resolved = Some(out);
            }
        }
        resolved.map_or(args, |out| TypeArgs::intern(&out))
    }

    /// Substitutes `bound.args` and `bound.bindings` once with `with` and resolves or normalizes
    /// each type.
    pub(super) fn apply_bound(&self, bound: &Bound, with: &[Type]) -> AppliedBound {
        #[cfg(test)]
        BOUND_OBLIGATION_STEPS.set(BOUND_OBLIGATION_STEPS.get() + 1);
        let substituted = bound.args.subst(with);
        let args = if substituted.holds_infer() || substituted.has_assoc() {
            self.resolve_applied_type_args(substituted)
        } else {
            substituted
        };
        let bindings = bound.bindings.as_ref().map(|list| {
            list.iter()
                .map(|eq| {
                    let iargs = eq.iargs.subst(with);
                    let iargs = if iargs.holds_infer() || iargs.has_assoc() {
                        self.resolve_applied_type_args(iargs)
                    } else {
                        iargs
                    };
                    let ty = eq.ty.subst(with);
                    let ty = if ty.holds_infer() || ty.has_assoc() {
                        self.resolve_applied_arg(ty)
                    } else {
                        ty
                    };
                    BoundBinding {
                        declarer: eq.declarer,
                        iargs,
                        k: eq.k,
                        ty,
                        at: eq.at,
                    }
                })
                .collect()
        });
        AppliedBound {
            interface: bound.interface,
            args,
            bindings,
            at: bound.at,
        }
    }

    /// Resolves and normalizes open arguments on `bound`, reusing closed arguments directly.
    pub(super) fn resolve_applied_args(&self, bound: &AppliedBound) -> TypeArgs {
        #[cfg(test)]
        BOUND_OBLIGATION_STEPS.set(BOUND_OBLIGATION_STEPS.get() + 1);
        if !bound.args.holds_infer() {
            return bound.args;
        }
        self.resolve_applied_type_args(bound.args)
    }

    /// Defaults and normalizes each type argument in `args`, returning `None` if any stays open.
    fn default_type_args(&self, args: TypeArgs) -> Option<TypeArgs> {
        if !args.holds_infer() {
            return Some(args);
        }
        let slice = args.get();
        #[cfg(test)]
        BOUND_OBLIGATION_STEPS.set(BOUND_OBLIGATION_STEPS.get() + slice.len());
        let mut out = Vec::with_capacity(slice.len());
        for &arg in slice {
            let arg = self.normalize_concrete(self.table.default_open(arg));
            if arg.holds_infer() {
                return None;
            }
            out.push(arg);
        }
        Some(TypeArgs::intern(&out))
    }

    /// Defaults open `Int` arguments and bindings on `bound` at the end of a body.
    /// Returns `None` if an open argument or binding remains.
    pub(super) fn default_applied_bound(&self, bound: &AppliedBound) -> Option<AppliedBound> {
        #[cfg(test)]
        BOUND_OBLIGATION_STEPS.set(BOUND_OBLIGATION_STEPS.get() + 1);
        let args = self.default_type_args(bound.args)?;
        let bindings = match &bound.bindings {
            None => None,
            Some(list) => {
                let mut out = Vec::with_capacity(list.len());
                for eq in list.iter() {
                    let ty = self.normalize_concrete(self.table.default_open(eq.ty));
                    if ty.holds_infer() {
                        return None;
                    }
                    let iargs = self.default_type_args(eq.iargs)?;
                    out.push(BoundBinding {
                        declarer: eq.declarer,
                        iargs,
                        k: eq.k,
                        ty,
                        at: eq.at,
                    });
                }
                Some(out.into())
            }
        };
        Some(AppliedBound {
            interface: bound.interface,
            args,
            bindings,
            at: bound.at,
        })
    }

    /// Finds the first type in `bound.all_types()` at or after `from` that still holds an open
    /// variable.
    pub(super) fn first_open_applied_arg(
        &self,
        bound: &AppliedBound,
        from: usize,
    ) -> Option<(usize, Type)> {
        if !bound.holds_infer() {
            return None;
        }
        for (offset, ty) in bound.all_types().skip(from).enumerate() {
            #[cfg(test)]
            BOUND_OBLIGATION_STEPS.set(BOUND_OBLIGATION_STEPS.get() + 1);
            let resolved = self.resolve_applied_arg(ty);
            if resolved.holds_infer() {
                return Some((from + offset, resolved));
            }
        }
        None
    }

    /// Returns whether any argument or binding type of `bound` holds a local inference variable.
    pub(super) fn applied_bound_has_local_arg(&self, bound: &AppliedBound) -> bool {
        if !bound.holds_infer() {
            return false;
        }
        for ty in bound.all_types() {
            #[cfg(test)]
            BOUND_OBLIGATION_STEPS.set(BOUND_OBLIGATION_STEPS.get() + 1);
            if self.table.holds_local(ty) {
                return true;
            }
        }
        false
    }

    /// Returns the first open subject, argument, or binding type to watch and its cursor.
    pub(super) fn open_bound_watch(&self, on: Type, bound: &AppliedBound) -> Option<(Type, usize)> {
        if on.holds_infer() {
            return Some((on, 0));
        }
        self.first_open_applied_arg(bound, 0)
            .map(|(idx, arg)| (arg, idx))
    }

    /// Returns the open watch target, or `(on, bound.watch_len())` when `on` and `bound` are
    /// closed.
    pub(super) fn bound_watch_or_closed(&self, on: Type, bound: &AppliedBound) -> (Type, usize) {
        self.open_bound_watch(on, bound)
            .unwrap_or_else(|| (on, bound.watch_len()))
    }

    /// Registers `obligation` on `wait_on` inside a kept snapshot.
    pub(super) fn record_bound_obligation(
        &mut self,
        obligation: super::generic::BoundObligation,
        wait_on: Type,
    ) {
        self.queue_obligation(wait_on, super::generic::DeferredCheck::Bound(obligation));
    }

    pub(super) fn record_copy_obligation(
        &mut self,
        obligation: super::generic::CopyObligation,
        wait_on: Type,
    ) {
        self.queue_obligation(wait_on, super::generic::DeferredCheck::Copy(obligation));
    }

    pub(super) fn record_display_obligation(&mut self, on: Type, at: Span) {
        self.queue_obligation(
            on,
            super::generic::DeferredCheck::Display(super::generic::DisplayObligation { at, on }),
        );
    }

    /// Rejects a move-only type passed to a plain (non-`NoCopy`) type parameter.
    pub(super) fn check_copy_param(
        &mut self,
        at: Span,
        on: Type,
        _bounds: &Bounds,
        param: Symbol,
        owner: &str,
        help: crate::diagnostic::PlainParamHelp,
    ) -> Result<(), Reported> {
        let on = self.table.resolve(on);
        if !self.is_move_only(on) {
            return Ok(());
        }
        Err(self.error(DiagnosticKind::MoveOnlyNeedsCopy {
            ty: self.type_name(on),
            at,
            reason: crate::diagnostic::MoveOnlyReason::PlainParam {
                param: param.to_string(),
                owner: owner.to_string(),
                help,
            },
        }))
    }

    /// Builds the `PlainParamHelp` for a plain type parameter of an item with `bounds` and `span`.
    pub(super) fn plain_param_help(
        &self,
        bounds: &Bounds,
        param: Symbol,
        owner: &str,
        allow_add: bool,
    ) -> crate::diagnostic::PlainParamHelp {
        if !allow_add {
            return crate::diagnostic::PlainParamHelp::None;
        }
        let existing: Vec<String> = bounds
            .list
            .iter()
            .map(|b| self.bound_text(b.interface, b.args))
            .collect();
        crate::diagnostic::PlainParamHelp::AddNoCopy {
            param: param.to_string(),
            owner: owner.to_string(),
            bounds: existing,
        }
    }

    /// Checks a plain type parameter immediately when closed, or queues a deferred copy check.
    #[expect(
        clippy::too_many_arguments,
        reason = "forwards the site facts for E0187"
    )]
    pub(super) fn check_or_defer_copy(
        &mut self,
        at: Span,
        on: Type,
        bounds: &Bounds,
        param: Symbol,
        owner: String,
        help: crate::diagnostic::PlainParamHelp,
        call: Option<Span>,
    ) -> Result<(), Reported> {
        if !self.may_have_move_only() || bounds.no_copy || bounds.poisoned_no_copy {
            return Ok(());
        }
        let on = self.table.resolve(on);
        if on.holds_infer() {
            self.record_copy_obligation(
                super::generic::CopyObligation {
                    at,
                    on,
                    kind: super::generic::CopyObligationKind::PlainParam { param, owner, help },
                    call,
                },
                on,
            );
            return Ok(());
        }
        self.check_copy_param(at, on, bounds, param, &owner, help)
    }

    fn first_binding_mismatch(
        &mut self,
        ty: Type,
        bound: &AppliedBound,
    ) -> Option<(BoundBinding, Type, Type)> {
        let bindings = bound.bindings.as_ref()?;
        if self.is_unknown(ty) {
            return None;
        }
        for &eq in bindings.iter() {
            let expected = self.resolve_applied_arg(eq.ty);
            let iargs = self.resolve_applied_type_args(eq.iargs);
            let k = u32::try_from(eq.k).expect("an interface should have fewer than 2^32 types");
            let actual_assoc = Type::intern(TypeKind::Assoc(ty, eq.declarer, iargs, k));
            let Some(actual) = self.normalize(actual_assoc) else {
                continue;
            };
            if !actual.holds_infer() && !expected.holds_infer() && actual != expected {
                return Some((eq, actual, expected));
            }
        }
        None
    }

    /// Returns whether `ty` conforms to the pre-substituted `bound`, including any associated type
    /// bindings on `bound`.
    pub(super) fn conforms_applied(&mut self, ty: Type, bound: &AppliedBound) -> bool {
        let args = self.resolve_applied_args(bound);
        self.conforms(ty, bound.interface, args) && self.first_binding_mismatch(ty, bound).is_none()
    }

    /// Returns whether `bound` on `on` is closed and fails conformance without reporting.
    pub(super) fn bound_breaks_applied(
        &mut self,
        on: Type,
        bound: &AppliedBound,
        arg_cursor: usize,
    ) -> bool {
        #[cfg(test)]
        BOUND_OBLIGATION_STEPS.set(BOUND_OBLIGATION_STEPS.get() + 1);
        let on = self.resolved(on);
        if on.holds_infer() || self.first_open_applied_arg(bound, arg_cursor).is_some() {
            return false;
        }
        !self.conforms_applied(on, bound)
    }

    /// Resolves associated type bindings on `interface`'s type parameters and associated types
    /// after Pass 1b Loop 1 has filled every interface's `assoc` and `inherits`. Returns whether
    /// any parameter bound changed.
    fn resolve_interface_bound_bindings(
        &mut self,
        interface: &ast::Interface,
        id: InterfaceId,
    ) -> bool {
        let mut param_changed = false;
        for (i, param) in interface.type_params.iter().enumerate() {
            let place = 1 + i;
            let place32 =
                u32::try_from(place).expect("an interface should have fewer than 2^32 parameters");
            let this = Type::intern(TypeKind::Param(param.name.name, place32));
            let mut target = self.interfaces[id.0].bounds[place].clone();
            if self.resolve_bindings_on_bounds(
                this,
                &param.bounds,
                &mut target,
                AssocBindingSite::TypeParam,
            ) {
                self.interfaces[id.0].bounds[place] = target;
                param_changed = true;
            }
        }
        let own_assoc = self.body.types.assoc.clone();
        let mut assoc_changed = false;
        for assoc in &interface.assoc {
            let Some(k) = self.interfaces[id.0]
                .assoc
                .iter()
                .position(|a| a.name.span == assoc.name.span)
            else {
                continue;
            };
            let Some(this) = own_assoc.at(k).ty else {
                continue;
            };
            let mut target = self.interfaces[id.0].assoc[k].bounds.clone();
            if self.resolve_bindings_on_bounds(
                this,
                &assoc.bounds,
                &mut target,
                AssocBindingSite::AssocType(id),
            ) {
                self.interfaces[id.0].assoc[k].bounds = target;
                assoc_changed = true;
            }
        }
        if param_changed || assoc_changed {
            let assoc_len = self.interfaces[id.0].assoc.len();
            for _ in 0..super::assoc::REDUCE_CHAIN_LIMIT {
                let scope_bounds = self.interfaces[id.0].bounds.clone();
                let mut bounds = scope_bounds.clone();
                let mut assoc_lists: Vec<Vec<Bound>> = (0..assoc_len)
                    .map(|k| self.interfaces[id.0].assoc[k].bounds.list.clone())
                    .collect();
                let mut head_changed = false;
                let mut changed_assoc = Vec::new();
                {
                    let mut reducer =
                        super::assoc::AssocReducer::new(&self.interfaces, &scope_bounds);
                    for param_bounds in &mut bounds[1..] {
                        head_changed |= reduce_bound_list(&mut reducer, &mut param_bounds.list);
                    }
                    for (k, list) in assoc_lists.iter_mut().enumerate() {
                        if reduce_bound_list(&mut reducer, list) {
                            changed_assoc.push(k);
                        }
                    }
                }
                if !head_changed && changed_assoc.is_empty() {
                    break;
                }
                if head_changed {
                    self.interfaces[id.0].bounds = bounds;
                    param_changed = true;
                }
                for k in changed_assoc {
                    self.interfaces[id.0].assoc[k].bounds.list =
                        std::mem::take(&mut assoc_lists[k]);
                }
            }
        }
        param_changed
    }

    /// Resolves `written` bindings on `bound` for `this` at `site`, rejecting disallowed
    /// projections (`E0197`) before and after resolving their types.
    #[expect(
        clippy::too_many_lines,
        reason = "keeps lookup, duplicate check, projection validation, and resolution in one loop"
    )]
    pub(super) fn resolve_bound_bindings(
        &mut self,
        bound: &Bound,
        this: Type,
        written: &[ast::AssocBinding],
        site: AssocBindingSite,
    ) -> (Vec<BoundBinding>, bool) {
        let names = self.names_of(bound.interface);
        let mut with = Vec::with_capacity(1 + bound.args.get().len());
        with.push(this);
        with.extend_from_slice(bound.args.get());
        let mut out = Vec::with_capacity(written.len());
        let mut seen: FxHashMap<(InterfaceId, TypeArgs, usize), Span> = FxHashMap::default();
        let mut failed = false;
        for binding in written {
            let found = names
                .by_name
                .get(&binding.name.name)
                .map_or(&[][..], Vec::as_slice);
            let declaration = match found {
                &[at] => names.list[at],
                [] => {
                    self.error(DiagnosticKind::UnknownType {
                        name: binding.name.name.to_string(),
                        at: binding.name.span,
                        form: UnknownForm::NoAssociated {
                            base: self.interfaces[bound.interface.0].name.name.to_string(),
                            add: None,
                        },
                    });
                    failed = true;
                    continue;
                }
                _ => {
                    self.error(DiagnosticKind::Ambiguous {
                        method: binding.name.name.to_string(),
                        receiver: self.interfaces[bound.interface.0].name.name.to_string(),
                        interfaces: found
                            .iter()
                            .map(|&at| {
                                let d = names.list[at];
                                self.bound_text(d.declarer, d.args.subst(&with))
                            })
                            .collect(),
                        at: binding.name.span,
                        help: None,
                    });
                    failed = true;
                    continue;
                }
            };
            let declarer = declaration.declarer;
            let iargs = declaration.args.subst(&with);
            let k = declaration.k as usize;
            if let Some(&first) = seen.get(&(declarer, iargs, k)) {
                let owner = Some(self.interfaces[declarer.0].name.name.to_string());
                self.error(super::defined_twice(
                    Definition::Type,
                    &binding.name,
                    crate::diagnostic::Earlier::At {
                        span: first,
                        kind: Definition::Type,
                        owner,
                    },
                ));
                failed = true;
                continue;
            }
            seen.insert((declarer, iargs, k), binding.name.span);
            if let Some(proj) = self.first_disallowed_projection(&binding.ty, site) {
                let form = match site {
                    AssocBindingSite::TypeParam => ProjectionInBindingForm::TypeParam,
                    AssocBindingSite::AssocType(_) => ProjectionInBindingForm::AssocType,
                };
                self.error(DiagnosticKind::ProjectionInBinding {
                    written: self.source.type_text(proj).into_owned(),
                    at: proj,
                    form,
                });
                failed = true;
                continue;
            }
            let Ok(ty) = self.resolve(&binding.ty) else {
                failed = true;
                continue;
            };
            if has_disallowed_resolved_assoc(ty, site) {
                let form = match site {
                    AssocBindingSite::TypeParam => ProjectionInBindingForm::TypeParam,
                    AssocBindingSite::AssocType(_) => ProjectionInBindingForm::AssocType,
                };
                self.error(DiagnosticKind::ProjectionInBinding {
                    written: self.source.type_text(binding.ty.span).into_owned(),
                    at: binding.ty.span,
                    form,
                });
                failed = true;
                continue;
            }
            out.push(BoundBinding {
                declarer,
                iargs,
                k,
                ty,
                at: binding.span,
            });
        }
        (out, failed)
    }

    fn first_disallowed_projection(
        &self,
        ty: &ast::TypeExpr,
        site: AssocBindingSite,
    ) -> Option<Span> {
        match &ty.kind {
            ast::TypeKind::Member { base, name } => {
                if let AssocBindingSite::AssocType(iface) = site
                    && matches!(base.kind, ast::TypeKind::SelfType)
                    && self.interfaces[iface.0]
                        .assoc
                        .iter()
                        .any(|a| a.name.name == name.name)
                {
                    return None;
                }
                Some(ty.bare)
            }
            ast::TypeKind::Array(element) | ast::TypeKind::Any(element) => {
                self.first_disallowed_projection(element, site)
            }
            ast::TypeKind::Applied(applied) => applied
                .args
                .iter()
                .find_map(|arg| self.first_disallowed_projection(arg, site)),
            ast::TypeKind::Result { ok, errs } => {
                self.first_disallowed_projection(ok, site).or_else(|| {
                    errs.iter()
                        .find_map(|(err, _)| self.first_disallowed_projection(err, site))
                })
            }
            ast::TypeKind::Function { params, ret } => params
                .iter()
                .find_map(|p| self.first_disallowed_projection(&p.ty, site))
                .or_else(|| self.first_disallowed_projection(ret, site)),
            ast::TypeKind::Name(_) | ast::TypeKind::SelfType => None,
        }
    }

    /// Checks that `ty` meets `bound`, whose arguments and bindings are already substituted.
    /// Reports it at `at` when not, and gives the token of the report.
    pub(super) fn check_applied_bound(
        &mut self,
        at: Span,
        ty: Type,
        bound: &AppliedBound,
        need: Option<BlockNeed>,
        implied: Option<Span>,
    ) -> Result<(), Reported> {
        self.check_applied_bound_with_ok(at, ty, bound, need, implied, None, false)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "keeps optional result ok type and written-site flag together for bound checking"
    )]
    pub(super) fn check_applied_bound_with_ok(
        &mut self,
        at: Span,
        ty: Type,
        bound: &AppliedBound,
        need: Option<BlockNeed>,
        implied: Option<Span>,
        result_ok: Option<Type>,
        written: bool,
    ) -> Result<(), Reported> {
        let args = self.resolve_applied_args(bound);
        let prelude = bound.at.in_prelude();
        if written
            && prelude
            && bound.interface == self.lang.error
            && let TypeKind::Any(iface, _) = ty.kind()
            && iface == self.lang.error
        {
            let alias_use = !self.source.type_text(at).trim_start().starts_with("any ");
            return Err(self.error(DiagnosticKind::CatchAllSpelling { at, alias_use }));
        }
        if self.conforms(ty, bound.interface, args) {
            self.probe_associated(ty, bound.interface, args);
            self.record_shown(ty, bound.interface);
            if let Some((eq, actual, expected)) = self.first_binding_mismatch(ty, bound) {
                let assoc_name = self.interfaces[eq.declarer.0].assoc[eq.k]
                    .name
                    .name
                    .to_string();
                let expected_name = self.type_name(expected);
                let found_name = self.type_name(actual);
                let failing = BoundBinding { ty: expected, ..eq };
                let interface =
                    self.bound_with_bindings_text(bound.interface, args, Some(&[failing]));
                return Err(self.error(DiagnosticKind::NotConform {
                    ty: self.type_name(ty),
                    interface,
                    at,
                    form: NotConformForm::BindingMismatch {
                        assoc: assoc_name,
                        expected: expected_name,
                        found: found_name,
                        bound: (!eq.at.in_prelude()).then_some(eq.at),
                    },
                }));
            }
            return Ok(());
        }
        let mut advice = self.bound_advice(ty, bound.interface, args, prelude, need);
        let leaf = advice.leaf;
        // A class or an enum may conform, when the types that stand for its parameters do. The
        // conformance that fails for a bound of the prelude is the one of the part that fails,
        // as for `==`.
        let owner = if prelude { leaf } else { ty };
        let needs = find(&self.conformances, bound.interface, owner, args)
            .and_then(|(k, stands)| self.failed_bound(bound.interface, k, stands));
        let error_side = (prelude && bound.interface == self.lang.error)
            .then_some(result_ok)
            .flatten()
            .map(|ok| self.error_side(ty, ok, &advice));
        if error_side.is_some() {
            advice.label = Some(BoundLabel::Written);
        }
        let array_iterator_help =
            matches!(ty.kind(), TypeKind::Array(_)) && self.is_iterator(bound.interface);
        Err(self.error(DiagnosticKind::NotConform {
            ty: self.type_name(ty),
            interface: self.bound_text(bound.interface, args),
            at,
            form: NotConformForm::Bound {
                bound: (!prelude).then_some(bound.at),
                implied: implied.map(|base| Implied {
                    written: self.source.type_text(bound.at).into_owned(),
                    base: self.source.type_text(base).into_owned(),
                }),
                label: advice.label,
                make: advice.make,
                add: advice.add,
                needs,
                array_iterator_help,
                error_side,
            },
        }))
    }

    /// How the report of an error type `err` that fails its bound helps, in a result whose
    /// success type is `ok`: `advice` is what `bound_advice` found for `err`.
    fn error_side(&self, err: Type, ok: Type, advice: &BoundAdvice) -> ErrorSide {
        let declared = |keyword, name: Symbol| ErrorSide::Declared {
            keyword,
            name: name.to_string(),
        };
        if let TypeKind::Optional(payload) = err.kind() {
            // The optional of the whole result, which `type_name` writes with its parentheses.
            let whole = self
                .result_instance(ok, payload)
                .map(|result| self.type_name(Type::optional(result)))
                .expect("a bound on an error type should come from the prelude's `Result`");
            return ErrorSide::Optional { whole };
        }
        if let Some(add) = &advice.add {
            return ErrorSide::Param(add.clone());
        }
        match nominal(err) {
            Some((Nominal::Struct(id), _)) if id.0 < self.prelude.structs => {
                if advice.make.is_some() {
                    declared("struct", self.structs[id.0].name.name)
                } else {
                    ErrorSide::Failing
                }
            }
            Some((Nominal::Enum(id), _)) if id.0 < self.prelude.enums => {
                if advice.make.is_some() {
                    declared("enum", self.enums[id.0].name.name)
                } else {
                    ErrorSide::Failing
                }
            }
            Some((Nominal::Struct(_) | Nominal::Enum(_) | Nominal::Any(_), _)) | None => {
                ErrorSide::BuiltIn
            }
        }
    }

    /// Checks that `ty` meets `bound`, whose arguments name the parameters that `with` gives
    /// types to. Reports it at `at` when not, and gives the token of the report.
    pub(super) fn check_bound(
        &mut self,
        at: Span,
        ty: Type,
        bound: &Bound,
        with: &[Type],
    ) -> Result<(), Reported> {
        self.check_bound_of(at, ty, bound, with, None, None)
    }

    /// `check_bound` for a bound of a block, where the call is of the method that `need` names:
    /// the label of a bound of the prelude says that the method needs it. `implied` is the type
    /// written at the span, when no one writes the bound: it is an associated type of that type.
    /// The proof of the report, when `ty` does not meet `bound`.
    pub(super) fn check_bound_of(
        &mut self,
        at: Span,
        ty: Type,
        bound: &Bound,
        with: &[Type],
        need: Option<BlockNeed>,
        implied: Option<Span>,
    ) -> Result<(), Reported> {
        let applied = self.apply_bound(bound, with);
        self.check_applied_bound(at, ty, &applied, need, implied)
    }

    /// The help to make `part` conform to `interface` with `args`: a class or an enum with no
    /// conformance to it. Only a class conforms to `AnyObject`, so no help can make a class or an
    /// enum conform to it.
    pub(super) fn make_for(
        &self,
        part: Type,
        interface: InterfaceId,
        args: TypeArgs,
    ) -> Option<Make> {
        (matches!(part.kind(), TypeKind::Struct(..) | TypeKind::Enum(..))
            && find(&self.conformances, interface, part, args).is_none())
        .then(|| Make {
            ty: self.type_name(part),
            interface: self.bound_text(interface, args),
        })
    }

    /// What the report of a bound that `ty` fails says besides the failure: the part of `ty` that
    /// fails, and the help to make it meet `interface`. `prelude` is whether the prelude writes
    /// the bound: no label points into the prelude, so the call names the bound. A bound that the
    /// program writes gets a label only when a call of the method `need` names has it, or a part
    /// of `ty` fails.
    pub(super) fn bound_advice(
        &mut self,
        ty: Type,
        interface: InterfaceId,
        args: TypeArgs,
        prelude: bool,
        need: Option<BlockNeed>,
    ) -> BoundAdvice {
        // The bound goes to the type parameter inside `ty` that makes it fail: `T` for `[T?]`.
        let leaf = self.failing_leaf(ty, interface, args);
        // A class or an enum that writes a conformance whose bound fails is not the part to
        // change: the help is for the part behind that bound.
        let (fix, wants, wants_args, wants_bindings) =
            (self.blocked_part(leaf, interface, args)).unwrap_or((leaf, interface, args, None));
        let add = self.add_bound_with(fix, wants, wants_bindings.as_deref());
        // `none` is for the label: `make_for` decides the help to write a conformance.
        let none = matches!(leaf.kind(), TypeKind::Struct(..) | TypeKind::Enum(..))
            && find(&self.conformances, interface, leaf, args).is_none();
        let make = self.make_for(fix, wants, wants_args);
        let part_fails = leaf != ty
            && (none || matches!(leaf.kind(), TypeKind::Param(..) | TypeKind::Assoc(..)));
        let part = part_fails.then(|| self.type_name(leaf));
        let on_call = prelude || need.is_some();
        let label = match part {
            Some(part) if on_call => Some(BoundLabel::Since { part, need }),
            Some(part) => Some(BoundLabel::Holds { part }),
            None if on_call => Some(BoundLabel::Call { need }),
            None => None,
        };
        BoundAdvice {
            leaf,
            label,
            make,
            add,
        }
    }

    /// Normalizes each associated type that a bound of `interface` gives `ty`, a class or an
    /// enum that conforms to it, so that a choice that needs itself is found where the type meets
    /// the bound, though no signature writes the associated type. The types are the ones that
    /// `interface` declares and the ones that the interfaces it inherits declare: a body that
    /// writes any of them is instantiated with `ty`. Only the checker can report a loop.
    ///
    /// A body may also write the associated type of an associated type, as `S.B.B`: the type that
    /// a choice gives is probed for the bounds of the associated type that it is chosen for. A
    /// choice of a generic block gives a type that no `extend` block names, so this is the only
    /// place where that type is found. A type is probed once for a bound.
    ///
    /// shortcut: a chosen type that nests deeper than `PROBE_NESTING` is not followed, as a choice
    /// such as `type B = W<W<T>>` gives a larger type at each step and has no end; and a probe
    /// stops after `PROBE_BUDGET` associated types, as choices that each grow the type in their
    /// own way make `2^n` types. The budget costs up to `PROBE_BUDGET` normalizations for each
    /// bound, each with a walk of up to `CHOICE_DEPTH_LIMIT` steps, so a program with many bounds
    /// over growing types takes time in proportion to them, with a large constant. What it does not
    /// follow reaches `mono`, which reports a loop or a chain that is too long (E0030) for a type
    /// that an instance meets. Upgrade when a program needs `check` to find those too.
    pub(super) fn probe_associated(&mut self, ty: Type, interface: InterfaceId, args: TypeArgs) {
        self.probe_budget = PROBE_BUDGET;
        self.probe_further(ty, interface, args);
    }

    /// `probe_associated`, within the budget that it set.
    fn probe_further(&mut self, ty: Type, interface: InterfaceId, args: TypeArgs) {
        if !matches!(ty.kind(), TypeKind::Struct(..) | TypeKind::Enum(..))
            || (!ty.holds_infer()
                && !args.holds_infer()
                && !self.probed_types.insert((ty, interface, args)))
        {
            return;
        }
        let names = self.names_of(interface);
        let mut with = vec![ty];
        with.extend_from_slice(args.get());
        for declaration in &names.list {
            let Some(left) = self.probe_budget.checked_sub(1) else {
                return;
            };
            self.probe_budget = left;
            #[cfg(test)]
            super::PROBE_STEPS.set(super::PROBE_STEPS.get() + 1);
            let args = declaration.args.subst(&with);
            let assoc = Type::intern(TypeKind::Assoc(
                ty,
                declaration.declarer,
                args,
                declaration.k,
            ));
            if !assoc.holds_infer() && !self.probed_assoc.insert(assoc) {
                continue;
            }
            // A type with a parameter is no instance: `mono` never meets it.
            let Some(chosen) = (self.normalize(assoc)).filter(|chosen| {
                !chosen.has_param()
                    && nests_within(*chosen, PROBE_NESTING, &mut FxHashMap::default())
            }) else {
                continue;
            };
            let mut under = vec![ty];
            under.extend_from_slice(args.get());
            // The bounds are copied: the probe below borrows the checker.
            let declared = &self.interfaces[declaration.declarer.0].assoc[declaration.k as usize];
            for bound in declared.bounds.list.clone() {
                let bound_args = self.subst_args(bound.args, &under);
                self.probe_further(chosen, bound.interface, bound_args);
            }
        }
    }

    /// The bound that would make `ty` conform to `interface`, written with the bounds it has:
    /// `None` unless `ty` is a type parameter in scope, or an associated type that the user's
    /// program declares, and `interface` takes no type parameters.
    pub(super) fn add_bound(&self, ty: Type, interface: InterfaceId) -> Option<AddBound> {
        self.add_bound_with(ty, interface, None)
    }

    /// `add_bound`, carrying associated type `bindings` when a conditional conformance needs them.
    /// Merges into an existing bound for `interface` instead of duplicating it. Returns `None`
    /// when `ty` already carries that bound without missing bindings or with a conflict.
    pub(super) fn add_bound_with(
        &self,
        ty: Type,
        interface: InterfaceId,
        wants_bindings: Option<&[BoundBinding]>,
    ) -> Option<AddBound> {
        if self.interfaces[interface.0].type_params.len() != 1 {
            return None;
        }
        let (site, have): (_, &[Bound]) = match ty.kind() {
            TypeKind::Param(name, place)
                if self.body.types.type_param(name) == Some(place as usize) =>
            {
                (
                    BoundSite::Param(name.to_string()),
                    self.body
                        .types
                        .bounds
                        .get(place as usize)
                        .map_or(&[], |b| b.list.as_slice()),
                )
            }
            // No help edits the prelude.
            TypeKind::Assoc(_, owner, _, k) => {
                let info = &self.interfaces[owner.0].assoc[k as usize];
                if info.name.span.in_prelude() {
                    return None;
                }
                let site = BoundSite::Assoc {
                    interface: self.interfaces[owner.0].name.name.to_string(),
                    name: info.name.name.to_string(),
                };
                (site, &info.bounds.list)
            }
            _ => return None,
        };
        let mut bounds: Vec<String> = have
            .iter()
            .map(|b| self.bound_with_bindings_text(b.interface, b.args, b.bindings.as_deref()))
            .collect();
        if let Some(pos) = have
            .iter()
            .position(|b| b.interface == interface && b.args == TypeArgs::NONE)
        {
            let existing = have[pos].bindings.as_deref().unwrap_or(&[]);
            let wanted = wants_bindings.unwrap_or(&[]);
            if wanted.is_empty() {
                return None;
            }
            let mut merged = existing.to_vec();
            for &w in wanted {
                if let Some(e) = merged
                    .iter()
                    .find(|e| e.declarer == w.declarer && e.iargs == w.iargs && e.k == w.k)
                {
                    if e.ty != w.ty {
                        return None;
                    }
                } else {
                    merged.push(w);
                }
            }
            if merged.len() == existing.len() {
                return None;
            }
            bounds[pos] = self.bound_with_bindings_text(interface, TypeArgs::NONE, Some(&merged));
        } else {
            bounds.push(self.bound_with_bindings_text(interface, TypeArgs::NONE, wants_bindings));
        }
        Some(AddBound { site, bounds })
    }

    /// Checks that each argument of the applied type `ty`, written at `ats`, meets the bounds
    /// that its class or enum declares. When every conformance is not yet known, the check waits.
    /// `Ok` when it holds, or waits; else the token of a report.
    pub(super) fn check_applied(&mut self, ty: Type, ats: Vec<Span>) -> Result<(), Reported> {
        self.check_or_wait(Check::Applied { ty, ats })
    }

    /// Checks that each argument of `bound`, written at `ats`, meets the bounds that its
    /// interface declares for its parameter, as `check_applied` does for a class or an enum. The
    /// type `this` has the interface.
    pub(super) fn check_arguments(&mut self, bound: Bound, this: Type, ats: Vec<Span>) {
        // A failed check of arguments keeps no type to make unknown.
        let _ = self.check_or_wait(Check::Arguments { bound, this, ats });
    }

    /// Queues `check` while the conformances are not yet known, and else runs it. `Ok` when it
    /// holds, or waits; else the token of a report.
    pub(super) fn check_or_wait(&mut self, check: Check) -> Result<(), Reported> {
        self.check_or_wait_in_call(check, None)
    }

    /// `check_or_wait`, tagging any deferred `BoundObligation` with `call` so settling an open
    /// form can mark it stale.
    pub(super) fn check_or_wait_in_call(
        &mut self,
        check: Check,
        call: Option<Span>,
    ) -> Result<(), Reported> {
        let scope = self.pending_bounds.is_some().then(|| self.scope());
        if let (Some(scope), Some(pending)) = (scope, &mut self.pending_bounds) {
            pending.push(PendingBound {
                check,
                scope,
                place: None,
            });
            return Ok(());
        }
        self.check_now(&check, call)
    }

    /// Checks `bound` on `on` immediately when closed, or queues a deferred `BoundObligation`.
    #[expect(
        clippy::too_many_arguments,
        reason = "carries written-site flag alongside call context and implied span"
    )]
    fn check_or_defer_bound(
        &mut self,
        at: Span,
        on: Type,
        bound: &Bound,
        with: &[Type],
        call: Option<Span>,
        implied: Option<Span>,
        written: bool,
    ) -> Result<(), Reported> {
        let on = self.table.resolve(on);
        let applied = self.apply_bound(bound, with);
        if let Some((wait_on, arg_cursor)) = self.open_bound_watch(on, &applied) {
            self.record_bound_obligation(
                super::generic::BoundObligation {
                    at,
                    bound: applied,
                    on,
                    arg_cursor: Cell::new(arg_cursor),
                    call,
                    need_method: None,
                    implied,
                },
                wait_on,
            );
            return Ok(());
        }
        let result_ok = (bound.at.in_prelude() && bound.interface == self.lang.error)
            .then(|| (with.get(1) == Some(&on)).then(|| with[0]))
            .flatten();
        self.check_applied_bound_with_ok(at, on, &applied, None, implied, result_ok, written)
    }

    /// Runs `check`. `Ok` when it holds, else the token of a report: a failed check of arguments
    /// is reported and keeps no type to make unknown, so it counts as held.
    fn check_now(&mut self, check: &Check, call: Option<Span>) -> Result<(), Reported> {
        match check {
            Check::Applied { ty, ats } => self.check_applied_now(*ty, ats, call),
            Check::Arguments { bound, this, ats } => {
                // The bounds of the interface lead with `Self`'s own, which this does not check.
                let iface = &self.interfaces[bound.interface.0];
                let owner = iface.name.name.to_string();
                let params = iface.type_params.clone();
                let bounds = iface.bounds.clone();
                let mut with = vec![*this];
                with.extend_from_slice(bound.args.get());
                let default_bounds = Bounds::default();
                for k in 1..params.len() {
                    let bounds = bounds.get(k).unwrap_or(&default_bounds);
                    let _ = self.check_or_defer_copy(
                        ats[k - 1],
                        with[k],
                        bounds,
                        params[k],
                        owner.clone(),
                        crate::diagnostic::PlainParamHelp::None,
                        call,
                    );
                    for b in &bounds.list {
                        let _ = self.check_or_defer_bound(
                            ats[k - 1],
                            with[k],
                            b,
                            &with,
                            call,
                            None,
                            false,
                        );
                    }
                }
                Ok(())
            }
            Check::Conforms {
                ty,
                bound,
                at,
                base,
            } => self.check_or_defer_bound(*at, *ty, bound, &[], call, Some(*base), false),
            Check::Any { bound } => match self.why_not_any(bound.interface) {
                None => Ok(()),
                Some(reason) => Err(self.cannot_be_any(bound, reason)),
            },
        }
    }

    pub(super) fn for_each_applied_bound(
        &mut self,
        ty: Type,
        scope: AppliedScope,
        visit: &mut AppliedBoundVisitor<'src, '_>,
    ) -> bool {
        let allow_any = matches!(scope, AppliedScope::NominalOrAny);
        let (owner, args, skip, any_head) = match nominal(ty) {
            Some((Nominal::Struct(id), args)) => (Nominal::Struct(id), args, 0, false),
            Some((Nominal::Enum(id), args)) => (Nominal::Enum(id), args, 0, false),
            Some((Nominal::Any(id), args)) if allow_any => (Nominal::Any(id), args, 1, true),
            Some((Nominal::Any(_), _)) | None => {
                unreachable!("UseCheck::Applied should pass only an applied nominal or any type")
            }
        };
        let n_params = applied_bounds(self, owner).len();
        if n_params <= skip {
            return true;
        }
        let mut any_with = Vec::new();
        let bound_with: &[Type] = if any_head {
            any_with.reserve(1 + args.get().len());
            any_with.push(ty);
            any_with.extend_from_slice(args.get());
            &any_with
        } else {
            args.get()
        };
        for k in skip..n_params {
            let n_bounds = applied_bounds(self, owner)[k].list.len();
            let on = bound_with[k];
            for j in 0..n_bounds {
                let bound = applied_bounds(self, owner)[k].list[j].clone();
                if !visit(self, k, on, &bound, bound_with) {
                    return false;
                }
            }
        }
        true
    }

    fn check_applied_now(
        &mut self,
        ty: Type,
        ats: &[Span],
        call: Option<Span>,
    ) -> Result<(), Reported> {
        let mut holds = Ok(());
        let (owner, args) = crate::types::nominal_of(ty);
        let (name, params, bounds, in_prelude) = match owner {
            Nominal::Struct(id) => {
                let info = &self.structs[id.0];
                (
                    info.name.name.to_string(),
                    info.type_params.clone(),
                    info.bounds.clone(),
                    info.name.span.in_prelude(),
                )
            }
            Nominal::Enum(id) => {
                let info = &self.enums[id.0];
                (
                    info.name.name.to_string(),
                    info.type_params.clone(),
                    info.bounds.clone(),
                    info.name.span.in_prelude(),
                )
            }
            Nominal::Any(_) => {
                unreachable!("check_applied_now should receive only a struct or enum type")
            }
        };
        let default_bounds = Bounds::default();
        let arg_slice = args.get();
        for (k, &param) in params.iter().enumerate() {
            let bounds = bounds.get(k).unwrap_or(&default_bounds);
            let help = self.plain_param_help(bounds, param, &name, !in_prelude);
            let ok = self.check_or_defer_copy(
                ats[k],
                arg_slice[k],
                bounds,
                param,
                name.clone(),
                help,
                call,
            );
            holds = holds.and(ok);
        }
        let _ = self.for_each_applied_bound(
            ty,
            AppliedScope::NominalOnly,
            &mut |this, k, on, bound, bound_with| {
                let held =
                    this.check_or_defer_bound(ats[k], on, bound, bound_with, call, None, true);
                holds = holds.and(held);
                true
            },
        );
        holds
    }

    /// The place among `scopes` of the type parameters now in scope, with their bounds: made on
    /// the first ask, until they change.
    fn scope(&mut self) -> usize {
        if let Some(at) = self.body.types.scope {
            return at;
        }
        let at = self.scopes.len();
        #[cfg(test)]
        super::SCOPES_KEPT.set(super::SCOPES_KEPT.get() + 1);
        self.scopes.push(Scope {
            params: self.body.types.type_params.clone(),
            bounds: self.body.types.bounds.clone(),
            self_type: self.body.types.self_type,
        });
        self.body.types.scope = Some(at);
        at
    }

    /// How many bound checks wait for every conformance.
    pub(super) fn queued(&self) -> usize {
        self.pending_bounds.as_ref().map_or(0, Vec::len)
    }

    /// Says that the checks queued in `queued` are of a type kept at `place`.
    pub(super) fn keep_at(&mut self, queued: std::ops::Range<usize>, place: Slot) {
        let waiting = self.pending_bounds.iter_mut();
        for check in waiting.flat_map(|pending| &mut pending[queued.clone()]) {
            // The body of an alias that a type names keeps its own checks.
            check.place.get_or_insert(place);
        }
    }

    /// Runs the bound checks that waited for every conformance, in the order they were queued,
    /// each in the scope it was queued in, and makes unknown the type kept at the place of each
    /// that fails. Later types are checked as they are resolved.
    ///
    /// The checks of one scope stand together in the queue. A scope is made again when it
    /// changes, so each scope is set up once for all its checks. The checks that the inheritance
    /// list of one interface queues stand apart from the rest of its checks. So its scope can be
    /// set up twice.
    pub(super) fn run_pending_bounds(&mut self) {
        let pending = self.pending_bounds.take().unwrap_or_default();
        let mut payloads: FxHashMap<(EnumId, usize, usize), Vec<usize>> = FxHashMap::default();
        for (i, check) in pending.iter().enumerate() {
            if let Some(Slot::Payload(e, v, f)) = check.place {
                payloads.entry((e, v, f)).or_default().push(i);
            }
        }
        self.waiting = Some(Waiting {
            scope_of: pending.iter().map(|check| check.scope).collect(),
            checks: pending.into_iter().map(Some).collect(),
            scopes: std::mem::take(&mut self.scopes),
            payloads,
        });
        let all = self
            .waiting
            .as_ref()
            .map_or(0, |waiting| waiting.checks.len());
        self.run_waiting(&(0..all).collect::<Vec<_>>());
        self.waiting = None;
    }

    /// Runs the waiting checks `indices` that no query ran yet, in order, each in the scope it was
    /// queued in, and makes unknown the type kept at the place of each that fails. A scope is set
    /// up once for the checks that follow each other in it.
    fn run_waiting(&mut self, indices: &[usize]) {
        let waiting = (self.waiting.as_ref()).expect("the checks should run while they wait");
        let groups: Vec<&[usize]> = indices
            .chunk_by(|a, b| waiting.scope_of[*a] == waiting.scope_of[*b])
            .collect();
        for group in groups {
            let waiting = (self.waiting.as_ref()).expect("the checks should run while they wait");
            if group.iter().all(|&i| waiting.checks[i].is_none()) {
                continue;
            }
            let scope = waiting.scopes[waiting.scope_of[group[0]]].clone();
            self.with_body(Body::default(), |checker| {
                checker
                    .body
                    .types
                    .set_type_scope(&scope.params, scope.bounds);
                checker.body.types.self_type = scope.self_type;
                for &i in group {
                    // A query that an earlier check made may have run this one.
                    let taken = (checker.waiting.as_mut()).and_then(|w| w.checks[i].take());
                    let Some(check) = taken else {
                        continue;
                    };
                    if checker.check_now(&check.check, None).is_err()
                        && let Some(place) = check.place
                    {
                        checker.make_unknown(place);
                    }
                }
            });
        }
    }

    /// The places of the payloads of the enum `id`: its variant and its field.
    fn payload_slots(&self, id: EnumId) -> Vec<(usize, usize)> {
        let variants = self.enums[id.0].variants.iter().enumerate();
        variants
            .flat_map(|(v, variant)| (0..variant.fields.len()).map(move |f| (v, f)))
            .collect()
    }

    /// The type of the payload at `slot` of the enum `id`, `None` if it is an error. The checks
    /// that keep it run first, so a type that fails its bound is unknown.
    ///
    /// shortcut: a payload whose own checks are running (a check that needs an enum that has the
    /// payload) is read as it is written, so such a loop of checks can answer by the order of its
    /// declarations; upgrade when a program needs the answer of a loop of failing checks. Known
    /// case: `class Hold {}`, `enum Wrap<T: Eq> { W(T) }`, `enum E1 { A(Wrap<E2>) }` and
    /// `enum E2 { B(Wrap<E1>) C(Hold) }` give two errors with `E1` first and one with `E2` first.
    fn payload_type(&mut self, id: EnumId, (variant, field): (usize, usize)) -> Option<Type> {
        self.settle_payload((id, variant, field));
        self.enums[id.0].variants[variant].fields[field]
    }

    /// Runs the waiting checks that keep the payload `slot`. They run as roots of their own
    /// queries: they are no part of the query that reads the payload, whose answer they do not
    /// give.
    fn settle_payload(&mut self, slot: (EnumId, usize, usize)) {
        let Some(waiting) = &mut self.waiting else {
            return;
        };
        let Some(indices) = waiting.payloads.remove(&slot) else {
            return;
        };
        let outer = std::mem::take(&mut self.open);
        self.run_waiting(&indices);
        self.open = outer;
    }

    /// Makes the type kept at `place` unknown, as a type that fails its bound is where it is
    /// written.
    fn make_unknown(&mut self, place: Slot) {
        match place {
            Slot::Param(f, i) => self.signatures[f.0].params[i] = None,
            Slot::Ret(f) => self.signatures[f.0].ret = None,
            Slot::StructField(s, i) => self.structs[s.0].fields[i].ty = None,
            Slot::Payload(e, v, i) => self.enums[e.0].variants[v].fields[i] = None,
            Slot::RequirementParam(interface, r, i) => {
                self.interfaces[interface.0].requirements[r].params[i] = None;
            }
            Slot::RequirementRet(interface, r) => {
                self.interfaces[interface.0].requirements[r].ret = None;
            }
            Slot::Alias(id) => self.unknown_alias(id),
            Slot::AssocBound => {}
        }
    }

    /// The interfaces that `interface` inherits, each with where it writes the inheritance. The
    /// closures read an inheritance list through here, so that a test counts the steps.
    fn inheritances(&self, interface: InterfaceId) -> impl Iterator<Item = (&Bound, Span)> {
        let info = &self.interfaces[interface.0];
        (info.inherits.iter().zip(info.inherits_at.iter().copied())).inspect(|_| {
            #[cfg(test)]
            super::CLOSURE_STEPS.set(super::CLOSURE_STEPS.get() + 1);
        })
    }

    /// `interfaces_of`, where `seen` holds the entries of `out` already, so that a caller who adds
    /// the closures of several bounds one after the other builds the set once. For each interface
    /// that it adds because another inherits it, `reached` gets the place of that other in `out`
    /// and where it writes the inheritance. The bounds themselves are not reported to it.
    ///
    /// The limit holds for each of `bounds` on its own: the closure of one is walked alone and then
    /// merged, so the work follows the sum of the closures, which are at most the limit each, and
    /// a bound is not reported for the interfaces of the bounds before it. The entries of `out`
    /// must be closed: the interfaces that an entry of `seen` inherits are in `seen` too.
    pub(super) fn extend_closure(
        &self,
        receiver: Type,
        bounds: &[Bound],
        out: &mut Vec<(InterfaceId, TypeArgs)>,
        seen: &mut FxHashSet<(InterfaceId, TypeArgs)>,
        mut reached: impl FnMut(usize, Span),
    ) -> Result<(), usize> {
        // The closure of the bound being read, then for each entry of it after the first the place
        // of the entry that inherits it and where that writes the inheritance, and for each entry
        // the place in `out` that it has once merged, if it is new.
        let mut own: Vec<(InterfaceId, TypeArgs)> = Vec::new();
        let mut inherited_by: Vec<(usize, Span)> = Vec::new();
        let mut alone = FxHashSet::default();
        let mut placed: Vec<Option<usize>> = Vec::new();
        // The arguments of the interface being read, led by `Self`.
        let mut with = Vec::new();
        for (k, bound) in bounds.iter().enumerate() {
            #[cfg(test)]
            super::CLOSURE_STEPS.set(super::CLOSURE_STEPS.get() + 1);
            own.clear();
            inherited_by.clear();
            alone.clear();
            own.push((bound.interface, bound.args));
            alone.insert((bound.interface, bound.args));
            for parent in 0.. {
                let Some(&(interface, args)) = own.get(parent) else {
                    break;
                };
                with.clear();
                with.push(receiver);
                with.extend_from_slice(args.get());
                for (inherited, written) in self.inheritances(interface) {
                    let args = inherited.args.subst(&with);
                    if alone.insert((inherited.interface, args)) {
                        own.push((inherited.interface, args));
                        inherited_by.push((parent, written));
                        if own.len() > BOUND_CLOSURE_LIMIT {
                            return Err(k);
                        }
                    }
                }
            }
            placed.clear();
            for (i, &entry) in own.iter().enumerate() {
                if !seen.insert(entry) {
                    placed.push(None);
                    continue;
                }
                if let Some(&(parent, written)) = i.checked_sub(1).map(|i| &inherited_by[i]) {
                    let parent = placed[parent].expect(
                        "the interface that inherits a new one should be new: the closure of an old one is in `out`",
                    );
                    reached(parent, written);
                }
                placed.push(Some(out.len()));
                out.push(entry);
            }
        }
        Ok(())
    }

    /// Pass 2c, after every signature: reads the interfaces of each bound where it is declared,
    /// so that a bound that gives more than the limit is reported (E0157) whether a body asks for
    /// its interfaces or not. A body that has the bound reads them again, and the bound is
    /// reported once.
    ///
    /// The third recorded exception to "A pass is linear in the program" (user, 2026-10-25; ruling
    /// F9 (b)): a closure is at most the limit, and each bound of a declaration is read once more.
    pub(super) fn read_declared_bounds(&mut self) {
        for f in 0..self.signatures.len() {
            let sig = &self.signatures[f];
            if sig.bounds.iter().all(|b| b.list.is_empty()) {
                continue;
            }
            let owner = sig.type_params.len() - sig.own;
            let mut bounds = vec![Bounds::default(); owner];
            bounds.extend(sig.bounds.iter().cloned());
            let params = sig.type_params.clone();
            self.read_bounds(&params, bounds, owner);
        }
        for s in 0..self.structs.len() {
            let info = &self.structs[s];
            if info.bounded {
                let (params, bounds) = (info.type_params.clone(), info.bounds.clone());
                self.read_bounds(&params, bounds, 0);
            }
        }
        for e in 0..self.enums.len() {
            let info = &self.enums[e];
            if info.bounded {
                let (params, bounds) = (info.type_params.clone(), info.bounds.clone());
                self.read_bounds(&params, bounds, 0);
            }
        }
        for e in 0..self.extensions.len() {
            let ext = &self.extensions[e];
            if ext.bounds.iter().any(|bounds| !bounds.list.is_empty()) {
                let (params, bounds) = (ext.type_params.clone(), ext.bounds.clone());
                self.read_bounds(&params, bounds, 0);
            }
        }
        for i in 0..self.interfaces.len() {
            let info = &self.interfaces[i];
            let (params, bounds) = (info.type_params.clone(), info.bounds.clone());
            let requirements: Vec<_> = (info.requirements.iter())
                .filter(|r| r.bounds.iter().any(|bounds| !bounds.list.is_empty()))
                .map(|r| (r.own.clone(), r.bounds.clone()))
                .collect();
            let bounded = bounds.iter().skip(1).any(|bounds| !bounds.list.is_empty());
            let assoc: Vec<usize> = (info.assoc.iter().enumerate())
                .filter(|(_, assoc)| !assoc.bounds.list.is_empty())
                .map(|(k, _)| k)
                .collect();
            if !bounded && requirements.is_empty() && assoc.is_empty() {
                continue;
            }
            let own: Vec<Type> = (params.iter().enumerate().skip(1))
                .map(|(i, &name)| {
                    let i = u32::try_from(i)
                        .expect("a declaration should have fewer than 2^32 parameters");
                    Type::intern(TypeKind::Param(name, i))
                })
                .collect();
            let own = TypeArgs::intern(&own);
            self.with_body(Body::default(), |checker| {
                checker.body.types.set_type_scope(&params, bounds);
                // `Self` is first, and conforms to the interface itself.
                checker.read_places(1);
                // The associated types: each over `Self`.
                let this = Type::intern(TypeKind::Param(params[0], 0));
                for k in assoc {
                    let k =
                        u32::try_from(k).expect("an interface should have fewer than 2^32 types");
                    let ty = Type::intern(TypeKind::Assoc(this, InterfaceId(i), own, k));
                    checker.interfaces_for(ty);
                }
                // The scope of the interface is set up once, and a requirement adds its own.
                for (own, bounds) in requirements {
                    checker.body.types.push_type_params(&own);
                    checker.body.types.set_bounds(params.len(), bounds);
                    checker.read_places(params.len());
                    checker.body.types.truncate_type_params(params.len());
                }
            });
        }
    }

    /// Reads the bounds of the type parameters `params` from the place `from` on, which have the
    /// `bounds` by place.
    fn read_bounds(&mut self, params: &[Symbol], bounds: Vec<Bounds>, from: usize) {
        self.with_body(Body::default(), |checker| {
            checker.body.types.set_type_scope(params, bounds);
            checker.read_places(from);
        });
    }

    /// Finds the interfaces of each type parameter in scope from the place `from` on that has a
    /// bound.
    fn read_places(&mut self, from: usize) {
        for place in from..self.body.types.bounds.len() {
            if !self.body.types.bounds[place].list.is_empty() {
                self.param_interfaces(place);
            }
        }
    }
}

/// The associated types that a bound of an interface declares, in the order of the closure and
/// by name, and whether the walk stopped at the closure limit.
pub(super) struct Names {
    pub(super) list: Vec<Declaration>,
    /// The places in `list` of the declarations of each name.
    pub(super) by_name: FxHashMap<Symbol, Vec<usize>>,
    wide: bool,
}

/// Whether `ty` nests its arguments, arrays and optionals no deeper than `limit` levels. A type
/// shared by many paths is measured once (`depths`), so the cost is the number of distinct types
/// and not of paths: `Pair<T, T>` at each level has `2^n` paths and `n` types.
pub(super) fn nests_within(ty: Type, limit: usize, depths: &mut FxHashMap<Type, usize>) -> bool {
    nesting(ty, limit, depths).is_some()
}

/// How deep `ty` nests, or `None` when that is more than `limit`. The recursion goes no deeper
/// than `limit`.
fn nesting(ty: Type, limit: usize, depths: &mut FxHashMap<Type, usize>) -> Option<usize> {
    #[cfg(test)]
    super::NESTING_STEPS.set(super::NESTING_STEPS.get() + 1);
    let one;
    let inner: &[Type] = match ty.kind() {
        TypeKind::Array(t) | TypeKind::Optional(t) => {
            one = [t];
            &one
        }
        TypeKind::Struct(_, args) | TypeKind::Enum(_, args) | TypeKind::Any(_, args) => args.get(),
        TypeKind::Function(params, ret, _) => {
            let Some(&depth) = depths.get(&ty) else {
                let below = limit.checked_sub(1)?;
                let mut deepest = nesting(ret, below, depths)?;
                for &t in params.get() {
                    deepest = deepest.max(nesting(t, below, depths)?);
                }
                depths.insert(ty, deepest + 1);
                return Some(deepest + 1);
            };
            return (depth <= limit).then_some(depth);
        }
        // A normalized type with no type parameter holds no associated type.
        _ => &[],
    };
    if inner.is_empty() {
        return Some(0);
    }
    if let Some(&depth) = depths.get(&ty) {
        return (depth <= limit).then_some(depth);
    }
    let below = limit.checked_sub(1)?;
    let mut deepest = 0;
    for &t in inner {
        deepest = deepest.max(nesting(t, below, depths)?);
    }
    depths.insert(ty, deepest + 1);
    Some(deepest + 1)
}

/// An associated type that an interface declares, or that one it inherits declares.
#[derive(Clone, Copy)]
pub(super) struct Declaration {
    name: Symbol,
    /// The interface that declares it, and its arguments over the parameters of the interface
    /// that a bound names.
    pub(super) declarer: InterfaceId,
    pub(super) args: TypeArgs,
    /// Its place among the types that the declarer declares.
    pub(super) k: u32,
}

/// What the bounds that write associated types wait for, as `resolve_member_bounds` reads it.
/// A key is an associated type written through a parameter of the list, as `S.Item`.
///
/// A bound of the parameter gives the key a *declaration*: the associated type of that name that
/// its interface, or one the interface inherits, declares, with the arguments that the bound
/// writes. Two bounds that give the same declaration give one, whatever interface inherits it:
/// the declaration is *available* once any of them is in scope. A bound that writes a key waits
/// for every declaration of the key that is not available, except the ones that no other bound
/// gives: its own cannot be the one that it names. The bounds of a parameter that name an
/// interface with the same arguments, in the same text, are a *class*: they give the same
/// declarations, which are read once.
struct Waits {
    /// The key of each such type, by the place of the parameter and the name.
    key_of: FxHashMap<(usize, Symbol), usize>,
    /// The keys of each parameter, by name.
    keys_of: Vec<Vec<(Symbol, usize)>>,
    keys: Vec<WaitKey>,
    /// The keys each bound writes.
    writes: Vec<Vec<usize>>,
    /// Whether some bound writes an associated type through the parameter.
    is_root: Vec<bool>,
    /// For each bound, how many keys it waits for.
    blocked: Vec<usize>,
    /// The declaration of a key, by the interface that declares it and its arguments, where an
    /// argument is the text a bound writes.
    declaration_at: FxHashMap<(usize, InterfaceId, TypeArgs), usize>,
    declarations: Vec<Given>,
    /// The class of each bound, if its interface is read.
    class_of: Vec<Option<usize>>,
    class_at: FxHashMap<(usize, InterfaceId, Vec<Type>), usize>,
    classes: Vec<Class>,
}

#[derive(Default)]
struct WaitKey {
    /// How many declarations are not available yet.
    pending: usize,
    /// The bounds that wait, and the number of pending declarations they can do without, by
    /// that number.
    waiting: Vec<(usize, usize)>,
    declarations: Vec<usize>,
}

struct Given {
    key: usize,
    available: bool,
    /// The classes that give it.
    givers: Vec<usize>,
}

struct Class {
    /// The bounds of the class that are not in scope, or `scoped` when the bounds are in scope.
    members: Vec<usize>,
    scoped: bool,
    /// Whether a bound of the class has resolved.
    fired: bool,
    /// The declarations it gives.
    gives: Vec<usize>,
}

impl Waits {
    /// The keys that the bounds `written` write, through the parameters of a list of `params`.
    fn new(written: &[Vec<(usize, &ast::Ident)>], params: usize) -> Self {
        let mut waits = Waits {
            key_of: FxHashMap::default(),
            keys_of: vec![Vec::new(); params],
            keys: Vec::new(),
            writes: Vec::with_capacity(written.len()),
            is_root: vec![false; params],
            blocked: vec![0; written.len()],
            declaration_at: FxHashMap::default(),
            declarations: Vec::new(),
            class_of: vec![None; written.len()],
            class_at: FxHashMap::default(),
            classes: Vec::new(),
        };
        for pairs in written {
            let mut keys = Vec::with_capacity(pairs.len());
            for &(root, name) in pairs {
                waits.is_root[root] = true;
                let next = waits.keys.len();
                let key = *waits.key_of.entry((root, name.name)).or_insert(next);
                if key == next {
                    waits.keys.push(WaitKey::default());
                    waits.keys_of[root].push((name.name, key));
                }
                keys.push(key);
            }
            waits.writes.push(keys);
        }
        waits
    }

    /// The class of the bounds of `root` that name `interface` with the arguments `with`, and
    /// whether it is new. `member` is the bound to add to it, or `None` for a bound that is in
    /// scope.
    fn class(
        &mut self,
        root: usize,
        interface: InterfaceId,
        with: Vec<Type>,
        member: Option<usize>,
    ) -> (usize, bool) {
        let next = self.classes.len();
        let class = *self.class_at.entry((root, interface, with)).or_insert(next);
        let new = class == next;
        if new {
            self.classes.push(Class {
                members: Vec::new(),
                scoped: false,
                fired: false,
                gives: Vec::new(),
            });
        }
        match member {
            Some(m) => {
                self.classes[class].members.push(m);
                self.class_of[m] = Some(class);
            }
            None => self.classes[class].scoped = true,
        }
        (class, new)
    }

    /// Records that `class` gives the declaration of `key` that `declarer` makes with `args`.
    fn give(&mut self, class: usize, key: usize, declarer: InterfaceId, args: TypeArgs) {
        let next = self.declarations.len();
        let at = *self
            .declaration_at
            .entry((key, declarer, args))
            .or_insert(next);
        if at == next {
            self.declarations.push(Given {
                key,
                available: false,
                givers: Vec::new(),
            });
            self.keys[key].declarations.push(at);
        }
        self.declarations[at].givers.push(class);
        self.classes[class].gives.push(at);
    }

    /// Once every declaration is known: counts what each key waits for, and makes each bound
    /// wait. Gives the bounds that wait for no one.
    fn start(&mut self) -> Vec<usize> {
        for class in self.classes.iter().filter(|class| class.scoped) {
            for &at in &class.gives {
                self.declarations[at].available = true;
            }
        }
        // For a bound and a key, how many pending declarations only the bound gives.
        let mut own: FxHashMap<(usize, usize), usize> = FxHashMap::default();
        for given in self.declarations.iter().filter(|given| !given.available) {
            self.keys[given.key].pending += 1;
            if let [only] = given.givers[..]
                && let [m] = self.classes[only].members[..]
            {
                *own.entry((m, given.key)).or_insert(0) += 1;
            }
        }
        for (m, keys) in self.writes.iter().enumerate() {
            for &key in keys {
                let can_do_without = own.get(&(m, key)).copied().unwrap_or(0);
                if self.keys[key].pending > can_do_without {
                    self.blocked[m] += 1;
                    self.keys[key].waiting.push((m, can_do_without));
                }
            }
        }
        for key in &mut self.keys {
            key.waiting.sort_by_key(|&(_, without)| without);
        }
        (0..self.writes.len())
            .filter(|&m| self.blocked[m] == 0)
            .collect()
    }

    /// One declaration of the key is available: the bounds that can do without the ones left are
    /// ready now.
    fn lower(&mut self, key: usize, ready: &mut Vec<usize>) {
        #[cfg(test)]
        super::reached("Waits::lower");
        let key = &mut self.keys[key];
        key.pending -= 1;
        while let Some(&(m, without)) = key.waiting.last() {
            if without < key.pending {
                break;
            }
            key.waiting.pop();
            self.blocked[m] -= 1;
            if self.blocked[m] == 0 {
                ready.push(m);
            }
        }
    }

    /// Records that the bounds `wave` are resolved, and gives the bounds that wait for no one
    /// now. The first bound of a class makes available the declarations that the class gives.
    fn resolved(&mut self, wave: &[usize]) -> Vec<usize> {
        let mut ready = Vec::new();
        for &m in wave {
            let Some(c) = self.class_of[m] else {
                continue;
            };
            if std::mem::replace(&mut self.classes[c].fired, true) {
                continue;
            }
            for k in 0..self.classes[c].gives.len() {
                #[cfg(test)]
                super::BOUND_STEPS.set(super::BOUND_STEPS.get() + 1);
                let at = self.classes[c].gives[k];
                if !std::mem::replace(&mut self.declarations[at].available, true) {
                    self.lower(self.declarations[at].key, &mut ready);
                }
            }
        }
        ready
    }

    /// The associated types, as the parameter and the name, that the bounds left write and that
    /// keep a bound that is on a loop of bounds waiting. A bound that only waits for a loop is
    /// not on it.
    fn on_loops<'a>(
        &self,
        written: &[Vec<(usize, &'a ast::Ident)>],
    ) -> Vec<(usize, &'a ast::Ident)> {
        // The bounds, then the keys, then the declarations, then the classes: a bound waits for
        // its keys, a key for the declarations that are not available, a declaration for the
        // classes that give it, and a class for its bounds.
        let (bounds, keys) = (self.writes.len(), self.keys.len());
        let classes = bounds + keys + self.declarations.len();
        let mut edges = vec![Vec::new(); classes + self.classes.len()];
        let mut waits = FxHashSet::default();
        for (k, key) in self.keys.iter().enumerate() {
            for &(m, _) in &key.waiting {
                edges[m].push(bounds + k);
                waits.insert((m, k));
            }
            let pending = key
                .declarations
                .iter()
                .filter(|&&d| !self.declarations[d].available);
            edges[bounds + k].extend(pending.map(|&d| bounds + keys + d));
        }
        for (d, given) in self.declarations.iter().enumerate() {
            edges[bounds + keys + d].extend(given.givers.iter().map(|c| classes + c));
        }
        for (c, class) in self.classes.iter().enumerate() {
            edges[classes + c].clone_from(&class.members);
        }
        let component = components(&edges);
        let mut size = vec![0_usize; component.iter().max().map_or(0, |c| c + 1)];
        for &c in &component {
            size[c] += 1;
        }
        let mut out = Vec::new();
        for m in (0..bounds).filter(|&m| size[component[m]] > 1) {
            for &(root, name) in &written[m] {
                if waits.contains(&(m, self.key_of[&(root, name.name)])) {
                    out.push((root, name));
                }
            }
        }
        out
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;

    #[test]
    fn same_bindings_should_compare_length_declarer_iargs_index_and_type() {
        let span = Span::new(0, 1);
        let mk = |declarer, iargs, k, ty| BoundBinding {
            declarer: InterfaceId(declarer),
            iargs,
            k,
            ty,
            at: span,
        };
        let b0 = mk(0, TypeArgs::NONE, 0, Type::I64);
        assert!(same_bindings(None, None));
        assert!(same_bindings(Some(&[b0]), Some(&[b0])));
        assert!(!same_bindings(Some(&[b0]), None));
        assert!(!same_bindings(
            Some(&[b0]),
            Some(&[mk(1, TypeArgs::NONE, 0, Type::I64)])
        ));
        assert!(!same_bindings(
            Some(&[b0]),
            Some(&[mk(0, TypeArgs::intern(&[Type::BOOL]), 0, Type::I64)])
        ));
        assert!(!same_bindings(
            Some(&[b0]),
            Some(&[mk(0, TypeArgs::NONE, 1, Type::I64)])
        ));
        assert!(!same_bindings(
            Some(&[b0]),
            Some(&[mk(0, TypeArgs::NONE, 0, Type::STRING)])
        ));
    }

    #[test]
    fn add_bound_with_should_handle_existing_bindings_conflicts_duplicates_and_merges() {
        let src = "\
interface I {
    type A
    type B
}
interface J {
    type A
}
fn f<T: I<A = i64>>(x: T) {
    let _ = x
}
";
        crate::check::tests::joins::with_checker(src, |checker| {
            let i_id = checker
                .interfaces
                .iter()
                .position(|info| info.name.name.as_str() == "I")
                .map(InterfaceId)
                .expect("interface I should exist");
            let j_id = checker
                .interfaces
                .iter()
                .position(|info| info.name.name.as_str() == "J")
                .map(InterfaceId)
                .expect("interface J should exist");
            let t_sym = Symbol::intern("T");
            let t_param = Type::intern(TypeKind::Param(t_sym, 0));
            let span = Span::new(0, 1);
            let a_i64 = BoundBinding {
                declarer: i_id,
                iargs: TypeArgs::NONE,
                k: 0,
                ty: Type::I64,
                at: span,
            };
            let a_str = BoundBinding {
                ty: Type::STRING,
                ..a_i64
            };
            let b_bool = BoundBinding {
                k: 1,
                ty: Type::BOOL,
                ..a_i64
            };
            let j_a = BoundBinding {
                declarer: j_id,
                ..a_i64
            };
            let a_arg = BoundBinding {
                iargs: TypeArgs::intern(&[Type::BOOL]),
                ..a_i64
            };

            checker.body.types.type_params = vec![t_sym];
            checker.body.types.type_param_at.insert(t_sym, 0);
            checker.body.types.bounds = vec![Bounds {
                list: vec![Bound {
                    interface: i_id,
                    args: TypeArgs::NONE,
                    bindings: Some(Rc::from([a_i64])),
                    at: span,
                }],
                ..Bounds::default()
            }];

            // Empty wanted bindings on existing bound -> None.
            assert!(checker.add_bound_with(t_param, i_id, None).is_none());
            // Conflicting type for existing binding -> None.
            assert!(
                checker
                    .add_bound_with(t_param, i_id, Some(&[a_str]))
                    .is_none()
            );
            // Duplicate of existing binding -> None.
            assert!(
                checker
                    .add_bound_with(t_param, i_id, Some(&[a_i64]))
                    .is_none()
            );
            // New bindings differing by declarer / iargs / k -> merged into AddBound.
            assert!(
                checker
                    .add_bound_with(t_param, i_id, Some(&[b_bool]))
                    .is_some()
            );
            assert!(
                checker
                    .add_bound_with(t_param, i_id, Some(&[j_a]))
                    .is_some()
            );
            assert!(
                checker
                    .add_bound_with(t_param, i_id, Some(&[a_arg]))
                    .is_some()
            );
        });
    }
}
