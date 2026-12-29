# /// script
# requires-python = ">=3.12"
# dependencies = ["markdown-it-py==4.2.0"]
# ///
"""Builds the site into site/_site and checks it.

Usage: uv run --locked --script site/build.py [--out DIR] [--forbid-tk] [--test] [--categories]
       [--decisions]

Each site/src/<page>.html gives <page>.html: line 1 is its title, line 2 its meta description,
the rest its body, filled in between _head.html and _foot.html. Each docs/diagnostics/<code>.md
gives diagnostics/<code>.html, filled into _code.html. Whole-line `<!-- -->` comments
are notes for editors and are left out. `{{name arg…}}` is replaced once, from the page's
context or from DIRECTIVES. The build then checks the output and prints each problem.
"""

import argparse
import html
import importlib.util
import inspect
import json
import posixpath
import re
import shutil
import subprocess
import sys
import tomllib
import unicodedata
import unittest
from bisect import bisect_left
from collections import Counter
from collections.abc import Callable, Iterable, Iterator, Mapping, Sequence
from decimal import ROUND_HALF_UP, Decimal
from functools import cache
from html.parser import HTMLParser
from itertools import accumulate, groupby
from pathlib import Path
from typing import Any, override

from markdown_it import MarkdownIt
from markdown_it.renderer import RendererProtocol
from markdown_it.token import Token
from markdown_it.utils import EnvType, OptionsDict

SITE = Path(__file__).resolve().parent
ROOT = SITE.parent
REFERENCE = ROOT / "docs/reference"

_spec = importlib.util.spec_from_file_location(
    "check_links", ROOT / ".agents/skills/update-docs/scripts/check_links.py"
)
# pyrefly: ignore[bad-argument-type]  the file is in the repository, so the spec is found
check_links = importlib.util.module_from_spec(_spec)
# pyrefly: ignore[missing-attribute]  as above, and a file spec has a loader
_spec.loader.exec_module(check_links)


class BuildError(Exception):
    """A page that cannot be built."""


def escape(text: str) -> str:
    """Return `text` with `&`, `<` and `>` escaped for HTML."""
    return html.escape(text, quote=False)


def read(path: str) -> str:
    """Return the file at SITE/<path>."""
    try:
        return (SITE / path).read_text(encoding="utf-8")
    except OSError as e:
        raise BuildError(f"cannot read {path}: {e.strerror}") from e


@cache
def commit() -> str:
    """Return the short SHA of HEAD."""
    return subprocess.run(
        ["git", "-C", str(ROOT), "rev-parse", "--short=7", "HEAD"],
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()


def help_line(path: str) -> str:
    """Return the text after `help: ` on the file's first line that starts with it."""
    for line in read(path).splitlines():
        if line.startswith("help: "):
            return escape(line.removeprefix("help: "))
    raise BuildError(f'{path} has no line that starts with "help: "')


# The gutter of a diagnostic line: `N |`, `|`, `=`, `-->`, `...`, and the `N +`, `N -`, `N ~` of
# suggestion lines.
GUTTER = re.compile(r" *(\d+ [|+~-]|\||=|-->|\.\.\.)(?= |$)")
# A label run under a source line: carets for the primary label, dashes for a secondary one,
# pluses for an addition.
MARK = re.compile(r" +(\^+|-+|\++)(?= |$)")
PLUS_LINE = re.compile(r" *\|( +\++)+")


def colours(line: str, below: str) -> list[str]:
    """Return the class of each character of `line`; `below` is the line after it."""
    cls = [""] * len(line)

    def paint(start: int, end: int, c: str) -> None:
        end = min(end, len(line))
        cls[start:end] = [c] * max(end - start, 0)

    if m := re.match(r"error(\[\w+\])?(?=:)", line):
        paint(0, m.end(), "e")
    elif m := re.match(r"(warning\[\w+\]|help)(?=:)", line):
        paint(0, m.end(), "h")
    elif m := GUTTER.match(line):
        paint(m.start(1), m.end(1), "g")
        if m[1] == "=" and (h := re.compile(r" (help)(?=:)").match(line, m.end())):
            paint(h.start(1), h.end(1), "h")
        elif m[1] == "|":
            pos = m.end()
            while mark := MARK.match(line, pos):
                paint(mark.start(1), mark.end(1), {"^": "e", "-": "g", "+": "add"}[mark[1][0]])
                pos = mark.end()
        elif m[1].endswith("|") and PLUS_LINE.fullmatch(below):
            # The markers count display columns, as annotate-snippets does: a wide character takes
            # two.
            # shortcut: zero-width characters count as one column; upgrade when an output holds one.
            starts = list(
                accumulate(
                    (2 if unicodedata.east_asian_width(ch) in ("W", "F") else 1 for ch in line),
                    initial=0,
                )
            )
            for run in re.finditer(r"\++", below):
                paint(bisect_left(starts, run.start()), bisect_left(starts, run.end()), "add")
    return cls


def diag_html(text: str) -> str:
    """Sisu's diagnostic output as coloured lines, one `<span class="ln">` each."""
    rows = re.findall(r"[^\n]*\n|[^\n]+\Z", text)
    lines = [row.removesuffix("\n") for row in rows]
    out = []
    for i, (row, line) in enumerate(zip(rows, lines, strict=False)):
        below = lines[i + 1] if i + 1 < len(lines) else ""
        parts = []
        for c, chars in groupby(
            zip(line, colours(line, below), strict=False), key=lambda pair: pair[1]
        ):
            run = escape("".join(ch for ch, _ in chars))
            parts.append(f'<span class="{c}">{run}</span>' if c else run)
        out.append(f'<span class="ln">{"".join(parts)}{row[len(line) :]}</span>')
    return "".join(out)


BLOB = "https://github.com/sisu-lang/sisu/blob/main/"
STATES = {
    "works": ("ok", "Works today"),
    "next": ("next", "Coming next"),
    "planned": ("plan", "Planned"),
}


def adr_files() -> list[Path]:
    """Return the ADR files under docs/adr/, sorted."""
    return sorted((ROOT / "docs/adr").glob("[0-9][0-9][0-9][0-9]-*.md"))


def explanation_codes() -> list[str]:
    """Return the codes that docs/diagnostics/ explains, without the retired ones."""
    return sorted(
        path.stem
        for path in (ROOT / "docs/diagnostics").glob("[EW][0-9][0-9][0-9][0-9].md")
        if not any(
            line.startswith("Status: retired")
            for line in path.read_text(encoding="utf-8").splitlines()
        )
    )


def diagnostic_count() -> str:
    """Return the number of explained codes, as text."""
    return str(len(explanation_codes()))


def _validate_feature(where: str, feature: dict[str, Any], horizon_ids: set[str]) -> None:
    """Check one feature table of data/status.toml against its required keys and horizons."""
    where_feature = f"{where}, feature {feature.get('text', 'without text')!r}"
    if missing := {"text", "state", "notes"} - feature.keys():
        raise BuildError(f"{where_feature} lacks {sorted(missing)}")
    if feature["state"] not in STATES:
        raise BuildError(
            f"{where_feature} has state {feature['state']!r}, not works, next or planned"
        )
    if not horizon_ids:
        return
    h_id = feature.get("horizon")
    if feature["state"] == "works" and h_id is not None:
        raise BuildError(f"{where_feature} works today and must not set horizon")
    if feature["state"] != "works" and h_id not in horizon_ids:
        raise BuildError(f"{where_feature} has unknown or missing horizon {h_id!r}")


def status_data() -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
    """Return the validated areas and horizons of data/status.toml."""
    try:
        raw = tomllib.loads(read("data/status.toml"))
        areas = raw["area"]
    except (tomllib.TOMLDecodeError, KeyError) as e:
        raise BuildError(f"data/status.toml: {e!r}") from e
    horizons = raw.get("horizon", [])
    horizon_ids: set[str] = set()
    for i, horizon in enumerate(horizons, 1):
        where = f"data/status.toml: horizon {horizon.get('id', i)!r}"
        if missing := {"id", "label", "name", "intro"} - horizon.keys():
            raise BuildError(f"{where} lacks {sorted(missing)}")
        horizon_ids.add(horizon["id"])
    for i, area in enumerate(areas, 1):
        where = f"data/status.toml: area {area.get('id', i)!r}"
        if missing := {"id", "name", "intro", "note", "feature"} - area.keys():
            raise BuildError(f"{where} lacks {sorted(missing)}")
        for feature in area["feature"]:
            _validate_feature(where, feature, horizon_ids)
    return areas, horizons


def status_areas() -> list[dict[str, Any]]:
    """Return the areas of data/status.toml, each with its features."""
    return status_data()[0]


def note_links(notes: list[list[str]]) -> str:
    """Return the comma-separated GitHub links for a feature's design notes."""
    return ", ".join(
        f'<a href="{BLOB}{html.escape(path)}">{escape(text)}</a>' for text, path in notes
    )


def status_bar(groups: list[tuple[str, int]]) -> str:
    """Return a bar with one part for each (class, count) of `groups` that is not empty."""
    total = sum(count for _, count in groups)
    starts = accumulate((count for _, count in groups), initial=0)
    parts = "".join(
        f'<rect class="{cls}" x="{start / total:.2%}" width="{count / total:.2%}" height="100%"/>'
        for (cls, count), start in zip(groups, starts, strict=False)
        if count
    )
    return f'<svg class="bar" aria-hidden="true">{parts}</svg>'


def status_board() -> str:
    """Return the Home page's board: a bar, counts and the lists for each area, all closed.

    A state with no feature has no bar part and no count.
    """

    def items(area: dict[str, Any], state: str) -> list[str]:
        return [expand(f["text"], {}) for f in area["feature"] if f["state"] == state]

    def li(texts: list[str]) -> str:
        return "".join(f"<li>{t}</li>" for t in texts)

    out = []
    for area in status_areas():
        works, soon, planned = items(area, "works"), items(area, "next"), items(area, "planned")
        note = f'\n    <p class="note">{expand(area["note"], {})}</p>' if area["note"] else ""
        bar = status_bar([("ok", len(works)), ("next", len(soon)), ("plan", len(planned))])
        counts = " · ".join(
            f'<b class="{cls}">{len(group)}</b> {word}'
            for cls, group, word in (
                ("ok", works, "work today"),
                ("next", soon, "next"),
                ("plan", planned, "planned"),
            )
            if group
        )
        later = (f'<h3>Coming next</h3><ul class="nx">{li(soon)}</ul>' if soon else "") + (
            f'<h3>Planned</h3><ul class="pl">{li(planned)}</ul>' if planned else ""
        )
        out.append(f"""<details class="area"><summary>
  <span class="area-name">{escape(area["name"])}</span>
  {bar}
  <span class="counts">{counts}</span>
  <svg class="chev" aria-hidden="true"><use href="#chev"/></svg></summary>
  <div class="detail">
    <div class="wl"><h3>Works today</h3><ul>{li(works)}</ul></div>
    <div>{later}</div>{note}
  </div></details>""")
    return "\n".join(out)


def roadmap_overview() -> str:
    """Return the four-horizon overview cards for the Roadmap page."""
    areas, horizons = status_data()
    by_horizon: dict[str, list[dict[str, Any]]] = {h["id"]: [] for h in horizons}
    for area in areas:
        for feature in area["feature"]:
            if h_id := feature.get("horizon"):
                by_horizon[h_id].append(feature)
    cards = []
    for h in horizons:
        items = by_horizon[h["id"]]
        soon = sum(1 for f in items if f["state"] == "next")
        count = f"{len(items)} items" if len(items) != 1 else "1 item"
        if soon:
            count = f"{count} · {soon} next"
        cards.append(
            f'<li><a href="#{html.escape(h["id"])}">'
            f'<span class="h-k"><span>{escape(h["label"])}</span><span>{count}</span></span>'
            f"<b>{escape(h['name'])}</b>"
            f'<span class="h-d">{expand(h["intro"], {})}</span></a></li>'
        )
    return f'<ol class="h-grid">\n  {"\n  ".join(cards)}\n</ol>'


def roadmap_next() -> str:
    """Return the table of features actively coming next."""
    areas, _ = status_data()
    rows = []
    for area in areas:
        tag = f'<span class="area-tag">{escape(area["name"])}</span>'
        for f in area["feature"]:
            if f["state"] != "next":
                continue
            rows.append(
                f"<tr><td>{expand(f['text'], {})}</td>"
                f"<td>{tag}</td><td>{note_links(f['notes'])}</td></tr>"
            )
    body = "\n          ".join(rows)
    return f"""<div class="tbl-wrap"><table class="tbl">
  <thead><tr><th>Feature</th><th>Area</th><th>Design notes</th></tr></thead>
  <tbody>
    {body}
  </tbody>
</table></div>"""


def roadmap_horizons() -> str:
    """Return the horizon sections for the Roadmap page."""
    areas, horizons = status_data()
    by_horizon: dict[str, list[tuple[str, dict[str, Any]]]] = {h["id"]: [] for h in horizons}
    for area in areas:
        for feature in area["feature"]:
            if h_id := feature.get("horizon"):
                by_horizon[h_id].append((area["name"], feature))
    sections = []
    for h in horizons:
        rows = []
        for area_name, f in by_horizon[h["id"]]:
            cls, label = STATES[f["state"]]
            tag = f'<span class="area-tag">{escape(area_name)}</span>'
            rows.append(
                f"<tr><td>{expand(f['text'], {})}</td><td>{tag}</td>"
                f'<td><span class="st {cls}">{label}</span></td>'
                f"<td>{note_links(f['notes'])}</td></tr>"
            )
        proofs_html = ""
        if proofs := h.get("proofs"):
            items = "\n      ".join(f"<li>{expand(p, {})}</li>" for p in proofs)
            proofs_html = (
                '\n<div class="proofs"><h3>Bring-up proof programs</h3><ol>\n'
                f"      {items}\n</ol></div>"
            )
        body = "\n          ".join(rows)
        sections.append(
            f'<h2 id="{html.escape(h["id"])}">{escape(h["label"])} — {escape(h["name"])}</h2>\n'
            f"<p>{expand(h['intro'], {})}</p>{proofs_html}\n"
            '<div class="tbl-wrap"><table class="tbl">\n'
            "  <thead><tr><th>Feature</th><th>Area</th><th>State</th>"
            "<th>Design notes</th></tr></thead>\n"
            "  <tbody>\n"
            f"    {body}\n"
            "  </tbody>\n"
            "</table></div>"
        )
    return "\n\n".join(sections)


def roadmap_works() -> str:
    """Return collapsible area groups of features that work today."""
    areas, _ = status_data()
    groups = []
    for area in areas:
        working = [f for f in area["feature"] if f["state"] == "works"]
        if not working:
            continue
        rows = [
            f"<tr><td>{expand(f['text'], {})}</td><td>{note_links(f['notes'])}</td></tr>"
            for f in working
        ]
        count = f"{len(working)} feature" if len(working) == 1 else f"{len(working)} features"
        body = "\n          ".join(rows)
        groups.append(
            '<details class="works-group"><summary>'
            f'<span class="wg-name">{escape(area["name"])}</span>'
            f'<span class="wg-meta"><span>{count}</span>'
            '<svg class="chev" aria-hidden="true"><use href="#chev"/></svg></span>'
            "</summary>\n"
            '<div class="tbl-wrap"><table class="tbl">\n'
            "  <thead><tr><th>Feature</th><th>Design notes</th></tr></thead>\n"
            "  <tbody>\n"
            f"    {body}\n"
            "  </tbody>\n"
            "</table></div></details>"
        )
    return "\n".join(groups)


def code_fence(
    _renderer: RendererProtocol,
    tokens: Sequence[Token],
    idx: int,
    _options: OptionsDict,
    _env: EnvType,
) -> str:
    """Render a fenced or indented code block as a figure."""
    token = tokens[idx]
    if "html" in token.meta:  # an example of the language reference, or one of its companion blocks
        return token.meta["html"]
    return (
        f'<figure class="code"><pre data-lang="{html.escape(token.info.strip())}">'
        f"{escape(token.content)}</pre></figure>\n"
    )


# No raw HTML: `sisu explain` prints `Option<T>` as written, and the page must show the same.
MD = MarkdownIt("commonmark", {"html": False}).enable("table")
MD.add_render_rule("fence", code_fence)
# An indented block gets data-lang too, so the page checks see it as shown code.
MD.add_render_rule("code_block", code_fence)
CODE_LINK = re.compile(r"([EW]\d{4})\.md(#.*)?")


def plain(inline: Token) -> str:
    """Return the text of an `inline` token, without its markup."""
    return "".join(
        " " if child.type in ("softbreak", "hardbreak") else child.content
        # pyrefly: ignore[not-iterable]  an `inline` token always has children
        for child in inline.children
    )


def explanation_link(href: str) -> str:
    """Say where a link in docs/diagnostics/ goes: another code's page, or the file on GitHub."""
    if m := CODE_LINK.fullmatch(href):
        return f"{m[1]}.html{m[2] or ''}"
    if SCHEME.match(href) or href.startswith(("#", "/")):
        return href
    path, hash_, anchor = href.partition("#")
    return BLOB + posixpath.normpath(f"docs/diagnostics/{path}") + hash_ + anchor


def explanation_html(code: str, markdown: str, err: str) -> str:
    """Return the explanation without its heading, with what sisu says placed before Fixed."""
    tokens = MD.parse(markdown)
    if tokens and tokens[0].tag == "h1":
        tokens = tokens[3:]
    for token in tokens:
        for child in token.children or []:
            if child.type == "link_open":
                child.attrSet("href", explanation_link(str(child.attrGet("href"))))
    before, fixed, after = MD.renderer.render(tokens, MD.options, {}).partition("<h2>Fixed</h2>")
    if not fixed:
        raise BuildError(f'{code} has no "## Fixed"')
    return (
        f"{before}<h2>What sisu says</h2>"
        f'<figure class="code"><pre>{diag_html(err)}</pre></figure>\n'
        f"{fixed}{after}"
    )


def diagnostics_of(json_text: str, code: str) -> list[dict[str, Any]]:
    """Return the diagnostics with code `code` in sisu's JSON output, one object per line."""
    records = [json.loads(line) for line in json_text.splitlines() if line.strip()]
    return [r for r in records if r.get("kind") == "diagnostic" and r.get("code") == code]


def fixes(json_text: str, code: str) -> list[bool]:
    """Whether each fix of each `code` diagnostic is safe, in order."""
    return [fix["safe"] for d in diagnostics_of(json_text, code) for fix in d["fixes"]]


def explanation(code: str) -> str:
    """Return the Markdown text of the explanation of `code`."""
    return (ROOT / f"docs/diagnostics/{code}.md").read_text(encoding="utf-8")


def title(code: str, markdown: str) -> str:
    """Return the title of the explanation: its heading after `CODE: `, first letter upper-cased."""
    heading = markdown.partition("\n")[0]
    if not heading.startswith(f"# {code}: "):
        raise BuildError(f'{code} does not start with "# {code}: "')
    text = heading.removeprefix(f"# {code}: ")
    return text[0].upper() + text[1:] if text[:1].isalpha() else text


def categories() -> list[dict[str, Any]]:
    """Return the categories of data/categories.toml, in order."""
    try:
        found = tomllib.loads(read("data/categories.toml"))["category"]
    except (tomllib.TOMLDecodeError, KeyError) as e:
        raise BuildError(f"data/categories.toml: {e!r}") from e
    for i, category in enumerate(found, 1):
        if missing := {"id", "name", "codes"} - category.keys():
            raise BuildError(
                f"data/categories.toml: category {category.get('id', i)!r} lacks {sorted(missing)}"
            )
    return found


def category_problems() -> Iterator[str]:
    """Each explained code is in exactly one category, and each listed code is explained."""
    explained = set(explanation_codes())
    listed = Counter(code for category in categories() for code in category["codes"])
    for code in sorted(explained | listed.keys()):
        if code not in explained:
            yield f"{code} has no explanation in docs/diagnostics/"
        elif listed[code] != 1:
            yield f"{code} is in {listed[code]} categories, not one"


def category_links(page: str, code: str | None = None) -> str:
    """Return the aside's category list, linking `page#<id>`, with `code`'s category marked."""
    out = []
    for category in categories():
        current = ' aria-current="page"' if code in category["codes"] else ""
        out.append(
            f'<li><a href="{page}#{category["id"]}"{current}>{escape(category["name"])}</a></li>'
        )
    return "".join(out)


def diagnostics_index() -> str:
    """For each category, its heading and a row per explained code it lists."""
    explained = set(explanation_codes())
    out = []
    for category in categories():
        rows = []
        for code in category["codes"]:
            if code in explained:  # category_problems reports the others
                name = title(code, explanation(code))
                words = html.escape(plain(MD.parseInline(name)[0]).lower())
                rows.append(
                    f'<li data-code="{code}" data-words="{words}">'
                    f'<a href="diagnostics/{code}.html">'
                    f'<span class="num">{code}</span><b>{MD.renderInline(name)}</b></a></li>'
                )
        out.append(
            f'<h2 id="{category["id"]}">{escape(category["name"])}</h2>\n'
            f'<ul class="rows">{"".join(rows)}</ul>'
        )
    return "\n".join(out)


def code_page(code: str) -> str:
    """Return the page diagnostics/<code>.html."""
    markdown = explanation(code)
    name = title(code, markdown)
    json_text = read(f"programs/explanations/{code}.json")
    found = diagnostics_of(json_text, code)
    if not found:
        raise BuildError(f"programs/explanations/{code}.json reports no {code}")
    tokens = MD.parse(markdown)
    rule = next((tokens[i + 1] for i, t in enumerate(tokens) if t.type == "paragraph_open"), None)
    if rule is None:
        raise BuildError(f"{code} has no paragraph")
    context = {
        "code": code,
        "heading": MD.renderInline(name),
        "severity": escape(found[0]["severity"].capitalize()),
        "badges": "".join(
            f'<span class="badge {"safe" if safe else "unsafe"}">'
            f"{'Safe' if safe else 'Unsafe'} fix</span>"
            for safe in fixes(json_text, code)
        ),
        "categories": category_links("../diagnostics.html", code),
        "explanation": explanation_html(code, markdown, read(f"programs/explanations/{code}.err")),
    }
    return assemble(
        read("_code.html"),
        title=f"{code}: {plain(MD.parseInline(name)[0])}",
        description=plain(rule),
        page="diagnostics.html",
        depth=1,
        context=context,
        canonical_path=f"diagnostics/{code}.html",
    )


def reference_list() -> list[dict[str, Any]]:
    """Return the pages of data/reference.toml, in sidebar order, with file and description."""
    try:
        pages = tomllib.loads(read("data/reference.toml"))["page"]
    except (tomllib.TOMLDecodeError, KeyError) as e:
        raise BuildError(f"data/reference.toml: {e!r}") from e
    for i, page in enumerate(pages, 1):
        if missing := {"file", "description"} - page.keys():
            raise BuildError(
                f"data/reference.toml: page {page.get('file', i)!r} lacks {sorted(missing)}"
            )
    return pages


def reference_list_problems(listed: list[str], files: list[str]) -> list[str]:
    """Each listed page has a file in docs/reference/, and each file there is listed."""
    return [
        f"data/reference.toml lists {name!r}, which has no docs/reference/{name}.md"
        for name in listed
        if name not in files
    ] + [
        f"docs/reference/{name}.md is not in data/reference.toml"
        for name in files
        if name not in listed
    ]


REF_PAGE_LINK = re.compile(r"([\w-]+)\.md(#.*)?")
REF_CODE_LINK = re.compile(r"\.\./diagnostics/([EW]\d{4})\.md(#.*)?")
COMPANIONS = ("output", "input", "stderr")
DIAG_MARKER = re.compile(r"(error\[(E\d{4})\]|warning\[(W\d{4})\])")
IN_DEVELOPMENT = ' <span class="soon">In development</span>'


def reference_link(href: str) -> str:
    """Say where a link in docs/reference/ goes.

    It goes to a language reference page, a diagnostic, or the file on GitHub.
    """
    if m := REF_PAGE_LINK.fullmatch(href):
        return f"{'index' if m[1] == 'README' else m[1]}.html{m[2] or ''}"
    if m := REF_CODE_LINK.fullmatch(href):
        return f"../diagnostics/{m[1]}.html{m[2] or ''}"
    if SCHEME.match(href) or href.startswith(("#", "/")):
        return href
    path, hash_, anchor = href.partition("#")
    return BLOB + posixpath.normpath(f"docs/reference/{path}") + hash_ + anchor


def markers(source: str) -> list[str]:
    """Return the `error[Ennnn]` and `warning[Wnnnn]` trailing comments of an example, in order."""
    found = []
    # As Rust's str::lines: split only at a newline, and drop a carriage return before it.
    for line in source.split("\n"):
        _, slashes, comment = line.removesuffix("\r").rpartition("//")
        if (
            slashes
            and not line.lstrip().startswith("//")
            and (m := DIAG_MARKER.fullmatch(comment.removeprefix(" ")))
        ):
            found.append(m[2] or m[3])
    return found


def example_info(info: str) -> tuple[list[str], list[str] | None]:
    r"""Return the words of a fence's info string and its `args="..."` list.

    They are read as the reference test reads them: words split at spaces. The test reports
    faults, and it faults a `\\` or `&` in an example's info string, so the string has nothing
    to decode.
    """
    words: list[str] = []
    args: list[str] | None = None
    rest = info.strip()
    while rest:
        if rest.startswith('args="'):
            value, _, rest = rest.removeprefix('args="').partition('"')
            args = [arg for arg in value.split(" ") if arg]
        else:
            word, _, rest = rest.partition(" ")
            words.append(word)
        rest = rest.lstrip()
    return words, args


def example_html(
    token: Token, words: list[str], args: list[str] | None, companions: list[Token]
) -> str:
    """Return an example as one figure.

    The figure holds its caption, the program and a panel for each companion block, then a line
    for each diagnostic marker that links its page. `words` and `args` are its info.
    """
    caption = (
        "In development"
        if "pending" in words
        else None
        if args is None
        else " ".join(["./example", *args])
    )
    cap = f'<figcaption class="cap">{escape(caption)}</figcaption>' if caption else ""
    panels = "".join(
        f'<figure class="panel"><figcaption class="cap">{c.info.strip()}</figcaption>'
        f'<pre data-lang="out">{escape(c.content)}</pre></figure>'
        for c in companions
    )
    # A pending example's markers are not checked, so they link no page.
    notes: list[str] = [] if "pending" in words else markers(token.content)
    lines = "".join(
        f'<p class="marker"><a href="../diagnostics/{code}.html">{code}</a>: '
        f"what this {'error' if code[0] == 'E' else 'warning'} means</p>\n"
        for code in notes
    )
    return (
        f'<figure class="code">{cap}<pre data-lang="sisu">{escape(token.content)}</pre>'
        f"{panels}</figure>\n{lines}"
    )


SITE_CODE_LINK = re.compile(r"\.\./diagnostics/([EW]\d{4})\.html")


def mark_rules(tokens: list[Token]) -> None:  # noqa: C901  one scan of the tokens, with one branch for each token kind
    """Label each list of rules in `tokens`.

    A paragraph that is only bold text, directly before a bullet list, labels a list of rules:
    the paragraph gets the class rules-h and the list rules. In such a list, the diagnostic links
    that end an item, each with its code as text, get the class tag.
    """
    depth = 0
    for i, token in enumerate(tokens):
        if (
            token.type == "paragraph_open"
            and token.level == 0
            and (kids := [k for k in tokens[i + 1].children or [] if k.type != "text" or k.content])
            and kids[0].type == "strong_open"
            and kids[-1].type == "strong_close"
            and sum(k.type == "strong_open" for k in kids) == 1
        ):
            # One paragraph of any content can stand between the label and its list, as a note.
            note = i + 3 < len(tokens) and tokens[i + 3].type == "paragraph_open"
            at = i + 6 if note else i + 3
            if at < len(tokens) and tokens[at].type == "bullet_list_open":
                token.attrSet("class", "rules-h")
                if note:
                    tokens[i + 3].attrSet("class", "rules-note")
                tokens[at].attrSet("class", "rules")
        if token.type == "bullet_list_open" and (depth or token.attrGet("class") == "rules"):
            depth += 1
        elif token.type == "bullet_list_close" and depth:
            depth -= 1
        elif token.type == "inline" and depth:
            kids = token.children or []
            end = len(kids)
            while end:
                if kids[end - 1].type == "text" and not kids[end - 1].content.strip():
                    end -= 1
                elif (
                    end >= 3  # noqa: PLR2004  a link is three tokens
                    and kids[end - 1].type == "link_close"
                    and kids[end - 2].type == "text"
                    and (m := SITE_CODE_LINK.fullmatch(str(kids[end - 3].attrGet("href"))))
                    and kids[end - 2].content == m[1]
                ):
                    kids[end - 3].attrSet("class", "tag")
                    end -= 3
                else:
                    break


# The white space of the reference check: Rust `char::is_whitespace` (Unicode White_Space). It
# is not Python `\s`, which also holds U+001C to U+001F.
WS = "\t-\r \x85\xa0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000"
RULE_ID = re.compile(rf"\{{#([^{WS}}}]+)\}} (?=[^{WS}])")
# The marker grammar of the reference check (`reference_check/markers.rs`, `parse_marker`).
RULE_MARKER = re.compile(rf"[{WS}]*//[/!]?[{WS}]*r\[verify ([^{WS}@\]]+)@[0-9a-f]{{4}}\][{WS}]*")


def rule_proofs(root: Path, files: Iterable[str]) -> dict[str, list[tuple[str, int]]]:
    """Map each rule ID to the (path, line) of each test marker that names it.

    The files are the ones of `files` that the reference check reads for markers: `.rs` and
    `.sisu` files under `crates/`, read from `root`. The map does not check the ID or the hash:
    `make test` does.
    """
    proofs: dict[str, list[tuple[str, int]]] = {}
    for path in sorted(files):
        if not (path.startswith("crates/") and path.endswith((".rs", ".sisu"))):
            continue
        try:
            text = (root / path).read_bytes().decode(errors="replace")
        except FileNotFoundError:  # tracked, but removed from the working tree
            continue
        for number, line in enumerate(text.split("\n"), 1):
            if marker := RULE_MARKER.fullmatch(line):
                proofs.setdefault(marker[1], []).append((path, number))
    return proofs


def first_line(kids: list[Token]) -> str:
    """Return the text of the first line of the inline children `kids`, with its code spans."""
    text = []
    for kid in kids:
        if kid.type == "softbreak":
            break
        text.append(kid.content)
    return "".join(text)


def quoted_line(tokens: list[Token], item: int) -> str:
    """Return the first line of the paragraph in the block quotes that start the item at `item`."""
    at = item + 1
    while tokens[at].type == "blockquote_open":
        at += 1
    return first_line(tokens[at + 1].children or []) if tokens[at].type == "paragraph_open" else ""


def proof_html(proofs: list[tuple[str, int]]) -> str:
    """Return the "Proved by" line for the markers `proofs`, (path, line) pairs."""
    links = ", ".join(
        f'<a href="{html.escape(BLOB + path)}#L{line}">'
        f"{escape(path.removeprefix('crates/'))}:{line}</a>"
        for path, line in proofs
    )
    return f'<div class="proofs">Proved by {links}</div>'


def rule_anchors(tokens: list[Token], proofs: Mapping[str, list[tuple[str, int]]]) -> None:  # noqa: C901  one scan of the tokens, with one branch for each token kind
    """Give each rule of `tokens` its ID, and list the tests that prove it.

    A top-level item of a list of rules (see `mark_rules`) that starts with `{#id} ` loses that
    prefix. The ID becomes the `id` of its `<li>`.
    A rule with an ID in `proofs` ends with a line that links to its markers.
    The match is the one the reference check makes. A link, bold text or a character reference
    before the `{#` gives no ID.
    The page is not built when a `<li>` still starts with `{#`, also in a block quote that starts
    it. It is not built either when only some of its rules have an ID. Then the site and the
    check disagree.
    """
    lists: list[bool] = []  # for each open list, whether it is a list of rules
    items: list[str | None] = []  # for each open item, its ID
    ids: list[str] = []
    bare: list[str] = []  # the text of each rule with no ID
    proved: dict[int, Token] = {}  # the index of an item's close token, and its proofs line
    for i, token in enumerate(tokens):
        if token.type in ("bullet_list_open", "ordered_list_open"):
            lists.append(token.attrGet("class") == "rules")
        elif token.type in ("bullet_list_close", "ordered_list_close"):
            lists.pop()
        elif token.type == "list_item_open":
            paragraph = tokens[i + 1].type == "paragraph_open"
            inline = tokens[i + 2] if paragraph else Token("inline", "", 0)
            kids = inline.children or []
            text = first_line(kids)
            items.append(None)
            if (
                lists[-1]
                and kids
                and kids[0].type == "text"
                and inline.content.startswith(("{#", "\\{#"))
                and (found := RULE_ID.match(text))
            ):
                kids[0].content = kids[0].content.removeprefix(found[0])
                token.attrSet("id", found[1])
                items[-1] = found[1]
                ids.append(found[1])
                text = first_line(kids)
            elif lists[-1]:
                bare.append(text)
            text = text or quoted_line(tokens, i)
            if text.startswith("{#"):
                raise BuildError(
                    f'the text "{text}" starts with "{{#" but is not an ID. '
                    'Only a rule has an ID, at its start: "- {#page.name} text".'
                )
        elif token.type == "list_item_close" and (rule_id := items.pop()) and rule_id in proofs:
            proved[i] = Token("html_block", "", 0, content=proof_html(proofs[rule_id]))
    if ids and bare:
        raise BuildError(
            f'the rule "{bare[0]}" has no ID, and another rule of the page has one. '
            "Give each rule an ID."
        )
    if proved:  # one pass: an insert in the list for each rule would be slow
        rebuilt: list[Token] = []
        for i, token in enumerate(tokens):
            if i in proved:
                rebuilt.append(proved[i])
            rebuilt.append(token)
        tokens[:] = rebuilt


def reference_html(  # noqa: C901, PLR0912  both count the same branches: one scan of the tokens, with one branch for each token kind
    markdown: str, path: Path, proofs: Mapping[str, list[tuple[str, int]]] | None = None
) -> tuple[str, list[tuple[int, str, str, bool]], bool]:
    """Return a language reference page without its `#` title, its headings and its tag.

    The headings are the `##` and `###` headings as (level, id, inline HTML, tagged). The tag
    tells whether the page is tagged "In development".
    A heading is tagged when its own text holds a pending example; the page, when it has examples
    and all are pending. The page grammar is the one the reference test checks.
    """
    tokens = MD.parse(markdown)
    slugs = list(check_links.anchors(path))
    opens = [t for t in tokens if t.type == "heading_open"]
    if len(slugs) != len(opens):
        raise BuildError(
            f"check_links.anchors finds {len(slugs)} headings and markdown-it {len(opens)}"
        )
    for token, slug in zip(opens, slugs, strict=False):
        token.attrSet("id", slug)
    headings: list[list[Any]] = []
    current: int | None = None
    kinds: list[bool] = []
    for i, token in enumerate(tokens):
        for child in token.children or []:
            if child.type == "link_open":
                child.attrSet("href", reference_link(str(child.attrGet("href"))))
        if token.type == "heading_open":
            current = None
            if token.tag in ("h2", "h3"):
                current = len(headings)
                headings.append([int(token.tag[1]), token.attrGet("id"), tokens[i + 1], False])
        elif token.type == "table_open":
            token.attrSet("class", "tbl")
        elif token.type == "fence" and (info := example_info(token.info))[0][:1] == ["sisu"]:
            companions: list[Token] = []
            j = i + 1
            while (
                j < len(tokens)
                and tokens[j].type == "fence"
                and tokens[j].info.strip() in COMPANIONS
            ):
                tokens[j].meta["html"] = ""
                companions.append(tokens[j])
                j += 1
            token.meta["html"] = example_html(token, *info, companions)
            pending = "pending" in info[0]
            kinds.append(pending)
            if pending and current is not None:
                headings[current][3] = True
    mark_rules(tokens)
    rule_anchors(tokens, proofs or {})
    for heading in headings:
        if heading[3]:
            heading[2].children.append(Token("html_inline", "", 0, content=IN_DEVELOPMENT))
    if tokens and tokens[0].tag == "h1":
        tokens = tokens[3:]
    found = [
        # pyrefly: ignore[missing-attribute]  MD.renderer is a RendererHTML, which has `renderInline`
        (level, slug, MD.renderer.renderInline(inline.children, MD.options, {}), tagged)
        for level, slug, inline, tagged in headings
    ]
    return MD.renderer.render(tokens, MD.options, {}), found, bool(kinds) and all(kinds)


def reference_title(markdown: str) -> str:
    """Return the inline Markdown of the page's `#` title."""
    heading = markdown.partition("\n")[0]
    if not heading.startswith("# "):
        raise BuildError('does not start with a "# " heading')
    return heading.removeprefix("# ")


def reference_pages(pages: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """Return each page of `pages` read from docs/reference/ and rendered once.

    A page is its entry with its title, the title's id, its body, its headings and its tag.
    A rule shows the tests that prove it (see `rule_proofs`).
    """
    prepared = []
    proofs = rule_proofs(ROOT, check_links.TRACKED)
    for page in pages:
        path = REFERENCE / f"{page['file']}.md"
        try:
            text = path.read_text(encoding="utf-8")
            title = reference_title(text)
            body, headings, tagged = reference_html(text, path, proofs=proofs)
        except (OSError, BuildError) as e:
            raise BuildError(f"docs/reference/{page['file']}.md: {e}") from e
        prepared.append(
            page
            | {
                "title": title,
                "id": next(check_links.anchors(path)),
                "body": body,
                "headings": headings,
                "tagged": tagged,
            }
        )
    return prepared


def reference_page(index: int, pages: list[dict[str, Any]]) -> str:
    """Return the page reference/<file>.html of pages[index], from reference_pages.

    The page has the sidebar of all pages, the page, Previous and Next, and its "On this page"
    list. The Overview, pages[0], also has a card for each other page.
    """

    def href(i: int) -> str:
        return "index.html" if pages[i]["file"] == "README" else f"{pages[i]['file']}.html"

    page = pages[index]
    side_items: list[str] = []
    last_group: str | None = None
    for i, p in enumerate(pages):
        group = p.get("group")
        if isinstance(group, str) and group and group != last_group:
            side_items.append(f'<li class="ref-grp">{escape(group)}</li>')
            last_group = group
        side_items.append(
            f'<li><a href="{href(i)}"{' aria-current="page"' if i == index else ""}>'
            f"{MD.renderInline(p['title'])}{IN_DEVELOPMENT if p['tagged'] else ''}</a></li>"
        )
    side = "".join(side_items)
    toc = "".join(
        f'<li class="h{level}"><a href="#{slug}">{text}</a></li>'
        for level, slug, text, _ in page["headings"]
    )
    pager = "".join(
        f'<a href="{href(i)}" rel="{rel}"><span>{label}</span>'
        f"{MD.renderInline(pages[i]['title'])}</a>"
        for i, rel, label in ((index - 1, "prev", "Previous"), (index + 1, "next", "Next"))
        if 0 <= i < len(pages)
    )
    cards = (
        ""
        if index
        else '<ul class="cards">'
        + "".join(
            f'<li><a href="{href(i)}"><b>{MD.renderInline(p["title"])}</b>'
            f"<span>{escape(p['description'])}</span></a></li>"
            for i, p in enumerate(pages)
            if i
        )
        + "</ul>\n"
    )
    context = {
        "sidebar": side,
        "crumb": "Reference"
        if not index
        else f'<a href="index.html">Reference</a> / {MD.renderInline(page["title"])}',
        "id": page["id"],
        "heading": MD.renderInline(page["title"]),
        "body": page["body"] + cards,
        "pager": f'<nav class="pager" aria-label="Previous and next page">{pager}</nav>'
        if pager
        else "",
        "toc": f'<nav class="ref-toc" aria-label="On this page"><details open>'
        f"<summary>On this page</summary><ol>{toc}</ol></details></nav>"
        if toc
        else "",
    }
    return assemble(
        read("_reference.html"),
        title=plain(MD.parseInline(page["title"])[0]),
        description=page["description"],
        page="reference/index.html",
        depth=1,
        context=context,
        canonical_path=f"reference/{href(index)}",
    )


BENCHMARKS = "docs/benchmarks.md"
BENCH_HEADER = [
    "Language",
    "Min (s)",
    "Median (s)",
    "CPU (s)",
    "Peak RSS (MiB)",
    "Binary (KiB)",
    "Build (s)",
]
BENCH_LEGACY_HEADER = [
    "Language",
    "Wall (s)",
    "CPU (s)",
    "Peak RSS (MiB)",
    "Binary (KiB)",
    "Build (s)",
]
BENCH_HEADERS = (BENCH_HEADER, BENCH_LEGACY_HEADER)
NOISE_MARKER = " *"
SECONDS_RE = re.compile(r"(\d+(?:\.\d+)?)(?: \*)?")
# The table's columns, which is not the order of the Markdown's rows: that runs from fastest to
# slowest.
BENCH_LANGUAGES = ["Sisu", "C", "Rust", "Go", "Java", "Python"]


def benchmarks_md() -> str:
    """Return the text of docs/benchmarks.md."""
    return read(f"../{BENCHMARKS}")


def bench_programs() -> list[str]:
    """Return the programs scripts/bench.sh runs by default.

    bench/features/ holds CodSpeed-only programs.
    """
    found = re.search(r"\|\| benchmarks=\(([^)]*)\)", read("../scripts/bench.sh"))
    if not found:
        raise BuildError("scripts/bench.sh: no default benchmarks=(...) list")
    return sorted(found[1].split())


def benchmark_tables(  # noqa: C901, PLR0912  both count the same branches: one scan of the tokens, with one branch for each check
    markdown: str, expected: list[str] | None = None
) -> dict[str, dict[str, dict[str, str]]]:
    """Return program -> language -> column -> cell text, from each `### <program>` table.

    The tables are under `## Results`. With `expected`, the programs must be exactly those.
    """
    tables: dict[str, dict[str, dict[str, str]]] = {}
    programs: list[str] = []
    section = tag = ""
    rows: list[list[str]] | None = None
    for token in MD.parse(markdown):
        if token.type == "heading_open":
            tag = token.tag
        elif token.type == "inline" and tag:
            if tag == "h2":
                section = token.content
            elif tag == "h3" and section == "Results":
                programs.append(token.content)
            tag = ""
        elif token.type == "table_open":
            rows = []
        elif token.type == "tr_open" and rows is not None:
            rows.append([])
        elif token.type == "inline" and rows is not None:
            rows[-1].append(plain(token))
        elif token.type == "table_close":
            if section == "Results" and programs:
                # pyrefly: ignore[bad-argument-type]  a `table_open` token has made `rows` a list
                tables[programs[-1]] = benchmark_rows(programs[-1], rows)
            rows = None
    for program in programs:
        if program not in tables:
            raise BuildError(f"{BENCHMARKS}: table {program!r} is missing")
    if len({tuple(next(iter(t.values()))) for t in tables.values()}) > 1:
        raise BuildError(f"{BENCHMARKS}: tables under Results mix different header formats")
    if expected is not None and sorted(tables) != sorted(expected):
        missing, extra = sorted(set(expected) - set(tables)), sorted(set(tables) - set(expected))
        raise BuildError(
            f"{BENCHMARKS}: the programs differ from the directories under bench/: "
            f"missing {missing}, extra {extra}"
        )
    return tables


def benchmark_rows(program: str, rows: list[list[str]]) -> dict[str, dict[str, str]]:
    """Return language -> column -> cell text for the rows of one table, after checking them."""
    where = f"{BENCHMARKS}: table {program!r}"
    header = rows[0]
    if header not in BENCH_HEADERS:
        raise BuildError(
            f"{where} has the header {header}, not {BENCH_HEADER} or {BENCH_LEGACY_HEADER}"
        )
    languages = [row[0] for row in rows[1:]]
    if sorted(languages) != sorted(BENCH_LANGUAGES):
        raise BuildError(
            f"{where} has the languages {languages}, not exactly {sorted(BENCH_LANGUAGES)}"
        )
    return {row[0]: dict(zip(header[1:], row[1:], strict=True)) for row in rows[1:]}


def wall_column(table: dict[str, dict[str, str]]) -> str:
    """Return the wall-time column name for `table`."""
    return "Median (s)" if "Median (s)" in next(iter(table.values())) else "Wall (s)"


def parse_seconds(program: str, language: str, column: str, cell: str) -> tuple[Decimal, str, bool]:
    """Parse a chart time cell into its decimal value, stripped text, and noise flag."""
    match = SECONDS_RE.fullmatch(cell)
    if match is None:
        raise BuildError(
            f"{BENCHMARKS}: table {program!r}: {language}'s {column} is {cell!r}, not a number"
        )
    return Decimal(match[1]), match[1], cell.endswith(NOISE_MARKER)


def format_chart_seconds(number: str, *, noisy: bool) -> str:
    """Format a chart time label with units and an optional noise marker."""
    return f"{number} s{NOISE_MARKER}" if noisy else f"{number} s"


def hello_note(table: dict[str, dict[str, str]]) -> str:
    """Return the foot of the hello chart from its wall-time cells."""
    column = wall_column(table)
    # Decimals, so that 0.0 and 0.00 are one time; the note shows the first stripped spelling.
    parsed = {
        language: parse_seconds("hello", language, column, row[column])
        for language, row in table.items()
    }
    times = {language: value for language, (value, _, _) in parsed.items()}
    texts = {language: text for language, (_, text, _) in parsed.items()}
    (common_val, _), *rest = Counter(times.values()).most_common()
    if not rest:
        common_text = next(texts[lang] for lang, t in times.items() if t == common_val)
        return (
            f"Every hello program runs in {common_text} s of wall time. The build is what differs."
        )
    if len(rest) == 1 and rest[0][1] == 1:
        common_text = next(texts[lang] for lang, t in times.items() if t == common_val)
        language = next(lang for lang, t in times.items() if t == rest[0][0])
        return (
            f"Every hello program runs in {common_text} s of wall time "
            f"except {language}'s, {texts[language]} s. The build is what differs."
        )
    lo_val, hi_val = min(times.values()), max(times.values())
    lo_text = next(texts[lang] for lang, t in times.items() if t == lo_val)
    hi_text = next(texts[lang] for lang, t in times.items() if t == hi_val)
    return (
        f"Hello programs run in {lo_text} s to {hi_text} s of wall time. The build is what differs."
    )


def chart(program: str, table: dict[str, dict[str, str]]) -> str:
    """Return one bar chart: the program's wall time, or its Build time for hello.

    Python is text, off the scale.
    """
    column = "Build (s)" if program == "hello" else wall_column(table)
    parsed = {
        lang: parse_seconds(program, lang, column, row[column])
        for lang, row in table.items()
        if lang != "Python"
    }
    largest = max(value for value, _, _ in parsed.values())
    if not largest:
        raise BuildError(f"{BENCHMARKS}: table {program!r}: every {column} is 0")
    python = table["Python"][column]
    off_scale: tuple[str, str] | None = None
    if program == "hello":
        if python != "-":
            raise BuildError(f"{BENCHMARKS}: table 'hello': Python's {column} is {python!r}, not -")
        off_scale = ("no build step", "-")
    else:
        py_parsed = parse_seconds(program, "Python", column, python)
        if py_parsed[0] > largest:
            off_scale = ("off the scale", format_chart_seconds(py_parsed[1], noisy=py_parsed[2]))
        else:
            parsed["Python"] = py_parsed

    def li(language: str) -> str:
        value, text, noisy = parsed[language]
        width = (value / largest * 100).quantize(Decimal("0.1"), ROUND_HALF_UP)
        cls = ' class="sisu"' if language == "Sisu" else ""
        return (
            f'<li{cls}><span>{language}</span><span class="track"><svg aria-hidden="true">'
            f'<rect width="{str(width).removesuffix(".0")}%" height="100%"/></svg></span>'
            f'<span class="val">{format_chart_seconds(text, noisy=noisy)}</span></li>'
        )

    items = [li(language) for language in sorted(parsed, key=lambda lang: parsed[lang][0])]
    if off_scale is not None:
        track, val = off_scale
        items.append(
            f'<li class="off"><span>Python</span><span class="track">{track}</span>'
            f'<span class="val">{val}</span></li>'
        )
    unit = (
        "build time, seconds: compile one file and link it"
        if program == "hello"
        else "wall time, seconds"
    )
    foot = f'<p class="foot">{hello_note(table)}</p>' if program == "hello" else ""
    body = "\n        ".join(items)
    return (
        f'<figure class="chart"><h3>{escape(program)}</h3><p class="unit">{unit}</p><ol>\n'
        f"        {body}\n      </ol>{foot}</figure>"
    )


def bench_charts(markdown: str, expected: list[str] | None = None) -> str:
    """Return a chart for each program, in the document's order with hello last."""
    tables = benchmark_tables(markdown, expected)
    if "hello" not in tables:
        raise BuildError(f"{BENCHMARKS}: no table for 'hello'")
    return "\n      ".join(
        chart(p, tables[p]) for p in [*(p for p in tables if p != "hello"), "hello"]
    )


def bench_table(markdown: str, expected: list[str] | None = None) -> str:
    """Return the results table: a row for each program's wall time.

    The Build time of hello has a row after the wall time of hello.
    """

    def row(label: str, table: dict[str, dict[str, str]], column: str) -> str:
        cells = [
            f"<b>{escape(table[lang][column])}</b>"
            if lang == "Sisu"
            else escape(table[lang][column])
            for lang in BENCH_LANGUAGES
        ]
        return f"<tr><td>{label}</td>" + "".join(f'<td class="n">{c}</td>' for c in cells) + "</tr>"

    rows: list[str] = []
    for program, table in benchmark_tables(markdown, expected).items():
        rows.append(row(f"<code>{escape(program)}</code>", table, wall_column(table)))
        if program == "hello":
            rows.append(row("<code>hello</code>, build", table, "Build (s)"))
    head = "".join(f'<th class="n">{lang}</th>' for lang in BENCH_LANGUAGES)
    body = "\n        ".join(rows)
    return f"""<div class="tbl-wrap"><table class="tbl">
      <thead><tr><th>Benchmark</th>{head}</tr></thead>
      <tbody>
        {body}
      </tbody>
    </table></div>"""


def results_note(markdown: str) -> str:
    """Return the first paragraph between `## Results` and the next heading, rendered."""
    tokens = MD.parse(markdown)
    in_results = False
    for i, token in enumerate(tokens):
        if token.type == "heading_open":
            in_results = token.tag == "h2" and tokens[i + 1].content == "Results"
        elif token.type == "paragraph_open" and in_results:
            token.attrSet("class", "after")
            return MD.renderer.render(tokens[i : i + 3], MD.options, {})
    raise BuildError(f'{BENCHMARKS} has no paragraph between "## Results" and the first "###"')


SITE_URL = "https://sisu-lang.org/"


def first_diagnostic(path: str) -> dict[str, Any]:
    """Return the first `diagnostic` JSON record from `path`."""
    for line in read(path).splitlines():
        if line.strip():
            record = json.loads(line)
            if record.get("kind") == "diagnostic":
                return record
    raise BuildError(f"{path} has no diagnostic record")


def diag_json(path: str) -> str:
    """Return the first diagnostic JSON record of `path`, formatted and escaped."""
    return escape(json.dumps(first_diagnostic(path), indent=2))


def diag_fix(source_path: str, json_path: str) -> str:
    """Apply the first fix of `json_path` to `source_path` and return the escaped source."""
    record = first_diagnostic(json_path)
    fixes_list = record.get("fixes") or []
    if not fixes_list:
        raise BuildError(f"{json_path} has no fix")
    raw = read(source_path).encode("utf-8")
    edits = sorted(fixes_list[0]["edits"], key=lambda e: e["start"], reverse=True)
    for edit in edits:
        start, end = int(edit["start"]), int(edit["end"])
        raw = raw[:start] + edit["replacement"].encode("utf-8") + raw[end:]
    return escape(raw.decode("utf-8"))


DIRECTIVES: dict[str, Callable[..., str]] = {
    "commit": commit,
    # pyrefly: ignore[implicit-any-lambda]  `Callable[..., str]` gives the parameter no type
    "text": lambda path: escape(read(path)),
    # pyrefly: ignore[implicit-any-lambda]  as for "text"
    "diag": lambda path: diag_html(read(path)),
    "diag-json": diag_json,
    "diag-fix": diag_fix,
    "help": help_line,
    "status-board": status_board,
    "roadmap-overview": roadmap_overview,
    "roadmap-next": roadmap_next,
    "roadmap-horizons": roadmap_horizons,
    "roadmap-works": roadmap_works,
    "adr-count": lambda: str(len(adr_files())),
    "diagnostic-count": diagnostic_count,
    "diagnostics-index": diagnostics_index,
    "diagnostic-categories": lambda: category_links(""),
    "bench-charts": lambda: bench_charts(benchmarks_md(), bench_programs()),
    "bench-table": lambda: bench_table(benchmarks_md(), bench_programs()),
    "bench-results-note": lambda: results_note(benchmarks_md()),
}
DIRECTIVE = re.compile(r"\{\{([\w-]+)((?: [^\s{}]+)*)\}\}")


def expand(text: str, context: dict[str, str]) -> str:
    """Replace each `{{name arg…}}` once; what it substitutes is not expanded again."""

    def one(m: re.Match[str]) -> str:
        name = m[1]
        if name in context:
            return context[name]
        if name in DIRECTIVES:
            directive, args = DIRECTIVES[name], m[2].split()
            params = inspect.signature(directive).parameters
            if len(args) != len(params):
                raise BuildError(f"expected {{{{{' '.join([name, *params])}}}}}, found {m[0]}")
            return directive(*args)
        raise BuildError(f"unknown {{{{{name}}}}}")

    return DIRECTIVE.sub(one, text)


def split_source(text: str) -> tuple[str, str, str]:
    """Return the title, the description and the body of a src page, without comment lines."""
    if text.count("\n") < 2:  # noqa: PLR2004  a title line and a description line
        raise BuildError("needs a title line, a description line and the body")
    name, description, rest = text.split("\n", 2)
    return (
        name,
        description,
        "\n".join(line for line in rest.split("\n") if not COMMENT_LINE.fullmatch(line)),
    )


def page_title(title: str, page: str) -> str:
    """Return the browser title of a page."""
    if page == "index.html":
        return "Sisu — Simple to write. Fast to run. Easy to verify."
    if title.startswith("Sisu —"):
        return title
    return f"{title} — Sisu"


def social_meta(title: str, description: str, canonical: str | None) -> str:
    """Return canonical, Open Graph and Twitter metadata tags for a page."""
    esc_title = html.escape(title)
    esc_desc = html.escape(description)
    og_image = f"{SITE_URL}assets/og-card.png"
    lines: list[str] = []
    if canonical is not None:
        esc_url = html.escape(canonical)
        lines.append(f'<link rel="canonical" href="{esc_url}">')
        lines.append(f'<meta property="og:url" content="{esc_url}">')
    lines.extend(
        [
            '<meta property="og:type" content="website">',
            '<meta property="og:site_name" content="Sisu">',
            f'<meta property="og:title" content="{esc_title}">',
            f'<meta property="og:description" content="{esc_desc}">',
            f'<meta property="og:image" content="{og_image}">',
            '<meta name="twitter:card" content="summary_large_image">',
            f'<meta name="twitter:title" content="{esc_title}">',
            f'<meta name="twitter:description" content="{esc_desc}">',
            f'<meta name="twitter:image" content="{og_image}">',
        ]
    )
    return "\n".join(lines)


def assemble(  # noqa: PLR0913  one call site per page, and the keywords name each part
    body: str,
    *,
    title: str,
    description: str,
    page: str,
    depth: int,
    context: dict[str, str],
    canonical_path: str | None = None,
) -> str:
    """Return the head, the body and the foot, with `page`'s nav link marked current."""
    # 404.html is served at any depth, so its links start at the site root.
    root = "/" if page == "404.html" else "../" * depth
    link = f'<a href="{{{{root}}}}{page}">'
    head, foot = (
        read(part).replace(link, link[:-1] + ' aria-current="page">')
        for part in ("_head.html", "_foot.html")
    )
    full_title = page_title(title, page)
    rel_url = page if canonical_path is None else canonical_path
    canonical: str | None = None
    if page != "404.html":
        canonical = SITE_URL if rel_url == "index.html" else f"{SITE_URL}{rel_url}"
    names = context | {
        "root": root,
        "title": html.escape(full_title),
        "description": html.escape(description),
        "social-meta": social_meta(full_title, description, canonical),
    }
    return expand(head + body + foot, names)


COMMENT_LINE = re.compile(r" *<!--.*-->")
# The file each build writes into its output, so that the next one knows the directory is its own.
MARKER = ".built-by-build-py"


SECTION = re.compile(r'<(h[23])\b[^>]*\bid="([^"]+)"[^>]*>(.*?)</\1>', re.DOTALL)


def _plain_text(fragment: str) -> str:
    """Strip HTML tags and unescape entities in a short heading fragment."""
    return html.unescape(re.sub(r"<[^>]+>", "", fragment)).strip()


def _src_search_entries(src_pages: list[tuple[str, str, str, str]]) -> list[dict[str, str]]:
    """Build search entries for top-level pages and their section headings."""
    entries: list[dict[str, str]] = []
    for filename, title_text, description, rendered in src_pages:
        if filename == "404.html":
            continue
        entries.append({"t": title_text, "u": filename, "k": "Page", "d": description})
        if filename == "diagnostics.html":
            continue
        for _, slug, raw_heading in SECTION.findall(rendered):
            if heading := _plain_text(raw_heading):
                entries.append({"t": heading, "u": f"{filename}#{slug}", "k": title_text})
    return entries


def _ref_search_entries(ref_pages: list[dict[str, Any]]) -> list[dict[str, str]]:
    """Build search entries for language reference pages and their sections."""
    entries: list[dict[str, str]] = []
    for page in ref_pages:
        url = (
            "reference/index.html" if page["file"] == "README" else f"reference/{page['file']}.html"
        )
        ref_title = plain(MD.parseInline(page["title"])[0])
        entries.append({"t": ref_title, "u": url, "k": "Reference", "d": page["description"]})
        for _, slug, inline_html, _ in page["headings"]:
            if heading := _plain_text(inline_html):
                entries.append({"t": heading, "u": f"{url}#{slug}", "k": f"Ref · {ref_title}"})
    return entries


def search_entries(
    src_pages: list[tuple[str, str, str, str]],
    ref_pages: list[dict[str, Any]],
) -> list[dict[str, str]]:
    """Build compact search entries for pages, headings, reference topics and diagnostics.

    An entry has a title `t`, a URL `u` and a kind `k`. Only a page also has a description `d`.
    """
    diag_entries = [
        {
            "t": f"{code}: {plain(MD.parseInline(title(code, explanation(code)))[0])}",
            "u": f"diagnostics/{code}.html",
            "k": "Diagnostic",
        }
        for code in explanation_codes()
    ]
    return [*_src_search_entries(src_pages), *_ref_search_entries(ref_pages), *diag_entries]


def sitemap_xml(urls: list[str]) -> str:
    """Return a sitemap.xml listing every public URL."""
    rows = "\n".join(f"  <url><loc>{html.escape(url)}</loc></url>" for url in urls)
    return (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n'
        f"{rows}\n"
        "</urlset>\n"
    )


# The files that configure the host, Cloudflare Workers Static Assets (see wrangler.jsonc).
# A font never changes under its name. Every other file keeps its name when it changes, so the
# browser asks for it again. `!` drops the value of the wider rule: two values would be joined.
# With `html_handling: "none"`, the host serves only exact paths, so `/` needs a rewrite.
HOST_FILES = {
    "_headers": """/*
  Cache-Control: public, max-age=0, must-revalidate
  Referrer-Policy: strict-origin-when-cross-origin
  X-Content-Type-Options: nosniff
  X-Frame-Options: DENY

/assets/fonts/*
  ! Cache-Control
  Cache-Control: public, max-age=31536000, immutable
""",
    "_redirects": (
        "/ /index.html 200\n"
        "/reference/ /reference/index.html 200\n"
        "/reference /reference/index.html 301\n"
        "/status.html /roadmap.html 301\n"
        "/status /roadmap.html 301\n"
        "/roadmap /roadmap.html 301\n"
    ),
    ".assetsignore": f"{MARKER}\n",
    "robots.txt": f"User-agent: *\nAllow: /\nSitemap: {SITE_URL}sitemap.xml\n",
}
# The pipeline diagram of docs/architecture.md, which the Architecture page shows.
DIAGRAMS = ("sisu-pipeline-light.svg", "sisu-pipeline-dark.svg")


def _prepare_out_dir(out: Path) -> None:
    """Reset `out` after checking that it is safe to replace."""
    dest = out.resolve()
    if SITE.is_relative_to(dest) or (
        dest.is_relative_to(SITE) and not dest.is_relative_to(SITE / "_site")
    ):
        raise BuildError(f"{out} is a build input; choose another --out")
    if out.exists():
        if any(out.iterdir()) and not (out / MARKER).is_file():
            raise BuildError(
                f"{out} holds files not built by site/build.py; remove it or choose another --out"
            )
        shutil.rmtree(out)
    shutil.copytree(SITE / "assets", out / "assets")
    for name in DIAGRAMS:
        shutil.copyfile(ROOT / "docs/architecture" / name, out / "assets" / name)
    for name, text in HOST_FILES.items():
        (out / name).write_text(text, encoding="utf-8")
    (out / MARKER).write_text(
        "site/build.py built this directory and replaces it on the next build.\n", encoding="utf-8"
    )


def build(out: Path) -> None:
    """Build the site into `out`."""
    _prepare_out_dir(out)
    src_pages: list[tuple[str, str, str, str]] = []
    sitemap_urls: list[str] = []
    for src in sorted((SITE / "src").glob("*.html")):
        text = src.read_text(encoding="utf-8")
        try:
            name, description, body = split_source(text)
            page = assemble(
                body, title=name, description=description, page=src.name, depth=0, context={}
            )
        except BuildError as e:
            raise BuildError(f"{src.relative_to(ROOT)}: {e}") from e
        (out / src.name).write_text(page, encoding="utf-8")
        src_pages.append((src.name, name, description, page))
        if src.name != "404.html":
            sitemap_urls.append(SITE_URL if src.name == "index.html" else f"{SITE_URL}{src.name}")
    (out / "diagnostics").mkdir()
    for code in explanation_codes():
        try:
            page = code_page(code)
        except BuildError as e:
            raise BuildError(f"docs/diagnostics/{code}.md: {e}") from e
        (out / "diagnostics" / f"{code}.html").write_text(page, encoding="utf-8")
        sitemap_urls.append(f"{SITE_URL}diagnostics/{code}.html")
    pages = reference_list()
    if found := reference_list_problems(
        [page["file"] for page in pages], sorted(p.stem for p in REFERENCE.glob("*.md"))
    ):
        raise BuildError("\n".join(found))
    (out / "reference").mkdir()
    pages = reference_pages(pages)
    for i, page in enumerate(pages):
        name = "index.html" if page["file"] == "README" else f"{page['file']}.html"
        (out / "reference" / name).write_text(reference_page(i, pages), encoding="utf-8")
        sitemap_urls.append(f"{SITE_URL}reference/{name}")
    (out / "assets" / "search.json").write_text(
        json.dumps(search_entries(src_pages, pages), separators=(",", ":")), encoding="utf-8"
    )
    (out / "sitemap.xml").write_text(sitemap_xml(sitemap_urls), encoding="utf-8")


SCHEME = re.compile(r"[a-z][a-z0-9+.-]*:|//")
FOREIGN = re.compile(r"(?:https?:)?//", re.IGNORECASE)
CSS_URL = re.compile(r'url\(\s*([\'"]?)(.*?)\1\s*\)|@import\s+([\'"])(.*?)\3')
HEADING = re.compile(r"<h([1-6])\b")
MILESTONE_ID = re.compile(r"\bM\d+\b")
HIDDEN = re.compile(r"<(pre|code|script|style)\b.*?</\1>", re.DOTALL)
# Inline tags join their text: `M<strong>8</strong>` reads "M8". Any other tag separates text.
INLINE_TAG = re.compile(
    r"</?(?:a|abbr|b|cite|del|em|i|ins|mark|q|s|small|span|strong|sub|sup|u)\b[^>]*>"
)
# A <pre> with no data-lang holds diag_html output, which shows what sisu prints.
UNTAGGED_PRE = re.compile(r"<pre\b(?![^>]*\bdata-lang=)[^>]*>.*?</pre>", re.DOTALL)


def visible(text: str) -> str:
    """Return the page's text outside tags and outside <pre>, <code>, <script> and <style>."""
    return re.sub(r"<[^>]*>", " ", INLINE_TAG.sub("", HIDDEN.sub(" ", text)))


class Tags(HTMLParser):
    """A page's `href` and `src` values with their tags, its ids, and whether it has inline CSS."""

    def __init__(self, text: str) -> None:
        super().__init__()
        self.links: list[tuple[str, str]] = []
        self.resources: list[tuple[str, str]] = []
        self.ids: set[str] = set()
        self.inline_css = False
        self.feed(text)
        self.close()

    @override
    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        rel = dict(attrs).get("rel")
        for name, value in attrs:
            if name in ("href", "src") and value is not None:
                self.links.append((tag, value))
                if tag in ("script", "img") or (tag == "link" and rel != "canonical"):
                    self.resources.append((tag, value))
            elif name == "id" and value is not None:
                self.ids.add(value)
            elif name == "style":
                self.inline_css = True
        if tag == "style":
            self.inline_css = True


def link_problems(
    out: Path, page: Path, links: list[tuple[str, str]], ids: dict[Path, set[str]]
) -> Iterator[str]:
    """Yield the problems of the links of `page`."""
    for _, target in links:
        if target.startswith(BLOB):
            path, _, anchor = target.removeprefix(BLOB).partition("#")
            if path not in check_links.TRACKED:
                yield f"{target} names no tracked file"
            elif (
                anchor
                and path.endswith(".md")
                and anchor.lower() not in set(check_links.anchors(ROOT / path))
            ):
                yield f"missing anchor {target}"
            continue
        if SCHEME.match(target):
            continue
        file, hash_, anchor = target.partition("#")
        file = file.partition("?")[0]
        if file.startswith("/"):
            dest = out / file.removeprefix("/")
        else:
            dest = page.parent / file if file else page
        dest = dest.resolve()
        if not dest.is_file() or not dest.is_relative_to(out.resolve()):
            yield f"missing {target}"
        elif hash_ and dest.suffix == ".html" and anchor not in ids[dest]:
            yield f"missing anchor {target}"


def page_problems(  # noqa: C901, PLR0913  one check after the other, as the page is read once. The arguments are the page, its text, its tags, its ids and one flag, which the checks read
    out: Path, page: Path, text: str, tags: Tags, ids: dict[Path, set[str]], *, forbid_tk: bool
) -> Iterator[str]:
    """Yield the problems of one built page."""
    yield from link_problems(out, page, tags.links, ids)
    for _tag, url in tags.resources:
        if FOREIGN.match(url):
            yield f"loads {url} from another host"
    if tags.inline_css:
        yield "holds a <style> or a style attribute; put the CSS in assets/site.css"
    levels = [int(level) for level in HEADING.findall(text)]
    if levels.count(1) != 1:
        yield f"has {levels.count(1)} <h1>, not one"
    for before, level in zip([0, *levels], levels, strict=False):
        if level > before + 1:
            yield (
                f"<h{level}> after <h{before}> skips a level"
                if before
                else f"starts with <h{level}>, not <h1>"
            )
    if "<!--" in text:
        yield "holds a <!-- comment"
    if re.search("milestone", UNTAGGED_PRE.sub("", text), re.IGNORECASE) or MILESTONE_ID.search(
        visible(text)
    ):
        yield "names a milestone"
    if re.search("kotlin", text, re.IGNORECASE):
        yield "names Kotlin"
    if forbid_tk and "[TK" in text:
        yield "holds a [TK] marker"


def css_problems(out: Path, base: Path, css: str) -> Iterator[str]:
    """Yield the problems of the CSS text `css`, whose relative URLs start at `base`."""
    for m in CSS_URL.finditer(css):
        target = m[2] if m[2] is not None else m[4]
        if target.startswith("data:"):
            continue
        if SCHEME.match(target):
            yield f"loads {target} from another host"
            continue
        dest = (base / re.split("[?#]", target)[0]).resolve()
        if not dest.is_file() or not dest.is_relative_to(out.resolve()):
            yield f"missing {target}"


# A row of the Decisions page: the ADR's GitHub link around its number and title.
ADR_ROW = re.compile(
    re.escape(BLOB)
    + r'(docs/adr/[^"#]+\.md)"[^>]*>\s*<span class="num">(\d+)</span>\s*<b>(.*?)</b>',
    re.DOTALL,
)
# What follows a row's title in its <b>: a status note the ADR's heading does not hold.
ADR_NOTE = re.compile(r'<(?:small>|span class="soon">)')


# The first ADR that must have a "## Reconsider when" section (ADR 0050).
FIRST_ADR_WITH_RECONSIDER = 50


def adr_problems(text: str) -> Iterator[str]:
    """Each ADR is listed once, by its GitHub link, under its heading rendered inline."""
    rows: dict[str, list[tuple[str, str]]] = {}
    for m in ADR_ROW.finditer(text):
        rows.setdefault(m[1], []).append((m[2], ADR_NOTE.split(m[3])[0].strip()))
    for file in adr_files():
        path = file.relative_to(ROOT).as_posix()
        if len(rows.get(path, [])) != 1:
            yield f"lists {path} {len(rows.get(path, []))} times, not once"
            continue
        lines = file.read_text(encoding="utf-8").splitlines()
        heading = next((line for line in lines if line.startswith("# ")), None)
        if heading is None:
            yield f'{path} has no "# " heading'
            continue
        num, title = rows[path][0]
        if num != file.name[:4]:
            yield f"numbers {path} {num!r}, not {file.name[:4]!r}"
        want = MarkdownIt().renderInline(heading.removeprefix("# "))
        if title != want:
            yield f"titles {path} {title!r}, not its heading {want!r}"
        if int(file.name[:4]) >= FIRST_ADR_WITH_RECONSIDER and "## Reconsider when" not in lines:
            yield f'{path} has no "## Reconsider when" section'


def check_site(out: Path, *, forbid_tk: bool = False) -> list[str]:
    """Every problem in the built site, one string each naming the file."""
    texts = {page: page.read_text(encoding="utf-8") for page in sorted(out.rglob("*.html"))}
    tags = {page: Tags(text) for page, text in texts.items()}
    ids = {page.resolve(): tags[page].ids for page in texts}
    found: list[str] = []
    for page, text in texts.items():
        found += [
            f"{page.relative_to(out)}: {p}"
            for p in page_problems(out, page, text, tags[page], ids, forbid_tk=forbid_tk)
        ]
        if page == out / "decisions.html":
            found += [f"decisions.html: {p}" for p in adr_problems(text)]
    found += [f"data/categories.toml: {p}" for p in category_problems()]
    for css in sorted(out.rglob("*.css")):
        found += [
            f"{css.relative_to(out)}: {p}"
            for p in css_problems(out, css.parent, css.read_text(encoding="utf-8"))
        ]
    return found


def main(argv: list[str]) -> int:
    """Run the command line `argv`, and return the exit code."""
    parser = argparse.ArgumentParser(description="Build the site and check it.")
    parser.add_argument(
        "--out", type=Path, default=SITE / "_site", help="where to build (default: site/_site)"
    )
    parser.add_argument("--forbid-tk", action="store_true", help="also fail on any [TK marker")
    parser.add_argument("--test", action="store_true", help="run build_test.py instead")
    parser.add_argument(
        "--categories",
        action="store_true",
        help="only check data/categories.toml against docs/diagnostics",
    )
    parser.add_argument(
        "--decisions", action="store_true", help="only check src/decisions.html against docs/adr"
    )
    args = parser.parse_args(argv)
    if args.test:
        sys.path.insert(0, str(SITE))
        sys.modules.setdefault("build", sys.modules[__name__])
        suite = unittest.defaultTestLoader.loadTestsFromName("build_test")
        return 0 if unittest.TextTestRunner().run(suite).wasSuccessful() else 1
    try:
        if args.categories:
            found = [f"data/categories.toml: {p}" for p in category_problems()]
        elif args.decisions:
            found = [
                f"decisions.html: {p}"
                for p in adr_problems(split_source(read("src/decisions.html"))[2])
            ]
        else:
            build(args.out)
            found = check_site(args.out, forbid_tk=args.forbid_tk)
    except BuildError as e:
        print(e)
        return 1
    for problem in found:
        print(problem)
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
