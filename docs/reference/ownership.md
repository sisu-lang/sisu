# Ownership and move-only values

A *move-only* value has one owner at a time and cannot be copied. Moving a value transfers ownership to a new place and leaves the old place empty.

```sisu
struct Ticket: NoCopy {
    seat: i64
}

fn use_up(move t: Ticket) -> i64 {
    t.seat
}

fn main() {
    let mut mine = Ticket(seat: 7)
    print(use_up(move mine))           // 7
    mine = Ticket(seat: 8)
    let old = exchange(mut mine, Ticket(seat: 9))
    print(old.seat)                    // 8
    print(mine.seat)                   // 9
}
```

Most types in Sisu behave as copies ([Values and memory](values.md)). Mark a struct with `NoCopy` when copying it would be wrong, such as a handle or a single-use ticket.

## What is move-only

A struct conforms to `NoCopy` to forbid copies: `struct Ticket: NoCopy`. Any struct or enum that holds a move-only field or payload is move-only too.

```sisu
struct Key: NoCopy {
    id: i64
}

enum Vault {
    Locked(Key)
    Empty
}

fn open(move v: Vault) -> i64 {
    match move v {
        Locked(k) => k.id
        Empty => 0
    }
}

fn main() {
    let v = Vault.Locked(Key(id: 42))
    print(open(move v))                // 42
    print(open(Vault.Empty))           // 0
}
```

**Rules**

- `NoCopy` is valid only on a `struct` declaration and as a generic bound on a function, method, struct, enum or `extend`. [E0190](../diagnostics/E0190.md)
- Writing `enum E: NoCopy` is an error: an enum becomes move-only automatically when any variant holds a move-only payload. [E0190](../diagnostics/E0190.md)
- `Option<T>` and `Result<T, E>` can hold move-only values.

```sisu
enum Bad: NoCopy {                     // error[E0190]
    One
}

fn main() {}
```

## Moving a value

Write `move` before a place wherever the program stores or passes on its value. A temporary value, such as `Ticket(seat: 7)`, moves with no `move` keyword.

```sisu
struct Ticket: NoCopy {
    seat: i64
}

fn choose(first: bool, move a: Ticket, move b: Ticket) -> Ticket {
    if first { a } else { b }
}

fn main() {
    let a = Ticket(seat: 1)
    let b = Ticket(seat: 2)
    let picked = choose(true, move a, move b)
    print(picked.seat)                 // 1
}
```

**Rules**

- Write `move` before a place in a `let`, assignment, constructor, array literal, `if` or `match` value branch, `break`, `??` or `match` scrutinee.
- A bare local or `move` parameter is enough in a `return` or as the last expression of a function. This includes the branches of an `if` or a `match` in that position.
- Leaving out `move` on a move-only place in an owning position is an error. [E0183](../diagnostics/E0183.md)
- Writing `move` before a temporary value, such as `xs.push(move Ticket(seat: 1))`, is an error. [E0185](../diagnostics/E0185.md)
- `move` also works on a copyable place, and empties that place too. [E0184](../diagnostics/E0184.md)

```sisu
struct Ticket: NoCopy {
    seat: i64
}

fn main() {
    let a = Ticket(seat: 1)
    let b = a                          // error[E0183]
    print(b.seat)
}
```

```sisu
fn main() {
    let a = 10
    let b = move a
    print(b)
    print(a)                           // error[E0184]
}
```

## Empty places

Moving out of a place leaves it empty on that path. Reading or moving an empty place is an error ([E0184](../diagnostics/E0184.md)).

Assigning a new value to a `let mut` place makes it usable again.

```sisu
struct Ticket: NoCopy {
    seat: i64
}

fn take(move t: Ticket) -> i64 {
    t.seat
}

fn main() {
    let mut t = Ticket(seat: 1)
    print(take(move t))                // 1
    t = Ticket(seat: 2)
    print(take(move t))                // 2
}
```

```sisu
struct Ticket: NoCopy {
    seat: i64
}

fn take(move t: Ticket) -> i64 {
    t.seat
}

fn main() {
    let t = Ticket(seat: 1)
    print(take(move t))
    print(t.seat)                      // error[E0184]
}
```

## Parameters

A parameter or receiver takes values in one of three modes:

| Mode | Declaration | Call site | Effect on caller's place |
| --- | --- | --- | --- |
| Read | `x: T`, `self` | `f(x)`, `x.m()` | Reads without copying or moving |
| Mutate | `mut x: T`, `mut self` | `f(mut x)`, `x.m()` | Modifies in place; must hold a value at exit |
| Consume | `move x: T`, `move self` | `f(move x)`, `x.m()` | Empties the caller's place |

```sisu
struct File: NoCopy {
    name: string

    fn len(self) -> i64 {
        self.name.len()
    }

    fn rename(mut self, next: string) {
        self.name = next
    }

    fn close(move self) -> string {
        self.name
    }
}

fn main() {
    let mut f = File(name: "a.txt")
    print(f.len())                     // 5
    f.rename("notes.txt")
    print(f.close())                   // notes.txt
}
```

**Rules**

- A plain parameter or plain `self` only reads its value. It cannot move its value out. [E0185](../diagnostics/E0185.md)
- A `move self` call consumes its receiver with no `move` keyword at the call site.
- A `mut` parameter or `mut self` may move its value out temporarily, as long as it sets a new value before every return. Leaving it empty on any exit path is an error. [E0186](../diagnostics/E0186.md)
- An interface requirement cannot take `move self`. [E0189](../diagnostics/E0189.md)

```sisu
struct Ticket: NoCopy {
    seat: i64
}

fn consume(move t: Ticket) -> i64 {
    t.seat
}

fn bad(mut t: Ticket) {
    let _ = consume(move t)
}                                      // error[E0186]

fn main() {
    let mut t = Ticket(seat: 1)
    bad(mut t)
}
```

```sisu
interface Closable {
    fn close(move self)                // error[E0189]
}

fn main() {}
```

## Fields and payloads

Moving one field out of a struct leaves the other fields readable. Assigning a new value to the moved field restores the whole struct.

```sisu
struct Ticket: NoCopy {
    seat: i64
}

struct Pair {
    first: Ticket
    second: Ticket
}

fn use_up(move t: Ticket) -> i64 {
    t.seat
}

fn main() {
    let mut p = Pair(first: Ticket(seat: 1), second: Ticket(seat: 2))
    print(use_up(move p.first))        // 1
    print(p.second.seat)               // 2
    p.first = Ticket(seat: 3)
    print(p.first.seat)                // 3
}
```

**Pattern matching and read bindings**

- `match move e` consumes `e` and lets each arm move its payload out.
- Without `move`, pattern bindings in `match`, `if let`, `while let` and `let ... else` only read their value. Moving a read binding is an error. [E0185](../diagnostics/E0185.md)
- A read binding from `for`, `if let`, `while let`, `let ... else` or `match` holds its root place while its block runs. On a move-only value or an array of move-only values, a conflicting write, `mut` argument or `move` on that root is an error. [E0188](../diagnostics/E0188.md)
- For an array of copyable values such as `[i64]`, `for x in xs` iterates over the old value and allows writes to `xs` in the body ([for](statements.md#for)).
- A `?.` path cannot move. [E0185](../diagnostics/E0185.md)

```sisu
struct Ticket: NoCopy {
    seat: i64
}

fn main() {
    let mut xs = [Ticket(seat: 1)]
    for x in xs {
        xs.push(Ticket(seat: 2))       // error[E0188]
        print(x.seat)
    }
}
```

## Arrays

An array `[T]` can hold move-only elements. Operations that read or move elements work; operations that copy elements are errors.

```sisu
struct Ticket: NoCopy {
    seat: i64
}

fn main() {
    let mut xs = [Ticket(seat: 1)]
    xs.push(Ticket(seat: 2))
    print(xs.len())                    // 2
    print(xs.is_empty())               // false
    print(xs[0].seat)                  // 1
    for t in xs {
        print(t.seat)
    }
    if let last = xs.pop() {
        print(last.seat)
    }
}
```

```output
2
false
1
1
2
2
```

**Rules**

- `len`, `is_empty`, `push`, `pop`, index reads (`xs[i].field`) and `for` loops work on arrays of move-only values.
- Moving an element directly with `move xs[0]` is an error. Use `pop()` or `exchange` instead. [E0185](../diagnostics/E0185.md)
- `first`, `last`, `get`, `contains`, filled arrays (`[x; n]`) and range slices (`xs[a..b]`) need a copy and are errors. [E0187](../diagnostics/E0187.md)
- `print(xs)` and `xs == ys` are errors for an array of move-only values, even when the element type writes `Display` and `Eq`. [E0191](../diagnostics/E0191.md) [E0159](../diagnostics/E0159.md)

```sisu
struct Ticket: NoCopy {
    seat: i64
}

fn main() {
    let xs = [Ticket(seat: 1)]
    let t = move xs[0]                 // error[E0185]
    print(t.seat)
}
```

## Generic code

A plain type parameter `<T>` requires a copyable type. Passing a move-only type to a plain `<T>` is an error ([E0187](../diagnostics/E0187.md)). Write `<T: NoCopy>` to accept both copyable and move-only types.

```sisu
struct Ticket: NoCopy {
    seat: i64
}

fn pass<T: NoCopy>(move x: T) -> T {
    x
}

fn main() {
    let t = pass(Ticket(seat: 5))
    print(t.seat)                      // 5
    print(pass(42))                    // 42
}
```

**Rules**

- A move-only value cannot enter an `any I` box or a `dbg(...)` call, even with a written `Display`. [E0187](../diagnostics/E0187.md)
- A move-only value can cross an `any I` call as a plain, `mut` or `move` parameter.
- Move-only structs and enums get no generated `Display` or `Eq`. Printing one without a written `Display` is [E0191](../diagnostics/E0191.md). Comparing one with `==` without a written `Eq` is [E0159](../diagnostics/E0159.md).
- An optional `T?` of a move-only type has no generated `Display` or `Eq`, even when `T` writes them ([Display, Eq and Ord](generics.md#display-eq-and-ord)).

```sisu
struct Ticket: NoCopy {
    seat: i64
}

fn main() {
    let t = Ticket(seat: 5)
    print(t)                           // error[E0191]
}
```

## exchange

`fn exchange<T: NoCopy>(mut place: T, move with: T) -> T` stores `with` in `place` and returns the old value. It works on variables, struct fields and array elements, without leaving `place` empty.

```sisu
struct Ticket: NoCopy {
    seat: i64
}

fn main() {
    let mut xs = [Ticket(seat: 1), Ticket(seat: 2)]
    let old = exchange(mut xs[0], Ticket(seat: 9))
    print(old.seat)                    // 1
    print(xs[0].seat)                  // 9
}
```

Both arguments are positional: writing a label such as `with:` is an error ([E0055](../diagnostics/E0055.md)).

## Summary of diagnostics

| Code | Meaning |
| --- | --- |
| [E0183](../diagnostics/E0183.md) | Move-only place used in an owning position without `move` |
| [E0184](../diagnostics/E0184.md) | Use of a place that may be empty after a `move` |
| [E0185](../diagnostics/E0185.md) | `move` on a temporary, plain parameter, plain `self`, read binding, array element or `?.` path |
| [E0186](../diagnostics/E0186.md) | `mut` parameter or `mut self` may be empty on an exit path |
| [E0187](../diagnostics/E0187.md) | Move-only value or type in a position that needs a copy (`<T>`, `[x; n]`, slices, `any I`, `dbg`, `first`/`last`/`get`/`contains`) |
| [E0188](../diagnostics/E0188.md) | Overlapping access while a read binding or plain argument holds a place |
| [E0189](../diagnostics/E0189.md) | `move self` in an interface requirement |
| [E0190](../diagnostics/E0190.md) | `NoCopy` in a position that cannot take it (such as `enum E: NoCopy`) |
| [E0191](../diagnostics/E0191.md) | Move-only type, array or optional printed without a `Display` |
