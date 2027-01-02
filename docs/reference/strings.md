# Strings and formatting

A `string` is text in UTF-8. A program joins strings with `+`, looks at their bytes and characters with methods, and builds text with interpolation.

```sisu
fn main() {
    let name = "häst"
    print(name.len())                        // 5
    print(name.chars().len())                // 4
    print("{name} has {name.chars().len()} letters")   // häst has 4 letters
}
```

This page tells how a string works, the methods of a string, how a value becomes text, and the format specs of an interpolation. [Literals](literals.md#string-literals) tells how to write single-line, raw, and multiline string literals and their escapes.

## Text and bytes

A `string` always holds valid UTF-8. A *character* of a string is one Unicode scalar value, a `char` ([Types](types.md#char)). Each character takes 1 to 4 bytes. `e` and a combining accent are two characters.

```sisu
fn main() {
    let s = "häst 😀"
    print(s.len())                           // 10
    print(s.chars().len())                   // 6
    print(s.bytes()[1])                      // 195
}
```

**What a string is**

- {#strings.text.value} A string is a value. Binding, passing and storing it behaves as a copy ([Values and memory](values.md#copied-and-shared)).
- {#strings.text.no-normalize} Sisu does not normalize text. `"é"` as one character and `"e"` with a combining accent are not equal.
- {#strings.text.null} A string can hold the null character `\0`. It counts as one byte.
- {#strings.text.no-index} A string has no single index. [E0068](../diagnostics/E0068.md)
- {#strings.text.no-fields} A string has no fields. [E0063](../diagnostics/E0063.md)
- {#strings.text.range-index} A string has a range index ([Substrings](#substrings)). Use `chars()` or `bytes()` to get an array.

**Operators**

- {#strings.text.join} `+` joins two strings ([Arithmetic](operators.md#arithmetic)).
- {#strings.text.join-assign} `+=` joins a string to a place that can change ([Compound assignment](statements.md#compound-assignment)).
- {#strings.text.join-other-type} A `+` with another type beside a string is an error. Use interpolation.
- {#strings.text.compare} `==`, `!=`, `<` and the other comparison operators compare byte by byte, which is the order of the code points ([Comparison](operators.md#comparison)).

```sisu
fn main() {
    print("é" == "e\u{301}")                 // false
    print("ant" < "bee")                     // true
    print("ab" < "abc")                      // true
    let mut text = "sau"
    text += "na"
    print(text + "!")                        // sauna!
}
```

```sisu
fn main() {
    let s = "sauna"
    print(s[0])                              // error[E0068]
}
```

## Substrings

`s[a..b]` is the part of `s` from the byte `a` up to, and not including, the byte `b`. The bounds are `i64`s, and they count bytes, not characters. `s[a..=b]` includes the byte `b`. A range without `a` starts at 0, and a range without `b` runs to the end: `s[a..]`, `s[..b]` and `s[..=b]`. The result is a `string`. `s[..]` is not a range index; write `s` ([E0023](../diagnostics/E0023.md)).

```sisu
fn main() {
    let s = "häst"
    print(s[0..1])                           // h
    print(s[1..3])                           // ä
    print(s[3..])                            // st
    print(s[1..3].len())                     // 2
    print(s[1..][2..])                       // st
}
```

A substring copies no byte. It shares the bytes of `s`. It holds the text of `s` until it is dropped, as an array range holds its array ([Arrays](arrays.md#range-indexes)). A substring is not a place, so `s[1..3] = t` is an error ([E0021](../diagnostics/E0021.md)). Build the new string, such as `s = s[..1] + t + s[3..]`. `+=` onto a substring gives a new string and does not change the string it came from.

The range follows the rules of an array range, and one more: a bound that is inside a character stops the program. The panic names the byte. The checks run in this order: a negative start, an end past the length, a start past the end, the start inside a character, and the end inside a character.

```sisu panics
fn main() {
    let s = "häst"
    print(s[1..2])
}
```

```stderr
sisu: panic at example.sisu:3:13: byte 2 is inside a character
```

`s.get(r)` is the same substring as `s[r]`, and it gives a `string?`. It gives `None` where `s[r]` would stop the program, including an undrained reversed range such as `5..=2`. An empty range or a drained inclusive range that is in bounds gives `Some("")`, not `None`.

```sisu
fn main() {
    let s = "häst"
    let r = 1..3
    print(s[r])                              // ä
    print(s.get(r) ?? "none")                // ä
    print(s.get(1..2) ?? "none")             // none
    print((s.get(3..3) ?? "none").len())     // 0
    print(s.get(0..9) ?? "none")             // none
    print(s.get(5..=2) ?? "none")            // none
    let mut drained = 3..=3
    let _ = drained.next()
    print((s.get(drained) ?? "none").len())  // 0
}
```

The argument of `get` is a range written in the call or a `Range<i64>` value. Any other argument is an error ([E0032](../diagnostics/E0032.md)). `s.get(..)` is `Some(s)`, so it is an error ([E0023](../diagnostics/E0023.md)).

## Methods

A string has these methods. `get` takes a range. The others take no argument.

| Method | Result | Meaning |
| --- | --- | --- |
| `s.len()` | `i64` | The number of bytes in `s`, not the number of characters |
| `s.chars()` | `[char]` | The characters of `s`, in order |
| `s.bytes()` | `[u8]` | The UTF-8 bytes of `s`, in order |
| `s.words()` | `[string]` | The words of `s`, in order |
| `s.lines()` | `[string]` | The lines of `s`, in order |
| `s.get(r)` | `string?` | The substring of `s` in the range `r`, or `None` where `s[r]` would stop the program |

`string(cs)` is the reverse of `chars()`. It builds a string from a `[char]` ([Types](types.md#conversions)).

```sisu
fn main() {
    let s = "ab"
    let mut cs = s.chars()
    cs[0] = 'z'
    print(string(cs))                        // zb
    print(s)                                 // ab
    print(string(cs).len())                  // 2
}
```

**Arrays and words**

- {#strings.methods.new-array} `chars()`, `bytes()` and `words()` make a new array each time. A change to the array does not change the string.
- {#strings.methods.word} A *word* is a run of characters that are not white space. White space is any character with the Unicode property `White_Space`, such as a space, a tab, a line break and a no-break space.
- {#strings.methods.no-words} A string that is empty, or only white space, has no words. A word is never empty.
- {#strings.methods.line} `lines()` splits `s` at `\n` or `\r\n` and removes the line ending. A lone `\r` stays inside its line. A final line break does not add an empty last line, and an empty string has no lines.

**Limits**

- {#strings.methods.only-three} A string has no other methods than `to_string`, `eq` and `less`, which come with `Display`, `Eq` and `Ord` ([Display, Eq and Ord](generics.md#display-eq-and-ord)). [E0063](../diagnostics/E0063.md)
- {#strings.methods.char-methods} A `char` has only those three methods. Convert it with `i64(c)` ([Types](types.md#conversions)).
- {#strings.methods.optional} To call `len`, `chars`, `bytes`, `words` or `get` on an optional string, use `?.` ([Optional chaining](operators.md#optional-chaining)).

```sisu
fn main() {
    for w in "  one two\tthree\u{A0}four  ".words() {
        print("[{w}]")
    }
    print("".words().len())                  // 0
    print(" \t ".words().len())              // 0
}
```

```output
[one]
[two]
[three]
[four]
0
0
```

## Text of a value

`print`, `eprint` and an interpolation take a value of any type with a `Display` ([Display, Eq and Ord](generics.md#display-eq-and-ord)). Every copyable type has one. A move-only type has one only when the program writes it ([E0191](../diagnostics/E0191.md)). A `unit` value writes `()`. A `never` value is an error ([E0061](../diagnostics/E0061.md)).

Printing or interpolating an optional directly builds with a warning ([W0015](../diagnostics/W0015.md)), because the text can be `None`. Call `to_string()` to write `None` on purpose with no warning. An optional inside an array, a payload, another optional or a type parameter gets no warning. The table lists the scalar types; [Text of other types](#text-of-other-types) lists the others.

| Type | Text |
| --- | --- |
| `i8`, `i16`, `i32`, `i64`, `u8`, `u16`, `u32`, `u64` | The decimal digits, with a `-` for a negative number |
| `f32`, `f64` | The shortest decimal text that reads back as the same number |
| `bool` | `true` or `false` |
| `char` | The character |
| `string` | The string, as it is |

The text of an `f32` or `f64` has at least one digit after the point, such as `100.0`. A number with an absolute value of 1e16 or more has an exponent instead, such as `1e21`. So has a number whose absolute value is below 1e-4 but not 0, such as `1.5e-7`. The exponent has no `+` sign and no leading zero. The text of the special values is `inf`, `-inf` and `nan`, and `-0.0` keeps its sign.

```sisu
fn main() {
    print(100.0)                             // 100.0
    print(0.1 + 0.2)                         // 0.30000000000000004
    print(0.0001)                            // 0.0001
    print(0.00001)                           // 1e-5
    print(9999999999999998.0)                // 9999999999999998.0
    print(1e16)                              // 1e16
    print(1.5e-7)                            // 1.5e-7
    print(-1.0 / 0.0)                        // -inf
    print(-0.0)                              // -0.0
}
```

### Text of other types

An array of copyable elements prints as `[1, 2]`. A copyable struct prints its name and fields. A copyable enum prints its variant name and payload, without the enum name, with labels shown and strings or characters quoted. A struct or enum can write its own text with `to_string` ([Display, Eq and Ord](generics.md#display-eq-and-ord)).

Every copyable value has a method `to_string()` that gives the same text as a `string`. A move-only type gets no generated `Display` or `to_string()` ([E0191](../diagnostics/E0191.md)). An array or optional of a move-only type gets none either, even when the element type writes `Display`. A width pads that text: `"{sauna:>8}"`.

```sisu
struct Sauna {
    heat: i64
}

enum Shape {
    Dot
    Circle(f64)
    Rect(w: i64, h: i64)
    Name(string)
}

fn main() {
    let sauna = Sauna(heat: 80)
    print([1, 2])                      // [1, 2]
    print(sauna)                       // Sauna(heat: 80)
    print(sauna.heat)                  // 80
    print("{sauna}: {[1, 2]}")         // Sauna(heat: 80): [1, 2]
    print("[{sauna:>18}]")             // [   Sauna(heat: 80)]
    print(sauna.to_string())           // Sauna(heat: 80)
    print(Shape.Dot)                   // Dot
    print(Shape.Circle(2.0))           // Circle(2.0)
    print(Shape.Rect(w: 3, h: 4))      // Rect(w: 3, h: 4)
    print(Shape.Name("a\"b"))          // Name("a\"b")
}
```

## Interpolation

`{expression}` in a non-raw string literal (single-line or multiline) writes the value of the expression as text ([Literals](literals.md#interpolation)). Raw strings (`r"..."`, `r#"..."#`, `r"""..."""`, `r#"""..."""#`) do not interpolate. A `:` after the expression adds a format spec.

```sisu
fn main() {
    let n = 7
    let b: u8 = 200
    let x = 2.5
    let ok = n > 3
    let c = 'ä'
    let s = "sauna"
    print("{n} {b} {x} {ok} {c} {s}")        // 7 200 2.5 true ä sauna
    print("{n + 1} {s + "!"} {n * 2 > 10}")  // 8 sauna! true
}
```

Interpolation does not convert a value: it writes the text of the type that the value has. To write an optional without the warning [W0015](../diagnostics/W0015.md), use `??` or `if let`, or call `to_string()` to write `None` on purpose.

The program calculates each expression once, from left to right, before it builds the text. This is so also when the parts have format specs. The program calls a written `to_string` when it builds the text, after it calculates every part.

```sisu
fn part(n: i64) -> i64 {
    print("part {n}")
    n
}

fn main() {
    print("{part(1)}:{part(2):>3}:{part(3)}")
}
```

```output
part 1
part 2
part 3
1:  2:3
```

## Format specs

A *format spec* sets the width of the text of a part, how it aligns, and how many decimals an `f32` or `f64` has. It follows the expression and a `:`, as in `{x:>8.2}`.

```sisu
fn main() {
    let x = 2.675
    let name = "Väinö"
    print("[{x:>8.2}]")                      // [    2.67]
    print("[{name:<8}]")                     // [Väinö   ]
    print("[{name:^9}]")                     // [  Väinö  ]
    print("[{42:6}]")                        // [    42]
}
```

A spec is `#`, or `[align][width][.precision]`. The next section explains `#`. A spec without `#` needs a width or a precision. The align is optional.

| Part | Form | Meaning |
| --- | --- | --- |
| align | `<`, `>` or `^` | Left, right or centre |
| width | 1 to 1000 | The least width of the text, in characters |
| precision | `.` and 0 to 30 | The number of decimals of an `f32` or `f64` |

**Width and align**

- {#strings.spec.pad} A part that is shorter than its width gets spaces. A part that is longer is not cut.
- {#strings.spec.number-right} Without an align, a number (any integer type, `f32` or `f64`) is on the right, with the spaces on its left.
- {#strings.spec.other-left} Without an align, every other type is on the left, with the spaces on its right.
- {#strings.spec.characters} The width counts characters, not bytes. `ä` and `😀` are each one column.
- {#strings.spec.centre} `^` puts half of the spaces on each side. When the number of spaces is odd, the extra space is on the right.

**Precision**

- {#strings.spec.round-even} A precision rounds half to even from the exact value of the `f32` or `f64`.
- {#strings.spec.no-exponent} A precision never uses an exponent.
- {#strings.spec.precision-zero} A precision of 0 writes no point.
- {#strings.spec.special-no-decimals} `inf`, `-inf` and `nan` have no decimals.

**Errors**

- {#strings.spec.precision-type} A precision on a value that is not a float (`f32` or `f64`) is an error. [E0111](../diagnostics/E0111.md)
- {#strings.spec.limits} A width above 1000, or a precision above 30, is an error. [E0110](../diagnostics/E0110.md)
- {#strings.spec.empty} A spec that is not `#` must hold a width or a precision, and a `.` needs digits. If not, it is an error. [E0108](../diagnostics/E0108.md)
- {#strings.spec.other-parts} Other parts, such as zero padding, a sign, a fill character, a type letter, or a width from a variable, are errors. [E0109](../diagnostics/E0109.md)

**Where a spec starts**

- {#strings.spec.literal-colon} A `:` inside a string or character literal in the expression does not start a spec.

```sisu
fn main() {
    let t = 3.14159
    let big = 1e21
    print("[{t:.2}][{t:.0}][{t:8.3}]")       // [3.14][3][   3.142]
    print("[{2.5:.0}][{0.5:.0}][{1.5:.0}]")   // [2][0][2]
    print("[{big:.1}]")                      // [1000000000000000000000.0]
    print("[{"a:b"}]")                       // [a:b]
}
```

```sisu
fn main() {
    let n = 7
    print("{n:.2}")                          // error[E0111]
}
```

### The `#` flag

`{x:#}` lays a value out on several lines when it does not fit on one line. A value that fits stays on one line. A part that does not fit breaks into one element per line. There is no function for it: `print("{x:#}")` is the one way.

```sisu
enum Expr {
    Num(i64)
    Add(Expr, Expr)
}

fn main() {
    let xs = [1, 2, 3]
    print("{xs:#}")
    print("{7:#}")
    let sum = Expr.Add(Expr.Add(Expr.Num(100000), Expr.Num(200000)), Expr.Num(300000))
    print("{sum}")
    let long = Expr.Add(sum, Expr.Add(sum, Expr.Add(sum, Expr.Num(400000))))
    print("{long:#}")
}
```

```output
[1, 2, 3]
7
Add(Add(Num(100000), Num(200000)), Num(300000))
Add(
    Add(Add(Num(100000), Num(200000)), Num(300000)),
    Add(
        Add(Add(Num(100000), Num(200000)), Num(300000)),
        Add(Add(Add(Num(100000), Num(200000)), Num(300000)), Num(400000))
    )
)
```

**The layout**

- {#strings.flag.column-zero} The layout starts at column 0. Text before the part on its line does not count, so a line can pass 80 columns.
- {#strings.flag.fits} A part is on one line when its text fits in 80 columns.
- {#strings.flag.break} A part that does not fit puts each element on its own line, four spaces further in. Its closing bracket goes on its own line.
- {#strings.flag.nested} Each element is laid out the same way, from the column where it starts in the layout.
- {#strings.flag.to-string} A hand-written `to_string` gives one piece of text that the layout does not break.

**Limits**

- {#strings.flag.alone} `#` does not combine with a width, an alignment or a precision. `{x:#>8}` is an error. [E0109](../diagnostics/E0109.md)
- {#strings.flag.scalars} `#` on any integer type (`i8`, `i16`, `i32`, `i64`, `u8`, `u16`, `u32`, `u64`), `f32`, `f64`, a `bool`, a `char` or a `string` changes nothing.
