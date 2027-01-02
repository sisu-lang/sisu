# Diagnostic codes

Every diagnostic that `sisu` reports about the source has a stable code:
`E0001`, `E0002`, ... for errors and `W0001`, `W0002`, ... for warnings
([ADR 0013](../adr/0013-diagnostics-have-stable-codes.md)). Each code has an
explanation in this directory, which `sisu explain <code>` prints as it
stands. The code may be in any case. Links in an explanation are relative to
`docs/diagnostics/`.

The tests keep copies of each explanation: the `.json` file of each case in
`crates/sisuc/tests/diagnostics/` and `site/programs/diagnostics/` that
reports the code, and `site/programs/explanations/<code>.json`. After you edit an explanation, run
`make bless` and commit the changed copies with it.

| Code | Severity | Title |
| --- | --- | --- |
| [E0001](E0001.md) | error | assignment to something that cannot change |
| [E0002](E0002.md) | error | line that starts with a binary `-` |
| [E0003](E0003.md) | error | bracket that is never closed |
| [E0004](E0004.md) | error | `{` on a line of its own |
| [E0005](E0005.md) | error | `[` that starts a line inside brackets |
| [E0006](E0006.md) | error | `else` on a line of its own |
| [E0007](E0007.md) | error | closing bracket that does not match |
| [E0008](E0008.md) | error | `_` outside digits |
| [E0009](E0009.md) | error | integer literal too large for any integer type |
| [E0010](E0010.md) | error | character that Sisu does not use |
| [E0011](E0011.md) | error | token where something else belongs |
| [E0013](E0013.md) | error | `var` instead of `let mut` |
| [E0015](E0015.md) | error | `,` between fields, variants or arms |
| [E0016](E0016.md) | error | `let` in front of a field |
| [E0017](E0017.md) | error | method without `self` |
| [E0020](E0020.md) | error | `self` that is not the first parameter |
| [E0021](E0021.md) | error | assignment to something that is not a place |
| [E0023](E0023.md) | error | range with a missing bound outside an index or a string's `get` |
| [E0024](E0024.md) | error | chained `==`, `!=`, or `is` |
| [E0025](E0025.md) | error | comparison chain that turns around |
| [E0026](E0026.md) | error | name taken by a built-in |
| [E0027](E0027.md) | error | struct or enum that can never be constructed |
| [E0028](E0028.md) | error | program without `main` |
| [E0029](E0029.md) | error | `main` with a wrong signature |
| [E0030](E0030.md) | error | type that does not exist |
| [E0031](E0031.md) | error | function body without the value it returns |
| [E0032](E0032.md) | error | value of the wrong type |
| [E0033](E0033.md) | error | name that is not in scope |
| [E0034](E0034.md) | error | name defined twice |
| [E0035](E0035.md) | error | `for` over a value that is not iterable |
| [E0036](E0036.md) | error | `return` without a value |
| [E0037](E0037.md) | error | `return` with a non-`unit` value in a `unit` function |
| [E0038](E0038.md) | error | `break` or `continue` outside a loop |
| [E0039](E0039.md) | error | parameter name used twice |
| [E0040](E0040.md) | error | integer literal does not fit in its type |
| [E0041](E0041.md) | error | `self` outside a method |
| [E0042](E0042.md) | error | unsigned integer that is negated |
| [E0043](E0043.md) | error | expression without a value |
| [E0044](E0044.md) | error | comparison of a value that is never `None` with `None` |
| [E0047](E0047.md) | error | comparison of values of different types |
| [E0048](E0048.md) | error | `??` on a value that is not optional or a result |
| [E0049](E0049.md) | error | `?.` on a value that is not optional |
| [E0050](E0050.md) | error | a type that cannot be inferred |
| [E0051](E0051.md) | error | `let`, `if let` or `while let` on a value that is not an enum or optional |
| [E0052](E0052.md) | error | call of a function that does not exist |
| [E0053](E0053.md) | error | call with the wrong number of arguments |
| [E0054](E0054.md) | error | conversion to the type the value already has |
| [E0055](E0055.md) | error | labeled argument in a call |
| [E0056](E0056.md) | error | constructor without every field |
| [E0057](E0057.md) | error | method read as a field |
| [E0058](E0058.md) | error | field called as a method |
| [E0059](E0059.md) | error | `print`, `eprint` or `dbg` with a wrong number of values |
| [E0061](E0061.md) | error | `print`, `eprint` or `dbg` of an expression that never finishes |
| [E0062](E0062.md) | error | optional used as if it were present |
| [E0063](E0063.md) | error | field or method that does not exist |
| [E0064](E0064.md) | error | constructor with more arguments than fields |
| [E0065](E0065.md) | error | constructor argument without a label |
| [E0066](E0066.md) | error | constructor that names its fields out of order |
| [E0068](E0068.md) | error | index of a value that is not an array, or a single index of a string |
| [E0069](E0069.md) | error | `sum` of an array or iterable without number elements |
| [E0070](E0070.md) | error | method called as a function |
| [E0071](E0071.md) | error | nesting too deep |
| [E0072](E0072.md) | error | source that is not valid UTF-8 |
| [E0073](E0073.md) | error | assignment to `self` |
| [E0074](E0074.md) | error | assignment to a function |
| [E0075](E0075.md) | error | base prefix in upper case |
| [E0076](E0076.md) | error | base prefix without digits |
| [E0077](E0077.md) | error | digit outside the literal's base |
| [E0078](E0078.md) | error | `mut` on `_` |
| [E0079](E0079.md) | error | `_` used as a value |
| [E0080](E0080.md) | error | `_` used as a name |
| [E0081](E0081.md) | error | block that stands alone as a statement |
| [E0082](E0082.md) | error | `break` or `continue` in a loop header |
| [E0083](E0083.md) | error | reserved word or removed `class` keyword |
| [E0084](E0084.md) | error | `const` inside a function |
| [E0085](E0085.md) | error | constant of a type that cannot be folded |
| [E0086](E0086.md) | error | constant value not known at compile time |
| [E0087](E0087.md) | error | constant that uses itself or a constant below it |
| [E0088](E0088.md) | error | constant whose value would panic |
| [E0089](E0089.md) | error | unknown escape |
| [E0090](E0090.md) | error | malformed `\u` escape |
| [E0091](E0091.md) | error | escape that is not a Unicode scalar value |
| [E0092](E0092.md) | error | `char` or byte literal with wrong length |
| [E0093](E0093.md) | error | literal that is not closed |
| [E0094](E0094.md) | error | arithmetic on `char` |
| [E0095](E0095.md) | error | `}` in a string |
| [E0096](E0096.md) | error | empty interpolation |
| [E0097](E0097.md) | error | comment inside an interpolation |
| [E0099](E0099.md) | error | `todo` written another way |
| [E0100](E0100.md) | error | conversion that can fail, in a constant |
| [E0101](E0101.md) | error | float without digits on both sides of `.` |
| [E0102](E0102.md) | error | exponent without digits |
| [E0103](E0103.md) | error | float literal out of range for a float type |
| [E0104](E0104.md) | error | integer literal not exact in a float type |
| [E0105](E0105.md) | error | a type, an interface or a function used as a value |
| [E0106](E0106.md) | error | math written another way |
| [E0107](E0107.md) | error | `**` |
| [E0108](E0108.md) | error | malformed format spec |
| [E0109](E0109.md) | error | unsupported format spec |
| [E0110](E0110.md) | error | format spec width or precision above its limit |
| [E0111](E0111.md) | error | precision on a value that is not a float |
| [E0112](E0112.md) | error | variant after a method |
| [E0113](E0113.md) | error | variant name not capitalized |
| [E0114](E0114.md) | error | payload labels mixed |
| [E0115](E0115.md) | error | enum without variants |
| [E0116](E0116.md) | error | local named like an enum or an optional type |
| [E0117](E0117.md) | error | variant without its enum |
| [E0118](E0118.md) | error | unknown variant |
| [E0119](E0119.md) | error | variant built the wrong way |
| [E0120](E0120.md) | error | variant or method used as the other |
| [E0121](E0121.md) | error | field access on an enum |
| [E0122](E0122.md) | error | an idiom of another language in an enum or `match` |
| [E0123](E0123.md) | error | a pattern written another language's way |
| [E0124](E0124.md) | error | `match` on a type it cannot take |
| [E0125](E0125.md) | error | upper-case name where no enum is expected |
| [E0126](E0126.md) | error | constant in a pattern |
| [E0127](E0127.md) | error | only a name here |
| [E0128](E0128.md) | error | wrong number of sub-patterns |
| [E0129](E0129.md) | error | name bound twice in one pattern |
| [E0130](E0130.md) | error | `match` that does not cover every value |
| [E0131](E0131.md) | error | `is`, `if let`, or `while let` that always matches |
| [E0132](E0132.md) | error | range written another language's way |
| [E0133](E0133.md) | error | arm split across lines |
| [E0134](E0134.md) | error | interpolation in a string pattern |
| [E0135](E0135.md) | error | a range pattern that cannot match |
| [E0136](E0136.md) | error | alternatives bind different names |
| [E0137](E0137.md) | error | type arguments that do not fit |
| [E0138](E0138.md) | error | type that cannot be a type argument |
| [E0139](E0139.md) | error | operator on a value of a type parameter |
| [E0140](E0140.md) | error | instantiations that never end |
| [E0141](E0141.md) | error | `break` with a value in a loop that has none |
| [E0142](E0142.md) | error | loop label that is also a name in scope |
| [E0143](E0143.md) | error | loop label used by an enclosing loop |
| [E0144](E0144.md) | error | `break` or `continue` naming no loop label around it |
| [E0145](E0145.md) | error | loop label on something that is not a loop |
| [E0146](E0146.md) | error | body or field in an interface |
| [E0147](E0147.md) | error | interface used as a type |
| [E0148](E0148.md) | error | bound that is not an interface |
| [E0149](E0149.md) | error | `Self` outside a type or an interface |
| [E0150](E0150.md) | error | interface that inherits from itself |
| [E0151](E0151.md) | error | inherited interface with a built argument |
| [E0152](E0152.md) | error | conformance that a type does not meet |
| [E0153](E0153.md) | error | second conformance to an interface |
| [E0154](E0154.md) | error | type that does not conform to an interface that is needed |
| [E0155](E0155.md) | error | `extend` of a type that is not a struct, an enum, or a user-defined interface |
| [E0156](E0156.md) | error | call or type that more than one conformance answers |
| [E0157](E0157.md) | error | bound that gives too many interfaces |
| [E0159](E0159.md) | error | operator on a type that has none |
| [E0160](E0160.md) | error | enum payload or struct that is too large |
| [E0161](E0161.md) | error | type alias that refers to itself |
| [E0162](E0162.md) | error | type that holds too many distinct types |
| [E0163](E0163.md) | error | generic items past a monomorphization limit |
| [E0164](E0164.md) | error | interface that cannot be used after `any` |
| [E0165](E0165.md) | error | `any` written in a form that it does not take |
| [E0166](E0166.md) | error | `mut` parameter without `mut` on its argument |
| [E0167](E0167.md) | error | `mut` argument for a parameter that is not `mut` |
| [E0168](E0168.md) | error | `mut` outside an argument |
| [E0169](E0169.md) | error | `mut` argument that is not a place |
| [E0170](E0170.md) | error | `mut` argument with the wrong type |
| [E0171](E0171.md) | error | one place passed `mut` twice |
| [E0172](E0172.md) | error | `else` block of a `let ... else` that can finish |
| [E0173](E0173.md) | error | value of a `let ... else` that ends in `}` |
| [E0174](E0174.md) | error | `let` pattern with no `else` |
| [E0175](E0175.md) | error | `mut` on a field of a struct |
| [E0176](E0176.md) | error | attribute written another way |
| [E0177](E0177.md) | error | attribute that marks no declaration |
| [E0178](E0178.md) | error | attribute argument that does not fit |
| [E0179](E0179.md) | error | unknown attribute |
| [E0180](E0180.md) | error | attribute that cannot go on its declaration |
| [E0181](E0181.md) | error | attribute written twice |
| [E0182](E0182.md) | error | attributes that conflict |
| [E0183](E0183.md) | error | move-only place without `move` |
| [E0184](E0184.md) | error | use of a place that may be empty |
| [E0185](E0185.md) | error | cannot move this value |
| [E0186](E0186.md) | error | `mut` parameter empty at exit |
| [E0187](E0187.md) | error | move-only value in a position that needs a copy |
| [E0188](E0188.md) | error | overlapping access to a value |
| [E0189](E0189.md) | error | `move self` in an interface requirement |
| [E0190](E0190.md) | error | `NoCopy` where it has no meaning |
| [E0191](E0191.md) | error | move-only type without `Display` |
| [E0192](E0192.md) | error | `@test` on `main` |
| [E0193](E0193.md) | error | invalid `@test` signature |
| [E0194](E0194.md) | error | direct call to a `@test` function |
| [E0195](E0195.md) | error | bitwise operator needs parentheses |
| [E0196](E0196.md) | error | shift amount out of range |
| [E0197](E0197.md) | error | projection in associated type binding |
| [E0198](E0198.md) | error | malformed `\x` byte escape |
| [E0199](E0199.md) | error | non-ASCII character in byte literal |
| [E0200](E0200.md) | error | invalid multiline string delimiter |
| [E0201](E0201.md) | error | multiline string indentation mismatch |
| [E0202](E0202.md) | error | assignment to a closure capture |
| [E0203](E0203.md) | error | closure parameter type cannot be inferred |
| [E0204](E0204.md) | error | wrong closure parameter count |
| [E0205](E0205.md) | error | wrong closure parameter mode |
| [E0206](E0206.md) | error | syntax from another language |
| [E0207](E0207.md) | error | result with more than one error type |
| [E0208](E0208.md) | error | `any Error` as the error type of a result |
| [E0209](E0209.md) | error | result that is not used |
| [E0210](E0210.md) | error | binding in `is` pattern |
| [E0211](E0211.md) | error | `||` mixed with `let` in a condition |
| [E0212](E0212.md) | error | cannot infer an enum type for `.Variant` |
| [E0213](E0213.md) | error | `fail` or `?` in a function that cannot fail |
| [E0214](E0214.md) | error | `?` on an optional in a function that returns no optional |
| [E0215](E0215.md) | error | `?` on a plain value |
| [E0216](E0216.md) | error | no conversion between error types |
| [W0001](W0001.md) | warning | unreachable code |
| [W0002](W0002.md) | warning | variable that is never reassigned |
| [W0003](W0003.md) | warning | `todo` left in the program |
| [W0004](W0004.md) | warning | unused value |
| [W0005](W0005.md) | warning | comparison with `f32.nan` or `f64.nan` |
| [W0006](W0006.md) | warning | unreachable arm |
| [W0007](W0007.md) | warning | unnecessary `;` |
| [W0008](W0008.md) | warning | loop label that is never used |
| [W0009](W0009.md) | warning | `while` with the condition `true` |
| [W0010](W0010.md) | warning | function that calls itself on every path |
| [W0011](W0011.md) | warning | `while` condition that nothing in the loop changes |
| [W0012](W0012.md) | warning | function, method, enum, struct, interface, `extend` block or constant that no live code uses |
| [W0013](W0013.md) | warning | field that no live code reads, or variant that no live code builds |
| [W0014](W0014.md) | warning | local or parameter that nothing reads |
| [W0015](W0015.md) | warning | optional that `print` or an interpolation may write as `None` |
| [W0016](W0016.md) | warning | write to a copy that nothing reads |
| [W0017](W0017.md) | warning | use of a deprecated declaration |

## Explanations

Each explanation has the same shape: a `# <CODE>: <title>` line, one
paragraph that states the rule, then `## Why`, `## Broken` and `## Fixed`,
and an optional `## Related`. The Broken program reports exactly its code;
the Fixed program reports nothing. E0099 is the one exception: its Fixed
program keeps the `todo` its fix leaves, so it reports W0003. Tests compile
both, and apply every safe fix to the Broken program.

## Numbers

A new code takes the next free number in its series, in the order codes land
on `main`. A code is never reused or renumbered.

E0012, E0014, E0018, E0019, E0022, E0045, E0046, E0060, E0067, E0098 and E0158 are the retired codes. When the compiler stops reporting a code,
its variant leaves `DiagnosticKind` and its row leaves the table above. Its
file stays here and gains a `Status: retired` line after its title, naming
the ADR that retired it, and `sisu explain` serves it from `RETIRED`, the
table of retired codes in `crates/sisuc/src/diagnostic/registry.rs`. The site
leaves it out.

## JSON output

`--format json` writes one JSON object per line (JSON Lines). It works with
`check`, `run`, `build` (with or without `--emit`), `test` and `verify`. A
usage error is clap's text on stderr, with exit code 2, in either format.

`check`, `run` and `build` write JSON Lines to stderr. Their stdout stays
the same as in text, and stays empty when there is an error.

`test` and `verify` write all JSON Lines to one stream on stdout. Their
stderr stays empty. They omit `summary` and put `explanations` inside
`test_summary` or `verify_summary`.

Every object has `version`, which is `1` and is bumped on any breaking
change, and `kind`. The kinds are `diagnostic`, `tool_error`, `summary`,
`test_list`, `test_result`, `test_summary`, `coverage_miss` and
`verify_summary`. Keys come in the order shown. A new key is not a breaking
change: a reader skips a key that it does not know.

A diagnostic about the source:

```json
{"version":1,"kind":"diagnostic","code":"E0001","severity":"error","message":"cannot assign to `n`","primary":{"file":"a.sisu","start":36,"end":41,"line":4,"column":5,"label":"cannot assign twice"},"secondary":[{"file":"a.sisu","start":26,"end":27,"line":3,"column":9,"label":"declared with `let` here"}],"help":null,"notes":[],"fixes":[{"message":"declare it with `let mut`","safe":true,"edits":[{"start":26,"end":26,"line":3,"column":9,"replacement":"mut "}]}]}
```

- `code`: the diagnostic's code, such as `E0001`.
- `severity`: `"error"` or `"warning"`.
- `message`: what is wrong.
- `primary`: the offending code. `secondary`: a list of other spans that
  explain it. Each span has:
  - `file`: the input path exactly as given on the command line, or `<inline>` for a
    program given with `-e`;
  - `start` and `end`: a half-open byte range of the input;
  - `line` and `column`: where `start` is, both 1-based; the column counts
    characters, not bytes;
  - `label`: the text about the span, or `null`.
- `help`: advice that is not an edit, or `null`. A fix's message is in the
  fix, never here.
- `notes`: facts that explain the diagnostic and have no span in your code, as
  a list of strings, empty when there is none. Text output shows each as a
  `note:` line.
- `fixes`: a list of edits that resolve the diagnostic, each with:
  - `message`: what the fix does;
  - `safe`: `true` for a safe fix, whose edits remove the diagnostic and add
    no lexer or parser error (ADR 0054). Existing syntax errors may remain,
    and other diagnostics may be removed or shifted. `false` is for an unsafe
    fix, such as a did-you-mean suggestion, or a rewrite whose edits would
    delete a comment;
  - `edits`: a list of `start`, `end`, `line` and `column` as in a span, and
    `replacement`, the text that replaces the range.

A tool error, such as an unreadable input, an output that would overwrite the
input, or a failed link. It has no code; codes are for the source.

```json
{"version":1,"kind":"tool_error","message":"cannot read x.sisu: No such file or directory (os error 2)"}
```

- `message`: what went wrong, without the `sisu:` prefix that text output
  puts before it. A failed link adds the C compiler's own output after a
  newline.

The summary, always the last line, also when there is no diagnostic, with one
exception. `sisu run` writes the summary before the program starts, so the
program's own stderr follows it, and so do the three tool errors that can only
happen once the program is built: it cannot start, its temporary directory
cannot be removed, or `sisu` cannot wait for it.

```json
{"version":1,"kind":"summary","errors":1,"warnings":0,"explanations":{"E0001":"# E0001: ..."}}
```

- `errors` and `warnings`: how many diagnostics of each severity; tool errors
  are not counted. A tool error and the exit code tell that the command
  failed.
- `explanations`: each code seen in this run, sorted, mapped to its
  explanation, the text `sisu explain` prints.

Text output ends the same way, after at least one diagnostic: a line with
the counts, then a line naming the codes seen.

For `sisu test --list --format json`, each matching test emits one
`test_list` object in declaration order:

```json
{"version":1,"kind":"test_list","name":"adds","file":"math.sisu","line":12,"skipped":false}
```

For `sisu test --format json` and `sisu verify --format json`, each test emits
one `test_result` object in declaration order:

```json
{"version":1,"kind":"test_result","name":"adds","file":"math.sisu","line":12,"status":"pass","duration_ms":2,"assertions":3,"reason":null,"stdout":"","stderr":""}
```

- `status`: `"pass"`, `"fail"`, `"skip"` or `"timeout"`.
- `assertions`: a count in `sisu verify` for completed tests, else `null`.

`sisu test --format json` ends with one `test_summary` object. Timed-out
tests increment `counts.failed`.

```json
{"version":1,"kind":"test_summary","passed":true,"counts":{"passed":2,"failed":0,"skipped":1,"filtered_out":0,"errors":0,"warnings":0},"explanations":{},"duration_ms":12}
```

`sisu verify --format json` emits one `coverage_miss` object per uncovered
required coverage point, in source order:

```json
{"version":1,"kind":"coverage_miss","file":"math.sisu","line":24,"column":9,"coverage_kind":"if_else","snippet":"if x < 0 {"}
```

`sisu verify --format json` ends with one `verify_summary` object. Timed-out
tests increment `counts.failed`.

```json
{"version":1,"kind":"verify_summary","passed":false,"config":{"min_coverage":100.0,"coverage_scope":"diff","since":"HEAD","asan":"enabled","rc_checks":true,"timeout_secs":10},"gates":{"check":"pass","tests_present":"pass","no_skipped":"pass","tests":"pass","assertions":"pass","coverage":"fail"},"counts":{"passed":3,"failed":0,"skipped":0,"covered_points":5,"required_points":6,"coverage_pct":83.33,"errors":0,"warnings":0},"explanations":{},"duration_ms":48}
```

- `config.asan`: `"enabled"`, `"disabled"` (`--no-asan`) or `"unsupported"`
  (macOS).
- `config.coverage_scope`: `"diff"`, `"file"`, or `null` when stopped before
  coverage runs.
- `config.since`: the base revision when `coverage_scope` is `"diff"`, else
  `null`.
- Each gate is `"pass"`, `"fail"` or `"skipped"`.

## Applying fixes

- `start` and `end` are a half-open byte range in the original input, never
  in a partly edited one.
- A fix's edits apply together, and they do not overlap.
- The same edit can appear in several diagnostics; for example, two
  assignments to one `let` each offer `let mut`. Apply it once.
- A diagnostic's fixes are alternatives: apply at most one of them.
- A fix that would leave the input with more syntax errors than it has is
  never offered, so applying any one fix keeps the program as parseable as it
  was.
