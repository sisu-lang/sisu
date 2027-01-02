//! Checker-facing inference drivers, place normalization, and waiting-check reports.

use rustc_hash::{FxHashMap, FxHashSet};

use super::{
    CandidateMark, LiteralCheck, ObligationId, Snapshot, UnifyStop, Unsettled, UseConflict,
    Waiting, intern_nominal, nominal, nominal_of,
};
#[cfg(test)]
use super::{MASK_PLACE_ASSOC_STEPS, NORMALIZE_PLACE_ALL_STEPS};
use crate::check::reports::Reported;
use crate::check::{Checked, Checker};
use crate::conformance::{BudgetExhausted, ensure_stack};
use crate::diagnostic::{DiagnosticKind, NegatedHelp};
use crate::number::FloatType;
use crate::source::Span;
use crate::tir::{self, ExprKind, Type, TypeArgs, TypeKind};
use crate::types::InferId;

impl Checker<'_> {
    /// Normalizes concrete associated types in `place` whose paired positions across `expr`'s
    /// value leaves hold no open associated type.
    pub(in crate::check) fn normalize_place_for_expr(
        &self,
        place: Type,
        expr: &mut tir::Expr,
        is_nested: bool,
    ) -> Type {
        if !is_nested {
            return self.normalize_place_against(place, expr.ty);
        }
        let mut leaves = Vec::new();
        let mut seen = FxHashSet::default();
        self.collect_nested_leaf_types(expr, &mut leaves, &mut seen);
        if leaves.is_empty() {
            return place;
        }
        self.normalize_place_against_all(place, &leaves)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive ExprKind match without a wildcard arm"
    )]
    fn collect_nested_leaf_types(
        &self,
        expr: &mut tir::Expr,
        out: &mut Vec<Type>,
        seen: &mut FxHashSet<Type>,
    ) {
        ensure_stack(|| match &mut expr.kind {
            ExprKind::If {
                then_block,
                else_block: Some(else_block),
                ..
            }
            | ExprKind::IfSome {
                then_block,
                else_block: Some(else_block),
                ..
            } => {
                if let Some(val) = then_block.value.as_deref_mut() {
                    self.collect_nested_leaf_types(val, out, seen);
                }
                if let Some(val) = else_block.value.as_deref_mut() {
                    self.collect_nested_leaf_types(val, out, seen);
                }
            }
            ExprKind::Match { arms, .. } if !arms.iter().any(|arm| arm.made) => {
                for arm in arms {
                    if let Some(val) = arm.body.value.as_deref_mut() {
                        self.collect_nested_leaf_types(val, out, seen);
                    }
                }
            }
            ExprKind::Block(block) => {
                if let Some(val) = block.value.as_deref_mut() {
                    self.collect_nested_leaf_types(val, out, seen);
                }
            }
            ExprKind::Loop {
                body,
                crossed,
                stashed: false,
                ..
            } => {
                crate::check::parts::loop_break_values(body, *crossed, &mut |val| {
                    self.collect_nested_leaf_types(val, out, seen);
                });
            }
            ExprKind::Dbg { operand, .. } => self.collect_nested_leaf_types(operand, out, seen),
            ExprKind::Wrap(inner) => {
                let mut inner_leaves = Vec::new();
                let mut inner_seen = FxHashSet::default();
                self.collect_nested_leaf_types(inner, &mut inner_leaves, &mut inner_seen);
                for ty in inner_leaves {
                    let wrapped = Type::optional(ty);
                    if seen.insert(wrapped) {
                        out.push(wrapped);
                    }
                }
            }
            ExprKind::ArrayLit(elems) => {
                if elems.is_empty() {
                    let resolved = self.table.resolve(expr.ty);
                    if seen.insert(resolved) {
                        out.push(resolved);
                    }
                    return;
                }
                let mut elem_leaves = Vec::new();
                let mut elem_seen = FxHashSet::default();
                for el in elems {
                    self.collect_nested_leaf_types(el, &mut elem_leaves, &mut elem_seen);
                }
                for ty in elem_leaves {
                    let arr = Type::array(ty);
                    if seen.insert(arr) {
                        out.push(arr);
                    }
                }
            }
            ExprKind::ArrayFill { value, .. } => {
                let mut elem_leaves = Vec::new();
                let mut elem_seen = FxHashSet::default();
                self.collect_nested_leaf_types(value, &mut elem_leaves, &mut elem_seen);
                for ty in elem_leaves {
                    let arr = Type::array(ty);
                    if seen.insert(arr) {
                        out.push(arr);
                    }
                }
            }
            ExprKind::If {
                else_block: None, ..
            }
            | ExprKind::IfSome {
                else_block: None, ..
            }
            | ExprKind::Match { .. }
            | ExprKind::Is { .. }
            | ExprKind::Loop { stashed: true, .. }
            | ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::ByteStr(_)
            | ExprKind::None
            | ExprKind::Unit
            | ExprKind::Local(_)
            | ExprKind::FuncRef { .. }
            | ExprKind::Closure { .. }
            | ExprKind::Call { .. }
            | ExprKind::CallValue { .. }
            | ExprKind::InterfaceCall { .. }
            | ExprKind::Variant { .. }
            | ExprKind::Struct { .. }
            | ExprKind::StructField { .. }
            | ExprKind::ToAny(_)
            | ExprKind::DynCall { .. }
            | ExprKind::Convert { .. }
            | ExprKind::Print { .. }
            | ExprKind::Panic(_)
            | ExprKind::ReadLine
            | ExprKind::MainFailed { .. }
            | ExprKind::TypeName(_)
            | ExprKind::Index { .. }
            | ExprKind::Slice { .. }
            | ExprKind::Len(_)
            | ExprKind::Chars(_)
            | ExprKind::Bytes(_)
            | ExprKind::ToBytes { .. }
            | ExprKind::FromBytes { .. }
            | ExprKind::Words(_)
            | ExprKind::Lines(_)
            | ExprKind::File { .. }
            | ExprKind::FromChars(_)
            | ExprKind::Math { .. }
            | ExprKind::Unary { .. }
            | ExprKind::Move { .. }
            | ExprKind::Pop { .. }
            | ExprKind::Binary { .. }
            | ExprKind::Interpolate { .. }
            | ExprKind::Concat { .. }
            | ExprKind::Compare { .. }
            | ExprKind::Equal { .. }
            | ExprKind::Break { .. }
            | ExprKind::Continue { .. }
            | ExprKind::Return(_)
            | ExprKind::MutCall { .. }
            | ExprKind::Assert { .. } => {
                let resolved = self.table.resolve(expr.ty);
                if seen.insert(resolved) {
                    out.push(resolved);
                }
            }
        });
    }

    fn normalize_place_against_all(&self, place: Type, tys: &[Type]) -> Type {
        if let &[single] = tys {
            return self.normalize_place_against(place, single);
        }
        self.normalize_place_against_all_memo(place, tys, &mut FxHashMap::default())
    }

    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive TypeKind match without a wildcard arm"
    )]
    fn normalize_place_against_all_memo(
        &self,
        place: Type,
        tys: &[Type],
        memo: &mut FxHashMap<(Type, Box<[Type]>), Type>,
    ) -> Type {
        #[cfg(test)]
        NORMALIZE_PLACE_ALL_STEPS.set(NORMALIZE_PLACE_ALL_STEPS.get() + 1);
        if !place.has_assoc() {
            return place;
        }
        let mut resolved = Vec::with_capacity(tys.len());
        let mut seen = FxHashSet::default();
        let mut any_open_assoc = false;
        for &ty in tys {
            let r = self.table.resolve(ty);
            if r.has_assoc() && r.holds_infer() {
                any_open_assoc = true;
            }
            if seen.insert(r) {
                resolved.push(r);
            }
        }
        if !any_open_assoc {
            return self.normalize_open(place).unwrap_or(place);
        }
        let key = (place, resolved.into_boxed_slice());
        if let Some(&cached) = memo.get(&key) {
            return cached;
        }
        let out = ensure_stack(|| match place.kind() {
            TypeKind::Assoc(..) => {
                if key
                    .1
                    .iter()
                    .all(|&ty| crate::check::assoc::open_assoc_to_watch(&self.table, ty).is_none())
                {
                    self.normalize_open(place).unwrap_or(place)
                } else {
                    place
                }
            }
            TypeKind::Optional(p) => {
                let inner_tys: Vec<Type> = key
                    .1
                    .iter()
                    .map(|&ty| {
                        if let TypeKind::Optional(inner) = ty.kind() {
                            inner
                        } else {
                            ty
                        }
                    })
                    .collect();
                Type::optional(self.normalize_place_against_all_memo(p, &inner_tys, memo))
            }
            TypeKind::Array(p) => {
                let mut elem_tys = Vec::new();
                for &ty in &key.1 {
                    if let TypeKind::Array(t) = ty.kind() {
                        elem_tys.push(t);
                    } else if crate::check::assoc::open_assoc_to_watch(&self.table, ty).is_some() {
                        return place;
                    }
                }
                if elem_tys.is_empty() {
                    place
                } else {
                    Type::array(self.normalize_place_against_all_memo(p, &elem_tys, memo))
                }
            }
            TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                let (p_head, p_args) = nominal_of(place);
                let arity = p_args.get().len();
                let mut per_arg: Vec<Vec<Type>> = vec![Vec::new(); arity];
                let mut matched = false;
                for &ty in &key.1 {
                    if let Some((t_head, t_args)) = nominal(ty)
                        && t_head == p_head
                    {
                        matched = true;
                        for (slot, &arg) in per_arg.iter_mut().zip(t_args.get()) {
                            slot.push(arg);
                        }
                    } else if crate::check::assoc::open_assoc_to_watch(&self.table, ty).is_some() {
                        return place;
                    }
                }
                if !matched {
                    return place;
                }
                let mapped: Vec<Type> = p_args
                    .get()
                    .iter()
                    .zip(&per_arg)
                    .map(|(&p, arg_tys)| self.normalize_place_against_all_memo(p, arg_tys, memo))
                    .collect();
                intern_nominal(p_head, TypeArgs::intern(&mapped))
            }
            TypeKind::Function(p_params, p_ret, p_modes) => {
                let arity = p_params.get().len();
                let mut per_arg: Vec<Vec<Type>> = vec![Vec::new(); arity];
                let mut ret_tys = Vec::new();
                let mut matched = false;
                for &ty in &key.1 {
                    if let TypeKind::Function(t_params, t_ret, t_modes) = ty.kind()
                        && t_modes == p_modes
                    {
                        matched = true;
                        for (slot, &arg) in per_arg.iter_mut().zip(t_params.get()) {
                            slot.push(arg);
                        }
                        ret_tys.push(t_ret);
                    } else if crate::check::assoc::open_assoc_to_watch(&self.table, ty).is_some() {
                        return place;
                    }
                }
                if !matched {
                    return place;
                }
                let mapped: Vec<Type> = p_params
                    .get()
                    .iter()
                    .zip(&per_arg)
                    .map(|(&p, arg_tys)| self.normalize_place_against_all_memo(p, arg_tys, memo))
                    .collect();
                let ret = self.normalize_place_against_all_memo(p_ret, &ret_tys, memo);
                Type::intern(TypeKind::Function(TypeArgs::intern(&mapped), ret, p_modes))
            }
            TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Param(..)
            | TypeKind::Infer(_) => place,
        });
        memo.insert(key, out);
        out
    }

    /// Returns the resolved leaf types of an early join argument when at least one leaf holds an
    /// open associated type that must defer through `tied`.
    pub(in crate::check) fn open_assoc_leaves(
        &self,
        value: &mut Checked,
        is_nested: bool,
    ) -> Option<Vec<Type>> {
        match value {
            Ok(expr) if is_nested => {
                let mut leaves = Vec::new();
                let mut seen = FxHashSet::default();
                self.collect_nested_leaf_types(expr, &mut leaves, &mut seen);
                leaves
                    .iter()
                    .any(|&ty| crate::check::assoc::open_assoc_to_watch(&self.table, ty).is_some())
                    .then_some(leaves)
            }
            Ok(expr) => {
                let resolved = self.table.resolve(expr.ty);
                if !resolved.has_assoc() {
                    return None;
                }
                crate::check::assoc::open_assoc_to_watch(&self.table, resolved)
                    .is_some()
                    .then(|| vec![resolved])
            }
            Err(poisoned) => {
                let ty = self.table.resolve(poisoned.ty?);
                crate::check::assoc::open_assoc_to_watch(&self.table, ty)
                    .is_some()
                    .then(|| vec![ty])
            }
        }
    }

    /// Replaces concrete subterms of `place` that align with an open associated type in `tys`
    /// with `Type::assoc_wild()`. Early joins then defer that slot through `tied` without erasing
    /// type parameters or inference variables.
    pub(in crate::check) fn mask_place_for_open_assoc(&self, place: Type, tys: &[Type]) -> Type {
        self.mask_place_for_open_assoc_memo(place, tys, &mut FxHashMap::default())
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive TypeKind match keeps memoized masking together"
    )]
    fn mask_place_for_open_assoc_memo(
        &self,
        place: Type,
        tys: &[Type],
        memo: &mut FxHashMap<(Type, Box<[Type]>), Type>,
    ) -> Type {
        #[cfg(test)]
        MASK_PLACE_ASSOC_STEPS.set(MASK_PLACE_ASSOC_STEPS.get() + 1);
        let mut resolved = Vec::with_capacity(tys.len());
        let mut seen = FxHashSet::default();
        let mut any_open_assoc = false;
        let mut direct_open_assoc = false;
        for &ty in tys {
            let r = self.table.resolve(ty);
            if seen.insert(r) {
                if r.has_assoc() && r.holds_infer() {
                    any_open_assoc = true;
                    if matches!(r.kind(), TypeKind::Assoc(..)) {
                        direct_open_assoc = true;
                    }
                }
                resolved.push(r);
            }
        }
        if !any_open_assoc {
            return place;
        }
        if direct_open_assoc && !place.has_param() && !place.holds_infer() && !place.has_assoc() {
            return Type::assoc_wild();
        }
        let key = (place, resolved.into_boxed_slice());
        if let Some(&cached) = memo.get(&key) {
            return cached;
        }
        let out = ensure_stack(|| match place.kind() {
            TypeKind::Optional(p) => {
                let inner_tys: Vec<Type> = key
                    .1
                    .iter()
                    .map(|&ty| {
                        if let TypeKind::Optional(inner) = ty.kind() {
                            inner
                        } else {
                            ty
                        }
                    })
                    .collect();
                Type::optional(self.mask_place_for_open_assoc_memo(p, &inner_tys, memo))
            }
            TypeKind::Array(p) => {
                let mut elem_tys = Vec::new();
                for &ty in &key.1 {
                    if let TypeKind::Array(t) = ty.kind() {
                        elem_tys.push(t);
                    }
                }
                if elem_tys.is_empty() {
                    place
                } else {
                    Type::array(self.mask_place_for_open_assoc_memo(p, &elem_tys, memo))
                }
            }
            TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                let (p_head, p_args) = nominal_of(place);
                let arity = p_args.get().len();
                let mut per_arg: Vec<Vec<Type>> = vec![Vec::new(); arity];
                let mut matched = false;
                for &ty in &key.1 {
                    if let Some((t_head, t_args)) = nominal(ty)
                        && t_head == p_head
                    {
                        matched = true;
                        for (slot, &arg) in per_arg.iter_mut().zip(t_args.get()) {
                            slot.push(arg);
                        }
                    }
                }
                if !matched {
                    return place;
                }
                let mapped: Vec<Type> = p_args
                    .get()
                    .iter()
                    .zip(&per_arg)
                    .map(|(&p, arg_tys)| self.mask_place_for_open_assoc_memo(p, arg_tys, memo))
                    .collect();
                intern_nominal(p_head, TypeArgs::intern(&mapped))
            }
            TypeKind::Function(p_params, p_ret, p_modes) => {
                let arity = p_params.get().len();
                let mut per_arg: Vec<Vec<Type>> = vec![Vec::new(); arity];
                let mut ret_tys = Vec::new();
                let mut matched = false;
                for &ty in &key.1 {
                    if let TypeKind::Function(t_params, t_ret, t_modes) = ty.kind()
                        && t_modes == p_modes
                    {
                        matched = true;
                        for (slot, &arg) in per_arg.iter_mut().zip(t_params.get()) {
                            slot.push(arg);
                        }
                        ret_tys.push(t_ret);
                    }
                }
                if !matched {
                    return place;
                }
                let mapped: Vec<Type> = p_params
                    .get()
                    .iter()
                    .zip(&per_arg)
                    .map(|(&p, arg_tys)| self.mask_place_for_open_assoc_memo(p, arg_tys, memo))
                    .collect();
                let ret = self.mask_place_for_open_assoc_memo(p_ret, &ret_tys, memo);
                Type::intern(TypeKind::Function(TypeArgs::intern(&mapped), ret, p_modes))
            }
            TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Param(..)
            | TypeKind::Infer(_)
            | TypeKind::Assoc(..) => place,
        });
        memo.insert(key, out);
        out
    }

    /// Normalizes concrete associated types in `place` whose paired positions in `ty` hold no
    /// open associated type, leaving positions paired with open associated types un-normalized.
    pub(in crate::check) fn normalize_place_against(&self, place: Type, ty: Type) -> Type {
        let ty = self.table.resolve(ty);
        if !ty.has_assoc() || !ty.holds_infer() {
            return self.normalize_open(place).unwrap_or(place);
        }
        self.normalize_place_pair(place, ty, &mut FxHashMap::default())
    }

    fn normalize_place_pair(
        &self,
        place: Type,
        ty: Type,
        memo: &mut FxHashMap<(Type, Type), Type>,
    ) -> Type {
        if !place.has_assoc() {
            return place;
        }
        let ty = self.table.resolve(ty);
        if !ty.has_assoc() || !ty.holds_infer() {
            return self.normalize_open(place).unwrap_or(place);
        }
        if let Some(&done) = memo.get(&(place, ty)) {
            return done;
        }
        let out = ensure_stack(|| {
            let pair_args =
                |p_args: TypeArgs, t_args: TypeArgs, memo: &mut FxHashMap<(Type, Type), Type>| {
                    let mapped: Vec<Type> = p_args
                        .get()
                        .iter()
                        .zip(t_args.get())
                        .map(|(&p, &t)| self.normalize_place_pair(p, t, memo))
                        .collect();
                    TypeArgs::intern(&mapped)
                };
            match place.kind() {
                TypeKind::Assoc(..) => {
                    if crate::check::assoc::open_assoc_to_watch(&self.table, ty).is_none() {
                        self.normalize_open(place).unwrap_or(place)
                    } else {
                        place
                    }
                }
                TypeKind::Optional(p) => {
                    let t = if let TypeKind::Optional(inner) = ty.kind() {
                        inner
                    } else {
                        ty
                    };
                    Type::optional(self.normalize_place_pair(p, t, memo))
                }
                TypeKind::Array(p) => {
                    if let TypeKind::Array(t) = ty.kind() {
                        Type::array(self.normalize_place_pair(p, t, memo))
                    } else {
                        place
                    }
                }
                TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                    let (p_head, p_args) = nominal_of(place);
                    if let Some((t_head, t_args)) = nominal(ty)
                        && p_head == t_head
                    {
                        intern_nominal(p_head, pair_args(p_args, t_args, memo))
                    } else {
                        place
                    }
                }
                TypeKind::Function(p_params, p_ret, p_modes) => {
                    if let TypeKind::Function(t_params, t_ret, t_modes) = ty.kind()
                        && p_modes == t_modes
                    {
                        Type::intern(TypeKind::Function(
                            pair_args(p_params, t_params, memo),
                            self.normalize_place_pair(p_ret, t_ret, memo),
                            p_modes,
                        ))
                    } else {
                        place
                    }
                }
                TypeKind::Int(_)
                | TypeKind::Float(_)
                | TypeKind::Bool
                | TypeKind::Char
                | TypeKind::String
                | TypeKind::Unit
                | TypeKind::Never
                | TypeKind::Param(..)
                | TypeKind::Infer(_) => place,
            }
        });
        memo.insert((place, ty), out);
        out
    }

    /// Reports the check that was waiting, which `ty` has answered. It is a literal that does not
    /// fit (E0040, E0042 or E0104, as `integer` reports it for a literal whose type is known). Or
    /// it is a bound of a call's decided type parameter that `ty` does not meet.
    pub(in crate::check) fn report_waiting(&mut self, waiting: Waiting) {
        let (check, ty, use_at) = match waiting {
            Waiting::Literal { check, ty, use_at } => (check, ty, use_at),
            Waiting::Negation { at, ty, use_at } => {
                if let Some(int) = ty.int_type()
                    && !int.is_signed()
                {
                    self.error(DiagnosticKind::NegatedU8 {
                        ty: int.name(),
                        max: int.max(),
                        at,
                        help: NegatedHelp::None,
                        use_at,
                    });
                }
                return;
            }
            Waiting::FloatLiteral {
                span,
                f32_bits,
                ty,
                use_at,
            } => {
                if ty == Type::F32 && !f32::from_bits(f32_bits).is_finite() {
                    self.error(DiagnosticKind::FloatOutOfRange {
                        ty: "f32",
                        at: span,
                        use_at,
                    });
                }
                return;
            }
            Waiting::Obligation { id, .. } => {
                self.report_obligation(id);
                return;
            }
        };
        let LiteralCheck {
            span,
            literal,
            value,
            negative,
        } = check;
        if let Some(int) = ty.int_type() {
            if negative.is_some() && !int.is_signed() {
                self.error(DiagnosticKind::NegatedU8 {
                    ty: int.name(),
                    max: int.max(),
                    at: span,
                    help: NegatedHelp::Range,
                    use_at,
                });
            } else if !int.contains(value) {
                let extra_help = Self::integer_fit_help(
                    self.source.text(literal),
                    int,
                    value,
                    negative.is_some(),
                    false,
                );
                self.error(DiagnosticKind::IntegerDoesNotFit {
                    text: self.literal_text(literal, negative),
                    ty: int.name(),
                    min: int.min(),
                    max: int.max(),
                    signed: int.is_signed(),
                    at: span,
                    use_at,
                    extra_help,
                });
            }
        } else if let Some(float) = ty.float_type()
            && !float.holds_value_exactly(value)
        {
            let mag = value.unsigned_abs();
            #[expect(
                clippy::cast_precision_loss,
                reason = "the nearest float value is what the diagnostic prints"
            )]
            let nearest = match float {
                FloatType::F32 => format!("{:?}", mag as f32),
                FloatType::F64 => format!("{:?}", mag as f64),
            };
            // E0104 and its fix stand at the digits token without `-`, so `nearest` has no sign.
            self.error(DiagnosticKind::NotExactlyF64 {
                text: self.source.text(literal).to_string(),
                nearest,
                ty: float.name(),
                at: literal,
            });
        }
    }

    /// Checks the deferred obligation `id` once its watched type has settled.
    fn report_obligation(&mut self, id: ObligationId) {
        let entry = &self.table_state.obligations[id.0];
        let obligation = match entry {
            crate::check::generic::DeferredCheck::Bound(obligation) => obligation,
            crate::check::generic::DeferredCheck::Copy(copy) => {
                if copy.call.is_some_and(|call| self.table.settled(call)) {
                    return;
                }
                let (at, on, kind) = (copy.at, copy.on, copy.kind.clone());
                let ty = self.resolved(on);
                debug_assert!(
                    !ty.holds_infer(),
                    "a woken `Copy` obligation should be concrete"
                );
                if self.is_move_only(ty) {
                    self.error(DiagnosticKind::MoveOnlyNeedsCopy {
                        ty: self.type_name(ty),
                        at,
                        reason: kind.into_reason(),
                    });
                }
                return;
            }
            crate::check::generic::DeferredCheck::Display(display) => {
                let (at, on) = (display.at, display.on);
                let ty = self.resolved(on);
                debug_assert!(
                    !ty.holds_infer(),
                    "a woken `Display` obligation should be concrete"
                );
                self.check_display(ty, at);
                return;
            }
            crate::check::generic::DeferredCheck::MutArg(_) => {
                self.report_mut_arg(id);
                return;
            }
            crate::check::generic::DeferredCheck::TiedArg(_) => {
                self.report_tied_arg(id);
                return;
            }
            crate::check::generic::DeferredCheck::BinaryOp(_) => {
                self.report_binary_op(id);
                return;
            }
            crate::check::generic::DeferredCheck::Compare(_) => {
                self.report_compare(id);
                return;
            }
            crate::check::generic::DeferredCheck::Equal(_) => {
                self.report_equal(id);
                return;
            }
            crate::check::generic::DeferredCheck::Join(_) => {
                self.report_deferred_join(id);
                return;
            }
        };
        if obligation.call.is_some_and(|call| self.table.settled(call)) {
            return;
        }
        #[cfg(test)]
        crate::check::interface::BOUND_OBLIGATION_STEPS
            .set(crate::check::interface::BOUND_OBLIGATION_STEPS.get() + 1);
        let bound = obligation.bound.clone();
        let (at, on, need_method, implied) = (
            obligation.at,
            obligation.on,
            obligation.need_method,
            obligation.implied,
        );
        if let Some((next_idx, open)) =
            self.first_open_applied_arg(&bound, obligation.arg_cursor.get())
        {
            obligation.arg_cursor.set(next_idx);
            self.watch_obligation(open, id);
            return;
        }
        let ty = self.resolved(on);
        let need = need_method.map(|method| self.block_need(method.as_str(), ty));
        // A bound that fails is reported here; the call keeps its type.
        let _ = self.check_applied_bound(at, ty, &bound, need, implied);
    }

    /// Checks each obligation that still waits when the function ends, with each open `Int` as
    /// `i64`, as `write_back` gives it. An obligation whose parameter is still open is checked
    /// at its call (see `broken_member`), and an open `Any` reports E0050.
    pub(in crate::check) fn report_left_waiting(&mut self) {
        let mut deferred_joins: Vec<(Type, Vec<Type>)> = Vec::new();
        let mut non_local_teardown: Vec<Type> = Vec::new();
        for id in self.table.left_waiting() {
            let entry = &self.table_state.obligations[id.0];
            let obligation = match entry {
                crate::check::generic::DeferredCheck::Bound(obligation) => obligation,
                crate::check::generic::DeferredCheck::Copy(copy) => {
                    let stale = copy.call.is_some_and(|call| self.table.settled(call));
                    let ty = self.table.default_open(copy.on);
                    if !stale
                        && !ty.holds_infer()
                        && !self.table.reported_open(copy.on)
                        && self.is_move_only(ty)
                    {
                        let (at, kind) = (copy.at, copy.kind.clone());
                        self.error(DiagnosticKind::MoveOnlyNeedsCopy {
                            ty: self.type_name(ty),
                            at,
                            reason: kind.into_reason(),
                        });
                    }
                    continue;
                }
                crate::check::generic::DeferredCheck::Display(display) => {
                    let ty = self.table.default_open(display.on);
                    if !ty.holds_infer() && !self.table.reported_open(display.on) {
                        let at = display.at;
                        self.check_display(ty, at);
                    }
                    continue;
                }
                crate::check::generic::DeferredCheck::MutArg(_)
                | crate::check::generic::DeferredCheck::TiedArg(_)
                | crate::check::generic::DeferredCheck::BinaryOp(_)
                | crate::check::generic::DeferredCheck::Compare(_)
                | crate::check::generic::DeferredCheck::Equal(_) => {
                    let (_, tys) = entry
                        .deferred_types()
                        .expect("these five deferred checks should carry watched types");
                    non_local_teardown.extend_from_slice(tys);
                    continue;
                }
                crate::check::generic::DeferredCheck::Join(entry) => {
                    deferred_joins.push((entry.result_ty, entry.tys.clone()));
                    continue;
                }
            };
            let (at, bound, need_method, implied) = (
                obligation.at,
                &obligation.bound,
                obligation.need_method,
                obligation.implied,
            );
            let stale = obligation.call.is_some_and(|call| self.table.settled(call));
            let ty = self.table.default_open(obligation.on);
            if stale || ty.holds_infer() || self.table.reported_open(obligation.on) {
                continue;
            }
            let ty = self.normalize_concrete(ty);
            let Some(resolved_bound) = self.default_applied_bound(bound) else {
                continue;
            };
            let need = need_method.map(|method| self.block_need(method.as_str(), ty));
            let _ = self.check_applied_bound(at, ty, &resolved_bound, need, implied);
        }
        // Pass 1 suppresses cascades for joins whose watched types already failed. All teardown
        // poisoning (`non_local_teardown` and `poison_deferred_join`) runs after Pass 1, so
        // sibling deferred checks and un-errored joins cannot poison user locals.
        let mut remaining = Vec::new();
        for (result_ty, tys) in deferred_joins {
            if self.table.slice_reported_open(&tys) {
                self.table.poison(result_ty);
                non_local_teardown.extend(tys);
            } else {
                remaining.push((result_ty, tys));
            }
        }
        // Pass 2 tears down un-errored joins and non-local watched types without poisoning user
        // locals.
        for (result_ty, tys) in remaining {
            self.table.poison_deferred_join(result_ty);
            non_local_teardown.extend(tys);
        }
        for ty in non_local_teardown {
            self.table.poison_non_local(ty);
        }
    }

    /// Drains ready waiting checks iteratively so long deferred chains keep O(1) stack depth.
    pub(in crate::check) fn drain_waiting(&mut self, ready: Vec<Waiting>) {
        if ready.is_empty() {
            return;
        }
        if self.table_state.draining_waiting {
            self.table_state.pending_waiting.extend(ready);
            return;
        }
        self.table_state.draining_waiting = true;
        self.table_state.pending_waiting.extend(ready);
        while let Some(waiting) = self.table_state.pending_waiting.pop_front() {
            self.report_waiting(waiting);
        }
        self.table_state.draining_waiting = false;
    }

    /// Commits each open `Kind::Int` or `Kind::Integer` root to `i64`, and each `Kind::Float` to
    /// `f64`.
    pub(in crate::check) fn commit_default_ints(&mut self, ty: Type) -> bool {
        let resolved = self.table.resolve(ty);
        let roots = self.table.open_roots(resolved);
        self.commit_default_int_roots(&roots)
    }

    /// Commits each listed open `Kind::Int`, `Kind::Integer`, or `Kind::Float` root to its default
    /// numeric type (`i64` or `f64`).
    pub(in crate::check) fn commit_default_int_roots(&mut self, roots: &[u32]) -> bool {
        let mut bound = false;
        for &root in roots {
            if let Some(default_ty) = self.table.default_numeric_ty(root) {
                let var = Type::intern(TypeKind::Infer(InferId(root)));
                if self.unify(var, default_ty) {
                    bound = true;
                }
            }
        }
        bound
    }

    /// Makes `a` and `b` one type, if the table lets it, and reports each check that was waiting
    /// for a type that this gave. With `keep`, the only place that reads the checks that the
    /// table gives back.
    pub(in crate::check) fn unify(&mut self, a: Type, b: Type) -> bool {
        self.unify_use(a, b, Span::new(0, 0)).is_ok()
    }

    /// Speculatively tests whether `a` and `b` unify within `budget`, then rolls back. Returns
    /// `None` when `budget` runs out.
    pub(in crate::check) fn try_unify_speculative(
        &mut self,
        a: Type,
        b: Type,
        budget: &mut usize,
    ) -> Option<bool> {
        self.table.unify_speculative(
            a,
            b,
            budget,
            |ty, budget| {
                crate::check::assoc::normalize_unify_budgeted(
                    &self.conformances,
                    &self.interfaces,
                    &self.body.types.bounds,
                    &self.loops,
                    ty,
                    budget,
                )
                .map_err(|BudgetExhausted| UnifyStop::Budget)
            },
            |base, iface, args| {
                crate::check::assoc::assoc_may_normalize_open(&self.conformances, base, iface, args)
            },
        )
    }

    /// `unify` for a settling use at `at`: reports waiting checks on success, or returns the
    /// `UseConflict` when a variable disagreed with a type.
    pub(in crate::check) fn unify_use(
        &mut self,
        a: Type,
        b: Type,
        at: Span,
    ) -> Result<(), Option<UseConflict>> {
        let ready = self.table.unify_use_with(
            a,
            b,
            at,
            |ty| {
                crate::check::assoc::normalize_unify_with(
                    &self.conformances,
                    &self.interfaces,
                    &self.body.types.bounds,
                    &self.loops,
                    ty,
                )
            },
            |base, iface, args| {
                crate::check::assoc::assoc_may_normalize_open(&self.conformances, base, iface, args)
            },
        )?;
        self.drain_waiting(ready);
        Ok(())
    }

    /// `unify` for a settling use at `at`, unless a bound that waited for a type that this gives
    /// fails: then it binds nothing. The value that converts then wraps (unify before wrap, within
    /// the bounds).
    pub(in crate::check) fn unify_within_bounds_at(&mut self, a: Type, b: Type, at: Span) -> bool {
        let snapshot = self.table.snapshot();
        if self
            .table
            .unify_use_with(
                a,
                b,
                at,
                |ty| {
                    crate::check::assoc::normalize_unify_with(
                        &self.conformances,
                        &self.interfaces,
                        &self.body.types.bounds,
                        &self.loops,
                        ty,
                    )
                },
                |base, iface, args| {
                    crate::check::assoc::assoc_may_normalize_open(
                        &self.conformances,
                        base,
                        iface,
                        args,
                    )
                },
            )
            .is_err()
            || !self.ready_bounds_hold(snapshot)
        {
            self.table.rollback(snapshot);
            return false;
        }
        self.keep_snapshot(snapshot);
        true
    }

    /// Paired snapshot of `self.table` and `self.body.hints.candidate_bounds` for speculative
    /// candidate checks that can reach `open_wrap_if_needed`.
    pub(in crate::check) fn candidate_snapshot(&self) -> CandidateMark {
        CandidateMark {
            table: self.table.snapshot(),
            bounds: self.body.hints.candidate_bounds.len(),
        }
    }

    /// Keeps table bindings from `mark` while dropping speculative `candidate_bounds` pushed since.
    pub(in crate::check) fn keep_candidate(&mut self, mark: CandidateMark) {
        self.keep_snapshot(mark.table);
        self.body.hints.candidate_bounds.truncate(mark.bounds);
    }

    /// Rolls back both `self.table` and `self.body.hints.candidate_bounds` to `mark`.
    pub(in crate::check) fn rollback_candidate(&mut self, mark: CandidateMark) {
        self.table.rollback(mark.table);
        self.body.hints.candidate_bounds.truncate(mark.bounds);
    }

    /// Whether each bound that became ready since `snapshot`, which is open, holds. It reports
    /// nothing: the bound reports when the snapshot is kept.
    pub(in crate::check) fn ready_bounds_hold(&mut self, snapshot: Snapshot) -> bool {
        (self.table.ready_since(snapshot).into_iter()).all(|waiting| match waiting {
            Waiting::Obligation { id, .. } => !self.obligation_breaks(id),
            Waiting::Literal { .. } | Waiting::Negation { .. } | Waiting::FloatLiteral { .. } => {
                true
            }
        })
    }

    /// Whether the bound of the obligation `id` is known to fail now, as `report_obligation` would
    /// report it. A bound of a call whose open form settled is stale: it holds.
    fn obligation_breaks(&mut self, id: ObligationId) -> bool {
        let entry = &self.table_state.obligations[id.0];
        let obligation = match entry {
            crate::check::generic::DeferredCheck::Bound(obligation) => obligation,
            crate::check::generic::DeferredCheck::Copy(copy) => {
                if copy.call.is_some_and(|call| self.table.settled(call)) {
                    return false;
                }
                let ty = self.resolved(copy.on);
                debug_assert!(!ty.holds_infer(), "ready copy obligation should be closed");
                return self.is_move_only(ty);
            }
            crate::check::generic::DeferredCheck::Display(display) => {
                let ty = self.resolved(display.on);
                debug_assert!(
                    !ty.holds_infer(),
                    "ready display obligation should be closed"
                );
                return !self.conforms(ty, self.lang.display, TypeArgs::NONE);
            }
            crate::check::generic::DeferredCheck::MutArg(_)
            | crate::check::generic::DeferredCheck::TiedArg(_)
            | crate::check::generic::DeferredCheck::BinaryOp(_)
            | crate::check::generic::DeferredCheck::Compare(_)
            | crate::check::generic::DeferredCheck::Equal(_)
            | crate::check::generic::DeferredCheck::Join(_) => return false,
        };
        if obligation.call.is_some_and(|call| self.table.settled(call)) {
            return false;
        }
        let (on, bound, arg_cursor) = (
            obligation.on,
            obligation.bound.clone(),
            obligation.arg_cursor.get(),
        );
        self.bound_breaks_applied(on, &bound, arg_cursor)
    }

    /// Ends the snapshot `to`, keeps what happened since, and reports each check that became ready
    /// if no outer snapshot is open.
    pub(in crate::check) fn keep_snapshot(&mut self, to: Snapshot) {
        let ready = self.table.keep(to);
        self.drain_waiting(ready);
    }

    /// Reports E0050 at the origin of an `Any` variable that no type reached, or E0199 for an
    /// unconstrained closure parameter.
    pub(in crate::check) fn report_unsettled(&mut self, unsettled: Unsettled) -> Reported {
        if let Some(&name) = self.table_state.closure_params.get(&unsettled.origin) {
            return self.error(DiagnosticKind::ClosureParamType {
                name: name.to_string(),
                at: unsettled.origin,
            });
        }
        match unsettled.literal {
            Some(literal) => self.report_uninferred(literal, unsettled.origin),
            None => self.error(DiagnosticKind::CannotInferAtUse {
                expr: self.source.quote(unsettled.origin),
                local: None,
                help: None,
                fix: None,
                at: unsettled.origin,
            }),
        }
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use crate::ast::ParamMode;
    use crate::check::infer::Kind;
    use crate::source::Span;
    use crate::tir::InterfaceId;
    use crate::types::{Type, TypeArgs, TypeKind};

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "place-assoc helper edges share one checker fixture and interned types"
    )]
    fn place_assoc_helpers_should_handle_arrays_nominals_functions_and_memo_edges() {
        let src = "\
interface I { type Item }
struct K {}
struct Box<T> { v: T }
struct Pair<A, B> { a: A; b: B }
enum Wrap<T> { One(T) }
extend K: I { type Item = bool }
";
        crate::check::tests::joins::with_params(
            src,
            "_b: Box<i64>, _p: Pair<i64, bool>, _w: Wrap<i64>, _k: K",
            |checker, params| {
                let TypeKind::Struct(s_box, _) = params[0].kind() else {
                    unreachable!("first param should be Box");
                };
                let TypeKind::Struct(s_pair, _) = params[1].kind() else {
                    unreachable!("second param should be Pair");
                };
                let TypeKind::Enum(e_wrap, _) = params[2].kind() else {
                    unreachable!("third param should be Wrap");
                };
                let k_ty = params[3];
                let iface = checker
                    .interfaces
                    .iter()
                    .enumerate()
                    .find_map(|(idx, info)| {
                        (info.name.name.as_str() == "I").then_some(InterfaceId(idx))
                    })
                    .expect("interface I should be registered");
                let at = Span::new(0, 1);

                let v_open = checker.table.fresh(Kind::Any, at);
                let open_assoc = Type::intern(TypeKind::Assoc(v_open, iface, TypeArgs::NONE, 0));
                let closed_assoc = Type::intern(TypeKind::Assoc(k_ty, iface, TypeArgs::NONE, 0));
                let mk_struct =
                    |id, args: &[Type]| Type::intern(TypeKind::Struct(id, TypeArgs::intern(args)));
                let mk_enum =
                    |args: &[Type]| Type::intern(TypeKind::Enum(e_wrap, TypeArgs::intern(args)));
                let mk_fn = |params: &[Type], ret: Type, modes: &[ParamMode]| {
                    Type::function(params, ret, modes)
                };
                // Holds a closed assoc AND a separate open infer var: `has_assoc && holds_infer`
                // is true, while `open_assoc_to_watch` is `None`.
                let pair_mixed = mk_struct(s_pair, &[closed_assoc, v_open]);

                // 1. `normalize_place_against_all` (2-element slices enter `_memo`):
                // Assoc, Optional, Array, Struct/Enum, Function (matching, mismatching
                // head/modes/arity, open_assoc bailout, empty match).
                assert_eq!(
                    checker.normalize_place_against_all(closed_assoc, &[open_assoc, Type::I64]),
                    closed_assoc
                );
                assert_eq!(
                    checker.normalize_place_against_all(closed_assoc, &[pair_mixed, Type::I64]),
                    Type::BOOL
                );
                let arr_place = Type::array(closed_assoc);
                assert_eq!(
                    checker.normalize_place_against_all(
                        arr_place,
                        &[Type::array(open_assoc), Type::I64]
                    ),
                    Type::array(closed_assoc)
                );
                assert_eq!(
                    checker.normalize_place_against_all(arr_place, &[open_assoc, Type::I64]),
                    arr_place
                );
                assert_eq!(
                    checker.normalize_place_against_all(arr_place, &[pair_mixed, Type::I64]),
                    arr_place
                );

                let box_place = mk_struct(s_box, &[closed_assoc]);
                assert_eq!(
                    checker.normalize_place_against_all(
                        box_place,
                        &[mk_struct(s_box, &[open_assoc]), Type::I64]
                    ),
                    box_place
                );
                assert_eq!(
                    checker.normalize_place_against_all(box_place, &[open_assoc, Type::I64]),
                    box_place
                );
                assert_eq!(
                    checker.normalize_place_against_all(box_place, &[pair_mixed, Type::I64]),
                    box_place
                );
                assert_eq!(
                    checker.normalize_place_against_all(
                        box_place,
                        &[mk_struct(s_pair, &[open_assoc, Type::I64]), Type::I64]
                    ),
                    box_place
                );
                assert_eq!(
                    checker.normalize_place_against_all(
                        box_place,
                        &[mk_enum(&[open_assoc]), Type::I64]
                    ),
                    box_place
                );

                let fn_place = mk_fn(&[closed_assoc], closed_assoc, &[ParamMode::Plain]);
                let fn_open = mk_fn(&[open_assoc], Type::I64, &[ParamMode::Plain]);
                let fn_mut = mk_fn(&[open_assoc], Type::I64, &[ParamMode::Mut]);
                let fn_two = mk_fn(
                    &[open_assoc, Type::I64],
                    Type::I64,
                    &[ParamMode::Plain, ParamMode::Plain],
                );
                assert_eq!(
                    checker.normalize_place_against_all(fn_place, &[fn_open, Type::I64]),
                    mk_fn(&[closed_assoc], Type::BOOL, &[ParamMode::Plain])
                );
                assert_eq!(
                    checker.normalize_place_against_all(fn_place, &[open_assoc, Type::I64]),
                    fn_place
                );
                assert_eq!(
                    checker.normalize_place_against_all(fn_place, &[pair_mixed, Type::I64]),
                    fn_place
                );
                assert_eq!(
                    checker.normalize_place_against_all(fn_place, &[fn_mut, Type::I64]),
                    fn_place
                );
                assert_eq!(
                    checker.normalize_place_against_all(fn_place, &[fn_two, Type::I64]),
                    fn_place
                );
                assert_eq!(
                    checker.normalize_place_against_all(
                        fn_place,
                        &[Type::array(open_assoc), Type::I64]
                    ),
                    fn_place
                );

                // 2. `mask_place_for_open_assoc`: Struct/Enum head mismatches, Function modes.
                let box_i64 = mk_struct(s_box, &[Type::I64]);
                assert_eq!(
                    checker.mask_place_for_open_assoc(box_i64, &[mk_struct(s_box, &[open_assoc])]),
                    mk_struct(s_box, &[Type::assoc_wild()])
                );
                assert_eq!(
                    checker.mask_place_for_open_assoc(
                        box_i64,
                        &[mk_struct(s_pair, &[open_assoc, Type::I64])]
                    ),
                    box_i64
                );
                let fn_i64 = mk_fn(&[Type::I64], Type::I64, &[ParamMode::Plain]);
                assert_eq!(
                    checker.mask_place_for_open_assoc(fn_i64, &[fn_open]),
                    mk_fn(&[Type::assoc_wild()], Type::I64, &[ParamMode::Plain])
                );
                assert_eq!(checker.mask_place_for_open_assoc(fn_i64, &[fn_mut]), fn_i64);
                assert_eq!(checker.mask_place_for_open_assoc(fn_i64, &[fn_two]), fn_i64);
                assert_eq!(
                    checker.mask_place_for_open_assoc(fn_i64, &[Type::array(open_assoc)]),
                    fn_i64
                );

                // 3. `normalize_place_against`: direct pair, closed assoc, mixed non-open-assoc,
                // memo hit, non-open-assoc child, Array/Struct/Function matching and mismatching.
                assert_eq!(
                    checker.normalize_place_against(closed_assoc, Type::I64),
                    Type::BOOL
                );
                assert_eq!(
                    checker.normalize_place_against(closed_assoc, closed_assoc),
                    Type::BOOL
                );
                assert_eq!(
                    checker.normalize_place_against(closed_assoc, open_assoc),
                    closed_assoc
                );
                assert_eq!(
                    checker.normalize_place_against(closed_assoc, pair_mixed),
                    Type::BOOL
                );
                let pair_same = mk_struct(s_pair, &[closed_assoc, closed_assoc]);
                let pair_open = mk_struct(s_pair, &[open_assoc, open_assoc]);
                assert_eq!(
                    checker.normalize_place_against(pair_same, pair_open),
                    pair_same
                );
                let pair_half = mk_struct(s_pair, &[open_assoc, closed_assoc]);
                assert_eq!(
                    checker.normalize_place_against(pair_same, pair_half),
                    mk_struct(s_pair, &[closed_assoc, Type::BOOL])
                );
                assert_eq!(
                    checker.normalize_place_against(arr_place, mk_struct(s_box, &[open_assoc])),
                    arr_place
                );
                assert_eq!(
                    checker.normalize_place_against(
                        box_place,
                        mk_struct(s_pair, &[open_assoc, Type::I64])
                    ),
                    box_place
                );
                assert_eq!(
                    checker.normalize_place_against(box_place, Type::array(open_assoc)),
                    box_place
                );
                assert_eq!(
                    checker.normalize_place_against(fn_place, fn_open),
                    mk_fn(&[closed_assoc], Type::BOOL, &[ParamMode::Plain])
                );
                assert_eq!(checker.normalize_place_against(fn_place, fn_mut), fn_place);
                assert_eq!(checker.normalize_place_against(fn_place, fn_two), fn_place);
                assert_eq!(
                    checker.normalize_place_against(fn_place, Type::array(open_assoc)),
                    fn_place
                );
            },
        );
    }
}
