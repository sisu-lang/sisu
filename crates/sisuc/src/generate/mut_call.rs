//! The `mut` call rule (S21): a statement that passes places to the `mut` parameters of a
//! generated function or method, or swaps a place with `exchange`. A place is one of these:
//! - a local, or an element of an array local;
//! - a `mut` field of a class object that a local holds, or such a field of a field of the object;
//! - a field of a struct local at any depth, or of an element of a struct array local;
//! - an element of the array that such a field holds.
//!
//! A call may hold one more `mut` call, as a plain argument (`Gen::nested_mut_call`). A `mut`
//! parameter stores back a plain write of at most the smallest value of its type
//! (`item::mut_param`). For a local, it also stores what it adds (`Adds`). The call takes that
//! from the room and the growth of the caller's local, so no bound of the value model moves. A
//! field and an element take no addition: no call may raise their bounds, which are caps and
//! element sizes.

use super::Gen;
use super::expr::Info;
use super::scope::{Adds, Ty};
use super::stmt::{MUT_FUEL, StructPath};
use crate::number::IntType;

/// What a place is, besides its local.
#[derive(Clone, PartialEq, Eq)]
enum Kind {
    /// The local.
    Local,
    /// An element of the array that the local holds.
    Element,
    /// An element of an element of a 2D array local: `a[0][j % a[0].len()]`. The inner array may
    /// be empty, so the call goes under the guard `a[0].len() > 0`.
    ElementOfElement,
    /// A field of a struct, at any depth: the local, or its element, and the fields.
    Path(StructPath),
    /// An element of the array field that the path names. The array may be empty, so the call
    /// goes under the guard `p.len() > 0`, and the index is a remainder by the length.
    PathElement(StructPath),
}

/// A place that a `mut` argument may name.
#[derive(Clone)]
pub(crate) struct Place {
    kind: Kind,
    /// The local that the place starts at: an index into `Scope::vars`.
    root: usize,
    ty: Ty,
    /// The most size its value holds now.
    size: u64,
    /// The most size a plain write may store there.
    bound: u64,
    /// For a local: how many elements it holds at least, the room and the growth it has at each
    /// run of the loops since its declaration, and how many runs there are. Other places have
    /// none, and one run.
    len: u64,
    room: u64,
    grow: u64,
    times: u64,
}

/// What a `mut` parameter takes: its type, the most its place may hold, and what it adds.
#[derive(Clone)]
pub(crate) struct Want {
    pub(crate) ty: Ty,
    pub(crate) size: u64,
    pub(crate) adds: Adds,
}

impl Place {
    /// Whether the place reads an index that needs a guard: an element of an array field, a field
    /// of an element of an array local, or an element of a 2D array local.
    fn indexes_struct(&self) -> bool {
        match &self.kind {
            Kind::PathElement(_) | Kind::ElementOfElement => true,
            Kind::Path(path) => path.element,
            _ => false,
        }
    }

    /// Whether `exchange` may store a new value there: no write may change an array local, which
    /// would break the length that an index relies on (`stmt::assignable`).
    fn exchangeable(&self) -> bool {
        self.kind != Kind::Local || !matches!(self.ty, Ty::Array(_))
    }

    /// Whether a `mut` parameter accepts it. A parameter that adds needs a local with the room,
    /// the growth and the length that it adds to.
    fn fits(&self, want: &Want) -> bool {
        let adds = want.adds;
        self.ty == want.ty
            && self.size <= want.size
            && (adds.is_none()
                || self.kind == Kind::Local
                    && self.len >= adds.len
                    && self.room >= adds.room
                    && self.grow >= adds.grow)
    }
}

#[cfg(test)]
thread_local! {
    /// How many steps the matching of places to `mut` parameters has taken on this thread.
    static PLACE_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn tick() {
    #[cfg(test)]
    PLACE_STEPS.set(PLACE_STEPS.get() + 1);
}

/// The most locals that `mut_epilogue` declares for a parameter that adds.
const MAX_LOCALS: usize = 3;

/// The most `mut` parameters a function has, and so the slots of a match: its sets of slots are
/// the subsets of `0..SLOTS`.
const SLOTS: usize = 3;

/// For each local, which slots (`wants`) it can serve with some place, as bits; 0 for a local of
/// `used`. A call never gives two `mut` arguments places at one local (E0171).
fn slot_masks(wants: &[Want], places: &[Place], used: &[usize]) -> Vec<u8> {
    debug_assert!(
        wants.len() <= SLOTS,
        "a function has at most {SLOTS} parameters"
    );
    let roots = places.iter().map(|place| place.root + 1).max().unwrap_or(0);
    let mut masks = vec![0; roots];
    for place in places {
        for (slot, want) in wants.iter().enumerate() {
            tick();
            if !used.contains(&place.root) && place.fits(want) {
                masks[place.root] |= 1 << slot;
            }
        }
    }
    masks
}

/// The sets of slots that locals of `masks` can fill, one slot each, as a bit set of the sets:
/// bit `s` is set when the slots of `s` can be filled. Adds one local, which `mask` gives the
/// slots of, to `reach`.
fn add_local(reach: u8, mask: u8) -> u8 {
    let mut next = reach;
    for set in 0..1u8 << SLOTS {
        for slot in 0..SLOTS {
            tick();
            if reach >> set & 1 == 1 && mask >> slot & 1 == 1 && set >> slot & 1 == 0 {
                next |= 1 << (set | 1 << slot);
            }
        }
    }
    next
}

/// Whether `before` and `after`, sets of sets of slots, hold two sets that are apart and fill
/// `rest` together.
fn complete(before: u8, after: u8, rest: u8) -> bool {
    (0..1u8 << SLOTS).any(|a| {
        (0..1u8 << SLOTS).any(|b| {
            tick();
            before >> a & 1 == 1 && after >> b & 1 == 1 && a & b == 0 && a | b == rest
        })
    })
}

/// Whether each of `wants` can take a place of `places` that starts at a local of its own, none
/// of them one of `used` (E0171: two `mut` arguments may not name one place or overlap). It adds
/// one local at a time to the sets of slots that are filled, so its work is in proportion to
/// the places.
fn placeable(wants: &[Want], places: &[Place], used: &[usize]) -> bool {
    let masks = slot_masks(wants, places, used);
    let full = (1u8 << wants.len()) - 1;
    let reach = masks.iter().fold(1, |reach, &mask| add_local(reach, mask));
    reach >> full & 1 == 1
}

impl Gen<'_> {
    /// The places of the point being written: assignable locals, array elements, struct fields at
    /// any depth, and elements of array fields.
    fn mut_places(&self) -> Vec<Place> {
        let mut places = Vec::new();
        for (root, var) in self.scope.vars.iter().enumerate() {
            let times = self.cost.times_since(var.loops).max(1);
            let whole = Place {
                kind: Kind::Local,
                root,
                ty: var.ty.clone(),
                size: var.size,
                bound: var.base,
                len: var.len,
                room: var.room / times,
                grow: var.grow / times,
                times,
            };
            if var.assignable {
                places.push(whole);
            }
            if let Ty::Array(element) = &var.ty
                && Self::settable(var)
            {
                places.push(Place {
                    kind: Kind::Element,
                    root,
                    ty: (**element).clone(),
                    size: Self::element_size(element, var.elem),
                    bound: var.base,
                    len: 0,
                    room: 0,
                    grow: 0,
                    times: 1,
                });
                if let Ty::Array(inner) = element.as_ref()
                    && (!inner.sized()
                        || matches!(
                            inner.as_ref(),
                            Ty::Struct { .. } | Ty::Array(_) | Ty::String
                        ))
                {
                    let size = Self::element_size(inner, var.elem);
                    let bound = if inner.sized() && !matches!(inner.as_ref(), Ty::Struct { .. }) {
                        0
                    } else {
                        size
                    };
                    places.push(Place {
                        kind: Kind::ElementOfElement,
                        root,
                        ty: (**inner).clone(),
                        size,
                        bound,
                        len: 0,
                        room: 0,
                        grow: 0,
                        times: 1,
                    });
                }
            }
        }
        places.extend(self.struct_places());
        places
    }

    /// The places in structs: each field of a struct local, at any depth, and an element of each
    /// array field whose elements have no size.
    fn struct_places(&self) -> Vec<Place> {
        let mut places = Vec::new();
        for path in self.struct_paths() {
            let field = path.field(&self.scope);
            let (ty, cap) = (field.ty.clone(), field.cap);
            // An element of an array of values with no size, or of structs, which have one size
            // each: the size of the array does not change when an element is replaced.
            if let Ty::Array(element) = &ty
                && (!element.sized() || matches!(**element, Ty::Struct { .. }))
            {
                let size = Self::element_size(element, 0);
                places.push(Place {
                    kind: Kind::PathElement(path.clone()),
                    root: path.root,
                    ty: (**element).clone(),
                    size,
                    bound: size,
                    len: 0,
                    room: 0,
                    grow: 0,
                    times: 1,
                });
            }
            places.push(Place {
                root: path.root,
                kind: Kind::Path(path),
                ty,
                size: cap,
                bound: cap,
                len: 0,
                room: 0,
                grow: 0,
                times: 1,
            });
        }
        places
    }

    /// The most size of an element of an array of `element`s. A struct value has one size, its
    /// floor. So an element of structs holds that much, and replacing one keeps the size of the
    /// array. `reached` is the size that the array's own bookkeeping gives.
    fn element_size(element: &Ty, reached: u64) -> u64 {
        if matches!(element, Ty::Struct { .. }) {
            element.floor()
        } else {
            reached
        }
    }

    /// What each `mut` parameter of the function `callee` takes. The receiver of a method that
    /// takes `mut self` comes first: it is the first `mut` part of the call.
    fn mut_wants(&self, callee: usize) -> Vec<Want> {
        let func = &self.scope.funcs[callee];
        let receiver = func
            .mut_self
            .zip(func.owner.as_ref())
            .map(|(size, owner)| Want {
                ty: owner.clone(),
                size,
                adds: Adds::default(),
            });
        let params = func.params.iter().zip(&func.muts);
        let params = params.filter_map(|((ty, size), adds)| {
            adds.map(|adds| Want {
                ty: ty.clone(),
                size: *size,
                adds,
            })
        });
        receiver.into_iter().chain(params).collect()
    }

    /// The functions that a `mut` call may name now: each has a place for every `mut` parameter.
    fn mut_callees(&self, places: &[Place]) -> Vec<usize> {
        let mut callees = self.reachable();
        callees.retain(|&f| {
            self.scope.funcs[f].has_mut() && placeable(&self.mut_wants(f), places, &[])
        });
        callees
    }

    /// Whether a `mut` call, or an `exchange`, can be written here.
    pub(crate) fn mut_call_possible(&self) -> bool {
        let places = self.mut_places();
        places.iter().any(Place::exchangeable) || !self.mut_callees(&places).is_empty()
    }

    /// A place for each of `wants`, each at a local of its own, so that no two overlap and each
    /// of the later ones still has one. For each slot it matches the locals that remain, once
    /// from the front and once from the back, so that the places it considers cost work in
    /// proportion to their number.
    fn choose_places(&mut self, wants: &[Want], places: &[Place]) -> Vec<Place> {
        let mut chosen: Vec<Place> = Vec::new();
        let mut used = Vec::new();
        for (slot, want) in wants.iter().enumerate() {
            // The slots after this one.
            let rest = ((1u8 << wants.len()) - 1) & !((2u8 << slot) - 1);
            let masks: Vec<u8> = slot_masks(wants, places, &used)
                .into_iter()
                .map(|mask| mask & rest)
                .collect();
            let mut before = vec![1u8];
            for &mask in &masks {
                before.push(add_local(before[before.len() - 1], mask));
            }
            let mut after = vec![1u8];
            for &mask in masks.iter().rev() {
                after.push(add_local(after[after.len() - 1], mask));
            }
            let fitting: Vec<&Place> = places
                .iter()
                .filter(|place| {
                    // The rest, without the locals before and after this one.
                    !used.contains(&place.root)
                        && place.fits(want)
                        && complete(
                            before[place.root],
                            after[masks.len() - 1 - place.root],
                            rest,
                        )
                })
                .collect();
            let place = fitting[self.pick(fitting.len())].clone();
            used.push(place.root);
            chosen.push(place);
        }
        chosen
    }

    /// Writes `place`: a local, `local[i]`, `local.f` or `local.f.g`. A local goes into `locals`,
    /// with where the rewritten copy holds it.
    pub(crate) fn write_place(&mut self, place: &Place, locals: &mut Vec<(String, usize)>) {
        let var = &self.scope.vars[place.root];
        let (name, len) = (var.name.clone(), var.len);
        match &place.kind {
            Kind::Local => {
                locals.push((name.clone(), self.w.at()));
                self.w.text(&name);
            }
            Kind::Element => {
                let at = self.upto(len - 1);
                self.w.text(&format!("{name}[{at}]"));
            }
            Kind::ElementOfElement => {
                let at = self.pick(3);
                self.w.text(&format!("{name}[0][{at} % {name}[0].len()]"));
            }
            Kind::Path(path) => {
                let text = self.path_text(path);
                self.w.text(&text);
            }
            Kind::PathElement(path) => {
                let text = self.path_text(path);
                let at = self.pick(3);
                self.w.text(&format!("{text}[{at} % {text}.len()]"));
            }
        }
    }

    /// Takes from each local that a `mut` argument names what its parameter adds, at each run:
    /// the room of a `string`, the growth of an array. This comes before the other arguments,
    /// so that a statement in one of them takes no more than what is left.
    fn take_adds(&mut self, wants: &[Want], chosen: &[Place]) {
        for (want, place) in wants.iter().zip(chosen) {
            if place.kind == Kind::Local {
                let var = &mut self.scope.vars[place.root];
                var.room -= want.adds.room * place.times;
                var.grow -= want.adds.grow * place.times;
            }
        }
    }

    /// After the statements of `main`, now and then, a `mut` call of most functions with a `mut`
    /// parameter that have places to take (`mut_pick` skips one in four). It first
    /// declares a local for each parameter that adds something. It is written as `mut_statement`
    /// writes a call.
    pub(crate) fn mut_epilogue(&mut self) {
        for callee in 0..self.scope.funcs.len() {
            if !self.scope.funcs[callee].has_mut() || self.mut_pick(4) == 0 {
                continue;
            }
            let fuel = std::mem::replace(&mut self.fuel, MUT_FUEL);
            self.swap_streams();
            // A local for each parameter that adds something, so that a place for it is there. The
            // receiver of a method that takes `mut self` gets one too.
            let receiver = self.scope.funcs[callee].mut_self.is_some();
            for (slot, want) in self.mut_wants(callee).into_iter().enumerate() {
                // A local may not have the room that the parameter adds to, so up to 3 are tried.
                for _ in 0..MAX_LOCALS {
                    let wanted = [want.clone()];
                    let needs_local = !want.adds.is_none() || (receiver && slot == 0);
                    if !needs_local || placeable(&wanted, &self.mut_places(), &[]) {
                        break;
                    }
                    self.w.line();
                    self.cost.statement();
                    self.statement(|g| g.let_typed(want.ty.clone(), true));
                }
            }
            self.deep_element_local(callee);
            self.struct_array_local(callee);
            self.nested_array_local(callee);
            self.owner_array_local(callee);
            self.boxed_struct_local(callee);
            // The calls before it may have taken the budget that a call at depth 0 needs.
            let fits = self.cost.times() <= self.budget;
            if fits && placeable(&self.mut_wants(callee), &self.mut_places(), &[]) {
                self.wrap_keep(|g| {
                    g.w.line();
                    g.cost.statement();
                    g.statement(|g| g.mut_call_of(Some(callee)));
                });
            }
            self.pair_mut_call(callee);
            self.swap_streams();
            self.fuel = fuel;
        }
    }

    /// In the body of the method `callee`, which takes `mut self`: a `mut` call of the method
    /// itself on `self`, as `self.m(depth - 1, ...)`. It reaches a `mut self` method through the
    /// place `self`, a `mut` parameter. It ends at `depth`.
    pub(crate) fn mut_self_recursion(&mut self, callee: usize) {
        if placeable(&self.mut_wants(callee), &self.mut_places(), &[]) {
            self.w.line();
            self.cost.statement();
            self.statement(|g| g.mut_call_of(Some(callee)));
        }
    }

    /// For a method that takes `mut self`: a local of a struct that holds an array of its
    /// receiver's type, if no local has such an array yet. So the call may name an element of
    /// the array, as in `mut a.g[i]`.
    fn struct_array_local(&mut self, callee: usize) {
        let func = &self.scope.funcs[callee];
        let (Some(_), Some(owner @ Ty::Struct { .. })) = (func.mut_self, func.owner.clone()) else {
            return;
        };
        let held = (self.mut_places().iter())
            .any(|p| matches!(&p.kind, Kind::PathElement(_)) && p.ty == owner);
        if held {
            return;
        }
        let holds = |g: &Self, id: usize| {
            let mut paths = Vec::new();
            g.field_paths(0, false, &mut vec![(id, 0)], &mut paths);
            paths.iter().any(
                |path| matches!(&path.field(&g.scope).ty, Ty::Array(e) if *e.as_ref() == owner),
            )
        };
        let found = (0..self.scope.structs.len())
            .find(|&id| self.scope.structs[id].cycle.is_none() && holds(self, id));
        if let Some(id) = found {
            let ty = self.scope.struct_ty(id);
            self.w.line();
            self.cost.statement();
            self.statement(|g| g.let_typed(ty, true));
        }
    }

    /// For a method that takes `mut self`: a mutable array local of its receiver's type, if no
    /// element place holds one yet. So the call may name an element, as in `xs[i].m()`.
    fn owner_array_local(&mut self, callee: usize) {
        let func = &self.scope.funcs[callee];
        let (Some(_), Some(owner)) = (func.mut_self, func.owner.clone()) else {
            return;
        };
        let held = self
            .mut_places()
            .iter()
            .any(|p| matches!(p.kind, Kind::Element) && p.ty == owner);
        if held || self.pick(2) != 0 {
            return;
        }
        let ty = Ty::Array(Box::new(owner));
        self.w.line();
        self.cost.statement();
        self.statement(|g| g.let_typed(ty, true));
    }

    /// For a callee with a `mut` parameter matching a field of a cyclic struct: a mutable local of
    /// that struct when none is in scope yet, so the call may pass a field through a box.
    fn boxed_struct_local(&mut self, callee: usize) {
        let wants = self.mut_wants(callee);
        let found = (0..self.scope.structs.len()).find(|&id| {
            self.scope.structs[id].cycle.is_some()
                && !self.scope.vars.iter().any(|v| {
                    v.assignable && matches!(v.ty, Ty::Struct { id: var_id, .. } if var_id == id)
                })
                && {
                    let mut paths = Vec::new();
                    self.field_paths(0, false, &mut vec![(id, 0)], &mut paths);
                    paths.iter().any(|path| {
                        let ty = &path.field(&self.scope).ty;
                        wants
                            .iter()
                            .any(|want| want.ty == *ty && want.adds.is_none())
                    })
                }
        });
        if let Some(id) = found {
            let ty = self.scope.struct_ty(id);
            self.w.line();
            self.cost.statement();
            self.statement(|g| g.let_typed(ty, true));
        }
    }

    /// For a callee with a `mut` parameter of `i64`: a local of a struct that holds an array of
    /// `i64` two structs deep. It comes if the program has such a struct and no local has the
    /// array yet. So the call may name an element of it, as in `mut a.b.g[i]`.
    fn deep_element_local(&mut self, callee: usize) {
        let takes_int =
            (self.mut_wants(callee).iter()).any(|want| want.ty == Ty::Int(IntType::I64));
        let held = (self.mut_places().iter())
            .any(|p| matches!(&p.kind, Kind::PathElement(path) if path.steps.len() >= 2));
        if !takes_int || held {
            return;
        }
        let deep = |g: &Self, id: usize| {
            let mut paths = Vec::new();
            g.field_paths(0, false, &mut vec![(id, 0)], &mut paths);
            paths.iter().any(|path| {
                path.steps.len() >= 2
                    && matches!(&path.field(&g.scope).ty, Ty::Array(e) if *e.as_ref() == Ty::Int(IntType::I64))
            })
        };
        let found = (0..self.scope.structs.len())
            .find(|&id| self.scope.structs[id].cycle.is_none() && deep(self, id));
        if let Some(id) = found {
            let ty = self.scope.struct_ty(id);
            self.w.line();
            self.cost.statement();
            self.statement(|g| g.let_typed(ty, true));
        }
    }

    /// For a callee with a `mut` parameter of `string`, an array with no class, or `i64`: a local
    /// 2D array when no `ElementOfElement` place of that type exists yet. So the call may name
    /// `mut a[0][j % a[0].len()]`, including counted values that are taken.
    fn nested_array_local(&mut self, callee: usize) {
        let wants = self.mut_wants(callee);
        let target = wants
            .iter()
            .filter(|want| want.adds.is_none())
            .find(|want| matches!(want.ty, Ty::String | Ty::Array(_)))
            .or_else(|| {
                wants
                    .iter()
                    .find(|want| want.ty == Ty::Int(IntType::I64) && want.adds.is_none())
            });
        let Some(want) = target else {
            return;
        };
        let held =
            (self.mut_places().iter()).any(|p| p.kind == Kind::ElementOfElement && p.ty == want.ty);
        if held {
            return;
        }
        let init = match &want.ty {
            Ty::String => "\"\"",
            Ty::Array(_) => "[]",
            Ty::Int(IntType::I64) => "0",
            _ => return,
        };
        let ty = Ty::Array(Box::new(Ty::Array(Box::new(want.ty.clone()))));
        let written = self.spell(&ty);
        let name = self.scope.local();
        self.w.line();
        self.cost.statement();
        self.w
            .text(&format!("let mut {name}: {written} = [[{init}]]"));
        let mut var = super::scope::Var::new(name, ty, true, 0, 0, self.cost.depth());
        var.len = 1;
        self.scope.vars.push(var);
    }

    /// For a non-method callee with two `mut` slots of the same type and no additions:
    /// a two-pass loop calling it with `mut xs[i % xs.len()]` and
    /// `mut xs[j % xs.len()]` where `i = 0` and `j = c` (1 then 0), so both the different and the
    /// equal case run.
    fn pair_mut_call(&mut self, callee: usize) {
        if self.scope.funcs[callee].mut_self.is_some()
            || self.scope.funcs[callee].owner.is_some()
            || self.cost.times().saturating_mul(2) > self.budget
        {
            return;
        }
        let wants = self.mut_wants(callee);
        let [first, second] = wants.as_slice() else {
            return;
        };
        let min_size = first.size.min(second.size);
        if first.ty != second.ty
            || !first.adds.is_none()
            || !second.adds.is_none()
            || first.ty.floor() > min_size
        {
            return;
        }
        let ty = first.ty.clone();
        let init_max = ty.floor();
        let costs = self.scope.funcs[callee].cost;
        let times = self.cost.times().saturating_mul(2);
        if times.saturating_mul(costs[0]) > self.budget {
            return;
        }
        self.budget -= times * costs[0];
        let arr_name = self.scope.local();
        let ctr_name = self.scope.fresh("c");
        let i_name = self.scope.fresh("i");
        let j_name = self.scope.fresh("j");
        let func_name = self.scope.funcs[callee].name.clone();
        let written = self.spell(&ty);
        self.w.line();
        self.cost.statement();
        self.w.text(&format!("let mut {arr_name}: [{written}] = ["));
        self.expr(&ty, init_max);
        self.w.text(", ");
        self.expr(&ty, init_max);
        self.w.text("]");
        self.w.line();
        self.cost.statement();
        self.w.text(&format!("let mut {ctr_name} = 2"));
        self.w.line();
        self.cost.statement();
        self.w.text(&format!("while {ctr_name} > 0 "));
        self.cost.enter_loop(2);
        self.conditionally(|g| {
            g.open_block();
            g.w.line();
            g.cost.statement();
            g.w.text(&format!("{ctr_name} -= 1"));
            g.w.line();
            g.cost.statement();
            g.w.text(&format!("let {i_name} = 0"));
            g.w.line();
            g.cost.statement();
            g.w.text(&format!("let {j_name} = {ctr_name}"));
            g.w.line();
            g.cost.statement();
            g.w.text(&format!("if {arr_name}.len() > 0 "));
            g.conditionally(|g| {
                g.open_block();
                g.wrap_keep(|g| {
                    g.w.line();
                    g.cost.statement();
                    if g.scope.funcs[callee].ret != Ty::Unit {
                        g.w.text("let _ = ");
                    }
                    g.w.text(&format!("{func_name}(0"));
                    let mut slot = 0usize;
                    let muts = g.scope.funcs[callee].muts.clone();
                    let params = g.scope.funcs[callee].params.clone();
                    for ((param_ty, max), adds) in params.into_iter().zip(muts) {
                        g.w.text(", ");
                        if adds.is_some() {
                            let idx = if slot == 0 { &i_name } else { &j_name };
                            slot += 1;
                            g.w.text(&format!("mut {arr_name}[{idx} % {arr_name}.len()]"));
                        } else {
                            g.expr(&param_ty, max);
                        }
                    }
                    g.w.text(")");
                });
                g.close_block();
            });
            g.close_block();
        });
        self.cost.exit_loop();
    }

    /// `f(depth, mut place, ...)`, or `let _ = f(...)` of a function with a result, or the same
    /// of a method, `((o)).m(depth, mut place, ...)`, or `place.m(depth, ...)` of a method that
    /// takes `mut self`; or `let _ = exchange(mut place, e)`. A
    /// plain argument may be a `mut` call too. Now and then, the rewritten copy copies each local
    /// in and out (decision 2), but not that of a call with a `mut` call in an argument.
    pub(crate) fn mut_call(&mut self) {
        self.mut_call_of(None);
    }

    /// A `mut` call as the plain argument of another, one level deep: now and then, when a
    /// function with a `mut` parameter returns `ty` within `max` chars and has places that are
    /// left after the outer call took what its parameters add. It runs first, so the outer call
    /// takes in what it left (`docs/reference/expressions.md`), and its places may start at
    /// the outer call's locals. It counts as a statement that ran, so the call that holds it is
    /// not copied: the copy would take in the local before the nested call changes it.
    pub(crate) fn nested_mut_call(&mut self, ty: &Ty, max: u64) -> Option<Info> {
        // An argument is no statement: it takes no guard.
        let mut places = self.mut_places();
        places.retain(|place| !matches!(place.kind, Kind::PathElement(_) | Kind::ElementOfElement));
        let mut callees = self.mut_callees(&places);
        callees.retain(|&f| {
            let func = &self.scope.funcs[f];
            func.ret == *ty && func.ret_size <= max
        });
        if callees.is_empty() || self.pick(3) != 0 {
            return None;
        }
        let callee = callees[self.pick(callees.len())];
        let wants = self.mut_wants(callee);
        let chosen = self.choose_places(&wants, &places);
        self.take_adds(&wants, &chosen);
        self.ctx.nested = true;
        let info = self.invoke_with(callee, false, &chosen, &mut Vec::new());
        self.ctx.nested = false;
        self.statements += 1;
        // This call does not go through `Gen::expr`, which records the effect of an impure value.
        self.ctx.effect = true;
        Some(info)
    }

    /// The condition that keeps every array of `places` that names an element of an array field
    /// from being empty, if any does.
    fn element_guard(&self, places: &[Place]) -> Option<String> {
        let guards: Vec<String> = (places.iter())
            .filter_map(|place| match &place.kind {
                Kind::PathElement(path) => Some(format!("{}.len() > 0", self.path_text(path))),
                Kind::ElementOfElement => {
                    let name = &self.scope.vars[place.root].name;
                    Some(format!("{name}[0].len() > 0"))
                }
                _ => None,
            })
            .collect();
        (!guards.is_empty()).then(|| guards.join(" && "))
    }

    /// Writes the statement that `write` writes, under `if guard { ... }` if there is a guard.
    fn guarded(&mut self, guard: Option<String>, write: impl FnOnce(&mut Self)) {
        let Some(guard) = guard else {
            return write(self);
        };
        self.w.text(&format!("if {guard} "));
        self.conditionally(|g| {
            g.open_block();
            g.w.line();
            g.cost.statement();
            write(g);
            g.close_block();
        });
    }

    /// `mut_call`, of the function `forced` if it is one: it is a call, never an `exchange`.
    fn mut_call_of(&mut self, forced: Option<usize>) {
        let places = self.mut_places();
        let callees = match forced {
            Some(callee) => vec![callee],
            None => self.mut_callees(&places),
        };
        let swaps: Vec<usize> = (0..places.len())
            .filter(|&p| places[p].exchangeable())
            .collect();
        let start = self.w.mark();
        let statements = self.statements;
        let mut locals = Vec::new();
        if !callees.is_empty() && (forced.is_some() || swaps.is_empty() || self.pick(3) != 0) {
            let callee = callees[self.pick(callees.len())];
            let wants = self.mut_wants(callee);
            let chosen = self.choose_places(&wants, &places);
            self.take_adds(&wants, &chosen);
            let guard = self.element_guard(&chosen);
            self.guarded(guard, |g| {
                if g.scope.funcs[callee].ret != Ty::Unit {
                    g.w.text("let _ = ");
                }
                g.invoke_with(callee, false, &chosen, &mut locals);
            });
        } else {
            let place = places[swaps[self.pick(swaps.len())]].clone();
            let guard = self.element_guard(std::slice::from_ref(&place));
            self.ctx.effect |= place.indexes_struct();
            self.guarded(guard, |g| {
                g.w.text("let _ = exchange(mut ");
                g.write_place(&place, &mut locals);
                g.w.text(", ");
                g.expr(&place.ty, place.bound);
                g.w.text(")");
            });
        }
        let copy = self.rewrite_pick(2) == 0;
        // The other arguments leave the locals as they are, unless a statement or a `mut` call ran
        // in one.
        let clean = self.statements == statements;
        self.w.mut_block(start, &locals, copy, clean);
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::{Adds, Gen, Kind, PLACE_STEPS, Place, Ty, Want, placeable};
    use crate::generate::DEPTHS;
    use crate::generate::MAX_LOOPS;
    use crate::generate::coverage::{search_seeds, seed};
    use crate::generate::scope::{Func, Var};
    use crate::generate::stmt::{MAX_BLOCKS, MutUse};
    use crate::number::IntType;
    use arbitrary::Unstructured;

    fn place(root: usize, ty: Ty, size: u64) -> Place {
        Place {
            kind: Kind::Local,
            root,
            ty,
            size,
            bound: 0,
            len: 0,
            room: 0,
            grow: 0,
            times: 1,
        }
    }

    fn want(ty: Ty, size: u64) -> Want {
        Want {
            ty,
            size,
            adds: Adds::default(),
        }
    }

    /// GIVEN two `mut` parameters of `i64` and two places that start at one local
    /// WHEN each parameter takes a place
    /// THEN none can, because two arguments of a call may not overlap (E0171)
    #[test]
    fn placeable_should_refuse_two_places_of_one_local() {
        let wants = [
            want(Ty::Int(IntType::I64), 0),
            want(Ty::Int(IntType::I64), 0),
        ];
        let one = [
            place(0, Ty::Int(IntType::I64), 0),
            place(0, Ty::Int(IntType::I64), 0),
        ];
        assert!(!placeable(&wants, &one, &[]));
        let two = [
            place(0, Ty::Int(IntType::I64), 0),
            place(1, Ty::Int(IntType::I64), 0),
        ];
        assert!(placeable(&wants, &two, &[]));
    }

    /// GIVEN a `mut` parameter that takes at most 16, and places of the same type
    /// WHEN it takes a place
    /// THEN only a place that holds at most 16 fits
    #[test]
    fn placeable_should_refuse_a_place_larger_than_the_parameter_takes() {
        let wants = [want(Ty::String, 16)];
        assert!(!placeable(&wants, &[place(0, Ty::String, 17)], &[]));
        assert!(placeable(&wants, &[place(0, Ty::String, 16)], &[]));
    }

    /// GIVEN parameters of `i64` and `string`, a local that has a place of each type, and another
    /// local that has one of `i64`
    /// WHEN each parameter takes a place at a local of its own
    /// THEN they can, the `string` at the first local and the `i64` at the other, and cannot when
    /// the first local is used
    #[test]
    fn placeable_should_match_each_parameter_to_a_local_of_its_own() {
        let wants = [want(Ty::Int(IntType::I64), 0), want(Ty::String, 0)];
        let places = [
            place(0, Ty::Int(IntType::I64), 0),
            place(0, Ty::String, 0),
            place(1, Ty::Int(IntType::I64), 0),
        ];
        assert!(placeable(&wants, &places, &[]));
        assert!(!placeable(&wants, &places, &[0]));
    }

    /// GIVEN a `mut` parameter that adds 16 chars to a `string`, and a local with room for 15
    /// WHEN the parameter takes a place
    /// THEN a local with room for 16, or the same room at the loops it runs in, takes it: not a
    /// field, which has no room to give
    #[test]
    fn placeable_should_refuse_a_place_without_the_room_a_parameter_adds() {
        let adds = Adds {
            room: 16,
            ..Adds::default()
        };
        let wants = [Want {
            adds,
            ..want(Ty::String, 100)
        }];
        let local = |room| Place {
            room,
            ..place(0, Ty::String, 0)
        };
        assert!(!placeable(&wants, &[local(15)], &[]));
        assert!(placeable(&wants, &[local(16)], &[]));
        let element = Place {
            kind: Kind::Element,
            room: 16,
            ..place(0, Ty::String, 0)
        };
        assert!(!placeable(&wants, &[element], &[]));
    }

    /// GIVEN a `mut` parameter that adds to an array 2 elements' length, 64 of growth and 16 of
    /// room, and a local array that has each
    /// WHEN the parameter takes a place
    /// THEN a local that lacks the length, the growth or the room is refused, each by its own
    /// clause
    #[test]
    fn placeable_should_refuse_an_array_without_the_length_or_growth_a_parameter_adds() {
        let ty = Ty::Array(Box::new(Ty::String));
        let adds = Adds {
            room: 16,
            grow: 64,
            len: 2,
        };
        let wants = [Want {
            adds,
            ..want(ty.clone(), 100)
        }];
        let array = |len, room, grow| Place {
            len,
            room,
            grow,
            ..place(0, ty.clone(), 0)
        };
        assert!(placeable(&wants, &[array(2, 16, 64)], &[]));
        assert!(!placeable(&wants, &[array(1, 16, 64)], &[]), "length");
        assert!(!placeable(&wants, &[array(2, 16, 63)], &[]), "growth");
        assert!(!placeable(&wants, &[array(2, 15, 64)], &[]), "room");
    }

    /// A `Gen` in `main` that knows the local `v1`, `ty` with the room and growth `room` and
    /// `grow`, and `f1`, which has one `mut` parameter of `ty` that adds `adds`.
    fn gen_with_local(data: &[u8], ty: Ty, (room, grow): (u64, u64), adds: Adds) -> Gen<'_> {
        let mut g = Gen::new(data);
        let mut var = Var::new("v1".to_string(), ty.clone(), true, 0, room, 0);
        var.size += grow;
        var.grow = grow;
        var.len = adds.len;
        g.scope.vars.push(var);
        g.scope.funcs.push(Func {
            name: "f1".to_string(),
            owner: None,
            mut_self: None,
            params: vec![(ty, 100)],
            muts: vec![Some(adds)],
            ret: Ty::Unit,
            ret_size: 0,
            cost: [1; DEPTHS],
            inline: false,
            inline_calls: 0,
        });
        g
    }

    /// GIVEN a local `string` with room for 16 chars, and a function whose `mut` parameter adds 16
    /// WHEN a `mut` call passes the local
    /// THEN the call takes the room, so no block in another argument can spend it again
    /// AND the same holds for the growth of an array
    #[test]
    fn a_mut_call_should_take_what_its_parameter_adds_from_the_local() {
        let array = Ty::Array(Box::new(Ty::Int(IntType::I64)));
        let rows = [
            (
                Ty::String,
                (16, 0),
                Adds {
                    room: 16,
                    ..Adds::default()
                },
            ),
            (
                array,
                (0, 64),
                Adds {
                    grow: 64,
                    len: 1,
                    ..Adds::default()
                },
            ),
        ];
        for (ty, (room, grow), adds) in rows {
            let mut g = gen_with_local(&[], ty, (room, grow), adds);
            g.statement(|g| g.mut_call_of(Some(0)));
            assert_eq!(g.w.out.program, "f1(0, mut v1)");
            assert_eq!((g.scope.vars[0].room, g.scope.vars[0].grow), (0, 0));
        }
    }

    /// GIVEN a `mut` call of `f1` that passes the local `outer`, whose other argument is an `i64`
    /// that the generator writes, with statements of its own now and then
    /// WHEN it is written from many seeds
    /// THEN a call whose other argument assigns `outer` has no copy of it in the rewritten
    /// program: the seed 404 of the review had one, and it printed 3 and not 7
    /// AND some call that assigns `outer` is written, and some call that does not has a copy
    #[test]
    fn a_mut_call_should_not_copy_a_local_that_an_argument_assigns() {
        const ASSIGNS: [&str; 6] = [" = ", " += ", " -= ", " *= ", " /= ", " %= "];
        let (mut assigns, mut kept) = (0, 0);
        search_seeds(256, |n| {
            let data = seed(n);
            let mut g = gen_with_local(&data, Ty::Int(IntType::I64), (0, 0), Adds::default());
            g.scope.vars[0].name = "outer".to_string();
            g.scope.funcs[0].params.push((Ty::Int(IntType::I64), 0));
            g.scope.funcs[0].muts.push(None);
            g.statement(|g| g.mut_call_of(Some(0)));
            let copied = g.w.out.rewritten.contains("let mut w");
            // The call itself is `f1(0, mut outer, ...)`, whose `mut outer` is no assignment.
            let rest = g.w.out.program.replacen("mut outer", "", 1);
            if ASSIGNS
                .iter()
                .any(|op| rest.contains(&format!("outer{op}")))
            {
                assert!(!copied, "{}", g.w.out.rewritten);
                assigns += 1;
            } else if copied {
                kept += 1;
            }
            assigns > 0 && kept > 0
        });
        assert!(assigns > 0 && kept > 0, "{assigns} assign, {kept} copied");
    }

    /// GIVEN `mut` parameters of `i64`, `i64` and `string`, and `n` places of `i64`, each at a
    /// local of its own, which no parameter of `string` can take
    /// WHEN `placeable` looks for a place for each parameter
    /// THEN its work grows in proportion to `n`, not to its cube: it has no backtracking
    /// over the places. The sizes are 10 times the 2 places that show the search.
    #[test]
    fn placeable_should_read_the_places_linearly() {
        let wants = [
            want(Ty::Int(IntType::I64), 0),
            want(Ty::Int(IntType::I64), 0),
            want(Ty::String, 0),
        ];
        let reads = |n: usize| {
            let places: Vec<Place> = (0..n)
                .map(|root| place(root, Ty::Int(IntType::I64), 0))
                .collect();
            PLACE_STEPS.set(0);
            assert!(!placeable(&wants, &places, &[]));
            PLACE_STEPS.get()
        };
        crate::mir::tests::assert_near_linear(reads(20), reads(40), reads(60));
    }

    /// GIVEN the same parameters, and `n` places of `i64`, each at a local of its own, and one
    /// place of `string` at another
    /// WHEN `choose_places` picks a place for each parameter
    /// THEN its work grows in proportion to `n` too: it does not ask `placeable` about each place
    #[test]
    fn choose_places_should_read_the_places_linearly() {
        let wants = [
            want(Ty::Int(IntType::I64), 0),
            want(Ty::Int(IntType::I64), 0),
            want(Ty::String, 0),
        ];
        let reads = |n: usize| {
            let mut places: Vec<Place> = (0..n)
                .map(|root| place(root, Ty::Int(IntType::I64), 0))
                .collect();
            places.push(place(n, Ty::String, 0));
            let mut g = Gen::new(&[]);
            PLACE_STEPS.set(0);
            assert_eq!(g.choose_places(&wants, &places).len(), 3);
            PLACE_STEPS.get()
        };
        crate::mir::tests::assert_near_linear(reads(20), reads(40), reads(60));
    }

    /// GIVEN a local of `i64`, a local array, an element of it, and a `string` field
    /// WHEN `exchange` may store into each
    /// THEN it may into all but the array local, which no write may change
    #[test]
    fn exchangeable_should_refuse_only_an_array_local() {
        let array = Ty::Array(Box::new(Ty::Int(IntType::I64)));
        let of = |kind, ty| Place {
            kind,
            ..place(0, ty, 0)
        };
        assert!(of(Kind::Local, Ty::Int(IntType::I64)).exchangeable());
        assert!(!of(Kind::Local, array.clone()).exchangeable());
        assert!(of(Kind::Element, Ty::Int(IntType::I64)).exchangeable());
        // The kind decides, not the type: an element of an array of arrays.
        assert!(of(Kind::Element, array).exchangeable());
    }

    /// GIVEN `mut` parameters, and places whose only match leaves each parameter a local of its
    /// own: the `string` can go to one local only, which is before the local that the `i64` takes
    /// in the first row, and after it in the second. The other 4 rows have 3 locals that serve 3
    /// parameters, with the `string` between two locals of `i64` in the third
    /// WHEN `choose_places` picks a place for each parameter, from many seeds
    /// THEN a parameter never takes the local that a later one needs
    #[test]
    fn choose_places_should_leave_each_later_parameter_a_place() {
        let int = |root| place(root, Ty::Int(IntType::I64), 0);
        let text = |root| place(root, Ty::String, 0);
        let rows = [
            // The `string` needs the local 0, so the first `i64` must take the local 1.
            (
                vec![int(0), text(0), int(1)],
                vec![Ty::Int(IntType::I64), Ty::String],
            ),
            // The `string` needs the local 1, so the `i64` must take the local 0.
            (
                vec![int(0), int(1), text(1)],
                vec![Ty::Int(IntType::I64), Ty::String],
            ),
            // The `string` needs the local 1, in the middle of three.
            (
                vec![int(0), int(1), text(1), int(2)],
                vec![Ty::Int(IntType::I64), Ty::Int(IntType::I64), Ty::String],
            ),
            // The same, with the `string` first.
            (
                vec![int(0), int(1), text(1), int(2)],
                vec![Ty::String, Ty::Int(IntType::I64), Ty::Int(IntType::I64)],
            ),
            // Three locals that serve three parameters, and the `string` at the last.
            (
                vec![int(0), int(1), int(2), text(2)],
                vec![Ty::Int(IntType::I64), Ty::Int(IntType::I64), Ty::String],
            ),
            (
                vec![text(0), int(0), int(1), int(2)],
                vec![Ty::Int(IntType::I64), Ty::Int(IntType::I64), Ty::String],
            ),
        ];
        for (row, (places, types)) in rows.into_iter().enumerate() {
            let wants: Vec<Want> = types.iter().map(|ty| want(ty.clone(), 0)).collect();
            let string_root = places
                .iter()
                .find(|place| place.ty == Ty::String)
                .map(|place| place.root);
            for n in 0..64 {
                let data = seed(n);
                let mut g = Gen::new(&data);
                let chosen = g.choose_places(&wants, &places);
                let roots: Vec<usize> = chosen.iter().map(|place| place.root).collect();
                let got: Vec<&Ty> = chosen.iter().map(|place| &place.ty).collect();
                assert_eq!(got, types.iter().collect::<Vec<_>>(), "row {row}, seed {n}");
                let mut apart = roots.clone();
                apart.sort_unstable();
                apart.dedup();
                assert_eq!(apart.len(), roots.len(), "row {row}, seed {n}: {roots:?}");
                let at = types.iter().position(|ty| *ty == Ty::String);
                assert_eq!(
                    at.map(|at| roots[at]),
                    string_root,
                    "row {row}, seed {n}: {roots:?}"
                );
            }
        }
    }

    /// GIVEN a local `string` with room 16 and growth 64, declared outside a loop of 2 runs
    /// WHEN the places of the point are listed
    /// THEN the local's place has half of each, for each run, and says it runs twice
    #[test]
    fn mut_places_should_share_the_room_and_growth_between_the_runs_of_a_loop() {
        let adds = Adds {
            len: 1,
            ..Adds::default()
        };
        let mut g = gen_with_local(&[], Ty::String, (16, 64), adds);
        g.cost.enter_loop(2);
        let places = g.mut_places();
        let local = &places[0];
        assert_eq!((local.room, local.grow, local.times), (8, 32, 2));
    }

    /// GIVEN a local array of `i64` that holds 2 elements, whose elements hold at most 7
    /// WHEN the places of the point are listed
    /// THEN there is a place of the array, then one of its elements: it has the type and the size
    /// of an element, and starts at the same local
    #[test]
    fn mut_places_should_give_an_element_place_to_an_array_that_takes_a_write() {
        let adds = Adds {
            len: 2,
            ..Adds::default()
        };
        let mut g = gen_with_local(
            &[],
            Ty::Array(Box::new(Ty::Int(IntType::I64))),
            (0, 0),
            adds,
        );
        g.scope.vars[0].elem = 7;
        let places = g.mut_places();
        assert_eq!(places.len(), 2);
        assert!(
            places[0].kind == Kind::Local
                && places[0].ty == Ty::Array(Box::new(Ty::Int(IntType::I64)))
        );
        let element = &places[1];
        assert!(element.kind == Kind::Element);
        assert_eq!(
            (&element.ty, element.size, element.root),
            (&Ty::Int(IntType::I64), 7, 0)
        );
    }

    /// GIVEN a local `i64` and a function whose `mut` parameter takes an `i64`
    /// WHEN the callees of a `mut` call are listed for the places of the point
    /// THEN the function is one, and none is when the place is a `string`
    #[test]
    fn mut_callees_should_list_the_functions_that_have_a_place_for_each_parameter() {
        let g = gen_with_local(&[], Ty::Int(IntType::I64), (0, 0), Adds::default());
        assert_eq!(g.mut_callees(&g.mut_places()), [0]);
        let strings = [place(0, Ty::String, 0)];
        assert_eq!(g.mut_callees(&strings), Vec::<usize>::new());
    }

    /// GIVEN a local array of `i64` that holds 2 elements, and its element place
    /// WHEN the place is written, from many seeds
    /// THEN the index is 0 or 1, and each comes
    #[test]
    fn write_place_should_index_an_element_within_the_length() {
        let adds = Adds {
            len: 2,
            ..Adds::default()
        };
        let mut seen = std::collections::BTreeSet::new();
        for n in 0..64 {
            let data = seed(n);
            let mut g = gen_with_local(
                &data,
                Ty::Array(Box::new(Ty::Int(IntType::I64))),
                (0, 0),
                adds,
            );
            let element = g.mut_places().remove(1);
            g.write_place(&element, &mut Vec::new());
            seen.insert(g.w.out.program);
        }
        let want: std::collections::BTreeSet<String> = ["v1[0]", "v1[1]"].map(String::from).into();
        assert_eq!(seen, want);
    }

    /// GIVEN a local `string` with room 32 in a loop of 2 runs, and a function whose `mut`
    /// parameter adds 16 of room at each run; and the same for the growth of an array
    /// WHEN a `mut` call passes the local
    /// THEN it takes 16 at each of the 2 runs, so nothing is left
    #[test]
    fn a_mut_call_should_take_what_its_parameter_adds_at_each_run_of_a_loop() {
        let rows = [
            (
                Ty::String,
                (32, 0),
                Adds {
                    room: 16,
                    ..Adds::default()
                },
            ),
            (
                Ty::Array(Box::new(Ty::Int(IntType::I64))),
                (0, 64),
                Adds {
                    grow: 32,
                    len: 1,
                    ..Adds::default()
                },
            ),
        ];
        for (ty, (room, grow), adds) in rows {
            let mut g = gen_with_local(&[], ty, (room, grow), adds);
            g.cost.enter_loop(2);
            g.statement(|g| g.mut_call_of(Some(0)));
            assert_eq!(g.w.out.program, "f1(0, mut v1)");
            assert_eq!((g.scope.vars[0].room, g.scope.vars[0].grow), (0, 0));
        }
    }

    /// GIVEN a program whose function `f1` has a `mut` parameter, and one whose function `f2` has
    /// none, and a local of `i64` for the first
    /// WHEN the epilogue of `main` is written, from many seeds
    /// THEN it never calls `f2`, and it calls `f1` for some seeds and not for others
    #[test]
    fn mut_epilogue_should_call_a_function_with_a_mut_parameter_now_and_then() {
        // The counts read the first 64 seeds. The search for a skipped epilogue reads on.
        let (mut called, mut skipped, mut skipped_any) = (0, 0, false);
        search_seeds(64, |n| {
            let data = seed(n);
            let mut g = gen_with_local(&data, Ty::Int(IntType::I64), (0, 0), Adds::default());
            g.mu = Unstructured::new(&data);
            g.scope.funcs.push(Func {
                name: "f2".to_string(),
                owner: None,
                mut_self: None,
                params: vec![(Ty::Int(IntType::I64), 0)],
                muts: vec![None],
                ret: Ty::Unit,
                ret_size: 0,
                cost: [1; DEPTHS],
                inline: false,
                inline_calls: 0,
            });
            g.mut_epilogue();
            let program = &g.w.out.program;
            assert!(!program.contains("f2("), "seed {n}: {program}");
            if program.contains("f1(") {
                called += u64::from(n < 64);
            } else {
                skipped += u64::from(n < 64);
                skipped_any = true;
            }
            skipped_any
        });
        assert!(called > skipped && skipped_any, "{called} {skipped}");
    }

    /// GIVEN a function with a `mut` array parameter that adds growth, and a local array with
    /// no element, which `exchange` may not store into and has no element place
    /// WHEN a `mut` call is written, from many seeds
    /// THEN it is the call every time
    #[test]
    fn a_mut_call_should_be_a_call_when_no_place_takes_exchange() {
        let adds = Adds {
            grow: 64,
            ..Adds::default()
        };
        for n in 0..64 {
            let data = seed(n);
            let mut g = gen_with_local(
                &data,
                Ty::Array(Box::new(Ty::Int(IntType::I64))),
                (0, 64),
                adds,
            );
            g.mut_call();
            let program = &g.w.out.program;
            // The depth is a draw: `f1(<depth>, mut v1)`.
            assert!(
                program.starts_with("f1(") && program.ends_with(", mut v1)"),
                "seed {n}: {program}"
            );
        }
    }

    /// GIVEN a local `i64` and a function whose `mut` parameter takes an `i64`, with the spare
    /// streams empty
    /// WHEN `mut_statement` runs, from many seeds
    /// THEN a `mut` call or an `exchange` follows for some seeds, and for fewer than half
    #[test]
    fn mut_statement_should_follow_about_one_statement_in_three() {
        // The count reads the first `total` seeds. The search for a written statement reads on.
        let (mut written, total, mut written_any) = (0_u64, 192, false);
        search_seeds(total, |n| {
            let data = seed(n);
            let mut g = gen_with_local(&[], Ty::Int(IntType::I64), (0, 0), Adds::default());
            g.mu = Unstructured::new(&data);
            g.mut_statement();
            let is_written = !g.w.out.program.is_empty();
            written += u64::from(is_written && n < total);
            written_any |= is_written;
            written_any
        });
        assert!(written_any && written * 2 < total, "{written} of {total}");
    }

    /// GIVEN a `mut` parameter `string` of `v1`
    /// WHEN the statements that may use it are listed
    /// THEN `+=` is one when it has room for 1 char, and not when it has none
    #[test]
    fn mut_uses_should_append_to_a_string_only_with_room() {
        for (room, uses) in [(0, vec![]), (1, vec![MutUse::Append])] {
            let g = gen_with_local(&[], Ty::String, (room, 0), Adds::default());
            assert!(g.mut_uses(0) == uses, "room {room}");
        }
    }

    /// GIVEN the body of a `mut` function that holds a local `i64` and calls a function with a
    /// `mut` parameter, in blocks and loops so deep that no statement opens another
    /// WHEN a statement is written, from many seeds
    /// THEN a `mut` call is written now and then, and less often than a `print`, a rule that is
    /// always one of the draws: over 2048 seeds the rule gives 47 calls and 176 prints, and the
    /// mutant of the draw 157 and 139
    #[test]
    fn a_statement_of_a_mut_function_should_rarely_be_a_mut_call() {
        // `least` is over `SEARCH_SEEDS`, so the search reads no seed past the counts.
        let (mut calls, mut prints) = (0_u64, 0_u64);
        search_seeds(2048, |n| {
            let data = seed(n);
            let mut g = gen_with_local(&data, Ty::Int(IntType::I64), (0, 0), Adds::default());
            g.ctx.mut_fn = true;
            g.blocks = MAX_BLOCKS;
            (0..MAX_LOOPS).for_each(|_| g.cost.enter_loop(1));
            g.stmt();
            calls += u64::from(g.w.out.program.contains("f1("));
            prints += u64::from(g.w.out.program.trim_start().starts_with("print("));
            calls > 0
        });
        assert!(
            calls > 0 && calls * 2 < prints,
            "{calls} calls, {prints} prints"
        );
    }

    /// `gen_with_local` of an `i64` local `v1`, with `f1`, which has a `mut` parameter and a plain
    /// `i64` parameter, and `f2`, which has a `mut` parameter and an `i64` result.
    fn gen_with_nested_callees(data: &[u8]) -> Gen<'_> {
        let mut g = gen_with_local(data, Ty::Int(IntType::I64), (0, 0), Adds::default());
        g.scope.funcs[0].params.push((Ty::Int(IntType::I64), 0));
        g.scope.funcs[0].muts.push(None);
        g.scope.funcs.push(Func {
            name: "f2".to_string(),
            owner: None,
            mut_self: None,
            params: vec![(Ty::Int(IntType::I64), 100)],
            muts: vec![Some(Adds::default())],
            ret: Ty::Int(IntType::I64),
            ret_size: 0,
            cost: [1; DEPTHS],
            inline: false,
            inline_calls: 0,
        });
        g
    }

    /// GIVEN `f1`, with a `mut` parameter and a plain `i64` parameter, and `f2`, which has a
    /// `mut` parameter and an `i64` result
    /// WHEN a `mut` call of `f1` is written, from many seeds
    /// THEN a call that holds `f2` as the plain argument has no copy in the rewritten program:
    /// the call of `f2` may change a local that the copy of `f1` takes in
    /// AND some seed writes such a call, and some seed without one is copied
    #[test]
    fn a_nested_mut_call_should_keep_its_statement_uncopied() {
        let (mut nested, mut copied) = (0, 0);
        search_seeds(256, |n| {
            let data = seed(n);
            let mut g = gen_with_nested_callees(&data);
            g.statement(|g| g.mut_call_of(Some(0)));
            let has_copy = g.w.out.rewritten.contains("let mut w");
            if g.w.out.program.contains(", f2(") {
                assert!(!has_copy, "{}", g.w.out.rewritten);
                nested += 1;
            } else if has_copy {
                copied += 1;
            }
            nested > 0 && copied > 0
        });
        assert!(nested > 0 && copied > 0, "{nested} nested, {copied} copied");
    }

    /// GIVEN a `mut` function whose `mut` call passes a plain argument that a block may hold
    /// WHEN the call is written, from many seeds
    /// THEN some seed writes a block `({ ... })` as that argument, and a `mut` call in it
    #[test]
    fn a_mut_call_should_run_in_a_block_in_an_argument_of_a_mut_call() {
        let mut seen = false;
        search_seeds(256, |n| {
            let data = seed(n);
            let mut g = gen_with_local(&data, Ty::Int(IntType::I64), (0, 0), Adds::default());
            g.scope.funcs[0].params.push((Ty::Int(IntType::I64), 0));
            g.scope.funcs[0].muts.push(None);
            g.ctx.mut_fn = true;
            g.statement(|g| g.mut_call_of(Some(0)));
            let (_, block) = g.w.out.program.split_once("({").unwrap_or_default();
            seen |= (block.split_once("f1(")).is_some_and(|(_, args)| args.contains("mut v1"));
            seen
        });
        assert!(seen, "no seed writes a `mut` call in a block");
    }

    /// GIVEN the locals `v1` and `v2` of `i64`, `f1`, which has a `mut` parameter and a plain `i64`
    /// parameter, and `f2`, which has a `mut` parameter and an `i64` result
    /// WHEN a `mut` call of `f1` is written, from many seeds
    /// THEN some seed writes `f2(` with a `mut` place as the plain argument of `f1`
    /// AND some seed passes one local to both calls, and some seed passes two locals
    #[test]
    fn a_mut_call_should_take_a_mut_call_as_a_plain_argument() {
        let (mut same, mut different) = (false, false);
        search_seeds(256, |n| {
            let data = seed(n);
            let mut g = gen_with_nested_callees(&data);
            g.scope.vars.push(Var::new(
                "v2".to_string(),
                Ty::Int(IntType::I64),
                true,
                0,
                0,
                0,
            ));
            g.statement(|g| g.mut_call_of(Some(0)));
            let program = &g.w.out.program;
            if let Some((outer, inner)) = program.split_once(", f2(")
                && let (Some(a), Some(b)) = (outer.rfind("mut v"), inner.find("mut v"))
            {
                let (a, b) = (outer[a + 5..].chars().next(), inner[b + 5..].chars().next());
                same |= a == b;
                different |= a != b;
            }
            same && different
        });
        assert!(
            same,
            "no nested `mut` call names the local of its outer call"
        );
        assert!(different, "no nested `mut` call names another local");
    }

    /// GIVEN fuzz seed 771, whose `pair_mut_call` callee takes two `mut` enum values with floor > 0
    /// WHEN the generator builds the program
    /// THEN it finishes without panicking on `ty.floor() <= max`
    #[test]
    fn pair_mut_call_should_not_panic_on_seed_771() {
        let generated = crate::generate::generate(&seed(771));
        assert!(generated.program.contains("fn main("));
    }
}
