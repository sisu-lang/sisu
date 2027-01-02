# Errors and Result

Parts of this page are built today: `Error`, `Convert`, `T | E`, `fail`, `?`, `?.` on results, and `??` on results. Plain values as one-layer `Ok`, `main() -> unit | E`, `IoError`, `read_file`, `write_file`, and string-to-integer parsing work too. So do result patterns ([E0131](../diagnostics/E0131.md)), one-error-type checks ([E0207](../diagnostics/E0207.md), [E0208](../diagnostics/E0208.md)), unused results ([E0209](../diagnostics/E0209.md)), failure checks ([E0213](../diagnostics/E0213.md) to [E0216](../diagnostics/E0216.md)), and print warnings ([W0015](../diagnostics/W0015.md)). The `sisu pending` examples below still need `AnyError`, `.context()`, or `@from`. Error return traces are not built yet either. See [Results today](types.md#results-today) for more examples that run today.

A function that can fail says so in its return type. The type `T | E` holds a *success* of the type `T`, or a *failure* of the *error type* `E`. A value of that type is a *result*.

```sisu
fn parse(text: string) -> i64 | string {
    i64(text) ?? fail "not a number: {text}"
}

fn double(text: string) -> i64 | string {
    let n = parse(text)?
    n * 2
}

fn main() {
    print(double("21") ?? 0)           // 42
    print(double("x") ?? 0)            // 0
}
```

A failure passes up one visible step at a time: `fail` makes it, `?` passes it on, and `??`, `if let` and `match` handle it. Sisu has no exceptions. In the example, `i64(text)` is `None` when the text is not a number ([Parsing a string](types.md#parsing-a-string)).

## Results

`T | E` is short for the type `Result<T, E>` ([Option and Result](types.md#option-and-result)). Both spellings are the same type. A message from `sisu` writes the type with `|`.

```sisu
enum PortError: Error {
    Empty
    NotANumber(text: string)

    fn to_string(self) -> string {
        match self {
            Empty => "the port is empty"
            NotANumber(text) => "{text} is not a number"
        }
    }
}

fn port(text: string) -> i64 | PortError {
    if text == "" {
        fail PortError.Empty
    }
    i64(text) ?? fail PortError.NotANumber(text: text)
}

fn save(path: string, text: string) -> unit | IoError {
    write_file(path, text)
}

fn main() {
    let ports: [i64 | PortError] = [port("80"), port("")]
    print(ports.len())                 // 2
    if ports.len() == 0 {
        let _ = save("port.txt", "80")
    }
}
```

**The two sides**

- The left side is the success type. It can be any type, also `unit` and an error type.
- The right side is the error type. It must conform to the interface `Error`, which requires `Display`.
- `-> i64 | bool` is an error, because `bool` does not conform to `Error`. `Result<i64, bool>` is the same error.
- A generic function that returns `T | E` needs the bound `E: Error`.
- `string` conforms to `Error`. So `-> i64 | string` is a function that fails with a message.
- A function that returns `unit` on success returns `unit | E`. There is no form `fn save(...) | IoError`.

**Forms that are errors**

- A result has one error type. `T | A | B` is an error.
- In a type, `|` does not mean a choice between two types. `i64 | string` is an `i64` or a failure message.
- `i64 | E?` is `i64 | (E?)`, and its right side is not an error type. For an optional result, write `(i64 | E)?`.

**Names**

- An alias can name a result with a fixed error type: `type IoResult<T> = T | IoError`.
- A program cannot declare its own top-level `Error`, `Convert`, `AnyError`, `ContextError` or `IoError`. [E0026](../diagnostics/E0026.md)

## Error, source and context

The `Error` interface requires `Display` and declares `fn source(self) -> (any Error)?`. A conformance that does not write `source` gets a default that returns `None`.

`AnyError` is the catch-all error type for a function that can fail with more than one error type. Writing `any Error` on the right of `|` is an error whose fix writes `AnyError`.

`result.context(message)` wraps a failure in a `ContextError` that keeps the message and the original error as its `cause`. `context` takes a `string`.

```sisu pending
fn load_port(path: string) -> i64 | AnyError {
    let text = read_file(path).context("reading {path}")?
    i64(text) ?? fail "not a number: {text}"
}

fn main() -> unit | AnyError {
    print(load_port("port.txt")?)
}
```

## Converting errors with `Convert` and `@from`

`Convert<F>` converts a failure of one type into a target error type `F`.

On an enum variant with one copyable payload, `@from` writes a `Convert` conformance from the payload type to the enum. Then `?` and `fail` convert that payload type automatically.

```sisu pending
enum LoadError: Error {
    @from
    Io(IoError)
    BadPort(text: string)
}

fn load_port(path: string) -> i64 | LoadError {
    let text = read_file(path)?
    i64(text) ?? fail LoadError.BadPort(text: text)
}

fn main() -> unit | LoadError {
    print(load_port("port.txt")?)
}
```

**Rules for `@from`**

- `@from` takes copyable types only.
- On an `Error` enum with neither `to_string` nor `source` written, generated `to_string` forwards `@from` variants to `payload.to_string()`.
- In that case, generated `source` forwards `@from` variants whose payload conforms to `Error` to `payload.source()`.
- When the enum writes `to_string` only, generated `source` returns `Some(payload)` for those variants.
- When the enum writes `source` only, generated `to_string` does not forward.

## A plain value is the success

Where a `T | E` is expected, a value of type `T` becomes the success. A function body that ends with a value returns it as a success. A `unit | E` body that reaches its end succeeds.

```sisu
fn size(name: string) -> i64 | string {
    if name == "" {
        fail "no name"
    }
    name.len()
}

fn log(text: string) -> unit | string {
    print(text)
}

fn main() {
    print(size("sisu") ?? 0)           // 4
    print(size("") ?? 0)               // 0
    let _ = log("done")                // done
}
```

**Rules**

- A value of the error type `E` does not become a failure. A failure comes from `fail`, or from `Err(e)` where a result is expected.
- `Ok(x)` and `Err(e)` are valid expressions. Code needs them mostly in patterns.

## fail

`fail e` returns `Err(e)` from the enclosing function.

```sisu
enum ConfigError: Error {
    BadLine(line: i64)
}

fn check(line: i64, ok: bool) -> unit | ConfigError {
    if !ok {
        fail ConfigError.BadLine(line: line)
    }
}

fn main() {
    match check(2, false) {
        Ok(_) => print("ok")
        Err(_) => print("failed")               // failed
    }
}
```

`fail` is a keyword. An expression `fail e` has the type `never`, as a call of `panic` does. So it can be a branch of an `if` or a `match`, an arm, and the right side of `??` ([Types](types.md#never)).

## The `?` operator

`x?` passes a failure up. When `x` is a `T | E` that holds a success, `x?` is the value of type `T`. When `x` holds a failure, the enclosing function returns that failure.

```sisu no-run
fn length(path: string) -> i64 | IoError {
    let text = read_file(path)?
    text.len()
}

fn main() -> unit | IoError {
    print(length("notes.txt")?)
}
```

**Where `?` and `fail` convert**

- The return type of the enclosing function must be a result `U | F`.
- `?` and `fail` convert a failure of type `E` to `F` by three rules, in order:
  1. `E` is already `F`, so the failure passes up as it is.
  2. `F` is `AnyError`, which accepts any error type `E`.
  3. `E` conforms to `Convert<F>`, such as through `@from` or `extend`.
- `?` works on a result or an optional only. `5?` is an error.
- `?` on a result in a function that returns an optional is an error.
- `?` on an optional in a function that returns a result is an error. Write `x ?? fail ...` to turn an empty optional into a failure.

**On an optional**

- On an optional `T?`, `x?` is the value when `x` holds one.
- When `x` is `None`, the enclosing function returns `None`. Its return type must be an optional.

**Syntax**

- `?` is a postfix operator and binds as a call does.
- `x??` is the operator `??`. To apply `?` twice, write `(x?)?`.
- On a result, `x?.name` passes a failure up, then reads the member. `read_file(p)?.len()` is `(read_file(p)?).len()`.
- On an optional, `?.` is still [optional chaining](operators.md#optional-chaining).
- A `?` followed by a `.`, with white space or a line break between them, means `?.`. So `opt? .len()` means `opt?.len()`.

**Order**

- `x?` calculates `x` once. When it is a failure, nothing after it in the same statement runs.

### In a closure

In a closure, `fail` and `?` act on the return type of the closure, as `return` does. A failure ends the closure, and the function around it goes on.

```sisu
fn parse(text: string) -> i64 | string {
    i64(text) ?? fail "not a number: {text}"
}

fn main() {
    let check: (string) -> bool | string = text => {
        let n = parse(text)?
        n > 0
    }
    if let Ok(positive) = check("12x") {
        print(positive)
    }
    print("main goes on")              // main goes on
}
```

## Handling a failure

`r ?? d` gives the success of the result `r`. On any failure it gives `d`. The program calculates `d` only on a failure. Its type is `T`, or `never`, as a call of `panic` has.

```sisu
enum LoadError: Error {
    Missing
}

fn load(name: string) -> string | LoadError {
    if name == "" {
        fail LoadError.Missing
    }
    name
}

fn main() {
    print(load("") ?? "default")                // default
    print(load("sisu") ?? panic("must load"))   // sisu
    if let Ok(text) = load("sauna") {
        print(text)                             // sauna
    }
    match load("") {
        Ok(text) => print(text)
        Err(_) => print("failed")               // failed
    }
}
```

**Rules**

- `if let` and `while let` on a result name `Ok(...)` or `Err(...)`, as in `if let Ok(config) = load(...)`. The pattern shows that the program lets a failure go.
- A short pattern, `if let config = load(...)`, is an error on a result.
- On an optional, the short form of `if let` stays.
- A `match` on a result works as on any enum, with the check that it covers every value.
- A `match` with the arms `Ok(Some(x))`, `Ok(None)` and `Err(e)` tells the end of the input from a failure.
- To pass the failure up instead, apply `?` to the operand: `while let line = next()?`.

## An unused result

A result that the program does not use is an error ([E0209](../diagnostics/E0209.md)). It replaces the warning for an unused value ([W0004](../diagnostics/W0004.md)). To ignore a result on purpose, write `let _ = e`.

```sisu
fn save(path: string, text: string) -> unit | IoError {
    write_file(path, text)
}

fn main() {
    // The result of `save` may be a failure and is not used.
    save("out.txt", "text")            // error[E0209]
    // This ignores it on purpose.
    let _ = save("out.txt", "text")
}
```

The last expression of a function body is its value, so a `unit | E` body that ends in `save(...)` returns that result. It is used.

## A main that fails

`main` can return a `unit | E`. On failure, it flushes standard output and writes `error: ` with the error text to standard error. Then it exits with code 1. Each `source()` error follows on a `caused by: ` line, up to 32 causes. When more than 32 causes exist, the program writes `more causes were left out` after the 32nd cause.

```sisu fails
fn check(text: string) -> i64 | string {
    if text == "12x" {
        fail "not a number: {text}"
    }
    12
}

fn main() -> unit | string {
    let n = check("12x")?
    print(n)
}
```

```stderr
error: not a number: 12x
```

The program above writes `error: not a number: 12x` to standard error. A panic still ends the program with the exit code 101.

Error return traces are not built yet. When they land, setting `SISU_BACKTRACE` to any value other than `0` or empty will make a failing `main` print the sites the failure passed through.

`main` with any other result type, or with a type other than `unit`, is an error ([E0029](../diagnostics/E0029.md)).

## Files

`read_file` and `write_file` read and write a whole file. A failure names the path.

```sisu no-run
fn main() -> unit | IoError {
    let text = read_file("notes.txt")?
    write_file("copy.txt", text)
}
```

| Function | Result |
| --- | --- |
| `read_file(path)` | The text of the file, a `string \| IoError` |
| `write_file(path, text)` | A `unit \| IoError`. It creates the file or replaces its content |

`IoError` is an enum that conforms to `Error`. It has the variants `NotFound(path)`, `PermissionDenied(path)`, `NotUtf8(path)` and `Other(path, reason)`. A path with a NUL character fails with `Other` and the reason `the path contains a NUL character`, before any system call.

`write_file` is not atomic. A failure part way can leave a partial file. A program cannot declare its own top-level `read_file` or `write_file` ([E0034](../diagnostics/E0034.md)), or `Error`, `Convert`, `AnyError`, `ContextError` or `IoError` ([E0026](../diagnostics/E0026.md)).

These functions give a program no file handle. A program cannot append to a file, read it line by line or move inside it. The functions `print`, `eprint` and `read_line` keep their rules ([Input and output](io.md)).
