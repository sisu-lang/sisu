"""Unit tests for text_limits.py: python3 -m unittest discover -s scripts -p 'test_*.py'."""

import contextlib
import io
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from typing import override
from unittest import mock

import text_limits

LONG = " ".join(["a"] * 26) + "."
FITS = " ".join(["a"] * 25) + "."


def found(path: str, text: str, changed: set[int] | None = None) -> list[str]:
    lines = text.splitlines(keepends=True)
    return text_limits.findings(
        path, lines, set(range(1, len(lines) + 1)) if changed is None else changed
    )


class SentenceTests(unittest.TestCase):
    def test_a_changed_sentence_over_the_limit_should_fail(self) -> None:
        for path, text in [
            ("a.md", LONG),
            ("a.rs", f"// {LONG}"),
            ("a.rs", f"/// {LONG}"),
            ("a.sisu", f"// {LONG}"),
            ("a.py", f'"""{LONG}"""'),
            ("a.py", f"x = 1\n# {LONG}"),
            ("a.sh", f"# {LONG}"),
            ("a.yml", f"# {LONG}"),
            ("a.yaml", f"# {LONG}"),
        ]:
            with self.subTest(path=path, text=text[:6]):
                self.assertEqual(len(found(path, text + "\n")), 1)

    def test_a_sentence_at_the_limit_should_pass(self) -> None:
        self.assertEqual(found("a.md", FITS + "\n"), [])

    def test_a_sentence_should_count_over_wrapped_lines(self) -> None:
        half = " ".join(["word"] * 13)
        self.assertEqual(len(found("a.rs", f"// {half}\n// {half}.\n")), 1)

    def test_a_sentence_with_no_changed_line_should_pass(self) -> None:
        self.assertEqual(found("a.md", f"Other.\n\n{LONG}\n", changed={1}), [])

    def test_a_change_to_one_line_should_count_the_whole_sentence(self) -> None:
        half = " ".join(["word"] * 13)
        self.assertEqual(len(found("a.md", f"{half}\n{half}.\n", changed={2})), 1)

    def test_a_code_span_should_count_as_one_word(self) -> None:
        code = "`" + " ".join(["x"] * 30) + "`"
        self.assertEqual(found("a.md", f"Run {code} now.\n"), [])

    def test_wrapped_code_span_should_stay_masked_in_long_sentences(self) -> None:
        # Bullet-started 27-word sentence with a wrapped code span counts as 27 words.
        head = " ".join(["word"] * 13)
        tail = " ".join(["word"] * 13)
        bullet = f"- {head} `Stdout\n  SHA-256:` {tail}.\n"
        got = found("a.md", bullet)
        self.assertEqual(len(got), 1, got)
        self.assertIn(":1: a sentence has 27 words", got[0])

        # A 3-line span whose middle line masks empty stays one sentence.
        three_line = f"{head} `first\nmiddle\nlast` {tail}.\n"
        got = found("a.md", three_line)
        self.assertEqual(len(got), 1, got)
        self.assertIn(":1: a sentence has 27 words", got[0])

        # Editing only the middle line of a 3-line span still marks the sentence touched.
        got = found("a.md", three_line, changed={2})
        self.assertEqual(len(got), 1, got)
        self.assertIn(":1: a sentence has 27 words", got[0])

        # Trailing `.` after a wrapped span ends the sentence instead of merging two sentences.
        split_by_span = f"{head} `Stdout\n  SHA-256:`. {tail}.\n"
        self.assertEqual(found("a.md", split_by_span), [])

        # Editing only the continuation line of a wrapped span marks the sentence touched.
        got = found("a.md", bullet, changed={2})
        self.assertEqual(len(got), 1, got)
        self.assertIn(":1: a sentence has 27 words", got[0])

        # Wrapped double-backtick span keeps nested single backticks inside one word.
        double_span = f"{head} ``a `b`\nc d`` {tail}.\n"
        got = found("a.md", double_span)
        self.assertEqual(len(got), 1, got)
        self.assertIn(":1: a sentence has 27 words", got[0])

        # Backslash-escaped backtick outside a span stays literal; double backslash does not escape.
        escaped = (
            " ".join(["word"] * 10)
            + r" \`one two three"
            + "\n"
            + " ".join(["word"] * 13)
            + " end`.\n"
        )
        got = found("a.md", escaped)
        self.assertEqual(len(got), 1, got)
        self.assertIn(":1: a sentence has 27 words", got[0])
        double_bs = f"{head} \\\\`a\nb c` {tail}.\n"
        got = found("a.md", double_bs)
        self.assertEqual(len(got), 1, got)
        self.assertIn(":1: a sentence has 27 words", got[0])

        # Unclosed backtick stays literal instead of swallowing the rest of the paragraph.
        unclosed = f"{head} `unclosed\n{tail}.\n"
        got = found("a.md", unclosed)
        self.assertEqual(len(got), 1, got)
        self.assertIn(":1: a sentence has 27 words", got[0])

        # Continuation text starting with `- ` after a closing backtick does not split the sentence.
        after_close = f"{head} `a\n` - {tail}.\n"
        got = found("a.md", after_close)
        self.assertEqual(len(got), 1, got)
        self.assertIn(":1: a sentence has 27 words", got[0])

    def test_wrapped_code_span_should_stay_masked_in_banned_phrases(self) -> None:
        doc = (
            "Check `leverage\nand utilise` here.\n"
            "Check ``leverage\nutilise `foo` `` here.\n"
            "Check `a ``\nleverage` here.\n"
            "## Keep `leverage` out\n"
            "| `Blast Radius` | ok |\n"
        )
        self.assertEqual(found("a.md", doc), [])

        offending = "Check `foo\nbar` leverage here.\n"
        got = found("a.md", offending)
        self.assertEqual(len(got), 1, got)
        self.assertIn("a.md:2: non-STE phrase 'leverage'", got[0])

        unclosed = "See `unclosed\nleverage here.\n"
        got = found("a.md", unclosed)
        self.assertEqual(len(got), 1, got)
        self.assertIn("a.md:2: non-STE phrase 'leverage'", got[0])

    def test_a_link_target_should_not_count(self) -> None:
        self.assertEqual(found("a.md", f"Read [the guide]({'a b ' * 30}) now.\n"), [])

    def test_a_banned_non_ste_phrase_should_fail(self) -> None:
        for text, expected in [
            ("**Blast Radius:** Low.\n", "Blast Radius"),
            ("## Blast radius\n", "Blast radius"),
            ("We leverage the cache.\n", "leverage"),
            ("The pass is leveraging it.\n", "leveraging"),
            ("Do not utilise this.\n", "utilise"),
            ("It utilizes a map.\n", "utilizes"),
        ]:
            with self.subTest(text=text):
                got = found("a.md", text)
                self.assertEqual(len(got), 1, got)
                self.assertIn(f"non-STE phrase {expected!r}", got[0])

    def test_a_banned_phrase_in_code_quotes_fence_or_unchanged_line_should_pass(self) -> None:
        doc = (
            'Use "use", not "leverage" or "utilise".\n'
            "The heading `Blast Radius` and ``Blast Radius`` are banned.\n"
            "Read [the guide](https://example.invalid/leverage) now.\n"
            "```\n"
            "Blast Radius: leverage utilise\n"
            "```\n"
            "Unchanged leverage line.\n"
        )
        self.assertEqual(found("a.md", doc, changed={1, 2, 3, 4, 5, 6}), [])
        self.assertEqual(len(found("a.md", "See [Blast Radius](https://example.invalid).\n")), 1)

    def test_text_that_is_no_prose_should_pass(self) -> None:
        for name, text in [
            ("fence", f"```\n{LONG}\n```\n"),
            ("table", f"| {LONG} |\n"),
            ("heading", f"# {LONG}\n"),
            ("frontmatter", f"---\ndescription: {LONG}\n---\n"),
        ]:
            with self.subTest(name):
                self.assertEqual(found("a.md", text), [])

    def test_a_table_in_a_comment_should_not_count(self) -> None:
        row = "| " + " ".join(["a"] * 9) + " |"
        for path, lead in [
            ("a.rs", "///"),
            ("a.rs", "//"),
            ("a.py", "#"),
            ("a.sh", "#"),
            ("a.yml", "#"),
        ]:
            with self.subTest(path=path, lead=lead):
                self.assertEqual(found(path, f"{lead} {row}\n" * 3), [])

    def test_a_heading_in_a_rust_comment_should_not_count(self) -> None:
        self.assertEqual(found("a.rs", f"/// # Panics\n/// {FITS}\n"), [])

    def test_a_sentence_should_end_at_a_table(self) -> None:
        half = " ".join(["word"] * 13)
        self.assertEqual(found("a.md", f"{half}\n| a |\n{half}.\n"), [])

    def test_each_given_when_then_line_should_be_its_own_sentence(self) -> None:
        half = " ".join(["word"] * 13)
        self.assertEqual(found("a.rs", f"/// GIVEN {half}\n/// WHEN {half}\n/// THEN {half}\n"), [])
        self.assertEqual(found("a.sisu", f"// GIVEN {half}\n// WHEN {half}\n// THEN {half}\n"), [])

    def test_each_list_item_should_be_its_own_sentence(self) -> None:
        half = " ".join(["word"] * 13)
        self.assertEqual(found("a.md", f"- {half}\n- {half}\n"), [])

    def test_a_python_string_that_is_no_docstring_should_pass(self) -> None:
        self.assertEqual(found("a.py", f'x = 1\nstub = """\n# {LONG}\n"""\n'), [])

    def test_python_that_does_not_parse_should_pass(self) -> None:
        self.assertEqual(found("a.py", f"def (\n# {LONG}\n"), [])

    def test_another_kind_of_file_should_pass(self) -> None:
        self.assertEqual(found("a.toml", f"# {LONG}\n"), [])

    def test_an_escaped_backtick_inside_a_single_backtick_span_should_fail(self) -> None:
        for line in (
            r"Write `expected a \`Box\`` here.",
            r"Write `the checker should reject \`break\` outside a loop`.",
            r"Write `\`Box\`` here.",
            r"Write `foo \` bar` here.",
            r"Write `foo \` bar \` baz` here.",
            r"Write `\`` here.",
            r"Write `foo\`` here.",
            r"Write `\`` and `bar` here.",
            r"Write `a \` b` and the backslash `\`.",
            r"Write `x\`y` for `\`.",
            r"Write `foo \` bar` here, and \`x\` in prose.",
            r"Write `\`foo\`` here, and `\` for a backslash.",
        ):
            with self.subTest(line=line):
                issues = found("a.md", line + "\n")
                self.assertEqual(len(issues), 1, issues)
                self.assertIn("use double backticks", issues[0])

    def test_valid_backslashes_and_double_backticks_in_markdown_should_pass(self) -> None:
        for line in (
            r"After a `\` a `char` literal takes `\n`.",
            r"| `\\` | `\` |",
            r'Write "`\`" here.',
            r"Read `\`'s escape table.",
            r"Use `\`s for escapes.",
            r"| `\` | \` |",
            r"Type `\`, then \`x\` in plain text.",
            r"Write \\`foo` here.",
            r"Write a lone ` here.",
            r"Write `a\\``b` and a lone ` here.",
            r"Write ``a\`` and a lone ` here.",
            r"Write ``expected a `Box` `` here.",
            r"Write ``the checker should reject `break` outside a loop``.",
            r"Outside code, \`foo\` is plain text.",
            "```\n" + r"`expected a \`Box\``" + "\n```",
        ):
            with self.subTest(line=line):
                self.assertEqual(found("a.md", line + "\n"), [])

    def test_an_unchanged_broken_code_span_should_pass(self) -> None:
        text = "Ok.\n\n" + r"Write `expected a \`Box\`` here." + "\n"
        self.assertEqual(found("a.md", text, changed={1}), [])

    def test_a_semicolon_or_colon_inside_parentheses_should_not_end_a_sentence(self) -> None:
        chunk = " ".join(["word"] * 8)
        for sep in (";", ":"):
            with self.subTest(sep=sep):
                line = f"Start ({chunk}{sep} {chunk}{sep} {chunk} end).\n"
                self.assertEqual(len(found("a.md", line)), 1)
                closing = f"Start ({chunk}{sep}) {chunk} {chunk} end.\n"
                self.assertEqual(len(found("a.md", closing)), 1)

    def test_a_semicolon_or_colon_outside_parentheses_should_end_a_sentence(self) -> None:
        half = " ".join(["word"] * 15)
        for sep in (";", ":"):
            with self.subTest(sep=sep):
                self.assertEqual(found("a.md", f"{half}{sep} {half}.\n"), [])
                self.assertEqual(found("a.md", f"({half}){sep} {half}.\n"), [])

    def test_a_parenthesis_inside_a_code_span_should_not_change_sentence_counts(self) -> None:
        half = " ".join(["word"] * 14)
        self.assertEqual(found("a.md", f"Call `f(` {half}; {half}.\n"), [])

    def test_an_unclosed_parenthesis_should_reset_at_the_next_sentence(self) -> None:
        half = " ".join(["word"] * 15)
        self.assertEqual(found("a.md", f"Note (open.\n{half}; {half}.\n"), [])

    def test_yaml_inline_comments_should_be_skipped(self) -> None:
        """GIVEN YAML lines with inline comments WHEN checked THEN text_limits skips them."""
        half = " ".join(["word"] * 15)
        yaml = (
            f"uses: actions/checkout@abc # {LONG}\n"
            f'msg: "text # {LONG}"\n'
            f"key: val # {half}\n"
            f"# {half}.\n"
        )
        self.assertEqual(found("a.yml", yaml), [])

    def test_yaml_block_scalars_should_be_skipped(self) -> None:
        """GIVEN `#` lines inside YAML block scalars WHEN checked THEN text_limits skips them."""
        for name, yaml in (
            (
                "nested_and_folded",
                (
                    "steps:\n"
                    "  - run: |\n"
                    f"      # {LONG}\n"
                    "\n"
                    "      echo ok\n"
                    "  - name: next\n"
                    "    env:\n"
                    "      FOLDED: >-\n"
                    f"        # {LONG}\n"
                    "  - |\n"
                    f"    # {LONG}\n"
                ),
            ),
            (
                "same_indent_and_blank_line",
                f"run: |\n  echo ok\n  # {LONG}\n\n  # {LONG}\n",
            ),
        ):
            with self.subTest(name=name):
                self.assertEqual(found("a.yml", yaml), [])

    def test_yaml_comment_after_block_scalar_should_fail(self) -> None:
        """GIVEN a `#` comment after a YAML block scalar ends WHEN checked THEN it fails."""
        for name, yaml, line in (
            ("after_sequence_item", f"steps:\n  - run: |\n      # {LONG}\n  # {LONG}\n", 4),
            (
                "sibling_key_indent",
                f"steps:\n  - run: |\n    # {LONG}\n    shell: bash\n",
                3,
            ),
            ("dedented_after_seq_mapping", f"  - run: |\n  # {LONG}\n", 2),
            ("dedented_after_seq_scalar", f"  - |\n  # {LONG}\n", 2),
        ):
            with self.subTest(name=name):
                got = found("a.yaml", yaml)
                self.assertEqual(len(got), 1, got)
                self.assertIn(f":{line}: a sentence has 26 words", got[0])

    def test_yaml_explicit_indent_and_node_properties_should_be_handled(self) -> None:
        """GIVEN explicit indent digits or properties WHEN checked THEN YAML rules hold."""
        for name, yaml in (
            ("explicit_indent_2", "run: |2\n    echo ok\n  # leverage\n"),
            ("anchor_before_block", "run: &script |\n  # leverage\n"),
            ("tag_and_anchor_folded", "run: &script !!str >-2\n  # leverage\n"),
            ("sequence_mapping_indent_2", "steps:\n  - run: |2\n      # leverage\n"),
        ):
            with self.subTest(name=name):
                self.assertEqual(found("a.yml", yaml), [])

        for name, yaml, line in (
            ("explicit_indent_4_exit", "run: |4\n  # leverage\nshell: bash\n", 2),
            ("sequence_mapping_exit", "steps:\n  - run: |2\n    # leverage\n", 3),
        ):
            with self.subTest(name=name):
                got = found("a.yml", yaml)
                self.assertEqual(len(got), 1, got)
                self.assertIn(f":{line}: non-STE phrase 'leverage'", got[0])

    def test_yaml_multiline_quoted_scalars_should_be_skipped(self) -> None:
        """GIVEN `#` lines inside multiline YAML quotes WHEN checked THEN text_limits skips them."""
        for name, yaml in (
            ("double_quoted", 'msg: "one\n  # leverage\n  two"\n'),
            ("single_quoted", "msg: 'one\n  # leverage\n  two'\n"),
            ("flow_sequence", 'items: [\n  "one\n  # leverage\n  two"\n]\n'),
        ):
            with self.subTest(name=name):
                self.assertEqual(found("a.yml", yaml), [])

        for name, yaml, line in (
            ("after_double_quoted", 'msg: "one\n  # leverage\n  two"\n# leverage\n', 4),
            ("plain_scalar_apostrophe", "name: Don't break\n# leverage\n", 2),
        ):
            with self.subTest(name=name):
                got = found("a.yml", yaml)
                self.assertEqual(len(got), 1, got)
                self.assertIn(f":{line}: non-STE phrase 'leverage'", got[0])


class WidthTests(unittest.TestCase):
    WIDE = "# " + "w" * 99

    def test_a_changed_python_or_shell_comment_over_the_width_should_fail(self) -> None:
        for path in ("a.py", "a.sh"):
            with self.subTest(path):
                self.assertRegex(
                    found(path, f"x\n{self.WIDE}\n" if path == "a.sh" else f"x = 1\n{self.WIDE}\n")[
                        0
                    ],
                    r":2: a comment line has 101 columns",
                )

    def test_a_comment_at_the_width_should_pass(self) -> None:
        self.assertEqual(found("a.sh", self.WIDE[:-1] + "\n"), [])

    def test_a_python_code_line_over_the_width_should_pass(self) -> None:
        self.assertEqual(found("a.py", f"x = '{'w' * 100}'\n"), [])

    def test_an_unchanged_comment_over_the_width_should_pass(self) -> None:
        self.assertEqual(found("a.sh", f"x\n{self.WIDE}\n", changed={1}), [])

    def test_the_width_message_should_give_the_columns_it_measured(self) -> None:
        self.assertRegex(found("a.sh", f"x\n# {'w' * 98}  \n")[0], "has 102 columns")


class MainTests(unittest.TestCase):
    NEW = "a.md:1: a sentence has 26 words; the limit is 25: split it\n"

    @override
    def setUp(self) -> None:
        # A hook runs these tests with Git's variables set, and they must not reach the real index.
        clean = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
        # The Git settings of the machine must not change a test: a test sets its own.
        clean |= {"GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}
        patcher = mock.patch.dict(os.environ, clean, clear=True)
        patcher.start()
        self.addCleanup(patcher.stop)
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.addCleanup(os.chdir, Path.cwd())
        os.chdir(tmp.name)
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.email", "test@example.invalid")
        self.git("config", "user.name", "test")
        self.write("a.md", f"Old.\n\n{LONG}\n")
        self.git("add", ".")
        self.git("commit", "-qm", "first")

    @staticmethod
    def git(*args: str) -> None:
        subprocess.run(["git", *args], check=True, capture_output=True)

    @staticmethod
    def write(path: str, text: str) -> None:
        Path(path).write_text(text, encoding="utf-8")

    def commit(self) -> None:
        self.git("add", ".")
        self.git("commit", "-qm", "next")

    def run_main(self, path: str = "a.md") -> tuple[int, str]:
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            status = text_limits.main(["--diff", "HEAD", path])
        return status, out.getvalue()

    def test_a_change_beside_an_old_long_sentence_should_pass(self) -> None:
        self.write("a.md", f"New.\n\n{LONG}\n")
        self.assertEqual(self.run_main(), (0, ""))

    def test_a_new_long_sentence_should_fail_and_name_its_line(self) -> None:
        self.write("a.md", f"{LONG}\n\n{LONG}\n")
        status, out = self.run_main()
        self.assertEqual(status, 1)
        self.assertEqual(out, self.NEW)

    def test_a_changed_file_that_is_not_utf8_should_be_read(self) -> None:
        Path("a.sisu").write_bytes(f"// {LONG}\n// \xe9\n".encode("latin-1"))
        self.git("add", "a.sisu")
        self.assertEqual(self.run_main("a.sisu")[0], 1)

    def test_a_removed_line_should_pass(self) -> None:
        self.write("a.md", f"{LONG}\n")
        self.assertEqual(self.run_main(), (0, ""))

    def test_a_rename_should_check_only_the_lines_it_changes(self) -> None:
        self.git("config", "diff.renames", "false")
        self.git("mv", "a.md", "b.md")
        self.write("b.md", f"New.\n\n{LONG}\n")
        self.git("add", ".")
        self.assertEqual(self.run_main("b.md"), (0, ""))

    def test_a_new_long_sentence_in_a_renamed_file_should_fail(self) -> None:
        self.write("a.md", f"{LONG}\n" * 5)
        self.commit()
        self.git("mv", "a.md", "b.md")
        self.write("b.md", f"{LONG}\n" * 6)
        self.git("add", ".")
        self.assertEqual(
            self.run_main("b.md"),
            (1, "b.md:6: a sentence has 26 words; the limit is 25: split it\n"),
        )

    def test_a_git_setting_should_not_hide_a_new_long_sentence(self) -> None:
        self.write("a.md", f"{LONG}\n\n{LONG}\n")
        for key, value in [
            ("color.ui", "always"),
            ("color.diff", "always"),
            ("diff.external", "true"),
            ("diff.noprefix", "true"),
            ("diff.mnemonicPrefix", "true"),
        ]:
            with self.subTest(key):
                self.git("config", key, value)
                result = self.run_main()
                self.git("config", "--unset", key)
                self.assertEqual(result, (1, self.NEW))

    def test_a_git_setting_should_not_mark_a_line_between_two_changes(self) -> None:
        self.git("config", "diff.interHunkContext", "5")
        self.write("a.md", f"Old.\n\n{LONG}\n\nOld.\n")
        self.commit()
        self.write("a.md", f"New.\n\n{LONG}\n\nNew.\n")
        self.assertEqual(self.run_main(), (0, ""))

    def test_a_path_that_git_writes_in_another_form_should_be_read(self) -> None:
        for name in ("a b.md", "ä.md"):
            with self.subTest(name):
                self.write(name, f"{LONG}\n")
                self.git("add", name)
                self.assertEqual(self.run_main(name)[0], 1)
        self.write("a.md", f"{LONG}\n\n{LONG}\n")
        self.assertEqual(self.run_main("./a.md")[0], 1)

    def test_a_run_from_a_subdirectory_should_read_the_file(self) -> None:
        Path("sub").mkdir()
        self.write("sub/c.md", f"{LONG}\n")
        self.git("add", ".")
        os.chdir("sub")
        self.assertEqual(self.run_main("c.md")[0], 1)

    def test_an_absolute_path_or_a_path_above_this_directory_should_be_read(self) -> None:
        Path("sub").mkdir()
        self.write("a.md", f"{LONG}\n\n{LONG}\n")
        self.git("add", ".")
        self.assertEqual(self.run_main(str(Path("a.md").absolute()))[0], 1)
        os.chdir("sub")
        self.assertEqual(self.run_main("../a.md")[0], 1)
        self.git("config", "diff.relative", "true")
        self.assertEqual(self.run_main("../a.md")[0], 1)

    def test_a_path_through_a_symlinked_directory_should_be_read(self) -> None:
        Path("real").mkdir()
        self.write("real/c.md", f"{LONG}\n")
        self.git("add", ".")
        Path("lnk").symlink_to("real")
        self.assertEqual(self.run_main("lnk/c.md")[0], 1)

    def test_a_file_symlink_in_diff_should_not_hide_its_target(self) -> None:
        """GIVEN a changed file and an added symlink WHEN diffing HEAD THEN target fails."""
        self.write("new.md", "Old.\n")
        self.commit()
        self.write("new.md", f"Old.\nLine 2.\n{LONG}\n")
        Path("z.md").symlink_to("new.md")
        self.git("add", "z.md")
        status, out = self.run_main("new.md")
        self.assertEqual(status, 1)
        self.assertIn("new.md:3: a sentence has 26 words", out)

    def test_a_committed_file_symlink_should_not_hide_an_untracked_target(self) -> None:
        """GIVEN a committed symlink to an untracked file WHEN diffing THEN target fails."""
        Path("alias.md").symlink_to("new.md")
        self.commit()
        self.write("new.md", f"{LONG}\n")
        status, out = self.run_main("new.md")
        self.assertEqual(status, 1)
        self.assertIn("new.md:1: a sentence has 26 words", out)

    def test_a_git_attribute_should_not_hide_a_new_long_sentence(self) -> None:
        self.write("a.md", f"Old.\n\n{LONG}\n\n{LONG}\n")
        self.git("config", "diff.cut.textconv", "sed 1d")
        for attribute in ("*.md diff=cut", "*.md -diff"):
            with self.subTest(attribute):
                self.write(".git/info/attributes", f"{attribute}\n")
                self.assertEqual(
                    self.run_main(),
                    (1, "a.md:5: a sentence has 26 words; the limit is 25: split it\n"),
                )

    def test_added_text_like_a_diff_header_should_not_start_a_file(self) -> None:
        self.write("z.md", "Old.\n")
        self.commit()
        self.write("a.md", f"{LONG}\n\n{LONG}\n")
        self.write("z.md", "Old.\n++ b/a.md\n")
        self.assertEqual(self.run_main(), (1, self.NEW))

    def test_a_file_that_is_not_utf8_should_not_stop_the_check(self) -> None:
        Path("z.txt").write_bytes(b"\xff\n")
        self.git("add", ".")
        self.write("a.md", f"{LONG}\n\n{LONG}\n")
        self.assertEqual(self.run_main(), (1, self.NEW))

    def test_whole_should_check_each_line_of_a_file_outside_git(self) -> None:
        outside = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, outside)
        body = outside / "body.md"
        body.write_text(f"{FITS}\n\n{LONG}\n", encoding="utf-8")
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            status = text_limits.main(["--whole", str(body)])
        self.assertEqual(
            (status, out.getvalue()),
            (1, f"{body}:3: a sentence has 26 words; the limit is 25: split it\n"),
        )

    def _setup_origin_main_and_branch(self) -> tuple[str, str]:
        main_sha = subprocess.run(
            ["git", "rev-parse", "--short=7", "main"],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()
        self.git("update-ref", "refs/remotes/origin/main", "main")
        self.git("checkout", "-qb", "feat")
        self.write("b.txt", "branch\n")
        self.commit()
        branch_sha = subprocess.run(
            ["git", "rev-parse", "--short=7", "HEAD"],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()
        return main_sha, branch_sha

    def test_pr_body_should_reject_origin_main_with_sha_and_base_ancestor(self) -> None:
        """GIVEN a body pinning origin/main or BASE= to main WHEN checked THEN it fails."""
        main_sha, _ = self._setup_origin_main_and_branch()
        self.git("tag", "deadbeef", "main")
        repo = Path.cwd()
        outside = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, outside)
        body = outside / "body.md"
        for label, line, needle in (
            ("backticks and parens", f"Base is `origin/main` (`{main_sha}`).\n", main_sha),
            ("at sign", f"Base is origin/main @ {main_sha}.\n", main_sha),
            ("tag resolving to commit", "Base is origin/main (deadbeef).\n", "deadbeef"),
            ("non-commit digit sha", "Base is origin/main (1a2b3c4).\n", "1a2b3c4"),
            ("base ancestor", f"Run `make coverage BASE={main_sha}`.\n", f"BASE={main_sha}"),
            ("sentence limit", f"{LONG}\n", "the limit is 25"),
        ):
            with self.subTest(case=label):
                text = f"## Summary\n\n{line}"
                body.write_text(text, encoding="utf-8")
                direct = text_limits.pr_body_findings(
                    str(body), text.splitlines(keepends=True), repo
                )
                self.assertEqual(len(direct), 1, direct)
                self.assertIn(f"{body}:3:", direct[0])
                self.assertIn(needle, direct[0])
                out = io.StringIO()
                with contextlib.chdir(outside), contextlib.redirect_stdout(out):
                    status = text_limits.main(["--pr-body", "--repo", str(repo), str(body)])
                self.assertEqual(status, 1)
                self.assertEqual(out.getvalue(), direct[0] + "\n")

    def test_pr_body_should_accept_clean_origin_main_and_branch_sha(self) -> None:
        """GIVEN a body using symbolic origin/main or branch SHAs WHEN checked THEN it passes."""
        _, branch_sha = self._setup_origin_main_and_branch()
        repo = Path.cwd()
        outside = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, outside)
        body = outside / "body.md"
        text = (
            "## Summary\n\n"
            "Compare with origin/main.\n"
            f"Target is origin/main..{branch_sha}.\n"
            f"Run `make coverage BASE=origin/main` and inspect {branch_sha}.\n"
            f"Run `make coverage BASE={branch_sha}`.\n"
            "Run `make coverage BASE=deadbeef`.\n"
            "The branch against origin/main defaced nothing.\n"
        )
        body.write_text(text, encoding="utf-8")
        self.assertEqual(
            text_limits.pr_body_findings(str(body), text.splitlines(keepends=True), repo),
            [],
        )
        out = io.StringIO()
        with contextlib.chdir(outside), contextlib.redirect_stdout(out):
            status = text_limits.main(["--pr-body", "--repo", str(repo), str(body)])
        self.assertEqual((status, out.getvalue()), (0, ""))

    def test_pr_body_should_reject_glossary_terms_in_prose(self) -> None:
        """GIVEN a body with banned glossary terms in prose WHEN checked THEN it fails."""
        repo = Path.cwd()
        outside = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, outside)
        body = outside / "body.md"
        for term, replacement in (
            ("refcount", 'use "reference count"'),
            ("refcounts", 'use "reference count"'),
            ("RefCount", 'use "reference count"'),
            ("MIR", 'use lowercase "mir"'),
            ("TIR", 'use lowercase "tir"'),
        ):
            with self.subTest(term=term):
                text = f"## Summary\n\nUpdate {term} handling.\n"
                body.write_text(text, encoding="utf-8")
                direct = text_limits.pr_body_findings(
                    str(body), text.splitlines(keepends=True), repo
                )
                self.assertEqual(len(direct), 1, direct)
                self.assertIn(f"{body}:3: glossary term {term!r}; {replacement}", direct[0])
                out = io.StringIO()
                with contextlib.chdir(outside), contextlib.redirect_stdout(out):
                    status = text_limits.main(["--pr-body", "--repo", str(repo), str(body)])
                self.assertEqual((status, out.getvalue()), (1, direct[0] + "\n"))

    def test_pr_body_should_accept_valid_and_masked_glossary_terms(self) -> None:
        """GIVEN masked or preferred glossary terms in a body WHEN checked THEN it passes."""
        repo = Path.cwd()
        outside = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, outside)
        body = outside / "body.md"
        text = (
            "## Summary\n\n"
            "Update reference count handling in mir and tir.\n"
            "Check MIRROR, EMIR, ENTIRE, STIR, TIRE, my_refcount, and refcounting.\n"
            "Keep `MIR`, `TIR`, and `refcount` inside code spans.\n"
            'Do not write "MIR", "TIR", or "refcount".\n'
            "```\n"
            "MIR TIR refcount RefCount refcounts\n"
            "```\n"
        )
        body.write_text(text, encoding="utf-8")
        lines: list[str] = list(text.splitlines(keepends=True))
        self.assertEqual(text_limits.pr_body_findings(str(body), lines, repo), [])

    def test_pr_body_should_rewrite_glossary_path_for_non_md_file(self) -> None:
        """GIVEN a .txt PR body with MIR WHEN checked with --pr-body THEN it reports .txt."""
        repo = Path.cwd()
        outside = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, outside)
        body = outside / "body.txt"
        text = "Fix MIR lowering.\n"
        body.write_text(text, encoding="utf-8")
        lines: list[str] = list(text.splitlines(keepends=True))
        direct = text_limits.pr_body_findings(str(body), lines, repo)
        self.assertEqual(
            direct,
            [f"{body}:1: glossary term 'MIR'; use lowercase \"mir\""],
        )

    def test_pr_title_findings_should_reject_glossary_terms(self) -> None:
        """GIVEN a title with bare glossary terms WHEN checked THEN it fails."""
        for term, replacement in (
            ("refcount", 'use "reference count"'),
            ("refcounts", 'use "reference count"'),
            ("RefCount", 'use "reference count"'),
            ("MIR", 'use lowercase "mir"'),
            ("TIR", 'use lowercase "tir"'),
        ):
            with self.subTest(term=term):
                title = f"Fix {term} lowering"
                direct = text_limits.pr_title_findings(title)
                self.assertEqual(
                    direct,
                    [f"title:1: glossary term {term!r}; {replacement}"],
                )
                out = io.StringIO()
                with contextlib.redirect_stdout(out):
                    status = text_limits.main(["--title", title])
                self.assertEqual((status, out.getvalue()), (1, direct[0] + "\n"))

    def test_pr_title_findings_should_accept_valid_and_masked_glossary_terms(self) -> None:
        """GIVEN masked or preferred glossary terms in a title WHEN checked THEN it passes."""
        for title in (
            "Fix mir and tir reference count lowering",
            "Check MIRROR, EMIR, ENTIRE, STIR, TIRE, my_refcount, and refcounting",
            "Keep `MIR`, `TIR`, and `refcount` in code spans",
            'Document "MIR" and "TIR" and "refcount"',
        ):
            with self.subTest(title=title):
                self.assertEqual(text_limits.pr_title_findings(title), [])
                out = io.StringIO()
                with contextlib.redirect_stdout(out):
                    status = text_limits.main(["--title", title])
                self.assertEqual((status, out.getvalue()), (0, ""))

    def test_pr_title_findings_should_check_limits_phrases_spans_and_dashes(self) -> None:
        """GIVEN a title breaking sentence, phrase, or span rules WHEN checked THEN it fails."""
        cases = [
            (LONG, "the limit is 25"),
            ("Leverage cache in parser", "non-STE phrase 'Leverage'"),
            (r"Fix `\`` span", "use double backticks"),
            ("--- Fix MIR lowering", "glossary term 'MIR'"),
            (f"--- {LONG}", "the limit is 25"),
            ("#1031 " + " ".join(["word"] * 25) + ".", "the limit is 25"),
            (f"| {LONG}", "the limit is 25"),
            (f"<!-- {LONG}", "the limit is 25"),
        ]
        for title, needle in cases:
            with self.subTest(title=title):
                got = text_limits.pr_title_findings(title)
                self.assertEqual(len(got), 1, got)
                self.assertIn("title:1:", got[0])
                self.assertIn(needle, got[0])

    def test_pr_title_findings_should_handle_newlines(self) -> None:
        """GIVEN a title with trailing, embedded, or CRLF newlines WHEN checked THEN it works."""
        cases: list[tuple[str, list[str]]] = [
            ("Fix mir\n", []),
            ("Fix MIR\nsecond line", ["title:1: glossary term 'MIR'; use lowercase \"mir\""]),
            ("Fix TIR\r\nsecond", ["title:1: glossary term 'TIR'; use lowercase \"tir\""]),
            (
                "Fix mir\nsecond `\\``",
                [
                    (
                        "title:2: single-backtick code span escapes a backtick with \\`: "
                        "use double backticks"
                    )
                ],
            ),
            ("Fix `a\n# MIR`", []),
            ("Fix mir\nFix MIR", ["title:2: glossary term 'MIR'; use lowercase \"mir\""]),
        ]
        for title, expected in cases:
            with self.subTest(title=title):
                self.assertEqual(text_limits.pr_title_findings(title), expected)

    def test_pr_body_should_keep_heading_separate_from_body_code_span(self) -> None:
        """GIVEN an unclosed backtick in a heading WHEN checked THEN body terms still fail."""
        lines = ["# Heading with `unclosed\n", "Body with MIR and `closed\n"]
        self.assertEqual(
            text_limits.pr_body_findings("b.md", lines, Path.cwd()),
            ["b.md:2: glossary term 'MIR'; use lowercase \"mir\""],
        )

    def test_title_flag_with_paths_should_fail(self) -> None:
        """GIVEN --title with extra file paths WHEN parsed THEN argparse exits non-zero."""
        err = io.StringIO()
        with contextlib.redirect_stderr(err), self.assertRaises(SystemExit) as cm:
            text_limits.main(["--title", "Fix mir", "a.md"])
        self.assertNotEqual(cm.exception.code, 0)
        self.assertIn("--title takes no file paths", err.getvalue())

    def test_pr_body_should_check_non_md_file_and_report_its_real_path(self) -> None:
        """GIVEN a .txt PR body WHEN checked with --pr-body THEN it reports the .txt path."""
        repo = Path.cwd()
        outside = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, outside)
        body = outside / "body.txt"
        body.write_text(f"{LONG}\n", encoding="utf-8")
        out = io.StringIO()
        with contextlib.chdir(outside), contextlib.redirect_stdout(out):
            status = text_limits.main(["--pr-body", "--repo", str(repo), str(body)])
        self.assertEqual(
            (status, out.getvalue()),
            (1, f"{body}:1: a sentence has 26 words; the limit is 25: split it\n"),
        )

    def test_a_merge_should_pass(self) -> None:
        self.git("checkout", "-qb", "other")
        self.write("b.txt", "x\n")
        self.commit()
        self.git("checkout", "-q", "main")
        self.git("merge", "-q", "--no-ff", "--no-commit", "other")
        self.write("a.md", f"{LONG}\n\n{LONG}\n")
        self.assertEqual(self.run_main(), (0, ""))

    def test_an_untracked_file_should_be_checked_under_diff(self) -> None:
        """GIVEN an untracked file with a violation WHEN diffing HEAD THEN it fails."""
        for path, body in (
            ("untracked.md", f"{LONG}\n"),
            ("untracked.py", f"# {LONG}\n"),
            ("untracked.yml", f"# {LONG}\n"),
        ):
            with self.subTest(path=path):
                self.write(path, body)
                status, out = self.run_main(path)
                self.assertEqual(status, 1)
                self.assertIn(f"{path}:1: a sentence has 26 words", out)

    def test_an_unchanged_tracked_file_should_still_be_skipped_under_diff(self) -> None:
        """GIVEN a tracked file with no diff lines WHEN diffing HEAD THEN it passes."""
        self.assertEqual(self.run_main("a.md"), (0, ""))

    def test_tracked_files_should_not_run_when_every_file_has_diff_lines(self) -> None:
        """GIVEN changed tracked files WHEN diffing HEAD THEN tracked_files is not called."""
        self.write("a.md", f"{LONG}\n\n{LONG}\n")
        with mock.patch.object(text_limits, "tracked_files") as mock_tracked:
            status, out = self.run_main("a.md")
        self.assertEqual((status, out), (1, self.NEW))
        mock_tracked.assert_not_called()


if __name__ == "__main__":
    unittest.main()
