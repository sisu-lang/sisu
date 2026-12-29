"""Unit tests for nextest_filters.py: python3 -m unittest discover -s scripts -p 'test_*.py'."""

import contextlib
import io
import json
import re
import tempfile
import tomllib
import unittest
from pathlib import Path
from typing import Any

import nextest_filters as nf

# A skipped suite has no `testcases` key.
TESTS: dict[str, dict[str, Any]] = {
    "sisuc": {"testcases": {"check::tests::a_should_x": {}, "check::tests::b_should_y": {}}},
    "sisuc::cases": {"testcases": {"run::fib.sisu": {}}},
    "skipped": {},
}


def overrides(*filters: str, table: str = "overrides", profile: str = "default") -> str:
    """A config with one `[[profile.<profile>.<table>]]` per filter, each filter on its own line."""
    return "".join(
        f"[[profile.{profile}.{table}]]\nfilter = '{each}'\npriority = 1\n\n" for each in filters
    )


def problems(config: str, tests: dict[str, dict[str, Any]] = TESTS) -> list[str]:
    """What `check` finds for a config text and a nextest list of `tests` (a name per suite)."""
    with tempfile.TemporaryDirectory() as tmp:
        config_path = Path(tmp, "nextest.toml")
        list_path = Path(tmp, "list.json")
        with config_path.open("w", encoding="utf-8") as file:
            file.write(config)
        with list_path.open("w", encoding="utf-8") as file:
            json.dump({"rust-suites": tests}, file)
        found = nf.check(str(config_path), str(list_path))
        return [line.replace(str(config_path), "CONFIG") for line in found]


def no_match(line: int, leaf: str) -> str:
    return f"CONFIG:{line}: filter leaf `test({leaf})` matches no test; the test was renamed or deleted"


def other_kind(line: int, leaf: str) -> str:
    return (
        f"CONFIG:{line}: filter leaf `test({leaf})` is not a name leaf; "
        "use test(=name) or test(substring)"
    )


class NextestFilters(unittest.TestCase):
    def test_a_filter_that_matches_no_test_should_fail(self) -> None:
        config = overrides("test(=check::tests::a_should_x)", "test(=check::tests::gone)")
        self.assertEqual(problems(config), [no_match(6, "=check::tests::gone")])
        scripts = overrides("test(gone_)", table="scripts")
        self.assertEqual(problems(scripts), [no_match(2, "gone_")])
        ci = overrides("test(gone_)", profile="ci")
        self.assertEqual(problems(ci), [no_match(2, "gone_")])

    def test_a_leaf_of_another_kind_should_fail(self) -> None:
        for leaf in [
            "/^check::/",
            "/^(a|b)$/",
            "/^a{2}/",
            "~check",
            "#check{a,b}",
            "#check*",
            r"check\.",
        ]:
            with self.subTest(leaf=leaf):
                self.assertEqual(problems(overrides(f"test({leaf})")), [other_kind(2, leaf)])
        spaced = overrides("test( /a)b/)")
        self.assertEqual(problems(spaced), [other_kind(2, "/a)b/")])

    def test_each_leaf_should_match_as_nextest_does(self) -> None:
        # (row, filter, the leaf that matches no test, if any)
        rows = [
            ("an = leaf equals a whole name", "test(=run::fib.sisu)", None),
            ("an = leaf is not a prefix", "test(=run::fib)", "=run::fib"),
            ("an = leaf is not a part of a name", "test(=_should_x)", "=_should_x"),
            ("a bare leaf is a prefix", "test(check::tests::a)", None),
            ("a bare leaf is a part of a name", "test(_should_y)", None),
            ("space before a leaf argument is trimmed", "test( _should_y)", None),
            ("space before a missing leaf is trimmed", "test( _should_z)", "_should_z"),
            ("space after a leaf argument is kept", "test(_should_y )", "_should_y "),
            ("a bare leaf that is no part fails", "test(_should_z)", "_should_z"),
            (
                "a leaf in a group matches",
                "binary(sisuc) & (test(=check::tests::b_should_y) | kind(test))",
                None,
            ),
            (
                "the missing leaf of a group fails",
                "binary(sisuc) & (test(_should_x) | test(=no::test))",
                "=no::test",
            ),
            ("a kind leaf is not a test leaf", "kind(test) | package(sisuc)", None),
        ]
        for row, filter_, missing in rows:
            with self.subTest(row=row):
                expected: list[str] = [] if missing is None else [no_match(2, missing)]
                self.assertEqual(problems(overrides(filter_)), expected, row)

    def test_a_leaf_with_whitespace_should_be_checked(self) -> None:
        spaced = "[[profile.default.overrides]]\nfilter = 'binary(a) & test (missing)'\n"
        self.assertEqual(problems(spaced), [no_match(2, "missing")])
        across = "[[profile.default.overrides]]\nfilter = '''\nbinary(a) &\n  test\n(missing)'''\n"
        self.assertEqual(problems(across), [no_match(4, "missing")])

    def test_a_stale_leaf_should_be_reported_at_each_line_where_a_filter_holds_it(self) -> None:
        gone = "filter = 'test(gone)'\n"
        rows = [  # row, config, the lines that report `gone`
            (
                "an inline comment before the filter holds the leaf",
                "[[profile.default.overrides]]\npriority = 1 # test(gone) was renamed\n" + gone,
                [3],
            ),
            (
                "a comment line above the filter holds the leaf",
                "[[profile.default.overrides]]\n# test(gone) was renamed\n" + gone,
                [3],
            ),
            (
                "a comment with an apostrophe and a quote above the filter",
                '[[profile.default.overrides]]\n# it\'s "test(gone)"\n' + gone,
                [3],
            ),
            (
                "a comment that holds a filter assignment",
                "[[profile.default.overrides]]\n# filter = 'test(gone)'\n" + gone,
                [3],
            ),
            (
                "the leaf in the default and the ci profile",
                overrides("test(gone)") + overrides("test(gone)", profile="ci"),
                [2, 6],
            ),
            (
                "the leaf twice in one filter, on two lines",
                "[[profile.default.overrides]]\nfilter = '''\ntest(gone) |\ntest(gone)'''\n",
                [3, 4],
            ),
            (
                "the leaf twice on one line is one report",
                "[[profile.default.overrides]]\nfilter = 'test(gone) | test(gone)'\n",
                [2],
            ),
            (
                "a basic string and a script filter",
                '[[profile.default.overrides]]\nfilter = "test(gone)"\n[[profile.default.scripts]]\n'
                + gone,
                [2, 4],
            ),
            (
                "a default-filter that holds the leaf is reported where it stands",
                "[profile.default]\ndefault-filter = 'test(gone)'\n[[profile.default.overrides]]\n"
                + gone,
                [2, 4],
            ),
            ("a quoted key", "[[profile.default.overrides]]\n\"filter\" = 'test(gone)'\n", [2]),
            (
                "a literal string that ends in a quote",
                "[[profile.default.overrides]]\nfilter = '''test(gone)''''\n",
                [2],
            ),
            (
                "a multi-line string with a line continuation",
                '[[profile.default.overrides]]\nfilter = """\\\n  binary(a) & \\\n  test(gone)"""\n',
                [4],
            ),
            (
                "an escape inside the leaf is not found in the text: line 1",
                '[[profile.default.overrides]]\nfilter = "te\\u0073t(gone)"\n',
                [1],
            ),
            (
                "a leaf split by a continuation is not found in the text: line 1",
                '[[profile.default.overrides]]\nfilter = """te\\\n  st(gone)"""\n',
                [1],
            ),
            (
                "a thousand repeated leaves, one line each",
                "[[profile.default.overrides]]\nfilter = '''\n"
                + "test(gone) |\n" * 999
                + "test(gone)'''\n",
                list(range(3, 1003)),
            ),
        ]
        for row, config, lines in rows:
            with self.subTest(row=row):
                self.assertEqual(problems(config), [no_match(line, "gone") for line in lines], row)

    def test_a_leaf_should_mean_what_nextest_reads_in_the_parsed_value(self) -> None:
        only_a: dict[str, dict[str, Any]] = {"sisuc": {"testcases": {"a": {}}}}
        escaped = '[[profile.default.overrides]]\nfilter = "test(\\u0061)"\n'
        self.assertEqual(problems(escaped, only_a), [], "an escape that spells a name that exists")
        self.assertEqual(
            problems(escaped.replace("0061", "0062"), only_a),
            [no_match(1, "b")],
            "an escape that spells a name that does not: line 1",
        )

    def test_an_override_for_a_platform_should_not_be_checked(self) -> None:
        platform = "[[profile.default.overrides]]\nplatform = 'cfg(target_os = \"macos\")'\nfilter = 'test(gone)'\n"
        table = "[[profile.default.overrides]]\nplatform = { host = 'cfg(unix)' }\nfilter = 'test(gone)'\n"
        rows: list[tuple[str, str, list[int]]] = [
            ("a platform string", platform, []),
            ("a platform table", table, []),
            ("a platform override and one without", platform + overrides("test(gone_)"), [5]),
        ]
        for row, config, lines in rows:
            with self.subTest(row=row):
                self.assertEqual(problems(config), [no_match(line, "gone_") for line in lines], row)

    def test_default_filter_leaf_that_matches_no_test_should_be_reported(self) -> None:
        config = "[profile.default]\ndefault-filter = 'not test(nothing_has_this_name)'\n"
        self.assertEqual(problems(config), [no_match(2, "nothing_has_this_name")])

    def test_default_filter_leaf_that_matches_should_pass(self) -> None:
        config = "[profile.default]\ndefault-filter = 'not test(run::)'\n"
        self.assertEqual(problems(config), [])

    def test_default_filter_should_leave_out_only_memory_tests(self) -> None:
        left_out = {"filter-match": {"status": "mismatch", "reason": "default-filter"}}
        by_expression = {"filter-match": {"status": "mismatch", "reason": "expression"}}
        memory = {"memory::a.sisu": left_out, "site_memory::b.sisu": left_out}
        suites = {"sisuc::cases": {"testcases": {**memory, "run::d.sisu": by_expression}}}
        self.assertEqual(problems("", suites), [])
        suites["sisuc::cases"]["testcases"]["run::c.sisu"] = left_out
        found = problems("", suites)
        self.assertEqual(len(found), 1)
        self.assertIn("run::c.sisu", found[0])

    def test_default_filter_should_leave_out_every_memory_test(self) -> None:
        left_out = {"filter-match": {"status": "mismatch", "reason": "default-filter"}}
        matched = {"filter-match": {"status": "matches"}}
        suites = {"sisuc::cases": {"testcases": {"memory::a.sisu": left_out}}}
        suites["sisuc::cases"]["testcases"]["run::c.sisu"] = matched
        self.assertEqual(problems("", suites), [])
        suites["sisuc::cases"]["testcases"]["site_memory::b.sisu"] = matched
        found = problems("", suites)
        self.assertEqual(len(found), 1)
        self.assertIn("site_memory::b.sisu", found[0])

    def test_default_filter_should_skip_no_whole_binary(self) -> None:
        suites: dict[str, dict[str, Any]] = {
            "sisuc::cases": {"status": "listed", "testcases": {}},
            "sisuc::reference": {"status": "skipped-default-filter", "testcases": {}},
            "sisuc::programs": {"status": "skipped", "testcases": {}},
        }
        found = problems("", suites)
        self.assertEqual(len(found), 1)
        self.assertIn("sisuc::reference", found[0])

    def test_default_filter_should_leave_out_the_form_matrix_and_no_other_binary(self) -> None:
        left_out: dict[str, Any] = {"status": "skipped-default-filter", "testcases": {}}
        listed: dict[str, dict[str, Any]] = {"sisuc::cases": {"status": "listed", "testcases": {}}}
        self.assertEqual(problems("", {**listed, "sisuc::form_matrix": left_out}), [])
        found = problems("", {**listed, "sisuc::form_matrix": left_out, "sisuc::other": left_out})
        self.assertEqual(len(found), 1)
        self.assertIn("sisuc::other", found[0])

    def test_a_bad_leaf_should_fail_the_run_and_print_its_line(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            config = Path(tmp, "nextest.toml")
            tests = Path(tmp, "list.json")
            with config.open("w", encoding="utf-8") as file:
                file.write(overrides("test(=check::tests::a_should_x)", "test(=gone)"))
            with tests.open("w", encoding="utf-8") as file:
                json.dump({"rust-suites": TESTS}, file)
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                status = nf.main([str(config), str(tests)])
        self.assertEqual(
            (status, out.getvalue()),
            (
                1,
                f"{config}:6: filter leaf `test(=gone)` matches no test; the test was renamed or deleted\n",
            ),
        )

    def test_a_config_with_nothing_to_check_should_print_nothing_and_pass(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            config = Path(tmp, "nextest.toml")
            tests = Path(tmp, "list.json")
            with config.open("w", encoding="utf-8") as file:
                file.write(overrides("binary(sisuc) | kind(test)"))
            with tests.open("w", encoding="utf-8") as file:
                json.dump({"rust-suites": TESTS}, file)
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                self.assertEqual(nf.main([str(config), str(tests)]), 0)
        self.assertEqual(out.getvalue(), "")

    def test_runtime_filter_should_fail_for_unlisted_test_runtime_module(self) -> None:
        def config_with(filter_expr: str) -> dict[str, Any]:
            return {
                "profile": {
                    "default": {
                        "scripts": [{"filter": filter_expr, "setup": "build-runtime"}],
                    }
                }
            }

        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp)
            (src / "foo.rs").write_text(
                "#[cfg(test)]\n"
                "#[cfg_attr(coverage_nightly, coverage(off))]\n"
                "mod tests {\n"
                "    fn one() { let _ = test_runtime(A); }\n"
                "}\n",
                encoding="utf-8",
            )
            (src / "bar").mkdir()
            (src / "bar/mod.rs").write_text(
                "#[cfg(test)]\nmod extra_tests;\n",
                encoding="utf-8",
            )
            (src / "bar/extra_tests.rs").write_text(
                "fn run() { let _ = crate::link::test_runtime(A); }\n",
                encoding="utf-8",
            )
            (src / "check/tests").mkdir(parents=True)
            (src / "check/mod.rs").write_text(
                "#[cfg(test)]\npub(crate) mod tests;\n",
                encoding="utf-8",
            )
            (src / "check/tests/mod.rs").write_text(
                "mod sub;\n",
                encoding="utf-8",
            )
            (src / "check/tests/sub.rs").write_text(
                "fn run() { let _ = crate::link::test_runtime(A); }\n",
                encoding="utf-8",
            )
            (src / "link.rs").write_text(
                "pub(crate) fn test_runtime() { test_runtime_in(); }\n"
                "#[cfg(test)]\n"
                "mod tests {\n"
                "    fn t() { test_runtime_in(); }\n"
                "}\n",
                encoding="utf-8",
            )

            with self.subTest("unlisted inline, out-of-line, and directory modules fail"):
                found = nf.runtime_filter_problems(config_with("kind(test)"), src)
                self.assertEqual(len(found), 3)
                self.assertIn("bar/extra_tests.rs", found[0])
                self.assertIn("bar::extra_tests::", found[0])
                self.assertIn("check/tests/sub.rs", found[1])
                self.assertIn("check::tests::", found[1])
                self.assertIn("foo.rs", found[2])
                self.assertIn("foo::tests::", found[2])

            with self.subTest("exact leaf does not cover module prefix"):
                found = nf.runtime_filter_problems(
                    config_with(
                        "test(=foo::tests::one) | test(bar::extra_tests::) | test(check::tests::)"
                    ),
                    src,
                )
                self.assertEqual(len(found), 1)
                self.assertIn("foo::tests::", found[0])

            with self.subTest("prefix leaf covers all submodules and link.rs is ignored"):
                found = nf.runtime_filter_problems(
                    config_with("test(foo::) | test(bar::extra_tests::) | test(check::tests::)"),
                    src,
                )
                self.assertEqual(found, [])

    def test_main_should_check_test_runtime_modules_in_repo_layout(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            config = root / ".config/nextest.toml"
            list_json = root / "list.json"
            src_file = root / "crates/sisuc/src/foo.rs"
            config.parent.mkdir(parents=True)
            src_file.parent.mkdir(parents=True)
            src_file.write_text(
                "#[cfg(test)]\nmod tests {\n    fn t() { test_runtime(A); }\n}\n",
                encoding="utf-8",
            )
            list_json.write_text(
                json.dumps({"rust-suites": {"sisuc": {"testcases": {"foo::tests::t": {}}}}}),
                encoding="utf-8",
            )

            def run_with(script_filter: str) -> tuple[int, str]:
                config.write_text(
                    "[[profile.default.scripts]]\n"
                    f"filter = '{script_filter}'\n"
                    "setup = 'build-runtime'\n",
                    encoding="utf-8",
                )
                out = io.StringIO()
                with contextlib.redirect_stdout(out):
                    status = nf.main([str(config), str(list_json)])
                return status, out.getvalue()

            status, output = run_with("kind(test)")
            self.assertEqual(status, 1)
            self.assertIn("foo::tests::", output)
            self.assertEqual(run_with("test(foo::tests::)"), (0, ""))

    def test_repo_nextest_config_should_cover_all_test_runtime_modules(self) -> None:
        root = Path(__file__).resolve().parent.parent
        config = tomllib.loads((root / ".config/nextest.toml").read_text(encoding="utf-8"))
        self.assertEqual(nf.runtime_filter_problems(config, root / "crates/sisuc/src"), [])
        prek = (root / "prek.toml").read_text(encoding="utf-8")
        block = prek[prek.index('id = "python-tests"') :]
        files_match = re.search(r"^files = '(.*)'$", block, re.MULTILINE)
        self.assertIsNotNone(files_match)
        assert files_match is not None
        self.assertRegex(".config/nextest.toml", files_match[1])


if __name__ == "__main__":
    unittest.main()
