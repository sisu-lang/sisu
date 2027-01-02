# Operators

An *operator* is a symbol or a keyword that makes a new value from one or two operands, such as `+` in `a + b`.

```sisu
fn main() {
    let a = 20
    let b = 22
    print(a + b)                 // 42
    print(a < b && b < 30)       // true
    let o: i64? = None
    print(o ?? a)                // 20
}
```

## Precedence

When an expression has more than one operator, the operator with the higher precedence applies first. So `1 + 2 * 3` is `1 + (2 * 3)`. Parentheses change the order.

```sisu
fn main() {
    print(1 + 2 * 3)             // 7
    print((1 + 2) * 3)           // 9
    print(10 - 4 - 3)            // 3
}
```

This table lists the operators from the highest precedence to the lowest:

| Operators | Kind | Grouping |
| --- | --- | --- |
| `.`, `?.`, `?`, `[]`, a call `f(...)` | Postfix | From left to right |
| `-`, `!`, `~` | Unary prefix | From right to left |
| `*`, `/`, `%` | Multiplication | From left to right |
| `+`, `-` | Addition | From left to right |
| `&`, `\|`, `^`, `<<`, `>>` | Bitwise | From left to right ([Parentheses](#parentheses)) |
| `??` | Default value | From right to left |
| `<`, `<=`, `>`, `>=` | Comparison | A chain |
| `==`, `!=`, `is` | Equality and pattern test | Does not chain |
| `&&` | And | From left to right |
| `\|\|` | Or | From left to right |

**Rules**

- A postfix operator applies before a unary operator. So `-2.5.floor()` is `-(2.5.floor())`.
- A unary operator applies before a binary operator. So `-2 * 3` is `(-2) * 3`.
- `??` applies after `+`. So `o ?? 1 + 2` is `o ?? (1 + 2)`.
- `??` applies before a comparison. So `o ?? 0 < 5` is `(o ?? 0) < 5`.
- `a ?? b ?? c` is `a ?? (b ?? c)`.
- A comparison and an equality do not group from left to right ([Comparison chains](#comparison-chains), [Equality](#equality)).
- Bitwise operators apply before comparisons, so `x & 1 == 0` is `(x & 1) == 0`.
- Mixing a bitwise operator with arithmetic, `??`, another bitwise operator, another shift, or two comparisons needs parentheses ([E0195](../diagnostics/E0195.md)).

```sisu
fn main() {
    print(-2.5.floor())          // -2.0
    print((-2.5).floor())        // -3.0
    let o: i64? = None
    print(o ?? 1 + 2)            // 3
    print(o ?? 0 < 5)            // true
}
```

The program calculates the operands of a binary operator from left to right, then applies the operator. `&&`, `||` and `??` can skip their right operand, as their sections tell.

A `..` or `..=` range with both bounds is a `Range<i64>` value ([Loops over iterables](statements.md#loops-over-iterables)). It binds looser than every operator, so `a + 1..b * 2` is `(a + 1)..(b * 2)`. Ranges also appear in these places:

- a [`for` loop](statements.md#for)
- a [pattern](enums.md#literals-and-ranges)
- a [range index](arrays.md#range-indexes), such as `xs[1..3]`
- the argument of a [string's `get`](strings.md#substrings)

Only a range index and `get` accept a missing bound, such as `..5` or `2..` ([E0023](../diagnostics/E0023.md)).

## Arithmetic

`+`, `-`, `*`, `/` and `%` take two numbers of one type: any integer type, `f32` or `f64`. The result has that type. `+` also joins two `string`s.

```sisu
fn main() {
    let b: u8 = 200
    print(7 + 2 * 3)             // 13
    print(b + 55)                // 255
    print(1.5 * 4.0)             // 6.0
    print("sau" + "na")          // sauna
}
```

**Rules**

- The two operands must have one type. Sisu does not convert an operand to the type of the other. [E0032](../diagnostics/E0032.md)
- An integer literal is the exception ([Literals](literals.md#the-type-of-an-integer-literal)).
- Arithmetic does not apply to a `char`. [E0094](../diagnostics/E0094.md)
- Arithmetic does not apply to a `bool`, an optional or an array. [E0032](../diagnostics/E0032.md)
- A `+` with a `string` and another type is an error. Use interpolation, such as `"n = {n}"`. [E0032](../diagnostics/E0032.md)
- Sisu has no `**` operator. For a power, use the `f32` or `f64` method `pow` ([Types](types.md#methods-on-numbers)). [E0107](../diagnostics/E0107.md)

```sisu
fn main() {
    let n = 2
    let x = 1.5
    print(n * x)                 // error[E0032]
}
```

### Division and remainder

On integers, `/` gives the quotient without its fraction: it rounds toward zero. `%` gives the remainder, which has the sign of the left operand. So `a == a / b * b + a % b` is always true.

```sisu
fn main() {
    print(7 / 2)                 // 3
    print(-7 / 2)                // -3
    print(7 % 3)                 // 1
    print(-7 % 3)                // -1
    print(7 % -3)                // 1
}
```

On `f32` and `f64`, `/` is the IEEE 754 division. `%` gives the remainder of a division that rounds toward zero, with the sign of the left operand.

```sisu
fn main() {
    print(7.0 / 2.0)             // 3.5
    print(7.5 % 2.0)             // 1.5
    print(-7.5 % 2.0)            // -1.5
}
```

### Overflow

At run time, an integer `+`, `-` or `*` whose result is outside the range of its type stops the program with a panic. Sisu never wraps a result. This holds on every integer width. For wrapping arithmetic, use `wrapping_add`, `wrapping_sub` and `wrapping_mul` ([Methods on numbers](types.md#methods-on-numbers)). These operations also panic with an overflow:

- a unary `-` or `.abs()` on a signed type's minimum value (`T.min`)
- `/` and `%` when the left operand is a signed type's minimum value and the right operand is `-1`

```sisu panics
fn main() {
    let big = 9223372036854775807
    print(big * 2)
}
```

```stderr
sisu: panic at example.sisu:3:11: integer overflow
```

Unsigned arithmetic panics below zero too. For example, a `u8` result must be from 0 to 255, and a `u16` result from 0 to 65535.

```sisu panics
fn main() {
    let a: u8 = 1
    let b: u8 = 2
    print(a - b)
}
```

```stderr
sisu: panic at example.sisu:4:11: integer overflow
```

`f32` and `f64` arithmetic never panics. A result that is too large is an infinity ([Types](types.md#floating-point-numbers)).

### Division by zero

At run time, `/` or `%` on integers with a right operand of zero stops the program with a panic.

```sisu panics
fn main() {
    let zero = 0
    print(7 / zero)
}
```

```stderr
sisu: panic at example.sisu:3:11: division by zero
```

On `f32` and `f64`, a division by zero does not panic. It gives an infinity or NaN.

```sisu
fn main() {
    print(7.0 / 0.0)             // inf
    print(7.0 % 0.0)             // nan
}
```

### Arithmetic in a constant

`sisu` calculates a [constant](statements.md#constants) when it builds the program. So an integer overflow or an integer division by zero in a constant is an error, not a panic ([E0088](../diagnostics/E0088.md)).

```sisu
const LIMIT = 9223372036854775807 + 1    // error[E0088]

fn main() {
    print(LIMIT)
}
```

Floating-point arithmetic in a constant follows the rules that it has at run time. A division by zero gives an infinity or NaN, and is not an error.

```sisu
const INFINITY = 1.0 / 0.0
const NAN = 0.0 / 0.0

fn main() {
    print(INFINITY)              // inf
    print(NAN)                   // nan
}
```

## Unary operators

A unary `-` changes the sign of a signed integer (`i8`, `i16`, `i32`, `i64`), an `f32` or an `f64`. `!` gives the opposite of a `bool`. `~` inverts each bit of any integer type.

```sisu
fn main() {
    let n = 5
    let x = 2.5
    print(-n)                    // -5
    print(-x)                    // -2.5
    print(!true)                 // false
    print(~0)                    // -1
    print(~~12)                  // 12
}
```

**Rules**

- A unary `-` on any unsigned integer type (`u8`, `u16`, `u32`, `u64`) is an error. [E0042](../diagnostics/E0042.md)
- `!` takes only a `bool`. [E0032](../diagnostics/E0032.md)
- `~` takes only an integer type. [E0159](../diagnostics/E0159.md)
- A `-` directly before an integer literal makes one negative literal ([Literals](literals.md#integer-literals)).
- Unlike `-`, `~` does not group with an integer literal: `let x: i8 = ~0x80` reports an error on `0x80`. [E0040](../diagnostics/E0040.md)

## Bitwise operators

Every integer type supports every bitwise operator.

| Operator | Operands | Result |
| --- | --- | --- |
| `a & b` | two values of one integer type `T` | Each bit set in both |
| `a \| b` | two values of one integer type `T` | Each bit set in one or both |
| `a ^ b` | two values of one integer type `T` | Each bit set in one only |
| `~a` | one value of integer type `T` | Each bit of `T` inverted |
| `a << n` | `a`: integer type `T`; `n`: `i64` | Bits moved `n` places up, zeros in |
| `a >> n` | `a`: integer type `T`; `n`: `i64` | Bits moved `n` places down |

```sisu
fn main() {
    let a = 12
    let b = 10
    print(a & b)                 // 8
    print(a | b)                 // 14
    print(a ^ b)                 // 6
    print(1 << 4)                // 16
    print(-16 >> 2)              // -4
    print(a | b | 1)             // 15
    print(~a & b)                // 2
    print(a & 1 == 0)            // true
    let byte: u8 = 0b1010_0000
    print(byte >> 4)             // 10
    print(byte << 1)             // 64
    let s: i8 = -16
    print(s >> 2)                // -4
}
```

**Rules**

- The result has the type of `a`.
- `&`, `|` and `^` take two values of one integer type. Sisu does not convert between widths. [E0032](../diagnostics/E0032.md)
- A bitwise result stays an integer type. It never settles to `f64`. [E0032](../diagnostics/E0032.md)
- `<<` drops bits moved above the bit width with no overflow error or panic.
- `>>` copies the sign bit on signed types. It fills with zeros on unsigned types.
- For a logical right shift on a signed integer, call `shift_right_zero` ([Methods on numbers](types.md#methods-on-numbers)).
- A bitwise operator on a non-integer type is an error. [E0159](../diagnostics/E0159.md)
- Bitwise operators fold in [constants](statements.md#constants). Bit and wrapping methods do not. [E0086](../diagnostics/E0086.md)

The program calculates the left operand first, then the right operand. For shifts, it checks the shift amount before computing the result.

### Shift amounts

The shift amount `n` is always an `i64`, for every width of the left operand. [E0032](../diagnostics/E0032.md)

An amount below `0`, or at or above the bit width, is out of range:

| Types | Bit width | Valid shift amounts |
| --- | --- | --- |
| `i8`, `u8` | 8 | 0 to 7 |
| `i16`, `u16` | 16 | 0 to 15 |
| `i32`, `u32` | 32 | 0 to 31 |
| `i64`, `u64` | 64 | 0 to 63 |

A known amount out of range is a build error. [E0196](../diagnostics/E0196.md)

```sisu
fn main() {
    let x = 1
    print(x << 64)               // error[E0196]
}
```

At run time, a dynamic amount out of range stops the program with a panic and exit code 101.

```sisu panics
fn main() {
    let n = 64
    print(1 << n)
}
```

```stderr
sisu: panic at example.sisu:3:11: shift amount 64 is out of range for i64
```

To keep a dynamic shift amount in range, mask it or test it first. Masking with an in-range constant, such as `n & 63` for `i64` or `n & 7` for `u8`, needs no range check.

```sisu
fn checked(x: i64, n: i64) -> i64 {
    if 0 <= n < 64 { x << n } else { 0 }
}

fn main() {
    let n = 67
    print(1 << (n & 63))         // 8
    print(checked(1, n))         // 0
    print(checked(1, 3))         // 8
}
```

### Parentheses

Bitwise operators need parentheses where the grouping could be unclear. [E0195](../diagnostics/E0195.md)

- Next to `+`, `-`, `*`, `/`, `%` or `??`, in either order: `a + b << 2`, `o ?? a | b`.
- Next to a different bitwise operator: `a & b | c`, `a << n & m`.
- Next to another shift: `a << b << c`, `a << b >> c`.
- Between two comparisons or equalities: `a > 0 & b > 0`, `a == 1 | b != 2`.

```sisu
fn main() {
    let a = 1
    let b = 2
    print(a + b << 2)            // error[E0195]
}
```

A chain of one of `&`, `|` or `^` needs no parentheses, so `a | b | c` is `(a | b) | c`. A unary operator binds before any binary operator, so `~a & b` is `(~a) & b`. A comparison on one side only needs no parentheses: `x & 1 == 0` and `0 <= i < 1 << n` are valid.

For `count_ones`, `leading_zeros`, `trailing_zeros`, rotations, wrapping arithmetic and `shift_right_zero`, see [Methods on numbers](types.md#methods-on-numbers).

## Comparison

`<`, `<=`, `>` and `>=` compare two values of one type and give a `bool`. The built-in types with `Ord` are every integer type, `f32`, `f64`, `char`, `string` and `unit` ([Display, Eq and Ord](generics.md#display-eq-and-ord)).

```sisu
fn main() {
    print(2 < 3)                 // true
    print(2.5 >= 3.0)            // false
    print('a' < 'b')             // true
    print("apple" < "banana")    // true
}
```

**The order**

- A `char` compares by its code point.
- A `string` compares byte by byte, which is the order of the code points. So the ASCII upper case letters come before the ASCII lower case letters, and a prefix comes before the longer string.
- An `f32` or `f64` comparison follows IEEE 754: a comparison with NaN is false.

**Errors**

- The two operands must have one type. [E0032](../diagnostics/E0032.md)
- A `bool` or an array has no `<`. [E0159](../diagnostics/E0159.md)
- A struct or an enum has `<` only when it conforms to `Ord` ([Display, Eq and Ord](generics.md#display-eq-and-ord)). [E0159](../diagnostics/E0159.md)
- An optional cannot be compared with `<`. [E0032](../diagnostics/E0032.md)

### Comparison chains

A *comparison chain* such as `a < b < c` is true when each comparison in it is true. Here, these are `a < b` and `b < c`. The program calculates each operand at most once, and stops at the first comparison that is false.

```sisu
fn main() {
    let n = 5
    print(0 <= n < 10)           // true
    print(1 < 2 < 2)             // false
    print("a" < "b" <= "b")      // true
}
```

A chain goes in one direction: all its operators are `<` and `<=`, or all are `>` and `>=` ([E0025](../diagnostics/E0025.md)).

```sisu
fn main() {
    print(1 < 2 > 0)             // error[E0025]
}
```

## Equality

`==` is true when two values of one type are equal. `!=` is its opposite.

```sisu
fn main() {
    print(2 + 2 == 4)            // true
    print("sauna" != "sisu")     // true
    print([1, 2] == [1, 2])      // true
    let o: i64? = 5
    print(o == 5)                // true
    print(o == None)             // false
}
```

**When two values are equal**

- Two [arrays](arrays.md#equality) are equal when they have the same length and their elements are equal, in order.
- A copyable [struct](structs.md#equality-and-text) has `==` when each of its fields has it. It compares fields in order, stopping at the first difference.
- Two [enum](enums.md#enum-values) values are equal when they are the same variant and their payloads are equal.
- A `T` beside a `T?` becomes a `T?`. Two optionals are equal when both are `None`, or both hold equal values.
- `x == None` and `x != None` test whether the optional `x` holds a value.
- All `unit` values are equal.
- An `f32` or `f64` follows IEEE 754: NaN is not equal to itself, and `-0.0 == 0.0` is true. So an array that holds NaN is not equal to itself.

**Errors**

- `x == None` is an error when `x` is not optional. [E0044](../diagnostics/E0044.md)
- Values of two types cannot be compared. `1 == "a"` is an error. [E0047](../diagnostics/E0047.md)
- `<`, `<=`, `>` and `>=` report a type mismatch instead. `1 < "a"` is an error. [E0032](../diagnostics/E0032.md)
- A type without `Eq` has no `==`. This includes `any I`, move-only structs without a written `Eq`, and containers of them ([Display, Eq and Ord](generics.md#display-eq-and-ord)). [E0159](../diagnostics/E0159.md)
- `==` and `!=` do not chain: `a == b == c` is an error. Join two tests with `&&`. [E0024](../diagnostics/E0024.md)

```sisu
fn main() {
    let a = 1
    let b = 1
    print(a == b == true)        // error[E0024]
}
```

## Pattern test (`is`)

`value is pattern` returns `true` when `value` matches `pattern`, and `false` otherwise. It tests a value without binding names ([Patterns](enums.md#patterns)).

```sisu
enum Tok {
    Plus
    Minus
    Num(i64)
}

fn main() {
    let c = 'M'
    let t = Tok.Plus
    let other = [Tok.Minus, Tok.Num(3)]
    let o: i64? = Some(5)
    print(c is 'a'..='z' | 'A'..='Z')   // true
    print(t is Plus | Minus)            // true
    print(other[1] is Num(3))           // true
    print(o is 5)                       // true
    print(!(o is None))                 // true
}
```

**Rules**

- `is` takes any matchable value: an enum, an optional, an integer, a `bool`, a `char` or a `string`. [E0124](../diagnostics/E0124.md)
- A pattern in `is` cannot bind a name. Use `_` to ignore a value, or `if let` to bind it. [E0210](../diagnostics/E0210.md)
- A pattern that always matches is an error. [E0131](../diagnostics/E0131.md)
- `is` follows the optional peeling rule of `match`: `None` and `Some(p)` test the optional, while a literal, range or variant tests the value inside.
- On a place (including a `NoCopy` value), `is` borrows and tests in place without moving.
- `is` sits at equality precedence and does not chain with `<`, `<=`, `>`, `>=`, `==`, `!=` or another `is`. Add parentheses. [E0024](../diagnostics/E0024.md)
- `!` binds tighter than `is`. Write `!(x is pattern)` to negate a pattern test. [E0032](../diagnostics/E0032.md)
- `is` takes no `if` guard.

```sisu
fn main() {
    let o: i64? = Some(1)
    print(o is Some(v))          // error[E0210]
}
```

## Logical operators

`&&` is true when both operands are true. `||` is true when one or both operands are true. The operands must be `bool`s.

```sisu
fn main() {
    let n = 7
    print(n > 0 && n < 10)       // true
    print(n < 0 || n == 7)       // true
}
```

`&&` and `||` calculate the right operand only when it can change the result. When the left operand of `&&` is false, or the left operand of `||` is true, the right operand does not run.

```sisu
fn check(b: bool) -> bool {
    print("checked")
    return b
}

fn main() {
    print(false && check(true))
    print(true || check(false))
    print(true && check(true))
}
```

```output
false
true
checked
true
```

## Default values

`a ?? b` gives the value in the optional `a`, or the success in the result `a`. When `a` is `None` or `Err(...)`, it gives `b`. The program calculates `b` only then.

```sisu
fn main() {
    let found: i64? = 7
    let missing: i64? = None
    print(found ?? 0)            // 7
    print(missing ?? 0)          // 0
}
```

**Rules**

- The left operand must be an optional or a result. [E0048](../diagnostics/E0048.md)
- On an optional, the payload of `a` and `b` are the members of a [join](expressions.md#joins). When `a` is a `T?` and `b` is a `T`, the result is a `T`. When `b` is a `T?` too, the result is a `T?`. So `a ?? b ?? 0` tries `a`, then `b`, then gives `0`.
- On a result `T | E`, `b` must convert to `T` or have type `never`, and the result is `T`. Unlike optionals, `??` on a result does not chain a second `T | E` on the right ([E0032](../diagnostics/E0032.md)).
- `b` can be an expression that never finishes, such as `panic("...")` ([Types](types.md#never)). Then the result is a `T`.
- `b` can be a `return`, a `break` or a `continue`, with its value or loop label. Then `a ?? return b` gives the value of `a`, or leaves the function with `b` ([return, break and continue](expressions.md#return-break-and-continue)).
- `return`, `break` and `continue` take everything to their right.

```sisu
fn main() {
    let a: i64? = None
    let b: i64? = 3
    print(a ?? b ?? 0)           // 3
    print(b ?? panic("no b"))    // 3
}
```

```sisu
fn main() {
    for o in [Some(1), None, Some(3)] {
        print(o ?? continue)
    }
}
```

```output
1
3
```

## Optional chaining

`a?.name` reads the field `name` of the optional `a`, and `a?.name(...)` calls its method. When `a` is `None`, the result is `None`. Then the method and its arguments do not run.

```sisu
struct Room {
    name: string
    next: Room?
}

fn main() {
    let hall = Room(name: "hall", next: Room(name: "sauna", next: None))
    print(hall.next?.name ?? "none")           // sauna
    print(hall.next?.next?.name ?? "none")     // none
}
```

**The result**

- The result is an optional of the type of the field or the method's result.
- When that type is already an optional, the result is that optional, not an optional of an optional. So a chain such as `a?.b?.c` gives one optional.
- A method that returns `unit` gives a `unit?` through `?.`, such as `o?.log()`.
- A line that starts with `?.` continues the line above it ([Lexical structure](lexical.md#line-continuation)).

**Assignment through `?.`**

An assignment, a compound assignment or a `mut self` call can go through `?.`, as a `push` can ([ADR 0037](../adr/0037-assignment-through-optional-chaining.md)).

- This works on structs, enums, boxed optionals and `(any K)?`.
- The program tests each `?.` step before the right side or arguments run.
- When one step is `None`, the right side or arguments do not run and nothing changes.
- After the right side or arguments run, the program tests each `?.` step again before it writes or stores back. If a step became `None`, it does nothing and drops the evaluated values.
- A write or call on a temporary value through `?.`, such as `f()?.n = 1` or `f()?.bump()`, is an error. [E0021](../diagnostics/E0021.md)
- `xs?.push(x)` follows the same rule ([Arrays](arrays.md#methods)). `xs?.pop()` is an error. [E0062](../diagnostics/E0062.md)
- The place must still be one that can change ([Assignment](statements.md#assignment)).
- A `?.` step before an index, such as `o?.xs[0] = 2`, is an error. [E0062](../diagnostics/E0062.md)
- A `mut` argument cannot go through `?.`, such as `f(mut o?.n)`. [E0170](../diagnostics/E0170.md)

**Errors**

- `a?.b.c` is an error when `b` is not optional, because `a?.b` is an optional. Write `a?.b?.c`. [E0062](../diagnostics/E0062.md)
- `?.` on a value that is not optional is an error. Use `.`. [E0049](../diagnostics/E0049.md)

```sisu
struct Sauna {
    heat: i64

    fn show(self, label: string) {
        print("{label}: {self.heat}")
    }
}

fn label() -> string {
    print("label")
    return "heat"
}

fn main() {
    let on: Sauna? = Sauna(heat: 80)
    let off: Sauna? = None
    on?.show(label())
    off?.show(label())
}
```

```output
label
heat: 80
```

An assignment through `?.` writes only when the value is there:

```sisu
struct Sauna {
    heat: i64
}

fn raise() -> i64 {
    print("raise")
    return 10
}

fn main() {
    let mut on: Sauna? = Sauna(heat: 80)
    let mut off: Sauna? = None
    on?.heat += raise()
    off?.heat += raise()
    print(on?.heat ?? 0)       // 90
    print(off?.heat ?? 0)      // 0
}
```

```output
raise
90
0
```

## Passing a failure up

`x?` on a result gives the success, or ends the enclosing function with the failure. On an optional, `x?` gives the value, or ends the function with `None`. `r ?? d` on a result gives the success, or `d` on any failure ([The `?` operator](errors.md#the--operator)).

```sisu
fn check(text: string) -> i64 | string {
    if text == "" {
        fail "empty"
    }
    text.len()
}

fn twice(text: string) -> i64 | string {
    check(text)? * 2
}

fn main() {
    print(twice("sisu") ?? 0)          // 8
}
```

`?` is a postfix operator and binds as a call does.
