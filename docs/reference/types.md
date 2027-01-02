# Types

A *type* is a set of values and the operations that apply to them. Every value, binding and expression in Sisu has one type, and `sisu` knows it before the program runs.

```sisu
fn main() {
    let n: i64 = 42
    let b: u8 = 255
    let x: f64 = 2.5
    let ok: bool = true
    let c: char = 'ä'
    let s: string = "sauna"
    print("{n} {b} {x} {ok} {c} {s}")    // 42 255 2.5 true ä sauna
}
```

These are the built-in types:

| Type | Values |
| --- | --- |
| `i8` | The integers from -128 to 127 |
| `i16` | The integers from -32768 to 32767 |
| `i32` | The integers from -2147483648 to 2147483647 |
| `i64` | The integers from -9223372036854775808 to 9223372036854775807 |
| `u8` | The integers from 0 to 255 |
| `u16` | The integers from 0 to 65535 |
| `u32` | The integers from 0 to 4294967295 |
| `u64` | The integers from 0 to 18446744073709551615 |
| `f32` | 32-bit floating-point numbers, as IEEE 754 defines them |
| `f64` | 64-bit floating-point numbers, as IEEE 754 defines them |
| `bool` | `true` and `false` |
| `char` | One Unicode scalar value |
| `string` | Text in UTF-8 |
| `unit` | One value, written `()` when printed |

A program can also use [arrays](arrays.md), such as `[i64]`, optionals, such as `i64?`, and the [structs](structs.md) and [enums](enums.md) that it declares.

## Type names

A type name comes after a `:` in a `let`, a parameter or a field, and after `->` for the return type of a function.

```sisu
fn twice(n: i64) -> i64 {
    return n * 2
}

fn main() {
    let names: [string] = ["Aino", "Eero"]
    let found: i64? = None
    print(twice(21))                     // 42
    print(names.len())                   // 2
    print(found ?? 0)                    // 0
}
```

The forms of a type name:

- A built-in type, such as `i64` or `unit`.
- The name of a struct, an enum or a type alias that the program declares. A generic declaration takes type arguments, such as `Stack<i64>` ([Generics](generics.md#type-arguments)).
- `Option<T>`, `Result<T, E>` and `T | E` ([Option and Result](#option-and-result)).
- A type parameter, such as `T`, or `Self` inside a type, interface or `extend` block.
- An associated type, such as `S.Item` ([Associated types](generics.md#associated-types)).
- `[T]`, an array of elements of the type `T`.
- `T?`, an optional of the type `T`.
- `any I` and `(any I)?`, an interface value or an optional interface value ([Interface values](generics.md#interface-values)).
- `(T1, T2) -> R`, a function type with optional `mut` or `move` parameter modes ([Function types](closures.md#function-types)).

A name that is not a type is an error ([E0030](../diagnostics/E0030.md)).

When a `let` has no type name, the binding gets the type of its value. When the value leaves a part open, such as `None`, `[]`, an integer literal or a float literal, later uses settle that part. A use settles it when it requires a type, writes to the binding, or passes it as `mut`. A pattern that names a type (not a binding or `_`) settles it too. So can a method call, a join, or a conversion of an open integer or float to `any`.

An integer literal with no expected type or join stays an integer. A later use never turns it into an `f32` or `f64`. A float literal with no expected type or join stays a float. A later use can settle it to `f32` or `f64`. An equality comparison (`==` or `!=`) whose sides leave a non-number type open needs the type at once ([E0050](../diagnostics/E0050.md)). Converting an open non-number value to `any` needs the type at once too. A use that needs the type before any settling use is an error there ([E0050](../diagnostics/E0050.md)). Uses that give different types are reported together ([E0032](../diagnostics/E0032.md)). When no use settles a `None` or a `[]`, the `let` needs a type name ([E0050](../diagnostics/E0050.md)).

```sisu
fn main() {
    let mut found = None
    found = Some(7)
    print(found ?? 0)          // 7
}
```

```sisu
fn main() {
    let found = None           // error[E0050]
}
```

## Integers

Sisu has four signed integer types (`i8`, `i16`, `i32`, `i64`) and four unsigned integer types (`u8`, `u16`, `u32`, `u64`). The number in the name is the bit width. A value takes that many bits in memory, in locals, arrays, structs, enums, results and `any` boxes.

An integer literal defaults to `i64`. Its context or a later use can settle it to any integer type, `f32` or `f64` ([Literals](literals.md#the-type-of-an-integer-literal)).

```sisu
fn main() {
    let n = 1000
    let b: u8 = 200
    let s: i16 = -500
    let h: u64 = 0xcbf29ce484222325
    print(n * 3)               // 3000
    print(b + 55)              // 255
    print(s - 10)              // -510
    print(h)                   // 14695981039346656037
}
```

**Rules**

- When the result of integer arithmetic is outside the range of its type, the program stops with a panic ([Operators](operators.md#overflow)).
- In a [constant](statements.md#constants), this is an error when the program builds. [E0088](../diagnostics/E0088.md)
- An unsigned integer cannot be negative, so a unary `-` on one is an error. [E0042](../diagnostics/E0042.md)
- Two different integer types do not mix in one operation. Convert one of them first ([Conversions](#conversions)).
- Array indices, `len()`, range bounds, slice bounds and `[v; n]` counts stay `i64`.

```sisu
fn main() {
    let b: u8 = 200
    let n: i64 = 1000
    print(n + b)               // error[E0032]
}
```

## Floating-point numbers

Sisu has two floating-point types: `f32` (32-bit) and `f64` (64-bit). Their arithmetic follows IEEE 754 and never panics. A division by zero gives an infinity or NaN ("not a number"), and a result that is too large gives an infinity. A float literal defaults to `f64`.

```sisu
fn main() {
    print(7.0 / 2.0)           // 3.5
    print(0.1 + 0.2)           // 0.30000000000000004
    print(1.0 / 0.0)           // inf
    print(-1.0 / 0.0)          // -inf
    print(0.0 / 0.0)           // nan
    print(1e300 * 1e300)       // inf
}
```

**NaN**

- NaN is not equal to any value, also not to itself. To test for NaN, use `x.is_nan()`.
- `x == f32.nan` and `x == f64.nan` are always false. `x != f32.nan` and `x != f64.nan` are always true. All four build with a warning. [W0005](../diagnostics/W0005.md)
- `<`, `<=`, `>` and `>=` with NaN are always false.

**Other rules**

- `-0.0 == 0.0` is true, but `print` shows the sign: `-0.0`.
- `f32`, `f64` and integers do not mix in one operation. Convert one of them first ([Conversions](#conversions)).

```sisu
fn main() {
    let x = f64.nan
    let y = f32.nan
    print(x == x)              // false
    print(x.is_nan())          // true
    print(y.is_nan())          // true
    print(-0.0 == 0.0)         // true
}
```

## Constants of number types

`f32` and `f64` have these constants. Write them after the type name, such as `f32.pi` or `f64.pi`.

| Constant | `f32` value | `f64` value |
| --- | --- | --- |
| `pi` | π, 3.1415927 | π, 3.141592653589793 |
| `tau` | 2π, 6.2831855 | 2π, 6.283185307179586 |
| `e` | e, 2.7182817 | e, 2.718281828459045 |
| `infinity` | Positive infinity. `-f32.infinity` is negative infinity | Positive infinity. `-f64.infinity` is negative infinity |
| `nan` | NaN | NaN |
| `max` | 3.4028235e38 | 1.7976931348623157e308 |
| `min_positive` | 1.1754944e-38 | 2.2250738585072014e-308 |
| `epsilon` | 1.1920929e-7 | 2.220446049250313e-16 |

Every integer type has `min` and `max` constants:

| Type | `min` | `max` |
| --- | --- | --- |
| `i8` | -128 | 127 |
| `i16` | -32768 | 32767 |
| `i32` | -2147483648 | 2147483647 |
| `i64` | -9223372036854775808 | 9223372036854775807 |
| `u8` | 0 | 255 |
| `u16` | 0 | 65535 |
| `u32` | 0 | 4294967295 |
| `u64` | 0 | 18446744073709551615 |

Write them after the type name, such as `i32.min` or `u64.max`. They work in constants too.

## Methods on numbers

Every integer type, `f32` and `f64` have methods. Each parameter has the receiver's type, except shift and rotation amounts (`i64`), `from_bits` (`u32` on `f32`, `u64` on `f64`), and `from_*_bytes` (`[u8]`).

| Method | Receivers | Result |
| --- | --- | --- |
| `x.min(y)` | every integer type, `f32`, `f64` | The smaller of `x` and `y` |
| `x.max(y)` | every integer type, `f32`, `f64` | The larger of `x` and `y` |
| `x.clamp(lo, hi)` | every integer type, `f32`, `f64` | `x.max(lo).min(hi)`: `x` moved into the range from `lo` to `hi` |
| `x.abs()` | `i8`, `i16`, `i32`, `i64`, `f32`, `f64` | The absolute value |
| `x.count_ones()` | every integer type | `i64`: the number of set bits |
| `x.count_zeros()` | every integer type | `i64`: the number of clear bits |
| `x.leading_zeros()` | every integer type | `i64`: zeros above the highest set bit; the bit width for `0` |
| `x.leading_ones()` | every integer type | `i64`: ones above the highest clear bit; the bit width for all-ones |
| `x.trailing_zeros()` | every integer type | `i64`: zeros below the lowest set bit; the bit width for `0` |
| `x.trailing_ones()` | every integer type | `i64`: ones below the lowest clear bit; the bit width for all-ones |
| `x.swap_bytes()` | every integer type | type of `x`: bytes in reverse order; identity on `i8` and `u8` |
| `x.reverse_bits()` | every integer type | type of `x`: all bits in reverse order |
| `x.rotate_left(n)` | every integer type | type of `x`: bits moved up; top bits enter at the bottom |
| `x.rotate_right(n)` | every integer type | type of `x`: bits moved down; bottom bits enter at the top |
| `x.checked_add(other)` | every integer type | `T?`: `x + other`, or `None` on overflow |
| `x.checked_sub(other)` | every integer type | `T?`: `x - other`, or `None` on overflow |
| `x.checked_mul(other)` | every integer type | `T?`: `x * other`, or `None` on overflow |
| `x.checked_div(other)` | every integer type | `T?`: `x / other`, or `None` on `0` or signed `T.min / -1` |
| `x.checked_rem(other)` | every integer type | `T?`: `x % other`, or `None` on `0` or signed `T.min % -1` |
| `x.checked_shl(n)` | every integer type | `T?`: `x << n`, or `None` when `n < 0` or `n >= width` |
| `x.checked_shr(n)` | every integer type | `T?`: `x >> n`, or `None` when `n < 0` or `n >= width` |
| `x.checked_neg()` | `i8`, `i16`, `i32`, `i64` | `T?`: `-x`, or `None` on `T.min` |
| `x.checked_abs()` | `i8`, `i16`, `i32`, `i64` | `T?`: the absolute value, or `None` on `T.min` |
| `x.saturating_add(other)` | every integer type | type of `x`: `x + other`, clamped to `T.min` or `T.max` |
| `x.saturating_sub(other)` | every integer type | type of `x`: `x - other`, clamped to `T.min` or `T.max` |
| `x.saturating_mul(other)` | every integer type | type of `x`: `x * other`, clamped to `T.min` or `T.max` |
| `x.saturating_neg()` | `i8`, `i16`, `i32`, `i64` | type of `x`: `-x`, with `T.min` clamped to `T.max` |
| `x.saturating_abs()` | `i8`, `i16`, `i32`, `i64` | type of `x`: the absolute value, with `T.min` clamped to `T.max` |
| `x.wrapping_add(other)` | every integer type | type of `x`: `x + other`, kept to the low bits |
| `x.wrapping_sub(other)` | every integer type | type of `x`: `x - other`, kept to the low bits |
| `x.wrapping_mul(other)` | every integer type | type of `x`: `x * other`, kept to the low bits |
| `x.wrapping_neg()` | every integer type | type of `x`: two's-complement `0 - x`, kept to the low bits |
| `x.wrapping_abs()` | `i8`, `i16`, `i32`, `i64` | type of `x`: the absolute value, with `T.min` kept as `T.min` |
| `x.wrapping_shl(n)` | every integer type | type of `x`: left shift by `n` modulo the bit width |
| `x.wrapping_shr(n)` | every integer type | type of `x`: right shift by `n` modulo the bit width |
| `x.shift_right_zero(n)` | `i8`, `i16`, `i32`, `i64` | type of `x`: `>>` with zeros filled in from the top |
| `x.to_bits()` | `f32`, `f64` | `u32` or `u64`: IEEE 754 bit pattern of `x` |
| `T.from_bits(bits)` | `f32`, `f64` (static) | `T`: float value with IEEE 754 bit pattern `bits` |
| `x.to_le_bytes()` | every integer type, `f32`, `f64` | `[u8]`: bytes of `x` in little-endian order |
| `x.to_be_bytes()` | every integer type, `f32`, `f64` | `[u8]`: bytes of `x` in big-endian order |
| `x.to_ne_bytes()` | every integer type, `f32`, `f64` | `[u8]`: bytes of `x` in native byte order |
| `T.from_le_bytes(bs)` | every integer type, `f32`, `f64` (static) | `T?`: `Some(x)` from little-endian bytes, or `None` on wrong length |
| `T.from_be_bytes(bs)` | every integer type, `f32`, `f64` (static) | `T?`: `Some(x)` from big-endian bytes, or `None` on wrong length |
| `T.from_ne_bytes(bs)` | every integer type, `f32`, `f64` (static) | `T?`: `Some(x)` from native-endian bytes, or `None` on wrong length |
| `x.sqrt()` | `f32`, `f64` | The square root |
| `x.pow(y)` | `f32`, `f64` | `x` to the power `y` |
| `x.exp()` | `f32`, `f64` | e to the power `x` |
| `x.ln()`, `x.log10()`, `x.log2()` | `f32`, `f64` | The logarithm to the base e, 10 or 2 |
| `x.floor()`, `x.ceil()` | `f32`, `f64` | The nearest whole number below or above `x` |
| `x.trunc()` | `f32`, `f64` | `x` without its fraction |
| `x.round()` | `f32`, `f64` | The nearest whole number. A half goes away from zero |
| `x.sin()`, `x.cos()`, `x.tan()` | `f32`, `f64` | The sine, cosine or tangent of `x` radians |
| `x.asin()`, `x.acos()`, `x.atan()` | `f32`, `f64` | The inverse sine, cosine or tangent, in radians |
| `y.atan2(x)` | `f32`, `f64` | The angle in radians of the point (`x`, `y`) |
| `x.hypot(y)` | `f32`, `f64` | The square root of `x * x + y * y` |
| `x.is_nan()` | `f32`, `f64` | `true` when `x` is NaN |
| `x.is_finite()` | `f32`, `f64` | `true` when `x` is not an infinity and not NaN |
| `x.is_infinite()` | `f32`, `f64` | `true` when `x` is an infinity |

The `f32` and `f64` math methods return the receiver's type, except the three `is_` methods, which return a `bool`. `min`, `max`, `clamp`, `abs`, rotations, saturating methods, wrapping methods, `swap_bytes`, `reverse_bits` and `shift_right_zero` return the receiver's type. Checked methods return `T?`. `count_ones`, `count_zeros`, `leading_zeros`, `leading_ones`, `trailing_zeros` and `trailing_ones` return `i64`. `to_bits` returns `u32` on `f32` and `u64` on `f64`. `from_bits` returns the type `T`. `to_le_bytes`, `to_be_bytes` and `to_ne_bytes` return `[u8]`. `from_le_bytes`, `from_be_bytes` and `from_ne_bytes` return `T?`.

The prelude writes `min`, `max`, `clamp` and signed `abs` in Sisu. Calling `abs()`, `checked_neg`, `checked_abs`, `saturating_neg`, `saturating_abs`, `wrapping_abs` or `shift_right_zero` on an unsigned integer is an error ([E0063](../diagnostics/E0063.md)). Unsigned types use `>>` for logical right shift. Calling `abs()` on a signed type's minimum value panics with `integer overflow` at the caller's line. The compiler provides all other numeric methods. A program cannot write an `extend` block for a built-in number type.

```sisu
fn main() {
    print(2.0.sqrt())              // 1.4142135623730951
    print(2.5.round())             // 3.0
    print((-2.5).round())          // -3.0
    print(7.clamp(0, 5))           // 5
    print(1.0.atan2(0.0))          // 1.5707963267948966
    let b: u8 = 0b1010_1100
    print(b.count_ones())          // 4
    print(b.count_zeros())         // 4
    print(u8(0).leading_zeros())   // 8
    print(u16(0xFF00).leading_ones()) // 8
    print(u8(0b0011_0111).trailing_ones()) // 3
    print(u32(0x1234_5678).swap_bytes()) // 2018915346
    print(u8(0b1011_0000).reverse_bits()) // 13
    print(u8(128).rotate_left(1))  // 1
    print(u8(0).wrapping_sub(1))   // 255
    print(u8(1).wrapping_neg())    // 255
    print(i8(-128).wrapping_abs()) // -128
    print(u8(1).wrapping_shl(-1))  // 128
    print(i8(-16).shift_right_zero(2)) // 60
    print(i8(100).checked_add(27).to_string()) // 127
    print(i8(100).checked_add(28).to_string()) // None
    print(i8(-128).checked_div(-1).to_string()) // None
    print(u8(1).checked_shl(8).to_string()) // None
    print(i8(100).saturating_add(50)) // 127
    print(u8(10).saturating_sub(20)) // 0
    print(i8(-128).saturating_neg()) // 127
}
```

```sisu
fn main() {
    print(f32(1.0).to_bits())      // 1065353216
    print(f32.from_bits(0x3f80_0000)) // 1.0
    print(f64(-0.0).to_bits())     // 9223372036854775808
    print(u16(0x0102).to_le_bytes()) // [2, 1]
    print(u16(0x0102).to_be_bytes()) // [1, 2]
    print(u32.from_be_bytes([0, 0, 0, 7]).to_string()) // 7
    print(u32.from_le_bytes([1, 2, 3]).to_string()) // None
    print(f32(1.0).to_be_bytes())  // [63, 128, 0, 0]
    print(f32.from_be_bytes([63, 128, 0, 0]).to_string()) // 1.0
}
```

**Rules**

- When `lo` is larger than `hi`, `clamp` gives `hi`.
- On `f32` and `f64`, `min`, `max` and `clamp` order `-0.0` below `0.0`.
- On `f32` and `f64`, when one operand of `min` or `max` is NaN, they give the other operand.
- Checked, saturating and wrapping methods never panic.
- `checked_shl` and `checked_shr` return `None` when `n < 0` or `n` is at or above the bit width. An out-of-range shift amount is not a compile-time error.
- `wrapping_shl` and `wrapping_shr` match `rotate_left` and `rotate_right`: they take `n` modulo the bit width, rounded down.
- `checked_shr` and `wrapping_shr` fill with the sign bit on signed integers and with zeros on unsigned integers.
- `rotate_left` and `rotate_right` take `n` modulo the bit width, rounded down, and never panic.
- `shift_right_zero` follows the [shift-amount rules](operators.md#shift-amounts) of `>>`.
- `from_bits`, `from_le_bytes`, `from_be_bytes` and `from_ne_bytes` are static methods. Call them on a type name or type alias, not on a value. [E0063](../diagnostics/E0063.md)
- A program cannot use a static method as a bare value, such as `let f = u32.from_le_bytes`. [E0063](../diagnostics/E0063.md)
- On a type alias with unbound type parameters, calling a static method is an error. [E0050](../diagnostics/E0050.md)
- `from_le_bytes`, `from_be_bytes` and `from_ne_bytes` return `None` unless the array length equals the type's byte width.
- `to_bits` and `from_bits` reinterpret raw IEEE 754 bits. `T.from_bits(b).to_bits() == b` holds for every bit pattern `b`, including `-0.0` and NaN payloads.
- For `to_bits` and float `to_*_bytes`, the sign bit and payload of a computed NaN or `T.nan` are unspecified.
- The result of `pow` with a signaling NaN operand is unspecified between NaN and `1.0`.
- Calling an integer method on an open integer literal or untyped local settles it to `i64`. Calling `to_bits` or `to_*_bytes` on an open float literal settles it to `f64`.
- Built-in numeric methods, including bit, checked, saturating, wrapping, float-bit and byte-conversion methods, are not allowed in [constants](statements.md#constants). [E0086](../diagnostics/E0086.md)
- Call instance math methods on values, not as `Math.sqrt(x)` or `f64.sqrt(x)`. [E0106](../diagnostics/E0106.md)

```sisu
fn main() {
    print(Math.sqrt(4.0))          // error[E0106]
}
```

```sisu
fn main() {
    print(7.clamp(5, 0))           // 0
    print((-0.0).max(0.0))         // 0.0
    print(f64.nan.min(2.0))        // 2.0
}
```

## bool

A `bool` is `true` or `false`. The condition of an `if` or a `while` must be a `bool`: Sisu does not change a number or another value into a `bool` ([E0032](../diagnostics/E0032.md)).

```sisu
fn main() {
    let n = 3
    if n > 0 {
        print("positive")      // positive
    }
}
```

```sisu
fn main() {
    let n = 3
    if n {                     // error[E0032]
        print("positive")
    }
}
```

## char

A `char` is one Unicode scalar value: a code point from 0 to 10FFFF, but not D800 to DFFF. Two `char`s compare by their code points.

```sisu
fn main() {
    let c = 'ä'
    print(c)                   // ä
    print(i64(c))              // 228
    print('a' < 'ä')           // true
}
```

Arithmetic does not apply to a `char` ([E0094](../diagnostics/E0094.md)). To calculate with a code point, convert the `char` to an `i64` and back.

```sisu
fn main() {
    let c = 'a'
    let next = char(i64(c) + 1) ?? c
    print(next)                // b
}
```

## string

A `string` is text in UTF-8. `+` joins two strings, and a string literal can interpolate values ([Literals](literals.md#interpolation)). Two strings compare byte by byte, which is the order of their code points.

```sisu
fn main() {
    let name = "Aino"
    let greeting = "Hello, " + name
    print(greeting)            // Hello, Aino
    print("Z" < "a")           // true
}
```

A `string` is not an array. An index on a string is an error ([E0068](../diagnostics/E0068.md)). [Strings and formatting](strings.md) tells the methods of a string and its format specs.

## Optionals

An *optional* `T?` holds a value of the type `T`, or `None`. Use `??` to give a value for `None`, and [`if let`](enums.md#if-let-and-while-let) to use the value only when it is there.

```sisu
fn main() {
    let found: i64? = 7
    let missing: i64? = None
    print(found ?? 0)          // 7
    print(missing ?? 0)        // 0
    if let n = found {
        print(n * 2)           // 14
    }
}
```

**Where a `T` becomes a `T?`**

- Where an optional `T?` is expected, a `T` becomes a `T?` that holds it.
- This holds for a `let` with a type, an assignment, an argument and a `return` value. It also holds for a field, an array element, the other side of an `==` or `!=`, and the other branches of an `if` or a `match`.
- `None` takes its optional type from its context, a join, or a later use. Where the context expects a non-optional type, `None` is an error. [E0032](../diagnostics/E0032.md)

**What an optional is not**

- An optional is not its value.
- An arithmetic operator or an ordering comparison (`<`, `<=`, `>`, `>=`) does not apply to a `T?`. [E0032](../diagnostics/E0032.md)
- `==` and `!=` do apply to a `T?` ([Equality](operators.md#equality)).
- A field or a method of `T` does not apply to a `T?`. [E0062](../diagnostics/E0062.md)
- To get the value, use `??`, `?.` ([Operators](operators.md#default-values)) or [`if let`](enums.md#if-let-and-while-let).
- `x == None` and `x != None` test whether `x` holds a value. When `x` is not optional, the test is an error. [E0044](../diagnostics/E0044.md)

**Nested and printed optionals**

- An optional of an optional, such as `i64??`, is a type. A value becomes an optional through one `?` layer only, and `??`, `if let` and `?.` take off one layer at a time. See [Optionals of optionals](#optionals-of-optionals).
- Printing an optional builds with a warning ([Text of a value](strings.md#text-of-a-value)). [W0015](../diagnostics/W0015.md)

```sisu
fn half(n: i64) -> i64? {
    if n % 2 == 1 {
        return None
    }
    return n / 2
}

fn main() {
    print(half(10) ?? -1)      // 5
    print(half(7) ?? -1)       // -1
    let o = if half(4) == 2 { 1 } else { None }
    print(o ?? 0)              // 1
}
```

```sisu
fn main() {
    let o: i64? = 5
    print(o + 1)               // error[E0032]
}
```

## Option and Result

`T?` is short for `Option<T>`. `Option` and `Result` are enums that a program uses with no declaration. Both spellings of an optional are the same type.

```sisu
fn half(n: i64) -> Option<i64> {
    if n % 2 == 1 {
        return None
    }
    Some(n / 2)
}

fn exact_half(n: i64) -> Result<i64, string> {
    if n % 2 == 1 {
        return Err("{n} is odd")
    }
    Ok(n / 2)
}

fn main() {
    let a: i64? = half(8)
    match a {
        Some(n) => print(n)            // 4
        None => print("odd")
    }
    match exact_half(7) {
        Ok(n) => print(n)
        Err(reason) => print(reason)   // 7 is odd
    }
}
```

**The enums**

- `Option<T>` is the enum with the variants `None` and `Some(T)`. `Result<T, E>` is the enum with the variants `Ok(T)` and `Err(E)`. Both can hold move-only values.
- `Some`, `None`, `Ok` and `Err` are names in expressions and in patterns, without the name of the enum.
- `Some(p)` and `None` match the optional itself. A variant, a literal or a range matches the value inside it, and a name or `_` matches the whole optional.
- Only the top of an `if let` or a `while let` takes off one layer. [Patterns on an optional](enums.md#patterns-on-an-optional) has the rules.

### Results today

`T | E`, `Result<T, E>`, `fail`, `?`, `?.` on results, `read_file`, `write_file`, `IoError`, and `main() -> unit | E` work today. `Error` (with default `source` returning `None`), `Convert<T>`, and `extend string: Error {}` are in `lang.sisu` and the prelude. `AnyError`, `.context()`, error return traces, and `@from` are still planned ([Errors and Result](errors.md)).

```sisu
fn divide(a: i64, b: i64) -> i64 | string {
    if b == 0 {
        return Err("division by zero")
    }
    a / b
}

fn doubled(a: i64, b: i64) -> i64 {
    let Ok(q) = divide(a, b) else { return -1 }
    q * 2
}

fn main() {
    if let Ok(q) = divide(10, 2) {
        print(q)                       // 5
    }
    print(doubled(10, 0))              // -1
}
```

**Rules**

- `T | E` is short for `Result<T: NoCopy, E: NoCopy & Error>`. `|` binds tighter than `->` and is allowed in type-argument lists.
- A plain value of type `T` becomes `Ok(v)` (one layer) where `T | E` is expected.
- `E` must conform to `Error`. [E0154](../diagnostics/E0154.md)
- A result has one error type. [E0207](../diagnostics/E0207.md)
- `any Error` cannot be an error type. [E0208](../diagnostics/E0208.md)
- `match`, `if let Ok(x) = r`, `while let Ok(x) = r`, `let Ok(x) = r else { ... }`, and `r ?? d` work on a `T | E` (or `Result<T, E>`).
- A short pattern on a result in `if let`, `while let`, or `let ... else` is an error. Write `Ok(...)` or `Err(...)`. [E0131](../diagnostics/E0131.md)
- An unused result is an error. Write `let _ = e` to ignore it on purpose. [E0209](../diagnostics/E0209.md)
- Printing a result directly builds with a warning. [W0015](../diagnostics/W0015.md)
- `fail e` returns `Err(e)` from the enclosing function, and `r?` passes a failure up on a result or `None` on an optional. `fail` or `?` on a result outside a result-returning function is an error. [E0213](../diagnostics/E0213.md)
- `?` on an optional outside an optional-returning function is an error. [E0214](../diagnostics/E0214.md)
- `?` on a value that is neither a result nor an optional is an error. [E0215](../diagnostics/E0215.md)
- `fail` or `?` with no `Convert<F>` to the enclosing error type is an error. [E0216](../diagnostics/E0216.md)
- `main` can return `unit | E`. On failure, it writes its error chain to standard error and exits with code 1. Any other result type or return type is an error. [E0029](../diagnostics/E0029.md)

```sisu
fn main() {
    let r: i64 | string = Ok(1)
    print(r ?? 0)                      // 1
}
```

### Optionals of optionals

An optional can hold an optional. `i64??` is `Option<Option<i64>>`. So generic code that finds the first element of a `[i64?]` gives an `i64??`. `None` tells that the array is empty. `Some(None)` tells that the first element is `None`.

```sisu
fn first<T>(xs: [T]) -> T? {
    if xs.len() > 0 { xs[0] } else { None }
}

fn main() {
    let xs: [i64?] = [None, 5]
    let a: i64?? = first(xs)
    print((a ?? 7) ?? 8)               // 8
    let b: i64?? = Some(None)
    print((b ?? Some(7)) ?? 8)         // 8
    let c: i64?? = None
    print((c ?? Some(7)) ?? 8)         // 7
}
```

**Layers**

- A plain value becomes an optional through one layer only. The middle state of an `i64??` is written `Some(None)`.
- `??` and `if let` peel one layer.
- On an `i64??` named `x`, `x ?? 5` gives an `i64?`, and `(x ?? None) ?? 0` gives an `i64`.
- `if let y = x` binds `y` with the type `i64?`.
- `?.` removes one layer. If `a?.b` has a `b` of the type `i64?`, it gives an `i64?`, not an `i64??`. The same holds for a write, a compound write, a `push` and a `mut self` call through `?.`.
- A type argument can be an optional ([Type arguments](generics.md#type-arguments)).

**Printing**

- `None` prints as `None` at every depth.
- A `T?` that holds `x` prints the text of `x`.
- When `x` is itself an optional that holds `None` at its innermost layer, the text is `Some(`, the text of `x`, and `)`. So every state of a nested optional prints in its own way.
- Printing an optional directly builds with a warning, while `to_string()` does not ([Text of a value](strings.md#text-of-a-value)). [W0015](../diagnostics/W0015.md)

```sisu
fn main() {
    let a: i64?? = None
    let b: i64?? = Some(None)
    let c: i64?? = Some(5)
    let d: i64??? = Some(Some(None))
    print(a.to_string())               // None
    print(b.to_string())               // Some(None)
    print(c.to_string())               // 5
    print(d.to_string())               // Some(Some(None))
}
```

## never

`never` is the type of an expression that never finishes. These expressions have the type `never`:

- A call of [`panic`](functions.md#panic), and [`todo`](functions.md#todo).
- A [`fail`](errors.md#fail) expression.
- A block that reaches a `return`, `break` or `continue` statement, or another expression of the type `never`.
- An `if` or a `match` whose branches are all of the type `never`.
- A `loop` with no `break` that ends it, or whose `break`s all have a value of the type `never`.
- A [`while`](statements.md#reachability) whose condition is the literal `true`, with no `break` that ends it.
- A string literal with an interpolation part of the type `never`.

A program cannot write `never` as a type name. A `never` branch of an `if` or a `match` takes the type of the other branches. So does a `never` `break` value of a `loop`. The right side of `??` can be `never`.

```sisu
fn parse(text: string) -> i64 {
    let n = if text == "one" { 1 } else { return -1 }
    return n * 10
}

fn main() {
    let o: i64? = 3
    print(o ?? panic("no value"))    // 3
    print(parse("one"))              // 10
    print(parse("two"))              // -1
}
```

**Rules**

- An expression of the type `never` has no value. A `let` cannot bind it. [E0043](../diagnostics/E0043.md)
- `print` cannot take an expression of the type `never`. [E0061](../diagnostics/E0061.md)
- Code after an expression of the type `never` cannot run, and the program builds with a warning. [W0001](../diagnostics/W0001.md)
- A function body that ends in an expression of the type `never` needs no value at its end ([Statements](statements.md#the-end-of-a-function)).

```sisu
fn first_even(xs: [i64]) -> i64 {
    for x in xs {
        if x % 2 == 0 {
            return x
        }
    }
    panic("no even number")
}

fn main() {
    print(first_even([3, 8, 5]))     // 8
}
```

## unit

`unit` is the type of an expression that gives no other value, such as a call of `print`. `unit` is an ordinary type: a program writes its name, and it can be a type argument, such as `[unit]`, `unit?` and `Stack<unit>`.

```sisu
fn main() {
    let x: i64 = print("x")          // error[E0043]
    let y: i64 = 1 + print("a")      // error[E0043]
}
```

**Rules**

- `unit` has no literal. A `unit` value comes from a call of a function with no return type, such as `print(...)`. A block that does not end in an expression gives one too, and so does a `loop` whose `break`s have no value.
- `unit` has a `Display`, which writes `()`, and an `Eq` and an `Ord`, under which all `unit` values are equal.
- `match` on a `unit` value is an error. [E0124](../diagnostics/E0124.md)
- A `unit` value fits where no type is expected, such as in `let u = g()` and `print(g())`. Where a type is expected, it fits only `unit`, `unit?` or a type parameter of the called function. Arithmetic, `-`, conversions and conditions do not take it. [E0043](../diagnostics/E0043.md)
- Where `unit?` is expected, a `unit` value becomes a `Some`, as a `T` becomes a `T?`. So `let x: unit? = g()` gives `Some` of a `unit` when `g` returns `unit`.
- An `if` without an `else` gives no `unit?` value, as it gives no value of another optional type. It also cannot be the argument of `Some(...)`. [E0043](../diagnostics/E0043.md) A function body that ends in one has no value, except where the return type is `unit`. [E0031](../diagnostics/E0031.md)
- A statement that does not use a `unit?` value, such as `o?.log()`, gives no warning. [W0004](../diagnostics/W0004.md)

## Range

`Range<T>` holds four fields: `start`, `end`, `inclusive` and `done`. The range expressions `start..end` and `start..=end` build a `Range<i64>` value.

```sisu
fn main() {
    let mut r = 1..=3
    print(r)                           // 1..=3
    print(r.next() ?? -1)              // 1
    print(r)                           // 2..=3
    let mut single = 2..=2
    let fresh = 2..=2
    let _ = single.next()
    print(single == fresh)             // false
    print(single)                      // 2..=2
}
```

**Rules**

- `Range<i64>` conforms to `Iterator<Item = i64>` and, because it is copyable, to `Iterable<Item = i64>`.
- `Range<T>` conforms to `Display` when `T` does. It prints `start..end` or `start..=end`.
- `Range<T>` uses field-by-field `Eq`, so a drained `2..=2` is not equal to a fresh `2..=2`.
- `start..=i64.max` ends after `i64.max` without overflow.

## Conversions

A *conversion* is a call written with the name of a type, such as `f64(n)`. Sisu never converts a value to another type without one, except a number literal ([Literals](literals.md#the-type-of-an-integer-literal)) and a `T` that becomes a `T?`.

```sisu
fn main() {
    let n = 7
    let x = 2.5
    let f: f32 = 0.1
    print(f64(n) * x)              // 17.5
    print(f64(f))                  // 0.10000000149011612
    print(u8(n) ?? 0)              // 7
    print(i64(x) ?? 0)             // 0
}
```

| From | To | Result | `None` when |
| --- | --- | --- | --- |
| an integer type | an integer type that holds all its values | `To` | Never |
| an integer type | any other integer type | `To?` | The value is outside `To`'s range |
| an integer type | a float type | `To` | Never. Rounds to nearest, ties to even |
| a float type | an integer type | `To?` | Not a whole number, NaN, infinity, or outside `To`'s range |
| `f32` | `f64` | `f64` | Never. Exact |
| `f64` | `f32` | `f32` | Never. Rounds to nearest; overflow becomes infinity |
| `char` | `i64` | `i64` | Never. The result is the code point |
| `i64` | `char` | `char?` | The value is not a Unicode scalar value |
| `[char]` | `string` | `string` | Never |
| `string` | an integer type | `To?` | Not an optional `-` (signed only) followed by ASCII digits fitting in `To` |

Every pair of number types converts directly. Only `char` converts through `i64`, such as `u32(i64(c))`.

A conversion that can fail returns an optional. It never panics. To round an `f32` or `f64` to an integer, round it first, for example `i64(x.round())`.

A wrapping conversion `T(wrapping: x)` works between any two integer types. It reads `x` with sign extension for signed types and zero extension for unsigned types. It keeps the low bits for `T`, never fails, and returns plain `T`. It works in constants too, such as `const M: u8 = u8(wrapping: 300)`. Its argument has no expected type, so a literal argument is an `i64`.

```sisu
fn main() {
    print(i64(2.7) ?? -1)          // -1
    print(i64(2.7.round()) ?? -1)  // 3
    let n = 300
    print(u8(n) ?? 0)              // 0
    print(u8(wrapping: n))         // 44
    print(i8(wrapping: 200))       // -56
    print(u64(wrapping: -1))       // 18446744073709551615
    print(char(228) ?? '?')        // ä
    print(string(['o', 'k']))      // ok
}
```

**What a conversion takes**

- A conversion takes only the types in its row of the table. A `char` converts to another integer type through `i64`, such as `u32(i64(c))`.
- A plain number conversion with a direct literal argument gives that literal the target type and returns the plain type. For example, `u8(200)` is `u8`, `i8(-128)` is `i8`, `i64(5)` is `i64` and `f32(0.1)` is `f32`. `f32(0.1)` rounds once from its decimal text, never through `f64`. Parentheses around the whole literal are allowed (`i8((-128))`). Forms like `i8(-(128))` and `f64(-(2.5))` are not literal arguments. A float literal never becomes an integer, so `i64(2.5)` stays `i64?`.
- `T(wrapping: x)` when `x` already has type `T` is an error ([E0054](../diagnostics/E0054.md)).
- A `wrapping:` label on a non-integer conversion is an error ([E0055](../diagnostics/E0055.md)).
- The argument of `char(x)` expects no type, so a literal argument is an `i64`.
- The argument of `string` expects a `[char]`, so `string([])` is the empty string.

**Other rules**

- For every integer type `T`, `T(-0.0)` gives `Some(0)`.
- A conversion of a non-literal value to the type it already has is an error. [E0054](../diagnostics/E0054.md)
- In a constant, legality depends only on the return type. Any conversion returning plain `T` is allowed; any conversion returning `T?` is an error. [E0100](../diagnostics/E0100.md)

```sisu
fn main() {
    let n = 5
    print(i64(n))                  // error[E0054]
}
```

### Parsing a string

Every integer type (`i8`, `i16`, `i32`, `i64`, `u8`, `u16`, `u32`, `u64`) parses a `string` with `T(s)` and gives a `T?`. It follows the rule for a conversion that can fail: the result is `None`, not a panic.

```sisu
fn main() {
    print(i64("42") ?? -1)             // 42
    print(i64("-7") ?? -1)             // -7
    print(i64("4 2") ?? -1)            // -1
    print(i64("+5") ?? -1)             // -1
    print(i8("-128") ?? 0)             // -128
    print(u8("255") ?? 0)              // 255
    print(u8("-0") ?? 9)               // 9
    print(u64("18446744073709551615") ?? 0) // 18446744073709551615
}
```

A signed integer type accepts an optional `-` and one or more ASCII digits that fit in `T`. An unsigned integer type accepts one or more ASCII digits that fit in `T`. So `"-0"` gives `Some(0)` for a signed type and `None` for an unsigned type. Any other text, such as a `+`, a space, an underscore or `0x`, gives `None`.
