//! Enums at run time. An enum value is a tag and its variant's payload, held inline:
//! `%sisu.<Name> = { tag, [n x iA] }`, with one struct per variant, `%sisu.<Name>.<Variant>`,
//! laid over the payload storage. An enum with no field in any variant is its tag integer alone.
//! A field that closes a cycle holds a box instead,
//! `%sisu.box.<F> = { i64 count, %sisu.<F> }`. A boxed field of type `F` with k ≥ 1 `?` layers
//! is k − 1 flags around a box pointer that is `null` for the innermost `None`: `{ i1, ptr }`
//! for an `F??`. When a flag is clear, the storage inside it is zero. An `Option`-shaped enum
//! has one variant with no payload and one with one field whose storage has a niche. Such an
//! enum is that field's storage, with the payload-free variant in the niche's empty value
//! (`Shape`): `enum Chain { End  Next(Chain) }` is the pointer to its box, `null` for `End`.
//! This module owns the layouts, building a variant, and the bodies of the enum helpers, which
//! `define_helpers` reaches through `define_enum_helper`.
//!
//! Boxes free from pending lists, not by recursion. Releasing a value of an enum `F` whose
//! component has boxes keeps one list head per member of the component on its own stack.
//! `walk.<F>` releases the value's counted parts; a box whose count reaches zero is pushed onto
//! its enum's list, linked through its count word, which is dead by then. `drain` then pops
//! boxes until every list is empty: it walks each box's value, which may push more, and frees
//! the box. A field held inline whose enum is in the same component, such as `Two<Expr>.Both`'s
//! `Expr` in `enum Expr { Pair(Two<Expr>) }`, is walked in place with the same lists, so its
//! depth is bounded by the inline nesting inside one box. So the stack stays the same for any
//! depth and shape of value.

use std::num::NonZeroU32;
use std::sync::Arc;

use inkwell::AddressSpace;
use inkwell::IntPredicate;
use inkwell::basic_block::BasicBlock;
use inkwell::types::{ArrayType, BasicTypeEnum, IntType, StructType};
use inkwell::values::{
    BasicMetadataValueEnum, BasicValueEnum, FunctionValue, IntValue, PhiValue, PointerValue,
};

use super::abi::RC_FAULT_RELEASE;
use super::layout::{HeapBlock, Niche, Storage, is_nonnull_counted, next_niche, three_words};
use super::rc::{Helper, param};
use super::structs::StructLayout;
use super::{Codegen, POSITIONED, enum_of};
use crate::mir::{Place, Projection};
use crate::tir::{
    Enum, EnumId, Inline, LocalId, Payload, Struct, StructId, Type, TypeArgs, TypeKind, held_inline,
};
use rustc_hash::{FxHashMap, FxHashSet};

/// An enum's LLVM types.
pub(super) struct EnumLayout<'ctx> {
    /// `{ tag, [n x iA] }`. `iA` is the integer type as wide as the largest payload ABI
    /// alignment `a`. `n` is the largest payload ABI size rounded up to whole `a`s. So the
    /// storage fits every payload at its alignment. An enum with no field in any variant is its
    /// `tag` integer (`is_tag`). `FastISel` on x86-64 selects no load, store or return of a
    /// struct. An `Option`-shaped enum is the storage of its field's niche (`shape`).
    pub(super) ty: BasicTypeEnum<'ctx>,
    /// `i8`, `i16` or `i32`, the smallest that holds the variant count. Tag `v` is variant `v`.
    /// An `Option`-shaped enum stores no tag: `load_tag` gives it from the niche.
    pub(super) tag: IntType<'ctx>,
    /// Indexed by variant: `{ fields... }`, a field's LLVM type being its type's, or `ptr` when
    /// boxed. Opaque for an `Option`-shaped enum, which lays no payload over a storage.
    pub(super) payloads: Vec<StructType<'ctx>>,
    /// `%sisu.box.<Name> = { i64 count, %sisu.<Name> }`, a box that holds a value of this enum.
    pub(super) boxed: StructType<'ctx>,
    /// For an `Option`-shaped enum, where it keeps its payload-free variant.
    pub(super) shape: Option<Shape>,
    /// The niche of an optional of this enum: the tag after the last variant. For an
    /// `Option`-shaped enum, it is the next value of its field's niche. `None` when that does
    /// not fit.
    pub(super) niche: Option<Niche>,
}

/// The layout of an `Option`-shaped enum: two variants, one with no payload and one with one
/// field whose storage has a niche. A value is that field's storage, and the payload-free
/// variant is the niche's empty value, in either order of the variants.
#[derive(Clone, Copy)]
pub(super) struct Shape {
    /// The index of the variant with no payload.
    pub(super) empty: usize,
    /// The niche of the other variant's field: a box pointer's `null` when the field is boxed.
    pub(super) field: Niche,
}

impl EnumLayout<'_> {
    /// Whether the enum has no field in any variant, so that its value is its tag integer.
    pub(super) fn is_tag(&self) -> bool {
        self.shape.is_none() && self.ty.is_int_type()
    }
}

impl Shape {
    /// The index of the variant with the field.
    fn payload(self) -> usize {
        1 - self.empty
    }
}

/// The width in bits of the tag of an enum of `count` variants: 8, 16 or 32, the smallest
/// that holds the variant count. The tags past the last variant are spare, and an optional of
/// the enum keeps its `None` in the first of them (`layout::niche`).
pub(super) fn tag_bits(count: usize) -> u32 {
    if count <= 1 << 8 {
        8
    } else if count <= 1 << 16 {
        16
    } else {
        32
    }
}

/// The enum or struct a boxed field holds: its type is `F` or `F?`.
pub(super) fn boxed_type(ty: Type) -> Inline {
    ty.inline_type()
        .expect("the checker should box only a field of an enum or a struct type, or its optional")
}

/// The type of the enum or struct `id`, which takes no type arguments after mono.
pub(super) fn type_of(id: Inline) -> Type {
    Type::intern(match id {
        Inline::Enum(id) => TypeKind::Enum(id, TypeArgs::NONE),
        Inline::Struct(id) => TypeKind::Struct(id, TypeArgs::NONE),
    })
}

/// The payload of `ty` when it is an optional of an optional: a boxed field of that type keeps a
/// flag around the storage of its payload.
pub(super) fn nested(ty: Type) -> Option<Type> {
    match ty.kind() {
        TypeKind::Optional(payload) if matches!(payload.kind(), TypeKind::Optional(_)) => {
            Some(payload)
        }
        _ => None,
    }
}

/// The component with boxes of an enum or a struct: its members, the enums in declaration order
/// and then the structs, and the index of the type among them.
pub(super) struct Component {
    pub(super) members: Arc<[Inline]>,
    pub(super) index: usize,
}

/// The component of each node of the holds-inline graph (`Inline::node`), when it has boxes. The
/// nodes are the enums of `enums`, then the structs of `structs`. One pass over the nodes builds
/// them.
pub(super) fn components(enums: &[Enum], structs: &[Struct]) -> Vec<Option<Component>> {
    #[cfg(test)]
    super::MEMBER_SCANS.set(super::MEMBER_SCANS.get() + enums.len() + structs.len());
    let mut by_cycle: FxHashMap<usize, Vec<Inline>> = FxHashMap::default();
    let nodes = (enums.iter().enumerate())
        .map(|(i, e)| (Inline::Enum(EnumId(i)), e.cycle))
        .chain((structs.iter().enumerate()).map(|(i, s)| (Inline::Struct(StructId(i)), s.cycle)));
    let slots: Vec<Option<(usize, usize)>> = nodes
        .map(|(node, cycle)| {
            cycle.map(|cycle| {
                let members = by_cycle.entry(cycle).or_default();
                members.push(node);
                (cycle, members.len() - 1)
            })
        })
        .collect();
    let shared: FxHashMap<usize, Arc<[Inline]>> = by_cycle
        .into_iter()
        .map(|(cycle, members)| (cycle, members.into()))
        .collect();
    slots
        .into_iter()
        .map(|slot| {
            slot.map(|(cycle, index)| Component {
                members: Arc::clone(&shared[&cycle]),
                index,
            })
        })
        .collect()
}

impl<'ctx, 'src> Codegen<'ctx, 'src> {
    pub(super) fn enum_layout(&self, id: EnumId) -> &EnumLayout<'ctx> {
        &self.enums[id.0]
    }

    /// The fields of variant `variant` of the enum `id`, or of the struct `id`, whose only
    /// variant is 0.
    pub(super) fn fields_of(&self, id: Inline, variant: usize) -> &'src [Payload] {
        match id {
            Inline::Enum(id) => &self.program.enums[id.0].variants[variant].fields,
            Inline::Struct(id) => &self.program.structs[id.0].fields,
        }
    }

    /// Field `field` of variant `variant` of the enum or struct `id` (`fields_of`).
    pub(super) fn field_of(&self, id: Inline, variant: usize, field: usize) -> &'src Payload {
        &self.fields_of(id, variant)[field]
    }

    /// The name and the fields of each variant of the enum `id`. A struct `id` is one variant, with
    /// its name and its fields.
    pub(super) fn variants_of(
        &self,
        id: Inline,
    ) -> impl Iterator<Item = (&'src str, &'src [Payload])> + use<'src> {
        let (variants, one) = match id {
            Inline::Enum(id) => (self.program.enums[id.0].variants.as_slice(), None),
            Inline::Struct(id) => (&[][..], Some(&self.program.structs[id.0])),
        };
        (variants.iter())
            .map(|v| (v.name.as_str(), v.fields.as_slice()))
            .chain(one.map(|s| (s.name.as_str(), s.fields.as_slice())))
    }

    /// The name of the enum or struct `id`.
    pub(super) fn name_of(&self, id: Inline) -> &'src str {
        match id {
            Inline::Enum(id) => &self.program.enums[id.0].name,
            Inline::Struct(id) => &self.program.structs[id.0].name,
        }
    }

    /// The tag of the value of the enum or struct `id` at `value_addr`: a struct's is the
    /// constant 0 of an `i8`, so a switch on it goes to its one variant.
    pub(super) fn variant_tag(&self, id: Inline, value_addr: PointerValue<'ctx>) -> IntValue<'ctx> {
        match id {
            Inline::Enum(id) => self.load_variant_tag(id, value_addr),
            Inline::Struct(_) => self.context.i8_type().const_zero(),
        }
    }

    /// `%sisu.box.<Name>`, a box that holds a value of the enum or struct `id`.
    pub(super) fn box_type(&self, id: Inline) -> StructType<'ctx> {
        match id {
            Inline::Enum(id) => self.enums[id.0].boxed,
            Inline::Struct(id) => self.structs[id.0].boxed,
        }
    }

    /// The component of the enum or struct `id`, as `tir::Enum::cycle` numbers it.
    fn cycle_of(&self, id: Inline) -> Option<usize> {
        match id {
            Inline::Enum(id) => self.program.enums[id.0].cycle,
            Inline::Struct(id) => self.program.structs[id.0].cycle,
        }
    }

    /// The index of `member` among `members`, the members of one component, read from the table
    /// that `components` builds.
    ///
    /// It checks in constant time that `member` is in that component. The `unsafe` index of
    /// `head` relies on this check.
    fn member_position(&self, members: &Arc<[Inline]>, member: Inline) -> usize {
        #[cfg(test)]
        super::MEMBER_SCANS.set(super::MEMBER_SCANS.get() + 1);
        let component = self.analyses.components[member.node(self.program.enums.len())]
            .as_ref()
            .expect("a type that a component links to should be in a component with boxes");
        assert!(
            Arc::ptr_eq(&component.members, members),
            "the checker should box only a field whose type is in the declaring type's component"
        );
        component.index
    }

    /// Builds every enum's layout and every struct's type. First it names each enum's type and
    /// its payload structs, and each struct's type, so that a field can name any of them. An enum
    /// with no field gets its tag integer instead. Then it gives each enum its shape and niche,
    /// its payloads' bodies and its body, and each struct its body. These need the layouts of the
    /// types it holds inline. Thus a type held inline is laid out before its holder, in
    /// post-order over the inline fields, with an explicit stack. `tir::layout_types` boxes a
    /// field on every cycle, so the inline fields form no cycle and the walk ends.
    pub(super) fn lay_out_enums(&mut self) {
        let program = self.program;
        let context = self.context;
        self.enums = program
            .enums
            .iter()
            .map(|e| {
                let tag = NonZeroU32::new(tag_bits(e.variants.len()))
                    .and_then(|bits| context.custom_width_int_type(bits).ok())
                    .expect("a tag should be an `i8`, an `i16` or an `i32`, which LLVM has");
                let fieldless = e.variants.iter().all(|v| v.fields.is_empty());
                EnumLayout {
                    ty: if fieldless {
                        tag.into()
                    } else {
                        context
                            .opaque_struct_type(&format!("sisu.{}", e.name))
                            .into()
                    },
                    tag,
                    payloads: e
                        .variants
                        .iter()
                        .map(|v| context.opaque_struct_type(&format!("sisu.{}.{}", e.name, v.name)))
                        .collect(),
                    boxed: context.opaque_struct_type(&format!("sisu.box.{}", e.name)),
                    shape: None,
                    niche: None,
                }
            })
            .collect();
        let ptr_type = context.ptr_type(AddressSpace::default());
        let i64_type = context.i64_type();
        // A box on a pending list holds the next box's address in the word `load_count` reads as
        // its count.
        assert!(
            self.target_data.get_abi_size(&ptr_type) <= self.target_data.get_abi_size(&i64_type),
            "a pointer should fit the 8-byte count word that links a box into a pending list"
        );
        self.structs = (program.structs.iter())
            .map(|s| StructLayout {
                ty: context.opaque_struct_type(&format!("sisu.{}", s.name)),
                boxed: context.opaque_struct_type(&format!("sisu.box.{}", s.name)),
                element: Box::default(),
            })
            .collect();
        let nodes = program.enums.len() + program.structs.len();
        let mut done = vec![false; nodes];
        // Whether `(node, true)` is on the stack: a type that waits for the types it holds.
        let mut waiting = vec![false; nodes];
        for root in 0..nodes {
            // `(node, true)` once the types `node` holds inline are queued before it.
            let mut stack = vec![(root, false)];
            while let Some((node, held_queued)) = stack.pop() {
                if done[node] {
                    continue;
                }
                if held_queued {
                    match node.checked_sub(program.enums.len()) {
                        None => self.lay_out_enum(node),
                        Some(id) => self.lay_out_struct(id),
                    }
                    done[node] = true;
                    waiting[node] = false;
                    continue;
                }
                assert!(
                    !waiting[node],
                    "tir::layout_types should box a field on every cycle of inline fields, \
                     but node {node} holds itself inline"
                );
                waiting[node] = true;
                stack.push((node, true));
                stack.extend(
                    held_inline(&program.enums, &program.structs, node).map(|held| (held, false)),
                );
            }
        }
        for layout in &self.enums {
            layout.boxed.set_body(&[i64_type.into(), layout.ty], false);
        }
        for layout in &self.structs {
            layout
                .boxed
                .set_body(&[i64_type.into(), layout.ty.into()], false);
        }
    }

    /// Gives struct `id`, whose inline-held types are laid out, its body: its non-empty fields'
    /// types in declaration order, and a boxed field's storage (`box_storage`). It omits
    /// zero-sized fields and maps them to `None` in `StructLayout::element`.
    fn lay_out_struct(&mut self, id: usize) {
        let mut body = Vec::new();
        let mut element = Vec::with_capacity(self.program.structs[id].fields.len());
        for field in &self.program.structs[id].fields {
            let ty = if field.boxed {
                self.box_storage(field.ty)
            } else {
                self.llvm_type(field.ty).expect(
                    "the checker should give every struct field a value type, never `never`",
                )
            };
            if self.is_empty(ty) {
                debug_assert_eq!(
                    self.target_data.get_abi_alignment(&ty),
                    1,
                    "an omitted zero-sized field should have alignment 1 so removing it keeps the struct layout"
                );
                element.push(None);
            } else {
                let index = u32::try_from(body.len()).expect(
                    "a struct should have fewer than 2^32 fields, since field indexes are `u32` in LLVM",
                );
                body.push(ty);
                element.push(Some(index));
            }
        }
        let layout = &mut self.structs[id];
        layout.ty.set_body(&body, false);
        layout.element = element.into_boxed_slice();
    }

    /// Lays out enum `id`, whose inline-held enums are laid out. An `Option`-shaped enum gets
    /// its shape and type; another enum with a field gets its payloads' bodies and its body.
    /// Then each gets its niche.
    fn lay_out_enum(&mut self, id: usize) {
        let program = self.program;
        let e = &program.enums[id];
        let shape = self.option_shape(e);
        if let Some(shape) = shape {
            self.enums[id].ty = self.niche_type(shape.field.storage);
        } else {
            for (variant, &payload) in e.variants.iter().zip(&self.enums[id].payloads) {
                let fields: Vec<_> = variant
                    .fields
                    .iter()
                    .map(|field| {
                        if field.boxed {
                            self.box_storage(field.ty)
                        } else {
                            self.llvm_type(field.ty).expect(
                                "the checker should give every payload field a value type, never `never`",
                            )
                        }
                    })
                    .collect();
                payload.set_body(&fields, false);
            }
            if !self.enums[id].is_tag() {
                self.set_enum_body(id);
            }
        }
        // A tagged enum's last tag is its last variant's: the tag after it is the next value.
        let last = Niche {
            storage: Storage::Tag(EnumId(id)),
            empty: u64::try_from(e.variants.len()).expect("a variant count should fit in a `u64`")
                - 1,
        };
        let niche = next_niche(program, shape.map_or(last, |shape| shape.field));
        let layout = &mut self.enums[id];
        layout.shape = shape;
        layout.niche = niche;
    }

    /// The shape of `e` when it is `Option`-shaped: two variants, one with no payload and one
    /// with one field that has a niche. A boxed `F` is a box pointer, never `null`; a boxed `F?`
    /// keeps its `None` in that `null`, so it has no niche.
    fn option_shape(&self, e: &Enum) -> Option<Shape> {
        let [first, second] = e.variants.as_slice() else {
            return None;
        };
        let (empty, field) = match (first.fields.as_slice(), second.fields.as_slice()) {
            ([], [field]) => (0, field),
            ([field], []) => (1, field),
            _ => return None,
        };
        let field = if field.boxed {
            (!matches!(field.ty.kind(), TypeKind::Optional(_))).then_some(Niche {
                storage: Storage::Pointer,
                empty: 0,
            })?
        } else {
            self.niche(field.ty)?
        };
        Some(Shape { empty, field })
    }

    /// The struct type of enum `id`, which is not `Option`-shaped.
    fn tagged_type(&self, id: EnumId) -> StructType<'ctx> {
        self.enums[id.0].ty.into_struct_type()
    }

    /// Sets the body of enum `id`, which has a struct, and whose payload structs are all sized.
    fn set_enum_body(&self, id: usize) {
        let layout = &self.enums[id];
        let ty = layout.ty.into_struct_type();
        let (size, align) = layout
            .payloads
            .iter()
            .fold((0, 1), |(size, align), payload| {
                (
                    size.max(self.target_data.get_abi_size(payload)),
                    align.max(self.target_data.get_abi_alignment(payload)),
                )
            });
        let tag = layout.tag.into();
        let unit = NonZeroU32::new(align * 8)
            .and_then(|bits| self.context.custom_width_int_type(bits).ok())
            .expect("an ABI alignment should be a positive number of bytes that LLVM has an integer type for");
        let units = u32::try_from(size.div_ceil(u64::from(align)))
            .expect("a payload should be smaller than 2^32 units of its alignment, as `payload_limit` reports before codegen a payload that can be 4 GiB or more");
        ty.set_body(&[tag, unit.array_type(units).into()], false);
    }

    /// The address of the tag of the enum `id` at `value_addr`. The value of an enum with no
    /// field is its tag.
    pub(super) fn tag_ptr(&self, id: EnumId, value_addr: PointerValue<'ctx>) -> PointerValue<'ctx> {
        if self.enums[id.0].is_tag() {
            return value_addr;
        }
        self.builder
            .build_struct_gep(self.tagged_type(id), value_addr, 0, "tag")
            .expect("an enum's struct should have the tag at element 0")
    }

    /// The tag of the enum `id` at `value_addr`. An `Option`-shaped enum has the tag of its
    /// payload-free variant when its storage holds the niche's empty value.
    pub(super) fn load_tag(&self, id: EnumId, value_addr: PointerValue<'ctx>) -> IntValue<'ctx> {
        let layout = &self.enums[id.0];
        if let Some(shape) = layout.shape {
            let present = self.holds_at(shape.field, value_addr, "present");
            let tag = |variant| {
                let variant =
                    u64::try_from(variant).expect("a variant index should fit in a `u64`");
                layout.tag.const_int(variant, false)
            };
            return self
                .builder
                .build_select(present, tag(shape.payload()), tag(shape.empty), "tag")
                .expect(POSITIONED)
                .into_int_value();
        }
        self.builder
            .build_load(self.enums[id.0].tag, self.tag_ptr(id, value_addr), "tag")
            .expect(POSITIONED)
            .into_int_value()
    }

    /// The tag of a live enum `id` at `value_addr`, never an `Option` niche. Marks the load
    /// `!range [0, variants)` and `!noundef` when the tag is stored as a field and has spare bit
    /// patterns (`layout.niche.is_some()`).
    pub(super) fn load_variant_tag(
        &self,
        id: EnumId,
        value_addr: PointerValue<'ctx>,
    ) -> IntValue<'ctx> {
        let tag = self.load_tag(id, value_addr);
        let layout = &self.enums[id.0];
        if layout.shape.is_some() || layout.niche.is_none() {
            return tag;
        }
        let variants = u64::try_from(self.program.enums[id.0].variants.len())
            .expect("variant count should fit in `u64`");
        let load = tag
            .as_instruction()
            .expect("a stored tag load should be an instruction");
        let range = self.context.metadata_node(&[
            layout.tag.const_zero().into(),
            layout.tag.const_int(variants, false).into(),
        ]);
        load.set_metadata(range, self.context.get_kind_id("range"))
            .expect("a range should be a metadata node");
        load.set_metadata(
            self.context.metadata_node(&[]),
            self.context.get_kind_id("noundef"),
        )
        .expect("an empty node should be a metadata node");
        tag
    }

    /// The slot that holds payload field `field` of variant `variant` in the enum `id` at
    /// `value_addr`, through the variant's struct laid over the payload storage: a box pointer
    /// for a boxed field. An `Option`-shaped enum's field is the value itself, and a `bool`
    /// there is an `i8`: `payload_value` reads it, never a load of an `i1`. A struct's field is
    /// its element, with no tag before it.
    pub(super) fn field_slot(
        &self,
        value_addr: PointerValue<'ctx>,
        id: Inline,
        variant: usize,
        field: usize,
    ) -> PointerValue<'ctx> {
        let id = match id {
            Inline::Enum(id) => id,
            Inline::Struct(id) => return self.struct_field_ptr(id, value_addr, field),
        };
        let layout = &self.enums[id.0];
        if layout.shape.is_some() {
            return value_addr;
        }
        let storage = self
            .builder
            .build_struct_gep(self.tagged_type(id), value_addr, 1, "payload")
            .expect("an enum with a payload field should have its payload storage at element 1");
        let index = u32::try_from(field).expect(
            "a variant should have fewer than 2^32 fields, since field indexes are `u32` in LLVM",
        );
        self.builder
            .build_struct_gep(layout.payloads[variant], storage, index, "field")
            .expect("the checker should only emit a payload field index that the variant has")
    }

    /// The storage of a boxed field of type `ty`: a box pointer, inside one flag for each layer
    /// past the first.
    fn box_storage(&self, ty: Type) -> BasicTypeEnum<'ctx> {
        match nested(ty) {
            Some(payload) => {
                let fields = [self.context.bool_type().into(), self.box_storage(payload)];
                self.context.struct_type(&fields, false).into()
            }
            None => self.context.ptr_type(AddressSpace::default()).into(),
        }
    }

    /// The address of the box pointer in the storage at `slot` of a boxed field of type `ty`,
    /// inside its flags.
    fn box_slot(&self, mut slot: PointerValue<'ctx>, mut ty: Type) -> PointerValue<'ctx> {
        while let Some(payload) = nested(ty) {
            slot = self.layer_place(ty, slot, 1);
            ty = payload;
        }
        slot
    }

    /// The address of element `index` of the storage at `slot` of a boxed field of the optional
    /// of an optional `ty`: its flag at 0, the storage of its payload at 1.
    pub(super) fn layer_place(
        &self,
        ty: Type,
        slot: PointerValue<'ctx>,
        index: u32,
    ) -> PointerValue<'ctx> {
        self.builder
            .build_struct_gep(
                self.box_storage(ty).into_struct_type(),
                slot,
                index,
                "layer",
            )
            .expect("a boxed field's layer should be a `{ flag, storage }` pair")
    }

    /// The flag of the layer at `slot` of a boxed field of the optional of an optional `ty`.
    pub(super) fn load_layer_flag(&self, ty: Type, slot: PointerValue<'ctx>) -> IntValue<'ctx> {
        self.builder
            .build_load(
                self.context.bool_type(),
                self.layer_place(ty, slot, 0),
                "flag",
            )
            .expect(POSITIONED)
            .into_int_value()
    }

    /// The box pointer of boxed payload field `field` of variant `variant` in the enum or struct
    /// `id` at `value_addr`. It is `null` for a `None` at any layer of an `F?`, `F??` and so on. It
    /// is also `null` in the zero value that a `Move` of a flagged local leaves.
    pub(super) fn load_box(
        &self,
        value_addr: PointerValue<'ctx>,
        id: Inline,
        variant: usize,
        field: usize,
    ) -> PointerValue<'ctx> {
        let ty = self.field_of(id, variant, field).ty;
        self.builder
            .build_load(
                self.context.ptr_type(AddressSpace::default()),
                self.box_slot(self.field_slot(value_addr, id, variant, field), ty),
                "box",
            )
            .expect(POSITIONED)
            .into_pointer_value()
    }

    /// The address of the value in `boxed`, a box of the enum or struct `inner`.
    pub(super) fn box_value(&self, inner: Inline, boxed: PointerValue<'ctx>) -> PointerValue<'ctx> {
        self.builder
            .build_struct_gep(self.box_type(inner), boxed, 1, "boxed")
            .expect("a box's struct should have the value at element 1")
    }

    /// The address of the value of payload field `field` of variant `variant` in the enum or
    /// struct `id` at `value_addr`: the field's slot when it is inline, the value in its box when
    /// it is a boxed `F`. Never for a boxed `F?`, whose box may be `null`: `field_place` gives its
    /// storage, and `payload_value` reads it.
    pub(super) fn payload_place(
        &self,
        value_addr: PointerValue<'ctx>,
        id: Inline,
        variant: usize,
        field: usize,
    ) -> PointerValue<'ctx> {
        let payload = self.field_of(id, variant, field);
        if !payload.boxed {
            return self.field_slot(value_addr, id, variant, field);
        }
        assert!(
            !matches!(payload.ty.kind(), TypeKind::Optional(_)),
            "a boxed `F?` field should have no place, only the storage that `field_place` gives"
        );
        let boxed = self.load_box(value_addr, id, variant, field);
        self.box_value(boxed_type(payload.ty), boxed)
    }

    /// The address of payload field `field` of variant `variant` in the enum or struct `id` at
    /// `value_addr`. It also gives whether the address is the storage of a boxed `F?`. The box of
    /// such a field may be `null`. Every other field gets the address of `payload_place`.
    pub(super) fn field_place(
        &self,
        value_addr: PointerValue<'ctx>,
        id: Inline,
        variant: usize,
        field: usize,
    ) -> (PointerValue<'ctx>, bool) {
        let payload = self.field_of(id, variant, field);
        if payload.boxed && matches!(payload.ty.kind(), TypeKind::Optional(_)) {
            return (self.field_slot(value_addr, id, variant, field), true);
        }
        (self.payload_place(value_addr, id, variant, field), false)
    }

    /// The address of the value inside the optional `ty` at `address`, its payload type, and
    /// whether it is still the storage of a boxed field, as `boxed` says `address` is. Meaningful
    /// only after a test that the optional holds a value.
    pub(super) fn some_place(
        &self,
        address: PointerValue<'ctx>,
        ty: Type,
        boxed: bool,
    ) -> (PointerValue<'ctx>, Type, bool) {
        let TypeKind::Optional(payload) = ty.kind() else {
            unreachable!("mir should project `some` only out of an optional")
        };
        if !boxed {
            return (self.optional_value_place(ty, address), payload, false);
        }
        if nested(ty).is_some() {
            return (self.layer_place(ty, address, 1), payload, true);
        }
        let boxed = self
            .builder
            .build_load(
                self.context.ptr_type(AddressSpace::default()),
                address,
                "box",
            )
            .expect(POSITIONED)
            .into_pointer_value();
        (self.box_value(boxed_type(ty), boxed), payload, false)
    }

    /// Whether the optional `ty` at `address` holds a value; `boxed` says whether `address` is
    /// the storage of a boxed field: its flag, or a box pointer that is not `null`.
    pub(super) fn present_at(
        &self,
        address: PointerValue<'ctx>,
        ty: Type,
        boxed: bool,
    ) -> IntValue<'ctx> {
        if boxed && nested(ty).is_some() {
            return self.load_layer_flag(ty, address);
        }
        // A boxed `F?` is its box pointer, whatever the layout of a value of `F?` is.
        let llvm_ty = if boxed {
            self.context.ptr_type(AddressSpace::default()).into()
        } else {
            self.llvm_type(ty)
                .expect("the checker should give every optional a value type")
        };
        let value = self.value_at(llvm_ty, address, "optional");
        if boxed {
            return self
                .builder
                .build_is_not_null(value.into_pointer_value(), "some")
                .expect(POSITIONED);
        }
        self.has_value(ty, value, "some")
    }

    /// The value of payload field `field` of variant `variant` in the enum or struct `id` at
    /// `value_addr`, borrowed: not retained. A boxed `F` is the value in its box; a boxed `F?`
    /// is `None` when its box is `null` and the value in its box otherwise, and never reads
    /// through a `null` box.
    pub(super) fn payload_value(
        &self,
        value_addr: PointerValue<'ctx>,
        id: Inline,
        variant: usize,
        field: usize,
    ) -> BasicValueEnum<'ctx> {
        let payload = self.field_of(id, variant, field);
        let ty = payload.ty;
        let llvm_ty = self
            .llvm_type(ty)
            .expect("the checker should give every payload field a value type, never `never`");
        let (true, TypeKind::Optional(_)) = (payload.boxed, ty.kind()) else {
            let place = self.payload_place(value_addr, id, variant, field);
            if three_words(ty) {
                return if is_nonnull_counted(ty) {
                    self.load_live_words(place, None)
                } else {
                    self.load_words(place, None)
                };
            }
            if let Inline::Enum(id) = id
                && let layout = &self.enums[id.0]
                && layout.shape.is_some()
                && !payload.boxed
            {
                let stored = self.copied_at(layout.ty, place, "field");
                if is_nonnull_counted(ty) {
                    self.mark_nonnull(stored.into_pointer_value());
                }
                return self.narrow(ty, stored, "field");
            }
            let value = self.copied_at(llvm_ty, place, "field");
            if is_nonnull_counted(ty) {
                self.mark_nonnull(value.into_pointer_value());
            }
            return value;
        };
        self.boxed_value(self.field_slot(value_addr, id, variant, field), ty)
    }

    /// The value of a boxed field of the optional `ty` whose storage is at `slot`, borrowed.
    /// Each layer past the first is its flag around the value of the storage inside it.
    pub(super) fn boxed_value(&self, slot: PointerValue<'ctx>, ty: Type) -> BasicValueEnum<'ctx> {
        if let Some(payload) = nested(ty) {
            let flag = self.load_layer_flag(ty, slot);
            let value = self.boxed_value(self.layer_place(ty, slot, 1), payload);
            return self.optional(ty, flag, value);
        }
        let TypeKind::Optional(inner) = ty.kind() else {
            unreachable!("only a boxed optional field should be read by its storage")
        };
        let boxed = self
            .builder
            .build_load(self.context.ptr_type(AddressSpace::default()), slot, "box")
            .expect(POSITIONED)
            .into_pointer_value();
        // It can take instructions, which go before the branch: a phi comes first in its block.
        let none = self.empty(ty);
        let function = self.current_function();
        let (absent, some) = (
            self.current_block(),
            self.context.append_basic_block(function, "box.some"),
        );
        let done = self.context.append_basic_block(function, "box.done");
        let null = self.builder.build_is_null(boxed, "null").expect(POSITIONED);
        self.branch_on(null, done, some);
        self.builder.position_at_end(some);
        let inner_ty = self.llvm_type(inner).expect(
            "the checker should box only a field of an enum or a struct type, or its optional",
        );
        let value = self.copied_at(inner_ty, self.box_value(boxed_type(ty), boxed), "boxed");
        let present = self.optional(ty, self.context.bool_type().const_int(1, false), value);
        self.branch_to(done);
        self.builder.position_at_end(done);
        self.phi(none.get_type(), &[(none, absent), (present, some)])
    }

    /// Takes the value of a boxed field of the optional `ty` out of its storage at `slot`, owned,
    /// and leaves the storage zero. A box with count 1 is freed, its value moved out; a shared
    /// box keeps its value, and the value taken out is retained (`@sisu_rc.unbox.<F>`).
    pub(super) fn take_boxed(&self, slot: PointerValue<'ctx>, ty: Type) -> BasicValueEnum<'ctx> {
        let (value, token) = self.take_boxed_token(slot, ty);
        self.call(
            self.helper(Helper::Free, ty.without_optionals()),
            &[token.into()],
        );
        value
    }

    /// Takes the value of a boxed optional `ty` out of `slot` and zeroes `slot`. Returns the value
    /// and the reuse token pointer (`null` when absent or shared).
    fn take_boxed_token(
        &self,
        slot: PointerValue<'ctx>,
        ty: Type,
    ) -> (BasicValueEnum<'ctx>, PointerValue<'ctx>) {
        let taken = self.take_layers_token(slot, ty);
        self.store_zero(slot, self.box_storage(ty));
        taken
    }

    /// `take_boxed_token` before the storage is zeroed. Each layer past the first wraps its flag
    /// around the inner value and token.
    fn take_layers_token(
        &self,
        slot: PointerValue<'ctx>,
        ty: Type,
    ) -> (BasicValueEnum<'ctx>, PointerValue<'ctx>) {
        // It can take instructions, which go before the branch: a phi comes first in its block.
        let none = self.empty(ty);
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let null_ptr = ptr_type.const_null();
        let function = self.current_function();
        let absent = self.current_block();
        let some = self.context.append_basic_block(function, "take.some");
        let done = self.context.append_basic_block(function, "take.done");
        let one = self.context.bool_type().const_int(1, false);
        let (present, token) = if let Some(payload) = nested(ty) {
            self.branch_on(self.load_layer_flag(ty, slot), some, done);
            self.builder.position_at_end(some);
            let (value, token) = self.take_layers_token(self.layer_place(ty, slot, 1), payload);
            (self.optional(ty, one, value), token)
        } else {
            let TypeKind::Optional(inner) = ty.kind() else {
                unreachable!("only a boxed optional field should be taken by its storage")
            };
            let boxed = self
                .builder
                .build_load(ptr_type, slot, "box")
                .expect(POSITIONED)
                .into_pointer_value();
            let null = self.builder.build_is_null(boxed, "null").expect(POSITIONED);
            self.branch_on(null, done, some);
            self.builder.position_at_end(some);
            let value_ty = self
                .llvm_type(inner)
                .expect("the checker should box only a field of an enum or a struct type");
            let out = self.entry_alloca(value_ty, "unboxed");
            let unique = self
                .builder
                .build_call(
                    self.helper(Helper::Unbox, inner),
                    &[slot.into(), out.into()],
                    "unique",
                )
                .expect(POSITIONED)
                .try_as_basic_value()
                .basic()
                .expect("`unbox` should return a pointer, as `helper` declares it")
                .into_pointer_value();
            let value = self.value_at(value_ty, out, "taken");
            (self.optional(ty, one, value), unique)
        };
        let from = self.current_block();
        self.branch_to(done);
        self.builder.position_at_end(done);
        let value = self.phi(none.get_type(), &[(none, absent), (present, from)]);
        let token = self
            .phi(ptr_type, &[(null_ptr, absent), (token, from)])
            .into_pointer_value();
        (value, token)
    }

    /// The value of variant `variant` of enum `id` with the evaluated `values` as its fields:
    /// the tag and each field stored into a scratch slot, which is loaded whole. The slot is
    /// zeroed first, so that the whole load never reads a byte that no store gave a value, and
    /// a boxed `F?` field given `None` keeps its `null`. A boxed field's value moves into a new
    /// box with count 1, built into its token's block when `reuse` gives it one. An enum with no
    /// field is its tag, so its value is the tag constant.
    pub(super) fn variant(
        &self,
        id: EnumId,
        variant: usize,
        values: &[BasicValueEnum<'ctx>],
        reuse: &[Option<LocalId>],
    ) -> BasicValueEnum<'ctx> {
        let layout = self.enum_layout(id);
        if let Some(shape) = layout.shape {
            return self.shaped_variant(id, shape, variant, values, reuse);
        }
        let tag_value = u64::try_from(variant).expect("a variant index should fit in a `u64`");
        if layout.is_tag() {
            return layout.tag.const_int(tag_value, false).into();
        }
        let (ty, tag) = (layout.ty.into_struct_type(), layout.tag);
        let slot = self.entry_alloca(ty.into(), "variant");
        self.store_zero(slot, ty.into());
        self.store(
            self.tag_ptr(id, slot),
            tag.const_int(tag_value, false).into(),
        );
        let fields = &self.program.enums[id.0].variants[variant].fields;
        debug_assert_eq!(
            reuse.len(),
            values.len(),
            "a construction should carry one reuse entry per field"
        );
        for (field, ((&value, payload), &token)) in values.iter().zip(fields).zip(reuse).enumerate()
        {
            let place = self.field_slot(slot, Inline::Enum(id), variant, field);
            if payload.boxed {
                self.store_boxed(place, value, payload.ty, token);
            } else {
                self.store(place, value);
            }
        }
        self.value_at(ty.into(), slot, "variant")
    }

    /// `variant` of the `Option`-shaped enum `id`. The payload-free variant is the empty value
    /// of its field's niche. The other variant is the field's storage: a `bool` widened to
    /// `i8`, or a boxed field's value in a new box, as `variant` builds it.
    fn shaped_variant(
        &self,
        id: EnumId,
        shape: Shape,
        variant: usize,
        values: &[BasicValueEnum<'ctx>],
        reuse: &[Option<LocalId>],
    ) -> BasicValueEnum<'ctx> {
        if variant == shape.empty {
            return self.empty_value(shape.field);
        }
        let payload = &self.program.enums[id.0].variants[variant].fields[0];
        let (&[value], &[token]) = (values, reuse) else {
            unreachable!("the field variant of an `Option`-shaped enum should have one field")
        };
        if payload.boxed {
            let ptr_type = self.context.ptr_type(AddressSpace::default());
            let slot = self.entry_alloca(ptr_type.into(), "variant");
            self.store_boxed(slot, value, payload.ty, token);
            return self
                .builder
                .build_load(ptr_type, slot, "variant")
                .expect(POSITIONED);
        }
        self.widen(payload.ty, value, "variant")
    }

    /// Frees a reuse token if non-null and zeroes a flagged token slot.
    fn free_token(&self, token: LocalId) {
        self.call(
            self.helper(Helper::Free, self.types[token.0]),
            &[self.load_local(token).into()],
        );
        if self.flagged[token.0] {
            let (slot, ty) = self.slot(token);
            self.store(slot, ty.const_zero());
        }
    }

    /// Takes the box out of `slot`, leaving it zeroed. Releases its payload if unique (returning
    /// the box as a reuse token), or decrements its count if shared (returning `null`).
    pub(super) fn drop_boxed(&self, slot: PointerValue<'ctx>, ty: Type) -> PointerValue<'ctx> {
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let null_ptr = ptr_type.const_null();
        if let Some(payload) = nested(ty) {
            let function = self.current_function();
            let flag = self.load_layer_flag(ty, slot);
            let some = self.context.append_basic_block(function, "drop.some");
            let done = self.context.append_basic_block(function, "drop.done");
            let absent = self.current_block();
            self.branch_on(flag, some, done);
            self.builder.position_at_end(some);
            let token = self.drop_boxed(self.layer_place(ty, slot, 1), payload);
            let from = self.current_block();
            self.branch_to(done);
            self.builder.position_at_end(done);
            let result = self
                .phi(ptr_type, &[(null_ptr, absent), (token, from)])
                .into_pointer_value();
            self.store_zero(slot, self.box_storage(ty));
            return result;
        }
        let inner = ty.without_optionals();
        self.builder
            .build_call(self.helper(Helper::DropBox, inner), &[slot.into()], "token")
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("`drop_box` should return a pointer, as `helper` declares it")
            .into_pointer_value()
    }

    /// Stores at `place` a new box that holds `value`, of type `F`, or of `F?` when present. An
    /// `F??` stores its flag, and its payload inside it when present; the zeroed slot keeps a
    /// clear flag's storage zero. With a `token`, the box's block comes from
    /// `@sisu_rc.reuse.<F>`, and a flagged token's slot is left `null`.
    pub(super) fn store_boxed(
        &self,
        place: PointerValue<'ctx>,
        value: BasicValueEnum<'ctx>,
        ty: Type,
        token: Option<LocalId>,
    ) {
        if let Some(payload) = nested(ty) {
            let flag = self.has_value(ty, value, "flag");
            self.store(self.layer_place(ty, place, 0), flag.into());
            let function = self.current_function();
            let some = self.context.append_basic_block(function, "layer.some");
            let done = self.context.append_basic_block(function, "layer.done");
            if let Some(token) = token {
                let none = self.context.append_basic_block(function, "layer.none");
                self.branch_on(flag, some, none);
                self.builder.position_at_end(none);
                self.free_token(token);
                self.branch_to(done);
            } else {
                self.branch_on(flag, some, done);
            }
            self.builder.position_at_end(some);
            let inner = self.optional_value(ty, value, "layer");
            self.store_boxed(self.layer_place(ty, place, 1), inner, payload, token);
            self.branch_to(done);
            self.builder.position_at_end(done);
            return;
        }
        let (value, present) = match ty.kind() {
            TypeKind::Optional(_) => {
                let function = self.current_function();
                let some = self.context.append_basic_block(function, "box.some");
                let done = self.context.append_basic_block(function, "box.done");
                let flag = self.has_value(ty, value, "flag");
                if let Some(token) = token {
                    let none = self.context.append_basic_block(function, "box.none");
                    self.branch_on(flag, some, none);
                    self.builder.position_at_end(none);
                    self.free_token(token);
                    self.branch_to(done);
                } else {
                    self.branch_on(flag, some, done);
                }
                self.builder.position_at_end(some);
                (self.optional_value(ty, value, "payload"), Some(done))
            }
            _ => (value, None),
        };
        let inner = boxed_type(ty);
        let boxed = match token {
            Some(token) => {
                let boxed = self
                    .builder
                    .build_call(
                        self.helper(Helper::Reuse, self.types[token.0]),
                        &[self.load_local(token).into()],
                        "box",
                    )
                    .expect(POSITIONED)
                    .try_as_basic_value()
                    .basic()
                    .expect("`reuse` should return a pointer, as `helper` declares it");
                if self.flagged[token.0] {
                    let (slot, ty) = self.slot(token);
                    self.store(slot, ty.const_zero());
                }
                boxed
            }
            None => self.alloc_box(inner),
        }
        .into_pointer_value();
        self.init_count(boxed);
        self.store(self.box_value(inner, boxed), value);
        self.store(place, boxed.into());
        if let Some(done) = present {
            self.branch_to(done);
            self.builder.position_at_end(done);
        }
    }

    /// A scratch slot holding `value`, an enum or a struct, for a helper that takes its address.
    pub(super) fn value_slot(&self, value: BasicValueEnum<'ctx>) -> PointerValue<'ctx> {
        if self.memory_type(value).is_some() {
            return value.into_pointer_value();
        }
        let slot = self.entry_alloca(value.get_type(), "value");
        self.store(slot, value);
        slot
    }

    /// The members of the component of the enum or struct `id`, the enums in declaration order
    /// and then the structs, when the component has boxes; `None` otherwise.
    pub(super) fn component(&self, id: Inline) -> Option<Arc<[Inline]>> {
        let component = self.analyses.components[id.node(self.program.enums.len())].as_ref()?;
        Some(Arc::clone(&component.members))
    }

    /// The enum or struct of payload field `payload` of the enum or struct `id`, whose component
    /// has boxes, when the field is an inline link: not boxed, and of a type in that component,
    /// or its optional under any number of `?`s.
    pub(super) fn inline_link(&self, id: Inline, payload: &Payload) -> Option<Inline> {
        (payload.ty.inline_type())
            .filter(|&g| !payload.boxed && self.cycle_of(g) == self.cycle_of(id))
    }

    /// The body of `@sisu_rc.<kind>.<T>`, for an enum or a struct `T`.
    pub(super) fn define_inline_helper(
        &self,
        kind: Helper,
        id: Inline,
        function: FunctionValue<'ctx>,
    ) {
        match kind {
            Helper::Retain => self.define_inline_retain(id, function),
            Helper::Release => self.define_inline_release(id, function),
            Helper::Walk => self.define_walk(id, function),
            Helper::Drain => self.define_drain(id, function),
            Helper::Eq => self.define_inline_eq(id, function),
            Helper::EqComponent => self.define_eq_component(id, function),
            Helper::Unbox => self.define_unbox(id, function),
            Helper::Free => self.define_free(id, function),
            Helper::Reuse => self.define_reuse(id, function),
            Helper::UniqueBox => self.define_unique_box(id, function),
            Helper::DropBox => self.define_drop_box(id, function),
            Helper::Drop
            | Helper::Unique
            | Helper::Trim
            | Helper::Concat
            | Helper::Words
            | Helper::Fill
            | Helper::Pop => {
                unreachable!(
                    "`helper` should queue for an enum or a struct only a helper that `define_inline_helper` defines"
                )
            }
            Helper::Show | Helper::ShowComponent | Helper::AssertFormat => {
                unreachable!(
                    "`define_helpers` should define every `show` and `assert` helper itself"
                )
            }
        }
    }

    /// Starts a helper that returns nothing: returns its first parameter, the value's address,
    /// and the block that returns, and leaves the builder in the entry block.
    pub(super) fn value_helper_entry(
        &self,
        function: FunctionValue<'ctx>,
    ) -> (PointerValue<'ctx>, BasicBlock<'ctx>) {
        let entry = self.context.append_basic_block(function, "entry");
        let done = self.context.append_basic_block(function, "done");
        self.builder.position_at_end(done);
        self.builder.build_return(None).expect(POSITIONED);
        self.builder.position_at_end(entry);
        (param(function), done)
    }

    /// `@sisu_rc.retain.<T>(ptr)`: switches on the tag of the value at `ptr`, and retains each
    /// counted field of its variant: a box through `@sisu_rc.retain`, which skips `null`, any
    /// other field through `retain_at`. A struct has one variant.
    fn define_inline_retain(&self, id: Inline, function: FunctionValue<'ctx>) {
        let (value, done) = self.value_helper_entry(function);
        self.for_each_counted_field(id, value, done, |variant, field, payload| {
            if payload.boxed {
                let boxed = self.load_box(value, id, variant, field);
                self.call(self.rc_retain, &[boxed.into()]);
            } else {
                self.retain_at(self.payload_place(value, id, variant, field), payload.ty);
            }
        });
    }

    /// `@sisu_rc.release.<T>(ptr)`: releases each counted part of the value at `ptr`. Without
    /// boxes, it switches on the tag and releases each counted field of the variant through
    /// `release_at`. With boxes, it walks the value with one empty pending list per member of `T`'s
    /// component, held in its own frame, then drains them. A `Move` of a flagged local leaves the
    /// zero value in a slot, and its release releases nothing. It is variant 0 with every field
    /// zero. `release` and `walk` skip a `null` string, object, array or box, an optional whose
    /// flag is clear, and a zero enum or struct in turn.
    fn define_inline_release(&self, id: Inline, function: FunctionValue<'ctx>) {
        let (value, done) = self.value_helper_entry(function);
        let Some(members) = self.component(id) else {
            self.for_each_counted_field(id, value, done, |variant, field, payload| {
                self.release_at(self.payload_place(value, id, variant, field), payload.ty);
            });
            return;
        };
        let heads_type = self.heads_type(members.len());
        let heads = self.entry_alloca_heads(heads_type);
        let walk = self.helper(Helper::Walk, type_of(id));
        self.call(walk, &[value.into(), heads.into()]);
        let drain = self.helper(Helper::Drain, type_of(members[0]));
        self.call(drain, &[heads.into()]);
        self.branch_to(done);
    }

    /// The pending lists of a component of `members` enums or classes: one head per member, in
    /// declaration order, each `null` when its list is empty.
    ///
    /// It is an array, so LLVM builds it in constant time and prints it in constant size. A
    /// struct type with one element for each member would cost a ring of `n` members `n` steps
    /// at each use.
    pub(super) fn heads_type(&self, members: usize) -> ArrayType<'ctx> {
        let members = u32::try_from(members)
            .expect("a component should have fewer than 2^32 members, as it has as many heads");
        self.context
            .ptr_type(AddressSpace::default())
            .array_type(members)
    }

    /// A new frame slot for the heads of a component, with every head `null`.
    ///
    /// One `memset` of constant size zeroes it. A store of a constant of `heads_type` would
    /// become one store for each member, in each helper that makes the slot.
    pub(super) fn entry_alloca_heads(&self, heads_type: ArrayType<'ctx>) -> PointerValue<'ctx> {
        let heads = self.entry_alloca(heads_type.into(), "heads");
        let size = self.target_data.get_abi_size(&heads_type);
        let align = self.target_data.get_abi_alignment(&heads_type);
        self.builder
            .build_memset(
                heads,
                align,
                self.context.i8_type().const_zero(),
                self.context.i64_type().const_int(size, false),
            )
            .expect("the builder should be positioned, and an array of pointers should have a power-of-two alignment");
        heads
    }

    /// The address of the head of member `index`'s list in `heads`, of type `heads_type`.
    #[expect(
        unsafe_code,
        reason = "inkwell marks GEP unsafe for a wrong index list; this GEP takes the two indexes of an array"
    )]
    pub(super) fn head(
        &self,
        heads_type: ArrayType<'ctx>,
        heads: PointerValue<'ctx>,
        index: usize,
    ) -> PointerValue<'ctx> {
        let index = u32::try_from(index)
            .expect("a component should have fewer than 2^32 members, as it has as many heads");
        let i32_type = self.context.i32_type();
        let indexes = [
            i32_type.const_zero(),
            i32_type.const_int(u64::from(index), false),
        ];
        // SAFETY: the first index steps over the one array that `heads` points to. The second is
        // below its length, because every caller passes the index of a member of the component
        // that `heads_type` counts. `member_position` asserts this for an index found from an
        // enum. The other callers take the index from an `enumerate` over the members, or from
        // `ClassCycles`, which indexes a class in its own cycle. So the index list is valid for
        // the array type and `inbounds` is sound.
        unsafe {
            self.builder
                .build_in_bounds_gep(heads_type, heads, &indexes, "head")
                .expect(POSITIONED)
        }
    }

    /// `@sisu_rc.walk.<F>(value, heads)`: switches on the tag of the value at `value`, and
    /// releases each counted field of its variant. A boxed field that is not `null` loses 1
    /// from its box's count, and at zero the box becomes the head of its enum's list in
    /// `heads`, linked to the old head through its count word, the word `load_count` reads.
    /// Nothing else reaches a listed box, so no RC check reads that word. An inline link, when
    /// present, is walked in place with the same `heads`. Every other counted field goes through
    /// `release_at`, which may drain another component's lists in a frame of its own.
    fn define_walk(&self, id: Inline, function: FunctionValue<'ctx>) {
        let (value, done) = self.value_helper_entry(function);
        let heads = function
            .get_nth_param(1)
            .expect("the generated `walk` helper should be declared with two parameters")
            .into_pointer_value();
        let members = self
            .component(id)
            .expect("only a type whose component has boxes should get a `walk` helper");
        let heads_type = self.heads_type(members.len());
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        self.for_each_counted_field(id, value, done, |variant, field, payload| {
            let block = |name| self.context.append_basic_block(function, name);
            if !payload.boxed {
                let place = self.payload_place(value, id, variant, field);
                let Some(inner) = self.inline_link(id, payload) else {
                    self.release_at(place, payload.ty);
                    return;
                };
                let walk = self.helper(Helper::Walk, type_of(inner));
                // A link under `?`s is walked when every layer has a value.
                let next = block("link.next");
                let (mut ty, mut place) = (payload.ty, place);
                while let TypeKind::Optional(contents) = ty.kind() {
                    let some = block("link");
                    let link = self.load_link(ty, place);
                    self.branch_on(self.has_value(ty, link, "flag"), some, next);
                    self.builder.position_at_end(some);
                    place = self.optional_value_place(ty, place);
                    ty = contents;
                }
                self.call(walk, &[place.into(), heads.into()]);
                self.branch_to(next);
                self.builder.position_at_end(next);
                return;
            }
            let (live, last, next) = (block("box"), block("box.last"), block("box.next"));
            let boxed = self.load_box(value, id, variant, field);
            let null = self.builder.build_is_null(boxed, "null").expect(POSITIONED);
            self.branch_on(null, next, live);
            self.builder.position_at_end(live);
            self.decrement(boxed, last, next);
            self.builder.position_at_end(last);
            let index = self.member_position(&members, boxed_type(payload.ty));
            let head = self.head(heads_type, heads, index);
            let old = self
                .builder
                .build_load(ptr_type, head, "old")
                .expect(POSITIONED);
            self.store(boxed, old);
            self.store(head, boxed.into());
            self.branch_to(next);
            self.builder.position_at_end(next);
        });
    }

    /// `@sisu_rc.drain.<F0>(heads)`, for the component whose first member is `F0`: while some
    /// list in `heads` is not empty, takes the head box of the first such list, makes the box
    /// its count word (the word `load_count` reads) links to the new head, walks the box's
    /// value, which may list more boxes, and frees the box. It runs in one frame, however many
    /// boxes it frees.
    fn define_drain(&self, first: Inline, function: FunctionValue<'ctx>) {
        let members = self
            .component(first)
            .expect("only the first member of a component with boxes should get a `drain` helper");
        let heads = param(function);
        let heads_type = self.heads_type(members.len());
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let block = |name| self.context.append_basic_block(function, name);
        let (entry, next) = (block("entry"), block("next"));
        self.builder.position_at_end(entry);
        self.branch_to(next);
        self.builder.position_at_end(next);
        for (index, &member) in members.iter().enumerate() {
            let head = self.head(heads_type, heads, index);
            let boxed = self
                .builder
                .build_load(ptr_type, head, "box")
                .expect(POSITIONED)
                .into_pointer_value();
            let (take, empty) = (block("take"), block("empty"));
            let null = self.builder.build_is_null(boxed, "null").expect(POSITIONED);
            self.branch_on(null, empty, take);
            self.builder.position_at_end(take);
            let following = self
                .builder
                .build_load(ptr_type, boxed, "following")
                .expect(POSITIONED);
            self.store(head, following);
            let walk = self.helper(Helper::Walk, type_of(member));
            self.call(walk, &[self.box_value(member, boxed).into(), heads.into()]);
            let (size, align) = self.heap_size(&HeapBlock::Box(member));
            self.emit_free(boxed, size, align);
            self.branch_to(next);
            self.builder.position_at_end(empty);
        }
        self.builder.build_return(None).expect(POSITIONED);
    }

    /// `@sisu_rc.unbox.<F>(slot, out) -> ptr`: `slot` holds a box of `F`, never `null`. Copies
    /// the box's value to `out` and stores `null` into `slot`. A box with count 1 is returned,
    /// its value moved out. A shared box keeps its value: `out` is retained, the box loses the
    /// slot's reference, and `null` is returned. Its count was at least 2, so it stays above 0.
    fn define_unbox(&self, id: Inline, function: FunctionValue<'ctx>) {
        let nth = |n| {
            function
                .get_nth_param(n)
                .expect("the generated `unbox` helper should be declared with two parameters")
                .into_pointer_value()
        };
        let (slot, out) = (nth(0), nth(1));
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let block = |name| self.context.append_basic_block(function, name);
        let (entry, unique, shared) = (block("entry"), block("unique"), block("shared"));
        self.builder.position_at_end(entry);
        let boxed = self
            .builder
            .build_load(ptr_type, slot, "box")
            .expect(POSITIONED)
            .into_pointer_value();
        let value_ty = self
            .llvm_type(type_of(id))
            .expect("an enum or a struct should have a value type");
        let value = self.value_at(value_ty, self.box_value(id, boxed), "value");
        self.store(out, value);
        self.store(slot, ptr_type.const_null().into());
        let count = self.load_count(boxed, "count");
        let one = self.int_compare(
            IntPredicate::EQ,
            count,
            self.context.i64_type().const_int(1, false),
        );
        self.branch_on(one, unique, shared);
        self.builder.position_at_end(unique);
        self.builder.build_return(Some(&boxed)).expect(POSITIONED);
        self.builder.position_at_end(shared);
        self.call(self.helper(Helper::Retain, type_of(id)), &[out.into()]);
        let minus_one = self
            .context
            .i64_type()
            .const_int((-1_i64).cast_unsigned(), false);
        self.add_to_count(boxed, minus_one);
        self.builder
            .build_return(Some(&ptr_type.const_null()))
            .expect(POSITIONED);
    }

    /// A new block for a box of `F`.
    fn alloc_box(&self, id: Inline) -> BasicValueEnum<'ctx> {
        let (size, align) = self.heap_size(&HeapBlock::Box(id));
        self.emit_alloc(size, align, "box").into()
    }

    /// `@sisu_rc.reuse.<F>(token) -> ptr`: returns `token` when it holds a box of `F`, or a
    /// freshly allocated block when `token` is `null`.
    fn define_reuse(&self, id: Inline, function: FunctionValue<'ctx>) {
        let block = |name| self.context.append_basic_block(function, name);
        let (entry, held, empty) = (block("entry"), block("held"), block("empty"));
        self.builder.position_at_end(entry);
        let token = param(function);
        let null = self.builder.build_is_null(token, "null").expect(POSITIONED);
        self.branch_on(null, empty, held);
        self.builder.position_at_end(held);
        self.builder.build_return(Some(&token)).expect(POSITIONED);
        self.builder.position_at_end(empty);
        let boxed = self.alloc_box(id);
        self.builder.build_return(Some(&boxed)).expect(POSITIONED);
    }

    /// `@sisu_rc.free.<F>(token)`: frees the box of `F` that `token` holds, whose value was
    /// moved out; nothing when it is `null`.
    fn define_free(&self, id: Inline, function: FunctionValue<'ctx>) {
        let (boxed, done) = self.helper_entry(function);
        let (size, align) = self.heap_size(&HeapBlock::Box(id));
        self.emit_free(boxed, size, align);
        self.branch_to(done);
    }

    /// `@sisu_rc.drop_box.<F>(slot) -> ptr`: loads the box pointer from `slot` and stores `null`.
    /// Returns `null` on `null`. Releases the payload and returns the box when count is 1;
    /// decrements count and returns `null` when shared.
    fn define_drop_box(&self, id: Inline, function: FunctionValue<'ctx>) {
        let slot = param(function);
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let null_ptr = ptr_type.const_null();
        let block = |name| self.context.append_basic_block(function, name);
        let (entry, empty, live, unique, shared) = (
            block("entry"),
            block("empty"),
            block("live"),
            block("unique"),
            block("shared"),
        );
        self.builder.position_at_end(entry);
        let boxed = self
            .builder
            .build_load(ptr_type, slot, "box")
            .expect(POSITIONED)
            .into_pointer_value();
        self.store(slot, null_ptr.into());
        let is_null = self.builder.build_is_null(boxed, "null").expect(POSITIONED);
        self.branch_on(is_null, empty, live);
        self.builder.position_at_end(empty);
        self.builder
            .build_return(Some(&null_ptr))
            .expect(POSITIONED);
        self.builder.position_at_end(live);
        let count = self.load_count(boxed, "count");
        self.check_loaded_count(count, RC_FAULT_RELEASE);
        let one = self.int_compare(
            IntPredicate::EQ,
            count,
            self.context.i64_type().const_int(1, false),
        );
        self.branch_on(one, unique, shared);
        self.builder.position_at_end(unique);
        self.call(
            self.helper(Helper::Release, type_of(id)),
            &[self.box_value(id, boxed).into()],
        );
        self.builder.build_return(Some(&boxed)).expect(POSITIONED);
        self.builder.position_at_end(shared);
        let minus_one = self
            .context
            .i64_type()
            .const_int((-1_i64).cast_unsigned(), false);
        self.add_to_count(boxed, minus_one);
        self.builder
            .build_return(Some(&null_ptr))
            .expect(POSITIONED);
    }

    /// `@sisu_rc.unique_box.<F>(slot)`: makes the box in `slot`, of a boxed field of type `F`, the
    /// only holder of its value. A box with count 1 stays. A shared box keeps its value for its
    /// other holders. A new box with count 1 gets a copy, and each counted part of the copy is
    /// retained. The old box loses the slot's reference, and `slot` takes the new box. The old
    /// count was at least 2, so it stays above 0.
    fn define_unique_box(&self, id: Inline, function: FunctionValue<'ctx>) {
        let slot = param(function);
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let block = |name| self.context.append_basic_block(function, name);
        let (entry, shared, done) = (block("entry"), block("shared"), block("done"));
        self.builder.position_at_end(entry);
        let boxed = self
            .builder
            .build_load(ptr_type, slot, "box")
            .expect(POSITIONED)
            .into_pointer_value();
        let count = self.load_count(boxed, "count");
        self.check_loaded_count(count, RC_FAULT_RELEASE);
        let one = self.int_compare(
            IntPredicate::EQ,
            count,
            self.context.i64_type().const_int(1, false),
        );
        self.branch_on(one, done, shared);
        self.builder.position_at_end(shared);
        let copy = self.alloc_box(id).into_pointer_value();
        self.init_count(copy);
        let value_ty = self
            .llvm_type(type_of(id))
            .expect("an enum or a struct should have a value type");
        let value = self.value_at(value_ty, self.box_value(id, boxed), "value");
        let place = self.box_value(id, copy);
        self.store(place, value);
        self.call(self.helper(Helper::Retain, type_of(id)), &[place.into()]);
        let minus_one = self
            .context
            .i64_type()
            .const_int((-1_i64).cast_unsigned(), false);
        self.add_to_count(boxed, minus_one);
        self.store(slot, copy.into());
        self.branch_to(done);
        self.builder.position_at_end(done);
        self.builder.build_return(None).expect(POSITIONED);
    }

    /// `take_apart`, straight-line (see `Statement::TakeApart`): unboxes each token's box,
    /// outermost first, into a slot of its own; moves each binding out of its place, zeroing the
    /// source when its value keeps a rest; releases each rest; then zeroes the scrutinee's slot
    /// when it is flagged, as a move does.
    pub(super) fn take_apart(
        &self,
        scrutinee: LocalId,
        tokens: &[(LocalId, Place)],
        bindings: &[(LocalId, Place)],
        rest: &[Place],
    ) {
        let mut unboxed = Unboxed {
            child: FxHashMap::default(),
            out: vec![None],
        };
        for (token, place) in tokens {
            let mut projected_ty = self.types[scrutinee.0];
            for proj in &place.projections {
                projected_ty = match *proj {
                    Projection::Payload { variant, field } => {
                        let id = enum_of(projected_ty);
                        self.program.enums[id.0].variants[variant].fields[field].ty
                    }
                    Projection::Some => {
                        let TypeKind::Optional(inner) = projected_ty.kind() else {
                            unreachable!("`Some` should project an optional type")
                        };
                        inner
                    }
                    Projection::Index { .. } | Projection::StructField { .. } | Projection::Box => {
                        unreachable!("lowering should make a token only of a payload or optional")
                    }
                };
            }
            if matches!(projected_ty.kind(), TypeKind::Optional(..)) {
                let (slot, _, _) = self.unboxed_at(scrutinee, &place.projections, &unboxed);
                let value_ty = self
                    .llvm_type(projected_ty)
                    .expect("a boxed optional token should have a value type");
                let out = self.entry_alloca(value_ty, "unboxed");
                let (value, boxed) = self.take_boxed_token(slot, projected_ty);
                self.store(self.slot(*token).0, boxed.into());
                self.store(out, value);
                unboxed.insert(&place.projections, out, projected_ty);
            } else {
                let slot = match place.projections.split_last() {
                    Some((&Projection::Payload { variant, field }, outer)) => {
                        let (parent, ty, _) = self.unboxed_at(scrutinee, outer, &unboxed);
                        self.field_slot(parent, Inline::Enum(enum_of(ty)), variant, field)
                    }
                    Some((&Projection::Some, outer)) => {
                        self.unboxed_at(scrutinee, outer, &unboxed).0
                    }
                    Some((
                        Projection::Index { .. } | Projection::StructField { .. } | Projection::Box,
                        _,
                    ))
                    | None => {
                        unreachable!("lowering should make a token only of a payload or optional")
                    }
                };
                let inner = self.types[token.0];
                let value_ty = self
                    .llvm_type(inner)
                    .expect("a token's type should have a value type");
                let out = self.entry_alloca(value_ty, "unboxed");
                let boxed = self
                    .builder
                    .build_call(
                        self.helper(Helper::Unbox, inner),
                        &[slot.into(), out.into()],
                        "token",
                    )
                    .expect(POSITIONED)
                    .try_as_basic_value()
                    .basic()
                    .expect("`unbox` should return a pointer, as `helper` declares it");
                self.store(self.slot(*token).0, boxed);
                unboxed.insert(&place.projections, out, inner);
            }
        }
        // Each rest's address, and whether each value keeps a rest.
        let mut kept = vec![false; unboxed.out.len()];
        let rest: Vec<(PointerValue<'ctx>, Type)> = (rest.iter())
            .map(|place| {
                let (address, ty, value) = self.unboxed_at(scrutinee, &place.projections, &unboxed);
                kept[value] = true;
                (address, ty)
            })
            .collect();
        for (binding, place) in bindings {
            let (address, _, value) = self.unboxed_at(scrutinee, &place.projections, &unboxed);
            let (slot, ty) = self.slot(*binding);
            let binding_ty = self.types[binding.0];
            let moved = self.load_live_place(binding_ty, address, "moved", None);
            if kept[value] {
                self.store_zero(address, ty);
            }
            self.store(slot, moved);
        }
        for (address, ty) in rest {
            self.release_at(address, ty);
        }
        // No `--rc-checks` moved mark is set: `check_not_moved` (rc.rs) skips enums.
        if self.flagged[scrutinee.0] {
            let (slot, ty) = self.slot(scrutinee);
            self.store_zero(slot, ty);
        }
    }

    /// The address of the value at `projections` from `scrutinee`, its type, and the node in
    /// `unboxed` of the value that holds it: the scrutinee, node 0, or a token's box, whose value
    /// is in that token's slot.
    fn unboxed_at(
        &self,
        scrutinee: LocalId,
        projections: &[Projection],
        unboxed: &Unboxed<'ctx>,
    ) -> (PointerValue<'ctx>, Type, usize) {
        let (mut address, _) = self.slot(scrutinee);
        let mut ty = self.types[scrutinee.0];
        let mut boxed = false;
        let mut node = Some(0);
        let mut value = 0;
        let mut i = 0;
        while i < projections.len() {
            let Projection::Payload { variant, field } = projections[i] else {
                (address, ty, boxed) = self.some_place(address, ty, boxed);
                i += 1;
                continue;
            };
            let id = enum_of(ty);
            let payload = &self.program.enums[id.0].variants[variant].fields[field];
            ty = payload.ty;
            boxed = payload.boxed;
            node = node.and_then(|node| unboxed.child(node, variant, field));
            if let Some((n, (out, out_ty))) = node.and_then(|n| Some((n, unboxed.out[n]?))) {
                value = n;
                address = out;
                ty = out_ty;
                boxed = false;
                i += 1;
                // Skip `Some` projections already peeled when unboxing this token.
                while i < projections.len() && matches!(projections[i], Projection::Some) {
                    i += 1;
                }
            } else {
                address = self.field_slot(address, Inline::Enum(id), variant, field);
                i += 1;
            }
        }
        (address, ty, value)
    }

    /// `@sisu_rc.eq.<T>(a, b) -> i1`: with boxes, `eq_component` of `T`'s component, given
    /// `T`'s index in it. Without, `false` when the tags differ, else whether each pair of the
    /// variant's fields is `==`, stopping at the first that is not. It neither retains nor
    /// releases. A struct has one variant.
    fn define_inline_eq(&self, id: Inline, function: FunctionValue<'ctx>) {
        let block = |name| self.context.append_basic_block(function, name);
        let nth = |n| {
            function
                .get_nth_param(n)
                .expect("the generated `eq` helper should be declared with two parameters")
                .into_pointer_value()
        };
        let (a, b) = (nth(0), nth(1));
        let entry = block("entry");
        if let Some(members) = self.component(id) {
            self.builder.position_at_end(entry);
            let component = self.helper(Helper::EqComponent, type_of(members[0]));
            let args = [self.member_index(&members, id).into(), a.into(), b.into()];
            let equal = self.call_component(component, &args);
            self.builder.build_return(Some(&equal)).expect(POSITIONED);
            return;
        }
        let fields = block("fields");
        let (equal, unequal) = self.eq_returns(function);
        self.builder.position_at_end(entry);
        let tag = self.variant_tag(id, a);
        let same = self.int_compare(IntPredicate::EQ, tag, self.variant_tag(id, b));
        self.branch_on(same, fields, unequal);
        self.builder.position_at_end(fields);
        self.for_each_field(
            id,
            tag,
            equal,
            |_| true,
            |variant, field, _| {
                let pair = self.fields_equal((id, variant, field), a, b);
                let next = block("next");
                self.branch_on(pair, next, unequal);
                self.builder.position_at_end(next);
            },
        );
    }

    /// Whether payload field `field` of variant `variant` is `==` in the values of the enum or
    /// struct `id` at `a` and `b`. Both values are of that variant. An enum or a struct field is
    /// read by address, and a field of any other type by value.
    pub(super) fn fields_equal(
        &self,
        (id, variant, field): (Inline, usize, usize),
        a: PointerValue<'ctx>,
        b: PointerValue<'ctx>,
    ) -> IntValue<'ctx> {
        let ty = self.field_of(id, variant, field).ty;
        if let TypeKind::Enum(..) | TypeKind::Struct(..) = ty.kind() {
            return self.equal_at(
                ty,
                self.payload_place(a, id, variant, field),
                self.payload_place(b, id, variant, field),
            );
        }
        let value = |at| self.payload_value(at, id, variant, field);
        self.equal(ty, value(a), value(b))
    }

    /// A call of `@sisu_rc.eq_component.<F0>` with `args`: `kind`, `a` and `b`.
    fn call_component(
        &self,
        component: FunctionValue<'ctx>,
        args: &[BasicMetadataValueEnum<'ctx>],
    ) -> IntValue<'ctx> {
        self.builder
            .build_call(component, args, "eq")
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("the generated `eq_component` helper should return a `bool`")
            .into_int_value()
    }

    /// The value of the inline link of type `ty`, `G` or `G?`, at `place`.
    pub(super) fn load_link(&self, ty: Type, place: PointerValue<'ctx>) -> BasicValueEnum<'ctx> {
        let llvm_ty = self
            .llvm_type(ty)
            .expect("an inline link should be of an enum type or its optional");
        self.copied_at(llvm_ty, place, "link")
    }

    /// The type of link `field` of variant `variant`, and its addresses in the values of the enum
    /// or struct `id` at `a` and `b`. The link is a box or an inline link. It branches to `same`
    /// when the pair is equal at once, and to `unequal` when only one is present. Then it leaves
    /// the builder where both values are present. Two boxes go through `boxes_differ`. Two inline
    /// `G?`s are compared by presence first, so an absent one's payload is never read. Each address
    /// points into the values at `a` and `b`, never into a copy, so a pending pair stays valid.
    fn link_pair(
        &self,
        (id, variant, field): (Inline, usize, usize),
        a: PointerValue<'ctx>,
        b: PointerValue<'ctx>,
        same: BasicBlock<'ctx>,
        unequal: BasicBlock<'ctx>,
    ) -> (Inline, PointerValue<'ctx>, PointerValue<'ctx>) {
        let payload = self.field_of(id, variant, field);
        let ty = payload.ty;
        let inner = boxed_type(ty);
        if payload.boxed {
            let (ty, box_a, box_b) = match nested(ty) {
                None => (
                    ty,
                    self.load_box(a, id, variant, field),
                    self.load_box(b, id, variant, field),
                ),
                Some(_) => self.layer_boxes(ty, a, b, (id, variant, field), same, unequal),
            };
            self.boxes_differ(ty, box_a, box_b, same, unequal);
            return (
                inner,
                self.box_value(inner, box_a),
                self.box_value(inner, box_b),
            );
        }
        let (place_a, place_b) = (
            self.payload_place(a, id, variant, field),
            self.payload_place(b, id, variant, field),
        );
        // Under each `?` the flags are compared first, so an absent layer's payload is never read.
        let (mut ty, mut place_a, mut place_b) = (ty, place_a, place_b);
        while let TypeKind::Optional(contents) = ty.kind() {
            let (link_a, link_b) = (self.load_link(ty, place_a), self.load_link(ty, place_b));
            let (fa, fb) = (
                self.has_value(ty, link_a, "flag"),
                self.has_value(ty, link_b, "flag"),
            );
            let function = self.current_function();
            let block = |name| self.context.append_basic_block(function, name);
            let (flags, both) = (block("link.flags"), block("link.both"));
            let flags_equal = self.int_compare(IntPredicate::EQ, fa, fb);
            self.branch_on(flags_equal, flags, unequal);
            self.builder.position_at_end(flags);
            self.branch_on(fa, both, same);
            self.builder.position_at_end(both);
            (place_a, place_b) = (
                self.optional_value_place(ty, place_a),
                self.optional_value_place(ty, place_b),
            );
            ty = contents;
        }
        (inner, place_a, place_b)
    }

    /// The box pointers of boxed field `field` of variant `variant` in the values of the enum or
    /// struct `id` at `a` and `b`. The pointers are after the flags. It also gives the type of the
    /// box, `F?`. The field is of the optional of an optional `ty`. At each layer past the first,
    /// unequal flags go to `unequal`, and two clear ones to `same`.
    fn layer_boxes(
        &self,
        mut ty: Type,
        a: PointerValue<'ctx>,
        b: PointerValue<'ctx>,
        (id, variant, field): (Inline, usize, usize),
        same: BasicBlock<'ctx>,
        unequal: BasicBlock<'ctx>,
    ) -> (Type, PointerValue<'ctx>, PointerValue<'ctx>) {
        let (mut slot_a, mut slot_b) = (
            self.field_slot(a, id, variant, field),
            self.field_slot(b, id, variant, field),
        );
        while let Some(payload) = nested(ty) {
            let (fa, fb) = (
                self.load_layer_flag(ty, slot_a),
                self.load_layer_flag(ty, slot_b),
            );
            let function = self.current_function();
            let block = |name| self.context.append_basic_block(function, name);
            let (flags, both) = (block("layer.flags"), block("layer.both"));
            self.branch_on(self.int_compare(IntPredicate::EQ, fa, fb), flags, unequal);
            self.builder.position_at_end(flags);
            self.branch_on(fa, both, same);
            self.builder.position_at_end(both);
            (slot_a, slot_b) = (
                self.layer_place(ty, slot_a, 1),
                self.layer_place(ty, slot_b, 1),
            );
            ty = payload;
        }
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let load = |slot| {
            self.builder
                .build_load(ptr_type, slot, "box")
                .expect(POSITIONED)
                .into_pointer_value()
        };
        (ty, load(slot_a), load(slot_b))
    }

    /// `compare_at_once` on the boxes `a` and `b` of a boxed field of type `ty`, `F` or `F?`,
    /// which branches to `same` or `unequal`; only an `F?` box is `null`, for `None`.
    fn boxes_differ(
        &self,
        ty: Type,
        a: PointerValue<'ctx>,
        b: PointerValue<'ctx>,
        same: BasicBlock<'ctx>,
        unequal: BasicBlock<'ctx>,
    ) {
        let nullable = matches!(ty.kind(), TypeKind::Optional(_));
        let at_once = self.equal_at_once(self.reflexive(ty), a, b);
        self.compare_at_once(at_once, nullable, a, b, same, unequal);
    }

    /// The `kind` of `member` in its component: its index, as an `i32`.
    pub(super) fn member_index(&self, members: &Arc<[Inline]>, member: Inline) -> IntValue<'ctx> {
        self.kind(self.member_position(members, member))
    }

    /// The `kind` of the member at `index` in a component, as an `i32`.
    pub(super) fn kind(&self, index: usize) -> IntValue<'ctx> {
        let index = u64::try_from(index).expect("a member index should fit in a `u64`");
        self.context.i32_type().const_int(index, false)
    }

    /// `@sisu_rc.eq_component.<F0>(kind, a, b) -> i1`: `==` on the values at `a` and `b` of
    /// member `kind` of the component whose first member is `F0`. It switches on `kind`, then
    /// compares as `eq` does. It compares a link, a box or an inline link (`inline_link`) by
    /// the values it holds: see `link_pair`. It neither retains nor releases. It compares depth
    /// first. In each variant it compares the fields in order and stops at the first
    /// difference, as a recursive `==` does. A link that is the last field loops: `kind`, `a`
    /// and `b` become that link's enum and its two values. Before any other link, it pushes
    /// where the value's comparison goes on (`push_pending`). Then it loops into the link.
    /// When a value is done, it pops that place and goes on there. So it compares any depth
    /// and shape of value in one frame. Every address it holds points into the compared
    /// values, which the caller keeps alive.
    fn define_eq_component(&self, first: Inline, function: FunctionValue<'ctx>) {
        let members = self.component(first).expect(
            "only the first member of a component with boxes should get an `eq_component` helper",
        );
        let block = |name| self.context.append_basic_block(function, name);
        let (entry, top, pop, dispatch) = (
            block("entry"),
            block("loop"),
            block("pop"),
            block("dispatch"),
        );
        let nth = |n| {
            function.get_nth_param(n).expect(
                "the generated `eq_component` helper should be declared with three parameters",
            )
        };
        self.builder.position_at_end(entry);
        let pending = self.empty_pending();
        let (equal, unequal) = self.pending_returns(function, &pending);
        self.builder.position_at_end(entry);
        self.branch_to(top);
        let ptr_type = self.context.ptr_type(AddressSpace::default()).into();
        let types: [BasicTypeEnum<'ctx>; 3] = [self.context.i32_type().into(), ptr_type, ptr_type];
        let phis = |at, name| {
            self.builder.position_at_end(at);
            types.map(|ty| self.builder.build_phi(ty, name).expect(POSITIONED))
        };
        let (current, popped) = (phis(top, "current"), phis(dispatch, "popped"));
        for (phi, n) in current.iter().zip(0..) {
            phi.add_incoming(&[(&nth(n), entry)]);
        }
        self.builder.position_at_end(top);
        let starts: Vec<_> = members.iter().map(|&m| block(self.name_of(m))).collect();
        let cases = starts
            .iter()
            .enumerate()
            .skip(1)
            .map(|(index, &start)| (self.kind(index), start));
        // `kind` is always a member's index, so the first member can be the default.
        let kind = current[0].as_basic_value().into_int_value();
        self.switch(kind, starts[0], cases);
        let eq = EqLoop {
            members,
            top,
            current,
            pop,
            unequal,
            popped,
        };
        let mut resumes = Vec::new();
        let no_eq = self.eq_unreachable_members(&eq.members);
        for (member_at, (&id, &start)) in eq.members.iter().zip(&starts).enumerate() {
            self.builder.position_at_end(start);
            let a = current[1].as_basic_value().into_pointer_value();
            let b = current[2].as_basic_value().into_pointer_value();
            // A member whose `Eq` is written is compared by its `eq`, wherever a link meets it.
            let ty = type_of(id);
            if let Some(method) = self.written_eq(ty) {
                let borrowed = &self.mir.functions[method.0].borrowed;
                let same = self.call_written_eq(method, ty, [a, b], borrowed);
                self.branch_on(same, pop, unequal);
                continue;
            }
            if no_eq[member_at] {
                self.builder.build_unreachable().expect(POSITIONED);
                continue;
            }
            let tag = self.variant_tag(id, a);
            let same = self.int_compare(IntPredicate::EQ, tag, self.variant_tag(id, b));
            let fields = block("fields");
            self.branch_on(same, fields, unequal);
            self.builder.position_at_end(fields);
            for (variant, at) in self.switch_variants(id, tag, pop, |_| true) {
                self.builder.position_at_end(at);
                self.compare_variant(&eq, &pending, &mut resumes, (id, variant));
            }
        }
        self.builder.position_at_end(pop);
        self.pop_pending(&pending, equal, dispatch, popped);
        self.builder.position_at_end(dispatch);
        let Some((&default, rest)) = resumes.split_first() else {
            // No variant has a link that is not its last field, so nothing is ever pushed.
            self.builder.build_unreachable().expect(POSITIONED);
            return;
        };
        let cases = rest
            .iter()
            .enumerate()
            .map(|(index, &at)| (super::int_const(self.context.i32_type(), index + 1), at));
        let resume = popped[0].as_basic_value().into_int_value();
        self.switch(resume, default, cases);
    }

    /// Marks each member of `members` that cannot be compared structurally because it reaches an
    /// `any` value without passing through a written `eq`. Such a member is unreachable in
    /// `eq_component`: a written `eq` stops the walk before it.
    fn eq_unreachable_members(&self, members: &[Inline]) -> Vec<bool> {
        let mut visited = FxHashSet::default();
        let mut pending = Vec::new();
        for &id in members {
            let ty = type_of(id);
            if visited.insert(ty) {
                pending.push(ty);
            }
        }
        let mut rev: FxHashMap<Type, Vec<Type>> = FxHashMap::default();
        let mut bad = FxHashSet::default();
        let mut bad_queue = Vec::new();
        while let Some(ty) = pending.pop() {
            match ty.kind() {
                TypeKind::Any(..) => {
                    bad.insert(ty);
                    bad_queue.push(ty);
                }
                TypeKind::Enum(..) | TypeKind::Struct(..) if self.written_eq(ty).is_some() => {}
                TypeKind::Enum(..) | TypeKind::Struct(..) => {
                    let id = ty
                        .inline_type()
                        .expect("an enum or struct should have an inline id");
                    let variants = match id {
                        Inline::Enum(e) => self.program.enums[e.0].variants.len(),
                        Inline::Struct(_) => 1,
                    };
                    for variant in 0..variants {
                        for payload in self.fields_of(id, variant) {
                            let child = payload.ty;
                            rev.entry(child).or_default().push(ty);
                            if visited.insert(child) {
                                pending.push(child);
                            }
                        }
                    }
                }
                TypeKind::Optional(child) | TypeKind::Array(child) => {
                    rev.entry(child).or_default().push(ty);
                    if visited.insert(child) {
                        pending.push(child);
                    }
                }
                TypeKind::Int(_)
                | TypeKind::Float(_)
                | TypeKind::Bool
                | TypeKind::Char
                | TypeKind::String
                | TypeKind::Unit
                | TypeKind::Never
                | TypeKind::Function(..) => {}
                TypeKind::Param(..) | TypeKind::Assoc(..) => {
                    unreachable!("only concrete types reach codegen")
                }
                TypeKind::Infer(..) => {
                    unreachable!("the checker's write_back should leave no inference variable")
                }
            }
        }
        while let Some(cur) = bad_queue.pop() {
            if let Some(parents) = rev.get(&cur) {
                for &parent in parents {
                    if bad.insert(parent) {
                        bad_queue.push(parent);
                    }
                }
            }
        }
        members
            .iter()
            .map(|&id| bad.contains(&type_of(id)))
            .collect()
    }

    /// Whether payload field `payload` of the enum or struct `id` is a link: a box, or an inline
    /// link.
    pub(super) fn is_link(&self, id: Inline, payload: &Payload) -> bool {
        payload.boxed || self.inline_link(id, payload).is_some()
    }

    /// Compares the fields of variant `variant` of the enum or struct `id`, in the loop `eq`, from
    /// the builder's block, in field order. Before each link that is not the last field, it pushes
    /// the index of a new block in `resumes` and loops into the link. That block goes on from the
    /// next field. A last field that is a link loops with no push. Else the value is done and goes
    /// to `pop`.
    fn compare_variant(
        &self,
        eq: &EqLoop<'ctx>,
        pending: &Pending<'ctx>,
        resumes: &mut Vec<BasicBlock<'ctx>>,
        (id, variant): (Inline, usize),
    ) {
        let function = self.current_function();
        let pointer = |phi: PhiValue<'ctx>| phi.as_basic_value().into_pointer_value();
        let (mut a, mut b) = (pointer(eq.current[1]), pointer(eq.current[2]));
        let payloads = self.fields_of(id, variant);
        let looped = payloads
            .iter()
            .enumerate()
            .next_back()
            .filter(|(_, payload)| self.is_link(id, payload))
            .map(|(field, _)| field);
        for (field, payload) in payloads.iter().enumerate() {
            if looped == Some(field) {
                continue;
            }
            if !self.is_link(id, payload) {
                let next = self.context.append_basic_block(function, "next");
                let pair = self.fields_equal((id, variant, field), a, b);
                self.branch_on(pair, next, eq.unequal);
                self.builder.position_at_end(next);
                continue;
            }
            let resume = self.context.append_basic_block(function, "resume");
            let index = u64::try_from(resumes.len()).expect("a resume index should fit in a `u64`");
            resumes.push(resume);
            let index = self.context.i32_type().const_int(index, false).into();
            self.push_pending(pending, [index, a.into(), b.into()]);
            self.enter_link(eq, (id, variant, field), a, b);
            self.builder.position_at_end(resume);
            (a, b) = (pointer(eq.popped[1]), pointer(eq.popped[2]));
        }
        match looped {
            Some(field) => self.enter_link(eq, (id, variant, field), a, b),
            None => self.branch_to(eq.pop),
        }
    }

    /// Loops into link `field` of variant `variant` in the values of the enum or struct `id` at `a`
    /// and `b`. It does this when `link_pair` does not decide the pair at once. Equal goes to
    /// `pop`.
    fn enter_link(
        &self,
        eq: &EqLoop<'ctx>,
        link: (Inline, usize, usize),
        a: PointerValue<'ctx>,
        b: PointerValue<'ctx>,
    ) {
        let (inner, value_a, value_b) = self.link_pair(link, a, b, eq.pop, eq.unequal);
        let from = self.current_block();
        let values: [BasicValueEnum<'ctx>; 3] = [
            self.member_index(&eq.members, inner).into(),
            value_a.into(),
            value_b.into(),
        ];
        for (phi, value) in eq.current.iter().zip(values) {
            phi.add_incoming(&[(&value, from)]);
        }
        self.branch_to(eq.top);
    }

    /// The blocks of an `eq_component` helper that return `true` and `false`. Both go to one
    /// block that frees the buffer of `pending` when a push allocated it, then returns.
    fn pending_returns(
        &self,
        function: FunctionValue<'ctx>,
        pending: &Pending<'ctx>,
    ) -> (BasicBlock<'ctx>, BasicBlock<'ctx>) {
        let block = |name| self.context.append_basic_block(function, name);
        let (equal, unequal, finish) = (block("equal"), block("unequal"), block("finish"));
        for at in [equal, unequal] {
            self.builder.position_at_end(at);
            self.branch_to(finish);
        }
        self.builder.position_at_end(finish);
        let bool_type = self.context.bool_type();
        let result = self.phi(
            bool_type,
            &[
                (bool_type.const_int(1, false), equal),
                (bool_type.const_zero(), unequal),
            ],
        );
        self.free_pending(pending);
        self.builder.build_return(Some(&result)).expect(POSITIONED);
        (equal, unequal)
    }

    /// No pending pairs: no top pair held, and a buffer that is `null`, with capacity and
    /// length 0, so that a comparison that never holds two pairs at once allocates nothing.
    pub(super) fn empty_pending(&self) -> Pending<'ctx> {
        let i64_type = self.context.i64_type();
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let bool_type = self.context.bool_type();
        let pending = Pending {
            top: self.entry_alloca(self.pending_pair().into(), "pending.top"),
            held: self.entry_alloca(bool_type.into(), "pending.held"),
            buffer: self.entry_alloca(ptr_type.into(), "pending"),
            cap: self.entry_alloca(i64_type.into(), "pending.cap"),
            len: self.entry_alloca(i64_type.into(), "pending.len"),
        };
        self.store(pending.held, bool_type.const_zero().into());
        self.store(pending.buffer, ptr_type.const_null().into());
        self.store(pending.cap, i64_type.const_zero().into());
        self.store(pending.len, i64_type.const_zero().into());
        pending
    }

    /// The `i64` in the `Pending` slot `slot`.
    fn load_pending(&self, slot: PointerValue<'ctx>) -> IntValue<'ctx> {
        self.builder
            .build_load(self.context.i64_type(), slot, "pending")
            .expect(POSITIONED)
            .into_int_value()
    }

    /// Whether `pending` holds a top pair.
    fn pending_held(&self, pending: &Pending<'ctx>) -> IntValue<'ctx> {
        self.builder
            .build_load(self.context.bool_type(), pending.held, "held")
            .expect(POSITIONED)
            .into_int_value()
    }

    /// The buffer pointer of `pending`.
    fn pending_buffer(&self, pending: &Pending<'ctx>) -> PointerValue<'ctx> {
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        self.builder
            .build_load(ptr_type, pending.buffer, "buffer")
            .expect(POSITIONED)
            .into_pointer_value()
    }

    /// The address of pair `index` in the buffer `buffer`.
    #[expect(
        unsafe_code,
        reason = "inkwell marks GEP unsafe for a wrong index list; this GEP takes one `i64` index"
    )]
    fn pending_entry(
        &self,
        buffer: PointerValue<'ctx>,
        index: IntValue<'ctx>,
    ) -> PointerValue<'ctx> {
        // SAFETY: the one `i64` index steps over whole pairs and never into an aggregate, so
        // it is valid for the pair type. `inbounds` is sound because every caller passes an
        // index below the buffer's capacity: a push grows a full buffer first, and a pop takes
        // an index below the length.
        unsafe {
            self.builder
                .build_in_bounds_gep(self.pending_pair(), buffer, &[index], "pair")
                .expect(POSITIONED)
        }
    }

    /// The `kind`, `a` and `b` of the pending pair at `at`.
    fn load_pair(&self, at: PointerValue<'ctx>) -> [BasicValueEnum<'ctx>; 3] {
        let pair = self.pending_pair();
        let ptr_type = self.context.ptr_type(AddressSpace::default()).into();
        let types: [BasicTypeEnum<'ctx>; 3] = [self.context.i32_type().into(), ptr_type, ptr_type];
        let mut index = 0;
        types.map(|ty| {
            let field = self
                .builder
                .build_struct_gep(pair, at, index, "part")
                .expect("a pending pair should have three elements");
            index += 1;
            self.builder
                .build_load(ty, field, "part")
                .expect(POSITIONED)
        })
    }

    /// Stores `pair`, its `kind`, `a` and `b`, as the pending pair at `at`.
    fn store_pair(&self, at: PointerValue<'ctx>, pair: [BasicValueEnum<'ctx>; 3]) {
        for (index, value) in (0..).zip(pair) {
            let field = self
                .builder
                .build_struct_gep(self.pending_pair(), at, index, "part")
                .expect("a pending pair should have three elements");
            self.store(field, value);
        }
    }

    /// Pushes `pair` onto `pending`. It becomes the top pair, which lives in the helper's
    /// frame; a top pair held before moves to the buffer (`push_buffer`). So the buffer
    /// grows only when the comparison waits on two pairs at once.
    pub(super) fn push_pending(&self, pending: &Pending<'ctx>, pair: [BasicValueEnum<'ctx>; 3]) {
        let function = self.current_function();
        let (spill, set) = (
            self.context.append_basic_block(function, "pending.spill"),
            self.context.append_basic_block(function, "pending.set"),
        );
        self.branch_on(self.pending_held(pending), spill, set);
        self.builder.position_at_end(spill);
        self.push_buffer(pending, self.load_pair(pending.top));
        self.branch_to(set);
        self.builder.position_at_end(set);
        self.store_pair(pending.top, pair);
        let held = self.context.bool_type().const_int(1, false);
        self.store(pending.held, held.into());
    }

    /// Pushes `pair` onto the buffer of `pending`. A full buffer grows first: the first push
    /// allocates room for `FIRST_PENDING` pairs, and each later one doubles it.
    fn push_buffer(&self, pending: &Pending<'ctx>, pair: [BasicValueEnum<'ctx>; 3]) {
        let function = self.current_function();
        let block = |name| self.context.append_basic_block(function, name);
        let (grow, first, double, put) = (
            block("pending.grow"),
            block("pending.first"),
            block("pending.double"),
            block("pending.put"),
        );
        let i64_type = self.context.i64_type();
        let (len, cap) = (
            self.load_pending(pending.len),
            self.load_pending(pending.cap),
        );
        self.branch_on(self.int_compare(IntPredicate::EQ, len, cap), grow, put);
        self.builder.position_at_end(grow);
        let buffer = self.pending_buffer(pending);
        let null = self
            .builder
            .build_is_null(buffer, "null")
            .expect(POSITIONED);
        self.branch_on(null, first, double);
        self.builder.position_at_end(first);
        let first_cap = i64_type.const_int(FIRST_PENDING, false);
        let (size, align) = self.heap_size(&HeapBlock::Pending { cap: first_cap });
        let allocated = self.emit_alloc(size, align, "pending");
        self.store(pending.buffer, allocated.into());
        self.store(pending.cap, first_cap.into());
        self.branch_to(put);
        self.builder.position_at_end(double);
        let doubled = self
            .builder
            .build_int_nuw_mul(cap, i64_type.const_int(2, false), "cap")
            .expect(POSITIONED);
        let (old_size, align) = self.heap_size(&HeapBlock::Pending { cap });
        let (new_size, _) = self.heap_size(&HeapBlock::Pending { cap: doubled });
        let args = [
            buffer.into(),
            old_size.into(),
            align.into(),
            new_size.into(),
        ];
        let grown = self.call_pointer(self.realloc(), &args);
        self.store(pending.buffer, grown.into());
        self.store(pending.cap, doubled.into());
        self.branch_to(put);
        self.builder.position_at_end(put);
        self.store_pair(self.pending_entry(self.pending_buffer(pending), len), pair);
        let one = i64_type.const_int(1, false);
        let more = self
            .builder
            .build_int_nuw_add(len, one, "len")
            .expect(POSITIONED);
        self.store(pending.len, more.into());
    }

    /// Pops the last pair of `pending` into the `popped` phis of block `resumed`, and branches
    /// there: the top pair when one is held, else the buffer's last. Branches to `empty` when
    /// `pending` holds no pair.
    pub(super) fn pop_pending(
        &self,
        pending: &Pending<'ctx>,
        empty: BasicBlock<'ctx>,
        resumed: BasicBlock<'ctx>,
        popped: [PhiValue<'ctx>; 3],
    ) {
        let function = self.current_function();
        let block = |name| self.context.append_basic_block(function, name);
        let (from_top, check, from_buffer) =
            (block("pop.top"), block("pop.check"), block("pop.buffer"));
        let take = |pair: [BasicValueEnum<'ctx>; 3]| {
            let from = self.current_block();
            for (phi, value) in popped.iter().zip(pair) {
                phi.add_incoming(&[(&value, from)]);
            }
            self.branch_to(resumed);
        };
        self.branch_on(self.pending_held(pending), from_top, check);
        self.builder.position_at_end(from_top);
        self.store(pending.held, self.context.bool_type().const_zero().into());
        take(self.load_pair(pending.top));
        self.builder.position_at_end(check);
        let len = self.load_pending(pending.len);
        let zero = self.context.i64_type().const_zero();
        self.branch_on(
            self.int_compare(IntPredicate::EQ, len, zero),
            empty,
            from_buffer,
        );
        self.builder.position_at_end(from_buffer);
        let one = self.context.i64_type().const_int(1, false);
        let last = self
            .builder
            .build_int_nuw_sub(len, one, "last")
            .expect(POSITIONED);
        self.store(pending.len, last.into());
        take(self.load_pair(self.pending_entry(self.pending_buffer(pending), last)));
    }

    /// Frees the buffer of `pending` when a push allocated it.
    pub(super) fn free_pending(&self, pending: &Pending<'ctx>) {
        let function = self.current_function();
        let (free, done) = (
            self.context.append_basic_block(function, "pending.free"),
            self.context.append_basic_block(function, "pending.done"),
        );
        let buffer = self.pending_buffer(pending);
        let null = self
            .builder
            .build_is_null(buffer, "null")
            .expect(POSITIONED);
        self.branch_on(null, done, free);
        self.builder.position_at_end(free);
        let cap = self.load_pending(pending.cap);
        let (size, align) = self.heap_size(&HeapBlock::Pending { cap });
        self.emit_free(buffer, size, align);
        self.branch_to(done);
        self.builder.position_at_end(done);
    }

    /// A call of `callee`, a runtime function that returns a pointer, with `args`.
    fn call_pointer(
        &self,
        callee: FunctionValue<'ctx>,
        args: &[BasicMetadataValueEnum<'ctx>],
    ) -> PointerValue<'ctx> {
        self.builder
            .build_call(callee, args, "pending")
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect(
                "the runtime's allocators should return a pointer, as the runtime declares them",
            )
            .into_pointer_value()
    }

    /// `for_each_field` over the counted fields, boxes included, of the value at `value`.
    pub(super) fn for_each_counted_field(
        &self,
        id: Inline,
        value: PointerValue<'ctx>,
        done: BasicBlock<'ctx>,
        each: impl FnMut(usize, usize, &Payload),
    ) {
        let enums = &self.program.enums;
        self.for_each_field(
            id,
            self.variant_tag(id, value),
            done,
            |payload| payload.boxed || payload.ty.is_counted(enums, &self.program.structs),
            each,
        );
    }

    /// Switches on `tag`, of the enum or struct `id` (`variant_tag`). Each variant with a field
    /// that `wanted` picks gets a block that runs `each(variant, field, payload)` for each picked
    /// field in order, then branches to `done`; every other tag branches to `done` at once.
    fn for_each_field(
        &self,
        id: Inline,
        tag: IntValue<'ctx>,
        done: BasicBlock<'ctx>,
        wanted: impl Fn(&Payload) -> bool,
        mut each: impl FnMut(usize, usize, &Payload),
    ) {
        for (variant, block) in self.switch_variants(id, tag, done, &wanted) {
            self.builder.position_at_end(block);
            for (field, payload) in self.fields_of(id, variant).iter().enumerate() {
                if wanted(payload) {
                    each(variant, field, payload);
                }
            }
            self.branch_to(done);
        }
    }

    /// Switches on `tag`, of the enum or struct `id` (`variant_tag`): each variant with a field
    /// that `wanted` picks goes to a new block, returned with the variant's index; every other
    /// tag goes to `done`.
    pub(super) fn switch_variants(
        &self,
        id: Inline,
        tag: IntValue<'ctx>,
        done: BasicBlock<'ctx>,
        wanted: impl Fn(&Payload) -> bool,
    ) -> Vec<(usize, BasicBlock<'ctx>)> {
        let function = self.current_function();
        let tag_type = tag.get_type();
        let arms: Vec<_> = (0_u64..)
            .zip(self.variants_of(id))
            .enumerate()
            .filter(|(_, (_, (_, fields)))| fields.iter().any(&wanted))
            .map(|(index, (value, (name, _)))| {
                let block = self.context.append_basic_block(function, name);
                (index, tag_type.const_int(value, false), block)
            })
            .collect();
        let cases = arms.iter().map(|&(_, value, block)| (value, block));
        self.switch(tag, done, cases);
        arms.into_iter()
            .map(|(variant, _, block)| (variant, block))
            .collect()
    }
}

/// The blocks and phis of an `eq_component` helper's loop that each variant's comparison uses.
struct EqLoop<'ctx> {
    members: Arc<[Inline]>,
    /// The loop's head, and its `kind`, `a` and `b` phis.
    top: BasicBlock<'ctx>,
    current: [PhiValue<'ctx>; 3],
    /// Where a value whose fields are all compared goes.
    pop: BasicBlock<'ctx>,
    unequal: BasicBlock<'ctx>,
    /// The resume index, `a` and `b` of a popped pair.
    popped: [PhiValue<'ctx>; 3],
}

/// The first capacity of a buffer of pending pairs, in pairs.
const FIRST_PENDING: u64 = 8;

/// The slots of the pending pairs of an `eq_component` helper, in its entry block, which
/// `mem2reg` makes phis: the top pair and whether it is held, then the buffer of the pairs
/// below it, `null` until the first spill, its capacity and its length.
pub(super) struct Pending<'ctx> {
    top: PointerValue<'ctx>,
    held: PointerValue<'ctx>,
    buffer: PointerValue<'ctx>,
    cap: PointerValue<'ctx>,
    len: PointerValue<'ctx>,
}

/// A `take_apart`'s token places as a trie of their prefixes, so that finding a place's token
/// costs one lookup per projection: node 0 is the scrutinee, and a node's child is keyed by the
/// node and the payload projection that reaches it.
struct Unboxed<'ctx> {
    child: FxHashMap<(usize, usize, usize), usize>,
    /// The slot and unboxed type for each node that is a token's place.
    out: Vec<Option<(PointerValue<'ctx>, Type)>>,
}

impl<'ctx> Unboxed<'ctx> {
    fn child(&self, node: usize, variant: usize, field: usize) -> Option<usize> {
        #[cfg(test)]
        super::TAKE_APART_PROBES.set(super::TAKE_APART_PROBES.get() + 1);
        self.child.get(&(node, variant, field)).copied()
    }

    /// Records that the box at `projections`, a token's place, went to `out` with type `ty`.
    fn insert(&mut self, projections: &[Projection], out: PointerValue<'ctx>, ty: Type) {
        let mut node = 0;
        for projection in projections {
            // An inline `some` stays at its optional's node.
            let &Projection::Payload { variant, field } = projection else {
                continue;
            };
            #[cfg(test)]
            super::TAKE_APART_PROBES.set(super::TAKE_APART_PROBES.get() + 1);
            let next = self.out.len();
            node = *self.child.entry((node, variant, field)).or_insert(next);
            if node == next {
                self.out.push(None);
            }
        }
        self.out[node] = Some((out, ty));
    }
}
