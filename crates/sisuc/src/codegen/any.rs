//! `any` values: a pair of pointers, the data and the table. The data of an object is the object
//! itself, which holds its count first. The data of any other value is a counted box,
//! `{ i64 count, T value }`, that the conversion allocates and that every copy of the `any`
//! value shares. The table is one constant global for each type and `any` type, named
//! `sisu.<type>:<interface>` (`sisu.Circle:Shape`), a struct of pointers:
//!
//! - slot 0 drops the data: `@sisu_rc.drop.<C>` for an object, `@sisu_any.drop.<T>` for a box,
//!   which a release calls once the count is 0;
//! - slots 1 and 2 show the value, as `print` and as `dbg` do: `(sink, data, quoted)`;
//! - slot 3 copies a box (`@sisu_any.copy.<T>(old_box) -> new_box`), or is `null` for an object;
//! - then one entry for each requirement of each interface of the layout of the `any` type
//!   (`tir::AnyLayout`), in its order: `(data, owned arguments..., out pointers...)` returning the
//!   result, with one out pointer for each `mut` parameter of the requirement after `self`;
//! - then a pointer to the table of each interface of the layout after the first, so that
//!   converting an `any J` to an `any I` that `J` inherits, or to `any Display`, loads the table
//!   of `I` without knowing the type inside.
//!
//! An entry is glue for one concrete method. For a plain-`self` method, the entry reads the value
//! out of a box and retains it when the method owns `self`. For a `mut self` method, the caller
//! makes the box unique first (`@sisu_any.unique`). The entry moves the value out with no retain,
//! passes a local out slot, and stores the updated value back into the box. Every other argument
//! is owned by the caller. The entry passes on owned arguments and releases borrowed arguments
//! after the call (ADR 0029).

use inkwell::AddressSpace;
use inkwell::IntPredicate;
use inkwell::module::Linkage;
use inkwell::types::{BasicMetadataTypeEnum, BasicType, StructType};
use inkwell::values::{
    BasicMetadataValueEnum, BasicValue, BasicValueEnum, FunctionValue, GlobalValue, PointerValue,
};

use super::abi::RC_FAULT_RELEASE;
use super::layout::HeapBlock;
use super::{Codegen, POSITIONED};
use crate::tir::{FuncId, InterfaceId, Type, TypeArgs, TypeKind};

/// The slot of a table that holds the drop function.
const DROP: u32 = 0;
/// The slot that holds the helper that writes the value.
const SHOW: u32 = 1;
/// The slot that copies a boxed value.
const COPY: u32 = 2;
/// The slot of the first entry.
const FIRST_ENTRY: u32 = 3;

impl<'ctx> Codegen<'ctx, '_> {
    /// The type of an `any` value: the data pointer, then the table pointer.
    pub(super) fn any_type(&self) -> StructType<'ctx> {
        let ptr = self.context.ptr_type(AddressSpace::default()).into();
        self.context.struct_type(&[ptr, ptr], false)
    }

    /// `{ i64 count, T value }`: the box that holds a value of type `ty` in an `any` value.
    pub(super) fn value_box(&self, ty: Type) -> StructType<'ctx> {
        let value = self
            .llvm_type(ty)
            .expect("a boxed value should have a value type");
        self.context
            .struct_type(&[self.context.i64_type().into(), value], false)
    }

    /// The value that `data`, the data of an `any` value that holds a `ty`, stands for:
    /// the value that its box holds. The box keeps its reference.
    fn data_value(&self, ty: Type, data: PointerValue<'ctx>) -> BasicValueEnum<'ctx> {
        let value = self
            .builder
            .build_struct_gep(self.value_box(ty), data, 1, "boxed")
            .expect("a box should hold its value after its count");
        self.load_live_place(ty, value, "value", None)
    }

    /// A new box with count 1 that holds `value`, of type `ty`, which the box takes over from
    /// its owner: no retain.
    fn new_box(&self, ty: Type, value: BasicValueEnum<'ctx>) -> PointerValue<'ctx> {
        let (size, align) = self.heap_size(&HeapBlock::Value(ty));
        let block = self.emit_alloc(size, align, "box");
        self.init_count(block);
        let slot = self
            .builder
            .build_struct_gep(self.value_box(ty), block, 1, "boxed")
            .expect("a box should hold its value after its count");
        self.store(slot, value);
        block
    }

    /// `@sisu_any.drop.<T>(box)`: the drop of a box that holds a `ty`, for slot 0 of a table:
    /// releases the value, and frees the box. It counts the drop depth when the value can recurse
    /// (ADR 0038), because a chain can go through boxes alone.
    fn drop_glue(&self, ty: Type) -> FunctionValue<'ctx> {
        let name = format!("sisu_any.drop.{}", self.program.type_name(ty));
        if let Some(glue) = self.module.get_function(&name) {
            return glue;
        }
        let ptr = self.context.ptr_type(AddressSpace::default());
        let glue = self.module.add_function(
            &name,
            self.context.void_type().fn_type(&[ptr.into()], false),
            Some(Linkage::Internal),
        );
        let entry = self.context.append_basic_block(glue, "entry");
        self.builder.position_at_end(entry);
        let exit = self.begin_box_drop(glue, ty);
        let data = glue
            .get_nth_param(0)
            .expect("a drop glue should take its box")
            .into_pointer_value();
        self.release(self.data_value(ty, data), ty);
        let (size, align) = self.heap_size(&HeapBlock::Value(ty));
        self.emit_free(data, size, align);
        self.end_drop(exit);
        glue
    }

    /// `@sisu_any.copy.<T>(box) -> box`: allocates a new box holding a retained copy of the value
    /// inside `box`, for slot 3 of a table. Objects use `null` instead.
    fn copy_glue(&self, ty: Type) -> FunctionValue<'ctx> {
        let name = format!("sisu_any.copy.{}", self.program.type_name(ty));
        if let Some(glue) = self.module.get_function(&name) {
            return glue;
        }
        let ptr = self.context.ptr_type(AddressSpace::default());
        let glue = self.module.add_function(
            &name,
            ptr.fn_type(&[ptr.into()], false),
            Some(Linkage::Internal),
        );
        let entry = self.context.append_basic_block(glue, "entry");
        self.builder.position_at_end(entry);
        let data = glue
            .get_nth_param(0)
            .expect("a copy glue should take its box")
            .into_pointer_value();
        let value = self.data_value(ty, data);
        self.retain(value, ty);
        let copy = self.new_box(ty, value);
        self.builder.build_return(Some(&copy)).expect(POSITIONED);
        glue
    }

    /// The interfaces of the table of the `any` type `any`, as `mono` laid them out.
    fn any_layout(&self, any: Type) -> &[(InterfaceId, TypeArgs)] {
        self.analyses
            .any_layouts
            .get(&any)
            .expect("mono should give every `any` type that the program names a layout")
    }

    /// How many requirements the interfaces of the layout of `any` have, before the interface at
    /// place `before` in it: the place of an entry among the entries.
    fn entries_before(&self, any: Type, before: usize) -> u32 {
        let count: usize = (self.any_layout(any).iter().take(before))
            .map(|&(interface, _)| self.program.interfaces[interface.0].methods.len())
            .sum();
        u32::try_from(count).expect("the requirements of a table should fit in 32 bits")
    }

    /// The struct type of the table of the `any` type `any`: a pointer for each slot.
    fn table_type(&self, any: Type) -> StructType<'ctx> {
        let layout = self.any_layout(any);
        let slots = FIRST_ENTRY
            + self.entries_before(any, layout.len())
            + u32::try_from(layout.len() - 1).expect("a layout should have few interfaces");
        let ptr = self.context.ptr_type(AddressSpace::default());
        self.context
            .struct_type(&vec![ptr.into(); slots as usize], false)
    }

    /// The name of the table of the object type `ty` for the `any` type `any`.
    fn table_name(&self, ty: Type, any: Type) -> String {
        let TypeKind::Any(interface, args) = any.kind() else {
            unreachable!("a table should be for an `any` type");
        };
        format!(
            "sisu.{}:{}{}",
            self.program.type_name(ty),
            self.program.interfaces[interface.0].name,
            self.program.args_name(args.get())
        )
    }

    /// Declares the global of table `index` of `program.any_tables`: internal and constant, with
    /// no slots until `define_any_table`.
    fn declare_any_table(&self, index: usize) -> GlobalValue<'ctx> {
        let table = &self.program.any_tables[index];
        let global = self.module.add_global(
            self.table_type(table.any),
            None,
            &self.table_name(table.ty, table.any),
        );
        global.set_linkage(Linkage::Internal);
        global.set_constant(true);
        self.any_tables
            .borrow_mut()
            .insert((table.ty, table.any), global);
        global
    }

    /// Declares the global of each table that `mono` made, so that a conversion can name it
    /// before `define_any_tables` fills it. Only a build of one unit does: a split build declares
    /// the tables that its functions use (`table_global`).
    pub(super) fn declare_any_tables(&self) {
        for index in 0..self.program.any_tables.len() {
            self.declare_any_table(index);
        }
    }

    /// The pointer to the table of the object type `ty` for the `any` type `any`. A split build
    /// declares the table at its first use and queues it for `define_any_tables`, which can queue
    /// the tables that it inherits. Each table is queued once, because the declaration is
    /// remembered.
    fn table_global(&self, ty: Type, any: Type) -> PointerValue<'ctx> {
        if let Some(global) = self.any_tables.borrow().get(&(ty, any)) {
            return global.as_pointer_value();
        }
        let index = *self
            .analyses
            .any_table_index
            .get(&(ty, any))
            .expect("mono should make the table of each object type that converts to `any`");
        self.pending_tables.borrow_mut().push(index);
        self.declare_any_table(index).as_pointer_value()
    }

    /// Gives each declared table its slots, and defines the entries and the show helpers that
    /// they name. A build of one unit defines every table; a split build defines the queued ones
    /// until none is left.
    pub(super) fn define_any_tables(&self) {
        if self.unit.is_split() {
            loop {
                let next = self.pending_tables.borrow_mut().pop();
                let Some(index) = next else {
                    break;
                };
                self.define_any_table(index);
            }
        } else {
            for index in 0..self.program.any_tables.len() {
                self.define_any_table(index);
            }
        }
    }

    /// Gives table `index` of `program.any_tables` its slots.
    fn define_any_table(&self, index: usize) {
        let table = &self.program.any_tables[index];
        let layout = self.any_layout(table.any);
        let as_pointer =
            |function: FunctionValue<'ctx>| function.as_global_value().as_pointer_value();
        let mut slots: Vec<PointerValue<'ctx>> = vec![
            as_pointer(self.drop_glue(table.ty)),
            as_pointer(self.show_glue(table.ty)),
            as_pointer(self.copy_glue(table.ty)),
        ];
        for methods in &table.methods {
            for &method in methods {
                slots.push(as_pointer(self.entry_glue(table.ty, method)));
            }
        }
        for &(interface, args) in &layout[1..] {
            let inner = Type::intern(TypeKind::Any(interface, args));
            slots.push(self.table_global(table.ty, inner));
        }
        let global = self.any_tables.borrow()[&(table.ty, table.any)];
        global.set_initializer(&self.context.const_struct(
            &slots.iter().map(|&slot| slot.into()).collect::<Vec<_>>(),
            false,
        ));
        debug_assert_eq!(
            slots.len(),
            self.table_type(table.any).count_fields() as usize,
            "a table should have a slot for each part of its layout"
        );
    }

    /// `@sisu_any.show.<T>(sink, data, quoted)`: the show helper of
    /// the type `ty` for a table: `show_value` of the value that the data stands for.
    fn show_glue(&self, ty: Type) -> FunctionValue<'ctx> {
        let name = format!("sisu_any.show.{}", self.program.type_name(ty));
        if let Some(glue) = self.module.get_function(&name) {
            return glue;
        }
        let ptr = self.context.ptr_type(AddressSpace::default());
        let fn_type = self.context.void_type().fn_type(
            &[ptr.into(), ptr.into(), self.context.bool_type().into()],
            false,
        );
        let glue = self
            .module
            .add_function(&name, fn_type, Some(Linkage::Internal));
        let body = if self.grows_stack(ty) {
            self.on_stack_with_room(glue)
        } else {
            glue
        };
        let entry = self.context.append_basic_block(body, "entry");
        self.builder.position_at_end(entry);
        let (sink, data) = (body.get_nth_param(0), body.get_nth_param(1));
        let (Some(sink), Some(data)) = (sink, data) else {
            unreachable!("a show glue should have its parameters");
        };
        let value = self.data_value(ty, data.into_pointer_value());
        let sink = sink.into_pointer_value();
        let quoted = body
            .get_nth_param(2)
            .expect("a show glue should have its `quoted`")
            .into_int_value();
        // `show_value` takes `quoted` as a constant, so the glue has a branch for each.
        let (plain, marked) = (
            self.context.append_basic_block(body, "plain"),
            self.context.append_basic_block(body, "quoted"),
        );
        let done = self.context.append_basic_block(body, "done");
        self.branch_on(quoted, marked, plain);
        for (block, flag) in [(plain, false), (marked, true)] {
            self.builder.position_at_end(block);
            self.show_value(sink, ty, value, flag);
            self.branch_to(done);
        }
        self.builder.position_at_end(done);
        self.builder.build_return(None).expect(POSITIONED);
        glue
    }

    /// The entry of a table for `method`, a method of the type `ty`, or for the
    /// `to_string` that the compiler writes when `method` is `None`.
    fn entry_glue(&self, ty: Type, method: Option<FuncId>) -> FunctionValue<'ctx> {
        let Some(method) = method else {
            return self.generated_to_string_glue(ty);
        };
        let function = &self.mir.functions[method.0];
        let name = format!("sisu_any.entry.{}", function.name);
        if let Some(glue) = self.module.get_function(&name) {
            return glue;
        }
        assert!(
            !function.prelude,
            "no table entry should call a method of the prelude"
        );
        // The receiver is the data, a pointer, whatever the method's `self` is.
        let ptr = self.context.ptr_type(AddressSpace::default());
        let others: Vec<Type> = function.locals[1..function.params]
            .iter()
            .map(|param| param.ty)
            .collect();
        let mut params: Vec<BasicMetadataTypeEnum<'ctx>> = std::iter::once(ptr.into())
            .chain(others.iter().flat_map(|&ty| self.param_types(ty)))
            .collect();
        // The out pointers follow the receiver and the value parameters; slot 0 is mutated inside
        // the unique box by this glue rather than passed by the caller.
        let rest_muts = &function.muts[1..];
        let values = params.len();
        params.extend(self.out_param_types(rest_muts));
        let fn_type = self.function_type(Some(function.ret), params);
        let glue = self
            .module
            .add_function(&name, fn_type, Some(Linkage::Internal));
        self.mark_len_params(glue, 1, &others);
        let entry = self.context.append_basic_block(glue, "entry");
        self.builder.position_at_end(entry);
        let data = glue
            .get_first_param()
            .expect("an entry glue should have its receiver")
            .into_pointer_value();
        let (receiver, boxed_ptr) = if function.muts[0] {
            // The caller made the box unique, so move the value out with no retain.
            // Pass the box field directly as the method's first out pointer.
            let boxed_ptr = self
                .builder
                .build_struct_gep(self.value_box(ty), data, 1, "boxed")
                .expect("a box should hold its value after its count");
            let receiver = self.load_place(ty, boxed_ptr, "value", None);
            (receiver, Some(boxed_ptr))
        } else {
            // The receiver is the object, or the value in the box. A method that owns `self` gets
            // a reference of its own, as the caller of a borrowing method keeps its.
            let receiver = self.data_value(ty, data);
            if !function.borrowed[0] {
                self.retain(receiver, ty);
            }
            (receiver, None)
        };
        let mut args = vec![receiver];
        args.extend(self.joined_params(glue, 1, &others));
        let mut call_args: Vec<BasicMetadataValueEnum<'ctx>> = (std::iter::once(ty))
            .chain(others.iter().copied())
            .zip(&args)
            .flat_map(|(ty, &arg)| self.split(ty, arg))
            .collect();
        if let Some(boxed_ptr) = boxed_ptr {
            call_args.push(boxed_ptr.into());
        }
        // The out pointers of the entry go on to the method, in the order they came.
        call_args.extend(
            (Self::out_pointers(glue, values, rest_muts)
                .into_iter()
                .flatten())
            .map(BasicMetadataValueEnum::from),
        );
        let result = self.call_value(method, &call_args);
        // An argument that the method borrows is the entry's to release, after the call.
        // Move-only arguments are never released here: read params are not retained by the caller,
        // and `move` params are owned and released by the callee.
        for (i, local) in function.locals[..function.params]
            .iter()
            .enumerate()
            .skip(1)
        {
            if function.borrowed[i]
                && local
                    .ty
                    .is_counted(&self.program.enums, &self.program.structs)
                && !local.ty.is_move_only(
                    |id| self.program.structs[id.0].move_only,
                    |id| self.program.enums[id.0].move_only,
                )
            {
                self.release(args[i], local.ty);
            }
        }
        self.return_value(result);
        glue
    }

    /// `@sisu_any.to_string.<T>(data) -> string`: the text that `print` writes of the type
    /// `ty` when it has no written `to_string`, which every table holds beside the entries
    /// of its interfaces.
    fn generated_to_string_glue(&self, ty: Type) -> FunctionValue<'ctx> {
        let name = format!("sisu_any.to_string.{}", self.program.type_name(ty));
        if let Some(glue) = self.module.get_function(&name) {
            return glue;
        }
        let ptr = self.context.ptr_type(AddressSpace::default());
        let string = self
            .llvm_type(Type::STRING)
            .expect("a `string` should have a value type");
        let glue = self.module.add_function(
            &name,
            string.fn_type(&[ptr.into()], false),
            Some(Linkage::Internal),
        );
        let entry = self.context.append_basic_block(glue, "entry");
        self.builder.position_at_end(entry);
        let data = glue
            .get_nth_param(0)
            .expect("a `to_string` glue should have its receiver");
        let sink = self.buffer_sink();
        let value = self.data_value(ty, data.into_pointer_value());
        self.show_value(sink, ty, value, false);
        let text = self.finish_buffer_sink(sink);
        self.builder.build_return(Some(&text)).expect(POSITIONED);
        glue
    }

    /// `ToAny`: `value`, of type `source`, as the `any` type `target`. An object keeps its pointer
    /// and takes the table that `mono` made for it. Any other value, which the conversion
    /// consumes, goes into a new box that takes the table. An `any` value keeps its data and
    /// loads the table of the interface that `target` names from its own.
    pub(super) fn to_any(
        &self,
        source: Type,
        value: BasicValueEnum<'ctx>,
        target: Type,
    ) -> BasicValueEnum<'ctx> {
        let (data, table): (BasicValueEnum<'ctx>, BasicValueEnum<'ctx>) = match source.kind() {
            TypeKind::Any(..) => {
                let TypeKind::Any(interface, args) = target.kind() else {
                    unreachable!("a conversion to `any` should have an `any` target");
                };
                let at = self
                    .any_layout(source)
                    .iter()
                    .position(|&entry| entry == (interface, args))
                    .expect("an `any` value should convert to the interfaces of its layout");
                let slot = FIRST_ENTRY
                    + self.entries_before(source, self.any_layout(source).len())
                    + u32::try_from(at - 1).expect("a layout should have few interfaces");
                let (data, table) = self.any_parts(value);
                (data.into(), self.table_slot(source, table, slot).into())
            }
            _ => (
                self.new_box(source, value).into(),
                self.table_global(source, target).into(),
            ),
        };
        let pair = self.any_type().get_undef();
        let pair = self
            .builder
            .build_insert_value(pair, data, 0, "data")
            .expect(POSITIONED);
        self.builder
            .build_insert_value(pair, table, 1, "any")
            .expect(POSITIONED)
            .as_basic_value_enum()
    }

    /// The data pointer and the table pointer of the `any` value `value`.
    fn any_parts(&self, value: BasicValueEnum<'ctx>) -> (PointerValue<'ctx>, PointerValue<'ctx>) {
        let part = |index, name| {
            self.builder
                .build_extract_value(value.into_struct_value(), index, name)
                .expect("an `any` value should be a pair of pointers")
                .into_pointer_value()
        };
        (part(0, "data"), part(1, "table"))
    }

    /// The pointer that slot `slot` of `table`, a table for the `any` type `any`, holds.
    fn table_slot(&self, any: Type, table: PointerValue<'ctx>, slot: u32) -> PointerValue<'ctx> {
        let address = self
            .builder
            .build_struct_gep(self.table_type(any), table, slot, "slot")
            .expect("a slot should lie in its table");
        self.load_pointer(address)
    }

    /// `DynCall`: calls `method` of `interface`, with `iargs` after `Self`, on `receiver` (type
    /// `any`). `args` holds the arguments after `receiver`, each with its type. `modes` has one
    /// entry for the receiver and then one for each of `args`. A `Mut` receiver makes its box
    /// unique before the call and puts the updated `any` value in `last_outs[0]`. Each `Mut`
    /// argument gets an out slot.
    pub(super) fn dyn_call(
        &self,
        any: Type,
        (interface, iargs, method): (InterfaceId, TypeArgs, u32),
        receiver: BasicValueEnum<'ctx>,
        (args, modes): (&[(BasicValueEnum<'ctx>, Type)], &[crate::tir::DynArgMode]),
        ret: Option<Type>,
    ) -> Option<BasicValueEnum<'ctx>> {
        let muts: Vec<bool> = modes
            .iter()
            .map(|&mode| mode == crate::tir::DynArgMode::Mut)
            .collect();
        let at = self
            .any_layout(any)
            .iter()
            .position(|&entry| entry == (interface, iargs))
            .expect("the interface of a call through a table should be in its layout");
        let slot = FIRST_ENTRY + self.entries_before(any, at) + method;
        let receiver = if muts.first() == Some(&true) {
            self.unique_any(receiver)
        } else {
            receiver
        };
        let (data, table) = self.any_parts(receiver);
        let entry = self.table_slot(any, table, slot);
        let rest_muts = muts
            .get(1..)
            .expect("a call through a table should flag its receiver");
        let mut params: Vec<BasicMetadataTypeEnum<'ctx>> =
            vec![self.context.ptr_type(AddressSpace::default()).into()];
        params.extend(args.iter().flat_map(|&(_, ty)| self.param_types(ty)));
        params.extend(self.out_param_types(rest_muts));
        let fn_type = self.function_type(ret, params);
        let mut call_args: Vec<BasicMetadataValueEnum<'ctx>> = vec![data.into()];
        call_args.extend(args.iter().flat_map(|&(arg, ty)| self.split(ty, arg)));
        if muts.contains(&true) {
            let mut slots = Vec::with_capacity(muts.len());
            slots.push(if muts[0] {
                let self_slot = self.entry_alloca(self.any_type().into(), "out");
                self.store(self_slot, receiver);
                Some(self_slot)
            } else {
                None
            });
            slots.extend(self.push_out_slots(rest_muts, |i| args[i].1, &mut call_args));
            *self.last_outs.borrow_mut() = slots;
        }
        let result_slot = ret.and_then(|ret| self.result_slot(ret));
        if let Some((slot, _)) = result_slot {
            call_args.push(slot.into());
        }
        let call = self
            .builder
            .build_indirect_call(fn_type, entry, &call_args, "dyn")
            .expect(POSITIONED);
        if let Some((slot, ty)) = result_slot {
            return Some(self.in_memory(slot, ty));
        }
        let result = call.try_as_basic_value().basic()?;
        self.assume_len(
            ret.expect("a call with a basic return value should have a return type"),
            result,
        );
        Some(result)
    }

    /// Writes the text of the `any` value `value`, of type `any`, through the show helper of its
    /// table: what `show_value` does for the type inside, quoted or not.
    pub(super) fn show_any(
        &self,
        sink: PointerValue<'ctx>,
        any: Type,
        value: BasicValueEnum<'ctx>,
        quoted: bool,
    ) {
        let (data, table) = self.any_parts(value);
        let helper = self.table_slot(any, table, SHOW);
        let ptr = self.context.ptr_type(AddressSpace::default());
        let fn_type = self.context.void_type().fn_type(
            &[ptr.into(), ptr.into(), self.context.bool_type().into()],
            false,
        );
        let quoted = self.context.bool_type().const_int(u64::from(quoted), false);
        self.builder
            .build_indirect_call(
                fn_type,
                helper,
                &[sink.into(), data.into(), quoted.into()],
                "",
            )
            .expect(POSITIONED);
    }

    /// Adds 1 to the count of the data of the `any` value `value`.
    pub(super) fn retain_any(&self, value: BasicValueEnum<'ctx>) {
        let (data, _) = self.any_parts(value);
        self.call(self.rc_retain, &[data.into()]);
    }

    /// Returns `value` with a unique box when it holds a boxed value, or unchanged when its box
    /// count is 1 or it holds an object.
    fn unique_any(&self, value: BasicValueEnum<'ctx>) -> BasicValueEnum<'ctx> {
        self.builder
            .build_call(self.any_unique(), &[value.into()], "unique")
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("`sisu_any.unique` should return an `any` value")
    }

    /// `@sisu_any.unique(any) -> any`: keeps the branches out of line at `mut self` call sites.
    fn any_unique(&self) -> FunctionValue<'ctx> {
        const NAME: &str = "sisu_any.unique";
        if let Some(function) = self.module.get_function(NAME) {
            return function;
        }
        let any_ty = self.any_type();
        let function = self.module.add_function(
            NAME,
            any_ty.fn_type(&[any_ty.into()], false),
            Some(Linkage::Internal),
        );
        // Keeps the sharing branch out of callers so a chain of `mut self` calls stays linear
        // in LLVM (#633).
        self.mark_noinline(function);
        let current = self.builder.get_insert_block();
        let entry = self.context.append_basic_block(function, "entry");
        let shared = self.context.append_basic_block(function, "shared");
        let done = self.context.append_basic_block(function, "done");
        self.builder.position_at_end(entry);
        let value = function
            .get_nth_param(0)
            .expect("`sisu_any.unique` should take the `any` value");
        let (data, table) = self.any_parts(value);
        let count = self.load_count(data, "count");
        self.check_loaded_count(count, RC_FAULT_RELEASE);
        let unique = self.int_compare(
            IntPredicate::EQ,
            count,
            self.context.i64_type().const_int(1, false),
        );
        self.branch_on(unique, done, shared);
        self.builder.position_at_end(shared);
        let ptr = self.context.ptr_type(AddressSpace::default());
        let header = self
            .context
            .struct_type(&vec![ptr.into(); FIRST_ENTRY as usize], false);
        let copy_slot = self
            .builder
            .build_struct_gep(header, table, COPY, "copy_slot")
            .expect("a table should hold its copy function at slot 3");
        let copy_fn = self.load_pointer(copy_slot);
        let new_data = self
            .builder
            .build_indirect_call(
                ptr.fn_type(&[ptr.into()], false),
                copy_fn,
                &[data.into()],
                "new_data",
            )
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("a copy glue should return the new box pointer");
        // The count is at least 2 here, so decrementing balances counts without dropping the box.
        let minus_one = self
            .context
            .i64_type()
            .const_int((-1_i64).cast_unsigned(), false);
        self.add_to_count(data, minus_one);
        let pair = any_ty.get_undef();
        let pair = self
            .builder
            .build_insert_value(pair, new_data, 0, "data")
            .expect(POSITIONED);
        let pair = self
            .builder
            .build_insert_value(pair, table, 1, "any")
            .expect(POSITIONED)
            .as_basic_value_enum();
        self.builder.build_return(Some(&pair)).expect(POSITIONED);
        self.builder.position_at_end(done);
        self.builder.build_return(Some(&value)).expect(POSITIONED);
        if let Some(block) = current {
            self.builder.position_at_end(block);
        }
        function
    }

    /// Subtracts 1 from the count of the data of the `any` value `value`, and at 0 runs the drop
    /// function of its table. A zero value, which a move leaves, releases nothing.
    pub(super) fn release_any(&self, value: BasicValueEnum<'ctx>) {
        self.call(self.any_release(), &[value.into()]);
    }

    /// `@sisu_any.release(any)`: the release of every `any` value, as its table is its own.
    fn any_release(&self) -> FunctionValue<'ctx> {
        const NAME: &str = "sisu_any.release";
        if let Some(function) = self.module.get_function(NAME) {
            return function;
        }
        let function = self.module.add_function(
            NAME,
            self.context
                .void_type()
                .fn_type(&[self.any_type().into()], false),
            Some(Linkage::Internal),
        );
        let current = self.builder.get_insert_block();
        let entry = self.context.append_basic_block(function, "entry");
        let counted = self.context.append_basic_block(function, "object");
        let drop_block = self.context.append_basic_block(function, "drop");
        let done = self.context.append_basic_block(function, "done");
        self.builder.position_at_end(entry);
        let value = function
            .get_nth_param(0)
            .expect("the release of an `any` should take the value");
        let (data, table) = self.any_parts(value);
        let null = self.builder.build_is_null(data, "null").expect(POSITIONED);
        self.branch_on(null, done, counted);
        self.builder.position_at_end(counted);
        self.decrement(data, drop_block, done);
        self.builder.position_at_end(drop_block);
        // Every table keeps the drop function in slot 0, whatever its interface.
        let ptr = self.context.ptr_type(AddressSpace::default());
        let drop_slot = self
            .builder
            .build_struct_gep(
                self.context.struct_type(&[ptr.into()], false),
                table,
                DROP,
                "drop",
            )
            .expect("a table should hold its drop function first");
        let drop = self.load_pointer(drop_slot);
        self.builder
            .build_indirect_call(
                self.context.void_type().fn_type(&[ptr.into()], false),
                drop,
                &[data.into()],
                "",
            )
            .expect(POSITIONED);
        self.branch_to(done);
        self.builder.position_at_end(done);
        self.builder.build_return(None).expect(POSITIONED);
        if let Some(block) = current {
            self.builder.position_at_end(block);
        }
        function
    }
}
