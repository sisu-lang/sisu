//! Function values: `{ ptr code, ptr env }`.
//!
//! Named functions and capture-free closures store `env = null` and allocate nothing. A capturing
//! closure allocates a counted block `{ i64 count, ptr drop, slots... }`. Optional function types
//! use a null `code` pointer at slot 0 (`Storage::Pair`).

use inkwell::AddressSpace;
use inkwell::module::Linkage;
use inkwell::types::StructType;
use inkwell::values::{BasicValue, BasicValueEnum, FunctionValue, PointerValue};

use super::abi::{CallSig, CallTarget, OutArgs};
use super::{Codegen, POSITIONED};
use crate::tir::{DynArgMode, FuncId, Type};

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

    /// Calls `{ code, env }` indirectly with `args` and `modes`, reusing `CallSig::emit_call`.
    pub(super) fn call_value(
        &self,
        callee: BasicValueEnum<'ctx>,
        args: &[(BasicValueEnum<'ctx>, Type)],
        modes: &[DynArgMode],
        ret: Option<Type>,
    ) -> Option<BasicValueEnum<'ctx>> {
        debug_assert_eq!(
            args.len(),
            modes.len(),
            "an indirect function call should carry one mode per argument"
        );
        let (code, env) = self.fn_parts(callee);
        let muts: Vec<bool> = modes.iter().map(|&mode| mode == DynArgMode::Mut).collect();
        let arg_tys: Vec<Type> = args.iter().map(|&(_, ty)| ty).collect();
        let sig = CallSig {
            raw_receiver: true,
            params: &arg_tys,
            muts: &muts,
            prelude_site: false,
            ret,
        };
        let res = self.emit_call(
            CallTarget::Indirect(code),
            &sig,
            Some(env),
            args,
            OutArgs::AllocSlots,
            None,
        );
        if !res.out_slots.is_empty() {
            *self.last_outs.borrow_mut() = res.out_slots;
        }
        res.value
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
