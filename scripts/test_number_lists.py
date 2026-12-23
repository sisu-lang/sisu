"""Unit tests for audit-sisu's number_lists.py.

Run: python3 -m unittest discover -s scripts -p 'test_*.py'.
"""

import importlib.util
import os
import subprocess
import tempfile
import unittest
import unittest.mock
from contextlib import chdir, redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / ".agents/skills/audit-sisu/scripts/number_lists.py"
ENV = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")} | {
    "GIT_AUTHOR_NAME": "Test",
    "GIT_AUTHOR_EMAIL": "test@example.com",
    "GIT_COMMITTER_NAME": "Test",
    "GIT_COMMITTER_EMAIL": "test@example.com",
    "GIT_CONFIG_GLOBAL": os.devnull,
    "GIT_CONFIG_NOSYSTEM": "1",
    "LC_ALL": "C",
}
SPEC = importlib.util.spec_from_file_location("number_lists", SCRIPT)
assert SPEC is not None
assert SPEC.loader is not None
number_lists = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(number_lists)


def write_file(root: Path, rel: str, text: str) -> None:
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def run_main(*args: str) -> tuple[int, str, str]:
    stdout = StringIO()
    stderr = StringIO()
    with redirect_stdout(stdout), redirect_stderr(stderr):
        code = number_lists.main(list(args))
    return code, stdout.getvalue(), stderr.getvalue()


class NumberLists(unittest.TestCase):
    def test_a_list_over_several_lines_should_count_once_at_its_first_line(self) -> None:
        text = "const SEEDS: &[u8] = &[\n1,\n];\nfn f() {\n    Type::I64\n    | Type::U8 => 1,\n}\n"
        self.assertEqual(list(number_lists.lists(text)), [(5, "Type::I64 | Type::U8")])

    def test_a_list_of_every_leaf_kind_should_not_count(self) -> None:
        text = "Type::I64 | Type::U8 | Type::F64 | Type::Unit => true,\n"
        self.assertEqual(list(number_lists.lists(text)), [])

    def test_a_list_in_a_comment_or_a_test_module_should_not_count(self) -> None:
        text = "// Type::I64 | Type::U8\n#[cfg(test)]\nmod tests {\n    Type::I64 | Type::F64\n}\n"
        self.assertEqual(list(number_lists.lists(text)), [])

    def test_a_list_with_one_number_type_should_not_count(self) -> None:
        text = "Type::I64 | Type::Bool => true,\n"
        self.assertEqual(list(number_lists.lists(text)), [])

    def test_ratchet_should_pass_at_exact_cap(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_file(root, "crates/sisuc/src/a.rs", "fn f() { Type::I64 | Type::U8 }\n")
            code, out, err = run_main("--ratchet", "1", str(root))
        self.assertEqual((code, out, err), (0, "", ""))

    def test_ratchet_should_fail_above_cap_with_repo_relative_paths(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_file(root, "crates/sisuc/src/a.rs", "fn f() { Type::I64 | Type::U8 }\n")
            write_file(
                root, "crates/sisuc/src/sub/b.rs", "fn g() { TypeKind::I64 | TypeKind::F64 }\n"
            )
            code, out, err = run_main("--ratchet", "1", str(root))
        self.assertEqual(code, 1)
        self.assertEqual(err, "")
        self.assertEqual(
            out.splitlines()[:2],
            [
                "crates/sisuc/src/a.rs:1: Type::I64 | Type::U8",
                "crates/sisuc/src/sub/b.rs:1: TypeKind::I64 | TypeKind::F64",
            ],
        )
        self.assertIn("prek.toml", out)
        self.assertNotIn("Lower the cap", out)
        self.assertNotIn("docs/register.md", out)

    def test_ratchet_should_fail_below_cap_and_name_prek_toml(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_file(root, "crates/sisuc/src/a.rs", "fn f() { Type::I64 | Type::U8 }\n")
            code, out, err = run_main("--ratchet", "2", str(root))
        self.assertEqual(code, 1)
        self.assertEqual(err, "")
        self.assertIn("1", out)
        self.assertIn("2", out)
        self.assertIn("Lower the cap", out)
        self.assertIn("prek.toml", out)

    def test_ratchet_should_exclude_top_level_and_nested_test_files(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_file(root, "crates/sisuc/src/a.rs", "fn f() { Type::I64 | Type::U8 }\n")
            write_file(root, "crates/sisuc/src/tests/a.rs", "fn f() { Type::I64 | Type::U8 }\n")
            write_file(
                root, "crates/sisuc/src/check/tests/b.rs", "fn f() { Type::I64 | Type::U8 }\n"
            )
            write_file(
                root, "crates/sisuc/src/check/foo_tests.rs", "fn f() { Type::I64 | Type::U8 }\n"
            )
            code, out, err = run_main("--ratchet", "1", str(root))
        self.assertEqual((code, out, err), (0, "", ""))

    def test_ratchet_should_fail_when_src_dir_is_missing_or_cap_is_invalid(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            code, out, err = run_main("--ratchet", "0", str(root))
            self.assertEqual(code, 1)
            self.assertEqual(out, "")
            self.assertIn("source directory not found", err)

            write_file(root, "crates/sisuc/src/a.rs", "fn f() {}\n")
            code, out, err = run_main("--ratchet", "abc", str(root))
            self.assertEqual(code, 1)
            self.assertEqual(out, "")
            self.assertIn("non-negative integer", err)

            code, out, err = run_main("--ratchet", "-1", str(root))
            self.assertEqual(code, 1)
            self.assertEqual(out, "")
            self.assertIn("non-negative integer", err)

    def test_ratchet_should_default_repo_to_current_directory(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_file(root, "crates/sisuc/src/a.rs", "fn f() { Type::I64 | Type::U8 }\n")
            with chdir(root):
                code, out, err = run_main("--ratchet", "1")
        self.assertEqual((code, out, err), (0, "", ""))

    def test_main_should_print_usage_on_invalid_arguments(self) -> None:
        code, out, err = run_main("--ratchet")
        self.assertEqual(code, 1)
        self.assertEqual(out, "")
        self.assertIn("Usage:", err)

    def test_rev_mode_should_print_matches_and_total(self) -> None:
        with (
            tempfile.TemporaryDirectory() as tmp,
            unittest.mock.patch.dict(os.environ, ENV, clear=True),
        ):
            root = Path(tmp)
            write_file(root, "crates/sisuc/src/a.rs", "fn f() { Type::I64 | Type::U8 }\n")
            write_file(root, "crates/sisuc/src/tests/b.rs", "fn g() { Type::I64 | Type::F64 }\n")
            subprocess.run(["git", "-C", str(root), "init"], check=True, capture_output=True)
            subprocess.run(["git", "-C", str(root), "add", "."], check=True, capture_output=True)
            subprocess.run(
                ["git", "-C", str(root), "commit", "-m", "init"], check=True, capture_output=True
            )
            code, out, err = run_main(str(root), "HEAD")
        self.assertEqual(code, 0)
        self.assertEqual(err, "")
        self.assertEqual(out, "crates/sisuc/src/a.rs:1: Type::I64 | Type::U8\nTOTAL 1\n")


if __name__ == "__main__":
    unittest.main()
