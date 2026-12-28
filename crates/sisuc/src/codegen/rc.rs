//! Reference counting: retaining, releasing and comparing counted values, and the helpers
//! that do it. Each counted type gets one helper of each kind, declared on first use and
//! defined by `define_helpers` in one worklist pass. A string or an array is a value of three
//! words, and an object is a pointer. `@sisu_rc.retain` serves classes, arrays and boxes, while
//! strings use `@sisu_rc.retain.string` and `@sisu_rc.release.string`. Each retain or release
//! helper takes a block or object pointer. An enum is a value, which its `retain`, `release` and
//! `eq` helpers take by address. An enum whose component has boxes also has `walk`, `drain` and
//! `eq_component` helpers (see `codegen/enums.rs`).

use inkwell::attributes::{Attribute, AttributeLoc};
use inkwell::basic_block::BasicBlock;
use inkwell::module::Linkage;
use inkwell::types::{ArrayType, BasicMetadataTypeEnum};
use inkwell::values::{
    BasicMetadataValueEnum, BasicValueEnum, FunctionValue, IntValue, PointerValue,
};
use inkwell::{AddressSpace, FloatPredicate, IntPredicate};

use super::abi::{RC_FAULT_MOVED, RC_FAULT_RELEASE, RC_FAULT_RETAIN};
use super::layout::{HeapBlock, three_words};
use super::{Codegen, POSITIONED};
use crate::conformance::find;
use crate::graph::components;
use crate::tir::{
    ClassId, EnumId, FuncId, Inline, InterfaceId, LocalId, Program, StructId, Type, TypeArgs,
    TypeKind,
};

/// The `==` helper of an array with this many array layers or more gets `noinline` (see
/// `array_layers`). LLVM always inlines a helper that has one caller. Without the cap, the helpers
/// of a deep array become one function: a loop nest as deep as the array. The loop passes then
/// take time that grows with the square of that depth. The cap keeps the nest of one function
/// short.
const EQ_INLINE_LAYERS: u32 = 8;

/// The number of array layers of `ty` down its element chain. A `?` between two arrays does not
/// end the chain: `[[i64?]]` has 2.
fn array_layers(mut ty: Type) -> u32 {
    let mut layers = 0;
    loop {
        match ty.kind() {
            TypeKind::Array(element) => {
                layers += 1;
                ty = element;
            }
            TypeKind::Optional(payload) => ty = payload,
            _ => return layers,
        }
    }
}

/// A kind of helper that a counted type has.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Helper {
    Retain,
    Release,
    Drop,
    Eq,
    Unique,
    /// `@sisu_rc.trim.[T](value)` and `@sisu_rc.trim.string(value)`: return the value, or a copy
    /// in a block of exactly its length and a release of the old block (see `trim`).
    Trim,
    /// `@sisu_rc.concat.string(value, rhs_len) -> value`: makes room for `rhs_len` more bytes
    /// after `value`, in the ways of `concat`. It stores the new length in the header. It
    /// returns the value with the new length, `value.len() + rhs_len`. The caller writes the last
    /// `rhs_len` bytes of that value.
    Concat,
    /// `@sisu_words(value) -> [string]`: splits `value` into slices that share its block.
    Words,
    /// `@sisu_rc.fill.[T](filler, count, at, at_len) -> value`: allocates and fills an array of
    /// `count` copies of a counted `filler`. Panics at `(at, at_len)` on a bad count.
    Fill,
    /// `@sisu_rc.walk.<F>(value, heads)`: releases a value's counted parts, listing its boxes.
    Walk,
    /// `@sisu_rc.drain.<F0>(heads)`: frees the boxes of an enum component, or the objects of
    /// a cycle of classes, on its pending lists.
    Drain,
    /// `@sisu_rc.eq_component.<F0>(kind, a, b)`: `==` on values of a component's member `kind`.
    EqComponent,
    /// `@sisu_rc.unbox.<F>(slot, out) -> ptr`: moves the value out of the box in `slot`, and
    /// gives the box when nothing else holds it.
    Unbox,
    /// `@sisu_rc.free.<F>(token)`: frees a token's box, if it holds one.
    Free,
    /// `@sisu_rc.reuse.<F>(token) -> ptr`: a token's box, or a new block for a box of `F` when
    /// the token is `null`.
    Reuse,
    /// `@sisu_rc.unique_box.<F>(slot)`: makes the box in a boxed field's slot the only holder of
    /// its value, as `Unique` does for an array (see `box_unique`).
    UniqueBox,
    /// `@sisu_show.<T>(sink, value)`: writes the text of a value of an array, a class or an
    /// enum type into a sink, as `print` writes it or as `dbg` does (see `codegen/show.rs`).
    Show(Mode),
    /// `@sisu_show_component.<F0>(sink, kind, value)`: writes the text of a value of member
    /// `kind` of an enum component with boxes.
    ShowComponent(Mode),
    /// `@sisu_assert.format.<T>(value) -> string`: formats one side of a failing comparison
    /// `assert` out of line so functions with many assertions keep LLVM linear at `-O2`.
    AssertFormat,
}

/// What a show helper writes of a class that has no written `to_string`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Mode {
    /// The class's name with its type arguments: what `print` writes.
    Print,
    /// The name and the fields, each labeled and written in `Print` mode: what `dbg` writes.
    Dbg,
}

/// The cycles of classes that hold each other, which `define_drop` frees in a loop. A class
/// holds a class, maybe itself, in a field of type `X` with any number of `?` around it. A field
/// of an array or of an enum is not a hold. A class is in a cycle when a path of holds leads back
/// to it. Then its strongly connected component has two or more classes, or it holds itself.
pub(super) struct ClassCycles {
    /// For each class, the index in `members` of its cycle, when it is in one.
    cycle: Vec<Option<usize>>,
    /// For each class, its index among the classes of its cycle.
    position: Vec<usize>,
    /// The classes of each cycle, in declaration order.
    members: Vec<Vec<ClassId>>,
}

impl ClassCycles {
    /// The classes of the cycle of `class`, in declaration order, when it is in one.
    pub(super) fn members(&self, class: ClassId) -> Option<&[ClassId]> {
        self.cycle[class.0].map(|cycle| self.members[cycle].as_slice())
    }

    /// The index of `class` among the classes of its cycle.
    pub(super) fn position(&self, class: ClassId) -> usize {
        self.position[class.0]
    }

    /// The index among the classes of the cycle of `holder` of the class that a field of type
    /// `field` holds, when `holder` is in a cycle and that class is in it too.
    pub(super) fn link(&self, holder: ClassId, field: Type) -> Option<usize> {
        let held = held_class(field)?;
        let cycle = self.cycle[holder.0]?;
        (self.cycle[held.0] == Some(cycle)).then(|| self.position[held.0])
    }
}

/// The `ClassCycles` of `program`, by `components` of the graph with an edge from each class to
/// each class it holds in a field. It reads every field once.
pub(super) fn class_cycles(program: &Program) -> ClassCycles {
    let held = |ty| held_class(ty).map(|id| id.0);
    let edges: Vec<Vec<usize>> = program
        .classes
        .iter()
        .map(|class| class.fields.iter().filter_map(|f| held(f.ty)).collect())
        .collect();
    let mut groups = vec![Vec::new(); edges.len()];
    for (class, component) in components(&edges).into_iter().enumerate() {
        groups[component].push(class);
    }
    let mut cycles = ClassCycles {
        cycle: vec![None; edges.len()],
        position: vec![0; edges.len()],
        members: Vec::new(),
    };
    for group in groups {
        let loops = group.len() > 1 || group.iter().any(|&class| edges[class].contains(&class));
        if !loops {
            continue;
        }
        for (position, &class) in group.iter().enumerate() {
            cycles.cycle[class] = Some(cycles.members.len());
            cycles.position[class] = position;
        }
        cycles
            .members
            .push(group.into_iter().map(ClassId).collect());
    }
    cycles
}

/// The class that a field of type `ty` holds, through any number of `?`: `C`, `C?`, `C??` and
/// so on hold `C`. `None` for every other type.
fn held_class(mut ty: Type) -> Option<ClassId> {
    while let TypeKind::Optional(payload) = ty.kind() {
        ty = payload;
    }
    match ty.kind() {
        TypeKind::Class(id, _) => Some(id),
        _ => None,
    }
}

/// The type whose helpers a counted-object-shaped `ty` uses: a `string`, a class or an array,
/// with the `?` of a `null` niche removed. The object is a class's pointer, and the block of a
/// string or an array: `counted_pointer` gives it. `None` for every other type, an enum, its
/// optional and an optional of an optional included: those are not objects, and a `None` of
/// theirs is not `null`.
pub(super) fn counted_core(ty: Type) -> Option<Type> {
    match ty.kind() {
        TypeKind::String | TypeKind::Class(..) | TypeKind::Array(_) => Some(ty),
        // One `?` around a pointer keeps its `None` in `null`; no enum's niche is `null`.
        TypeKind::Optional(payload)
            if matches!(
                payload.kind(),
                TypeKind::String | TypeKind::Class(..) | TypeKind::Array(_)
            ) =>
        {
            Some(payload)
        }
        _ => None,
    }
}

#[cfg(test)]
thread_local! {
    /// How many times `define_class_drain` has run on this thread. The helper name is no mark: a
    /// program can spell it, and a recursive enum with the same name gets a `drain` of its own.
    pub(crate) static CLASS_DRAINS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl<'ctx> Codegen<'ctx, '_> {
    /// Declares `sisu_rc.<kind>.<name>` (or `sisu_words` / `sisu_show.*`) on first use and queues
    /// its body. The `kind` is `retain`, `release`, `drop`, `eq`, `unique`, `trim`, `concat`,
    /// `words`, `fill`, `walk`, `drain`, `eq_component`, `unbox`, `free` or `reuse`. The `name` is
    /// a class's or an enum's name, `string`, or `[<element name>]` for an array (`[Node?]`,
    /// `[[i64]]`).
    #[expect(
        clippy::too_many_lines,
        reason = "one arm for each kind of helper reads best in one place"
    )]
    pub(super) fn helper(&self, kind: Helper, ty: Type) -> FunctionValue<'ctx> {
        // A type that holds no class is written the same in both modes, by one helper. Only the
        // `dbg` helper of a type that holds a class asks for a `dbg` component helper, and the
        // component holds a class too.
        let kind = if kind == Helper::Show(Mode::Dbg) && !self.holds_class(ty) {
            Helper::Show(Mode::Print)
        } else {
            kind
        };
        let key = (kind, ty);
        if let Some(function) = self.helpers.borrow().get(&key) {
            return *function;
        }
        let name = self.program.type_name(ty);
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let takes_object = self.context.void_type().fn_type(&[ptr_type.into()], false);
        let (prefix, fn_type) = match kind {
            Helper::Retain => ("retain", takes_object),
            Helper::Release => ("release", takes_object),
            Helper::Drop => ("drop", takes_object),
            Helper::Eq => (
                "eq",
                self.context.bool_type().fn_type(
                    &[self.helper_value(ty), self.helper_value(ty)].concat(),
                    false,
                ),
            ),
            Helper::Unique => ("unique", takes_object),
            Helper::Trim => (
                "trim",
                self.value_type().fn_type(&self.param_types(ty), false),
            ),
            Helper::Concat => (
                "concat",
                self.value_type().fn_type(
                    &[self.param_types(ty), vec![self.context.i64_type().into()]].concat(),
                    false,
                ),
            ),
            Helper::Words => ("", self.value_type().fn_type(&self.param_types(ty), false)),
            Helper::Fill => {
                let element = super::array::element_of(ty);
                let i64_type = self.context.i64_type().into();
                (
                    "fill",
                    self.value_type().fn_type(
                        &[
                            self.param_types(element),
                            vec![i64_type, ptr_type.into(), i64_type],
                        ]
                        .concat(),
                        false,
                    ),
                )
            }
            Helper::Walk => (
                "walk",
                self.context
                    .void_type()
                    .fn_type(&[ptr_type.into(), ptr_type.into()], false),
            ),
            Helper::Drain => ("drain", takes_object),
            Helper::Unbox => (
                "unbox",
                ptr_type.fn_type(&[ptr_type.into(), ptr_type.into()], false),
            ),
            Helper::Free => ("free", takes_object),
            Helper::Reuse => ("reuse", ptr_type.fn_type(&[ptr_type.into()], false)),
            Helper::UniqueBox => ("unique_box", takes_object),
            Helper::Show(_) => (
                "",
                self.context.void_type().fn_type(
                    &[vec![ptr_type.into()], self.helper_value(ty)].concat(),
                    false,
                ),
            ),
            Helper::ShowComponent(_) => (
                "",
                self.context.void_type().fn_type(
                    &[
                        ptr_type.into(),
                        self.context.i32_type().into(),
                        ptr_type.into(),
                    ],
                    false,
                ),
            ),
            Helper::AssertFormat => ("", self.value_type().fn_type(&self.helper_value(ty), false)),
            Helper::EqComponent => (
                "eq_component",
                self.context.bool_type().fn_type(
                    &[
                        self.context.i32_type().into(),
                        ptr_type.into(),
                        ptr_type.into(),
                    ],
                    false,
                ),
            ),
        };
        let symbol = match kind {
            Helper::Words => "sisu_words".to_owned(),
            Helper::Show(Mode::Print) => format!("sisu_show.{name}"),
            Helper::Show(Mode::Dbg) => format!("sisu_show.dbg.{name}"),
            Helper::ShowComponent(Mode::Print) => format!("sisu_show_component.{name}"),
            Helper::ShowComponent(Mode::Dbg) => format!("sisu_show_component.dbg.{name}"),
            Helper::AssertFormat => format!("sisu_assert.format.{name}"),
            _ => format!("sisu_rc.{prefix}.{name}"),
        };
        let function = self
            .module
            .add_function(&symbol, fn_type, Some(Linkage::Internal));
        match kind {
            Helper::Eq => self.mark_eq(function, ty),
            Helper::Show(_) => self.mark_len_params(function, 1, &[ty]),
            Helper::Trim | Helper::Concat | Helper::Words => self.mark_out_of_line(function, ty),
            Helper::Fill => self.mark_out_of_line(function, super::array::element_of(ty)),
            Helper::AssertFormat => {
                self.mark_out_of_line(function, ty);
                function.add_attribute(
                    AttributeLoc::Function,
                    self.context
                        .create_enum_attribute(Attribute::get_named_enum_kind_id("cold"), 0),
                );
            }
            Helper::Retain
            | Helper::Release
            | Helper::Drop
            | Helper::Unique
            | Helper::Walk
            | Helper::Drain
            | Helper::EqComponent
            | Helper::Unbox
            | Helper::Free
            | Helper::Reuse
            | Helper::UniqueBox
            | Helper::ShowComponent(_) => {}
        }
        self.helpers.borrow_mut().insert(key, function);
        self.pending.borrow_mut().push(key);
        function
    }

    /// Gives the `==` helper of the type `ty` the facts of a value's length. An array of
    /// `EQ_INLINE_LAYERS` layers or more also gets `noinline`.
    fn mark_eq(&self, function: FunctionValue<'ctx>, ty: Type) {
        self.mark_len_params(function, 0, &[ty, ty]);
        if array_layers(ty) >= EQ_INLINE_LAYERS {
            self.mark_noinline(function);
        }
    }

    /// Gives a helper that takes a value of the type `ty` the facts of a value's length, and
    /// `noinline`. The helpers are `@sisu_rc.trim.[T]`, `@sisu_rc.trim.string`,
    /// `@sisu_rc.concat.string`, `@sisu_words`, and `@sisu_rc.fill.[T]`. The trim point tests the
    /// common case itself, so the optimizer keeps this call out of line there: the size tests and
    /// the copy would be repeated at each point. The join helper inlined at each `+` would chain
    /// its `phi` nodes through the joins of a function again (#633). Keeping `@sisu_words` out of
    /// line stops recursive callers from absorbing its 256-byte stack span buffer. The fill helper
    /// keeps its loop and sharing branches out of functions with many fills.
    fn mark_out_of_line(&self, function: FunctionValue<'ctx>, ty: Type) {
        self.mark_len_params(function, 0, &[ty]);
        self.mark_noinline(function);
    }

    /// Gives `function` the attribute `noinline`.
    fn mark_noinline(&self, function: FunctionValue<'ctx>) {
        function.add_attribute(
            AttributeLoc::Function,
            self.context
                .create_enum_attribute(Attribute::get_named_enum_kind_id("noinline"), 0),
        );
    }

    /// The parameter types of a helper for one value of the counted type `ty`: an enum or a
    /// struct is passed by the address of its slot, and any other value by the calling
    /// convention.
    fn helper_value(&self, ty: Type) -> Vec<BasicMetadataTypeEnum<'ctx>> {
        if let TypeKind::Enum(..) | TypeKind::Struct(..) = ty.kind() {
            vec![self.context.ptr_type(AddressSpace::default()).into()]
        } else {
            self.param_types(ty)
        }
    }

    /// The value of the parameters of `function` from the `first` that hold one value of the
    /// counted type `ty` at the entry of a helper: the inverse of `helper_args`.
    pub(super) fn helper_params(
        &self,
        function: FunctionValue<'ctx>,
        first: u32,
        ty: Type,
    ) -> BasicValueEnum<'ctx> {
        if let TypeKind::Enum(..) | TypeKind::Struct(..) = ty.kind() {
            function
                .get_nth_param(first)
                .expect("a helper should be declared with a slot pointer for an enum or a struct")
        } else {
            self.joined_params(function, first, &[ty])[0]
        }
    }

    /// The arguments that pass `value` to a helper for `ty`; see `helper_value`.
    pub(super) fn helper_args(
        &self,
        ty: Type,
        value: BasicValueEnum<'ctx>,
    ) -> Vec<BasicMetadataValueEnum<'ctx>> {
        if let TypeKind::Enum(..) | TypeKind::Struct(..) = ty.kind() {
            vec![value.into()]
        } else {
            self.split(ty, value)
        }
    }

    /// Defines the counting helpers, which take their object without taking ownership.
    /// `@sisu_rc.retain` adds 1 to the count of a class, an array or a box. `@sisu_rc.release.<C>`
    /// subtracts 1 and at 0 calls `@sisu_rc.drop.<C>`, which releases each counted field and frees
    /// the object. `@sisu_rc.retain.string` and `@sisu_rc.release.string` handle strings and skip
    /// static blocks. All return at once on `null`. Drop does not recurse on a field of a class in
    /// its own cycle: see `define_drop`.
    /// `@sisu_rc.eq.<C>` is `==` on two objects with a written `Eq`; see `define_written_eq`.
    /// The `match` below handles `show` and written `eq`, then routes enums, structs and strings.
    /// Next it handles `release`, then routes arrays and classes. Defining a body can declare more
    /// helpers, so this runs until none is left to define.
    pub(super) fn define_helpers(&self) {
        let (object, done) = self.helper_entry(self.rc_retain);
        self.check_count(object, RC_FAULT_RETAIN);
        self.add_to_count(object, self.context.i64_type().const_int(1, false));
        self.branch_to(done);
        loop {
            let next = self.pending.borrow_mut().pop();
            let Some((kind, ty)) = next else {
                break;
            };
            let function = self.helpers.borrow()[&(kind, ty)];
            match (kind, ty.kind()) {
                (Helper::Show(mode), _) => self.define_show(function, ty, mode),
                (Helper::AssertFormat, _) => self.define_assert_format(function, ty),
                (Helper::ShowComponent(mode), _) => {
                    let id = ty
                        .inline_type()
                        .expect("only an enum or a struct should be queued for a component helper");
                    self.define_show_component(id, function, mode);
                }
                (Helper::Eq, TypeKind::Class(..) | TypeKind::Enum(..) | TypeKind::Struct(..))
                    if self.written_eq(ty).is_some() =>
                {
                    self.define_written_eq(function, ty);
                }
                (_, TypeKind::Enum(id, _)) => {
                    self.define_inline_helper(kind, Inline::Enum(id), function);
                }
                (_, TypeKind::Struct(id, _)) => {
                    self.define_inline_helper(kind, Inline::Struct(id), function);
                }
                (_, TypeKind::String) => self.define_string_helper(kind, function),
                (Helper::Release, _) => self.define_release(function, ty),
                (Helper::Retain, _) => {
                    unreachable!(
                        "`count_object` and `retain_or_release_at` should queue a `retain` helper only for types routed above"
                    )
                }
                (_, TypeKind::Array(element)) => self.define_array_helper(kind, element, function),
                (Helper::Drop, _) => self.define_drop(function, ty),
                (Helper::Drain, _) => self.define_class_drain(function, ty),
                (Helper::Eq, _) => {
                    unreachable!(
                        "only a class with a written `Eq` should be queued for a class `eq` helper"
                    )
                }
                (
                    Helper::Unique | Helper::Trim | Helper::Concat | Helper::Words | Helper::Fill,
                    _,
                ) => {
                    unreachable!(
                        "`helper` should queue a helper of this kind only for an array or a string"
                    )
                }
                (Helper::Walk | Helper::EqComponent, _) => {
                    unreachable!("only an enum or a struct should be queued for a component helper")
                }
                (Helper::Unbox | Helper::Free | Helper::Reuse | Helper::UniqueBox, _) => {
                    unreachable!("only an enum or a struct should be queued for a box's helper")
                }
            }
        }
    }

    /// `@sisu_rc.release.<C>`: subtracts 1 from the count, and at 0 drops the object or array.
    fn define_release(&self, function: FunctionValue<'ctx>, ty: Type) {
        let (object, done) = self.helper_entry(function);
        let drop_block = self.context.append_basic_block(function, "drop");
        self.decrement(object, drop_block, done);
        self.builder.position_at_end(drop_block);
        self.call(self.helper(Helper::Drop, ty), &[object.into()]);
        self.branch_to(done);
    }

    /// `@sisu_rc.drop.<C>`: frees the object, and in the same frame each object that it holds the
    /// last reference to, at any depth, in the cycle of classes of `C` (see `class_cycles`).
    /// A field of a class in the cycle that holds an object loses 1 from its object's count. At 0,
    /// that object goes onto the pending list of its class, linked to the old head through its
    /// count word, which is dead by then. Every other counted field goes through `release_at`.
    /// A loop reads every field of an object, frees it, then takes the next object off a list.
    /// No other holder reaches a listed object, so no RC check reads that word. A class in no
    /// cycle has no loop. A class that is alone in its cycle loops in its own frame. Else the
    /// object is already dead, its count 0 from `release`, so it only goes onto the list of
    /// its class, with no decrement, and `@sisu_rc.drain.<C0>` of the first class `C0` of the
    /// cycle runs the loop for the cycle. So the code for a cycle is as large as the cycle.
    fn define_drop(&self, drop: FunctionValue<'ctx>, ty: Type) {
        let TypeKind::Class(id, _) = ty.kind() else {
            unreachable!("only a class type should reach the class helper bodies")
        };
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let entry = self.context.append_basic_block(drop, "entry");
        self.builder.position_at_end(entry);
        let exit = self.begin_drop(drop, ty);
        let Some(members) = self.analyses.class_cycles.members(id) else {
            self.release_class_fields(id, param(drop), None);
            self.free_class(id, param(drop));
            self.end_drop(exit);
            return;
        };
        let heads_type = self.heads_type(members.len());
        let heads = self.entry_alloca_heads(heads_type);
        if members.len() > 1 {
            let head = self.head(heads_type, heads, self.analyses.class_cycles.position(id));
            self.store(head, param(drop).into());
            // The object is the whole list, so the link in its count word ends it.
            self.store(param(drop), ptr_type.const_null().into());
            let first = Type::intern(TypeKind::Class(members[0], TypeArgs::NONE));
            self.call(self.helper(Helper::Drain, first), &[heads.into()]);
            self.end_drop(exit);
            return;
        }
        let head = self.head(heads_type, heads, 0);
        let (body, done) = (
            self.context.append_basic_block(drop, "loop"),
            self.context.append_basic_block(drop, "done"),
        );
        // The block where the loop starts: `begin_drop` may have moved the builder out of `entry`.
        let start = self.builder.get_insert_block().expect(POSITIONED);
        self.branch_to(body);
        self.builder.position_at_end(body);
        let phi = self
            .builder
            .build_phi(ptr_type, "object")
            .expect(POSITIONED);
        phi.add_incoming(&[(&param(drop), start)]);
        let object = phi.as_basic_value().into_pointer_value();
        self.release_class_fields(id, object, Some((heads_type, heads)));
        self.free_class(id, object);
        let take = self.context.append_basic_block(drop, "take");
        let taken = self
            .builder
            .build_load(ptr_type, head, "taken")
            .expect(POSITIONED)
            .into_pointer_value();
        let null = self.builder.build_is_null(taken, "null").expect(POSITIONED);
        self.branch_on(null, done, take);
        self.builder.position_at_end(take);
        let following = self
            .builder
            .build_load(ptr_type, taken, "following")
            .expect(POSITIONED);
        self.store(head, following);
        phi.add_incoming(&[(&taken, take)]);
        self.branch_to(body);
        self.builder.position_at_end(done);
        self.end_drop(exit);
    }

    /// `@sisu_rc.drain.<C0>(heads)`, for the cycle of classes whose first class is `C0`: while
    /// some list in `heads` is not empty, takes the object at the head of the first such list,
    /// makes the next object its head, releases the fields of the object
    /// (`release_class_fields`) and frees it. It runs in one frame, however many objects it
    /// frees. It scans the heads from the first for each object, so it costs the number of
    /// objects times the number of classes in the cycle, as the drain of an enum component does.
    fn define_class_drain(&self, function: FunctionValue<'ctx>, ty: Type) {
        #[cfg(test)]
        CLASS_DRAINS.set(CLASS_DRAINS.get() + 1);
        let TypeKind::Class(first, _) = ty.kind() else {
            unreachable!("only a class type should reach the class helper bodies")
        };
        let members = self.analyses.class_cycles.members(first).expect(
            "only the first class of a cycle should get a `drain` helper, and it has a cycle",
        );
        let heads = param(function);
        let entry = self.context.append_basic_block(function, "entry");
        self.builder.position_at_end(entry);
        let heads_type = self.heads_type(members.len());
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let block = |name| self.context.append_basic_block(function, name);
        let next = block("drain");
        self.branch_to(next);
        self.builder.position_at_end(next);
        for (index, &member) in members.iter().enumerate() {
            let head = self.head(heads_type, heads, index);
            let object = self
                .builder
                .build_load(ptr_type, head, "object")
                .expect(POSITIONED)
                .into_pointer_value();
            let (take, empty) = (block("take"), block("empty"));
            let null = self
                .builder
                .build_is_null(object, "null")
                .expect(POSITIONED);
            self.branch_on(null, empty, take);
            self.builder.position_at_end(take);
            let following = self
                .builder
                .build_load(ptr_type, object, "following")
                .expect(POSITIONED);
            self.store(head, following);
            self.release_class_fields(member, object, Some((heads_type, heads)));
            self.free_class(member, object);
            self.branch_to(next);
            self.builder.position_at_end(empty);
        }
        self.builder.build_return(None).expect(POSITIONED);
    }

    /// Releases each counted field of the object of class `id` at `object`. When `heads` is
    /// given, a field of a class in the cycle of `id` is a link: `C` under any number of `?`. A
    /// link with no value in some layer, or `null`, is skipped. Another link loses 1
    /// from its object's count, and at 0 the object becomes the head of its class's list, linked
    /// to the old head through its count word. Every other counted field goes through
    /// `release_at`.
    fn release_class_fields(
        &self,
        id: ClassId,
        object: PointerValue<'ctx>,
        heads: Option<(ArrayType<'ctx>, PointerValue<'ctx>)>,
    ) {
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let block = |name| {
            self.context
                .append_basic_block(self.current_function(), name)
        };
        for (index, field) in self.program.classes[id.0].fields.iter().enumerate() {
            let place = self.field_ptr(id, object, index);
            let Some(((heads_type, heads), position)) =
                heads.zip(self.analyses.class_cycles.link(id, field.ty))
            else {
                if field
                    .ty
                    .is_counted(&self.program.enums, &self.program.structs)
                {
                    self.release_at(place, field.ty);
                }
                continue;
            };
            let (live, last, next) = (block("link"), block("link.last"), block("link.next"));
            let mut child = self.load_value(field.ty, place);
            let mut ty = field.ty;
            // Each `?` that is not the `null` niche of a pointer has its own flag: a layer with
            // no value holds nothing to release.
            while counted_core(ty).is_none() {
                let TypeKind::Optional(payload) = ty.kind() else {
                    unreachable!("a link field should be a class under some `?`")
                };
                let some = block("link.some");
                self.branch_on(self.has_value(ty, child, "flag"), some, next);
                self.builder.position_at_end(some);
                child = self.optional_value(ty, child, "payload");
                ty = payload;
            }
            let child = child.into_pointer_value();
            let null = self.builder.build_is_null(child, "null").expect(POSITIONED);
            self.branch_on(null, next, live);
            self.builder.position_at_end(live);
            self.decrement(child, last, next);
            self.builder.position_at_end(last);
            let head = self.head(heads_type, heads, position);
            let old = self
                .builder
                .build_load(ptr_type, head, "old")
                .expect(POSITIONED);
            self.store(child, old);
            self.store(head, child.into());
            self.branch_to(next);
            self.builder.position_at_end(next);
        }
    }

    /// Frees the object of class `id` at `object`, with the size and alignment it has.
    fn free_class(&self, id: ClassId, object: PointerValue<'ctx>) {
        let (size, align) = self.heap_size(&HeapBlock::Class(id));
        self.emit_free(object, size, align);
    }

    /// The method of the written `Eq` of the class, enum or struct `ty`, when the program has a
    /// record for it. After `mono` each record is concrete, so the lookup is exact.
    pub(super) fn written_eq(&self, ty: Type) -> Option<FuncId> {
        self.written_method(ty, self.program.lang.eq)
    }

    /// The method of the written `Display` of the class, enum or struct `ty`, its `to_string`,
    /// when the program has a record for it.
    pub(super) fn written_display(&self, ty: Type) -> Option<FuncId> {
        self.written_method(ty, self.program.lang.display)
    }

    fn written_method(&self, ty: Type, interface: InterfaceId) -> Option<FuncId> {
        let (k, _) = find(&self.program.conformances, interface, ty, TypeArgs::NONE)?;
        self.program
            .conformances
            .get(interface, k)
            .methods
            .first()
            .copied()
    }

    /// `@sisu_rc.eq.<T>(a, b)` for a class, an enum or a struct `ty` whose `Eq` is written: a call
    /// of its `eq`, with each part passed as the method's final `borrowed` flags say. A parameter
    /// that is not borrowed is owned by the callee, which releases it, so the helper retains the
    /// part first. A class tests for `null` first, as the generated helper does; there is no look
    /// at the same pointer, since a written `eq` need not be reflexive.
    fn define_written_eq(&self, function: FunctionValue<'ctx>, ty: Type) {
        let method = self
            .written_eq(ty)
            .expect("a type with a written `eq` should have a record");
        let borrowed = &self.mir.functions[method.0].borrowed;
        let parameter = |n| {
            function
                .get_nth_param(n)
                .expect("the generated `eq` helper should be declared with two parameters")
                .into_pointer_value()
        };
        let (a, b) = if let TypeKind::Class(..) = ty.kind() {
            // The blocks that `eq_entry` returns answer the `null` cases; both are real here.
            let (a, b, _, _) = self.eq_entry(function, ty, false);
            (a.into_pointer_value(), b.into_pointer_value())
        } else {
            let entry = self.context.append_basic_block(function, "entry");
            self.builder.position_at_end(entry);
            (parameter(0), parameter(1))
        };
        let result = self.call_written_eq(method, ty, [a, b], borrowed);
        self.builder.build_return(Some(&result)).expect(POSITIONED);
    }

    /// A call of the written `eq` `method` on the values of type `ty` at `places`: a class is the
    /// pointer itself, and an enum or a struct is read by address. A part is retained first when
    /// the method owns its parameter.
    pub(super) fn call_written_eq(
        &self,
        method: FuncId,
        ty: Type,
        places: [PointerValue<'ctx>; 2],
        borrowed: &[bool],
    ) -> IntValue<'ctx> {
        let values = places.map(|place| {
            if let TypeKind::Enum(..) | TypeKind::Struct(..) = ty.kind() {
                self.load_value(ty, place)
            } else {
                place.into()
            }
        });
        for (value, &keeps) in values.iter().zip(borrowed) {
            if !keeps {
                self.retain(*value, ty);
            }
        }
        let args: Vec<_> = values
            .iter()
            .flat_map(|&value| self.split(ty, value))
            .collect();
        self.call_written(method, &args)
            .expect("a written `eq` should return a `bool`")
            .into_int_value()
    }

    /// Starts `eq` helper `function` for a type that is `reflexive` or not: returns its two
    /// parameters, as values of `ty`, and the blocks that return `true` and `false`. It returns
    /// `true` at once for what `equal_at_once` finds equal (for a reflexive array or string, the
    /// same data and length), and `false` when one object is `null`; the builder is left where
    /// both are real, and distinct when `reflexive`.
    pub(super) fn eq_entry(
        &self,
        function: FunctionValue<'ctx>,
        ty: Type,
        reflexive: bool,
    ) -> (
        BasicValueEnum<'ctx>,
        BasicValueEnum<'ctx>,
        BasicBlock<'ctx>,
        BasicBlock<'ctx>,
    ) {
        let entry = self.context.append_basic_block(function, "entry");
        let (equal, unequal) = self.eq_returns(function);
        // `joined_params` may emit instructions, so the builder goes to `entry` first.
        self.builder.position_at_end(entry);
        let [a, b] = self.joined_params(function, 0, &[ty, ty])[..] else {
            unreachable!("two types should give two values");
        };
        // The objects are the pointers of classes, and the blocks of arrays and strings. A value
        // that covers only part of its block, as a slice does, is the same value as another only
        // when it has the same data and length too.
        let (block_a, block_b) = (self.counted_pointer(ty, a), self.counted_pointer(ty, b));
        let at_once = if reflexive && three_words(ty) {
            // The same data and length are the same bytes or elements, whatever the blocks are.
            let same_data = self.same_object(self.value_data(a), self.value_data(b));
            let same_len = self.int_compare(IntPredicate::EQ, self.value_len(a), self.value_len(b));
            self.builder
                .build_and(same_data, same_len, "same_value")
                .expect(POSITIONED)
        } else {
            self.equal_at_once(reflexive, block_a, block_b)
        };
        self.compare_at_once(at_once, true, block_a, block_b, equal, unequal);
        (a, b, equal, unequal)
    }

    /// The blocks of `eq` helper `function` that return `true` and `false`.
    pub(super) fn eq_returns(
        &self,
        function: FunctionValue<'ctx>,
    ) -> (BasicBlock<'ctx>, BasicBlock<'ctx>) {
        let bool_type = self.context.bool_type();
        let [equal, unequal] = [(1, "equal"), (0, "unequal")].map(|(value, name)| {
            let at = self.context.append_basic_block(function, name);
            self.builder.position_at_end(at);
            self.builder
                .build_return(Some(&bool_type.const_int(value, false)))
                .expect(POSITIONED);
            at
        });
        (equal, unequal)
    }

    /// Compares the pointers `a` and `b` of a counted type with no look inside: branches to
    /// `equal` when `at_once` says they are equal, and, when either may be `null` (`nullable`), to
    /// `unequal` when only one is. Leaves the builder where they are two pointers to compare by
    /// what they point at.
    pub(super) fn compare_at_once(
        &self,
        at_once: IntValue<'ctx>,
        nullable: bool,
        a: PointerValue<'ctx>,
        b: PointerValue<'ctx>,
        equal: BasicBlock<'ctx>,
        unequal: BasicBlock<'ctx>,
    ) {
        let function = self.current_function();
        let differ = self.context.append_basic_block(function, "differ");
        self.branch_on(at_once, equal, differ);
        self.builder.position_at_end(differ);
        if nullable {
            let distinct = self.context.append_basic_block(function, "distinct");
            let null = |pointer| {
                self.builder
                    .build_is_null(pointer, "null")
                    .expect(POSITIONED)
            };
            let either_null = self
                .builder
                .build_or(null(a), null(b), "either_null")
                .expect(POSITIONED);
            self.branch_on(either_null, unequal, distinct);
            self.builder.position_at_end(distinct);
        }
    }

    /// Whether two pointers of a counted type are equal with no look inside: the same pointer
    /// when the type is `reflexive`, else both `null`. One block or object that holds a `nan`
    /// is not equal to itself, so only a reflexive type may stop at the same pointer.
    pub(super) fn equal_at_once(
        &self,
        reflexive: bool,
        a: PointerValue<'ctx>,
        b: PointerValue<'ctx>,
    ) -> IntValue<'ctx> {
        if reflexive {
            return self.same_object(a, b);
        }
        let null = |object| {
            self.builder
                .build_is_null(object, "null")
                .expect(POSITIONED)
        };
        self.builder
            .build_and(null(a), null(b), "both_null")
            .expect(POSITIONED)
    }

    /// Whether every value of `ty` is `==` to itself. It is not when an `f64` is reachable from
    /// it. The `f64` can be the type itself, an optional's payload or an array's element. It can
    /// also be a field of a class, an enum or a struct that the type reaches, boxed or inline.
    /// `unreflexive` answers it for a class, an enum or a struct.
    pub(super) fn reflexive(&self, ty: Type) -> bool {
        let unreflexive = |node: usize| self.analyses.unreflexive[node];
        match unwrapped(ty).kind() {
            TypeKind::Float(_) => false,
            TypeKind::Class(id, _) => !unreflexive(id.0),
            TypeKind::Enum(id, _) => !unreflexive(enum_node(self.program, id)),
            TypeKind::Struct(id, _) => !unreflexive(struct_node(self.program, id)),
            _ => true,
        }
    }

    /// Whether `lhs` and `rhs`, of type `ty`, are equal: `==` without releasing them.
    pub(super) fn equal(
        &self,
        ty: Type,
        lhs: BasicValueEnum<'ctx>,
        rhs: BasicValueEnum<'ctx>,
    ) -> IntValue<'ctx> {
        if let Some(core) = counted_core(ty) {
            return self.call_eq(core, lhs, rhs);
        }
        let payload = match ty.kind() {
            TypeKind::Enum(..) | TypeKind::Struct(..) => {
                return self.equal_at(ty, self.value_slot(lhs), self.value_slot(rhs));
            }
            TypeKind::Optional(payload) => payload,
            // All `unit` values are equal.
            TypeKind::Unit => return self.context.bool_type().const_all_ones(),
            _ => return self.scalar_equal(lhs, rhs),
        };
        let value = |optional| self.optional_value(ty, optional, "part");
        let (fa, fb) = (
            self.has_value(ty, lhs, "part"),
            self.has_value(ty, rhs, "part"),
        );
        let flags = self.int_compare(IntPredicate::EQ, fa, fb);
        if let TypeKind::Enum(..) | TypeKind::Struct(..) | TypeKind::Optional(_) = payload.kind() {
            // Equal flags decide, unless both are set: a `None`'s payload is never read.
            let function = self.current_function();
            let both = self.builder.build_and(fa, fb, "both").expect(POSITIONED);
            let (decided, compare, done) = (
                self.current_block(),
                self.context.append_basic_block(function, "some.both"),
                self.context.append_basic_block(function, "some.equal"),
            );
            self.builder
                .build_conditional_branch(both, compare, done)
                .expect(POSITIONED);
            self.builder.position_at_end(compare);
            let values = self.equal(payload, value(lhs), value(rhs));
            let compared = self.current_block();
            self.branch_to(done);
            self.builder.position_at_end(done);
            return self
                .phi(
                    self.context.bool_type(),
                    &[(flags, decided), (values, compared)],
                )
                .into_int_value();
        }
        // `fa == fb && (!fa || va == vb)` on flags `f` and values `v`, with no branch.
        let values = self.equal(payload, value(lhs), value(rhs));
        let none = self.builder.build_not(fa, "none").expect(POSITIONED);
        let values = self
            .builder
            .build_or(none, values, "values")
            .expect(POSITIONED);
        self.builder
            .build_and(flags, values, "equal")
            .expect(POSITIONED)
    }

    /// Whether the values of type `ty` at `a` and `b` are equal, as `equal` says. A reflexive
    /// zero-sized struct is always equal; another enum or struct goes to its helper by address,
    /// with no copy; any other type is loaded.
    pub(super) fn equal_at(
        &self,
        ty: Type,
        a: PointerValue<'ctx>,
        b: PointerValue<'ctx>,
    ) -> IntValue<'ctx> {
        if let TypeKind::Struct(id, _) = ty.kind()
            && self.is_empty(self.structs[id.0].ty.into())
            && self.reflexive(ty)
        {
            return self.context.bool_type().const_all_ones();
        }
        if let TypeKind::Enum(..) | TypeKind::Struct(..) = ty.kind() {
            return self.call_eq(ty, a.into(), b.into());
        }
        self.equal(ty, self.load_value(ty, a), self.load_value(ty, b))
    }

    /// The value of type `ty` at `place`.
    pub(super) fn load_value(&self, ty: Type, place: PointerValue<'ctx>) -> BasicValueEnum<'ctx> {
        self.load_place(ty, place, "field", None)
    }

    /// A call of the `eq` helper of `ty` on `a` and `b`.
    fn call_eq(
        &self,
        ty: Type,
        a: BasicValueEnum<'ctx>,
        b: BasicValueEnum<'ctx>,
    ) -> IntValue<'ctx> {
        self.builder
            .build_call(
                self.helper(Helper::Eq, ty),
                &[self.helper_args(ty, a), self.helper_args(ty, b)].concat(),
                "eq",
            )
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("the generated `eq` helper should return a `bool`")
            .into_int_value()
    }

    /// Whether two scalars are equal: an `f64` to IEEE 754, so `nan` equals nothing and `-0.0`
    /// equals `0.0`.
    fn scalar_equal(&self, lhs: BasicValueEnum<'ctx>, rhs: BasicValueEnum<'ctx>) -> IntValue<'ctx> {
        match (lhs, rhs) {
            (BasicValueEnum::FloatValue(l), BasicValueEnum::FloatValue(r)) => {
                self.float_compare(FloatPredicate::OEQ, l, r)
            }
            _ => self.int_compare(IntPredicate::EQ, lhs.into_int_value(), rhs.into_int_value()),
        }
    }

    /// Subtracts 1 from the count of `object`, then branches to `at_zero` if it is 0, else to
    /// `otherwise`.
    pub(super) fn decrement(
        &self,
        object: PointerValue<'ctx>,
        at_zero: BasicBlock<'ctx>,
        otherwise: BasicBlock<'ctx>,
    ) {
        let minus_one = self
            .context
            .i64_type()
            .const_int((-1_i64).cast_unsigned(), false);
        self.check_count(object, RC_FAULT_RELEASE);
        let count = self.add_to_count(object, minus_one);
        let zero = self.int_compare(
            IntPredicate::EQ,
            count,
            self.context.i64_type().const_zero(),
        );
        self.builder
            .build_conditional_branch(zero, at_zero, otherwise)
            .expect(POSITIONED);
    }

    /// With the RC checks, calls `sisu_rc_fault(kind)`, which never returns, when `count` is below
    /// 1: `RC_FAULT_RETAIN` for a retain or a fill's sharing, `RC_FAULT_RELEASE` for a release or
    /// `unique`. Continues in a fresh block.
    pub(super) fn check_loaded_count(&self, count: IntValue<'ctx>, kind: u64) {
        if self.rc_fault.is_none() {
            return;
        }
        let dead = self.int_compare(
            IntPredicate::SLT,
            count,
            self.context.i64_type().const_int(1, false),
        );
        self.fault_if(dead, kind);
    }

    /// With the RC checks, loads the count of `object` and passes it to `check_loaded_count`.
    pub(super) fn check_count(&self, object: PointerValue<'ctx>, kind: u64) {
        if self.rc_fault.is_none() {
            return;
        }
        let count = self.load_count(object, "old");
        self.check_loaded_count(count, kind);
    }

    /// With the RC checks, calls `sisu_rc_fault(RC_FAULT_MOVED)` when `local` is a whole
    /// `string`, class or array local whose slot is `null`: a read of a local after it was
    /// moved. A scope release reads such a slot by design and does not come here. Enums and
    /// optionals are not checked: an enum is not a pointer, and `None` is `null`.
    pub(super) fn check_not_moved(&self, local: LocalId) {
        let ty = self.types[local.0];
        if self.rc_fault.is_none() || counted_core(ty) != Some(ty) {
            return;
        }
        let slot = self.counted_pointer(ty, self.load_local(local));
        let null = self.builder.build_is_null(slot, "moved").expect(POSITIONED);
        self.fault_if(null, RC_FAULT_MOVED);
    }

    /// Branches on `dead` to a block that calls `sisu_rc_fault(kind)`, which never returns, and
    /// continues in a fresh block. Does nothing without the RC checks.
    fn fault_if(&self, dead: IntValue<'ctx>, kind: u64) {
        let Some(fault) = self.rc_fault else {
            return;
        };
        let function = self.current_function();
        let fault_block = self.context.append_basic_block(function, "rc.fault");
        let ok = self.context.append_basic_block(function, "rc.ok");
        self.builder
            .build_conditional_branch(dead, fault_block, ok)
            .expect(POSITIONED);
        self.builder.position_at_end(fault_block);
        let kind = self.context.i32_type().const_int(kind, false);
        self.call(fault, &[kind.into()]);
        self.builder.build_unreachable().expect(POSITIONED);
        self.builder.position_at_end(ok);
    }

    /// Starts helper `function`, which returns at once when its object is `null`. Leaves the
    /// builder in the block for a real object; returns the object and the returning block.
    pub(super) fn helper_entry(
        &self,
        function: FunctionValue<'ctx>,
    ) -> (PointerValue<'ctx>, BasicBlock<'ctx>) {
        let entry = self.context.append_basic_block(function, "entry");
        let counted = self.context.append_basic_block(function, "object");
        let done = self.context.append_basic_block(function, "done");
        let object = param(function);
        self.builder.position_at_end(entry);
        let null = self
            .builder
            .build_is_null(object, "null")
            .expect(POSITIONED);
        self.builder
            .build_conditional_branch(null, done, counted)
            .expect(POSITIONED);
        self.builder.position_at_end(done);
        self.builder.build_return(None).expect(POSITIONED);
        self.builder.position_at_end(counted);
        (object, done)
    }

    /// Adds `delta` to the count of `object`, element 0; returns the new count.
    pub(super) fn add_to_count(
        &self,
        object: PointerValue<'ctx>,
        delta: IntValue<'ctx>,
    ) -> IntValue<'ctx> {
        let count = self.load_count(object, "count");
        let count = self
            .builder
            .build_int_add(count, delta, "count")
            .expect(POSITIONED);
        self.store_count(object, count);
        count
    }

    /// Makes the array in `slot`, of array type `ty`, the only holder of its block:
    /// `@sisu_rc.unique.[T]` copies the block into `slot` when another holder shares it.
    pub(super) fn unique(&self, slot: PointerValue<'ctx>, ty: Type) {
        self.call(self.helper(Helper::Unique, ty), &[slot.into()]);
    }

    /// Makes the box in `slot`, of a boxed field of type `ty`, the only holder of its value:
    /// `@sisu_rc.unique_box.<F>` copies the value into a new box when another holder shares it.
    pub(super) fn box_unique(&self, slot: PointerValue<'ctx>, ty: Type) {
        self.call(self.helper(Helper::UniqueBox, ty), &[slot.into()]);
    }

    /// Adds 1 to the count of each reference `value` holds when `ty` is counted.
    pub(super) fn retain(&self, value: BasicValueEnum<'ctx>, ty: Type) {
        self.retain_or_release(Helper::Retain, value, ty);
    }

    /// Releases each reference `value` holds when `ty` is counted.
    pub(super) fn release(&self, value: BasicValueEnum<'ctx>, ty: Type) {
        self.retain_or_release(Helper::Release, value, ty);
    }

    /// `retain` of the value of type `ty` at `place`; `ty` must be a counted type.
    pub(super) fn retain_at(&self, place: PointerValue<'ctx>, ty: Type) {
        self.retain_or_release_at(Helper::Retain, place, ty);
    }

    /// `release` of the value of type `ty` at `place`; `ty` must be a counted type.
    pub(super) fn release_at(&self, place: PointerValue<'ctx>, ty: Type) {
        self.retain_or_release_at(Helper::Release, place, ty);
    }

    /// `retain_or_release` of the value of type `ty` at `place`. An enum or a struct goes to its
    /// helper by address, with no copy; any other type is loaded. `ty` must be a counted
    /// type: unlike `retain_or_release`, this does not check.
    fn retain_or_release_at(&self, kind: Helper, place: PointerValue<'ctx>, ty: Type) {
        if let TypeKind::Enum(..) | TypeKind::Struct(..) = ty.kind() {
            self.call(self.helper(kind, ty), &[place.into()]);
        } else if three_words(ty) {
            // Only the block is counted, and it is the first word.
            let block = self.load_pointer(place);
            self.count_object(kind, ty, block);
        } else {
            self.retain_or_release(kind, self.load_value(ty, place), ty);
        }
    }

    /// `retain` or `release` of `object`, the pointer of a class, or the block of a string or an
    /// array, `null` for a `None`; `ty` is the type of its value, or the optional of it.
    fn count_object(&self, kind: Helper, ty: Type, object: PointerValue<'ctx>) {
        let core = counted_core(ty).expect("an object should be counted");
        let function = match kind {
            Helper::Retain if core == Type::STRING => self.helper(Helper::Retain, Type::STRING),
            Helper::Retain => self.rc_retain,
            _ => self.helper(Helper::Release, core),
        };
        self.call(function, &[object.into()]);
    }

    /// `retain` or `release`, as `kind` says. A string, object or array counts its block or
    /// itself, `null` for `None`; an enum or a struct goes to its helper by address. The payload
    /// of any other optional is counted only when the optional holds a value, one layer at a time.
    fn retain_or_release(&self, kind: Helper, value: BasicValueEnum<'ctx>, ty: Type) {
        if ty.is_counted(&self.program.enums, &self.program.structs) {
            self.count_counted(kind, value, ty);
        }
    }

    /// Retains or releases a value of the counted type `ty`. `retain_or_release` checks
    /// `is_counted` once, because the payload of a counted optional is also counted.
    fn count_counted(&self, kind: Helper, value: BasicValueEnum<'ctx>, ty: Type) {
        if counted_core(ty).is_some() {
            self.count_object(kind, ty, self.counted_pointer(ty, value));
            return;
        }
        match ty.kind() {
            TypeKind::Enum(..) | TypeKind::Struct(..) => {
                self.retain_or_release_at(kind, self.value_slot(value), ty);
            }
            TypeKind::Any(..) if kind == Helper::Retain => self.retain_any(value),
            TypeKind::Any(..) => self.release_any(value),
            TypeKind::Optional(payload) => {
                let function = self.current_function();
                let some = self.context.append_basic_block(function, "some");
                let done = self.context.append_basic_block(function, "some.done");
                self.builder
                    .build_conditional_branch(self.has_value(ty, value, "flag"), some, done)
                    .expect(POSITIONED);
                self.builder.position_at_end(some);
                let value = self.optional_value(ty, value, "payload");
                self.count_counted(kind, value, payload);
                self.branch_to(done);
                self.builder.position_at_end(done);
            }
            _ => {
                unreachable!("`retain_or_release` should pass only a type that `is_counted` counts")
            }
        }
    }
}

/// The single parameter of a counting helper: the object or array, or `unique`'s slot.
pub(super) fn param(function: FunctionValue<'_>) -> PointerValue<'_> {
    function
        .get_nth_param(0)
        .expect("a counting helper should be declared with one pointer parameter")
        .into_pointer_value()
}

/// `ty` with any `?` and `[ ]` around it removed.
fn unwrapped(mut ty: Type) -> Type {
    while let TypeKind::Optional(inner) | TypeKind::Array(inner) = ty.kind() {
        ty = inner;
    }
    ty
}

/// The node of the enum `id` in the graph of `reaching_unreflexive`: the classes come first.
fn enum_node(program: &Program, id: EnumId) -> usize {
    program.classes.len() + id.0
}

/// The node of the struct `id` in the graph of `reaching_unreflexive`: the structs come after the
/// classes and the enums.
fn struct_node(program: &Program, id: StructId) -> usize {
    program.classes.len() + program.enums.len() + id.0
}

/// Which classes, then which enums, then which structs, of `program` reach an `f64` or a written
/// `eq` through their fields (see `Codegen::reflexive`). The types with a field of `f64` seed it.
/// So do the types that have a written `Eq`, since a written `eq` need not be reflexive. Each
/// class, enum or struct with a field of a type already in it joins, by a worklist over the
/// reversed field graph. Every field is read once.
pub(super) fn reaching_unreflexive(program: &Program) -> Vec<bool> {
    let classes = program.classes.len();
    let node_count = classes + program.enums.len() + program.structs.len();
    let mut reaches = vec![false; node_count];
    let mut holders: Vec<Vec<usize>> = vec![Vec::new(); node_count];
    let class_fields = program
        .classes
        .iter()
        .enumerate()
        .flat_map(|(node, class)| class.fields.iter().map(move |field| (node, field.ty)));
    let enum_fields = program.enums.iter().enumerate().flat_map(|(id, decl)| {
        let fields = decl.variants.iter().flat_map(|variant| &variant.fields);
        fields.map(move |field| (enum_node(program, EnumId(id)), field.ty))
    });
    let struct_fields = program.structs.iter().enumerate().flat_map(|(id, decl)| {
        let node = struct_node(program, StructId(id));
        decl.fields.iter().map(move |field| (node, field.ty))
    });
    for (node, ty) in class_fields.chain(enum_fields).chain(struct_fields) {
        #[cfg(test)]
        super::TYPE_READS.set(super::TYPE_READS.get() + 1);
        match unwrapped(ty).kind() {
            TypeKind::Float(_) => reaches[node] = true,
            TypeKind::Class(id, _) => holders[id.0].push(node),
            TypeKind::Enum(id, _) => holders[enum_node(program, id)].push(node),
            TypeKind::Struct(id, _) => holders[struct_node(program, id)].push(node),
            _ => {}
        }
    }
    let written = |ty| find(&program.conformances, program.lang.eq, ty, TypeArgs::NONE).is_some();
    let (class_seeds, rest) = reaches.split_at_mut(classes);
    let (enum_seeds, struct_seeds) = rest.split_at_mut(program.enums.len());
    for (id, seed) in class_seeds.iter_mut().enumerate() {
        *seed |= written(Type::intern(TypeKind::Class(ClassId(id), TypeArgs::NONE)));
    }
    for (id, seed) in enum_seeds.iter_mut().enumerate() {
        *seed |= written(Type::intern(TypeKind::Enum(EnumId(id), TypeArgs::NONE)));
    }
    for (id, seed) in struct_seeds.iter_mut().enumerate() {
        *seed |= written(Type::intern(TypeKind::Struct(StructId(id), TypeArgs::NONE)));
    }
    // Each seed is queued once, however many `f64` fields it has.
    let mut work: Vec<usize> = (0..node_count).filter(|&node| reaches[node]).collect();
    while let Some(done) = work.pop() {
        for &holder in &holders[done] {
            if !reaches[holder] {
                reaches[holder] = true;
                work.push(holder);
            }
        }
    }
    reaches
}
