//! The reuse pass gives each boxed field (`F`, `F?`, or `F??`) of a construction a token of `F`
//! (ADR 0030). Non-optional fields take tokens before optional fields, and literal `None`
//! arguments take none.
//!
//! It is one forward walk in reverse post-order. A block's tokens on entry are the intersection
//! of its predecessors' tokens on exit. A block with a predecessor that is not earlier in the
//! order, a back edge, starts with none, so a construction in a loop never builds into a token
//! twice. `take_apart` adds its tokens, `free t` removes `t`, and a construction removes each
//! token it takes. The `free` of a token that a construction took on every path into it frees
//! nothing, and the elaboration removes it.
//!
//! Each set is a sorted vector of at most `MAX_OPEN` tokens. A `take_apart` that would make one
//! larger drops the lowest ids, the outermost, which are freed as any token no construction
//! takes. Dropping a token costs reuse, never soundness, and bounds the walk by the blocks times
//! `MAX_OPEN`, however deep the arms nest.

use super::{BlockId, Const, Function, Local, LocalId, Operand, Rvalue, Statement};
use crate::tir::{self, TypeKind};

/// The most tokens a set holds.
pub(super) const MAX_OPEN: usize = 16;

/// Gives each construction of `function` the tokens its boxed fields take.
pub(super) fn reuse(function: &mut Function, program: &tir::Program) {
    let available = available(function, program);
    let Function { blocks, locals, .. } = function;
    for (block, mut set) in blocks.iter_mut().zip(available) {
        for stmt in &mut block.stmts {
            match stmt {
                Statement::Assign { value, .. } => match value {
                    Rvalue::Variant {
                        id,
                        variant,
                        args,
                        reuse,
                    } => {
                        let fields = &program.enums[id.0].variants[*variant].fields;
                        take_fields(&mut set, locals, fields, args, |field, token| {
                            reuse[field] = Some(token);
                        });
                    }
                    Rvalue::Struct { id, args, reuse } => {
                        let fields = &program.structs[id.0].fields;
                        take_fields(&mut set, locals, fields, args, |field, token| {
                            reuse[field] = Some(token);
                        });
                    }
                    Rvalue::Use(_)
                    | Rvalue::Copy(_)
                    | Rvalue::CopyStr(_)
                    | Rvalue::ByteStr(_)
                    | Rvalue::Borrow(_)
                    | Rvalue::Unwrap(_)
                    | Rvalue::Call { .. }
                    | Rvalue::FuncRef { .. }
                    | Rvalue::Closure { .. }
                    | Rvalue::CallValue { .. }
                    | Rvalue::ArrayLit(_)
                    | Rvalue::ArrayFill { .. }
                    | Rvalue::Slice { .. }
                    | Rvalue::Wrap(_)
                    | Rvalue::ToAny(_)
                    | Rvalue::Trim(_)
                    | Rvalue::DynCall { .. }
                    | Rvalue::Concat { .. }
                    | Rvalue::Interpolate { .. }
                    | Rvalue::ReadLine
                    | Rvalue::MainFailed { .. }
                    | Rvalue::Out { .. }
                    | Rvalue::SetOut { .. }
                    | Rvalue::Chars(_)
                    | Rvalue::Bytes(_)
                    | Rvalue::ToBytes { .. }
                    | Rvalue::FromBytes { .. }
                    | Rvalue::Words(_)
                    | Rvalue::Lines(_)
                    | Rvalue::File { .. }
                    | Rvalue::FromChars(_)
                    | Rvalue::Len(_)
                    | Rvalue::LenWords(_)
                    | Rvalue::LenLines(_)
                    | Rvalue::Convert { .. }
                    | Rvalue::Math { .. }
                    | Rvalue::Unary { .. }
                    | Rvalue::Binary { .. }
                    | Rvalue::Compare { .. }
                    | Rvalue::Equal { .. }
                    | Rvalue::Print { .. }
                    | Rvalue::Dbg { .. } => {}
                },
                Statement::TakeApart { .. } | Statement::Free(_) => {
                    step(&mut set, stmt, locals, program);
                }
                Statement::Take { .. }
                | Statement::MoveOut { .. }
                | Statement::Store { .. }
                | Statement::Push { .. }
                | Statement::Pop { .. }
                | Statement::Release(_)
                | Statement::ScopeRelease(_)
                | Statement::MakeUnique { .. }
                | Statement::Check(_)
                | Statement::End(_)
                | Statement::RecordAssert
                | Statement::Cover(_) => {}
            }
        }
    }
}

/// The tokens each block of `function` holds on entry, indexed by block, each sorted. A block no
/// path from the entry reaches holds none.
pub(super) fn available(function: &Function, program: &tir::Program) -> Vec<Vec<LocalId>> {
    let blocks = function.blocks.len();
    let order = reverse_post_order(function);
    // An unreachable predecessor never runs, so it holds back nothing.
    let mut preds = vec![Vec::new(); blocks];
    for &block in &order {
        for to in function.blocks[block.0].term.successors() {
            preds[to.0].push(block.0);
        }
    }
    let mut entry = vec![Vec::new(); blocks];
    let mut exit: Vec<Vec<LocalId>> = vec![Vec::new(); blocks];
    for &block in &order {
        // A back-edge predecessor comes later in the order, so its exit is still empty here, and
        // so is the intersection.
        let mut set = match preds[block.0].split_first() {
            Some((&first, rest)) => {
                let mut set = exit[first].clone();
                for &p in rest {
                    set.retain(|token| exit[p].binary_search_by_key(&token.0, |t| t.0).is_ok());
                }
                set
            }
            None => Vec::new(),
        };
        entry[block.0].clone_from(&set);
        for stmt in &function.blocks[block.0].stmts {
            step(&mut set, stmt, &function.locals, program);
        }
        exit[block.0] = set;
    }
    entry
}

/// Applies `stmt` to `set`.
fn step(set: &mut Vec<LocalId>, stmt: &Statement, locals: &[Local], program: &tir::Program) {
    match stmt {
        Statement::Assign { value, .. } => match value {
            Rvalue::Variant {
                id, variant, args, ..
            } => {
                let fields = &program.enums[id.0].variants[*variant].fields;
                take_fields(set, locals, fields, args, |_, _| {});
            }
            Rvalue::Struct { id, args, .. } => {
                let fields = &program.structs[id.0].fields;
                take_fields(set, locals, fields, args, |_, _| {});
            }
            Rvalue::Use(_)
            | Rvalue::Copy(_)
            | Rvalue::CopyStr(_)
            | Rvalue::ByteStr(_)
            | Rvalue::Borrow(_)
            | Rvalue::Unwrap(_)
            | Rvalue::Call { .. }
            | Rvalue::FuncRef { .. }
            | Rvalue::Closure { .. }
            | Rvalue::CallValue { .. }
            | Rvalue::ArrayLit(_)
            | Rvalue::ArrayFill { .. }
            | Rvalue::Slice { .. }
            | Rvalue::Wrap(_)
            | Rvalue::ToAny(_)
            | Rvalue::Trim(_)
            | Rvalue::DynCall { .. }
            | Rvalue::Concat { .. }
            | Rvalue::Interpolate { .. }
            | Rvalue::ReadLine
            | Rvalue::MainFailed { .. }
            | Rvalue::Out { .. }
            | Rvalue::SetOut { .. }
            | Rvalue::Chars(_)
            | Rvalue::Bytes(_)
            | Rvalue::ToBytes { .. }
            | Rvalue::FromBytes { .. }
            | Rvalue::Words(_)
            | Rvalue::Lines(_)
            | Rvalue::File { .. }
            | Rvalue::FromChars(_)
            | Rvalue::Len(_)
            | Rvalue::LenWords(_)
            | Rvalue::LenLines(_)
            | Rvalue::Convert { .. }
            | Rvalue::Math { .. }
            | Rvalue::Unary { .. }
            | Rvalue::Binary { .. }
            | Rvalue::Compare { .. }
            | Rvalue::Equal { .. }
            | Rvalue::Print { .. }
            | Rvalue::Dbg { .. } => {}
        },
        Statement::TakeApart { tokens, .. } => {
            set.extend(tokens.iter().map(|(token, _)| *token));
            set.sort_unstable_by_key(|token| token.0);
            set.dedup();
            set.drain(..set.len().saturating_sub(MAX_OPEN));
        }
        Statement::Free(token) => set.retain(|t| t != token),
        Statement::Take { .. }
        | Statement::MoveOut { .. }
        | Statement::Store { .. }
        | Statement::Push { .. }
        | Statement::Pop { .. }
        | Statement::Release(_)
        | Statement::ScopeRelease(_)
        | Statement::MakeUnique { .. }
        | Statement::Check(_)
        | Statement::End(_)
        | Statement::RecordAssert
        | Statement::Cover(_) => {}
    }
}

/// Removes from `set` the token each boxed field takes, and passes `put` the field index and
/// token. Non-optional boxed fields claim tokens before optional boxed fields, so a dynamic
/// `None` never steals a token from a non-optional sibling. Literal `None` takes none.
fn take_fields(
    set: &mut Vec<LocalId>,
    locals: &[Local],
    fields: &[tir::Payload],
    args: &[Operand],
    mut put: impl FnMut(usize, LocalId),
) {
    for (at, field) in fields.iter().enumerate() {
        if !field.boxed || matches!(field.ty.kind(), TypeKind::Optional(..)) {
            continue;
        }
        if let Some(i) = set.iter().position(|token| locals[token.0].ty == field.ty) {
            put(at, set.remove(i));
        }
    }
    for (at, (field, arg)) in fields.iter().zip(args).enumerate() {
        if !field.boxed
            || !matches!(field.ty.kind(), TypeKind::Optional(..))
            || matches!(arg, Operand::Const(Const::None { .. }))
        {
            continue;
        }
        let target = field.ty.without_optionals();
        if let Some(i) = set.iter().position(|token| locals[token.0].ty == target) {
            put(at, set.remove(i));
        }
    }
}

/// The blocks that a path from the entry reaches, each before its successors except along a
/// back edge.
fn reverse_post_order(function: &Function) -> Vec<BlockId> {
    let mut seen = vec![false; function.blocks.len()];
    let mut order = Vec::with_capacity(function.blocks.len());
    seen[0] = true;
    let mut stack = vec![(BlockId(0), function.blocks[0].term.successors())];
    while let Some((block, successors)) = stack.last_mut() {
        let block = *block;
        match successors.next() {
            Some(next) if !seen[next.0] => {
                seen[next.0] = true;
                stack.push((next, function.blocks[next.0].term.successors()));
            }
            Some(_) => {}
            None => {
                order.push(block);
                stack.pop();
            }
        }
    }
    order.reverse();
    order
}
