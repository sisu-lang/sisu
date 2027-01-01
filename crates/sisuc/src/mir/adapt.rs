//! Generates fixed-ABI MIR wrappers after `params::rewrite` (ADR 0029).
//!
//! - Function-value thunks (`<name>.value`, or `<name>.value.<k>` for prelude functions keyed by
//!   `(func, span)`) take an opaque `env` pointer via `CallSig::raw_receiver`. Each thunk forwards
//!   arguments to the wrapped function. It releases copyable plain parameters that the wrapped
//!   function borrows, and copies plain move-only parameters that the wrapped function owns. It
//!   never releases move-only plain parameters.
//! - Borrowing adapters (`<name>.borrow`) wrap written `Display.to_string` and `Eq.eq` methods
//!   whose counted parameters are owned, so codegen helpers never emit `retain`.

use rustc_hash::FxHashMap;

use super::{
    Block, BlockId, Function, Local, LocalId, Operand, Place, Rvalue, Statement, Terminator,
};
use crate::source::Span;
use crate::tir::{self, FuncId, Type};

#[cfg(test)]
thread_local! {
    /// How many times `make_value_thunk` has copied an owned plain move-only parameter on this
    /// thread.
    pub(crate) static VALUE_THUNK_COPIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times `maybe_borrow_adapter` has copied an owned counted parameter on this thread.
    pub(crate) static BORROW_ADAPTER_COPIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Rewrites every `Rvalue::FuncRef` to target its thunk and builds borrowing adapters for written
/// `Display` and `Eq` methods. Returns `(display_adapters, eq_adapters)`.
pub(super) fn build(
    functions: &mut Vec<Function>,
    program: &tir::Program,
) -> (FxHashMap<FuncId, FuncId>, FxHashMap<FuncId, FuncId>) {
    let mut thunks: FxHashMap<(FuncId, Option<Span>), FuncId> = FxHashMap::default();
    let mut prelude_counts: FxHashMap<FuncId, usize> = FxHashMap::default();
    let original_len = functions.len();

    for fn_idx in 0..original_len {
        let mut refs: Vec<(usize, usize, FuncId, Span)> = Vec::new();
        for (b, block) in functions[fn_idx].blocks.iter().enumerate() {
            for (s, stmt) in block.stmts.iter().enumerate() {
                if let Statement::Assign {
                    value: Rvalue::FuncRef { func, span },
                    ..
                } = stmt
                {
                    refs.push((b, s, *func, *span));
                }
            }
        }
        for (b, s, target, span) in refs {
            let is_prelude = functions[target.0].prelude;
            let key = (target, is_prelude.then_some(span));
            let thunk_id = if let Some(&id) = thunks.get(&key) {
                id
            } else {
                let suffix = if is_prelude {
                    let count = prelude_counts.entry(target).or_insert(0);
                    let k = *count;
                    *count += 1;
                    format!(".value.{k}")
                } else {
                    ".value".to_owned()
                };
                let thunk = make_value_thunk(program, &functions[target.0], target, span, &suffix);
                let id = FuncId(functions.len());
                functions.push(thunk);
                thunks.insert(key, id);
                id
            };
            if let Statement::Assign {
                value: Rvalue::FuncRef { func, .. },
                ..
            } = &mut functions[fn_idx].blocks[b].stmts[s]
            {
                *func = thunk_id;
            }
        }
    }

    let mut display_adapters = FxHashMap::default();
    let mut eq_adapters = FxHashMap::default();
    let lang = &program.lang;
    for (interface, conformance) in program.conformances.iter() {
        if interface == lang.display {
            for method in conformance.methods.iter().map(|m| m.func()) {
                if let Some(id) =
                    maybe_borrow_adapter(program, functions, method, &display_adapters)
                {
                    display_adapters.insert(method, id);
                }
            }
        } else if interface == lang.eq {
            for method in conformance.methods.iter().map(|m| m.func()) {
                if let Some(id) = maybe_borrow_adapter(program, functions, method, &eq_adapters) {
                    eq_adapters.insert(method, id);
                }
            }
        }
    }

    (display_adapters, eq_adapters)
}

/// Builds a `<name>.value` or `<name>.value.<k>` thunk around `target`.
fn make_value_thunk(
    program: &tir::Program,
    target: &Function,
    target_id: FuncId,
    span: Span,
    suffix: &str,
) -> Function {
    let mut locals = param_locals(target);

    let mut thunk_borrowed = vec![false; target.params];
    let mut args = Vec::with_capacity(target.params);
    let mut stmts = Vec::new();
    let mut to_release = Vec::new();
    let mut mut_restore = Vec::new();

    for i in 0..target.params {
        let local = LocalId(i);
        let param_ty = locals[i].ty;
        let param_counted = locals[i].counted;
        let param_move_only = locals[i].move_only;
        let is_mut = target.muts.get(i).copied().unwrap_or(false);
        let is_move = target.move_params.get(i).copied().unwrap_or(false);
        let target_borrowed = target.borrowed.get(i).copied().unwrap_or(false);
        if is_mut {
            args.push(Operand::Move(local));
            if param_ty != Type::UNIT {
                mut_restore.push((i, local));
            }
        } else if is_move {
            args.push(Operand::Move(local));
        } else if param_move_only {
            // Plain move-only parameters are borrowed by the indirect caller and never released.
            // Copy into a temporary when the callee owns the counted parameter.
            if param_counted && !target_borrowed {
                #[cfg(test)]
                VALUE_THUNK_COPIES.set(VALUE_THUNK_COPIES.get() + 1);
                let copy_id = push_copy(&mut locals, &mut stmts, local, param_ty, true);
                thunk_borrowed[i] = true;
                args.push(Operand::Move(copy_id));
            } else {
                thunk_borrowed[i] = param_counted;
                args.push(Operand::Read(whole(local)));
            }
        } else if param_counted {
            // Copyable plain parameters are passed owned by the indirect caller.
            if target_borrowed {
                args.push(Operand::Read(whole(local)));
                to_release.push(local);
            } else {
                args.push(Operand::Move(local));
            }
        } else {
            args.push(Operand::Read(whole(local)));
        }
    }

    let ret_dest = push_ret_dest(program, &mut locals, target.ret);

    stmts.push(Statement::Assign {
        dest: ret_dest,
        value: Rvalue::Call {
            func: target_id,
            args,
            borrowed: target.borrowed.clone(),
            span,
            quiet: false,
        },
    });
    // Emit `Out` before `SetOut` so `certify` links each `Out` directly to the call.
    for &(index, local) in &mut_restore {
        stmts.push(Statement::Assign {
            dest: Some(local),
            value: Rvalue::Out { index },
        });
    }
    for local in to_release {
        stmts.push(Statement::Release(local));
    }
    for &(index, local) in &mut_restore {
        stmts.push(Statement::Assign {
            dest: None,
            value: Rvalue::SetOut {
                index,
                value: Operand::Move(local),
            },
        });
    }

    let term = ret_term(target.ret, ret_dest);

    Function {
        name: format!("{}{suffix}", target.name),
        params: target.params,
        borrowed: thunk_borrowed,
        muts: target.muts.clone(),
        move_params: target.move_params.clone(),
        ret: target.ret,
        is_test: false,
        prelude: false,
        quiet: false,
        fixed: true,
        raw_receiver: true,
        env: Vec::new(),
        inlining: tir::Inlining::Default,
        locals,
        blocks: vec![Block { stmts, term }],
        loops: Vec::new(),
        owners: FxHashMap::default(),
    }
}

/// Builds a borrowing adapter for a written `Display.to_string` or `Eq.eq` method when at least
/// one counted parameter is owned by `method`. Returns `None` when no adapter is needed.
fn maybe_borrow_adapter(
    program: &tir::Program,
    functions: &mut Vec<Function>,
    method: FuncId,
    existing: &FxHashMap<FuncId, FuncId>,
) -> Option<FuncId> {
    if existing.contains_key(&method) {
        return None;
    }
    let target = &functions[method.0];
    let needs_adapter = (0..target.params).any(|i| {
        target.locals[i].counted && !target.borrowed[i] && !target.muts[i] && !target.move_params[i]
    });
    if !needs_adapter {
        return None;
    }

    let mut locals = param_locals(target);
    let borrowed: Vec<bool> = locals.iter().map(|p| p.counted).collect();
    let mut stmts = Vec::new();
    let mut args = Vec::with_capacity(target.params);
    for i in 0..target.params {
        let local = LocalId(i);
        if locals[i].counted && !target.borrowed[i] {
            let ty = locals[i].ty;
            #[cfg(test)]
            BORROW_ADAPTER_COPIES.set(BORROW_ADAPTER_COPIES.get() + 1);
            let copy_id = push_copy(&mut locals, &mut stmts, local, ty, false);
            args.push(Operand::Move(copy_id));
        } else {
            args.push(Operand::Read(whole(local)));
        }
    }

    let ret_dest = push_ret_dest(program, &mut locals, target.ret);
    stmts.push(Statement::Assign {
        dest: ret_dest,
        value: Rvalue::Call {
            func: method,
            args,
            borrowed: target.borrowed.clone(),
            span: Span::new(0, 0),
            quiet: false,
        },
    });
    let term = ret_term(target.ret, ret_dest);

    let adapter = Function {
        name: format!("{}.borrow", target.name),
        params: target.params,
        borrowed,
        muts: target.muts.clone(),
        move_params: target.move_params.clone(),
        ret: target.ret,
        is_test: false,
        prelude: target.prelude,
        quiet: false,
        fixed: true,
        raw_receiver: false,
        env: Vec::new(),
        inlining: tir::Inlining::Default,
        locals,
        blocks: vec![Block { stmts, term }],
        loops: Vec::new(),
        owners: FxHashMap::default(),
    };
    let id = FuncId(functions.len());
    functions.push(adapter);
    Some(id)
}

fn push_copy(
    locals: &mut Vec<Local>,
    stmts: &mut Vec<Statement>,
    local: LocalId,
    ty: Type,
    move_only: bool,
) -> LocalId {
    let copy_id = LocalId(locals.len());
    locals.push(Local {
        name: None,
        ty,
        counted: true,
        move_only,
        scope: BlockId(0),
        token: false,
    });
    stmts.push(Statement::Assign {
        dest: Some(copy_id),
        value: Rvalue::Copy(whole(local)),
    });
    copy_id
}

fn param_locals(target: &Function) -> Vec<Local> {
    target.locals[..target.params]
        .iter()
        .map(|p| Local {
            name: p.name.clone(),
            ty: p.ty,
            counted: p.counted,
            move_only: p.move_only,
            scope: BlockId(0),
            token: false,
        })
        .collect()
}

fn push_ret_dest(program: &tir::Program, locals: &mut Vec<Local>, ret: Type) -> Option<LocalId> {
    valued(ret).then(|| {
        let id = LocalId(locals.len());
        locals.push(Local {
            name: None,
            ty: ret,
            counted: ret.is_counted(&program.enums, &program.structs),
            move_only: ret.is_move_only(
                |s| program.structs[s.0].move_only,
                |e| program.enums[e.0].move_only,
            ),
            scope: BlockId(0),
            token: false,
        });
        id
    })
}

fn ret_term(ret: Type, ret_dest: Option<LocalId>) -> Terminator {
    if ret == Type::NEVER {
        Terminator::Unreachable
    } else {
        Terminator::Return(ret_dest.map(Operand::Move))
    }
}

const fn whole(local: LocalId) -> Place {
    Place {
        local,
        projections: Vec::new(),
        borrow: false,
        guard: false,
    }
}

fn valued(ty: Type) -> bool {
    ty != Type::UNIT && ty != Type::NEVER
}
