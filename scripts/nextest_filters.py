"""Check that each `test(...)` leaf of a nextest filter matches a test.

A filter that matches no test does nothing and says nothing: a renamed test then loses its
override. A `default-filter` is checked the same way. It also must leave out only the memory tests
(`DEFAULT_FILTER_OUT`) and the form matrix binary (`DEFAULT_FILTER_OUT_BINARY`). Then a loose leaf
cannot drop other tests from `make test`. It also checks that `build-runtime` covers each
`#[cfg(test)]` module in `crates/sisuc/src/` that calls `test_runtime`.

Usage: python3 nextest_filters.py CONFIG LIST_JSON
CONFIG is .config/nextest.toml. LIST_JSON is the output of
`cargo nextest list --workspace --message-format json`. It prints one line for each leaf that
matches no test. It prints one for each leaf that is not `=name` or a substring: nextest also has
/regex/, ~x and #glob, which this check does not read. It also prints one line for each test that
the default-filter leaves out and that is no memory test. It does the same for a binary that is
not the form matrix. It prints one for each memory test that the default-filter keeps. It prints
one line for each `#[cfg(test)]` module calling `test_runtime` without a matching `build-runtime`
prefix. It exits 1 when it prints a line. It prints each line where a stale leaf is. It skips an
override with a `platform` key. It prints nothing and exits 0 when every check passes.
"""

import json
import re
import sys
import tomllib
from pathlib import Path
from typing import Any

# nextest allows whitespace, a newline too, before `(`. A leaf runs to the first `)`; a regex leaf
# runs to its closing `/`, so that the message shows all of it.
LEAF = re.compile(r"\btest\s*\(\s*(/.*?/|[^)]*)\)")
# The names of the tests that a profile's `default-filter` may leave out.
DEFAULT_FILTER_OUT = ("memory::", "site_memory::")
# The binary of the form matrix, which `make form-matrix` and CI run, not `make test`.
DEFAULT_FILTER_OUT_BINARY = "sisuc::form_matrix"
# A TOML string or comment. Read in order, so a quote in a comment and a `#` in a string are no
# token.
TOKEN = re.compile(
    r"""'''.*?'''|\"\"\".*?\"\"\"|'[^'\n]*'|"(?:[^"\\\n]|\\.)*"|#[^\n]*""", re.DOTALL
)
# Comments, raw/byte/C/normal string literals, and single-char literals (not lifetimes).
RUST_NOISE = re.compile(
    r"""[bc]?r(#*)".*?"\1|[bc]?"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])'|/\*.*?\*/|//[^\n]*""",
    re.DOTALL,
)
CFG_TEST = re.compile(r"#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]")
MOD_DECL = re.compile(r"(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+(\w+)\s*([;{])")
TEST_RUNTIME_CALL = re.compile(r"\btest_runtime\s*\(")
FN_KEYWORD = re.compile(r"\bfn$")


def strip_rust(text: str) -> str:
    """Return Rust source with comments and literals replaced by spaces, keeping newlines."""
    return RUST_NOISE.sub(lambda match: re.sub(r"[^\n]", " ", match.group()), text)


def skip_attributes(code: str, start: int) -> int:
    """Return the index after whitespace and contiguous `#[...]` attributes from `start`."""
    pos = start
    length = len(code)
    while pos < length:
        while pos < length and code[pos].isspace():
            pos += 1
        if pos + 1 < length and code[pos] == "#" and code[pos + 1] == "[":
            depth = 0
            pos += 1
            while pos < length:
                if code[pos] == "[":
                    depth += 1
                elif code[pos] == "]":
                    depth -= 1
                    if depth == 0:
                        pos += 1
                        break
                pos += 1
        else:
            break
    return pos


def find_matching_brace(code: str, open_index: int) -> int:
    """Return the index of the `}` matching the `{` at `open_index`, or `len(code)`."""
    depth = 0
    for pos in range(open_index, len(code)):
        if code[pos] == "{":
            depth += 1
        elif code[pos] == "}":
            depth -= 1
            if depth == 0:
                return pos
    return len(code)


def _calls_test_runtime(code: str) -> bool:
    """Return whether stripped Rust code calls `test_runtime(` (not `fn test_runtime`)."""
    for match in TEST_RUNTIME_CALL.finditer(code):
        before = code[: match.start()].rstrip()
        if not FN_KEYWORD.search(before):
            return True
    return False


def _module_prefix(src_root: Path, path: Path) -> tuple[str, ...]:
    """Return the crate-relative module path segments for a Rust source file."""
    rel = path.relative_to(src_root)
    if rel.name in ("lib.rs", "main.rs"):
        return ()
    if rel.name == "mod.rs":
        return rel.parent.parts
    return (*rel.parent.parts, rel.stem)


def _out_of_line_runtime_files(src_root: Path, sub_dir: Path, mod_name: str) -> list[str]:
    """Return relative paths of out-of-line files under `mod_name` calling `test_runtime(`."""
    flat = sub_dir / f"{mod_name}.rs"
    dir_mod = sub_dir / mod_name / "mod.rs"
    if flat.is_file():
        files = [flat]
    elif dir_mod.is_file():
        files = sorted(dir_mod.parent.rglob("*.rs"))
    else:
        return []
    return [
        f.relative_to(src_root).as_posix()
        for f in files
        if _calls_test_runtime(strip_rust(f.read_text(encoding="utf-8")))
    ]


def _test_runtime_modules(src_root: Path) -> list[tuple[str, str]]:
    """Return sorted `(path, prefix::)` pairs for test modules that call `test_runtime(`.

    shortcut: this checks direct `test_runtime(` calls inside `#[cfg(test)]` modules and does
    not trace indirect standalone `#[cfg(test)] fn` helpers like `fuzz_program::stdout_of`.
    Upgrade when a second such helper is added.
    """
    found: set[tuple[str, str]] = set()
    for path in sorted(src_root.rglob("*.rs")):
        code = strip_rust(path.read_text(encoding="utf-8"))
        base = _module_prefix(src_root, path)
        sub_dir = (
            path.parent if path.name in ("mod.rs", "lib.rs", "main.rs") else path.parent / path.stem
        )
        for attr in CFG_TEST.finditer(code):
            pos = skip_attributes(code, attr.end())
            mod_match = MOD_DECL.match(code, pos)
            if mod_match is None:
                continue
            mod_name, delim = mod_match.group(1), mod_match.group(2)
            prefix = "::".join((*base, mod_name)) + "::"
            if delim == "{":
                open_brace = mod_match.end() - 1
                close_brace = find_matching_brace(code, open_brace)
                if _calls_test_runtime(code[open_brace + 1 : close_brace]):
                    found.add((path.relative_to(src_root).as_posix(), prefix))
            else:
                for rel_path in _out_of_line_runtime_files(src_root, sub_dir, mod_name):
                    found.add((rel_path, prefix))
    return sorted(found)


def runtime_filter_problems(config: dict[str, Any], src_root: Path) -> list[str]:
    """Return one line per `#[cfg(test)]` module calling `test_runtime(` without `build-runtime`."""
    runtime_leaves: list[str] = []
    for entry in config.get("profile", {}).get("default", {}).get("scripts", []):
        if "platform" not in entry and entry.get("setup") == "build-runtime":
            runtime_leaves += LEAF.findall(entry.get("filter", ""))
    lines: list[str] = []
    for rel_path, prefix in _test_runtime_modules(src_root):
        if not any(not leaf.startswith("=") and leaf in prefix for leaf in runtime_leaves):
            lines.append(
                f"{rel_path}: `#[cfg(test)]` module `{prefix}` calls `test_runtime(` "
                "but no `build-runtime` setup-script prefix covers it"
            )
    return lines


def leaves(config: dict[str, Any]) -> list[str]:
    """Return the argument of each `test(...)` leaf of each override, script and default filter.

    Each argument comes once, as the parsed TOML holds it. nextest trims the space before an
    argument, not the space after it.

    shortcut: the check runs on the Linux list only, so an override with a `platform` key is
    skipped. Upgrade when a platform override is added, to one list for each platform.
    """
    found: list[str] = []
    for profile in config.get("profile", {}).values():
        found += LEAF.findall(profile.get("default-filter", ""))
        for table in ("overrides", "scripts"):
            for entry in profile.get(table, []):
                if "platform" not in entry:
                    found += LEAF.findall(entry.get("filter", ""))
    return list(dict.fromkeys(found))


def lines_of(text: str, wanted: set[str]) -> dict[str, set[int]]:
    """Return the lines of the config text, outside its comments, where each `wanted` argument is.

    The argument stands in a `test(...)` leaf. A leaf is on the line of its `test`. One pass: the
    lines are counted from one leaf to the next.

    shortcut: the text is not the parsed value, so a leaf that an escape or a line continuation
    spells is not found, and the caller reports line 1. A leaf of a platform override, or in a key
    other than `filter`, is reported on its line too.
    """
    code = TOKEN.sub(lambda token: "" if token.group().startswith("#") else token.group(), text)
    found: dict[str, set[int]] = {}
    line = start = 0
    for leaf in LEAF.finditer(code):
        line += code.count("\n", start, leaf.start())
        start = leaf.start()
        if leaf.group(1) in wanted:
            found.setdefault(leaf.group(1), set()).add(line + 1)
    return found


def problem(leaf: str, names: list[str]) -> str | None:
    """Return what is wrong with a leaf, or None."""
    # shortcut: a leaf is matched against every binary, not the one its filter names, so a rename
    # in another binary can hide behind a leaf of the same text; scope by `binary(...)` then.
    if leaf.startswith(("/", "~", "#")) or "\\" in leaf:
        return "is not a name leaf; use test(=name) or test(substring)"
    found = leaf[1:] in names if leaf.startswith("=") else any(leaf in name for name in names)
    return None if found else "matches no test; the test was renamed or deleted"


def check(config_path: str, list_path: str, src_root: Path | None = None) -> list[str]:
    """Return one line for each bad leaf, and one for each test the default-filter treats wrongly.

    A wrong case is a test left out that is not a memory test, or a memory test that is kept.
    Another wrong case is a whole binary left out that is not the form matrix. When `src_root` is
    given, also report each `#[cfg(test)]` module calling `test_runtime(` without `build-runtime`.
    """
    raw = Path(config_path).read_bytes()
    suites = json.loads(Path(list_path).read_text(encoding="utf-8"))["rust-suites"]
    names = [name for suite in suites.values() for name in suite.get("testcases", {})]
    text = raw.decode("utf-8")
    config = tomllib.loads(text)
    wrong = {leaf: why for leaf in leaves(config) if (why := problem(leaf, names))}
    where = lines_of(text, set(wrong))
    found = [
        f"{config_path}:{line}: filter leaf `test({leaf})` {wrong[leaf]}"
        for line, leaf in sorted((line, leaf) for leaf in wrong for line in where.get(leaf, {1}))
    ] + default_filter_problems(suites)
    if src_root is not None:
        found += runtime_filter_problems(config, src_root)
    return found


def default_filter_problems(suites: dict[str, Any]) -> list[str]:
    """Return one line for each wrong case: a memory test kept, or another test left out.

    nextest lists a binary that the default-filter leaves out with no tests. Every memory test is
    in a binary that has other tests, so such a binary is always wrong. The form matrix binary is
    the one exception.
    """
    lines: list[str] = []
    for suite_name, suite in suites.items():
        if (
            suite.get("status") == "skipped-default-filter"
            and suite_name != DEFAULT_FILTER_OUT_BINARY
        ):
            lines.append(f"{suite_name}: the default-filter leaves out the whole binary")
        for name, case in suite.get("testcases", {}).items():
            match = case.get("filter-match", {})
            status, reason = match.get("status"), match.get("reason")
            is_memory = name.startswith(DEFAULT_FILTER_OUT)
            if (status, reason) == ("mismatch", "default-filter") and not is_memory:
                lines.append(
                    f"{suite_name} {name}: the default-filter leaves it out, "
                    "and only memory tests may be left out"
                )
            elif status == "matches" and is_memory:
                lines.append(f"{suite_name} {name}: the default-filter keeps this memory test")
    return lines


def main(argv: list[str]) -> int:
    """Print one line for each bad leaf in the config, and return the exit code."""
    if len(argv) != 2:  # noqa: PLR2004  the config and the list of the usage line
        print(__doc__)
        return 2
    candidate = Path(argv[0]).resolve().parent.parent / "crates/sisuc/src"
    src_root = candidate if candidate.is_dir() else None
    lines = check(*argv, src_root=src_root)
    if lines:
        print("\n".join(lines))
    return 1 if lines else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
