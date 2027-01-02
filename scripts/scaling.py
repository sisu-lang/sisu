#!/usr/bin/env python3
"""Finds the shapes of program for which a stage of the Sisu compiler is superlinear.

Usage: python3 scripts/scaling.py [--shapes a,b] [--counts FILE] [--out target/scaling]
       [--sisu target/release/sisu] [--time-bound SECONDS] [--keep-callgrind]

A shape is a kind of program that grows in one direction. For each shape, the script makes the
program at size 0 and at the sizes n, 2n, 4n and 8n. It builds each into an executable under
callgrind, with one codegen unit, and reads the instruction count of each stage function. The
shapes in `O2_SHAPES` are built at -O2 too, as the case `<shape> -O2`. It prints the growth of each
stage (its count less its count at size 0), the ratio at each doubling, and the verdict.

Before callgrind, `sisu check` runs on each shape at size 0 and at 8n. A shape that gives a
diagnostic stops the run: without this check, the failure shows as a missing stage function.
The shapes in `CHECK_ONLY` test the path of an error. Each of their programs above size 0 must
give the error code that `CHECK_ONLY` gives for the shape. Callgrind measures `sisu check` on
them, and the stages after `check` count 0.

The script exits with code 1 in these cases:
- A superlinear case has no row in `KNOWN`.
- A row of `KNOWN` looks fixed.
- A check, a command or a file operation fails.

`--counts FILE` reads the `counts.json` of an earlier run and measures nothing.
Every measurement command runs through one `Deadline`.
"""

import argparse
import itertools
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from collections.abc import Callable, Sequence
from fractions import Fraction
from pathlib import Path
from typing import Any

from compile_speed import Deadline, Fail

# The name of a stage and its function, in the order of the stages.
STAGES = [
    ("lex", "sisuc::lexer::lex"),
    ("parse", "sisuc::parser::parse"),
    ("check", "sisuc::check::check_with_mode"),
    ("mono", "sisuc::mono::instantiate_with_mode"),
    ("mir", "sisuc::mir::build_for_mode_with"),
    ("codegen", "sisuc::codegen::compile_unit"),
    # The LLVM stages count the LLVM C functions that `codegen::optimize` and `codegen::object_code`
    # call: a release build can inline those two functions, and their own work is small.
    ("optimize", "LLVMRunPasses"),
    ("object", "LLVMTargetMachineEmitToMemoryBuffer"),
]
# Extra LLVM C functions added to a stage when present in the callgrind output (for example,
# per-function cleanup passes called by `codegen::optimize`).
STAGE_EXTRAS: dict[str, tuple[str, ...]] = {
    "optimize": ("LLVMRunPassesOnFunction",),
}
# The stages that LLVM runs. They do far more work than the stages before them. So the 1% rule of
# `judge` compares a stage with the stages of its own group: these two, or the six before them.
LLVM_STAGES = ("optimize", "object")
# The shapes that the sweep also builds at -O2, as the case `<shape> -O2`. Under callgrind, -O2
# costs much more than -O0, so the list holds the shapes that give the -O2 passes the most work.
# `mut call width` is not in it (#621): under callgrind, its -O2 build at 8n ran over 25 minutes.
# The cause is LLVM's `ConstraintEliminationPass`, which is cubic in the number of function
# parameters. Clang does the same on C. #621 is closed.
# `mut take width` is not in it for the same reason (#621): each callee has `n` parameters.
# `total += a{i}.len()` on a shared runtime count can make LLVM IPSCCP quadratic: see `int_fills`.
O2_SHAPES = (
    "functions",
    "statements",
    "interpolations",
    "string literal width",
    "prints",
    "nested array ==",
    "string left",
    "string statements",
    "string fills",
    "int fills",
    "string words",
    "string lines",
    "struct writes",
    "struct ==",
    "asserts",
    "mut take pairs",
    "any mut self",
    "call value chain",
    "safe chain depth",
    "safe chain writes",
    "safe chain mut self",
    "array pop",
    "field move",
    "boxed optional reuse",
    "shift chain",
    "shift bitset",
    "from_le_bytes chain",
    "filter count chain",
    "side-by-side sum",
    "is chain",
    "let chain",
    "cond or drops",
    "result fallbacks",
    "question chain",
    "questions side by side",
)
# The shapes whose programs are errors, so that nothing after `check` runs for them. The value
# is the error code that each of their programs above size 0 must give.
CHECK_ONLY = {"failed bounds": "E0154", "mixed index overlap": "E0188"}
# `sisu check` runs lex, parse and check, the first three stages of `STAGES`.
CHECK_ONLY_STAGES = STAGES[:3]
O2_SUFFIX = " -O2"
# At -O2, the stages before codegen do the same work as at -O0, so a -O2 case judges only these.
O2_STAGES = ("codegen", "optimize", "object")
AS_AT_O0 = "as at -O0"
# The cases that are superlinear today, and the cases just under the rule that have a known cause:
# (shape, stage, issue). The pull request that fixes a case removes its row. An issue is a number.
# Or it is `docs/register.md`, for a debt row there.
KNOWN: list[tuple[str, str, int | str]] = [
    ("mut exits", "mir", 502),
    ("mut exits", "codegen", 502),
    ("mut exits", "object", 502),
    # `k` locals stay live across `k` panics or matches, so `sum_x |live_blocks(x)|` is O(k^2) in
    # `mir::liveness::walk` (called by `drops::place` and `ownership::place`). Skipping
    # scope-dominated always-aborting blocks keeps `codegen`, `optimize`, and `object` linear
    # (r3 <= 2.04).
    ("live locals panics", "mir", "docs/register.md"),
    ("live locals matches", "mir", "docs/register.md"),
    # The next two rows are LLVM's cost, not Sisu's. Clang at -O0 grows the same way on a C
    # function with n parameters: the list scheduler of the SelectionDAG. #612 is closed.
    ("mut call width", "object", 612),
    ("mut returns", "object", 612),
    # The object work for each literal is flat: 3.5K to 4.7K instructions from 12 to 120
    # literals. One step at 96 literals gives the sweep its ratio, so this row is a step and not
    # a curve. #613 is closed.
    ("float left", "object", 613),
    # The sweep of the checker's type walks: `docs/register.md`, the row of the walks that keep
    # their seen sets for one field. The struct is one node of it, and adds 1.4% at 8n.
    ("never built", "check", "docs/register.md"),
    # A path of nested structs makes LLVM's `StructType::checkBody` grow with the depth. In
    # `object`, `ComputeValueVTs` and `DataLayout::getStructLayout` of the instruction selection
    # grow the same way. Locally `object` gives 2.29 at 8n; the CI runners give 2.38.
    ("struct paths", "codegen", 686),
    ("struct paths", "object", 686),
    # The same cost in a struct nested in itself: `StructLayout` and `StructType::checkBody`. The
    # build before the open `let` gives the same ratio (2.92 at 8n).
    ("type depth", "codegen", 686),
    ("open pair nest", "codegen", 686),
    # The cost is LLVM's: `getUnderlyingObjects` and a pointer set, in a function of hundreds of
    # calls of the helpers that make an array or a box unique.
    ("struct writes -O2", "optimize", 687),
    ("struct writes -O2", "object", 687),
    # `elems` exceeds the 6-argument cap and falls back to `n` guarded `if` blocks in `back`.
    # `certify::regions::<scope_release_states>` scales as blocks * locals, the same cause as #502.
    ("mut take width", "mir", 502),
    # `Codegen::mark_len_params` calls `LLVMAddAttributeAtIndex` twice per `[i64]` parameter.
    # LLVM rebuilds its immutable `AttributeList` on each call, giving O(n^2) work in codegen.
    ("mut take width", "codegen", 612),
    # LLVM SelectionDAG list scheduler cost on n-parameter functions, the same as `mut call width`.
    ("mut take width", "object", 612),
    # LLVM `BasicAAResult::alias` grows superlinearly over side-by-side branchy uniqueness calls.
    # This is the same LLVM alias-analysis cost as `struct writes -O2`.
    ("mut take pairs -O2", "optimize", 687),
    ("mut take pairs -O2", "object", 687),
    # Side-by-side `?.` writes and compound writes on a boxed optional struct trigger the same
    # LLVM alias-analysis cost at -O2 as `struct writes -O2` and `mut take pairs -O2`.
    ("safe chain writes -O2", "optimize", 687),
    # Before `drop_box` inlining, `field move -O2` was linear (`r3 = 2.01`, `3.74G`).
    # After it, it is cheaper through `4n` (`1.73G` vs `1.86G`) and `+12%` at `8n` (`4.17G`,
    # `r3 = 2.42`). LLVM `GVNPass::processFoldableCondBr`, `SplitCriticalEdge`, and
    # `DomTreeBuilder::SemiNCAInfo` (`ApplyNextUpdate`, `DeleteReachable`) cause this growth.
    ("field move -O2", "optimize", 999),
    # Side-by-side boxed `F?` reuse steps trigger LLVM `SmallPtrSetImplBase`/`getUnderlyingObjects`/
    # `IDFCalculatorBase` growth in `LLVMRunPasses` at -O2, the same class of cost as #687.
    ("boxed optional reuse -O2", "optimize", 687),
    # LLVM `-O0` `PromoteMemToReg` / `IDFCalculatorBase` scales superlinearly on 120 nested loops
    # mutating loop locals, matching the LLVM `-O0` category of #612.
    ("nested loop moves", "optimize", 612),
    # LLVM 23's `Machine InstCombiner` and `Two-Address instruction pass` grow superlinearly.
    # Plain C `x = x | f(n ^ i)` and `x = x + f(n ^ i)` do the same at -O2.
    ("shift bitset -O2", "object", 612),
    # Nested `filter` adapters wrap each prior adapter type, so `mono` walks quadratic type trees.
    # Sizes 4/8/16/32 give r1=2.16, r2=2.29, r3=2.39.
    ("filter count chain", "mono", 1069),
    # Deeply nested inlined `filter` loops trigger superlinear LLVM `-O2` optimization growth.
    # Sizes 4/8/16/32 give r1=2.80, r2=3.86, r3=4.20 (2.57G Ir at 8n).
    ("filter count chain -O2", "optimize", 1069),
    # LLVM `-O2` scales superlinearly on many side-by-side early returns in one function.
    # Hand-written `match` with `Err(e) => return Err(e)` shows the same cost at -O2.
    ("questions side by side -O2", "optimize", 1089),
    ("questions side by side -O2", "object", 1089),
]
ANNOTATE = ["callgrind_annotate", "--inclusive=yes", "--threshold=100", "--show=Ir", "--auto=no"]
DIAGNOSTIC = re.compile(r"^(error|warning)\[([EW]\d{4})\]")
DEFAULT_SISU = "target/release/sisu"
DEFAULT_OUT = "target/scaling"
ROOT = Path(__file__).resolve().parent.parent


# The width of a number in a name. The largest size of any shape is 8 * 1000 = 8000.
# So each name has the same length at each size. Then the text of a program grows with the
# number of copies.
WIDTH = 4


def tag(i: int) -> str:
    """Return the number `i` of a copy, with the width of the largest size."""
    return f"{i:0{WIDTH}d}"


def nest(k: int, wrap: Callable[[str], str], core: str) -> str:
    """`core` inside `k` layers: each layer is `wrap(inner)`."""
    for _ in range(k):
        core = wrap(core)
    return core


def functions(k: int) -> str:
    """Return a program with a chain of `k` functions, each of which calls the one before it."""
    funs = [f"fn step{tag(0)}() -> i64 {{\n    1\n}}\n"] if k else []
    funs += [f"fn step{tag(i)}() -> i64 {{\n    step{tag(i - 1)}() + 1\n}}\n" for i in range(1, k)]
    shown = f'"{{step{tag(k - 1)}()}}"' if k else '"none"'
    return "\n".join(funs) + f"\nfn main() {{\n    print({shown})\n}}\n"


def statements(k: int) -> str:
    """Return a program whose `main` has a chain of `k + 1` `let` statements."""
    lets = "".join(f"    let a{tag(i)} = a{tag(i - 1)} + 1\n" for i in range(1, k + 1))
    return f'fn main() {{\n    let a{tag(0)} = 0\n{lets}    print("{{a{tag(k)}}}")\n}}\n'


def expression_depth(k: int) -> str:
    """Return a program with an expression of `k` nested parentheses."""
    return (
        f"fn main() {{\n    let x = {nest(k, lambda s: f'1 + ({s})', '1')}\n"
        '    print("{x}")\n}\n'
    )


def float_left(k: int) -> str:
    """Return a program with a left-nested sum of `k + 1` float literals."""
    chain = nest(k, lambda s: f"({s}) + 1.1", "1.1")
    return f'fn main() {{\n    let x = {chain}\n    print("{{x}}")\n}}\n'


def string_left(k: int) -> str:
    """Return a program with a left-nested sum of `k + 1` string literals."""
    chain = nest(k, lambda s: f'({s}) + "a"', '"a"')
    return f'fn main() {{\n    let x = {chain}\n    print("{{x}}")\n}}\n'


def string_call_depth(k: int) -> str:
    """Return a program with `k` nested calls with string arguments."""
    call = nest(k, lambda s: f'_g("a", {s})', '"a"')
    return (
        "fn _g(_a: string, b: string) -> string {\n    b\n}\n\n"
        f'fn main() {{\n    let x = {call}\n    print("{{x}}")\n}}\n'
    )


def string_statements(k: int) -> str:
    """Return a `main` that adds to a string in `k + 1` statements."""
    lines = "".join(f'    out = out + "<p{tag(i)}>" + t\n' for i in range(k))
    return (
        'fn main(args: [string]) {\n    let t = "{args.len()}"\n    let mut out = ""\n'
        f"    out = out + t\n{lines}    print(out)\n}}\n"
    )


def string_fills(k: int) -> str:
    """Return a program whose `main` builds `k` string array fills side by side."""
    # Exercises `@sisu_rc.fill.[string]` and `@sisu_rc.drop.[string]` at -O0 and -O2.
    # A runtime filler and count keep LLVM from folding each fill into a constant.
    lines = "".join(f"    let a{tag(i)} = [s; n]\n    total += a{tag(i)}.len()\n" for i in range(k))
    return (
        "fn main(args: [string]) {\n"
        "    let n = args.len() + 2\n"
        '    let s = "{n}"\n'
        "    let mut total = 0\n"
        "    total += n + s.len()\n"
        f"{lines}"
        '    print("{total}")\n'
        "}\n"
    )


def int_fills(k: int) -> str:
    """Return a program whose `main` builds `k` integer array fills side by side."""
    # Exercises `@sisu_rc.fill.[i64]` and `@sisu_rc.drop.[i64]` at -O0 and -O2.
    # A runtime count keeps LLVM from folding each fill into a constant.
    # Reading element 0 avoids chaining `k` copies of `total += n` in `IPSCCP`.
    lines = "".join(f"    let a{tag(i)} = [1; n]\n    total += a{tag(i)}[0]\n" for i in range(k))
    return (
        "fn main(args: [string]) {\n"
        "    let n = args.len() + 2\n"
        "    let mut total = 0\n"
        "    total += n\n"
        f"{lines}"
        '    print("{total}")\n'
        "}\n"
    )


def string_words(k: int) -> str:
    """Return a program whose `main` calls `words()` `k` times side by side."""
    # Exercises `@sisu_words` and `@sisu_rc.drop.[string]` at -O0 and -O2.
    # A runtime string keeps LLVM from folding each call into a constant.
    lines = "".join(
        f"    let w{tag(i)} = s.words()\n    total += w{tag(i)}.len()\n" for i in range(k)
    )
    return (
        "fn main(args: [string]) {\n"
        '    let s = "a {args.len()} c"\n'
        "    let mut total = 0\n"
        "    total += s.len()\n"
        f"{lines}"
        '    print("{total}")\n'
        "}\n"
    )


def string_lines(k: int) -> str:
    """Return a program whose `main` calls `lines()` `k` times side by side."""
    return string_words(k).replace("words()", "lines()")


def block_depth(k: int) -> str:
    """Return a program with `k` nested `if` blocks."""
    # No indentation: it would make the text grow with the square of the depth, and so the lexer.
    body = nest(k, lambda s: f"if c {{\n{s}\n}}", 'print("in")')
    return f'fn main() {{\n    let c = true\n    print("{{c}}")\n{body}\n}}\n'


def generic_call_depth(k: int) -> str:
    """Return a program with `k + 1` nested calls of a generic function."""
    call = nest(k + 1, lambda s: f"id({s})", "1")
    return (
        "fn id<T>(x: T) -> T {\n    x\n}\n\n"
        f'fn main() {{\n    let v = {call}\n    print("{{v}}")\n}}\n'
    )


def array_literal_depth(k: int) -> str:
    """Return a program with an array literal of `k + 1` nested layers."""
    return (
        f"fn main() {{\n    let a = {nest(k + 1, lambda s: f'[{s}]', '1')}\n"
        '    print("{a.len()}")\n}\n'
    )


def array_literal_depth_beside_empty(k: int) -> str:
    """Return a program with an array literal of `k + 1` nested layers, each beside a `[]`."""
    return (
        f"fn main() {{\n    let a = {nest(k, lambda s: f'[{s}, []]', '[1]')}\n"
        '    print("{a.len()}")\n}\n'
    )


def coalesce_depth(k: int) -> str:
    """Return a program with `k` nested `??`, each with the open left side `Some(1)`."""
    chain = nest(k, lambda s: f"Some(1) ?? ({s})", "1")
    return f'fn main() {{\n    let r = {chain}\n    print("{{r}}")\n}}\n'


def coalesce_depth_to_optional(k: int) -> str:
    """Return a program with `k` nested `??` as in `coalesce_depth`, the last default an `i64?`."""
    chain = nest(k, lambda s: f"Some(1) ?? ({s})", "o")
    return (
        f'fn main() {{\n    let o: i64? = None\n    let r = {chain}\n    print("{{r ?? 0}}")\n}}\n'
    )


def array_fill_depth(k: int) -> str:
    """Return a program with an array fill of `k + 1` nested layers."""
    return (
        f"fn main() {{\n    let a = {nest(k, lambda s: f'[{s}; 1]', '[1; 1]')}\n"
        '    print("{a.len()}")\n}\n'
    )


def open_call_chain(k: int) -> str:
    """Return a program with `k + 1` nested open generic calls in an `if` beside a `[u8]?`.

    The innermost `[1]` takes its `u8` from the other branch, through each call.
    """
    call = nest(k + 1, lambda s: f"id({s})", "[1]")
    return (
        "fn id<T>(x: T) -> T {\n    x\n}\n\n"
        "fn main() {\n    let c = [1].len() > 0\n    let m: [u8]? = None\n"
        f"    let x = if c {{ m }} else {{ {call} }}\n"
        '    print("{x?.len() ?? 0}")\n}\n'
    )


def open_let_chain(k: int) -> str:
    """Return a program with an integer chain and a `None` chain of `k` untyped `let`s."""
    int_lets = "".join(f"    let x{tag(i)} = x{tag(i - 1)}\n" for i in range(1, k + 1))
    none_lets = "".join(f"    let n{tag(i)} = n{tag(i - 1)}\n" for i in range(1, k + 1))
    return (
        f"fn main() {{\n"
        f"    let x{tag(0)} = 1\n"
        f"{int_lets}"
        f"    print(x{tag(k)})\n"
        f"    let n{tag(0)} = None\n"
        f"{none_lets}"
        f"    print(n{tag(k)} ?? 1)\n"
        f"}}\n"
    )


def open_pair_nest(k: int) -> str:
    """Return a program with a generic struct nested in itself `k + 1` times around an open `let`.

    The innermost leaf is the local of a `let` of an integer, older than the other leaves (the
    shape of the comment at `Table::occurs`).
    """
    pair = nest(k + 1, lambda s: f"Pair(a: {s}, b: 1)", "x")
    return (
        "struct Pair<A, B> {\n    a: A\n    b: B\n}\n\n"
        f"fn main() {{\n    let x = 1\n    let v = {pair}\n    let _first = v.a\n"
        '    print("{v.b}")\n}\n'
    )


def local_array_chain(k: int) -> str:
    """Return a program with `let x0 = 1`, then `k + 1` `let x_i = [x_{i-1}]` bindings."""
    lets = "".join(f"    let x{tag(i)} = [x{tag(i - 1)}]\n" for i in range(1, k + 2))
    return f"fn main() {{\n    let x{tag(0)} = 1\n{lets}    print(x{tag(k + 1)}.len())\n}}\n"


def open_lets_then_closes(k: int) -> str:
    """Return a program with `k` open integer and `None` `let`s, then `k` branch-join closes."""
    lets = "".join(f"    let _x{tag(i)} = 1\n    let mut _n{tag(i)} = None\n" for i in range(k))
    closes = "".join("    print(if c { 1 } else { 2 })\n" for _ in range(k))
    settles = "".join(f"    _n{tag(i)} = Some(1)\n" for i in range(k))
    return f'fn main() {{\n    let c = true\n    print("{{c}}")\n{lets}{closes}{settles}}}\n'


def unannotated_array_with_none(k: int) -> str:
    """Return a program with an array literal of `k + 1` `u8` locals and a `None`, with no type."""
    elements = ", ".join(["x"] * (k + 1) + ["None"])
    return (
        f'fn main() {{\n    let x: u8 = 1\n    let a = [{elements}]\n    print("{{a.len()}}")\n}}\n'
    )


def array_literal_width(k: int) -> str:
    """Return a program with an array literal of `k` elements."""
    return (
        f'fn main() {{\n    let a: [i64] = [{", ".join(["7"] * k)}]\n    print("{{a.len()}}")\n}}\n'
    )


def string_literal_width(k: int) -> str:
    """Return a program with an array literal of `k` distinct string literals."""
    words = ", ".join(f'"w{tag(i)}"' for i in range(k))
    return f'fn main() {{\n    let a: [string] = [{words}]\n    print("{{a.len()}}")\n}}\n'


def match_arms(k: int) -> str:
    """Return a program with a `match` of `k + 1` arms on an enum."""
    names = ["First"] + [f"V{tag(i)}" for i in range(k)]
    variants = "".join(f"    {name}\n" for name in names)
    arms = "".join(f"        {name} => 1\n" for name in names)
    built = ", ".join(f"Kind.{name}" for name in names)
    return (
        f"enum Kind {{\n{variants}}}\n\n"
        f"fn pick(k: Kind) -> i64 {{\n    match k {{\n{arms}    }}\n}}\n\n"
        f"fn main() {{\n    let mut total = 0\n    for k in [{built}] {{\n"
        "        total += pick(k)\n"
        '    }\n    print("{total}")\n}\n'
    )


def else_if_chain(k: int) -> str:
    """Return a program with a `u8` function whose body is an `else if` chain of `k + 2` arms."""
    chain = " else if c { a }" * k
    return (
        f"fn pick(c: bool, a: u8) -> u8 {{\n    if c {{ a }}{chain} else {{ a }}\n}}\n\n"
        'fn main() {\n    let a: u8 = 7\n    print("{pick(true, a)}")\n}\n'
    )


def fields(k: int) -> str:
    """Return a program with a struct of `k + 1` fields."""
    declared = "".join(f"    f{tag(i)}: i64\n" for i in range(k))
    given = "".join(f", f{tag(i)}: 1" for i in range(k))
    shown = "".join(f'    print("{{r.f{tag(i)}}}")\n' for i in range(k))
    return (
        f"struct Row {{\n    id: i64\n{declared}}}\n\n"
        f'fn main() {{\n    let r = Row(id: 0{given})\n    print("{{r.id}}")\n{shown}}}\n'
    )


def conformers(k: int) -> str:
    """Return a program with `k + 1` structs that conform to one interface."""
    structs = "".join(
        f"struct C{tag(i)}: Speak {{\n    fn say(self) -> i64 {{\n        1\n    }}\n}}\n\n"
        for i in range(k)
    )
    calls = "".join(f"    total += ask(C{tag(i)}())\n" for i in range(k))
    return (
        "interface Speak {\n    fn say(self) -> i64\n}\n\n"
        "struct Base: Speak {\n    fn say(self) -> i64 {\n        0\n    }\n}\n\n"
        + structs
        + "fn ask<T: Speak>(x: T) -> i64 {\n    x.say()\n}\n\n"
        f"fn main() {{\n    let mut total = 0\n    total += ask(Base())\n{calls}"
        '    print("{total}")\n}\n'
    )


def type_depth(k: int) -> str:
    """Return a program with a generic struct nested in itself `k + 1` times."""
    pair = nest(k + 1, lambda s: f"Pair(a: {s}, b: 1)", "1")
    return (
        "struct Pair<A, B> {\n    a: A\n    b: B\n}\n\n"
        f'fn main() {{\n    let v = {pair}\n    let _first = v.a\n    print("{{v.b}}")\n}}\n'
    )


def interpolations(k: int) -> str:
    """Return a program with a string of `k + 1` interpolations."""
    return f'fn main() {{\n    let x = 1\n    let s = "{"{x}" * (k + 1)}"\n    print(s)\n}}\n'


def distinct_interpolations(k: int) -> str:
    """Return a program with one string of `k + 1` parts, each a `string` local of its own."""
    lets = "".join(f'    let a{tag(i)} = "v" + "w"\n' for i in range(k + 1))
    parts = "".join(f"{{a{tag(i)}}}" for i in range(k + 1))
    return f'fn main() {{\n{lets}    print("{parts}")\n}}\n'


def interleaved_interpolations(k: int) -> str:
    """Return a program whose `k + 1` statements each interpolate a `string` local twice."""
    rows = "".join(
        f'    let a{tag(i)} = "v" + "w"\n    print("{{a{tag(i)}}}{{a{tag(i)}}}")\n'
        for i in range(k + 1)
    )
    return f"fn main() {{\n{rows}}}\n"


def string_interpolations(k: int) -> str:
    """Return a program with a string of `k + 1` copies of `{s}lit`, a local and a literal."""
    parts = "{s}lit" * (k + 1)
    return f'fn main() {{\n    let s = "a" + "b"\n    let r = "{parts}"\n    print(r.len())\n}}\n'


def live_locals(k: int) -> str:
    """Return a program whose `main` has `k` locals that stay live across a loop."""
    locals_ = "".join(f'    let live{tag(i)} = "v"\n' for i in range(k))
    uses = "".join(f"    total += live{tag(i)}.len()\n" for i in range(k))
    return (
        "fn main() {\n" + locals_ + "    let mut total = 0\n    let mut i = 0\n"
        "    while i < 3 {\n        i += 1\n        total += i\n    }\n"
        + uses
        + '    print("{total}")\n}\n'
    )


def method_chain(k: int) -> str:
    """Return a program with a chain of `k + 1` method calls."""
    chain = "c" + ".next()" * (k + 1)
    return (
        "struct Chain {\n    n: i64\n\n    fn next(self) -> Chain {\n        self\n    }\n}\n\n"
        f'fn main() {{\n    let c = Chain(n: 1)\n    let d = {chain}\n    print("{{d.n}}")\n}}\n'
    )


def comments(k: int) -> str:
    """Return a program with `k + 1` rows, each with a comment and a `let ... else`."""
    # Each row is a comment and a `let ... else` whose block is one plain exit: the checker looks
    # for a comment in the text that the fix of E0131 would remove, once per row. Row 0 is the base.
    rows = "".join(
        f'    // c{tag(i)}\n    let v{tag(i)} = o else {{ return 0 }}\n    print("{{v{tag(i)}}}")\n'
        for i in range(k + 1)
    )
    return f'fn f(o: i64?) -> i64 {{\n{rows}    0\n}}\n\nfn main() {{\n    print("{{f(1)}}")\n}}\n'


def mut_parameters(k: int) -> str:
    """Return a program with `k` functions that have two `mut` parameters each."""
    # Each function has two `mut` parameters and each call passes two `mut` arguments, so that the
    # W0002 judgement of a parameter and the copy-in and copy-out of a call grow with `k`.
    funs = "".join(
        f"fn set{tag(i)}(mut xs: [i64], mut n: i64) {{\n    xs[0] = n\n    n += 1\n}}\n\n"
        for i in range(k)
    )
    calls = "".join(f"    set{tag(i)}(mut xs, mut n)\n" for i in range(k))
    # Main writes both locals itself, so that the program at size 0 has no W0002.
    return (
        funs
        + "fn main() {\n    let mut xs = [0]\n    let mut n = 0\n    xs[0] = 1\n    n = 1\n"
        + calls
        + '    print("{xs[0]} {n}")\n}\n'
    )


def mut_returns(k: int) -> str:
    """Return a program with a function that has `k` early returns and a `mut` parameter."""
    # `wide` has k plain parameters, one `mut` parameter and k early returns, each of which stores
    # the final value of the `mut` parameter. A pass that scans every parameter at each return is
    # quadratic in k. `main` adds to `total` once, so that size 0 has no W0002.
    plain = "".join(f"p{tag(i)}: i64, " for i in range(k))
    returns = "".join(f"    if p{tag(i)} == 1 {{\n        return\n    }}\n" for i in range(k))
    zeros = "0, " * k
    return (
        f"fn wide({plain}mut xs: [i64]) {{\n{returns}    xs[0] = 1\n}}\n\n"
        "fn main() {\n    let mut xs = [0]\n    let mut total = 0\n"
        f'    wide({zeros}mut xs)\n    total += xs[0]\n    print("{{total}}")\n}}\n'
    )


def mut_call_width(k: int) -> str:
    """Return a program with a call that passes `2k` `mut` arguments."""
    # `many` has k `mut` struct parameters and k `mut` `i64` parameters. `main` passes k `mut`
    # roots `mut v` and k distinct field places `mut w.x`. A search of all arguments for each
    # `mut` argument, or of all roots for each field, is quadratic in k. `main` adds to `total`
    # once and reads a `Cell` once, so size 0 has no W0002 or W0012.
    params = ", ".join(
        [f"mut a{tag(i)}: Cell" for i in range(k)] + [f"mut c{tag(i)}: i64" for i in range(k)]
    )
    bumps = "".join(f"    a{tag(i)} = Cell(x: 0)\n    c{tag(i)} += 1\n" for i in range(k))
    locals_ = "".join(
        f"    let mut v{tag(i)} = Cell(x: 0)\n    let mut w{tag(i)} = Cell(x: 0)\n"
        for i in range(k)
    )
    given = ", ".join([f"mut v{tag(i)}" for i in range(k)] + [f"mut w{tag(i)}.x" for i in range(k)])
    shown = "".join(f"    total += v{tag(i)}.x + w{tag(i)}.x\n" for i in range(k))
    return (
        "struct Cell {\n    x: i64\n}\n\n"
        f"fn many({params}) {{\n{bumps}}}\n\n"
        "fn main() {\n    let mut total = 0\n    let base = Cell(x: 1)\n    total += base.x\n"
        + locals_
        + f'    many({given})\n{shown}    print("{{total}}")\n}}\n'
    )


def mut_take_width(k: int) -> str:
    """Return a program with a call of `k` `mut s_i.xs` args and one of `k` `mut xs[i]` args."""
    # Size 0 keeps one `Holder` read so no size has W0002 or W0013.
    if k == 0:
        return (
            "struct Holder {\n    xs: [i64]\n}\n\n"
            "fn main() {\n    let mut total = 0\n    let h = Holder(xs: [1])\n"
            '    total += h.xs[0]\n    print("{total}")\n}\n'
        )
    params = ", ".join(f"mut a{tag(i)}: [i64]" for i in range(k))
    writes = "".join(f"    a{tag(i)}[0] += 1\n" for i in range(k))
    locals_ = "".join(f"    let mut s{tag(i)} = Holder(xs: [0])\n" for i in range(k))
    field_args = ", ".join(f"mut s{tag(i)}.xs" for i in range(k))
    field_reads = "".join(f"    total += s{tag(i)}.xs[0]\n" for i in range(k))
    elems = ", ".join("[0]" for _ in range(k))
    elem_args = ", ".join(f"mut xs[{i}]" for i in range(k))
    return (
        "struct Holder {\n    xs: [i64]\n}\n\n"
        f"fn fields({params}) {{\n{writes}}}\n\n"
        f"fn elems({params}) {{\n{writes}}}\n\n"
        "fn main() {\n    let mut total = 0\n    let h = Holder(xs: [1])\n"
        f"    total += h.xs[0]\n{locals_}    let mut xs = [{elems}]\n"
        f"    fields({field_args})\n    elems({elem_args})\n"
        f"{field_reads}    for e in xs {{\n        total += e[0]\n    }}\n"
        '    print("{total}")\n}\n'
    )


def mut_take_pairs(k: int) -> str:
    """Return a program with `k` side-by-side `two(mut xs[i], mut xs[j])` calls."""
    # Run-time indexes come from `args.len()` so neither check nor LLVM folds the pair test.
    calls = "".join("    two(mut xs[i], mut xs[j])\n" for _ in range(k))
    return (
        "fn two(mut a: [i64], mut b: [i64]) {\n    a[0] += 1\n    b[0] += 2\n}\n\n"
        "fn main(args: [string]) {\n"
        "    let mut xs = [[0], [0]]\n"
        "    let i = args.len() % 2\n"
        "    let j = (args.len() + 1) % 2\n"
        "    xs[0][0] = i + j\n"
        "    if args.len() < 0 {\n"
        "        two(mut xs[0], mut xs[1])\n"
        "    }\n"
        f'{calls}    print("{{xs[0][0]}} {{xs[1][0]}}")\n}}\n'
    )


def mut_self_calls(k: int) -> str:
    """Return a program with `k` calls of a `mut self` method, each on a field of one struct."""
    # Each call names a `mut self` method on its own field of `r`. So the copy-in, the write check
    # and the store-back of a receiver grow with `k`, and so does the parked place of the checker.
    # `main` builds a `Cell` and writes `r` and `total` itself, so that size 0 has no W0012 or
    # W0002.
    fields = "".join(f"    c{tag(i)}: Cell\n" for i in range(k))
    built = "".join(f", c{tag(i)}: Cell(x: 0)" for i in range(k))
    calls = "".join(f"    r.c{tag(i)}.bump()\n" for i in range(k))
    shown = "".join(f"    total += r.c{tag(i)}.x\n" for i in range(k))
    return (
        "struct Cell {\n    x: i64\n\n    fn bump(mut self) {\n        self.x += 1\n    }\n}\n\n"
        f"struct Row {{\n    n: i64\n{fields}}}\n\n"
        "fn main() {\n    let mut total = 0\n    let mut one = Cell(x: 1)\n    one.bump()\n"
        f"    total += one.x\n    let mut r = Row(n: 1{built})\n    r.n = 2\n"
        f'{calls}    total += r.n\n{shown}    print("{{total}}")\n}}\n'
    )


def mut_self_chain(k: int) -> str:
    """Return a program with a chain of `k + 1` nested `mut self` calls."""
    # `xs[xs[...].m()].m()`: each `m` takes `mut self` and returns index 0 for the next `xs[...]`.
    # Each receiver nests the previous `mut self` call inside its index expression.
    # Size 0 is one call.
    chain = nest(k + 1, lambda s: f"xs[{s}].m()", "0")
    return (
        "struct Item {\n    n: i64\n\n    fn m(mut self) -> i64 {\n        self.n += 1\n"
        "        0\n    }\n}\n\n"
        f"fn main() {{\n    let mut xs = [Item(n: 0)]\n    let d = {chain}\n"
        '    print("{d} {xs[0].n}")\n}\n'
    )


def call_value_chain(k: int) -> str:
    """Return a program with `k + 1` sequential indirect `CallValue` calls."""
    # `pick` chooses between `@noinline` functions from runtime input, so `-O2` keeps all `k + 1`
    # indirect calls (inlined into `@main`). MIR emits `k + 2` function `release` statements in
    # `main` (plus 1 for `args`). All `env` pointers are `null`, so LLVM IPSCCP elides
    # `@sisu_rc.release.fn` at `-O2`.
    calls = "".join("    x = f({ f = pick(x); x })\n" for _ in range(k + 1))
    return (
        "@noinline\nfn inc(n: i64) -> i64 {\n    n + 1\n}\n\n"
        "@noinline\nfn dec(n: i64) -> i64 {\n    n - 1\n}\n\n"
        "@noinline\nfn pick(n: i64) -> (i64) -> i64 {\n"
        "    if n % 2 == 0 { inc } else { dec }\n}\n\n"
        "fn main(args: [string]) {\n"
        "    let mut x = args.len()\n"
        "    let mut f = pick(x)\n"
        f"{calls}    print(x)\n}}\n"
    )


def any_mut_self(k: int) -> str:
    """Return a program with a chain of `k + 1` sequential `mut self` calls on `any K`."""
    # Each call replaces `a` with the result of `@sisu_any.unique` and invokes the table entry.
    # Keeping `@sisu_any.unique` out of line stops a long phi chain from growing in LLVM.
    # Size 0 runs one call so `a` has no unused `mut` warning (W0012).
    calls = "".join("    a.add()\n" for _ in range(k + 1))
    return (
        "interface K {\n    fn add(mut self)\n    fn get(self) -> i64\n}\n\n"
        "struct Count: K {\n    n: i64\n\n    fn add(mut self) {\n        self.n += 1\n    }\n\n"
        "    fn get(self) -> i64 {\n        self.n\n    }\n}\n\n"
        "fn main() {\n    let mut a: any K = Count(n: 0)\n"
        f'{calls}    print("{{a.get()}}")\n}}\n'
    )


def safe_chain_depth(k: int) -> str:
    """Return a program with a depth-`k + 1` optional chain write `head.next?...?.v = 1`."""
    # `args.len()` keeps the chain depth runtime-unknown so -O2 retains the `present` blocks.
    # Size 0 writes through one `?.` step so `head` has no unused `mut` warning (W0012).
    chain = ".next?" * (k + 1)
    return (
        "struct Node {\n    v: i64\n    next: Node?\n}\n\n"
        "fn main(args: [string]) {\n"
        "    let mut head = Node(v: 0, next: None)\n"
        "    let mut i = 0\n"
        f"    while i < args.len() + {k + 1} {{\n"
        "        head = Node(v: 0, next: head)\n"
        "        i += 1\n"
        "    }\n"
        f"    head{chain}.v = 1\n"
        '    print("{head.v} {head.next?.v ?? 0}")\n'
        "}\n"
    )


def safe_chain_writes(k: int) -> str:
    """Return a program with `k + 1` side-by-side `?.` write and compound-write pairs."""
    # `args.len()` keeps LLVM from folding every optional check at -O2.
    # Size 0 keeps one pair so `a` has no unused `mut` warning (W0012).
    writes = "".join("    a?.n = 1\n    a?.next?.n += 2\n" for _ in range(k + 1))
    return (
        "struct Boxed {\n    n: i64\n    next: Boxed?\n}\n\n"
        "fn main(args: [string]) {\n"
        "    let mut a: Boxed? = if args.len() == 0 {\n"
        "        Boxed(n: 0, next: Boxed(n: 1, next: None))\n"
        "    } else {\n"
        "        None\n"
        "    }\n"
        f"{writes}"
        '    print("{a?.n ?? 0} {a?.next?.n ?? 0}")\n'
        "}\n"
    )


def safe_chain_mut_self(k: int) -> str:
    """Return a program with `k + 1` side-by-side `?.` `mut self` calls on struct and `any`."""
    # `args.len()` keeps both optionals unknown at compile time so -O2 retains the branches.
    # Size 0 keeps one pair so neither local has an unused `mut` warning (W0012).
    calls = "".join("    s?.add()\n    k?.add()\n" for _ in range(k + 1))
    return (
        "interface K {\n    fn add(mut self)\n    fn get(self) -> i64\n}\n\n"
        "struct Count: K {\n    n: i64\n\n    fn add(mut self) {\n        self.n += 1\n    }\n\n"
        "    fn get(self) -> i64 {\n        self.n\n    }\n}\n\n"
        "fn main(args: [string]) {\n"
        "    let mut s: Count? = if args.len() == 0 { Count(n: 0) } else { None }\n"
        "    let mut k: (any K)? = if args.len() == 0 { Count(n: 0) } else { None }\n"
        f"{calls}"
        '    print("{s?.get() ?? 0} {k?.get() ?? 0}")\n'
        "}\n"
    )


def many_moves(k: int) -> str:
    """Return a program that creates and moves `k + 1` move-only structs side by side."""
    # Size 0 keeps one move so `take` and `File` are used.
    body = "".join(
        f"    let f{tag(i)} = File(n: 1)\n    total += take(move f{tag(i)})\n" for i in range(k + 1)
    )
    return (
        "struct File: NoCopy {\n    n: i64\n}\n\n"
        "fn take(move f: File) -> i64 {\n    f.n\n}\n\n"
        "fn main() {\n"
        "    let mut total = 0\n"
        f"{body}"
        '    print("{total}")\n'
        "}\n"
    )


def nested_loop_moves(k: int) -> str:
    """Return a program with `k` nested loops that each move and reassign a move-only local."""
    # No indentation: nested indentation would grow program text quadratically in `k`.
    core = "total += take(move f)\nf = File(n: 1)\n"
    for i in range(k):
        c = f"i{tag(i)}"
        core = (
            f"let mut {c} = 0\n"
            f"while {c} < 1 {{\n"
            f"{core}"
            f"total += take(move f)\n"
            f"f = File(n: {i + 2})\n"
            f"{c} += 1\n"
            "}\n"
        )
    return (
        "struct File: NoCopy {\n    n: i64\n}\n\n"
        "fn take(move f: File) -> i64 {\n    f.n\n}\n\n"
        "fn main() {\n"
        "    let mut f = File(n: 0)\n"
        "    let mut total = 0\n"
        f"{core}"
        "    total += take(move f)\n"
        '    print("{total}")\n'
        "}\n"
    )


def mixed_index_overlap(k: int) -> str:
    """Return a program passing `k` literal indexes and one dynamic index as `mut` arguments."""
    count = k + 1
    params = ", ".join(f"mut x{tag(i)}: File" for i in range(count))
    body = "".join(f"    total += x{tag(i)}.n\n" for i in range(count))
    elems = ", ".join("File(n: 1)" for _ in range(count))
    args = ", ".join([f"mut xs[{tag(i)}]" for i in range(k)] + ["mut xs[i]"])
    return (
        "struct File: NoCopy {\n    n: i64\n}\n\n"
        f"fn touch({params}) -> i64 {{\n"
        "    let mut total = 0\n"
        f"{body}"
        "    total\n"
        "}\n\n"
        "fn main(args: [string]) {\n"
        f"    let mut xs: [File] = [{elems}]\n"
        "    let i = args.len()\n"
        f"    print(touch({args}))\n"
        "}\n"
    )


def array_pop(k: int) -> str:
    """Return a program that pops `k + 1` move-only structs from an array side by side."""
    # `args.len()` keeps the runtime array state unknown so -O2 retains the pop branches.
    elems = ", ".join("File(n: 1)" for _ in range(k + 1))
    pops = "".join("    if let f = xs.pop() {\n        total += f.n\n    }\n" for _ in range(k + 1))
    return (
        "struct File: NoCopy {\n    n: i64\n}\n\n"
        "fn main(args: [string]) {\n"
        f"    let mut xs: [File] = [{elems}]\n"
        "    if args.len() > 0 {\n        xs.push(File(n: 9))\n    }\n"
        "    let mut total = 0\n"
        f"{pops}"
        '    print("{total}")\n'
        "}\n"
    )


def field_move(k: int) -> str:
    """Return a program that moves and replaces a boxed struct field `k + 1` times."""
    # `shared` keeps the outer box aliased initially so -O2 cannot elide the uniqueness check.
    steps = "".join(
        "    if let n = move a.next {\n"
        "        total += n.v\n"
        "    }\n"
        '    a.next = Node(v: 1, s: "x", next: None)\n'
        for _ in range(k + 1)
    )
    return (
        "struct Node {\n    v: i64\n    s: string\n    next: Node?\n}\n\n"
        "fn main(args: [string]) {\n"
        '    let mut a = Node(v: 0, s: "a", next: Node(v: 1, s: "b", next: None))\n'
        "    let shared = a\n"
        "    let mut total = args.len()\n"
        f"{steps}"
        "    total += shared.v + shared.s.len()\n"
        '    print("{total}")\n'
        "}\n"
    )


def boxed_optional_reuse(k: int) -> str:
    """Return a program that rewrites boxed optional fields in `k + 1` `match` steps."""
    # `args.len()` keeps the optional branch runtime-unknown so -O2 retains token reuse and free.
    # Size 0 keeps one step so `cur` and `args` stay used without warnings.
    steps = "".join(
        "    cur = match cur {\n"
        "        Link(v, next) => {\n"
        "            let keep: Chain? = if (args.len() + v) % 2 == 0 { next } else { None }\n"
        "            Chain.Link(v + 1, keep)\n"
        "        }\n"
        "        End => Chain.End\n"
        "    }\n"
        for _ in range(k + 1)
    )
    return (
        "enum Chain {\n    Link(i64, Chain?)\n    End\n}\n\n"
        "fn main(args: [string]) {\n"
        "    let mut cur = Chain.Link(0, Some(Chain.Link(1, None)))\n"
        f"{steps}"
        "    let out = match cur {\n"
        "        Link(v, _) => v\n"
        "        End => 0\n"
        "    }\n"
        '    print("{out}")\n'
        "}\n"
    )


def from_le_bytes_chain(k: int) -> str:
    """Return a program chaining `k + 1` `u32.from_le_bytes` decodes in one function."""
    # `@noinline` helpers isolate `u32.from_le_bytes` from `??` blocks and `buf[0]` COW writes.
    # Distinct xor masks prevent LLVM from folding or CSE-ing calls.
    # Size 0 keeps one call so locals stay used.
    steps = "".join(
        "    acc = acc.wrapping_add(or_val(u32.from_le_bytes("
        f"next_buf(acc ^ {tag(i + 1)})), {tag(i + 1)}))\n"
        for i in range(k + 1)
    )
    return (
        "@noinline\n"
        "fn next_buf(x: u32) -> [u8] {\n"
        "    if (x & 15) == 0 { [] } else { x.to_le_bytes() }\n"
        "}\n\n"
        "@noinline\n"
        "fn or_val(o: u32?, d: u32) -> u32 {\n"
        "    o ?? d\n"
        "}\n\n"
        "fn main(args: [string]) {\n"
        "    let mut acc: u32 = u32(args.len() & 255) ?? 0\n"
        f"{steps}"
        '    print("{acc}")\n'
        "}\n"
    )


def shift_chain(k: int) -> str:
    """Return a program with a chain of `k + 1` dynamic left shifts `x = x << n_i`."""
    # Distinct `args.len() ^ tag(i + 1)` amounts avoid folding, mask elision, and LLVM CSE.
    # Size 0 keeps one step so `x` and `n` stay used without warnings.
    steps = "".join(f"    x = x << (n ^ {tag(i + 1)})\n" for i in range(k + 1))
    return (
        "fn main(args: [string]) {\n"
        "    let n: i64 = args.len()\n"
        "    let mut x: i64 = 1\n"
        f"{steps}"
        '    print("{x}")\n'
        "}\n"
    )


def shift_bitset(k: int) -> str:
    """Return a program with `k + 1` dynamic shifted bits `x = x | (1 << n_i)`."""
    # Distinct `args.len() ^ tag(i + 1)` amounts avoid folding, mask elision, and LLVM CSE.
    # Size 0 keeps one step so `x` and `n` stay used without warnings.
    steps = "".join(f"    x = x | (1 << (n ^ {tag(i + 1)}))\n" for i in range(k + 1))
    return (
        "fn main(args: [string]) {\n"
        "    let n: i64 = args.len()\n"
        "    let mut x: i64 = 0\n"
        f"{steps}"
        '    print("{x}")\n'
        "}\n"
    )


def mut_exits(k: int) -> str:
    """Return a program with a function that has `k` `mut` parameters and `k` early returns."""
    # `many` has k `mut` parameters and k early returns, and each return stores every `mut`
    # parameter, so `mir` and `codegen` grow with k squared (#502). `main` reads each local, so that
    # no size has a W0014, and adds to `total` once, so that size 0 has no W0002.
    params = "".join(f"mut x{tag(i)}: [i64], " for i in range(k))
    returns = "".join(f"    if x{tag(i)}[0] == stop {{\n        return\n    }}\n" for i in range(k))
    writes = "".join(f"    x{tag(i)}[0] = 1\n" for i in range(k))
    locals_ = "".join(f"    let mut x{tag(i)} = [0]\n" for i in range(k))
    args = "".join(f"mut x{tag(i)}, " for i in range(k))
    shown = "".join(f"    total += x{tag(i)}[0]\n" for i in range(k))
    return (
        f"fn many({params}stop: i64) {{\n    if stop == -1 {{\n        return\n    }}\n"
        f"{returns}{writes}}}\n\n"
        f"fn main() {{\n{locals_}    many({args}1)\n    let mut total = 0\n    total += 1\n{shown}"
        '    print("{total}")\n}\n'
    )


def owned_exits(k: int) -> str:
    """Return a program with a function that has `k` owned locals and an early return after each."""
    # `owned` has k copyable owned locals and an early return after each. This guards the #502 fix:
    # `mir::drops` releases each local at its last use, so every stage stays linear.
    body = "".join(
        f"    let x{tag(i)} = [0]\n    if x{tag(i)}.len() == stop {{\n"
        f"        return x{tag(i)}.len()\n    }}\n"
        for i in range(k)
    )
    return (
        f"fn owned(stop: i64) -> i64 {{\n{body}    return stop\n}}\n\n"
        "fn main() {\n    print(owned(1))\n}\n"
    )


def live_locals_panics(k: int) -> str:
    """Return a program with `k` inner-scoped live locals across `k` joined panics."""
    # Each local sits after an early `return`, so its scope is not `bb0`.
    # Each panic message has a `??` join. Without dominator-span skipping, each panic path gets
    # `k` releases, so `codegen`, `optimize` and `object` grow with k squared.
    locals_ = "".join(f"    let live{tag(i)} = [stop]\n" for i in range(k))
    panics = "".join(
        f'    if stop == {1000 + i} {{\n        panic("stop {{name ?? "none"}}")\n    }}\n'
        for i in range(k)
    )
    uses = "".join(f"    total += live{tag(i)}.len()\n" for i in range(k))
    return (
        "fn main(args: [string]) {\n"
        "    let stop = args.len()\n"
        "    let name = args.get(0)\n"
        "    let mut total = 0\n"
        '    total += (name ?? "").len()\n'
        "    if stop == 77 {\n"
        "        return\n"
        "    }\n" + locals_ + panics + uses + '    print("{total}")\n}\n'
    )


def live_locals_matches(k: int) -> str:
    """Return a program with `k` live locals across `k` exhaustive matches."""
    # Each local stays live past all `k` matches. Each match ends in an `Unreachable` fail block.
    locals_ = "".join(f"    let live{tag(i)} = [0]\n" for i in range(k))
    one_match = (
        "    match t {\n        Tag.A(v) => total += v\n        Tag.B(v) => total += v\n    }\n"
    )
    matches = one_match * k
    uses = "".join(f"    total += live{tag(i)}.len()\n" for i in range(k))
    return (
        "enum Tag {\n    A(i64)\n    B(i64)\n}\n\n"
        "fn main(args: [string]) {\n"
        "    let stop = args.len()\n"
        "    let t = if stop == 0 { Tag.A(1) } else { Tag.B(2) }\n"
        "    let mut total = stop\n"
        + one_match
        + locals_
        + matches
        + uses
        + '    print("{total}")\n}\n'
    )


def optional_depth(k: int) -> str:
    """Return a program with an optional type of `k + 1` layers."""
    # An optional of k + 1 layers in a struct field and in a parameter. An array has a niche
    # for one layer only. Each layer past the first is a `{ flag, value }` pair, which codegen
    # lays out and counts one layer at a time (#461).
    q = "?" * (k + 1)
    return (
        f"struct Holder {{\n    xs: [i64]{q}\n}}\n\n"
        f"fn store(mut h: Holder, xs: [i64]{q}) {{\n    h.xs = xs\n}}\n\n"
        "fn main() {\n    let mut h = Holder(xs: None)\n    store(mut h, None)\n"
        "    print(h.xs == None)\n}\n"
    )


def alias_chain(k: int) -> str:
    """Return a program with a chain of `k + 1` aliases that each name the one before twice."""
    # A chain of k + 1 aliases, each of which names the one before it twice. Types are interned, so
    # the chain has k + 1 distinct types, but it has 2^k paths. The checker walks that read a field
    # type must visit each distinct type once. The chain `Ak` is in the field of a struct and in
    # the payloads of an enum, as a value, an optional and an array. The chain `Bk<T>` is the
    # payload of the generic enum `G<T>`, which `lower_enums` reads. Main builds each variant of `P`
    # and each type, and reads them, so that size 0 has no W0011, W0012, W0013 or W0014.
    t = tag
    a = [f"type A{t(0)} = P<i64, i64>"] + [
        f"type A{t(i)} = P<A{t(i - 1)}, A{t(i - 1)}>" for i in range(1, k + 1)
    ]
    b = [f"type B{t(0)}<T> = P<T, T>"] + [
        f"type B{t(i)}<T> = P<B{t(i - 1)}<T>, B{t(i - 1)}<T>>" for i in range(1, k + 1)
    ]
    lets = [f"    let a{t(0)}: A{t(0)} = P.Y(2)"] + [
        f"    let a{t(i)}: A{t(i)} = P.X(a{t(i - 1)})" for i in range(1, k + 1)
    ]
    lets += [f"    let b{t(0)}: B{t(0)}<i64> = P.X(1)"] + [
        f"    let b{t(i)}: B{t(i)}<i64> = P.X(b{t(i - 1)})" for i in range(1, k + 1)
    ]
    last, top = f"A{t(k)}", f"a{t(k)}"
    return (
        "enum P<A, B> {\n    X(A)\n    Y(B)\n}\n\n" + "\n".join(a) + "\n" + "\n".join(b) + "\n\n"
        f"struct C {{\n    v: {last}\n    o: {last}?\n}}\n\n"
        f"enum E {{\n    V({last})\n    W([{last}])\n}}\n\n"
        f"enum G<T> {{\n    V(B{t(k)}<T>)\n    W\n}}\n\n"
        "fn main() {\n" + "\n".join(lets) + "\n"
        f"    let c = C(v: {top}, o: {top})\n    let es = [E.V({top}), E.W([{top}])]\n"
        f"    let gs = [G.V(b{t(k)}), G.W]\n"
        "    print(c.o == None)\n    print(shape(c.v))\n"
        "    for e in es {\n        match e {\n            E.V(x) => print(shape(x))\n"
        "            E.W(xs) => print(xs.len())\n        }\n    }\n"
        "    for g in gs {\n        match g {\n            G.V(q) => print(shape(q))\n"
        "            G.W => print(0)\n        }\n    }\n}\n\n"
        "fn shape<A, B>(p: P<A, B>) -> i64 {\n    match p {\n        P.X(_) => 1\n"
        "        P.Y(_) => 2\n    }\n}\n"
    )


def prints(k: int) -> str:
    """Return a program whose `main` is one block of `k` `print` statements."""
    return "fn main() {\n" + "    print(1)\n" * k + "}\n"


def mutable_locals(k: int) -> str:
    """Return a program whose `main` has `k` mutable locals, and then adds 1 to each."""
    lets = "".join(f"    let mut _x{tag(i)} = 0\n" for i in range(k))
    adds = "".join(f"    _x{tag(i)} += 1\n" for i in range(k))
    return "fn main() {\n" + lets + adds + '    print("done")\n}\n'


def nested_array_eq(k: int) -> str:
    """Return a program that compares two array literals of `k` nested layers with `==`."""
    literal = "[" * k + "1" + "]" * k
    return f"fn main() {{\n    let a = {literal}\n    let b = {literal}\n    print(a == b)\n}}\n"


def struct_fields(k: int) -> str:
    """Return a program with a struct of `k + 1` fields, built, read and printed."""
    # A struct of more than 32 `i64` fields is over 256 bytes. So it stays in memory (ADR 0048),
    # and no first-class aggregate of it reaches LLVM. `main` adds each field to `total`, so that
    # no size has a W0013. The print of the struct reads each field again.
    declared = "".join(f"    f{tag(i)}: i64\n" for i in range(k))
    given = "".join(f", f{tag(i)}: 1" for i in range(k))
    read = "    total += w.id\n" + "".join(f"    total += w.f{tag(i)}\n" for i in range(k))
    return (
        f"struct Wide {{\n    id: i64\n{declared}}}\n\n"
        f"fn main() {{\n    let w = Wide(id: 0{given})\n    let mut total = 0\n{read}"
        '    print("{total}")\n    print(w)\n}\n'
    )


def struct_equality(k: int) -> str:
    """Return a program that compares two structs of `k + 1` `i64` fields with `==`."""
    # The generated `==` compares the fields one by one, and it reads each field, so that no size
    # has a W0013.
    declared = "".join(f"    f{tag(i)}: i64\n" for i in range(k))
    given = "".join(f", f{tag(i)}: 1" for i in range(k))
    other = "".join(f", f{tag(i)}: 2" for i in range(k))
    return (
        f"struct Wide {{\n    id: i64\n{declared}}}\n\n"
        f"fn main() {{\n    let a = Wide(id: 0{given})\n    let b = Wide(id: 0{other})\n"
        "    print(a == b)\n    print(a != b)\n}\n"
    )


def struct_paths(k: int) -> str:
    """Return a program with `k + 1` structs that hold one another in a chain, and a path."""
    # `Level0` holds an `i64`, and each other level holds the level before it. So the value is
    # `k + 1` structs deep, and its path has `k + 1` fields. `main` writes the whole path and
    # reads it, so that no size has a W0013 or a W0002.
    levels = [f"struct Level{tag(0)} {{\n    v: i64\n}}\n"] + [
        f"struct Level{tag(i)} {{\n    p: Level{tag(i - 1)}\n}}\n" for i in range(1, k + 1)
    ]
    value = f"Level{tag(0)}(v: 0)"
    for i in range(1, k + 1):
        value = f"Level{tag(i)}(p: {value})"
    path = ".p" * k + ".v"
    return (
        "\n".join(levels) + f"\nfn main() {{\n    let mut s = {value}\n    s{path} = 1\n"
        f'    print("{{s{path}}}")\n}}\n'
    )


def struct_writes(k: int) -> str:
    """Return a program whose `main` has `2k` writes to struct paths, and compares the structs."""
    # `t.i.xs.push(i)` writes through an array field of a struct field, which makes the array
    # unique. `y.b.n = i` writes through the box of `b`, because `A` and `B` hold each other. `==`
    # on the struct is generated code, and `print` reads each field, so that no size has a W0013.
    # The first pair of writes is always there, so that size 0 has no W0002.
    writes = "    t.i.xs.push(0)\n    y.b.n = 0\n" + "".join(
        f"    t.i.xs.push({tag(i)})\n    y.b.n = {tag(i)}\n" for i in range(k)
    )
    return (
        "struct In {\n    n: i64\n    xs: [i64]\n}\n\n"
        "struct T {\n    i: In\n}\n\n"
        "struct A {\n    b: B\n}\n\n"
        "struct B {\n    a: A?\n    n: i64\n}\n\n"
        "fn main() {\n    let mut t = T(i: In(n: 0, xs: [0]))\n"
        "    let mut y = A(b: B(a: None, n: 0))\n"
        f"    let u = t\n    let v = y\n{writes}"
        "    print(t == u)\n    print(t)\n    print(y.b.n)\n    print(v)\n}\n"
    )


def never_built(k: int) -> str:
    """Return a program with `k` structs, `k - 1` aliases over them, `k` enums and a struct."""
    # The fixed point of `never_built` (`check/enums.rs`) runs over every enum and struct,
    # with the arguments each one gets. The `k` structs are the leaves of a balanced tree of
    # `k - 1` aliases through the enum `W`, so the root names `k` structs. Each of the `k` enums
    # holds the root, and so does the one struct. Without the extra struct, the cost grows with the
    # product of the enums and the leaf structs (`docs/register.md`, the `check::enums::Buildable`
    # row).
    # The struct is one more node. It must add no growth of its own. `main` builds both variants
    # of `W`, each leaf struct, each enum and the struct. It reads the field of the struct, so that
    # no size has a W0012, a W0013 or a W0014. Size 0 has no `W`.
    if k == 0:
        return "fn main() {}\n"
    names = [f"S{tag(i)}" for i in range(k)]
    # The children of each alias, and the aliases in the order they are declared.
    children: dict[str, tuple[str, str]] = {}
    level = names
    while len(level) > 1:
        paired = []
        for i in range(0, len(level) - 1, 2):
            alias = f"T{tag(len(children))}"
            children[alias] = (level[i], level[i + 1])
            paired.append(alias)
        level = paired + level[len(level) - len(level) % 2 :]
    root = level[0]

    def down(node: str, edge: int, variant: str) -> str:
        """Return the value of `node` along its left edge (`edge` 0) or its right one."""
        if node not in children:
            return f"{node}()"
        return f"W.{variant}(x: {down(children[node][edge], edge, variant)})"

    structs = "".join(f"struct {name} {{}}\n" for name in names)
    aliases = "".join(f"type {a} = W<{x}, {y}>\n" for a, (x, y) in children.items())
    enums = "".join(f"enum E{tag(i)} {{\n    V(x: {root})\n}}\n\n" for i in range(k))
    built = "".join(f"    let _e{tag(i)} = E{tag(i)}.V(x: a)\n" for i in range(k))
    made = "".join(f"    let _c{tag(i)} = {name}()\n" for i, name in enumerate(names))
    return (
        "enum W<A, B> {\n    A(x: A)\n    B(x: B)\n}\n\n"
        f"{structs}{aliases}\n{enums}struct S {{\n    r: {root}\n}}\n\n"
        f"fn main() {{\n    let a: {root} = {down(root, 0, 'A')}\n"
        f"    let b: {root} = {down(root, 1, 'B')}\n{built}{made}"
        "    let s = S(r: b)\n    let _r = s.r\n}\n"
    )


def constructor_type_parameters(k: int) -> str:
    """Return a program that builds a struct of `k + 1` type parameters under its written type.

    The row guards the join of a constructor under its written type: a join that walks the
    result one time for each type parameter is quadratic in the parameters. The counter test
    `a_constructor_of_many_type_parameters_should_note_each_lone_argument_once` guards the
    notes of the lone arguments.
    """
    params = ", ".join(["A", *(f"A{tag(i)}" for i in range(k))])
    fields = "    f: A\n" + "".join(f"    f{tag(i)}: A{tag(i)}\n" for i in range(k))
    written = ", ".join(["i64"] * (k + 1))
    given = "f: 1" + "".join(f", f{tag(i)}: 1" for i in range(k))
    # `main` adds each field to `total`, so that no size has a W0013.
    read = "".join(f"    total += t.f{tag(i)}\n" for i in range(k))
    return (
        f"struct Tup<{params}> {{\n{fields}}}\n\n"
        f"fn main() {{\n    let t: Tup<{written}> = Tup({given})\n    let mut total = 0\n"
        f'    total += t.f\n{read}    print("{{total}}")\n}}\n'
    )


def failed_bounds(k: int) -> str:
    """Return a program with `k` failed bounds in one alias, and `k` users of that alias."""
    params = ", ".join(["P", *(f"P{tag(i)}" for i in range(k))])
    arguments = ", ".join(["i64", *("C<i64>" for _ in range(k))])
    users = "".join(f"type U{tag(i)} = M\n" for i in range(k))
    return (
        "interface I {}\nstruct C<T: I> {}\n"
        f"struct Pack<{params}> {{}}\ntype M = Pack<{arguments}>\n{users}fn main() {{}}\n"
    )


def optional_wrap_chain(k: int) -> str:
    """Return a program with `k + 1` chained calls of `wrap<T>(t: T) -> T?` from a `char`."""
    lets = "".join(f"    let a{tag(i)} = wrap(a{tag(i - 1)})\n" for i in range(1, k + 2))
    return (
        "fn wrap<T>(t: T) -> T? {\n    t\n}\n\n"
        f"fn main() {{\n    let a{tag(0)} = 'a'\n{lets}    print(a{tag(k + 1)} == None)\n}}\n"
    )


def inline_chain(k: int) -> str:
    """Return a chain of `k` `@inline` functions written callees first, each with a loop."""
    parts = [f"@inline\nfn f{tag(0)}(x: i64) -> i64 {{\n    x + 1\n}}\n"]
    for i in range(1, k + 1):
        prev = f"f{tag(i - 1)}"
        parts.append(
            f"@inline\nfn f{tag(i)}(x: i64) -> i64 {{\n"
            f"    let mut acc = x\n"
            f"    let mut i = 0\n"
            f"    while i < 1 {{\n"
            f"        acc += {prev}(acc)\n"
            f"        i += 1\n"
            f"    }}\n"
            f"    acc\n"
            f"}}\n"
        )
    last = f"f{tag(k)}"
    parts.append(f"fn main() {{\n    print({last}(0))\n}}\n")
    return "\n".join(parts)


def filter_count_chain(k: int) -> str:
    """Return a program that chains `k + 1` `filter` adapters ending in `count()`."""
    # Size 0 keeps one `filter(...).count()` call so `n` and `total` are used cleanly.
    chain = ".filter(x => x % 2 == 0)" * (k + 1)
    return (
        "fn main(args: [string]) {\n"
        "    let n = args.len() + 10\n"
        f"    let total = (0..n){chain}.count()\n"
        '    print("{total}")\n'
        "}\n"
    )


def side_by_side_sum(k: int) -> str:
    """Return a program whose `main` adds `k + 1` side-by-side `xs.sum()` calls."""
    # Size 0 keeps one `xs.sum()` call so `xs` and `t` are used cleanly.
    lines = "".join(f"    t += xs.sum() + {tag(i)}\n" for i in range(k + 1))
    return (
        "fn main() {\n"
        '    let n = (read_line() ?? "").len()\n'
        "    let xs = [n, n + 1, n + 2]\n"
        "    let mut t = 0\n"
        f"{lines}"
        "    print(t)\n"
        "}\n"
    )


def result_fallbacks(k: int) -> str:
    """Return a program whose `main` runs `k + 1` side-by-side `r ?? d` expressions."""
    # Size 0 keeps one fallback so `step` and `total` are used cleanly.
    lines = "".join(f"    total += step(n + {tag(i)}) ?? {tag(i)}\n" for i in range(k + 1))
    return (
        "@noinline\n"
        "fn step(n: i64) -> i64 | string {\n"
        "    if n % 2 == 0 {\n"
        "        Ok(n)\n"
        "    } else {\n"
        '        Err("odd")\n'
        "    }\n"
        "}\n\n"
        "fn main(args: [string]) {\n"
        "    let n = args.len()\n"
        "    let mut total = 0\n"
        f"{lines}"
        '    print("{total}")\n'
        "}\n"
    )


def question_chain(k: int) -> str:
    """Return a program with a chain of `k + 1` result functions linked by `?`."""
    funs = [
        (
            "@noinline\n"
            f"fn step{tag(0)}(n: i64) -> i64 | string {{\n"
            "    if n < 0 {\n"
            '        fail "neg"\n'
            "    }\n"
            "    n + 1\n"
            "}\n"
        )
    ]
    funs += [
        f"@noinline\nfn step{tag(i)}(n: i64) -> i64 | string {{\n    step{tag(i - 1)}(n)? + 1\n}}\n"
        for i in range(1, k + 1)
    ]
    return (
        "\n".join(funs)
        + "\nfn main(args: [string]) {\n"
        + f"    match step{tag(k)}(args.len()) {{\n"
        + '        Ok(v) => print("{v}")\n'
        + "        Err(e) => eprint(e)\n"
        + "    }\n"
        + "}\n"
    )


def questions_side_by_side(k: int) -> str:
    """Return a program whose `run` executes `k + 1` side-by-side `step(...) ?` calls."""
    lines = "".join(f"    total += step(n + {tag(i)})?\n" for i in range(k + 1))
    return (
        "@noinline\n"
        "fn step(n: i64) -> i64 | string {\n"
        "    if n < 0 {\n"
        '        fail "neg"\n'
        "    }\n"
        "    n\n"
        "}\n\n"
        "fn run(n: i64) -> i64 | string {\n"
        "    let mut total = 0\n"
        f"{lines}"
        "    total\n"
        "}\n\n"
        "fn main(args: [string]) {\n"
        "    match run(args.len()) {\n"
        '        Ok(v) => print("{v}")\n'
        "        Err(e) => eprint(e)\n"
        "    }\n"
        "}\n"
    )


def asserts(k: int) -> str:
    """Return a program whose `main` runs `k` comparison `assert` statements side by side."""
    # Exercises comparison `assert` branches and cold failure formatting at -O2.
    # `@noinline` `val` gives each check a distinct SSA value so LLVM's InstCombine
    # `isKnownNonEqual` does not scan all earlier conditions on one shared value.
    lines = "".join(f"    assert(val(n) != 1{tag(i)})\n" for i in range(k))
    return (
        "@noinline\n"
        "fn val(x: i64) -> i64 {\n"
        "    x\n"
        "}\n\n"
        "fn main(args: [string]) {\n"
        "    let n = val(args.len())\n"
        f"{lines}"
        '    print("{n}")\n'
        "}\n"
    )


def is_chain(k: int) -> str:
    """Return a program with `k + 1` side-by-side `is` pattern checks in one function."""
    # Distinct bounds with `@noinline` `pick` keep `-O2` from folding the pattern tests.
    # Size 0 keeps one check so `n` and `hits` stay used without warnings.
    steps = "".join(
        f"    if pick(n + 1{tag(i)}) is Plus | Minus | Num(1..=1{tag(i)}) {{\n"
        "        hits += 1\n"
        "    }\n"
        for i in range(k + 1)
    )
    return (
        "enum Tok {\n    Plus\n    Minus\n    Num(i64)\n}\n\n"
        "@noinline\n"
        "fn pick(n: i64) -> Tok {\n"
        "    if n % 3 == 0 { .Plus } else if n % 3 == 1 { .Minus } else { .Num(n) }\n"
        "}\n\n"
        "fn main(args: [string]) {\n"
        "    let n = args.len()\n"
        "    let mut hits = 0\n"
        f"{steps}"
        '    print("{hits}")\n'
        "}\n"
    )


def let_chain(k: int) -> str:
    """Return a program with `k + 1` multi-clause `if let ... && ...` chains in one function."""
    # `@noinline` helpers keep `-O2` from folding clauses across chains.
    # Size 0 keeps one chain so `n`, `hits`, and both helpers stay used without warnings.
    steps = "".join(
        f"    if let a = maybe(n + 1{tag(i)}) && a >= 0 && let Val(b) = wrap(a) {{\n"
        "        hits += b\n"
        "    }\n"
        for i in range(k + 1)
    )
    return (
        "enum Boxed {\n    Val(i64)\n    Empty\n}\n\n"
        "@noinline\n"
        "fn maybe(n: i64) -> i64? {\n"
        "    if n % 2 == 0 { n } else { None }\n"
        "}\n\n"
        "@noinline\n"
        "fn wrap(n: i64) -> Boxed {\n"
        "    if n % 3 == 0 { .Empty } else { .Val(n) }\n"
        "}\n\n"
        "fn main(args: [string]) {\n"
        "    let n = args.len()\n"
        "    let mut hits = 0\n"
        f"{steps}"
        '    print("{hits}")\n'
        "}\n"
    )


def cond_or_drops(k: int) -> str:
    """Return a program with `k + 1` `||` integer tests and 16 strings used only in `else`."""
    # Fixed `m = 16` dying strings expose `k * m` edge-drop duplication when drops do not hoist.
    # With `n = 25`, `8n + 1 = 201` stays below the parser nesting limit of 256 (E0071).
    # Fixed-width 5-digit constants keep program text growth strictly linear at 2.00x per step.
    cond = " || ".join(f"x == {10000 + i * 2}" for i in range(k + 1))
    m = 16
    lets = "".join(f'    let s{tag(i)} = seed + "{tag(i)}"\n' for i in range(m))
    used = " + ".join(f"s{tag(i)}.len()" for i in range(m))
    return (
        "fn main(args: [string]) {\n"
        '    let seed = if args.len() > 0 { args[0] } else { "s" }\n'
        "    let x = args.len() + 1000\n"
        f"{lets}"
        f"    if {cond} {{\n"
        '        print("hit")\n'
        "    } else {\n"
        f"        let total = {used}\n"
        '        print("{total}")\n'
        "    }\n"
        "}\n"
    )


# The name of a shape, its `n` and the program at a size. The sizes are 0, n, 2n, 4n and 8n.
SHAPES = {
    "functions": (250, functions),
    "statements": (250, statements),
    "expression depth": (12, expression_depth),
    "block depth": (12, block_depth),
    "generic call depth": (24, generic_call_depth),
    "array literal depth": (24, array_literal_depth),
    "array literal width": (250, array_literal_width),
    # n = 100: the base is superlinear (2.64, 2.53, 2.84). The head is linear at r3 = 2.14, below
    # the bound 2.3, so the verdict does not rest on the fall rule.
    "string literal width": (100, string_literal_width),
    "match arms": (50, match_arms),
    # n = 30: each `else if` is one level deeper, and 8n levels stay under the limit of 256 (E0071).
    "else-if chain with a result type": (30, else_if_chain),
    "fields": (50, fields),
    "conformers": (50, conformers),
    "type depth": (24, type_depth),
    "interpolations": (50, interpolations),
    "distinct interpolations": (500, distinct_interpolations),
    "interleaved interpolations": (1000, interleaved_interpolations),
    "string interpolations": (50, string_interpolations),
    "live locals": (50, live_locals),
    "method chain": (24, method_chain),
    "float left": (12, float_left),
    "string left": (12, string_left),
    "string call depth": (12, string_call_depth),
    "string statements": (10, string_statements),
    "comments": (250, comments),
    "mut parameters": (250, mut_parameters),
    "mut returns": (250, mut_returns),
    "mut call width": (1000, mut_call_width),
    "mut take width": (250, mut_take_width),
    "mut take pairs": (50, mut_take_pairs),
    "mut self calls": (250, mut_self_calls),
    # n = 10: 8n steps of three levels each stay under the nesting limit of 256 (E0071).
    "mut self chain": (10, mut_self_chain),
    "mut exits": (25, mut_exits),
    "owned exits": (25, owned_exits),
    "live locals panics": (25, live_locals_panics),
    "live locals matches": (25, live_locals_matches),
    "alias chain": (12, alias_chain),
    "optional depth": (24, optional_depth),
    "prints": (250, prints),
    "mutable locals": (250, mutable_locals),
    "nested array ==": (5, nested_array_eq),
    "failed bounds": (64, failed_bounds),
    "constructor type parameters": (100, constructor_type_parameters),
    "struct fields": (50, struct_fields),
    "struct paths": (24, struct_paths),
    "struct writes": (100, struct_writes),
    "struct ==": (50, struct_equality),
    "never built": (16, never_built),
    "array literal depth beside []": (24, array_literal_depth_beside_empty),
    "array fill depth": (24, array_fill_depth),
    # n = 15: 8n levels stay under the nesting limit of 256 (E0071).
    "coalesce depth": (15, coalesce_depth),
    "coalesce depth to an optional": (15, coalesce_depth_to_optional),
    "open call chain": (24, open_call_chain),
    "unannotated array with None": (1000, unannotated_array_with_none),
    "open let chain": (250, open_let_chain),
    "open pair nest": (24, open_pair_nest),
    "optional wrap chain": (100, optional_wrap_chain),
    "local array chain": (24, local_array_chain),
    "open lets then closes": (250, open_lets_then_closes),
    "string fills": (50, string_fills),
    "int fills": (50, int_fills),
    "any mut self": (250, any_mut_self),
    "call value chain": (250, call_value_chain),
    "safe chain depth": (15, safe_chain_depth),
    "safe chain writes": (50, safe_chain_writes),
    "safe chain mut self": (50, safe_chain_mut_self),
    "many moves": (100, many_moves),
    # n = 15: 8n nested loops stay under the parser nesting limit of 256 (E0071).
    "nested loop moves": (15, nested_loop_moves),
    "mixed index overlap": (25, mixed_index_overlap),
    "array pop": (100, array_pop),
    "field move": (100, field_move),
    "boxed optional reuse": (50, boxed_optional_reuse),
    "string words": (50, string_words),
    "string lines": (50, string_lines),
    # n = 300: each level adds 9 allocas and 7 blocks. The inlined `main` passes `MEM2REG_LIMIT`
    # from depth 282. Every non-zero size marks `sisu.main` `optnone` on the second size check.
    "inline chain": (300, inline_chain),
    "shift chain": (100, shift_chain),
    "shift bitset": (100, shift_bitset),
    "from_le_bytes chain": (100, from_le_bytes_chain),
    # n = 4: 8n = 32 chained `filter` adapters.
    "filter count chain": (4, filter_count_chain),
    # n = 100: 8n = 800 side-by-side `xs.sum()` calls in `main`.
    "side-by-side sum": (100, side_by_side_sum),
    "result fallbacks": (100, result_fallbacks),
    "asserts": (250, asserts),
    "question chain": (250, question_chain),
    "questions side by side": (250, questions_side_by_side),
    "is chain": (100, is_chain),
    "let chain": (100, let_chain),
    "cond or drops": (25, cond_or_drops),
}


# The numbers of the rule. They are exact fractions: a float would turn `2.45 - 0.05` into
# 2.4000000000000004, and a ratio on a boundary would fall on the wrong side.
SUPERLINEAR_R3 = Fraction("2.3")
SUPERLINEAR_R2 = Fraction("2.1")
FALL_ALLOWED = Fraction("0.05")
STEEP = Fraction(3)
KEPT_R3 = Fraction("2.15")
FALL_FIXED = Fraction("0.15")


def judge(growth: list[int], total_8n: int) -> tuple[str, list[Fraction | None]]:
    """Return the verdict for one stage, and its three ratios as exact fractions.

    `growth` is the growth at n, 2n, 4n and 8n. `total_8n` is the sum of the growth at 8n of the
    stages of its group (see `LLVM_STAGES`). A ratio is None when its divisor is 0 or less.

    The verdict is `not judged` when the growth at 8n is not positive, or is under 1% of `total_8n`.
    Else it is `no ratio` when a ratio is None. Else it is `superlinear` or `linear`.
    """
    ratios = [Fraction(b, a) if a > 0 else None for a, b in itertools.pairwise(growth)]
    if growth[3] <= 0 or growth[3] * 100 < total_8n:
        return "not judged", ratios
    r1, r2, r3 = ratios
    if r1 is None or r2 is None or r3 is None:
        return "no ratio", ratios
    if r3 > SUPERLINEAR_R3 and r2 >= SUPERLINEAR_R2 and (r3 >= r1 - FALL_ALLOWED or r3 >= STEEP):
        return "superlinear", ratios
    return "linear", ratios


def looks_fixed(verdict: str, ratios: list[Fraction | None]) -> bool:
    """Tell whether the stage of a known row is not superlinear any more, and not in the gap.

    The gap keeps a row from flapping when a change to the linear part moves a ratio a little.
    """
    if verdict in ("not judged", "no ratio", AS_AT_O0):
        return True
    r1, _, r3 = ratios
    # pyrefly: ignore[unsupported-operation]  only the verdicts in the line above have a None ratio
    return r3 < KEPT_R3 or (r3 < STEEP and r3 < r1 - FALL_FIXED)


KNOWN_PREFIX = "known case: "


def compare(
    verdicts: dict[tuple[str, str], tuple[str, list[Fraction | None]]],
    known: Sequence[tuple[str, str, int | str]],
    measured: set[str],
) -> tuple[list[str], list[str], int]:
    """Compare the verdicts with the known list.

    Return the lines for known cases, the lines for failures and the exit code. A row of `known`
    whose shape is not in `measured` is skipped.
    """
    rows = {(shape, stage): issue for shape, stage, issue in known}
    lines: list[str] = []
    failures: list[str] = []
    for (shape, stage), (verdict, _) in verdicts.items():
        if verdict == "superlinear" and (shape, stage) not in rows:
            failures.append(f"{shape}, {stage} is superlinear: open an issue and add a row")
    for (shape, stage), issue in rows.items():
        if shape not in measured:
            continue
        named = f"#{issue}" if isinstance(issue, int) else issue
        case = f"{shape}, {stage} ({named})"
        if looks_fixed(*verdicts[shape, stage]):
            failures.append(f"{named} looks fixed: remove its row ({shape}, {stage})")
        else:
            lines.append(KNOWN_PREFIX + case)
    return lines, failures, 1 if failures else 0


ANNOTATE_LINE = re.compile(r"^\s*([\d,]+) \(\s*[\d.]+%\)\s+(.*)$")
OBJECT_FIELD = re.compile(r" \[[^\]]*\]$")


def stage_counts(annotate: str, stages: list[tuple[str, str]] = STAGES) -> dict[str, int]:
    """Return the count of each stage, from the output of `callgrind_annotate`.

    A line is `<count> (<percent>)  <file>:<function> [<object>]`. A line without the object field
    is a row for an inlined file, not a function entry, and is skipped.

    A line counts for a stage when its function is the function of the stage. It also counts when
    the function has `.` and a suffix after it (an LTO clone). A closure of the function has
    another name and does not count. It raises Fail when a stage has no line or more than one.
    """
    rows = []
    for line in annotate.splitlines():
        match = ANNOTATE_LINE.match(line)
        if match is None or ":" not in match[2]:
            continue
        field = OBJECT_FIELD.search(match[2])
        if field is not None:
            where = match[2][: field.start()]
            rows.append((where, where.split(":", 1)[1], int(match[1].replace(",", ""))))
    counts: dict[str, int] = {}
    for stage, function in stages:
        found = [
            (where, count)
            for where, name, count in rows
            if name == function or name.startswith(function + ".")
        ]
        if not found:
            raise Fail(f"{function} is not in the callgrind output")
        if len(found) > 1:
            names = ", ".join(where for where, _ in found)
            raise Fail(f"{function} is in the callgrind output {len(found)} times: {names}")
        total = found[0][1]
        for extra in STAGE_EXTRAS.get(stage, ()):
            extra_found = [
                (where, count)
                for where, name, count in rows
                if name == extra or name.startswith(extra + ".")
            ]
            if len(extra_found) > 1:
                names = ", ".join(where for where, _ in extra_found)
                raise Fail(f"{extra} is in the callgrind output {len(extra_found)} times: {names}")
            if extra_found:
                total += extra_found[0][1]
        counts[stage] = total
    return counts


def is_count(value: object) -> bool:
    """Tell whether `value` is an integer. A boolean is not a count."""
    return type(value) is int


def invalid(data: object) -> str | None:
    """Return what is wrong with the structure of a counts file, or None."""
    shapes = data.get("shapes") if isinstance(data, dict) else None
    if not isinstance(shapes, dict):
        return 'it has no "shapes" object'
    for name, shape in shapes.items():
        sizes = shape.get("sizes") if isinstance(shape, dict) else None
        if not (
            isinstance(sizes, list)
            and len(sizes) == 5  # noqa: PLR2004  the sizes are 0, n, 2n, 4n and 8n
            and all(is_count(s) for s in sizes)
            and sizes[1] > 0
            and sizes == [0, sizes[1], 2 * sizes[1], 4 * sizes[1], 8 * sizes[1]]
        ):
            return f'{name}: "sizes" must be 0, n, 2n, 4n and 8n, with n above 0'
        stages = shape.get("counts")
        for stage, _ in STAGES:
            values = stages.get(stage) if isinstance(stages, dict) else None
            if not (
                isinstance(values, list)
                and len(values) == 5  # noqa: PLR2004  one count for each size
                and all(is_count(v) for v in values)
            ):
                return f'{name}: "counts" must have a list of 5 integers for {stage}'
    return None


def load(path: Path) -> dict[str, Any]:
    """Return the counts of an earlier run (`counts.json`).

    It raises Fail when the file is not valid.
    """
    try:
        data = json.loads(path.read_text())
    except (OSError, ValueError) as e:
        raise Fail(f"{path}: {e}") from None
    problem = invalid(data)
    if problem is not None:
        raise Fail(f"{path}: {problem}")
    return data


def verdicts(counts: dict[str, Any]) -> dict[tuple[str, str], tuple[str, list[Fraction | None]]]:
    """`judge` for each case and stage of `counts`: {(case, stage): (verdict, ratios)}.

    A case is a shape at -O0, or `<shape> -O2`. A stage that a -O2 case does not judge is AS_AT_O0.
    """
    result: dict[tuple[str, str], tuple[str, list[Fraction | None]]] = {}
    for case, data in counts["shapes"].items():
        growth = {
            stage: [c - data["counts"][stage][0] for c in data["counts"][stage][1:]]
            for stage, _ in STAGES
        }
        totals = {
            llvm: sum(g[3] for stage, g in growth.items() if (stage in LLVM_STAGES) == llvm)
            for llvm in (False, True)
        }
        for stage, _ in STAGES:
            if case.endswith(O2_SUFFIX) and stage not in O2_STAGES:
                result[case, stage] = (AS_AT_O0, [None, None, None])
            else:
                result[case, stage] = judge(growth[stage], totals[stage in LLVM_STAGES])
    return result


def table(
    counts: dict[str, Any], verdicts: dict[tuple[str, str], tuple[str, list[Fraction | None]]]
) -> str:
    """Return the markdown table of the run.

    It shows the growths, the ratios and the verdict of each stage.
    """
    lines = ["# Scaling sweep", ""]
    lines.extend(
        f"- {key}: {counts.get(key, 'unknown')}" for key in ("commit", "cpu", "valgrind", "glibc")
    )
    for shape, data in counts["shapes"].items():
        sizes = ", ".join(str(k) for k in data["sizes"])
        lines += [
            "",
            f"## {shape}",
            "",
            f"Sizes: {sizes}. Growth is the count less the count at size 0.",
            "",
            "| stage | g(n) | g(2n) | g(4n) | g(8n) | r1 | r2 | r3 | verdict |",
            "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |",
        ]
        for stage, _ in STAGES:
            cs = data["counts"][stage]
            verdict, ratios = verdicts[shape, stage]
            growth = [str(c - cs[0]) for c in cs[1:]]
            shown = ["-" if r is None else f"{float(r):.2f}" for r in ratios]
            lines.append(f"| {stage} | " + " | ".join(growth + shown) + f" | {verdict} |")
    return "\n".join(lines) + "\n"


def glibc() -> str:
    """Return the version of the C library, or `unknown`."""
    try:
        return os.confstr("CS_GNU_LIBC_VERSION") or "unknown"
    except (ValueError, OSError):
        return "unknown"


def cpu_model() -> str:
    """Return the model name of the first CPU, or `unknown`."""
    try:
        for line in Path("/proc/cpuinfo").read_text().splitlines():
            if line.startswith("model name"):
                return line.split(":", 1)[1].strip()
    except OSError:
        pass
    return "unknown"


def commit() -> str:
    """Return the short hash of HEAD in this repository, or `unknown`."""
    try:
        done = subprocess.run(
            ["git", "-C", str(ROOT), "rev-parse", "--short", "HEAD"],
            capture_output=True,
            text=True,
            check=False,
        )
    except OSError:
        return "unknown"
    return done.stdout.strip() if done.returncode == 0 and done.stdout.strip() else "unknown"


def check_clean(deadline: Deadline, sisu: str, path: Path, what: str) -> None:
    """Run `sisu check`. A failed command, or a diagnostic on stderr, raises Fail."""
    for line in deadline.run([sisu, "check", path], what).stderr.splitlines():
        match = DIAGNOSTIC.match(line)
        if match:
            raise Fail(f"{what}: {match[2]}")


def measure(args: argparse.Namespace, counts: dict[str, Any]) -> None:
    """Measure the shapes of `args`, and put each into `counts['shapes']` when it is done."""
    if shutil.which("valgrind") is None:
        raise Fail("valgrind is not on PATH")
    deadline = Deadline(args.time_bound)
    counts.update(commit=commit(), cpu=cpu_model(), glibc=glibc())
    counts["valgrind"] = deadline.run(
        ["valgrind", "--version"], "valgrind --version"
    ).stdout.splitlines()[0]
    for name in args.shapes or SHAPES:
        measure_shape(deadline, args, name, counts)


def expect_error(what: str, error: str | None, stderr: str) -> None:
    """Fails unless the only error code in `stderr` is `error`; `None` expects no error."""
    matches = (DIAGNOSTIC.match(row) for row in stderr.splitlines())
    errors = {m[2] for m in matches if m and m[1] == "error"}
    if error is not None and error not in errors:
        raise Fail(f"{what}: no error[{error}]\n{stderr[-500:]}")
    if others := sorted(errors - {error}):
        raise Fail(f"{what}: an error other than {error}: {', '.join(others)}")


def measure_shape(
    deadline: Deadline, args: argparse.Namespace, name: str, counts: dict[str, Any]
) -> None:
    """Measure the shape `name` at -O0, and at -O2 when it is in O2_SHAPES."""
    n, make = SHAPES[name]
    sizes = [0, n, 2 * n, 4 * n, 8 * n]
    directory = Path(args.out) / name.replace(" ", "-")
    directory.mkdir(parents=True, exist_ok=True)
    files = [directory / f"size-{k}.sisu" for k in sizes]
    for k, path in zip(sizes, files, strict=False):
        path.write_text(make(k))
    if name not in CHECK_ONLY:
        for k, path in ((sizes[0], files[0]), (sizes[-1], files[-1])):
            check_clean(deadline, args.sisu, path, f"{name}, size {k}")
    levels = [("", [])] + ([(O2_SUFFIX, ["-O2"])] if name in O2_SHAPES else [])
    for suffix, flags in levels:
        case = name + suffix
        per_stage: dict[str, list[int]] = {stage: [] for stage, _ in STAGES}
        with tempfile.TemporaryDirectory() as tmp:
            for k, path in zip(sizes, files, strict=False):
                what = f"{case}, size {k}"
                if args.keep_callgrind:
                    tag_o2 = "-o2" if flags else ""
                    profile = str(directory / f"callgrind-{k}{tag_o2}.out")
                else:
                    profile = str(Path(tmp, "callgrind.out"))
                callgrind = ["valgrind", "--tool=callgrind", f"--callgrind-out-file={profile}"]
                if name in CHECK_ONLY:
                    command = [*callgrind, args.sisu, "check", path]
                    run = deadline.run(command, what, stdout=subprocess.DEVNULL, check=False)
                    expected = 1 if k > 0 else 0
                    if run.returncode != expected:
                        code = f"exit code {run.returncode}, not {expected}"
                        raise Fail(f"{what}: {code}\n{run.stderr[-500:]}")
                    expect_error(what, CHECK_ONLY[name] if k > 0 else None, run.stderr)
                    annotated = deadline.run([*ANNOTATE, profile], what).stdout
                    found = stage_counts(annotated, CHECK_ONLY_STAGES)
                    found = {stage: found.get(stage, 0) for stage, _ in STAGES}
                else:
                    # One codegen unit: the default number of units grows with the program, and
                    # each unit repeats some work, so the sizes would not split the same way.
                    build = ["build", *flags, "--codegen-units", "1", path, "-o", Path(tmp, "out")]
                    deadline.run([*callgrind, args.sisu, *build], what, stdout=subprocess.DEVNULL)
                    found = stage_counts(deadline.run([*ANNOTATE, profile], what).stdout)
                for stage, count in found.items():
                    per_stage[stage].append(count)
        counts["shapes"][case] = {"sizes": sizes, "counts": per_stage}


def shape_list(text: str) -> list[str]:
    """Return the shapes of a `--shapes` value."""
    names = text.split(",")
    for name in names:
        if name not in SHAPES:
            raise argparse.ArgumentTypeError(f"{name!r} is not a shape: {', '.join(SHAPES)}")
    return names


def main(argv: list[str]) -> int:
    """Run the command line `argv`, and return the exit code."""
    parser = argparse.ArgumentParser(
        description="Find the shapes for which a stage is superlinear."
    )
    parser.add_argument(
        "--shapes", type=shape_list, help="the shapes to measure, separated by commas"
    )
    parser.add_argument(
        "--counts", help="read the counts.json of an earlier run, and measure nothing"
    )
    parser.add_argument(
        "--out", default=DEFAULT_OUT, help="the directory for table.md and counts.json"
    )
    parser.add_argument("--sisu", default=DEFAULT_SISU, help="the compiler")
    parser.add_argument("--time-bound", type=float, default=3600, help="seconds for the whole run")
    parser.add_argument(
        "--keep-callgrind",
        action="store_true",
        help="keep each callgrind output file in the shape directory under --out",
    )
    args = parser.parse_args(argv)
    counts: dict[str, Any] = {
        "commit": "unknown",
        "cpu": "unknown",
        "valgrind": "unknown",
        "glibc": "unknown",
        "shapes": {},
    }
    failure = None
    try:
        if args.counts:
            counts = load(Path(args.counts))
        else:
            measure(args, counts)
    except (Fail, OSError) as e:
        failure = str(e)
        if args.counts:
            # Write nothing: the output directory may hold the file that was read.
            print(f"scaling: {failure}", file=sys.stderr)
            return 1
    results = verdicts(counts)
    text = table(counts, results)
    print(text)
    out = Path(args.out)
    try:
        out.mkdir(parents=True, exist_ok=True)
        (out / "counts.json").write_text(json.dumps(counts, indent=2) + "\n")
        table_text = f"{text}\nscaling: {failure}\n" if failure else text
        (out / "table.md").write_text(table_text)
    except OSError as e:
        if failure:
            print(f"scaling: {failure}", file=sys.stderr)
        print(f"scaling: cannot write the report: {e}", file=sys.stderr)
        return 1
    if failure:
        print(f"scaling: {failure}", file=sys.stderr)
        return 1
    lines, failures, code = compare(results, KNOWN, set(counts["shapes"]))
    for line in lines:
        print(f"scaling: {line}")
        if os.environ.get("GITHUB_ACTIONS") == "true":
            print(f"::warning title=Known case::{line.removeprefix(KNOWN_PREFIX)}")
    for line in failures:
        print(f"scaling: {line}", file=sys.stderr)
    return code


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
