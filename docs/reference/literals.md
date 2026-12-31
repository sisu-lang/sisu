# Literals

A *literal* is a value that the source writes directly: a number, a character, a string, a byte, a byte string or a boolean.

```sisu
fn main() {
    print(42)          // 42
    print(2.5)         // 2.5
    print('ä')         // ä
    print("sauna")     // sauna
    print(b'a')        // 97
    print(b"hi")       // [104, 105]
    print(true)        // true
}
```

| Literal | Examples | Type |
| --- | --- | --- |
| Integer | `42`, `1_000_000`, `0xff`, `0b1010`, `0o17` | `i64`, or another integer type, `f32` or `f64` when the context expects one |
| Float | `2.5`, `1e-3`, `6.674e-11` | `f64`, or `f32` when the context expects one |
| Character | `'a'`, `'ä'`, `'\n'`, `'\u{1F600}'` | `char` |
| String | `"sauna"`, `"n = {n}"`, `r"C:\tmp"`, `r#"a"b"#`, `"""..."""`, `r"""..."""` | `string` |
| Byte | `b'a'`, `b'\n'`, `b'\xFF'` | `u8` |
| Byte string | `b"GET\r\n"`, `br"a\nb"`, `br#"a"b"#` | `[u8]` |
| Boolean | `true`, `false` | `bool` |

## Integer literals

An integer literal is a sequence of decimal digits, such as `42`. Zeros at the start do not change the base: `007` is 7.

```sisu
fn main() {
    print(1_000_000 + 1)    // 1000001
    print(007)              // 7
}
```

A `-` directly before an integer literal makes one negative literal ([Range](#range)).

### Bases

A prefix gives a different base: `0x` for hexadecimal, `0b` for binary and `0o` for octal. A hexadecimal digit can be upper case or lower case, but the prefix must be lower case.

```sisu
fn main() {
    print(0xff)        // 255
    print(0xFF)        // 255
    print(0b1010)      // 10
    print(0o17)        // 15
}
```

These are errors:

- An upper case prefix, such as `0XFF` ([E0075](../diagnostics/E0075.md)).
- A prefix with no digits after it, such as `0x` ([E0076](../diagnostics/E0076.md)).
- A digit that is not of the base, such as the `2` in `0b102` ([E0077](../diagnostics/E0077.md)).

```sisu
fn main() {
    print(0b102)       // error[E0077]
}
```

A literal with a prefix is an integer. It has no fraction and no exponent.

### Digit separators

A `_` between two digits makes a long number easier to read. It does not change the value.

```sisu
fn main() {
    print(1_000)           // 1000
    print(0xff_ff)         // 65535
    print(0b1111_0000)     // 240
}
```

A `_` must have a digit on each side. So `1__000`, `1000_` and `0x_ff` are errors ([E0008](../diagnostics/E0008.md)). `_1000` is not a literal: it is a name.

```sisu
fn main() {
    print(1000_)       // error[E0008]
}
```

### Range

An integer literal must fit in at least one integer type, from `-9223372036854775808` (`i64.min`) to `18446744073709551615` (`u64.max`). A value outside that range, or of more than 64 bits in any base, is an error ([E0009](../diagnostics/E0009.md)).

When a literal fits in `u64` but not in its settled integer type `T`, it is an error ([E0040](../diagnostics/E0040.md)). That includes `i64`: a bare `9223372036854775808` defaults to `i64` and reports E0040.

```sisu
fn main() {
    print(9223372036854775808)    // error[E0040]
}
```

A unary `-` directly before an integer literal makes one negative literal, checked as a whole against every signed type. So `let x: i8 = -128` and `let x: i64 = -9223372036854775808` are valid. Spaces, tabs, line breaks and comments can come between `-` and the digits. No other token can come between them, so parentheses split them.

```sisu
fn main() {
    print(-9223372036854775808)    // -9223372036854775808
}
```

```sisu
fn main() {
    print(-(9223372036854775808))  // error[E0040]
}
```

After `-`, a literal in any base is a magnitude. So `let x: i8 = -0x80` is `-128`, and `let x: i8 = -0xFF` is E0040.

A negative literal where an unsigned type is expected is an error ([E0042](../diagnostics/E0042.md)). That includes `-0`. An integer `-0` that settles to `f32` or `f64` produces `+0.0`. The float literal `-0.0` produces `-0.0`.

A `.`, `?.` or `[` after the literal applies before the `-` does ([Precedence](operators.md#precedence)). So `-9223372036854775808.max(0)` is an error.

### The type of an integer literal

An integer literal defaults to `i64`, unless its context or a later use settles it to another integer type, `f32` or `f64`.

```sisu
fn main() {
    let b: u8 = 250
    let s: i16 = -500
    let x = 2.5
    print(b + 5)       // 255
    print(s - 10)      // -510
    print(x * 2)       // 5.0
    print(7 / 2)       // 3
}
```

**Step 1: an expected type**

- When the context expects an integer type `T` or `T?`, the literal is a `T`.
- When the context expects `f32`, `f32?`, `f64` or `f64?`, the literal is that float type.

**Step 2: a group of operands**

In a group of operands, the operands that are not integer literals decide the type of its integer literals.

- If one of them is an integer type `T` or `T?`, the literals in the group are `T`s.
- If one is `f32` or `f32?`, the literals in the group are `f32`s. If one is `f64` or `f64?`, they are `f64`s.
- If one is an open float literal, the join stays an open float. It settles from later uses or defaults to `f64`.

**The groups of step 2**

- The two operands of an [arithmetic operator](operators.md#arithmetic) or a comparison, such as `+`, `<` or `==`.
- The operands of a [comparison chain](operators.md#comparison-chains).
- The elements of an [array literal](arrays.md#array-literals).
- The branches of an `if` or an `if let`, or the arms of a `match`.
- The payload of the left side of `??`, and its right side. So with an `x: u8`, `Some(1) ?? x` is a `u8`.
- The `break` values of one [loop](expressions.md#loop).
- The arguments of one type parameter of a [generic call](generics.md#inference).

**What counts as an integer literal in a group**

- An integer literal under `dbg`, a block, an `if` or a `match` counts as an integer literal in its group.
- A generic call that gives back an integer literal argument counts too. Each integer literal argument that gives the call its type must have the type that the call returns. An example is `id(2)` for `fn id<T>(x: T) -> T`. With an `x: u8`, `id(2) + x` is a `u8`.
- Only an argument at a place of the returned type parameter gives the call its type. So for `fn k2<T, U>(a: T, b: U) -> U` and an `x: u8`, `k2(1, 2) + x` is a `u8`, and its `1` stays an `i64`.
- These forms can nest, as in `id({ 2 })`.
- A `Some` of an integer literal counts too. So with an `x: u8`, `[Some(1), x]` is a `[u8?]`.
- Other values keep their own types. So with an `x: u8` and an `m: i64?`, `[m, x]` is an error. [E0032](../diagnostics/E0032.md)

```sisu
fn id<T>(x: T) -> T {
    x
}

fn main() {
    let x: u8 = 200
    let n = loop {
        if x > 100 {
            break x
        }
        break 1
    }
    print(n)                      // 200
    print(id(1) + x)              // 201
    print([Some(1), x][0] ?? 0)   // 1
    print(Some(1) ?? x)           // 1
    print(id(300))                // 300
}
```

**Step 3: nothing else applies**

- An integer literal with no expected type and no group is an open integer.
- On a `let` without a type name, a later use can settle it to any integer type, never an `f32` or `f64`.
- The range check runs when the variable settles. So `let x = 9223372036854775808; let y: u64 = x` is valid.
- With no settling use, it defaults to `i64`.

These places give an expected type:

- the declared type of a `let` or a `const`
- the place of an [assignment](statements.md#assignment), also with `+=` and the other [compound operators](statements.md#compound-assignment)
- a parameter of a function or a method, also a built-in method such as `max`
- a field of a [struct constructor](structs.md#constructors), or a value of an enum variant
- the return type, for a `return` value and for the last expression of a function body
- the element type, for each element of an array literal
- the type of the value in the left operand of `??`, for the right operand
- the expected type of an arithmetic operation or a unary `-`, for its operands
- the type of the value that a `match` tests, for a literal in a pattern
- the expected type of a loop, for each `break` value
- the expected type of a block, for its last expression
- the expected type of an `if` or a `match`, for each branch or arm

```sisu
fn main() {
    let o: f64? = None
    let c = 2
    let x = 2.5
    print(o ?? 3)                        // 3.0
    print(match c { 1 => x; _ => 4 })    // 4.0
    print(x.max(7))                      // 7.0
    let y: f64 = loop { break 1 }
    print(y)                             // 1.0
    let z: f64 = -3 + 1
    print(z)                             // -2.0
}
```

When a loop has no expected type, its `break` values give the loop its type. They are the members of a [join](expressions.md#joins) ([E0032](../diagnostics/E0032.md)).

An operand that has only integer literals, `+`, `-`, `*`, `/`, `%`, unary `-` and parentheses counts as a literal in a group. So `(2 + 3) * b` is a `u8` product when `b` is a `u8`.

```sisu
fn main() {
    let b: u8 = 50
    print((2 + 3) * b)    // 250
}
```

A literal must fit in its settled integer type `T` ([E0040](../diagnostics/E0040.md)). An integer literal that becomes an `f32` or `f64` must be exact in that float ([E0104](../diagnostics/E0104.md)). Every integer up to 2^24 is exact in `f32`, and every integer up to 2^53 is exact in `f64`. `0x8000_0000_0000_0000` is exact 2^63 in `f64`.

```sisu
fn main() {
    let b: u8 = 256    // error[E0040]
    let c: u8 = 1
    print(c < 300)     // error[E0040]
}
```

A float literal never becomes an integer.

## Float literals

A float literal has a fraction, an exponent or both. It defaults to `f64`, unless its context or a later use settles it to [`f32`](types.md#floating-point-numbers) or [`f64`](types.md#floating-point-numbers).

```sisu
fn main() {
    let x: f32 = 0.1
    let y = 0.1
    let z: f32 = y
    print(2.5)          // 2.5
    print(3.0e8)        // 300000000.0
    print(1e-3)         // 0.001
    print(1_000.000_1)  // 1000.0001
    print(f64(x))       // 0.10000000149011612
    print(f64(z))       // 0.10000000149011612
    print([1.5, x])     // [1.5, 0.1]
    print([x, 1.5])     // [0.1, 1.5]
}
```

**Parts of a float literal**

- A fraction is a `.` with at least one digit on each side. So `1.` and `.5` are errors. [E0101](../diagnostics/E0101.md)
- An exponent is `e` or `E`, an optional `+` or `-`, and at least one digit. An exponent with no digit is an error. [E0102](../diagnostics/E0102.md)
- A digit separator can go between two digits of the integer part, the fraction or the exponent.

**The value**

- An `f32` literal rounds once from its decimal text to the nearest `f32`. It never rounds through `f64`.
- An `f64` literal rounds to the nearest `f64`.
- A literal so large that it rounds to infinity in its settled float type is an error. [E0103](../diagnostics/E0103.md)
- A literal too small for `f32` (such as `1e-46`) or `f64` (such as `1e-400`) becomes `0.0`.

**Open float inference**

- A float literal with no expected type starts as an open float. A later use or join can settle it to `f32` or `f64`.
- A binary arithmetic operation on open floats stays open. For example, `let z = 0.1 / 0.3; let w: f32 = z` computes `0.3333333`.
- Comparisons and compound assignments keep an open float open.
- Mixing an open integer literal and an open float literal narrows to an open float. An integer closed at a `let` never joins with a float.
- Any use that settles an open integer to `i64` settles an open float to `f64`. This includes receivers, conversion arguments and boxing to `any I`.
- Range checks ([E0103](../diagnostics/E0103.md), [E0104](../diagnostics/E0104.md)) run when the open float settles.
- In any join, a non-literal `f32` or `f32?` settles open float literals to `f32` in either order.
- A settled `f32` or `f64` variable never converts to the other without a written conversion.

```sisu
fn main() {
    print(1.)          // error[E0101]
}
```

A `.` after an integer starts a fraction only when a digit follows it. So `0..n` is a range, `1.max(2)` calls a method on `1`, and `1.e5` is the integer `1`, a `.` and the name `e5`.

```sisu
fn main() {
    print(1.max(2))    // 2
}
```

## Character literals

A character literal is one Unicode scalar value between single quotes, such as `'a'` or `'ä'`. Its type is [`char`](types.md#char). An escape can write the value.

```sisu
fn main() {
    print('a')         // a
    print('\u{E4}')    // ä
    print('{')         // {
}
```

A character literal holds exactly one code point. So `''` and `'ab'` are errors ([E0092](../diagnostics/E0092.md)). An `e` followed by a combining accent is two code points, so it is an error too.

```sisu
fn main() {
    print('ab')        // error[E0092]
}
```

A `'` in a character literal must be the escape `\'`. A `"` can stand as it is. A character literal must close on its line ([E0093](../diagnostics/E0093.md)).

## String literals

A string literal is text between double quotes, such as `"sauna"`. Its type is [`string`](types.md#string). [Strings and formatting](strings.md) tells how a string works. The text can hold any character, and the escapes below.

```sisu
fn main() {
    print("sauna")           // sauna
    print("it's \"hot\"")    // it's "hot"
}
```

A string literal must close on its line ([E0093](../diagnostics/E0093.md)). For a line break in the text, write `\n`.

### Interpolation

A `{` in a string literal starts an interpolation. The program calculates the expression between `{` and `}`, and puts its text into the string.

```sisu
fn main() {
    let n = 3
    print("{n} + {n} = {n + n}")    // 3 + 3 = 6
}
```

**The type of the expression**

- The expression can have any type with a `Display` ([Text of a value](strings.md#text-of-a-value)). A `unit` value writes `()`.
- The text of an array, a struct or an enum is in [Text of other types](strings.md#text-of-other-types).
- An optional builds with a warning ([Text of a value](strings.md#text-of-a-value)). [W0015](../diagnostics/W0015.md)

**The shape of the expression**

- The expression can include a string literal of its own: `"{ "a" + "b" }"`.
- The expression must be on the line of the string literal.
- An empty interpolation, `"{}"` or `"{ }"`, is an error. [E0096](../diagnostics/E0096.md)
- A comment cannot be in an interpolation. [E0097](../diagnostics/E0097.md)

**Braces and format specs**

- A `}` closes the interpolation only when every bracket opened in the interpolation is closed.
- A `{` or `}` in a string or character literal in the expression does not count, so `"{ c == '}' }"` is valid.
- A `:` after the expression starts a format spec, such as `"{x:.2}"` ([Format specs](strings.md#format-specs)).
- A `}` in the text, outside an interpolation, is an error. [E0095](../diagnostics/E0095.md)

```sisu
fn main() {
    let name: string? = "Sisu"
    print("name = {name}")   // warning[W0015]
}
```

```output
name = Sisu
```

For a literal brace in the text, write `\{` or `\}`.

```sisu
fn main() {
    print("\{n\}")     // {n}
}
```

### Raw strings

A raw string starts with `r"` or `r` followed by one or more `#` characters and `"`.
It ends with `"` followed by the same number of `#` characters.
Backslashes and braces stay literal, with no escapes and no interpolation.

```sisu
fn main() {
    print(r"a\nb\{x}")     // a\nb\{x}
    print(r#"say "hi""#)   // say "hi"
    print(r##"a"#b"##)     // a"#b
    print(r#"""#)          // "
}
```

A single-line raw string must close on its line ([E0093](../diagnostics/E0093.md)).
The prefix must touch the `#` and `"` with no spaces or comments.
For `r#"""` with one or more `#`, it is multiline only when spaces, tabs, and a line break or EOF follow `"""`.
So `r#"""#` is a single-line raw string holding `"`, and `r#"""hello` reports E0093.

### Multiline strings

A multiline string starts with `"""`, `r"""`, or `r#"""` (any number of `#` characters) followed only by spaces, tabs, and a line break.
It ends with `"""` plus the same number of `#` characters on a line preceded only by spaces and tabs.
Any other text on the opening line or before the closing delimiter is an error ([E0200](../diagnostics/E0200.md)).
An unclosed multiline string at end of file is an error ([E0093](../diagnostics/E0093.md)).

The opening line break and the line break before the closing delimiter are stripped.
Every `\r\n` inside the string becomes `\n`.
The spaces and tabs before the closing delimiter form the baseline indentation prefix.
Every non-blank line must start with that exact prefix, which the compiler strips ([E0201](../diagnostics/E0201.md)).
Blank or whitespace-only lines become empty strings.
Extra indentation after the prefix stays.

```sisu
fn main() {
    let s = """
        first
          indented

        joined\
        line
        """
    print(s)
}
```

```output
first
  indented

joinedline
```

Non-raw `"""..."""` supports the escapes below, single-line `{expr}` interpolation, and line-joining `\` directly before a line break.
A space or tab between `\` and a line break is an unknown escape ([E0089](../diagnostics/E0089.md)).
Raw multiline strings (`r"""..."""`, `r#"""..."""#`) keep backslashes and braces literal.
A multiline string cannot appear inside an interpolation ([E0200](../diagnostics/E0200.md)).

```sisu
fn main() {
    let r = r#"""
        keep """ and \t
        """#
    print(r)   // keep """ and \t
}
```

## Byte literals

A byte literal writes one ASCII byte between `b'` and `'`.
Its concrete type is [`u8`](types.md#integers).
It works in expressions, `const` declarations, and `match` literal or range patterns (`b'0'..=b'9'`).

```sisu
fn main() {
    let b = b'a'
    print(b)             // 97
    print(b'\xFF')       // 255
    print(match b { b'a'..=b'z' => 1; _ => 0 })   // 1
}
```

A byte literal accepts only ASCII characters directly ([E0199](../diagnostics/E0199.md)).
It must contain exactly one byte ([E0092](../diagnostics/E0092.md)) and close on its line ([E0093](../diagnostics/E0093.md)).
It does not accept `\u{...}`, `\{`, or `\}` ([E0089](../diagnostics/E0089.md)).

## Byte string literals

A byte string literal writes a single-line sequence of bytes as `b"..."`, `br"..."`, or `br#"..."#`.
Its type is `[u8]`.
Braces stay literal bytes, with no interpolation.

```sisu
fn main() {
    let msg = b"GET\r\n\xFF"
    let raw = br#"a\nb "q""#
    print(msg)       // [71, 69, 84, 13, 10, 255]
    print(raw.len()) // 8
    print(br#"""#)   // [34]
}
```

Byte string literals accept only ASCII characters directly ([E0199](../diagnostics/E0199.md)) and must close on their line ([E0093](../diagnostics/E0093.md)).
Multiline byte strings (`b"""..."""`, `br"""..."""`, and opening-line `br#"""..."""#`) are errors ([E0200](../diagnostics/E0200.md)).
With `#` after `br`, `br#"""` is a single-line raw byte string unless only spaces, tabs, and a line break or EOF follow `"""`.
So `br#"""#` holds `[34]`.

## Escapes

Character and non-raw string literals (single-line and multiline) take the same escapes.

| Escape | Value |
| --- | --- |
| `\n` | line feed |
| `\t` | tab |
| `\r` | carriage return |
| `\0` | null, the code point 0 |
| `\\` | `\` |
| `\"` | `"` |
| `\'` | `'` |
| `\{` | `{`, not an interpolation |
| `\}` | `}` |
| `\u{...}` | the Unicode scalar value with that hexadecimal code, such as `\u{E4}` for `ä` |

Non-raw byte literals (`b'...'`) and byte string literals (`b"..."`) take `\n`, `\t`, `\r`, `\0`, `\\`, `\"`, `\'`, and `\xHH`.
`\xHH` takes exactly two ASCII hex digits (`0`–`9`, `a`–`f`, `A`–`F`) for a byte from `0x00` to `0xFF` ([E0198](../diagnostics/E0198.md)).

```sisu
fn main() {
    print("a\tb")              // a	b
    print("C:\\temp")          // C:\temp
    print("\u{1F600}")         // 😀
}
```

**Rules**

- Any other character after a `\` is an error. [E0089](../diagnostics/E0089.md)
- `\xHH` is valid only in byte literals and byte string literals, never in `char` or `string`. [E0089](../diagnostics/E0089.md)
- `\u{...}`, `\{`, and `\}` are not valid in byte literals or byte string literals. [E0089](../diagnostics/E0089.md)
- A `\u` escape has 1 to 6 hexadecimal digits between `{` and `}`. [E0090](../diagnostics/E0090.md)
- The value of a `\u` escape must be a Unicode scalar value: 0 to 10FFFF, but not D800 to DFFF. [E0091](../diagnostics/E0091.md)

```sisu
fn main() {
    print("\q")        // error[E0089]
}
```

## Boolean literals

`true` and `false` are the two values of [`bool`](types.md#bool).

```sisu
fn main() {
    print(true)        // true
    print(!false)      // true
}
```
