"""Reject a changed sentence of over 25 words in a comment, a docstring or Markdown.

A comment is a whole-line comment of Rust, Sisu, Python, shell or YAML.

Also reject a changed Python or shell comment or docstring line of over 100 columns.
`CODING_STANDARDS.md` (Writing) sets the sentence limit. A sentence that a change touches counts in
full, also over wrapped lines.

The check cannot tell an instruction, which has a limit of 20 words, from a description. It also
does not read diagnostic text in Rust strings or a comment after code. A review checks those.

Usage: python3 text_limits.py --diff REF FILE...

--diff checks each untracked FILE in full, and only changed lines of tracked files.
--whole checks each line of each FILE, such as a file that is not in Git:
python3 text_limits.py --whole FILE...
--pr-body checks each line of a pull request body and rejects pinned origin/main SHAs:
python3 text_limits.py --pr-body [--repo DIR] FILE...
--title checks a pull request title directly with no file paths:
python3 text_limits.py --title TITLE
"""

import argparse
import ast
import io
import os
import re
import subprocess
import sys
import tokenize
from pathlib import Path

SENTENCE = 25
WIDTH = 100

NON_SPACE = re.compile(r"\S+")
LINK = re.compile(r"\[([^\]]*)\]\([^)]*\)")
# Each of these starts a new block, because the line before it often has no full stop.
STARTS_BLOCK = re.compile(
    r"([-*+] |\d+[.)] |GIVEN\b|WHEN\b|THEN\b|AND\b|BUT\b|Examples\b|Scenario\b)"
)
FENCE = re.compile(r"\s*(```|~~~)")
# A full stop, question mark or exclamation mark always ends a count. A semicolon or colon ends a
# count only outside parentheses, so a long parenthetical list still trips the limit.
ENDS_SENTENCE = re.compile(r"[.!?][)\]\"'*_]*$")
ENDS_CLAUSE = re.compile(r"[;:][)\]\"'*_]*$")
# A heading, an HTML comment or a table row, in Markdown or in a comment.
NOT_PROSE = ("#", "<!--", "|")
HUNK = re.compile(r"@@ -\S+ \+(\d+)(?:,(\d+))? @@")
# Double-quoted mentions (such as a style rule naming a banned word) stay out of the check.
QUOTED = re.compile(r'"[^"]*"')
# A YAML block scalar indicator, such as `|`, `>-`, or `|2 # comment`.
YAML_BLOCK_SCALAR = re.compile(r"[|>](?:[+-](?P<d1>[1-9])?|(?P<d2>[1-9])[+-]?)?(?:\s+(?:#.*)?)?$")
BANNED_PHRASES: tuple[tuple[re.Pattern[str], str], ...] = (
    (re.compile(r"\bblast\s+radius\b", re.IGNORECASE), 'use "impact"'),
    (re.compile(r"\bleverag(?:e[ds]?|ing)\b", re.IGNORECASE), 'use "use"'),
    (re.compile(r"\butili[sz](?:e[ds]?|ing)\b", re.IGNORECASE), 'use "use"'),
)
PR_GLOSSARY_TERMS: tuple[tuple[re.Pattern[str], str], ...] = (
    (re.compile(r"\brefcounts?\b", re.IGNORECASE), 'use "reference count"'),
    (re.compile(r"\bMIR\b"), 'use lowercase "mir"'),
    (re.compile(r"\bTIR\b"), 'use lowercase "tir"'),
)
# `origin/main` immediately paired with a commit SHA, excluding `..` / `...` ranges.
ORIGIN_MAIN_SHA = re.compile(
    r"\borigin/main`?(?:\s*(?:@\s*|\(\s*|`\s*|:\s*)|\s+)`?([0-9a-fA-F]{7,40})\b"
)
# `BASE=<sha>` in PR body prose or commands.
BASE_SHA = re.compile(r"\bBASE=([0-9a-fA-F]{7,40})\b")
REVIEW_EDGE_CASES = ".agents/skills/review-sisu/edge-cases.md"


def outside_fences(numbered: list[tuple[int, str]]) -> list[tuple[int, str]]:
    """Return the lines that are not in a fenced code block."""
    kept = []
    fenced = False
    for n, text in numbered:
        if FENCE.match(text):
            fenced = not fenced
        elif not fenced:
            kept.append((n, text))
    return kept


def python_prose(lines: list[str]) -> list[tuple[int, str]]:
    """Return the whole-line comments and the docstrings of Python source.

    The result is empty when the source does not parse.
    """
    source = "".join(lines)
    found = []
    try:
        found.extend(
            (token.start[0], token.string.lstrip("#").strip())
            for token in tokenize.generate_tokens(io.StringIO(source).readline)
            if token.type == tokenize.COMMENT
            and token.line.lstrip().startswith("#")
            and not token.string.startswith("#!")
        )
        nodes = (ast.Module, ast.ClassDef, ast.FunctionDef, ast.AsyncFunctionDef)
        for node in ast.walk(ast.parse(source)):
            if isinstance(node, nodes) and ast.get_docstring(node, clean=False) is not None:
                first = node.body[0]
                found.extend(
                    (n, lines[n - 1].strip().strip('"').strip("'").strip())
                    for n in range(first.lineno, (first.end_lineno or first.lineno) + 1)
                )
    except (SyntaxError, tokenize.TokenError):
        return []
    return sorted(found)


def yaml_quote_close(line: str, start: int, quote: str) -> int | None:
    """Return the index of the closing `quote` in `line` from `start`, or None."""
    j, n = start, len(line)
    while j < n:
        if quote == '"' and line[j] == "\\":
            j += 2
            continue
        if line[j] == quote:
            if quote == "'" and j + 1 < n and line[j + 1] == "'":
                j += 2
                continue
            return j
        j += 1
    return None


def yaml_quoted_key_end(line: str, start: int) -> int | None:
    """Return the index of the `:` after a quoted YAML key at `start`, or None."""
    close = yaml_quote_close(line, start + 1, line[start])
    if close is None:
        return None
    end = close + 1
    return end if end < len(line) and line[end] == ":" else None


def yaml_mapping_key_end(line: str, start: int) -> int | None:
    """Return the index of the `:` ending a YAML mapping key at `start`, or None."""
    ch = line[start]
    if ch in ("#", ":"):
        return None
    if ch in ('"', "'"):
        return yaml_quoted_key_end(line, start)
    j, n = start, len(line)
    while j < n:
        if line[j] == ":" and j + 1 < n and line[j + 1].isspace():
            return j
        if line[j] == "#" and j > start and line[j - 1].isspace():
            return None
        j += 1
    return None


def yaml_skip_properties(line: str, start: int) -> int:
    """Skip YAML node properties (`&anchor`, `!tag`) and following spaces from `start`."""
    i, n = start, len(line)
    while i < n and line[i] in ("&", "!"):
        end = i
        while end < n and not line[end].isspace():
            end += 1
        if end == n:
            return i
        while end < n and line[end].isspace():
            end += 1
        i = end
    return i


def yaml_block_header(line: str) -> tuple[int, int | None] | None:
    """Return `(min_indent, block_indent)` for a YAML block scalar header, or None."""
    i = len(line) - len(line.lstrip(" "))
    n = len(line)
    last_dash: int | None = None
    while i + 1 < n and line[i] == "-" and line[i + 1] == " ":
        last_dash = i
        i += 2
        while i < n and line[i] == " ":
            i += 1
    if i >= n:
        return None
    val_start = yaml_skip_properties(line, i)
    if last_dash is not None and (match := YAML_BLOCK_SCALAR.match(line, val_start)):
        digit = match.group("d1") or match.group("d2")
        return last_dash, last_dash + int(digit) if digit else None
    key_end = yaml_mapping_key_end(line, val_start)
    if key_end is None:
        return None
    k = key_end + 1
    while k < n and line[k].isspace():
        k += 1
    if k == key_end + 1:
        return None
    k = yaml_skip_properties(line, k)
    match = YAML_BLOCK_SCALAR.match(line, k)
    if match is None:
        return None
    digit = match.group("d1") or match.group("d2")
    return val_start, val_start + int(digit) if digit else None


def yaml_unclosed_quote(line: str, start: int = 0) -> str | None:
    """Return the opening quote (`"` or `'`) if `line[start:]` leaves a YAML scalar unclosed."""
    i, n = start, len(line)
    can_start = True
    while i < n:
        ch = line[i]
        if ch.isspace():
            i += 1
            continue
        if ch == "#" and (i == start or line[i - 1].isspace()):
            return None
        if can_start and ch in ("&", "!"):
            next_i = yaml_skip_properties(line, i)
            if next_i == i:
                return None
            i = next_i
            continue
        if can_start and ch in ('"', "'"):
            close = yaml_quote_close(line, i + 1, ch)
            if close is None:
                return ch
            i = close + 1
            can_start = False
            continue
        if (
            (can_start and ch == "-" and (i + 1 == n or line[i + 1].isspace()))
            or (ch == ":" and (i + 1 == n or line[i + 1].isspace()))
            or ch in ("[", "{", ",", "]", "}")
        ):
            i += 1
            can_start = True
            continue
        can_start = False
        i += 1
    return None


def yaml_comments(numbered: list[tuple[int, str]]) -> list[tuple[int, str]]:
    """Return the whole-line `#` comments of YAML source, skipping block and quoted scalars."""
    found: list[tuple[int, str]] = []
    in_block = False
    min_indent = 0
    block_indent: int | None = None
    in_quote: str | None = None
    for n, text in numbered:
        if in_quote is not None:
            close = yaml_quote_close(text, 0, in_quote)
            if close is None:
                continue
            in_quote = yaml_unclosed_quote(text, close + 1)
            continue
        stripped = text.lstrip(" ")
        indent = len(text) - len(stripped)
        if in_block:
            if not stripped:
                continue
            if block_indent is None and indent > min_indent:
                block_indent = indent
                continue
            if block_indent is not None and indent >= block_indent:
                continue
            in_block = False
        if stripped.startswith("#"):
            found.append((n, stripped.lstrip("#").strip()))
        elif (header := yaml_block_header(text)) is not None:
            in_block = True
            min_indent, block_indent = header
        else:
            in_quote = yaml_unclosed_quote(text)
    return found


def prose(path: str, lines: list[str]) -> list[tuple[int, str]]:
    """Each line of prose in the file, as (line number, text)."""
    # shortcut: a line in a Rust string or a shell heredoc counts as a comment when it starts with
    # a comment mark. No tracked line does that. Read the strings if a false alarm comes.
    numbered = list(enumerate((line.rstrip("\n") for line in lines), 1))
    if path.endswith(".md"):
        body = numbered
        if lines and lines[0].startswith("---"):
            end = next((i for i, line in enumerate(lines[1:], 1) if line.startswith("---")), 0)
            body = numbered[end + 1 :]
        return outside_fences(body)
    if path.endswith(".py"):
        return outside_fences(python_prose(lines))
    if path.endswith((".rs", ".sisu")):
        comments = [
            (n, t.lstrip().lstrip("/!").strip()) for n, t in numbered if t.lstrip().startswith("//")
        ]
        return outside_fences(comments)
    if path.endswith(".sh"):
        return [
            (n, t.lstrip().lstrip("#").strip())
            for n, t in numbered
            if t.lstrip().startswith("#") and not t.startswith("#!")
        ]
    if path.endswith((".yml", ".yaml")):
        return outside_fences(yaml_comments(numbered))
    return []


def prose_paragraphs(
    numbered: list[tuple[int, str]],
    *,
    allow_not_prose: bool = False,
) -> list[tuple[bool, list[tuple[int, str]]]]:
    """Group lines into `(is_prose, lines)` paragraphs.

    Blank lines, line-number gaps and `NOT_PROSE` lines end the current paragraph.
    `NOT_PROSE` lines stay single-line non-prose blocks unless `allow_not_prose` is True.
    `STARTS_BLOCK` starts a new prose block.
    """
    paragraphs: list[tuple[bool, list[tuple[int, str]]]] = []
    current: list[tuple[int, str]] = []

    def flush() -> None:
        nonlocal current
        if current:
            paragraphs.append((True, current))
            current = []

    for n, text in numbered:
        stripped = text.lstrip()
        if not allow_not_prose and stripped.startswith(NOT_PROSE):
            flush()
            paragraphs.append((False, [(n, text)]))
        elif not text.strip():
            flush()
        elif not current or n != current[-1][0] + 1 or STARTS_BLOCK.match(stripped):
            flush()
            current = [(n, text)]
        else:
            current.append((n, text))
    flush()
    return paragraphs


def join_with_line_numbers(lines: list[tuple[int, str]]) -> tuple[str, list[int]]:
    """Join `(line_no, text)` pairs with newlines and return each character's line number."""
    parts: list[str] = []
    line_nos: list[int] = []
    for idx, (n, text) in enumerate(lines):
        if idx:
            parts.append("\n")
            line_nos.append(n)
        parts.append(text)
        line_nos.extend([n] * len(text))
    return "".join(parts), line_nos


def index_backtick_runs(text: str) -> dict[int, list[int]]:
    """Return start indices of exact backtick runs in `text`, grouped by run length."""
    runs: dict[int, list[int]] = {}
    i, end = 0, len(text)
    while i < end:
        if text[i] != "`":
            i += 1
            continue
        j = i
        while j < end and text[j] == "`":
            j += 1
        runs.setdefault(j - i, []).append(i)
        i = j
    return runs


def next_closing_tick(
    runs: dict[int, list[int]], cursors: dict[int, int], ticks: int, after: int
) -> int | None:
    """Return the first run of `ticks` backticks at or after `after`, advancing `cursors`."""
    positions = runs.get(ticks)
    if not positions:
        return None
    pos = cursors.get(ticks, 0)
    while pos < len(positions) and positions[pos] < after:
        pos += 1
    cursors[ticks] = pos
    return positions[pos] if pos < len(positions) else None


def mask_code_spans(
    lines: list[tuple[int, str]],
    *,
    changed: set[int] | None = None,
    replacement: str | None = None,
) -> tuple[str, list[int], list[bool]]:
    """Mask inline code spans across `lines` using exact backtick-run matching.

    When `replacement` is None, non-newline characters in each span are removed to keep line
    counts. Otherwise each span becomes `replacement`.
    """
    joined, line_nos = join_with_line_numbers(lines)
    active = changed or set()
    runs = index_backtick_runs(joined)
    cursors: dict[int, int] = {}
    out: list[str] = []
    out_lines: list[int] = []
    out_touched: list[bool] = []

    def emit(start: int, stop: int) -> None:
        out.append(joined[start:stop])
        out_lines.extend(line_nos[start:stop])
        out_touched.extend(ln in active for ln in line_nos[start:stop])

    i, end = 0, len(joined)
    while i < end:
        if joined[i : i + 2] in ("\\\\", "\\`"):
            emit(i, i + 2)
            i += 2
            continue
        if joined[i] != "`":
            emit(i, i + 1)
            i += 1
            continue
        j = i
        while j < end and joined[j] == "`":
            j += 1
        close = next_closing_tick(runs, cursors, j - i, j)
        if close is None:
            emit(i, j)
            i = j
            continue
        span_end = close + (j - i)
        if replacement is None:
            newlines = joined[i:span_end].count("\n")
            out.append("\n" * newlines)
            out_lines.extend([line_nos[i]] * newlines)
            out_touched.extend([False] * newlines)
        else:
            span_touched = any(line_nos[k] in active for k in range(i, span_end))
            out.append(replacement)
            out_lines.extend([line_nos[i]] * len(replacement))
            out_touched.extend([span_touched] * len(replacement))
        i = span_end
    return "".join(out), out_lines, out_touched


def strip_links(
    text: str, line_nos: list[int], touched: list[bool]
) -> tuple[str, list[int], list[bool]]:
    """Replace Markdown links with their label text while keeping line metadata."""
    out: list[str] = []
    out_lines: list[int] = []
    out_touched: list[bool] = []
    pos = 0
    for match in LINK.finditer(text):
        start, end = match.span()
        label_start, label_end = match.span(1)
        out.append(text[pos:start])
        out_lines.extend(line_nos[pos:start])
        out_touched.extend(touched[pos:start])
        link_touched = any(touched[start:end])
        out.append(text[label_start:label_end])
        out_lines.extend(line_nos[label_start:label_end])
        if link_touched:
            out_touched.extend([True] * (label_end - label_start))
        else:
            out_touched.extend(touched[label_start:label_end])
        pos = end
    out.append(text[pos:])
    out_lines.extend(line_nos[pos:])
    out_touched.extend(touched[pos:])
    return "".join(out), out_lines, out_touched


def long_sentences(
    numbered: list[tuple[int, str]],
    changed: set[int],
    *,
    allow_not_prose: bool = False,
) -> list[tuple[int, int]]:
    """Return each sentence over the limit with a changed line, as (first line, words).

    A gap in the line numbers, an empty line, a line of `NOT_PROSE` or a line that `STARTS_BLOCK`
    matches ends the sentence. Set `allow_not_prose` to check lines starting with `NOT_PROSE`.
    """
    found = []
    for is_prose, paragraph in prose_paragraphs(numbered, allow_not_prose=allow_not_prose):
        if not is_prose:
            continue
        masked, line_nos, touched_flags = mask_code_spans(
            paragraph, changed=changed, replacement="code"
        )
        plain, line_nos, touched_flags = strip_links(masked, line_nos, touched_flags)
        words = 0
        first = 0
        touched = False
        parens = 0
        for match in NON_SPACE.finditer(plain):
            word = match.group()
            start, stop = match.span()
            prefix = word.rstrip(")]\"'*_")
            parens_at_punct = max(0, parens + prefix.count("(") - prefix.count(")"))
            parens = max(0, parens + word.count("(") - word.count(")"))
            if not any(c.isalnum() for c in word):
                continue
            if words == 0:
                first = line_nos[start]
            words += 1
            touched = touched or any(touched_flags[start:stop])
            if ENDS_SENTENCE.search(word) or (parens_at_punct == 0 and ENDS_CLAUSE.search(word)):
                if words > SENTENCE and touched:
                    found.append((first, words))
                words = 0
                touched = False
                parens = 0
        if words > SENTENCE and touched:
            found.append((first, words))
    return found


def find_closing_ticks(line: str, start: int, ticks: int) -> int | None:
    """Return the index of the next exact run of `ticks` backticks in `line` from `start`."""
    k, end = start, len(line)
    while k < end:
        if line[k] != "`":
            k += 1
            continue
        run_end = k
        while run_end < end and line[run_end] == "`":
            run_end += 1
        if run_end - k == ticks:
            return k
        k = run_end
    return None


# An odd number of backslashes right before two backticks inside a 1-tick span (e.g. `\``).
ODD_ESCAPED_DOUBLE_TICK = re.compile(r"(?<!\\)(?:\\\\)*\\``")


def classify_single_span(span: str) -> str:
    """Return `"broken"`, `"odd"`, or `"ok"` for the text inside a single-backtick span."""
    if (len(span) - len(span.rstrip("\\"))) % 2 == 1:
        return "broken" if span.rstrip("\\").strip() else "odd"
    if ODD_ESCAPED_DOUBLE_TICK.search(span) is not None:
        return "odd"
    return "ok"


def has_escaped_backtick_in_code_span(line: str) -> bool:
    r"""Whether `line` has a single-backtick Markdown span broken by a `` \` `` escape."""
    i, end = 0, len(line)
    unclosed = False
    escaped_or_odd = False
    while i < end:
        if line[i : i + 2] == "\\\\":
            i += 2
            continue
        if line[i : i + 2] == "\\`":
            if escaped_or_odd and line[i + 2 : i + 3] == "`":
                return True
            escaped_or_odd = True
            i += 2
            continue
        if line[i] != "`":
            i += 1
            continue
        j = i
        while j < end and line[j] == "`":
            j += 1
        ticks = j - i
        close = find_closing_ticks(line, j, ticks)
        if close is None:
            unclosed = True
            i = j
            continue
        if ticks == 1:
            kind = classify_single_span(line[j:close])
            if kind == "broken":
                return True
            escaped_or_odd = escaped_or_odd or kind == "odd"
        i = close + ticks
    return unclosed and escaped_or_odd


def _prose_pattern_findings(  # noqa: PLR0913  shared helper for banned phrases and glossary terms
    path: str,
    numbered: list[tuple[int, str]],
    changed: set[int],
    patterns: tuple[tuple[re.Pattern[str], str], ...],
    label: str,
    *,
    allow_not_prose: bool = False,
) -> list[str]:
    """Return one finding per matching pattern on a changed prose line."""
    out: list[str] = []
    for _, paragraph in prose_paragraphs(numbered, allow_not_prose=allow_not_prose):
        masked, _, _ = mask_code_spans(paragraph)
        for (n, _), text in zip(paragraph, masked.split("\n"), strict=True):
            if n not in changed:
                continue
            plain = QUOTED.sub("", LINK.sub(r"\1", text))
            out.extend(
                f"{path}:{n}: {label} {match.group()!r}; {replacement}"
                for pattern, replacement in patterns
                for match in pattern.finditer(plain)
            )
    return out


def banned_phrases(
    path: str,
    numbered: list[tuple[int, str]],
    changed: set[int],
    *,
    allow_not_prose: bool = False,
) -> list[str]:
    """Return one finding per banned non-STE phrase on a changed prose line."""
    return _prose_pattern_findings(
        path,
        numbered,
        changed,
        BANNED_PHRASES,
        "non-STE phrase",
        allow_not_prose=allow_not_prose,
    )


def pr_glossary_findings(
    path: str,
    numbered: list[tuple[int, str]],
    changed: set[int],
    *,
    allow_not_prose: bool = False,
) -> list[str]:
    """Return one finding per banned PR glossary term on a changed prose line."""
    return _prose_pattern_findings(
        path,
        numbered,
        changed,
        PR_GLOSSARY_TERMS,
        "glossary term",
        allow_not_prose=allow_not_prose,
    )


def findings(path: str, lines: list[str], changed: set[int]) -> list[str]:
    """One line for each limit that a changed line breaks."""
    numbered = prose(path, lines)
    out = [
        f"{path}:{n}: a sentence has {words} words; the limit is {SENTENCE}: split it"
        for n, words in long_sentences(numbered, changed)
    ]
    out.extend(banned_phrases(path, numbered, changed))
    if path.endswith(".md"):
        for n, text in numbered:
            if n in changed and has_escaped_backtick_in_code_span(text):
                out.append(
                    f"{path}:{n}: single-backtick code span escapes a backtick with \\`: "
                    "use double backticks"
                )
    if path.endswith((".py", ".sh")):
        for n, _ in numbered:
            columns = len(lines[n - 1].rstrip("\n"))
            if n in changed and columns > WIDTH:
                out.append(f"{path}:{n}: a comment line has {columns} columns; wrap it at {WIDTH}")
    return out


def _is_commit(repo: Path, token: str) -> bool:
    """Tell whether TOKEN resolves to a commit in REPO."""
    return (
        subprocess.run(
            ["git", "-C", str(repo), "rev-parse", "--verify", "--quiet", f"{token}^{{commit}}"],
            capture_output=True,
            check=False,
        ).returncode
        == 0
    )


def pr_body_findings(path: str, lines: list[str], repo: Path) -> list[str]:
    """Return text-limit, glossary, and ref-pinning findings for a pull request body file."""
    check_path = path if path.endswith(".md") else f"{path}.md"
    all_lines = set(range(1, len(lines) + 1))
    raw = findings(check_path, lines, all_lines)
    raw.extend(pr_glossary_findings(check_path, prose(check_path, lines), all_lines))
    out = [item.replace(f"{check_path}:", f"{path}:", 1) for item in raw]
    for lineno, line in enumerate(lines, 1):
        for match in ORIGIN_MAIN_SHA.finditer(line):
            sha = match.group(1)
            if any(ch.isdigit() for ch in sha) or _is_commit(repo, sha):
                out.append(
                    f"{path}:{lineno}: do not pair origin/main with commit SHA "
                    f"{sha}; see {REVIEW_EDGE_CASES}"
                )
        for match in BASE_SHA.finditer(line):
            sha = match.group(1)
            result = subprocess.run(
                ["git", "-C", str(repo), "merge-base", "--is-ancestor", sha, "origin/main"],
                capture_output=True,
                check=False,
            )
            if result.returncode == 0:
                out.append(
                    f"{path}:{lineno}: BASE={sha} is an ancestor of origin/main; "
                    f"use BASE=origin/main (see {REVIEW_EDGE_CASES})"
                )
    return out


def pr_title_findings(title: str) -> list[str]:
    """Return text-limit and glossary findings for a pull request title."""
    lines = title.splitlines()
    numbered = list(enumerate(lines, 1))
    changed = set(range(1, len(numbered) + 1))
    out = [
        f"title:{n}: a sentence has {words} words; the limit is {SENTENCE}: split it"
        for n, words in long_sentences(numbered, changed, allow_not_prose=True)
    ]
    out.extend(banned_phrases("title", numbered, changed, allow_not_prose=True))
    out.extend(pr_glossary_findings("title", numbered, changed, allow_not_prose=True))
    for n, line in numbered:
        if has_escaped_backtick_in_code_span(line):
            out.append(
                f"title:{n}: single-backtick code span escapes a backtick with \\`: "
                "use double backticks"
            )
    return out


def repo_root() -> str:
    """Return the top-level directory of the current Git worktree."""
    return subprocess.run(
        ["git", "rev-parse", "--show-toplevel"], capture_output=True, text=True, check=True
    ).stdout.rstrip("\n")


def path_key(path: str | os.PathLike[str]) -> str:
    """Return a path key resolving parent directories without following a final symlink."""
    absolute = Path(path).absolute()
    return str(absolute.parent.resolve() / absolute.name)


def tracked_files(top: str) -> set[str]:
    """Return the path keys of files tracked in the Git index at `top`."""
    out = subprocess.run(
        ["git", "-C", top, "-c", "core.quotePath=false", "ls-files", "-z", "--full-name"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=True,
    ).stdout
    root = Path(top)
    return {path_key(root / rel) for rel in out.split("\0") if rel}


def changed_lines(ref: str, top: str | None = None) -> dict[str, set[int]]:
    """Return the line numbers that differ from `ref`, for the absolute path of each file.

    A rename counts only the lines that it changes, so Git must see the whole diff and not one
    path.
    """
    root = top or repo_root()
    # The flags hold the output in one form, whatever the user's Git settings and attributes are.
    # shortcut: Git still quotes a name with a tab or a quotation mark, so that file is not read.
    # No file here has such a name. Read `--name-status -z` if one comes.
    # shortcut: a clean filter that changes the line count shifts the numbers, and no flag stops it.
    # No filter applies here. Compare with the file on disk if one comes.
    # shortcut: `--text` keeps the whole diff of a binary file in memory, about 14 times its size.
    # The largest tracked file here is 430 KB. Limit the diff to file types if a large one comes.
    command = [
        "git",
        "-c",
        "core.quotePath=false",
        "diff",
        "-M",
        "--no-relative",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--text",
        "--unified=0",
        "--inter-hunk-context=0",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        ref,
    ]
    diff = subprocess.run(
        command, capture_output=True, text=True, encoding="utf-8", errors="replace", check=True
    ).stdout
    changed: dict[str, set[int]] = {}
    current: set[int] = set()
    in_header = False
    for line in diff.split("\n"):
        if line.startswith("diff --git "):
            current = set()
            in_header = True
        elif in_header and line.startswith("+++ b/"):
            # Git ends the name with a tab when the name holds a space.
            changed[path_key(Path(root) / line[6:].rstrip("\t"))] = current
        elif hunk := HUNK.match(line):
            in_header = False
            first = int(hunk[1])
            current.update(range(first, first + int(hunk[2] or 1)))
    return changed


def _check_title(parser: argparse.ArgumentParser, title: str, paths: list[str]) -> int:
    """Check one pull request title with no file paths and return the exit code."""
    if paths:
        parser.error("--title takes no file paths")
    items = pr_title_findings(title)
    for line in items:
        print(line)
    return 1 if items else 0


def main(argv: list[str]) -> int:
    """Check each path in `argv`, and return 1 when a changed line breaks a limit."""
    parser = argparse.ArgumentParser()
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--diff", metavar="REF")
    mode.add_argument("--whole", action="store_true")
    mode.add_argument("--pr-body", action="store_true")
    mode.add_argument("--title", metavar="TITLE")
    parser.add_argument("--repo", type=Path, default=Path())
    parser.add_argument("paths", nargs="*")
    args = parser.parse_args(argv)
    if args.title is not None:
        return _check_title(parser, args.title, args.paths)
    changed: dict[str, set[int]] = {}
    top = ""
    tracked: set[str] | None = None
    if args.diff is not None:
        # The diff of a merge holds what the other branch changed.
        merging = subprocess.run(
            ["git", "rev-parse", "-q", "--verify", "MERGE_HEAD"], capture_output=True, check=False
        )
        if merging.returncode == 0:
            return 0
        top = repo_root()
        changed = changed_lines(args.diff, top)
    bad = 0
    for path in args.paths:
        key = path_key(path)
        ours = changed.get(key)
        if args.diff is not None and not ours:
            if tracked is None:
                tracked = tracked_files(top)
            if key in tracked:
                continue
        # A fixture such as `E0072.sisu` holds bytes that are not UTF-8 on purpose.
        with Path(path).open(encoding="utf-8", errors="replace") as f:
            lines = f.readlines()
        items = (
            pr_body_findings(path, lines, args.repo)
            if args.pr_body
            else findings(path, lines, ours or set(range(1, len(lines) + 1)))
        )
        for line in items:
            print(line)
            bad = 1
    return bad


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
