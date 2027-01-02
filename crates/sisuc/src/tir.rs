//! The typed tree: the checker's output, from which mir is lowered. Its S-expression printer backs
//! `--emit tir` and the checker tests.

use std::fmt;
use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::ast::angled;
use crate::graph::components;
use crate::number::{FloatType, IntType};
use crate::source::Span;

pub(crate) use crate::ast::{Align, CompareOp, UnaryOp};
use crate::types::{Head, write_args, write_method, write_type};
pub(crate) use crate::types::{Type, TypeArgs, TypeKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct LocalId(pub(crate) usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct FuncId(pub(crate) usize);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct StructId(pub(crate) usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct EnumId(pub(crate) usize);

/// How the compiler runs on a program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CompileMode {
    Check,
    Program,
    Test,
    Verify,
}

/// Which source construct produced a [`BranchCover`] or [`LoopCover`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CoverOrigin {
    If,
    LetElse,
    LogicalAnd,
    LogicalOr,
    Coalesce,
    OptionalChain,
    CompareChain,
}

/// Coverage metadata and assigned bitmap IDs for a two-outcome construct.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BranchCover {
    pub(crate) origin: CoverOrigin,
    /// Anchor span for the positive/first outcome.
    pub(crate) then_span: Span,
    /// Body span for the positive/first outcome, when present.
    pub(crate) then_body: Option<Span>,
    /// Anchor span for the negative/second outcome.
    pub(crate) else_span: Span,
    /// Body span for the negative/second outcome (`None` when omitted, such as implicit `else`).
    pub(crate) else_body: Option<Span>,
    /// Deciding header span used for diff overlap.
    pub(crate) header_span: Option<Span>,
    pub(crate) then_id: Option<u32>,
    pub(crate) else_id: Option<u32>,
}

/// Coverage metadata and assigned bitmap IDs for a loop header (`while`, `while let`, `for`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LoopCover {
    /// Anchor span (`while` or `for` keyword).
    pub(crate) span: Span,
    /// Loop header span.
    pub(crate) header_span: Span,
    /// Loop body block span.
    pub(crate) body_span: Span,
    pub(crate) body_id: Option<u32>,
    pub(crate) exit_id: Option<u32>,
}

/// What a valid `@test` attribute carries on a function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TestAttr {
    pub(crate) attr: Span,
    pub(crate) timeout_secs: Option<u32>,
    pub(crate) panic: Option<Box<str>>,
    pub(crate) skip: Option<Box<str>>,
}

/// How an attribute asks codegen to inline a function or method.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Inlining {
    #[default]
    Default,
    Always,
    Never,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct InterfaceId(pub(crate) usize);

/// The prelude's language interfaces and `Range<T>`, which the compiler maps operators, `print`,
/// interpolation, move-only structs, iteration, errors, and conversions to by name. Only the
/// checker sets them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LangInterfaces {
    pub(crate) display: InterfaceId,
    pub(crate) eq: InterfaceId,
    pub(crate) ord: InterfaceId,
    pub(crate) no_copy: InterfaceId,
    pub(crate) iterator: InterfaceId,
    pub(crate) iterable: InterfaceId,
    pub(crate) error: InterfaceId,
    pub(crate) convert: InterfaceId,
    pub(crate) range: StructId,
}

/// `==` and `!=` are `ExprKind::Equal`, comparisons are `ExprKind::Compare`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BinaryOp {
    Add,
    /// `+` on `i64`s that the checker emits only where it cannot overflow: a loop counter's
    /// step. No overflow check; codegen emits `add nsw`.
    AddUnchecked,
    Sub,
    Mul,
    Div,
    Rem,
    And,
    Or,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    ShlUnchecked,
    Shr,
    ShrUnchecked,
    ShrZero,
    ShrZeroUnchecked,
}

/// Byte order for numeric endian conversions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Endian {
    Little,
    Big,
    Native,
}

impl Endian {
    pub(crate) const fn suffix(self) -> &'static str {
        match self {
            Endian::Little => "le",
            Endian::Big => "be",
            Endian::Native => "ne",
        }
    }
}

/// A built-in method of float or integer types.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MathOp {
    Abs,
    Sqrt,
    Floor,
    Ceil,
    Trunc,
    Round,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Atan2,
    Exp,
    Ln,
    Log10,
    Log2,
    Pow,
    Hypot,
    Min,
    Max,
    Clamp,
    IsNan,
    IsFinite,
    IsInfinite,
    CountOnes,
    LeadingZeros,
    TrailingZeros,
    RotateLeft,
    RotateRight,
    WrappingAdd,
    WrappingSub,
    WrappingMul,
    CheckedAdd,
    CheckedSub,
    CheckedMul,
    CheckedDiv,
    CheckedRem,
    CheckedShl,
    CheckedShr,
    CheckedNeg,
    CheckedAbs,
    SaturatingAdd,
    SaturatingSub,
    SaturatingMul,
    SaturatingNeg,
    SaturatingAbs,
    WrappingNeg,
    WrappingAbs,
    WrappingShl,
    WrappingShr,
    CountZeros,
    LeadingOnes,
    TrailingOnes,
    SwapBytes,
    ReverseBits,
    ToBits,
    FromBits,
}

impl MathOp {
    /// The method's name, which the printer also uses.
    pub(crate) fn name(self) -> &'static str {
        match self {
            MathOp::Abs => "abs",
            MathOp::Sqrt => "sqrt",
            MathOp::Floor => "floor",
            MathOp::Ceil => "ceil",
            MathOp::Trunc => "trunc",
            MathOp::Round => "round",
            MathOp::Sin => "sin",
            MathOp::Cos => "cos",
            MathOp::Tan => "tan",
            MathOp::Asin => "asin",
            MathOp::Acos => "acos",
            MathOp::Atan => "atan",
            MathOp::Atan2 => "atan2",
            MathOp::Exp => "exp",
            MathOp::Ln => "ln",
            MathOp::Log10 => "log10",
            MathOp::Log2 => "log2",
            MathOp::Pow => "pow",
            MathOp::Hypot => "hypot",
            MathOp::Min => "min",
            MathOp::Max => "max",
            MathOp::Clamp => "clamp",
            MathOp::IsNan => "is_nan",
            MathOp::IsFinite => "is_finite",
            MathOp::IsInfinite => "is_infinite",
            MathOp::CountOnes => "count_ones",
            MathOp::LeadingZeros => "leading_zeros",
            MathOp::TrailingZeros => "trailing_zeros",
            MathOp::RotateLeft => "rotate_left",
            MathOp::RotateRight => "rotate_right",
            MathOp::WrappingAdd => "wrapping_add",
            MathOp::WrappingSub => "wrapping_sub",
            MathOp::WrappingMul => "wrapping_mul",
            MathOp::CheckedAdd => "checked_add",
            MathOp::CheckedSub => "checked_sub",
            MathOp::CheckedMul => "checked_mul",
            MathOp::CheckedDiv => "checked_div",
            MathOp::CheckedRem => "checked_rem",
            MathOp::CheckedShl => "checked_shl",
            MathOp::CheckedShr => "checked_shr",
            MathOp::CheckedNeg => "checked_neg",
            MathOp::CheckedAbs => "checked_abs",
            MathOp::SaturatingAdd => "saturating_add",
            MathOp::SaturatingSub => "saturating_sub",
            MathOp::SaturatingMul => "saturating_mul",
            MathOp::SaturatingNeg => "saturating_neg",
            MathOp::SaturatingAbs => "saturating_abs",
            MathOp::WrappingNeg => "wrapping_neg",
            MathOp::WrappingAbs => "wrapping_abs",
            MathOp::WrappingShl => "wrapping_shl",
            MathOp::WrappingShr => "wrapping_shr",
            MathOp::CountZeros => "count_zeros",
            MathOp::LeadingOnes => "leading_ones",
            MathOp::TrailingOnes => "trailing_ones",
            MathOp::SwapBytes => "swap_bytes",
            MathOp::ReverseBits => "reverse_bits",
            MathOp::ToBits => "to_bits",
            MathOp::FromBits => "from_bits",
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Program {
    pub(crate) enums: Vec<Enum>,
    /// Indexed by `StructId`. The checker builds it, and `mono` copies it and lays it out again.
    pub(crate) structs: Vec<Struct>,
    pub(crate) functions: Vec<Function>,
    /// Whether the checker recorded a type argument: a written one, or one a call inferred, or
    /// whether the user's file reaches a function, a class or an enum of the prelude: a call, a
    /// construction, a variant path or a type name. A program with none, and with no generic item
    /// of the user's, has nothing for `mono` to instantiate. Only the checker sets it.
    pub(crate) instantiates: bool,
    /// Compiler-synthesized `$entry` wrapper when `main` returns `unit | E`.
    pub(crate) entry: Option<FuncId>,
    /// Whether `mono` took its fast path, which instantiates nothing: the program then holds the
    /// user's items alone. `--emit tir` prints it. Only `mono` sets it.
    pub(crate) fast_path: bool,
    /// Where the prelude's items start in each list; the user's come first. Only the checker
    /// sets it.
    pub(crate) prelude: ItemCounts,
    /// Indexed by `InterfaceId`. Only the checker sets it.
    pub(crate) interfaces: Vec<Interface>,
    /// Every conformance of a class or an enum to an interface. Only the checker sets it.
    pub(crate) conformances: Conformances,
    /// Where each choice that writes an associated type or a type parameter is written: `mono`
    /// reports a walk that it cannot end there. Only the checker sets it.
    pub(crate) choice_ats: FxHashMap<ChoicePlace, Span>,
    /// Where the language interfaces are among `interfaces`. Only the checker sets it.
    pub(crate) lang: LangInterfaces,
    /// The layout of the table of each `any` type that the program names. Only `mono` sets it.
    pub(crate) any_layouts: Vec<AnyLayout>,
    /// The table of each type for each `any` type that a value converts to. Only `mono`
    /// sets it.
    pub(crate) any_tables: Vec<AnyTable>,
}

/// The interfaces that the table of the `any` type `any` holds methods for, each with its
/// arguments (without `Self`): the interface of `any` first, then each interface it inherits,
/// depth first, and `Display` last when `any` does not inherit it, since every table holds
/// `to_string`. The methods of the table follow this order, one for each requirement.
#[derive(Clone, Debug)]
pub(crate) struct AnyLayout {
    pub(crate) any: Type,
    pub(crate) interfaces: Vec<(InterfaceId, TypeArgs)>,
}

/// The table of the type `ty`, a class or any other value, for the `any` type `any`: for each
/// interface of the layout of `any`, the function that meets each of its requirements, `None` for
/// the `to_string` that the compiler writes.
#[derive(Clone, Debug)]
pub(crate) struct AnyTable {
    pub(crate) ty: Type,
    pub(crate) any: Type,
    pub(crate) methods: Vec<Vec<Option<FuncId>>>,
}

/// An interface, as the typed tree names it.
#[derive(Clone, Debug)]
pub(crate) struct Interface {
    pub(crate) name: String,
    /// The names of its requirements, in the order of `InterfaceCall::method`.
    pub(crate) methods: Vec<String>,
    /// The names of its associated types, in the order of `TypeKind::Assoc`'s index.
    pub(crate) assoc: Vec<String>,
    /// The interfaces it inherits, in the order of its list, each with its arguments over the
    /// interface's own parameters, `Self` first.
    pub(crate) inherits: Vec<(InterfaceId, TypeArgs)>,
    /// Per requirement, which non-`self` parameters are `move` parameters.
    pub(crate) move_params: Vec<Vec<bool>>,
}

impl Interface {
    /// Whether parameter `arg` (0-based after `self`) of `method` is a `move` parameter.
    pub(crate) fn is_move_param(&self, method: u32, arg: usize) -> bool {
        self.move_params
            .get(method as usize)
            .and_then(|params| params.get(arg))
            .copied()
            .unwrap_or(false)
    }
}

/// The place of a choice of an associated type: the interface, the index of the conformance among
/// those of the interface, and the index of the associated type among the interface's.
pub(crate) type ChoicePlace = (InterfaceId, usize, usize);

/// How a conformance meets one requirement of its interface: a method written for the target type,
/// or the interface's default body declared in `lang.sisu`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Meets {
    Own(FuncId),
    Default(FuncId),
}

impl Meets {
    /// Returns the underlying function id.
    pub(crate) fn func(self) -> FuncId {
        match self {
            Self::Own(id) | Self::Default(id) => id,
        }
    }
}

/// The conformance of the class or enum `target` to an interface with the arguments `args`
/// (without `Self`). `type_params` is how many type parameters of an `extend` block the target
/// binds: they are the `Param`s of `target` and `args`. `methods` hold, in the order of the
/// interface's requirements, the method that meets each; the list is complete only in a program
/// that checks without an error. `assoc` holds, in the order of the interface's associated types,
/// the type that the conformance chooses for each, over the same type parameters as `target`;
/// `None` where it chooses none, which is an error. `bounds` holds the bounds of each of the
/// block's type parameters, in order; it is empty when no parameter has one.
#[derive(Clone, Debug)]
pub(crate) struct Conformance {
    pub(crate) type_params: usize,
    pub(crate) target: Type,
    pub(crate) args: TypeArgs,
    pub(crate) methods: Vec<Meets>,
    pub(crate) assoc: Vec<Option<Type>>,
    pub(crate) bounds: Vec<Vec<ParamBound>>,
    /// Per type parameter, whether the conformance allows a move-only argument (`NoCopy`).
    /// Empty means every parameter requires a copyable type.
    pub(crate) no_copy: Vec<bool>,
}

/// An associated type equality binding `Assoc = Type` attached to a [`ParamBound`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AssocEq {
    pub(crate) declarer: InterfaceId,
    pub(crate) iargs: TypeArgs,
    pub(crate) k: u32,
    pub(crate) ty: Type,
}

/// A bound of a type parameter of a conformance block: the interface and its arguments (without
/// `Self`), over the same type parameters as the block's target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParamBound {
    pub(crate) interface: InterfaceId,
    pub(crate) args: TypeArgs,
    pub(crate) bindings: Vec<AssocEq>,
}

/// The conformances of a program, by interface. A target without parameters is indexed by its
/// exact type and the interface's arguments, and a target with parameters by its class or enum,
/// so that a lookup reads the exact entry and then only the generic targets of the receiver's
/// class or enum. A target
/// without parameters is indexed by its class or enum too, for a new target with parameters to
/// meet.
#[derive(Clone, Debug, Default)]
pub(crate) struct Conformances {
    list: Vec<Vec<Conformance>>,
    exact: FxHashMap<(InterfaceId, Type, TypeArgs), Vec<usize>>,
    exact_heads: FxHashMap<(InterfaceId, Head), Vec<usize>>,
    generic: FxHashMap<(InterfaceId, Head), Vec<usize>>,
    heads: FxHashMap<Head, Vec<InterfaceId>>,
    /// Prelude `(Iterator, Iterable)` pair for rule 3 during normalization, set by the checker.
    iterator_iterable: Option<(InterfaceId, InterfaceId)>,
    /// Move-only flags for structs and enums so normalization checks rule 3 copyability.
    move_only_structs: Vec<bool>,
    move_only_enums: Vec<bool>,
}

impl Conformances {
    /// Records the prelude `(Iterator, Iterable)` interfaces so normalization applies rule 3.
    pub(crate) fn set_iterator_iterable(&mut self, iterator: InterfaceId, iterable: InterfaceId) {
        self.iterator_iterable = Some((iterator, iterable));
    }

    /// Returns the prelude `(Iterator, Iterable)` interfaces when set.
    pub(crate) fn iterator_iterable(&self) -> Option<(InterfaceId, InterfaceId)> {
        self.iterator_iterable
    }

    /// Records move-only flags for structs and enums so rule 3 skips move-only types.
    pub(crate) fn set_move_only(&mut self, structs: Vec<bool>, enums: Vec<bool>) {
        self.move_only_structs = structs;
        self.move_only_enums = enums;
    }

    /// Whether `id` is move-only as recorded by `set_move_only`.
    pub(crate) fn is_move_only_struct(&self, id: StructId) -> bool {
        self.move_only_structs.get(id.0).copied().unwrap_or(false)
    }

    /// Whether `id` is move-only as recorded by `set_move_only`.
    pub(crate) fn is_move_only_enum(&self, id: EnumId) -> bool {
        self.move_only_enums.get(id.0).copied().unwrap_or(false)
    }

    /// Drops conformances that reference functions at or above `func_limit` (used by `mono`'s fast
    /// path after truncating unused prelude functions).
    pub(crate) fn prune_above(&mut self, func_limit: usize) {
        let kept: Vec<_> = self
            .list
            .iter()
            .enumerate()
            .flat_map(|(i, list)| {
                list.iter()
                    .filter(|c| c.methods.iter().all(|m| m.func().0 < func_limit))
                    .cloned()
                    .map(move |c| (InterfaceId(i), c))
            })
            .collect();
        let iterator_iterable = self.iterator_iterable;
        let move_only_structs = std::mem::take(&mut self.move_only_structs);
        let move_only_enums = std::mem::take(&mut self.move_only_enums);
        *self = Self::default();
        self.iterator_iterable = iterator_iterable;
        self.move_only_structs = move_only_structs;
        self.move_only_enums = move_only_enums;
        for (interface, conformance) in kept {
            self.add(interface, conformance);
        }
    }
    /// Adds `conformance` to those of `interface`, and gives its index among them. Its target is
    /// a class, a struct or an enum type.
    pub(crate) fn add(&mut self, interface: InterfaceId, conformance: Conformance) -> usize {
        if self.list.len() <= interface.0 {
            self.list.resize_with(interface.0 + 1, Vec::new);
        }
        let list = &mut self.list[interface.0];
        let index = list.len();
        let head = head_of(conformance.target)
            .expect("the target of a conformance should be a class, a struct or an enum type");
        if conformance.type_params == 0 {
            self.exact
                .entry((interface, conformance.target, conformance.args))
                .or_default()
                .push(index);
            self.exact_heads
                .entry((interface, head))
                .or_default()
                .push(index);
        } else {
            self.generic
                .entry((interface, head))
                .or_default()
                .push(index);
        }
        list.push(conformance);
        let interfaces = self.heads.entry(head).or_default();
        if !interfaces.contains(&interface) {
            interfaces.push(interface);
        }
        index
    }

    /// The conformance `index` of `interface`.
    pub(crate) fn get(&self, interface: InterfaceId, index: usize) -> &Conformance {
        &self.list[interface.0][index]
    }

    /// The conformance `index` of `interface`, to fill its methods.
    pub(crate) fn get_mut(&mut self, interface: InterfaceId, index: usize) -> &mut Conformance {
        &mut self.list[interface.0][index]
    }

    /// Every conformance, with its interface.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (InterfaceId, &Conformance)> {
        (self.list.iter().enumerate())
            .flat_map(|(i, list)| list.iter().map(move |c| (InterfaceId(i), c)))
    }

    /// The conformances of `interface` with the arguments `args` whose target is `ty`, which has
    /// no parameters.
    pub(crate) fn exact(&self, interface: InterfaceId, ty: Type, args: TypeArgs) -> &[usize] {
        (self.exact.get(&(interface, ty, args))).map_or(&[], Vec::as_slice)
    }

    /// The conformances of `interface` whose target has no parameters and names `head`.
    pub(crate) fn exact_of(&self, interface: InterfaceId, head: Head) -> &[usize] {
        (self.exact_heads.get(&(interface, head))).map_or(&[], Vec::as_slice)
    }

    /// The conformances of `interface` whose target has parameters and names `head`.
    pub(crate) fn generic(&self, interface: InterfaceId, head: Head) -> &[usize] {
        (self.generic.get(&(interface, head))).map_or(&[], Vec::as_slice)
    }

    /// The interfaces that have at least one conformance targeting `head`.
    pub(crate) fn interfaces_of(&self, head: Head) -> &[InterfaceId] {
        self.heads.get(&head).map_or(&[], Vec::as_slice)
    }
}

/// The struct, enum, or array constructor that `ty` is, if it is one.
pub(crate) fn head_of(ty: Type) -> Option<Head> {
    match ty.kind() {
        TypeKind::Struct(id, _) => Some(Head::Struct(id)),
        TypeKind::Enum(id, _) => Some(Head::Enum(id)),
        TypeKind::Array(_) => Some(Head::Array),
        TypeKind::String => Some(Head::String),
        _ => None,
    }
}

/// How many structs, enums and functions (methods too) come first in their lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ItemCounts {
    pub(crate) structs: usize,
    pub(crate) enums: usize,
    pub(crate) funcs: usize,
}

/// A struct: its fields, held inline, with no tag.
#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each bool tracks one independent layout or ownership property"
)]
pub(crate) struct Struct {
    pub(crate) name: String,
    /// Where the declaration names the struct. An instance of a generic struct has the span of
    /// its declaration.
    pub(crate) span: Span,
    /// Whether it is an instance of a generic struct, which `mono` makes.
    pub(crate) instance: bool,
    /// The names of its type parameters, in order; empty when it is not generic.
    pub(crate) type_params: Vec<String>,
    /// Each field, in declaration order. Its `label` is the field's name.
    pub(crate) fields: Vec<Payload>,
    /// Whether a value has counted parts: its component has a box, or a field is of a counted
    /// type (`layout_types`).
    pub(crate) counted: bool,
    /// The struct's strongly connected component of the holds-inline graph, when that component
    /// has a boxed field, as for `Enum::cycle`.
    pub(crate) cycle: Option<usize>,
    /// The reach flag of the struct's component, by the rule of `Enum::reaches`.
    pub(crate) reaches: bool,
    /// Whether the struct declares `NoCopy` or transitively holds a move-only value
    /// (`layout_types`).
    pub(crate) move_only: bool,
}

impl Struct {
    /// The name that `print` shows: the declared name, with no type arguments, as a
    /// constructor writes it.
    pub(crate) fn shown_name(&self) -> &str {
        // `mono` names an instance `Name<args>`, and `<` cannot occur in a name.
        self.name.split('<').next().unwrap_or(&self.name)
    }
}

/// An enum: a tag and its variant's payload, held inline.
#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each bool tracks one independent layout or ownership property"
)]
pub(crate) struct Enum {
    pub(crate) name: String,
    /// Where the declaration names the enum. An instance of a generic enum has the span of its
    /// declaration.
    pub(crate) span: Span,
    /// Whether it is an instance of a generic enum, which `mono` makes.
    pub(crate) instance: bool,
    /// The names of its type parameters, in order; empty when it is not generic.
    pub(crate) type_params: Vec<String>,
    pub(crate) variants: Vec<Variant>,
    /// Whether a value has counted parts: its component has a box, or a field is of a counted
    /// type.
    pub(crate) counted: bool,
    /// The enum's strongly connected component of the holds-inline graph, when that component
    /// has a boxed field.
    pub(crate) cycle: Option<usize>,
    /// The reach flag of the enum's component (ADR 0038). It is set when a payload field of a
    /// member, with each `?` removed, is counted and is none of these: a `string`, an enum of
    /// the same component, or an enum of another component whose flag is clear. With a clear
    /// flag, the source fixes the number of frames that a drop opens. With a set flag, a drop
    /// may reach a class or an array, and so start a chain of drops.
    pub(crate) reaches: bool,
    /// Whether the enum transitively holds a move-only value (`layout_types`).
    pub(crate) move_only: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Variant {
    pub(crate) name: String,
    pub(crate) fields: Vec<Payload>,
}

/// A payload field. A `boxed` one is stored behind a counted pointer, since its enum, or the
/// enum of its optional, holds the declaring enum inline (`layout_types`).
#[derive(Clone, Debug)]
pub(crate) struct Payload {
    pub(crate) ty: Type,
    /// The label the declaration gives the field (`w` in `Rect(w: i64, h: i64)`), which a
    /// printed value writes before the field.
    pub(crate) label: Option<String>,
    pub(crate) boxed: bool,
    pub(crate) rank: Rank,
}

/// Which pass of `layout_types` may box a payload field or a struct field, from its declared
/// type; kept through `mono`. Each rule that names an enum holds for a struct too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rank {
    /// It names no type parameter: `Two<Expr>` in `Expr`.
    Plain,
    /// It names a type parameter, and its own enum applied to its own parameters where
    /// `check::enums::inline_enums` looks (`check::enums::names_itself`): `Tree<T>` in `Tree`,
    /// `Wrap2<G<T>>` in `G`.
    Own,
    /// It names a type parameter, and otherwise, where `inline_enums` looks and with an argument
    /// that carries a parameter, an enum declaration on a cycle of such names with its own:
    /// `Wrap3<C<T>>` in `A` when `C<T>` holds `A<T>`.
    Open,
    /// It names a type parameter, and otherwise an enum declaration on a cycle of such names
    /// with its own, where `inline_enums` looks, only with arguments that carry none:
    /// `P2<T, Wrap2<i64>>` in `Wrap2`.
    Late,
    /// Any other field that holds an associated type: `T.Item`. Its choice may name the enum
    /// that holds it (`Item = E<W<T>>`), a cycle that no declared name shows.
    Assoc,
    /// Any other field that names a type parameter, never boxed: `Two<T>` in `Wrap2`, or `T`.
    Never,
}

#[derive(Clone, Debug)]
pub(crate) struct Function {
    pub(crate) name: String,
    /// Where the declaration names the function or method. An instance has the span of its
    /// declaration.
    pub(crate) span: Span,
    /// The type a method is declared on (`self`'s); `None` for a function.
    pub(crate) owner: Option<Type>,
    /// The interface, with its arguments, of the `extend` block that declares a method; `None`
    /// for every other function.
    pub(crate) conformance: Option<(InterfaceId, TypeArgs)>,
    /// A method's bare name, which `owner` and `conformance` write the rest of its name around
    /// (`write_method`). `None` for a function, and for an instance that `mono` named: its `name`
    /// is then the whole symbol.
    pub(crate) method: Option<String>,
    /// The names of the type parameters in scope: a method's owner's, then its own.
    pub(crate) type_params: Vec<String>,
    /// How many of `type_params` belong to the class or enum of a method.
    pub(crate) owner_params: usize,
    /// Whether the prelude writes the function. A prelude function takes its caller's location
    /// as two hidden parameters, so its run-time panics name the caller's line.
    pub(crate) prelude: bool,
    pub(crate) inlining: Inlining,
    pub(crate) test: Option<TestAttr>,
    pub(crate) cover_entry: Option<u32>,
    pub(crate) cover_header: Option<Span>,
    pub(crate) cover_body: Option<Span>,
    pub(crate) params: Vec<LocalId>,
    pub(crate) ret: Type,
    pub(crate) locals: Vec<Local>,
    pub(crate) body: Block,
    /// Whether `check::moves` must run on this function.
    pub(crate) needs_move_check: bool,
    /// Per parameter in `params`, whether it is a `move` parameter (or `move self` at slot 0).
    pub(crate) move_params: Vec<bool>,
    /// Captured outer values stored in a closure's environment; empty for non-closure functions.
    pub(crate) env: Vec<EnvSlot>,
    /// Whether this function is a lifted closure called through the indirect ABI (`env` first).
    pub(crate) is_closure: bool,
}

/// A captured outer local recorded on a closure expression in the enclosing function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Capture {
    pub(crate) local: LocalId,
    pub(crate) span: Span,
}

/// One environment slot of a lifted closure function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EnvSlot {
    pub(crate) ty: Type,
    pub(crate) local: LocalId,
}

impl Function {
    /// Whether parameter `index` (0-based in `params`) is a `move` parameter.
    pub(crate) fn is_move_param(&self, index: usize) -> bool {
        self.move_params.get(index).copied().unwrap_or(false)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Local {
    /// `None` for a local the checker made up.
    pub(crate) name: Option<String>,
    pub(crate) ty: Type,
    pub(crate) mutable: bool,
}

/// `value` is the last statement when it was an expression statement in `ast`.
#[derive(Clone, Debug)]
pub(crate) struct Block {
    pub(crate) stmts: Vec<Stmt>,
    pub(crate) value: Option<Box<Expr>>,
    pub(crate) ty: Type,
}

/// `Append` is `place += value` on a `string` field or element: its place is never a `Local`.
/// `Push` is `place.push(value)` on an array: `place` holds the array, and `span` is the call.
#[derive(Clone, Debug)]
pub(crate) enum Stmt {
    Let {
        local: LocalId,
        init: Expr,
    },
    Assign {
        place: Place,
        value: Expr,
        span: Span,
        cover: Vec<BranchCover>,
    },
    Append {
        place: Place,
        value: Expr,
        cover: Vec<BranchCover>,
    },
    Push {
        place: Place,
        value: Expr,
        span: Span,
        cover: Vec<BranchCover>,
    },
    /// `place op= value` where `place` contains a `Some` step: reads the old value after the
    /// first `?.` test, evaluates `value`, re-tests each `?.`, and runs `op` only when present.
    Compound {
        place: Place,
        op: BinaryOp,
        value: Expr,
        span: Span,
        cover: Vec<BranchCover>,
    },
    /// `let pattern = scrutinee else { else_block }`: when `test` fails, `else_block` runs, and it
    /// does not finish. When it passes, the locals that `test` binds are in scope to the end of
    /// the enclosing block.
    LetElse {
        scrutinee: Expr,
        test: LetElseTest,
        else_block: Block,
        cover: Option<Box<BranchCover>>,
    },
    /// `for item in iterable { body }` over an array, preserved so `check::moves` and MIR see the
    /// iterable place directly.
    ForArray {
        item: LocalId,
        iterable: Expr,
        body: Block,
        span: Span,
        cover: Option<Box<LoopCover>>,
    },
    /// `for item in iterable { body }` over an `Iterable` source. `mono` lowers a monomorphized
    /// `[T]` source to `ForArray` and every other type to a `while let` loop over `iter.next()`.
    ForIter {
        item: LocalId,
        iterable: Expr,
        body: Block,
        spec: Box<ForIterSpec>,
        span: Span,
        cover: Option<Box<LoopCover>>,
    },
    Expr(Expr),
}

/// Interface metadata for `Stmt::ForIter`, used when `mono` lowers a non-array `Iterable`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ForIterSpec {
    pub(crate) item_ty: Type,
    pub(crate) iter_ty: Type,
    pub(crate) iterable_interface: InterfaceId,
    pub(crate) iter_method: u32,
    pub(crate) iterator_interface: InterfaceId,
    pub(crate) next_method: u32,
}

/// What a `Stmt::LetElse` tests.
#[derive(Clone, Debug)]
pub(crate) enum LetElseTest {
    /// The scrutinee, an optional, holds a value, which `bind` takes.
    Some { bind: LocalId },
    /// The scrutinee, evaluated once into `temp` as a `Match` does, matches `pattern`, which
    /// binds `bindings`.
    Match {
        temp: LocalId,
        pattern: Pattern,
        bindings: Vec<LocalId>,
    },
}

#[derive(Clone, Debug)]
pub(crate) enum Place {
    Local(LocalId),
    /// Element `index` of the array in the place `base`.
    Index {
        base: Box<Place>,
        index: Expr,
    },
    /// Field `index` of the struct in the place `base`.
    StructField {
        base: Box<Place>,
        index: usize,
    },
    /// The value inside the optional that the place `base` stores: a write, compound write, or
    /// `push` goes there when it holds one, and does nothing when it does not.
    Some(Box<Place>),
}

#[derive(Debug)]
pub(crate) struct Expr {
    pub(crate) kind: ExprKind,
    pub(crate) ty: Type,
    pub(crate) span: Span,
    /// Whether a `Return`, `Break` or `Continue` sits anywhere inside. `Expr::new` sets it from
    /// the flags of the direct children, so a walk of the tree does not repeat at each level.
    /// Code that changes `kind` in place, or a block that an `Expr` holds, so that the result
    /// can exit when it could not before, or the reverse, sets it again with
    /// `Expr::refresh_exits`. A swap for `Wrap` or `ToAny` of the same child keeps the flag.
    exits: bool,
    /// Whether a `Move` or `move self` call sits anywhere inside.
    has_move: bool,
}

impl Expr {
    /// The expression of `kind`. Its cost is the number of its direct children.
    pub(crate) fn new(kind: ExprKind, ty: Type, span: Span) -> Self {
        let exits = kind.exits();
        let has_move = kind.has_move();
        Self {
            kind,
            ty,
            span,
            exits,
            has_move,
        }
    }

    /// A `None` of `ty` at `span` that keeps the place of a value checked out of the tree, with
    /// the exit flag of that value. Its parents then see a jump in the value before it goes back
    /// (see `check::join::put_back`).
    pub(crate) fn placeholder(ty: Type, span: Span, exits: bool, has_move: bool) -> Self {
        Self {
            kind: ExprKind::None,
            ty,
            span,
            exits,
            has_move,
        }
    }

    /// Whether a `Return`, `Break` or `Continue` sits anywhere inside, a nested loop included.
    pub(crate) fn exits(&self) -> bool {
        #[cfg(test)]
        EXIT_STEPS.set(EXIT_STEPS.get() + 1);
        self.exits
    }

    /// Whether a `Move` or `move self` call sits anywhere inside.
    pub(crate) fn has_move(&self) -> bool {
        self.has_move
    }

    /// Marks this expression as containing a `move self` call.
    pub(crate) fn mark_has_move(&mut self) {
        self.has_move = true;
    }

    /// Sets the flag again from the direct children, after code changed them in place.
    pub(crate) fn refresh_exits(&mut self) {
        self.exits = self.kind.exits();
        self.has_move = self.kind.has_move();
    }
}

#[cfg(test)]
thread_local! {
    /// How many times `Expr::exits` has been read on this thread. The constructor reads the flag
    /// of each direct child once, so the count is the work to set the flags.
    pub(crate) static EXIT_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
thread_local! {
    /// How many expressions have been cloned on this thread, each node of a tree once.
    pub(crate) static CLONED_EXPRS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A test build counts the nodes a clone copies.
impl Clone for Expr {
    fn clone(&self) -> Self {
        #[cfg(test)]
        CLONED_EXPRS.set(CLONED_EXPRS.get() + 1);
        Self {
            kind: self.kind.clone(),
            ty: self.ty,
            span: self.span,
            exits: self.exits,
            has_move: self.has_move,
        }
    }
}

/// The stream a `print` writes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stream {
    Stdout,
    Stderr,
}

/// A prelude-only runtime file operation, lowered to `sisu_file_*`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileOp {
    Read,
    Write,
    Text,
    Reason,
}

impl FileOp {
    /// The operation's name in printed TIR and MIR.
    pub(crate) fn name(self) -> &'static str {
        match self {
            FileOp::Read => "read",
            FileOp::Write => "write",
            FileOp::Text => "text",
            FileOp::Reason => "reason",
        }
    }
}

impl Stream {
    /// The runtime's symbol prefix for the stream's print functions.
    pub(crate) fn symbol_prefix(self) -> &'static str {
        match self {
            Stream::Stdout => "sisu_print",
            Stream::Stderr => "sisu_eprint",
        }
    }

    /// The stream's place in an array that holds one entry for each stream.
    pub(crate) fn index(self) -> usize {
        match self {
            Stream::Stdout => 0,
            Stream::Stderr => 1,
        }
    }

    /// The prelude function that writes to the stream.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Stream::Stdout => "print",
            Stream::Stderr => "eprint",
        }
    }
}

/// How an interpolation writes its part `part`: padded, and with `precision` decimals for an
/// `f64`, or laid out to fit 80 columns when `pretty`. A pretty part has no pad and no precision.
/// Its type makes a group (`conformance::makes_group`), or is a type parameter that may.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Format {
    pub(crate) part: usize,
    pub(crate) pad: Option<Pad>,
    pub(crate) precision: Option<u8>,
    pub(crate) pretty: bool,
}

/// Padding to `width` code points, the text aligned by `align`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pad {
    pub(crate) align: Align,
    pub(crate) width: u16,
    /// The spec has no alignment and the part's type is a type parameter or an associated type,
    /// so `align` is only a stand-in: `mono` sets the default of the type argument, a number on
    /// the right and any other value on the left, and clears the flag.
    pub(crate) by_type: bool,
}

impl Format {
    /// Whether the part is written plain: no pad, no precision and no layout. The checker and
    /// `mono` keep no such row, so a part has a row only if its spec changes the text.
    pub(crate) fn is_plain(&self) -> bool {
        self.pad.is_none() && self.precision.is_none() && !self.pretty
    }
}

/// The format as a spec: `>8.2`, or `#`.
impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.pretty {
            f.write_str("#")?;
        }
        if let Some(Pad { align, width, .. }) = self.pad {
            write!(f, "{}{width}", align.char())?;
        }
        if let Some(precision) = self.precision {
            write!(f, ".{precision}")?;
        }
        Ok(())
    }
}

/// A comparison operator in a 2-operand `assert` condition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AssertCompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl AssertCompareOp {
    pub(crate) fn text(self) -> &'static str {
        match self {
            AssertCompareOp::Eq => "==",
            AssertCompareOp::Ne => "!=",
            AssertCompareOp::Lt => "<",
            AssertCompareOp::Le => "<=",
            AssertCompareOp::Gt => ">",
            AssertCompareOp::Ge => ">=",
        }
    }
}

/// How a 2-operand comparison inside `assert` is dispatched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AssertCompareDispatch {
    Generated,
    NonePresence { negated: bool, none_on_left: bool },
    Method { func: FuncId, types: TypeArgs },
}

/// The condition inside `ExprKind::Assert`.
#[derive(Clone, Debug)]
pub(crate) enum AssertKind {
    Bool(Box<Expr>),
    Compare {
        op: AssertCompareOp,
        dispatch: AssertCompareDispatch,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
}

/// How `DynCall` passes each argument through an `any` table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DynArgMode {
    Owned,
    MoveOnlyRead,
    Mut,
}

#[derive(Clone, Debug)]
pub(crate) enum ExprKind {
    Int(i128),
    Float(f64),
    Bool(bool),
    /// A `char` literal.
    Char(char),
    /// A string literal, decoded and shared across instantiations.
    Str(Arc<str>),
    /// A byte string literal (`b"..."`, `br"..."`, `br#"..."#`), decoded and shared across
    /// instantiations.
    ByteStr(Arc<[u8]>),
    None,
    /// The value of type `unit` of a block with no tail, and of a `loop` that a bare `break` ends,
    /// where its value is used.
    Unit,
    Local(LocalId),
    Call {
        func: FuncId,
        /// The callee's type arguments, a method's receiver's first; `NONE` when it is not
        /// generic.
        types: TypeArgs,
        args: Vec<Expr>,
    },
    /// A call of the requirement `method` of `interface` on a receiver whose type is a type
    /// parameter: `iargs` are `Self` and then the interface's own arguments, `types` the
    /// requirement's own, and `args` hold the receiver first. `mono` replaces it with a `Call` of
    /// the conformance's method.
    InterfaceCall {
        interface: InterfaceId,
        iargs: TypeArgs,
        method: u32,
        types: TypeArgs,
        args: Vec<Expr>,
    },
    /// The variant `variant` of the enum `id`, holding `args` in declaration order.
    Variant {
        id: EnumId,
        variant: usize,
        args: Vec<Expr>,
    },
    /// A value of the struct `id`, holding `args` in declaration order.
    Struct {
        id: StructId,
        args: Vec<Expr>,
    },
    /// Field `index` of the struct value `base`.
    StructField {
        base: Box<Expr>,
        index: usize,
    },
    /// A `T` where a `T?` is expected.
    Wrap(Box<Expr>),
    /// A value of an object type, or of an `any` of another interface, where the `any` type of
    /// the node is expected.
    ToAny(Box<Expr>),
    /// A named user or prelude function used as a value, with its type arguments.
    FuncRef {
        func: FuncId,
        types: TypeArgs,
    },
    /// A closure lifted to `func` with captured outer locals.
    Closure {
        func: FuncId,
        types: TypeArgs,
        captures: Vec<Capture>,
    },
    /// An indirect call of the function value `callee` with `args`. `modes` says, for each of
    /// `args`, how the call passes it.
    CallValue {
        callee: Box<Expr>,
        args: Vec<Expr>,
        modes: Vec<DynArgMode>,
    },
    /// A call through the table of the receiver, an `any` value that `args` hold first, of the
    /// requirement `method` of `interface` with the arguments `iargs`. `mono` makes it from an
    /// `InterfaceCall` whose receiver is an `any` value. `modes` says, for each of `args`, how
    /// the call passes it.
    DynCall {
        interface: InterfaceId,
        iargs: TypeArgs,
        method: u32,
        args: Vec<Expr>,
        modes: Vec<DynArgMode>,
    },
    /// `u8(e)`, `i64(e)`, `char(e)` or `T(wrapping: e)`: `e` converted to the node's own type, a
    /// `u8?` or a `char?` for a conversion that can fail. `wrapping` keeps the low bits between
    /// integer types and never fails.
    Convert {
        operand: Box<Expr>,
        wrapping: bool,
    },
    /// `print(operand)` or `eprint(operand)`.
    Print {
        stream: Stream,
        operand: Box<Expr>,
    },
    /// `dbg(operand)`, of the operand's type. It writes `at`'s position, `text` (the operand's
    /// source as written) and the operand's value to standard error, and yields the value. `at`
    /// is the operand's span.
    Dbg {
        at: Span,
        text: Arc<str>,
        operand: Box<Expr>,
    },
    /// `panic(message)`, of type `never`; its span starts where the panic reports.
    Panic(Box<Expr>),
    /// `assert(cond)` or `assert(cond, message)`, of type `unit`. `at` is the call span and
    /// `text` is the normalized condition source.
    Assert {
        at: Span,
        text: Arc<str>,
        kind: AssertKind,
        message: Option<Box<Expr>>,
    },
    /// `read_line()`, of type `string?`.
    ReadLine,
    /// Calls `sisu_main_failed` with the formatted error lines and whether causes were truncated.
    MainFailed {
        lines: Box<Expr>,
        left_out: Box<Expr>,
    },
    /// Prelude-only `$type_name<T>()`, folded to a string literal in `mono`.
    TypeName(Type),
    /// `[a, b]`.
    ArrayLit(Vec<Expr>),
    /// `[value; len]`.
    ArrayFill {
        value: Box<Expr>,
        len: Box<Expr>,
    },
    /// `base[index]`.
    Index {
        base: Box<Expr>,
        index: Box<Expr>,
    },
    /// `base[start..end]`, or `..=` with `inclusive`: the part of the array `base` that the
    /// range covers, without a copy. A missing bound is `None`. `safe` is for a string's `get`,
    /// whose type is `string?`: a bad range gives `None` where the index stops the program.
    /// `span` is the whole range, where a panic reports.
    Slice {
        base: Box<Expr>,
        start: Option<Box<Expr>>,
        end: Option<Box<Expr>>,
        inclusive: bool,
        safe: bool,
        span: Span,
    },
    /// `base.len()`.
    Len(Box<Expr>),
    /// `base.chars()`: the code points of the string `base`, as a new `[char]`.
    Chars(Box<Expr>),
    /// `base.bytes()`: the UTF-8 bytes of the string `base`, as a new `[u8]`.
    Bytes(Box<Expr>),
    /// `value.to_{le,be,ne}_bytes()`: the byte representation of a number as a new `[u8]`.
    ToBytes {
        value: Box<Expr>,
        endian: Endian,
    },
    /// `T.from_{le,be,ne}_bytes(bytes)`: decodes `bytes` as `Option<T>`.
    FromBytes {
        bytes: Box<Expr>,
        target: crate::number::NumberType,
        endian: Endian,
    },
    /// `base.words()`: the runs of non-white-space characters of the string `base`, as a new
    /// `[string]`.
    Words(Box<Expr>),
    /// `base.lines()`: the lines of the string `base`, as a new `[string]`.
    Lines(Box<Expr>),
    /// Prelude-only file operation intrinsic (`file_read`, `file_write`, `file_text`,
    /// `file_reason`).
    File {
        op: FileOp,
        args: Vec<Expr>,
    },
    /// `string(base)`: a new string that encodes the `[char]` `base`.
    FromChars(Box<Expr>),
    /// `operands[0].op(operands[1..])`: a method of `f64` or `i64`, with the receiver first.
    Math {
        op: MathOp,
        operands: Vec<Expr>,
    },
    Unary {
        op: UnaryOp,
        operand: Box<Expr>,
    },
    /// `move operand`.
    Move {
        operand: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
        cover: Option<Box<BranchCover>>,
    },
    /// A string literal with interpolations: its text pieces as `Str`, and its expressions, in
    /// order, and the format of each part that has a spec, in part order.
    Interpolate {
        parts: Vec<Expr>,
        formats: Vec<Format>,
    },
    /// `lhs + rhs` on `string`s.
    Concat {
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Compare {
        operands: Vec<Expr>,
        ops: Vec<CompareOp>,
        cover: Vec<BranchCover>,
    },
    Equal {
        negated: bool,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    If {
        clauses: Vec<CondClause>,
        then_block: Block,
        else_block: Option<Box<Block>>,
        cover: Option<Box<BranchCover>>,
    },
    /// `if let bind = scrutinee { then } else { else }`; `bind` is in scope in `then_block`.
    IfSome {
        origin: Box<IfSomeOrigin>,
        bind: LocalId,
        scrutinee: Box<Expr>,
        then_block: Block,
        else_block: Option<Box<Block>>,
        cover: Option<Box<BranchCover>>,
    },
    /// `match scrutinee { arms }`: the scrutinee is evaluated once into `temp`, a local of its
    /// type that owns it, then the first arm whose pattern matches runs.
    Match {
        scrutinee: Box<Expr>,
        temp: LocalId,
        arms: Vec<Arm>,
        cover: Option<Box<BranchCover>>,
        cover_header: Option<Span>,
    },
    /// `scrutinee is pattern`, yielding a `bool` without moving or binding.
    Is {
        scrutinee: Box<Expr>,
        pattern: Box<Pattern>,
    },
    /// `loop { body }`. `crossed` says that a `break` inside a nested loop ends this one: only
    /// then does a walk for its `break` values enter the nested loops. `stashed` says that a
    /// `break` of this loop stays in an outer stash, so outer joins convert at the loop top. Only
    /// the checker reads these flags.
    Loop {
        body: Block,
        crossed: bool,
        stashed: bool,
        cover: Option<Box<LoopCover>>,
    },
    /// Leaves the loop `depth` loops out from the innermost one around it, giving it `value`.
    Break {
        depth: usize,
        value: Option<Box<Expr>>,
    },
    /// Starts the next pass of the loop `depth` loops out from the innermost one.
    Continue {
        depth: usize,
    },
    Return(Option<Box<Expr>>),
    Block(Block),
    /// `place.pop()`: removes and returns the last element of an array place as `T?`, or `None`.
    Pop {
        place: Box<Place>,
        span: Span,
    },
    /// A call with `mut` arguments (ADR 0043).
    /// The block around it binds, in hidden `let`s, the values of step 1.
    /// `muts` are the copy-ins, in argument order; `call` reads each temp at its `mut` position.
    /// `back` stores each temp back, in argument order.
    /// `apart` holds one entry per pair of marked parts on the same root that need a test.
    MutCall {
        call: Box<Expr>,
        muts: Vec<MutArg>,
        /// One statement per part, in the order of `muts`.
        /// Boxed to keep `tir::Expr` under clippy's `result_large_err` limit.
        back: Box<Block>,
        /// Each entry names its two `muts` indices and the index operand pairs to compare.
        apart: Vec<ApartTest>,
        /// Set for a `?.` `mut self` call on an optional receiver place.
        safe: Option<Box<SafeReceiver>>,
    },
}

/// One clause of a `tir::ExprKind::If` condition chain.
#[derive(Debug, Clone)]
pub(crate) enum CondClause {
    Cond {
        expr: Expr,
        /// Short-circuit probe on this clause's false edge in a multi-clause chain.
        cover: Option<Box<BranchCover>>,
    },
    LetSome {
        bind: LocalId,
        scrutinee: Expr,
        cover: Option<Box<BranchCover>>,
    },
    LetPattern {
        pattern: Pattern,
        bindings: Vec<LocalId>,
        scrutinee: Expr,
        irrefutable: bool,
        cover: Option<Box<BranchCover>>,
    },
}

impl CondClause {
    /// Returns the boolean or scrutinee expression evaluated by this clause.
    pub(crate) fn expr(&self) -> &Expr {
        match self {
            CondClause::Cond { expr, .. }
            | CondClause::LetSome {
                scrutinee: expr, ..
            }
            | CondClause::LetPattern {
                scrutinee: expr, ..
            } => expr,
        }
    }

    /// Returns a mutable reference to the expression evaluated by this clause.
    pub(crate) fn expr_mut(&mut self) -> &mut Expr {
        match self {
            CondClause::Cond { expr, .. }
            | CondClause::LetSome {
                scrutinee: expr, ..
            }
            | CondClause::LetPattern {
                scrutinee: expr, ..
            } => expr,
        }
    }

    /// Returns the locals bound by this clause.
    pub(crate) fn bindings(&self) -> &[LocalId] {
        match self {
            CondClause::Cond { .. } => &[],
            CondClause::LetSome { bind, .. } => std::slice::from_ref(bind),
            CondClause::LetPattern { bindings, .. } => bindings,
        }
    }

    /// Returns whether this clause is a `let` clause.
    pub(crate) fn is_let(&self) -> bool {
        !matches!(self, CondClause::Cond { .. })
    }

    /// Returns whether this clause is an irrefutable `LetPattern`.
    pub(crate) fn is_irrefutable(&self) -> bool {
        matches!(
            self,
            CondClause::LetPattern {
                irrefutable: true,
                ..
            }
        )
    }

    /// Returns this clause's coverage probe, if any.
    pub(crate) fn cover(&self) -> Option<&BranchCover> {
        match self {
            CondClause::Cond { cover, .. }
            | CondClause::LetSome { cover, .. }
            | CondClause::LetPattern { cover, .. } => cover.as_deref(),
        }
    }

    /// Returns a mutable reference to this clause's coverage probe slot.
    pub(crate) fn cover_mut(&mut self) -> &mut Option<Box<BranchCover>> {
        match self {
            CondClause::Cond { cover, .. }
            | CondClause::LetSome { cover, .. }
            | CondClause::LetPattern { cover, .. } => cover,
        }
    }
}

/// Where an `ExprKind::IfSome` came from, so `check::moves` can apply the right rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IfSomeOrigin {
    IfLet,
    Coalesce,
    SafeAccess { source: Span },
}

/// The optional receiver and deferred arguments of a `?.` `mut self` call.
#[derive(Clone, Debug)]
pub(crate) struct SafeReceiver {
    /// The optional receiver place, containing at least one `Place::Some`.
    pub(crate) place: Place,
    /// Argument and sibling `mut` operands that run only after the first `?.` test succeeds.
    pub(crate) lets: Block,
    /// The local that holds the receiver, a copy or a borrow, when `mono::plain_receiver`
    /// removes `muts[0]`.
    pub(crate) plain: Option<LocalId>,
    /// Optional-chain coverage points for this `?.` `mut self` call.
    pub(crate) cover: Vec<BranchCover>,
}

/// One run-time index test between the `mut` parts at `first` and `second` in `MutCall::muts`.
#[derive(Clone, Debug)]
pub(crate) struct ApartTest {
    pub(crate) first: usize,
    pub(crate) second: usize,
    pub(crate) pairs: Vec<(Expr, Expr)>,
}

/// How lowering passes one `MutArg` into and out of a `MutCall`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MutArgMode {
    /// Copies the place value into `temp`, reads `out`, and stores back.
    CopyIn,
    /// Lowering may take the place value into `temp` with no count; otherwise it copies.
    Take,
    /// Plain-`self` conformance receiver: reads or borrows the place with no `out` or store-back.
    Plain,
}

impl MutArgMode {
    pub(crate) fn is_take(self) -> bool {
        self == Self::Take
    }

    pub(crate) fn is_plain(self) -> bool {
        self == Self::Plain
    }
}

/// The copy-in of one `mut` argument of a `MutCall`.
#[derive(Clone, Debug)]
pub(crate) struct MutArg {
    /// Setup statements for this argument's base and indexes when kept in call order.
    pub(crate) setup: Vec<Stmt>,
    /// The value during the call.
    pub(crate) temp: LocalId,
    /// The place's value, read from the last kept object, or from the root.
    pub(crate) read: Expr,
    /// How lowering passes this argument into and out of the call.
    pub(crate) mode: MutArgMode,
    /// The span of the `mut` argument as written (including `mut`), for diagnostics.
    pub(crate) span: Span,
}

/// One arm of a `Match`. `bindings` holds each local its pattern binds, once, which every
/// alternative of an `Or` binds alike. `guard`, a `bool`, runs after the pattern matched.
#[derive(Clone, Debug)]
pub(crate) struct Arm {
    pub(crate) pattern: Pattern,
    pub(crate) bindings: Vec<LocalId>,
    pub(crate) guard: Option<Expr>,
    pub(crate) body: Block,
    /// False when earlier arms take every value the pattern matches (W0006).
    pub(crate) reachable: bool,
    /// True for the `_` arm that the checker makes for an `if let` on an enum without an `else`.
    /// Such an arm has no value, so the `match` gives no value to lift.
    pub(crate) made: bool,
    #[expect(
        clippy::struct_field_names,
        reason = "matches the design spec carrier field name"
    )]
    pub(crate) cover_arm: Option<u32>,
    pub(crate) cover_guard_false: Option<u32>,
    pub(crate) cover_span: Option<Span>,
    pub(crate) cover_guard_if: Option<Span>,
}

#[derive(Clone, Debug)]
pub(crate) struct Pattern {
    pub(crate) kind: PatternKind,
    pub(crate) span: Span,
}

#[derive(Clone, Debug)]
pub(crate) enum PatternKind {
    /// `_`.
    Wild,
    /// A name: binds the value at its position to the local.
    Bind(LocalId),
    /// The variant `variant` of the enum at its position, each field against its payload.
    Variant {
        variant: usize,
        fields: Vec<Pattern>,
    },
    /// The `bool` literal.
    Bool(bool),
    /// An `i64`, `u8` or `char` from `lo` through `hi`, a `char` as its code point; a literal
    /// is the range of one value.
    Range { lo: i128, hi: i128 },
    /// The `string` literal.
    Str(Arc<str>),
    /// Any of the alternatives, tried in order; none of them is an `Or`.
    Or(Vec<Pattern>),
    /// A value of the optional at its position, the pattern against the value inside.
    Some(Box<Pattern>),
    /// The `None` of the optional at its position.
    None,
}

impl Type {
    /// Whether a value of this type is an owned reference, or an enum or a struct with counted
    /// parts, which codegen counts. `enums` and `structs` are the program's.
    pub(crate) fn is_counted(self, enums: &[Enum], structs: &[Struct]) -> bool {
        match self.kind() {
            // An `any` is counted through its data pointer, an object or a box. A variable may be
            // counted: the checker asks before `write_back` puts its type in its place.
            TypeKind::String
            | TypeKind::Array(_)
            | TypeKind::Any(..)
            | TypeKind::Function(..)
            | TypeKind::Infer(_) => true,
            TypeKind::Enum(id, _) => enums[id.0].counted,
            TypeKind::Struct(id, _) => structs[id.0].counted,
            TypeKind::Optional(_) => self.without_optionals().is_counted(enums, structs),
            TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Param(..)
            | TypeKind::Assoc(..) => false,
        }
    }

    /// Whether a value of this type may be counted: it is, a type argument may make it so, or an
    /// open variable may settle to one.
    pub(crate) fn may_be_counted(self, enums: &[Enum], structs: &[Struct]) -> bool {
        self.is_counted(enums, structs) || self.has_param() || self.holds_infer()
    }

    /// Whether a value of this type is an array or a string, or one inside `?` at any depth:
    /// the values that a trim point checks (`Rvalue::Trim`), except a string literal, which
    /// `Lowering::placed` passes as it is.
    pub(crate) fn is_trimmable(self) -> bool {
        matches!(
            self.without_optionals().kind(),
            TypeKind::Array(_) | TypeKind::String
        )
    }

    /// The enum or struct that a field of this type holds inline unless boxed: `F` for `F` or
    /// `F?`. These are the edges of the holds-inline graph.
    pub(crate) fn inline_type(self) -> Option<Inline> {
        match self.without_optionals().kind() {
            TypeKind::Enum(id, _) => Some(Inline::Enum(id)),
            TypeKind::Struct(id, _) => Some(Inline::Struct(id)),
            _ => None,
        }
    }
}

/// Whether `block` contains any `ExprKind::Move` node anywhere inside it.
pub(crate) fn block_has_move(block: &Block) -> bool {
    let mut found = false;
    block.visit_nodes(&mut |node| {
        if let Node::Expr(e) = node
            && matches!(e.kind, ExprKind::Move { .. })
        {
            found = true;
        }
    });
    found
}

/// A type that a field holds inline: an enum or a struct, a node of the holds-inline graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Inline {
    Enum(EnumId),
    Struct(StructId),
}

impl Inline {
    /// The node of this type in the holds-inline graph, which numbers the `enums` enums
    /// first, then the structs.
    pub(crate) fn node(self, enums: usize) -> usize {
        match self {
            Inline::Enum(id) => id.0,
            Inline::Struct(id) => enums + id.0,
        }
    }

    /// The enum, when this is one.
    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub(crate) fn enum_id(self) -> Option<EnumId> {
        match self {
            Inline::Enum(id) => Some(id),
            Inline::Struct(_) => None,
        }
    }
}

/// Lays out `enums` and `structs`, whose field types are final. It boxes each payload field that
/// closes a cycle of the holds-inline graph. It sets each enum's `cycle`, `counted` and `reaches`
/// and each struct's `cycle`, `counted` and `reaches`. The graph numbers the enums first, then
/// the structs (`Inline::node`). A struct field has a `Rank` as a payload field has, and each
/// rule below that names an enum holds for a struct too. The box goes on the declaring enum's
/// own field rather than one inside a generic type. There is a pass per `Rank`: `Plain`, `Own`,
/// `Open`, `Late`, then `Assoc`. Each pass boxes its fields that are on a cycle of what the passes
/// before it left unboxed. A cycle that `Plain` leaves holds an `Own`, `Open` or `Late` field, or
/// an `Assoc` field. Take a cycle with no associated type. A generic field of one enum on it names
/// the declaration of the next, so the names close a cycle of declarations. The choice of an
/// associated type is a third source of enum names. It can name the enum that holds it: `Item =
/// E<W<T>>` for `A(T.Item)` in `E`. Only a field that holds an associated type reads a choice. So a
/// cycle that the earlier passes leave holds an `Assoc` field. The last pass boxes each `Assoc`
/// field that stays on a cycle. A `Never` field is never boxed. The ranks read names only, so a
/// type argument an enum never holds inline (unused, or only in an array or a class) still counts:
/// with `enum Two<T, U> { Both(T, T) }`, `Wrap2<T>.W: Two<T, Wrap2<T>>` is `Own`, and `G<i64>` in
/// `enum G<T> { P(Wrap2<G<T>>) }` boxes `Wrap2<G<i64>>.W` beside `G<i64>.P`, which alone would
/// break the cycle. And a `Late` declaring field that names its cycle only through closed names can
/// lose its box to an `Open` field inside the generic type: with `enum Wrap8<T> { W(P2<T, Y8<T>>) N
/// }` and `enum Y8<T> { V(P2<T, Wrap8<i64>>) N }`, `G<T>.P: P2<T, Wrap8<G<i64>>>` is `Late`, so the
/// `Open` pass boxes `Wrap8<G<i64>>.W` and leaves `G<i64>.P` inline. And a ring of two instances,
/// `E3<P3<i64, bool>>` and `E3<P3<bool, i64>>` with `Item = E3<P3<B, A>>`, gets a box on each,
/// where one box breaks the ring. Each of these places a box where it is not needed, and never
/// leaves a cycle unboxed. Every member of a component with a box is on that cycle, and counted,
/// though a member may hold its links inline.
pub(crate) fn layout_types(enums: &mut [Enum], structs: &mut [Struct]) {
    let count = enums.len();
    let edge = |p: &Payload| p.ty.inline_type().map(|held| held.node(count));
    // The holds-inline graph over the fields `keep` picks.
    let held =
        |enums: &[Enum], structs: &[Struct], keep: fn(&Payload) -> bool| -> Vec<Vec<usize>> {
            let enum_edges = enums.iter().map(|e| {
                let fields = e.variants.iter().flat_map(|v| &v.fields);
                fields.filter(|p| keep(p)).filter_map(edge).collect()
            });
            let struct_edges = structs.iter().map(|s| {
                s.fields
                    .iter()
                    .filter(|p| keep(p))
                    .filter_map(edge)
                    .collect()
            });
            enum_edges.chain(struct_edges).collect()
        };
    let component = components(&held(enums, structs, |_| true));
    let on_cycle =
        |p: &Payload, node: usize| edge(p).is_some_and(|f| component[f] == component[node]);
    for (e, info) in enums.iter_mut().enumerate() {
        for p in info.variants.iter_mut().flat_map(|v| &mut v.fields) {
            p.boxed = p.rank == Rank::Plain && on_cycle(p, e);
        }
    }
    for (s, info) in structs.iter_mut().enumerate() {
        for p in &mut info.fields {
            p.boxed = p.rank == Rank::Plain && on_cycle(p, count + s);
        }
    }
    // A program with only `Plain` and `Never` fields skips the later passes' graphs.
    let enum_fields = enums
        .iter()
        .flat_map(|e| &e.variants)
        .flat_map(|v| &v.fields);
    let mut ranked = enum_fields.chain(structs.iter().flat_map(|s| &s.fields));
    if ranked.any(|p| matches!(p.rank, Rank::Own | Rank::Open | Rank::Late | Rank::Assoc)) {
        for rank in [Rank::Own, Rank::Open, Rank::Late, Rank::Assoc] {
            let remaining = components(&held(enums, structs, |p| !p.boxed));
            let enum_fields = (enums.iter_mut().enumerate())
                .flat_map(|(e, info)| info.variants.iter_mut().map(move |v| (e, v)))
                .flat_map(|(e, v)| v.fields.iter_mut().map(move |p| (e, p)));
            let struct_fields = (structs.iter_mut().enumerate())
                .flat_map(|(s, info)| info.fields.iter_mut().map(move |p| (count + s, p)));
            for (node, p) in enum_fields.chain(struct_fields) {
                let on_cycle = edge(p).is_some_and(|f| remaining[f] == remaining[node]);
                p.boxed |= p.rank == rank && on_cycle;
            }
        }
    }
    let nodes = count + structs.len();
    let mut has_box = vec![false; nodes];
    for node in 0..nodes {
        has_box[component[node]] |= node_fields(enums, structs, node).any(|p| p.boxed);
    }
    // A component is numbered after every component it holds. It holds its own members only
    // when it has a box, so counting in component order sees each other held type counted.
    let mut order: Vec<usize> = (0..nodes).collect();
    order.sort_by_key(|&node| component[node]);
    // The reach flag of each component. The components a component holds are before it, so
    // their flags are final when it reads them. A type parameter sets the flag: it may be a class.
    let mut reaches = vec![false; nodes];
    for &node in &order {
        let boxed = has_box[component[node]];
        let counted =
            boxed || node_fields(enums, structs, node).any(|p| p.ty.may_be_counted(enums, structs));
        let sets = node_fields(enums, structs, node)
            .map(|p| p.ty.without_optionals())
            .any(|ty| match (ty.kind(), ty.inline_type()) {
                (TypeKind::String, _) => false,
                (_, Some(held)) if component[held.node(count)] == component[node] => false,
                (_, Some(held)) => reaches[component[held.node(count)]],
                _ => ty.may_be_counted(enums, structs),
            });
        reaches[component[node]] |= sets;
        if node < count {
            enums[node].cycle = boxed.then_some(component[node]);
            enums[node].counted = counted;
        } else {
            structs[node - count].cycle = boxed.then_some(component[node]);
            structs[node - count].counted = counted;
        }
    }
    for (e, info) in enums.iter_mut().enumerate() {
        info.reaches = reaches[component[e]];
    }
    for (s, info) in structs.iter_mut().enumerate() {
        info.reaches = reaches[component[count + s]];
    }
    propagate_move_only(enums, structs, &[]);
}

/// Propagates `move_only` backward from every struct and enum (plus `extra` `(holder, held)`
/// edges from generic type arguments).
pub(crate) fn propagate_move_only(
    enums: &mut [Enum],
    structs: &mut [Struct],
    extra: &[(usize, usize)],
) {
    let count = enums.len();
    let nodes = count + structs.len();
    let mut holders = vec![Vec::new(); nodes];
    let mut seen = FxHashSet::default();
    let mut stack = Vec::new();
    for node in 0..nodes {
        for p in node_fields(enums, structs, node) {
            p.ty.for_each_value_holder(&mut seen, &mut stack, &mut |head| match head {
                Head::Enum(id) => holders[id.0].push(node),
                Head::Struct(id) => holders[count + id.0].push(node),
                Head::Interface(_) | Head::Assoc(..) | Head::Array | Head::String => {}
            });
        }
    }
    for &(holder, held) in extra {
        holders[held].push(holder);
    }
    let mut move_only = vec![false; nodes];
    let mut work = Vec::new();
    for (e, info) in enums.iter().enumerate() {
        if info.move_only {
            move_only[e] = true;
            work.push(e);
        }
    }
    for (s, info) in structs.iter().enumerate() {
        if info.move_only {
            let node = count + s;
            move_only[node] = true;
            work.push(node);
        }
    }
    while let Some(held) = work.pop() {
        for &holder in &holders[held] {
            if !move_only[holder] {
                move_only[holder] = true;
                work.push(holder);
            }
        }
    }
    for (e, info) in enums.iter_mut().enumerate() {
        info.move_only = move_only[e];
    }
    for (s, info) in structs.iter_mut().enumerate() {
        info.move_only = move_only[count + s];
    }
}

/// The nodes that node `node` of the holds-inline graph (`Inline::node`) holds inline: each
/// unboxed field of an enum or a struct type, or of its optional.
pub(crate) fn held_inline<'a>(
    enums: &'a [Enum],
    structs: &'a [Struct],
    node: usize,
) -> impl Iterator<Item = usize> + 'a {
    (node_fields(enums, structs, node).filter(|p| !p.boxed))
        .filter_map(|p| p.ty.inline_type().map(|held| held.node(enums.len())))
}

/// The fields of node `node` of the holds-inline graph of `layout_types`: the payload fields of
/// an enum, or the fields of a struct.
fn node_fields<'a>(
    enums: &'a [Enum],
    structs: &'a [Struct],
    node: usize,
) -> impl Iterator<Item = &'a Payload> {
    let (variants, own): (&[Variant], &[Payload]) = match node.checked_sub(enums.len()) {
        None => (&enums[node].variants, &[]),
        Some(s) => (&[], &structs[s].fields),
    };
    variants.iter().flat_map(|v| &v.fields).chain(own)
}

impl ExprKind {
    /// Whether a `Return`, `Break` or `Continue` sits anywhere inside, from the flags of the
    /// direct children.
    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive match over every `ExprKind` variant"
    )]
    fn exits(&self) -> bool {
        match self {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::ByteStr(_)
            | ExprKind::None
            | ExprKind::Unit
            | ExprKind::ReadLine
            | ExprKind::TypeName(_)
            | ExprKind::Local(_)
            | ExprKind::FuncRef { .. }
            | ExprKind::Closure { .. } => false,
            ExprKind::Break { .. } | ExprKind::Continue { .. } | ExprKind::Return(_) => true,
            ExprKind::CallValue { callee, args, .. } => {
                callee.exits() || args.iter().any(Expr::exits)
            }
            ExprKind::Call { args, .. }
            | ExprKind::InterfaceCall { args, .. }
            | ExprKind::DynCall { args, .. }
            | ExprKind::Struct { args, .. }
            | ExprKind::Variant { args, .. }
            | ExprKind::File { args, .. } => args.iter().any(Expr::exits),
            ExprKind::Compare { operands, .. }
            | ExprKind::Math { operands, .. }
            | ExprKind::ArrayLit(operands)
            | ExprKind::Interpolate {
                parts: operands, ..
            } => operands.iter().any(Expr::exits),
            ExprKind::StructField { base: operand, .. }
            | ExprKind::Len(operand)
            | ExprKind::Chars(operand)
            | ExprKind::Bytes(operand)
            | ExprKind::ToBytes { value: operand, .. }
            | ExprKind::FromBytes { bytes: operand, .. }
            | ExprKind::Words(operand)
            | ExprKind::Lines(operand)
            | ExprKind::FromChars(operand)
            | ExprKind::Wrap(operand)
            | ExprKind::ToAny(operand)
            | ExprKind::Convert { operand, .. }
            | ExprKind::Print { operand, .. }
            | ExprKind::Dbg { operand, .. }
            // A panic ends the process, so nothing before it needs binding for a release.
            | ExprKind::Panic(operand)
            | ExprKind::Unary { operand, .. }
            | ExprKind::Move { operand } => operand.exits(),
            ExprKind::Pop { place, .. } => place.exits(),
            ExprKind::Assert { kind, message, .. } => {
                let cond_exits = match kind {
                    AssertKind::Bool(cond) => cond.exits(),
                    AssertKind::Compare { lhs, rhs, .. } => lhs.exits() || rhs.exits(),
                };
                cond_exits || message.as_ref().is_some_and(|m| m.exits())
            }
            ExprKind::Binary { lhs, rhs, .. }
            | ExprKind::MainFailed {
                lines: lhs,
                left_out: rhs,
            }
            | ExprKind::Concat { lhs, rhs }
            | ExprKind::Equal { lhs, rhs, .. }
            | ExprKind::ArrayFill {
                value: lhs,
                len: rhs,
            }
            | ExprKind::Index {
                base: lhs,
                index: rhs,
            } => lhs.exits() || rhs.exits(),
            ExprKind::If {
                clauses,
                then_block,
                else_block,
                ..
            } => {
                clauses.iter().any(|c| c.expr().exits())
                    || then_block.exits()
                    || else_block.as_deref().is_some_and(Block::exits)
            }
            ExprKind::IfSome {
                scrutinee,
                then_block,
                else_block,
                ..
            } => {
                scrutinee.exits()
                    || then_block.exits()
                    || else_block.as_deref().is_some_and(Block::exits)
            }
            ExprKind::Match {
                scrutinee, arms, ..
            } => {
                scrutinee.exits()
                    || arms
                        .iter()
                        .any(|arm| arm.guard.as_ref().is_some_and(Expr::exits) || arm.body.exits())
            }
            ExprKind::Is { scrutinee, .. } => scrutinee.exits(),
            ExprKind::Slice {
                base, start, end, ..
            } => base.exits() || start.iter().chain(end).any(|bound| bound.exits()),
            ExprKind::Loop { body: block, .. } | ExprKind::Block(block) => block.exits(),
            ExprKind::MutCall {
                call,
                muts,
                back,
                apart,
                safe,
            } => {
                safe.as_ref()
                    .is_some_and(|s| s.place.exits() || s.lets.exits())
                    || call.exits()
                    || back.exits()
                    || muts
                        .iter()
                        .any(|m| m.setup.iter().any(Stmt::exits) || m.read.exits())
                    || apart
                        .iter()
                        .flat_map(|test| &test.pairs)
                        .any(|(a, b)| a.exits() || b.exits())
            }
        }
    }

    /// Whether a `Move` or `move self` call sits anywhere inside, from the flags of direct
    /// children.
    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive match over every `ExprKind` variant"
    )]
    fn has_move(&self) -> bool {
        match self {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::ByteStr(_)
            | ExprKind::None
            | ExprKind::Unit
            | ExprKind::ReadLine
            | ExprKind::TypeName(_)
            | ExprKind::Local(_)
            | ExprKind::FuncRef { .. }
            | ExprKind::Closure { .. }
            | ExprKind::Continue { .. } => false,
            ExprKind::Move { .. } => true,
            ExprKind::Break { value, .. } | ExprKind::Return(value) => {
                value.as_ref().is_some_and(|v| v.has_move)
            }
            ExprKind::CallValue { callee, args, .. } => {
                callee.has_move || args.iter().any(Expr::has_move)
            }
            ExprKind::Call { args, .. }
            | ExprKind::InterfaceCall { args, .. }
            | ExprKind::DynCall { args, .. }
            | ExprKind::Struct { args, .. }
            | ExprKind::Variant { args, .. }
            | ExprKind::File { args, .. } => args.iter().any(Expr::has_move),
            ExprKind::Compare { operands, .. }
            | ExprKind::Math { operands, .. }
            | ExprKind::ArrayLit(operands)
            | ExprKind::Interpolate {
                parts: operands, ..
            } => operands.iter().any(Expr::has_move),
            ExprKind::StructField { base: operand, .. }
            | ExprKind::Len(operand)
            | ExprKind::Chars(operand)
            | ExprKind::Bytes(operand)
            | ExprKind::ToBytes { value: operand, .. }
            | ExprKind::FromBytes { bytes: operand, .. }
            | ExprKind::Words(operand)
            | ExprKind::Lines(operand)
            | ExprKind::FromChars(operand)
            | ExprKind::Wrap(operand)
            | ExprKind::ToAny(operand)
            | ExprKind::Convert { operand, .. }
            | ExprKind::Print { operand, .. }
            | ExprKind::Dbg { operand, .. }
            | ExprKind::Panic(operand)
            | ExprKind::Unary { operand, .. } => operand.has_move,
            ExprKind::Assert { kind, message, .. } => {
                let cond = match kind {
                    AssertKind::Bool(cond) => cond.has_move,
                    AssertKind::Compare { lhs, rhs, .. } => lhs.has_move || rhs.has_move,
                };
                cond || message.as_ref().is_some_and(|m| m.has_move)
            }
            ExprKind::Pop { place, .. } => place_has_move(place),
            ExprKind::Binary { lhs, rhs, .. }
            | ExprKind::MainFailed {
                lines: lhs,
                left_out: rhs,
            }
            | ExprKind::Concat { lhs, rhs }
            | ExprKind::Equal { lhs, rhs, .. }
            | ExprKind::ArrayFill {
                value: lhs,
                len: rhs,
            }
            | ExprKind::Index {
                base: lhs,
                index: rhs,
            } => lhs.has_move || rhs.has_move,
            ExprKind::If {
                clauses,
                then_block,
                else_block,
                ..
            } => {
                clauses.iter().any(|c| c.expr().has_move)
                    || block_has_move_flag(then_block)
                    || else_block.as_deref().is_some_and(block_has_move_flag)
            }
            ExprKind::IfSome {
                scrutinee,
                then_block,
                else_block,
                ..
            } => {
                scrutinee.has_move
                    || block_has_move_flag(then_block)
                    || else_block.as_deref().is_some_and(block_has_move_flag)
            }
            ExprKind::Match {
                scrutinee, arms, ..
            } => {
                scrutinee.has_move
                    || arms.iter().any(|arm| {
                        arm.guard.as_ref().is_some_and(|g| g.has_move)
                            || block_has_move_flag(&arm.body)
                    })
            }
            ExprKind::Is { scrutinee, .. } => scrutinee.has_move,
            ExprKind::Slice {
                base, start, end, ..
            } => base.has_move || start.iter().chain(end).any(|bound| bound.has_move),
            ExprKind::Loop { body: block, .. } | ExprKind::Block(block) => {
                block_has_move_flag(block)
            }
            ExprKind::MutCall {
                call,
                muts,
                back,
                apart,
                safe,
            } => {
                safe.as_ref()
                    .is_some_and(|s| place_has_move(&s.place) || block_has_move_flag(&s.lets))
                    || call.has_move
                    || block_has_move_flag(back)
                    || muts
                        .iter()
                        .any(|m| m.setup.iter().any(stmt_has_move) || m.read.has_move)
                    || apart
                        .iter()
                        .flat_map(|test| &test.pairs)
                        .any(|(a, b)| a.has_move || b.has_move)
            }
        }
    }
}

fn block_has_move_flag(block: &Block) -> bool {
    block.stmts.iter().any(stmt_has_move) || block.value.as_ref().is_some_and(|v| v.has_move)
}

pub(crate) fn stmt_has_move(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Let { init: e, .. } | Stmt::Expr(e) => e.has_move,
        Stmt::Assign { place, value, .. }
        | Stmt::Append { place, value, .. }
        | Stmt::Push { place, value, .. }
        | Stmt::Compound { place, value, .. } => place_has_move(place) || value.has_move,
        Stmt::LetElse {
            scrutinee,
            else_block,
            ..
        } => scrutinee.has_move || block_has_move_flag(else_block),
        Stmt::ForArray { iterable, body, .. } | Stmt::ForIter { iterable, body, .. } => {
            iterable.has_move || block_has_move_flag(body)
        }
    }
}

fn place_has_move(place: &Place) -> bool {
    match place {
        Place::Local(_) => false,
        Place::Index { base, index } => place_has_move(base) || index.has_move,
        Place::StructField { base, .. } | Place::Some(base) => place_has_move(base),
    }
}

impl Expr {
    /// Calls `f` on each expression directly inside this one, through its blocks and places.
    pub(crate) fn each_child_mut(&mut self, f: &mut impl FnMut(&mut Expr)) {
        self.each_child_with_mut(&mut ChildMut::Expr(f));
    }

    /// Calls `f` on every statement nested anywhere inside this expression.
    pub(crate) fn each_stmt_mut(&mut self, f: &mut impl FnMut(&mut Stmt)) {
        self.each_child_with_mut(&mut ChildMut::Stmt(f));
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one arm per node kind, so the walk reads in one place"
    )]
    fn each_child_with_mut(&mut self, mode: &mut ChildMut<'_>) {
        match &mut self.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::ByteStr(_)
            | ExprKind::None
            | ExprKind::Unit
            | ExprKind::ReadLine
            | ExprKind::TypeName(_)
            | ExprKind::Local(_)
            | ExprKind::FuncRef { .. }
            | ExprKind::Closure { .. }
            | ExprKind::Continue { .. }
            | ExprKind::Break { value: None, .. }
            | ExprKind::Return(None) => {}
            ExprKind::CallValue { callee, args, .. } => {
                mode.visit_expr(callee);
                for e in args.iter_mut() {
                    mode.visit_expr(e);
                }
            }
            ExprKind::Call { args, .. }
            | ExprKind::InterfaceCall { args, .. }
            | ExprKind::DynCall { args, .. }
            | ExprKind::Struct { args, .. }
            | ExprKind::Variant { args, .. }
            | ExprKind::File { args, .. }
            | ExprKind::Compare { operands: args, .. }
            | ExprKind::Math { operands: args, .. }
            | ExprKind::ArrayLit(args)
            | ExprKind::Interpolate { parts: args, .. } => {
                for e in args.iter_mut() {
                    mode.visit_expr(e);
                }
            }
            ExprKind::StructField { base: operand, .. }
            | ExprKind::Len(operand)
            | ExprKind::Chars(operand)
            | ExprKind::Bytes(operand)
            | ExprKind::ToBytes { value: operand, .. }
            | ExprKind::FromBytes { bytes: operand, .. }
            | ExprKind::Words(operand)
            | ExprKind::Lines(operand)
            | ExprKind::FromChars(operand)
            | ExprKind::Wrap(operand)
            | ExprKind::ToAny(operand)
            | ExprKind::Convert { operand, .. }
            | ExprKind::Print { operand, .. }
            | ExprKind::Dbg { operand, .. }
            | ExprKind::Panic(operand)
            | ExprKind::Unary { operand, .. }
            | ExprKind::Move { operand }
            | ExprKind::Break {
                value: Some(operand),
                ..
            }
            | ExprKind::Return(Some(operand)) => mode.visit_expr(operand),
            ExprKind::Pop { place, .. } => place.each_expr_mut(&mut |e| mode.visit_expr(e)),
            ExprKind::Assert { kind, message, .. } => {
                match kind {
                    AssertKind::Bool(cond) => mode.visit_expr(cond),
                    AssertKind::Compare { lhs, rhs, .. } => {
                        mode.visit_expr(lhs);
                        mode.visit_expr(rhs);
                    }
                }
                if let Some(message) = message {
                    mode.visit_expr(message);
                }
            }
            ExprKind::Binary { lhs, rhs, .. }
            | ExprKind::MainFailed {
                lines: lhs,
                left_out: rhs,
            }
            | ExprKind::Concat { lhs, rhs }
            | ExprKind::Equal { lhs, rhs, .. }
            | ExprKind::ArrayFill {
                value: lhs,
                len: rhs,
            }
            | ExprKind::Index {
                base: lhs,
                index: rhs,
            } => {
                mode.visit_expr(lhs);
                mode.visit_expr(rhs);
            }
            ExprKind::If {
                clauses,
                then_block,
                else_block,
                ..
            } => {
                for clause in clauses {
                    mode.visit_expr(clause.expr_mut());
                }
                mode.visit_block(then_block);
                if let Some(block) = else_block {
                    mode.visit_block(block);
                }
            }
            ExprKind::IfSome {
                scrutinee,
                then_block,
                else_block,
                ..
            } => {
                mode.visit_expr(scrutinee);
                mode.visit_block(then_block);
                if let Some(block) = else_block {
                    mode.visit_block(block);
                }
            }
            ExprKind::Match {
                scrutinee, arms, ..
            } => {
                mode.visit_expr(scrutinee);
                for arm in arms {
                    if let Some(guard) = &mut arm.guard {
                        mode.visit_expr(guard);
                    }
                    mode.visit_block(&mut arm.body);
                }
            }
            ExprKind::Is { scrutinee, .. } => mode.visit_expr(scrutinee),
            ExprKind::Slice {
                base, start, end, ..
            } => {
                mode.visit_expr(base);
                for bound in start.iter_mut().chain(end) {
                    mode.visit_expr(bound);
                }
            }
            ExprKind::Loop { body: block, .. } | ExprKind::Block(block) => mode.visit_block(block),
            ExprKind::MutCall {
                call,
                muts,
                back,
                apart,
                safe,
            } => {
                if let Some(safe) = safe {
                    safe.place.each_expr_mut(&mut |expr| mode.visit_expr(expr));
                    mode.visit_block(&mut safe.lets);
                }
                for m in muts {
                    for stmt in &mut m.setup {
                        match stmt {
                            Stmt::Let { init: e, .. } | Stmt::Expr(e) => mode.visit_expr(e),
                            Stmt::Assign { place, value, .. }
                            | Stmt::Append { place, value, .. }
                            | Stmt::Push { place, value, .. }
                            | Stmt::Compound { place, value, .. } => {
                                place.each_expr_mut(&mut |e| mode.visit_expr(e));
                                mode.visit_expr(value);
                            }
                            Stmt::LetElse {
                                scrutinee,
                                else_block,
                                ..
                            } => {
                                mode.visit_expr(scrutinee);
                                mode.visit_block(else_block);
                            }
                            Stmt::ForArray { iterable, body, .. }
                            | Stmt::ForIter { iterable, body, .. } => {
                                mode.visit_expr(iterable);
                                mode.visit_block(body);
                            }
                        }
                    }
                    mode.visit_expr(&mut m.read);
                }
                for test in apart {
                    for (lhs, rhs) in &mut test.pairs {
                        mode.visit_expr(lhs);
                        mode.visit_expr(rhs);
                    }
                }
                mode.visit_expr(call);
                mode.visit_block(back);
            }
        }
    }
}

enum ChildMut<'a> {
    Expr(&'a mut dyn FnMut(&mut Expr)),
    Stmt(&'a mut dyn FnMut(&mut Stmt)),
}

impl ChildMut<'_> {
    fn visit_expr(&mut self, e: &mut Expr) {
        match self {
            ChildMut::Expr(f) => f(e),
            ChildMut::Stmt(f) => e.each_stmt_mut(f),
        }
    }

    fn visit_block(&mut self, block: &mut Block) {
        match self {
            ChildMut::Expr(f) => block.each_expr_mut(f),
            ChildMut::Stmt(f) => block.each_stmt_mut(f),
        }
    }
}

impl Block {
    /// Calls `f` on every statement in this block and in nested blocks or expressions.
    pub(crate) fn each_stmt_mut(&mut self, f: &mut impl FnMut(&mut Stmt)) {
        for stmt in &mut self.stmts {
            f(stmt);
            match stmt {
                Stmt::Let { init: e, .. } | Stmt::Expr(e) => e.each_stmt_mut(f),
                Stmt::Assign { place, value, .. }
                | Stmt::Append { place, value, .. }
                | Stmt::Push { place, value, .. }
                | Stmt::Compound { place, value, .. } => {
                    place.each_expr_mut(&mut |e| e.each_stmt_mut(f));
                    value.each_stmt_mut(f);
                }
                Stmt::LetElse {
                    scrutinee,
                    else_block,
                    ..
                } => {
                    scrutinee.each_stmt_mut(f);
                    else_block.each_stmt_mut(f);
                }
                Stmt::ForArray { iterable, body, .. } | Stmt::ForIter { iterable, body, .. } => {
                    iterable.each_stmt_mut(f);
                    body.each_stmt_mut(f);
                }
            }
        }
        if let Some(value) = &mut self.value {
            value.each_stmt_mut(f);
        }
    }

    /// Calls `f` on each expression directly in the block's statements, places and value.
    pub(crate) fn each_expr_mut(&mut self, f: &mut impl FnMut(&mut Expr)) {
        for stmt in &mut self.stmts {
            match stmt {
                Stmt::Let { init: e, .. } | Stmt::Expr(e) => f(e),
                Stmt::Assign { place, value, .. }
                | Stmt::Append { place, value, .. }
                | Stmt::Push { place, value, .. }
                | Stmt::Compound { place, value, .. } => {
                    place.each_expr_mut(f);
                    f(value);
                }
                Stmt::LetElse {
                    scrutinee,
                    else_block,
                    ..
                } => {
                    f(scrutinee);
                    else_block.each_expr_mut(f);
                }
                Stmt::ForArray { iterable, body, .. } | Stmt::ForIter { iterable, body, .. } => {
                    f(iterable);
                    body.each_expr_mut(f);
                }
            }
        }
        if let Some(value) = &mut self.value {
            f(value);
        }
    }
}

impl Place {
    pub(crate) fn each_expr_mut(&mut self, f: &mut impl FnMut(&mut Expr)) {
        match self {
            Place::Local(_) => {}
            Place::Index { base, index } => {
                base.each_expr_mut(f);
                f(index);
            }
            Place::Some(base) | Place::StructField { base, .. } => base.each_expr_mut(f),
        }
    }
}

/// `args` with `f` applied to each type in it. The list is interned again only when `f` changed
/// one.
fn each_args_type_mut(args: &mut TypeArgs, f: &mut impl FnMut(&mut Type)) {
    if *args == TypeArgs::NONE {
        return;
    }
    let mut list = args.get().to_vec();
    for ty in &mut list {
        f(ty);
    }
    if list != args.get() {
        *args = TypeArgs::intern(&list);
    }
}

impl Expr {
    /// Calls `f` on each type in this expression and in everything inside it: the type of each
    /// node, the type of each block it holds, and the type arguments of each call.
    /// The write-back of `check::infer` uses this walk to put the type of each inference
    /// variable in its place. The match is exhaustive, so a new kind of node cannot miss the walk.
    pub(crate) fn each_type_mut(&mut self, f: &mut impl FnMut(&mut Type)) {
        f(&mut self.ty);
        match &mut self.kind {
            ExprKind::Call { types, .. }
            | ExprKind::FuncRef { types, .. }
            | ExprKind::Closure { types, .. } => {
                each_args_type_mut(types, f);
            }
            ExprKind::InterfaceCall { iargs, types, .. } => {
                each_args_type_mut(iargs, f);
                each_args_type_mut(types, f);
            }
            ExprKind::DynCall { iargs, .. } => each_args_type_mut(iargs, f),
            ExprKind::Assert { kind, .. } => {
                if let AssertKind::Compare {
                    dispatch: AssertCompareDispatch::Method { types, .. },
                    ..
                } = kind
                {
                    each_args_type_mut(types, f);
                }
            }
            ExprKind::If {
                then_block,
                else_block,
                ..
            }
            | ExprKind::IfSome {
                then_block,
                else_block,
                ..
            } => {
                then_block.each_block_type_mut(f);
                if let Some(block) = else_block {
                    block.each_block_type_mut(f);
                }
            }
            ExprKind::Match { arms, .. } => {
                for arm in arms {
                    arm.body.each_block_type_mut(f);
                }
            }
            ExprKind::Loop { body: block, .. } | ExprKind::Block(block) => {
                block.each_block_type_mut(f);
            }
            ExprKind::MutCall { back, safe, .. } => {
                if let Some(safe) = safe {
                    safe.lets.each_block_type_mut(f);
                }
                back.each_block_type_mut(f);
            }
            ExprKind::Is { .. }
            | ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::ByteStr(_)
            | ExprKind::None
            | ExprKind::Unit
            | ExprKind::Local(_)
            | ExprKind::Variant { .. }
            | ExprKind::Struct { .. }
            | ExprKind::StructField { .. }
            | ExprKind::Wrap(_)
            | ExprKind::ToAny(_)
            | ExprKind::Convert { .. }
            | ExprKind::Print { .. }
            | ExprKind::Dbg { .. }
            | ExprKind::Panic(_)
            | ExprKind::ReadLine
            | ExprKind::MainFailed { .. }
            | ExprKind::TypeName(_)
            | ExprKind::ArrayLit(_)
            | ExprKind::ArrayFill { .. }
            | ExprKind::Index { .. }
            | ExprKind::Slice { .. }
            | ExprKind::Len(_)
            | ExprKind::Chars(_)
            | ExprKind::Bytes(_)
            | ExprKind::ToBytes { .. }
            | ExprKind::FromBytes { .. }
            | ExprKind::Words(_)
            | ExprKind::Lines(_)
            | ExprKind::File { .. }
            | ExprKind::FromChars(_)
            | ExprKind::Math { .. }
            | ExprKind::Unary { .. }
            | ExprKind::Move { .. }
            | ExprKind::Pop { .. }
            | ExprKind::Binary { .. }
            | ExprKind::Interpolate { .. }
            | ExprKind::Concat { .. }
            | ExprKind::Compare { .. }
            | ExprKind::Equal { .. }
            | ExprKind::Break { .. }
            | ExprKind::Continue { .. }
            | ExprKind::CallValue { .. }
            | ExprKind::Return(_) => {}
        }
        self.each_child_mut(&mut |child| child.each_type_mut(f));
    }
}

impl Block {
    /// Calls `f` on the type of this block, and on that of each `else` block of a `let ... else`
    /// directly in it. The expressions in the block are the walk of `Expr::each_type_mut`.
    fn each_block_type_mut(&mut self, f: &mut impl FnMut(&mut Type)) {
        f(&mut self.ty);
        for stmt in &mut self.stmts {
            match stmt {
                Stmt::LetElse { else_block, .. } => else_block.each_block_type_mut(f),
                Stmt::ForArray { body, .. } => body.each_block_type_mut(f),
                Stmt::ForIter { body, spec, .. } => {
                    f(&mut spec.item_ty);
                    f(&mut spec.iter_ty);
                    body.each_block_type_mut(f);
                }
                Stmt::Let { .. }
                | Stmt::Assign { .. }
                | Stmt::Append { .. }
                | Stmt::Push { .. }
                | Stmt::Compound { .. }
                | Stmt::Expr(_) => {}
            }
        }
    }

    /// Calls `f` on the type of this block and on each type inside its statements and value.
    pub(crate) fn each_type_mut(&mut self, f: &mut impl FnMut(&mut Type)) {
        self.each_block_type_mut(f);
        self.each_expr_mut(&mut |expr| expr.each_type_mut(f));
    }
}

impl Function {
    /// Calls `f` on each local's type, on the type of the body block, and on each type inside the
    /// body (`Expr::each_type_mut`). The declared return type is not walked: no inference variable
    /// stands in a signature.
    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub(crate) fn each_type_mut(&mut self, f: &mut impl FnMut(&mut Type)) {
        for local in &mut self.locals {
            f(&mut local.ty);
        }
        self.body.each_type_mut(f);
    }
}

impl Block {
    fn exits(&self) -> bool {
        self.stmts.iter().any(Stmt::exits) || self.value.as_ref().is_some_and(|v| v.exits())
    }
}

impl Stmt {
    fn exits(&self) -> bool {
        match self {
            Stmt::Let { init: e, .. } | Stmt::Expr(e) => e.exits(),
            Stmt::Assign { place, value, .. }
            | Stmt::Append { place, value, .. }
            | Stmt::Push { place, value, .. }
            | Stmt::Compound { place, value, .. } => place.exits() || value.exits(),
            Stmt::LetElse {
                scrutinee,
                else_block,
                ..
            } => scrutinee.exits() || else_block.exits(),
            Stmt::ForArray { iterable, body, .. } | Stmt::ForIter { iterable, body, .. } => {
                iterable.exits() || body.exits()
            }
        }
    }
}

impl Place {
    fn exits(&self) -> bool {
        match self {
            Place::Local(_) => false,
            Place::Index { base, index } => base.exits() || index.exits(),
            Place::Some(base) | Place::StructField { base, .. } => base.exits(),
        }
    }
}

/// Panics on an expression whose `exits` flag differs from the flag its direct children give.
/// Each flag is read once, so the cost is linear. Every flag then agrees with a walk of the whole
/// expression, because each child is checked too.
#[cfg(debug_assertions)]
pub(crate) fn assert_exit_flags(program: &Program) {
    for function in &program.functions {
        assert_block_exit_flags(&function.body);
    }
}

#[cfg(debug_assertions)]
fn assert_block_exit_flags(block: &Block) {
    let mut all = Vec::new();
    block.exprs(&mut all);
    for expr in all {
        assert!(
            expr.exits == expr.kind.exits(),
            "the exit flag should match the children of the expression at {:?}",
            expr.span
        );
    }
}

/// One TIR node yielded by `Block::visit_nodes`.
pub(crate) enum Node<'a> {
    Stmt,
    Expr(&'a Expr),
    Pattern(&'a Pattern),
}

impl Expr {
    /// Visits `self` and every nested statement, expression and pattern, outermost first.
    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive match over every ExprKind variant"
    )]
    pub(crate) fn visit_nodes<'a>(&'a self, f: &mut impl FnMut(Node<'a>)) {
        use ExprKind as K;
        f(Node::Expr(self));
        match &self.kind {
            K::Int(_)
            | K::Float(_)
            | K::Bool(_)
            | K::Char(_)
            | K::Str(_)
            | K::ByteStr(_)
            | K::None
            | K::Unit
            | K::Local(_)
            | K::FuncRef { .. }
            | K::Closure { .. }
            | K::ReadLine
            | K::TypeName(_)
            | K::Break { value: None, .. }
            | K::Continue { .. }
            | K::Return(None) => {}
            K::MainFailed { lines, left_out } => {
                lines.visit_nodes(f);
                left_out.visit_nodes(f);
            }
            K::CallValue { callee, args, .. } => {
                callee.visit_nodes(f);
                for arg in args {
                    arg.visit_nodes(f);
                }
            }
            K::Call { args, .. }
            | K::InterfaceCall { args, .. }
            | K::DynCall { args, .. }
            | K::Struct { args, .. }
            | K::Variant { args, .. }
            | K::File { args, .. }
            | K::ArrayLit(args)
            | K::Math { operands: args, .. }
            | K::Interpolate { parts: args, .. }
            | K::Compare { operands: args, .. } => args.iter().for_each(|a| a.visit_nodes(f)),
            K::StructField { base: e, .. }
            | K::Wrap(e)
            | K::ToAny(e)
            | K::Convert { operand: e, .. }
            | K::Print { operand: e, .. }
            | K::Dbg { operand: e, .. }
            | K::Panic(e)
            | K::Len(e)
            | K::Chars(e)
            | K::Bytes(e)
            | K::ToBytes { value: e, .. }
            | K::FromBytes { bytes: e, .. }
            | K::Words(e)
            | K::Lines(e)
            | K::FromChars(e)
            | K::Unary { operand: e, .. }
            | K::Move { operand: e }
            | K::Break { value: Some(e), .. }
            | K::Return(Some(e)) => e.visit_nodes(f),
            K::Assert { kind, message, .. } => {
                match kind {
                    AssertKind::Bool(cond) => cond.visit_nodes(f),
                    AssertKind::Compare { lhs, rhs, .. } => {
                        lhs.visit_nodes(f);
                        rhs.visit_nodes(f);
                    }
                }
                if let Some(message) = message {
                    message.visit_nodes(f);
                }
            }
            K::ArrayFill { value: a, len: b }
            | K::Index { base: a, index: b }
            | K::Binary { lhs: a, rhs: b, .. }
            | K::Concat { lhs: a, rhs: b }
            | K::Equal { lhs: a, rhs: b, .. } => {
                a.visit_nodes(f);
                b.visit_nodes(f);
            }
            K::If {
                clauses,
                then_block,
                else_block,
                ..
            } => {
                for clause in clauses {
                    clause.expr().visit_nodes(f);
                }
                then_block.visit_nodes(f);
                if let Some(b) = else_block {
                    b.visit_nodes(f);
                }
            }
            K::IfSome {
                scrutinee: first,
                then_block,
                else_block,
                ..
            } => {
                first.visit_nodes(f);
                then_block.visit_nodes(f);
                if let Some(b) = else_block {
                    b.visit_nodes(f);
                }
            }
            K::Match {
                scrutinee, arms, ..
            } => {
                scrutinee.visit_nodes(f);
                for arm in arms {
                    arm.pattern.visit_nodes(f);
                    arm.guard.iter().for_each(|g| g.visit_nodes(f));
                    arm.body.visit_nodes(f);
                }
            }
            K::Is { scrutinee, pattern } => {
                scrutinee.visit_nodes(f);
                pattern.visit_nodes(f);
            }
            K::Slice {
                base, start, end, ..
            } => {
                base.visit_nodes(f);
                for bound in start.iter().chain(end) {
                    bound.visit_nodes(f);
                }
            }
            K::Loop { body: block, .. } | K::Block(block) => block.visit_nodes(f),
            K::MutCall {
                call,
                muts,
                back,
                apart,
                safe,
            } => {
                if let Some(safe) = safe {
                    safe.place.visit_nodes(f);
                    safe.lets.visit_nodes(f);
                }
                for m in muts {
                    m.setup.iter().for_each(|stmt| stmt.visit_nodes(f));
                    m.read.visit_nodes(f);
                }
                for test in apart {
                    for (lhs, rhs) in &test.pairs {
                        lhs.visit_nodes(f);
                        rhs.visit_nodes(f);
                    }
                }
                call.visit_nodes(f);
                back.visit_nodes(f);
            }
            ExprKind::Pop { place, .. } => place.visit_nodes(f),
        }
    }
}

impl Stmt {
    /// Visits every expression and pattern in the statement, outermost first, in order.
    pub(crate) fn visit_nodes<'a>(&'a self, f: &mut impl FnMut(Node<'a>)) {
        match self {
            Stmt::Let { init: e, .. } | Stmt::Expr(e) => e.visit_nodes(f),
            Stmt::Assign { place, value, .. }
            | Stmt::Append { place, value, .. }
            | Stmt::Push { place, value, .. }
            | Stmt::Compound { place, value, .. } => {
                place.visit_nodes(f);
                value.visit_nodes(f);
            }
            Stmt::LetElse {
                scrutinee,
                test,
                else_block,
                ..
            } => {
                scrutinee.visit_nodes(f);
                match test {
                    LetElseTest::Some { .. } => {}
                    LetElseTest::Match { pattern, .. } => pattern.visit_nodes(f),
                }
                else_block.visit_nodes(f);
            }
            Stmt::ForArray { iterable, body, .. } | Stmt::ForIter { iterable, body, .. } => {
                iterable.visit_nodes(f);
                body.visit_nodes(f);
            }
        }
    }
}

impl Block {
    /// Visits every statement, expression and pattern in the block, outermost first, in order.
    pub(crate) fn visit_nodes<'a>(&'a self, f: &mut impl FnMut(Node<'a>)) {
        for stmt in &self.stmts {
            f(Node::Stmt);
            stmt.visit_nodes(f);
        }
        self.value.iter().for_each(|v| v.visit_nodes(f));
    }

    /// Every expression in the block, each before those inside it, in order.
    pub(crate) fn exprs<'a>(&'a self, out: &mut Vec<&'a Expr>) {
        self.visit_nodes(&mut |node| {
            if let Node::Expr(e) = node {
                out.push(e);
            }
        });
    }
}

impl Place {
    pub(crate) fn visit_nodes<'a>(&'a self, f: &mut impl FnMut(Node<'a>)) {
        match self {
            Place::Local(_) => {}
            Place::Index { base, index } => {
                base.visit_nodes(f);
                index.visit_nodes(f);
            }
            Place::Some(base) | Place::StructField { base, .. } => base.visit_nodes(f),
        }
    }
}

impl Pattern {
    pub(crate) fn visit_nodes<'a>(&'a self, f: &mut impl FnMut(Node<'a>)) {
        f(Node::Pattern(self));
        match &self.kind {
            PatternKind::Wild
            | PatternKind::Bind(_)
            | PatternKind::Bool(_)
            | PatternKind::Range { .. }
            | PatternKind::Str(_)
            | PatternKind::None => {}
            PatternKind::Variant { fields, .. } | PatternKind::Or(fields) => {
                for p in fields {
                    p.visit_nodes(f);
                }
            }
            PatternKind::Some(inner) => inner.visit_nodes(f),
        }
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.kind() {
            TypeKind::Int(int) => int.name(),
            TypeKind::Float(float) => float.name(),
            TypeKind::Bool => "bool",
            TypeKind::Char => "char",
            TypeKind::String => "string",
            TypeKind::Unit => "unit",
            TypeKind::Never => "never",
            // A struct's or enum's name lives in the program: `Program::type_name` prints it.
            TypeKind::Param(name, _) => return write!(f, "{name}"),
            TypeKind::Infer(id) => return write!(f, "infer#{}", id.0),
            TypeKind::Assoc(base, _, _, k) => return write!(f, "{base}.assoc#{k}"),
            TypeKind::Struct(id, _) => return write!(f, "struct#{}", id.0),
            TypeKind::Enum(id, _) => return write!(f, "enum#{}", id.0),
            TypeKind::Any(id, _) => return write!(f, "any#{}", id.0),
            TypeKind::Array(element) => return write!(f, "[{element}]"),
            TypeKind::Optional(payload) if matches!(payload.kind(), TypeKind::Function(..)) => {
                return write!(f, "({payload})?");
            }
            TypeKind::Optional(payload) => return write!(f, "{payload}?"),
            TypeKind::Function(params, ret, modes) => {
                f.write_str("(")?;
                for (i, (param, &mode)) in params.get().iter().zip(modes.get()).enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    match mode {
                        crate::ast::ParamMode::Plain => {}
                        crate::ast::ParamMode::Mut => f.write_str("mut ")?,
                        crate::ast::ParamMode::Move => f.write_str("move ")?,
                    }
                    write!(f, "{param}")?;
                }
                return write!(f, ") -> {ret}");
            }
        })
    }
}

impl fmt::Display for BinaryOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            BinaryOp::Add => "+",
            BinaryOp::AddUnchecked => "+unchecked",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            BinaryOp::Rem => "%",
            BinaryOp::And => "&&",
            BinaryOp::Or => "||",
            BinaryOp::BitAnd => "&",
            BinaryOp::BitOr => "|",
            BinaryOp::BitXor => "^",
            BinaryOp::Shl => "<<",
            BinaryOp::ShlUnchecked => "<<unchecked",
            BinaryOp::Shr => ">>",
            BinaryOp::ShrUnchecked => ">>unchecked",
            BinaryOp::ShrZero => ">>zero",
            BinaryOp::ShrZeroUnchecked => ">>zero_unchecked",
        })
    }
}

/// What printing a node needs: callee names come from the program, local names from the function.
struct Printer<'a> {
    program: &'a Program,
    function: &'a Function,
}

impl Printer<'_> {
    fn local(&self, f: &mut fmt::Formatter<'_>, id: LocalId) -> fmt::Result {
        match &self.function.locals[id.0].name {
            Some(name) => write!(f, "{name}#{}", id.0),
            None => write!(f, "#{}", id.0),
        }
    }

    fn block(&self, f: &mut fmt::Formatter<'_>, block: &Block) -> fmt::Result {
        f.write_str("(block")?;
        for stmt in &block.stmts {
            f.write_str(" ")?;
            self.stmt(f, stmt)?;
        }
        if let Some(value) = &block.value {
            f.write_str(" ")?;
            self.expr(f, value)?;
        }
        f.write_str(")")
    }

    fn stmt(&self, f: &mut fmt::Formatter<'_>, stmt: &Stmt) -> fmt::Result {
        match stmt {
            Stmt::Let { local, init } => {
                let keyword = if self.function.locals[local.0].mutable {
                    "let mut"
                } else {
                    "let"
                };
                write!(f, "({keyword} ")?;
                self.local(f, *local)?;
                f.write_str(" ")?;
                self.expr(f, init)?;
                f.write_str(")")
            }
            Stmt::Assign { place, value, .. } => self.write(f, "=", place, value),
            Stmt::Append { place, value, .. } => self.write(f, "append", place, value),
            Stmt::Push { place, value, .. } => self.write(f, "push", place, value),
            Stmt::Compound {
                place, op, value, ..
            } => {
                let op_name = format!("{op}=");
                self.write(f, &op_name, place, value)
            }
            Stmt::LetElse {
                scrutinee,
                test,
                else_block,
                ..
            } => {
                match test {
                    LetElseTest::Some { bind } => {
                        f.write_str("(let-else-some ")?;
                        self.local(f, *bind)?;
                    }
                    LetElseTest::Match { temp, pattern, .. } => {
                        f.write_str("(let-else ")?;
                        self.local(f, *temp)?;
                        f.write_str(" ")?;
                        self.pattern(f, pattern, scrutinee.ty)?;
                    }
                }
                f.write_str(" ")?;
                self.expr(f, scrutinee)?;
                f.write_str(" ")?;
                self.block(f, else_block)?;
                f.write_str(")")
            }
            Stmt::ForArray {
                item,
                iterable,
                body,
                ..
            } => {
                f.write_str("(for-array ")?;
                self.local(f, *item)?;
                f.write_str(" ")?;
                self.expr(f, iterable)?;
                f.write_str(" ")?;
                self.block(f, body)?;
                f.write_str(")")
            }
            Stmt::ForIter {
                item,
                iterable,
                body,
                ..
            } => {
                f.write_str("(for-iter ")?;
                self.local(f, *item)?;
                f.write_str(" ")?;
                self.expr(f, iterable)?;
                f.write_str(" ")?;
                self.block(f, body)?;
                f.write_str(")")
            }
            Stmt::Expr(expr) => self.expr(f, expr),
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one arm per node kind, so the printed form reads in one place"
    )]
    fn expr(&self, f: &mut fmt::Formatter<'_>, expr: &Expr) -> fmt::Result {
        match &expr.kind {
            ExprKind::Int(n) => match expr.ty.int_type() {
                Some(IntType::I64) | None => write!(f, "{n}"),
                Some(int) => write!(f, "{n}{}", int.name()),
            },
            // Rust's shortest text, which spells NaN `NaN`; Sisu spells it `nan`.
            ExprKind::Float(x) if x.is_nan() => f.write_str("nan"),
            ExprKind::Float(x) => match expr.ty.float_type() {
                Some(FloatType::F32) => {
                    #[expect(
                        clippy::cast_possible_truncation,
                        reason = "an f32 value stored in f64 round-trips losslessly"
                    )]
                    let value = *x as f32;
                    write!(f, "{value:?}f32")
                }
                Some(FloatType::F64) | None => write!(f, "{x:?}"),
            },
            ExprKind::Bool(b) => write!(f, "{b}"),
            ExprKind::Char(c) => write!(f, "{c:?}"),
            ExprKind::Str(s) => write!(f, "{s:?}"),
            ExprKind::ByteStr(bs) => write!(f, "b\"{}\"", bs.escape_ascii()),
            ExprKind::None => f.write_str("None"),
            ExprKind::Unit => f.write_str("()"),
            ExprKind::Local(id) => self.local(f, *id),
            ExprKind::Call { func, types, args } => {
                let callee = &self.program.functions[func.0];
                let name = (callee
                    .conformance
                    .and_then(|_| self.program.method_name(callee)))
                .map_or_else(|| callee.name.clone(), |(name, _)| name);
                let types = self.program.args_name(types.get());
                self.list(f, format_args!("call {name}{types}"), args)
            }
            ExprKind::InterfaceCall {
                interface,
                iargs,
                method,
                types,
                args,
            } => {
                let info = &self.program.interfaces[interface.0];
                let name = format!(
                    "{}{}.{}{}",
                    info.name,
                    self.program.args_name(&iargs.get()[1..]),
                    info.methods[*method as usize],
                    self.program.args_name(types.get()),
                );
                self.list(f, format_args!("call {name}"), args)
            }
            ExprKind::Variant { id, variant, args } => {
                let e = &self.program.enums[id.0];
                let name = &e.variants[*variant].name;
                self.list(f, format_args!("variant {}.{name}", e.name), args)
            }
            ExprKind::Struct { id, args } => {
                let name = &self.program.structs[id.0].name;
                self.list(f, format_args!("struct {name}"), args)
            }
            ExprKind::StructField { base, index } => {
                f.write_str("(. ")?;
                self.expr(f, base)?;
                write!(f, " {})", self.program.struct_field(base.ty, *index))
            }
            ExprKind::FuncRef { func, types } => {
                let name = &self.program.functions[func.0].name;
                let types = self.program.args_name(types.get());
                write!(f, "(func-ref {name}{types})")
            }
            ExprKind::Closure {
                func,
                types,
                captures,
            } => {
                let name = &self.program.functions[func.0].name;
                let types = self.program.args_name(types.get());
                write!(f, "(closure {name}{types}")?;
                for cap in captures {
                    write!(f, " #{}", cap.local.0)?;
                }
                f.write_str(")")
            }
            ExprKind::CallValue { callee, args, .. } => {
                f.write_str("(call-value ")?;
                self.expr(f, callee)?;
                for arg in args {
                    f.write_str(" ")?;
                    self.expr(f, arg)?;
                }
                f.write_str(")")
            }
            ExprKind::DynCall {
                interface,
                iargs,
                method,
                args,
                ..
            } => {
                let info = &self.program.interfaces[interface.0];
                let name = format!(
                    "{}{}.{}",
                    info.name,
                    self.program.args_name(&iargs.get()[1..]),
                    info.methods[*method as usize],
                );
                self.list(f, format_args!("dyn-call {name}"), args)
            }
            ExprKind::Wrap(operand) => self.unary(f, "wrap", operand),
            ExprKind::ToAny(operand) => self.unary(f, "to-any", operand),
            ExprKind::Convert { operand, wrapping } => {
                if *wrapping {
                    self.unary(f, &format!("{} wrapping", expr.ty), operand)
                } else {
                    self.unary(f, &expr.ty.to_string(), operand)
                }
            }
            ExprKind::Print { stream, operand } => self.unary(f, stream.name(), operand),
            ExprKind::Dbg { text, operand, .. } => self.unary(f, &format!("dbg {text:?}"), operand),
            ExprKind::Panic(message) => self.unary(f, "panic", message),
            ExprKind::Assert {
                text,
                kind,
                message,
                ..
            } => {
                match kind {
                    AssertKind::Bool(cond) => {
                        write!(f, "(assert {text:?} ")?;
                        self.expr(f, cond)?;
                    }
                    AssertKind::Compare { op, lhs, rhs, .. } => {
                        write!(f, "(assert-cmp {} {text:?} ", op.text())?;
                        self.expr(f, lhs)?;
                        f.write_str(" ")?;
                        self.expr(f, rhs)?;
                    }
                }
                if let Some(message) = message {
                    f.write_str(" ")?;
                    self.expr(f, message)?;
                }
                f.write_str(")")
            }
            ExprKind::ReadLine => f.write_str("(read_line)"),
            ExprKind::MainFailed { lines, left_out } => {
                f.write_str("(main_failed ")?;
                self.expr(f, lines)?;
                f.write_str(" ")?;
                self.expr(f, left_out)?;
                f.write_str(")")
            }
            ExprKind::TypeName(ty) => write!(f, "(type_name {ty})"),
            ExprKind::ArrayLit(elements) => self.list(f, format_args!("array"), elements),
            ExprKind::ArrayFill { value, len } => self.binary(f, "array-fill", value, len),
            ExprKind::Index { base, index } => self.binary(f, "index", base, index),
            ExprKind::Slice {
                base,
                start,
                end,
                inclusive,
                ..
            } => {
                f.write_str(if *inclusive { "(slice..= " } else { "(slice " })?;
                self.expr(f, base)?;
                for bound in [start, end] {
                    f.write_str(" ")?;
                    match bound {
                        Some(bound) => self.expr(f, bound)?,
                        None => f.write_str("_")?,
                    }
                }
                f.write_str(")")
            }
            ExprKind::Len(base) => self.unary(f, "len", base),
            ExprKind::Chars(base) => self.unary(f, "chars", base),
            ExprKind::Bytes(base) => self.unary(f, "bytes", base),
            ExprKind::ToBytes { value, endian } => {
                self.unary(f, &format!("to_{}_bytes", endian.suffix()), value)
            }
            ExprKind::FromBytes {
                bytes,
                target,
                endian,
            } => self.unary(
                f,
                &format!("{}.from_{}_bytes", target.name(), endian.suffix()),
                bytes,
            ),
            ExprKind::Words(base) => self.unary(f, "words", base),
            ExprKind::Lines(base) => self.unary(f, "lines", base),
            ExprKind::File { op, args } => self.list(f, format_args!("file {}", op.name()), args),
            ExprKind::FromChars(base) => self.unary(f, "string", base),
            ExprKind::Math { op, operands } => {
                self.list(f, format_args!("math {}", op.name()), operands)
            }
            ExprKind::Unary { op, operand } => self.unary(f, &op.to_string(), operand),
            ExprKind::Move { operand } => self.unary(f, "move", operand),
            ExprKind::Pop { place, .. } => {
                f.write_str("(pop ")?;
                self.place(f, place)?;
                f.write_str(")")
            }
            ExprKind::Binary { op, lhs, rhs, .. } => self.binary(f, &op.to_string(), lhs, rhs),
            ExprKind::Interpolate { parts, formats } => self.interpolate(f, parts, formats),
            ExprKind::Concat { lhs, rhs } => self.binary(f, "concat", lhs, rhs),
            ExprKind::Compare { operands, ops, .. } => {
                // `(< a b <= c)`: the first operator leads, the rest sit between operands.
                write!(f, "({} ", ops[0])?;
                self.expr(f, &operands[0])?;
                f.write_str(" ")?;
                self.expr(f, &operands[1])?;
                for (op, operand) in ops[1..].iter().zip(&operands[2..]) {
                    write!(f, " {op} ")?;
                    self.expr(f, operand)?;
                }
                f.write_str(")")
            }
            ExprKind::Equal { negated, lhs, rhs } => {
                self.binary(f, if *negated { "!=" } else { "==" }, lhs, rhs)
            }
            ExprKind::If {
                clauses,
                then_block,
                else_block,
                ..
            } => {
                f.write_str("(if ")?;
                if let [CondClause::Cond { expr, .. }] = clauses.as_slice() {
                    self.expr(f, expr)?;
                } else {
                    f.write_str("(&&")?;
                    for clause in clauses {
                        f.write_str(" ")?;
                        match clause {
                            CondClause::Cond { expr, .. } => self.expr(f, expr)?,
                            CondClause::LetSome {
                                bind, scrutinee, ..
                            } => {
                                f.write_str("(let-some ")?;
                                self.local(f, *bind)?;
                                f.write_str(" ")?;
                                self.expr(f, scrutinee)?;
                                f.write_str(")")?;
                            }
                            CondClause::LetPattern {
                                pattern, scrutinee, ..
                            } => {
                                f.write_str("(let ")?;
                                self.pattern(f, pattern, scrutinee.ty)?;
                                f.write_str(" ")?;
                                self.expr(f, scrutinee)?;
                                f.write_str(")")?;
                            }
                        }
                    }
                    f.write_str(")")?;
                }
                self.branches(f, then_block, else_block.as_deref())
            }
            ExprKind::IfSome {
                bind,
                scrutinee,
                then_block,
                else_block,
                ..
            } => {
                f.write_str("(if-some ")?;
                self.local(f, *bind)?;
                f.write_str(" ")?;
                self.expr(f, scrutinee)?;
                self.branches(f, then_block, else_block.as_deref())
            }
            ExprKind::Match {
                scrutinee, arms, ..
            } => {
                f.write_str("(match ")?;
                self.expr(f, scrutinee)?;
                for arm in arms {
                    f.write_str(" (arm ")?;
                    self.pattern(f, &arm.pattern, scrutinee.ty)?;
                    if let Some(guard) = &arm.guard {
                        f.write_str(" ")?;
                        self.unary(f, "if", guard)?;
                    }
                    f.write_str(" ")?;
                    self.block(f, &arm.body)?;
                    f.write_str(")")?;
                }
                f.write_str(")")
            }
            ExprKind::Is { scrutinee, pattern } => {
                f.write_str("(is ")?;
                self.expr(f, scrutinee)?;
                f.write_str(" ")?;
                self.pattern(f, pattern, scrutinee.ty)?;
                f.write_str(")")
            }
            ExprKind::Loop { body, .. } => {
                f.write_str("(loop ")?;
                self.block(f, body)?;
                f.write_str(")")
            }
            ExprKind::Break { depth, value } => {
                f.write_str("(break")?;
                jump_depth(f, *depth)?;
                if let Some(value) = value {
                    f.write_str(" ")?;
                    self.expr(f, value)?;
                }
                f.write_str(")")
            }
            ExprKind::Continue { depth } => {
                f.write_str("(continue")?;
                jump_depth(f, *depth)?;
                f.write_str(")")
            }
            ExprKind::Return(None) => f.write_str("(return)"),
            ExprKind::Return(Some(value)) => self.unary(f, "return", value),
            ExprKind::Block(block) => self.block(f, block),
            ExprKind::MutCall {
                call,
                muts,
                back,
                apart: _,
                safe,
            } => {
                f.write_str("(mut_call ")?;
                if let Some(safe) = safe {
                    f.write_str("(safe ")?;
                    self.place(f, &safe.place)?;
                    f.write_str(" ")?;
                    self.block(f, &safe.lets)?;
                    f.write_str(") ")?;
                }
                self.expr(f, call)?;
                for m in muts {
                    f.write_str(" (mut")?;
                    f.write_str(" ")?;
                    self.local(f, m.temp)?;
                    f.write_str(" ")?;
                    self.expr(f, &m.read)?;
                    f.write_str(")")?;
                }
                f.write_str(" ")?;
                self.block(f, back)?;
                f.write_str(")")
            }
        }
    }

    /// `_`, a local, a payload-free variant's name, `(Name field ...)`, a literal, `lo..=hi`,
    /// `(| alternative ...)`, `(Some pattern)` or `None`, at a position of type `ty`.
    fn pattern(&self, f: &mut fmt::Formatter<'_>, pattern: &Pattern, ty: Type) -> fmt::Result {
        match &pattern.kind {
            PatternKind::Wild => f.write_str("_"),
            PatternKind::Bind(local) => self.local(f, *local),
            PatternKind::Variant { variant, fields } => {
                let id = crate::types::expect_enum(ty);
                let variant = &self.program.enums[id.0].variants[*variant];
                if fields.is_empty() {
                    return f.write_str(&variant.name);
                }
                write!(f, "({}", variant.name)?;
                for (field, payload) in fields.iter().zip(&variant.fields) {
                    f.write_str(" ")?;
                    self.pattern(f, field, payload.ty)?;
                }
                f.write_str(")")
            }
            PatternKind::Bool(value) => write!(f, "{value}"),
            PatternKind::Range { lo, hi } => {
                let value = |f: &mut fmt::Formatter<'_>, v: i128| match ty {
                    Type::CHAR => {
                        let c = u32::try_from(v).ok().and_then(char::from_u32);
                        write!(f, "{:?}", c.unwrap_or(char::REPLACEMENT_CHARACTER))
                    }
                    _ => write!(f, "{v}"),
                };
                value(f, *lo)?;
                if lo != hi {
                    f.write_str("..=")?;
                    value(f, *hi)?;
                }
                Ok(())
            }
            PatternKind::Str(text) => write!(f, "{text:?}"),
            PatternKind::Or(alternatives) => {
                f.write_str("(|")?;
                for alternative in alternatives {
                    f.write_str(" ")?;
                    self.pattern(f, alternative, ty)?;
                }
                f.write_str(")")
            }
            PatternKind::Some(inner) => {
                let payload = crate::types::expect_optional(ty);
                f.write_str("(Some ")?;
                self.pattern(f, inner, payload)?;
                f.write_str(")")
            }
            PatternKind::None => f.write_str("None"),
        }
    }

    /// The blocks of an `if` or `if-some`, each after a space, and its closing `)`.
    fn branches(
        &self,
        f: &mut fmt::Formatter<'_>,
        then_block: &Block,
        else_block: Option<&Block>,
    ) -> fmt::Result {
        for block in std::iter::once(then_block).chain(else_block) {
            f.write_str(" ")?;
            self.block(f, block)?;
        }
        f.write_str(")")
    }

    /// `(head place value)`.
    fn write(
        &self,
        f: &mut fmt::Formatter<'_>,
        head: &str,
        place: &Place,
        value: &Expr,
    ) -> fmt::Result {
        write!(f, "({head} ")?;
        self.place(f, place)?;
        f.write_str(" ")?;
        self.expr(f, value)?;
        f.write_str(")")
    }

    /// A local, `(. base name)` or `(index place i)`.
    fn place(&self, f: &mut fmt::Formatter<'_>, place: &Place) -> fmt::Result {
        match place {
            Place::Local(local) => self.local(f, *local),
            Place::Index { base, index } => {
                f.write_str("(index ")?;
                self.place(f, base)?;
                f.write_str(" ")?;
                self.expr(f, index)?;
                f.write_str(")")
            }
            Place::Some(base) => {
                f.write_str("(some ")?;
                self.place(f, base)?;
                f.write_str(")")
            }
            Place::StructField { base, index } => {
                f.write_str("(. ")?;
                self.place(f, base)?;
                write!(
                    f,
                    " {})",
                    self.program.struct_field(self.place_type(base), *index)
                )
            }
        }
    }

    /// The type of the value that `place` stores.
    fn place_type(&self, place: &Place) -> Type {
        let ty = match place {
            Place::Local(local) => return self.function.locals[local.0].ty,
            Place::StructField { base, index } => {
                let base_ty = self.place_type(base);
                let id = crate::types::expect_struct(base_ty);
                let args = crate::types::nominal_of(base_ty).1;
                return self.program.structs[id.0].fields[*index]
                    .ty
                    .subst(args.get());
            }
            Place::Index { base, .. } | Place::Some(base) => self.place_type(base),
        };
        match ty.kind() {
            TypeKind::Array(inner) | TypeKind::Optional(inner) => inner,
            _ => panic!("an element or a payload place should hold an array or an optional"),
        }
    }

    fn unary(&self, f: &mut fmt::Formatter<'_>, head: &str, operand: &Expr) -> fmt::Result {
        write!(f, "({head} ")?;
        self.expr(f, operand)?;
        f.write_str(")")
    }

    fn binary(
        &self,
        f: &mut fmt::Formatter<'_>,
        head: &str,
        lhs: &Expr,
        rhs: &Expr,
    ) -> fmt::Result {
        write!(f, "({head} ")?;
        self.expr(f, lhs)?;
        f.write_str(" ")?;
        self.expr(f, rhs)?;
        f.write_str(")")
    }

    /// `(head e1 e2 ...)`.
    fn list(
        &self,
        f: &mut fmt::Formatter<'_>,
        head: fmt::Arguments<'_>,
        exprs: &[Expr],
    ) -> fmt::Result {
        write!(f, "({head}")?;
        self.each(f, exprs)?;
        f.write_str(")")
    }

    /// `(interp ...)`, each part with a format as `(fmt <part> "<spec>")`.
    fn interpolate(
        &self,
        f: &mut fmt::Formatter<'_>,
        parts: &[Expr],
        formats: &[Format],
    ) -> fmt::Result {
        f.write_str("(interp")?;
        // The formats are in part order, so one pass over them meets each in turn.
        let mut formats = formats.iter().peekable();
        for (i, part) in parts.iter().enumerate() {
            f.write_str(" ")?;
            match formats.next_if(|format| format.part == i) {
                Some(format) => {
                    f.write_str("(fmt ")?;
                    self.expr(f, part)?;
                    write!(f, " \"{format}\")")?;
                }
                None => self.expr(f, part)?,
            }
        }
        f.write_str(")")
    }

    /// Writes each expression after a space.
    fn each(&self, f: &mut fmt::Formatter<'_>, exprs: &[Expr]) -> fmt::Result {
        exprs.iter().try_for_each(|e| {
            f.write_str(" ")?;
            self.expr(f, e)
        })
    }
}

impl Program {
    /// A type as `--emit tir` prints it: a class or an enum by its name.
    pub(crate) fn type_name(&self, ty: Type) -> String {
        let mut name = String::new();
        write_type(&mut name, ty, |head| self.head(head));
        name
    }

    /// `<a, b>` for `args`, each named as `type_name` names it; nothing for none.
    pub(crate) fn args_name(&self, args: &[Type]) -> String {
        let mut name = String::new();
        write_args(&mut name, args, |head| self.head(head));
        name
    }

    /// The name of `function`, a method, as `--emit tir` prints it, written from the type it is
    /// declared on, the interface of its conformance block and its bare name: the interface
    /// stands between the type and the method, so two conformances may each hold a `name`. Its
    /// own type arguments follow. `None` for a function, and for an instance that `mono` named:
    /// `Function::name` is then the whole name. Before `mono`, `Function::name` keeps the text
    /// without the interface.
    pub(crate) fn method_name(&self, function: &Function) -> Option<(String, bool)> {
        let method = function.method.as_deref()?;
        let owner = (function.owner).expect("a method should have the type it is declared on");
        let interface = function
            .conformance
            .map(|(interface, args)| (self.interfaces[interface.0].name.as_str(), args));
        let mut name = String::new();
        let cut = write_method(&mut name, owner, interface, method, |head| self.head(head));
        Some((name, cut))
    }

    /// The name of field `index` of the struct type `ty`.
    pub(crate) fn struct_field(&self, ty: Type, index: usize) -> &str {
        let id = crate::types::expect_struct(ty);
        (self.structs[id.0].fields[index].label.as_deref())
            .expect("a struct field should have its name as its label")
    }

    fn head(&self, head: Head) -> &str {
        match head {
            Head::Struct(id) => &self.structs[id.0].name,
            Head::Enum(id) => &self.enums[id.0].name,
            Head::Interface(id) => &self.interfaces[id.0].name,
            Head::Assoc(interface, k) => &self.interfaces[interface.0].assoc[k as usize],
            Head::Array => "[]",
            Head::String => "string",
        }
    }
}

impl fmt::Display for Program {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Structs first, then enums, then functions, one per line.
        let mut separator = "";
        for s in &self.structs {
            write!(f, "{separator}(struct {}", s.name)?;
            for field in &s.fields {
                let name = field.label.as_deref().unwrap_or_default();
                let ty = self.type_name(field.ty);
                if field.boxed {
                    write!(f, " ({name} (box {ty}))")?;
                } else {
                    write!(f, " ({name} {ty})")?;
                }
            }
            f.write_str(")")?;
            separator = "\n";
        }
        for e in &self.enums {
            write!(f, "{separator}(enum {}{}", e.name, angled(&e.type_params))?;
            for variant in &e.variants {
                if variant.fields.is_empty() {
                    write!(f, " {}", variant.name)?;
                    continue;
                }
                write!(f, " ({}", variant.name)?;
                for field in &variant.fields {
                    let ty = self.type_name(field.ty);
                    if field.boxed {
                        write!(f, " (box {ty})")?;
                    } else {
                        write!(f, " {ty}")?;
                    }
                }
                f.write_str(")")?;
            }
            f.write_str(")")?;
            separator = "\n";
        }
        for function in &self.functions {
            f.write_str(separator)?;
            separator = "\n";
            let printer = Printer {
                program: self,
                function,
            };
            let own = &function.type_params[function.owner_params..];
            let name = (self.method_name(function))
                .map_or_else(|| function.name.clone(), |(name, _)| name);
            let inlining = match function.inlining {
                Inlining::Default => "",
                Inlining::Always => " (inline always)",
                Inlining::Never => " (inline never)",
            };
            write!(f, "(fn {name}{}{inlining} (", angled(own))?;
            for (j, param) in function.params.iter().enumerate() {
                if j > 0 {
                    f.write_str(" ")?;
                }
                f.write_str(if function.locals[param.0].mutable {
                    "(mut "
                } else {
                    "("
                })?;
                printer.local(f, *param)?;
                write!(f, " {})", self.type_name(function.locals[param.0].ty))?;
            }
            write!(f, ") {} ", self.type_name(function.ret))?;
            printer.block(f, &function.body)?;
            f.write_str(")")?;
        }
        Ok(())
    }
}

/// ` ^depth` for a jump to an outer loop; nothing for the innermost one.
fn jump_depth(f: &mut fmt::Formatter<'_>, depth: usize) -> fmt::Result {
    if depth > 0 {
        write!(f, " ^{depth}")?;
    }
    Ok(())
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;
    use crate::symbol::Symbol;

    fn expr(kind: ExprKind, ty: Type) -> Expr {
        Expr::new(kind, ty, Span::new(0, 0))
    }

    /// `print(operand)`.
    fn print_of(operand: Expr) -> Expr {
        expr(
            ExprKind::Print {
                stream: Stream::Stdout,
                operand: Box::new(operand),
            },
            Type::UNIT,
        )
    }

    fn int(n: i64) -> Expr {
        expr(ExprKind::Int(i128::from(n)), Type::I64)
    }

    fn local(id: usize) -> Expr {
        expr(ExprKind::Local(LocalId(id)), Type::I64)
    }

    fn block(stmts: Vec<Stmt>) -> Block {
        Block {
            stmts,
            value: None,
            ty: Type::UNIT,
        }
    }

    #[test]
    fn jumps_should_print_their_depth_and_value() {
        let jump = |kind| Stmt::Expr(expr(kind, Type::NEVER));
        let inner = block(vec![
            jump(ExprKind::Break {
                depth: 1,
                value: Some(Box::new(int(1))),
            }),
            jump(ExprKind::Continue { depth: 1 }),
        ]);
        let outer = block(vec![
            Stmt::Expr(expr(
                ExprKind::Loop {
                    body: inner,
                    crossed: false,
                    stashed: false,
                    cover: None,
                },
                Type::NEVER,
            )),
            jump(ExprKind::Break {
                depth: 0,
                value: Some(Box::new(int(2))),
            }),
        ]);
        let program = Program {
            enums: vec![],
            functions: vec![Function {
                span: Span::new(0, 0),
                name: "f".into(),
                owner: None,
                conformance: None,
                method: None,
                type_params: vec![],
                owner_params: 0,
                prelude: false,
                inlining: Inlining::Default,
                test: None,
                cover_entry: None,
                cover_header: None,
                cover_body: None,
                params: vec![],
                ret: Type::I64,
                locals: vec![],
                needs_move_check: false,
                move_params: Vec::new(),
                env: Vec::new(),
                is_closure: false,
                body: Block {
                    stmts: vec![],
                    value: Some(Box::new(expr(
                        ExprKind::Loop {
                            body: outer,
                            crossed: true,
                            stashed: false,
                            cover: None,
                        },
                        Type::I64,
                    ))),
                    ty: Type::I64,
                },
            }],
            ..Program::default()
        };
        assert_eq!(
            program.to_string(),
            "(fn f () i64 (block (loop (block (loop (block (break ^1 1) (continue ^1))) (break 2)))))"
        );
    }

    /// `(if (!= x#1 2) (block (print (< 1 n#0 <= 9))))` and
    /// `(loop (block (if true (block (break)) (block))))`.
    fn if_and_loop() -> (Expr, Expr) {
        let x_ne_2 = expr(
            ExprKind::Equal {
                negated: true,
                lhs: Box::new(local(1)),
                rhs: Box::new(int(2)),
            },
            Type::BOOL,
        );
        let chain = expr(
            ExprKind::Compare {
                operands: vec![int(1), local(0), int(9)],
                ops: vec![CompareOp::Lt, CompareOp::Le],
                cover: Vec::new(),
            },
            Type::BOOL,
        );
        let print = print_of(chain);
        let if_stmt = expr(
            ExprKind::If {
                clauses: vec![CondClause::Cond {
                    expr: x_ne_2,
                    cover: None,
                }],
                then_block: block(vec![Stmt::Expr(print)]),
                else_block: None,
                cover: None,
            },
            Type::UNIT,
        );
        let brk = expr(
            ExprKind::Break {
                depth: 0,
                value: None,
            },
            Type::NEVER,
        );
        let inner_if = expr(
            ExprKind::If {
                clauses: vec![CondClause::Cond {
                    expr: expr(ExprKind::Bool(true), Type::BOOL),
                    cover: None,
                }],
                then_block: block(vec![Stmt::Expr(brk)]),
                else_block: Some(Box::new(block(vec![]))),
                cover: None,
            },
            Type::UNIT,
        );
        let looped = expr(
            ExprKind::Loop {
                body: block(vec![Stmt::Expr(inner_if)]),
                crossed: false,
                stashed: false,
                cover: None,
            },
            Type::UNIT,
        );
        (if_stmt, looped)
    }

    #[test]
    fn every_node_should_print() {
        let locals = vec![
            Local {
                name: Some("n".into()),
                ty: Type::I64,
                mutable: false,
            },
            Local {
                name: Some("x".into()),
                ty: Type::I64,
                mutable: true,
            },
            Local {
                name: None,
                ty: Type::I64,
                mutable: false,
            },
        ];
        let neg3 = expr(
            ExprKind::Unary {
                op: UnaryOp::Neg,
                operand: Box::new(int(3)),
            },
            Type::I64,
        );
        let call = expr(
            ExprKind::Call {
                func: FuncId(0),
                types: TypeArgs::NONE,
                args: vec![neg3],
            },
            Type::I64,
        );
        let x_plus_1 = expr(
            ExprKind::Binary {
                op: BinaryOp::Add,
                lhs: Box::new(local(1)),
                rhs: Box::new(int(1)),
                cover: None,
            },
            Type::I64,
        );
        let (if_stmt, looped) = if_and_loop();
        let ret = expr(ExprKind::Return(Some(Box::new(local(1)))), Type::NEVER);
        let program = Program {
            enums: vec![],
            functions: vec![Function {
                span: Span::new(0, 0),
                name: "f".into(),
                owner: None,
                conformance: None,
                method: None,
                type_params: Vec::new(),
                owner_params: 0,
                prelude: false,
                inlining: Inlining::Default,
                test: None,
                cover_entry: None,
                cover_header: None,
                cover_body: None,
                params: vec![LocalId(0)],
                ret: Type::I64,
                locals,
                needs_move_check: false,
                move_params: Vec::new(),
                env: Vec::new(),
                is_closure: false,
                body: Block {
                    stmts: vec![
                        Stmt::Let {
                            local: LocalId(1),
                            init: local(0),
                        },
                        Stmt::Assign {
                            place: Place::Local(LocalId(1)),
                            value: x_plus_1,
                            span: Span::new(0, 0),
                            cover: Vec::new(),
                        },
                        Stmt::Let {
                            local: LocalId(2),
                            init: call,
                        },
                        Stmt::Expr(if_stmt),
                        Stmt::Expr(looped),
                        Stmt::Expr(ret),
                    ],
                    value: None,
                    ty: Type::NEVER,
                },
            }],
            ..Program::default()
        };
        assert_eq!(
            program.to_string(),
            "(fn f ((n#0 i64)) i64 (block (let mut x#1 n#0) (= x#1 (+ x#1 1)) (let #2 (call f (- 3))) (if (!= x#1 2) (block (print (< 1 n#0 <= 9)))) (loop (block (if true (block (break)) (block)))) (return x#1)))"
        );
    }

    /// `match s { Running(c) => c  Idle => 0  _ => 1 }` over `enum State { Idle  Running(i64) }`.
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "the program is one literal, and each `Enum` literal lists every field"
    )]
    fn tir_should_print_a_match_over_an_enum() {
        let state = Type::intern(TypeKind::Enum(EnumId(0), TypeArgs::NONE));
        let pattern = |kind| Pattern {
            kind,
            span: Span::new(0, 0),
        };
        let arm = |kind, bindings, value| Arm {
            pattern: pattern(kind),
            bindings,
            guard: None,
            body: Block {
                stmts: vec![],
                value: Some(Box::new(value)),
                ty: Type::I64,
            },
            reachable: true,
            made: false,
            cover_arm: None,
            cover_guard_false: None,
            cover_span: None,
            cover_guard_if: None,
        };
        let arms = vec![
            arm(
                PatternKind::Variant {
                    variant: 1,
                    fields: vec![pattern(PatternKind::Bind(LocalId(1)))],
                },
                vec![LocalId(1)],
                local(1),
            ),
            arm(
                PatternKind::Variant {
                    variant: 0,
                    fields: vec![],
                },
                vec![],
                int(0),
            ),
            arm(PatternKind::Wild, vec![], int(1)),
        ];
        let matched = expr(
            ExprKind::Match {
                scrutinee: Box::new(expr(ExprKind::Local(LocalId(0)), state)),
                temp: LocalId(2),
                arms,
                cover: None,
                cover_header: None,
            },
            Type::I64,
        );
        let program = Program {
            enums: vec![Enum {
                name: "State".into(),
                span: Span::new(0, 0),
                instance: false,
                type_params: Vec::new(),
                variants: vec![
                    Variant {
                        name: "Idle".into(),
                        fields: vec![],
                    },
                    Variant {
                        name: "Running".into(),
                        fields: vec![Payload {
                            ty: Type::I64,
                            label: None,
                            boxed: false,
                            rank: Rank::Plain,
                        }],
                    },
                ],
                counted: false,
                cycle: None,
                reaches: false,
                move_only: false,
            }],
            functions: vec![Function {
                span: Span::new(0, 0),
                name: "f".into(),
                owner: None,
                conformance: None,
                method: None,
                type_params: Vec::new(),
                owner_params: 0,
                prelude: false,
                inlining: Inlining::Default,
                test: None,
                cover_entry: None,
                cover_header: None,
                cover_body: None,
                params: vec![LocalId(0)],
                ret: Type::I64,
                locals: vec![
                    param("s", state),
                    param("c", Type::I64),
                    Local {
                        name: None,
                        ty: state,
                        mutable: false,
                    },
                ],
                needs_move_check: false,
                move_params: Vec::new(),
                env: Vec::new(),
                is_closure: false,
                body: Block {
                    stmts: vec![],
                    value: Some(Box::new(matched)),
                    ty: Type::I64,
                },
            }],
            ..Program::default()
        };
        assert_eq!(
            program.to_string(),
            "(enum State Idle (Running i64))\n\
             (fn f ((s#0 State)) i64 (block (match s#0 (arm (Running c#1) (block c#1)) (arm Idle (block 0)) (arm _ (block 1)))))"
        );
    }

    /// A writer that refuses the write number `at`, and takes every other one.
    struct FailsAt {
        at: usize,
        writes: usize,
    }

    impl fmt::Write for FailsAt {
        fn write_str(&mut self, _: &str) -> fmt::Result {
            self.writes += 1;
            if self.writes - 1 == self.at {
                return Err(fmt::Error);
            }
            Ok(())
        }
    }

    /// `match o { Some(_) => 1  None => 0 }` over an `i64?`: the patterns of an optional.
    #[test]
    fn print_should_give_the_error_of_a_write_that_fails_in_an_optional_pattern() {
        use fmt::Write as _;

        let optional = Type::intern(TypeKind::Optional(Type::I64));
        let arm = |kind, value| Arm {
            pattern: Pattern {
                kind,
                span: Span::new(0, 0),
            },
            bindings: vec![],
            guard: None,
            body: Block {
                stmts: vec![],
                value: Some(Box::new(int(value))),
                ty: Type::I64,
            },
            reachable: true,
            made: false,
            cover_arm: None,
            cover_guard_false: None,
            cover_span: None,
            cover_guard_if: None,
        };
        let wild = Pattern {
            kind: PatternKind::Wild,
            span: Span::new(0, 0),
        };
        let matched = expr(
            ExprKind::Match {
                scrutinee: Box::new(expr(ExprKind::Local(LocalId(0)), optional)),
                temp: LocalId(1),
                arms: vec![
                    arm(PatternKind::Some(Box::new(wild)), 1),
                    arm(PatternKind::None, 0),
                ],
                cover: None,
                cover_header: None,
            },
            Type::I64,
        );
        let program = Program {
            functions: vec![Function {
                span: Span::new(0, 0),
                name: "f".into(),
                owner: None,
                conformance: None,
                method: None,
                type_params: Vec::new(),
                owner_params: 0,
                prelude: false,
                inlining: Inlining::Default,
                test: None,
                cover_entry: None,
                cover_header: None,
                cover_body: None,
                params: vec![LocalId(0)],
                ret: Type::I64,
                locals: vec![
                    param("o", optional),
                    Local {
                        name: None,
                        ty: optional,
                        mutable: false,
                    },
                ],
                needs_move_check: false,
                move_params: Vec::new(),
                env: Vec::new(),
                is_closure: false,
                body: Block {
                    stmts: vec![],
                    value: Some(Box::new(matched)),
                    ty: Type::I64,
                },
            }],
            ..Program::default()
        };
        assert_eq!(
            program.to_string(),
            "(fn f ((o#0 i64?)) i64 (block (match o#0 (arm (Some _) (block 1)) (arm None (block 0)))))"
        );
        // Whichever single write fails, the print gives that error and does not go on.
        let mut counter = FailsAt {
            at: usize::MAX,
            writes: 0,
        };
        write!(counter, "{program}").expect("a writer that never fails takes the print");
        for at in 0..counter.writes {
            let mut writer = FailsAt { at, writes: 0 };
            assert!(write!(writer, "{program}").is_err(), "write {at}");
        }
    }

    /// A method of a conformance block prints its interface between its type and its name, in its
    /// definition and in a call, and a method of the class itself prints none; a write that fails
    /// in any of them gives that error.
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "constructs a synthetic program to test conformance method formatting"
    )]
    fn print_should_name_a_conformance_method_with_its_interface() {
        use fmt::Write as _;

        let owner = Type::intern(TypeKind::Struct(StructId(0), TypeArgs::NONE));
        let method = Function {
            span: Span::new(0, 0),
            name: "C.name".into(),
            owner: Some(owner),
            conformance: Some((InterfaceId(0), TypeArgs::NONE)),
            method: Some("name".into()),
            type_params: Vec::new(),
            owner_params: 0,
            prelude: false,
            inlining: Inlining::Default,
            test: None,
            cover_entry: None,
            cover_header: None,
            cover_body: None,
            params: vec![LocalId(0)],
            ret: Type::I64,
            locals: vec![param("self", owner)],
            needs_move_check: false,
            move_params: Vec::new(),
            env: Vec::new(),
            is_closure: false,
            body: Block {
                stmts: vec![],
                value: Some(Box::new(int(1))),
                ty: Type::I64,
            },
        };
        // A method of the struct itself prints no interface.
        let own = Function {
            name: "C.get".into(),
            conformance: None,
            method: Some("get".into()),
            body: Block {
                stmts: vec![],
                value: Some(Box::new(int(2))),
                ty: Type::I64,
            },
            ..method.clone()
        };
        let caller = Function {
            span: Span::new(0, 0),
            name: "f".into(),
            owner: None,
            conformance: None,
            method: None,
            type_params: Vec::new(),
            owner_params: 0,
            prelude: false,
            inlining: Inlining::Default,
            test: None,
            cover_entry: None,
            cover_header: None,
            cover_body: None,
            params: vec![LocalId(0)],
            ret: Type::I64,
            locals: vec![param("c", owner)],
            needs_move_check: false,
            move_params: Vec::new(),
            env: Vec::new(),
            is_closure: false,
            body: Block {
                stmts: vec![],
                value: Some(Box::new(expr(
                    ExprKind::Call {
                        func: FuncId(1),
                        types: TypeArgs::NONE,
                        args: vec![expr(ExprKind::Local(LocalId(0)), owner)],
                    },
                    Type::I64,
                ))),
                ty: Type::I64,
            },
        };
        let program = Program {
            structs: vec![Struct {
                name: "C".into(),
                span: Span::new(0, 0),
                instance: false,
                type_params: Vec::new(),
                fields: Vec::new(),
                counted: false,
                cycle: None,
                reaches: false,
                move_only: false,
            }],
            interfaces: vec![Interface {
                methods: Vec::new(),
                assoc: Vec::new(),
                inherits: Vec::new(),
                move_params: Vec::new(),
                name: "Label".into(),
            }],
            functions: vec![caller, method, own],
            ..Program::default()
        };
        assert_eq!(
            program.to_string(),
            "(struct C)\n\
             (fn f ((c#0 C)) i64 (block (call C.Label.name c#0)))\n\
             (fn C.Label.name ((self#0 C)) i64 (block 1))\n\
             (fn C.get ((self#0 C)) i64 (block 2))"
        );
        // Whichever single write fails, the print gives that error and does not go on.
        let mut counter = FailsAt {
            at: usize::MAX,
            writes: 0,
        };
        write!(counter, "{program}").expect("a writer that never fails takes the print");
        for at in 0..counter.writes {
            let mut writer = FailsAt { at, writes: 0 };
            assert!(write!(writer, "{program}").is_err(), "write {at}");
        }
    }

    fn binary(op: BinaryOp, lhs: Expr, rhs: Expr) -> Expr {
        expr(
            ExprKind::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                cover: None,
            },
            Type::BOOL,
        )
    }

    fn param(name: &str, ty: Type) -> Local {
        Local {
            name: Some(name.into()),
            ty,
            mutable: false,
        }
    }

    #[test]
    fn functions_should_print_joined_by_newline() {
        // fn first() { return }
        // fn second(a: i64, ok: bool) -> bool { first(); ok && (a == 3 && a < 4) }
        let first = Function {
            span: Span::new(0, 0),
            name: "first".into(),
            owner: None,
            conformance: None,
            method: None,
            type_params: Vec::new(),
            owner_params: 0,
            prelude: false,
            inlining: Inlining::Default,
            test: None,
            cover_entry: None,
            cover_header: None,
            cover_body: None,
            params: vec![],
            ret: Type::UNIT,
            locals: vec![],
            needs_move_check: false,
            move_params: Vec::new(),
            env: Vec::new(),
            is_closure: false,
            body: block(vec![Stmt::Expr(expr(ExprKind::Return(None), Type::NEVER))]),
        };
        let call = expr(
            ExprKind::Call {
                func: FuncId(0),
                types: TypeArgs::intern(&[Type::I64]),
                args: vec![],
            },
            Type::UNIT,
        );
        let a_eq_3 = expr(
            ExprKind::Equal {
                negated: false,
                lhs: Box::new(local(0)),
                rhs: Box::new(int(3)),
            },
            Type::BOOL,
        );
        let a_lt_4 = expr(
            ExprKind::Compare {
                operands: vec![local(0), int(4)],
                ops: vec![CompareOp::Lt],
                cover: Vec::new(),
            },
            Type::BOOL,
        );
        let ok = expr(ExprKind::Local(LocalId(1)), Type::BOOL);
        let value = binary(BinaryOp::And, ok, binary(BinaryOp::And, a_eq_3, a_lt_4));
        let second = Function {
            span: Span::new(0, 0),
            name: "second".into(),
            owner: None,
            conformance: None,
            method: None,
            type_params: Vec::new(),
            owner_params: 0,
            prelude: false,
            inlining: Inlining::Default,
            test: None,
            cover_entry: None,
            cover_header: None,
            cover_body: None,
            params: vec![LocalId(0), LocalId(1)],
            ret: Type::BOOL,
            locals: vec![param("a", Type::I64), param("ok", Type::BOOL)],
            needs_move_check: false,
            move_params: Vec::new(),
            env: Vec::new(),
            is_closure: false,
            body: Block {
                stmts: vec![Stmt::Expr(call)],
                value: Some(Box::new(value)),
                ty: Type::BOOL,
            },
        };
        let program = Program {
            enums: vec![],
            functions: vec![first, second],
            ..Program::default()
        };
        assert_eq!(
            program.to_string(),
            "(fn first () unit (block (return)))\n\
             (fn second ((a#0 i64) (ok#1 bool)) bool (block (call first<i64>) (&& ok#1 (&& (== a#0 3) (< a#0 4)))))"
        );
    }

    #[test]
    fn binary_operator_display_should_print_every_variant() {
        let ops = [
            (BinaryOp::Add, "+"),
            (BinaryOp::AddUnchecked, "+unchecked"),
            (BinaryOp::Sub, "-"),
            (BinaryOp::Mul, "*"),
            (BinaryOp::Div, "/"),
            (BinaryOp::Rem, "%"),
            (BinaryOp::And, "&&"),
            (BinaryOp::Or, "||"),
            (BinaryOp::BitAnd, "&"),
            (BinaryOp::BitOr, "|"),
            (BinaryOp::BitXor, "^"),
            (BinaryOp::Shl, "<<"),
            (BinaryOp::ShlUnchecked, "<<unchecked"),
            (BinaryOp::Shr, ">>"),
            (BinaryOp::ShrUnchecked, ">>unchecked"),
            (BinaryOp::ShrZero, ">>zero"),
            (BinaryOp::ShrZeroUnchecked, ">>zero_unchecked"),
        ];
        for (op, symbol) in ops {
            assert_eq!(op.to_string(), symbol);
        }
    }

    #[test]
    fn float_literals_should_print() {
        let float = |x| expr(ExprKind::Float(x), Type::F64);
        let program = Program {
            enums: vec![],
            functions: vec![Function {
                span: Span::new(0, 0),
                name: "f".into(),
                owner: None,
                conformance: None,
                method: None,
                type_params: Vec::new(),
                owner_params: 0,
                prelude: false,
                inlining: Inlining::Default,
                test: None,
                cover_entry: None,
                cover_header: None,
                cover_body: None,
                params: vec![],
                ret: Type::UNIT,
                locals: vec![],
                needs_move_check: false,
                move_params: Vec::new(),
                env: Vec::new(),
                is_closure: false,
                body: block(
                    [1.0, 1e16, f64::NAN]
                        .into_iter()
                        .map(|x| Stmt::Expr(print_of(float(x))))
                        .collect(),
                ),
            }],
            ..Program::default()
        };
        assert_eq!(
            program.to_string(),
            "(fn f () unit (block (print 1.0) (print 1e16) (print nan)))"
        );
    }

    #[test]
    fn char_literals_and_conversions_should_print() {
        // fn f(c: char) { print('ä'); print(i64(c)); print(char(228)) }
        let char_lit = expr(ExprKind::Char('ä'), Type::CHAR);
        let to_i64 = expr(
            ExprKind::Convert {
                operand: Box::new(expr(ExprKind::Local(LocalId(0)), Type::CHAR)),
                wrapping: false,
            },
            Type::I64,
        );
        let to_char = expr(
            ExprKind::Convert {
                operand: Box::new(int(228)),
                wrapping: false,
            },
            Type::CHAR,
        );
        let print = |arg| Stmt::Expr(print_of(arg));
        let program = Program {
            enums: vec![],
            functions: vec![Function {
                span: Span::new(0, 0),
                name: "f".into(),
                owner: None,
                conformance: None,
                method: None,
                type_params: Vec::new(),
                owner_params: 0,
                prelude: false,
                inlining: Inlining::Default,
                test: None,
                cover_entry: None,
                cover_header: None,
                cover_body: None,
                params: vec![LocalId(0)],
                ret: Type::UNIT,
                locals: vec![param("c", Type::CHAR)],
                needs_move_check: false,
                move_params: Vec::new(),
                env: Vec::new(),
                is_closure: false,
                body: block(vec![print(char_lit), print(to_i64), print(to_char)]),
            }],
            ..Program::default()
        };
        assert_eq!(
            program.to_string(),
            "(fn f ((c#0 char)) unit (block (print 'ä') (print (i64 c#0)) (print (char 228))))"
        );
    }

    #[test]
    fn eprint_should_write_to_standard_error() {
        // fn f() { eprint(1) }
        let eprint = expr(
            ExprKind::Print {
                stream: Stream::Stderr,
                operand: Box::new(int(1)),
            },
            Type::UNIT,
        );
        let program = Program {
            enums: vec![],
            functions: vec![Function {
                span: Span::new(0, 0),
                name: "f".into(),
                owner: None,
                conformance: None,
                method: None,
                type_params: Vec::new(),
                owner_params: 0,
                prelude: false,
                inlining: Inlining::Default,
                test: None,
                cover_entry: None,
                cover_header: None,
                cover_body: None,
                params: vec![],
                ret: Type::UNIT,
                locals: vec![],
                needs_move_check: false,
                move_params: Vec::new(),
                env: Vec::new(),
                is_closure: false,
                body: block(vec![Stmt::Expr(eprint)]),
            }],
            ..Program::default()
        };
        assert_eq!(program.to_string(), "(fn f () unit (block (eprint 1)))");
    }

    #[test]
    fn read_line_should_print() {
        // fn f() { read_line() }
        let read_line = expr(ExprKind::ReadLine, Type::optional(Type::STRING));
        let program = Program {
            enums: vec![],
            functions: vec![Function {
                span: Span::new(0, 0),
                name: "f".into(),
                owner: None,
                conformance: None,
                method: None,
                type_params: Vec::new(),
                owner_params: 0,
                prelude: false,
                inlining: Inlining::Default,
                test: None,
                cover_entry: None,
                cover_header: None,
                cover_body: None,
                params: vec![],
                ret: Type::UNIT,
                locals: vec![],
                needs_move_check: false,
                move_params: Vec::new(),
                env: Vec::new(),
                is_closure: false,
                body: block(vec![Stmt::Expr(read_line)]),
            }],
            ..Program::default()
        };
        assert_eq!(program.to_string(), "(fn f () unit (block (read_line)))");
    }

    #[test]
    fn main_failed_should_print() {
        let lines = Box::new(expr(ExprKind::Local(LocalId(0)), Type::array(Type::STRING)));
        let left_out = Box::new(expr(ExprKind::Bool(false), Type::BOOL));
        let call = expr(ExprKind::MainFailed { lines, left_out }, Type::UNIT);
        let program = Program {
            enums: vec![],
            functions: vec![Function {
                span: Span::new(0, 0),
                name: "f".into(),
                owner: None,
                conformance: None,
                method: None,
                type_params: Vec::new(),
                owner_params: 0,
                prelude: false,
                inlining: Inlining::Default,
                test: None,
                cover_entry: None,
                cover_header: None,
                cover_body: None,
                params: vec![LocalId(0)],
                ret: Type::UNIT,
                locals: vec![param("lines", Type::array(Type::STRING))],
                needs_move_check: false,
                move_params: Vec::new(),
                env: Vec::new(),
                is_closure: false,
                body: block(vec![Stmt::Expr(call)]),
            }],
            ..Program::default()
        };
        assert_eq!(
            program.to_string(),
            "(fn f ((lines#0 [string])) unit (block (main_failed lines#0 false)))"
        );
    }

    #[test]
    fn words_should_print() {
        // fn f(s: string) { s.words() }
        let s = Box::new(expr(ExprKind::Local(LocalId(0)), Type::STRING));
        let words = expr(ExprKind::Words(s), Type::array(Type::STRING));
        let program = Program {
            enums: vec![],
            functions: vec![Function {
                span: Span::new(0, 0),
                name: "f".into(),
                owner: None,
                conformance: None,
                method: None,
                type_params: Vec::new(),
                owner_params: 0,
                prelude: false,
                inlining: Inlining::Default,
                test: None,
                cover_entry: None,
                cover_header: None,
                cover_body: None,
                params: vec![LocalId(0)],
                ret: Type::UNIT,
                locals: vec![param("s", Type::STRING)],
                needs_move_check: false,
                move_params: Vec::new(),
                env: Vec::new(),
                is_closure: false,
                body: block(vec![Stmt::Expr(words)]),
            }],
            ..Program::default()
        };
        assert_eq!(
            program.to_string(),
            "(fn f ((s#0 string)) unit (block (words s#0)))"
        );
    }

    #[test]
    fn strings_should_print() {
        // fn f(s: string) { print("a\"\n" + s) }
        let lit = expr(ExprKind::Str("a\"\n".into()), Type::STRING);
        let s = expr(ExprKind::Local(LocalId(0)), Type::STRING);
        let concat = ExprKind::Concat {
            lhs: Box::new(lit),
            rhs: Box::new(s),
        };
        let print = print_of(expr(concat, Type::STRING));
        let program = Program {
            enums: vec![],
            functions: vec![Function {
                span: Span::new(0, 0),
                name: "f".into(),
                owner: None,
                conformance: None,
                method: None,
                type_params: Vec::new(),
                owner_params: 0,
                prelude: false,
                inlining: Inlining::Default,
                test: None,
                cover_entry: None,
                cover_header: None,
                cover_body: None,
                params: vec![LocalId(0)],
                ret: Type::UNIT,
                locals: vec![param("s", Type::STRING)],
                needs_move_check: false,
                move_params: Vec::new(),
                env: Vec::new(),
                is_closure: false,
                body: block(vec![Stmt::Expr(print)]),
            }],
            ..Program::default()
        };
        assert_eq!(
            program.to_string(),
            r#"(fn f ((s#0 string)) unit (block (print (concat "a\"\n" s#0))))"#
        );
    }

    #[test]
    fn interpolation_should_print() {
        // fn f(s: string, n: i64) { print("a{s}{n}") }
        let parts = vec![
            expr(ExprKind::Str("a".into()), Type::STRING),
            expr(ExprKind::Local(LocalId(0)), Type::STRING),
            expr(ExprKind::Local(LocalId(1)), Type::I64),
        ];
        let interp = expr(
            ExprKind::Interpolate {
                parts,
                formats: vec![],
            },
            Type::STRING,
        );
        let print = print_of(interp);
        let program = Program {
            enums: vec![],
            functions: vec![Function {
                span: Span::new(0, 0),
                name: "f".into(),
                owner: None,
                conformance: None,
                method: None,
                type_params: Vec::new(),
                owner_params: 0,
                prelude: false,
                inlining: Inlining::Default,
                test: None,
                cover_entry: None,
                cover_header: None,
                cover_body: None,
                params: vec![LocalId(0), LocalId(1)],
                ret: Type::UNIT,
                locals: vec![param("s", Type::STRING), param("n", Type::I64)],
                needs_move_check: false,
                move_params: Vec::new(),
                env: Vec::new(),
                is_closure: false,
                body: block(vec![Stmt::Expr(print)]),
            }],
            ..Program::default()
        };
        assert_eq!(
            program.to_string(),
            r#"(fn f ((s#0 string) (n#1 i64)) unit (block (print (interp "a" s#0 n#1))))"#
        );
    }

    #[test]
    fn interpolation_should_print_each_format_with_its_part() {
        // fn f(n: i64, x: f64) { print("a{n:^4}{x:.3}{n:<10.0}") }, as if the checker allowed
        // the last precision.
        let n = || expr(ExprKind::Local(LocalId(0)), Type::I64);
        let parts = vec![
            expr(ExprKind::Str("a".into()), Type::STRING),
            n(),
            expr(ExprKind::Local(LocalId(1)), Type::F64),
            n(),
        ];
        let pad = |align, width| {
            Some(Pad {
                align,
                width,
                by_type: false,
            })
        };
        let formats = vec![
            Format {
                part: 1,
                pad: pad(Align::Center, 4),
                precision: None,
                pretty: false,
            },
            Format {
                part: 2,
                pad: None,
                precision: Some(3),
                pretty: false,
            },
            Format {
                part: 3,
                pad: pad(Align::Left, 10),
                precision: Some(0),
                pretty: false,
            },
        ];
        let interp = expr(ExprKind::Interpolate { parts, formats }, Type::STRING);
        let print = print_of(interp);
        let program = Program {
            enums: vec![],
            functions: vec![Function {
                span: Span::new(0, 0),
                name: "f".into(),
                owner: None,
                conformance: None,
                method: None,
                type_params: Vec::new(),
                owner_params: 0,
                prelude: false,
                inlining: Inlining::Default,
                test: None,
                cover_entry: None,
                cover_header: None,
                cover_body: None,
                params: vec![LocalId(0), LocalId(1)],
                ret: Type::UNIT,
                locals: vec![param("n", Type::I64), param("x", Type::F64)],
                needs_move_check: false,
                move_params: Vec::new(),
                env: Vec::new(),
                is_closure: false,
                body: block(vec![Stmt::Expr(print)]),
            }],
            ..Program::default()
        };
        assert_eq!(
            program.to_string(),
            r#"(fn f ((n#0 i64) (x#1 f64)) unit (block (print (interp "a" (fmt n#0 "^4") (fmt x#1 ".3") (fmt n#0 "<10.0")))))"#
        );
    }

    #[test]
    fn chars_bytes_and_string_from_chars_should_print() {
        // fn f(s: string) { let cs = s.chars(); print(s.bytes().len()); print(string(cs)) }
        let s = || Box::new(expr(ExprKind::Local(LocalId(0)), Type::STRING));
        let chars = || Box::new(expr(ExprKind::Local(LocalId(1)), Type::array(Type::CHAR)));
        let bytes = expr(ExprKind::Bytes(s()), Type::array(Type::U8));
        let print = |arg| Stmt::Expr(print_of(arg));
        let program = Program {
            enums: vec![],
            functions: vec![Function {
                span: Span::new(0, 0),
                name: "f".into(),
                owner: None,
                conformance: None,
                method: None,
                type_params: Vec::new(),
                owner_params: 0,
                prelude: false,
                inlining: Inlining::Default,
                test: None,
                cover_entry: None,
                cover_header: None,
                cover_body: None,
                params: vec![LocalId(0)],
                ret: Type::UNIT,
                locals: vec![
                    param("s", Type::STRING),
                    param("cs", Type::array(Type::CHAR)),
                ],
                needs_move_check: false,
                move_params: Vec::new(),
                env: Vec::new(),
                is_closure: false,
                body: block(vec![
                    Stmt::Let {
                        local: LocalId(1),
                        init: expr(ExprKind::Chars(s()), Type::array(Type::CHAR)),
                    },
                    print(expr(ExprKind::Len(Box::new(bytes)), Type::I64)),
                    print(expr(ExprKind::FromChars(chars()), Type::STRING)),
                ]),
            }],
            ..Program::default()
        };
        assert_eq!(
            program.to_string(),
            "(fn f ((s#0 string)) unit (block (let cs#1 (chars s#0)) (print (len (bytes s#0))) (print (string cs#1))))"
        );
    }

    #[test]
    fn appends_should_print() {
        // fn f() { let mut names = ["a"]; names[0] += "x" }
        let strings = Type::array(Type::STRING);
        let names = expr(
            ExprKind::ArrayLit(vec![expr(ExprKind::Str("a".into()), Type::STRING)]),
            strings,
        );
        let append = Stmt::Append {
            place: Place::Index {
                base: Box::new(Place::Local(LocalId(0))),
                index: int(0),
            },
            value: expr(ExprKind::Str("x".into()), Type::STRING),
            cover: Vec::new(),
        };
        let program = Program {
            enums: vec![],
            functions: vec![Function {
                span: Span::new(0, 0),
                name: "f".into(),
                owner: None,
                conformance: None,
                method: None,
                type_params: Vec::new(),
                owner_params: 0,
                prelude: false,
                inlining: Inlining::Default,
                test: None,
                cover_entry: None,
                cover_header: None,
                cover_body: None,
                params: vec![],
                ret: Type::UNIT,
                locals: vec![Local {
                    name: Some("names".into()),
                    ty: strings,
                    mutable: true,
                }],
                needs_move_check: false,
                move_params: Vec::new(),
                env: Vec::new(),
                is_closure: false,
                body: block(vec![
                    Stmt::Let {
                        local: LocalId(0),
                        init: names,
                    },
                    append,
                ]),
            }],
            ..Program::default()
        };
        assert_eq!(
            program.to_string(),
            r#"(fn f () unit (block (let mut names#0 (array "a")) (append (index names#0 0) "x")))"#
        );
    }

    #[test]
    fn pushes_should_print() {
        // fn f() { let mut xs = [1]; xs.push(2) }
        let ints = Type::array(Type::I64);
        let push = Stmt::Push {
            place: Place::Local(LocalId(0)),
            value: int(2),
            span: Span::new(0, 0),
            cover: Vec::new(),
        };
        let program = Program {
            enums: vec![],
            functions: vec![Function {
                span: Span::new(0, 0),
                name: "f".into(),
                owner: None,
                conformance: None,
                method: None,
                type_params: Vec::new(),
                owner_params: 0,
                prelude: false,
                inlining: Inlining::Default,
                test: None,
                cover_entry: None,
                cover_header: None,
                cover_body: None,
                params: vec![],
                ret: Type::UNIT,
                locals: vec![Local {
                    name: Some("xs".into()),
                    ty: ints,
                    mutable: true,
                }],
                needs_move_check: false,
                move_params: Vec::new(),
                env: Vec::new(),
                is_closure: false,
                body: block(vec![
                    Stmt::Let {
                        local: LocalId(0),
                        init: expr(ExprKind::ArrayLit(vec![int(1)]), ints),
                    },
                    push,
                ]),
            }],
            ..Program::default()
        };
        assert_eq!(
            program.to_string(),
            "(fn f () unit (block (let mut xs#0 (array 1)) (push xs#0 2)))"
        );
    }

    #[test]
    fn panic_should_print() {
        // fn f() { panic("x") }
        let message = expr(ExprKind::Str("x".into()), Type::STRING);
        let panic = expr(ExprKind::Panic(Box::new(message)), Type::NEVER);
        let program = Program {
            enums: vec![],
            functions: vec![Function {
                span: Span::new(0, 0),
                name: "f".into(),
                owner: None,
                conformance: None,
                method: None,
                type_params: Vec::new(),
                owner_params: 0,
                prelude: false,
                inlining: Inlining::Default,
                test: None,
                cover_entry: None,
                cover_header: None,
                cover_body: None,
                params: vec![],
                ret: Type::UNIT,
                locals: vec![],
                needs_move_check: false,
                move_params: Vec::new(),
                env: Vec::new(),
                is_closure: false,
                body: block(vec![Stmt::Expr(panic)]),
            }],
            ..Program::default()
        };
        assert_eq!(program.to_string(), r#"(fn f () unit (block (panic "x")))"#);
    }

    fn block_expr(stmts: Vec<Stmt>, value: Option<Expr>) -> Expr {
        let block = Block {
            stmts,
            value: value.map(Box::new),
            ty: Type::I64,
        };
        expr(ExprKind::Block(block), Type::I64)
    }

    #[test]
    fn types_should_print_their_source_names() {
        let nested = Type::optional(Type::array(Type::array(Type::optional(Type::I64))));
        let param = |name, i| Type::intern(TypeKind::Param(Symbol::intern(name), i));
        for (ty, text) in [
            (Type::I64, "i64"),
            (Type::U8, "u8"),
            (Type::F64, "f64"),
            (Type::BOOL, "bool"),
            (Type::CHAR, "char"),
            (Type::STRING, "string"),
            (Type::UNIT, "unit"),
            (Type::NEVER, "never"),
            (nested, "[[i64?]]?"),
            (param("T", 0), "T"),
        ] {
            assert_eq!(ty.to_string(), text);
        }
        // Kept so that a failing test's message names the type, not a table index.
        assert_eq!(
            format!("{:?}", Type::optional(Type::I64)),
            "Optional(Int(I64))"
        );
    }

    #[test]
    fn prints_an_enum_type_by_its_id() {
        let ty = Type::optional(Type::intern(TypeKind::Enum(EnumId(2), TypeArgs::NONE)));
        assert_eq!(ty.to_string(), "enum#2?");
    }

    #[test]
    fn type_names_should_write_the_arguments() {
        let t = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let program = Program {
            enums: vec![Enum {
                name: "Tree".into(),
                span: Span::new(0, 0),
                instance: false,
                type_params: Vec::new(),
                variants: vec![],
                counted: false,
                cycle: None,
                reaches: false,
                move_only: false,
            }],
            functions: vec![],
            ..Program::default()
        };
        let pair = TypeArgs::intern(&[Type::I64, t]);
        let enumeration = |args| Type::intern(TypeKind::Enum(EnumId(0), args));
        for (ty, text) in [
            (enumeration(TypeArgs::NONE), "Tree"),
            (enumeration(pair), "Tree<i64, T>"),
            (t, "T"),
        ] {
            assert_eq!(program.type_name(ty), text);
        }
    }

    /// A type nested deeper than a 64 KiB stack allows recursing into is named all the same, cut
    /// at `NAME_LIMIT` bytes.
    #[test]
    fn deep_types_should_be_cut_in_tir_names() {
        let levels = 10_000;
        let name = std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(move || {
                let mut ty = Type::I64;
                for _ in 0..levels {
                    ty = Type::array(ty);
                }
                let program = Program {
                    enums: Vec::new(),
                    functions: Vec::new(),
                    ..Program::default()
                };
                program.type_name(ty)
            })
            .expect("the thread should start")
            .join()
            .expect("naming should not overflow the stack");
        let limit = crate::types::NAME_LIMIT;
        assert_eq!(
            name,
            format!("{}...{}", "[".repeat(limit / 2), "]".repeat(limit / 2))
        );
    }

    /// A block with one expression whose `kind` changed from a leaf to a `return` after
    /// `Expr::new`, so its flag is stale.
    #[cfg(debug_assertions)]
    fn stale_flag_in_a_block() -> Block {
        let mut stale = int(1);
        stale.kind = ExprKind::Return(None);
        block(vec![Stmt::Expr(stale)])
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "the exit flag should match")]
    fn assert_exit_flags_should_panic_on_a_node_with_a_wrong_flag() {
        assert_block_exit_flags(&stale_flag_in_a_block());
    }

    #[test]
    #[cfg(debug_assertions)]
    fn refresh_exits_should_set_the_flag_again_after_a_change_of_kind() {
        let mut block = stale_flag_in_a_block();
        let Some(Stmt::Expr(e)) = block.stmts.first_mut() else {
            panic!("the block should hold the expression");
        };
        e.refresh_exits();
        assert_block_exit_flags(&block);
        assert!(block.exits());
    }

    #[test]
    fn exits_should_find_a_jump_at_any_depth() {
        let (if_stmt, looped) = if_and_loop();
        // A `break` in a loop in a block's statement, and in a block's value.
        assert!(block_expr(vec![Stmt::Expr(looped)], None).exits());
        let (_, looped) = if_and_loop();
        assert!(block_expr(vec![], Some(looped)).exits());
        // A `continue` in a `let` initializer, and a `return` in an argument of a call.
        let cont = expr(ExprKind::Continue { depth: 0 }, Type::NEVER);
        let let_cont = Stmt::Let {
            local: LocalId(0),
            init: block_expr(vec![Stmt::Expr(cont)], None),
        };
        assert!(block_expr(vec![let_cont], Some(int(1))).exits());
        let ret = expr(ExprKind::Return(None), Type::NEVER);
        let call = ExprKind::Call {
            func: FuncId(0),
            types: TypeArgs::NONE,
            args: vec![int(1), ret],
        };
        assert!(expr(call, Type::UNIT).exits());
        // A `return` in an argument of a variant.
        let variant = ExprKind::Variant {
            id: EnumId(0),
            variant: 0,
            args: vec![int(1), expr(ExprKind::Return(None), Type::NEVER)],
        };
        assert!(
            expr(
                variant,
                Type::intern(TypeKind::Enum(EnumId(0), TypeArgs::NONE))
            )
            .exits()
        );
        // A panic ends the process: only a `return` in its message exits.
        let panic = |message| expr(ExprKind::Panic(Box::new(message)), Type::NEVER);
        assert!(!panic(expr(ExprKind::Str("x".into()), Type::STRING)).exits());
        assert!(panic(expr(ExprKind::Return(None), Type::NEVER)).exits());
        // A `return` in the string that `words()` splits.
        let words = |base| expr(ExprKind::Words(Box::new(base)), Type::array(Type::STRING));
        assert!(words(expr(ExprKind::Return(None), Type::NEVER)).exits());
        assert!(!words(local(0)).exits());
        // An `if`, a comparison chain and a print with no jump in them.
        assert!(!if_stmt.exits());
        assert!(!block_expr(vec![Stmt::Expr(if_stmt)], Some(int(1))).exits());
    }

    /// A jump in any part of a `MutCall`, safe or plain, makes it exit.
    /// With no jump, the `MutCall` does not exit.
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "table covering each MutCall part with and without safe"
    )]
    fn mut_call_should_exit_when_a_part_of_it_exits() {
        let jump = || expr(ExprKind::Return(None), Type::NEVER);
        let empty = || block(vec![]);
        let setup_jump = || {
            vec![Stmt::Let {
                local: LocalId(2),
                init: jump(),
            }]
        };
        let block_jump = || block(vec![Stmt::Expr(jump())]);
        let mut_call = |safe: Option<(Expr, Block)>,
                        call: Expr,
                        setup: Vec<Stmt>,
                        back: Block,
                        read: Expr,
                        apart_lhs: Expr| {
            let safe = safe.map(|(index, lets)| {
                Box::new(SafeReceiver {
                    place: Place::Some(Box::new(Place::Index {
                        base: Box::new(Place::Local(LocalId(0))),
                        index,
                    })),
                    lets,
                    plain: None,
                    cover: Vec::new(),
                })
            });
            expr(
                ExprKind::MutCall {
                    call: Box::new(call),
                    muts: vec![MutArg {
                        setup,
                        temp: LocalId(1),
                        read,
                        mode: MutArgMode::CopyIn,
                        span: Span::new(0, 0),
                    }],
                    back: Box::new(back),
                    apart: vec![ApartTest {
                        first: 0,
                        second: 0,
                        pairs: vec![(apart_lhs, int(4))],
                    }],
                    safe,
                },
                Type::UNIT,
            )
        };
        let safe_ok = || Some((int(0), empty()));
        let rows = [
            (
                "plain none",
                false,
                mut_call(None, int(1), vec![], empty(), int(2), int(5)),
            ),
            (
                "plain call",
                true,
                mut_call(None, jump(), vec![], empty(), int(2), int(5)),
            ),
            (
                "plain muts[0].setup",
                true,
                mut_call(None, int(1), setup_jump(), empty(), int(2), int(5)),
            ),
            (
                "plain back",
                true,
                mut_call(None, int(1), vec![], block_jump(), int(2), int(5)),
            ),
            (
                "plain read",
                true,
                mut_call(None, int(1), vec![], empty(), jump(), int(5)),
            ),
            (
                "plain apart",
                true,
                mut_call(None, int(1), vec![], empty(), int(2), jump()),
            ),
            (
                "safe none",
                false,
                mut_call(safe_ok(), int(1), vec![], empty(), int(2), int(5)),
            ),
            (
                "safe.place index",
                true,
                mut_call(
                    Some((jump(), empty())),
                    int(1),
                    vec![],
                    empty(),
                    int(2),
                    int(5),
                ),
            ),
            (
                "safe.lets",
                true,
                mut_call(
                    Some((int(0), block_jump())),
                    int(1),
                    vec![],
                    empty(),
                    int(2),
                    int(5),
                ),
            ),
            (
                "safe call",
                true,
                mut_call(safe_ok(), jump(), vec![], empty(), int(2), int(5)),
            ),
            (
                "safe muts[0].setup",
                true,
                mut_call(safe_ok(), int(1), setup_jump(), empty(), int(2), int(5)),
            ),
            (
                "safe back",
                true,
                mut_call(safe_ok(), int(1), vec![], block_jump(), int(2), int(5)),
            ),
            (
                "safe read",
                true,
                mut_call(safe_ok(), int(1), vec![], empty(), jump(), int(5)),
            ),
            (
                "safe apart",
                true,
                mut_call(safe_ok(), int(1), vec![], empty(), int(2), jump()),
            ),
        ];
        for (name, wanted, node) in rows {
            assert_eq!(node.exits(), wanted, "{name}");
        }
    }

    /// One sample per `ExprKind` variant, with every direct child tagged `1..=children` in
    /// `each_child_mut` visit order.
    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive table covering every ExprKind variant"
    )]
    fn all_expr_kind_samples() -> Vec<(&'static str, ExprKind, usize)> {
        const VARIANT_COUNT: usize = 60;
        fn classify(kind: &ExprKind) -> usize {
            match kind {
                ExprKind::Int(_) => 0,
                ExprKind::Float(_) => 1,
                ExprKind::Bool(_) => 2,
                ExprKind::Char(_) => 3,
                ExprKind::Str(_) => 4,
                ExprKind::None => 5,
                ExprKind::Unit => 6,
                ExprKind::Local(_) => 7,
                ExprKind::Call { .. } => 8,
                ExprKind::InterfaceCall { .. } => 9,
                ExprKind::Variant { .. } => 10,
                ExprKind::Struct { .. } => 11,
                ExprKind::StructField { .. } => 12,
                ExprKind::Wrap(_) => 13,
                ExprKind::ToAny(_) => 14,
                ExprKind::FuncRef { .. } => 15,
                ExprKind::CallValue { .. } => 16,
                ExprKind::DynCall { .. } => 17,
                ExprKind::Convert { .. } => 18,
                ExprKind::Print { .. } => 19,
                ExprKind::Dbg { .. } => 20,
                ExprKind::Panic(_) => 21,
                ExprKind::Assert { .. } => 22,
                ExprKind::ReadLine => 23,
                ExprKind::TypeName(_) => 24,
                ExprKind::ArrayLit(_) => 25,
                ExprKind::ArrayFill { .. } => 26,
                ExprKind::Index { .. } => 27,
                ExprKind::Slice { .. } => 28,
                ExprKind::Len(_) => 29,
                ExprKind::Chars(_) => 30,
                ExprKind::Bytes(_) => 31,
                ExprKind::ToBytes { .. } => 32,
                ExprKind::FromBytes { .. } => 33,
                ExprKind::Words(_) => 34,
                ExprKind::Lines(_) => 58,
                ExprKind::File { .. } => 59,
                ExprKind::FromChars(_) => 35,
                ExprKind::Math { .. } => 36,
                ExprKind::Unary { .. } => 37,
                ExprKind::Move { .. } => 38,
                ExprKind::Binary { .. } => 39,
                ExprKind::Interpolate { .. } => 40,
                ExprKind::Concat { .. } => 41,
                ExprKind::Compare { .. } => 42,
                ExprKind::Equal { .. } => 43,
                ExprKind::If { .. } => 44,
                ExprKind::IfSome { .. } => 45,
                ExprKind::Match { .. } => 46,
                ExprKind::Loop { .. } => 47,
                ExprKind::Break { .. } => 48,
                ExprKind::Continue { .. } => 49,
                ExprKind::Return(_) => 50,
                ExprKind::Block(_) => 51,
                ExprKind::Pop { .. } => 52,
                ExprKind::MutCall { .. } => 53,
                ExprKind::ByteStr(_) => 54,
                ExprKind::Closure { .. } => 55,
                ExprKind::MainFailed { .. } => 56,
                ExprKind::Is { .. } => 57,
            }
        }

        let n = |k| Box::new(int(k));
        let ints = |ks: [i64; 2]| ks.map(int).into();
        let valued = |k| Block {
            stmts: Vec::new(),
            value: Some(n(k)),
            ty: Type::I64,
        };
        let arm = |guard, k| Arm {
            pattern: Pattern {
                kind: PatternKind::Wild,
                span: Span::new(0, 0),
            },
            bindings: Vec::new(),
            guard,
            body: valued(k),
            reachable: true,
            made: false,
            cover_arm: None,
            cover_guard_false: None,
            cover_span: None,
            cover_guard_if: None,
        };
        let indexed_place = |k| Place::Index {
            base: Box::new(Place::Local(LocalId(0))),
            index: int(k),
        };
        let loop_body = Block {
            stmts: vec![
                Stmt::Let {
                    local: LocalId(0),
                    init: int(1),
                },
                Stmt::Expr(int(2)),
                Stmt::Assign {
                    place: Place::StructField {
                        base: Box::new(indexed_place(3)),
                        index: 0,
                    },
                    value: int(4),
                    span: Span::new(0, 0),
                    cover: Vec::new(),
                },
                Stmt::Append {
                    place: indexed_place(5),
                    value: int(6),
                    cover: Vec::new(),
                },
                Stmt::Push {
                    place: indexed_place(7),
                    value: int(8),
                    span: Span::new(0, 0),
                    cover: Vec::new(),
                },
                Stmt::Compound {
                    place: Place::Some(Box::new(indexed_place(9))),
                    op: BinaryOp::Add,
                    value: int(10),
                    span: Span::new(0, 0),
                    cover: Vec::new(),
                },
                Stmt::LetElse {
                    scrutinee: int(11),
                    test: LetElseTest::Some { bind: LocalId(0) },
                    else_block: valued(12),
                    cover: None,
                },
                Stmt::ForArray {
                    item: LocalId(0),
                    iterable: int(13),
                    body: valued(14),
                    span: Span::new(0, 0),
                    cover: None,
                },
            ],
            value: Some(n(15)),
            ty: Type::I64,
        };
        let cases = vec![
            ("Int", ExprKind::Int(1), 0),
            ("Float", ExprKind::Float(1.0), 0),
            ("Bool", ExprKind::Bool(true), 0),
            ("Char", ExprKind::Char('a'), 0),
            ("Str", ExprKind::Str("a".into()), 0),
            ("ByteStr", ExprKind::ByteStr(vec![b'a'].into()), 0),
            ("None", ExprKind::None, 0),
            ("Unit", ExprKind::Unit, 0),
            ("Local", ExprKind::Local(LocalId(0)), 0),
            (
                "Call",
                ExprKind::Call {
                    func: FuncId(0),
                    types: TypeArgs::NONE,
                    args: ints([1, 2]),
                },
                2,
            ),
            (
                "InterfaceCall",
                ExprKind::InterfaceCall {
                    interface: InterfaceId(0),
                    iargs: TypeArgs::NONE,
                    method: 0,
                    types: TypeArgs::NONE,
                    args: ints([1, 2]),
                },
                2,
            ),
            (
                "Variant",
                ExprKind::Variant {
                    id: EnumId(0),
                    variant: 0,
                    args: ints([1, 2]),
                },
                2,
            ),
            (
                "Struct",
                ExprKind::Struct {
                    id: StructId(0),
                    args: ints([1, 2]),
                },
                2,
            ),
            (
                "StructField",
                ExprKind::StructField {
                    base: n(1),
                    index: 0,
                },
                1,
            ),
            ("Wrap", ExprKind::Wrap(n(1)), 1),
            ("ToAny", ExprKind::ToAny(n(1)), 1),
            (
                "FuncRef",
                ExprKind::FuncRef {
                    func: FuncId(0),
                    types: TypeArgs::NONE,
                },
                0,
            ),
            (
                "CallValue",
                ExprKind::CallValue {
                    callee: n(1),
                    args: ints([2, 3]),
                    modes: vec![DynArgMode::Owned; 2],
                },
                3,
            ),
            (
                "DynCall",
                ExprKind::DynCall {
                    interface: InterfaceId(0),
                    iargs: TypeArgs::NONE,
                    method: 0,
                    args: ints([1, 2]),
                    modes: vec![DynArgMode::Owned; 2],
                },
                2,
            ),
            (
                "Closure",
                ExprKind::Closure {
                    func: FuncId(0),
                    types: TypeArgs::NONE,
                    captures: Vec::new(),
                },
                0,
            ),
            (
                "Convert",
                ExprKind::Convert {
                    operand: n(1),
                    wrapping: false,
                },
                1,
            ),
            (
                "Print",
                ExprKind::Print {
                    stream: Stream::Stdout,
                    operand: n(1),
                },
                1,
            ),
            (
                "Dbg",
                ExprKind::Dbg {
                    at: Span::new(0, 0),
                    text: "x".into(),
                    operand: n(1),
                },
                1,
            ),
            ("Panic", ExprKind::Panic(n(1)), 1),
            (
                "Assert(Bool)",
                ExprKind::Assert {
                    at: Span::new(0, 0),
                    text: "x".into(),
                    kind: AssertKind::Bool(n(1)),
                    message: Some(n(2)),
                },
                2,
            ),
            (
                "Assert(Compare)",
                ExprKind::Assert {
                    at: Span::new(0, 0),
                    text: "x".into(),
                    kind: AssertKind::Compare {
                        op: AssertCompareOp::Eq,
                        dispatch: AssertCompareDispatch::Generated,
                        lhs: n(1),
                        rhs: n(2),
                    },
                    message: Some(n(3)),
                },
                3,
            ),
            ("ReadLine", ExprKind::ReadLine, 0),
            (
                "MainFailed",
                ExprKind::MainFailed {
                    lines: n(1),
                    left_out: n(2),
                },
                2,
            ),
            (
                "Is",
                ExprKind::Is {
                    scrutinee: n(1),
                    pattern: Box::new(Pattern {
                        kind: PatternKind::Wild,
                        span: Span::new(0, 0),
                    }),
                },
                1,
            ),
            ("TypeName", ExprKind::TypeName(Type::I64), 0),
            ("ArrayLit", ExprKind::ArrayLit(ints([1, 2])), 2),
            (
                "ArrayFill",
                ExprKind::ArrayFill {
                    value: n(1),
                    len: n(2),
                },
                2,
            ),
            (
                "Index",
                ExprKind::Index {
                    base: n(1),
                    index: n(2),
                },
                2,
            ),
            (
                "Slice",
                ExprKind::Slice {
                    base: n(1),
                    start: Some(n(2)),
                    end: Some(n(3)),
                    inclusive: false,
                    safe: false,
                    span: Span::new(0, 0),
                },
                3,
            ),
            ("Len", ExprKind::Len(n(1)), 1),
            ("Chars", ExprKind::Chars(n(1)), 1),
            ("Bytes", ExprKind::Bytes(n(1)), 1),
            (
                "ToBytes",
                ExprKind::ToBytes {
                    value: n(1),
                    endian: Endian::Little,
                },
                1,
            ),
            (
                "FromBytes",
                ExprKind::FromBytes {
                    bytes: n(1),
                    target: crate::number::NumberType::Int(IntType::U32),
                    endian: Endian::Big,
                },
                1,
            ),
            ("Words", ExprKind::Words(n(1)), 1),
            ("Lines", ExprKind::Lines(n(1)), 1),
            (
                "File",
                ExprKind::File {
                    op: FileOp::Write,
                    args: ints([1, 2]),
                },
                2,
            ),
            ("FromChars", ExprKind::FromChars(n(1)), 1),
            (
                "Math",
                ExprKind::Math {
                    op: MathOp::Abs,
                    operands: ints([1, 2]),
                },
                2,
            ),
            (
                "Unary",
                ExprKind::Unary {
                    op: UnaryOp::Neg,
                    operand: n(1),
                },
                1,
            ),
            ("Move", ExprKind::Move { operand: n(1) }, 1),
            (
                "Binary",
                ExprKind::Binary {
                    op: BinaryOp::Add,
                    lhs: n(1),
                    rhs: n(2),
                    cover: None,
                },
                2,
            ),
            (
                "Interpolate",
                ExprKind::Interpolate {
                    parts: ints([1, 2]),
                    formats: Vec::new(),
                },
                2,
            ),
            (
                "Concat",
                ExprKind::Concat {
                    lhs: n(1),
                    rhs: n(2),
                },
                2,
            ),
            (
                "Compare",
                ExprKind::Compare {
                    operands: ints([1, 2]),
                    ops: vec![CompareOp::Lt],
                    cover: Vec::new(),
                },
                2,
            ),
            (
                "Equal",
                ExprKind::Equal {
                    negated: false,
                    lhs: n(1),
                    rhs: n(2),
                },
                2,
            ),
            (
                "If",
                ExprKind::If {
                    clauses: vec![CondClause::Cond {
                        expr: *n(1),
                        cover: None,
                    }],
                    then_block: valued(2),
                    else_block: Some(Box::new(valued(3))),
                    cover: None,
                },
                3,
            ),
            (
                "IfSome",
                ExprKind::IfSome {
                    origin: Box::new(IfSomeOrigin::IfLet),
                    bind: LocalId(0),
                    scrutinee: n(1),
                    then_block: valued(2),
                    else_block: Some(Box::new(valued(3))),
                    cover: None,
                },
                3,
            ),
            (
                "Match",
                ExprKind::Match {
                    scrutinee: n(1),
                    temp: LocalId(0),
                    arms: vec![arm(Some(int(2)), 3), arm(None, 4)],
                    cover: None,
                    cover_header: None,
                },
                4,
            ),
            (
                "Loop",
                ExprKind::Loop {
                    body: loop_body,
                    crossed: false,
                    stashed: false,
                    cover: None,
                },
                15,
            ),
            (
                "Break(None)",
                ExprKind::Break {
                    depth: 0,
                    value: None,
                },
                0,
            ),
            (
                "Break(Some)",
                ExprKind::Break {
                    depth: 0,
                    value: Some(n(1)),
                },
                1,
            ),
            ("Continue", ExprKind::Continue { depth: 0 }, 0),
            ("Return(None)", ExprKind::Return(None), 0),
            ("Return(Some)", ExprKind::Return(Some(n(1))), 1),
            ("Block", ExprKind::Block(valued(1)), 1),
            (
                "Pop",
                ExprKind::Pop {
                    place: Box::new(indexed_place(1)),
                    span: Span::new(0, 0),
                },
                1,
            ),
            (
                "MutCall(plain)",
                ExprKind::MutCall {
                    call: n(5),
                    muts: vec![MutArg {
                        setup: vec![Stmt::Let {
                            local: LocalId(2),
                            init: int(1),
                        }],
                        temp: LocalId(1),
                        read: int(2),
                        mode: MutArgMode::CopyIn,
                        span: Span::new(0, 0),
                    }],
                    back: Box::new(valued(6)),
                    apart: vec![ApartTest {
                        first: 0,
                        second: 0,
                        pairs: vec![(int(3), int(4))],
                    }],
                    safe: None,
                },
                6,
            ),
            (
                "MutCall(safe)",
                ExprKind::MutCall {
                    call: n(7),
                    muts: vec![MutArg {
                        setup: vec![Stmt::Let {
                            local: LocalId(3),
                            init: int(3),
                        }],
                        temp: LocalId(1),
                        read: int(4),
                        mode: MutArgMode::CopyIn,
                        span: Span::new(0, 0),
                    }],
                    back: Box::new(valued(8)),
                    apart: vec![ApartTest {
                        first: 0,
                        second: 0,
                        pairs: vec![(int(5), int(6))],
                    }],
                    safe: Some(Box::new(SafeReceiver {
                        place: Place::Some(Box::new(indexed_place(1))),
                        lets: Block {
                            stmts: vec![Stmt::Let {
                                local: LocalId(2),
                                init: int(2),
                            }],
                            value: None,
                            ty: Type::UNIT,
                        },
                        plain: None,
                        cover: Vec::new(),
                    })),
                },
                8,
            ),
        ];

        let mut seen = [false; VARIANT_COUNT];
        for (_, kind, _) in &cases {
            seen[classify(kind)] = true;
        }
        assert!(
            seen.iter().all(|&covered| covered),
            "every ExprKind variant should be covered"
        );
        cases
    }

    /// Replacing any direct child of any `ExprKind` with a `Return` sets `exits()` to true.
    #[test]
    fn exits_should_be_true_when_any_direct_child_exits() {
        for (name, kind, children) in all_expr_kind_samples() {
            let is_jump = matches!(
                kind,
                ExprKind::Break { .. } | ExprKind::Continue { .. } | ExprKind::Return(_)
            );
            let base = expr(kind, Type::I64);
            assert_eq!(base.exits(), is_jump, "{name} baseline");
            for target in 0..children {
                let mut mutated = base.clone();
                let mut idx = 0usize;
                mutated.each_child_mut(&mut |child| {
                    if idx == target {
                        *child = expr(ExprKind::Return(None), Type::NEVER);
                    }
                    idx += 1;
                });
                assert_eq!(idx, children, "{name} child count");
                mutated.refresh_exits();
                assert!(mutated.exits(), "{name} child {target}");
            }
        }
    }

    /// `each_child_mut` reaches each expression directly inside every kind, in order: through
    /// its blocks, statements and places, and no further.
    #[test]
    fn each_child_mut_should_reach_every_direct_child() {
        let n = |k| Box::new(int(k));
        let mut cases = all_expr_kind_samples();
        cases.extend([
            // A missing bound leaves one child less.
            (
                "Slice(start=None)",
                ExprKind::Slice {
                    base: n(1),
                    start: None,
                    end: Some(n(2)),
                    inclusive: true,
                    safe: false,
                    span: Span::new(0, 0),
                },
                2,
            ),
            // `2` is a grandchild, under the `-`, which `f` would have to reach itself.
            (
                "Binary(grandchild)",
                ExprKind::Binary {
                    op: BinaryOp::Add,
                    lhs: n(1),
                    rhs: Box::new(expr(
                        ExprKind::Unary {
                            op: UnaryOp::Neg,
                            operand: n(2),
                        },
                        Type::I64,
                    )),
                    cover: None,
                },
                1,
            ),
        ]);
        for (name, kind, children) in cases {
            let mut e = expr(kind, Type::I64);
            let mut seen = Vec::new();
            e.each_child_mut(&mut |child| {
                if let ExprKind::Int(k) = child.kind {
                    seen.push(usize::try_from(k).expect("sample child tag is non-negative"));
                }
            });
            assert_eq!(seen, (1..=children).collect::<Vec<_>>(), "{name}");
        }
    }

    /// A type is written without its program, so an associated type shows its base and its place.
    #[test]
    fn display_should_write_an_associated_type_through_its_base() {
        let t = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let item = Type::intern(TypeKind::Assoc(t, InterfaceId(0), TypeArgs::NONE, 3));
        assert_eq!(item.to_string(), "T.assoc#3");
        assert_eq!(
            Type::array(Type::optional(item)).to_string(),
            "[T.assoc#3?]"
        );
    }

    #[test]
    fn optional_queries_should_read_constant_entries_at_any_depth() {
        use crate::types::READS;
        let make_enum = |name: &str, counted| Enum {
            name: name.into(),
            span: Span::new(0, 0),
            instance: false,
            type_params: Vec::new(),
            variants: Vec::new(),
            counted,
            cycle: None,
            reaches: false,
            move_only: false,
        };
        let make_struct = |name: &str, counted| Struct {
            name: name.into(),
            span: Span::new(0, 0),
            instance: false,
            type_params: Vec::new(),
            fields: Vec::new(),
            counted,
            cycle: None,
            reaches: false,
            move_only: false,
        };
        let enums = [make_enum("Plain", false), make_enum("Counted", true)];
        let structs = [make_struct("PlainS", false), make_struct("CountedS", true)];
        let param = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let any = Type::intern(TypeKind::Any(InterfaceId(0), TypeArgs::NONE));
        let assoc = Type::intern(TypeKind::Assoc(param, InterfaceId(0), TypeArgs::NONE, 0));
        let enum_ty = |id| Type::intern(TypeKind::Enum(EnumId(id), TypeArgs::NONE));
        let struct_ty = |id| Type::intern(TypeKind::Struct(StructId(id), TypeArgs::NONE));
        let inline_e = |id| Some(Inline::Enum(EnumId(id)));
        let inline_s = |id| Some(Inline::Struct(StructId(id)));
        let cases = [
            ("i64", Type::I64, false, false, None),
            ("u8", Type::U8, false, false, None),
            ("f64", Type::F64, false, false, None),
            ("bool", Type::BOOL, false, false, None),
            ("char", Type::CHAR, false, false, None),
            ("unit", Type::UNIT, false, false, None),
            ("never", Type::NEVER, false, false, None),
            ("string", Type::STRING, true, true, None),
            ("array", Type::array(Type::I64), true, true, None),
            ("any", any, true, false, None),
            ("param", param, false, false, None),
            ("assoc", assoc, false, false, None),
            ("uncounted enum", enum_ty(0), false, false, inline_e(0)),
            ("counted enum", enum_ty(1), true, false, inline_e(1)),
            ("uncounted struct", struct_ty(0), false, false, inline_s(0)),
            ("counted struct", struct_ty(1), true, false, inline_s(1)),
        ];
        for (name, base, counted, trimmable, inline) in cases {
            for depth in [0, 1, 1_000] {
                let ty = (0..depth).fold(base, |t, _| Type::optional(t));

                READS.set(0);
                assert_eq!(ty.is_counted(&enums, &structs), counted, "{name} {depth}");
                assert!(
                    READS.get() <= 3,
                    "{name} depth {depth}: is_counted read {} entries",
                    READS.get()
                );

                READS.set(0);
                assert_eq!(ty.is_trimmable(), trimmable, "{name} {depth}");
                assert!(
                    READS.get() <= 2,
                    "{name} depth {depth}: is_trimmable read {} entries",
                    READS.get()
                );

                READS.set(0);
                assert_eq!(ty.inline_type(), inline, "{name} {depth}");
                assert!(
                    READS.get() <= 2,
                    "{name} depth {depth}: inline_type read {} entries",
                    READS.get()
                );
            }
        }
    }

    #[test]
    fn tir_display_should_format_int_suffixes_and_unwidened_f32() {
        // GIVEN literals for active and inactive numeric widths
        let program = Program::default();
        let function = Function {
            name: "t".to_owned(),
            span: Span::new(0, 0),
            owner: None,
            conformance: None,
            method: None,
            type_params: Vec::new(),
            owner_params: 0,
            prelude: false,
            inlining: Inlining::Default,
            test: None,
            cover_entry: None,
            cover_header: None,
            cover_body: None,
            params: Vec::new(),
            move_params: Vec::new(),
            env: Vec::new(),
            is_closure: false,
            needs_move_check: false,
            ret: Type::UNIT,
            locals: Vec::new(),
            body: block(Vec::new()),
        };
        let printer = Printer {
            program: &program,
            function: &function,
        };
        let show = |kind, ty| {
            let value = expr(kind, ty);
            format!("{}", fmt::from_fn(|f| printer.expr(f, &value)))
        };
        let u64_max = i128::from(u64::MAX);

        // WHEN formatted through the TIR printer
        // THEN i64 and f64 print bare, other ints carry their width suffix, and f32 is unwidened
        assert_eq!(show(ExprKind::Int(42), Type::I64), "42");
        assert_eq!(show(ExprKind::Int(7), Type::U8), "7u8");
        assert_eq!(show(ExprKind::Int(-5), Type::I16), "-5i16");
        assert_eq!(
            show(ExprKind::Int(u64_max), Type::U64),
            "18446744073709551615u64"
        );
        assert_eq!(show(ExprKind::Float(0.1), Type::F64), "0.1");
        assert_eq!(
            show(ExprKind::Float(f64::from(0.1_f32)), Type::F32),
            "0.1f32"
        );
        assert_eq!(show(ExprKind::Float(f64::NAN), Type::F32), "nan");
    }

    #[test]
    fn function_type_and_call_value_should_print() {
        // GIVEN an optional multi-parameter function type with all modes and a CallValue expr
        let fn_ty = Type::function(
            &[Type::I64, Type::BOOL, Type::STRING],
            Type::UNIT,
            &[
                crate::ast::ParamMode::Plain,
                crate::ast::ParamMode::Mut,
                crate::ast::ParamMode::Move,
            ],
        );
        let opt_fn_ty = Type::optional(fn_ty);
        let program = Program::default();
        let function = Function {
            name: "f".into(),
            span: Span::new(0, 0),
            owner: None,
            conformance: None,
            method: None,
            type_params: Vec::new(),
            owner_params: 0,
            prelude: false,
            inlining: Inlining::Default,
            test: None,
            cover_entry: None,
            cover_header: None,
            cover_body: None,
            params: Vec::new(),
            move_params: Vec::new(),
            env: Vec::new(),
            is_closure: false,
            needs_move_check: false,
            ret: Type::UNIT,
            locals: vec![Local {
                name: Some("cb".to_owned()),
                ty: fn_ty,
                mutable: false,
            }],
            body: block(Vec::new()),
        };
        let printer = Printer {
            program: &program,
            function: &function,
        };
        let call_val = expr(
            ExprKind::CallValue {
                callee: Box::new(expr(ExprKind::Local(LocalId(0)), fn_ty)),
                args: vec![expr(ExprKind::Int(1), Type::I64)],
                modes: vec![DynArgMode::Owned],
            },
            Type::UNIT,
        );
        // WHEN printed
        let shown_ty = opt_fn_ty.to_string();
        let shown_expr = format!("{}", fmt::from_fn(|f| printer.expr(f, &call_val)));
        // THEN optional parens, parameter modes, and call-value shape are shown
        assert_eq!(shown_ty, "((i64, mut bool, move string) -> unit)?");
        assert!(shown_expr.starts_with("(call-value "), "{shown_expr}");
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "all TIR exit and move-flag shapes share one synthetic expression fixture"
    )]
    fn exits_and_has_move_should_cover_call_value_mut_call_let_else_for_array_and_index() {
        let moving = expr(
            ExprKind::Move {
                operand: Box::new(expr(ExprKind::Local(LocalId(0)), Type::I64)),
            },
            Type::I64,
        );
        let plain = expr(ExprKind::Int(1), Type::I64);
        let exits_expr = expr(ExprKind::Return(None), Type::NEVER);

        // `CallValue`: exits & has_move via callee vs via arg.
        let cv_exit_callee = expr(
            ExprKind::CallValue {
                callee: Box::new(exits_expr.clone()),
                args: vec![plain.clone()],
                modes: vec![DynArgMode::Owned],
            },
            Type::I64,
        );
        let cv_exit_arg = expr(
            ExprKind::CallValue {
                callee: Box::new(plain.clone()),
                args: vec![exits_expr],
                modes: vec![DynArgMode::Owned],
            },
            Type::I64,
        );
        assert!(cv_exit_callee.exits());
        assert!(cv_exit_arg.exits());

        let cv_move_callee = expr(
            ExprKind::CallValue {
                callee: Box::new(moving.clone()),
                args: vec![plain.clone()],
                modes: vec![DynArgMode::Owned],
            },
            Type::I64,
        );
        let cv_move_arg = expr(
            ExprKind::CallValue {
                callee: Box::new(plain.clone()),
                args: vec![moving.clone()],
                modes: vec![DynArgMode::Owned],
            },
            Type::I64,
        );
        assert!(cv_move_callee.has_move);
        assert!(cv_move_arg.has_move);

        // `MutCall` with `safe`, `apart`, `back`, plus `LetElse`, `ForArray`, `Place::Index`.
        let mk_block = |stmts| Block {
            stmts,
            value: None,
            ty: Type::UNIT,
        };
        let move_block = mk_block(vec![Stmt::Expr(moving.clone())]);
        let plain_block = mk_block(vec![Stmt::Expr(plain.clone())]);
        let place_idx_move = Place::Index {
            base: Box::new(Place::Local(LocalId(0))),
            index: moving.clone(),
        };
        let mc_safe = expr(
            ExprKind::MutCall {
                call: Box::new(plain.clone()),
                muts: Vec::new(),
                back: Box::new(plain_block.clone()),
                apart: vec![ApartTest {
                    first: 0,
                    second: 1,
                    pairs: vec![(moving.clone(), plain.clone())],
                }],
                safe: Some(Box::new(SafeReceiver {
                    place: place_idx_move,
                    lets: move_block.clone(),
                    plain: None,
                    cover: Vec::new(),
                })),
            },
            Type::UNIT,
        );
        let mc_back = expr(
            ExprKind::MutCall {
                call: Box::new(plain.clone()),
                muts: Vec::new(),
                back: Box::new(move_block.clone()),
                apart: vec![ApartTest {
                    first: 0,
                    second: 1,
                    pairs: vec![(plain.clone(), moving.clone())],
                }],
                safe: Some(Box::new(SafeReceiver {
                    place: Place::Local(LocalId(0)),
                    lets: plain_block.clone(),
                    plain: None,
                    cover: Vec::new(),
                })),
            },
            Type::UNIT,
        );
        assert!(mc_safe.has_move);
        assert!(mc_back.has_move);

        let let_else_move = Stmt::LetElse {
            scrutinee: moving.clone(),
            test: LetElseTest::Some { bind: LocalId(0) },
            else_block: plain_block.clone(),
            cover: None,
        };
        let let_else_else = Stmt::LetElse {
            scrutinee: plain.clone(),
            test: LetElseTest::Some { bind: LocalId(0) },
            else_block: move_block.clone(),
            cover: None,
        };
        assert!(expr(ExprKind::Block(mk_block(vec![let_else_move])), Type::UNIT).has_move);
        assert!(expr(ExprKind::Block(mk_block(vec![let_else_else])), Type::UNIT).has_move);

        let for_iter_move = Stmt::ForArray {
            item: LocalId(0),
            iterable: moving,
            body: plain_block,
            span: Span::new(0, 0),
            cover: None,
        };
        let for_body_move = Stmt::ForArray {
            item: LocalId(0),
            iterable: plain,
            body: move_block,
            span: Span::new(0, 0),
            cover: None,
        };
        assert!(expr(ExprKind::Block(mk_block(vec![for_iter_move])), Type::UNIT).has_move);
        assert!(expr(ExprKind::Block(mk_block(vec![for_body_move])), Type::UNIT).has_move);
    }
}
