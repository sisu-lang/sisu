"""Unit tests for solve-issues' ledger.py: python3 -m unittest discover -s scripts -p 'test_*.py'."""

import importlib.util
import os
import shutil
import subprocess
import tempfile
import unittest
import unittest.mock
from contextlib import chdir, redirect_stderr, redirect_stdout
from datetime import UTC, datetime
from io import StringIO
from pathlib import Path
from typing import override

SCRIPT = Path(__file__).resolve().parents[1] / ".agents/skills/solve-issues/scripts/ledger.py"
# A pre-commit hook runs these tests with GIT_DIR and its kin set to the outer repository.
ENV = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")} | {
    "GIT_AUTHOR_NAME": "Test",
    "GIT_AUTHOR_EMAIL": "test@example.com",
    "GIT_COMMITTER_NAME": "Test",
    "GIT_COMMITTER_EMAIL": "test@example.com",
    "GIT_CONFIG_GLOBAL": os.devnull,
    "GIT_CONFIG_NOSYSTEM": "1",
    "LC_ALL": "C",
}
spec = importlib.util.spec_from_file_location("ledger", SCRIPT)
# pyrefly: ignore[bad-argument-type]  the script is in the repository, so the spec is found
ledger = importlib.util.module_from_spec(spec)
# pyrefly: ignore[missing-attribute]  as above, and a file spec has a loader
spec.loader.exec_module(ledger)

NOW = datetime(2026, 11, 3, 14, 5, tzinfo=UTC)
LEDGER = """# Batch b

## After the merge

- old: repro.

## Events

- 2026-11-02 10:00 started.
"""


class Add(unittest.TestCase):
    def test_event_should_go_at_the_end_of_events(self) -> None:
        out = ledger.add(LEDGER, "event", "merged #1.", NOW)
        self.assertTrue(
            out.endswith("- 2026-11-02 10:00 started.\n- 2026-11-03 14:05 merged #1.\n")
        )

    def test_after_merge_should_go_after_the_last_line_of_its_section(self) -> None:
        out = ledger.add(LEDGER, "after-merge", "new: repro.", NOW)
        self.assertIn("- old: repro.\n- new: repro.\n\n## Events", out)

    def test_after_merge_should_fill_an_empty_section(self) -> None:
        out = ledger.add("## After the merge\n\n## Events\n", "after-merge", "x.", NOW)
        self.assertEqual(out, "## After the merge\n- x.\n\n## Events\n")

    def test_a_missing_section_should_be_an_error(self) -> None:
        with self.assertRaises(ValueError):
            ledger.add("# Batch b\n", "event", "x.", NOW)

    def test_an_unknown_kind_should_be_an_error(self) -> None:
        with self.assertRaises(ValueError):
            ledger.add(LEDGER, "note", "x.", NOW)


GROUPS = """## Groups

| Group | Issues | State |
| --- | --- | --- |
| G1 | #1 | task review |
| G2 | #2 | waiting |

## Events
"""


class SetGroup(unittest.TestCase):
    def test_set_group_should_change_only_the_state_of_its_row(self) -> None:
        out = ledger.set_group(GROUPS, "G1", "PR #9 open")
        self.assertIn("| G1 | #1 | PR #9 open |\n| G2 | #2 | waiting |\n", out)

    def test_set_group_should_match_the_whole_group_cell(self) -> None:
        with self.assertRaises(ValueError):
            ledger.set_group(GROUPS, "G", "x")

    def test_the_header_and_the_delimiter_should_not_match_a_group(self) -> None:
        for group in ("Group", "---"):
            with self.subTest(group=group), self.assertRaises(ValueError):
                ledger.set_group(GROUPS, group, "x")

    def test_a_line_after_the_table_should_not_match_a_group(self) -> None:
        text = GROUPS.replace("\n\n## Events", "\nNote for | G3 | see #3\n\n## Events")
        with self.assertRaises(ValueError):
            ledger.set_group(text, "G3", "x")

    def test_a_row_with_no_last_bar_should_get_its_state_in_the_last_cell(self) -> None:
        text = GROUPS.replace("| G2 | #2 | waiting |", "| G2 | #2 | waiting")
        self.assertIn("| G2 | #2 | done |\n", ledger.set_group(text, "G2", "done"))

    def test_a_groups_section_with_no_table_should_not_read_the_next_section(self) -> None:
        text = "## Groups\n\nNone yet.\n\n## Other\n\n| A | B |\n| --- | --- |\n| G1 | x |\n"
        with self.assertRaises(ValueError):
            ledger.set_group(text, "G1", "done")

    def test_a_row_with_fewer_cells_than_the_header_should_be_an_error(self) -> None:
        text = GROUPS.replace("| G2 | #2 | waiting |", "| G2 | #2 |")
        with self.assertRaises(ValueError):
            ledger.set_group(text, "G2", "done")

    def test_a_state_with_a_bar_should_be_an_error(self) -> None:
        with self.assertRaises(ValueError):
            ledger.set_group(GROUPS, "G1", "a | b")

    def test_a_state_with_a_line_break_should_be_an_error(self) -> None:
        with self.assertRaises(ValueError):
            ledger.set_group(GROUPS, "G1", "a\nb")

    def test_a_state_with_any_break_of_splitlines_should_be_an_error(self) -> None:
        for state in ("a\rb", "a\u2028b"):
            with self.subTest(state=state), self.assertRaises(ValueError):
                ledger.set_group(GROUPS, "G1", state)

    def test_a_group_line_with_no_state_should_print_the_usage(self) -> None:
        with tempfile.TemporaryDirectory() as d, redirect_stderr(StringIO()) as err:
            path = Path(d) / "progress.md"
            path.write_text(GROUPS, encoding="utf-8")
            self.assertEqual(ledger.main([str(path), "group", "G2"]), 2)
            self.assertEqual(path.read_text(encoding="utf-8"), GROUPS)
        self.assertIn("group <group>", err.getvalue())

    def test_main_should_write_the_new_state_to_the_file(self) -> None:
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "progress.md"
            path.write_text(GROUPS, encoding="utf-8")
            self.assertEqual(ledger.main([str(path), "group", "G2", "final review"]), 0)
            self.assertIn("| G2 | #2 | final review |", path.read_text(encoding="utf-8"))

    def test_subcommand_first_order_should_edit_the_ledger(self) -> None:
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "progress.md"
            path.write_text(LEDGER + "\n" + GROUPS, encoding="utf-8")
            self.assertEqual(ledger.main(["event", str(path), "pushed branch"]), 0)
            self.assertEqual(ledger.main(["after-merge", str(path), "deferred item"]), 0)
            self.assertEqual(ledger.main(["group", str(path), "G1", "done"]), 0)
            text = path.read_text(encoding="utf-8")
        self.assertIn("pushed branch\n", text)
        self.assertIn("- deferred item\n", text)
        self.assertIn("| G1 | #1 | done |", text)

    def test_a_missing_ledger_file_should_return_exit_2_with_an_error(self) -> None:
        with tempfile.TemporaryDirectory() as d, redirect_stderr(StringIO()) as err:
            missing = Path(d) / "missing.md"
            self.assertEqual(ledger.main(["event", str(missing), "note"]), 2)
        self.assertIn("ledger.py:", err.getvalue())

    def test_an_event_on_a_read_only_ledger_should_return_exit_2(self) -> None:
        with tempfile.TemporaryDirectory() as d, redirect_stderr(StringIO()) as err:
            path = ledger.init_batch(Path(d), "issues-x", NOW)
            path.chmod(0o444)
            try:
                self.assertEqual(ledger.main([str(path), "event", "started"]), 2)
            finally:
                path.chmod(0o644)
        self.assertIn("ledger.py:", err.getvalue())


class InitBatch(unittest.TestCase):
    def test_init_should_reserve_unique_folders_and_write_skeleton(self) -> None:
        with tempfile.TemporaryDirectory() as d:
            scratch = Path(d)
            first = ledger.init_batch(scratch, "issues-2026-11-26", NOW)
            second = ledger.init_batch(scratch, "issues-2026-11-26", NOW)
            self.assertEqual(first, scratch / "issues-2026-11-26" / "progress.md")
            self.assertEqual(second, scratch / "issues-2026-11-26b" / "progress.md")
            text = second.read_text(encoding="utf-8")
            self.assertIn("# Batch issues-2026-11-26b", text)
            self.assertIn("## Groups", text)
            self.assertIn("## Events", text)
            self.assertEqual(ledger.main([str(second), "event", "started"]), 0)

    def test_init_with_invalid_prefix_should_fail(self) -> None:
        with tempfile.TemporaryDirectory() as d:
            for prefix in ("bad/prefix", " ", "\t", ".."):
                with self.subTest(prefix=prefix), redirect_stderr(StringIO()) as err:
                    self.assertEqual(ledger.main(["init", d, prefix]), 2)
                self.assertIn("invalid batch prefix", err.getvalue())

    def test_init_on_an_existing_file_should_return_exit_2(self) -> None:
        with tempfile.TemporaryDirectory() as d, redirect_stderr(StringIO()) as err:
            blocker = Path(d) / "not-a-dir"
            blocker.write_text("x", encoding="utf-8")
            self.assertEqual(ledger.main(["init", str(blocker), "issues-2026-11-26"]), 2)
        self.assertIn("ledger.py:", err.getvalue())

    def test_init_template_should_match_ledger_md_headings_and_tables(self) -> None:
        doc = (SCRIPT.parents[1] / "ledger.md").read_text(encoding="utf-8")
        doc_lines = [
            line for line in doc.splitlines() if line.startswith(("## ", "| Group |", "| Issue |"))
        ]
        tpl_lines = [
            line
            for line in ledger.TEMPLATE.splitlines()
            if line.startswith(("## ", "| Group |", "| Issue |"))
        ]
        self.assertEqual(tpl_lines, doc_lines)
        self.assertIn("Started {date} on origin/main <sha>. Build:", ledger.TEMPLATE)

    def test_main_init_should_print_the_created_path(self) -> None:
        with tempfile.TemporaryDirectory() as d:
            out = StringIO()
            with unittest.mock.patch("sys.stdout", out):
                code = ledger.main(["init", d, "issues-2026-11-26"])
            self.assertEqual(code, 0)
            created = Path(out.getvalue().strip())
            self.assertTrue(created.is_file())


class PatchCommands(unittest.TestCase):
    @override
    def setUp(self) -> None:
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        self.repo = self.root / "repo"
        self.repo.mkdir()
        self.patches = self.root / "patches"
        self.patches.mkdir()
        (self.repo / ".gitignore").write_text("ignored.txt\n", encoding="utf-8")
        (self.repo / "tracked.txt").write_text("v0\n", encoding="utf-8")
        (self.repo / "drop.txt").write_text("gone\n", encoding="utf-8")
        self.git("init", "-q", "-b", "main")
        self.git("add", ".")
        self.git("commit", "-q", "-m", "base")
        self.base = self.git("rev-parse", "HEAD").strip()

    def git(self, *args: str) -> str:
        done = subprocess.run(
            ["git", "-C", str(self.repo), *args],
            check=True,
            capture_output=True,
            text=True,
            env=ENV,
        )
        return done.stdout

    def test_save_patch_should_include_tracked_deletions_and_untracked_files(self) -> None:
        (self.repo / "tracked.txt").write_text("v1\n", encoding="utf-8")
        (self.repo / "drop.txt").unlink()
        (self.repo / "sub").mkdir()
        (self.repo / "sub" / "added.txt").write_text("new\n", encoding="utf-8")
        (self.repo / "ignored.txt").write_text("skip\n", encoding="utf-8")
        patch = self.patches / "commit-1.patch"
        with unittest.mock.patch.dict(os.environ, ENV, clear=True):
            self.assertEqual(ledger.main(["save-patch", str(self.repo), str(patch)]), 0)
        text = patch.read_text(encoding="utf-8")
        self.assertIn("tracked.txt", text)
        self.assertIn("drop.txt", text)
        self.assertIn("sub/added.txt", text)
        self.assertNotIn("ignored.txt", text)

    def test_save_patch_should_fail_when_worktree_has_no_changes(self) -> None:
        patch = self.patches / "empty.patch"
        with (
            unittest.mock.patch.dict(os.environ, ENV, clear=True),
            redirect_stderr(StringIO()) as err,
        ):
            self.assertEqual(ledger.main(["save-patch", str(self.repo), str(patch)]), 2)
        self.assertIn("no uncommitted changes", err.getvalue())
        self.assertFalse(patch.exists())

    def test_apply_patches_should_commit_cumulative_patches_in_order(self) -> None:
        (self.repo / "tracked.txt").write_text("v1\n", encoding="utf-8")
        (self.repo / "temp.txt").write_text("t1\n", encoding="utf-8")
        patch1 = self.patches / "commit-1.patch"
        msg1 = self.patches / "commit-1.txt"
        msg1.write_text("Add test file\n", encoding="utf-8")
        with unittest.mock.patch.dict(os.environ, ENV, clear=True):
            self.assertEqual(ledger.main(["save-patch", str(self.repo), str(patch1)]), 0)

        (self.repo / "tracked.txt").write_text("v2\n", encoding="utf-8")
        (self.repo / "temp.txt").unlink()
        (self.repo / "drop.txt").unlink()
        (self.repo / "final.txt").write_text("done\n", encoding="utf-8")
        patch2 = self.patches / "commit-2.patch"
        msg2 = self.patches / "commit-2.txt"
        msg2.write_text("Apply final fix\n", encoding="utf-8")
        with unittest.mock.patch.dict(os.environ, ENV, clear=True):
            self.assertEqual(ledger.main(["save-patch", str(self.repo), str(patch2)]), 0)

        out = StringIO()
        with (
            unittest.mock.patch.dict(os.environ, ENV, clear=True),
            unittest.mock.patch("sys.stdout", out),
        ):
            code = ledger.main(
                ["apply-patches", str(self.repo), str(patch1), str(msg1), str(patch2), str(msg2)]
            )
        self.assertEqual(code, 0)
        printed = out.getvalue()
        self.assertIn("Apply final fix", printed)
        self.assertIn("Add test file", printed)
        self.assertEqual(self.git("status", "--short"), "")
        subjects = self.git("log", "--format=%s", f"{self.base}..HEAD").splitlines()
        self.assertEqual(subjects, ["Apply final fix", "Add test file"])
        self.assertEqual(self.git("show", "HEAD~1:tracked.txt"), "v1\n")
        self.assertEqual(self.git("show", "HEAD~1:temp.txt"), "t1\n")
        self.assertEqual(self.git("show", "HEAD:tracked.txt"), "v2\n")
        self.assertEqual(self.git("show", "HEAD:final.txt"), "done\n")
        self.assertNotIn("temp.txt", self.git("ls-tree", "-r", "--name-only", "HEAD").splitlines())
        self.assertNotIn("drop.txt", self.git("ls-tree", "-r", "--name-only", "HEAD").splitlines())

    def test_apply_patches_should_fail_when_last_patch_differs_from_worktree(self) -> None:
        (self.repo / "tracked.txt").write_text("v1\n", encoding="utf-8")
        patch1 = self.patches / "commit-1.patch"
        msg1 = self.patches / "commit-1.txt"
        msg1.write_text("Commit 1\n", encoding="utf-8")
        with unittest.mock.patch.dict(os.environ, ENV, clear=True):
            self.assertEqual(ledger.main(["save-patch", str(self.repo), str(patch1)]), 0)

        (self.repo / "tracked.txt").write_text("v2\n", encoding="utf-8")
        with (
            unittest.mock.patch.dict(os.environ, ENV, clear=True),
            redirect_stderr(StringIO()) as err,
        ):
            code = ledger.main(["apply-patches", str(self.repo), str(patch1), str(msg1)])
        self.assertEqual(code, 2)
        self.assertIn("does not match", err.getvalue())
        self.assertEqual(self.git("rev-parse", "HEAD").strip(), self.base)

    def test_apply_patches_should_fail_on_empty_message(self) -> None:
        (self.repo / "tracked.txt").write_text("v1\n", encoding="utf-8")
        patch1 = self.patches / "commit-1.patch"
        empty_msg = self.patches / "empty.txt"
        empty_msg.write_text("   \n", encoding="utf-8")
        with unittest.mock.patch.dict(os.environ, ENV, clear=True):
            self.assertEqual(ledger.main(["save-patch", str(self.repo), str(patch1)]), 0)
        with (
            unittest.mock.patch.dict(os.environ, ENV, clear=True),
            redirect_stderr(StringIO()) as err,
        ):
            code = ledger.main(["apply-patches", str(self.repo), str(patch1), str(empty_msg)])
        self.assertEqual(code, 2)
        self.assertIn("message file is empty", err.getvalue())

    def test_apply_patches_should_fail_on_bad_args(self) -> None:
        with redirect_stderr(StringIO()) as err:
            self.assertEqual(ledger.main(["apply-patches", str(self.repo), "only-one"]), 2)
        self.assertIn("apply-patches <worktree>", err.getvalue())

    def test_save_patch_and_apply_patches_should_round_trip_binary_files(self) -> None:
        tracked_bin = self.repo / "tracked.bin"
        tracked_bin.write_bytes(b"\x00\x01\x02\xff")
        self.git("add", "tracked.bin")
        self.git("commit", "-q", "-m", "add binary")

        tracked_bin.write_bytes(b"\x00\x01\x03\xfe")
        new_bin = self.repo / "new.bin"
        new_bin.write_bytes(b"\x89PNG\r\n\x1a\n\x00\x00")
        patch = self.patches / "bin.patch"
        msg = self.patches / "bin.txt"
        msg.write_text("Update binary files\n", encoding="utf-8")

        with (
            unittest.mock.patch.dict(os.environ, ENV, clear=True),
            redirect_stdout(StringIO()),
        ):
            self.assertEqual(ledger.main(["save-patch", str(self.repo), str(patch)]), 0)
            self.assertEqual(
                ledger.main(["apply-patches", str(self.repo), str(patch), str(msg)]), 0
            )
        for name, want in (
            ("tracked.bin", b"\x00\x01\x03\xfe"),
            ("new.bin", b"\x89PNG\r\n\x1a\n\x00\x00"),
        ):
            blob = subprocess.run(
                ["git", "-C", str(self.repo), "show", f"HEAD:{name}"],
                check=True,
                capture_output=True,
                env=ENV,
            ).stdout
            self.assertEqual(blob, want)

    def test_save_patch_and_apply_patches_should_ignore_user_diff_config(self) -> None:
        self.git("config", "diff.noprefix", "true")
        self.git("config", "diff.mnemonicPrefix", "true")
        self.git("config", "color.diff", "always")
        self.git("config", "diff.external", "true")
        (self.repo / "tracked.txt").write_text("v1\n", encoding="utf-8")
        (self.repo / "new.txt").write_text("added\n", encoding="utf-8")
        patch = self.patches / "cfg.patch"
        msg = self.patches / "cfg.txt"
        msg.write_text("Apply with diff config\n", encoding="utf-8")

        with unittest.mock.patch.dict(os.environ, ENV, clear=True):
            self.assertEqual(ledger.main(["save-patch", str(self.repo), str(patch)]), 0)
        text = patch.read_text(encoding="utf-8")
        self.assertIn("diff --git a/tracked.txt b/tracked.txt", text)
        self.assertIn("diff --git a/new.txt b/new.txt", text)
        self.assertNotIn("\x1b[", text)
        with (
            unittest.mock.patch.dict(os.environ, ENV, clear=True),
            redirect_stdout(StringIO()),
        ):
            self.assertEqual(
                ledger.main(["apply-patches", str(self.repo), str(patch), str(msg)]), 0
            )
        self.assertEqual(self.git("show", "HEAD:tracked.txt"), "v1\n")
        self.assertEqual(self.git("show", "HEAD:new.txt"), "added\n")

    def test_apply_patches_should_preserve_worktree_when_earlier_patch_fails_dry_run(self) -> None:
        (self.repo / "tracked.txt").write_text("v1\n", encoding="utf-8")
        (self.repo / "untracked.txt").write_text("keep me\n", encoding="utf-8")
        bad_patch = self.patches / "commit-1.patch"
        bad_patch.write_text(
            "diff --git a/tracked.txt b/tracked.txt\n"
            "--- a/tracked.txt\n"
            "+++ b/tracked.txt\n"
            "@@ -1 +1 @@\n"
            "-wrong\n"
            "+v1\n",
            encoding="utf-8",
        )
        msg1 = self.patches / "commit-1.txt"
        msg1.write_text("Bad patch\n", encoding="utf-8")
        good_patch = self.patches / "commit-2.patch"
        msg2 = self.patches / "commit-2.txt"
        msg2.write_text("Final patch\n", encoding="utf-8")

        with unittest.mock.patch.dict(os.environ, ENV, clear=True):
            self.assertEqual(ledger.main(["save-patch", str(self.repo), str(good_patch)]), 0)
        with (
            unittest.mock.patch.dict(os.environ, ENV, clear=True),
            redirect_stderr(StringIO()) as err,
        ):
            code = ledger.main(
                [
                    "apply-patches",
                    str(self.repo),
                    str(bad_patch),
                    str(msg1),
                    str(good_patch),
                    str(msg2),
                ]
            )
        self.assertEqual(code, 2)
        self.assertIn("failed", err.getvalue())
        self.assertEqual(self.git("rev-parse", "HEAD").strip(), self.base)
        self.assertEqual((self.repo / "tracked.txt").read_text(encoding="utf-8"), "v1\n")
        self.assertEqual((self.repo / "untracked.txt").read_text(encoding="utf-8"), "keep me\n")

    def test_run_git_should_include_stdout_when_stderr_is_empty(self) -> None:
        with (
            unittest.mock.patch.dict(os.environ, ENV, clear=True),
            self.assertRaises(ValueError) as ctx,
        ):
            ledger.run_git(self.repo, ("commit", "-m", "empty"))
        self.assertIn("nothing to commit", str(ctx.exception))

    def test_apply_patches_should_accept_relative_patch_and_message_paths(self) -> None:
        (self.repo / "tracked.txt").write_text("v1\n", encoding="utf-8")
        patch = self.patches / "rel.patch"
        msg = self.patches / "rel.txt"
        msg.write_text("Relative commit\n", encoding="utf-8")

        with unittest.mock.patch.dict(os.environ, ENV, clear=True):
            self.assertEqual(ledger.main(["save-patch", str(self.repo), str(patch)]), 0)
        with (
            unittest.mock.patch.dict(os.environ, ENV, clear=True),
            chdir(self.patches),
            redirect_stdout(StringIO()),
        ):
            code = ledger.main(["apply-patches", str(self.repo), "rel.patch", "rel.txt"])
        self.assertEqual(code, 0)
        self.assertEqual(self.git("show", "HEAD:tracked.txt"), "v1\n")

    def test_apply_patches_should_fail_when_worktree_is_dirty_after_commit(self) -> None:
        (self.repo / "tracked.txt").write_text("v1\n", encoding="utf-8")
        patch = self.patches / "hook.patch"
        msg = self.patches / "hook.txt"
        msg.write_text("Commit with hook\n", encoding="utf-8")
        hook = self.repo / ".git" / "hooks" / "post-commit"
        hook.write_text("#!/bin/sh\necho dirty > dirty.txt\n", encoding="utf-8")
        hook.chmod(0o755)

        with unittest.mock.patch.dict(os.environ, ENV, clear=True):
            self.assertEqual(ledger.main(["save-patch", str(self.repo), str(patch)]), 0)
        with (
            unittest.mock.patch.dict(os.environ, ENV, clear=True),
            redirect_stderr(StringIO()) as err,
        ):
            code = ledger.main(["apply-patches", str(self.repo), str(patch), str(msg)])
        self.assertEqual(code, 2)
        self.assertIn("worktree is not clean", err.getvalue())

    def test_save_patch_and_apply_patches_should_ignore_textconv_and_context_config(self) -> None:
        (self.repo / "tracked.txt").write_text("a\nb\nc\nd\ne\n", encoding="utf-8")
        self.git("add", "tracked.txt")
        self.git("commit", "-q", "-m", "five lines")
        info_dir = self.repo / ".git" / "info"
        info_dir.mkdir(parents=True, exist_ok=True)
        (info_dir / "attributes").write_text("*.txt diff=custom\n", encoding="utf-8")
        self.git("config", "diff.custom.textconv", "sh -c 'echo CORRUPTED'")
        self.git("config", "diff.context", "0")

        (self.repo / "tracked.txt").write_text("a\nb\nc2\nd\ne\n", encoding="utf-8")
        patch = self.patches / "textconv.patch"
        msg = self.patches / "textconv.txt"
        msg.write_text("Ignore textconv and context\n", encoding="utf-8")

        with unittest.mock.patch.dict(os.environ, ENV, clear=True):
            self.assertEqual(ledger.main(["save-patch", str(self.repo), str(patch)]), 0)
        text = patch.read_text(encoding="utf-8")
        self.assertNotIn("CORRUPTED", text)
        self.assertIn("@@ -1,5 +1,5 @@", text)
        with (
            unittest.mock.patch.dict(os.environ, ENV, clear=True),
            redirect_stdout(StringIO()),
        ):
            self.assertEqual(
                ledger.main(["apply-patches", str(self.repo), str(patch), str(msg)]), 0
            )
        self.assertEqual(self.git("show", "HEAD:tracked.txt"), "a\nb\nc2\nd\ne\n")

    def test_apply_patches_should_preserve_newly_ignored_files(self) -> None:
        (self.repo / ".gitignore").write_text("ignored.txt\nlocal.txt\n", encoding="utf-8")
        (self.repo / "local.txt").write_text("keep", encoding="utf-8")
        (self.repo / "newdir").mkdir()
        (self.repo / "newdir" / "added.txt").write_text("new\n", encoding="utf-8")
        patch = self.patches / "ignore.patch"
        msg = self.patches / "ignore.txt"
        msg.write_text("Ignore local file\n", encoding="utf-8")

        with (
            unittest.mock.patch.dict(os.environ, ENV, clear=True),
            redirect_stdout(StringIO()),
        ):
            self.assertEqual(ledger.main(["save-patch", str(self.repo), str(patch)]), 0)
            self.assertEqual(
                ledger.main(["apply-patches", str(self.repo), str(patch), str(msg)]), 0
            )
        self.assertEqual((self.repo / "local.txt").read_text(encoding="utf-8"), "keep")
        self.assertIn("local.txt", self.git("show", "HEAD:.gitignore"))
        self.assertNotIn("local.txt", self.git("ls-tree", "-r", "--name-only", "HEAD").splitlines())

    def test_apply_patches_should_stop_before_next_commit_when_hook_leaves_untracked_file(
        self,
    ) -> None:
        (self.repo / "tracked.txt").write_text("v1\n", encoding="utf-8")
        patch1 = self.patches / "p1.patch"
        msg1 = self.patches / "p1.txt"
        msg1.write_text("Commit 1\n", encoding="utf-8")
        with unittest.mock.patch.dict(os.environ, ENV, clear=True):
            self.assertEqual(ledger.main(["save-patch", str(self.repo), str(patch1)]), 0)

        (self.repo / "tracked.txt").write_text("v2\n", encoding="utf-8")
        patch2 = self.patches / "p2.patch"
        msg2 = self.patches / "p2.txt"
        msg2.write_text("Commit 2\n", encoding="utf-8")
        with unittest.mock.patch.dict(os.environ, ENV, clear=True):
            self.assertEqual(ledger.main(["save-patch", str(self.repo), str(patch2)]), 0)

        self.git("config", "status.showUntrackedFiles", "no")
        hook = self.repo / ".git" / "hooks" / "post-commit"
        hook.write_text(
            '#!/bin/sh\nif [ "$(git log -1 --format=%s)" = "Commit 1" ]; then\n'
            "  echo created > hook.txt\nfi\n",
            encoding="utf-8",
        )
        hook.chmod(0o755)

        with (
            unittest.mock.patch.dict(os.environ, ENV, clear=True),
            redirect_stderr(StringIO()) as err,
        ):
            code = ledger.main(
                ["apply-patches", str(self.repo), str(patch1), str(msg1), str(patch2), str(msg2)]
            )
        self.assertEqual(code, 2)
        self.assertIn("worktree is not clean", err.getvalue())
        self.assertIn("hook.txt", err.getvalue())
        self.assertEqual(
            self.git("log", "--format=%s", f"{self.base}..HEAD").splitlines(), ["Commit 1"]
        )
        self.assertEqual((self.repo / "hook.txt").read_text(encoding="utf-8"), "created\n")

    def test_patch_commands_should_reject_subdirectory_paths(self) -> None:
        sub = self.repo / "sub"
        sub.mkdir()
        (self.repo / "tracked.txt").write_text("v1\n", encoding="utf-8")
        patch = self.patches / "root.patch"
        msg = self.patches / "root.txt"
        msg.write_text("Root commit\n", encoding="utf-8")
        with unittest.mock.patch.dict(os.environ, ENV, clear=True):
            self.assertEqual(ledger.main(["save-patch", str(self.repo), str(patch)]), 0)

        sub_patch = self.patches / "sub.patch"
        with (
            unittest.mock.patch.dict(os.environ, ENV, clear=True),
            redirect_stderr(StringIO()) as err,
        ):
            self.assertEqual(ledger.main(["save-patch", str(sub), str(sub_patch)]), 2)
        self.assertIn("subdirectory", err.getvalue())
        self.assertFalse(sub_patch.exists())
        self.assertEqual((self.repo / "tracked.txt").read_text(encoding="utf-8"), "v1\n")

        with (
            unittest.mock.patch.dict(os.environ, ENV, clear=True),
            redirect_stderr(StringIO()) as err,
        ):
            self.assertEqual(ledger.main(["apply-patches", str(sub), str(patch), str(msg)]), 2)
        self.assertIn("subdirectory", err.getvalue())
        self.assertEqual(self.git("rev-parse", "HEAD").strip(), self.base)
        self.assertEqual((self.repo / "tracked.txt").read_text(encoding="utf-8"), "v1\n")

    def test_apply_patches_should_reject_and_preserve_staged_changes(self) -> None:
        (self.repo / "tracked.txt").write_text("v1\n", encoding="utf-8")
        patch = self.patches / "staged.patch"
        msg = self.patches / "staged.txt"
        msg.write_text("Apply patch\n", encoding="utf-8")
        with unittest.mock.patch.dict(os.environ, ENV, clear=True):
            self.assertEqual(ledger.main(["save-patch", str(self.repo), str(patch)]), 0)

        # Stage a change in the index while keeping its worktree file at HEAD.
        (self.repo / "drop.txt").write_text("staged\n", encoding="utf-8")
        self.git("add", "drop.txt")
        (self.repo / "drop.txt").write_text("gone\n", encoding="utf-8")

        with (
            unittest.mock.patch.dict(os.environ, ENV, clear=True),
            redirect_stderr(StringIO()) as err,
        ):
            code = ledger.main(["apply-patches", str(self.repo), str(patch), str(msg)])
        self.assertEqual(code, 2)
        self.assertIn("staged changes", err.getvalue())
        self.assertEqual(self.git("rev-parse", "HEAD").strip(), self.base)
        self.assertEqual(self.git("show", ":drop.txt"), "staged\n")

    def test_apply_patches_should_preserve_trailing_spaces_when_whitespace_fix_is_enabled(
        self,
    ) -> None:
        self.git("config", "apply.whitespace", "fix")
        (self.repo / "tracked.txt").write_text("line with spaces  \n", encoding="utf-8")
        patch = self.patches / "ws.patch"
        msg = self.patches / "ws.txt"
        msg.write_text("Preserve trailing spaces\n", encoding="utf-8")

        with (
            unittest.mock.patch.dict(os.environ, ENV, clear=True),
            redirect_stdout(StringIO()),
        ):
            self.assertEqual(ledger.main(["save-patch", str(self.repo), str(patch)]), 0)
            self.assertEqual(
                ledger.main(["apply-patches", str(self.repo), str(patch), str(msg)]), 0
            )
        self.assertEqual(self.git("show", "HEAD:tracked.txt"), "line with spaces  \n")


if __name__ == "__main__":
    unittest.main()
