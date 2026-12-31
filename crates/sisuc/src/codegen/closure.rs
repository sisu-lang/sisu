//! Function values: `{ ptr code, ptr env }`.
//!
//! Named functions and capture-free closures store `env = null` and allocate nothing. A capturing
//! closure allocates a counted block `{ i64 count, ptr drop, slots... }`. Optional function types
//! use a null `code` pointer at slot 0 (`Storage::Pair`).

use inkwell::AddressSpace;
use inkwell::module::Linkage;
use inkwell::types::{BasicTypeEnum, StructType};
use inkwell::values::{BasicValue, BasicValueEnum, FunctionValue, PointerValue};

use super::abi::{CallSig, CallTarget};
use super::{Codegen, POSITIONED};
use crate::tir::{DynArgMode, EnvSlot, FuncId, Type};

impl<'ctx> Codegen<'ctx, '_> {
    /// The LLVM type of a function value: `{ ptr code, ptr env }`.
    pub(super) fn closure_type(&self) -> StructType<'ctx> {
        let ptr = self.context.ptr_type(AddressSpace::default()).into();
        self.context.struct_type(&[ptr, ptr], false)
    }

    /// Extracts `(code, env)` from a function value.
    pub(super) fn fn_parts(
        &self,
        value: BasicValueEnum<'ctx>,
    ) -> (PointerValue<'ctx>, PointerValue<'ctx>) {
        let pair = value.into_struct_value();
        let code = self
            .builder
            .build_extract_value(pair, 0, "fn.code")
            .expect("a function value should hold its code pointer at slot 0")
            .into_pointer_value();
        let env = self
            .builder
            .build_extract_value(pair, 1, "fn.env")
            .expect("a function value should hold its env pointer at slot 1")
            .into_pointer_value();
        (code, env)
    }

    /// Builds `{ @sisu.<thunk>, null }` for a named function value.
    pub(super) fn func_ref(&self, func: FuncId) -> BasicValueEnum<'ctx> {
        debug_assert!(
            self.refers_only_to_exported(func),
            "`{}` is not defined in unit {} and is not exported, so the link would fail",
            self.mir.functions[func.0].name,
            self.unit.index
        );
        let code = self.functions[func.0].as_global_value().as_pointer_value();
        let env = self.context.ptr_type(AddressSpace::default()).const_null();
        self.closure_pair(code, env)
    }

    /// Packs `(code, env)` into `{ ptr code, ptr env }`.
    fn closure_pair(
        &self,
        code: PointerValue<'ctx>,
        env: PointerValue<'ctx>,
    ) -> BasicValueEnum<'ctx> {
        let pair = self.closure_type().get_undef();
        let pair = self
            .builder
            .build_insert_value(pair, code, 0, "fn.code")
            .expect(POSITIONED);
        self.builder
            .build_insert_value(pair, env, 1, "fn.val")
            .expect(POSITIONED)
            .as_basic_value_enum()
    }

    /// Returns the LLVM layout `{ i64 count, ptr drop, slots... }` and per-slot field indices for
    /// `env`, or `None` when no slot holds a runtime value.
    pub(super) fn env_type_and_slots(
        &self,
        env: &[EnvSlot],
    ) -> Option<(StructType<'ctx>, Vec<Option<u32>>)> {
        let ptr = self.context.ptr_type(AddressSpace::default()).into();
        let mut fields: Vec<BasicTypeEnum<'ctx>> = vec![self.context.i64_type().into(), ptr];
        let mut indices = Vec::with_capacity(env.len());
        let mut any_value = false;
        for slot in env {
            if let Some(llvm_ty) = self.llvm_type(slot.ty) {
                let idx = u32::try_from(fields.len())
                    .expect("a closure environment should have fewer than 2^32 slots");
                fields.push(llvm_ty);
                indices.push(Some(idx));
                any_value = true;
            } else {
                indices.push(None);
            }
        }
        any_value.then(|| (self.context.struct_type(&fields, false), indices))
    }

    /// Binds non-empty closure environment slot pointers directly into `self.slots`.
    pub(super) fn bind_env_slots(
        &mut self,
        env: &[EnvSlot],
        raw_receiver: Option<PointerValue<'ctx>>,
    ) {
        let Some((env_ty, indices)) = (!env.is_empty())
            .then(|| self.env_type_and_slots(env))
            .flatten()
        else {
            return;
        };
        let env_ptr =
            raw_receiver.expect("a capturing closure should receive its environment pointer");
        for (slot, field_idx) in env.iter().zip(indices) {
            if let Some(field_idx) = field_idx {
                let llvm_ty = self
                    .llvm_type(slot.ty)
                    .expect("a non-empty environment slot should have an LLVM type");
                let slot_ptr = self
                    .builder
                    .build_struct_gep(env_ty, env_ptr, field_idx, "env.slot")
                    .expect("a closure environment slot index should be in range");
                self.slots[slot.local.0] = Some((slot_ptr, llvm_ty));
            }
        }
    }

    /// Builds `{ @sisu.<func>, env }` for a lifted closure, allocating a counted environment
    /// block when at least one capture has a runtime representation.
    pub(super) fn emit_closure(
        &self,
        func: FuncId,
        captures: &[(BasicValueEnum<'ctx>, Type)],
    ) -> BasicValueEnum<'ctx> {
        let target = &self.mir.functions[func.0];
        debug_assert_eq!(
            target.env.len(),
            captures.len(),
            "a closure should pass one operand per environment slot"
        );
        let Some((env_ty, indices)) = self.env_type_and_slots(&target.env) else {
            return self.func_ref(func);
        };
        debug_assert!(
            self.refers_only_to_exported(func),
            "`{}` is not defined in unit {} and is not exported, so the link would fail",
            target.name,
            self.unit.index
        );
        let i64_ty = self.context.i64_type();
        let size = i64_ty.const_int(self.target_data.get_abi_size(&env_ty), false);
        let align = i64_ty.const_int(
            u64::from(self.target_data.get_abi_alignment(&env_ty)),
            false,
        );
        let env_ptr = self.emit_alloc(size, align, "env");
        let rc_slot = self
            .builder
            .build_struct_gep(env_ty, env_ptr, 0, "env.rc")
            .expect("an environment block should hold its count at slot 0");
        self.store(rc_slot, i64_ty.const_int(1, false).into());
        let drop_fn = self.env_drop(func, env_ty, &target.env, &indices);
        let drop_slot = self
            .builder
            .build_struct_gep(env_ty, env_ptr, 1, "env.drop")
            .expect("an environment block should hold its drop pointer at slot 1");
        self.store(
            drop_slot,
            drop_fn.as_global_value().as_pointer_value().into(),
        );
        for (&(value, _), field_idx) in captures.iter().zip(&indices) {
            if let Some(field_idx) = *field_idx {
                let slot_ptr = self
                    .builder
                    .build_struct_gep(env_ty, env_ptr, field_idx, "env.slot")
                    .expect("a closure environment slot index should be in range");
                // `store_value` uses `copy_memory` automatically for values over 256 bytes.
                self.store_value(slot_ptr, value, None);
            }
        }
        let code = self.functions[func.0].as_global_value().as_pointer_value();
        self.closure_pair(code, env_ptr)
    }

    /// Emits `@sisu_env.drop.<func>(env)` with internal linkage in the creating codegen unit.
    fn env_drop(
        &self,
        func: FuncId,
        env_ty: StructType<'ctx>,
        env: &[EnvSlot],
        indices: &[Option<u32>],
    ) -> FunctionValue<'ctx> {
        let name = format!("sisu_env.drop.{}", self.mir.functions[func.0].name);
        if let Some(existing) = self.module.get_function(&name) {
            return existing;
        }
        let ptr = self.context.ptr_type(AddressSpace::default());
        let drop_fn = self.module.add_function(
            &name,
            self.context.void_type().fn_type(&[ptr.into()], false),
            Some(Linkage::Internal),
        );
        let current = self.builder.get_insert_block();
        let entry = self.context.append_basic_block(drop_fn, "entry");
        self.builder.position_at_end(entry);
        let slot_tys: Vec<Type> = env.iter().map(|slot| slot.ty).collect();
        let exit = self.begin_env_drop(drop_fn, &slot_tys);
        let env_ptr = drop_fn
            .get_nth_param(0)
            .expect("an environment drop helper should take the environment pointer")
            .into_pointer_value();
        for (slot, field_idx) in env.iter().zip(indices) {
            if let Some(field_idx) = *field_idx
                && slot
                    .ty
                    .is_counted(&self.program.enums, &self.program.structs)
            {
                let slot_ptr = self
                    .builder
                    .build_struct_gep(env_ty, env_ptr, field_idx, "env.slot")
                    .expect("a closure environment slot index should be in range");
                self.release_at(slot_ptr, slot.ty);
            }
        }
        let i64_ty = self.context.i64_type();
        let size = i64_ty.const_int(self.target_data.get_abi_size(&env_ty), false);
        let align = i64_ty.const_int(
            u64::from(self.target_data.get_abi_alignment(&env_ty)),
            false,
        );
        self.emit_free(env_ptr, size, align);
        self.end_drop(exit);
        if let Some(block) = current {
            self.builder.position_at_end(block);
        }
        drop_fn
    }

    /// Calls `{ code, env }` indirectly with `args` and `modes`, reusing `CallSig::emit_call`.
    pub(super) fn call_value(
        &self,
        callee_op: &crate::mir::Operand,
        args: &[crate::mir::Operand],
        modes: &[DynArgMode],
        ret: Option<Type>,
    ) -> Option<BasicValueEnum<'ctx>> {
        debug_assert_eq!(
            args.len(),
            modes.len(),
            "an indirect function call should carry one mode per argument"
        );
        let (callee, _) = self.operand(callee_op);
        let (code, env) = self.fn_parts(callee);
        let muts: Vec<bool> = modes.iter().map(|&mode| mode == DynArgMode::Mut).collect();
        let (call_args, out_slots, arg_tys) = self.prepare_call_args(&muts, args, Some(callee_op));
        let sig = CallSig {
            raw_receiver: true,
            params: &arg_tys,
            muts: &muts,
            prelude_site: false,
            ret,
        };
        let value = self.emit_call(
            CallTarget::Indirect(code),
            &sig,
            Some(env),
            &call_args,
            None,
        );
        if muts.contains(&true) {
            *self.last_outs.borrow_mut() = out_slots;
        }
        value
    }

    /// Retains a function value's environment pointer when non-null.
    pub(super) fn retain_fn(&self, value: BasicValueEnum<'ctx>) {
        let (_, env) = self.fn_parts(value);
        self.call(self.rc_retain, &[env.into()]);
    }

    /// Releases a function value's environment pointer when non-null.
    pub(super) fn release_fn(&self, value: BasicValueEnum<'ctx>) {
        let (_, env) = self.fn_parts(value);
        self.call(self.fn_release(), &[env.into()]);
    }

    /// `@sisu_rc.release.fn(env)`: decrements `env`'s count and runs its drop pointer at slot 1.
    fn fn_release(&self) -> FunctionValue<'ctx> {
        const NAME: &str = "sisu_rc.release.fn";
        if let Some(function) = self.module.get_function(NAME) {
            return function;
        }
        let ptr = self.context.ptr_type(AddressSpace::default());
        let function = self.module.add_function(
            NAME,
            self.context.void_type().fn_type(&[ptr.into()], false),
            Some(Linkage::Internal),
        );
        let current = self.builder.get_insert_block();
        let entry = self.context.append_basic_block(function, "entry");
        let counted = self.context.append_basic_block(function, "env");
        let drop_block = self.context.append_basic_block(function, "drop");
        let done = self.context.append_basic_block(function, "done");
        self.builder.position_at_end(entry);
        let env = function
            .get_nth_param(0)
            .expect("`sisu_rc.release.fn` should take the environment pointer")
            .into_pointer_value();
        let null = self.builder.build_is_null(env, "null").expect(POSITIONED);
        self.branch_on(null, done, counted);
        self.builder.position_at_end(counted);
        self.decrement(env, drop_block, done);
        self.builder.position_at_end(drop_block);
        let header = self
            .context
            .struct_type(&[self.context.i64_type().into(), ptr.into()], false);
        let drop_slot = self
            .builder
            .build_struct_gep(header, env, 1, "drop_slot")
            .expect("an environment block should hold its drop pointer at slot 1");
        let drop_fn = self.load_pointer(drop_slot);
        self.builder
            .build_indirect_call(
                self.context.void_type().fn_type(&[ptr.into()], false),
                drop_fn,
                &[env.into()],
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
