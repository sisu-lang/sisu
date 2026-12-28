# Attributes

An *attribute* is a marker above a declaration: `@name` or `@name(label: value)`. It changes how `sisu` builds, checks or reports the declaration, never what a correct program computes.

```sisu
@inline
fn double(n: i64) -> i64 {
    n * 2
}

@deprecated(reason: "use double")
fn twice(n: i64) -> i64 {
    n * 2
}

fn main() {
    print(double(21))
    print(twice(21))        // warning[W0017]
}
```

```output
42
42
```

Only the compiler defines attributes. The four attributes today are `@inline`, `@noinline`, `@deprecated` and `@test`. Attributes are never read at run time.

## Form and placement

An attribute starts with `@` and a name, then optional labelled arguments in parentheses. Comments and blank lines can stand between attributes, or between the last attribute and the declaration.

Attributes come before any modifier such as `pub` (reserved for a later version). Keywords and reserved words parse as attribute names and labels. A dotted name such as `@json.derive` parses as a name, and dotted names are reserved for later. Inside `( )`, a `;` is an error ([E0011](../diagnostics/E0011.md)).

```sisu
@inline; fn add(a: i64, b: i64) -> i64 { a + b }

fn main() {
    print(add(2, 3))        // 5
}
```

```sisu
@inline fn bad() {}         // error[E0176]

fn main() {}
```

**Rules**

- {#attributes.form.above} Each attribute goes on its own line above a declaration. A declaration can have any number of attributes, in any order.
- {#attributes.form.same-line} An attribute on the same line as a declaration or another attribute, with no `;` between them, is an error. [E0176](../diagnostics/E0176.md)
- {#attributes.form.semicolon} A `;` after an attribute separates it from what follows on the same line. A `;` is unnecessary at an attribute's line end, or between an item that ends in `}` and an attribute on the same line. [W0007](../diagnostics/W0007.md)
- {#attributes.form.space} A space before `(` is allowed. A space after `@` is an error. [E0176](../diagnostics/E0176.md)
- {#attributes.form.empty-parens} Empty parentheses after an attribute name, as in `@inline()`, are an error. [E0176](../diagnostics/E0176.md)
- {#attributes.form.label-colon} A label and its value are separated by `:`, not `=`. [E0176](../diagnostics/E0176.md)
- {#attributes.form.no-declaration} An attribute inside a function body, before a parameter, in an expression, or with no declaration after it is an error. [E0177](../diagnostics/E0177.md)
- {#attributes.form.unknown} Only the compiler defines attributes. Any other name, including a dotted name such as `@json.derive`, is an error. [E0179](../diagnostics/E0179.md)
- {#attributes.form.duplicate} The same attribute cannot appear twice on one declaration, even with different arguments. [E0181](../diagnostics/E0181.md)
- {#attributes.form.conflict} Two attributes that conflict cannot appear on the same declaration. [E0182](../diagnostics/E0182.md)
- {#attributes.form.target} An attribute on a declaration kind that does not take it is an error. A class and its members take no attribute. [E0180](../diagnostics/E0180.md)
- {#attributes.form.arguments} An attribute argument is a labelled plain literal: a string, an integer, `true` or `false`. Any other form, a missing or unknown label, a duplicate label, or a wrong kind is an error. [E0178](../diagnostics/E0178.md)

## Where each attribute goes

This table lists every attribute that `sisu` defines:

| Attribute | Allowed declarations | Arguments | Conflicts with |
| --- | --- | --- | --- |
| `@inline` | function, method with a body | none | `@noinline` |
| `@noinline` | function, method with a body | none | `@inline` |
| `@deprecated` | function, method, struct, enum, constant, interface, method requirement, type alias | `reason`: string (required) | none |
| `@test` | top-level function (not `main`) | `timeout`: integer, `panic`: string, `skip`: string (all optional) | none |

A method can be in a struct, an enum or an `extend` block. A method requirement has no body, so `@inline` and `@noinline` cannot go on it. A class, a class member, a field, a variant, an associated type, a choice and an `extend` block take no attribute.

## `@inline` and `@noinline`

`@inline` sets LLVM's `alwaysinline` attribute on the function or method. `@noinline` sets LLVM's `noinline` attribute. Without `-O2`, `sisu` runs LLVM's `always-inline` pass before `mem2reg`. At every level, `sisu` copies an `@inline` callee into each codegen unit that calls it with internal linkage.

```sisu
@inline
fn fast(n: i64) -> i64 {
    n + 1
}

@noinline
fn slow(n: i64) -> i64 {
    n * 2
}

fn main() {
    print(fast(4))          // 5
    print(slow(4))          // 8
}
```

An `@inline` function may not be inlined when it calls itself directly or when a call goes through an `any` value. At `-O0`, it also stays a call when it passes the `mem2reg` size limit. A chain of `@inline` functions that each call the next twice can grow LLVM IR exponentially ([ADR 0055](../adr/0055-attributes.md)).

**Rules**

- {#attributes.inline.hint} `@inline` asks the compiler to inline calls to the function or method, even without `-O2`. `@noinline` asks the compiler not to inline them, even with `-O2`.
- {#attributes.inline.generic} On a generic function or method, `@inline` and `@noinline` apply to every instantiation.
- {#attributes.inline.recursive} `@inline` on a recursive function is not an error. The function may not be inlined.
- {#attributes.inline.no-args} `@inline` and `@noinline` take no arguments. [E0178](../diagnostics/E0178.md)
- {#attributes.inline.conflict} `@inline` and `@noinline` cannot both be on one declaration. [E0182](../diagnostics/E0182.md)

## `@deprecated`

`@deprecated(reason: "...")` marks a declaration as deprecated. When source code names it, `sisu` reports warning [W0017](../diagnostics/W0017.md) with the reason and still compiles the program.

```sisu
@deprecated(reason: "use add")
fn plus(a: i64, b: i64) -> i64 {
    a + b
}

fn main() {
    print(plus(2, 3))       // warning[W0017]
}
```

```output
5
```

Written names that warn include calls, constructors, type annotations, type arguments, `[Old]`, `Old?`, `any OldI` and constant reads. Conformance lists, alias targets, bounds, field and payload types, `Old.V` and `Old.V(1)` also warn.

**Rules**

- {#attributes.deprecated.reason} `@deprecated` requires a `reason` string argument. It must not be blank, must stay on one line, and must hold only printable characters. [E0178](../diagnostics/E0178.md)
- {#attributes.deprecated.uses} A written name that resolves to a deprecated declaration warns once per place it is written. [W0017](../diagnostics/W0017.md)
- {#attributes.deprecated.member-on-value} A method call or field read on a value of a deprecated struct does not warn. The type annotation or constructor that named the struct warned.
- {#attributes.deprecated.self-use} A use inside the deprecated declaration itself does not warn. A use inside another deprecated declaration does warn.
- {#attributes.deprecated.not-uses} Patterns, an `extend` header for a deprecated type, implicit calls such as `print`, and poisoned declarations do not warn.
- {#attributes.deprecated.requirement} A deprecated method requirement warns at calls through a generic bound or an `any` value. It does not deprecate a conforming type's own method.
- {#attributes.deprecated.generic-once} A use inside a generic body warns once at its definition, not once per instantiation.
- {#attributes.deprecated.main} `@deprecated` on `main` is allowed and never warns.

## `@test`

`@test` marks a top-level function as a test function for `sisu test` and `sisu verify`. It accepts optional `timeout`, `panic` and `skip` arguments. Normal `sisu build` and `sisu run` executables omit `@test` functions after checking them. See [Testing and verification](testing.md) for all rules and examples.
