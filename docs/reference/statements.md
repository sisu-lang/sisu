# Statements

A *statement* is one step of a block: a declaration, an assignment, a loop, a jump or an expression. The statements of a block run in order, one after the other.

```sisu
fn main() {
    let names = ["Aino", "Eero", "Ilona"]
    let mut total = 0
    for name in names {
        total += name.len()
    }
    print(total)                 // 13
}
```

A line break ends a statement, and a `;` separates two statements on one line ([Lexical structure](lexical.md#line-breaks)). An expression can also stand as a statement ([Expressions](expressions.md#expressions-as-statements)).

## let

`let` declares a *binding*: a name for a value. The binding cannot change. The name is in scope from the statement after the `let` to the end of its block.

```sisu
fn main() {
    let width = 6
    let height: i64 = 7
    print(width * height)        // 42
}
```

**Rules**

- A `let` always has a value. Without a type name, the binding gets the type of its value.
- When the value leaves a part open, such as `None`, `[]`, or an integer literal, later uses settle it ([Types](types.md#type-names)).
- An integer literal at a `let` without a type name stays an integer. A later use can settle it to any integer type, never an `f32` or `f64`.
- A float literal at a `let` without a type name stays a float. A later use can settle it to `f32` or `f64`.
- With a type name, the value must have that type. [E0032](../diagnostics/E0032.md)
- When the type name is a `T?`, a `T` value becomes a `T?` ([Types](types.md#optionals)).
- The value must be an expression that has a value. [Expressions](expressions.md#expressions-as-statements) lists the expressions without one. [E0043](../diagnostics/E0043.md)
- The value cannot read the name that the `let` declares. That name starts after the `let`. [E0033](../diagnostics/E0033.md)
- An assignment to a binding of a `let` is an error. To change it, declare it with `let mut`. [E0001](../diagnostics/E0001.md)

```sisu
fn main() {
    let count = 1
    count = 2                    // error[E0001]
}
```

### let mut

`let mut` declares a binding that an assignment can change.

```sisu
fn main() {
    let mut count = 0
    count = count + 1
    count += 1
    print(count)                 // 2
}
```

A `let mut` binding must change somewhere in its scope. When no assignment changes it or one of its elements, the program builds with a warning ([W0002](../diagnostics/W0002.md)).

A binding in live code that no expression reads builds with a warning ([W0014](../diagnostics/W0014.md)). For a `let mut` that nothing reads, this warning takes the place of W0002. A name that starts with `_` gets no warning.

A `let mut` that copies a place, such as `let mut a = accounts[0]`, builds with a warning ([W0016](../diagnostics/W0016.md)) when nothing reads it. This holds when each use is a write to a part of it, such as `a.balance += 100`. The writes change the copy and not the place. A write of the whole copy, `a = e`, gives the warning W0014 instead.

### let _

`let _ = value` calculates the value and then drops it. It declares no binding. Use it to drop a value on purpose, with no warning ([W0004](../diagnostics/W0004.md)).

```sisu
fn tell(n: i64) -> i64 {
    print("told {n}")
    return n
}

fn main() {
    let _ = tell(3)              // told 3
}
```

**Rules**

- `_` is not a name, so `let mut _` is an error. [E0078](../diagnostics/E0078.md)
- `_` is not a value. Reading it, or an assignment `_ = value`, is an error. [E0079](../diagnostics/E0079.md)
- As for any `let`, the value must be an expression that has a value. [E0043](../diagnostics/E0043.md)

### Shadowing

A `let` can take the name of a binding or a constant that is already in scope. The new binding hides the old one until the end of its block. It can have a different type.

```sisu
fn main() {
    let n = 5
    let n = n * 2
    print(n)                     // 10
    if n > 5 {
        let n = "large"
        print(n)                 // large
    }
    print(n)                     // 10
}
```

A binding can also take the name of a function, such as `print`, or of a struct. In a call, the innermost binding hides the function or the struct.

```sisu
const LIMIT = 3

fn main() {
    print(LIMIT)
    let LIMIT = 4
    let print = LIMIT * 2
    print(print)                 // error[E0052]
}
```

**How shadowing works**

- The value of the new `let` reads the old binding, because the new name starts after the `let`.
- A `let` can shadow a parameter.
- A `let mut` must change before a later `let` in the same block shadows it. [W0002](../diagnostics/W0002.md)
- Each pass of a loop body runs its `let`s again, so each pass gets new bindings.

**Names that a binding cannot take**

- No binding or parameter can take the name `Option`, `Result`, `Some`, `Ok` or `Err`. `None` is a keyword. [E0026](../diagnostics/E0026.md)
- No binding or parameter can take the name of an enum, or of a type alias of an enum or optional type. [E0116](../diagnostics/E0116.md)

## let ... else

`let pattern = value else { ... }` binds the names of a pattern that can fail to match. When the pattern accepts the value, the names are in scope from the next statement to the end of the block. When it does not, the `else` block runs. That block must not finish: it leaves the function, the pass or the loop, or it ends the program.

```sisu
enum Shape {
    Circle(f64)
    Rect(f64, f64)
}

fn area(s: Shape) -> f64 {
    let Circle(r) = s else { return 0.0 }
    r * r
}

fn main() {
    print(area(Shape.Circle(2.0)))      // 4.0
    print(area(Shape.Rect(1.0, 1.0)))   // 0.0
}
```

**The pattern**

- The value is an optional or an enum, and the pattern is one that `if let` takes ([Patterns](enums.md#patterns), [`if let` and `while let`](enums.md#if-let-and-while-let)). [E0051](../diagnostics/E0051.md)
- On an optional, a plain name binds the value inside: `let v = o else { return }`.
- A pattern that accepts every value is an error. Use `match`, or a plain `let` for a name or `_`. On a result, write `Ok(x)` rather than a plain `let`. [E0131](../diagnostics/E0131.md)
- A `let` whose pattern is not a single name or `_` needs an `else` block. When the pattern always matches, the help says "use `match`". [E0174](../diagnostics/E0174.md)
- `let mut name = value else { ... }` makes a binding that can change. `mut` is allowed only before a single name. Before any other pattern, it is an error. [E0011](../diagnostics/E0011.md)
- A `let ... else` takes no type annotation: the value's type gives the names their types. [E0011](../diagnostics/E0011.md)

**The `else` block**

- The block must not finish. It ends, for example, in `fail`, `return`, `break`, `continue`, a call of `panic`, `todo`, or an `if` or a `match` whose branches do not finish. Any expression that does not finish is enough ([Reachability](#reachability)).
- A block that can reach its end is an error. [E0172](../diagnostics/E0172.md)
- A `break` or a `continue` in the `else` block acts on the loops around the statement, with their loop labels ([break and continue](#break-and-continue), [Loop labels](#loop-labels)).

**Names and the value**

- The names of the pattern are not in scope in the `else` block. [E0033](../diagnostics/E0033.md)
- A name that the pattern binds and that nothing reads builds with a warning. [W0014](../diagnostics/W0014.md)
- The value cannot end in `}`, because an `else` after a `}` reads as part of the expression that the `}` closes. Put the value in parentheses. [E0173](../diagnostics/E0173.md)

```sisu
fn main() {
    let o: i64? = Some(1)
    let Some(v) = match o { _ => o } else { return }  // error[E0173]
    print(v)
}
```

A loop body can use a `let ... else` to skip a pass:

```sisu
fn main() {
    for o in [Some(1), None, Some(3)] {
        let v = o else { continue }
        print(v)
    }
}
```

```output
1
3
```

### let ... else and ?? return

`let v = o else { return 0 }` and `let v = o ?? return 0` do the same job ([Default values](operators.md#default-values)). Use `??` when the value is an optional, the pattern is a plain name, and the exit is one line. Use `let ... else` when the pattern is a variant or has alternatives, or when the `else` block has more than one statement.

```sisu
fn double(o: i64?) -> i64 {
    let n = o ?? return 0
    n * 2
}

fn describe(o: i64?) -> i64 {
    let n = o else {
        print("nothing")
        return 0
    }
    n * 2
}

fn main() {
    print(double(Some(4)))
    print(describe(None))
}
```

```output
8
nothing
0
```

## Assignment

An assignment `place = value` stores a value in a place. These are the places:

- a binding of a `let mut`, or a `mut` parameter ([`mut` parameters](functions.md#mut-parameters))
- a field of a struct in one of these places, such as `p.x` or `t.leader.name` ([Structs](structs.md#what-can-change))
- an element of an array in one of these places, such as `xs[i]` or `grid[i][j]` ([Arrays](arrays.md#indexes))

An element of an array or a field of a struct that a call returns is not a place, because values are copied: `q()[0] = 2` is an error ([E0021](../diagnostics/E0021.md)).

```sisu
struct Counter {
    hits: i64
}

fn main() {
    let mut xs = [1, 2, 3]
    xs[0] = 10
    let mut c = Counter(hits: 0)
    c.hits = 5
    print(xs[0] + c.hits)        // 15
}
```

**The value**

- The value must have the type of the place. Where the place is a `T?`, a `T` becomes a `T?`. [E0032](../diagnostics/E0032.md)
- As for a `let`, the value must be an expression that has a value. So `x = panic("stop")` is an error. [E0043](../diagnostics/E0043.md)

**The place**

- A binding without `mut`, such as one of a `let` or a `for`, cannot change. Neither can a plain parameter or a constant. [E0001](../diagnostics/E0001.md)
- A place can go through `?.` ([Optional chaining](operators.md#optional-chaining)). On a temporary value, `f()?.n = 1` is an error. [E0021](../diagnostics/E0021.md)
- An expression that is not a place, such as `a + 1`, is an error. [E0021](../diagnostics/E0021.md)
- A function is not a place. [E0074](../diagnostics/E0074.md)
- An assignment is a statement. It has no value, so it cannot be part of an expression, and `a = b = 1` is an error.

The program calculates the place first, then the value. It checks an index against the length of the array after it calculates the value.

```sisu panics
fn tell(n: i64) -> i64 {
    print("value {n}")
    return n
}

fn main() {
    let mut xs = [0, 0]
    xs[5] = tell(3)              // value 3
    print(xs[0])
}
```

```stderr
sisu: panic at example.sisu:8:8: index 5 out of bounds for length 2
```

When the index of an element changes the place, the program writes into the new value of the struct.

```sisu
struct P {
    xs: [i64]
}

struct C {
    p: P
}

fn main() {
    let mut c = C(p: P(xs: [1]))
    c.p.xs[{ c.p = P(xs: [9]); 0 }] = 5
    print(c.p.xs[0])             // 5
}
```

### Compound assignment

A *compound assignment* `place op= value` is `place = place op value`. The operators are `+=`, `-=`, `*=`, `/=`, `%=`, `&=`, `|=`, `^=`, `<<=` and `>>=`.

```sisu
fn main() {
    let mut n = 10
    n += 5
    n *= 2
    n %= 7
    print(n)                     // 2
    let mut bits = 13
    bits &= 6
    bits |= 1
    bits ^= 3
    bits <<= 2
    bits >>= 1
    print(bits)                  // 12
    let mut text = "sau"
    text += "na"
    print(text)                  // sauna
}
```

**How it runs**

- Arithmetic operators follow the rules of [arithmetic](operators.md#arithmetic). `+=` on a `string` joins two strings.
- Bitwise operators follow the rules of [bitwise operators](operators.md#bitwise-operators). The right operand of `<<=` and `>>=` is always `i64`.
- The program calculates the place once. So in `xs[next()] += 1`, `next` runs once.
- On a `?.` place, the right operand runs only when every `?.` step holds a value.
- It reads the place before it calculates the value. So an index that is out of bounds panics before the value is calculated.
- An integer overflow, a division by zero, or a shift out of range stops the program with a panic ([Operators](operators.md#overflow)). For `<<=` and `>>=`, the panic location is the start of the place.

**Errors**

- An optional place gives [E0032](../diagnostics/E0032.md) for arithmetic compound assignments and [E0159](../diagnostics/E0159.md) for bitwise compound assignments.
- A compound assignment to a `char` is an error, because arithmetic does not apply to a `char`. [E0094](../diagnostics/E0094.md)
- A bitwise compound assignment on a non-integer type is an error. [E0159](../diagnostics/E0159.md)

```sisu
fn main() {
    let mut letter = 'a'
    letter += 1                  // error[E0094]
}
```

## Constants

A `const` declares a constant: a name for a value that `sisu` calculates when the program builds. A constant is declared at the top level, next to the functions.

```sisu
const WIDTH = 6
const HEIGHT: i64 = 7
const AREA = WIDTH * HEIGHT
const GREETING = "Hello, " + "sauna"

fn main() {
    print(AREA)                  // 42
    print(GREETING)              // Hello, sauna
}
```

**The type and the value**

- The type of a constant is any integer type, `f32`, `f64`, `bool`, `char` or `string`. [E0085](../diagnostics/E0085.md)
- The value can use literals, operators, conversions returning a plain type, the [constants of number types](types.md#constants-of-number-types) and the constants above it. [E0086](../diagnostics/E0086.md)
- A call, a binding, an array, an `if`, a block or an interpolation in the value is an error. This applies also to a side of `&&` or `||` that the program would skip. [E0086](../diagnostics/E0086.md)
- A constant can use only the constants that are declared above it, and not itself. [E0087](../diagnostics/E0087.md)
- A value that would panic, such as an integer overflow, is an error when the program builds ([Operators](operators.md#arithmetic-in-a-constant)).
- A conversion that can fail is an error in the value. [E0100](../diagnostics/E0100.md)

**Where a constant is used**

- A function can use a constant that is declared below it.
- A constant cannot change. [E0001](../diagnostics/E0001.md)
- A `const` in a function is an error. Use `let` there. [E0084](../diagnostics/E0084.md)

**Names**

- Functions, structs, enums, interfaces, type aliases and constants share one set of names. [E0034](../diagnostics/E0034.md)
- A constant cannot take the name of a built-in type, or `Option`, `Result`, `Some`, `Ok` or `Err`. [E0026](../diagnostics/E0026.md)
- A constant cannot take the name of a built-in function, such as `print` or `dbg`. [E0034](../diagnostics/E0034.md)
- A constant cannot be named `_`. [E0080](../diagnostics/E0080.md)
- The section [Files](errors.md#files) is in development. It changes the rule for the names of built-in functions.

```sisu
const TOTAL = PART + 1           // error[E0087]
const PART = 2

fn main() {
    print(TOTAL)
}
```

## while

A `while` loop runs its body again and again while its condition is `true`. The program tests the condition before each pass, also before the first.

```sisu
fn main() {
    let mut n = 1
    while n < 100 {
        n *= 3
    }
    print(n)                     // 243
}
```

A `while let` loop tests a pattern in place of a condition ([Enums and patterns](enums.md#if-let-and-while-let)). A `while` header can also chain `let` clauses and `bool` expressions with `&&`, with the same rules as [`if` `let`-chains](expressions.md#let-chains).

```sisu
fn next(mut i: i64) -> i64? {
    if i >= 4 {
        return None
    }
    let out = i
    i += 1
    out
}

fn main() {
    let mut i = 0
    while let x = next(mut i) && x < 2 {
        print(x)
    }
}
```

```output
0
1
```

**Rules**

- The condition must be a `bool`. [E0032](../diagnostics/E0032.md)
- A `while` has no value. A `break` that ends a `while` cannot have a value. [E0141](../diagnostics/E0141.md)
- A `while` can warn when its condition reads locals that the loop does not change. The diagnostic page tells when it warns. [W0011](../diagnostics/W0011.md)
- When W0011 warns about a `let mut` that never changes, W0002 does not warn about it. [W0011](../diagnostics/W0011.md) [W0002](../diagnostics/W0002.md)
- A `while` with the condition `true` builds with a warning. Write `loop` for an endless loop. [W0009](../diagnostics/W0009.md)

```sisu
fn main() {
    let mut n = 0
    while true {                 // warning[W0009]
        n += 1
        if n == 3 {
            break
        }
    }
    print(n)                     // 3
}
```

```sisu no-run
fn main() {
    let mut i = 0
    let n = 3
    while i < n {                // warning[W0011]
        print(i)
    }
}
```

## for

A `for` loop runs its body once for each element of an [array](arrays.md), or for each integer of a range. On each pass, its name holds the next element.

```sisu
fn main() {
    for name in ["Aino", "Eero"] {
        print(name)
    }
    for i in 0..3 {
        print(i)
    }
    for i in 1..=2 {
        print(i * 10)
    }
}
```

```output
Aino
Eero
0
1
2
10
20
```

A *range* `start..end` holds the integers from `start` up to `end`, without `end`. A range `start..=end` holds `end` too.

**The source**

- The source of a `for` is an array, a range, a value that conforms to `Iterable`, or a move-only `Iterator`. [E0035](../diagnostics/E0035.md)
- An optional array must be unwrapped first. [E0062](../diagnostics/E0062.md)
- A full range `start..end` or `start..=end` is a value of type `Range<i64>` ([Range](types.md#range)). A partial range (`a..`, `..b`, `..=b`) is valid only as a [range index](arrays.md#range-indexes) or the argument of a [string's `get`](strings.md#substrings). [E0023](../diagnostics/E0023.md)
- `for i in 0.. { }` is an error because `for` needs both bounds. [E0023](../diagnostics/E0023.md)

**The range**

- The two ends of a range are `i64`. [E0032](../diagnostics/E0032.md)
- When `start` is not less than `end`, `start..end` is empty. When `start` is more than `end`, `start..=end` is empty.
- `start..=end` also works when `end` is the largest `i64`.
- For a range, the program calculates `start`, then `end`.

**The loop**

- The program calculates the source once, before the first pass.
- The loop visits the elements that the array has when the loop starts. A change to the array in the body does not change them.
- The name is a binding without `mut`, so an assignment to it is an error. Its scope is the body. [E0001](../diagnostics/E0001.md)
- `for _ in` runs the body and binds no name.
- A `for` has no value. A `break` that ends a `for` cannot have a value. [E0141](../diagnostics/E0141.md)

```sisu
fn main() {
    let mut xs = [1, 2, 3]
    for x in xs {
        xs[0] = 100
        print(x)
    }
    let mut n = 0
    for _ in 0..n + 2 {
        n += 1
    }
    print(xs[0] + n)
}
```

```output
1
2
3
102
```

### Loops over iterables

A `for` loop also takes a value that conforms to `Iterable` or a move-only `Iterator` ([Iterators](closures.md#iterators)). A full range is a `Range<i64>` value, so a binding can hold it.

```sisu
struct Once: NoCopy, Iterator {
    type Item = i64
    value: i64
    done: bool

    fn next(mut self) -> i64? {
        if self.done {
            return None
        }
        self.done = true
        self.value
    }
}

fn main() {
    let r = 0..3
    for i in r {
        print(i)
    }
    for x in [10, 20].iter() {
        print(x)
    }
    for x in Once(value: 7, done: false) {
        print(x)
    }
    let once = Once(value: 8, done: false)
    for x in move once {
        print(x)
    }
}
```

```output
0
1
2
10
20
7
8
```

A copyable iterator is copied when `for` starts, so a second loop starts again. A move-only iterator variable needs `move` in `for x in move it`. Lazy and eager iterator methods such as `map`, `filter` and `count` work on any iterable ([Iterator methods](closures.md#iterator-methods)).

## loop

A `loop` runs its body again and again, until a `break` ends it. A `loop` is also an expression: a `break` with a value gives the loop that value ([Expressions](expressions.md#loop)).

```sisu
fn main() {
    let mut n = 0
    loop {
        n += 1
        if n == 3 {
            break
        }
    }
    print(n)                     // 3
}
```

A `loop` that no `break` ends runs again and again. Only a `return`, a panic, or a jump to a loop around it can leave it. Only a `break` that ends the `loop` gives it a value.

```sisu no-run
fn main() {
    loop {
        print("again")
    }
}
```

## break and continue

`break` ends the loop around it. `continue` ends the current pass, and the loop goes on with its next pass. In a `while`, the next pass tests the condition first.

```sisu
fn main() {
    for i in 0..10 {
        if i % 2 == 0 {
            continue
        }
        if i > 6 {
            break
        }
        print(i)
    }
}
```

```output
1
3
5
```

**Rules**

- Without a loop label, `break` and `continue` act on the innermost loop around them.
- `break` and `continue` outside a loop are an error. They never leave a function. [E0038](../diagnostics/E0038.md)
- The header of a loop is the condition of a `while` or the source of a `for`. A jump in the header cannot act on that loop or on a loop around it. [E0082](../diagnostics/E0082.md)
- A loop inside a header has a body of its own, and its jumps can act on it.
- Only a `break` that ends a `loop` can have a value. `continue` never has a value. [E0141](../diagnostics/E0141.md)

## Loop labels

A *loop label* is a name and a `:` before a loop. `break name` and `continue name` act on the loop with that label, also from an inner loop.

```sisu
fn main() {
    rows: for row in 0..3 {
        for col in 0..3 {
            if col > row {
                continue rows
            }
            if row == 2 {
                break rows
            }
            print("{row} {col}")
        }
    }
}
```

```output
0 0
1 0
1 1
```

**Rules**

- A loop label can be before `loop`, `while` or `for`, and on a line of its own.
- A loop label before an `if`, a `match` or a block is an error. So is the loop label `_`. [E0145](../diagnostics/E0145.md)
- A loop cannot take the loop label of a loop around it. Two loops one after the other can have the same loop label. [E0143](../diagnostics/E0143.md)
- At a jump that names a loop label, no binding, function, constant, struct, enum or built-in type in scope can have that name. [E0142](../diagnostics/E0142.md)
- A `continue` that names no loop label around it is an error. [E0144](../diagnostics/E0144.md)
- A loop label that no `break` or `continue` names builds with a warning. [W0008](../diagnostics/W0008.md)

After `break`, a name is a loop label when a loop around the `break` has that loop label. Then the rest of the statement is the value. Otherwise, the name starts the value.

After a loop label, the value cannot start with a token that only continues an expression, such as `+` or `.`. A `(` or `[` right after the loop label needs a space before it, as in `break outer (x)` ([E0142](../diagnostics/E0142.md)).

```sisu
fn main() {
    let a = outer: loop {
        break outer -1
    }
    let outer = 10
    let b = loop {
        break outer -1
    }
    print(a)                     // -1
    print(b)                     // 9
}
```

## return

`return value` ends the function and gives its value to the caller. `return` alone ends a function that returns `unit`. A `return` leaves all the loops around it.

```sisu
fn find(xs: [i64], wanted: i64) -> i64 {
    for i in 0..xs.len() {
        if xs[i] == wanted {
            return i
        }
    }
    return -1
}

fn main() {
    print(find([4, 8, 15], 8))   // 1
    print(find([4, 8, 15], 9))   // -1
}
```

**Rules**

- In a function whose return type is not `unit` or `unit | E`, each `return` needs a value. A bare `return` in a `unit | E` function returns `Ok(())`. [E0036](../diagnostics/E0036.md)
- The value of a `return` must have the return type. Where the type is a `T?`, a `T` becomes a `T?`. [E0032](../diagnostics/E0032.md)
- In a function that returns `unit`, `return` stands alone or returns a `unit` value. [E0037](../diagnostics/E0037.md)
- The value must be an expression that has a value, so `return panic("stop")` is an error. [E0043](../diagnostics/E0043.md)
- A `return` from the first call of `main` ends the program. Another call of `main` returns to its caller ([Functions](functions.md#main)).

## Reachability

Some statements never finish, so the code after them cannot run. A statement never finishes when its type is `never`, and [Types](types.md#never) lists these expressions. These are the statements of the type `never`:

- `fail`, `return`, `break` and `continue`
- an expression of the type `never`, such as a call of `panic` or `todo` ([Functions](functions.md#panic)), or a `loop` that no `break` ends
- a `while` whose condition is the literal `true`, with no `break` that ends it

A block with such a statement never finishes either. A statement after it cannot run, and the program builds with a warning at the first one ([W0001](../diagnostics/W0001.md)).

```sisu
fn main() {
    print(1)                     // 1
    return
    print(2)                     // warning[W0001]
}
```

### The end of a function

A function with a return type must not reach the end of its body without a value. Each path through the body must end in a value or in a statement that never finishes. A `unit | E` body may reach its end without a value (returning `Ok(())`), while `unit?` and other return types cannot ([E0031](../diagnostics/E0031.md)).

```sisu
fn first_even(xs: [i64]) -> i64 {
    for x in xs {
        if x % 2 == 0 {
            return x
        }
    }
}                                // error[E0031]

fn main() {
    print(first_even([3, 8]))
}
```

**What can always finish**

- A `for`, and a `while` with a condition that is not `true`, can always finish. This applies also when its body always returns.
- An `if` without an `else` can always finish.
- A function without a return type can reach the end of its body. Then it returns to its caller.

**What never finishes**

- The literal `true` is the only condition that makes a `while` never finish, also in parentheses. `while 1 == 1` and a constant that is `true` can finish.
- A `break` in an inner loop ends only that loop, so it does not end the outer `loop` or `while true`. A `break` with the outer loop's label does.
- Each `break` counts, also one that cannot run, such as a `break` after a `return`.

```sisu
fn first_even(xs: [i64]) -> i64 {
    let mut i = 0
    loop {
        if xs[i] % 2 == 0 {
            return xs[i]
        }
        i += 1
    }
}

fn main() {
    print(first_even([3, 8, 5]))     // 8
}
```
