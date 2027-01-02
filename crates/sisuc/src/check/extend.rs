//! `extend` blocks: their targets, their methods, and the methods of one name that a class or an
//! enum holds in its body and in plain blocks.

use std::rc::Rc;

use rustc_hash::{FxHashMap, FxHashSet};

use super::assoc::Choice;
use super::attribute::Target;
use super::generic::named_params;
pub(super) use super::infer::BindingHead;
use super::infer::{AlphaMap, alpha_eq_args, binding_head, subst_partial_args};
use super::interface::{AssocBindingSite, Bound, Bounds};
use super::reports::Reported;
use super::{Checker, Choices, Declared, Definition, DiagnosticKind, Holder, SelfType, Symbol};
use crate::ast;
use crate::conformance::{
    BOUND_CLOSURE_LIMIT, bind, bind_extension_into, interface_closure, overlap,
};
use crate::diagnostic::{
    BlockBound, BlockNeed, BoundLabel, CannotExtendForm, DefinedTwiceHelp, Earlier, NoCopyReason,
};
use crate::lexer::{TokenKind, lex};
use crate::number::NumberType;
use crate::source::Span;
use crate::tir::{self, InterfaceId, Type, TypeArgs, TypeKind, head_of};
use crate::types::{Head, Nominal, nominal};

/// Transitive conformances for one receiver type, indexed for smaller-side extension probing.
#[derive(Default)]
pub(super) struct ReceiverInterfaces {
    list: Vec<(InterfaceId, TypeArgs)>,
    by_iface: FxHashMap<InterfaceId, Vec<TypeArgs>>,
}

impl ReceiverInterfaces {
    fn from_list(list: Vec<(InterfaceId, TypeArgs)>) -> Self {
        let mut by_iface: FxHashMap<InterfaceId, Vec<TypeArgs>> = FxHashMap::default();
        for &(iface, iargs) in &list {
            by_iface.entry(iface).or_default().push(iargs);
        }
        Self { list, by_iface }
    }
}

/// Intersects `receiver_ifaces` with `ext_entry` by probing the smaller side.
fn intersect_receiver_interfaces(
    receiver_ifaces: &ReceiverInterfaces,
    ext_entry: &ExtensionNameEntry,
    matched_ifaces: &mut Vec<(InterfaceId, TypeArgs)>,
    seen_matched: &mut FxHashSet<(InterfaceId, TypeArgs)>,
) {
    if receiver_ifaces.list.len() <= ext_entry.order.len() {
        for &(iface, iargs) in &receiver_ifaces.list {
            #[cfg(test)]
            super::EXTENSION_PROBES.set(super::EXTENSION_PROBES.get() + 1);
            if ext_entry.set.contains(&iface) {
                seen_matched.insert((iface, iargs));
                matched_ifaces.push((iface, iargs));
            }
        }
    } else {
        for &iface in &ext_entry.order {
            #[cfg(test)]
            super::EXTENSION_PROBES.set(super::EXTENSION_PROBES.get() + 1);
            if let Some(args_list) = receiver_ifaces.by_iface.get(&iface) {
                for &iargs in args_list {
                    seen_matched.insert((iface, iargs));
                    matched_ifaces.push((iface, iargs));
                }
            }
        }
    }
}

/// Reachable interfaces on a `Head`: splits exact conformances (indexed per concrete `Type`)
/// from generic conformances (only direct interfaces that have generic conformances on `Head`).
#[derive(Default)]
struct HeadInterfaces {
    generic_order: Vec<InterfaceId>,
    generic_by_target: FxHashMap<InterfaceId, Vec<InterfaceId>>,
    exact_by_type: FxHashMap<Type, Vec<(InterfaceId, usize)>>,
}

/// Interface-extension indexing and concrete receiver caches owned by `check::extend`.
#[derive(Default)]
pub(super) struct ExtensionIndex {
    /// Interfaces defining an extension method of each name, in source order plus a lookup set.
    names: FxHashMap<Symbol, Rc<ExtensionNameEntry>>,
    /// Dispatch shape (`Single` or `ByHead`) for each `(interface, method)` extension entry.
    keys: FxHashMap<(InterfaceId, Symbol), ExtensionKey>,
    /// Head-disjoint lookup map `(interface, method, head) -> (extension_idx, func_id)`.
    map: FxHashMap<(InterfaceId, Symbol, BindingHead), (usize, tir::FuncId)>,
    /// Insertion-ordered `(interface, method)` entries for linear-time indexing.
    order: Vec<(InterfaceId, Symbol)>,
    /// Prelude `extend Iterable` entries indexed for O(|prelude Iterable|) array suggestions.
    prelude_iterable_methods: Vec<(Symbol, ExtensionKey)>,
    /// Memoized `(receiver, method)` lookups for concrete receivers (never `holds_infer()` or
    /// `has_param()`).
    memo: FxHashMap<(Type, Symbol), ExtensionLookup>,
    /// Reachable interfaces per nominal `Head`, built once per `Head` across all instantiations.
    head_ifaces: FxHashMap<Head, Rc<HeadInterfaces>>,
    /// Memoized transitive exact interface conformances for concrete nominal receivers (never
    /// `holds_infer()` or `has_param()`).
    exact_receivers: FxHashMap<Type, Rc<ReceiverInterfaces>>,
}

#[cfg(test)]
impl ExtensionIndex {
    pub(super) fn has_open_key(&self) -> bool {
        self.memo.keys().any(|(ty, _)| ty.holds_infer())
            || self.exact_receivers.keys().any(|ty| ty.holds_infer())
    }
}

/// Interfaces defining an extension method of one name, in deterministic order with a lookup set.
#[derive(Clone, Default)]
pub(super) struct ExtensionNameEntry {
    pub(super) order: Vec<InterfaceId>,
    pub(super) set: FxHashSet<InterfaceId>,
}

impl ExtensionNameEntry {
    fn insert(&mut self, iface: InterfaceId) {
        self.set.insert(iface);
        self.order.push(iface);
    }
}

/// Dispatch shape for an `(interface, method)` pair across `extend I` blocks.
#[derive(Clone, Copy)]
pub(super) enum ExtensionKey {
    /// One valid extension defines this `(interface, method)` pair.
    Single { at: usize, func: tir::FuncId },
    /// Multiple valid extensions share this name with matching interface args and one bound
    /// associated type with distinct outer heads.
    ByHead {
        params: usize,
        iargs: TypeArgs,
        declarer: InterfaceId,
        declarer_args: TypeArgs,
        assoc: u32,
    },
}

/// One matching interface extension hit for a call site.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ExtensionHit {
    pub(super) at: usize,
    pub(super) func: tir::FuncId,
    pub(super) interface: InterfaceId,
    pub(super) iargs: TypeArgs,
    /// `[receiver, ...extension_type_param_bindings]`
    pub(super) stands: TypeArgs,
}

/// Result of looking up interface extensions for `(receiver, method)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ExtensionLookup {
    None,
    One(ExtensionHit),
    Ambiguous(Vec<ExtensionHit>),
}

/// A definition of a method name, among those of a class or an enum: where its name is, its
/// kind, and the target and type parameters of the block that holds it; none for the body.
type Def = (Span, Definition, Option<(Type, usize)>);

/// An `extend` block whose target is a class, an enum, a built-in type, or an interface.
pub(super) struct Extension {
    pub(super) holder: Holder,
    /// The `extend` keyword through the target, as written: where W0012 reports an unused block.
    pub(super) header: Span,
    /// The target, as written.
    pub(super) written: Span,
    pub(super) target: Type,
    /// The block's type parameters. For `Holder::Interface`, `Self` is at index 0.
    pub(super) type_params: Vec<Symbol>,
    /// The bounds of each of `type_params`.
    pub(super) bounds: Vec<Bounds>,
    /// The interface of an `extend T: I` block, and where it is written.
    pub(super) interface: Option<(Bound, Span)>,
    /// The target interface bound of an `extend I<...>` block (`Holder::Interface` only).
    pub(super) iface_target: Option<Bound>,
    /// The associated types the block chooses.
    pub(super) assoc: Rc<Choices>,
    /// The first method of each name.
    pub(super) methods: FxHashMap<Symbol, tir::FuncId>,
    /// Whether a method of the block fails to parse, so the block is not an empty one.
    pub(super) has_broken_method: bool,
    /// Whether the type already conforms to the interface, so that the block's methods answer no
    /// call: its conformance is reported (E0153).
    pub(super) duplicate: bool,
}

impl<'a> Checker<'_> {
    /// Resolves the target and the interface of `extend`, then the signatures of its methods, and
    /// adds each method to `declared` with `self`'s type. The block is recorded when its target
    /// is a class or an enum that the checker can take, and its interface, if it writes one, is an
    /// interface that it can take. Otherwise its methods get signatures, so that the ids of the
    /// functions after them stay in place, and `declared` holds them with a failed `self`:
    /// their bodies are not checked, since the block's own error says what is wrong.
    #[expect(
        clippy::too_many_lines,
        reason = "each way that a block's target or interface fails reads in one place"
    )]
    pub(super) fn extend_signatures(
        &mut self,
        extend: &'a ast::Extend,
        declared: &mut Vec<(&'a ast::Function, SelfType)>,
    ) {
        if extend.interface.is_none() && self.is_interface_name(&extend.target) {
            self.extend_interface_signatures(extend, declared);
            return;
        }
        let params = self.type_params(&[], &extend.type_params);
        self.body.types.set_type_params(&params);
        // `Self` is the target in the bounds of the block's parameters, in the interface the block
        // names, and in its methods. A target that writes an associated type of a parameter is
        // reported, and needs the bounds of the parameters to find it, so it comes after them.
        let reported_late = extend.target.names_member();
        let queued = self.queued();
        let early = if reported_late {
            None
        } else {
            self.extend_target(extend)
        };
        self.body.types.self_type = early.map_or(SelfType::Failed, SelfType::Known);
        let bounds = self.declare_bounds(
            0,
            Vec::new(),
            &extend.type_params,
            super::interface::NoCopySite::Allowed,
        );
        let target = if reported_late {
            self.extend_target(extend)
        } else {
            // The checks of the target's arguments waited with no bound of the block in scope.
            self.rescope(queued..self.queued());
            early
        };
        self.body.types.self_type = target.map_or(SelfType::Failed, SelfType::Known);
        let interface = (extend.interface.as_ref()).map(|ty| {
            let bound = self.bound(ty, target)?;
            if self.is_no_copy(bound.interface) {
                if let Some(target) = target {
                    let reason = match nominal(target) {
                        Some((Nominal::Struct(id), _)) => NoCopyReason::ExtendStruct {
                            name: self.structs[id.0].name.name.to_string(),
                            already_marked: self.structs[id.0].no_copy,
                        },
                        Some((Nominal::Enum(_), _)) => NoCopyReason::Enum,
                        Some((Nominal::Any(..), _)) | None => {
                            unreachable!("extend target should be a struct or enum")
                        }
                    };
                    self.error(DiagnosticKind::NoCopyNotAllowed {
                        at: bound.at,
                        reason,
                    });
                }
                return None;
            }
            // The block's parameters could not be found from the receiver (see `extend_target`).
            if bound.args.has_assoc() {
                self.cannot_extend_assoc(ty);
                return None;
            }
            Some((bound, ty.bare))
        });
        let assoc = Rc::new(Choices::new(if extend.interface.is_some() {
            self.resolve_choices(&extend.assoc, &extend.target.to_string())
        } else {
            Vec::new()
        }));
        let unused = target.is_some_and(|target| self.unused_params(extend, target));
        let failed = unused || matches!(interface, Some(None));
        let usable = target.filter(|_| !failed);
        let receiver = usable.map_or(SelfType::Failed, SelfType::Known);
        let holder = usable.and_then(method_holder);
        self.body.types.self_type = receiver;
        self.body.types.assoc = Rc::clone(&assoc);
        let name = self.type_name(usable.unwrap_or(Type::NEVER));
        let at = self.extensions.len();
        let mut methods = FxHashMap::default();
        let mut first = FxHashMap::default();
        for method in &extend.methods {
            let func = tir::FuncId(self.signatures.len());
            if self.first_definition(&mut first, Definition::Method, Some(&name), &method.name)
                && let Some(holder) = holder
            {
                methods.insert(method.name.name, func);
                self.extension_methods
                    .entry((holder, method.name.name))
                    .or_default()
                    .push((at, func));
                if matches!(holder, Holder::Array | Holder::Number(_)) {
                    self.builtin_methods.push((holder, method.name.name, at));
                }
            }
            let signature = format!("{name}.{}", method.name.name);
            self.signature(
                method,
                signature,
                &extend.type_params,
                bounds.clone(),
                Target::Method,
            );
            if usable.is_some() {
                self.signatures[func.0].extension = Some(at);
            }
            if let Some(Some((bound, _))) = &interface {
                self.signatures[func.0].conformance = Some((bound.interface, bound.args));
            }
            // A struct or an enum takes `mut self` with no type: the `:` is E0011, as the
            // parser reports it after `self` in the body. The twin is in `Parser::signature`.
            if let (
                Some(ast::MutSelf {
                    annotation: Some(annotation),
                    ..
                }),
                Some(_),
            ) = (&method.mut_self, holder)
            {
                self.error(DiagnosticKind::Expected {
                    what: "`)`".to_string(),
                    found: "`:`".to_string(),
                    at: Span::new(annotation.start(), annotation.start() + 1),
                });
            }
            declared.push((method, receiver));
        }
        self.body.types.clear_type_params();
        self.body.types.self_type = SelfType::Absent;
        self.body.types.assoc = Rc::default();
        if let (Some(target), Some(holder)) = (usable, holder) {
            for method in &extend.broken_methods {
                let reported = self.proof(method.span); // proof: parser mark
                self.broken_extension_methods
                    .insert((holder, method.name), reported);
            }
            self.extensions.push(Extension {
                holder,
                header: extend.keyword.to(extend.target.bare),
                written: extend.target.bare,
                target,
                type_params: params,
                bounds,
                interface: interface.flatten(),
                iface_target: None,
                assoc,
                methods,
                has_broken_method: !extend.broken_methods.is_empty(),
                duplicate: false,
            });
            self.record_block_bounds(at);
        } else {
            self.record_failed_block(extend, target);
        }
    }

    /// Resolves an `extend I` or `extend<T> I<Item = ...>` block and records its methods under
    /// `Holder::Interface(id)`.
    #[expect(
        clippy::too_many_lines,
        reason = "keeps interface target resolution, Self scoping, and method signatures in one pass"
    )]
    fn extend_interface_signatures(
        &mut self,
        extend: &'a ast::Extend,
        declared: &mut Vec<(&'a ast::Function, SelfType)>,
    ) {
        let ty = &extend.target;
        let iface_ident = match &ty.kind {
            ast::TypeKind::Applied(applied) => applied.name,
            ast::TypeKind::Name(name) => *name,
            _ => unreachable!("an interface name should be a name or an applied name"),
        };
        let id = if ty.bare.in_prelude() {
            let Some(Declared::Known(id)) = self.names.interface(iface_ident) else {
                unreachable!("`is_interface_name` should hold for a prelude interface extension");
            };
            id
        } else {
            let Some(super::names::Resolved::Item(super::names::ItemId::Interface(id))) =
                Some(self.meaning(
                    iface_ident,
                    super::names::Site::new(super::names::Position::Type, false),
                ))
            else {
                unreachable!("`is_interface_name` should hold for an interface extension target");
            };
            id
        };
        let self_sym = Symbol::intern("Self");
        let self_param = Type::intern(TypeKind::Param(self_sym, 0));
        let mut params = Vec::with_capacity(1 + extend.type_params.len());
        params.push(self_sym);
        params.extend(self.type_params(&[], &extend.type_params));
        let mut owner_ast_params = Vec::with_capacity(1 + extend.type_params.len());
        owner_ast_params.push(ast::TypeParam {
            name: ast::Ident {
                name: self_sym,
                span: ty.bare,
            },
            bounds: Vec::new(),
        });
        owner_ast_params.extend(extend.type_params.iter().cloned());
        self.body.types.set_type_params(&params);
        self.body.types.self_type = SelfType::Known(self_param);
        let mut bounds = self.declare_bounds(
            0,
            vec![Bounds::default()],
            &extend.type_params,
            super::interface::NoCopySite::Allowed,
        );
        let forbidden = if !ty.bare.in_prelude() && self.is_prelude_interface(id) {
            self.error(DiagnosticKind::CannotExtend {
                written: iface_ident.to_string(),
                at: ty.bare,
                form: CannotExtendForm::PreludeInterface {
                    method: extend.methods.first().map(|m| m.name.name.to_string()),
                },
            });
            true
        } else {
            false
        };
        let mut bound = if forbidden {
            None
        } else {
            self.bound(ty, Some(self_param))
        };
        if let Some(b) = &bound
            && b.args.has_assoc()
        {
            self.cannot_extend_assoc(ty);
            bound = None;
        }
        let mut failed = forbidden || bound.is_none();
        if let Some(b) = &mut bound
            && let ast::TypeKind::Applied(applied) = &ty.kind
            && !applied.bindings.is_empty()
        {
            let (resolved, b_failed) = self.resolve_bound_bindings(
                b,
                self_param,
                &applied.bindings,
                AssocBindingSite::TypeParam,
            );
            if !resolved.is_empty() {
                b.bindings = Some(resolved.into());
            }
            failed |= b_failed;
        }
        if let Some(b) = &bound {
            bounds[0] = Bounds {
                list: vec![b.clone()],
                ..Bounds::default()
            };
            if !failed {
                failed |= self.unused_interface_params(extend, b, params.len());
            }
        }
        let usable_bound = bound.filter(|_| !failed);
        let receiver = usable_bound
            .as_ref()
            .map_or(SelfType::Failed, |_| SelfType::Known(self_param));
        let assoc = Rc::new(if let Some(b) = &usable_bound {
            self.interface_extension_assoc(self_param, b)
        } else {
            Choices::default()
        });
        self.body.types.self_type = receiver;
        self.body.types.assoc = Rc::clone(&assoc);
        let name = self.interfaces[id.0].name.name.to_string();
        let at = self.extensions.len();
        let mut methods = FxHashMap::default();
        let mut first = FxHashMap::default();
        for method in &extend.methods {
            let func = tir::FuncId(self.signatures.len());
            if self.first_definition(&mut first, Definition::Method, Some(&name), &method.name)
                && usable_bound.is_some()
            {
                methods.insert(method.name.name, func);
                let list = self
                    .extension_methods
                    .entry((Holder::Interface(id), method.name.name))
                    .or_default();
                if list.is_empty() {
                    self.extension_index.order.push((id, method.name.name));
                }
                list.push((at, func));
            }
            let signature = format!("{name}.{}", method.name.name);
            self.signature(
                method,
                signature,
                &owner_ast_params,
                bounds.clone(),
                Target::Method,
            );
            if usable_bound.is_some() {
                self.signatures[func.0].extension = Some(at);
            }
            if let Some(b) = &usable_bound {
                self.signatures[func.0].conformance = Some((b.interface, b.args));
            }
            if let Some(ast::MutSelf {
                annotation: Some(annotation),
                ..
            }) = &method.mut_self
            {
                self.error(DiagnosticKind::Expected {
                    what: "`)`".to_string(),
                    found: "`:`".to_string(),
                    at: Span::new(annotation.start(), annotation.start() + 1),
                });
            }
            declared.push((method, receiver));
        }
        self.body.types.clear_type_params();
        self.body.types.self_type = SelfType::Absent;
        self.body.types.assoc = Rc::default();
        if let Some(b) = usable_bound {
            for method in &extend.broken_methods {
                let reported = self.proof(method.span); // proof: parser mark
                self.broken_extension_methods
                    .insert((Holder::Interface(id), method.name), reported);
            }
            debug_assert!(
                !b.args.has_assoc(),
                "interface extension target args should not hold an associated type"
            );
            self.extensions.push(Extension {
                holder: Holder::Interface(id),
                header: extend.keyword.to(extend.target.bare),
                written: extend.target.bare,
                target: self_param,
                type_params: params,
                bounds,
                interface: None,
                iface_target: Some(b),
                assoc,
                methods,
                has_broken_method: !extend.broken_methods.is_empty(),
                duplicate: false,
            });
            self.record_block_bounds(at);
        } else {
            self.record_failed_block(extend, None);
        }
    }

    /// Builds the associated type scope inside `extend I`: bound names resolve to their binding
    /// type, and unbound names resolve to `Self.Assoc`.
    fn interface_extension_assoc(&self, self_param: Type, bound: &Bound) -> Choices {
        let names = self.names_of(bound.interface);
        let mut with = Vec::with_capacity(1 + bound.args.get().len());
        with.push(self_param);
        with.extend_from_slice(bound.args.get());
        let mut choices = Vec::new();
        for (&sym, indices) in &names.by_name {
            let &[at] = indices.as_slice() else {
                continue;
            };
            let decl = names.list[at];
            let declarer_args = decl.args.subst(&with);
            let k = decl.k as usize;
            let ty = bound
                .bindings_iter()
                .find(|eq| eq.declarer == decl.declarer && eq.iargs == declarer_args && eq.k == k)
                .map_or_else(
                    || {
                        Type::intern(TypeKind::Assoc(
                            self_param,
                            decl.declarer,
                            declarer_args,
                            decl.k,
                        ))
                    },
                    |eq| eq.ty,
                );
            let span = self.interfaces[decl.declarer.0].assoc[k].name.span;
            choices.push(Choice {
                name: ast::Ident { name: sym, span },
                ty: Some(ty),
                at: span,
            });
        }
        Choices::new(choices)
    }

    /// Reports each type parameter of `extend<T> I<...>` that the interface args or bindings do
    /// not name.
    fn unused_interface_params(
        &mut self,
        extend: &ast::Extend,
        bound: &Bound,
        total_params: usize,
    ) -> bool {
        let named = named_params(bound.all_types().map(Some), total_params);
        let written = extend.target.to_string();
        let header = Span::new(extend.keyword.end(), extend.target.span.start());
        let mut unused = false;
        for (param, &is_named) in extend.type_params.iter().zip(&named[1..]) {
            if is_named {
                continue;
            }
            let remove = (extend.type_params.len() == 1
                && !self.names_in_block(extend, param.name.name))
            .then_some(header)
            .filter(|header| !self.comment_in(&[header.range()]));
            self.error(DiagnosticKind::CannotExtend {
                written: param.name.name.to_string(),
                at: param.name.span,
                form: CannotExtendForm::Unused {
                    target: written.clone(),
                    remove,
                },
            });
            unused = true;
        }
        unused
    }

    /// Records what a failed block may have given. When the target is a type that the checker
    /// can take, the block may have given methods to that type. Else it may have given methods of
    /// its names to any type.
    fn record_failed_block(&mut self, extend: &ast::Extend, target: Option<Type>) {
        // The block's own report, of its target or its interface, is the proof.
        let reported = self.proof(extend.target.span); // proof: declaration
        if let Some(holder) = target.and_then(method_holder) {
            let name = self.holder_name(holder);
            self.broken_extensions.insert(name, reported);
        } else {
            // No target: its methods may belong to any type (see `Checker.rejected_methods`).
            let names = (extend.methods.iter().map(|m| m.name.name))
                .chain(extend.broken_methods.iter().map(|m| m.name));
            self.rejected_methods
                .extend(names.map(|name| (name, reported)));
        }
    }

    /// What the type parameters of the block `extension` stand for when its target covers `ty`.
    /// `None` when it does not cover `ty`. Its bounds are not checked.
    pub(super) fn covers(&self, extension: usize, ty: Type) -> Option<TypeArgs> {
        let ext = &self.extensions[extension];
        if ext.type_params.is_empty() {
            return (ext.target == ty).then_some(TypeArgs::NONE);
        }
        bind(ext.target, ext.type_params.len(), ty)
    }

    /// The type arguments of the owner of the method `func`, which a call on a receiver of type
    /// `ty` gives its first type parameters: its class's or enum's, or what the parameters of
    /// its `extend` block stand for.
    pub(super) fn owner_args(&self, func: tir::FuncId, ty: Type) -> TypeArgs {
        if let Some(at) = self.signatures[func.0].extension {
            return (self.covers(at, ty))
                .expect("the block of a method that a call found should cover the receiver");
        }
        match ty.kind() {
            TypeKind::Struct(_, args) | TypeKind::Enum(_, args) => args,
            _ => unreachable!("only a struct or an enum has methods"),
        }
    }

    /// Whether the bounds of the block `extension` hold for `stands`, what its type parameters
    /// stand for.
    pub(super) fn block_holds(&mut self, extension: usize, stands: TypeArgs) -> bool {
        self.first_failed_bound(extension, stands).is_none()
    }

    /// The first bound of the block `extension` that fails for `stands`, as the place of its type
    /// parameter and the bound.
    pub(super) fn first_failed_bound(
        &mut self,
        extension: usize,
        stands: TypeArgs,
    ) -> Option<(usize, Result<Bound, Symbol>)> {
        let bounds = self.extensions[extension].bounds.clone();
        let params = self.extensions[extension].type_params.clone();
        let default_bounds = Bounds::default();
        for (i, &param) in params.iter().enumerate() {
            let bounds = bounds.get(i).unwrap_or(&default_bounds);
            let on = self.table.resolve(stands.get()[i]);
            if !bounds.no_copy
                && !bounds.poisoned_no_copy
                && !on.holds_infer()
                && self.is_move_only(on)
            {
                return Some((i, Err(param)));
            }
            for b in &bounds.list {
                let applied = self.apply_bound(b, stands.get());
                if on.holds_infer() || self.open_bound_watch(on, &applied).is_some() {
                    continue;
                }
                if !self.conforms_applied(on, &applied) {
                    return Some((i, Ok(b.clone())));
                }
            }
        }
        None
    }

    /// Reports the first bound of the block `extension` that fails for a receiver of type `ty`,
    /// at the call of `method` that starts at `span`: the receiver's type arguments do not meet it.
    /// The proof of the report.
    pub(super) fn report_block_bound(
        &mut self,
        extension: usize,
        ty: Type,
        span: Span,
        method: &str,
    ) -> Reported {
        let stands = self
            .covers(extension, ty)
            .expect("a block that fails its bounds should cover the receiver");
        self.report_extension_bound(extension, stands, span, method)
    }

    /// Reports the first bound of `extension` that fails for pre-matched `stands`.
    pub(super) fn report_extension_bound(
        &mut self,
        extension: usize,
        stands: TypeArgs,
        span: Span,
        method: &str,
    ) -> Reported {
        let (i, bound) = (self.first_failed_bound(extension, stands))
            .expect("a block that fails its bounds should have a bound that fails");
        match bound {
            Ok(bound) => {
                let need = self.block_need(method, stands.get()[i]);
                (self.check_bound_of(
                    span,
                    stands.get()[i],
                    &bound,
                    stands.get(),
                    Some(need),
                    None,
                ))
                .expect_err("a bound that fails should be reported")
            }
            Err(param) => {
                let on = self.table.resolve(stands.get()[i]);
                self.error(DiagnosticKind::MoveOnlyNeedsCopy {
                    ty: self.type_name(on),
                    at: span,
                    reason: crate::diagnostic::MoveOnlyReason::ExtendNeedsCopy {
                        param: param.to_string(),
                    },
                })
            }
        }
    }

    /// What a call of `method` needs of `ty`, the type that stands for a type parameter of its
    /// block.
    pub(super) fn block_need(&self, method: &str, ty: Type) -> BlockNeed {
        BlockNeed {
            method: method.to_string(),
            stands: self.type_name(ty),
        }
    }

    /// The first bound of the block of the method `func` that fails for `stands`, what the
    /// block's type parameters stand for, as the report of a call of `method` names it. `takes`
    /// is whether the method takes the arguments of the call. `None` when the method has no
    /// block, or its bounds hold.
    pub(super) fn method_block_bound(
        &mut self,
        func: tir::FuncId,
        stands: TypeArgs,
        method: &str,
        takes: bool,
    ) -> Option<BlockBound> {
        let extension = self.signatures[func.0].extension?;
        let (i, Ok(bound)) = self.first_failed_bound(extension, stands)? else {
            return None;
        };
        let ty = stands.get()[i];
        let args = self.subst_args(bound.args, stands.get());
        let need = self.block_need(method, ty);
        let advice = self.bound_advice(
            ty,
            bound.interface,
            args,
            bound.at.in_prelude(),
            Some(need.clone()),
        );
        Some(BlockBound {
            interface: self.bound_text(bound.interface, args),
            // `AnyObject` has no label of its own, but a call of a method always names its need.
            label: advice
                .label
                .unwrap_or(BoundLabel::Call { need: Some(need) }),
            make: advice.make,
            add: advice.add,
            takes,
        })
    }

    /// Reports each type parameter of `extend` that its target, `target`, does not name. The fix
    /// takes the list out, when it holds one parameter that the rest of the block does not name,
    /// and no comment is in it. Whether there was one.
    fn unused_params(&mut self, extend: &ast::Extend, target: Type) -> bool {
        let params = &extend.type_params;
        let named = named_params(std::iter::once(Some(target)), params.len());
        let written = extend.target.to_string();
        // The text from `extend` to the target, which the fix writes as one space.
        let header = Span::new(extend.keyword.end(), extend.target.span.start());
        let mut unused = false;
        for (param, _) in params.iter().zip(&named).filter(|(_, named)| !**named) {
            let remove = (params.len() == 1 && !self.names_in_block(extend, param.name.name))
                .then_some(header)
                .filter(|header| !self.comment_in(&[header.range()]));
            self.error(DiagnosticKind::CannotExtend {
                written: param.name.name.to_string(),
                at: param.name.span,
                form: CannotExtendForm::Unused {
                    target: written.clone(),
                    remove,
                },
            });
            unused = true;
        }
        unused
    }

    /// Whether `name` is written in `extend` after its type parameters, outside strings and
    /// comments. Text that does not lex alone is held to name it.
    fn names_in_block(&self, extend: &ast::Extend, name: Symbol) -> bool {
        let rest = self.source.slice(extend.angles.end()..extend.span.end());
        lex(rest).map_or(true, |lexed| {
            (lexed.tokens.iter())
                .any(|token| matches!(token.kind, TokenKind::Ident(n) if n == name))
        })
    }

    /// The type that the target of `extend` names. It is a class or an enum. In a plain block of
    /// the prelude with no `mut self` method, it can be an array or `i64`. Reports a target that
    /// is none of these, and gives `None` for it.
    fn extend_target(&mut self, extend: &ast::Extend) -> Option<Type> {
        let ty = &extend.target;
        if self.is_interface_name(ty) {
            let name = match &ty.kind {
                ast::TypeKind::Applied(applied) => applied.name,
                ast::TypeKind::Name(name) => *name,
                _ => unreachable!("an interface name should be a name or an applied name"),
            };
            // Following the advice of `InterfaceAsType` would give `CannotExtend`, so it has none.
            self.error(DiagnosticKind::InterfaceAsType {
                name: name.to_string(),
                written: None,
                at: ty.bare,
                any: false,
                layers: 0,
                alias: false,
                error_type: false,
            });
            return None;
        }
        let uses = self.aliases.uses;
        self.extend_head = Some(ty.span.start());
        let resolved = self.resolve(ty).ok();
        self.extend_head = None;
        let resolved = resolved?;
        if let ast::TypeKind::Applied(applied) = &ty.kind
            && !applied.bindings.is_empty()
        {
            let base = self.source.type_text(ty.bare).into_owned();
            for binding in &applied.bindings {
                self.error(DiagnosticKind::UnknownType {
                    name: binding.name.name.to_string(),
                    at: binding.name.span,
                    form: crate::diagnostic::UnknownForm::NoAssociated {
                        base: base.clone(),
                        add: None,
                    },
                });
            }
            return None;
        }
        let form = match resolved.kind() {
            TypeKind::Struct(..) | TypeKind::Enum(..) if !resolved.has_assoc() => {
                return Some(resolved);
            }
            // An associated type in the target: the block's parameters could not be found from
            // the receiver, and `overlap` and `find` compare types structurally.
            TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Assoc(..) => {
                self.cannot_extend_assoc(ty);
                return None;
            }
            TypeKind::Array(_) | TypeKind::Int(_)
                if ty.bare.in_prelude()
                    && extend.interface.is_none()
                    && extend.methods.iter().all(|m| m.mut_self.is_none()) =>
            {
                return Some(resolved);
            }
            TypeKind::Array(_)
                if extend.interface.is_some() && crate::front_end::in_hidden_prelude(ty.bare) =>
            {
                return Some(resolved);
            }
            TypeKind::String if extend.interface.is_some() && ty.bare.in_prelude() => {
                return Some(resolved);
            }
            TypeKind::Param(..) => CannotExtendForm::TypeParam,
            TypeKind::Any(..) => CannotExtendForm::Any,
            _ => CannotExtendForm::BuiltIn,
        };
        // An alias is the type it names, so the report names that type.
        let written = if self.aliases.uses > uses {
            self.type_name(resolved)
        } else {
            ty.to_string()
        };
        self.error(DiagnosticKind::CannotExtend {
            written,
            at: ty.bare,
            form,
        });
        None
    }

    /// The name of the class or enum `holder`; for a built-in type, a name no item can take.
    pub(super) fn holder_name(&self, holder: Holder) -> Symbol {
        match holder {
            Holder::Struct(s) => self.structs[s.0].name.name,
            Holder::Enum(e) => self.enums[e.0].name.name,
            Holder::Interface(i) => self.interfaces[i.0].name.name,
            Holder::Array => Symbol::intern("[]"),
            Holder::String => Symbol::intern("string"),
            Holder::Number(num) => Symbol::intern(num.name()),
        }
    }

    /// Validates interface extension methods (requirement collisions and head-disjoint rules)
    /// and populates `extension_index` in linear insertion order.
    #[expect(
        clippy::too_many_lines,
        reason = "validates requirement collisions, head-disjoint rules, and builds the index in one pass"
    )]
    pub(super) fn interface_extension_index(&mut self) {
        let order = std::mem::take(&mut self.extension_index.order);
        self.extension_index.prelude_iterable_methods.clear();
        let iterable = self
            .is_iterable(self.lang.iterable)
            .then_some(self.lang.iterable);
        let mut reports = Vec::new();
        for &(iface, name) in &order {
            let list = &self.extension_methods[&(Holder::Interface(iface), name)];
            let info = &self.interfaces[iface.0];
            if let Some(req) = info.requirements.iter().find(|r| r.name.name == name) {
                let owner = info.name.name.to_string();
                let req_span = req.name.span;
                for &(_, func) in list {
                    let span = self.signatures[func.0].span;
                    reports.push(super::defined_twice(
                        Definition::Method,
                        &ast::Ident { name, span },
                        Earlier::At {
                            span: req_span,
                            kind: Definition::Method,
                            owner: Some(owner.clone()),
                        },
                    ));
                }
                continue;
            }
            let (first_at, first_func) = list[0];
            let has_assoc = !self.names_of(iface).list.is_empty();
            let help = has_assoc.then_some(DefinedTwiceHelp::ExtensionHeadClash);
            if list.len() == 1 {
                let key = ExtensionKey::Single {
                    at: first_at,
                    func: first_func,
                };
                self.extension_index.keys.insert((iface, name), key);
                if Some(iface) == iterable && self.signatures[first_func.0].span.in_prelude() {
                    self.extension_index
                        .prelude_iterable_methods
                        .push((name, key));
                }
                let entry = self.extension_index.names.entry(name).or_default();
                Rc::make_mut(entry).insert(iface);
                continue;
            }
            let owner = info.name.name.to_string();
            let first_span = self.signatures[first_func.0].span;
            let first_bound = self.extensions[first_at]
                .iface_target
                .as_ref()
                .expect("interface extension should hold its target bound");
            let first_single = single_binding_head(first_bound);
            let Some((fd, fia, fk, first_head)) = first_single else {
                for &(_, func) in &list[1..] {
                    let span = self.signatures[func.0].span;
                    reports.push(super::defined_twice_help(
                        Definition::Method,
                        &ast::Ident { name, span },
                        Earlier::At {
                            span: first_span,
                            kind: Definition::Method,
                            owner: Some(owner.clone()),
                        },
                        help,
                    ));
                }
                self.extension_index.keys.insert(
                    (iface, name),
                    ExtensionKey::Single {
                        at: first_at,
                        func: first_func,
                    },
                );
                let entry = self.extension_index.names.entry(name).or_default();
                Rc::make_mut(entry).insert(iface);
                continue;
            };
            let mut valid: Vec<(usize, tir::FuncId, BindingHead)> =
                vec![(first_at, first_func, first_head)];
            let mut seen_heads: FxHashMap<BindingHead, Span> = FxHashMap::default();
            seen_heads.insert(first_head, first_span);
            for &(at, func) in &list[1..] {
                let span = self.signatures[func.0].span;
                let bound = self.extensions[at]
                    .iface_target
                    .as_ref()
                    .expect("interface extension should hold its target bound");
                let candidate = single_binding_head(bound);
                let clash_span = match candidate {
                    Some((cd, cia, ck, chead)) => {
                        let mut alpha = AlphaMap::default();
                        if fd == cd
                            && fk == ck
                            && alpha_eq_args(first_bound.args, bound.args, &mut alpha)
                            && alpha_eq_args(fia, cia, &mut alpha)
                        {
                            if let Some(&prev) = seen_heads.get(&chead) {
                                Some(prev)
                            } else {
                                seen_heads.insert(chead, span);
                                valid.push((at, func, chead));
                                None
                            }
                        } else {
                            Some(first_span)
                        }
                    }
                    None => Some(first_span),
                };
                if let Some(earlier) = clash_span {
                    reports.push(super::defined_twice_help(
                        Definition::Method,
                        &ast::Ident { name, span },
                        Earlier::At {
                            span: earlier,
                            kind: Definition::Method,
                            owner: Some(owner.clone()),
                        },
                        help,
                    ));
                }
            }
            if valid.len() == 1 {
                let key = ExtensionKey::Single {
                    at: valid[0].0,
                    func: valid[0].1,
                };
                self.extension_index.keys.insert((iface, name), key);
                if Some(iface) == iterable && self.signatures[valid[0].1.0].span.in_prelude() {
                    self.extension_index
                        .prelude_iterable_methods
                        .push((name, key));
                }
            } else {
                let key = ExtensionKey::ByHead {
                    params: self.extensions[first_at].type_params.len(),
                    iargs: first_bound.args,
                    declarer: fd,
                    declarer_args: fia,
                    assoc: u32::try_from(fk)
                        .expect("an interface should have fewer than 2^32 associated types"),
                };
                self.extension_index.keys.insert((iface, name), key);
                let mut any_prelude = false;
                for (at, func, head) in valid {
                    any_prelude |= self.signatures[func.0].span.in_prelude();
                    self.extension_index
                        .map
                        .insert((iface, name, head), (at, func));
                }
                if Some(iface) == iterable && any_prelude {
                    self.extension_index
                        .prelude_iterable_methods
                        .push((name, key));
                }
            }
            let entry = self.extension_index.names.entry(name).or_default();
            Rc::make_mut(entry).insert(iface);
        }
        self.extension_index.order = order;
        for report in reports {
            self.error(report);
        }
    }

    /// Finds matching `extend I` methods for a receiver of type `ty` and method name `name`.
    /// Probes the smaller side between the receiver's cached interfaces and
    /// `extension_index.names[name]`, then indexes `(InterfaceId, Symbol, BindingHead)` when
    /// multiple extensions share `name`.
    ///
    /// Memoizes results by `(receiver, name)` and transitive receiver conformances on
    /// `Checker.extension_index` for concrete receivers and on `Body.types` for receivers holding
    /// a type parameter. Never caches keys with `holds_infer()`.
    ///
    /// The sixth recorded exception to "A pass is linear in the program" (user, 2026-11-04):
    /// probing the smaller side between receiver interfaces and `extension_names` bounds each
    /// uncached `(receiver, name)` lookup to `min(|receiver_ifaces|, |ext_ifaces|)` probes,
    /// giving `O(S' * sqrt(S))` total probes across the program. The worst input is `sqrt(S)`
    /// types conforming to `sqrt(S)` interfaces with `sqrt(S)` extension methods, guarded by
    /// `EXTENSION_PROBES`.
    #[expect(
        clippy::too_many_lines,
        reason = "checks memo, probes smaller side per head or bound, expands matches, and caches result"
    )]
    pub(super) fn lookup_interface_extension(&mut self, ty: Type, name: Symbol) -> ExtensionLookup {
        let open = ty.holds_infer();
        let has_param = ty.has_param();
        if !open {
            let cached = if has_param {
                self.body.types.extension_memo.get(&(ty, name))
            } else {
                self.extension_index.memo.get(&(ty, name))
            };
            if let Some(hit) = cached {
                return hit.clone();
            }
        }
        let Some(ext_entry) = self.extension_index.names.get(&name).map(Rc::clone) else {
            if !open {
                let target = if has_param {
                    &mut self.body.types.extension_memo
                } else {
                    &mut self.extension_index.memo
                };
                target.insert((ty, name), ExtensionLookup::None);
            }
            return ExtensionLookup::None;
        };
        let mut matched_ifaces: Vec<(InterfaceId, TypeArgs)> = Vec::new();
        let mut seen_matched: FxHashSet<(InterfaceId, TypeArgs)> = FxHashSet::default();
        if let Some(head) = head_of(ty) {
            let head_ifaces = self.cached_head_interfaces(head);
            let exact_ifaces =
                self.cached_exact_receiver_interfaces(ty, &head_ifaces, open, has_param);
            intersect_receiver_interfaces(
                &exact_ifaces,
                &ext_entry,
                &mut matched_ifaces,
                &mut seen_matched,
            );
            let mut matched_direct: Vec<(InterfaceId, usize)> = Vec::new();
            let mut seen_direct_iface: FxHashSet<InterfaceId> = FxHashSet::default();
            let mut collect = |directs: &[InterfaceId]| {
                for &direct_iface in directs {
                    #[cfg(test)]
                    super::EXTENSION_PROBES.set(super::EXTENSION_PROBES.get() + 1);
                    if !seen_direct_iface.insert(direct_iface) {
                        continue;
                    }
                    for &k in self.conformances.generic(direct_iface, head) {
                        #[cfg(test)]
                        super::EXTENSION_PROBES.set(super::EXTENSION_PROBES.get() + 1);
                        matched_direct.push((direct_iface, k));
                    }
                }
            };
            if head_ifaces.generic_order.len() <= ext_entry.order.len() {
                for &iface in &head_ifaces.generic_order {
                    #[cfg(test)]
                    super::EXTENSION_PROBES.set(super::EXTENSION_PROBES.get() + 1);
                    if ext_entry.set.contains(&iface) {
                        collect(&head_ifaces.generic_by_target[&iface]);
                    }
                }
            } else {
                for &iface in &ext_entry.order {
                    #[cfg(test)]
                    super::EXTENSION_PROBES.set(super::EXTENSION_PROBES.get() + 1);
                    if let Some(directs) = head_ifaces.generic_by_target.get(&iface) {
                        collect(directs);
                    }
                }
            }
            let mut roots = Vec::new();
            for (direct_iface, k) in matched_direct {
                let c = self.conformances.get(direct_iface, k);
                if let Some(bound_args) = bind(c.target, c.type_params, ty) {
                    let applied_args = c.args.subst(bound_args.get());
                    if self.record_holds_with(direct_iface, k, bound_args, true) {
                        roots.push((direct_iface, applied_args));
                    }
                }
            }
            for root in roots {
                let interfaces = &self.interfaces;
                let closure = interface_closure(
                    |inherited: InterfaceId| {
                        interfaces[inherited.0]
                            .inherits
                            .iter()
                            .map(|b| (b.interface, b.args))
                    },
                    root,
                    ty,
                    BOUND_CLOSURE_LIMIT,
                    || {},
                );
                for entry in closure {
                    if ext_entry.set.contains(&entry.0) && seen_matched.insert(entry) {
                        matched_ifaces.push(entry);
                    }
                    if entry.0 == self.lang.iterator
                        && self.is_iterator(self.lang.iterator)
                        && self.is_iterable(self.lang.iterable)
                        && !self.is_move_only(ty)
                    {
                        let implied = (self.lang.iterable, TypeArgs::NONE);
                        if ext_entry.set.contains(&implied.0) && seen_matched.insert(implied) {
                            matched_ifaces.push(implied);
                        }
                    }
                }
            }
        } else if matches!(
            ty.kind(),
            TypeKind::Param(..) | TypeKind::Assoc(..) | TypeKind::Any(..)
        ) {
            let receiver_ifaces = self.cached_bound_receiver_interfaces(ty, open);
            intersect_receiver_interfaces(
                &receiver_ifaces,
                &ext_entry,
                &mut matched_ifaces,
                &mut seen_matched,
            );
        }
        let mut hits: Vec<ExtensionHit> = Vec::new();
        for (iface, iargs) in matched_ifaces {
            let key = self.extension_index.keys[&(iface, name)];
            if let Some(hit) = self.match_extension_key(ty, iface, iargs, name, key) {
                hits.push(hit);
            }
        }
        let result = match hits.len() {
            0 => ExtensionLookup::None,
            1 => ExtensionLookup::One(hits[0]),
            _ => ExtensionLookup::Ambiguous(hits),
        };
        if !open {
            let target = if has_param {
                &mut self.body.types.extension_memo
            } else {
                &mut self.extension_index.memo
            };
            target.insert((ty, name), result.clone());
        }
        result
    }

    /// Returns cached transitive interface reachability for nominal `head`, built once per
    /// `Head` across all generic instantiations.
    fn cached_head_interfaces(&mut self, head: Head) -> Rc<HeadInterfaces> {
        if let Some(found) = self.extension_index.head_ifaces.get(&head) {
            return Rc::clone(found);
        }
        let mut built = HeadInterfaces::default();
        let mut seen_order = FxHashSet::default();
        for &direct_iface in self.conformances.interfaces_of(head) {
            #[cfg(test)]
            super::EXTENSION_PROBES.set(super::EXTENSION_PROBES.get() + 1);
            for &k in self.conformances.exact_of(direct_iface, head) {
                #[cfg(test)]
                super::EXTENSION_PROBES.set(super::EXTENSION_PROBES.get() + 1);
                let target_ty = self.conformances.get(direct_iface, k).target;
                built
                    .exact_by_type
                    .entry(target_ty)
                    .or_default()
                    .push((direct_iface, k));
            }
            if !self.conformances.generic(direct_iface, head).is_empty() {
                let mut reachable = Vec::new();
                let mut seen_iface = FxHashSet::default();
                let mut stack = vec![direct_iface];
                while let Some(iface) = stack.pop() {
                    if !seen_iface.insert(iface) {
                        continue;
                    }
                    reachable.push(iface);
                    for b in &self.interfaces[iface.0].inherits {
                        stack.push(b.interface);
                    }
                    if iface == self.lang.iterator
                        && self.is_iterator(self.lang.iterator)
                        && self.is_iterable(self.lang.iterable)
                    {
                        stack.push(self.lang.iterable);
                    }
                }
                for target in reachable {
                    if seen_order.insert(target) {
                        built.generic_order.push(target);
                    }
                    built
                        .generic_by_target
                        .entry(target)
                        .or_default()
                        .push(direct_iface);
                }
            }
        }
        let rc = Rc::new(built);
        self.extension_index
            .head_ifaces
            .insert(head, Rc::clone(&rc));
        rc
    }

    /// Returns cached transitive exact interface conformances for a concrete nominal receiver.
    /// Never caches keys with `holds_infer()`.
    fn cached_exact_receiver_interfaces(
        &mut self,
        ty: Type,
        head_ifaces: &HeadInterfaces,
        open: bool,
        has_param: bool,
    ) -> Rc<ReceiverInterfaces> {
        if !open {
            let cached = if has_param {
                self.body.types.extension_receivers.get(&ty)
            } else {
                self.extension_index.exact_receivers.get(&ty)
            };
            if let Some(found) = cached {
                return Rc::clone(found);
            }
        }
        let mut list = Vec::new();
        let mut seen = FxHashSet::default();
        if let Some(exacts) = head_ifaces.exact_by_type.get(&ty) {
            let interfaces = &self.interfaces;
            for &(direct_iface, k) in exacts {
                let c = self.conformances.get(direct_iface, k);
                let closure = interface_closure(
                    |inherited: InterfaceId| {
                        interfaces[inherited.0]
                            .inherits
                            .iter()
                            .map(|b| (b.interface, b.args))
                    },
                    (direct_iface, c.args),
                    ty,
                    BOUND_CLOSURE_LIMIT,
                    || {},
                );
                for entry in closure {
                    if seen.insert(entry) {
                        list.push(entry);
                    }
                    if entry.0 == self.lang.iterator
                        && self.is_iterator(self.lang.iterator)
                        && self.is_iterable(self.lang.iterable)
                        && !self.is_move_only(ty)
                    {
                        let implied = (self.lang.iterable, TypeArgs::NONE);
                        if seen.insert(implied) {
                            list.push(implied);
                        }
                    }
                }
            }
        }
        let built = Rc::new(ReceiverInterfaces::from_list(list));
        if !open {
            let target = if has_param {
                &mut self.body.types.extension_receivers
            } else {
                &mut self.extension_index.exact_receivers
            };
            target.insert(ty, Rc::clone(&built));
        }
        built
    }

    /// Returns cached transitive interface conformances for a `Param`, `Assoc`, or `Any` receiver.
    /// Never caches keys with `holds_infer()`.
    fn cached_bound_receiver_interfaces(&mut self, ty: Type, open: bool) -> Rc<ReceiverInterfaces> {
        if !open && let Some(found) = self.body.types.extension_receivers.get(&ty) {
            return Rc::clone(found);
        }
        let built = Rc::new(ReceiverInterfaces::from_list(self.interfaces_for(ty)));
        if !open {
            self.body
                .types
                .extension_receivers
                .insert(ty, Rc::clone(&built));
        }
        built
    }

    /// Resolves `assoc_ty` for extension matching.
    fn resolve_extension_assoc(&self, assoc_ty: Type) -> Type {
        if assoc_ty.holds_infer() {
            self.normalize_open(assoc_ty)
        } else {
            self.normalize(assoc_ty)
        }
        .unwrap_or(assoc_ty)
    }

    /// Matches a single `ExtensionKey` against receiver `(ty, iface, iargs)` using partial slots
    /// so `Self` and bound interface arguments substitute before associated-type bindings resolve.
    fn match_extension_key(
        &self,
        ty: Type,
        iface: InterfaceId,
        iargs: TypeArgs,
        name: Symbol,
        key: ExtensionKey,
    ) -> Option<ExtensionHit> {
        let (at, func) = match key {
            ExtensionKey::Single { at, func } => (at, func),
            ExtensionKey::ByHead {
                params,
                iargs: key_iargs,
                declarer,
                declarer_args,
                assoc,
            } => {
                debug_assert_eq!(
                    iargs.get().len(),
                    key_iargs.get().len(),
                    "interface arguments should match the interface parameter count"
                );
                let mut slots = vec![None; params];
                slots[0] = Some(ty);
                let pairs: Vec<(Type, Type)> = key_iargs
                    .get()
                    .iter()
                    .copied()
                    .zip(iargs.get().iter().copied())
                    .collect();
                bind_extension_into(&mut slots, &pairs)?;
                let sub_declarer_args = subst_partial_args(declarer_args, &slots);
                let assoc_ty =
                    Type::intern(TypeKind::Assoc(ty, declarer, sub_declarer_args, assoc));
                let resolved = self.resolve_extension_assoc(assoc_ty);
                let head = binding_head(resolved)?;
                *self.extension_index.map.get(&(iface, name, head))?
            }
        };
        let bound = self.extensions[at].iface_target.as_ref()?;
        let total_params = self.extensions[at].type_params.len();
        debug_assert_eq!(
            bound.args.get().len(),
            iargs.get().len(),
            "extension bound arguments should match the interface parameter count"
        );
        let mut slots = vec![None; total_params];
        slots[0] = Some(ty);
        let arg_pairs: Vec<(Type, Type)> = bound
            .args
            .get()
            .iter()
            .copied()
            .zip(iargs.get().iter().copied())
            .collect();
        bind_extension_into(&mut slots, &arg_pairs)?;
        for eq in bound.bindings.as_deref().into_iter().flatten() {
            let sub_iargs = subst_partial_args(eq.iargs, &slots);
            let assoc_ty = Type::intern(TypeKind::Assoc(
                ty,
                eq.declarer,
                sub_iargs,
                u32::try_from(eq.k)
                    .expect("an interface should have fewer than 2^32 associated types"),
            ));
            let actual = self.resolve_extension_assoc(assoc_ty);
            bind_extension_into(&mut slots, &[(eq.ty, actual)])?;
        }
        let list: Vec<Type> = slots.into_iter().collect::<Option<_>>()?;
        Some(ExtensionHit {
            at,
            func,
            interface: iface,
            iargs,
            stands: TypeArgs::intern(&list),
        })
    }
    /// Reports each method that a class or an enum holds in its body and in plain `extend`
    /// blocks, or in two plain blocks whose targets overlap, by one name, and each plain block's
    /// method named like a field or a variant. They share a namespace; the one that starts last
    /// is the one reported, against the first earlier one that covers a type with it. The
    /// methods of a conformance block are another namespace: the block's. Only the blocks that
    /// hold a method of the name are read, and a block that extends one instantiation meets the
    /// others through a table, so the work follows the methods and not the pairs of blocks, but
    /// for a block with type parameters, which meets each earlier block of the name.
    ///
    /// That is the second recorded exception to "A pass is linear in the program" (user,
    /// 2026-10-25; ruling F9 (d)): `n` plain blocks with parameters that hold a method of one name
    /// make `n` overlap tests for the last, `n²` in all. An index on the whole target would
    /// remove it, and waits until a program needs it.
    pub(super) fn extension_clashes(&mut self) {
        let mut reports = Vec::new();
        for (&(holder, name), list) in &self.extension_methods {
            if matches!(holder, Holder::Interface(_)) {
                continue;
            }
            let owner = self.holder_name(holder).to_string();
            let plain = list
                .iter()
                .filter(|&&(at, _)| self.extensions[at].interface.is_none());
            // Each definition of the name: where it is, its kind, and the target it covers, with
            // its parameters. The body's has none: it covers every instantiation.
            let mut defs: Vec<Def> = self
                .body_definition(holder, name)
                .into_iter()
                .map(|(span, kind)| (span, kind, None))
                .collect();
            defs.extend(plain.map(|&(at, f)| {
                let ext = &self.extensions[at];
                let target = Some((ext.target, ext.type_params.len()));
                (self.signatures[f.0].span, Definition::Method, target)
            }));
            defs.sort_by_key(|(span, ..)| (!span.in_prelude(), span.start()));
            // The first earlier definition, the first of each exact target, and the places of
            // the earlier ones that have parameters.
            let mut exact: FxHashMap<Type, usize> = FxHashMap::default();
            let mut generic: Vec<(usize, Type, usize)> = Vec::new();
            let mut universal = None;
            for (i, &(span, kind, target)) in defs.iter().enumerate() {
                let earlier = match target {
                    None => (i > 0).then_some(0),
                    Some((ty, 0)) => {
                        let overlapping = (generic.iter())
                            .find(|&&(_, other, params)| {
                                overlap(&[ty], 0, &[other], params).is_some()
                            })
                            .map(|&(g, ..)| g);
                        let hits = [universal, exact.get(&ty).copied(), overlapping];
                        hits.into_iter().flatten().min()
                    }
                    // The recorded exception of the doc comment: the block meets every earlier
                    // definition of the name.
                    Some((ty, params)) => (0..i).find(|&g| match defs[g].2 {
                        None => true,
                        Some((other, others)) => overlap(&[ty], params, &[other], others).is_some(),
                    }),
                };
                match target {
                    None => {
                        universal.get_or_insert(i);
                    }
                    Some((ty, 0)) => {
                        exact.entry(ty).or_insert(i);
                    }
                    Some((ty, params)) => generic.push((i, ty, params)),
                }
                if let Some(first) = earlier {
                    let (first_span, first_kind, _) = defs[first];
                    let first = if first_span.in_prelude() && !span.in_prelude() {
                        Earlier::Prelude
                    } else {
                        Earlier::At {
                            span: first_span,
                            kind: first_kind,
                            owner: Some(owner.clone()),
                        }
                    };
                    reports.push(super::defined_twice(
                        kind,
                        &ast::Ident { name, span },
                        first,
                    ));
                }
            }
        }
        for report in reports {
            self.error(report);
        }
    }

    /// The method, field or variant `name` of `holder`'s own declaration, and where its name is.
    fn body_definition(&self, holder: Holder, name: Symbol) -> Option<(Span, Definition)> {
        match holder {
            Holder::Array | Holder::String | Holder::Number(_) | Holder::Interface(_) => None,
            Holder::Struct(s) => {
                let info = &self.structs[s.0];
                match info.methods.get(&name) {
                    Some(&Declared::Known(f)) => {
                        Some((self.signatures[f.0].span, Definition::Method))
                    }
                    _ => info
                        .field(name)
                        .map(|i| (info.fields[i].name.span, Definition::Field)),
                }
            }
            Holder::Enum(e) => {
                let info = &self.enums[e.0];
                match info.methods.get(&name) {
                    Some(&Declared::Known(f)) => {
                        Some((self.signatures[f.0].span, Definition::Method))
                    }
                    _ => info
                        .index
                        .get(&name)
                        .map(|&v| (info.variants[v].name.span, Definition::Variant)),
                }
            }
        }
    }
}

/// The class or enum that `ty` is: what holds its conformances. Only these have any, so the
/// walks of the conformances never meet a built-in type here.
pub(super) fn holder_of(ty: Type) -> Option<Holder> {
    match ty.kind() {
        TypeKind::Struct(id, _) => Some(Holder::Struct(id)),
        TypeKind::Enum(id, _) => Some(Holder::Enum(id)),
        _ => None,
    }
}

/// `holder_of`, or the array or integer type that `ty` is: what holds its methods, which the
/// prelude's `extend` blocks give.
pub(super) fn method_holder(ty: Type) -> Option<Holder> {
    match ty.kind() {
        TypeKind::Array(_) => Some(Holder::Array),
        TypeKind::String => Some(Holder::String),
        TypeKind::Int(i) => Some(Holder::Number(NumberType::Int(i))),
        _ => holder_of(ty),
    }
}

/// Extracts `(declarer, declarer_args, assoc_index, head)` when `bound` carries exactly one
/// associated type binding whose value has a [`BindingHead`].
fn single_binding_head(bound: &Bound) -> Option<(InterfaceId, TypeArgs, usize, BindingHead)> {
    let bindings = bound.bindings.as_deref()?;
    let [eq] = bindings else {
        return None;
    };
    let head = binding_head(eq.ty)?;
    Some((eq.declarer, eq.iargs, eq.k, head))
}

impl Checker<'_> {
    /// Returns whether at least one prelude `extend Iterable` block defines `name`.
    pub(super) fn is_prelude_iterable_method(&self, name: Symbol) -> bool {
        if !self.is_iterable(self.lang.iterable) {
            return false;
        }
        let Some(list) = self
            .extension_methods
            .get(&(Holder::Interface(self.lang.iterable), name))
        else {
            return false;
        };
        list.iter()
            .any(|&(_, func)| self.signatures[func.0].span.in_prelude())
    }

    /// Returns whether every prelude `extend Iterable` block defining `name` binds `Item` to a
    /// concrete number type (`sum`).
    pub(super) fn is_numeric_iterable_method(&self, name: Symbol) -> bool {
        let iterable = self.lang.iterable;
        if !self.is_iterable(iterable) {
            return false;
        }
        let Some(list) = self
            .extension_methods
            .get(&(Holder::Interface(iterable), name))
        else {
            return false;
        };
        let mut found = false;
        for &(at, func) in list {
            if !self.signatures[func.0].span.in_prelude() {
                return false;
            }
            let Some(bound) = self.extensions[at].iface_target.as_ref() else {
                return false;
            };
            let Some(bindings) = bound.bindings.as_deref() else {
                return false;
            };
            let [eq] = bindings else {
                return false;
            };
            if eq.declarer != iterable || eq.k != 0 || !eq.ty.is_number() {
                return false;
            }
            found = true;
        }
        found
    }

    /// Returns the prelude `extend Iterable` method names that apply to `[elem]`.
    pub(super) fn prelude_iterable_names_for_array(&self, elem: Type) -> Vec<&'static str> {
        let iterable = self.lang.iterable;
        if !self.is_iterable(iterable) {
            return Vec::new();
        }
        let elem_head = binding_head(elem);
        let mut out = Vec::new();
        for &(name, key) in &self.extension_index.prelude_iterable_methods {
            #[cfg(test)]
            super::PRELUDE_NAME_STEPS.set(super::PRELUDE_NAME_STEPS.get() + 1);
            match key {
                ExtensionKey::Single { at, func } => {
                    if !self.signatures[func.0].span.in_prelude() {
                        continue;
                    }
                    let bound = self.extensions[at].iface_target.as_ref();
                    let matches = match bound.and_then(|b| b.bindings.as_deref()) {
                        None | Some([]) => true,
                        Some([eq]) if eq.declarer == iterable && eq.k == 0 => {
                            binding_head(eq.ty) == elem_head && elem_head.is_some()
                        }
                        _ => false,
                    };
                    if matches {
                        out.push(name.as_str());
                    }
                }
                ExtensionKey::ByHead {
                    declarer, assoc, ..
                } => {
                    if declarer != iterable || assoc != 0 {
                        continue;
                    }
                    let Some(head) = elem_head else {
                        continue;
                    };
                    if let Some(&(_, func)) = self.extension_index.map.get(&(iterable, name, head))
                        && self.signatures[func.0].span.in_prelude()
                    {
                        out.push(name.as_str());
                    }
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
    use crate::check::test_infer_type;

    /// GIVEN an `ExtensionIndex` with empty `memo` and an entry in `exact_receivers`
    /// WHEN `has_open_key` runs for an open type and a concrete type
    /// THEN it returns `true` for the open type and `false` for the concrete type
    #[test]
    fn has_open_key_should_detect_open_type_in_exact_receivers() {
        let mut open = ExtensionIndex::default();
        open.exact_receivers
            .insert(test_infer_type(0), Rc::new(ReceiverInterfaces::default()));
        assert!(open.has_open_key());

        let mut closed = ExtensionIndex::default();
        closed.exact_receivers.insert(
            Type::intern(TypeKind::Bool),
            Rc::new(ReceiverInterfaces::default()),
        );
        assert!(!closed.has_open_key());
    }
}
