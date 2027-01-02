//! W0010: a function whose body cannot finish without calling itself. One walk over the typed
//! tree, in evaluation order, gives each node its `Flow`.

use crate::source::Span;
use crate::tir::{self, BinaryOp, ExprKind};

/// The self-calls that end a path, in source order, when every path through `function`, whose
/// id is `id`, calls it before it can return; `None` otherwise.
pub(super) fn unconditional(function: &tir::Function, id: tir::FuncId) -> Option<Vec<Span>> {
    let mut calls = Vec::new();
    let flow = Walk { id }.block(&function.body, true, &mut calls);
    flow.recurses.then(|| {
        calls.sort_by_key(|span| span.start());
        calls
    })
}

/// What the paths through a node reach. Both are never true together.
#[derive(Clone, Copy)]
struct Flow {
    /// Every path reaches a self-call.
    recurses: bool,
    /// Some path reaches a way out before a self-call.
    escapes: bool,
}

impl Flow {
    /// A node that every path passes through, such as a literal.
    const PASS: Flow = Flow {
        recurses: false,
        escapes: false,
    };

    /// A way out of the function or of a loop.
    const ESCAPE: Flow = Flow {
        recurses: false,
        escapes: true,
    };

    /// A self-call.
    const RECURSE: Flow = Flow {
        recurses: true,
        escapes: false,
    };

    /// `self`, then `next`.
    fn then(self, next: Flow) -> Flow {
        Flow {
            recurses: self.recurses || (!self.escapes && next.recurses),
            escapes: self.escapes || (!self.recurses && next.escapes),
        }
    }

    /// `self` or `other`, whichever runs.
    fn or(self, other: Flow) -> Flow {
        Flow {
            recurses: self.recurses && other.recurses,
            escapes: self.escapes || other.escapes,
        }
    }
}

struct Walk {
    id: tir::FuncId,
}

impl Walk {
    /// `open`: some path reaches `e` without a self-call. A self-call that `open` reaches is
    /// pushed to `calls`.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per node kind, with no `_` arm, so a new node fails the build here"
    )]
    fn walk(&self, e: &tir::Expr, open: bool, calls: &mut Vec<Span>) -> Flow {
        match &e.kind {
            ExprKind::Int(_)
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
            | ExprKind::ReadLine
            | ExprKind::TypeName(_) => Flow::PASS,
            ExprKind::MainFailed { lines, left_out } => {
                let flow = self.walk(lines, open, calls);
                flow.then(self.walk(left_out, open && !flow.recurses, calls))
            }
            ExprKind::CallValue { callee, args, .. } => {
                let flow = self.walk(callee, open, calls);
                flow.then(self.all(args, open && !flow.recurses, calls))
            }
            ExprKind::Call { func, args, .. } if *func == self.id => {
                let flow = self.all(args, open, calls);
                if open && !flow.recurses {
                    calls.push(e.span);
                }
                flow.then(Flow::RECURSE)
            }
            ExprKind::Call { args, .. }
            | ExprKind::InterfaceCall { args, .. }
            | ExprKind::DynCall { args, .. }
            | ExprKind::Struct { args, .. }
            | ExprKind::Variant { args, .. }
            | ExprKind::Math { operands: args, .. }
            | ExprKind::ArrayLit(args)
            | ExprKind::Interpolate { parts: args, .. } => self.all(args, open, calls),
            ExprKind::StructField { base: operand, .. }
            | ExprKind::Wrap(operand)
            | ExprKind::ToAny(operand)
            | ExprKind::Convert { operand, .. }
            | ExprKind::Print { operand, .. }
            | ExprKind::Dbg { operand, .. }
            | ExprKind::Len(operand)
            | ExprKind::Chars(operand)
            | ExprKind::Bytes(operand)
            | ExprKind::ToBytes { value: operand, .. }
            | ExprKind::FromBytes { bytes: operand, .. }
            | ExprKind::Words(operand)
            | ExprKind::Lines(operand)
            | ExprKind::FromChars(operand)
            | ExprKind::Unary { operand, .. }
            | ExprKind::Move { operand } => self.walk(operand, open, calls),
            ExprKind::Pop { place, .. } => self.place(place, open, calls),
            ExprKind::File { args, .. } => args.iter().fold(Flow::PASS, |flow, arg| {
                flow.then(self.walk(arg, open, calls))
            }),
            ExprKind::Assert { kind, message, .. } => {
                let cond = match kind {
                    tir::AssertKind::Bool(cond) => self.walk(cond, open, calls),
                    tir::AssertKind::Compare {
                        dispatch, lhs, rhs, ..
                    } => {
                        let first = self.walk(lhs, open, calls);
                        let second = self.walk(rhs, open, calls);
                        let cmp = first.then(second);
                        match dispatch {
                            tir::AssertCompareDispatch::Method { func, .. } => {
                                if *func == self.id {
                                    cmp.then(Flow::RECURSE)
                                } else {
                                    cmp
                                }
                            }
                            tir::AssertCompareDispatch::Generated
                            | tir::AssertCompareDispatch::NonePresence { .. } => cmp,
                        }
                    }
                };
                match message {
                    Some(msg) => cond.then(self.walk(msg, open, calls).or(Flow::PASS)),
                    None => cond,
                }
            }
            ExprKind::Binary {
                op: BinaryOp::And | BinaryOp::Or,
                lhs,
                rhs,
                ..
            } => {
                let first = self.walk(lhs, open, calls);
                let second = self.walk(rhs, open && !first.recurses, calls);
                first.then(second.or(Flow::PASS))
            }
            ExprKind::Binary { lhs, rhs, .. }
            | ExprKind::Concat { lhs, rhs }
            | ExprKind::Equal { lhs, rhs, .. }
            | ExprKind::ArrayFill {
                value: lhs,
                len: rhs,
            }
            | ExprKind::Index {
                base: lhs,
                index: rhs,
            } => self.all([&**lhs, &**rhs], open, calls),
            ExprKind::Slice {
                base, start, end, ..
            } => self.all(
                std::iter::once(&**base).chain(start.iter().chain(end).map(|bound| &**bound)),
                open,
                calls,
            ),
            // Each link after the first may stop the chain, so the third and later operands may
            // not run.
            ExprKind::Compare { operands, .. } => {
                let (first, later) = operands.split_at(operands.len().min(2));
                let mut flow = self.all(first, open, calls);
                for operand in later {
                    let next = self.walk(operand, open && !flow.recurses, calls);
                    flow = flow.then(next.or(Flow::PASS));
                }
                flow
            }
            ExprKind::If {
                clauses,
                then_block,
                else_block,
                ..
            } => {
                let mut clause_flows = Vec::with_capacity(clauses.len());
                let mut clause_open = open;
                let mut else_open = None;
                for clause in clauses {
                    let next = self.walk(clause.expr(), clause_open, calls);
                    clause_open = clause_open && !next.recurses;
                    let irrefutable = clause.is_irrefutable();
                    if !irrefutable && else_open.is_none() {
                        else_open = Some(clause_open);
                    }
                    clause_flows.push((next, irrefutable));
                }
                let then = self.block(then_block, clause_open, calls);
                let other = else_block.as_ref().map_or(Flow::PASS, |block| {
                    self.block(block, else_open.unwrap_or(clause_open), calls)
                });
                let mut tail = then;
                for (flow, irrefutable) in clause_flows.into_iter().rev() {
                    tail = if irrefutable {
                        flow.then(tail)
                    } else {
                        flow.then(tail.or(other))
                    };
                }
                tail
            }
            ExprKind::IfSome {
                scrutinee,
                then_block,
                else_block,
                ..
            } => {
                let first = self.walk(scrutinee, open, calls);
                let open = open && !first.recurses;
                let then = self.block(then_block, open, calls);
                let other = else_block
                    .as_ref()
                    .map_or(Flow::PASS, |block| self.block(block, open, calls));
                first.then(then.or(other))
            }
            ExprKind::Is { scrutinee, .. } => self.walk(scrutinee, open, calls),
            ExprKind::Match {
                scrutinee, arms, ..
            } => {
                let first = self.walk(scrutinee, open, calls);
                let open = open && !first.recurses;
                // The arms are tried in order. `called`: every path that goes on to the next arm
                // has called the function in a guard. W0006 marks each arm that no path reaches,
                // such as every arm after `_`, and an `if let` that always matches is an error.
                let mut called = false;
                let arms = arms.iter().filter(|arm| arm.reachable).map(|arm| {
                    let reached = if called { Flow::RECURSE } else { Flow::PASS };
                    let open = open && !called;
                    let guard = arm
                        .guard
                        .as_ref()
                        .map_or(Flow::PASS, |guard| self.walk(guard, open, calls));
                    let body = self.block(&arm.body, open && !guard.recurses, calls);
                    // A path that a pattern can miss skips the guard.
                    called |= guard.recurses && always_matches(&arm.pattern);
                    reached.then(guard).then(body)
                });
                first.then(arms.reduce(Flow::or).unwrap_or(Flow::PASS))
            }
            ExprKind::Loop { body, .. } => {
                let body = self.block(body, open, calls);
                Flow {
                    recurses: body.recurses,
                    escapes: !body.recurses,
                }
            }
            ExprKind::Panic(operand)
            | ExprKind::Break {
                value: Some(operand),
                ..
            }
            | ExprKind::Return(Some(operand)) => self.walk(operand, open, calls).then(Flow::ESCAPE),
            ExprKind::Break { value: None, .. }
            | ExprKind::Continue { .. }
            | ExprKind::Return(None) => Flow::ESCAPE,
            ExprKind::Block(block) => self.block(block, open, calls),
            // The arguments (with each `mut` setup in order), copy-ins, call, then store-backs.
            ExprKind::MutCall {
                call,
                muts,
                back,
                apart: _,
                safe,
            } => {
                let mut flow = Flow::PASS;
                if let Some(safe) = safe {
                    flow = flow.then(self.place(&safe.place, open, calls));
                    flow = flow.then(self.block(&safe.lets, open && !flow.recurses, calls));
                }
                let (func, callee, args) = if let ExprKind::Call { func, args, .. } = &call.kind {
                    (Some(*func), None, args.as_slice())
                } else if let ExprKind::CallValue { callee, args, .. } = &call.kind {
                    (None, Some(callee.as_ref()), args.as_slice())
                } else if let ExprKind::InterfaceCall { args, .. }
                | ExprKind::DynCall { args, .. } = &call.kind
                {
                    (None, None, args.as_slice())
                } else {
                    unreachable!("`MutCall` should wrap a call expression");
                };
                if let Some(callee) = callee {
                    flow = flow.then(self.walk(callee, open && !flow.recurses, calls));
                }
                let mut rest = muts.iter().peekable();
                for arg in args {
                    if let Some(m) =
                        rest.next_if(|m| matches!(arg.kind, ExprKind::Local(id) if id == m.temp))
                    {
                        for stmt in &m.setup {
                            flow = flow.then(self.stmt(stmt, open && !flow.recurses, calls));
                        }
                    } else {
                        flow = flow.then(self.walk(arg, open && !flow.recurses, calls));
                    }
                }
                let reads = muts.iter().map(|m| &m.read);
                flow = flow.then(self.all(reads, open && !flow.recurses, calls));
                if func == Some(self.id) {
                    if open && !flow.recurses {
                        calls.push(call.span);
                    }
                    flow = flow.then(Flow::RECURSE);
                }
                flow.then(self.block(back, open && !flow.recurses, calls))
            }
        }
    }

    /// `exprs`, in sequence.
    fn all<'e>(
        &self,
        exprs: impl IntoIterator<Item = &'e tir::Expr>,
        open: bool,
        calls: &mut Vec<Span>,
    ) -> Flow {
        exprs.into_iter().fold(Flow::PASS, |flow, e| {
            flow.then(self.walk(e, open && !flow.recurses, calls))
        })
    }

    /// The block's statements, then its value, in sequence.
    fn block(&self, block: &tir::Block, open: bool, calls: &mut Vec<Span>) -> Flow {
        let mut flow = Flow::PASS;
        for stmt in &block.stmts {
            let open = open && !flow.recurses;
            flow = flow.then(self.stmt(stmt, open, calls));
        }
        match &block.value {
            Some(value) => flow.then(self.walk(value, open && !flow.recurses, calls)),
            None => flow,
        }
    }

    fn stmt(&self, stmt: &tir::Stmt, open: bool, calls: &mut Vec<Span>) -> Flow {
        match stmt {
            tir::Stmt::Let { init: e, .. } | tir::Stmt::Expr(e) => self.walk(e, open, calls),
            // The place's operands run before the value, as in MIR.
            tir::Stmt::Assign { place, value, .. }
            | tir::Stmt::Append { place, value, .. }
            | tir::Stmt::Push { place, value, .. }
            | tir::Stmt::Compound { place, value, .. } => {
                let place = self.place(place, open, calls);
                place.then(self.walk(value, open && !place.recurses, calls))
            }
            // The `else` block runs on a failed test only; the statements after it run on
            // the other path.
            tir::Stmt::LetElse {
                scrutinee,
                else_block,
                ..
            } => {
                let first = self.walk(scrutinee, open, calls);
                let other = self.block(else_block, open && !first.recurses, calls);
                first.then(other.or(Flow::PASS))
            }
            tir::Stmt::ForArray { iterable, body, .. }
            | tir::Stmt::ForIter { iterable, body, .. } => {
                let first = self.walk(iterable, open, calls);
                let body = self.block(body, open && !first.recurses, calls);
                first.then(body.or(Flow::PASS))
            }
        }
    }

    /// The place's operands, from its root outwards.
    fn place(&self, place: &tir::Place, open: bool, calls: &mut Vec<Span>) -> Flow {
        match place {
            tir::Place::Local(_) => Flow::PASS,
            tir::Place::Index { base, index } => {
                let base = self.place(base, open, calls);
                base.then(self.walk(index, open && !base.recurses, calls))
            }
            tir::Place::Some(base) | tir::Place::StructField { base, .. } => {
                self.place(base, open, calls)
            }
        }
    }
}

/// Whether `pattern` matches every value of its type. `false` when it cannot tell, such as for a
/// variant of an enum that has only one, so that a path may skip the arm.
fn always_matches(pattern: &tir::Pattern) -> bool {
    match &pattern.kind {
        tir::PatternKind::Wild | tir::PatternKind::Bind(_) => true,
        tir::PatternKind::Or(alternatives) => alternatives.iter().any(always_matches),
        tir::PatternKind::Variant { .. }
        | tir::PatternKind::Bool(_)
        | tir::PatternKind::Range { .. }
        | tir::PatternKind::Str(_)
        | tir::PatternKind::Some(_)
        | tir::PatternKind::None => false,
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use crate::diagnostic::Code;

    #[test]
    fn unconditional_recursion_should_warn_across_mut_call_call_value_and_assert_eq() {
        let src = "\
struct Boxed { n: i64 }
extend Boxed {
    fn bump(mut self, k: i64) -> i64 { self.n += k; self.n }
}
interface I { fn step(mut self, k: i64) -> i64 }
extend Boxed: I {
    fn step(mut self, k: i64) -> i64 { self.n += k; self.n }
}
struct RecEq { n: i64 }
extend RecEq: Eq {
    fn eq(self, other: Self) -> bool {
        assert(self == other)
        true
    }
}
fn take_mut(mut x: i64, y: i64) -> i64 { x += 1; x + y }
fn rec_call_val(n: i64) -> (i64) -> i64 {
    let f = rec_call_val(n)
    f(n)
    f
}
fn rec_mut_safe(mut b: Boxed?, n: i64) -> i64 {
    let _ = b?.bump(rec_mut_safe(mut b, n))
    0
}
fn rec_mut_arg(mut x: i64, mut xs: [i64]) -> i64 {
    let _ = take_mut(mut xs[rec_mut_arg(mut x, mut xs)], rec_mut_arg(mut x, mut xs))
    0
}
fn rec_mut_self(mut x: i64) -> i64 {
    rec_mut_self(mut x)
}
fn rec_mut_self_setup(mut x: i64, mut a: [i64]) -> i64 {
    let mut b = [0]
    rec_mut_self_setup(mut b[rec_mut_self_setup(mut x, mut a)], mut a)
}
fn rec_safe_idx(mut bs: [Boxed?]) -> i64 {
    let _ = bs[rec_safe_idx(mut bs)]?.bump(1)
    0
}
fn rec_mut_fnval(f: (mut i64, i64) -> i64, mut x: i64) -> i64 {
    f(mut x, rec_mut_fnval(f, mut x))
}
fn rec_mut_iface<T: I>(mut t: T, n: i64) -> i64 {
    t.step(rec_mut_iface(mut t, n))
}
fn main() {}
";
        let (program, ds) = crate::front_end::front_end(src);
        assert!(program.is_some(), "{ds:?}");
        let rec_warns = ds
            .iter()
            .filter(|d| d.code() == Code::UnconditionalRecursion)
            .count();
        assert!(rec_warns >= 5, "expected recursion warnings, got {ds:?}");
    }
}
