//! The expression rules: each writes one construct of the wanted type. Every expression but a
//! literal, a name and a call is written in parentheses, so it is an operand wherever it goes.

use std::ops::Range;

use super::mistake::Kind;
use super::mut_call::Place;
use super::scope::{Field, Nodes, RESULT, Scope, Ty, Var};
use super::stmt::MAX_BLOCKS;
use super::writer::{Mark, Rewrite, Site, allowed};
use super::{Gen, LINE, MAX_BOUND, MAX_LOOPS, MAX_NESTING, MAX_SIZE, PART_SIZE};
use crate::check::{bit_not_int, fold_int_binary};
use crate::number::{CONVERSIONS, FloatType, IntType, NumberType};
use crate::tir::BinaryOp;

/// What a rule wrote.
#[derive(Clone, Copy)]
pub(crate) struct Info {
    /// The most size the value reaches (decision 5): for a `string`, its chars.
    pub(crate) size: u64,
    /// Whether it has no effect and cannot panic, and reads no field, element or mutable
    /// local (decision 2).
    pub(crate) pure: bool,
    /// For an array: how many elements it holds at least.
    pub(crate) len: u64,
    /// Whether `check/constant.rs` folds it, with no step that overflows or divides by zero.
    pub(crate) folds: bool,
    /// The value of an integer the generator knows.
    pub(crate) value: Option<i128>,
}

impl Info {
    pub(crate) fn leaf(size: u64) -> Info {
        Info {
            size,
            pure: true,
            len: 0,
            folds: false,
            value: None,
        }
    }

    /// A literal, or a constant's name, of the value `value` if an integer.
    pub(crate) fn literal(size: u64, value: Option<i128>) -> Info {
        Info {
            folds: true,
            value,
            ..Info::leaf(size)
        }
    }

    /// The value of a rule built from `parts`, which has an effect or may panic unless `pure`.
    pub(crate) fn of(parts: &[Info], size: u64, pure: bool) -> Info {
        Info {
            pure: pure && parts.iter().all(|part| part.pure),
            ..Info::leaf(size)
        }
    }

    /// The value of an operator or a conversion over `parts`, which folds when they all do and
    /// it is pure.
    fn folding(parts: &[Info], size: u64, pure: bool) -> Info {
        let info = Info::of(parts, size, pure);
        Info {
            folds: info.pure && parts.iter().all(|part| part.folds),
            ..info
        }
    }
}

/// The arithmetic operators, as written.
pub(crate) const OPS: &[&str] = &[" + ", " - ", " * ", " / ", " % "];

/// The bitwise binary operators, as written, with their typed IR ops.
const BITWISE_OPS: &[(&str, BinaryOp)] = &[
    (" & ", BinaryOp::BitAnd),
    (" | ", BinaryOp::BitOr),
    (" ^ ", BinaryOp::BitXor),
];

/// The shift operators, as written, with their typed IR ops.
const SHIFT_OPS: &[(&str, BinaryOp)] = &[(" << ", BinaryOp::Shl), (" >> ", BinaryOp::Shr)];

/// `l OPS[op] r` on an integer `ty`, as the run time has it: the value, or the message it panics
/// with.
pub(crate) fn arithmetic_value(ty: &Ty, op: usize, l: i128, r: i128) -> Result<i128, &'static str> {
    let int = ty.expect_int();
    if op >= 3 && r == 0 {
        return Err("division by zero");
    }
    if op >= 3 && l == int.min() && r == -1 {
        return Err("integer overflow");
    }
    let value = match op {
        0 => l.checked_add(r),
        1 => l.checked_sub(r),
        2 => l.checked_mul(r),
        3 => l.checked_div(r),
        _ => l.checked_rem(r),
    };
    value.filter(|&n| int.contains(n)).ok_or("integer overflow")
}

/// Every this many expressions, the value of one goes through `dbg`.
const DBG_EVERY: u64 = 37;
/// Every this many expressions, one that wants an array is a range of an array.
const SLICE_EVERY: u64 = 40;
/// Every this many expressions, the receiver of a `len` that has an array local in scope is a range
/// of that local. The range reads its base in place when the program uses the base again.
const SLICE_LEN_EVERY: u64 = 2;
/// Every this many expressions, one that an array local's element can be is that element through
/// `first`, `last` or `get`, under a default.
const SAFE_ELEMENT_EVERY: u64 = 11;
/// Every this many expressions, one that wants a string is a substring.
const SUBSTRING_EVERY: u64 = 40;

/// The types a `const` can have.
const CONSTANT: &[Ty] = Ty::VALUES;

/// The size of an array of `len` elements of at most `element` each (decision 5).
pub(crate) fn array_size(len: u64, element: u64) -> u64 {
    len + len * element
}

/// The rules an expression can be written by.
#[derive(Clone, Copy, Debug)]
enum Rule {
    Literal,
    Name,
    /// `(v[i])` of an array local, in bounds.
    Element,
    /// `(v.first() ?? d)`, `(v.last() ?? d)` or `(v.get(i) ?? d)` of an array local, with `i` in
    /// bounds or not.
    SafeElement,
    Negate,
    BitNot,
    Not,
    Arithmetic,
    Bitwise,
    Shift,
    BitCount,
    Logic,
    Equal,
    Order,
    /// An exact conversion from `crate::number::CONVERSIONS`, e.g. `i64(e)` or `f64(e)`.
    Convert,
    /// `T(wrapping: e)` between two distinct active integer types.
    Wrapping,
    /// `(T(e) ?? d)` for a fallible conversion in `crate::number::CONVERSIONS`.
    Fallible,
    /// A method of `check/number.rs` with an exact result.
    Math,
    /// A checked integer method returning `T?`.
    CheckedMath,
    /// Finite-guarded `f32.to_bits()` or `f64.to_bits()`.
    ToBits,
    /// Static `f32.from_bits(u32)` or `f64.from_bits(u64)`.
    FromBits,
    /// `num.to_{le,be,ne}_bytes()` returning `[u8]`.
    ToBytes,
    /// Static `T.from_{le,be,ne}_bytes([u8])` returning `T?`.
    FromBytes,
    /// `is_nan`, `is_finite` or `is_infinite` of an exact `f64`.
    Classify,
    Concat,
    Interpolate,
    ReadLine,
    Call,
    /// `h(a)` or `h<A>(a)`, a call of a generic function.
    Generic,
    If,
    Block,
    /// `({ let mut c = n loop { ... } })`, a `loop` value.
    Loop,
    /// A `T` where a `T?` is wanted.
    Wrap,
    /// `read_line()`, or `u8(e)`, `char(e)` or `i64(e)`, as the optional they give.
    Raw,
    /// `(a ?? b)`.
    Coalesce,
    /// `[v; n]`.
    Fill,
    /// `chars`, `bytes` or `words` of a `string`.
    Split,
    Len,
    Sum,
    Contains,
    /// `string(e)` of a `[char]`.
    FromChars,
    Index,
    /// `({ let a = i % (xs.len() + 1); xs[a..a + j % (xs.len() - a + 1)] })` of an array local,
    /// or another of the range forms: a range in bounds, whatever the length of `xs`.
    Slice,
    /// `({ let a = i % (s.len() + 1); s.get(a..b) ?? "" })` of a string local, or
    /// `({ let t = "abz0"; let a = ...; t[a..b] })` of an ASCII literal: a substring in bounds.
    StrSlice,
    /// `((e).g)` of a class object.
    Field,
    /// `((o)?.g)` of an optional class object.
    SafeField,
    /// `((o)?.m(...))` of an optional class object.
    SafeMethod,
    Match,
    Is,
}

/// The `f64` methods with an exact result and no argument.
const ROUNDING: &[&str] = &["abs", "sqrt", "floor", "ceil", "trunc", "round"];
/// The methods of `i64` and `f64` that take arguments of the receiver's type.
const BOUNDS: &[(&str, usize)] = &[("min", 1), ("max", 1), ("clamp", 2)];
/// Bit-count methods on any integer width that return `i64`.
const BIT_COUNT_METHODS: &[&str] = &[
    "count_ones",
    "leading_zeros",
    "trailing_zeros",
    "count_zeros",
    "leading_ones",
    "trailing_ones",
];
/// Shift/rotate methods on any integer width that take an `i64` amount.
const INT_I64_METHODS: &[&str] = &[
    "rotate_left",
    "rotate_right",
    "wrapping_shl",
    "wrapping_shr",
];
/// Wrapping and saturating binary arithmetic methods on any integer width.
const INT_WRAPPING_METHODS: &[&str] = &[
    "wrapping_add",
    "wrapping_sub",
    "wrapping_mul",
    "saturating_add",
    "saturating_sub",
    "saturating_mul",
];
/// Unary wrapping and bit-order methods on any integer width.
const INT_UNARY_METHODS: &[&str] = &["wrapping_neg", "swap_bytes", "reverse_bits"];
/// Unary saturating and wrapping methods on signed integer widths.
const SIGNED_UNARY_METHODS: &[&str] = &["saturating_neg", "saturating_abs", "wrapping_abs"];
/// Checked binary arithmetic methods on any integer width.
const INT_CHECKED_BINARY: &[&str] = &[
    "checked_add",
    "checked_sub",
    "checked_mul",
    "checked_div",
    "checked_rem",
];
/// Checked shift methods on any integer width taking an `i64` amount.
const INT_CHECKED_SHIFT: &[&str] = &["checked_shl", "checked_shr"];
/// Checked unary methods on signed integer widths.
const SIGNED_CHECKED_UNARY: &[&str] = &["checked_neg", "checked_abs"];
/// The libm methods, whose results are inexact (decision 11), and their argument counts.
const LIBM: &[(&str, usize)] = &[
    ("sin", 0),
    ("cos", 0),
    ("tan", 0),
    ("asin", 0),
    ("acos", 0),
    ("atan", 0),
    ("atan2", 1),
    ("exp", 0),
    ("ln", 0),
    ("log10", 0),
    ("log2", 0),
    ("pow", 1),
    ("hypot", 1),
];
const CLASSIFY: &[&str] = &["is_nan", "is_finite", "is_infinite"];

/// Chars a string literal may hold, as written: no `@` (decision 3), and no raw `{`, `}`, `"` or
/// `\`. The escapes from `\r` on hold a line break, which a panic message may not.
const STRING_CHARS: &[&str] = &[
    "a",
    "b",
    "z",
    "Q",
    "0",
    "7",
    " ",
    ".",
    ",",
    "!",
    "-",
    "+",
    "<",
    ">",
    "#",
    "é",
    "\\t",
    "\\\\",
    "\\\"",
    "\\'",
    "\\{",
    "\\}",
    "\\0",
    "\\u{1F600}",
    "\\r",
    "\\n",
];
/// The chars of `STRING_CHARS` a panic message may hold.
const MESSAGE_CHARS: usize = 24;
/// The first chars of `STRING_CHARS`, which are one byte each and need no escape.
const ASCII_CHARS: usize = 6;
/// Char literals and their values, smallest first.
pub(crate) const CHARS: &[(&str, char)] = &[
    ("'a'", 'a'),
    ("'Z'", 'Z'),
    ("'0'", '0'),
    ("' '", ' '),
    ("'é'", 'é'),
    ("'\\n'", '\n'),
    ("'\\t'", '\t'),
    ("'\\\\'", '\\'),
    ("'\\''", '\''),
    ("'\"'", '"'),
    ("'\\0'", '\0'),
    ("'\\u{1F600}'", '\u{1F600}'),
    ("'\\{'", '{'),
    ("'}'", '}'),
];
/// The types a `match` tests by value, besides enums.
const MATCHED: &[Ty] = &[
    Ty::Bool,
    Ty::Int(IntType::I8),
    Ty::Int(IntType::I16),
    Ty::Int(IntType::I32),
    Ty::Int(IntType::I64),
    Ty::Int(IntType::U8),
    Ty::Int(IntType::U16),
    Ty::Int(IntType::U32),
    Ty::Int(IntType::U64),
    Ty::Char,
    Ty::String,
];
/// The strings a `match` on a `string` tests.
const WORDS: [&str; 5] = ["\"\"", "\"a\"", "\"b\"", "\"ab\"", "\"é\""];
/// How deep a variant pattern nests in another.
const MAX_PATTERN_DEPTH: u32 = 2;

/// An arm of a `match`: its pattern, what the pattern binds, and whether a guard follows.
struct Arm {
    pattern: String,
    binds: Vec<(String, Ty)>,
    guard: bool,
}

/// The chars a line of stdin holds: no `@` (decision 3).
const LINE_CHARS: &[u8] = b"abcxyzABC0189 .,-+";

impl Gen<'_> {
    /// Writes an expression of type `ty`, a value type, holding at most `max` chars if a
    /// `string`.
    ///
    /// After `self.ctx.synth` is set, a `u8`, an array or an optional is one of its own type, for a
    /// position with no expected type: the checker types an integer literal there by the other
    /// operands, and an operand made only of literals, as `({ 5 })` is, as an `i64`; it cannot
    /// type `None` or `[]` at all. Such a value is at least `ty.least()`, which `max` holds.
    pub(crate) fn expr(&mut self, ty: &Ty, max: u64) -> Info {
        let synth = std::mem::take(&mut self.ctx.synth) && ty.inferred();
        let typed = std::mem::take(&mut self.ctx.typed);
        // Now and then the value goes through `dbg`. The count reads no byte of the data, so no
        // other choice of any seed moves. `dbg` has the type of its argument, which is on one
        // line and which no rewrite changes. So the line `dbg` writes is the same in the program
        // and in its rewritten copy.
        self.expressions += 1;
        let debugged = self.expressions.is_multiple_of(DBG_EVERY) && *ty != Ty::Unit;
        let (one_line, frozen) = (self.ctx.one_line, self.ctx.frozen);
        if debugged {
            self.ctx.one_line = true;
            self.ctx.frozen = true;
        }
        debug_assert!(!synth || ty.least() <= max, "no {ty} fits {max}");
        debug_assert!(ty.floor() <= max, "no {ty} fits {max}");
        // For a non-`i64` integer with no expected type, `Rule::Literal` writes `T(lit)` or
        // `T.min`/`T.max`, which are self-typed and pure.
        let mut rules = vec![Rule::Literal];
        if self.has_name(ty, max) {
            rules.push(Rule::Name);
        }
        if self.scope.vars.iter().any(|var| indexable(var, ty, max)) {
            rules.push(Rule::Element);
        }
        if self.nesting < MAX_NESTING && self.spend(1) {
            self.compound_rules(ty, max, synth, &mut rules);
        }
        let mut rule = rules[self.pick(rules.len())];
        // Now and then an array is a range of an array, and a string a substring. The turn comes
        // by count, as `dbg`'s does, so that it moves no byte of the data in a program that has
        // none.
        if !self.ctx.one_line && self.nesting < MAX_NESTING && self.blocks < MAX_BLOCKS {
            if matches!(ty, Ty::Array(_)) && self.expressions.is_multiple_of(SLICE_EVERY) {
                rule = Rule::Slice;
            } else if *ty == Ty::String && self.expressions.is_multiple_of(SUBSTRING_EVERY) {
                rule = Rule::StrSlice;
            }
        }
        // On a turn of its own by count, an element comes through `first`, `last` or `get`, if no
        // slice or substring takes the turn.
        if !matches!(rule, Rule::Slice | Rule::StrSlice)
            && self.nesting < MAX_NESTING
            && self.expressions.is_multiple_of(SAFE_ELEMENT_EVERY)
            && self.scope.vars.iter().any(|var| holds(var, ty, max))
        {
            rule = Rule::SafeElement;
        }
        // Choose `is` from `mut_pick` so existing `Ty::Bool` seeds keep their primary byte stream.
        if *ty == Ty::Bool
            && !self.ctx.one_line
            && self.nesting < MAX_NESTING
            && self.mut_pick(16) == 0
        {
            rule = Rule::Is;
        }
        let start = self.w.mark();
        if debugged {
            self.w.text("dbg(");
        }
        self.nesting += 1;
        self.ctx.bare = typed && matches!(rule, Rule::Literal);
        let mut info = self.rule(rule, ty, max, synth);
        self.ctx.bare = false;
        self.nesting -= 1;
        if debugged {
            self.w.text(")");
            (self.ctx.one_line, self.ctx.frozen) = (one_line, frozen);
            // It writes to standard error.
            info = Info::of(&[info], info.size, false);
        }
        // A value of a type without a size counts none, whatever its parts held.
        if !ty.sized() {
            info.size = 0;
        }
        debug_assert!(
            info.size <= max,
            "{rule:?} wrote {} chars over {max}",
            info.size
        );
        self.rewrite(start, ty, &info);
        // A later operand runs after this one's effect.
        self.ctx.effect |= !info.pure;
        info
    }

    /// Now and then rewrites the expression of type `ty` from `start` on in the rewritten
    /// copy, by a rewrite whose condition its site meets (decision 2).
    fn rewrite(&mut self, start: Mark, ty: &Ty, info: &Info) {
        let site = Site {
            pure: info.pure,
            unconditional: self.scope.conditional == 0 && !self.ctx.effect,
            folds: info.folds && CONSTANT.contains(ty),
            ..Site::default()
        };
        // A `let` needs a statement to go before, and a value to hold.
        let can_bind = self.w.can_bind() && *ty != Ty::Unit;
        let mut rewrites = [Rewrite::Block, Rewrite::Let, Rewrite::Const]
            .into_iter()
            .filter(|&rewrite| (rewrite != Rewrite::Let || can_bind) && allowed(rewrite, &site));
        let count = rewrites.clone().count();
        if self.rewrite_pick(8) != 7 {
            return;
        }
        let pick = self.rewrite_pick(count);
        // `dbg` writes its argument's text, which no rewrite may change. The picks above are
        // made all the same, so the rewrites after it stay where they were.
        if self.ctx.frozen {
            return;
        }
        match rewrites
            .nth(pick)
            .expect("the pick should be below the count")
        {
            Rewrite::Block => self.w.block(start),
            Rewrite::Let => self.w.bind(start, ty),
            Rewrite::Const => self.w.constant(start, ty),
            Rewrite::DeadIf | Rewrite::Swap | Rewrite::MutCopy => {
                unreachable!("only a statement or an `if` takes it")
            }
        }
    }

    /// Whether a `loop` value of `ty` at most `max` may be written here. A `break` value must have
    /// one (E0043), and the `loop` counts toward `MAX_LOOPS`. Below a later branch of an untyped
    /// `if`, the `break` value of an optional is self-typed (`loop_value`), so it must fit `max`.
    pub(crate) fn loop_fits(&self, ty: &Ty, max: u64) -> bool {
        let self_typed = self.ctx.untyped_branch && matches!(ty, Ty::Optional(_));
        *ty != Ty::Unit
            && self.cost.depth() < MAX_LOOPS
            && self.fuel >= 2
            && !(self_typed && ty.least() > max)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one arm per type kind keeps the rule weights in one place"
    )]
    fn compound_rules(&self, ty: &Ty, max: u64, synth: bool, rules: &mut Vec<Rule>) {
        let own: &[Rule] = match ty {
            Ty::Int(int) => {
                if int.is_signed() {
                    rules.push(Rule::Negate);
                }
                rules.push(Rule::Arithmetic);
                rules.extend([
                    Rule::BitNot,
                    Rule::Bitwise,
                    Rule::Bitwise,
                    Rule::Shift,
                    Rule::Shift,
                ]);
                if has_conversion_source(ty, false) {
                    rules.extend([Rule::Convert, Rule::Convert]);
                }
                rules.extend([Rule::Wrapping, Rule::Wrapping, Rule::Wrapping]);
                rules.extend([Rule::Fallible, Rule::Fallible]);
                rules.extend([
                    Rule::Math,
                    Rule::Math,
                    Rule::Math,
                    Rule::Math,
                    Rule::Math,
                    Rule::Math,
                    Rule::Sum,
                ]);
                if matches!(int, IntType::U32 | IntType::U64)
                    && !self.ctx.one_line
                    && self.blocks < MAX_BLOCKS
                {
                    rules.push(Rule::ToBits);
                }
                if *int == IntType::I64 {
                    rules.push(Rule::Len);
                    rules.extend([Rule::BitCount, Rule::BitCount, Rule::BitCount]);
                }
                &[]
            }
            Ty::Float(_) => &[
                Rule::Negate,
                Rule::Arithmetic,
                Rule::Convert,
                Rule::Convert,
                Rule::Math,
                Rule::FromBits,
                Rule::Sum,
            ],
            Ty::Bool => &[
                Rule::Not,
                Rule::Logic,
                Rule::Equal,
                Rule::Order,
                Rule::Classify,
                Rule::Contains,
            ],
            Ty::Char => &[Rule::Fallible],
            Ty::String => &[Rule::Concat, Rule::Interpolate, Rule::FromChars],
            Ty::Array(element) => {
                if element.floor() <= max {
                    rules.push(Rule::Fill);
                }
                // `words` gives at most one more than its chars.
                if matches!(**element, Ty::Char | Ty::Int(IntType::U8))
                    || **element == Ty::String && max > 0
                {
                    rules.push(Rule::Split);
                }
                // `bytes` is the one way to a `[u8]` but literals and fills, so it comes more.
                if **element == Ty::Int(IntType::U8) {
                    rules.extend([Rule::Split, Rule::Split]);
                    if !self.ctx.one_line && self.blocks < MAX_BLOCKS && max >= 1 {
                        rules.extend([Rule::ToBytes, Rule::ToBytes]);
                    }
                }
                &[]
            }
            Ty::Optional(payload) => {
                let nested = matches!(**payload, Ty::Optional(_));
                if !synth && payload.floor() <= max && (!nested || self.has_name(payload, max)) {
                    rules.push(Rule::Wrap);
                }
                if !self.fields(safe_member(ty), max).is_empty() {
                    rules.push(Rule::SafeField);
                }
                // Twice: a method of the payload's type is rare.
                if self
                    .callees(safe_member(ty), max)
                    .iter()
                    .any(|&f| self.method(f))
                {
                    rules.extend([Rule::SafeMethod, Rule::SafeMethod]);
                }
                // A name of an optional of `ty` is rare, so a `??` on it comes often.
                if self.has_name(&Ty::Optional(Box::new(ty.clone())), max) {
                    rules.extend([Rule::Coalesce; 4]);
                }
                if matches!(**payload, Ty::Int(_) | Ty::Char)
                    || **payload == Ty::String && max >= LINE
                {
                    rules.push(Rule::Raw);
                }
                if matches!(**payload, Ty::Int(_)) {
                    rules.extend([Rule::CheckedMath, Rule::CheckedMath]);
                }
                if matches!(**payload, Ty::Int(_) | Ty::Float(_)) {
                    rules.extend([Rule::FromBytes, Rule::FromBytes]);
                }
                &[]
            }
            Ty::Unit | Ty::Struct { .. } | Ty::Enum { .. } => &[],
        };
        rules.extend_from_slice(own);
        if !self.fields(ty, max).is_empty() {
            rules.push(Rule::Field);
        }
        if *ty == Ty::String && max >= LINE {
            rules.push(Rule::ReadLine);
        }
        if *ty != Ty::Unit && ty.least() <= max {
            rules.push(Rule::Coalesce);
            if self.scope.vars.iter().any(|var| {
                matches!(
                    &var.ty,
                    Ty::Enum { applied: Some(a), .. }
                        if a.generic == RESULT && a.args[0] == *ty
                ) && var.size <= max
            }) {
                rules.extend([Rule::Coalesce; 2]);
            }
            rules.push(Rule::Index);
        }
        if !self.callees(ty, max).is_empty() {
            rules.push(Rule::Call);
        }
        if !self.gcallees(ty, max).is_empty() {
            rules.push(Rule::Generic);
        }
        rules.push(Rule::If);
        if !self.ctx.one_line && self.blocks < MAX_BLOCKS {
            rules.push(Rule::Block);
            if self.loop_fits(ty, max) {
                rules.push(Rule::Loop);
            }
            // A `match` near the top only: its arms would otherwise take most of the fuel.
            if self.nesting < 3 {
                rules.push(Rule::Match);
            }
        }
    }

    /// `synth` passes on to the operand that gives the rule's type.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per expression rule keeps dispatch in one place"
    )]
    fn rule(&mut self, rule: Rule, ty: &Ty, max: u64, synth: bool) -> Info {
        match rule {
            Rule::Literal => match ty {
                Ty::Array(element) => self.array_literal(element, max, synth),
                Ty::Optional(payload) if synth => self.maybe(payload, max),
                Ty::Optional(payload) => self.none(payload),
                _ => self.literal_with(ty, max, synth),
            },
            Rule::Name => self.name(ty, max),
            Rule::Negate | Rule::Not => {
                self.w.text(if *ty == Ty::Bool { "(!(" } else { "(-(" });
                self.ctx.synth = synth;
                let operand = self.expr(ty, max);
                self.w.text("))");
                // Only the negation of the smallest value of a signed integer overflows.
                let value = match ty {
                    Ty::Int(int) => operand
                        .value
                        .and_then(i128::checked_neg)
                        .filter(|&n| int.contains(n)),
                    _ => None,
                };
                let pure = !matches!(ty, Ty::Int(int) if int.is_signed()) || value.is_some();
                Info {
                    value,
                    ..Info::folding(&[operand], 0, pure)
                }
            }
            Rule::BitNot => {
                let int = ty.expect_int();
                self.w.text("(~(");
                self.ctx.synth = synth;
                let operand = self.expr(ty, max);
                self.w.text("))");
                let value = operand.value.map(|v| bit_not_int(v, int));
                Info {
                    value,
                    ..Info::folding(&[operand], 0, true)
                }
            }
            Rule::Arithmetic => self.arithmetic(ty, synth),
            Rule::Bitwise => self.bitwise(ty, synth),
            Rule::Shift => self.shift(ty, synth),
            Rule::BitCount => self.bit_count(),
            Rule::Logic => {
                self.w.text("(");
                let lhs = self.expr(&Ty::Bool, 0);
                self.one_of(&[" && ", " || "]);
                let rhs = self.conditionally(|g| g.expr(&Ty::Bool, 0));
                self.w.text(")");
                Info::folding(&[lhs, rhs], 0, true)
            }
            Rule::Equal => self.equal(),
            Rule::Order => self.order(),
            Rule::Convert => self.convert(ty),
            Rule::Wrapping => self.wrapping_convert(ty),
            Rule::Fallible => self.fallible(ty),
            Rule::Math => self.math(ty),
            Rule::CheckedMath => self.checked_math(ty),
            Rule::ToBits => self.gen_to_bits(ty),
            Rule::FromBits => self.gen_from_bits(ty),
            Rule::ToBytes => self.gen_to_bytes(max),
            Rule::FromBytes => self.gen_from_bytes(ty),
            Rule::Classify => {
                let float = self.pick_float();
                self.w.text("(");
                self.ctx.synth = true;
                let operand = self.expr(&Ty::Float(float), 0);
                let method = CLASSIFY[self.pick(CLASSIFY.len())];
                self.w.text(&format!(").{method}()"));
                Info::of(&[operand], 0, true)
            }
            Rule::Concat => {
                self.w.text("(");
                let lhs = self.expr(&Ty::String, max);
                self.w.text(" + ");
                let rhs = self.expr(&Ty::String, max - lhs.size);
                self.w.text(")");
                Info::folding(&[lhs, rhs], lhs.size + rhs.size, true)
            }
            Rule::Interpolate => self.interpolate(max),
            Rule::ReadLine => {
                self.w.text("(read_line() ?? ");
                let default = self.conditionally(|g| g.expr(&Ty::String, max));
                self.w.text(")");
                Info::of(&[default], default.size.max(LINE), false)
            }
            Rule::Call => self.call(ty, max),
            Rule::Generic => self.gcall(ty, max),
            Rule::If => self.if_expr(ty, max, synth),
            Rule::Block => {
                self.w.text("(");
                let info = self.value_block(ty, max, synth);
                self.w.text(")");
                info
            }
            Rule::Loop => self.loop_value(ty, max, synth),
            Rule::Wrap => self.wrap(ty, max),
            Rule::Raw => self.raw(ty),
            Rule::Coalesce => self.coalesce(ty, max),
            Rule::Fill => self.fill(ty, max, synth),
            Rule::Split => self.split(ty, max),
            Rule::Len => self.len(),
            Rule::Sum => self.sum(ty),
            Rule::Contains => self.contains(),
            Rule::FromChars => {
                self.w.text("string(");
                let chars = self.expr(&Ty::Array(Box::new(Ty::Char)), max);
                self.w.text(")");
                Info::of(&[chars], chars.size, true)
            }
            Rule::Index => self.index(ty, max),
            Rule::Slice => self.slice(ty, max),
            Rule::StrSlice => self.substring(max),
            Rule::Element => self.element(ty, max),
            Rule::SafeElement => self.safe_element(ty, max),
            Rule::Field => self.field(ty, max, false),
            Rule::SafeField => self.field(ty, max, true),
            Rule::SafeMethod => self.safe_method(ty, max),
            Rule::Match => self.match_expr(ty, max, synth),
            Rule::Is => self.is_expr(),
        }
    }

    /// `((o).g)` of a field of type `ty`, or if `safe`, `((o)?.g)` of one of the type
    /// `safe_member` says. The holder is a class or a struct.
    fn field(&mut self, ty: &Ty, max: u64, safe: bool) -> Info {
        let wanted = if safe { safe_member(ty) } else { ty };
        let fields = self.fields(wanted, max);
        let (holder, field) = fields[self.pick(fields.len())].clone();
        let (name, cap) = {
            let field = &self.scope.fields_of(&holder)[field];
            (field.name.clone(), field.cap)
        };
        self.w.text("((");
        let receiver = self.receiver(&holder, safe);
        self.w
            .text(&format!("){}{name})", if safe { "?." } else { "." }));
        // A field may be `mut`, and an assignment between here and a `let` moved before this
        // statement would change it (decision 2).
        Info::of(&[receiver], cap, false)
    }

    /// `((o)?.m(depth, args))` of a method that returns the type `safe_member` says of `ty`.
    fn safe_method(&mut self, ty: &Ty, max: u64) -> Info {
        let methods: Vec<usize> = self
            .callees(safe_member(ty), max)
            .into_iter()
            .filter(|&f| self.method(f))
            .collect();
        let method = methods[self.pick(methods.len())];
        self.invoke(method, true)
    }

    /// The fields of a type `ty` within `max`: each one's holder, a struct, and its
    /// index there.
    fn fields(&self, ty: &Ty, max: u64) -> Vec<(Ty, usize)> {
        (0..self.scope.structs.len())
            .map(|s| self.scope.struct_ty(s))
            .flat_map(|holder| {
                let fields = self.scope.fields_of(&holder);
                (0..fields.len())
                    .filter(|&f| fields[f].ty == *ty && fields[f].cap <= max)
                    .map(|f| (holder.clone(), f))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// A value of the class or struct `holder`, or an optional one if `safe`: what a `.` or a
    /// `?.` reads.
    fn receiver(&mut self, holder: &Ty, safe: bool) -> Info {
        let size = holder.floor();
        if safe {
            self.ctx.synth = true;
            self.expr(&Ty::Optional(Box::new(holder.clone())), size)
        } else {
            self.expr(holder, size)
        }
    }

    /// Whether the function `f` is a method.
    fn method(&self, f: usize) -> bool {
        self.scope.funcs[f].owner.is_some()
    }

    /// `K(g: a, h: b)` of a class or `S(g: a, h: b)` of a struct: every field, each within its
    /// cap. An instance of a generic class or struct is `G<n><A>(g: a)`. It is `G<n>(g: a)` as
    /// often as its fields name every type parameter, where each field is of its own type
    /// (`Gen::expr`).
    pub(crate) fn object(&mut self, ty: &Ty) -> Info {
        self.object_in(ty, false)
    }

    /// `object`, where `nested` says that it is built inside the box of a pair of structs.
    /// They hold each other (`Gen::struct_pair`). The box holds an `A` now and then, whose own `B`
    /// is built here too, with a box of `None`.
    fn object_in(&mut self, ty: &Ty, nested: bool) -> Info {
        let size = ty.floor();
        let cycle = match ty {
            Ty::Struct { id, .. } => self.scope.structs[*id]
                .cycle
                .as_ref()
                .map(|c| (c.partner, c.link)),
            _ => None,
        };
        let fields = self.scope.fields_of(ty).to_vec();
        // A field of its own type holds at least what `Ty::least` says.
        let fits = fields.iter().all(|field| field.ty.least() <= field.cap);
        let infer = fits && self.scope.inferable(ty) && self.pick(2) == 0;
        let plain = self.plain_owner(Some(ty));
        let name = if infer { ty.bare() } else { ty.to_string() };
        // An alias of the class builds it as the class does, with the alias's fixed arguments.
        let name = if infer {
            name
        } else {
            self.constructor(ty, name)
        };
        self.w.text(&format!("{name}("));
        let mut parts = Vec::new();
        for (
            f,
            Field {
                name,
                ty: field,
                cap,
                ..
            },
        ) in fields.iter().enumerate()
        {
            if f > 0 {
                self.w.text(", ");
            }
            self.w.text(&format!("{name}: "));
            self.ctx.synth = infer;
            if let Some((partner, link)) = cycle {
                let partner = self.scope.struct_ty(partner);
                if link == Some(f) {
                    let filled = !nested && *cap > 0 && self.pick(2) == 0;
                    parts.push(if filled {
                        self.object_in(&partner, true)
                    } else {
                        self.none(&partner)
                    });
                    continue;
                }
                if nested && link.is_none() && f == 0 {
                    parts.push(self.object_in(&partner, true));
                    continue;
                }
            }
            parts.push(if infer || !plain {
                self.expr(field, *cap)
            } else {
                self.declared(field, *cap)
            });
        }
        self.w.text(")");
        Info::of(&parts, size, true)
    }

    /// `E.V`, `E.V(a, b)` or `E.V(l: a, m: b)` within `max`, of any variant but `except`. A
    /// variant that holds the enum itself comes only while fuel lasts, so a value ends.
    pub(crate) fn variant(&mut self, ty: &Ty, max: u64, except: Option<usize>) -> Info {
        let id = ty.expect_enum();
        let fitting = |g: &Self, recursive: bool| -> Vec<usize> {
            let variants = &g.scope.enums[id].variants;
            (0..variants.len())
                .filter(|&v| {
                    let floor: u64 = variants[v].fields.iter().map(Ty::floor).sum();
                    Some(v) != except && floor < max && variants[v].recursive == recursive
                })
                .collect()
        };
        let mut variants = fitting(self, false);
        let recursive = fitting(self, true);
        if !recursive.is_empty() && self.nesting < MAX_NESTING && self.spend(1) {
            variants.extend(recursive);
        }
        let v = variants[self.pick(variants.len())];
        let (name, fields, labels, inferable) = {
            let variant = &self.scope.enums[id].variants[v];
            (
                variant.name.clone(),
                variant.fields.clone(),
                variant.labels.clone(),
                variant.inferable,
            )
        };
        // Where the fields name every type parameter of a generic enum, the type arguments may
        // be left out; each field is then of its own type (`Gen::expr`).
        let fits = fields.iter().map(Ty::least).fold(0, u64::saturating_add) < max;
        let infer = inferable && fits && self.pick(2) == 0;
        let enum_name = if infer { ty.bare() } else { ty.to_string() };
        let enum_name = if infer {
            enum_name
        } else {
            self.constructor(ty, enum_name)
        };
        // `Ok(..)` and `Err(..)` take their `Result` from the type that the `let` writes.
        let is_result = matches!(ty, Ty::Enum { applied: Some(a), .. } if a.generic == RESULT);
        let bare = std::mem::take(&mut self.ctx.bare);
        if is_result && bare && self.pick(2) == 0 {
            self.w.text(&name);
        } else if !is_result && bare && self.mut_pick(8) == 0 {
            self.w.text(&format!(".{name}"));
        } else {
            self.w.text(&format!("{enum_name}.{name}"));
        }
        if fields.is_empty() {
            return Info::leaf(1);
        }
        self.w.text("(");
        let mut left = max - 1;
        let mut parts = Vec::new();
        for (f, field) in fields.iter().enumerate() {
            if f > 0 {
                self.w.text(", ");
            }
            if let Some(label) = labels.get(f) {
                self.w.text(&format!("{label}: "));
            }
            let later: u64 = fields[f + 1..]
                .iter()
                .map(|ty| if infer { ty.least() } else { ty.floor() })
                .sum();
            self.ctx.synth = infer;
            let part = self.expr(field, left - later);
            left -= part.size;
            parts.push(part);
        }
        self.w.text(")");
        Info::of(&parts, max - left, true)
    }

    /// `((s).len())` of a `string` or `((a).len())` of an array. On a turn by count, with an array
    /// local in scope, the array is a range of that local. The program may then use the local
    /// again, so the range reads it in place.
    fn len(&mut self) -> Info {
        self.w.text("((");
        if !self.ctx.one_line
            && self.nesting < MAX_NESTING
            && self.blocks < MAX_BLOCKS
            && self.expressions.is_multiple_of(SLICE_LEN_EVERY)
        {
            let arrays: Vec<usize> = (0..self.scope.vars.len())
                .filter(|&v| matches!(self.scope.vars[v].ty, Ty::Array(_)))
                .collect();
            if !arrays.is_empty() {
                let pick = self.pick(arrays.len());
                let var = &self.scope.vars[arrays[pick]];
                let (name, size) = (var.name.clone(), var.size);
                let receiver = self.local_slice(&name, size);
                self.w.text(").len())");
                return Info::of(&[receiver], 0, true);
            }
        }
        self.ctx.synth = true;
        let receiver = if self.pick(2) == 0 {
            self.expr(&Ty::String, MAX_SIZE)
        } else {
            let element = self.bare_type();
            self.expr(&Ty::Array(Box::new(element)), MAX_SIZE)
        };
        self.w.text(").len())");
        Info::of(&[receiver], 0, true)
    }

    /// `((a).sum())` of an array of `ty`.
    fn sum(&mut self, ty: &Ty) -> Info {
        self.w.text("((");
        self.ctx.synth = true;
        let receiver = self.expr(&Ty::Array(Box::new(ty.clone())), MAX_SIZE);
        self.w.text(").sum())");
        // No `Iterable` method is pure (user `next` can have side effects).
        Info::of(&[receiver], 0, false)
    }

    /// `((a).contains(v))`.
    fn contains(&mut self) -> Info {
        let element = self.eq_type();
        self.w.text("((");
        self.ctx.synth = true;
        let receiver = self.expr(&Ty::Array(Box::new(element.clone())), MAX_SIZE);
        self.w.text(").contains(");
        let value = self.expr(&element, MAX_SIZE);
        self.w.text("))");
        // A call of the prelude's `contains`, which runs the element's `eq`: not pure for every
        // type (see `pure_prelude_names`).
        Info::of(&[receiver, value], 0, false)
    }

    /// `[a, b, ...]`, of one element at least if `synth`, each one of its own type then.
    pub(crate) fn array_literal(&mut self, element: &Ty, max: u64, synth: bool) -> Info {
        self.array_literal_with(element, max, synth, None)
    }

    /// `array_literal` placing `open` as one of its elements.
    pub(crate) fn array_literal_open(
        &mut self,
        element: &Ty,
        max: u64,
        synth: bool,
        open: super::OpenLocal,
    ) -> Info {
        debug_assert_eq!(
            open.ty, *element,
            "open array local should match element type"
        );
        self.array_literal_with(element, max, synth, Some(open))
    }

    fn array_literal_with(
        &mut self,
        element: &Ty,
        max: u64,
        synth: bool,
        mut open: Option<super::OpenLocal>,
    ) -> Info {
        if *element == Ty::Int(IntType::U8) && open.is_none() && self.pick(3) == 0 {
            return self.byte_string_literal(max, synth);
        }
        let least = if synth {
            element.least()
        } else {
            element.floor()
        };
        let most = (max / (1 + least)).min(4);
        let min_len = if open.is_some() { 2 } else { u64::from(synth) };
        let len = min_len + self.upto(most - min_len);
        let open_at = open.as_ref().map(|_| self.upto(len - 1));
        let open_size = open.as_ref().map_or(0, |o| o.info.size);
        self.w.text("[");
        let each = (max.saturating_sub(len + open_size))
            .checked_div(len - u64::from(open.is_some()))
            .unwrap_or(0);
        let mut parts = Vec::new();
        for i in 0..len {
            if i > 0 {
                self.w.text(", ");
            }
            if open_at == Some(i) {
                let open = open
                    .take()
                    .expect("open array element should consume open local once");
                self.w.text(&open.name);
                parts.push(open.info);
            } else {
                self.ctx.synth = synth || open_at.is_some();
                parts.push(self.expr(element, each));
            }
        }
        self.w.text("]");
        let elements: u64 = parts.iter().map(|part| part.size).sum();
        Info {
            len,
            ..Info::of(&parts, len + elements, true)
        }
    }

    /// `[v; n]`, with a literal `n` of at most `MAX_BOUND`, so a `for` may run over it.
    pub(crate) fn fill(&mut self, ty: &Ty, max: u64, synth: bool) -> Info {
        let element = ty.expect_array();
        let least = if synth {
            element.least()
        } else {
            element.floor()
        };
        let len = self.upto((max / (1 + least)).min(MAX_BOUND));
        self.w.text("[");
        self.ctx.synth = synth;
        let value = self.expr(element, (max - len).checked_div(len).unwrap_or(max));
        self.w.text(&format!("; {len}]"));
        Info {
            len,
            ..Info::of(&[value], array_size(len, value.size), true)
        }
    }

    /// A `None` of an optional of `payload`. `Option<T>.None` writes its type, and the others take
    /// it from their context.
    fn none(&mut self, payload: &Ty) -> Info {
        match self.pick(3) {
            0 => self.w.text("None"),
            1 => self.w.text("Option.None"),
            _ => self.w.text(&format!("Option<{payload}>.None")),
        }
        Info::leaf(0)
    }

    /// Writes an open expression whose type is inferred from later uses, for `ty` when one
    /// exists. Optionals use `None` or `Option.None`, and arrays use `[]` or an open fill.
    /// Integers (`u8`, `i64`) use a `u8`-range literal, and floats use an exact literal.
    pub(crate) fn open_value(&mut self, ty: &Ty, max: u64) -> Option<Info> {
        match ty {
            Ty::Optional(_) => {
                let text = if self.pick(2) == 0 {
                    "None"
                } else {
                    "Option.None"
                };
                self.w.text(text);
                Some(Info::leaf(0))
            }
            Ty::Array(element) => {
                if matches!(&**element, Ty::Optional(_) | Ty::Int(_)) && self.pick(3) == 0 {
                    let len = self.upto(max.min(MAX_BOUND));
                    self.w.text("[");
                    let val_info = match &**element {
                        Ty::Optional(_) => {
                            self.w.text("None");
                            Info::leaf(0)
                        }
                        Ty::Int(int) if int.is_signed() => {
                            let n = self.int(0, 127);
                            self.w.text(&n.to_string());
                            Info::literal(0, Some(i128::from(n)))
                        }
                        _ => {
                            let (text, value) = self.u8_literal();
                            self.w.text(&text);
                            Info::literal(0, Some(value))
                        }
                    };
                    self.w.text(&format!("; {len}]"));
                    Some(Info {
                        len,
                        ..Info::of(&[val_info], array_size(len, 0), true)
                    })
                } else {
                    self.w.text("[]");
                    Some(Info::leaf(0))
                }
            }
            Ty::Int(int) => {
                let (text, value) = if int.is_signed() {
                    let n = self.int(0, 127);
                    (n.to_string(), i128::from(n))
                } else {
                    self.u8_literal()
                };
                self.w.text(&text);
                Some(Info::literal(0, Some(value)))
            }
            Ty::Float(_) => {
                let text = ["0.25", "0.5", "1.5", "2.5"][self.cu.choose_index(4).unwrap_or(1)];
                self.w.text(text);
                Some(Info::literal(0, None))
            }
            _ => None,
        }
    }

    /// Writes a small integer literal in `0..=11` so addition or multiplication with any integer
    /// width stays within range.
    pub(crate) fn open_int_small(&mut self) -> Info {
        let value = self.int(0, 11);
        self.w.text(&value.to_string());
        Info::literal(0, Some(i128::from(value)))
    }

    /// A literal pattern for `ty` (`i64`, `bool`, `char`, or `string`).
    pub(crate) fn open_match_literal(&mut self, ty: &Ty) -> String {
        match ty {
            Ty::Int(IntType::I64) => self.int(-3, 9).to_string(),
            Ty::Bool => if self.pick(2) == 0 { "true" } else { "false" }.to_string(),
            Ty::Char => CHARS[self.pick(CHARS.len())].0.to_string(),
            Ty::String => WORDS[self.pick(WORDS.len())].to_string(),
            _ => unreachable!(
                "`open_match_literal` should only receive scalar literal pattern types"
            ),
        }
    }

    /// `(if c { v } else { None })`, an optional of its own type.
    fn maybe(&mut self, payload: &Ty, max: u64) -> Info {
        self.w.text("(if ");
        let cond = self.expr(&Ty::Bool, 0);
        self.w.text(" { ");
        self.ctx.synth = true;
        let value = self.conditionally(|g| g.expr(payload, max));
        self.w.text(" } else { None })");
        Info::of(&[cond, value], value.size, true)
    }

    /// `read_line()` or a fallible conversion of `CONVERSIONS` as the optional it gives.
    fn raw(&mut self, ty: &Ty) -> Info {
        let payload = ty.expect_optional();
        if *payload == Ty::String {
            self.w.text("read_line()");
            return Info::of(&[], LINE, false);
        }
        let sources = fallible_sources(payload);
        let source = sources[self.pick(sources.len())].clone();
        self.w.text(&format!("{payload}("));
        if matches!(source, Ty::Int(_)) {
            self.w.text("0 + ");
        }
        self.ctx.synth = true;
        let operand = self.expr(&source, 0);
        self.w.text(")");
        Info::of(&[operand], 0, true)
    }

    /// `(a ?? b)`: of a `T?` `a` and a `T` `b` for a `T`, of two `T?` for a `T?`, or of a
    /// named `T??` `a` and a `T?` `b` for a `T?`: `??` takes one layer off. Now and then, for a
    /// `ty` that is no optional, `b` is a `return`, `break` or `continue`, where one can go.
    pub(crate) fn coalesce(&mut self, ty: &Ty, max: u64) -> Info {
        if self.ctx.leaves && !matches!(ty, Ty::Optional(_)) && self.can_jump() && self.pick(4) == 0
        {
            self.w.text("(");
            self.ctx.synth = true;
            let lhs = self.expr(&Ty::Optional(Box::new(ty.clone())), max);
            self.w.text(" ?? ");
            self.conditionally(Self::jump_operand);
            self.w.text(")");
            return Info::of(&[lhs], lhs.size, false);
        }
        let result_vars: Vec<usize> = (0..self.scope.vars.len())
            .filter(|&v| {
                matches!(
                    &self.scope.vars[v].ty,
                    Ty::Enum { applied: Some(a), .. }
                        if a.generic == RESULT && a.args[0] == *ty
                ) && self.scope.vars[v].size <= max
            })
            .collect();
        if !result_vars.is_empty() && self.pick(2) == 0 {
            let v = result_vars[self.pick(result_vars.len())];
            let (name, lhs_size) = (self.scope.vars[v].name.clone(), self.scope.vars[v].size);
            self.w.text("(");
            let start = self.here();
            self.w.text(&name);
            let end = self.here();
            self.record(Kind::Local, start..end, start);
            self.w.text(" ?? ");
            self.ctx.synth = false;
            let rhs = self.conditionally(|g| g.expr(ty, max));
            self.w.text(")");
            return Info::of(&[Info::leaf(lhs_size), rhs], lhs_size.max(rhs.size), true);
        }
        let optional = match ty {
            Ty::Optional(_) => ty.clone(),
            _ => Ty::Optional(Box::new(ty.clone())),
        };
        let nested = Ty::Optional(Box::new(ty.clone()));
        let named = optional == *ty && self.has_name(&nested, max);
        self.w.text("(");
        let lhs = if named {
            self.name(&nested, max)
        } else {
            self.ctx.synth = true;
            self.expr(&optional, max)
        };
        self.w.text(" ?? ");
        // The `T?` the right side gives must be one: a `T` there would make the result a `T`.
        // After a `T??`, the right side has the `T?` it gives as its expected type.
        self.ctx.synth = optional == *ty && !named;
        let rhs = self.conditionally(|g| g.expr(ty, max));
        self.w.text(")");
        Info::of(&[lhs, rhs], lhs.size.max(rhs.size), true)
    }

    /// `(open ?? rhs)`, coalescing an optional open local with a self-typed fallback.
    pub(crate) fn coalesce_open(&mut self, ty: &Ty, max: u64, open: &super::OpenLocal) -> Info {
        debug_assert_eq!(
            open.ty,
            Ty::Optional(Box::new(ty.clone())),
            "open coalesce local should be an optional of the fallback type"
        );
        self.w.text("(");
        self.w.text(&open.name);
        self.w.text(" ?? ");
        self.ctx.synth = true;
        let rhs = self.conditionally(|g| g.expr(ty, max));
        self.w.text(")");
        Info::of(&[open.info, rhs], open.info.size.max(rhs.size), true)
    }

    /// `chars`, `bytes`, `words` or `lines` of a `string`, as the array's element wants.
    fn split(&mut self, ty: &Ty, max: u64) -> Info {
        let element = ty.expect_array();
        // A char is at most 4 bytes, the words of `n` chars at most `n + 1`, and the lines of `n`
        // chars at most `n`.
        let (method, chars) = match *element {
            Ty::Char => ("chars", max),
            Ty::Int(IntType::U8) => ("bytes", max / 4),
            _ if self.pick(2) == 0 => ("lines", max),
            _ => ("words", max - 1),
        };
        self.w.text("((");
        let receiver = self.expr(&Ty::String, chars);
        self.w.text(&format!(").{method}())"));
        let size = match *element {
            Ty::Char => receiver.size,
            Ty::Int(IntType::U8) => 4 * receiver.size,
            _ if method == "lines" => receiver.size,
            _ => receiver.size + 1,
        };
        Info::of(&[receiver], size, true)
    }

    /// `(v[i])` of an array local whose elements are `ty`s of at most `max`, with `i` below
    /// its length.
    fn element(&mut self, ty: &Ty, max: u64) -> Info {
        let vars: Vec<usize> = (0..self.scope.vars.len())
            .filter(|&v| indexable(&self.scope.vars[v], ty, max))
            .collect();
        let pick = self.pick(vars.len());
        let var = &self.scope.vars[vars[pick]];
        let (name, len, elem) = (var.name.clone(), var.len, var.elem);
        let at = self.upto(len - 1);
        self.w.text(&format!("({name}[{at}])"));
        Info::of(&[], elem, false)
    }

    /// `(v.first() ?? d)`, `(v.last() ?? d)` or `(v.get(i) ?? d)` of an array local `v` whose
    /// elements are `ty`s of at most `max`, with `i` from `-1` through `len + 1`: `get`
    /// gives `None` where an index would panic, and `d` is the value then.
    fn safe_element(&mut self, ty: &Ty, max: u64) -> Info {
        let vars: Vec<usize> = (0..self.scope.vars.len())
            .filter(|&v| holds(&self.scope.vars[v], ty, max))
            .collect();
        let pick = self.pick(vars.len());
        let var = &self.scope.vars[vars[pick]];
        let (name, len, elem) = (var.name.clone(), var.len, var.elem);
        let call = match self.pick(3) {
            0 => "first()".to_string(),
            1 => "last()".to_string(),
            _ => format!("get({})", self.upto(len + 2).cast_signed() - 1),
        };
        self.w.text(&format!("({name}.{call} ?? "));
        let default = self.conditionally(|g| g.expr(ty, max));
        self.w.text(")");
        Info::of(&[default], default.size.max(elem), false)
    }

    /// `xs[a..b]` of an array local `xs` of type `ty`, or of a block's own local `b` that an array
    /// literal gives when `ty` has no local or by chance, in one of the five forms of range, with
    /// `a = i % (xs.len() + 1)` and `b = a + j % (xs.len() - a + 1)` for non-negative literals
    /// `i` and `j`: so `0 <= a <= b <= xs.len()` for any length. `..=b - 1` and `a..=b - 1` are
    /// the `..=` forms; `a..=a - 1` is an empty range in bounds. A block binds `a`.
    fn slice(&mut self, ty: &Ty, max: u64) -> Info {
        let element = ty.expect_array();
        let vars: Vec<usize> = (0..self.scope.vars.len())
            .filter(|&v| self.scope.vars[v].ty == *ty && self.scope.vars[v].size <= max)
            .collect();
        if !vars.is_empty() && self.pick(2) == 0 {
            let pick = self.pick(vars.len());
            let var = &self.scope.vars[vars[pick]];
            let (name, size) = (var.name.clone(), var.size);
            return self.local_slice(&name, size);
        }
        self.w.text("({ ");
        self.blocks += 1;
        // The type is written, as an empty literal has none of its own.
        self.w.text(&format!("let b: {ty} = "));
        let literal = self.array_literal(element, max, false);
        self.w.text("; ");
        self.close_slice("b");
        // It reads elements of `b`, so it is not pure (decision 2).
        Info::of(&[literal], literal.size, false)
    }

    /// `({ let a = ...; name[range] })` of the array local `name`, whose value has `size`.
    fn local_slice(&mut self, name: &str, size: u64) -> Info {
        self.w.text("({ ");
        self.blocks += 1;
        self.close_slice(name);
        // It reads a local that a write may change.
        Info::of(&[Info::leaf(size)], size, false)
    }

    /// The end of a block that slices `name`: its binding of `a`, the range, and the closing.
    fn close_slice(&mut self, name: &str) {
        let (bind, range) = self.bounded_range(name);
        self.w.text(&format!("{bind}{name}[{range}] }})"));
        self.blocks -= 1;
    }

    /// `let a = i % (name.len() + 1); ` and a range over `name` in one of the five forms, with
    /// `b = a + j % (name.len() - a + 1)` for non-negative literals `i` and `j`: so
    /// `0 <= a <= b <= name.len()` for any length. `..=b - 1` and `a..=b - 1` are the `..=` forms;
    /// `a..=a - 1` is an empty range in bounds.
    fn bounded_range(&mut self, name: &str) -> (String, String) {
        let (i, j) = (self.offset(), self.offset());
        let end = format!("a + {j} % ({name}.len() - a + 1)");
        let range = match self.pick(5) {
            0 => format!("a..{end}"),
            1 => format!("a..={end} - 1"),
            2 => "a..".to_string(),
            3 => format!("..{end}"),
            _ => format!("..={end} - 1"),
        };
        (format!("let a = {i} % ({name}.len() + 1); "), range)
    }

    /// A substring in bounds, in a block: `s.get(r) ?? ""` of a string local `s`, or of a string
    /// `t` that the block binds, which gives `""` where a bound cuts a character; or `t[r]` of an
    /// ASCII literal `t` that the block binds, which no bound can cut. The range is that of
    /// `bounded_range`.
    fn substring(&mut self, max: u64) -> Info {
        let vars: Vec<usize> = (0..self.scope.vars.len())
            .filter(|&v| self.scope.vars[v].ty == Ty::String && self.scope.vars[v].size <= max)
            .collect();
        self.w.text("({ ");
        self.blocks += 1;
        let form = if vars.is_empty() {
            1 + self.pick(2)
        } else {
            self.pick(3)
        };
        let info = match form {
            0 => {
                let pick = self.pick(vars.len());
                let var = &self.scope.vars[vars[pick]];
                let (name, size) = (var.name.clone(), var.size);
                let (bind, range) = self.bounded_range(&name);
                self.w
                    .text(&format!("{bind}{name}.get({range}) ?? \"\" }})"));
                Info::leaf(size)
            }
            1 => {
                self.w.text("let t = ");
                let base = self.expr(&Ty::String, max);
                self.w.text("; ");
                let (bind, range) = self.bounded_range("t");
                self.w.text(&format!("{bind}t.get({range}) ?? \"\" }})"));
                base
            }
            _ => {
                let len = self.upto(max.min(8));
                // The first six of `STRING_CHARS` are one byte each.
                let text = self.string_text(len, ASCII_CHARS);
                self.w.text(&format!("let t = \"{text}\"; "));
                let (bind, range) = self.bounded_range("t");
                self.w.text(&format!("{bind}t[{range}] }})"));
                Info::literal(len, None)
            }
        };
        self.blocks -= 1;
        // It reads a local that a write may change.
        Info::of(&[info], info.size, false)
    }

    /// A non-negative `i64` literal: small, or the largest.
    fn offset(&mut self) -> String {
        match self.pick(8) {
            0 => i64::MAX.to_string(),
            _ => self.upto(99).to_string(),
        }
    }

    /// `([a, b, ...][i])` of a literal, with `i` in bounds.
    fn index(&mut self, ty: &Ty, max: u64) -> Info {
        // Its elements, of one at least, hold `max` between them at most if they have a size.
        let most = if ty.sized() {
            MAX_SIZE.min(max + 1)
        } else {
            MAX_SIZE
        };
        self.w.text("(");
        let array = self.array_literal(ty, most, true);
        let at = self.upto(array.len - 1);
        self.w.text(&format!("[{at}])"));
        Info::of(&[array], array.size - array.len, false)
    }

    /// Runs `write` where the code may not run (decision 2).
    pub(crate) fn conditionally<T>(&mut self, write: impl FnOnce(&mut Self) -> T) -> T {
        self.scope.conditional += 1;
        let result = write(self);
        self.scope.conditional -= 1;
        result
    }

    /// A value type, the smallest first.
    ///
    /// Keeps `i64` in slot 0 and shares slot 1 across the seven other active integer widths so
    /// non-integer types keep their share of draws.
    pub(crate) fn value_type(&mut self) -> Ty {
        let slot = self.pick(6);
        self.pick_value_slot(slot)
    }

    /// Picks `f32` or `f64` from `cu` so float-width selection does not shift `u`.
    pub(crate) fn pick_float(&mut self) -> FloatType {
        if self.cu.choose_index(2).unwrap_or(1) == 0 {
            FloatType::F32
        } else {
            FloatType::F64
        }
    }

    fn pick_value_slot(&mut self, slot: usize) -> Ty {
        const OTHER_INTS: &[IntType] = &[
            IntType::U8,
            IntType::I8,
            IntType::I16,
            IntType::I32,
            IntType::U16,
            IntType::U32,
            IntType::U64,
        ];
        match slot {
            0 => Ty::Int(IntType::I64),
            1 => Ty::Int(OTHER_INTS[self.pick(OTHER_INTS.len())]),
            2 => Ty::Float(self.pick_float()),
            3 => Ty::Bool,
            4 => Ty::Char,
            _ => Ty::String,
        }
    }

    /// A value type, an array or an optional, nested at most twice.
    pub(crate) fn any_type(&mut self) -> Ty {
        self.type_within(2, true)
    }

    /// A type of `any_type` with no optional of an optional in it: one that a value written
    /// with no expected type can have (`Ty::least`).
    pub(crate) fn bare_type(&mut self) -> Ty {
        self.type_within(2, false)
    }

    /// A `bare_type` whose values `==` compares.
    pub(crate) fn eq_type(&mut self) -> Ty {
        self.bare_type()
    }

    /// With `nest`, an optional may be the payload of an optional.
    fn type_within(&mut self, nesting: u32, nest: bool) -> Ty {
        const VALUES: usize = 6;
        // The declared types share one choice, so they take no more of the values' as they grow;
        // so do the instances of generic types, whose number does not crowd out the declared.
        let declared = usize::from(!self.scope.types.is_empty());
        let generic = usize::from(!self.scope.generic_types.is_empty());
        let choice = self.pick(VALUES + declared + generic + if nesting > 0 { 2 } else { 0 });
        if choice < VALUES {
            return self.pick_value_slot(choice);
        }
        if choice < VALUES + declared {
            let pick = self.pick(self.scope.types.len());
            return self.scope.types[pick].clone();
        }
        if choice < VALUES + declared + generic {
            let pick = self.pick(self.scope.generic_types.len());
            return self.scope.generic_types[pick].clone();
        }
        let choice = choice - declared - generic;
        // Arrays of strings, whose elements `+=` may grow, come more often.
        let inner = if choice == VALUES && self.pick(2) == 0 {
            Ty::String
        } else {
            self.type_within(nesting - 1, nest)
        };
        match (choice - VALUES, inner) {
            (0, inner) => Ty::Array(Box::new(inner)),
            (_, Ty::Optional(payload)) if !nest => Ty::Optional(payload),
            (_, inner) => Ty::Optional(Box::new(inner)),
        }
    }

    pub(crate) fn has_name(&self, ty: &Ty, max: u64) -> bool {
        names(&self.scope, ty, max).next().is_some()
    }

    pub(crate) fn name(&mut self, ty: &Ty, max: u64) -> Info {
        let pick = self.pick(names(&self.scope, ty, max).count());
        let (name, info, local) = names(&self.scope, ty, max)
            .nth(pick)
            .expect("the rule should be chosen only when a name fits");
        let start = self.here();
        self.w.text(name);
        let end = self.here();
        if local {
            self.record(Kind::Local, start..end, start);
        }
        info
    }

    /// `expr`, for a place that requires the type `ty`, which a literal of another type breaks.
    /// If `ty` is an integer, `bool`, `char` or `string`, and the value is one literal, this
    /// records the site (the single-mistake check).
    pub(crate) fn declared(&mut self, ty: &Ty, max: u64) -> Info {
        if !matches!(ty, Ty::Int(_) | Ty::Bool | Ty::Char | Ty::String) {
            return self.expr(ty, max);
        }
        let start = self.here();
        self.ctx.last_literal = None;
        let info = self.expr(ty, max);
        let at = start..self.here();
        if self.ctx.last_literal.as_ref() == Some(&at) {
            self.record(Kind::Literal, at, start);
        }
        info
    }

    /// Whether the methods of `owner`, if any, are those of a class or struct that is no instance
    /// of a generic one: the type of a parameter or a field there is written as it is.
    pub(crate) fn plain_owner(&self, owner: Option<&Ty>) -> bool {
        match owner {
            None => true,
            Some(Ty::Struct { id, .. }) => self.scope.structs[*id].applied.is_none(),
            Some(_) => false,
        }
    }

    pub(crate) fn literal(&mut self, ty: &Ty, max: u64) -> Info {
        self.literal_with(ty, max, false)
    }

    fn literal_with(&mut self, ty: &Ty, max: u64, synth: bool) -> Info {
        let start = self.here();
        let (info, bare) = self.written_literal(ty, max, synth);
        if bare {
            self.ctx.last_literal = Some(start..self.here());
        }
        info
    }

    fn written_literal(&mut self, ty: &Ty, max: u64, synth: bool) -> (Info, bool) {
        match ty {
            Ty::Int(int) => {
                if *int == IntType::U8 && self.pick(3) == 2 {
                    let (text, value) = self.byte_literal();
                    self.w.text(&text);
                    return (Info::literal(0, Some(value)), false);
                }
                // `T.min`, `T.max`, and SE-0213 `T(lit)` are self-typed.
                let typed = !self.ctx.bare && (synth && *int != IntType::I64 || self.pick(6) == 5);
                let (text, value) = self.int_literal_for(*int, typed);
                self.w.text(&text);
                (Info::literal(0, Some(value)), !typed)
            }
            Ty::Float(float) => {
                let typed =
                    !self.ctx.bare && *float == FloatType::F32 && (synth || self.pick(6) == 5);
                let text = self.float_literal_for(*float, typed);
                self.w.text(&text);
                (Info::literal(0, None), !typed)
            }
            Ty::Bool => {
                let text = if self.pick(2) == 0 { "false" } else { "true" };
                self.w.text(text);
                (Info::literal(0, None), true)
            }
            Ty::Char => {
                let (text, _) = CHARS[self.pick(CHARS.len())];
                self.w.text(text);
                (Info::literal(0, None), true)
            }
            Ty::String => {
                let len = self.upto(max.min(8));
                let text = self.string_text(len, STRING_CHARS.len());
                if !self.ctx.one_line
                    && !self.ctx.bare
                    && max >= 4
                    && self.cu.choose_index(8).unwrap_or(0) >= 3
                {
                    let safe_len = len.min(max - 3);
                    let safe: String = (0..safe_len)
                        .map(|_| STRING_CHARS[self.cu.choose_index(ASCII_CHARS).unwrap_or(0)])
                        .collect();
                    let (written, actual_len) = match self.cu.choose_index(5).unwrap_or(0) {
                        0 => (format!("r\"{safe}\""), safe_len),
                        1 => (format!("r#\"{safe}\"\"#"), safe_len + 1),
                        2 => {
                            let half = safe_len / 2;
                            let part =
                                &safe[..usize::try_from(half).expect("half should fit in usize")];
                            (
                                format!("\"\"\"\n    {part}\\\n    {part}\n    \"\"\""),
                                half * 2,
                            )
                        }
                        3 => (format!("r\"\"\"\n    {safe}\\n\n    \"\"\""), safe_len + 2),
                        _ => (
                            format!("r#\"\"\"\n    {safe}\"\"\"\n    \"\"\"#"),
                            safe_len + 3,
                        ),
                    };
                    self.w.text(&written);
                    (Info::literal(actual_len, None), true)
                } else {
                    self.w.text(&format!("\"{text}\""));
                    (Info::literal(len, None), true)
                }
            }
            Ty::Struct { .. } => (self.object(ty), false),
            Ty::Enum { .. } => (self.variant(ty, max, None), false),
            Ty::Unit | Ty::Array(_) | Ty::Optional(_) => {
                unreachable!("`Rule::Literal` writes a literal of a scalar only")
            }
        }
    }

    /// An `i64` literal in one of its written forms, a negative one in parentheses, and its
    /// value.
    pub(crate) fn int_literal(&mut self) -> (String, i128) {
        // Arithmetic over a value near either end of `i64` overflows, so those come 4 in 64.
        let form = self.pick(64);
        let (text, value) = match form {
            60 => {
                let n = self.int(100_000, i64::MAX);
                (separated(n), n)
            }
            61 => {
                let n = self.int(0, i64::MAX);
                (format!("{n:#x}"), n)
            }
            62 => ("9223372036854775807".to_string(), i64::MAX),
            63 => ("(-9223372036854775808)".to_string(), i64::MIN),
            _ => match form % 7 {
                0 => {
                    let n = self.int(0, 9);
                    (n.to_string(), n)
                }
                1 => {
                    let n = self.int(0, 1_000);
                    (n.to_string(), n)
                }
                2 => {
                    let n = self.int(1_000, 99_999);
                    (separated(n), n)
                }
                3 => {
                    let n = self.int(0, 4_095);
                    (format!("{n:#x}"), n)
                }
                4 => {
                    let n = self.int(0, 255);
                    (format!("{n:#b}"), n)
                }
                5 => {
                    let n = self.int(0, 4_095);
                    (format!("{n:#o}"), n)
                }
                _ => {
                    let n = self.int(1, 1_000);
                    (format!("(-{n})"), -n)
                }
            },
        };
        (text, i128::from(value))
    }

    /// A `u8` literal in one of its written forms, and its value.
    pub(crate) fn u8_literal(&mut self) -> (String, i128) {
        let n = self.int(0, 255);
        let text = match self.pick(3) {
            0 => n.to_string(),
            1 => format!("{n:#x}"),
            _ => format!("{n:#b}"),
        };
        (text, i128::from(n))
    }

    /// A byte literal (`b'a'` or `b'\xHH'`) of concrete type `u8`, and its value.
    fn byte_literal(&mut self) -> (String, i128) {
        let n = u8::try_from(self.int(0, 255)).expect("0..=255 should fit in u8");
        let text = if n.is_ascii_alphanumeric() && self.pick(2) == 0 {
            format!("b'{}'", n as char)
        } else {
            format!("b'\\x{n:02x}'")
        };
        (text, i128::from(n))
    }

    /// `len` random ASCII characters safe inside byte strings and raw byte strings.
    fn ascii_bytes(&mut self, len: u64) -> String {
        (0..len)
            .map(|_| STRING_CHARS[self.cu.choose_index(ASCII_CHARS).unwrap_or(0)])
            .collect()
    }

    /// A byte string literal (`b"..."`, `br"..."`, or `br#"..."#`) of type `[u8]`.
    fn byte_string_literal(&mut self, max: u64, synth: bool) -> Info {
        let form = if synth && max >= 1 {
            1 + self.pick(3)
        } else if max == 0 {
            0
        } else {
            self.pick(4)
        };
        let (written, actual_len) = match form {
            0 => (String::from("b\"\""), 0),
            1 if max >= 2 => {
                let len = self.upto((max - 2).min(6));
                let ascii = self.ascii_bytes(len);
                (format!("b\"{ascii}\\x00\\xff\""), len + 2)
            }
            2 if max >= 2 => {
                let len = self.upto((max - 2).min(6));
                let ascii = self.ascii_bytes(len);
                (format!("br\"{ascii}\\n\""), len + 2)
            }
            _ => {
                let len = self.upto(max.saturating_sub(1).min(6));
                let ascii = self.ascii_bytes(len);
                (format!("br#\"{ascii}\"\"#"), len + 1)
            }
        };
        self.w.text(&written);
        Info {
            len: actual_len,
            ..Info::leaf(actual_len)
        }
    }

    /// A literal of integer width `int`, optionally wrapped as SE-0213 `T(lit)` or `T.min`/`T.max`.
    pub(crate) fn int_literal_for(&mut self, int: IntType, typed: bool) -> (String, i128) {
        if typed {
            match self.pick(6) {
                4 => return (format!("{}.min", int.name()), int.min()),
                5 => return (format!("{}.max", int.name()), int.max()),
                _ => {}
            }
        }
        let (text, value) = match int {
            IntType::I64 => self.int_literal(),
            IntType::U8 => self.u8_literal(),
            IntType::I8 | IntType::I16 | IntType::I32 => {
                let n = self.int_in_i128(int.min(), int.max());
                let text = if n < 0 {
                    format!("(-{})", n.unsigned_abs())
                } else {
                    match self.pick(4) {
                        0 => n.to_string(),
                        1 => format!("{n:#x}"),
                        2 => format!("{n:#b}"),
                        _ => format!("{n:#o}"),
                    }
                };
                (text, n)
            }
            IntType::U16 | IntType::U32 | IntType::U64 => {
                let n = self.int_in_i128(0, int.max());
                let text = match self.pick(4) {
                    0 => n.to_string(),
                    1 => format!("{n:#x}"),
                    2 => format!("{n:#b}"),
                    _ => format!("{n:#o}"),
                };
                (text, n)
            }
        };
        if !typed {
            return (text, value);
        }
        // Drop outer parens on negative literals so typed literals write `i8(-5)`, not `i8((-5))`.
        let inner = text
            .strip_prefix('(')
            .and_then(|s| s.strip_suffix(')'))
            .unwrap_or(&text);
        (format!("{}({inner})", int.name()), value)
    }

    fn int_in_i128(&mut self, lo: i128, hi: i128) -> i128 {
        match self.pick(4) {
            0 => 0,
            1 if lo < 0 => lo,
            1 => hi,
            2 if lo < 0 => self.u.int_in_range(lo.max(-100)..=hi.min(100)).unwrap_or(0),
            _ => self.u.int_in_range(lo..=hi).unwrap_or(0),
        }
    }

    /// A literal of `float` in one of its written forms, or one of its constants. When `typed` is
    /// true, literal forms are wrapped as SE-0213 `f32(lit)` or `f64(lit)`.
    pub(crate) fn float_literal_for(&mut self, float: FloatType, typed: bool) -> String {
        const CONSTANTS: &[&str] = &[
            "pi",
            "tau",
            "e",
            "infinity",
            "nan",
            "max",
            "min_positive",
            "epsilon",
        ];
        let text = match self.pick(8) {
            0 => "0.0".to_string(),
            1 => format!("{}.{}", self.int(0, 100), self.int(0, 99)),
            2 => {
                let exp = match float {
                    FloatType::F32 => self.int(-37, 37),
                    FloatType::F64 => self.int(-300, 300),
                };
                format!("{}e{exp}", self.int(1, 9))
            }
            3 => format!("{}.{}e+{}", self.int(0, 9), self.int(0, 9), self.int(0, 20)),
            4 => format!(
                "{}.{}",
                separated(self.int(1_000, 1_000_000)),
                self.int(0, 9)
            ),
            5 => match float {
                FloatType::F32 => ["3.4028235e38", "1.4e-45", "1.1754944e-38"][self.pick(3)],
                FloatType::F64 => [
                    "1.7976931348623157e308",
                    "5e-324",
                    "2.2250738585072014e-308",
                ][self.pick(3)],
            }
            .to_string(),
            6 => format!("(-{}.{})", self.int(0, 100), self.int(0, 9)),
            _ => {
                return format!("{}.{}", float.name(), CONSTANTS[self.pick(CONSTANTS.len())]);
            }
        };
        if !typed {
            return text;
        }
        // Drop outer parens on negative literals so typed literals write `f32(-1.5)`.
        let inner = text
            .strip_prefix('(')
            .and_then(|s| s.strip_suffix(')'))
            .unwrap_or(&text);
        format!("{}({inner})", float.name())
    }

    /// The text of a string literal of `len` chars, each one of the first `chars` of
    /// `STRING_CHARS`.
    pub(crate) fn string_text(&mut self, len: u64, chars: usize) -> String {
        (0..len).map(|_| STRING_CHARS[self.pick(chars)]).collect()
    }

    /// A panic message: a literal without a line break.
    pub(crate) fn message(&mut self) -> String {
        let len = self.upto(8);
        let text = self.string_text(len, MESSAGE_CHARS);
        format!("\"{text}\"")
    }

    /// A line of stdin, without its line break.
    pub(crate) fn stdin_line(&mut self) -> String {
        let len = self.upto(LINE);
        (0..len)
            .map(|_| char::from(LINE_CHARS[self.pick(LINE_CHARS.len())]))
            .collect()
    }

    /// `(a == b)` or `(a != b)`: the left operand has no expected type.
    pub(crate) fn equal(&mut self) -> Info {
        self.equal_with(None)
    }

    /// `equal` placing `open` on either side of `==` or `!=`.
    pub(crate) fn equal_open(&mut self, open: super::OpenLocal) -> Info {
        self.equal_with(Some(open))
    }

    fn equal_with(&mut self, mut open: Option<super::OpenLocal>) -> Info {
        let operand = open
            .as_ref()
            .map_or_else(|| self.eq_type(), |o| o.ty.clone());
        let open_side = open.as_ref().map(|_| self.pick(2));
        self.w.text("(");
        let lhs = if open_side == Some(0) {
            let open = open
                .take()
                .expect("left open operand should consume open local once");
            self.w.text(&open.name);
            open.info
        } else {
            self.ctx.synth = true;
            self.expr(&operand, MAX_SIZE)
        };
        self.one_of(&[" == ", " != "]);
        #[cfg(test)]
        let right = self.w.at();
        // After a left operand that a join types, the right one has no expected type.
        let outer = self.ctx.untyped_branch;
        if open_side.is_none() {
            self.ctx.untyped_branch |= operand.inferred();
        }
        let rhs = if open_side == Some(1) {
            let open = open
                .take()
                .expect("right open operand should consume open local once");
            self.w.text(&open.name);
            open.info
        } else {
            if open_side.is_some() {
                self.ctx.synth = true;
            }
            self.expr(&operand, MAX_SIZE)
        };
        self.ctx.untyped_branch = outer;
        #[cfg(test)]
        {
            self.last_right = self.w.out.rewritten[right..].to_string();
        }
        self.w.text(")");
        Info::folding(&[lhs, rhs], 0, true)
    }

    pub(crate) fn arithmetic_open(&mut self, ty: &Ty, open: &super::OpenLocal) -> Info {
        debug_assert_eq!(
            open.ty, *ty,
            "open arithmetic local should match operand type"
        );
        let open_side = self.pick(2);
        let op = [0, 2][self.pick(2)];
        let n = self.int(1, 9);
        let literal_info = Info::literal(0, Some(i128::from(n)));
        let write_typed = |g: &mut Self| {
            if let Ty::Int(int) = *ty
                && int != IntType::I64
            {
                g.w.text(&format!("{}({n})", int.name()));
            } else {
                g.w.text(&n.to_string());
            }
        };
        self.w.text("(");
        let (lhs, rhs) = if open_side == 0 {
            self.w.text(&open.name);
            self.w.text(OPS[op]);
            write_typed(self);
            (open.info, literal_info)
        } else {
            write_typed(self);
            self.w.text(OPS[op]);
            self.w.text(&open.name);
            (literal_info, open.info)
        };
        self.w.text(")");
        let value = lhs
            .value
            .zip(rhs.value)
            .and_then(|(l, r)| arithmetic_value(ty, op, l, r).ok());
        Info {
            value,
            ..Info::folding(
                &[lhs, rhs],
                0,
                matches!(ty, Ty::Float(_)) || value.is_some(),
            )
        }
    }

    pub(crate) fn arithmetic(&mut self, ty: &Ty, synth: bool) -> Info {
        self.w.text("(");
        // `a op b` of `a` in `10..=14` and `b` in `1..=9` fits even `i8` (`14 * 9 = 126`) and
        // divides by no zero.
        let lhs = if let Ty::Int(int) = *ty
            && self.pick(8) != 0
        {
            let hi = if int == IntType::I8 { 14 } else { 28 };
            let n = self.int(10, hi);
            // With no expected type, a non-`i64` integer must be one by its own type (`Gen::expr`).
            if synth && int != IntType::I64 {
                self.w.text(&format!("{}({n})", int.name()));
            } else {
                self.w.text(&n.to_string());
            }
            Info::literal(0, Some(i128::from(n)))
        } else {
            self.ctx.synth = synth;
            self.expr(ty, 0)
        };
        let op = self.pick(OPS.len());
        self.w.text(OPS[op]);
        let rhs = self.right_operand(ty);
        self.w.text(")");
        // Integer arithmetic is pure where the generator knows it neither overflows nor divides
        // by zero (decision 2).
        let value = lhs
            .value
            .zip(rhs.value)
            .and_then(|(l, r)| arithmetic_value(ty, op, l, r).ok());
        Info {
            value,
            ..Info::folding(
                &[lhs, rhs],
                0,
                matches!(ty, Ty::Float(_)) || value.is_some(),
            )
        }
    }

    /// The right operand of arithmetic of `ty`: for an `i64`, mostly, and for other integer
    /// widths, always, a literal in `1..=9`, so the arithmetic rarely overflows or divides by
    /// zero; else any expression.
    pub(crate) fn right_operand(&mut self, ty: &Ty) -> Info {
        if let Ty::Int(int) = *ty
            && (int != IntType::I64 || self.pick(8) != 0)
        {
            let n = self.int(1, 9);
            self.w.text(&n.to_string());
            return Info::literal(0, Some(i128::from(n)));
        }
        self.expr(ty, 0)
    }

    /// Writes an in-range `i64` shift amount for `int`: constant, masked, or clamped dynamic.
    pub(crate) fn shift_amount(&mut self, int: IntType) -> Info {
        let mask = i64::try_from(int.bytes() * 8 - 1).expect("bit width should fit in i64");
        match self.pick(3) {
            0 => {
                let n = self.int(0, mask);
                self.w.text(&n.to_string());
                Info::literal(0, Some(i128::from(n)))
            }
            1 => {
                let commuted = self.pick(2) == 1;
                self.w.text("(");
                if commuted {
                    self.w.text(&format!("{mask} & "));
                }
                let info = self.expr(&Ty::Int(IntType::I64), 0);
                if !commuted {
                    self.w.text(&format!(" & {mask}"));
                }
                self.w.text(")");
                Info {
                    value: info.value.map(|v| v & i128::from(mask)),
                    ..Info::folding(&[info], 0, true)
                }
            }
            _ => {
                self.w.text("(");
                let info = self.expr(&Ty::Int(IntType::I64), 0);
                self.w.text(&format!(").clamp(0, {mask})"));
                Info::of(&[info], 0, false)
            }
        }
    }

    fn bitwise(&mut self, ty: &Ty, synth: bool) -> Info {
        let int = ty.expect_int();
        let operand = |g: &mut Self, first: bool| {
            if g.pick(4) != 0 {
                let (text, value) = g.int_literal_for(int, first && synth && int != IntType::I64);
                g.w.text(&text);
                Info::literal(0, Some(value))
            } else {
                g.ctx.synth = first && synth;
                g.expr(ty, 0)
            }
        };
        self.w.text("(");
        let lhs = operand(self, true);
        let (text, op) = BITWISE_OPS[self.pick(BITWISE_OPS.len())];
        self.w.text(text);
        let rhs = operand(self, false);
        let mut value = lhs
            .value
            .zip(rhs.value)
            .and_then(|(l, r)| fold_int_binary(op, l, r, int));
        let mut parts = vec![lhs, rhs];
        // A same-operator chain needs no parentheses and exercises the parser's mix check.
        if self.pick(4) == 0 {
            self.w.text(text);
            let third = operand(self, false);
            value = value
                .zip(third.value)
                .and_then(|(lv, r)| fold_int_binary(op, lv, r, int));
            parts.push(third);
        }
        self.w.text(")");
        Info {
            value,
            ..Info::folding(&parts, 0, true)
        }
    }

    fn shift(&mut self, ty: &Ty, synth: bool) -> Info {
        let int = ty.expect_int();
        self.w.text("(");
        let lhs = if self.pick(4) != 0 {
            let (text, value) = self.int_literal_for(int, synth && int != IntType::I64);
            self.w.text(&text);
            Info::literal(0, Some(value))
        } else {
            self.ctx.synth = synth;
            self.expr(ty, 0)
        };
        let (text, op) = SHIFT_OPS[self.pick(SHIFT_OPS.len())];
        self.w.text(text);
        let rhs = self.shift_amount(int);
        self.w.text(")");
        let value = lhs
            .value
            .zip(rhs.value)
            .and_then(|(l, r)| fold_int_binary(op, l, r, int));
        Info {
            value,
            ..Info::folding(&[lhs, rhs], 0, true)
        }
    }

    fn bit_count(&mut self) -> Info {
        let ints: Vec<IntType> = NumberType::ACTIVE
            .iter()
            .filter_map(|num| match num {
                NumberType::Int(int) => Some(*int),
                NumberType::Float(_) => None,
            })
            .collect();
        let recv = ints[self.pick(ints.len())];
        let method = BIT_COUNT_METHODS[self.pick(BIT_COUNT_METHODS.len())];
        self.w.text("(");
        if recv != IntType::I64 {
            self.ctx.synth = true;
        }
        let operand = self.expr(&Ty::Int(recv), 0);
        self.w.text(&format!(").{method}()"));
        Info::of(&[operand], 0, true)
    }

    /// A chain `a < b <= c` or `a > b >= c` of two or three operands of one ordered type.
    fn order(&mut self) -> Info {
        const ORDERED: &[Ty] = &[
            Ty::Int(IntType::I8),
            Ty::Int(IntType::I16),
            Ty::Int(IntType::I32),
            Ty::Int(IntType::I64),
            Ty::Int(IntType::U8),
            Ty::Int(IntType::U16),
            Ty::Int(IntType::U32),
            Ty::Int(IntType::U64),
            Ty::Float(FloatType::F32),
            Ty::Float(FloatType::F64),
            Ty::Char,
            Ty::String,
        ];
        let operand = ORDERED[self.pick(ORDERED.len())].clone();
        let ops = if self.pick(2) == 0 {
            [" < ", " <= "]
        } else {
            [" > ", " >= "]
        };
        self.w.text("(");
        self.ctx.synth = true;
        let mut parts = vec![self.expr(&operand, MAX_SIZE)];
        for i in 0..=self.pick(2) {
            self.one_of(&ops);
            // A chain stops at its first false comparison, so an operand after the second may
            // not run.
            let part = if i == 0 {
                self.expr(&operand, MAX_SIZE)
            } else {
                self.conditionally(|g| g.expr(&operand, MAX_SIZE))
            };
            parts.push(part);
        }
        self.w.text(")");
        Info::folding(&parts, 0, true)
    }

    fn convert(&mut self, ty: &Ty) -> Info {
        let sources = exact_sources(ty);
        let source = sources[self.pick(sources.len())].clone();
        self.w.text(&format!("{ty}("));
        if matches!(source, Ty::Int(_)) {
            // Keep the argument non-literal so SE-0213 does not erase the conversion node.
            self.w.text("0 + ");
        } else if matches!(source, Ty::Float(FloatType::F64)) {
            // Keep the argument non-literal so SE-0213 does not retype or overflow `f32(...)`.
            self.w.text("0.0 + ");
        }
        self.ctx.synth = true;
        let operand = self.expr(&source, 0);
        self.w.text(")");
        Info::folding(&[operand], 0, true)
    }

    /// `T(wrapping: e)` from any other active integer width.
    fn wrapping_convert(&mut self, ty: &Ty) -> Info {
        let to = ty.expect_int();
        let sources: Vec<IntType> = NumberType::ACTIVE
            .iter()
            .filter_map(|num| match num {
                NumberType::Int(from) if *from != to => Some(*from),
                NumberType::Int(_) | NumberType::Float(_) => None,
            })
            .collect();
        let from = sources[self.pick(sources.len())];
        self.w.text(&format!("{}(wrapping: ", to.name()));
        self.ctx.synth = true;
        let operand = self.expr(&Ty::Int(from), 0);
        self.w.text(")");
        Info::folding(&[operand], 0, true)
    }

    /// `(T(e) ?? d)` for a fallible conversion in `CONVERSIONS`.
    fn fallible(&mut self, ty: &Ty) -> Info {
        let sources = fallible_sources(ty);
        let source = sources[self.pick(sources.len())].clone();
        self.w.text(&format!("({ty}("));
        if matches!(source, Ty::Int(_)) {
            self.w.text("0 + ");
        }
        self.ctx.synth = true;
        let operand = self.expr(&source, 0);
        self.w.text(") ?? ");
        let default = self.conditionally(|g| g.expr(ty, 0));
        self.w.text(")");
        Info::of(&[operand, default], 0, true)
    }

    /// An exact method of an integer width, `f32`, or `f64`, or signed `abs` (which can panic).
    fn math(&mut self, ty: &Ty) -> Info {
        let unary: &[&str] = match ty {
            Ty::Float(_) => ROUNDING,
            Ty::Int(int) if int.is_signed() => &["abs"],
            _ => &[],
        };
        let int_ty = match *ty {
            Ty::Int(int) => Some(int),
            _ => None,
        };
        let i64_methods: &[&str] = if int_ty.is_some() {
            INT_I64_METHODS
        } else {
            &[]
        };
        let wrapping: &[&str] = if int_ty.is_some() {
            INT_WRAPPING_METHODS
        } else {
            &[]
        };
        let int_unary: &[&str] = if int_ty.is_some() {
            INT_UNARY_METHODS
        } else {
            &[]
        };
        let signed_unary: &[&str] = if int_ty.is_some_and(IntType::is_signed) {
            SIGNED_UNARY_METHODS
        } else {
            &[]
        };
        let has_shr_zero = usize::from(int_ty.is_some_and(IntType::is_signed));
        let total = unary.len()
            + BOUNDS.len()
            + i64_methods.len()
            + wrapping.len()
            + int_unary.len()
            + signed_unary.len()
            + has_shr_zero;
        let choice = self.pick(total);
        self.w.text("(");
        if ty.inferred() {
            // A receiver has no expected type, so a bare literal would default to `i64` or `f64`.
            self.ctx.synth = true;
        }
        let mut parts = vec![self.expr(ty, 0)];
        let mut pure = true;
        let bounds_end = unary.len() + BOUNDS.len();
        let i64_end = bounds_end + i64_methods.len();
        let wrap_end = i64_end + wrapping.len();
        let int_unary_end = wrap_end + int_unary.len();
        let signed_unary_end = int_unary_end + signed_unary.len();
        if choice < unary.len() {
            self.w.text(&format!(").{}()", unary[choice]));
            // Signed `abs` can panic on `T.min`.
            pure = int_ty.is_none();
        } else if choice < bounds_end {
            let (method, args) = BOUNDS[choice - unary.len()];
            self.w.text(&format!(").{method}("));
            for arg in 0..args {
                if arg > 0 {
                    self.w.text(", ");
                }
                parts.push(self.expr(ty, 0));
            }
            self.w.text(")");
        } else if choice < i64_end {
            let method = i64_methods[choice - bounds_end];
            self.w.text(&format!(").{method}("));
            parts.push(self.expr(&Ty::Int(IntType::I64), 0));
            self.w.text(")");
        } else if choice < wrap_end {
            let method = wrapping[choice - i64_end];
            self.w.text(&format!(").{method}("));
            parts.push(self.expr(ty, 0));
            self.w.text(")");
        } else if choice < int_unary_end {
            let method = int_unary[choice - wrap_end];
            self.w.text(&format!(").{method}()"));
        } else if choice < signed_unary_end {
            let method = signed_unary[choice - int_unary_end];
            self.w.text(&format!(").{method}()"));
        } else {
            let int = int_ty.expect("shift_right_zero should only target signed integers");
            self.w.text(").shift_right_zero(");
            let amount = self.shift_amount(int);
            pure = amount.pure;
            parts.push(amount);
            self.w.text(")");
        }
        Info::of(&parts, 0, pure)
    }

    /// A checked integer method returning `T?`.
    fn checked_math(&mut self, ty: &Ty) -> Info {
        let payload = ty.expect_optional();
        let int = payload.expect_int();
        let signed_unary: &[&str] = if int.is_signed() {
            SIGNED_CHECKED_UNARY
        } else {
            &[]
        };
        let bin_end = INT_CHECKED_BINARY.len();
        let shift_end = bin_end + INT_CHECKED_SHIFT.len();
        let choice = self.pick(shift_end + signed_unary.len());
        self.w.text("(");
        if payload.inferred() {
            self.ctx.synth = true;
        }
        let mut parts = vec![self.expr(payload, 0)];
        if choice < bin_end {
            let method = INT_CHECKED_BINARY[choice];
            self.w.text(&format!(").{method}("));
            parts.push(self.expr(payload, 0));
            self.w.text(")");
        } else if choice < shift_end {
            let method = INT_CHECKED_SHIFT[choice - bin_end];
            self.w.text(&format!(").{method}("));
            parts.push(self.expr(&Ty::Int(IntType::I64), 0));
            self.w.text(")");
        } else {
            let method = signed_unary[choice - shift_end];
            self.w.text(&format!(").{method}()"));
        }
        Info::of(&parts, 0, true)
    }

    /// Finite-guarded `f32.to_bits()` (`u32`) or `f64.to_bits()` (`u64`).
    fn gen_to_bits(&mut self, ty: &Ty) -> Info {
        let (float, zero) = match *ty {
            Ty::Int(IntType::U32) => (FloatType::F32, "u32(0)"),
            Ty::Int(IntType::U64) => (FloatType::F64, "u64(0)"),
            _ => unreachable!("to_bits only targets u32 and u64"),
        };
        self.w.text("({ let _fb = ");
        self.blocks += 1;
        self.ctx.synth = true;
        let operand = self.expr(&Ty::Float(float), 0);
        self.w.text(&format!(
            "; if _fb.is_finite() {{ _fb.to_bits() }} else {{ {zero} }} }})"
        ));
        self.blocks -= 1;
        Info::of(&[operand], 0, true)
    }

    /// Static `f32.from_bits(u32)` or `f64.from_bits(u64)`.
    fn gen_from_bits(&mut self, ty: &Ty) -> Info {
        let (float, bits) = match *ty {
            Ty::Float(FloatType::F32) => (FloatType::F32, IntType::U32),
            Ty::Float(FloatType::F64) => (FloatType::F64, IntType::U64),
            _ => unreachable!("from_bits only targets f32 and f64"),
        };
        self.w.text(&format!("{}.from_bits(", float.name()));
        let operand = self.expr(&Ty::Int(bits), 0);
        self.w.text(")");
        Info::of(&[operand], 0, true)
    }

    /// `value.to_{le,be,ne}_bytes()` across number widths fitting `max`, guarding floats to finite.
    fn gen_to_bytes(&mut self, max: u64) -> Info {
        const ENDIANS: &[&str] = &["le", "be", "ne"];
        let width = |num: NumberType| match num {
            NumberType::Int(int) => int.bytes(),
            NumberType::Float(float) => float.bytes(),
        };
        let endian = ENDIANS[self.pick(ENDIANS.len())];
        let fitting: Vec<NumberType> = NumberType::ACTIVE
            .iter()
            .copied()
            .filter(|&num| width(num) <= max)
            .collect();
        let num = fitting[self.pick(fitting.len())];
        let size = width(num);
        match num {
            NumberType::Int(int) => {
                self.w.text("(");
                self.ctx.synth = true;
                let operand = self.expr(&Ty::Int(int), 0);
                self.w.text(&format!(").to_{endian}_bytes()"));
                Info::of(&[operand], size, true)
            }
            NumberType::Float(float) => {
                let zeros =
                    vec!["0"; usize::try_from(size).expect("width should fit in usize")].join(", ");
                self.w.text("({ let _fb = ");
                self.blocks += 1;
                self.ctx.synth = true;
                let operand = self.expr(&Ty::Float(float), 0);
                self.w.text(&format!(
                    "; if _fb.is_finite() {{ _fb.to_{endian}_bytes() }} else {{ [{zeros}] }} }})"
                ));
                self.blocks -= 1;
                Info::of(&[operand], size, true)
            }
        }
    }

    /// Static `T.from_{le,be,ne}_bytes([u8])` across all 10 number widths.
    fn gen_from_bytes(&mut self, ty: &Ty) -> Info {
        const ENDIANS: &[&str] = &["le", "be", "ne"];
        let payload = ty.expect_optional();
        let name = match *payload {
            Ty::Int(int) => int.name(),
            Ty::Float(float) => float.name(),
            _ => unreachable!("from_bytes only targets optional numeric types"),
        };
        let endian = ENDIANS[self.pick(ENDIANS.len())];
        self.w.text(&format!("{name}.from_{endian}_bytes("));
        let operand = self.expr(&Ty::Array(Box::new(Ty::Int(IntType::U8))), MAX_SIZE);
        self.w.text(")");
        Info::of(&[operand], 0, true)
    }

    /// An inexact float (decision 11): a libm method of an exact float or of another inexact
    /// one. The caller discards it.
    pub(crate) fn inexact(&mut self) {
        let float = self.pick_float();
        self.inexact_for(float);
    }

    fn inexact_for(&mut self, float: FloatType) {
        let (method, args) = LIBM[self.pick(LIBM.len())];
        self.w.text("(");
        self.inexact_operand(float);
        self.w.text(&format!(").{method}("));
        if args == 1 {
            self.inexact_operand(float);
        }
        self.w.text(")");
    }

    fn inexact_operand(&mut self, float: FloatType) {
        if self.nesting < MAX_NESTING && self.spend(1) && self.pick(2) == 1 {
            self.nesting += 1;
            self.inexact_for(float);
            self.nesting -= 1;
        } else {
            self.ctx.synth = true;
            self.expr(&Ty::Float(float), 0);
        }
    }

    /// `"text{part:spec}..."`, the parts' printed lengths summed within `max`.
    pub(crate) fn interpolate(&mut self, max: u64) -> Info {
        let one_line = std::mem::replace(&mut self.ctx.one_line, true);
        let sites_before = self.w.out.sites.len();
        let prog_at = self.w.out.program.len();
        let rew_at = self.w.out.rewritten.len();
        self.w.text("\"");
        let mut size = 0;
        let mut parts = Vec::new();
        for _ in 0..=self.pick(3) {
            let text_len = self.upto(3.min(max - size));
            let text = self.string_text(text_len, MESSAGE_CHARS);
            self.w.text(&text);
            size += text_len;
            if let Some((ty, most, nodes)) = self.compound_part(max - size) {
                self.w.text("{");
                self.ctx.synth = true;
                let info = self.expr(&ty, most);
                // No width, no alignment, no precision: no spec, or `#`, one time in two. `nodes`
                // is from before `expr`: the part's type and every type in it exist before `expr`
                // runs, and a type that `expr` makes holds no part of this value.
                if self.pick(2) == 0 {
                    self.w.text("}");
                    size += ty.printed(info.size, None, nodes);
                } else {
                    self.w.text(":#}");
                    size += ty.printed_pretty(info.size, nodes);
                }
                parts.push(info);
                continue;
            }
            // Keep the six scalar slots (with slot 1 sharing the non-`i64` integer widths).
            let room = max - size;
            let other_ints: Vec<IntType> = NumberType::ACTIVE
                .iter()
                .filter_map(|num| match num {
                    NumberType::Int(int) if *int != IntType::I64 && int.decimal_bound() <= room => {
                        Some(*int)
                    }
                    NumberType::Int(_) | NumberType::Float(_) => None,
                })
                .collect();
            let mut fitting: Vec<usize> = (0..6)
                .filter(|&slot| match slot {
                    0 => IntType::I64.decimal_bound() <= room,
                    1 => !other_ints.is_empty(),
                    2 => Ty::Float(FloatType::F32).printed(0, None, Nodes::default()) <= room,
                    3 => Ty::Bool.printed(0, None, Nodes::default()) <= room,
                    4 => Ty::Char.printed(0, None, Nodes::default()) <= room,
                    _ => true,
                })
                .collect();
            // A float comes twice: only floats take every part of a spec.
            if fitting.contains(&2) {
                fitting.push(2);
            }
            let slot = fitting[self.pick(fitting.len())];
            let ty = if slot == 1 {
                Ty::Int(other_ints[self.pick(other_ints.len())])
            } else if slot == 2 {
                let float = if FloatType::F64.shortest_bound() <= room {
                    self.pick_float()
                } else {
                    FloatType::F32
                };
                Ty::Float(float)
            } else {
                self.pick_value_slot(slot)
            };
            self.w.text("{");
            self.ctx.synth = true;
            let info = self.expr(&ty, room);
            let (spec, width, precision) = self.format_spec(&ty);
            let printed = ty
                .printed(info.size, precision, Nodes::default())
                .max(width);
            if printed > room {
                // The spec's width or precision does not fit: write the part without it.
                self.w.text("}");
                size += ty.printed(info.size, None, Nodes::default());
            } else {
                self.w.text(&format!("{spec}}}"));
                size += printed;
            }
            parts.push(info);
        }
        if !one_line
            && !self.ctx.bare
            && self.w.out.sites.len() == sites_before
            && self.cu.choose_index(4).unwrap_or(0) == 3
        {
            self.w
                .out
                .program
                .replace_range(prog_at..=prog_at, "\"\"\"\n    ");
            self.w
                .out
                .rewritten
                .replace_range(rew_at..=rew_at, "\"\"\"\n    ");
            self.w.text("\\\n    \"\"\"");
        } else {
            self.w.text("\"");
        }
        self.ctx.one_line = one_line;
        Info::of(&parts, size, true)
    }

    /// The type of a compound part, now and then, the most size its value may hold, and the
    /// `Nodes` that bound counts. The choice reads `cu` and the type reads `u`, so that a part for
    /// which `cu` chooses no compound value draws what it drew before. The size is the greatest
    /// of at most `PART_SIZE` for which `{x:#}` writes within `room` chars, and so does a plain
    /// part.
    fn compound_part(&mut self, room: u64) -> Option<(Ty, u64, Nodes)> {
        if self.cu.choose_index(2).unwrap_or(0) == 0 {
            return None;
        }
        let ty = self.part_type();
        let nodes = self.scope.nodes;
        let most = (ty.least()..=PART_SIZE)
            .rev()
            .find(|&size| ty.printed_pretty(size, nodes) <= room)?;
        Some((ty, most, nodes))
    }

    /// The type of a compound part: an array of a `bare_type` or of an optional, or a declared or
    /// generic class or enum, as the type of a `let` can be. Never an optional, which W0015 warns
    /// of, and never `unit`.
    fn part_type(&mut self) -> Ty {
        let choice = self.pick(4);
        let declared = choice == 2;
        let len = match choice {
            2 => self.scope.types.len(),
            3 => self.scope.generic_types.len(),
            _ => 0,
        };
        if len > 0 {
            let at = self.pick(len);
            let pool = if declared {
                &self.scope.types
            } else {
                &self.scope.generic_types
            };
            return pool[at].clone();
        }
        let element = if choice == 1 {
            Ty::Optional(Box::new(self.type_within(0, false)))
        } else {
            self.bare_type()
        };
        Ty::Array(Box::new(element))
    }

    /// A format spec `[:#]` or `[:[align][width][.precision]]`, its width, and its precision;
    /// only an `f32` or `f64` takes a precision (E0111). A part with no width and no precision gets
    /// `#` one time in four; every part here is a scalar or a `string`, so `#` changes nothing. A
    /// compound part has its own rule (`interpolate`).
    fn format_spec(&mut self, ty: &Ty) -> (String, u64, Option<u64>) {
        let width = if self.pick(3) == 0 {
            0
        } else {
            self.upto(11) + 1
        };
        let precision = (matches!(ty, Ty::Float(_)) && self.pick(3) != 0).then(|| self.upto(6));
        if width == 0 && precision.is_none() {
            return (["", "", "", ":#"][self.pick(4)].to_string(), 0, None);
        }
        let mut spec = ":".to_string();
        if width > 0 {
            spec += ["", "<", ">", "^"][self.pick(4)];
            spec += &width.to_string();
        }
        if let Some(precision) = precision {
            spec.push('.');
            spec += &precision.to_string();
        }
        (spec, width, precision)
    }

    /// The functions and methods a call here may name that return `ty` within `max` chars: in
    /// `main`, every one a call at depth 0 fits the budget for; in a function, itself and the
    /// earlier ones. A function with a `mut` parameter is no callee: only a `mut` call names it.
    pub(crate) fn callees(&self, ty: &Ty, max: u64) -> Vec<usize> {
        let mut callees = self.callees_any();
        callees.retain(|&f| {
            let func = &self.scope.funcs[f];
            func.ret == *ty && func.ret_size <= max
        });
        callees
    }

    /// The functions and methods a call statement may name, of any type, but those with a `mut`
    /// parameter.
    pub(crate) fn callees_any(&self) -> Vec<usize> {
        let mut callees = self.reachable();
        callees.retain(|&f| !self.scope.funcs[f].has_mut());
        callees
    }

    /// The functions and methods a call here may name: in `main`, all of them while a call at
    /// depth 0 fits the budget; in a function, itself and the earlier ones. An `@inline` body that
    /// already calls an `@inline` function or method drops every `@inline` callee (decision 15).
    pub(crate) fn reachable(&self) -> Vec<usize> {
        if self.scope.func.is_none() && self.cost.times() > self.budget {
            return Vec::new();
        }
        let mut reachable: Vec<usize> =
            (0..self.scope.func.map_or(self.scope.funcs.len(), |f| f + 1)).collect();
        if let Some(caller) = self.scope.func
            && self.scope.funcs[caller].inline
            && self.scope.funcs[caller].inline_calls >= 1
        {
            reachable.retain(|&f| !self.scope.funcs[f].inline);
        }
        reachable
    }

    /// A call of a function or a method that returns `ty`, `unit` for a statement.
    pub(crate) fn call(&mut self, ty: &Ty, max: u64) -> Info {
        let callees = self.callees(ty, max);
        let callee = callees[self.pick(callees.len())];
        self.invoke(callee, false)
    }

    /// `f(depth, args)`, or of a method `((e).m(depth, args))`, or `((o)?.m(depth, args))` if
    /// `safe`, whose arguments may not run.
    pub(crate) fn invoke(&mut self, callee: usize, safe: bool) -> Info {
        self.invoke_with(callee, safe, &[], &mut Vec::new())
    }

    /// `invoke`, where `places` are the arguments of the `mut` parameters, in order; `locals`
    /// takes the text of each one that is a bare local, and where the rewritten copy holds it.
    /// A call with `places` now and then has a `mut` call as a plain argument (`nested_mut_call`),
    /// one level deep.
    pub(crate) fn invoke_with(
        &mut self,
        callee: usize,
        safe: bool,
        places: &[Place],
        locals: &mut Vec<(String, usize)>,
    ) -> Info {
        // Count the call before emitting its receiver or arguments so nested calls see the limit.
        if self.scope.funcs[callee].inline
            && let Some(caller) = self.scope.func
        {
            self.scope.funcs[caller].inline_calls += 1;
        }
        // The depth first: the budget it takes is gone before the receiver's calls take theirs.
        let depth = if self.scope.func.is_some() {
            self.cost.call(callee, None);
            "depth - 1".to_string()
        } else {
            let times = self.cost.times();
            let costs = self.scope.funcs[callee].cost;
            let fitting = (0..costs.len())
                .take_while(|&d| times.saturating_mul(costs[d]) <= self.budget)
                .count();
            let depth = self.pick(fitting);
            self.budget -= times * costs[depth];
            self.cost.call(callee, Some(depth));
            depth.to_string()
        };
        let mut parts = Vec::new();
        let owner = self.scope.funcs[callee].owner.clone();
        // A method that takes `mut self` has its receiver as the first of the places.
        let mut_self = self.scope.funcs[callee].mut_self.is_some();
        let mut remaining = places.iter();
        // A call with `mut` arguments runs the places of the `mut` arguments and spills the other
        // arguments first, and the receiver last (`tir::ExprKind::MutCall`): no rewrite moves it.
        self.ctx.effect |= !places.is_empty();
        // Where the call starts: before `((` of a method, else before its name.
        let call = self.here();
        if mut_self {
            let place = remaining
                .next()
                .expect("a `mut self` receiver should have a place");
            self.write_place(place, locals);
            self.w.text(".");
        } else if let Some(holder @ Ty::Struct { .. }) = &owner {
            self.w.text("((");
            parts.push(self.receiver(holder, safe));
            self.w.text(if safe { ")?." } else { ")." });
        }
        let name = self.scope.funcs[callee].name.clone();
        let name_at = self.here();
        self.w.text(&format!("{name}("));
        let depth_at = self.here();
        self.w.text(&depth);
        let depth_end = self.here();
        if owner.is_none() {
            self.record(Kind::Callee, name_at..name_at + name.len(), name_at);
        }
        // `depth - 1` is arithmetic the generator does not know the value of (decision 2).
        self.ctx.effect |= self.scope.func.is_some();
        let params = self.scope.funcs[callee].params.clone();
        let muts = self.scope.funcs[callee].muts.clone();
        let nests = !places.is_empty() && !self.ctx.nested;
        let plain = self.plain_owner(owner.as_ref());
        // Where the last `, ` of the arguments starts.
        let mut last_comma = None;
        let args = |g: &mut Self| -> Vec<Info> {
            let mut infos = Vec::new();
            for ((ty, size), mutable) in params.iter().zip(muts) {
                last_comma = Some(g.here());
                g.w.text(", ");
                if mutable.is_some() {
                    let place = remaining
                        .next()
                        .expect("a `mut` parameter should have a place");
                    g.w.text("mut ");
                    g.write_place(place, locals);
                } else if let Some(info) = nests.then(|| g.nested_mut_call(ty, *size)).flatten() {
                    infos.push(info);
                } else if plain {
                    infos.push(g.declared(ty, *size));
                } else {
                    infos.push(g.expr(ty, *size));
                }
            }
            infos
        };
        parts.extend(if safe {
            self.conditionally(args)
        } else {
            args(self)
        });
        // The edit of the single-mistake check removes the last argument, or the depth if it is
        // the only one.
        let removed = last_comma.map_or(depth_at..depth_end, |comma| comma..self.here());
        self.record(Kind::Argument, removed, call);
        self.w.text(")");
        if owner.is_some() && !mut_self {
            self.w.text(")");
        }
        Info::of(&parts, self.scope.funcs[callee].ret_size, false)
    }

    /// `(if c { a } else if d { b } else { e })` on one line; a branch after the first may
    /// panic instead, while the first keeps the `if` a value (E0043).
    pub(crate) fn if_expr(&mut self, ty: &Ty, max: u64, synth: bool) -> Info {
        self.if_expr_with(ty, max, synth, None)
    }

    /// `if_expr` placing `open` in one branch.
    pub(crate) fn if_expr_open(
        &mut self,
        ty: &Ty,
        max: u64,
        synth: bool,
        open: super::OpenLocal,
    ) -> Info {
        debug_assert_eq!(open.ty, *ty, "open `if` local should match branch type");
        self.if_expr_with(ty, max, synth, Some(open))
    }

    fn if_expr_with(
        &mut self,
        ty: &Ty,
        max: u64,
        synth: bool,
        mut open: Option<super::OpenLocal>,
    ) -> Info {
        let open_arm = open.as_ref().map(|_| self.pick(2));
        self.w.text("(if ");
        let cond_start = self.w.at();
        let (cond, mut binding, has_let) = self.condition();
        let cond_text = cond_start..self.w.at();
        let mut parts = vec![cond];
        let mut arms = Vec::new();
        let mut size = 0;
        let untyped = synth && ty.inferred();
        self.conditionally(|g| {
            loop {
                g.w.text(" { ");
                let arm = g.w.at();
                let branch = if open_arm == Some(0) {
                    binding = None;
                    let open = open
                        .take()
                        .expect("open `if` branch should consume open local once");
                    g.w.text(&open.name);
                    open.info
                } else if parts.len() == 1 {
                    let vars = g.scope.vars.len();
                    g.scope.vars.extend(binding.take());
                    g.ctx.synth = synth || open_arm.is_some();
                    let branch = g.expr(ty, max);
                    g.scope.vars.truncate(vars);
                    branch
                } else {
                    g.later_branch(ty, max, untyped)
                };
                size = size.max(branch.size);
                parts.push(branch);
                arms.push(arm..g.w.at());
                g.w.text(" } else");
                if open_arm.is_some() || g.pick(3) < 2 || !g.spend(1) {
                    break;
                }
                g.w.text(" if ");
                parts.push(g.expr(&Ty::Bool, 0));
            }
            g.w.text(" { ");
            let arm = g.w.at();
            let branch = if open_arm == Some(1) {
                let open = open
                    .take()
                    .expect("open `else` branch should consume open local once");
                g.w.text(&open.name);
                open.info
            } else if open_arm.is_some() {
                g.ctx.synth = true;
                g.expr(ty, max)
            } else {
                g.later_branch(ty, max, untyped)
            };
            size = size.max(branch.size);
            parts.push(branch);
            arms.push(arm..g.w.at());
            g.w.text(" })");
        });
        #[cfg(test)]
        {
            self.last_arms = arms
                .iter()
                .map(|arm| self.w.out.rewritten[arm.clone()].to_string())
                .collect();
        }
        // With no expected type, the first branch types the `if`, so a `[]`, `None` or `7`
        // there would not be the `ty` it should.
        if open_arm.is_some() || !(synth && ty.inferred()) {
            self.swap(cond_text, &arms, has_let);
        }
        Info::of(&parts, size, true)
    }

    /// A `T` where a `T?` is expected. A value converts through one `?` only, so a `T` that is
    /// an optional is a name: the expected `T?` would reach into any other form of it.
    fn wrap(&mut self, ty: &Ty, max: u64) -> Info {
        let payload = ty.expect_optional();
        // `Some(x)` and `Option.Some(x)` convert as `x` does.
        let open = ["", "Some(", "Option.Some("][self.pick(3)];
        self.w.text(open);
        let value = if matches!(*payload, Ty::Optional(_)) {
            self.name(payload, max)
        } else {
            self.expr(payload, max)
        };
        if !open.is_empty() {
            self.w.text(")");
        }
        // A constant of an optional type does not fold.
        Info {
            folds: false,
            ..value
        }
    }

    /// Now and then swaps the arms of an `if` with the condition `cond` and the arms `arms`, if
    /// it has two, and negates the condition, in the rewritten copy (decision 2). A `let`
    /// condition has no negation.
    pub(crate) fn swap(&mut self, cond: Range<usize>, arms: &[Range<usize>], has_let: bool) {
        let [a, b] = arms else { return };
        let plain = !has_let && !self.w.out.rewritten[cond.clone()].starts_with("let ");
        if plain
            && allowed(Rewrite::Swap, &Site::default())
            && self.rewrite_pick(8) == 7
            && !self.ctx.frozen
        {
            self.w.swap_arms(cond, a.clone(), b.clone());
        }
    }

    /// The head of an `if`: a condition, `let p = e`, or a 2-clause `let`-chain, and what the
    /// first branch binds, plus whether any clause is a `let`.
    pub(crate) fn condition(&mut self) -> (Info, Option<Var>, bool) {
        if self.pick(4) != 3 || !self.spend(1) {
            if self.pick(8) == 4 && self.spend(1) {
                self.w.text("(");
                self.expr(&Ty::Bool, 0);
                self.w.text(") && ");
                let payload = match self.bare_type() {
                    Ty::Optional(payload) => *payload,
                    ty => ty,
                };
                let (pattern, name) = self.let_pattern(&payload, true);
                self.w.text(&format!("let {pattern} = "));
                self.ctx.synth = true;
                let value = self
                    .conditionally(|g| g.expr(&Ty::Optional(Box::new(payload.clone())), MAX_SIZE));
                let loops = self.cost.depth();
                let binding = name.map(|name| Var::new(name, payload, false, value.size, 0, loops));
                return (value, binding, true);
            }
            return (self.expr(&Ty::Bool, 0), None, false);
        }
        let payload = match self.bare_type() {
            Ty::Optional(payload) => *payload,
            ty => ty,
        };
        let (pattern, name) = self.let_pattern(&payload, true);
        self.w.text(&format!("let {pattern} = "));
        self.ctx.synth = true;
        let value = self.expr(&Ty::Optional(Box::new(payload.clone())), MAX_SIZE);
        let loops = self.cost.depth();
        let binding = name.map(|name| Var::new(name, payload, false, value.size, 0, loops));
        if self.pick(3) == 0 && self.spend(1) {
            self.w.text(" && (");
            let pushed = binding.is_some();
            if let Some(var) = binding {
                self.scope.vars.push(var);
            }
            self.conditionally(|g| g.in_header(|g| g.expr(&Ty::Bool, 0)));
            let binding = if pushed { self.scope.vars.pop() } else { None };
            self.w.text(")");
            return (value, binding, true);
        }
        (value, binding, true)
    }

    /// `branch`, written below a later branch of an `if` that has no expected type if `untyped`.
    fn later_branch(&mut self, ty: &Ty, max: u64, untyped: bool) -> Info {
        let outer = self.ctx.untyped_branch;
        self.ctx.untyped_branch |= untyped;
        let branch = self.branch(ty, max);
        self.ctx.untyped_branch = outer;
        branch
    }

    /// A branch of an `if` after the first: a value, or now and then a panic: a call of
    /// `panic`, alone or in a `loop`, a call of `todo`, or an index past the end of an array.
    fn branch(&mut self, ty: &Ty, max: u64) -> Info {
        // A panic ends the run, and a run takes hundreds of these branches, so it comes once
        // in 64.
        if self.pick(64) != 63 {
            return self.expr(ty, max);
        }
        // The index takes half: it is the one panic that reads a value first. An optional of an
        // optional has no value of its own type to index, so `panic` takes its place.
        match self.pick(4) {
            1 => {
                let todo = if self.pick(2) == 0 {
                    "todo".to_string()
                } else {
                    format!("todo({})", self.message())
                };
                self.w.text(&todo);
            }
            pick if pick == 0 || ty.least() >= MAX_SIZE => {
                // A `loop` that panics at its first step ends the run as the plain `panic` does,
                // and no `break` leaves it.
                let looped = self.pick(2) == 1;
                let message = self.message();
                self.w.text(&if looped {
                    format!("loop {{ panic({message}) }}")
                } else {
                    format!("panic({message})")
                });
            }
            _ => {
                // `[e][1]`: index 1 out of bounds for length 1.
                self.w.text("([");
                self.ctx.synth = true;
                self.expr(ty, MAX_SIZE - 1);
                self.w.text("][1])");
            }
        }
        Info::of(&[], 0, false)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ArmCount {
    Any,
    AtLeastTwo,
}

impl Gen<'_> {
    /// `(match s { p [if g] => e ... })`, an arm a line, of a `bool`, a number, a `char`, a
    /// `string`, an enum value, or an optional of one of these, or of an optional of one: arms
    /// whose patterns do not overlap, so none is unreachable, then `_` or a binding where they
    /// leave a value unmatched.
    pub(crate) fn match_expr(&mut self, ty: &Ty, max: u64, synth: bool) -> Info {
        self.match_expr_with(ty, max, synth, None)
    }

    /// `match_expr` placing `open` in one of at least two arms.
    pub(crate) fn match_expr_open(
        &mut self,
        ty: &Ty,
        max: u64,
        synth: bool,
        open: super::OpenLocal,
    ) -> Info {
        debug_assert_eq!(open.ty, *ty, "open `match` local should match arm type");
        self.match_expr_with(ty, max, synth, Some(open))
    }

    fn match_expr_with(
        &mut self,
        ty: &Ty,
        max: u64,
        synth: bool,
        mut open: Option<super::OpenLocal>,
    ) -> Info {
        let mut tested = if self.pick(4) == 0 {
            let optional = Ty::Optional(Box::new(self.matched()));
            if self.pick(3) == 0 {
                Ty::Optional(Box::new(optional))
            } else {
                optional
            }
        } else {
            self.matched()
        };
        if open.is_some()
            && matches!(tested, Ty::Enum { id, .. } if self.scope.enums[id].variants.len() < 2)
        {
            tested = Ty::Bool;
        }
        self.w.text("(match ");
        let scrutinee = self.match_scrutinee(&tested);
        self.w.text(" ");
        self.blocks += 1;
        self.w.open();
        let min_arms = if open.is_some() {
            ArmCount::AtLeastTwo
        } else {
            ArmCount::Any
        };
        let (mut arms, exhaustive) = match tested {
            Ty::Optional(_) => self.optional_arms(&tested),
            Ty::Bool => self.bool_arms(min_arms),
            Ty::String => (self.word_arms(), false),
            Ty::Enum { .. } => self.variant_arms(&tested, min_arms),
            _ => (self.range_arms(&tested), false),
        };
        if !exhaustive {
            let mut binds = Vec::new();
            let pattern = if self.pick(2) == 0 {
                "_".to_string()
            } else {
                let name = self.scope.fresh("v");
                binds.push((name.clone(), tested.clone()));
                name
            };
            arms.push(Arm {
                pattern,
                binds,
                guard: false,
            });
        }
        debug_assert!(
            open.is_none() || arms.len() >= 2,
            "open match should emit at least two arms for `{tested}`"
        );
        let open_arm = open.as_ref().map(|_| self.pick(arms.len()));
        let mut parts = vec![scrutinee];
        let mut size = 0;
        for (idx, arm) in arms.into_iter().enumerate() {
            self.w.line();
            self.w.text(&arm.pattern);
            self.conditionally(|g| {
                let vars = g.scope.vars.len();
                let loops = g.cost.depth();
                for (name, ty) in arm.binds {
                    let size = ty.within(scrutinee.size);
                    g.scope.vars.push(Var::new(name, ty, false, size, 0, loops));
                }
                if arm.guard {
                    g.w.text(" if ");
                    parts.push(g.expr(&Ty::Bool, 0));
                }
                g.w.text(" => ");
                let body = if open_arm == Some(idx) {
                    let open = open
                        .take()
                        .expect("open `match` arm should consume open local once");
                    g.w.text(&open.name);
                    open.info
                } else {
                    g.ctx.synth = synth || open_arm.is_some();
                    g.expr(ty, max)
                };
                size = size.max(body.size);
                parts.push(body);
                g.scope.vars.truncate(vars);
            });
        }
        self.w.close();
        self.blocks -= 1;
        self.w.text(")");
        Info::of(&parts, size, true)
    }

    /// `(scrutinee is pattern)` with a refutable, binding-free pattern, drawn only from `mut_pick`
    /// so primary seed draws stay aligned.
    fn is_expr(&mut self) -> Info {
        let vars: Vec<(String, Ty, bool)> = self
            .scope
            .vars
            .iter()
            .filter(|v| match &v.ty {
                Ty::Bool | Ty::Int(_) | Ty::Char | Ty::String | Ty::Optional(_) => true,
                Ty::Enum { id, .. } => self.scope.enums[*id].variants.len() >= 2,
                _ => false,
            })
            .map(|v| (v.name.clone(), v.ty.clone(), !v.mutable))
            .collect();
        let (scrutinee, tested, pure) = if !vars.is_empty() && self.mut_pick(2) == 0 {
            vars[self.mut_pick(vars.len())].clone()
        } else {
            let (s, t) = match self.mut_pick(5) {
                0 => ("true".to_string(), Ty::Bool),
                1 => ("0".to_string(), Ty::Int(IntType::I64)),
                2 => ("'a'".to_string(), Ty::Char),
                3 => ("\"a\"".to_string(), Ty::String),
                _ => (
                    "Some(1)".to_string(),
                    Ty::Optional(Box::new(Ty::Int(IntType::I64))),
                ),
            };
            (s, t, true)
        };
        let pat = match &tested {
            Ty::Bool => {
                if self.mut_pick(2) == 0 {
                    "true".to_string()
                } else {
                    "false".to_string()
                }
            }
            Ty::Optional(_) => {
                if self.mut_pick(2) == 0 {
                    "None".to_string()
                } else {
                    "Some(_)".to_string()
                }
            }
            Ty::String => "\"a\"".to_string(),
            Ty::Char => "'a'..='z'".to_string(),
            Ty::Enum { id, .. } => {
                let idx = self.mut_pick(self.scope.enums[*id].variants.len());
                let v = &self.scope.enums[*id].variants[idx];
                if v.fields.is_empty() {
                    v.name.clone()
                } else {
                    let wilds = vec!["_"; v.fields.len()].join(", ");
                    format!("{}({wilds})", v.name)
                }
            }
            _ => "0".to_string(),
        };
        self.w.text(&format!("(({scrutinee}) is {pat})"));
        Info::of(&[], 0, pure)
    }

    fn match_scrutinee(&mut self, tested: &Ty) -> Info {
        match tested {
            // An optional of an optional has no value of its own type: a name of it, or
            // `Some` of an optional, is one.
            Ty::Optional(optional) if tested.least() == u64::MAX => {
                if self.has_name(tested, MAX_SIZE) && self.pick(2) == 0 {
                    self.name(tested, MAX_SIZE)
                } else {
                    self.w.text("Some(");
                    self.ctx.synth = true;
                    let value = self.expr(optional, MAX_SIZE);
                    self.w.text(")");
                    value
                }
            }
            _ => {
                self.ctx.synth = true;
                self.expr(tested, MAX_SIZE)
            }
        }
    }

    /// A type that a `match` tests by value: a `bool`, a number, a `char`, a `string` or an
    /// enum.
    fn matched(&mut self) -> Ty {
        let enums = self.scope.enums.len();
        // The enums share one choice with the other types.
        let choice = self.pick(MATCHED.len() + usize::from(enums > 0));
        if choice < MATCHED.len() {
            MATCHED[choice].clone()
        } else {
            let id = self.pick(enums);
            self.scope.enum_ty(id)
        }
    }

    /// Arms of the optional `ty`: the arms of its payload, each as written, which matches the
    /// value inside, or in `Some(..)`, which an optional payload needs; then, where they leave a
    /// value, now and then `Some(v)` or `Some(_)`; and now and then `None` among them. Exhaustive
    /// when `None` and each value are in arms without a guard.
    fn optional_arms(&mut self, ty: &Ty) -> (Vec<Arm>, bool) {
        let payload = ty.expect_optional();
        let (inner, mut covered) = match payload {
            Ty::Optional(_) => self.optional_arms(payload),
            Ty::Bool => self.bool_arms(ArmCount::Any),
            Ty::String => (self.word_arms(), false),
            Ty::Enum { .. } => self.variant_arms(payload, ArmCount::Any),
            _ => (self.range_arms(payload), false),
        };
        let nested = matches!(*payload, Ty::Optional(_));
        let mut arms = Vec::new();
        for arm in inner {
            let pattern = if nested || self.pick(2) == 0 {
                format!("Some({})", arm.pattern)
            } else {
                arm.pattern
            };
            arms.push(Arm { pattern, ..arm });
        }
        if !covered && self.pick(3) == 0 {
            let guard = self.pick(4) == 0;
            let mut binds = Vec::new();
            let inside = if self.pick(2) == 0 {
                "_".to_string()
            } else {
                let name = self.scope.fresh("v");
                binds.push((name.clone(), payload.clone()));
                name
            };
            arms.push(Arm {
                pattern: format!("Some({inside})"),
                binds,
                guard,
            });
            covered = !guard;
        }
        let none = self.pick(4) != 0;
        let guard = self.pick(4) == 0;
        if none {
            let at = self.pick(arms.len() + 1);
            let pattern = "None".to_string();
            let binds = Vec::new();
            arms.insert(
                at,
                Arm {
                    pattern,
                    binds,
                    guard,
                },
            );
        }
        (arms, covered && none && !guard)
    }

    /// The pattern of an `if let` or a `while let` on an optional of `payload`, and the name it
    /// binds to the payload, if any: a name or `_`, which unwraps; `Some(..)`; `None` when
    /// `none`; or a pattern of the value inside, as written or in `Some(..)`.
    pub(crate) fn let_pattern(&mut self, payload: &Ty, none: bool) -> (String, Option<String>) {
        match self.pick(8) {
            0 => ("_".to_string(), None),
            5 => {
                let name = self.scope.fresh("v");
                (format!("Some({name})"), Some(name))
            }
            6 if none && self.pick(2) == 0 => ("None".to_string(), None),
            6 => ("Some(_)".to_string(), None),
            7 => match self.refutable(payload, 0) {
                Some(inside) if self.pick(2) == 0 => (inside, None),
                inside => {
                    let inside = inside.unwrap_or_else(|| "_".to_string());
                    (format!("Some({inside})"), None)
                }
            },
            _ => {
                let name = self.scope.fresh("v");
                (name.clone(), Some(name))
            }
        }
    }

    /// Arms of `true`, `false` or both, each at most once; exhaustive when both come without
    /// a guard.
    fn bool_arms(&mut self, min_arms: ArmCount) -> (Vec<Arm>, bool) {
        let mut left = vec!["false", "true"];
        let mut covered = 0;
        let mut arms = Vec::new();
        for _ in 0..=self.pick(2) {
            if left.is_empty() {
                break;
            }
            let guard = self.pick(4) == 0;
            let pattern = if min_arms == ArmCount::Any && left.len() == 2 && self.pick(3) == 0 {
                let both = left.join(" | ");
                left.clear();
                covered += if guard { 0 } else { 2 };
                both
            } else {
                covered += usize::from(!guard);
                left.remove(self.pick(left.len())).to_string()
            };
            arms.push(Arm {
                pattern,
                binds: Vec::new(),
                guard,
            });
        }
        (arms, covered == 2)
    }

    /// Arms of string literals, each at most once, alone or two together.
    fn word_arms(&mut self) -> Vec<Arm> {
        let mut left: Vec<&str> = WORDS.to_vec();
        let mut arms = Vec::new();
        // Two arms take four words at most, which leaves one for a third.
        for _ in 0..=self.pick(2) {
            let mut pattern = left.remove(self.pick(left.len())).to_string();
            if !left.is_empty() && self.pick(3) == 0 {
                pattern += " | ";
                pattern += left.remove(self.pick(left.len()));
            }
            let guard = self.pick(4) == 0;
            arms.push(Arm {
                pattern,
                binds: Vec::new(),
                guard,
            });
        }
        arms
    }

    /// Arms of an integer type or a `char`: literals, ranges and alternatives of literals, each
    /// past the one before, so no two overlap.
    fn range_arms(&mut self, ty: &Ty) -> Vec<Arm> {
        let mut next = match ty {
            Ty::Int(int) if int.is_signed() => self.int(-3, 3),
            Ty::Int(_) => self.int(0, 3),
            _ => i64::from(b'a') + self.int(0, 3),
        };
        let mut arms = Vec::new();
        // Three arms of 6 values at most keep a `char` within the letters.
        for _ in 0..=self.pick(2) {
            let lo = next + self.int(0, 2);
            let (pattern, after) = self.range_pattern(ty, lo, true);
            next = after;
            let guard = self.pick(4) == 0;
            arms.push(Arm {
                pattern,
                binds: Vec::new(),
                guard,
            });
        }
        arms
    }

    /// A pattern of an `i64`, a `u8` or a `char` that matches `lo` and values above it only:
    /// a literal, `lo..hi`, `lo..=hi`, or, if `alternatives`, `lo | n`; and the least value
    /// above every value it matches.
    fn range_pattern(&mut self, ty: &Ty, lo: i64, alternatives: bool) -> (String, i64) {
        let use_byte = *ty == Ty::Int(IntType::U8) && self.pick(2) == 0;
        let text = |n: i64| match ty {
            Ty::Char => format!(
                "'{}'",
                char::from(u8::try_from(n).expect("a tested char should be a letter"))
            ),
            Ty::Int(IntType::U8) if use_byte => {
                let b = u8::try_from(n).expect("a tested u8 pattern should fit in u8");
                if b.is_ascii_alphanumeric() {
                    format!("b'{}'", b as char)
                } else {
                    format!("b'\\x{b:02x}'")
                }
            }
            _ => n.to_string(),
        };
        match self.pick(if alternatives { 4 } else { 3 }) {
            0 => (text(lo), lo + 1),
            1 => {
                let hi = lo + 1 + self.int(0, 3);
                (format!("{}..{}", text(lo), text(hi)), hi)
            }
            2 => {
                let hi = lo + self.int(0, 3);
                (format!("{}..={}", text(lo), text(hi)), hi + 1)
            }
            _ => {
                let other = lo + 1 + self.int(0, 2);
                (format!("{} | {}", text(lo), text(other)), other + 1)
            }
        }
    }

    /// Arms of the variants of the enum `ty`, each in one arm at most, alone or two together,
    /// which then bind nothing; exhaustive when each variant is in an arm without a guard whose
    /// pattern matches each of its values.
    fn variant_arms(&mut self, ty: &Ty, min_arms: ArmCount) -> (Vec<Arm>, bool) {
        let id = ty.expect_enum();
        let count = self.scope.enums[id].variants.len();
        let mut left: Vec<usize> = (0..count).collect();
        let mut covered = 0;
        let mut arms = Vec::new();
        for _ in 0..=self.pick(count) {
            if left.is_empty() {
                break;
            }
            let guard = self.pick(4) == 0;
            let first = left.remove(self.pick(left.len()));
            let mut binds = Vec::new();
            let can_merge =
                !(min_arms == ArmCount::AtLeastTwo && arms.is_empty() && left.len() == 1);
            let pattern = if !left.is_empty() && can_merge && self.pick(4) == 0 {
                let second = left.remove(self.pick(left.len()));
                let (a, a_total) = self.variant_pattern(ty, first, None, 0);
                let (b, b_total) = self.variant_pattern(ty, second, None, 0);
                covered += usize::from(a_total && !guard) + usize::from(b_total && !guard);
                format!("{a} | {b}")
            } else {
                let (pattern, total) = self.variant_pattern(ty, first, Some(&mut binds), 0);
                covered += usize::from(total && !guard);
                pattern
            };
            arms.push(Arm {
                pattern,
                binds,
                guard,
            });
        }
        (arms, covered == count)
    }

    /// `V` or `E.V` of the variant `v` of the enum `ty`.
    fn variant_head(&mut self, ty: &Ty, v: usize) -> String {
        let id = ty.expect_enum();
        let name = self.scope.enums[id].variants[v].name.clone();
        if self.pick(2) == 0 {
            name
        } else {
            // An alias of the enum is the enum, as a qualifier says.
            let enum_name = self.constructor(ty, ty.bare());
            format!("{enum_name}.{name}")
        }
    }

    /// Now and then `V1(..) | V2(..)` of two variants of one enum that both hold a `T`: both parts
    /// bind one new name to it, which is returned with its type and the enum's. Each other field
    /// of the first part may be refutable, and of the second part is `_`, which matches all of
    /// its variant. When the enum has two variants only and the first part matches all of its
    /// variant too, the alternative would always match (E0131), so the first part stands alone.
    pub(crate) fn alternative(&mut self) -> Option<(Ty, String, (String, Ty))> {
        if self.pick(2) == 0 {
            return None;
        }
        let mut pairs = Vec::new();
        for (id, e) in self.scope.enums.iter().enumerate() {
            for (v1, a) in e.variants.iter().enumerate() {
                for (v2, b) in e.variants.iter().enumerate() {
                    for (at, ty) in a.fields.iter().enumerate() {
                        if v1 != v2 && b.fields.contains(ty) {
                            pairs.push((id, v1, v2, at, ty.clone()));
                        }
                    }
                }
            }
        }
        if pairs.is_empty() {
            return None;
        }
        let (id, v1, v2, at, bound) = pairs.swap_remove(self.pick(pairs.len()));
        let ty = self.scope.enum_ty(id);
        let name = self.scope.fresh("v");
        let variants = &self.scope.enums[id].variants;
        let (first, second) = (variants[v1].fields.clone(), variants[v2].fields.clone());
        let count = variants.len();
        let mut total = true;
        let mut parts = Vec::new();
        for (i, field) in first.iter().enumerate() {
            if i == at {
                parts.push(name.clone());
                continue;
            }
            let refutable = if self.pick(2) == 0 {
                None
            } else {
                self.refutable(field, 1)
            };
            total &= refutable.is_none();
            parts.push(refutable.unwrap_or_else(|| "_".to_string()));
        }
        let head = self.variant_head(&ty, v1);
        let mut pattern = format!("{head}({})", parts.join(", "));
        if count > 2 || !total {
            let slot = second.iter().position(|field| *field == bound);
            let parts: Vec<&str> = (0..second.len())
                .map(|i| if Some(i) == slot { name.as_str() } else { "_" })
                .collect();
            let head = self.variant_head(&ty, v2);
            pattern = format!("{pattern} | {head}({})", parts.join(", "));
        }
        Some((ty, pattern, (name, bound)))
    }

    /// `V`, `E.V`, `V(p, ...)` or `E.V(p, ...)` of the variant `v` of the enum `ty`, binding
    /// names into `binds` if any; and whether it matches every value of the variant.
    pub(crate) fn variant_pattern(
        &mut self,
        ty: &Ty,
        v: usize,
        mut binds: Option<&mut Vec<(String, Ty)>>,
        depth: u32,
    ) -> (String, bool) {
        let id = ty.expect_enum();
        let fields = self.scope.enums[id].variants[v].fields.clone();
        let mut text = self.variant_head(ty, v);
        if fields.is_empty() {
            return (text, true);
        }
        let mut total = true;
        let mut parts = Vec::new();
        for field in &fields {
            let choice = self.pick(3);
            if choice == 1
                && let Some(binds) = binds.as_deref_mut()
            {
                let name = self.scope.fresh("v");
                binds.push((name.clone(), field.clone()));
                parts.push(name);
                continue;
            }
            let refutable = if choice == 0 {
                None
            } else {
                self.refutable(field, depth)
            };
            total &= refutable.is_none();
            parts.push(refutable.unwrap_or_else(|| "_".to_string()));
        }
        text = format!("{text}({})", parts.join(", "));
        (text, total)
    }

    /// A pattern that matches some values of `ty` but not all: a literal, a range, a variant,
    /// or for an optional `None`, `Some(..)` or a pattern of the value inside; none for a type
    /// only names and `_` match.
    fn refutable(&mut self, ty: &Ty, depth: u32) -> Option<String> {
        match ty {
            Ty::Int(int) => {
                let lo = if int.is_signed() {
                    self.int(-3, 9)
                } else {
                    self.int(0, 9)
                };
                Some(self.range_pattern(ty, lo, false).0)
            }
            Ty::Char => {
                let lo = i64::from(b'a') + self.int(0, 9);
                Some(self.range_pattern(ty, lo, false).0)
            }
            Ty::Bool => Some(if self.pick(2) == 0 { "false" } else { "true" }.to_string()),
            Ty::String => Some(WORDS[self.pick(WORDS.len())].to_string()),
            // An enum has two variants at least, so one variant's pattern leaves the other.
            Ty::Enum { id, .. } if depth < MAX_PATTERN_DEPTH => {
                let v = self.pick(self.scope.enums[*id].variants.len());
                Some(self.variant_pattern(ty, v, None, depth + 1).0)
            }
            Ty::Optional(payload) if depth < MAX_PATTERN_DEPTH => Some(match self.pick(3) {
                0 => "None".to_string(),
                pick => match self.refutable(payload, depth + 1) {
                    // A `None` inside would match the outer `None`, so only `Some` writes it.
                    Some(inside) if pick == 2 && !matches!(**payload, Ty::Optional(_)) => inside,
                    inside => format!("Some({})", inside.unwrap_or_else(|| "_".to_string())),
                },
            }),
            // A struct has no pattern (E0124).
            Ty::Enum { .. }
            | Ty::Float(_)
            | Ty::Unit
            | Ty::Array(_)
            | Ty::Optional(_)
            | Ty::Struct { .. } => None,
        }
    }
}

/// The locals, then the constants, of type `ty` that hold at most `max` chars. Each comes with
/// what a read of it is, and whether it is a local.
fn names<'s>(
    scope: &'s Scope,
    ty: &'s Ty,
    max: u64,
) -> impl Iterator<Item = (&'s str, Info, bool)> {
    let vars = scope
        .vars
        .iter()
        .filter(move |var| var.ty == *ty && var.size <= max)
        .map(|var| {
            let info = Info {
                pure: !var.mutable,
                ..Info::leaf(var.size)
            };
            (var.name.as_str(), info, true)
        });
    let consts = scope
        .consts
        .iter()
        .filter(move |c| c.ty == *ty && c.size <= max)
        .map(|c| {
            let value = matches!(c.ty, Ty::Int(_)).then_some(c.value);
            (c.name.as_str(), Info::literal(c.size, value), false)
        });
    vars.chain(consts)
}

fn ty_to_seed_type(ty: &Ty) -> Option<crate::types::Type> {
    match ty {
        Ty::Int(int) => Some(int.ty()),
        Ty::Float(float) => Some(float.ty()),
        Ty::Char => Some(crate::types::Type::CHAR),
        _ => None,
    }
}

fn seed_type_to_ty(ty: crate::types::Type) -> Option<Ty> {
    match ty.number_type() {
        Some(NumberType::Int(int)) => Some(Ty::Int(int)),
        Some(NumberType::Float(float)) => Some(Ty::Float(float)),
        None if ty == crate::types::Type::CHAR => Some(Ty::Char),
        None => None,
    }
}

fn conversion_sources(ty: &Ty, fallible: bool) -> impl Iterator<Item = Ty> {
    let to = ty_to_seed_type(ty);
    CONVERSIONS
        .iter()
        .filter(move |rule| Some(rule.to) == to && rule.fallible == fallible)
        .filter_map(|rule| seed_type_to_ty(rule.from))
}

fn has_conversion_source(ty: &Ty, fallible: bool) -> bool {
    conversion_sources(ty, fallible).next().is_some()
}

fn exact_sources(ty: &Ty) -> Vec<Ty> {
    conversion_sources(ty, false).collect()
}

fn fallible_sources(ty: &Ty) -> Vec<Ty> {
    let mut sources: Vec<Ty> = conversion_sources(ty, true).collect();
    if matches!(ty, Ty::Int(_)) {
        sources.push(Ty::String);
    }
    sources
}

/// The type of the member that `o?.m` reads to give `ty`, an optional: its payload, or `ty`
/// itself for an optional of an optional, since `?.` adds no layer to an optional member.
fn safe_member(ty: &Ty) -> &Ty {
    match ty {
        Ty::Optional(payload) if !matches!(**payload, Ty::Optional(_)) => payload,
        _ => ty,
    }
}

/// Whether `var` is an array whose elements are `ty`s of at most `max`.
fn holds(var: &Var, ty: &Ty, max: u64) -> bool {
    matches!(&var.ty, Ty::Array(element) if **element == *ty) && var.elem <= max
}

/// Whether an index into `var` reads a `ty` of at most `max` in bounds.
fn indexable(var: &Var, ty: &Ty, max: u64) -> bool {
    holds(var, ty, max) && var.len > 0
}

/// `n` with a `_` between each group of three digits.
fn separated(n: i64) -> String {
    let digits = n.to_string();
    let mut text = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            text.push('_');
        }
        text.push(digit);
    }
    text
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use arbitrary::Unstructured;

    use super::{
        FloatType, Gen, IntType, MAX_BLOCKS, MAX_NESTING, MAX_SIZE, Rule, SAFE_ELEMENT_EVERY,
        SLICE_EVERY, SLICE_LEN_EVERY, Ty, Var, arithmetic_value,
    };
    use crate::generate::writer::Rewrite;

    #[test]
    fn arithmetic_values_should_match_the_run_time() {
        // Each as `sisu build` runs it: division truncates, and a value outside its integer
        // width overflows.
        let (i8_ty, i32_ty, i64_ty) = (
            &Ty::Int(IntType::I8),
            &Ty::Int(IntType::I32),
            &Ty::Int(IntType::I64),
        );
        let (u8_ty, u16_ty, u64_ty) = (
            &Ty::Int(IntType::U8),
            &Ty::Int(IntType::U16),
            &Ty::Int(IntType::U64),
        );
        let overflow = Err("integer overflow");
        let cases = [
            (i64_ty, " + ", 2, 3, Ok(5)),
            (i64_ty, " - ", 2, 3, Ok(-1)),
            (i64_ty, " * ", 2, 3, Ok(6)),
            (i64_ty, " / ", -7, 2, Ok(-3)),
            (i64_ty, " % ", -7, 2, Ok(-1)),
            (i64_ty, " % ", 7, -2, Ok(1)),
            (i64_ty, " + ", i128::from(i64::MAX), 1, overflow),
            (i64_ty, " / ", i128::from(i64::MIN), -1, overflow),
            (i64_ty, " % ", i128::from(i64::MIN), -1, overflow),
            (i64_ty, " / ", 0, 0, Err("division by zero")),
            (i64_ty, " % ", 5, 0, Err("division by zero")),
            (u8_ty, " - ", 0, 1, overflow),
            (u8_ty, " + ", 255, 1, overflow),
            (u8_ty, " * ", 16, 16, overflow),
            (u8_ty, " / ", 7, 2, Ok(3)),
            (u8_ty, " + ", 254, 1, Ok(255)),
            (i8_ty, " + ", 127, 1, overflow),
            (i8_ty, " / ", -128, -1, overflow),
            (i8_ty, " % ", -128, -1, overflow),
            (u16_ty, " - ", 0, 1, overflow),
            (u16_ty, " + ", 65_535, 1, overflow),
            (u64_ty, " + ", i128::from(u64::MAX), 1, overflow),
            (
                u64_ty,
                " * ",
                i128::from(u64::MAX),
                i128::from(u64::MAX),
                overflow,
            ),
            (i32_ty, " + ", i128::from(i32::MAX), 1, overflow),
            (i32_ty, " / ", i128::from(i32::MIN), -1, overflow),
            (i32_ty, " - ", 10, 25, Ok(-15)),
        ];
        for (ty, op, l, r, value) in cases {
            let at = super::OPS.iter().position(|o| *o == op);
            let at = at.expect("each case should name an operator");
            assert_eq!(
                arithmetic_value(ty, at, l, r),
                value,
                "{l}{op}{r} on a {ty}"
            );
        }
    }

    /// The text between the parentheses of each `dbg(` call in `text`, the calls inside a
    /// call's argument included. A generated string holds no parenthesis, and no name ends in
    /// `dbg`.
    fn dbg_arguments(text: &str) -> Vec<&str> {
        let mut found = Vec::new();
        for (at, _) in text.match_indices("dbg(") {
            let start = at + "dbg(".len();
            let mut depth = 1;
            for (i, c) in text[start..].char_indices() {
                depth += i32::from(c == '(') - i32::from(c == ')');
                if depth == 0 {
                    found.push(&text[start..start + i]);
                    break;
                }
            }
        }
        found
    }

    /// No rewrite changes the argument of a `dbg`, since the line it writes holds that text. Each
    /// call in a program is in its rewritten copy as written. 300 seeds hold about 100 calls.
    /// Their arguments hold the sites that a rewrite would take.
    #[test]
    fn a_dbg_argument_should_stay_as_written_in_the_rewritten_copy() {
        let mut calls = 0;
        let mut rewritten_programs = 0;
        for n in 0..300 {
            let g = crate::generate::generate(&crate::generate::coverage::seed(n));
            let arguments = dbg_arguments(&g.program);
            calls += arguments.len();
            rewritten_programs += usize::from(!arguments.is_empty() && g.rewritten != g.program);
            for argument in arguments {
                let call = format!("dbg({argument})");
                assert!(
                    g.rewritten.contains(&call),
                    "seed {n}: {call}\n{}",
                    g.rewritten
                );
            }
        }
        assert!(calls >= 100, "{calls} calls");
        assert!(rewritten_programs >= 50, "{rewritten_programs} programs");
    }

    /// `echo` was reserved before `dbg`, and now is an ordinary name. Some locals take it, and the
    /// programs that name one still check, as a local never takes the name of one in scope.
    #[test]
    fn a_generated_local_should_sometimes_be_named_echo() {
        let named = (0..100)
            .map(|n| crate::generate::generate(&crate::generate::coverage::seed(n)).program)
            .filter(|program| program.contains("let echo") || program.contains("let mut echo"))
            .count();
        assert!(named >= 20, "{named} programs of 100 name a local echo");
    }

    /// A compound part may make a new enum instance, such as the `G<T>` that a generic call
    /// lowers. Seeds 29794 and 96755 once counted the nodes of that instance in the size of the
    /// part, and the size passed `max`.
    #[test]
    fn interpolate_should_not_count_the_enum_instances_that_its_part_makes() {
        for n in [29794, 96755] {
            crate::generate::generate(&crate::generate::coverage::seed(n));
        }
    }

    /// GIVEN the generator's range rule on an array type
    /// WHEN it writes a range from many bytes of data
    /// THEN each of the five forms of range comes up, and each has `a` as its start or in its end
    #[test]
    fn a_slice_should_be_written_in_each_form_of_range() {
        let ty = Ty::Array(Box::new(Ty::Int(IntType::I64)));
        let forms = ["[a..a + ", "[a..=a + ", "[a..]", "[..a + ", "[..=a + "];
        let mut seen = [false; 5];
        for bytes in byte_patterns() {
            let mut g = Gen::new(&bytes);
            g.rule(Rule::Slice, &ty, MAX_SIZE, false);
            let text = &g.w.out.program;
            assert!(text.starts_with("({ ") && text.ends_with(" })"), "{text}");
            for (form, seen) in forms.iter().zip(&mut seen) {
                *seen |= text.contains(form);
            }
        }
        assert_eq!(seen, [true; 5], "forms {forms:?}");
    }

    /// GIVEN an array expression at the deepest nesting, on the turn of the range rule
    /// WHEN the generator writes it
    /// THEN it writes no range, which opens a block and holds an expression of its own
    #[test]
    fn a_slice_should_not_be_written_at_the_deepest_nesting() {
        let ty = Ty::Array(Box::new(Ty::Int(IntType::I64)));
        for nesting in [0, MAX_NESTING] {
            let mut g = Gen::new(&[0; 32]);
            g.nesting = nesting;
            g.expressions = SLICE_EVERY - 1;
            g.expr(&ty, MAX_SIZE);
            let text = &g.w.out.program;
            assert_eq!(
                text.starts_with("({ "),
                nesting < MAX_NESTING,
                "{nesting}: {text}"
            );
        }
    }

    /// GIVEN the range rule on an array of arrays, one block short of the limit
    /// WHEN it writes the block, whose literal holds arrays on the turn of the range rule
    /// THEN the block counts as one, so no range comes inside it, and it is closed afterwards
    #[test]
    fn a_slice_should_count_its_block() {
        let ty = Ty::Array(Box::new(Ty::Array(Box::new(Ty::Int(IntType::I64)))));
        let mut g = Gen::new(&[1; 64]);
        g.blocks = MAX_BLOCKS - 1;
        g.expressions = SLICE_EVERY - 1;
        g.rule(Rule::Slice, &ty, MAX_SIZE, false);
        let text = &g.w.out.program;
        assert_eq!(text.matches("({ ").count(), 1, "{text}");
        assert_eq!(g.blocks, MAX_BLOCKS - 1);
    }

    /// The start of the `len` rule's text when its receiver is a range of a local.
    const LEN_OF_SLICE: &str = "((({ let a = ";

    /// Many byte patterns of data.
    fn byte_patterns() -> impl Iterator<Item = Vec<u8>> {
        (0..=255_u8).map(|byte| {
            (0..32_u8)
                .map(|i| byte.wrapping_mul(i + 1).wrapping_add(i))
                .collect()
        })
    }

    /// GIVEN an `[i64]` local `xs` and a `[string]` local `ys` in scope, on a turn of the slice of
    /// `len`
    /// WHEN the `len` rule writes from many bytes of data
    /// THEN the receiver is a range of `xs` or of `ys` in each of the five forms. The value is not
    /// pure. The rule leaves its block count and `synth` as it found them.
    #[test]
    fn len_should_slice_an_array_local_on_its_turn() {
        let forms = ["[a..a + ", "[a..=a + ", "[a..]", "[..a + ", "[..=a + "];
        let (mut seen, mut ints, mut strings) = ([false; 5], false, false);
        for bytes in byte_patterns() {
            let mut g = Gen::new(&bytes);
            for (name, element) in [("xs", Ty::Int(IntType::I64)), ("ys", Ty::String)] {
                let ty = Ty::Array(Box::new(element));
                g.scope
                    .vars
                    .push(Var::new(name.to_string(), ty, false, 4, 0, 0));
            }
            g.expressions = SLICE_LEN_EVERY;
            let info = g.rule(Rule::Len, &Ty::Int(IntType::I64), MAX_SIZE, false);
            let text = &g.w.out.program;
            assert!(
                text.starts_with(LEN_OF_SLICE) && text.ends_with("] })).len())"),
                "{text}"
            );
            let slice = |name: &str| {
                text.contains(&format!("% ({name}.len() + 1); "))
                    && text.contains(&format!("{name}["))
            };
            ints |= slice("xs");
            strings |= slice("ys");
            for (form, seen) in forms.iter().zip(&mut seen) {
                *seen |= text.contains(form);
            }
            assert!(!info.pure, "{text}");
            assert_eq!(g.blocks, 0, "{text}");
            assert!(!g.ctx.synth, "{text}");
        }
        assert!(ints && strings, "xs {ints}, ys {strings}");
        assert_eq!(seen, [true; 5], "forms {forms:?}");
    }

    /// GIVEN an `[i64]` local `xs` and a `[string]` local `ys` in scope, one expression past a turn
    /// of the slice of `len`
    /// WHEN the `len` rule writes from many bytes of data
    /// THEN the outer receiver is no range
    #[test]
    fn len_should_not_slice_off_its_turn() {
        for bytes in byte_patterns() {
            let mut g = Gen::new(&bytes);
            for (name, element) in [("xs", Ty::Int(IntType::I64)), ("ys", Ty::String)] {
                let ty = Ty::Array(Box::new(element));
                g.scope
                    .vars
                    .push(Var::new(name.to_string(), ty, false, 4, 0, 0));
            }
            g.expressions = SLICE_LEN_EVERY + 1;
            g.rule(Rule::Len, &Ty::Int(IntType::I64), MAX_SIZE, false);
            let text = &g.w.out.program;
            assert!(!text.starts_with(LEN_OF_SLICE), "{text}");
        }
    }

    /// GIVEN a `string` local `s`, an `i64` local `n` and an optional array local `o`, on a turn of
    /// the slice of `len`. An optional array is no array.
    /// WHEN the `len` rule writes from many bytes of data
    /// THEN no receiver is a range, and some text is `((s).len())`
    #[test]
    fn len_should_not_slice_without_an_array_local() {
        let mut of_s = false;
        for bytes in byte_patterns() {
            let mut g = Gen::new(&bytes);
            let optional = Ty::Optional(Box::new(Ty::Array(Box::new(Ty::Int(IntType::I64)))));
            for (name, ty) in [
                ("s", Ty::String),
                ("n", Ty::Int(IntType::I64)),
                ("o", optional),
            ] {
                g.scope
                    .vars
                    .push(Var::new(name.to_string(), ty, false, 4, 0, 0));
            }
            g.expressions = SLICE_LEN_EVERY;
            g.rule(Rule::Len, &Ty::Int(IntType::I64), MAX_SIZE, false);
            let text = &g.w.out.program;
            assert!(!text.starts_with(LEN_OF_SLICE), "{text}");
            of_s |= text == "((s).len())";
        }
        assert!(of_s, "no text is `((s).len())`");
    }

    /// GIVEN an `[i64]` local `xs` in scope, on a turn of the slice of `len`
    /// WHEN the `len` rule writes from many bytes of data, with nothing set, in one line, at the
    /// deepest nesting, and at the block limit
    /// THEN a receiver is a range with nothing set, and none is in the other three
    #[test]
    fn len_should_not_slice_in_one_line_at_the_deepest_nesting_or_at_the_block_limit() {
        let ty = Ty::Array(Box::new(Ty::Int(IntType::I64)));
        let limits = ["nothing", "one line", "nesting", "blocks"];
        for limit in limits {
            let mut sliced = false;
            for bytes in byte_patterns() {
                let mut g = Gen::new(&bytes);
                g.scope
                    .vars
                    .push(Var::new("xs".to_string(), ty.clone(), false, 4, 0, 0));
                g.expressions = SLICE_LEN_EVERY;
                match limit {
                    "one line" => g.ctx.one_line = true,
                    "nesting" => g.nesting = MAX_NESTING,
                    "blocks" => g.blocks = MAX_BLOCKS,
                    _ => {}
                }
                g.rule(Rule::Len, &Ty::Int(IntType::I64), MAX_SIZE, false);
                sliced |= g.w.out.program.starts_with(LEN_OF_SLICE);
            }
            assert_eq!(sliced, limit == "nothing", "{limit}");
        }
    }

    /// GIVEN an `[i64]` local `xs` of size 4 in scope
    /// WHEN the range rule writes from many bytes of data, with room for 4
    /// THEN each range that starts with `({ let a = ` is one block that slices `xs` after
    /// `% (xs.len() + 1); `. Some range starts so.
    #[test]
    fn a_slice_of_a_local_should_be_one_block_that_binds_a() {
        let ty = Ty::Array(Box::new(Ty::Int(IntType::I64)));
        let mut of_xs = false;
        for bytes in byte_patterns() {
            let mut g = Gen::new(&bytes);
            g.scope
                .vars
                .push(Var::new("xs".to_string(), ty.clone(), false, 4, 0, 0));
            g.rule(Rule::Slice, &ty, 4, false);
            let text = &g.w.out.program;
            assert_eq!(g.blocks, 0, "{text}");
            if text.starts_with("({ let a = ") {
                of_xs = true;
                assert!(text.ends_with("] })"), "{text}");
                assert_eq!(text.matches("({ ").count(), 1, "{text}");
                assert!(text.contains("% (xs.len() + 1); xs["), "{text}");
            }
        }
        assert!(of_xs, "no range is of `xs`");
    }

    /// GIVEN an `[i64]` local `xs` of 3 elements in scope
    /// WHEN the generator writes an `i64` on the turn of the safe-element rule
    /// THEN it reads `xs` through `first`, `last` or `get` under a default
    /// AND over many bytes of data each of the three comes up, and `get` takes an index from `-1`
    /// through `len + 1`
    #[test]
    fn a_safe_element_should_use_first_last_or_get_with_a_default() {
        let ty = Ty::Array(Box::new(Ty::Int(IntType::I64)));
        let (mut first, mut last, mut gets) = (false, false, [false; 6]);
        for bytes in byte_patterns() {
            let mut g = Gen::new(&bytes);
            g.scope
                .vars
                .push(Var::new("xs".to_string(), ty.clone(), false, 4, 0, 0));
            g.scope.vars[0].len = 3;
            g.scope.vars[0].elem = 1;
            g.expressions = SAFE_ELEMENT_EVERY - 1;
            g.expr(&Ty::Int(IntType::I64), MAX_SIZE);
            let text = &g.w.out.program;
            assert!(text.starts_with("(xs.") && text.contains(" ?? "), "{text}");
            first |= text.starts_with("(xs.first() ?? ");
            last |= text.starts_with("(xs.last() ?? ");
            for (at, seen) in (-1..=4).zip(&mut gets) {
                *seen |= text.starts_with(&format!("(xs.get({at}) ?? "));
            }
        }
        assert!(first && last, "first {first}, last {last}");
        assert_eq!(gets, [true; 6], "an index from -1 through len + 1");
    }

    /// GIVEN an `[i64]` local `xs` in scope on the turn of the safe-element rule
    /// WHEN the generator writes an `i64` at the deepest nesting, and below it
    /// THEN it reads `xs` through `first`, `last` or `get` below the deepest nesting only
    #[test]
    fn a_safe_element_should_not_be_written_at_the_deepest_nesting() {
        let ty = Ty::Array(Box::new(Ty::Int(IntType::I64)));
        for nesting in [0, MAX_NESTING] {
            let mut g = Gen::new(&[0; 32]);
            g.scope
                .vars
                .push(Var::new("xs".to_string(), ty.clone(), false, 4, 0, 0));
            g.nesting = nesting;
            g.expressions = SAFE_ELEMENT_EVERY - 1;
            g.expr(&Ty::Int(IntType::I64), MAX_SIZE);
            let text = &g.w.out.program;
            assert_eq!(
                text.starts_with("(xs.") && text.contains(" ?? "),
                nesting < MAX_NESTING,
                "{nesting}: {text}"
            );
        }
    }

    /// GIVEN an `[i64]` local `xs` of size 4 in scope
    /// WHEN the range rule writes a range over many bytes of data, with room for 4, and with room
    /// for 3
    /// THEN some range starts with `({ let a = `, the form of a range of a local, with room for 4.
    /// There `xs` fits exactly. None does with room for 3.
    #[test]
    fn a_slice_should_take_a_local_only_when_it_fits() {
        let ty = Ty::Array(Box::new(Ty::Int(IntType::I64)));
        for (max, expected) in [(4, true), (3, false)] {
            let mut of_xs = false;
            for bytes in byte_patterns() {
                let mut g = Gen::new(&bytes);
                g.scope
                    .vars
                    .push(Var::new("xs".to_string(), ty.clone(), false, 4, 0, 0));
                g.rule(Rule::Slice, &ty, max, false);
                of_xs |= g.w.out.program.starts_with("({ let a = ");
            }
            assert_eq!(of_xs, expected, "room for {max}");
        }
    }

    /// GIVEN the generator's offset rule
    /// WHEN it writes from many bytes of data
    /// THEN it writes the largest `i64` now and then, and otherwise a number below 100
    #[test]
    fn an_offset_should_sometimes_be_the_largest_i64_and_otherwise_small() {
        let (mut largest, mut small) = (false, false);
        for bytes in byte_patterns() {
            let text = Gen::new(&bytes).offset();
            if text == i64::MAX.to_string() {
                largest = true;
            } else {
                assert!(text.parse::<u64>().is_ok_and(|n| n < 100), "{text}");
                small = true;
            }
        }
        assert!(largest && small, "largest {largest}, small {small}");
    }

    /// GIVEN the generator's substring rule on `string`, with no string local in scope
    /// WHEN it writes from many bytes of data
    /// THEN it writes either `get` of a string that the block binds, with a default, or an index of
    /// an ASCII literal that the block binds, which no bound can cut; and each form of range
    /// comes up on the literal
    #[test]
    fn a_substring_should_index_an_ascii_literal_or_get_with_a_default() {
        let forms = ["[a..a + ", "[a..=a + ", "[a..]", "[..a + ", "[..=a + "];
        let mut seen = [false; 5];
        let (mut literals, mut gets) = (0, 0);
        for bytes in byte_patterns() {
            let mut g = Gen::new(&bytes);
            g.rule(Rule::StrSlice, &Ty::String, MAX_SIZE, false);
            let text = &g.w.out.program;
            assert!(
                text.starts_with("({ let t = ") && text.ends_with(" })"),
                "{text}"
            );
            if let Some((head, _)) = text.split_once("; let a = ")
                && text.contains("; t[")
            {
                let literal = head
                    .strip_prefix("({ let t = \"")
                    .and_then(|rest| rest.strip_suffix('"'))
                    .unwrap_or_else(|| panic!("a literal `t`: {text}"));
                assert!(
                    literal.is_ascii() && !literal.contains('\\'),
                    "an ASCII literal with no escape: {text}"
                );
                literals += 1;
                for (form, seen) in forms.iter().zip(&mut seen) {
                    *seen |= text.contains(form);
                }
            } else {
                assert!(
                    text.ends_with(" ?? \"\" })") && text.contains("t.get("),
                    "{text}"
                );
                gets += 1;
            }
        }
        assert!(literals > 0 && gets > 0, "{literals} literals, {gets} gets");
        assert_eq!(seen, [true; 5], "forms {forms:?}");
    }

    /// GIVEN the generator's substring rule on `string`, with a string local in scope
    /// WHEN it writes the block
    /// THEN it reads the local through `get`, with `""` where a bound cuts a character
    #[test]
    fn a_substring_of_a_local_should_use_get_with_a_default() {
        let mut found = false;
        for byte in 0..=255_u8 {
            let bytes = [byte; 32];
            let mut g = Gen::new(&bytes);
            g.scope
                .vars
                .push(Var::new("s".to_string(), Ty::String, false, 4, 0, 0));
            g.rule(Rule::StrSlice, &Ty::String, MAX_SIZE, false);
            let text = &g.w.out.program;
            if text.contains("s.get(") {
                assert!(text.ends_with(" ?? \"\" })"), "{text}");
                found = true;
            }
        }
        assert!(found, "no byte chose the local");
    }

    #[test]
    fn arithmetic_of_literals_should_be_known_and_fold() {
        let mut g = Gen::new(&[1, 5, 3, 2, 9, 4]);
        let info = g.rule(Rule::Arithmetic, &Ty::Int(IntType::I64), MAX_SIZE, false);
        assert_eq!(g.w.out.program, "(15 / 1)");
        assert_eq!((info.value, info.pure, info.folds), (Some(15), true, true));
    }

    #[test]
    fn u8_left_literal_should_be_bare_where_expected() {
        // With no expected type, `u8(n)` is a `u8` by its own type; with one, a bare literal is.
        for (synth, text) in [(false, "(15 / 1)"), (true, "(u8(15) / 1)")] {
            let mut g = Gen::new(&[1, 5, 3, 0]);
            let info = g.rule(Rule::Arithmetic, &Ty::Int(IntType::U8), MAX_SIZE, synth);
            assert_eq!(g.w.out.program, text);
            if !synth {
                assert_eq!(info.value, Some(15));
            }
        }
    }

    #[test]
    fn a_negated_literal_should_be_known_and_fold() {
        let mut g = Gen::new(&[]);
        let info = g.rule(Rule::Negate, &Ty::Int(IntType::I64), MAX_SIZE, false);
        assert_eq!(g.w.out.program, "(-(0))");
        assert_eq!((info.value, info.pure, info.folds), (Some(0), true, true));
    }

    #[test]
    fn float_negation_and_arithmetic_should_be_pure() {
        // Neither panics on a float, whose value the generator does not track.
        for float in [FloatType::F32, FloatType::F64] {
            for rule in [Rule::Negate, Rule::Arithmetic] {
                let mut g = Gen::new(&[]);
                let info = g.rule(rule, &Ty::Float(float), MAX_SIZE, false);
                assert!(
                    info.pure && info.folds,
                    "{float:?} {rule:?}: {}",
                    g.w.out.program
                );
            }
        }
    }

    #[test]
    fn a_wrapped_literal_should_not_fold() {
        // `0` where an `i64?` is expected: a constant of an optional type does not fold.
        let mut g = Gen::new(&[]);
        let info = g.rule(
            Rule::Wrap,
            &Ty::Optional(Box::new(Ty::Int(IntType::I64))),
            MAX_SIZE,
            false,
        );
        assert_eq!(g.w.out.program, "0");
        assert!(!info.folds);
    }

    #[test]
    fn a_wrap_should_be_written_with_or_without_some() {
        // The first byte picks the spelling.
        let ty = Ty::Optional(Box::new(Ty::Int(IntType::I64)));
        for (byte, text) in [(0, "0"), (1, "Some(0)"), (2, "Option.Some(0)")] {
            let bytes = [byte];
            let mut g = Gen::new(&bytes);
            g.rule(Rule::Wrap, &ty, MAX_SIZE, false);
            assert_eq!(g.w.out.program, text);
        }
    }

    #[test]
    fn a_none_should_be_written_with_or_without_its_enum() {
        for (byte, text) in [(0, "None"), (1, "Option.None"), (2, "Option<i64>.None")] {
            let bytes = [byte];
            let mut g = Gen::new(&bytes);
            g.none(&Ty::Int(IntType::I64));
            assert_eq!(g.w.out.program, text);
        }
    }

    #[test]
    fn a_type_should_be_spelled_with_a_question_mark_or_with_option() {
        // The first byte picks the spelling of the inner optional, the second the outer's.
        let ty = Ty::Array(Box::new(Ty::Optional(Box::new(Ty::Optional(Box::new(
            Ty::Int(IntType::I64),
        ))))));
        for (bytes, text) in [
            ([0, 0], "[i64??]"),
            ([1, 0], "[Option<i64>?]"),
            ([0, 1], "[Option<i64?>]"),
            ([1, 1], "[Option<Option<i64>>]"),
        ] {
            let mut g = Gen::new(&bytes);
            assert_eq!(g.spell(&ty), text, "{bytes:?}");
        }
    }

    #[test]
    fn a_wrapped_optional_of_an_optional_should_be_a_name_of_its_payload() {
        // The generator builds no `i64?` from nothing, so an `i64??` wraps only a name.
        let (payload, nested) = (
            Ty::Optional(Box::new(Ty::Int(IntType::I64))),
            Ty::Optional(Box::new(Ty::Optional(Box::new(Ty::Int(IntType::I64))))),
        );
        let mut g = Gen::new(&[]);
        let wraps = |g: &mut Gen<'_>| {
            let mut rules = Vec::new();
            g.compound_rules(&nested, MAX_SIZE, false, &mut rules);
            rules.iter().any(|r| matches!(r, Rule::Wrap))
        };
        assert!(!wraps(&mut g));
        g.scope
            .vars
            .push(Var::new("w".to_string(), payload, false, 0, 0, 0));
        assert!(wraps(&mut g));
        g.rule(Rule::Wrap, &nested, MAX_SIZE, false);
        assert_eq!(g.w.out.program, "w");
    }

    #[test]
    fn a_panicking_branch_should_take_each_form_but_index_no_optional_of_an_optional() {
        // A first byte of 63 makes the branch panic; the second picks the form, and the third
        // picks a `loop` around a `panic` when it is odd.
        let nested = Ty::Optional(Box::new(Ty::Optional(Box::new(Ty::Int(IntType::I64)))));
        for (ty, form, looped, text) in [
            (&Ty::Int(IntType::I64), 0, 0, "panic(\"\")"),
            (&Ty::Int(IntType::I64), 0, 1, "loop { panic(\"\") }"),
            (&Ty::Int(IntType::I64), 1, 0, "todo"),
            (&Ty::Int(IntType::I64), 2, 0, "([0][1])"),
            (&nested, 2, 0, "panic(\"\")"),
            (&nested, 2, 1, "loop { panic(\"\") }"),
        ] {
            let bytes = [63, form, looped];
            let mut g = Gen::new(&bytes);
            g.branch(ty, MAX_SIZE);
            assert_eq!(
                g.w.out.program, text,
                "{ty}, form {form}, loop byte {looped}"
            );
        }
    }

    #[test]
    fn a_safe_member_should_take_a_layer_off_one_layer_only() {
        let payload = Ty::Optional(Box::new(Ty::Int(IntType::I64)));
        let nested = Ty::Optional(Box::new(payload.clone()));
        assert_eq!(super::safe_member(&payload), &Ty::Int(IntType::I64));
        assert_eq!(super::safe_member(&nested), &nested);
    }

    #[test]
    fn an_if_typed_by_its_first_arm_should_not_swap() {
        // With no expected type, `(if false { (u8(0) ?? 0) } else { 0 })` is a `u8` by its first
        // arm; swapped, the bare `0` would make it an `i64`. Where the arms' type is not
        // inferred, or an expected type gives it, the arms swap.
        for (ty, synth, swaps) in [
            (Ty::Int(IntType::U8), true, false),
            (Ty::Int(IntType::I64), true, true),
            (Ty::Int(IntType::U8), false, true),
        ] {
            let mut g = Gen::new(&[]);
            g.ru = Unstructured::new(&[7; 64]);
            g.rule(Rule::If, &ty, MAX_SIZE, synth);
            let swapped = g.w.made.contains(&Rewrite::Swap);
            assert_eq!(
                swapped, swaps,
                "{ty} with synth {synth}: {}",
                g.w.out.rewritten
            );
        }
    }

    /// The text `rule` writes for `ty` from the seed `n`, with `part` of it, as the value of a
    /// `let` in a program, and the lines of the errors of E0050 that sit right after a `break `,
    /// the place of an untyped `break None`. Other errors do not count.
    fn untyped_breaks(
        rule: Rule,
        ty: &Ty,
        n: u64,
        part: impl Fn(&Gen<'_>) -> String,
    ) -> (String, String, Vec<usize>) {
        let data = crate::generate::coverage::seed(n);
        let mut g = Gen::new(&data);
        g.rule(rule, ty, MAX_SIZE, true);
        let (text, part) = (g.w.out.program.clone(), part(&g));
        let source = format!("fn main() {{\n    let _ = {text}\n}}\n");
        let (_, diagnostics) = crate::front_end::checked(&source);
        let lines = diagnostics
            .iter()
            .filter(|d| d.code().as_str() == "E0050")
            .filter(|d| source[..d.span().start()].ends_with("break "))
            .map(|d| 1 + source[..d.span().start()].matches('\n').count())
            .collect();
        (text, part, lines)
    }

    /// Below a later branch of an untyped `if`, the `break` value of an optional is self-typed,
    /// and a self-typed value must fit `max` (the `debug_assert` in `Gen::expr`). An optional of
    /// an optional has no such value, so `loop_fits` writes no `loop` of it. Seed 1639 with
    /// `string?` or `[string]?` writes `else { ({ ... let mut v17: char?? = ({ ... loop {`: a
    /// `char??` `loop` value, the initial value of a local, in a block of the `else` branch. It
    /// once reached `no char?? fits 0`.
    #[test]
    fn a_loop_value_below_an_untyped_branch_should_fit_its_max() {
        let data = crate::generate::coverage::seed(1639);
        for payload in [Ty::String, Ty::Array(Box::new(Ty::String))] {
            let ty = Ty::Optional(Box::new(payload));
            Gen::new(&data).rule(Rule::If, &ty, 3, true);
        }
    }

    /// GIVEN an `if` with no expected type, of an optional type
    /// WHEN a later arm holds a `loop` value
    /// THEN no `break` of it is an untyped `None`: the checker may type the `if` by a join, and
    ///   then gives the later arms no expected type
    #[test]
    fn a_loop_value_under_a_later_branch_of_an_untyped_if_should_give_typed_breaks() {
        // Seed 1224 once wrote `else if (!(true)) { ({ let mut v6 = 5 loop { ... break None ...`.
        let ty = Ty::Optional(Box::new(Ty::Int(IntType::I64)));
        let mut loops = 0;
        for n in std::iter::once(1224).chain(0..512) {
            // The first arm and the conditions do not count.
            let later = |g: &Gen<'_>| g.last_arms[1..].concat();
            let (text, later, untyped) = untyped_breaks(Rule::If, &ty, n, later);
            assert!(
                untyped.is_empty(),
                "seed {n}: untyped breaks at {untyped:?} in {text}"
            );
            loops += usize::from(later.contains("loop "));
        }
        assert!(loops > 0, "no seed writes a loop in a later arm");
    }

    /// GIVEN an equality of two operands, the first with no expected type
    /// WHEN the right operand holds a `loop` value
    /// THEN no `break` of it is an untyped `None`: the left operand may be typed by a join, and
    ///   then the right one has no expected type
    #[test]
    fn the_right_operand_of_an_equality_should_give_typed_breaks() {
        let mut loops = 0;
        // No seed below 256 gives the error at the base. Seed 667 is the first with a `loop` in
        // the right operand that gives it: `break Option.None` in a `match` arm, under a later
        // branch of an untyped `if`, which the flag of `if_expr` covers. Seed 11768 is the first
        // whose `break` is typed only because `equal` sets the flag: the `loop` is the right
        // operand, and the left operand is a joined `if`.
        for n in [667, 11768].into_iter().chain(0..256) {
            let right = |g: &Gen<'_>| g.last_right.clone();
            let (text, right, untyped) = untyped_breaks(Rule::Equal, &Ty::Bool, n, right);
            assert!(
                untyped.is_empty(),
                "seed {n}: untyped breaks at {untyped:?} in {text}"
            );
            loops += usize::from(right.contains("loop "));
        }
        assert!(loops > 0, "no seed writes a loop in a right operand");
    }

    #[test]
    fn a_panicking_step_of_literals_should_not_fold() {
        // Its parts fold, but a `const` lifted over it would not check (E0088), so the Const
        // rewrite must not take it.
        let mut g = Gen::new(&[1, 5, 3, 0, 0, 0]);
        let info = g.rule(Rule::Arithmetic, &Ty::Int(IntType::I64), MAX_SIZE, false);
        assert_eq!(g.w.out.program, "(15 / 0)");
        assert_eq!((info.value, info.pure, info.folds), (None, false, false));
    }

    /// Arms as (pattern, guarded).
    type Arms<'a> = &'a [(&'a str, bool)];

    #[test]
    fn optional_arms_should_cover_the_payload_as_written_or_in_some_and_none() {
        // Byte by byte: one `bool` arm, its guard, `false | true`, then whether it is written in
        // `Some(..)`; where the arms leave a value, a `Some(..)` arm, its guard and what it
        // binds; then `None`, its guard and its place among the arms.
        let ty = Ty::Optional(Box::new(Ty::Bool));
        // Each row: the bytes, the arms as (pattern, guarded), and whether they are exhaustive.
        let rows: [(&[u8], Arms<'_>, bool); 3] = [
            (
                &[0, 1, 0, 1, 1, 1, 0],
                &[("None", false), ("false | true", false)],
                true,
            ),
            (&[0, 1, 0, 0, 0, 0], &[("Some(false | true)", false)], false),
            (
                &[0, 0, 0, 1, 0, 1, 1, 1, 1, 2],
                &[("false | true", true), ("Some(v1)", false), ("None", false)],
                true,
            ),
        ];
        for (bytes, expected, exhaustive) in rows {
            let mut g = Gen::new(bytes);
            let (arms, found) = g.optional_arms(&ty);
            let arms: Vec<_> = arms.iter().map(|a| (a.pattern.as_str(), a.guard)).collect();
            assert_eq!((&arms[..], found), (expected, exhaustive), "{bytes:?}");
        }
    }

    #[test]
    fn a_let_pattern_on_an_optional_should_take_each_form() {
        // The first byte picks the form; with `6`, the second picks `None` where it may be
        // written; with `7`, the bytes after the value's pattern pick `Some(..)` around it.
        let rows: [(&[u8], bool, &str, Option<&str>); 9] = [
            (&[0], true, "_", None),
            (&[1], true, "v1", Some("v1")),
            (&[5], true, "Some(v1)", Some("v1")),
            (&[6, 0], true, "None", None),
            (&[6, 1], true, "Some(_)", None),
            (&[6, 0], false, "Some(_)", None),
            (&[7, 0, 0], true, "-3", None),
            (&[7, 0, 0, 1], true, "Some(-3)", None),
            (&[7, 0, 1], false, "-3..-2", None),
        ];
        for (bytes, none, pattern, bound) in rows {
            let mut g = Gen::new(bytes);
            let (found, name) = g.let_pattern(&Ty::Int(IntType::I64), none);
            assert_eq!(
                (found.as_str(), name.as_deref()),
                (pattern, bound),
                "{bytes:?}"
            );
        }
    }

    #[test]
    fn a_refutable_optional_pattern_should_write_none_some_or_the_value_inside() {
        // The first byte picks `None`, `Some(..)` or the value's own pattern, which an optional
        // payload writes in `Some(..)`, as its `None` would match the outer one. Below
        // `MAX_PATTERN_DEPTH` layers, `_` stands for the rest.
        let opt = |ty: Ty| Ty::Optional(Box::new(ty));
        let rows = [
            (opt(Ty::Int(IntType::I64)), 0, &[0][..], Some("None")),
            (opt(Ty::Int(IntType::I64)), 0, &[1], Some("Some(-3)")),
            (opt(Ty::Int(IntType::I64)), 0, &[2], Some("-3")),
            (opt(opt(Ty::Int(IntType::I64))), 0, &[2], Some("Some(None)")),
            (
                opt(opt(opt(Ty::Int(IntType::I64)))),
                0,
                &[1, 1],
                Some("Some(Some(_))"),
            ),
            (
                opt(Ty::Int(IntType::I64)),
                super::MAX_PATTERN_DEPTH,
                &[1],
                None,
            ),
        ];
        for (ty, depth, bytes, expected) in rows {
            let mut g = Gen::new(bytes);
            assert_eq!(
                g.refutable(&ty, depth).as_deref(),
                expected,
                "{ty}, {bytes:?}"
            );
        }
    }

    #[test]
    fn a_match_on_an_optional_of_an_optional_should_test_a_name_or_a_some() {
        // Byte by byte: an optional scrutinee, of a `bool`, of two layers, then a name of one
        // where a name fits.
        let nested = Ty::Optional(Box::new(Ty::Optional(Box::new(Ty::Bool))));
        for (named, bytes, start) in [
            (true, [0, 0, 0, 0], "(match w "),
            (true, [0, 0, 0, 1], "(match Some("),
            (false, [0, 0, 0, 0], "(match Some("),
        ] {
            let mut g = Gen::new(&bytes);
            if named {
                g.scope
                    .vars
                    .push(Var::new("w".to_string(), nested.clone(), false, 0, 0, 0));
            }
            g.match_expr(&Ty::Int(IntType::I64), MAX_SIZE, false);
            let program = &g.w.out.program;
            assert!(program.starts_with(start), "{bytes:?}: {program}");
        }
    }

    #[test]
    fn open_match_expr_should_produce_type_checking_patterns_with_at_least_two_arms() {
        use crate::diagnostic::Severity;
        use crate::generate::OpenLocal;
        use crate::generate::scope::{Enum, Variant};

        let unit_variant = |name: &str| Variant {
            name: name.to_string(),
            fields: Vec::new(),
            labels: Vec::new(),
            recursive: false,
            inferable: false,
        };
        let mut saw_non_bool = false;
        let mut saw_enum = false;
        for seed_id in 0u64..120 {
            let mut bytes = [0u8; 64];
            let mut state = seed_id.wrapping_add(1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            for slot in &mut bytes {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                *slot = (state >> 56) as u8;
            }
            let mut g = Gen::new(&bytes);
            g.scope.enums.push(Enum {
                variants: vec![unit_variant("Only")],
                least: 1,
                applied: None,
            });
            g.scope.enums.push(Enum {
                variants: vec![unit_variant("First"), unit_variant("Second")],
                least: 1,
                applied: None,
            });
            let open = OpenLocal {
                name: "v0".to_string(),
                ty: Ty::Int(IntType::I64),
                info: super::Info::leaf(0),
            };
            g.match_expr_open(&Ty::Int(IntType::I64), MAX_SIZE, true, open);
            let expr_text = std::mem::take(&mut g.w.out.program);
            g.optional_units();
            let helpers = g.w.out.program;
            let program = format!(
                "enum E0 {{\n    Only\n}}\nenum E1 {{\n    First\n    Second\n}}\nfn main() {{\n    let v0: i64 = 1\n    let _ = {expr_text}\n}}\n{helpers}"
            );
            let lexed = crate::lexer::lex(&program).expect("generated match should lex");
            let parsed = crate::parser::parse(lexed, false);
            assert!(
                parsed.checkable,
                "seed {seed_id} failed to parse:\n{program}"
            );
            let Some(main) = parsed.program.items.iter().find_map(|item| match item {
                crate::ast::Item::Function(func) if func.name.name.as_str() == "main" => Some(func),
                _ => None,
            }) else {
                panic!("seed {seed_id} missing main:\n{program}");
            };
            let Some(crate::ast::StmtKind::Let { init, .. }) =
                main.body.stmts.last().map(|s| &s.kind)
            else {
                panic!("seed {seed_id} missing match let:\n{program}");
            };
            let crate::ast::ExprKind::Match {
                scrutinee, arms, ..
            } = &init.kind
            else {
                panic!("seed {seed_id} expected match expr:\n{program}");
            };
            assert!(
                arms.len() >= 2,
                "seed {seed_id} emitted fewer than 2 match arms:\n{program}"
            );
            if !matches!(scrutinee.kind, crate::ast::ExprKind::Bool(_)) {
                saw_non_bool = true;
            }
            if expr_text.contains("E0.")
                || expr_text.contains("E1.")
                || expr_text.contains("First")
                || expr_text.contains("Second")
            {
                saw_enum = true;
            }
            let (_, diagnostics) = crate::front_end::checked(&program);
            let errors: Vec<_> = diagnostics
                .iter()
                .filter(|d| d.severity() == Severity::Error)
                .map(|d| d.code().as_str())
                .collect();
            assert!(
                errors.is_empty(),
                "seed {seed_id} produced type errors {errors:?}:\n{program}"
            );
        }
        assert!(saw_non_bool, "sweep should test non-bool scrutinees");
        assert!(saw_enum, "sweep should test enum scrutinees");
    }

    #[test]
    fn unit_negate_local_and_seed_type_edges_should_be_handled() {
        let g = Gen::new(&[0; 16]);
        assert!(!g.loop_fits(&Ty::Unit, 0));
        let mut rules = Vec::new();
        g.compound_rules(&Ty::Unit, 0, false, &mut rules);
        assert!(!rules.iter().any(|r| matches!(r, Rule::Coalesce)));
        assert_eq!(super::seed_type_to_ty(crate::types::Type::BOOL), None);

        // `Rule::Negate` on a local `i64` var (so `operand.value` is `None`).
        let mut saw_local = false;
        for byte in 0..=255_u8 {
            let bytes = [byte; 8];
            let mut g2 = Gen::new(&bytes);
            g2.scope.vars.push(Var::new(
                "n".to_string(),
                Ty::Int(IntType::I64),
                false,
                1,
                0,
                0,
            ));
            let info = g2.rule(Rule::Negate, &Ty::Int(IntType::I64), MAX_SIZE, false);
            if info.value.is_none() && g2.w.out.program.contains('n') {
                saw_local = true;
                break;
            }
        }
        assert!(saw_local, "Negate should pick local i64 variable");
    }

    fn top_level_split<'a>(text: &'a str, needle: &str) -> Option<(&'a str, &'a str)> {
        let mut depth = 0usize;
        for (idx, ch) in text.char_indices() {
            if ch == '(' {
                depth += 1;
            } else if ch == ')' {
                depth = depth.saturating_sub(1);
            }
            if depth == 0 && text[idx..].starts_with(needle) {
                return Some((&text[..idx], &text[idx + needle.len()..]));
            }
        }
        None
    }

    fn contains_ident(haystack: &str, ident: &str) -> bool {
        let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let mut from = 0;
        while let Some(rel) = haystack[from..].find(ident) {
            let (start, end) = (from + rel, from + rel + ident.len());
            if haystack[..start]
                .chars()
                .next_back()
                .is_none_or(|c| !is_word(c))
                && haystack[end..].chars().next().is_none_or(|c| !is_word(c))
            {
                return true;
            }
            from = end;
        }
        false
    }

    #[test]
    fn let_chain_should_not_hoist_later_clause() {
        // GIVEN seeds that emit both 2-clause `let`-chain shapes inside a statement
        let (mut saw_let_then_cond, mut saw_cond_then_let, mut saw_hoisted_in_clause0) =
            (false, false, false);
        for n in 0u64..1024 {
            let mut rng = n.wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_add(1);
            let mut next_byte = || {
                rng = rng
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                (rng >> 33).to_le_bytes()[0]
            };
            let bytes = [(); 64].map(|()| next_byte());
            let rbytes = [(); 64].map(|()| next_byte());
            let mut g = Gen::new(&bytes);
            g.ru = Unstructured::new(&rbytes);
            g.scope
                .vars
                .push(Var::new("flag".to_string(), Ty::Bool, false, 0, 0, 0));
            let mark = g.w.begin();
            let (_info, binding, has_let) = g.condition();
            let bound_name = binding.as_ref().map(|v| v.name.clone());
            g.w.end(mark, false);
            if !has_let {
                continue;
            }
            let (prog, rew) = (&g.w.out.program, &g.w.out.rewritten);
            // WHEN splitting hoisted `let r<n>` lines from the condition body
            let (needle, marker, is_let_first) =
                if prog.starts_with("let ") && top_level_split(prog, " && (").is_some() {
                    saw_let_then_cond = true;
                    (" && (", "\nlet ", true)
                } else if top_level_split(prog, ") && let ").is_some() {
                    saw_cond_then_let = true;
                    (") && let ", "\n(", false)
                } else {
                    continue;
                };
            let (hoisted, body) = match rew.rfind(marker) {
                Some(at) => (&rew[..at], &rew[at + 1..]),
                None => ("", rew.as_str()),
            };
            let (clause0, clause2) = top_level_split(body, needle)
                .expect("rewritten condition should keep both clauses");
            // THEN no `let r<n>` is hoisted from clause 2 (nor references the chain binding)
            for line in hoisted.lines() {
                let Some(rest) = line.strip_prefix("let ") else {
                    continue;
                };
                let name = rest.split(':').next().unwrap_or("").trim();
                assert!(
                    !contains_ident(clause2, name),
                    "rewritten hoisted `{name}` from clause 2 (let_first={is_let_first}) on seed {n}:\nprogram: {prog}\nrewritten: {rew}"
                );
                if contains_ident(clause0, name) {
                    saw_hoisted_in_clause0 = true;
                }
            }
            if let Some(name) = bound_name {
                assert!(
                    !contains_ident(hoisted, &name),
                    "rewritten hoisted chain binding `{name}` on seed {n}:\nprogram: {prog}\nrewritten: {rew}"
                );
            }
        }
        assert!(saw_let_then_cond, "sweep should hit `let p = e && (c)`");
        assert!(saw_cond_then_let, "sweep should hit `(c) && let p = e`");
        assert!(
            saw_hoisted_in_clause0,
            "sweep should exercise `Rewrite::Let` in clause 0"
        );
    }
}
