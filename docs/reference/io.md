# Input and output

A program writes text with `print` and `eprint`, reads standard input with `read_line`, and reads the arguments of `main`. For whole-file input and output, see `read_file` and `write_file` in [Files](errors.md#files).

```sisu
fn main() {
    let name = read_line() ?? "nobody"
    print("Hello, {name}")
}
```

```input
Eero
```

```output
Hello, Eero
```

## print and eprint

`print(value)` writes the text of `value` and a line break to standard output. `eprint(value)` does the same to standard error.

```sisu
fn main() {
    print(42)                                // 42
    print(2.5)                               // 2.5
    print(true)                              // true
    print('ä')                               // ä
    print("sauna")                           // sauna
    eprint("a warning")
}
```

```stderr
a warning
```

**The call**

- The argument is one value of any type with a `Display` ([Text of a value](strings.md#text-of-a-value)). A move-only type without a written `Display` is an error. [E0191](../diagnostics/E0191.md)
- No argument and more than one argument are errors. [E0059](../diagnostics/E0059.md)
- An argument of the type `never`, such as a call of `panic`, is an error. [E0061](../diagnostics/E0061.md)
- An optional builds with a warning ([Text of a value](strings.md#text-of-a-value)). [W0015](../diagnostics/W0015.md)
- `print` and `eprint` give a `unit` value ([unit](types.md#unit)).

**The text**

- The text of a value is the same as in an interpolation ([Text of a value](strings.md#text-of-a-value)). `print("{x}")` and `print(x)` write the same text.
- A `unit` value writes `()`.
- The line break is one `\n` byte. A `\r` is written only when the text holds it.

**Order of the streams**

- When standard output is a terminal, `print` writes each line at once.
- Otherwise `print` collects its text and writes it later. `eprint` still writes at once. So the order of the two streams in one file or pipe is not fixed.
- A panic writes the text that `print` collected before it writes the panic message ([panic](functions.md#panic)).

**A failed write**

- A write to standard output that fails, such as on a full disk, is a panic. The next three rules give the exceptions.
- A `print` or `eprint` write on a pipe with no reader ends the program with the signal SIGPIPE, with no panic. A panic still ends with the exit code 101.
- A closed standard output drops the text.
- Any other failed write to standard error is ignored.

## dbg

`dbg(e)` writes a line about `e` to standard error, and gives the value of `e` unchanged.

```sisu
fn double(n: i64) -> i64 {
    n * 2
}

fn main() {
    let y = dbg(double(21)) + 1
    print(y)                           // 43
}
```

```stderr
example.sisu:6:17: double(21) = 42
```

**What `dbg` writes**

- The line holds the file, the line and the column of the argument, the source text of the argument as written, and the value.
- The value is laid out as `{x:#}` lays it out ([The `#` flag](strings.md#the--flag)). The layout starts at column 0, so the prefix does not count toward the 80 columns.
- For a struct, `dbg` shows each field. A struct with a written `to_string` shows that text instead of its fields.
- An enum with a written `to_string` shows that text instead of its payloads.
- The same holds inside an array, a payload or an optional.

**The argument**

- `dbg` takes one argument. No argument and more than one argument are errors. [E0059](../diagnostics/E0059.md)
- An argument that has no value is an error, as for `print`. [E0043](../diagnostics/E0043.md)
- An argument of the type `never` is an error, as for `print`. [E0061](../diagnostics/E0061.md)
- `dbg` cannot take a move-only value, even with a written `Display` ([Ownership and move-only values](ownership.md)). [E0187](../diagnostics/E0187.md)
- `dbg` runs its argument once and gives its value, so `dbg(f())` calls `f` once.
- `dbg` gives no warning for an optional.
- A statement `dbg(x)` suppresses the unused-value warning on non-result values. [W0004](../diagnostics/W0004.md) On a result, `dbg(save())` still reports an unused result. [E0209](../diagnostics/E0209.md)
- A local can have the name `dbg`. A top-level item cannot. [E0034](../diagnostics/E0034.md)

## read_line

`read_line()` reads the next line of standard input. It gives a `string?`: the line, or `None` when no line is left.

```sisu
fn main() {
    let mut n = 0
    while let line = read_line() {
        n += 1
        print("{n}: [{line}]")
    }
    print("lines: {n}")
}
```

```input
first

third
```

```output
1: [first]
2: []
3: [third]
lines: 3
```

**What a line is**

- A line ends at a `\n`. The line does not include it. A `\r` directly before the `\n` is not in the line either. A `\r` anywhere else stays in the line.
- The last line needs no `\n`. An input that ends with a `\n` has no empty line after it.
- An empty line gives the empty string, not `None`.
- A byte that is not valid UTF-8 becomes the character U+FFFD. Each maximal ill-formed part of the bytes gives one U+FFFD, so a `string` is always valid UTF-8 ([Strings and formatting](strings.md#text-and-bytes)).
- A zero byte stays in the line.

**The end of the input**

- At the end of the input, `read_line` gives `None`. Every later call gives `None` too.
- An empty input has no line.
- A closed standard input is the end of input.
- A program that needs a line can use `??` with a default or with `panic` ([Operators](operators.md#default-values)).

**Errors**

- `read_line` takes no argument. [E0053](../diagnostics/E0053.md)
- A function cannot take the name `read_line`. [E0034](../diagnostics/E0034.md)
- A failed read of standard input is a panic.

## Program arguments

A `main` with a `[string]` parameter gets the arguments of the program, in order ([main](functions.md#main)). The name of the program is not one of them. A program with no arguments gets an empty array.

```sisu args="sauna -x --flag"
fn main(args: [string]) {
    print(args.len())                        // 3
    for arg in args {
        print("[{arg}]")
    }
}
```

```output
3
[sauna]
[-x]
[--flag]
```

**Rules**

- Sisu does not read any argument itself. A word that looks like a flag, such as `-x`, is an ordinary string.
- An argument can be empty, and it can hold any text.
- A byte that is not valid UTF-8 becomes U+FFFD, as in `read_line`.
- `sisu run file.sisu a b` gives the program the arguments `a` and `b`.

## Exit code

A program ends with the exit code 0 when `main` returns and the text of `print` is written ([main](functions.md#main)). When that last write fails with an error, the program panics. A panic ends the program with the exit code 101 ([panic](functions.md#panic)).

### A failure from main

When `main` returns a failure, the program writes `error: ` and the text of the error to standard error. Then it ends with the exit code 1 ([A main that fails](errors.md#a-main-that-fails)).

```sisu fails
fn main() -> unit | string {
    fail "missing file"
}
```

```stderr
error: missing file
```
