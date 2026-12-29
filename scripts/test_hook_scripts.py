"""Unit tests for the prek hook scripts: python3 -m unittest discover -s scripts -p 'test_*.py'."""

import contextlib
import io
import subprocess
import tempfile
import tomllib
import unittest
from collections.abc import Callable
from pathlib import Path
from typing import Any

import check_diag_explanations
import check_unit_tests
import comment_width
import coverage_off
import registry_debug_format
import session_url
import test_names


def run(main: Callable[[list[str]], int], text: str, name: str = "f.rs") -> tuple[int, str]:
    """`main`'s exit code and output on one file `name` holding `text`."""
    with tempfile.TemporaryDirectory() as d:
        path = Path(d, name)
        with path.open("w", encoding="utf-8") as f:
            f.write(text)
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = main([str(path)])
    return code, out.getvalue()


class CoverageOff(unittest.TestCase):
    MARK = "#[cfg_attr(coverage_nightly, coverage(off))]\n"

    def test_an_unmarked_test_module_should_fail_at_its_mod_line(self) -> None:
        for header in HEADERS:
            with self.subTest(header=header):
                code, out = run(coverage_off.main, "use a;\n" + header + "}\n")
                self.assertEqual(code, 1)
                self.assertIn(f"f.rs:{header.count(chr(10)) + 1}: test-only item needs", out)

    def test_an_unmarked_test_function_and_method_should_fail(self) -> None:
        for item in ("pub(crate) fn helper() {}\n", "    fn method(&self) {}\n", "mod tests;\n"):
            with self.subTest(item=item):
                code, _ = run(coverage_off.main, "#[cfg(test)]\n" + item)
                self.assertEqual(code, 1)

    def test_a_marked_item_should_pass_with_the_mark_anywhere_in_its_attributes(self) -> None:
        for header in HEADERS:
            with self.subTest(header=header):
                marked = header.replace("#[cfg(test)]\n", "#[cfg(test)]\n" + self.MARK, 1)
                self.assertEqual(run(coverage_off.main, marked + "}\n"), (0, ""))
        late = (
            '#[cfg(test)]\n#[expect(\n    unsafe_code,\n    reason = "r"\n)]\n'
            + self.MARK
            + "mod tests {}\n"
        )
        self.assertEqual(run(coverage_off.main, late), (0, ""))

    def test_a_test_only_statement_or_static_should_pass(self) -> None:
        text = STEPS + "fn f() {\n    #[cfg(test)]\n    STEPS.set(1);\n}\n#[cfg(test)]\nuse a::b;\n"
        self.assertEqual(run(coverage_off.main, text), (0, ""))


class CommentWidth(unittest.TestCase):
    def test_a_comment_over_100_columns_fails_at_its_line(self) -> None:
        code, out = run(comment_width.main, "fn f() {}\n    // " + "x" * 94 + "\n")
        self.assertEqual(code, 1)
        self.assertIn(":2: comment is 101 columns", out)

    def test_a_comment_of_100_columns_and_long_code_pass(self) -> None:
        text = "    // " + "x" * 93 + '\nlet s = "' + "x" * 100 + '";\n'
        self.assertEqual(run(comment_width.main, text), (0, ""))

    def test_a_hash_comment_over_100_columns_in_toml_and_yaml_should_fail(self) -> None:
        for name in ("f.toml", "f.yml"):
            code, _ = run(comment_width.main, "  # " + "x" * 97 + "\n", name)
            self.assertEqual(code, 1, name)

    def test_a_long_toml_value_and_a_long_rust_attribute_should_pass(self) -> None:
        self.assertEqual(run(comment_width.main, 'a = "' + "x" * 100 + '"\n', "f.toml"), (0, ""))
        self.assertEqual(run(comment_width.main, '#[doc = "' + "x" * 100 + '"]\n'), (0, ""))


class RegistryDebugFormat(unittest.TestCase):
    def test_debug_format_before_the_tests_fails(self) -> None:
        code, out = run(registry_debug_format.main, 'use a;\nformat!("{x:?}")\n#[cfg(test)]\n')
        self.assertEqual(code, 1)
        self.assertIn(":2: diagnostic text uses {:?}", out)

    def test_debug_format_in_the_test_module_should_pass(self) -> None:
        for header in HEADERS:
            with self.subTest(header=header):
                text = "use a;\n" + header + '    format!("{x:?}")\n}\n'
                self.assertEqual(run(registry_debug_format.main, text), (0, ""))

    def test_debug_format_after_a_step_counter_should_fail(self) -> None:
        text = '#[cfg(test)]\nthread_local! {}\nformat!("{x:?}")\n#[cfg(test)]\nmod tests {}\n'
        code, out = run(registry_debug_format.main, text)
        self.assertEqual(code, 1)
        self.assertIn(":3: diagnostic text uses {:?}", out)


# A step counter that CODING_STANDARDS.md asks for, at the top of a production file.
STEPS = "#[cfg(test)]\nthread_local! {\n    static STEPS: Cell<u32> = const { Cell::new(0) };\n}\n"
# The plain test module header, and one with what may come between: rustfmt splits a long
# attribute over lines and keeps a blank line, and a doc comment may come too.
HEADERS = (
    "#[cfg(test)]\nmod tests {\n",
    '#[cfg(test)]\n\n/// The tests.\n#[expect(\n    clippy::x,\n    reason = "[r]",\n)]\nmod tests {\n',
)


def run_hook(
    script: str, text: str, name: str = "f.rs", *, relative: bool = False
) -> tuple[int, str]:
    """The exit code and output of `scripts/<script>` on one file, `name`, holding `text`.

    With `relative`, the hook gets `name` as a relative path, as prek gives it.
    """
    with tempfile.TemporaryDirectory() as d:
        path = Path(d, name)
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("w", encoding="utf-8") as f:
            f.write(text)
        done = subprocess.run(
            [
                Path(__file__).absolute().parent / script,
                name if relative else path,
            ],
            capture_output=True,
            text=True,
            cwd=d,
            check=False,
        )
    return done.returncode, done.stdout


class ExpectMessages(unittest.TestCase):
    def test_an_expect_after_a_step_counter_should_fail_at_its_line(self) -> None:
        code, out = run_hook("check-expect-messages.sh", STEPS + 'x.expect("no");\n')
        self.assertEqual(code, 1)
        self.assertIn("f.rs:5: expect message should say", out)

    def test_an_expect_in_the_test_module_should_pass(self) -> None:
        for header in HEADERS:
            with self.subTest(header=header):
                text = STEPS + 'x.expect("a should");\n' + header + '    x.expect("no");\n}\n'
                self.assertEqual(run_hook("check-expect-messages.sh", text), (0, ""))


class TestWording(unittest.TestCase):
    def test_wording_after_a_step_counter_should_pass(self) -> None:
        self.assertEqual(run_hook("check-test-wording.sh", STEPS + "d.message();\n"), (0, ""))

    def test_wording_in_the_test_module_should_fail(self) -> None:
        for header in HEADERS:
            with self.subTest(header=header):
                text = STEPS + header + "    d.message();\n}\n"
                code, out = run_hook("check-test-wording.sh", text)
                self.assertEqual(code, 1)
                line = text.count("\n") - 1
                self.assertIn(f"f.rs:{line}: a unit test reads diagnostic wording", out)

    def test_a_path_form_in_the_test_module_should_fail(self) -> None:
        for read in (
            "ds.iter().map(Diagnostic::message)",
            "Diagnostic::label(d)",
            "Diagnostic::help(d).unwrap()",
        ):
            with self.subTest(read=read):
                code, out = run_hook("check-test-wording.sh", HEADERS[0] + f"    {read};\n}}\n")
                self.assertEqual(code, 1)
                self.assertIn("f.rs:3: a unit test reads diagnostic wording", out)

    def test_a_help_or_label_check_should_pass(self) -> None:
        for body in (
            "    Diagnostic::help(d).is_none();\n",
            "    assert_eq!(Diagnostic::help(d), None);\n",
            "    d.label().is_some();\n",
            "    Diagnostic::label(d).is_none();\n",
            "    assert!(d\n        .label()\n        .is_some());\n",
        ):
            with self.subTest(body=body):
                self.assertEqual(
                    run_hook("check-test-wording.sh", HEADERS[0] + body + "}\n"), (0, "")
                )

    def test_a_secondary_or_note_text_read_should_fail(self) -> None:
        for read in (
            "let (_, text) = &ds[0].secondary()[0];",
            "d.secondary()[0].1;",
            "d.secondary().iter().map(|(_, t)| t);",
            "d.secondary().iter().map(|p| &p.1);",
            "let s = d.secondary();",
            'assert_eq!(d.secondary(), [(sp, "x".to_string())]);',
            "let [(_, text)] = d.secondary() else { return };",
            "d.notes()[0];",
            'd.notes().join("");',
            "ds.iter().map(Diagnostic::secondary);",
            "Diagnostic::notes(d);",
        ):
            with self.subTest(read=read):
                code, out = run_hook("check-test-wording.sh", HEADERS[0] + f"    {read}\n}}\n")
                self.assertEqual(code, 1)
                self.assertIn("f.rs:3: a unit test reads diagnostic wording", out)

    def test_a_secondary_span_or_count_read_should_pass(self) -> None:
        for body in (
            "    d.secondary().len();\n",
            "    d.secondary().is_empty();\n",
            "    let span = d.secondary()[0].0;\n",
            "    let span = d.secondary()[i].0;\n",
            "    assert_eq!(d.secondary(), []);\n",
            "    let [(a, _), (b, _)] = d.secondary() else { return };\n",
            "    let [(c, _)] = ds[0].secondary() else { return };\n",
            "    let [\n        (a, _),\n        (b, _),\n    ] = d.secondary() else {\n        return;\n    };\n",
            "    d.secondary().iter().map(|(s, _)| at(src, *s));\n",
            "    d.secondary().iter().map(|&(span, _)| span);\n",
            (
                "    let spans: Vec<_> = d\n        .secondary()\n        .iter()\n"
                "        .map(|(span, _)| span.start)\n        .collect();\n"
            ),
            "    let spans = (d.secondary().iter())\n        .map(|(s, _)| s.start);\n",
            (
                "    let [(open, _)] = d.secondary() else {\n"
                '        panic!("one secondary span, got {:?}", d.secondary());\n    };\n'
            ),
            "    d.notes().len();\n",
            "    d.notes().is_empty();\n",
            "    let n = d\n        .secondary()\n        .len();\n",
            "    assert!(d\n        .notes()\n        .is_empty());\n",
        ):
            with self.subTest(body=body):
                self.assertEqual(
                    run_hook("check-test-wording.sh", HEADERS[0] + body + "}\n"), (0, "")
                )

    def test_a_read_after_a_marker_comment_should_fail(self) -> None:
        body = '    // wording compared: two outputs.\n    assert_eq!(ds[0].message(), "x");\n'
        code, out = run_hook("check-test-wording.sh", HEADERS[0] + body + "}\n")
        self.assertEqual(code, 1)
        self.assertIn("f.rs:4: a unit test reads diagnostic wording", out)

    def test_two_debug_strings_compared_in_the_test_module_should_fail(self) -> None:
        for body in (
            '    assert_eq!(format!("{a:?}"), format!("{b:?}"), "{p}");\n',
            '    assert_ne!(\n        format!("{:#?}", a),\n        format!("{:?}", b)\n    );\n',
            '    assert_eq!(format!("{:?}", a.first()), format!("{:?}", b.first()));\n',
            '    assert_eq!(format!("{:?}", f(g(a), 1)), format!("{:?}", b.get(0, 1)));\n',
            '    assert_eq!(format!("{:?}", a.iter().map(|d| d.at).collect::<Vec<_>>()), format!("{:?}", b));\n',
            '    assert_eq!(found, [format!("{expected:?}")]);\n',
            '    assert_eq!([format!("{expected:?}")], found);\n',
            '    assert_eq!(found, vec![format!("{expected:?}")]);\n',
            '    assert_eq!(found, format!("{expected:?}"));\n',
            '    assert_eq!(format!("{expected:?}"), found);\n',
            '    assert_ne!(found, [format!("{:#?}", expected)]);\n',
            "    assert_eq!(c == ',', format!(\"{x:?}\"));\n",
            '    assert_eq!(s as &\'static str, format!("{x:?}"));\n',
            '    assert_eq!(\n        found,\n        // don\'t (\n        [format!("{expected:?}")]\n    );\n',
            '    assert_eq!(found, [format!("{e:?}")], "m {}", x);\n',
        ):
            with self.subTest(body=body):
                code, out = run_hook("check-test-wording.sh", HEADERS[0] + body + "}\n")
                self.assertEqual(code, 1)
                self.assertIn("f.rs:3: a unit test compares the Debug text of two values", out)

    def test_a_debug_string_compared_with_a_literal_should_pass(self) -> None:
        for text in (
            HEADERS[0] + '    assert_eq!(format!("{pair:?}"), "[I64, String]");\n}\n',
            HEADERS[0] + '    assert_eq!("[I64, String]", format!("{pair:?}"));\n}\n',
            HEADERS[0] + '    assert_eq!(format!("{pair:?}"), r#"[I64, String]"#);\n}\n',
            HEADERS[0] + '    assert_eq!(format!("{pair:?}"), r##"a"#b"##);\n}\n',
            HEADERS[0] + '    assert_eq!(format!("{pair:?}"), br"abc");\n}\n',
            HEADERS[0] + '    assert_eq!(a, b, "got {}", format!("{d:?}"));\n}\n',
            HEADERS[0] + "    assert_eq!(a, b\n}\n",
            STEPS + 'assert_eq!(format!("{a:?}"), format!("{b:?}"));\n',
        ):
            with self.subTest(text=text):
                self.assertEqual(run_hook("check-test-wording.sh", text), (0, ""))

    def test_a_read_in_an_exempt_file_should_pass_and_in_another_crate_fail(self) -> None:
        text = (
            HEADERS[0]
            + "    fn f(d: &Diagnostic) -> String {\n        d.message().to_owned()\n    }\n}\n"
        )
        for exempt in (
            "crates/sisuc/src/check/tests/parity.rs",
            "crates/sisuc/src/diagnostic/render.rs",
            "crates/sisuc/src/diagnostic/json.rs",
            "crates/sisuc/src/report.rs",
            "crates/sisuc/src/mir/tests/pairs.rs",
        ):
            other = exempt.replace("crates/sisuc/", "crates/runtime/")
            for relative in (False, True):
                with self.subTest(name=exempt, relative=relative):
                    self.assertEqual(
                        run_hook("check-test-wording.sh", text, exempt, relative=relative), (0, "")
                    )
                    self.assertEqual(
                        run_hook("check-test-wording.sh", text, other, relative=relative)[0], 1
                    )
        self.assertEqual(
            run_hook("check-test-wording.sh", text, "crates/sisuc/src/check/tests/other.rs")[0], 1
        )

    def test_diagnostic_kind_construction_in_test_module_should_fail(self) -> None:
        bad_text = (
            HEADERS[0] + "    let d: Diagnostic = DiagnosticKind::TodoLeft { at }.into();\n}\n"
        )
        code, out = run_hook("check-test-wording.sh", bad_text)
        self.assertEqual(code, 1)
        self.assertIn("f.rs:3: a unit test uses DiagnosticKind::", out)

        before_test_mod = (
            STEPS
            + "fn helper(at: Span) -> Diagnostic { DiagnosticKind::TodoLeft { at }.into() }\n"
            + HEADERS[0]
            + "    let ds: Vec<Diagnostic> = checked(src).1;\n"
            + "    let d: Diagnostic = checked(src).0;\n}\n"
        )
        self.assertEqual(run_hook("check-test-wording.sh", before_test_mod), (0, ""))

    def test_construction_exempt_files_should_allow_diagnostic_kind_but_reject_wording(
        self,
    ) -> None:
        ok_text = (
            HEADERS[0] + "    let d: Diagnostic = DiagnosticKind::TodoLeft { at }.into();\n}\n"
        )
        wording_text = HEADERS[0] + "    let _ = d.message();\n}\n"
        for path in (
            "crates/sisuc/src/diagnostic/registry.rs",
            "crates/sisuc/src/check/tests/reports.rs",
        ):
            for relative in (False, True):
                with self.subTest(path=path, relative=relative):
                    self.assertEqual(
                        run_hook("check-test-wording.sh", ok_text, path, relative=relative),
                        (0, ""),
                    )
                    code, out = run_hook(
                        "check-test-wording.sh", wording_text, path, relative=relative
                    )
                    self.assertEqual(code, 1)
                    self.assertIn("a unit test reads diagnostic wording", out)

    def test_diagnostic_kind_baseline_should_fail_on_growth_or_shrink(self) -> None:
        path = "crates/sisuc/src/check/tests/joins.rs"
        exact = "fn t() {\n    let _ = DiagnosticKind::NegatedU8 { at };\n}\n"
        grown = (
            "fn t() {\n"
            "    let _ = DiagnosticKind::NegatedU8 { at };\n"
            "    let _ = DiagnosticKind::TodoLeft { at };\n"
            "}\n"
        )
        shrunk = "fn t() {}\n"
        for relative in (False, True):
            with self.subTest(relative=relative):
                self.assertEqual(
                    run_hook("check-test-wording.sh", exact, path, relative=relative), (0, "")
                )
                code_grow, out_grow = run_hook(
                    "check-test-wording.sh", grown, path, relative=relative
                )
                self.assertEqual(code_grow, 1)
                self.assertIn(
                    f"{path}:3: a unit test uses DiagnosticKind:: (2 site(s), baseline says 1)",
                    out_grow,
                )
                self.assertNotIn(f"{path}:2:", out_grow)

                code_shrink, out_shrink = run_hook(
                    "check-test-wording.sh", shrunk, path, relative=relative
                )
                self.assertEqual(code_shrink, 1)
                self.assertIn(
                    f"{path}:1: has 0 DiagnosticKind:: site(s), baseline says 1: lower or remove its row in scripts/check-test-wording.sh",
                    out_shrink,
                )

    def test_debug_format_contains_should_fail_in_unit_tests(self) -> None:
        for expr in (
            'format!("{d:?}").contains("x")',
            'format!("{:?}", d).starts_with("x")',
            'format!("{:#?}", d).ends_with("x")',
        ):
            with self.subTest(expr=expr):
                code, out = run_hook(
                    "check-test-wording.sh", HEADERS[0] + f"    let _ = {expr};\n}}\n"
                )
                self.assertEqual(code, 1)
                self.assertIn("f.rs:3: a unit test matches Debug text with a string method", out)
        prod = STEPS + 'let _ = format!("{d:?}").contains("x");\n'
        self.assertEqual(run_hook("check-test-wording.sh", prod), (0, ""))
        pattern_path = "crates/sisuc/src/mir/tests/pattern.rs"
        pattern_text = 'fn t() { let _ = format!("{stmt:?}").contains("x"); }\n'
        for relative in (False, True):
            with self.subTest(relative=relative):
                self.assertEqual(
                    run_hook(
                        "check-test-wording.sh", pattern_text, pattern_path, relative=relative
                    ),
                    (0, ""),
                )


class UnitTestGuards(unittest.TestCase):
    def test_instant_now_should_fail_in_unit_tests_and_pass_in_production_and_exempt_files(
        self,
    ) -> None:
        lib_like = (
            "#[cfg(test)]\n"
            "fn helper() {}\n"
            "fn prod() {\n"
            "    let _ = std::time::Instant::now();\n"
            "}\n" + HEADERS[0] + "    let _ = Instant::now();\n" + "}\n"
        )
        code, out = run(check_unit_tests.main, lib_like, "lib.rs")
        self.assertEqual(code, 1)
        self.assertIn("lib.rs:8: unit test calls Instant::now", out)
        self.assertNotIn("lib.rs:4:", out)

        prod_only = (
            "#[cfg(test)]\nfn helper() {}\nfn prod() {\n    let _ = std::time::Instant::now();\n}\n"
        )
        self.assertEqual(run(check_unit_tests.main, prod_only, "lib.rs"), (0, ""))

        commented = (
            HEADERS[0]
            + '    // Instant::now()\n    /* Instant::now() */\n    let _ = "Instant::now()";\n}\n'
        )
        self.assertEqual(run(check_unit_tests.main, commented, "f.rs"), (0, ""))

        for exempt in (
            "crates/sisuc/src/timings.rs",
            "crates/sisuc/src/fuzz_program.rs",
        ):
            with self.subTest(exempt=exempt), tempfile.TemporaryDirectory() as d:
                path = Path(d, exempt)
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(HEADERS[0] + "    let _ = Instant::now();\n}\n", encoding="utf-8")
                out_buf = io.StringIO()
                with contextlib.redirect_stdout(out_buf):
                    self.assertEqual(check_unit_tests.main([str(path)]), 0)
                self.assertEqual(out_buf.getvalue(), "")

        with self.subTest(case="tests_dir_file"), tempfile.TemporaryDirectory() as d:
            path = Path(d, "tests/timing.rs")
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("fn t() {\n    let _ = Instant::now();\n}\n", encoding="utf-8")
            out_buf = io.StringIO()
            with contextlib.redirect_stdout(out_buf):
                self.assertEqual(check_unit_tests.main([str(path)]), 1)
            self.assertIn("tests/timing.rs:2: unit test calls Instant::now", out_buf.getvalue())

        with self.subTest(case="standalone_test_module"):
            standalone = "#[test]\nfn t() {\n    let _ = Instant::now();\n}\n"
            code, out = run(check_unit_tests.main, standalone, "coverage.rs")
            self.assertEqual(code, 1)
            self.assertIn("coverage.rs:3: unit test calls Instant::now", out)

    def test_certify_rejects_without_positive_twin_should_fail_and_stale_baseline_should_fail(
        self,
    ) -> None:
        sample = (
            "    #[test]\n"
            "    fn bad_should_fail() {\n"
            "        rejects(&f, 0, LocalId(0), Rule::Leak);\n"
            "    }\n"
            "#[test]\n"
            "fn ok_with_result_should_pass() {\n"
            "    rejects(&f, 0, LocalId(0), Rule::Leak);\n"
            "    assert_eq!(certify(&f), Ok(()));\n"
            "}\n"
            "#[test]\n"
            "fn ok_with_certifies_should_pass() {\n"
            "    rejects(&f, 0, LocalId(0), Rule::Leak);\n"
            "    certifies(&f);\n"
            "}\n"
            "#[test]\n"
            "fn legacy_should_pass() {\n"
            "    rejects(&f, 0, LocalId(0), Rule::Leak);\n"
            "}\n"
        )
        out_buf = io.StringIO()
        with contextlib.redirect_stdout(out_buf):
            code = check_unit_tests.check_certify_rejects(
                "certify.rs", sample, frozenset({"legacy_should_pass"})
            )
        self.assertEqual(code, 1)
        self.assertIn("bad_should_fail", out_buf.getvalue())
        self.assertNotIn("ok_with_result_should_pass", out_buf.getvalue())
        self.assertNotIn("ok_with_certifies_should_pass", out_buf.getvalue())
        self.assertNotIn("legacy_should_pass", out_buf.getvalue())

        stale_buf = io.StringIO()
        with contextlib.redirect_stdout(stale_buf):
            stale_code = check_unit_tests.check_certify_rejects(
                "certify.rs",
                "#[test]\nfn ok_with_result_should_pass() { rejects(&f, 0, LocalId(0), Rule::Leak); assert_eq!(Ok(()), Ok(())); }\n",
                frozenset({"gone_test", "ok_with_result_should_pass"}),
            )
        self.assertEqual(stale_code, 1)
        self.assertIn("stale CERTIFY_REJECTS_BASELINE entry `gone_test`", stale_buf.getvalue())
        self.assertIn(
            "stale CERTIFY_REJECTS_BASELINE entry `ok_with_result_should_pass`",
            stale_buf.getvalue(),
        )

        live = Path(__file__).resolve().parent.parent / "crates/sisuc/src/mir/tests/certify.rs"
        live_buf = io.StringIO()
        with contextlib.redirect_stdout(live_buf):
            self.assertEqual(check_unit_tests.main([str(live)]), 0, live_buf.getvalue())


class DiagExplanations(unittest.TestCase):
    def test_stale_json_explanation_should_fail_and_matching_should_pass(self) -> None:
        for rel_dir in (
            "crates/sisuc/tests/diagnostics",
            "site/programs/diagnostics",
            "site/programs/explanations",
        ):
            with self.subTest(snap_dir=rel_dir), tempfile.TemporaryDirectory() as d:
                root = Path(d)
                doc = root / "docs/diagnostics/E0001.md"
                doc.parent.mkdir(parents=True)
                doc.write_text("# E0001: new text\n", encoding="utf-8")
                snap_dir = root / rel_dir
                snap_dir.mkdir(parents=True)
                snap = snap_dir / "case.json"
                snap.write_text(
                    '{"kind":"summary","explanations":{"E0001":"# E0001: old text\\n"}}\n',
                    encoding="utf-8",
                )
                stale_out = io.StringIO()
                with contextlib.redirect_stdout(stale_out):
                    self.assertEqual(check_diag_explanations.main([str(doc)], root=root), 1)
                self.assertIn(
                    f"{rel_dir}/case.json: stale explanation for E0001; run make bless",
                    stale_out.getvalue(),
                )

                snap.write_text(
                    '{"kind":"summary","explanations":{"E0001":"# E0001: new text\\n"}}\n',
                    encoding="utf-8",
                )
                match_out = io.StringIO()
                with contextlib.redirect_stdout(match_out):
                    self.assertEqual(check_diag_explanations.main([str(doc)], root=root), 0)
                self.assertEqual(match_out.getvalue(), "")

        with tempfile.TemporaryDirectory() as d:
            self.assertEqual(
                check_diag_explanations.main(["docs/diagnostics/README.md"], root=Path(d)), 0
            )


class SessionUrl(unittest.TestCase):
    def test_a_session_line_or_url_should_fail_at_its_line(self) -> None:
        for line in (
            "Claude-Session: https://claude.ai/code/session_01ab",
            "See https://claude.ai/code/session_01ab",
        ):
            code, out = run(session_url.main, f"Fix the lexer\n\n{line}\n")
            self.assertEqual(code, 1, line)
            self.assertIn(":3: remove the session line", out)

    def test_a_message_without_one_should_pass(self) -> None:
        text = "Fix the lexer\n\nThe session of a `let` ends at its line.\n# Claude-Session: a comment\n"
        self.assertEqual(run(session_url.main, text), (0, ""))


def run_test_names(
    text: str, path: str = "crates/sisuc/src/f.rs", baseline: str = ""
) -> tuple[int, str]:
    """test_names' exit code and output on one file at `path` holding `text`."""
    with tempfile.TemporaryDirectory() as d:
        full = Path(d, path)
        full.parent.mkdir(parents=True)
        with full.open("w", encoding="utf-8") as f:
            f.write(text)
        old = Path(d, "baseline.txt")
        with old.open("w", encoding="utf-8") as f:
            f.write(baseline.replace("PATH", str(full)))
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = test_names.main([str(full)], old)
    return code, out.getvalue()


GWT = "/// GIVEN a file\n/// WHEN sisu builds it\n/// AND it runs\n/// THEN it prints 1\n"


class TestNames(unittest.TestCase):
    def test_a_name_without_should_should_fail_at_its_fn_line(self) -> None:
        code, out = run_test_names("#[test]\n#[should_panic]\nfn emit_ir() {}\n")
        self.assertEqual(code, 1)
        self.assertIn(":3: test name `emit_ir`", out)

    def test_a_name_with_should_should_pass(self) -> None:
        self.assertEqual(run_test_names("#[test]\nfn ir_should_verify() {}\n"), (0, ""))

    def test_fn_in_an_attribute_should_not_be_the_name(self) -> None:
        text = '#[test]\n#[should_panic(expected = "fn f_should_x")]\nfn emit_ir() {}\n'
        code, out = run_test_names(text)
        self.assertEqual(code, 1)
        self.assertIn(":3: test name `emit_ir`", out)

    def test_a_reused_baseline_name_should_fail_at_its_second_use(self) -> None:
        text = "#[test]\nfn emit_ir() {}\nmod m {\n#[test]\nfn emit_ir() {}\n}\n"
        code, out = run_test_names(text, baseline="PATH::emit_ir\n")
        self.assertEqual(code, 1)
        self.assertIn(":5: test name `emit_ir`", out)

    def test_an_end_to_end_test_should_fail_with_plain_comments(self) -> None:
        text = (
            "// GIVEN a file\n// WHEN sisu builds it\n// THEN it prints 1\n"
            "#[test]\nfn ir_should_verify() {}\n"
        )
        self.assertEqual(run_test_names(text, path="crates/sisuc/tests/cli.rs")[0], 1)

    def test_a_macro_test_should_not_take_the_name_of_the_next_function(self) -> None:
        text = (
            "macro_rules! m {\n    () => {\n        #[test]\n        fn $name() {}\n    };\n}\n"
            "fn setup() {}\n"
        )
        self.assertEqual(run_test_names(text), (0, ""))

    def test_doc_lines_above_a_long_attribute_should_count(self) -> None:
        text = (
            GWT + '#[cfg_attr(\n    any(),\n    ignore = "slow"\n)]\n'
            "#[test]\nfn ir_should_verify() {}\n"
        )
        self.assertEqual(run_test_names(text, path="crates/sisuc/tests/cli.rs"), (0, ""))

    def test_a_name_in_the_baseline_should_pass(self) -> None:
        text = "#[test]\nfn emit_ir() {}\n"
        self.assertEqual(run_test_names(text, baseline="# old\nPATH::emit_ir\n"), (0, ""))

    def test_an_end_to_end_test_should_fail_without_then(self) -> None:
        text = "/// GIVEN a file\n/// WHEN sisu builds it\n#[test]\nfn ir_should_verify() {}\n"
        code, out = run_test_names(text, path="crates/sisuc/tests/cli.rs")
        self.assertEqual(code, 1)
        self.assertIn(":4: end-to-end test `ir_should_verify` needs GIVEN", out)

    def test_an_end_to_end_test_should_fail_when_its_lines_are_out_of_order(self) -> None:
        text = (
            "/// WHEN sisu builds it\n/// GIVEN a file\n/// THEN it prints 1\n"
            "#[test]\nfn ir_should_verify() {}\n"
        )
        self.assertEqual(run_test_names(text, path="crates/sisuc/tests/cli.rs")[0], 1)

    def test_an_end_to_end_test_should_pass_with_given_when_and_then_above_its_attributes(
        self,
    ) -> None:
        text = GWT + "#[test]\n#[ignore]\nfn ir_should_verify() {}\n"
        self.assertEqual(run_test_names(text, path="crates/sisuc/tests/cli.rs"), (0, ""))

    def test_a_unit_test_should_pass_without_given_when_and_then(self) -> None:
        text = "#[test]\nfn ir_should_verify() {}\n"
        self.assertEqual(run_test_names(text, path="crates/sisuc/src/check/tests/u8.rs"), (0, ""))


class PrekConfig(unittest.TestCase):
    @staticmethod
    def hooks() -> dict[str, dict[str, Any]]:
        data = tomllib.loads(
            (Path(__file__).resolve().parent.parent / "prek.toml").read_text(encoding="utf-8")
        )
        return {
            hook["id"]: hook for repo in data["repos"] for hook in repo["hooks"] if "id" in hook
        }

    def test_actionlint_hook_should_match_actions_without_filenames(self) -> None:
        """GIVEN prek.toml WHEN reading actionlint THEN it matches actions with no filenames."""
        hook = self.hooks()["actionlint"]
        self.assertFalse(hook["pass_filenames"])
        self.assertRegex(".github/actions/install-llvm/action.yml", hook["files"])
        self.assertRegex(".github/workflows/ci.yml", hook["files"])

    def test_number_lists_hook_should_match_source_script_and_config(self) -> None:
        """GIVEN prek.toml WHEN reading number-lists THEN it matches source, script, and config."""
        hook = self.hooks()["number-lists"]
        self.assertFalse(hook["pass_filenames"])
        self.assertRegex(hook["entry"], r"number_lists\.py --ratchet \d+ \.$")
        for path in (
            "crates/sisuc/src/check/mod.rs",
            ".agents/skills/audit-sisu/scripts/number_lists.py",
            "prek.toml",
        ):
            with self.subTest(path=path):
                self.assertRegex(path, hook["files"])

    def test_text_limits_hook_should_match_yaml_files(self) -> None:
        """GIVEN prek.toml WHEN reading text-limits THEN its files pattern matches YAML files."""
        pattern = self.hooks()["text-limits"]["files"]
        for path in (
            ".github/workflows/ci.yml",
            ".github/actionlint.yaml",
            "docs/development.md",
            "scripts/text_limits.py",
        ):
            with self.subTest(path=path):
                self.assertRegex(path, pattern)


if __name__ == "__main__":
    unittest.main()
