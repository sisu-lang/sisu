//! Numeric type metadata and the Part 1 scalar conversion table.
//!
//! Each width keeps its byte size, sign, name, range, and output bound here.

use crate::types::{Type, TypeKind};

/// The eight integer type widths in Sisu's type representation.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum IntType {
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
}

impl IntType {
    /// Returns the storage size of this integer type in bytes.
    pub(crate) const fn bytes(self) -> u64 {
        match self {
            IntType::I8 | IntType::U8 => 1,
            IntType::I16 | IntType::U16 => 2,
            IntType::I32 | IntType::U32 => 4,
            IntType::I64 | IntType::U64 => 8,
        }
    }

    /// Returns whether this integer type accepts negative values.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "wired in later number-types tasks")
    )]
    pub(crate) const fn is_signed(self) -> bool {
        match self {
            IntType::I8 | IntType::I16 | IntType::I32 | IntType::I64 => true,
            IntType::U8 | IntType::U16 | IntType::U32 | IntType::U64 => false,
        }
    }

    /// Returns the source name of this integer type.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            IntType::I8 => "i8",
            IntType::I16 => "i16",
            IntType::I32 => "i32",
            IntType::I64 => "i64",
            IntType::U8 => "u8",
            IntType::U16 => "u16",
            IntType::U32 => "u32",
            IntType::U64 => "u64",
        }
    }

    /// Returns the smallest value that fits in this integer type.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "wired in later number-types tasks")
    )]
    pub(crate) const fn min(self) -> i128 {
        match self {
            IntType::I8 => i8::MIN as i128,
            IntType::I16 => i16::MIN as i128,
            IntType::I32 => i32::MIN as i128,
            IntType::I64 => i64::MIN as i128,
            IntType::U8 | IntType::U16 | IntType::U32 | IntType::U64 => 0,
        }
    }

    /// Returns the largest value that fits in this integer type.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "wired in later number-types tasks")
    )]
    pub(crate) const fn max(self) -> i128 {
        match self {
            IntType::I8 => i8::MAX as i128,
            IntType::I16 => i16::MAX as i128,
            IntType::I32 => i32::MAX as i128,
            IntType::I64 => i64::MAX as i128,
            IntType::U8 => u8::MAX as i128,
            IntType::U16 => u16::MAX as i128,
            IntType::U32 => u32::MAX as i128,
            IntType::U64 => u64::MAX as i128,
        }
    }

    /// Returns whether `value` fits in this integer type.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "wired in later number-types tasks")
    )]
    pub(crate) const fn contains(self, value: i128) -> bool {
        value >= self.min() && value <= self.max()
    }

    /// Returns the maximum decimal text length in bytes, including a minus sign.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "wired in later number-types tasks")
    )]
    pub(crate) const fn decimal_bound(self) -> u64 {
        match self {
            IntType::U8 => 3,
            IntType::I8 => 4,
            IntType::U16 => 5,
            IntType::I16 => 6,
            IntType::U32 => 10,
            IntType::I32 => 11,
            IntType::I64 | IntType::U64 => 20,
        }
    }

    /// Returns the dense table index `0..8` for this integer type.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "wired in later number-types tasks")
    )]
    pub(crate) const fn index(self) -> usize {
        self as usize
    }

    /// Returns the interned seed `Type` for this integer type.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "wired in later number-types tasks")
    )]
    pub(crate) const fn ty(self) -> Type {
        match self {
            IntType::I8 => Type::I8,
            IntType::I16 => Type::I16,
            IntType::I32 => Type::I32,
            IntType::I64 => Type::I64,
            IntType::U8 => Type::U8,
            IntType::U16 => Type::U16,
            IntType::U32 => Type::U32,
            IntType::U64 => Type::U64,
        }
    }
}

/// The two floating-point type widths in Sisu's type representation.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum FloatType {
    F32,
    F64,
}

impl FloatType {
    /// Returns the storage size of this float type in bytes.
    pub(crate) const fn bytes(self) -> u64 {
        match self {
            FloatType::F32 => 4,
            FloatType::F64 => 8,
        }
    }

    /// Returns the source name of this float type.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            FloatType::F32 => "f32",
            FloatType::F64 => "f64",
        }
    }

    /// Returns the maximum shortest-format text length in bytes.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "wired in later number-types tasks")
    )]
    pub(crate) const fn shortest_bound(self) -> u64 {
        match self {
            FloatType::F32 => 19,
            FloatType::F64 => 24,
        }
    }

    /// Returns the maximum fixed-format text length in bytes for `precision`.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "wired in later number-types tasks")
    )]
    pub(crate) const fn fixed_bound(self, precision: u8) -> u64 {
        let base = match self {
            FloatType::F32 => 41,
            FloatType::F64 => 311,
        };
        base + precision as u64
    }

    /// Returns whether `value` converts to this float type with no rounding.
    ///
    /// Uses the integer bit-span so `i128::MAX` does not saturate in float casts.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "wired in later number-types tasks")
    )]
    pub(crate) const fn holds_value_exactly(self, value: i128) -> bool {
        let mag = value.unsigned_abs();
        if mag == 0 {
            return true;
        }
        let bits = match self {
            FloatType::F32 => f32::MANTISSA_DIGITS,
            FloatType::F64 => f64::MANTISSA_DIGITS,
        };
        let span = mag.bit_width().saturating_sub(mag.trailing_zeros());
        span <= bits
    }

    /// Returns the dense table index `0..2` for this float type.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "wired in later number-types tasks")
    )]
    pub(crate) const fn index(self) -> usize {
        self as usize
    }

    /// Returns the interned seed `Type` for this float type.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "wired in later number-types tasks")
    )]
    pub(crate) const fn ty(self) -> Type {
        match self {
            FloatType::F32 => Type::F32,
            FloatType::F64 => Type::F64,
        }
    }
}

/// Any integer or floating-point width in Sisu's type representation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum NumberType {
    Int(IntType),
    Float(FloatType),
}

impl NumberType {
    /// Total number of integer and floating-point widths.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "wired in later number-types tasks")
    )]
    pub(crate) const COUNT: usize = 10;

    /// The numeric types enabled in Part 1.
    pub(crate) const ACTIVE: &[NumberType] = &[
        NumberType::Int(IntType::I64),
        NumberType::Int(IntType::U8),
        NumberType::Float(FloatType::F64),
    ];

    /// Returns the dense table index `0..COUNT` for this numeric type.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "wired in later number-types tasks")
    )]
    pub(crate) const fn index(self) -> usize {
        match self {
            NumberType::Int(int) => int.index(),
            NumberType::Float(float) => 8 + float.index(),
        }
    }

    /// Returns the source name of this numeric type.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "wired in later number-types tasks")
    )]
    pub(crate) const fn name(self) -> &'static str {
        match self {
            NumberType::Int(int) => int.name(),
            NumberType::Float(float) => float.name(),
        }
    }

    /// Returns the interned seed `Type` for this numeric type.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "wired in later number-types tasks")
    )]
    pub(crate) const fn ty(self) -> Type {
        match self {
            NumberType::Int(int) => int.ty(),
            NumberType::Float(float) => float.ty(),
        }
    }
}

/// One allowed scalar conversion pair and whether it returns an optional.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "wired in later number-types tasks")
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ConversionRule {
    pub(crate) from: Type,
    pub(crate) to: Type,
    pub(crate) fallible: bool,
}

/// The active Part 1 scalar conversions in `U8, CHAR, F64 -> I64` and `I64 -> U8, CHAR, F64` order.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "wired in later number-types tasks")
)]
pub(crate) const CONVERSIONS: &[ConversionRule] = &[
    ConversionRule {
        from: Type::U8,
        to: Type::I64,
        fallible: false,
    },
    ConversionRule {
        from: Type::CHAR,
        to: Type::I64,
        fallible: false,
    },
    ConversionRule {
        from: Type::F64,
        to: Type::I64,
        fallible: true,
    },
    ConversionRule {
        from: Type::I64,
        to: Type::U8,
        fallible: true,
    },
    ConversionRule {
        from: Type::I64,
        to: Type::CHAR,
        fallible: true,
    },
    ConversionRule {
        from: Type::I64,
        to: Type::F64,
        fallible: false,
    },
];

/// Returns whether any active conversion into `to` can fail.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "wired in later number-types tasks")
)]
pub(crate) fn can_fail_to(to: Type) -> bool {
    CONVERSIONS
        .iter()
        .any(|rule| rule.to == to && rule.fallible)
}

/// Returns the conversion name for a scalar conversion target.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "wired in later number-types tasks")
)]
fn conversion_name(ty: Type) -> Option<&'static str> {
    ty.number_type()
        .map(NumberType::name)
        .or_else(|| (ty == Type::CHAR).then_some("char"))
}

/// Returns the conversion call that turns `got` into `want`, and any intermediate type.
///
/// Fallible conversions into `u8` or `char` apply only when `want` is optional.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "wired in later number-types tasks")
)]
pub(crate) fn suggested_conversion(
    want: Type,
    got: Type,
) -> Option<(&'static str, Option<&'static str>)> {
    let (target, optional) = match want.kind() {
        TypeKind::Optional(inner) => (inner, true),
        _ => (want, false),
    };
    if target == got {
        return None;
    }
    if let Some(direct) = CONVERSIONS
        .iter()
        .find(|rule| rule.from == got && rule.to == target)
    {
        if direct.fallible && (!optional || target == Type::I64) {
            return None;
        }
        return Some((conversion_name(target)?, None));
    }
    // Two-step conversions go through `i64` in Part 1.
    let first = CONVERSIONS
        .iter()
        .find(|rule| rule.from == got && rule.to == Type::I64 && !rule.fallible)?;
    let second = CONVERSIONS
        .iter()
        .find(|rule| rule.from == first.to && rule.to == target)?;
    if second.fallible && !optional {
        return None;
    }
    Some((conversion_name(target)?, Some(first.to.int_type()?.name())))
}

/// Returns an exact conversion from `got` to `want`.
///
/// Excludes optional targets and `i64` to `f64`.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "wired in later number-types tasks")
)]
pub(crate) fn widening_conversion(
    want: Type,
    got: Type,
) -> Option<(&'static str, Option<&'static str>)> {
    if matches!(want.kind(), TypeKind::Optional(_)) || (want == Type::F64 && got == Type::I64) {
        return None;
    }
    suggested_conversion(want, got)
}

/// Returns the active numeric `Type` with the given source name.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "wired in later number-types tasks")
)]
pub(crate) fn active_by_name(name: &str) -> Option<Type> {
    NumberType::ACTIVE
        .iter()
        .find(|number| number.name() == name)
        .map(|number| number.ty())
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;

    const ALL_INTS: [IntType; 8] = [
        IntType::I8,
        IntType::I16,
        IntType::I32,
        IntType::I64,
        IntType::U8,
        IntType::U16,
        IntType::U32,
        IntType::U64,
    ];

    const ALL_FLOATS: [FloatType; 2] = [FloatType::F32, FloatType::F64];

    #[test]
    fn int_type_metadata_should_match_every_width_range_and_bound() {
        // GIVEN all eight integer widths and their expected metadata rows
        let expected = [
            (IntType::I8, 1, true, "i8", -128_i128, 127_i128, 4),
            (IntType::I16, 2, true, "i16", -32_768, 32_767, 6),
            (
                IntType::I32,
                4,
                true,
                "i32",
                -2_147_483_648,
                2_147_483_647,
                11,
            ),
            (
                IntType::I64,
                8,
                true,
                "i64",
                i128::from(i64::MIN),
                i128::from(i64::MAX),
                20,
            ),
            (IntType::U8, 1, false, "u8", 0, 255, 3),
            (IntType::U16, 2, false, "u16", 0, 65_535, 5),
            (IntType::U32, 4, false, "u32", 0, 4_294_967_295, 10),
            (IntType::U64, 8, false, "u64", 0, i128::from(u64::MAX), 20),
        ];

        // WHEN each property and boundary value is queried
        // THEN every width matches its exact metadata and range limits
        for (int, bytes, signed, name, min, max, bound) in expected {
            assert_eq!(int.bytes(), bytes, "{int:?} bytes");
            assert_eq!(int.is_signed(), signed, "{int:?} is_signed");
            assert_eq!(int.name(), name, "{int:?} name");
            assert_eq!(int.min(), min, "{int:?} min");
            assert_eq!(int.max(), max, "{int:?} max");
            assert_eq!(int.decimal_bound(), bound, "{int:?} decimal_bound");
            assert!(!int.contains(min - 1), "{int:?} should reject min - 1");
            assert!(int.contains(min), "{int:?} should accept min");
            assert!(int.contains(max), "{int:?} should accept max");
            assert!(!int.contains(max + 1), "{int:?} should reject max + 1");
        }
    }

    #[test]
    fn float_type_metadata_should_match_bounds_and_exact_integers() {
        // GIVEN both float widths and their exact-integer probes
        let f32_cases = [
            (0_i128, true),
            ((1_i128 << 24) - 1, true),
            (1_i128 << 24, true),
            ((1_i128 << 24) + 1, false),
            (-(1_i128 << 24) - 1, false),
            (1_i128 << 63, true),
            (i128::MIN, true),
            (i128::MAX, false),
        ];
        let f64_cases = [
            (0_i128, true),
            ((1_i128 << 53) - 1, true),
            (1_i128 << 53, true),
            ((1_i128 << 53) + 1, false),
            (1_i128 << 63, true),
            (i128::MIN, true),
            (i128::MAX, false),
        ];

        // WHEN metadata and exactness are queried
        // THEN each float type reports its exact bounds and bit-span result
        assert_eq!(
            (
                FloatType::F32.bytes(),
                FloatType::F32.name(),
                FloatType::F32.shortest_bound(),
                FloatType::F32.fixed_bound(2),
            ),
            (4, "f32", 19, 43),
            "f32 metadata"
        );
        assert_eq!(
            (
                FloatType::F64.bytes(),
                FloatType::F64.name(),
                FloatType::F64.shortest_bound(),
                FloatType::F64.fixed_bound(2),
            ),
            (8, "f64", 24, 313),
            "f64 metadata"
        );
        for (value, want) in f32_cases {
            assert_eq!(
                FloatType::F32.holds_value_exactly(value),
                want,
                "f32 holds_value_exactly({value})"
            );
        }
        for (value, want) in f64_cases {
            assert_eq!(
                FloatType::F64.holds_value_exactly(value),
                want,
                "f64 holds_value_exactly({value})"
            );
        }
    }

    #[test]
    fn number_type_indices_should_biject_to_zero_through_nine() {
        // GIVEN all ten numeric types
        let all: Vec<NumberType> = ALL_INTS
            .into_iter()
            .map(NumberType::Int)
            .chain(ALL_FLOATS.into_iter().map(NumberType::Float))
            .collect();

        // WHEN indices and interned types are collected
        let mut seen = [false; NumberType::COUNT];
        for number in all {
            let idx = number.index();
            assert!(idx < NumberType::COUNT, "{number:?} index out of range");
            assert!(!seen[idx], "duplicate index {idx} for {number:?}");
            seen[idx] = true;
            assert_eq!(
                number.ty().number_type(),
                Some(number),
                "{number:?} should round-trip through Type"
            );
            assert!(
                number.ty().is_number(),
                "{number:?} should satisfy is_number"
            );
            assert_eq!(
                number.ty().is_int(),
                matches!(number, NumberType::Int(_)),
                "{number:?} is_int"
            );
            assert_eq!(
                number.ty().is_float(),
                matches!(number, NumberType::Float(_)),
                "{number:?} is_float"
            );
            assert_eq!(number.ty().to_string(), number.name(), "{number:?} Display");
        }

        // THEN every index 0..10 is covered once
        assert!(seen.into_iter().all(|hit| hit), "every index should be hit");
        assert!(!Type::BOOL.is_number(), "bool is not a number");
        assert_eq!(Type::CHAR.number_type(), None, "char has no NumberType");
    }

    #[test]
    fn conversion_tables_should_match_part_one_rules() {
        // GIVEN the Part 1 active conversions
        let expected = [
            (Type::U8, Type::I64, false),
            (Type::CHAR, Type::I64, false),
            (Type::F64, Type::I64, true),
            (Type::I64, Type::U8, true),
            (Type::I64, Type::CHAR, true),
            (Type::I64, Type::F64, false),
        ];

        // WHEN the conversion table and helper functions are queried
        // THEN the order, fallibility, active names, and suggestions match Part 1
        let actual: Vec<(Type, Type, bool)> = CONVERSIONS
            .iter()
            .map(|r| (r.from, r.to, r.fallible))
            .collect();
        assert_eq!(actual, expected, "CONVERSIONS order and flags");
        assert!(can_fail_to(Type::I64), "f64 -> i64 is fallible");
        assert!(can_fail_to(Type::U8), "i64 -> u8 is fallible");
        assert!(can_fail_to(Type::CHAR), "i64 -> char is fallible");
        assert!(!can_fail_to(Type::F64), "i64 -> f64 is infallible");

        assert_eq!(active_by_name("i64"), Some(Type::I64), "i64 active");
        assert_eq!(active_by_name("u8"), Some(Type::U8), "u8 active");
        assert_eq!(active_by_name("f64"), Some(Type::F64), "f64 active");
        assert_eq!(active_by_name("i32"), None, "i32 inactive in Part 1");
        assert_eq!(active_by_name("f32"), None, "f32 inactive in Part 1");

        let opt = Type::optional;
        for (want, got, want_fix, label) in [
            (Type::I64, Type::U8, Some(("i64", None)), "u8 -> i64"),
            (Type::I64, Type::CHAR, Some(("i64", None)), "char -> i64"),
            (Type::F64, Type::I64, Some(("f64", None)), "i64 -> f64"),
            (
                Type::F64,
                Type::U8,
                Some(("f64", Some("i64"))),
                "u8 -> f64 via i64",
            ),
            (
                Type::F64,
                Type::CHAR,
                Some(("f64", Some("i64"))),
                "char -> f64 via i64",
            ),
            (opt(Type::U8), Type::I64, Some(("u8", None)), "i64 -> u8?"),
            (Type::U8, Type::I64, None, "i64 -> u8 requires optional"),
            (
                opt(Type::CHAR),
                Type::I64,
                Some(("char", None)),
                "i64 -> char?",
            ),
            (
                opt(Type::U8),
                Type::CHAR,
                Some(("u8", Some("i64"))),
                "char -> u8? via i64",
            ),
            (
                opt(Type::CHAR),
                Type::U8,
                Some(("char", Some("i64"))),
                "u8 -> char? via i64",
            ),
            (
                opt(Type::I64),
                Type::F64,
                None,
                "f64 -> i64? is not suggested",
            ),
            (opt(Type::U8), Type::U8, None, "u8 -> u8? is not suggested"),
            (
                opt(Type::CHAR),
                Type::CHAR,
                None,
                "char -> char? is not suggested",
            ),
            (Type::U8, Type::CHAR, None, "char -> u8 requires optional"),
            (Type::CHAR, Type::U8, None, "u8 -> char requires optional"),
            (Type::U8, Type::BOOL, None, "bool -> u8 is not suggested"),
            (Type::BOOL, Type::U8, None, "u8 -> bool is not suggested"),
        ] {
            assert_eq!(suggested_conversion(want, got), want_fix, "{label}");
        }
        for (want, got, want_fix, label) in [
            (Type::I64, Type::U8, Some(("i64", None)), "u8 to i64"),
            (
                Type::F64,
                Type::U8,
                Some(("f64", Some("i64"))),
                "u8 to f64 via i64",
            ),
            (Type::F64, Type::I64, None, "i64 to f64 is excluded"),
            (Type::U8, Type::CHAR, None, "char to u8 is not exact"),
            (opt(Type::U8), Type::I64, None, "optional target excluded"),
        ] {
            assert_eq!(widening_conversion(want, got), want_fix, "{label}");
        }
    }
}
