//! `--emit mir`: one function after another, each block's statements indented under its label.

use std::fmt::Write as _;

use super::{
    Block, BlockId, Const, Function, LocalId, Operand, Place, Program, Projection, Rvalue,
    Statement, Terminator, UniqueStart,
};
use crate::number::{FloatType, IntType};
use crate::tir;

/// `text`, with ` [calls]` after it when the statement may call a written method.
fn flagged(text: String, calls: bool) -> String {
    if calls { text + " [calls]" } else { text }
}

/// The text of `mir`, whose callee and type names `tir`, the program it was lowered from,
/// resolves.
pub(crate) fn print(mir: &Program, tir: &tir::Program) -> String {
    let mut out = String::new();
    for function in &mir.functions {
        Printer {
            out: &mut out,
            tir,
            functions: &mir.functions,
            function,
        }
        .function();
    }
    out
}

#[cfg(test)]
thread_local! {
    /// How many format entries the printer has examined on this thread.
    pub(super) static EXAMINED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `x#0` for a named local, `_7` for a temporary or a local the checker made up.
pub(super) fn local_name(function: &Function, id: LocalId) -> String {
    match &function.locals[id.0].name {
        Some(name) => format!("{name}#{}", id.0),
        None => format!("_{}", id.0),
    }
}

struct Printer<'a> {
    out: &'a mut String,
    tir: &'a tir::Program,
    functions: &'a [Function],
    function: &'a Function,
}

impl Printer<'_> {
    /// `fn name(x#0: string, y#1: borrow string) -> i64 {`, the blocks, and `}`.
    fn function(&mut self) {
        let f = self.function;
        self.push(&format!("fn {}(", f.name));
        for (i, local) in f.locals[..f.params].iter().enumerate() {
            if i > 0 {
                self.push(", ");
            }
            let name = self.local(LocalId(i));
            let ty = self.tir.type_name(local.ty);
            let mode = if f.borrowed[i] { "borrow " } else { "" };
            self.push(&format!("{name}: {mode}{ty}"));
        }
        let ret = self.tir.type_name(f.ret);
        self.push(&format!(") -> {ret} {{\n"));
        for (i, block) in f.blocks.iter().enumerate() {
            self.block(BlockId(i), block);
        }
        self.push("}\n");
    }

    fn block(&mut self, id: BlockId, block: &Block) {
        self.push(&format!("  bb{}:\n", id.0));
        for stmt in &block.stmts {
            let text = self.statement(stmt);
            self.push(&format!("    {text}\n"));
        }
        let text = self.terminator(&block.term);
        self.push(&format!("    {text}\n"));
    }

    fn push(&mut self, text: &str) {
        self.out.push_str(text);
    }

    /// `x#0` for a named local, `_7` for a temporary or a local the checker made up.
    fn local(&self, id: LocalId) -> String {
        local_name(self.function, id)
    }

    /// `o#2.1`, `a#1[i#2]`, `(e#3 as 1).0`, `(p#4 as some)`, `t#5.name`, `(t#5.next as box)`.
    fn place(&self, place: &Place) -> String {
        let wraps = place
            .projections
            .iter()
            .filter(|p| {
                matches!(
                    p,
                    Projection::Payload { .. } | Projection::Some | Projection::Box
                )
            })
            .count();
        let mut text = String::with_capacity(wraps);
        for _ in 0..wraps {
            text.push('(');
        }
        text.push_str(&self.local(place.local));
        let mut ty = self.function.locals[place.local.0].ty;
        for projection in &place.projections {
            let base = ty;
            ty = projection.projected(self.tir, ty);
            match projection {
                Projection::StructField { index } => {
                    let name = self.tir.struct_field(base, *index);
                    write!(text, ".{name}").expect("writing to a `String` should not fail");
                }
                Projection::Payload { variant, field } => {
                    write!(text, " as {variant}).{field}")
                        .expect("writing to a `String` should not fail");
                }
                Projection::Index { index, .. } => {
                    let index = self.operand(index);
                    write!(text, "[{index}]").expect("writing to a `String` should not fail");
                }
                Projection::Some => text.push_str(" as some)"),
                Projection::Box => text.push_str(" as box)"),
            }
        }
        text
    }

    fn operand(&self, operand: &Operand) -> String {
        match operand {
            Operand::Const(c) => constant(c),
            Operand::Read(place) => self.place(place),
            Operand::Move(local) => format!("move {}", self.local(*local)),
            // The guard mark does not print, as the borrow-site flag does not.
            Operand::Use(local) | Operand::Guarded(local) => format!("use {}", self.local(*local)),
        }
    }

    /// The operands, separated by commas.
    fn list(&self, operands: &[Operand]) -> String {
        operands
            .iter()
            .map(|operand| self.operand(operand))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn append_reuse(&self, text: &mut String, reuse: &[Option<LocalId>]) {
        if reuse.iter().any(Option::is_some) {
            let tokens: Vec<_> = reuse
                .iter()
                .map(|token| token.map_or_else(|| "-".to_owned(), |t| self.local(t)))
                .collect();
            write!(text, " into [{}]", tokens.join(", "))
                .expect("writing to a `String` should not fail");
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one arm per rvalue, so the printer reads in one place"
    )]
    fn rvalue(&self, rvalue: &Rvalue) -> String {
        match rvalue {
            Rvalue::Use(operand) => self.operand(operand),
            Rvalue::Copy(place) => format!("copy {}", self.place(place)),
            Rvalue::CopyStr(text) => format!("copy {text:?}"),
            Rvalue::ByteStr(bytes) => format!("bytes \"{}\"", bytes.escape_ascii()),
            Rvalue::Borrow(place) => format!("borrow {}", self.place(place)),
            Rvalue::Unwrap(operand) => format!("unwrap {}", self.operand(operand)),
            Rvalue::Call { func, args, .. } => {
                let name = &self.functions[func.0].name;
                format!("call {name}({})", self.list(args))
            }
            Rvalue::FuncRef { func, .. } => {
                let name = &self.functions[func.0].name;
                format!("func_ref {name}")
            }
            Rvalue::Closure { func, captures } => {
                let name = &self.functions[func.0].name;
                format!("closure {name}({})", self.list(captures))
            }
            Rvalue::CallValue { callee, args, .. } => {
                format!("call_value {}({})", self.operand(callee), self.list(args))
            }
            Rvalue::Struct { id, args, reuse } => {
                let name = &self.tir.structs[id.0].name;
                let mut text = format!("struct {name}({})", self.list(args));
                self.append_reuse(&mut text, reuse);
                text
            }
            Rvalue::Variant {
                id,
                variant,
                args,
                reuse,
            } => {
                let e = &self.tir.enums[id.0];
                let name = &e.variants[*variant].name;
                let mut text = format!("variant {}.{name}({})", e.name, self.list(args));
                self.append_reuse(&mut text, reuse);
                text
            }
            Rvalue::ArrayLit(elements) => format!("array[{}]", self.list(elements)),
            Rvalue::ArrayFill { value, len, .. } => {
                format!("array[{}; {}]", self.operand(value), self.operand(len))
            }
            Rvalue::Slice {
                base,
                start,
                end,
                inclusive,
                safe,
                ..
            } => {
                let bound = |bound: &Option<Operand>| bound.as_ref().map(|op| self.operand(op));
                format!(
                    "slice{} {}[{}..{}{}]",
                    if *safe { "?" } else { "" },
                    self.operand(base),
                    bound(start).unwrap_or_default(),
                    if *inclusive { "=" } else { "" },
                    bound(end).unwrap_or_default(),
                )
            }
            Rvalue::Wrap(operand) => format!("wrap {}", self.operand(operand)),
            Rvalue::ToAny(operand) => format!("to_any {}", self.operand(operand)),
            Rvalue::Trim(operand) => format!("trim {}", self.operand(operand)),
            Rvalue::DynCall {
                interface,
                method,
                args,
                ..
            } => {
                let info = &self.tir.interfaces[interface.0];
                let name = format!("{}.{}", info.name, info.methods[*method as usize]);
                format!("dyn_call {name}({})", self.list(args))
            }
            Rvalue::Concat { lhs, rhs } => {
                format!("concat({}, {})", self.operand(lhs), self.operand(rhs))
            }
            Rvalue::Interpolate {
                parts,
                formats,
                calls,
            } => {
                // The formats are in part order, so one pass over them meets each in turn.
                let mut formats = formats.iter().peekable();
                let parts: Vec<_> = parts
                    .iter()
                    .enumerate()
                    .map(|(i, part)| {
                        let part = self.operand(part);
                        match formats.next_if(|format| {
                            #[cfg(test)]
                            EXAMINED.set(EXAMINED.get() + 1);
                            format.part == i
                        }) {
                            Some(format) => format!("fmt({part}, \"{format}\")"),
                            None => part,
                        }
                    })
                    .collect();
                flagged(format!("interp({})", parts.join(", ")), *calls)
            }
            Rvalue::ReadLine => "call read_line()".to_owned(),
            Rvalue::MainFailed { lines, left_out } => {
                format!(
                    "call main_failed({}, {})",
                    self.operand(lines),
                    self.operand(left_out)
                )
            }
            Rvalue::Out { index } => format!("out {index}"),
            Rvalue::SetOut { index, value } => format!("set_out {index} {}", self.operand(value)),
            Rvalue::Chars(operand) => format!("chars {}", self.operand(operand)),
            Rvalue::Bytes(operand) => format!("bytes {}", self.operand(operand)),
            Rvalue::ToBytes { value, endian } => {
                format!("to_{}_bytes {}", endian.suffix(), self.operand(value))
            }
            Rvalue::FromBytes {
                bytes,
                target,
                endian,
            } => format!(
                "{}.from_{}_bytes {}",
                target.name(),
                endian.suffix(),
                self.operand(bytes)
            ),
            Rvalue::Words(operand) => format!("words {}", self.operand(operand)),
            Rvalue::Lines(operand) => format!("lines {}", self.operand(operand)),
            Rvalue::File { op, args } => format!("file {}({})", op.name(), self.list(args)),
            Rvalue::FromChars(operand) => format!("string {}", self.operand(operand)),
            Rvalue::Len(operand) => format!("len {}", self.operand(operand)),
            Rvalue::LenWords(operand) => format!("len_words {}", self.operand(operand)),
            Rvalue::LenLines(operand) => format!("len_lines {}", self.operand(operand)),
            Rvalue::Convert { operand, wrapping } => {
                if *wrapping {
                    format!("convert wrapping {}", self.operand(operand))
                } else {
                    format!("convert {}", self.operand(operand))
                }
            }
            Rvalue::Math { op, operands } => format!("math {}({})", op.name(), self.list(operands)),
            Rvalue::Unary { op, operand, .. } => format!("{op}{}", self.operand(operand)),
            Rvalue::Binary { op, lhs, rhs, .. } => {
                format!("{} {op} {}", self.operand(lhs), self.operand(rhs))
            }
            Rvalue::Compare { op, lhs, rhs } => {
                format!("{} {op} {}", self.operand(lhs), self.operand(rhs))
            }
            Rvalue::Equal {
                negated,
                lhs,
                rhs,
                calls,
                ..
            } => {
                let op = if *negated { "!=" } else { "==" };
                flagged(
                    format!("{} {op} {}", self.operand(lhs), self.operand(rhs)),
                    *calls,
                )
            }
            Rvalue::Print {
                stream,
                operand,
                calls,
            } => flagged(
                format!("call {}({})", stream.name(), self.operand(operand)),
                *calls,
            ),
            Rvalue::Dbg {
                text,
                operand,
                calls,
                ..
            } => flagged(
                format!("call dbg({}, {text:?})", self.operand(operand)),
                *calls,
            ),
        }
    }

    fn statement(&self, stmt: &Statement) -> String {
        match stmt {
            Statement::Assign {
                dest: Some(dest),
                value,
            } => format!("{} = {}", self.local(*dest), self.rvalue(value)),
            Statement::Assign { dest: None, value } => self.rvalue(value),
            Statement::Take { dest, place } => {
                format!("{} = take {}", self.local(*dest), self.place(place))
            }
            Statement::MoveOut { dest, place } => {
                format!("{} = move_out {}", self.local(*dest), self.place(place))
            }
            Statement::Store {
                place,
                value,
                reuse,
            } => match reuse {
                Some(tok) => format!(
                    "{} = {} into {}",
                    self.place(place),
                    self.operand(value),
                    self.local(*tok)
                ),
                None => format!("{} = {}", self.place(place), self.operand(value)),
            },
            Statement::Push { place, value, .. } => {
                format!("push {}, {}", self.place(place), self.operand(value))
            }
            Statement::Pop { dest, place } => {
                format!("{} = pop {}", self.local(*dest), self.place(place))
            }
            Statement::Release(local) => format!("release {}", self.local(*local)),
            Statement::ScopeRelease(local) => format!("release? {}", self.local(*local)),
            Statement::MakeUnique { place, start } => match start {
                UniqueStart::Root => format!("make_unique {}", self.place(place)),
                UniqueStart::AfterRootIndex => {
                    format!("make_unique {} after root", self.place(place))
                }
            },
            Statement::Check(place) => format!("check {}", self.place(place)),
            Statement::End(local) => format!("end {}", self.local(*local)),
            Statement::TakeApart {
                scrutinee,
                tokens,
                bindings,
                rest,
            } => {
                let tokens = tokens.iter().map(|(token, place)| {
                    format!("{} = token {}", self.local(*token), self.place(place))
                });
                let bindings = bindings.iter().map(|(binding, place)| {
                    format!("{} = {}", self.local(*binding), self.place(place))
                });
                let rest = rest
                    .iter()
                    .map(|place| format!("rest {}", self.place(place)));
                let parts: Vec<String> = tokens.chain(bindings).chain(rest).collect();
                format!(
                    "take_apart {}: {}",
                    self.local(*scrutinee),
                    parts.join(", ")
                )
            }
            Statement::Free(local) => format!("free {}", self.local(*local)),
            Statement::RecordAssert => "record_assert".to_owned(),
            Statement::Cover(id) => format!("cover {id}"),
        }
    }

    fn terminator(&self, term: &Terminator) -> String {
        match term {
            Terminator::Goto(to) => format!("goto bb{}", to.0),
            Terminator::Branch { cond, then, else_ } => {
                format!("branch {} bb{} bb{}", self.operand(cond), then.0, else_.0)
            }
            Terminator::IfPresent {
                optional,
                some,
                none,
            } => format!(
                "if_present {} bb{} bb{}",
                self.local(*optional),
                some.0,
                none.0
            ),
            Terminator::TestPresent { place, some, none } => format!(
                "test_present {} bb{} bb{}",
                self.place(place),
                some.0,
                none.0
            ),
            Terminator::TestPresentChain {
                place,
                some,
                none,
                cover,
            } => {
                let base = format!(
                    "test_present_chain {} bb{} bb{}",
                    self.place(place),
                    some.0,
                    none.0
                );
                if cover.is_empty() {
                    base
                } else {
                    let pairs: Vec<_> = cover.iter().map(|(a, p)| format!("{a}/{p}")).collect();
                    format!("{base} cover [{}]", pairs.join(", "))
                }
            }
            Terminator::SwitchTag {
                place,
                arms,
                otherwise,
            } => {
                let arms: Vec<_> = arms
                    .iter()
                    .map(|(tag, to)| format!("{tag}: bb{}", to.0))
                    .collect();
                let text = format!("switch tag {} [{}]", self.place(place), arms.join(", "));
                with_otherwise(text, *otherwise)
            }
            Terminator::SwitchValue {
                operand,
                arms,
                otherwise,
            } => {
                let arms: Vec<_> = arms
                    .iter()
                    .map(|(value, to)| format!("{}: bb{}", constant(value), to.0))
                    .collect();
                let text = format!("switch {} [{}]", self.operand(operand), arms.join(", "));
                with_otherwise(text, *otherwise)
            }
            Terminator::Return(Some(value)) => format!("return {}", self.operand(value)),
            Terminator::Return(None) => "return".to_owned(),
            Terminator::Panic { message, .. } => format!("panic {}", self.operand(message)),
            Terminator::AssertPanic {
                text,
                message,
                sides,
                ..
            } => {
                let mut out = format!("assert-panic {text:?}");
                if let Some(message) = message {
                    out.push(' ');
                    out.push_str(&self.operand(message));
                }
                if let Some((lhs, rhs)) = sides {
                    out.push_str(" [");
                    out.push_str(&self.operand(lhs));
                    out.push_str(", ");
                    out.push_str(&self.operand(rhs));
                    out.push(']');
                }
                out
            }
            Terminator::Unreachable => "unreachable".to_owned(),
        }
    }
}

/// `text`, then ` otherwise bbN` when a switch has a default.
fn with_otherwise(text: String, otherwise: Option<BlockId>) -> String {
    match otherwise {
        Some(to) => format!("{text} otherwise bb{}", to.0),
        None => text,
    }
}

/// A constant as `--emit tir` prints it.
fn constant(c: &Const) -> String {
    match c {
        Const::Int(n, ty) => match ty.int_type() {
            Some(IntType::U64) => format!("{}u64", n.cast_unsigned()),
            Some(IntType::I64) | None => format!("{n}"),
            Some(int) => format!("{n}{}", int.name()),
        },
        // Rust's shortest text, which spells NaN `NaN`; Sisu spells it `nan`.
        Const::Float(x, _) if x.is_nan() => "nan".to_owned(),
        Const::Float(x, ty) => match ty.float_type() {
            Some(FloatType::F32) => {
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "an f32 value stored in f64 round-trips losslessly"
                )]
                let value = *x as f32;
                format!("{value:?}f32")
            }
            Some(FloatType::F64) | None => format!("{x:?}"),
        },
        Const::Bool(b) => format!("{b}"),
        Const::Char(c) => format!("{c:?}"),
        Const::None { .. } => "None".to_owned(),
        Const::Str(text) => format!("{text:?}"),
        Const::Unit => "()".to_owned(),
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;
    use crate::tir::Type;

    #[test]
    fn mir_print_should_format_u64_narrow_ints_and_f32() {
        // GIVEN packed MIR constants for u64, narrow signed ints, f32, and f64
        let u64_max = Const::Int(
            super::super::lower::pack_i64(i128::from(u64::MAX)),
            Type::U64,
        );
        let neg_i8 = Const::Int(-5, Type::I8);
        let f32_tenth = Const::Float(f64::from(0.1_f32), Type::F32);
        let f64_tenth = Const::Float(0.1, Type::F64);

        // WHEN formatted by the MIR constant printer
        // THEN each width prints cleanly and Const stays 24 bytes
        assert_eq!(size_of::<Const>(), 24);
        assert_eq!(align_of::<Const>(), 8);
        assert_eq!(constant(&u64_max), "18446744073709551615u64");
        assert_eq!(constant(&neg_i8), "-5i8");
        assert_eq!(constant(&f32_tenth), "0.1f32");
        assert_eq!(constant(&f64_tenth), "0.1");
        assert_eq!(constant(&Const::Float(f64::NAN, Type::F32)), "nan");
    }
}
