# Structs

A *struct* is a type whose values hold fields. A struct value is a copy: a binding, an argument, a field and an element each hold a copy of the value.

```sisu
struct Point {
    x: i64
    y: i64

    fn dist2(self) -> i64 {
        self.x * self.x + self.y * self.y
    }
}

fn main() {
    let mut p = Point(x: 1, y: 2)
    print(p)                        // Point(x: 1, y: 2)
    p.x = 4
    print(p.dist2())                // 20
    print(p == Point(x: 4, y: 2))   // true
}
```

A struct has no identity: two structs with the same fields are the same value.

## Declarations

A struct declaration is `struct`, the name, and a body in `{` and `}`. The body holds the fields and the methods of the struct, in any order.

```sisu
struct Pair {
    first: i64
    second: i64

    fn sum(self) -> i64 {
        return self.first + self.second
    }
}

struct Rock {}

fn main() {
    print(Pair(first: 3, second: 4).sum())   // 7
    print(Rock())                             // Rock()
}
```

**Fields**

- A field is `name: Type`. A field of a struct has no `mut`, because the root of a write decides what can change (see below). [E0175](../diagnostics/E0175.md)
- A line break separates two fields. A `;` can separate them too. `struct A { v: i64 }` is valid.
- A `,` between two fields is an error. [E0015](../diagnostics/E0015.md)
- Two fields, two methods, or a field and a method of one struct cannot have the same name. [E0034](../diagnostics/E0034.md)
- A struct can have no fields. `Rock()` builds the struct `Rock`.

```sisu
struct Cell {
    mut n: i64         // error[E0175]
}

fn main() {
    print(Cell(n: 1).n)
}
```

**The struct**

- A struct is declared at the top level. Its name follows the rules of a function name ([Functions](functions.md#declarations)).
- A struct can have type parameters after its name, such as `struct Pair<T>`. It can list the interfaces that it conforms to after a `:`, and a type parameter can have a bound ([Generics](generics.md)). These work as they do for an [enum](enums.md#declarations).
- A struct is not a pattern. `match`, `if let` and `while let` do not take a struct apart. [E0124](../diagnostics/E0124.md) [E0051](../diagnostics/E0051.md)
- A struct can carry [`@deprecated`](attributes.md#deprecated) above its declaration. Its methods can carry `@inline`, `@noinline` or `@deprecated`. Its fields take no attribute.

## Constructors

A constructor is the name of the struct and a list of labeled values in `(` and `)`. It has every label, in the order of the declaration.

```sisu
struct Person {
    name: string
    age: i64
}

fn main() {
    let ilse = Person(name: "Ilse", age: 30)
    print(ilse.name)         // Ilse
    print(ilse.age)          // 30
}
```

- A missing field is an error. [E0056](../diagnostics/E0056.md)
- An extra argument is an error. [E0064](../diagnostics/E0064.md)
- A missing label is an error. [E0065](../diagnostics/E0065.md)
- Fields out of order are an error. [E0066](../diagnostics/E0066.md)

## Copies

Binding, passing, storing and returning a struct is a copy. The copy and the original do not change together.

```sisu
struct Team {
    size: i64
    names: [string]
}

fn main() {
    let a = Team(size: 1, names: ["Ilse"])
    let mut b = a
    b.size += 1
    b.names.push("Aino")
    print(a.size)            // 1
    print(b.size)            // 2
    print(a.names.len())     // 1
    print(b.names.len())     // 2
}
```

An array in a field is shared until the first write, as every array is ([Arrays](arrays.md#when-an-array-is-copied)). A write to `b.names` copies the array first, so `a.names` keeps its elements.

## What can change

A write needs a root that can change. The roots that can change are a `let mut`, a `mut` parameter and `mut self`. The write can have any depth: a field, a field of a field, an element of an array in a field.

```sisu
struct Person {
    name: string
}

struct Team {
    leader: Person
    size: i64
}

fn main() {
    let t = Team(leader: Person(name: "Ilse"), size: 1)
    let mut u = t
    u.leader.name = "Aino"
    print(t.leader.name)     // Ilse
    print(u.leader.name)     // Aino
    print(t.size)            // 1
}
```

These are never roots that can change: a `let`, a plain parameter and a plain `self`. A write through one of them is an error. [E0001](../diagnostics/E0001.md)

```sisu
struct Person {
    name: string
}

struct Team {
    leader: Person
}

fn main() {
    let t = Team(leader: Person(name: "Ilse"))
    t.leader.name = "Aino"   // error[E0001]
}
```

- A `mut` argument is a place with a root that can change, as a write is. On any other place, it is an error. [E0169](../diagnostics/E0169.md)
- The receiver of a call of a method that takes `mut self` is a place with a root that can change, as a `mut` argument is. [E0001](../diagnostics/E0001.md)
- A write that stays inside a value that is only a temporary is an error, as `g()[0] = 3` is: nothing could read the change. [E0021](../diagnostics/E0021.md)
- A write through a struct goes into the value that the struct has when the write occurs. So when an index replaces the struct, the write goes into the new value ([Assignment](statements.md#assignment)).

```sisu
struct Cell {
    n: i64
}

fn bump(mut c: Cell) {
    c.n += 1
}

fn main() {
    let mut a = Cell(n: 1)
    bump(mut a)
    print(a.n)               // 2
}
```

## Equality and text

`==` and `!=` work on a struct when each of its fields has them. An `any` field has no `==`. [E0159](../diagnostics/E0159.md) `print`, an interpolation and `to_string()` work on a struct too. On a struct with a field named `to_string`, a direct `.to_string()` call names the field ([E0058](../diagnostics/E0058.md)) unless a conformance writes `to_string`. `print`, an interpolation, a `Display` bound and `any Display` still use the generated text. The text shows each field with its label.

```sisu
struct Point {
    x: i64
    y: i64
}

fn main() {
    let a = Point(x: 1, y: 2)
    print(a)                          // Point(x: 1, y: 2)
    print(a == Point(x: 1, y: 2))     // true
    print(a != Point(x: 1, y: 3))     // true
    print("{a}")                      // Point(x: 1, y: 2)
}
```

A struct with no fields prints as `Rock()`. A written `Eq` or `Display` replaces the generated one ([Interfaces](generics.md#interfaces)).

```sisu
struct Pair {
    a: i64
    b: i64
}

extend Pair: Eq {
    fn eq(self, other: Pair) -> bool {
        self.a == other.a
    }
}

fn main() {
    let p = Pair(a: 1, b: 2)
    print(p == Pair(a: 1, b: 9))   // true
    print(p.b)                     // 2
}
```

## Layout

A struct holds its fields inline, with no count word. An array of structs holds its elements inline.

A struct over 256 bytes stays in memory, and a function takes it by address. A struct, or an enum payload, of 4 GiB or more is an error. [E0160](../diagnostics/E0160.md)

### Links

A field can name the struct itself, through an optional. The field closes a cycle, so it holds a box: a value of the struct is a small value, and the chain of boxes is as long as the program builds it.

```sisu
struct Node {
    value: i64
    next: Node?
}

fn main() {
    let list = Node(value: 1, next: Node(value: 2, next: None))
    print(list)                       // Node(value: 1, next: Node(value: 2, next: None))
}
```

A struct that no value can be built of is an error: `struct S { s: S }`, and two structs that need each other. A field of type `S?` fixes it, and so does an enum with a variant that holds no `S`. [E0027](../diagnostics/E0027.md)

```sisu
struct Bad {           // error[E0027]
    inner: Bad
}

fn main() {}
```

`struct Tree { kids: [Tree] }` needs no box. An array is a counted block already.

## Methods

A method is a function in the body of a struct. Its first parameter is `self`, the value that the method is called on. With plain `self`, the method reads a copy of the value. A write to a part of `self`, or an assignment to `self`, is an error. [E0001](../diagnostics/E0001.md) [E0073](../diagnostics/E0073.md) The help offers `mut self`, or you can return the changed copy.

```sisu
struct Counter {
    n: i64

    fn next(self) -> Counter {
        Counter(n: self.n + 1)
    }
}

fn main() {
    let mut c = Counter(n: 0)
    c = c.next()
    c = c.next()
    print(c.n)               // 2
}
```

`extend` adds methods to a struct. An `extend` block can also conform the struct to an interface, as it does for an enum ([Modules](modules.md), [Generics](generics.md#interfaces)).

### mut self

A method can take `mut self`, in the declaration of the struct and in `extend`. Then `self` is a `mut` parameter. A write to `self` or to a part of it changes the place that the method was called on. So does `self = Point(x: 0, y: 0)`.

The call has no mark: `p.move_by(3, 4)`.

```sisu
struct Point {
    x: i64
    y: i64

    fn move_by(mut self, dx: i64, dy: i64) {
        self.x += dx
        self.y += dy
    }
}

struct Ship {
    at: Point
    crew: [Point]
}

fn main() {
    let mut p = Point(x: 1, y: 2)
    let before = p
    p.move_by(3, 4)
    print(p)                 // Point(x: 4, y: 6)
    print(before)            // Point(x: 1, y: 2)
    let mut ship = Ship(at: p, crew: [p, p])
    ship.at.move_by(1, 1)
    ship.crew[1].move_by(2, 2)
    print(ship.at)           // Point(x: 5, y: 7)
    print(ship.crew)         // [Point(x: 4, y: 6), Point(x: 6, y: 8)]
}
```

**The receiver**

- The receiver is a place with a root that can change. A local, a field, an element, an element of a field and a field of `self` in a `mut self` method are all places. Then the call changes that place.
- A `let`, a plain parameter and a plain `self` have no root that can change. A call on one is an error, with the help that a write has. [E0001](../diagnostics/E0001.md)
- A value that is no place is a temporary, such as the result of a call. A call on a temporary, or on a part of one, is an error, because nothing could read the change. [E0021](../diagnostics/E0021.md)

```sisu
struct Point {
    x: i64
    y: i64

    fn move_by(mut self, dx: i64, dy: i64) {
        self.x += dx
        self.y += dy
    }
}

fn origin() -> Point {
    Point(x: 0, y: 0)
}

fn main() {
    let p = Point(x: 1, y: 2)
    p.move_by(1, 1)          // error[E0001]
    origin().move_by(1, 1)   // error[E0021]
}
```

**The order**

- The receiver's own operands run first, once, from left to right. Then the arguments run from left to right. Then the receiver's place is read and goes to the call, as a `mut` argument does. So an argument that reads the root sees the place as it was.
- The receiver is the first `mut` slot of the call. So `p.change(mut p)` is an error, as a second `mut` argument of one place is. [E0171](../diagnostics/E0171.md)
- A call on a field or an element of a struct path copies nothing. The compiler moves the value out for the call and stores it back after. More than 6 `mut` arguments on one root copy in and out. A root's `mut` arguments also copy in when another one on that root is uncounted (such as `i64`). When no field or literal index keeps two `mut` arguments on one root apart, the call tests their indexes. If any tested pair matches, all `mut` arguments of the call copy in and out.

**Through `?.`**

- A write, compound write, `push` or `mut self` call can go through `?.` on an optional struct, a boxed optional or an `(any K)?`.
- After a `?.`, write `?.` for each further step, even on a non-optional field: `o?.i?.n = 2` and `o?.xs?.push(1)`. Writing `.` after `?.` is an error. [E0062](../diagnostics/E0062.md)
- The program tests each `?.` step before the right side or arguments run, and again before it writes or stores back.
- A `?.` step before an index, such as `o?.xs[0] = 2`, is an error. [E0062](../diagnostics/E0062.md)
- A write or `mut self` call on a temporary through `?.`, such as `f()?.n = 1`, is an error. [E0021](../diagnostics/E0021.md)
- A `mut` argument cannot go through `?.`, such as `f(mut o?.n)`. [E0170](../diagnostics/E0170.md)
- A write through a shared boxed optional copies the box first, so other copies stay unchanged.
- A `?.` `mut self` call on a local root takes the receiver when the take rules hold. Using `--no-take` or an overlapping `mut` argument copies in and tests again on store-back.

An interface can require `mut self`, and it can be `any`. A `mut self` call through `any` copies the box when another value shares it. Copies share no state. An unshared box changes in place. A method with plain `self` meets a `mut self` requirement, because a read is the smaller demand. A method with `mut self` does not meet a requirement with plain `self`. [E0152](../diagnostics/E0152.md) The [interfaces](generics.md#interfaces) page has an example.

A `mut self` method that never changes `self` builds with a warning, because its `mut` changes nothing. [W0002](../diagnostics/W0002.md) A call of a `mut self` method counts as a change of its root, as a `mut` argument does.

## Move-only structs

`T: NoCopy` says that this code never copies a `T`, so it works with any type, also one that cannot be copied.

A struct can conform to `NoCopy` to forbid copies. A struct or enum that holds a move-only value is move-only too.

```sisu
struct File: NoCopy {
    name: string

    fn size(self) -> i64 {
        self.name.len()
    }

    fn close(move self) -> i64 {
        self.name.len()
    }
}

fn take(move f: File) -> i64 {
    f.close()
}

fn main() {
    let f = File(name: "notes.txt")
    print(f.size())          // 9
    print(take(move f))      // 9
}
```

**Rules for `move` and `NoCopy`**

- `NoCopy` is valid only on a `struct` declaration and as a generic bound on a function, method, struct, enum or `extend`. Other positions are an error. [E0190](../diagnostics/E0190.md)
- A function or method declares `move x: T` or `move self` to take ownership of a parameter or receiver.
- A caller passes `move place` for a place, or a temporary with no mark. A `move self` call takes its receiver with no mark at the call site.
- A `let`, assignment, constructor, array literal, branch, `break`, `??` or scrutinee uses `move` for a place. Only a function tail or `return` accepts a bare local or `move` parameter.
- Leaving out `move` on an owned place is an error. [E0183](../diagnostics/E0183.md)
- Reading or moving a place that is already empty is an error. [E0184](../diagnostics/E0184.md)
- A plain parameter, plain `self`, read binding, array element or `?.` path cannot move. [E0185](../diagnostics/E0185.md)
- A `mut` parameter that can be empty on a return path is an error. [E0186](../diagnostics/E0186.md)
- A read binding from `for`, `if let`, `while let`, `let ... else` or `match` holds its root path until its block ends. A conflicting move, write or take is an error. [E0188](../diagnostics/E0188.md)
- `exchange(mut place, move with)` swaps a move-only value in place and returns the old value.
- A move-only value cannot enter `any` or a slice. [E0187](../diagnostics/E0187.md) It can cross an `any` call as a plain, `mut` or `move` parameter.

## Warnings

- A field of a struct that no live code reads builds with a warning. [W0013](../diagnostics/W0013.md) A generated `==` and a generated `print` read each field.
- A `let mut` that copies a place and is then only written to builds with a warning. The writes change the copy, and nothing reads it. [W0016](../diagnostics/W0016.md)
