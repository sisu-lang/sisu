# Values and memory

Every value in Sisu *behaves as a copy*: no other holder can change it. A `let` value never changes, at any depth.

```sisu
struct Box {
    value: i64
}

fn main() {
    let a = [1, 2]
    let mut b = a
    b[0] = 9
    print(a[0])                  // 1
    print(b[0])                  // 9
    let x = Box(value: 1)
    let mut y = x
    y.value = 9
    print(x.value)               // 1
    print(y.value)               // 9
}
```

This page tells what is copied, when a copy runs, and when Sisu frees memory. A program does not free memory itself.

## Copied and shared

When the program binds a value, passes it, stores it or returns it, the value behaves as a copy:

| Value | Binding, passing, storing or returning it |
| --- | --- |
| `i8`, `i16`, `i32`, `i64`, `u8`, `u16`, `u32`, `u64`, `f32`, `f64`, `bool`, `char` | Copies it |
| `string` | Behaves as a copy |
| An array | Behaves as a copy |
| A [struct](structs.md) value | Behaves as a copy |
| An [enum](enums.md#enum-values) value | Behaves as a copy |
| An optional `T?` | Copies it as for `T` |
| A move-only struct | Moves with `move` ([Ownership and move-only values](ownership.md)) |

```sisu
struct Box {
    value: i64
}

fn main() {
    let mut text = "sau"
    let saved = text
    text += "na"
    print(saved)                 // sau
    let boxes = [Box(value: 1)]
    let mut copy = boxes
    copy[0].value = 5
    print(boxes[0].value)        // 1
    print(copy[0].value)         // 5
    copy[0] = Box(value: 7)
    print(boxes[0].value)        // 1
    print(copy[0].value)         // 7
}
```

**Rules**

- After `let mut b = a`, a change to `b` does not change `a`, and a change to `a` does not change `b`.
- The binding or parameter decides whether a value can change: `let` or `let mut`, plain or `mut`.
- A `for` loop over an array gets each element as a read binding.

## Calls

A call does not copy a plain argument. A plain parameter cannot change ([Parameters](functions.md#parameters)), so a function cannot change a value that it gets as an argument.

A `mut` parameter is different. The call moves or copies the caller's place in. It stores the last value back into that place ([`mut` parameters](functions.md#mut-parameters)). The caller sees the change, and no other holder of the old value does.

```sisu
struct Box {
    value: i64
}

fn bump(mut b: Box, xs: [i64]) {
    b.value = 10
    let mut mine = xs
    mine[0] = 10
    print(mine[0])               // 10
}

fn main() {
    let mut b = Box(value: 1)
    let xs = [1]
    bump(mut b, xs)
    print(b.value)               // 10
    print(xs[0])                 // 1
}
```

A call that passes a place `mut` moves or copies the value in the place, as this table tells:

| Place of the `mut` argument | What the parameter gets | When the memory of an array or a string copies |
| --- | --- | --- |
| A `let mut` variable or a `mut` parameter | The value moves into the parameter | At the first write, only when another holder shares the memory |
| A field of a struct or an element of an array | The compiler takes the value out with no copy when take rules hold | Only when another holder shares the memory |

The store-back replaces a change to the place itself ([What a call does](functions.md#what-a-call-does)).

## Copy-on-write

An array, a string or a boxed value is not copied when the program binds it, passes it or stores it. Its holders share its memory until a write to one of them, and that write copies it first ([Arrays](arrays.md#arrays-are-values)). A program cannot see when the copy occurs.

## Equality

`a == b` tells whether two values are equal ([Equality](operators.md#equality)). Sisu has no object identity. The `is` operator tests a value against a [pattern](operators.md#pattern-test-is).

```sisu
struct Sauna {
    heat: i64
}

fn main() {
    let a = Sauna(heat: 80)
    let b = Sauna(heat: 80)
    let c = a
    print(a == c)                // true
    print(a == b)                // true
    print([1, 2] == [1, 2])      // true
}
```

## Memory lifetime

Sisu counts the references to each heap block, such as an array, a string or a box. A block is freed at once when its last holder goes away.

A holder in a local can go away at its last use, before the end of its block. When Sisu frees a block, it releases the counted values inside it.

```sisu
struct Node {
    value: i64
    next: Node?
}

fn main() {
    let mut head: Node? = None
    for i in 1..=3 {
        head = Node(value: i, next: head)
    }
    print(head?.value ?? 0)      // 3
    head = head?.next
    print(head?.value ?? 0)      // 2
}
```

Here, `head = head?.next` replaces the node with the value 3. Nothing else holds that node, so Sisu frees it. The node with the value 2 stays, because `head` holds it.

**When memory is freed**

- A program cannot see when Sisu frees a block. The time changes only how much memory the program uses.
- A program cannot build a cycle of counted values, so no counted block leaks from a cycle.

**The order of drops**

- A drop adds a bounded amount of stack, however deep the value is. A long chain of boxed values through arrays or enums does not overflow the stack.
- When a scope ends, the drop of one local is complete before the next local ends. This includes each part of its value that waited past the depth limit.
- A program drops its values in the same order on each run.
- Inside one value, Sisu releases the fields in declared order, and the elements of an array in index order.
- [ADR 0038](../adr/0038-deep-drops-defer-past-a-depth-limit.md) sets a depth limit. Past it, of two parts that do not hold each other, the first can drop after the second. Two elements of an array are an example.
