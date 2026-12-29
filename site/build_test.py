"""Tests for build.py. Run them with `uv run --locked --script site/build.py --test`."""

import contextlib
import html
import io
import json
import os
import re
import subprocess
import tempfile
import unittest
from collections.abc import Mapping
from html.parser import HTMLParser
from pathlib import Path
from typing import Any, override
from unittest import mock

import build

# The E0032 output quoted in the mockup's site/src/diagnostics.html, unescaped.
E0032 = """error[E0032]: expected `f64`, found `i64`
 --> main.sisu:4:11
  |
4 |     print(n * x)
  |           ^
  |
help: if the types are right, convert it with `f64(...)`
  |
4 |     print(f64(n) * x)
  |           ++++ +

sisu: 1 error
sisu: for more on a code, run `sisu explain <code>`: E0032
"""

# The mockup's spans for those lines, each with its newline moved inside, before `</span>`.
E0032_SPANS = [
    '<span class="ln"><span class="e">error[E0032]</span>: expected `f64`, found `i64`\n</span>',
    '<span class="ln"> <span class="g">--&gt;</span> main.sisu:4:11\n</span>',
    '<span class="ln">  <span class="g">|</span>           <span class="e">^</span>\n</span>',
    '<span class="ln"><span class="h">help</span>: if the types are right, convert it with `f64(...)`\n</span>',
    '<span class="ln"><span class="g">4 |</span>     print(<span class="add">f64(</span>n<span class="add">)</span> * x)\n</span>',
]

# Lines that colour other ways: each input line, then the span diag_html must give it.
COLOURED = [
    # The header of site/programs/explanations/W0002.err.
    (
        "warning[W0002]: `count` is never reassigned\n",
        '<span class="ln"><span class="h">warning[W0002]</span>: `count` is never reassigned\n</span>',
    ),
    # Line 7 of crates/sisuc/tests/diagnostics/W0004-branch.err.
    (
        "  = help: use it, or write `let _ =` to drop it on purpose\n",
        '<span class="ln">  <span class="g">=</span> <span class="h">help</span>: use it, or write `let _ =` to drop it on purpose\n</span>',
    ),
    # From `sisu check` on a program whose `let n` follows two wide characters: the `+` markers
    # count display columns, where 界 takes two.
    (
        '2 |     if "界" == "界" { let mut n = 1\n  |                           +++\n',
        '<span class="ln"><span class="g">2 |</span>     if "界" == "界" { let <span class="add">mut</span> n = 1\n</span>',
    ),
]

PAGE = "<!doctype html><html><head></head><body><h1>Page</h1>{}</body></html>"

# Two areas and two horizons: the first has a note, a counted directive, and two links.
STATUS = """
[[horizon]]
id = "horizon-1"
label = "Horizon 1"
name = "Core"
intro = "First <code>h</code>."
proofs = ["First proof."]

[[horizon]]
id = "horizon-2"
label = "Horizon 2"
name = "Systems"
intro = "Systems work."

[[area]]
id = "one"
name = "One"
intro = "Intro <code>x</code>"
note = "Careful."
[[area.feature]]
text = "Alpha for {{diagnostic-count}} codes"
state = "works"
notes = [["ADR 1", "docs/adr/0001-first.md"], ["Roadmap: here", "docs/roadmap.md#what-works-today"]]
[[area.feature]]
text = "Beta"
state = "works"
notes = []
[[area.feature]]
text = "Gamma"
state = "next"
horizon = "horizon-1"
notes = [["Roadmap", "docs/roadmap.md"]]

[[area]]
id = "two"
name = "Two"
intro = "Second."
note = ""
[[area.feature]]
text = "Delta"
state = "works"
notes = [["Roadmap", "docs/roadmap.md"]]
[[area.feature]]
text = "Epsilon"
state = "planned"
horizon = "horizon-2"
notes = [["Roadmap", "docs/roadmap.md"]]
"""


BENCH_HEADER = "| Language | Wall (s) | CPU (s) | Peak RSS (MiB) | Binary (KiB) | Build (s) |\n| --- | ---: | ---: | ---: | ---: | ---: |\n"
BENCH_NEW_HEADER = "| Language | Min (s) | Median (s) | CPU (s) | Peak RSS (MiB) | Binary (KiB) | Build (s) |\n| --- | ---: | ---: | ---: | ---: | ---: | ---: |\n"


def format_sisu_cell(cell: str) -> str:
    if cell == "-":
        return "-"
    if cell.endswith(" *"):
        return f"**{cell[:-2]}** *"
    return f"**{cell}**"


def md_table(program: str, walls: dict[str, str], builds: dict[str, str] | None = None) -> str:
    """A `### <program>` table: `walls` maps each language to its Wall cell, `builds` to its Build cell.
    By default every build takes 0.05 and Python has none.
    """
    builds = builds or {lang: "-" if lang == "Python" else "0.05" for lang in walls}
    rows: list[str] = []
    for lang, wall in walls.items():
        cells = [lang, wall, "0.1", "1.0", "9", builds[lang]]
        rows.append(
            "| " + " | ".join(format_sisu_cell(c) for c in cells) + " |"
            if lang == "Sisu"
            else "| " + " | ".join(cells) + " |"
        )
    return f"### {program}\n\n{BENCH_HEADER}" + "\n".join(rows) + "\n\n"


def md_new_table(
    program: str,
    medians: dict[str, str],
    *,
    mins: dict[str, str] | None = None,
    builds: dict[str, str] | None = None,
    header: str = BENCH_NEW_HEADER,
) -> str:
    mins = mins or {lang: val.removesuffix(" *") for lang, val in medians.items()}
    builds = builds or {lang: "-" if lang == "Python" else "0.050" for lang in medians}
    rows: list[str] = []
    for lang, median in medians.items():
        cells = [lang, mins[lang], median, "0.10", "1.0", "9", builds[lang]]
        rows.append(
            "| " + " | ".join(format_sisu_cell(c) for c in cells) + " |"
            if lang == "Sisu"
            else "| " + " | ".join(cells) + " |"
        )
    digest = f"Stdout SHA-256: {'0123456789abcdef' * 4}\n\n"
    return f"### {program}\n\n{digest}{header}" + "\n".join(rows) + "\n\n"


# The mockup's fib values, then a hello whose Wall cells agree, in the order the Markdown has them.
FIB = {"Rust": "0.17", "C": "0.18", "Sisu": "0.26", "Java": "0.27", "Go": "0.28", "Python": "5.18"}
HELLO = dict.fromkeys(FIB, "0.00")
HELLO_BUILDS = {
    "Go": "0.037",
    "C": "0.053",
    "Sisu": "0.058",
    "Rust": "0.073",
    "Java": "0.196",
    "Python": "-",
}
BENCH_LI = r'<li( class="\w+")?><span>(\w+)</span><span class="track">(.*?)</span><span class="val">(.*?)</span></li>'


def bar(width: str) -> str:
    """The bar of a chart row, `width` percent wide."""
    return f'<svg aria-hidden="true"><rect width="{width}%" height="100%"/></svg>'


def bench_md(
    *tables: str, intro: str = "Commit abc1234, on 2026-10-12.\n\nOn a machine.\n\n"
) -> str:
    return (
        f"# Benchmarks\n\nAbout.\n\n## Results\n\n{intro}"
        + "".join(tables)
        + "## The programs\n\nText.\n"
    )


def temp_file(test: unittest.TestCase, text: str) -> Path:
    """A file holding `text`, removed when the test ends."""
    tmp = tempfile.TemporaryDirectory()
    test.addCleanup(tmp.cleanup)
    path = Path(tmp.name) / "f"
    path.write_text(text, encoding="utf-8")
    return path


def fake_site(
    test: unittest.TestCase, pages: Mapping[str, str], repo: Mapping[str, str] | None = None
) -> Path:
    """A repository whose site/src holds `pages`, standing in for build.ROOT and build.SITE.
    `repo` maps other repository paths to their text.
    """
    tmp = tempfile.TemporaryDirectory()
    test.addCleanup(tmp.cleanup)
    site = Path(tmp.name).resolve() / "site"
    (site / "assets").mkdir(parents=True)
    (site / "src").mkdir()
    for name in ("_head.html", "_foot.html"):
        (site / name).write_text("", encoding="utf-8")
    (site / "data").mkdir()
    (site / "data/categories.toml").write_text("category = []\n", encoding="utf-8")
    (site / "data/reference.toml").write_text("page = []\n", encoding="utf-8")
    for name in build.DIAGRAMS:
        (site.parent / "docs/architecture").mkdir(parents=True, exist_ok=True)
        (site.parent / "docs/architecture" / name).write_text("<svg/>", encoding="utf-8")
    for name, text in pages.items():
        (site / "src" / name).write_text(text, encoding="utf-8")
    for name, text in (repo or {}).items():
        (site.parent / name).parent.mkdir(parents=True, exist_ok=True)
        (site.parent / name).write_text(text, encoding="utf-8")
    test.enterContext(mock.patch.object(build, "ROOT", site.parent))
    test.enterContext(mock.patch.object(build, "SITE", site))
    test.enterContext(mock.patch.object(build, "REFERENCE", site.parent / "docs/reference"))
    return site


def adr_row(num: str, slug: str, title: str, shown: str | None = None) -> str:
    """A Decisions row linking docs/adr/{num}-{slug}.md and showing the number `shown` (default `num`)."""
    return f'<li><a href="{build.BLOB}docs/adr/{num}-{slug}.md"><span class="num">{shown or num}</span><b>{title}</b><span>x</span></a></li>'


def problems(test: unittest.TestCase, files: Mapping[str, str], **kwargs: bool) -> list[str]:
    """check_site over a site holding `files`: {relative path: text}."""
    tmp = tempfile.TemporaryDirectory()
    test.addCleanup(tmp.cleanup)
    out = Path(tmp.name)
    for name, text in files.items():
        (out / name).parent.mkdir(parents=True, exist_ok=True)
        (out / name).write_text(text, encoding="utf-8")
    return build.check_site(out, **kwargs)


# Three made-up language reference pages that hold every feature the build reads: `##` and `###`
# headings, a marker, each companion block, a `pending` example and an `args` example.
FENCE = "```"
REF_PAGES = {
    "README": f"""# Language reference

The language reference says what each construct means. See [the escapes](literals.md#escapes).

{FENCE}sisu
fn main() {{
    print(1) // 1
}}
{FENCE}
""",
    "literals": f"""# Literals

A *literal* is a value written in the source.

## Integers

{FENCE}sisu
fn main() {{
    // a note // error[E9999]
    print(1000_) // error[E0008]
}}
{FENCE}

### Escapes

{FENCE}sisu args="a b"
fn main() {{
    print(read_line() ?? "none")
}}
{FENCE}
{FENCE}input
hi
{FENCE}
{FENCE}output
hi
{FENCE}
{FENCE}stderr
note
{FENCE}

## Planned

{FENCE}sisu pending
fn main() {{
    let x = extern 1
}}
{FENCE}
""",
    "later": f"""# Later

## Soon

{FENCE}sisu pending
fn main() {{
    soon()
}}
{FENCE}
""",
}


def reference_dir(
    test: unittest.TestCase, pages: Mapping[str, str], listed: list[str] | None = None
) -> list[dict[str, Any]]:
    """docs/reference holding `pages`, {stem: Markdown}; reference.toml lists `listed` (default: the stems)."""
    tmp = tempfile.TemporaryDirectory()
    test.addCleanup(tmp.cleanup)
    folder = Path(tmp.name)
    for stem, text in pages.items():
        (folder / f"{stem}.md").write_text(text, encoding="utf-8")
    entries = [{"file": stem, "description": f"About {stem}."} for stem in (listed or pages)]
    test.enterContext(mock.patch.object(build, "REFERENCE", folder))
    test.enterContext(mock.patch.object(build, "reference_list", return_value=entries))
    return entries


def built_site(
    test: unittest.TestCase, pages: Mapping[str, str], listed: list[str] | None = None
) -> Path:
    """The real site built with `pages` and the pages that the tour names as its references."""
    reference_dir(
        test,
        {
            **pages,
            "closures": "# Closures\n\n## Function types\n\nText.\n",
            "testing": "# Testing\n\nText.\n",
        },
        listed,
    )
    tmp = tempfile.TemporaryDirectory()
    test.addCleanup(tmp.cleanup)
    out = Path(tmp.name) / "site"
    build.build(out)
    return out


def ref_html(
    test: unittest.TestCase,
    markdown: str,
    proofs: Mapping[str, list[tuple[str, int]]] | None = None,
) -> tuple[str, list[tuple[int, str, str, bool]], bool]:
    """reference_html of `markdown`, read from a file as a page is."""
    return build.reference_html(markdown, temp_file(test, markdown), proofs=proofs)


HAND_KEPT_COMMIT = re.compile(r"\bat commit ([0-9a-f]{7,40})\b")


def check_hand_kept_commits(pages: list[Path], repo: Path) -> tuple[int, list[str]]:
    """Return `(checked_count, problems)` for `at commit <sha>` ancestors of origin/main."""
    env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
    has_origin_main = (
        subprocess.run(
            ["git", "-C", str(repo), "rev-parse", "--verify", "--quiet", "origin/main"],
            capture_output=True,
            check=False,
            env=env,
        ).returncode
        == 0
    )
    if has_origin_main:
        merge_base = subprocess.run(
            ["git", "-C", str(repo), "merge-base", "origin/main", "HEAD"],
            capture_output=True,
            text=True,
            check=True,
            env=env,
        ).stdout.strip()
        target_ref = merge_base
        target_label = f"merge-base origin/main HEAD ({merge_base[:8]})"
    else:
        target_ref = "HEAD"
        target_label = "HEAD"
    checked = 0
    found: list[str] = []
    for page in pages:
        text = page.read_text(encoding="utf-8")
        for match in HAND_KEPT_COMMIT.finditer(text):
            checked += 1
            sha = match.group(1)
            result = subprocess.run(
                ["git", "-C", str(repo), "merge-base", "--is-ancestor", sha, target_ref],
                capture_output=True,
                check=False,
                env=env,
            )
            if result.returncode != 0:
                found.append(f"{page.name}: commit {sha} is not an ancestor of {target_label}")
    return checked, found


def companion_blocks(markdown: str) -> int:
    """The `output`, `input` and `stderr` fences of a page, read line by line apart from markdown-it."""
    count, fence = 0, None
    for line in markdown.splitlines():
        ticks = len(line) - len(line.lstrip("`"))
        if fence is None and ticks >= 3:
            fence = ticks
            count += line[ticks:].strip() in ("output", "input", "stderr")
        elif fence is not None and ticks >= fence and not line[ticks:].strip():
            fence = None
    return count


class Build(unittest.TestCase):
    def assert_fails(self, page: str, found: list[str]) -> None:
        """`found` is exactly one problem, and it names `page`."""
        self.assertEqual(len(found), 1, found)
        self.assertIn(page, found[0])

    def test_diag_json_and_diag_fix_should_apply_compiler_edits(self) -> None:
        text = "// ä\nfn main() {\n    let x = 1\n    x = 2\n}\n"
        source = temp_file(self, text)
        raw = text.encode("utf-8")
        first = raw.index(b"x = 1")
        second = raw.index(b"2")
        record = json.dumps(
            {
                "kind": "diagnostic",
                "code": "E0001",
                "fixes": [
                    {
                        "safe": True,
                        "edits": [
                            {"start": first, "end": first, "replacement": "mut "},
                            {"start": second, "end": second + 1, "replacement": "3"},
                        ],
                    }
                ],
            }
        )
        diag = temp_file(self, record + "\n")
        self.assertIn('"code": "E0001"', build.expand(f"{{{{diag-json {diag}}}}}", {}))
        self.assertEqual(
            build.expand(f"{{{{diag-fix {source} {diag}}}}}", {}),
            "// ä\nfn main() {\n    let mut x = 1\n    x = 3\n}\n",
        )

    def test_build_should_write_search_index_and_sitemap(self) -> None:
        site = fake_site(
            self,
            {
                "index.html": 'Sisu\nDesc.\n<h1>Sisu</h1><h2 id="copy">Copy</h2>'
                '<h3 id="deep">Deep <code>x</code></h3><h3>No id</h3>\n',
                "404.html": "Missing\nDesc.\n<h1>Missing</h1>\n",
            },
            {
                "docs/diagnostics/E0001.md": "# E0001: test\n\nRule.\n\n## Fixed\n\nOk.\n",
                "site/programs/explanations/E0001.err": "error[E0001]: x\n",
                "site/programs/explanations/E0001.json": json.dumps(
                    {"kind": "diagnostic", "code": "E0001", "severity": "error", "fixes": []}
                )
                + "\n",
                "site/_code.html": "<h1>{{code}}</h1>",
                "site/_reference.html": "<h1>{{heading}}</h1>",
                "site/data/categories.toml": '[[category]]\nid = "a"\nname = "A"\ncodes = ["E0001"]\n',
                "site/data/reference.toml": '[[page]]\nfile = "README"\ndescription = "Ref."\n',
                "docs/reference/README.md": "# Language reference\n\n## Rules\n\n### Fine print\n\nText.\n",
            },
        )
        out = site / "_site"
        build.build(out)
        entries = json.loads((out / "assets/search.json").read_text(encoding="utf-8"))
        self.assertIn({"t": "Copy", "u": "index.html#copy", "k": "Sisu"}, entries)
        self.assertIn({"t": "Deep x", "u": "index.html#deep", "k": "Sisu"}, entries)
        self.assertFalse(any(e["t"] == "No id" for e in entries))
        self.assertIn(
            {
                "t": "Fine print",
                "u": "reference/index.html#fine-print",
                "k": "Ref · Language reference",
            },
            entries,
        )
        self.assertIn(
            {"t": "E0001: Test", "u": "diagnostics/E0001.html", "k": "Diagnostic"}, entries
        )
        self.assertIn(
            {"t": "Language reference", "u": "reference/index.html", "k": "Reference", "d": "Ref."},
            entries,
        )
        self.assertFalse(any(e["u"] == "404.html" for e in entries))
        sitemap = (out / "sitemap.xml").read_text(encoding="utf-8")
        for url in (
            build.SITE_URL,
            f"{build.SITE_URL}diagnostics/E0001.html",
            f"{build.SITE_URL}reference/index.html",
        ):
            self.assertIn(f"<loc>{url}</loc>", sitemap)
        self.assertNotIn("404.html", sitemap)

    def test_build_should_write_the_files_that_configure_the_host(self) -> None:
        site = fake_site(self, {"index.html": "Home\nDesc.\n<h1>Home</h1>\n"})
        out = site / "_site"
        build.build(out)
        files = {name: (out / name).read_text(encoding="utf-8") for name in build.HOST_FILES}
        self.assertEqual(
            files["robots.txt"],
            "User-agent: *\nAllow: /\nSitemap: https://sisu-lang.org/sitemap.xml\n",
        )
        self.assertEqual(files[".assetsignore"].split(), [build.MARKER])
        # The host has no index lookup, so the root is a rewrite.
        self.assertEqual(
            files["_redirects"],
            "/ /index.html 200\n"
            "/reference/ /reference/index.html 200\n"
            "/reference /reference/index.html 301\n"
            "/status.html /roadmap.html 301\n"
            "/status /roadmap.html 301\n"
            "/roadmap /roadmap.html 301\n",
        )
        everything, fonts = files["_headers"].split("\n\n")
        self.assertTrue(everything.startswith("/*\n"))
        for header in (
            "Cache-Control: public, max-age=0, must-revalidate",
            "Referrer-Policy: strict-origin-when-cross-origin",
            "X-Content-Type-Options: nosniff",
            "X-Frame-Options: DENY",
        ):
            self.assertIn(f"\n  {header}", everything)
        # Two rules that match one file join their values, so the font rule first drops the other.
        self.assertEqual(
            fonts.splitlines(),
            [
                "/assets/fonts/*",
                "  ! Cache-Control",
                "  Cache-Control: public, max-age=31536000, immutable",
            ],
        )

    def test_wrangler_config_should_serve_the_built_directory(self) -> None:
        text = (build.ROOT / "wrangler.jsonc").read_text(encoding="utf-8")
        config = json.loads(re.sub(r"^\s*//.*$", "", text, flags=re.MULTILINE))
        self.assertEqual(config["name"], "sisu-site")
        self.assertEqual(
            config["assets"],
            {
                "directory": "./site/_site",
                "not_found_handling": "404-page",
                "html_handling": "none",
            },
        )

    def test_build_should_copy_the_pipeline_diagrams(self) -> None:
        site = fake_site(self, {"index.html": "Home\nDesc.\n<h1>Home</h1>\n"})
        build.build(site / "_site")
        for name in build.DIAGRAMS:
            self.assertEqual((site / "_site/assets" / name).read_text(encoding="utf-8"), "<svg/>")

    def test_canonical_and_social_meta_should_match_each_page_kind(self) -> None:
        cases = [
            ("index.html", None, build.SITE_URL),
            ("tour.html", None, f"{build.SITE_URL}tour.html"),
            (
                "diagnostics.html",
                "diagnostics/E0001.html",
                f"{build.SITE_URL}diagnostics/E0001.html",
            ),
            (
                "reference/index.html",
                "reference/types.html",
                f"{build.SITE_URL}reference/types.html",
            ),
            ("404.html", None, None),
        ]
        for page_name, canonical_path, expected in cases:
            with self.subTest(page_name):
                built = build.assemble(
                    "",
                    title="T",
                    description="D",
                    page=page_name,
                    depth=1 if canonical_path else 0,
                    context={},
                    canonical_path=canonical_path,
                )
                self.assertIn('property="og:image"', built)
                if expected is None:
                    self.assertNotIn('rel="canonical"', built)
                    self.assertNotIn('property="og:url"', built)
                else:
                    self.assertIn(f'<link rel="canonical" href="{expected}">', built)
                    self.assertIn(f'<meta property="og:url" content="{expected}">', built)

    def test_text_and_diag_escape_markup(self) -> None:
        path = temp_file(self, "a < b && c > d")
        self.assertEqual(build.expand(f"{{{{text {path}}}}}", {}), "a &lt; b &amp;&amp; c &gt; d")
        shown = build.diag_html(
            (build.SITE / "programs/diagnostics/rounds.err").read_text(encoding="utf-8")
        )
        self.assertIn("sisu explain &lt;code&gt;", shown)
        self.assertNotIn("<code>", shown)

    def test_diag_html_matches_the_mockup_colouring(self) -> None:
        shown = build.diag_html(E0032)
        for span in E0032_SPANS:
            self.assertIn(span, shown)

    def test_diag_html_colours_warnings_help_and_wide_text(self) -> None:
        for text, span in COLOURED:
            with self.subTest(text):
                self.assertIn(span, build.diag_html(text))

    def test_unknown_directive_fails(self) -> None:
        with self.assertRaisesRegex(build.BuildError, "nope"):
            build.expand("{{nope}}", {})

    def test_directive_arguments_are_counted(self) -> None:
        for text in ("{{text}}", "{{text a b}}"):
            with (
                self.subTest(text),
                self.assertRaisesRegex(
                    build.BuildError, re.escape(f"expected {{{{text path}}}}, found {text}")
                ),
            ):
                build.expand(text, {})

    def test_substitution_is_not_expanded_again(self) -> None:
        path = temp_file(self, "{{root}}")
        self.assertEqual(build.expand(f"{{{{text {path}}}}}", {"root": "../"}), "{{root}}")

    def test_head_escapes_title_and_description(self) -> None:
        page = build.assemble(
            "",
            title="A <go> & B",
            description='Say "hi" & <go>',
            page="tour.html",
            depth=0,
            context={},
        )
        self.assertIn("<title>A &lt;go&gt; &amp; B", page)
        self.assertIn('content="Say &quot;hi&quot; &amp; &lt;go&gt;"', page)

    def test_assemble_marks_the_page_and_its_depth(self) -> None:
        page = build.assemble(
            "", title="t", description="d", page="diagnostics.html", depth=1, context={}
        )
        self.assertIn('<a href="../diagnostics.html" aria-current="page">', page)
        self.assertEqual(page.count("aria-current"), 1)
        self.assertIn('href="../assets/site.css"', page)
        missing = build.assemble(
            "", title="t", description="d", page="404.html", depth=0, context={}
        )
        self.assertIn('href="/assets/site.css"', missing)

    def test_help_quotes_the_file(self) -> None:
        path = temp_file(self, "  = help: x\nhelp: a `b` <c>\n")
        self.assertEqual(build.expand(f"{{{{help {path}}}}}", {}), "a `b` &lt;c&gt;")
        bare = temp_file(self, "  = help: x\n")
        with self.assertRaisesRegex(build.BuildError, re.escape(str(bare))):
            build.expand(f"{{{{help {bare}}}}}", {})

    def test_links_resolve_from_the_page_directory(self) -> None:
        base = {
            "index.html": PAGE.format('<p id="top">top</p>'),
            "assets/site.css": "",
        }
        cases = [
            ('<link rel="stylesheet" href="../assets/site.css">', True),
            ('<a href="../index.html#top">top</a>', True),
            ('<a href="/index.html">home</a>', True),
            (
                '<a href="https://github.com/sisu-lang/sisu/blob/main/docs/development.md">dev</a>',
                True,
            ),
            ('<link rel="canonical" href="https://sisu-lang.org/tour.html">', True),
            ('<link rel="stylesheet" href="assets/site.css">', False),
            ('<a href="#missing">x</a>', False),
            ('<a href="#">x</a>', False),
            ('<a href="/nope.html">x</a>', False),
            ('<a href="https://github.com/sisu-lang/sisu/blob/main/docs/nope.md">x</a>', False),
            (
                '<a href="https://github.com/sisu-lang/sisu/blob/main/docs/development.md#nope">x</a>',
                False,
            ),
            ('<script src="https://cdn.example/x.js"></script>', False),
            ("<a href='missing.html'>x</a>", False),
            ("<script src='https://cdn.example/x.js'></script>", False),
            ('<pre>href="missing.html"</pre>', True),
        ]
        for body, ok in cases:
            with self.subTest(body):
                found = problems(self, base | {"diagnostics/X.html": PAGE.format(body)})
                if ok:
                    self.assertEqual(found, [])
                else:
                    self.assert_fails("diagnostics/X.html", found)

    def test_diag_html_keeps_the_text(self) -> None:
        errs = sorted((build.SITE / "programs").rglob("*.err"))
        self.assertGreater(len(errs), 100)
        for err in errs:
            with self.subTest(err.name):
                text = err.read_text(encoding="utf-8")
                self.assertEqual(html.unescape(re.sub(r"<[^>]*>", "", build.diag_html(text))), text)

    def test_stylesheet_urls(self) -> None:
        page = {"index.html": PAGE.format("")}
        cases = [
            ("@font-face { src: url(https://fonts.example/f.woff2); }", False),
            ('@import "https://fonts.example/f.css";', False),
            ("@font-face { src: url(fonts/missing.woff2); }", False),
            ('@font-face { src: url("fonts/f.woff2") format("woff2"); }', True),
        ]
        for css, ok in cases:
            with self.subTest(css):
                found = problems(self, page | {"assets/site.css": css, "assets/fonts/f.woff2": ""})
                if ok:
                    self.assertEqual(found, [])
                else:
                    self.assert_fails("assets/site.css", found)

    def test_pages_should_hold_no_inline_css(self) -> None:
        for body in ("<style>p { margin: 0; }</style>", '<p style="margin:0">x</p>'):
            with self.subTest(body):
                found = problems(self, {"tour.html": PAGE.format(body)})
                self.assert_fails("tour.html", found)
                self.assertIn("site.css", found[0])

    def test_copy_words(self) -> None:
        cases = [
            ("<p>Milestone 9</p>", False),
            ("<p>Kotlin</p>", False),
            ("<!-- x -->", False),
            ("<pre>labels come in milestone 10</pre>", True),
            ('<pre data-lang="out">labels come in milestone 10</pre>', False),
        ]
        for body, ok in cases:
            with self.subTest(body):
                found = problems(self, {"tour.html": PAGE.format(body)})
                if ok:
                    self.assertEqual(found, [])
                else:
                    self.assert_fails("tour.html", found)

    def test_headings(self) -> None:
        cases = [
            ("<h2>a</h2><h3>b</h3><h2>c</h2>", True),
            ("<h1>again</h1>", False),
            ("<h3>skips h2</h3>", False),
        ]
        for body, ok in cases:
            with self.subTest(body):
                found = problems(self, {"tour.html": PAGE.format(body)})
                if ok:
                    self.assertEqual(found, [])
                else:
                    self.assert_fails("tour.html", found)

    def test_build_replaces_only_its_own_output(self) -> None:
        site = fake_site(self, {"index.html": "Home\n\n<h1>Home</h1>\n"})
        out = site / "_site"
        build.build(out)
        build.build(out)  # the first build marked the directory as its own
        self.assertTrue((out / "index.html").is_file())
        notes = site.parent / "notes"
        notes.mkdir()
        (notes / "keep.txt").write_text("x", encoding="utf-8")
        for dest, refusal in [
            (site / "src", "is a build input"),
            (site.parent, "is a build input"),
            (notes, "not built by"),
        ]:
            with self.subTest(dest), self.assertRaisesRegex(build.BuildError, refusal):
                build.build(dest)
        self.assertTrue((site / "src" / "index.html").is_file())
        self.assertTrue((notes / "keep.txt").is_file())

    def test_page_needs_its_title_and_description_lines(self) -> None:
        fake_site(self, {"short.html": "Title\n"})
        with self.assertRaisesRegex(build.BuildError, re.escape("site/src/short.html")):
            build.build(build.SITE / "_site")

    def test_every_page_has_a_description(self) -> None:
        for src in sorted((build.SITE / "src").glob("*.html")):
            description = src.read_text(encoding="utf-8").split("\n", 2)[1]
            with self.subTest(src.name):
                self.assertTrue(description.strip(), "description is empty")
                self.assertLess(len(description), 160)

    def test_hand_kept_page_commits_should_be_ancestors_of_head(self) -> None:
        pages = sorted((build.SITE / "src").glob("*.html"))
        self.assertTrue(pages)
        checked, found = check_hand_kept_commits(pages, build.ROOT)
        self.assertGreaterEqual(checked, 6)
        self.assertEqual(found, [])

    def test_hand_kept_commit_check_should_reject_unreachable_sha(self) -> None:
        page = temp_file(self, "<p>Checked at commit deadbeef.</p>\n")
        checked, found = check_hand_kept_commits([page], build.ROOT)
        self.assertEqual(checked, 1)
        self.assertEqual(len(found), 1, found)
        self.assertIn("deadbeef", found[0])

    def test_hand_kept_commit_check_should_reject_branch_only_sha_and_fallback_without_origin_main(
        self,
    ) -> None:
        env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        repo = Path(tmp.name)
        git = ["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@t"]
        subprocess.run([*git[:3], "init", "-q", "-b", "main"], check=True, env=env)
        (repo / "f").write_text("base\n", encoding="utf-8")
        subprocess.run([*git, "add", "."], check=True, env=env)
        subprocess.run([*git, "commit", "-q", "-m", "main"], check=True, env=env)
        main_sha = subprocess.run(
            [*git[:3], "rev-parse", "--short=7", "HEAD"],
            capture_output=True,
            text=True,
            check=True,
            env=env,
        ).stdout.strip()
        subprocess.run(
            [*git[:3], "update-ref", "refs/remotes/origin/main", "HEAD"], check=True, env=env
        )
        subprocess.run([*git[:3], "switch", "-q", "-c", "feat"], check=True, env=env)
        (repo / "f").write_text("branch\n", encoding="utf-8")
        subprocess.run([*git, "add", "."], check=True, env=env)
        subprocess.run([*git, "commit", "-q", "-m", "branch"], check=True, env=env)
        branch_sha = subprocess.run(
            [*git[:3], "rev-parse", "--short=7", "HEAD"],
            capture_output=True,
            text=True,
            check=True,
            env=env,
        ).stdout.strip()

        main_page = temp_file(self, f"<p>Checked at commit {main_sha}.</p>\n")
        branch_page = temp_file(self, f"<p>Checked at commit {branch_sha}.</p>\n")
        self.assertEqual(check_hand_kept_commits([main_page], repo), (1, []))
        checked, found = check_hand_kept_commits([branch_page], repo)
        self.assertEqual(checked, 1)
        self.assertEqual(len(found), 1, found)
        self.assertIn(branch_sha, found[0])
        self.assertIn("origin/main", found[0])

        subprocess.run(
            [*git[:3], "update-ref", "-d", "refs/remotes/origin/main"], check=True, env=env
        )
        self.assertEqual(check_hand_kept_commits([branch_page], repo), (1, []))
        missing_page = temp_file(self, "<p>Checked at commit deadbeef.</p>\n")
        checked, found = check_hand_kept_commits([missing_page], repo)
        self.assertEqual(checked, 1)
        self.assertEqual(len(found), 1, found)
        self.assertIn("HEAD", found[0])

    def test_forbid_tk(self) -> None:
        files = {"contribute.html": PAGE.format("<p>[TK: x]</p>")}
        self.assertEqual(problems(self, files), [])
        self.assert_fails("contribute.html", problems(self, files, forbid_tk=True))

    def test_status_board(self) -> None:
        fake_site(self, {}, {"site/data/status.toml": STATUS, "docs/diagnostics/E0001.md": ""})
        board = build.expand("{{status-board}}", {})
        counts = [
            re.sub("<[^>]*>", "", c)
            for c in re.findall(r'<span class="counts">(.*?)</span>', board)
        ]
        self.assertEqual(counts, ["2 work today · 1 next", "1 work today · 1 planned"])
        self.assertEqual(
            re.findall(r'<rect class="(\w+)" x="([\d.]+)%" width="([\d.]+)%"', board),
            [
                ("ok", "0.00", "66.67"),
                ("next", "66.67", "33.33"),
                ("ok", "0.00", "50.00"),
                ("plan", "50.00", "50.00"),
            ],
        )
        self.assertEqual(re.findall(r'<details class="area"( open)?>', board), ["", ""])
        self.assertEqual(re.findall(r'<span class="area-name">(.*?)</span>', board), ["One", "Two"])
        self.assertEqual(re.findall(r'<p class="note">(.*?)</p>', board), ["Careful."])
        self.assertIn("<li>Alpha for 1 codes</li>", board)
        self.assertRegex(board, r'<h3>Coming next</h3><ul class="nx"><li>Gamma')

    def test_roadmap_sections_should_render_horizons_next_and_works(self) -> None:
        fake_site(self, {}, {"site/data/status.toml": STATUS, "docs/diagnostics/E0001.md": ""})
        overview = build.expand("{{roadmap-overview}}", {})
        self.assertIn('href="#horizon-1"', overview)
        self.assertIn("1 item · 1 next", overview)
        self.assertIn("First <code>h</code>.", overview)
        next_html = build.expand("{{roadmap-next}}", {})
        self.assertIn("Gamma", next_html)
        self.assertNotIn("Epsilon", next_html)
        horizons = build.expand("{{roadmap-horizons}}", {})
        self.assertEqual(
            re.findall(r'<h2 id="([^"]+)">([^<]+)</h2>', horizons),
            [("horizon-1", "Horizon 1 — Core"), ("horizon-2", "Horizon 2 — Systems")],
        )
        self.assertIn("<h3>Bring-up proof programs</h3>", horizons)
        self.assertIn("<li>First proof.</li>", horizons)
        rows = re.findall(
            r'<tr><td>(.*?)</td><td><span class="area-tag">(.*?)</span></td>'
            r'<td><span class="st (\w+)">(.*?)</span></td><td>(.*?)</td></tr>',
            horizons,
        )
        self.assertEqual(
            [row[:4] for row in rows],
            [("Gamma", "One", "next", "Coming next"), ("Epsilon", "Two", "plan", "Planned")],
        )
        works = build.expand("{{roadmap-works}}", {})
        self.assertIn('<span class="wg-name">One</span>', works)
        self.assertIn("2 features", works)
        self.assertIn("1 feature", works)
        self.assertIn("Alpha for 1 codes", works)
        self.assertIn(build.BLOB + "docs/roadmap.md#what-works-today", works)
        self.assertNotIn("Gamma", works)

    def test_status_state_must_be_known(self) -> None:
        fake_site(self, {}, {"site/data/status.toml": STATUS.replace('"next"', '"soon"', 1)})
        with self.assertRaisesRegex(build.BuildError, "soon"):
            build.expand("{{roadmap-horizons}}", {})

    def test_status_horizon_must_be_valid(self) -> None:
        bad_missing = STATUS.replace('horizon = "horizon-2"\n', "", 1)
        fake_site(self, {}, {"site/data/status.toml": bad_missing})
        with self.assertRaisesRegex(build.BuildError, "unknown or missing horizon"):
            build.expand("{{roadmap-horizons}}", {})
        bad_works = STATUS.replace(
            'state = "works"\n', 'state = "works"\nhorizon = "horizon-1"\n', 1
        )
        fake_site(self, {}, {"site/data/status.toml": bad_works})
        with self.assertRaisesRegex(build.BuildError, "must not set horizon"):
            build.expand("{{roadmap-horizons}}", {})

    def test_status_data_must_be_complete(self) -> None:
        cases = [
            ("horizon id", 'id = "horizon-1"\n', "horizon 1"),
            ("horizon label", 'label = "Horizon 1"\n', "'horizon-1'"),
            ("area id", 'id = "one"\n', "area 1"),
            ("area name", 'name = "One"\n', "'one'"),
            ("area intro", 'intro = "Second."\n', "'two'"),
            ("area note", 'note = "Careful."\n', "'one'"),
            ("feature text", 'text = "Beta"\n', "'one'"),
            ("feature state", 'state = "next"\n', "'one'"),
            ("feature notes", "notes = []\n", "'Beta'"),
        ]
        for name, line, where in cases:
            with self.subTest(name):
                fake_site(self, {}, {"site/data/status.toml": STATUS.replace(line, "", 1)})
                with self.assertRaisesRegex(build.BuildError, rf"status\.toml.*{where}"):
                    build.expand("{{roadmap-horizons}}", {})
        fake_site(
            self,
            {},
            {
                "site/data/status.toml": '[[area]]\nid = "one"\nname = "One"\nintro = ""\nnote = ""\n'
            },
        )
        with self.assertRaisesRegex(build.BuildError, r"status\.toml.*'one'.*feature"):
            build.expand("{{status-board}}", {})

    def test_status_note_paths_are_checked(self) -> None:
        page = (
            "Roadmap\n\n<h1>Roadmap</h1>\n{{roadmap-horizons}}\n{{roadmap-works}}\n"
            '<svg><symbol id="chev"></symbol></svg>\n'
        )
        cases = [
            ("docs/roadmap.md#what-works-today", True),
            ("docs/nope.md", False),
            ("docs/roadmap.md#nope", False),
        ]
        for path, ok in cases:
            with self.subTest(path):
                toml = STATUS.replace("docs/roadmap.md#what-works-today", path)
                site = fake_site(
                    self,
                    {"roadmap.html": page},
                    {
                        "site/data/status.toml": toml,
                        "docs/adr/0001-first.md": "",
                        "docs/roadmap.md": "# Roadmap\n\n## What works today\n",
                    },
                )
                self.enterContext(
                    mock.patch.object(
                        build.check_links,
                        "TRACKED",
                        build.check_links.TRACKED | {"docs/adr/0001-first.md"},
                    )
                )
                build.build(site / "_site")
                found = build.check_site(site / "_site")
                if ok:
                    self.assertEqual(found, [])
                else:
                    self.assertTrue(all(path in problem for problem in found) and found, found)

    def test_counts(self) -> None:
        # A retired code's page is not counted.
        fake_site(
            self,
            {},
            {f"docs/adr/{name}.md": "# T" for name in ("0001-a", "0002-b")}
            | {f"docs/diagnostics/{name}.md": "" for name in ("E0001", "W0002", "README")}
            | {"docs/diagnostics/E0003.md": "# E0003: t\n\nStatus: retired in ADR 0028.\n"},
        )
        self.assertEqual(build.expand("{{adr-count}} {{diagnostic-count}}", {}), "2 2")

    def test_adr_list(self) -> None:
        fake_site(
            self,
            {},
            {
                "docs/adr/0001-first.md": "# First `code` record\n\nBody.\n",
                "docs/adr/0002-second.md": "# Second\n",
            },
        )
        self.enterContext(
            mock.patch.object(
                build.check_links, "TRACKED", {"docs/adr/0001-first.md", "docs/adr/0002-second.md"}
            )
        )
        cases = [
            (
                "both",
                adr_row("0001", "first", "First <code>code</code> record")
                + adr_row("0002", "second", "Second"),
                True,
            ),
            (
                "small note",
                adr_row("0001", "first", "First <code>code</code> record<small>proposed</small>")
                + adr_row("0002", "second", "Second"),
                True,
            ),
            (
                "soon note",
                adr_row("0001", "first", "First <code>code</code> record")
                + adr_row("0002", "second", 'Second <span class="soon">planned</span>'),
                True,
            ),
            ("missing", adr_row("0001", "first", "First <code>code</code> record"), False),
            (
                "twice",
                adr_row("0001", "first", "First <code>code</code> record") * 2
                + adr_row("0002", "second", "Second"),
                False,
            ),
            (
                "different title",
                adr_row("0001", "first", "First code record") + adr_row("0002", "second", "Second"),
                False,
            ),
            (
                "longer title",
                adr_row("0001", "first", "First <code>code</code> record")
                + adr_row("0002", "second", "Second one"),
                False,
            ),
            (
                "visible tags",
                adr_row("0001", "first", "First &lt;code&gt;code&lt;/code&gt; record")
                + adr_row("0002", "second", "Second"),
                False,
            ),
            (
                "wrong number",
                adr_row("0001", "first", "First <code>code</code> record", shown="0012")
                + adr_row("0002", "second", "Second"),
                False,
            ),
        ]
        for name, rows, ok in cases:
            with self.subTest(name):
                found = problems(self, {"decisions.html": PAGE.format(f"<ul>{rows}</ul>")})
                if ok:
                    self.assertEqual(found, [])
                else:
                    self.assert_fails("decisions.html", found)

    def test_new_adr_should_have_a_reconsider_when_section(self) -> None:
        path = "docs/adr/0050-new.md"
        with_section = "# New\n\n## Reconsider when\n\nA tool changes.\n"
        cases = [
            ("0049 without it, 0050 with it", "# Old\n", with_section, True),
            ("0050 without it", "# Old\n", "# New\n\nBody.\n", False),
        ]
        for name, old, new, ok in cases:
            with self.subTest(name):
                fake_site(self, {}, {"docs/adr/0049-old.md": old, path: new})
                self.enterContext(
                    mock.patch.object(build.check_links, "TRACKED", {"docs/adr/0049-old.md", path})
                )
                rows = adr_row("0049", "old", "Old") + adr_row("0050", "new", "New")
                found = problems(self, {"decisions.html": PAGE.format(f"<ul>{rows}</ul>")})
                if ok:
                    self.assertEqual(found, [], name)
                else:
                    self.assertEqual(len(found), 1, name)
                    self.assertIn(path, found[0], name)

    def test_reconsider_when_check_should_read_the_number_from_the_file_name(self) -> None:
        path = "docs/adr/0050-x.md"
        fake_site(self, {}, {path: "# X\n\nBody.\n"})
        self.enterContext(mock.patch.object(build.check_links, "TRACKED", {path}))
        rows = adr_row("0050", "x", "X", shown="0049")
        found = problems(self, {"decisions.html": PAGE.format(f"<ul>{rows}</ul>")})
        self.assertTrue(any("Reconsider when" in p for p in found), found)

    def test_decisions_should_check_adr_rows_without_building(self) -> None:
        adrs = {"docs/adr/0001-first.md": "# First\n", "docs/adr/0002-second.md": "# Second\n"}
        listed = adr_row("0001", "first", "First") + adr_row("0002", "second", "Second")
        cases = [
            ("complete", listed, True),
            ("new ADR has no row", adr_row("0001", "first", "First"), False),
            (
                "row only in a comment",
                adr_row("0001", "first", "First")
                + "\n<!-- "
                + adr_row("0002", "second", "Second")
                + " -->\n",
                False,
            ),
        ]
        for name, rows, ok in cases:
            with self.subTest(name):
                fake_site(self, {"decisions.html": f"Title\nMeta\n<ul>{rows}</ul>\n"}, adrs)
                out = io.StringIO()
                with contextlib.redirect_stdout(out):
                    status = build.main(["--decisions"])
                self.assertEqual(status, 0 if ok else 1, out.getvalue())
                if not ok:
                    self.assertIn(
                        "decisions.html: lists docs/adr/0002-second.md 0 times, not once",
                        out.getvalue(),
                    )
                self.assertFalse((build.SITE / "_site").exists())

    def test_adr_needs_a_heading(self) -> None:
        fake_site(self, {}, {"docs/adr/0001-first.md": "No heading.\n"})
        self.enterContext(
            mock.patch.object(build.check_links, "TRACKED", {"docs/adr/0001-first.md"})
        )
        found = problems(
            self,
            {"decisions.html": PAGE.format("<ul>" + adr_row("0001", "first", "First") + "</ul>")},
        )
        self.assert_fails("decisions.html", found)
        self.assertIn('no "# " heading', found[0])

    def test_status_board_headings(self) -> None:
        fake_site(self, {}, {"site/data/status.toml": STATUS})
        board = build.expand("{{status-board}}", {})
        self.assertNotRegex(board, r"<summary>(?:(?!</summary>).)*<h\d")
        self.assertEqual(
            re.findall(r"<h(\d)>(.*?)</h", board),
            [("3", "Works today"), ("3", "Coming next"), ("3", "Works today"), ("3", "Planned")],
        )
        page = f'<h1>Home</h1><svg><symbol id="chev"></symbol></svg><section><h2>Where Sisu stands</h2>{board}</section>'
        self.assertEqual(
            problems(self, {"index.html": PAGE.replace("<h1>Page</h1>{}", "{}").format(page)}), []
        )

    def test_explanation_links(self) -> None:
        adr = "../adr/0019-enums-are-values-named-through-their-enum.md"
        cases = [("#considered-options", True), ("#nope", False)]
        for anchor, ok in cases:
            with self.subTest(anchor):
                text = f"# X0001: t\n\nSee [W0002](W0002.md) and [ADR 19]({adr}{anchor}).\n\n## Fixed\n"
                shown = build.explanation_html("X0001", text, "")
                self.assertIn('<a href="W0002.html">W0002</a>', shown)
                url = f"{build.BLOB}docs/adr/0019-enums-are-values-named-through-their-enum.md{anchor}"
                self.assertIn(f'<a href="{url}">ADR 19</a>', shown)
                found = problems(
                    self,
                    {
                        "diagnostics/X0001.html": PAGE.format(shown),
                        "diagnostics/W0002.html": PAGE.format(""),
                    },
                )
                if ok:
                    self.assertEqual(found, [])
                else:
                    self.assert_fails("diagnostics/X0001.html", found)
                    self.assertIn(url, found[0])

    def test_explanation_html_is_text(self) -> None:
        # `sisu explain` prints the Markdown as it is, so a `<` outside code shows, and markup cannot slip past the checks.
        text = '# X0001: t\n\nA value of type Option<T> is <iframe src="https://evil.example/x"></iframe> here.\n\n    indented milestone 9\n\n## Fixed\n'
        shown = build.explanation_html("X0001", text, "")
        self.assertIn(
            "<p>A value of type Option&lt;T&gt; is &lt;iframe src=&quot;https://evil.example/x&quot;&gt;&lt;/iframe&gt; here.</p>",
            shown,
        )
        self.assertNotIn("<iframe", shown)
        self.assertIn('<pre data-lang="">indented milestone 9\n</pre>', shown)
        self.assert_fails(
            "diagnostics/X0001.html", problems(self, {"diagnostics/X0001.html": PAGE.format(shown)})
        )

    def test_categories_complete(self) -> None:
        explained = {f"docs/diagnostics/{name}.md": "" for name in ("E0001", "W0002", "README")}
        cases = [
            ("complete", '["E0001"]', '["W0002"]', None),
            ("missing", '["E0001"]', "[]", "W0002"),
            ("no explanation", '["E0001", "E0003"]', '["W0002"]', "E0003"),
            ("twice", '["E0001"]', '["W0002", "E0001"]', "E0001"),
        ]
        for name, one, two, code in cases:
            with self.subTest(name):
                toml = f'[[category]]\nid = "a"\nname = "A"\ncodes = {one}\n\n[[category]]\nid = "b"\nname = "B"\ncodes = {two}\n'
                fake_site(self, {}, explained | {"site/data/categories.toml": toml})
                found = problems(self, {})
                if code is None:
                    self.assertEqual(found, [])
                else:
                    self.assert_fails("categories.toml", found)
                    self.assertIn(code, found[0])

    def test_benchmark_table_shape(self) -> None:
        tables = build.benchmark_tables(bench_md(md_table("fib", FIB)))
        self.assertEqual(
            tables["fib"]["Sisu"],
            {
                "Wall (s)": "0.26",
                "CPU (s)": "0.1",
                "Peak RSS (MiB)": "1.0",
                "Binary (KiB)": "9",
                "Build (s)": "0.05",
            },
        )
        self.assertEqual(list(tables["fib"]), list(FIB))
        fib = md_table("fib", FIB)
        cases = [
            ("a renamed column", fib.replace("CPU (s)", "CPU"), "fib"),
            ("a new language", md_table("fib", FIB | {"Zig": "0.2"}), "fib"),
            (
                "a missing language",
                md_table("fib", {k: v for k, v in FIB.items() if k != "Go"}),
                "fib",
            ),
            ("a program without a table", fib + "### sieve\n\nNo table yet.\n\n", "sieve"),
        ]
        for name, table, program in cases:
            with (
                self.subTest(name),
                self.assertRaisesRegex(build.BuildError, rf"docs/benchmarks\.md.*{program}"),
            ):
                build.benchmark_tables(bench_md(table))
        expected = ["fib", "sieve"]
        with self.assertRaisesRegex(
            build.BuildError, r"docs/benchmarks\.md.*missing \['sieve'\], extra \[\]"
        ):
            build.benchmark_tables(bench_md(fib), expected)
        with self.assertRaisesRegex(
            build.BuildError, r"docs/benchmarks\.md.*missing \[\], extra \['zig'\]"
        ):
            build.benchmark_tables(
                bench_md(fib, md_table("sieve", FIB), md_table("zig", FIB)), expected
            )
        self.assertEqual(
            build.benchmark_tables(bench_md(md_table("sieve", FIB), fib), expected).keys(),
            {"fib", "sieve"},
        )
        other = f"## The programs\n\n{BENCH_HEADER}| Zig | 1 | 1 | 1 | 1 | 1 |\n\n### Extra\n\nNo table.\n"
        self.assertEqual(build.benchmark_tables(bench_md(fib) + other).keys(), {"fib"})

    def test_chart_cells_must_be_drawable(self) -> None:
        hello = md_table("hello", HELLO, HELLO_BUILDS)
        cases = [
            ("a Wall cell", md_table("fib", FIB | {"Go": "-"}), hello, "fib"),
            ("Python's Wall cell", md_table("fib", FIB | {"Python": "-"}), hello, "fib"),
            (
                "a hello Wall cell",
                md_table("fib", FIB),
                md_table("hello", HELLO | {"Go": "-"}, HELLO_BUILDS),
                "hello",
            ),
            (
                "a hello Build cell",
                md_table("fib", FIB),
                md_table("hello", HELLO, HELLO_BUILDS | {"Go": "-"}),
                "hello",
            ),
            (
                "a hello Python Build cell",
                md_table("fib", FIB),
                md_table("hello", HELLO, HELLO_BUILDS | {"Python": "0.5"}),
                "hello",
            ),
            ("no hello", md_table("fib", FIB), "", "hello"),
            ("only zeros", md_table("fib", dict.fromkeys(FIB, "0.00")), hello, "fib"),
        ]
        for name, fib, hello, program in cases:
            with (
                self.subTest(name),
                self.assertRaisesRegex(build.BuildError, rf"docs/benchmarks\.md.*{program}"),
            ):
                build.bench_charts(bench_md(fib, hello))

    def test_chart_should_draw_python_on_scale_when_not_slowest(self) -> None:
        hello = md_table("hello", HELLO, HELLO_BUILDS)
        charts = build.bench_charts(bench_md(md_table("fib", FIB | {"Python": "0.20"}), hello))
        self.assertIn('<span>Python</span><span class="track"><svg', charts)
        self.assertNotIn("off the scale", charts)

    def test_chart_widths(self) -> None:
        charts = build.bench_charts(
            bench_md(md_table("hello", HELLO, HELLO_BUILDS), md_table("fib", FIB))
        )
        self.assertEqual(
            re.findall(r'<h3>(.*?)</h3><p class="unit">(.*?)</p>', charts),
            [
                ("fib", "wall time, seconds"),
                ("hello", "build time, seconds: compile one file and link it"),
            ],
        )
        fib, hello = charts.split('<figure class="chart">')[1:]
        self.assertEqual(
            re.findall(BENCH_LI, fib),
            [
                ("", "Rust", bar("60.7"), "0.17 s"),
                ("", "C", bar("64.3"), "0.18 s"),
                (' class="sisu"', "Sisu", bar("92.9"), "0.26 s"),
                ("", "Java", bar("96.4"), "0.27 s"),
                ("", "Go", bar("100"), "0.28 s"),
                (' class="off"', "Python", "off the scale", "5.18 s"),
            ],
        )
        self.assertEqual(
            re.findall(BENCH_LI, hello),
            [
                ("", "Go", bar("18.9"), "0.037 s"),
                ("", "C", bar("27"), "0.053 s"),
                (' class="sisu"', "Sisu", bar("29.6"), "0.058 s"),
                ("", "Rust", bar("37.2"), "0.073 s"),
                ("", "Java", bar("100"), "0.196 s"),
                (' class="off"', "Python", "no build step", "-"),
            ],
        )

    def test_chart_ties_keep_the_document_order(self) -> None:
        walls = {
            "C": "0.14",
            "Sisu": "0.14",
            "Go": "0.23",
            "Java": "0.20",
            "Rust": "0.12",
            "Python": "12.16",
        }
        charts = build.bench_charts(
            bench_md(md_table("nbody", walls), md_table("hello", HELLO, HELLO_BUILDS))
        )
        self.assertEqual(
            re.findall(r"<span>(\w+)</span>", charts.split('<figure class="chart">')[1]),
            ["Rust", "C", "Sisu", "Java", "Go", "Python"],
        )

    def test_hello_foot_note(self) -> None:
        unchanged = [
            (
                "one differs, unchanged",
                HELLO | {"Java": "0.01"},
                "Every hello program runs in 0.00 s of wall time except Java's, 0.01 s. The build is what differs.",
            ),
            (
                "spelled differently, unchanged",
                HELLO | {"Java": "0.0"},
                "Every hello program runs in 0.00 s of wall time. The build is what differs.",
            ),
            (
                "all equal, unchanged",
                HELLO,
                "Every hello program runs in 0.00 s of wall time. The build is what differs.",
            ),
        ]
        for name, walls, note in unchanged:
            with self.subTest(name):
                charts = build.bench_charts(
                    bench_md(md_table("fib", FIB), md_table("hello", walls, HELLO_BUILDS))
                )
                self.assertEqual(re.findall(r'<p class="foot">(.*?)</p>', charts), [note])

        spread_1ms = {
            "C": "0.001",
            "Rust": "0.001",
            "Go": "0.002 *",
            "Sisu": "0.002 *",
            "Python": "0.017 *",
            "Java": "0.038 *",
        }
        zero_start = {
            "C": "0.000 *",
            "Rust": "0.001",
            "Go": "0.002 *",
            "Sisu": "0.002 *",
            "Python": "0.017 *",
            "Java": "0.038 *",
        }
        updated = [
            (
                "two differ",
                md_table("hello", HELLO | {"Java": "0.01", "Go": "0.01"}, HELLO_BUILDS),
                "Hello programs run in 0.00 s to 0.01 s of wall time. The build is what differs.",
            ),
            (
                "a split",
                md_table(
                    "hello",
                    {k: "0.01" if k in ("C", "Go", "Java") else "0.00" for k in HELLO},
                    HELLO_BUILDS,
                ),
                "Hello programs run in 0.00 s to 0.01 s of wall time. The build is what differs.",
            ),
            (
                "1 ms spread",
                md_table("hello", spread_1ms, HELLO_BUILDS),
                "Hello programs run in 0.001 s to 0.038 s of wall time. The build is what differs.",
            ),
            (
                "noisy 1-outlier",
                md_table(
                    "hello", dict.fromkeys(FIB, "0.002 *") | {"Java": "0.038 *"}, HELLO_BUILDS
                ),
                "Every hello program runs in 0.002 s of wall time except Java's, 0.038 s. The build is what differs.",
            ),
            (
                "mixed noisy and plain star-first",
                md_table(
                    "hello",
                    {
                        "C": "0.002 *",
                        "Rust": "0.002",
                        "Go": "0.002",
                        "Sisu": "0.002",
                        "Java": "0.002",
                        "Python": "0.002",
                    },
                    HELLO_BUILDS,
                ),
                "Every hello program runs in 0.002 s of wall time. The build is what differs.",
            ),
            (
                "mixed noisy and plain clean-first",
                md_table(
                    "hello",
                    {
                        "C": "0.002",
                        "Rust": "0.002 *",
                        "Go": "0.002",
                        "Sisu": "0.002",
                        "Java": "0.002",
                        "Python": "0.002",
                    },
                    HELLO_BUILDS,
                ),
                "Every hello program runs in 0.002 s of wall time. The build is what differs.",
            ),
            (
                "new header all-zeros",
                md_new_table("hello", dict.fromkeys(FIB, "0.000"), builds=HELLO_BUILDS),
                "Every hello program runs in 0.000 s of wall time. The build is what differs.",
            ),
            (
                "new header zero-start range",
                md_new_table("hello", zero_start, builds=HELLO_BUILDS),
                "Hello programs run in 0.000 s to 0.038 s of wall time. The build is what differs.",
            ),
        ]
        for name, table, note in updated:
            with self.subTest(name):
                charts = build.bench_charts(bench_md(table))
                self.assertEqual(re.findall(r'<p class="foot">(.*?)</p>', charts), [note])

    def test_new_benchmark_format_should_parse_charts_and_table(self) -> None:
        fib_mins = {
            "Rust": "0.165",
            "C": "0.175",
            "Java": "0.180",
            "Sisu": "0.258",
            "Go": "0.275",
            "Python": "4.500",
        }
        fib_medians = {
            "Rust": "0.170",
            "C": "0.182 *",
            "Java": "0.187 *",
            "Sisu": "0.270 *",
            "Go": "0.280",
            "Python": "4.700 *",
        }
        fib_builds = {
            "Rust": "0.070",
            "C": "0.050",
            "Java": "0.190",
            "Sisu": "0.051 *",
            "Go": "0.035",
            "Python": "-",
        }
        hello_medians = {
            "C": "0.001",
            "Rust": "0.001",
            "Go": "0.002 *",
            "Sisu": "0.002 *",
            "Python": "0.017 *",
            "Java": "0.038 *",
        }
        hello_builds = HELLO_BUILDS | {"Sisu": "0.051 *"}
        doc = bench_md(
            md_new_table("fib", fib_medians, mins=fib_mins, builds=fib_builds),
            md_new_table("hello", hello_medians, builds=hello_builds),
        )
        tables = build.benchmark_tables(doc)
        self.assertEqual(
            tables["fib"]["Sisu"],
            {
                "Min (s)": "0.258",
                "Median (s)": "0.270 *",
                "CPU (s)": "0.10",
                "Peak RSS (MiB)": "1.0",
                "Binary (KiB)": "9",
                "Build (s)": "0.051 *",
            },
        )
        charts = build.bench_charts(doc)
        fib_chart, hello_chart = charts.split('<figure class="chart">')[1:]
        self.assertEqual(
            re.findall(BENCH_LI, fib_chart),
            [
                ("", "Rust", bar("60.7"), "0.170 s"),
                ("", "C", bar("65"), "0.182 s *"),
                ("", "Java", bar("66.8"), "0.187 s *"),
                (' class="sisu"', "Sisu", bar("96.4"), "0.270 s *"),
                ("", "Go", bar("100"), "0.280 s"),
                (' class="off"', "Python", "off the scale", "4.700 s *"),
            ],
        )
        self.assertEqual(
            re.findall(BENCH_LI, hello_chart),
            [
                ("", "Go", bar("18.9"), "0.037 s"),
                (' class="sisu"', "Sisu", bar("26"), "0.051 s *"),
                ("", "C", bar("27"), "0.053 s"),
                ("", "Rust", bar("37.2"), "0.073 s"),
                ("", "Java", bar("100"), "0.196 s"),
                (' class="off"', "Python", "no build step", "-"),
            ],
        )
        self.assertEqual(
            re.findall(r'<p class="foot">(.*?)</p>', hello_chart),
            ["Hello programs run in 0.001 s to 0.038 s of wall time. The build is what differs."],
        )
        table = build.bench_table(doc)
        rows = [
            re.findall(r"<td[^>]*>(.*?)</td>", row)
            for row in re.findall(r"<tr><td>.*?</tr>", table)
        ]
        self.assertEqual(
            rows,
            [
                [
                    "<code>fib</code>",
                    "<b>0.270 *</b>",
                    "0.182 *",
                    "0.170",
                    "0.280",
                    "0.187 *",
                    "4.700 *",
                ],
                [
                    "<code>hello</code>",
                    "<b>0.002 *</b>",
                    "0.001",
                    "0.001",
                    "0.002 *",
                    "0.038 *",
                    "0.017 *",
                ],
                [
                    "<code>hello</code>, build",
                    "<b>0.051 *</b>",
                    "0.053",
                    "0.073",
                    "0.037",
                    "0.196",
                    "-",
                ],
            ],
        )
        for name, overrides in [
            ("noisy Python equals Go", {"Go": "0.280", "Python": "0.280 *"}),
            ("Python equals noisy Go", {"Go": "0.280 *", "Python": "0.280"}),
        ]:
            with self.subTest(name):
                on_scale = build.bench_charts(
                    bench_md(
                        md_new_table("fib", fib_medians | overrides),
                        md_new_table("hello", hello_medians, builds=hello_builds),
                    )
                )
                self.assertIn('<span>Python</span><span class="track"><svg', on_scale)
                self.assertNotIn("off the scale", on_scale)

    def test_new_chart_should_sort_by_median_and_keep_noisy_tie_order(self) -> None:
        mins = {
            "Java": "0.100",
            "Go": "0.110",
            "C": "0.120",
            "Rust": "0.130",
            "Sisu": "0.140",
            "Python": "4.500",
        }
        medians = {
            "Java": "0.200",
            "Go": "0.180",
            "C": "0.160",
            "Rust": "0.150 *",
            "Sisu": "0.150",
            "Python": "4.700 *",
        }
        charts = build.bench_charts(
            bench_md(
                md_new_table("nbody", medians, mins=mins),
                md_new_table("hello", dict.fromkeys(FIB, "0.001"), builds=HELLO_BUILDS),
            )
        )
        nbody_chart = charts.split('<figure class="chart">')[1]
        self.assertEqual(
            [(lang, val) for _, lang, _, val in re.findall(BENCH_LI, nbody_chart)],
            [
                ("Rust", "0.150 s *"),
                ("Sisu", "0.150 s"),
                ("C", "0.160 s"),
                ("Go", "0.180 s"),
                ("Java", "0.200 s"),
                ("Python", "4.700 s *"),
            ],
        )

    def test_bench_sh_header_should_match_site_parser(self) -> None:
        script = (build.ROOT / "scripts/bench.sh").read_text(encoding="utf-8")
        match = re.search(r'echo "(\| Language \|[^\n"]+)"\n\s*echo "(\| --- \|[^\n"]+)"', script)
        assert match is not None
        live_header = f"{match[1]}\n{match[2]}\n"
        fib_medians = {
            "Rust": "0.170",
            "C": "0.182 *",
            "Java": "0.187",
            "Sisu": "0.270 *",
            "Go": "0.280",
            "Python": "4.700 *",
        }
        hello_medians = {
            "C": "0.001",
            "Rust": "0.001",
            "Go": "0.002 *",
            "Sisu": "0.002 *",
            "Python": "0.017 *",
            "Java": "0.038 *",
        }
        doc = bench_md(
            md_new_table("fib", fib_medians, header=live_header),
            md_new_table("hello", hello_medians, builds=HELLO_BUILDS, header=live_header),
        )
        self.assertEqual(set(build.benchmark_tables(doc)), {"fib", "hello"})
        charts = build.bench_charts(doc)
        self.assertIn("0.270 s *", charts)
        self.assertIn("4.700 s *", charts)
        self.assertIn(
            "Hello programs run in 0.001 s to 0.038 s of wall time. The build is what differs.",
            charts,
        )
        table = build.bench_table(doc)
        self.assertIn("<b>0.270 *</b>", table)
        self.assertIn("4.700 *", table)

    def test_mixed_benchmark_headers_should_fail(self) -> None:
        cases = [
            (
                "legacy then new",
                bench_md(
                    md_table("fib", FIB),
                    md_new_table("hello", dict.fromkeys(FIB, "0.001"), builds=HELLO_BUILDS),
                ),
            ),
            (
                "new then legacy",
                bench_md(
                    md_new_table("fib", FIB),
                    md_table("hello", HELLO, HELLO_BUILDS),
                ),
            ),
        ]
        for name, doc in cases:
            with (
                self.subTest(name),
                self.assertRaisesRegex(build.BuildError, r"docs/benchmarks\.md.*mix"),
            ):
                build.benchmark_tables(doc)

    def test_malformed_noise_markers_should_fail_unchanged(self) -> None:
        hello = md_table("hello", HELLO, HELLO_BUILDS)
        cases = [
            ("no space before star, unchanged", "0.270*"),
            ("double star, unchanged", "0.270 **"),
            ("repeated star, unchanged", "0.270 * *"),
            ("dash with star, unchanged", "- *"),
            ("bare star, unchanged", "*"),
        ]
        for name, bad in cases:
            with (
                self.subTest(name),
                self.assertRaisesRegex(build.BuildError, r"docs/benchmarks\.md.*fib.*not a number"),
            ):
                build.bench_charts(bench_md(md_table("fib", FIB | {"Go": bad}), hello))
        with (
            self.subTest("hello Python dash with star, unchanged"),
            self.assertRaisesRegex(build.BuildError, r"docs/benchmarks\.md.*hello.*not -"),
        ):
            build.bench_charts(
                bench_md(
                    md_table("fib", FIB),
                    md_table("hello", HELLO, HELLO_BUILDS | {"Python": "- *"}),
                )
            )

    def test_bench_table(self) -> None:
        table = build.bench_table(
            bench_md(
                md_table("fib", FIB),
                md_table("hello", HELLO | {"Java": "0.01"}, HELLO_BUILDS),
                md_table("sieve", FIB),
            )
        )
        self.assertEqual(
            re.findall(r"<th(?: [^>]*)?>(.*?)</th>", table),
            ["Benchmark", "Sisu", "C", "Rust", "Go", "Java", "Python"],
        )
        rows = [
            re.findall(r"<td[^>]*>(.*?)</td>", row)
            for row in re.findall(r"<tr><td>.*?</tr>", table)
        ]
        self.assertEqual(
            rows,
            [
                ["<code>fib</code>", "<b>0.26</b>", "0.18", "0.17", "0.28", "0.27", "5.18"],
                ["<code>hello</code>", "<b>0.00</b>", "0.00", "0.00", "0.00", "0.01", "0.00"],
                [
                    "<code>hello</code>, build",
                    "<b>0.058</b>",
                    "0.053",
                    "0.073",
                    "0.037",
                    "0.196",
                    "-",
                ],
                ["<code>sieve</code>", "<b>0.26</b>", "0.18", "0.17", "0.28", "0.27", "5.18"],
            ],
        )

    def test_results_note(self) -> None:
        md = bench_md(intro="Commit `abc1234`, on\n2026-10-12.\n\nOn a machine.\n\n")
        self.assertEqual(
            build.results_note(md),
            '<p class="after">Commit <code>abc1234</code>, on\n2026-10-12.</p>\n',
        )
        for name, text in [
            ("a heading first", bench_md(intro="### fib\n\nOn a machine.\n\n")),
            ("no paragraph", bench_md(intro="")),
            ("a table first", bench_md(intro=BENCH_HEADER + "| C | 1 | 1 | 1 | 1 | 1 |\n\n")),
            ("no Results", "# Benchmarks\n\nAbout.\n\n## Other\n\nText.\n"),
        ]:
            with (
                self.subTest(name),
                self.assertRaisesRegex(build.BuildError, r"docs/benchmarks\.md"),
            ):
                build.results_note(text)

    def test_bench_directives_read_the_document(self) -> None:
        fake_site(
            self,
            {},
            {
                "docs/benchmarks.md": bench_md(
                    md_table("fib", FIB), md_table("hello", HELLO, HELLO_BUILDS)
                ),
                "scripts/bench.sh": "[[ $# -gt 0 ]] || benchmarks=(hello fib sieve)\n",
                "bench/features/strings/main.sisu": "",
            },
        )
        for directive in ("bench-charts", "bench-table"):
            with self.assertRaisesRegex(
                build.BuildError, r"docs/benchmarks\.md.*missing \['sieve'\]"
            ):
                build.expand(f"{{{{{directive}}}}}", {})
        (build.ROOT / "scripts/bench.sh").write_text("[[ $# -gt 0 ]] || benchmarks=(hello fib)\n")
        self.assertEqual(build.expand("{{bench-charts}}", {}).count('<figure class="chart">'), 2)
        self.assertIn("<td><code>fib</code></td>", build.expand("{{bench-table}}", {}))
        self.assertIn("Commit abc1234", build.expand("{{bench-results-note}}", {}))

    def test_reference_page_should_have_its_navigation(self) -> None:
        entries = build.reference_pages(reference_dir(self, REF_PAGES))
        page = build.reference_page(1, entries)
        side_match = re.search(r'<nav class="ref-nav".*?</nav>', page, re.DOTALL)
        assert side_match is not None
        side = side_match[0]
        self.assertEqual(
            re.findall(r'<a href="([^"]*)"( aria-current="page")?>', side),
            [("index.html", ""), ("literals.html", ' aria-current="page"'), ("later.html", "")],
        )
        toc_match = re.search(r'<nav class="ref-toc".*?</nav>', page, re.DOTALL)
        assert toc_match is not None
        toc = toc_match[0]
        self.assertEqual(
            re.findall(r'<li class="h(\d)"><a href="#([^"]*)">(.*?)</a>', toc),
            [
                ("2", "integers", "Integers"),
                ("3", "escapes", "Escapes"),
                ("2", "planned", 'Planned <span class="soon">In development</span>'),
            ],
        )
        pager_match = re.search(r'<nav class="pager".*?</nav>', page, re.DOTALL)
        assert pager_match is not None
        pager = pager_match[0]
        self.assertEqual(
            re.findall(r'<a href="([^"]*)" rel="\w+"><span>(\w+)</span>(.*?)</a>', pager),
            [("index.html", "Previous", "Language reference"), ("later.html", "Next", "Later")],
        )
        link = '<p class="marker"><a href="../diagnostics/E0008.html">E0008</a>: what this error means</p>'
        self.assertEqual(
            re.findall(r'<p class="marker">.*?</p>', page), [link]
        )  # not the full-line comment's E9999
        self.assertIn("</pre></figure>\n" + link, page)
        for pre in re.findall(r"<pre\b.*?</pre>", page, re.DOTALL):
            self.assertNotIn("<a ", pre)
        first, last = build.reference_page(0, entries), build.reference_page(2, entries)
        first_pager = re.search(r'<nav class="pager".*?</nav>', first, re.DOTALL)
        assert first_pager is not None
        self.assertEqual(re.findall(r"<span>(\w+)</span>", first_pager[0]), ["Next"])
        last_pager = re.search(r'<nav class="pager".*?</nav>', last, re.DOTALL)
        assert last_pager is not None
        self.assertEqual(re.findall(r"<span>(\w+)</span>", last_pager[0]), ["Previous"])
        self.assertIn('<a href="../reference/index.html" aria-current="page">', page)

    def test_in_development_tag_should_follow_pending_examples(self) -> None:
        working, pending = (
            f"{FENCE}sisu\nfn main() {{}}\n{FENCE}\n",
            f"{FENCE}sisu pending\nfn main() {{ soon() }}\n{FENCE}\n",
        )
        cases = [
            (
                "a pending ## and a working ##",
                f"# T\n\n## A\n\n{pending}\n## B\n\n{working}",
                [True, False],
                False,
            ),
            (
                "a working ## over a pending ###",
                f"# T\n\n## A\n\n{working}\n### B\n\n{pending}",
                [False, True],
                False,
            ),
            ("only pending examples", f"# T\n\n{pending}\n## A\n\n{pending}", [True], True),
            ("no example", "# T\n\n## A\n\nText.\n", [False], False),
            (
                "a pending example under a #### heading",
                f"# T\n\n## A\n\n{working}\n#### D\n\n{pending}",
                [False],
                False,
            ),
        ]
        for name, markdown, headings, tagged in cases:
            with self.subTest(name):
                _, found, page_tagged = ref_html(self, markdown)
                self.assertEqual([h[3] for h in found], headings)
                self.assertEqual(page_tagged, tagged)
                entries = build.reference_pages(
                    reference_dir(self, {"README": "# Language reference\n", "one": markdown})
                )
                page = build.reference_page(1, entries)
                side_match = re.search(r'<nav class="ref-nav".*?</nav>', page, re.DOTALL)
                assert side_match is not None
                side = side_match[0]
                self.assertEqual("In development" in side, tagged)
                h1 = re.search(r'<h1 id="t">.*?</h1>', page)
                assert h1 is not None
                self.assertNotIn("In development", h1[0])
                shown = [
                    bool(re.search(r"In development</span></h\d>", h))
                    for h in re.findall(r"<h[23] id=.*?</h[23]>", page)
                ]
                self.assertEqual(shown, headings)

    def test_page_list_should_match_the_files(self) -> None:
        found = build.reference_list_problems(["README", "gone"], ["README", "extra"])
        self.assertEqual(len(found), 2, found)
        self.assertTrue(any("gone" in p for p in found) and any("extra" in p for p in found), found)
        self.assertEqual(build.reference_list_problems(["README"], ["README"]), [])
        with self.assertRaisesRegex(build.BuildError, r"(?s)gone.*extra|extra.*gone"):
            built_site(
                self, {"README": "# Language reference\n", "extra": "# Extra\n"}, ["README", "gone"]
            )

    def test_milestone_check_should_fail_a_page_that_names_one(self) -> None:
        self.assertEqual(check := build.check_site(built_site(self, REF_PAGES)), [], check)
        for prose in ("M8", "M**8**"):
            with self.subTest(prose):
                named = REF_PAGES | {
                    "later": REF_PAGES["later"].replace(
                        "## Soon\n", f"## Soon\n\nThis comes in {prose}.\n"
                    )
                }
                self.assertEqual(
                    build.check_site(built_site(self, named)),
                    ["reference/later.html: names a milestone"],
                )

    def test_milestone_check_should_ignore_attributes_and_code(self) -> None:
        quiet = '<svg><path d="M10 3a7 7"/></svg><p>Use <code>M8</code>.</p><pre data-lang="sisu">let M8 = 1</pre>'
        self.assertEqual(problems(self, {"tour.html": PAGE.format(quiet)}), [])
        for prose in ("<p>It lands in M8.</p>", "<p>It lands in M<strong>8</strong>.</p>"):
            with self.subTest(prose):
                self.assert_fails("tour.html", problems(self, {"tour.html": PAGE.format(prose)}))
        self.assertEqual(
            problems(self, {"tour.html": PAGE.format("<ul><li>M</li><li>8</li></ul>")}), []
        )

    def test_heading_ids_should_match_github_slugs(self) -> None:
        markdown = "# T\n\n## The `??` operator\n\n## Examples\n\nSee [the second](#examples-1) and [the top](#t).\n\n## Examples\n\nText.\n"
        body, headings, _ = ref_html(self, markdown)
        self.assertEqual([h[1] for h in headings], ["the--operator", "examples", "examples-1"])
        self.assertIn('<h2 id="the--operator">The <code>??</code> operator</h2>', body)
        out = built_site(
            self, {"README": "# Language reference\n\nSee [T](ops.md#t).\n", "ops": markdown}
        )
        self.assertEqual(build.check_site(out), [])
        self.assertIn('<h1 id="t">T</h1>', (out / "reference/ops.html").read_text(encoding="utf-8"))

    def test_heading_count_mismatch_should_fail_the_build(self) -> None:
        nested = f"# T\n\n````text\n{FENCE}\n````\n\n## Next\n\n{FENCE}text\nx\n{FENCE}\n"
        self.assertEqual([h[:2] for h in ref_html(self, nested)[1]], [(2, "next")])
        # A line with text after its backticks does not close a fence.
        still_open = f"# T\n\n{FENCE}text\n{FENCE} text\n## Hidden\n{FENCE}\n\n## Next\n"
        self.assertEqual([h[:2] for h in ref_html(self, still_open)[1]], [(2, "next")])
        with self.assertRaisesRegex(build.BuildError, "heading"):
            ref_html(self, "# T\n\nSetext\n------\n")
        # The pages are read and rendered once, and the fault names the page that holds it.
        entries = reference_dir(
            self, {"README": "# Language reference\n", "bad": "# T\n\nSetext\n------\n"}
        )
        with self.assertRaisesRegex(build.BuildError, r"^docs/reference/bad\.md: .*heading"):
            build.reference_pages(entries)

    def test_anchors_should_read_each_line_once(self) -> None:
        # An unclosed fence, then many lines that look like fences but do not close it.
        text = "# T\n\n" + "`" * 2000 + "\n" + "``` x\n" * 2000
        step = self.enterContext(
            mock.patch.object(build.check_links, "fence_after", wraps=build.check_links.fence_after)
        )
        self.assertEqual(list(build.check_links.anchors(temp_file(self, text))), ["t"])
        self.assertEqual(step.call_count, len(text.split("\n")))

    def test_markers_should_split_lines_as_the_reference_test_does(self) -> None:
        # Rust's str::lines splits only at a newline and drops a carriage return before it.
        self.assertEqual(build.markers('    print("a // error[E0008]\u2028b")\n'), [])
        self.assertEqual(build.markers("    print(1000_) // error[E0008]\r\n"), ["E0008"])

    def test_example_caption_should_read_the_info_string_as_the_test_does(self) -> None:
        cases = [
            ('sisu args="a b"', "./example a b"),
            ('sisu args="  a  b "', "./example a b"),
            ('sisu args=""', "./example"),
            ("sisu  pending", "In development"),
        ]
        for info, caption in cases:
            with self.subTest(info):
                body = ref_html(self, f"# T\n\n{FENCE}{info}\nfn main() {{}}\n{FENCE}\n")[0]
                self.assertEqual(
                    re.findall(r'<figcaption class="cap">(.*?)</figcaption>', body), [caption]
                )

    def test_build_should_render_each_reference_page_once(self) -> None:
        render = self.enterContext(
            mock.patch.object(build, "reference_html", wraps=build.reference_html)
        )
        built_site(self, REF_PAGES)
        self.assertEqual(
            sorted(call.args[1].stem for call in render.call_args_list),
            sorted([*REF_PAGES, "closures", "testing"]),
        )

    def test_reference_links_should_become_site_links(self) -> None:
        cases = [
            ("literals.md#escapes", "literals.html#escapes"),
            ("../diagnostics/E0008.md", "../diagnostics/E0008.html"),
            ("README.md", "index.html"),
            ("../adr/0004-x.md#why", build.BLOB + "docs/adr/0004-x.md#why"),
            ("#escapes", "#escapes"),
            ("https://example.org/", "https://example.org/"),
        ]
        for href, want in cases:
            with self.subTest(href):
                body = ref_html(self, f"# T\n\nSee [it]({href}).\n")[0]
                self.assertEqual(re.findall(r'<a href="([^"]*)">it</a>', body), [want])

    def test_bold_label_before_a_list_should_mark_a_rules_card(self) -> None:
        body = ref_html(
            self,
            "# T\n\n**What needs a bound**\n\n"
            "- `==` needs `T: Eq`. [E0139](../diagnostics/E0139.md) [E0154](../diagnostics/E0154.md)\n"
            "- See [E0063](../diagnostics/E0063.md) here.\n"
            "- Ends in [the error](../diagnostics/E0001.md)\n\n"
            "Some **bold** text.\n\n- plain [E0001](../diagnostics/E0001.md)\n",
        )[0]
        self.assertIn(
            '<p class="rules-h"><strong>What needs a bound</strong></p>\n<ul class="rules">', body
        )
        self.assertEqual(
            re.findall(r'<a href="[^"]*" class="tag">(\w+)</a>', body), ["E0139", "E0154"]
        )
        self.assertRegex(body, r'<a href="[^"]*E0001[^"]*">the error</a>')
        self.assertEqual(body.count('class="rules'), 2)
        noted = ref_html(self, "# T\n\n**Label**\n\nA note.\n\n- a rule\n")[0]
        self.assertIn(
            '<p class="rules-h"><strong>Label</strong></p>\n<p class="rules-note">A note.</p>\n<ul class="rules">',
            noted,
        )

    def test_rule_should_get_its_id_and_lose_its_prefix(self) -> None:
        """
        GIVEN `strings.md` with the rule `- {#strings.text.null} A string can hold ...`
        WHEN `make site` runs `site/build_test.py`, which CI also runs (`ci.yml`, `make site`)
        THEN the `<li>` of the rule has `id="strings.text.null"`
        AND its text starts with "A string can hold", with no `{#`
        """
        body = ref_html(
            self,
            "# T\n\n**Rules**\n\n- {#strings.text.null} A string can hold a null\n"
            "- {#strings.text.join} `+` joins two strings\n",
        )[0]
        self.assertIn('<li id="strings.text.null">A string can hold', body)
        self.assertIn('<li id="strings.text.join"><code>+</code> joins', body)
        self.assertNotIn("{#", body)
        escaped = ref_html(self, "# T\n\n**Rules**\n\n- \\{#strings.a.e} x\n")[0]
        self.assertIn('<li id="strings.a.e">x', escaped)
        self.assertNotIn("{#", escaped)

    def test_reference_page_should_fail_when_the_site_and_the_check_disagree(self) -> None:
        """
        GIVEN a reference page with an `<li>` whose text starts with `{#`.
        The `<li>` is in a list that is not rules.
        Or GIVEN a reference page with rule IDs and a rule `<li>` with no ID.
        WHEN `site/build.py` builds it
        THEN it raises `BuildError` that names the page
        """
        rows = {
            "in a plain list": "A sentence.\n\n- {#strings.a.b} x\n",
            "in a nested item": "**Rules**\n\n- {#strings.a.b} x\n  - {#strings.a.c} y\n",
            "in an ordered list": "**Rules**\n\n1. {#strings.a.b} x\n",
            "a rule with no ID": "**Rules**\n\n- {#strings.a.b} x\n- y\n",
            "a rule with two spaces": "**Rules**\n\n- {#strings.a.b}  x\n",
            "a rule with its text on the next line": "**Rules**\n\n- {#strings.a.b}\n  x\n",
            "a rule with a link first": "**Rules**\n\n- [{#strings.a.b}](u) x\n",
            "a rule with a character reference": "**Rules**\n\n- &#123;#strings.a.b} x\n",
        }
        for name, body in rows.items():
            with self.subTest(name):
                entries = reference_dir(self, {"t": f"# T\n\n{body}"})
                with self.assertRaisesRegex(build.BuildError, r"docs/reference/t\.md"):
                    build.reference_pages(entries)
        entries = reference_dir(
            self, {"t": "# T\n\n**Rules**\n\n- {#strings.a.b} x\n- {#strings.a.c} y\n"}
        )
        self.assertEqual(
            [page["body"].count("<li id=") for page in build.reference_pages(entries)], [2]
        )
        entries = reference_dir(self, {"t": "# T\n\n**Rules**\n\n- x\n- y\n"})
        self.assertEqual(
            [page["body"].count("<li") for page in build.reference_pages(entries)], [2]
        )

    def test_site_should_agree_with_the_check_on_each_generated_rule(self) -> None:
        """
        GIVEN each page of `crates/sisuc/tests/reference_checker/rule_ids.json`, made from parts,
        with the verdict of the reference check on it: a fault, or the IDs of its rules
        WHEN `site/build.py` builds the page
        THEN it raises `BuildError`, or the check has a fault, or both give the same IDs
        AND more than 100 pages build with no fault on either side, some of them with IDs.
        A page that the site refuses and the check accepts passes, as for spec S21 a loud
        failure is enough.
        """
        self.maxDiff = None
        table = build.ROOT / "crates/sisuc/tests/reference_checker/rule_ids.json"
        disagree: list[str] = []
        compared: list[list[str]] = []
        for case in json.loads(table.read_text(encoding="utf-8")):
            try:
                body = ref_html(self, case["page"])[0]
            except build.BuildError:
                continue
            if case["fault"]:
                continue
            ids = re.findall(r'<li id="([^"]+)"', body)
            compared.append(ids)
            if ids != case["ids"]:
                disagree.append(case["name"])
        self.assertEqual(disagree, [])
        self.assertGreater(len(compared), 100)
        self.assertTrue(any(compared))

    def test_rule_should_list_the_tests_that_prove_it(self) -> None:
        """
        GIVEN `strings.md` with the rule `- {#strings.text.null} A string can hold ...`
        AND the marker `// r[verify strings.text.null@3958]` on line 1 of one test file and on
        line 3 of another
        WHEN `make site` builds the page
        THEN the `<li>` of the rule ends with "Proved by" and two links, in path order
        AND each link goes to the file and line of its marker on GitHub
        """
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        marker = "// r[verify strings.text.null@3958]\n"
        files = {
            "crates/a/tests/run/x.sisu": marker,
            "crates/a/src/y.rs": "fn f() {}\n\n    /// r[verify strings.text.null@0000]\n",
            "site/programs/z.sisu": marker,
        }
        for name, text in files.items():
            (root / name).parent.mkdir(parents=True, exist_ok=True)
            (root / name).write_text(text, encoding="utf-8")
        tracked = ["crates/a/tests/run/x.sisu", "site/programs/z.sisu", "crates/a/src/y.rs"]
        self.assertEqual(
            build.rule_proofs(root, tracked),
            {"strings.text.null": [("crates/a/src/y.rs", 3), ("crates/a/tests/run/x.sisu", 1)]},
        )
        page = (
            "# T\n\n**Rules**\n\n- {#strings.text.null} A string can hold a null\n"
            "- {#strings.text.join} `+` joins two strings\n"
        )
        self.enterContext(mock.patch.object(build, "ROOT", root))
        self.enterContext(mock.patch.object(build.check_links, "TRACKED", set(tracked)))
        body = build.reference_pages(reference_dir(self, {"t": page}))[0]["body"]
        want = (
            '<div class="proofs">Proved by '
            f'<a href="{build.BLOB}crates/a/src/y.rs#L3">a/src/y.rs:3</a>, '
            f'<a href="{build.BLOB}crates/a/tests/run/x.sisu#L1">a/tests/run/x.sisu:1</a></div>'
        )
        self.assertRegex(body, rf'<li id="strings.text.null">[^<]*{re.escape(want)}</li>')
        self.assertEqual(body.count("proofs"), 1)
        self.assertNotIn("proofs", ref_html(self, page)[0])

    def test_second_id_in_a_rule_should_fail_with_its_text(self) -> None:
        """
        GIVEN a reference page with the rule `- {#strings.a.b} {#strings.a.c} x`
        WHEN `site/build.py` builds it
        THEN it raises `BuildError` that names the text `{#strings.a.c} x`, which is not an ID
        """
        entries = reference_dir(
            self, {"t": "# T\n\n**Rules**\n\n- {#strings.a.b} {#strings.a.c} x\n"}
        )
        with self.assertRaisesRegex(
            build.BuildError, r'the text "\{#strings\.a\.c\} x" starts with "\{#" but is not an ID'
        ):
            build.reference_pages(entries)

    def test_plain_list_before_rules_should_get_no_anchor_and_no_proofs(self) -> None:
        """
        GIVEN a reference page with rule IDs and a plain list before the rules
        WHEN `site/build.py` builds it with proofs
        THEN the plain list items get no `id` and no proofs
        AND the page builds
        """
        proofs = {"strings.a.b": [("crates/a/src/y.rs", 3)]}
        body = ref_html(
            self, "# T\n\nA note.\n\n- plain\n\n**Rules**\n\n- {#strings.a.b} x\n", proofs
        )[0]
        self.assertIn("<li>plain</li>", body)
        self.assertEqual(body.count("<li id="), 1)
        self.assertEqual(body.count("proofs"), 1)

    def test_proofs_should_come_after_the_nested_list_and_be_escaped(self) -> None:
        """
        GIVEN a rule with a nested list and a proof path that holds `&`
        WHEN `site/build.py` builds the page
        THEN the proofs line comes after the nested list, in the item of the rule
        AND the `&` is escaped in the link and in its text
        """
        proofs = {"strings.a.b": [("crates/a/src/y&z.rs", 4)]}
        body = ref_html(
            self,
            "# T\n\n**Rules**\n\n- {#strings.a.b} x\n  - y\n- {#strings.a.c} z\n",
            proofs,
        )[0]
        self.assertIn('</ul>\n<div class="proofs">Proved by ', body)
        self.assertIn(f'href="{build.BLOB}crates/a/src/y&amp;z.rs#L4">a/src/y&amp;z.rs:4</a>', body)
        self.assertRegex(
            body,
            r'(?s)<li id="strings.a.b">.*</ul>\n<div class="proofs">.*</div></li>\n<li id="strings.a.c">z</li>',
        )

    def test_marker_and_id_should_use_the_whitespace_of_the_check(self) -> None:
        """
        GIVEN marker lines and rules that hold U+001C to U+001F, or a space that is not ASCII
        WHEN `site/build.py` reads them
        THEN it reads the same markers and IDs as the Rust check, whose white space is
        `char::is_whitespace`
        """
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        marker = "// r[verify a.b@1234]"
        lines: list[tuple[str, bool]] = []  # a line, and whether the check reads it as a marker
        for c in "\x1c\x1d\x1e\x1f":
            lines += [(f"{c}{marker}", False), (f"//{c} r[verify a.b@1234]", False)]
            lines += [(f"{marker}{c}", False)]
        for c in "\x85\xa0\u2003\u3000":
            lines += [(f"{c}{marker}", True), (f"//{c}r[verify a.b@1234]", True)]
            lines += [(f"{marker}{c}", True)]
        (root / "crates").mkdir()
        (root / "crates/a.rs").write_text("\n".join(text for text, _ in lines), encoding="utf-8")
        got = build.rule_proofs(root, ["crates/a.rs"])
        want = [("crates/a.rs", n) for n, (_, read) in enumerate(lines, 1) if read]
        self.assertEqual(got.get("a.b", []), want)
        page = "# T\n\n**Rules**\n\n- {#strings.a.b} "
        self.assertIn('<li id="strings.a.b">', ref_html(self, page + "\x1cx\n")[0])
        for c in "\x85\xa0\u2003\u3000":
            with self.subTest(repr(c)):
                entries = reference_dir(self, {"t": f"{page}{c}x\n"})
                with self.assertRaisesRegex(build.BuildError, r"docs/reference/t\.md"):
                    build.reference_pages(entries)

    def test_item_that_starts_with_a_block_should_get_no_id(self) -> None:
        """
        GIVEN a rule whose first block is code or HTML that holds `{#`
        WHEN `site/build.py` builds the page
        THEN the item gets no `id` and the page builds
        """
        rows = {
            "indented code": "-     {#strings.a.b} x\n",
            "fenced code": "- ```\n  {#strings.a.b} x\n  ```\n",
            "HTML block": "- <div>{#strings.a.b} x\n",
        }
        for name, item in rows.items():
            with self.subTest(name):
                body = ref_html(self, f"# T\n\n**Rules**\n\n{item}")[0]
                self.assertNotIn("<li id=", body)

    def test_item_that_starts_with_a_block_quote_should_fail_on_a_prefix(self) -> None:
        """
        GIVEN a rule whose first block is a block quote, and the first text of the quote starts
        with `{#` or with `\\{#`
        WHEN `site/build.py` builds the page
        THEN it raises `BuildError`, so a wrong ID never shows as plain text
        """
        for name, item in {
            "plain": "- > {#strings.a.b} x\n",
            "escaped": "- > \\{#strings.a.b} x\n",
            "nested": "- > > {#strings.a.b} x\n",
        }.items():
            with (
                self.subTest(name),
                self.assertRaisesRegex(build.BuildError, r'starts with "\{#" but is not an ID'),
            ):
                ref_html(self, f"# T\n\n**Rules**\n\n{item}")

    def test_overview_should_have_a_card_for_each_other_page(self) -> None:
        entries = build.reference_pages(reference_dir(self, REF_PAGES))
        page = build.reference_page(0, entries)
        cards_match = re.search(r'<ul class="cards">.*?</ul>', page, re.DOTALL)
        assert cards_match is not None
        cards = cards_match[0]
        self.assertEqual(
            re.findall(r'<li><a href="([^"]*)"><b>(.*?)</b><span>(.*?)</span></a></li>', cards),
            [
                ("literals.html", "Literals", "About literals."),
                ("later.html", "Later", "About later."),
            ],
        )
        self.assertNotIn('class="cards"', build.reference_page(1, entries))


class Pages(unittest.TestCase):
    """The real site, built once."""

    @classmethod
    @override
    def setUpClass(cls) -> None:
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        cls.out = Path(tmp.name) / "site"
        build.build(cls.out)

    def page(self, name: str) -> str:
        return (self.out / name).read_text(encoding="utf-8")

    def test_diagnostic_pages(self) -> None:
        built = {p.stem for p in (self.out / "diagnostics").glob("*.html")}
        explained = {p.stem for p in (build.ROOT / "docs/diagnostics").glob("*.md")} - {"README"}
        # A retired code's page is left out.
        retired = {
            p.stem
            for p in (build.ROOT / "docs/diagnostics").glob("*.md")
            if "\nStatus: retired" in p.read_text(encoding="utf-8")
        }
        self.assertTrue(explained)
        self.assertIn("E0012", retired)
        self.assertEqual(built, explained - retired)
        self.assertTrue((self.out / "diagnostics.html").is_file())
        self.assertIn('href="/diagnostics.html"', self.page("404.html"))
        # The first paragraph of E0130 quotes the error, so the description escapes a `"`.
        rule = (
            (build.ROOT / "docs/diagnostics/E0130.md")
            .read_text(encoding="utf-8")
            .split("\n\n")[1]
            .replace("`", "")
        )
        self.assertIn('"', rule)
        metas = Metas(self.page("diagnostics/E0130.html")).descriptions
        self.assertEqual(metas, [rule])

    def test_explanation_order(self) -> None:
        page = self.page("diagnostics/E0032.html")
        parts = [
            "A value must have the type its position expects",
            "<h2>Why</h2>",
            "<h2>Broken</h2>",
            "<h2>What sisu says</h2>",
            "error[E0032]",
            "<h2>Fixed</h2>",
        ]
        places = [page.find(part) for part in parts]
        self.assertNotIn(-1, places, parts)
        self.assertEqual(places, sorted(places))
        self.assertNotIn("Your code", page)
        self.assertIn('action="../diagnostics.html"', page)
        self.assertNotIn("After the fix", page)

    def test_category_and_severity(self) -> None:
        cases = [("E0072", "Syntax", "Error"), ("W0002", "Variables and change", "Warning")]
        for code, category, severity in cases:
            with self.subTest(code):
                page = self.page(f"diagnostics/{code}.html")
                self.assertEqual(
                    re.findall(r'<a href="[^"]*#[^"]*" aria-current="page"[^>]*>(.*?)</a>', page),
                    [category],
                )
                self.assertIn(f'<span class="sev">{severity}</span>', page)

    def test_fix_badges(self) -> None:
        cases: list[tuple[str, list[tuple[str, str]]]] = [
            ("E0130", [("unsafe", "Unsafe fix")]),
            ("E0001", [("safe", "Safe fix")]),
            ("E0032", []),
        ]
        for code, badges in cases:
            with self.subTest(code):
                page = self.page(f"diagnostics/{code}.html")
                self.assertIn(f'<span class="id">{code}</span>', page)
                self.assertEqual(
                    re.findall(r'<span class="badge (\w+)">(.*?)</span>', page), badges
                )

    def test_search_terms(self) -> None:
        self.assertIn(
            '<li data-code="E0032" data-words="value of the wrong type"><a href="diagnostics/E0032.html">'
            '<span class="num">E0032</span><b>Value of the wrong type</b></a></li>',
            self.page("diagnostics.html"),
        )

    def test_titles(self) -> None:
        index = self.page("diagnostics.html")
        cases = [
            ("E0032", "Value of the wrong type", "Value of the wrong type"),
            ("E0006", "<code>else</code> on a line of its own", "else on a line of its own"),
        ]
        for code, heading, plain in cases:
            with self.subTest(code):
                page = self.page(f"diagnostics/{code}.html")
                self.assertIn(f"<h1>{heading}</h1>", page)
                self.assertIn(f"<b>{heading}</b>", index)
                title_match = re.search("<title>(.*?)</title>", page)
                assert title_match is not None
                title = title_match[1]
                self.assertEqual(title, f"{code}: {plain} — Sisu")
                self.assertNotIn("`", title + heading)

    def test_example_panels_should_match_companion_blocks(self) -> None:
        made_up = built_site(self, REF_PAGES)
        real = sorted((build.ROOT / "docs/reference").glob("*.md"))
        self.assertTrue(real)
        for markdown, built in [
            *(
                (
                    p.read_text(encoding="utf-8"),
                    self.out / "reference" / ("index" if p.stem == "README" else p.stem),
                )
                for p in real
            ),
            *(
                (text, made_up / "reference" / ("index" if stem == "README" else stem))
                for stem, text in REF_PAGES.items()
            ),
        ]:
            with self.subTest(built.name):
                page = built.with_suffix(".html").read_text(encoding="utf-8")
                self.assertEqual(page.count('<figure class="panel">'), companion_blocks(markdown))
        literals = (made_up / "reference/literals.html").read_text(encoding="utf-8")
        self.assertEqual(companion_blocks(REF_PAGES["literals"]), 3)
        self.assertIn(
            '<figcaption class="cap">In development</figcaption><pre data-lang="sisu">', literals
        )
        self.assertIn(
            '<figcaption class="cap">./example a b</figcaption><pre data-lang="sisu">', literals
        )
        for kind in ("input", "output", "stderr"):
            self.assertIn(
                f'<figure class="panel"><figcaption class="cap">{kind}</figcaption><pre data-lang="out">',
                literals,
            )

    def test_literals_page_should_have_its_navigation(self) -> None:
        # GIVEN the real docs/reference/literals.md and data/reference.toml
        markdown = (build.ROOT / "docs/reference/literals.md").read_text(encoding="utf-8")
        # WHEN the site is built
        page = self.page("reference/literals.html")
        # THEN the sidebar marks Literals as the current page
        side_match = re.search(r'<nav class="ref-nav".*?</nav>', page, re.DOTALL)
        assert side_match is not None
        side = side_match[0]
        self.assertEqual(
            re.findall(r'<a href="([^"]*)" aria-current="page">', side), ["literals.html"]
        )
        # AND "On this page" lists each ## and ### heading, and each entry goes to a heading of the page
        toc_match = re.search(r'<nav class="ref-toc".*?</nav>', page, re.DOTALL)
        assert toc_match is not None
        toc = toc_match[0]
        entries = re.findall(r'<li class="h(\d)"><a href="#([^"]*)">(.*?)</a>', toc)
        self.assertEqual(
            [(level, text) for level, _, text in entries],
            [
                (str(len(m[1])), m[2])
                for m in re.finditer(r"^(#{2,3}) (.*)$", markdown, re.MULTILINE)
            ],
        )
        for level, slug, _ in entries:
            self.assertIn(f'<h{level} id="{slug}">', page)
        # AND the pager goes back to Lexical structure and on to Types
        pager_match = re.search(r'<nav class="pager".*?</nav>', page, re.DOTALL)
        assert pager_match is not None
        pager = pager_match[0]
        self.assertEqual(
            re.findall(r'<a href="([^"]*)" rel="\w+"><span>(\w+)</span>(.*?)</a>', pager),
            [("lexical.html", "Previous", "Lexical structure"), ("types.html", "Next", "Types")],
        )
        # AND each marker of the source is a link in a paragraph after its example, and after its output panel
        after = "".join(
            re.findall(r'</pre></figure>(?:</figure>)*\n((?:<p class="marker">.*?</p>\n)+)', page)
        )
        linked = re.findall(
            r'<p class="marker"><a href="\.\./diagnostics/(\w+)\.html">\1</a>', after
        )
        self.assertIn("E0008", linked)
        self.assertEqual(linked, re.findall(r"// (?:error|warning)\[(\w+)\]", markdown))
        self.assertEqual(page.count('<p class="marker">'), len(linked))


class Metas(HTMLParser):
    """The `content` of each `<meta name="description">` of a page."""

    def __init__(self, text: str) -> None:
        super().__init__()
        self.descriptions: list[str | None] = []
        self.feed(text)
        self.close()

    @override
    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        if tag == "meta" and dict(attrs).get("name") == "description":
            self.descriptions.append(dict(attrs).get("content"))


if __name__ == "__main__":
    unittest.main()
