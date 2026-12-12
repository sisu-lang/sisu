"""Unit tests for watch_pr.py: python3 -m unittest discover -s scripts -p 'test_*.py'.

Each test runs the script with a fake `gh` on PATH that answers from a table.
"""

import base64
import json
import os
import select
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from typing import Any, override

SCRIPT = Path(__file__).resolve().parent / "watch_pr.py"
FAKE_GH = f"""#!{sys.executable}
import base64, json, os, sys, time
table = json.load(open(os.environ['GH_TABLE']))
key = sys.argv[-1].split('?')[0]
if isinstance(table, list):
    idx_file = os.environ['GH_TABLE'] + '.idx'
    idx = int(open(idx_file).read()) if os.path.exists(idx_file) else -1
    if key == 'repos/sisu-lang/sisu/pulls/7/reviews':
        idx = min(idx + 1, len(table) - 1)
        open(idx_file, 'w').write(str(idx))
    table = table[max(idx, 0)]
if '__wait__' in table and key == 'repos/sisu-lang/sisu/pulls/7/reviews':
    deadline = time.monotonic() + 3.0
    while not os.path.exists(table['__wait__']) and time.monotonic() < deadline:
        time.sleep(0.01)
    if not os.path.exists(table['__wait__']):
        sys.stderr.write('timed out waiting for gate\\n')
        sys.exit(1)
if key not in table or table[key] is None:
    # Real `gh api` writes the JSON error body to stdout before exiting 1.
    print('{{"message":"Not Found"}}')
    sys.exit(1)
answer = table[key]
if isinstance(answer, dict) and '__sleep__' in answer:
    time.sleep(answer['__sleep__'])
    print('2026-11-26T20:17:31Z E: late error')
    sys.exit(0)
if isinstance(answer, dict) and '__b64__' in answer and '--allow-escape-sequences' in sys.argv:
    sys.stdout.buffer.write(base64.b64decode(answer['__b64__']))
    sys.exit(0)
if isinstance(answer, str) and '--allow-escape-sequences' in sys.argv:
    sys.stdout.write(answer)
    sys.exit(0)
# --paginate --slurp: a list of pages. A list over 2 items comes as two pages.
if '--slurp' in sys.argv:
    answer = [answer[:2], answer[2:]] if isinstance(answer, list) and len(answer) > 2 else [answer]
print(json.dumps(answer))
"""
P = "repos/sisu-lang/sisu"


def comment(comment_id: int, login: str, body: str) -> dict[str, Any]:
    return {
        "id": comment_id,
        "user": {"login": login},
        "body": body,
        "path": "a.rs",
        "line": 3,
        "html_url": f"u{comment_id}",
    }


class WatchPr(unittest.TestCase):
    @override
    def setUp(self) -> None:
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir)
        gh = self.dir / "gh"
        gh.write_text(FAKE_GH)
        gh.chmod(gh.stat().st_mode | stat.S_IEXEC)
        self.state = self.dir / "state.json"
        self.table: dict[str, Any] = {
            "user": {"login": "me"},
            f"{P}/pulls/7": {"head": {"sha": "abcdef0123"}},
            f"{P}/pulls/7/reviews": [],
            f"{P}/pulls/7/comments": [],
            f"{P}/issues/7/comments": [],
            f"{P}/commits/abcdef0123/check-runs": {"check_runs": [{"status": "in_progress"}]},
            f"{P}/commits/abcdef0123/check-suites": {
                "check_suites": [
                    {"app": {"slug": "github-actions"}, "status": "completed"},
                    {"app": {"slug": "greptile-apps"}, "status": "queued"},
                ]
            },
        }

    def _env(
        self, polls: list[dict[str, Any]] | None = None, /, **extra_env: str
    ) -> dict[str, str]:
        (self.dir / "table.json").write_text(json.dumps(self.table if polls is None else polls))
        (self.dir / "table.json.idx").unlink(missing_ok=True)
        return {
            **os.environ,
            "PATH": f"{self.dir}:{os.environ['PATH']}",
            "GH_TABLE": str(self.dir / "table.json"),
            "WATCH_PR_POLL": "0",
            "WATCH_PR_LIMIT": "0",
            **extra_env,
        }

    def watch(
        self, polls: list[dict[str, Any]] | None = None, /, **extra_env: str
    ) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, SCRIPT, "7", self.state],
            env=self._env(polls, **extra_env),
            capture_output=True,
            text=True,
            check=False,
        )

    def test_watch_should_print_a_new_comment_once_and_skip_my_own(self) -> None:
        self.table[f"{P}/pulls/7/comments"] = [
            comment(1, "bot", "<b>Fix</b> the line"),
            comment(2, "me", "done"),
        ]
        out = self.watch()
        self.assertEqual(
            (out.returncode, out.stdout), (0, "inline 1 bot a.rs:3: Fix the line u1\n")
        )
        self.assertEqual(self.watch().returncode, 1)

    def test_watch_should_read_every_page(self) -> None:
        self.table[f"{P}/issues/7/comments"] = [comment(i, "bot", f"c{i}") for i in range(3)]
        self.assertEqual(self.watch().stdout.count("comment 2 bot: c2"), 1)

    def test_watch_should_skip_the_in_progress_note_and_wake_on_its_edit(self) -> None:
        note = "<!-- This is an auto-generated comment: review in progress by coderabbit.ai -->"
        self.table[f"{P}/issues/7/comments"] = [comment(5, "coderabbitai[bot]", note)]
        self.assertEqual(self.watch().returncode, 1)
        self.table[f"{P}/issues/7/comments"] = [comment(5, "coderabbitai[bot]", "Summary")]
        self.assertEqual(self.watch().stdout, "comment 5 coderabbitai[bot]: Summary u5\n")

    def test_watch_should_skip_a_bot_comment_that_asks_for_no_action(self) -> None:
        cov = "<!-- sisu-coverage -->\nCoverage: lines 99.0%, regions 98.9%, changed lines"
        for login, body, wakes in (
            ("coderabbitai[bot]", "<a><img></a> No actionable comments were generated.", False),
            ("coderabbitai[bot]", "Actionable comments posted: 2", True),
            ("coderabbitai[bot]", "Fix this. No actionable comments were generated.", True),
            ("github-actions[bot]", f"{cov} 100.0% (44 of 44).", False),
            ("github-actions[bot]", f"{cov}: none.", False),
            ("github-actions[bot]", f"{cov} 97.7% (43 of 44).", True),
            ("github-actions[bot]", f"{cov} 100.0% (1999 of 2000).", True),
            ("someone", "No actionable comments were generated.", True),
        ):
            with self.subTest(body=body):
                self.state.unlink(missing_ok=True)
                self.table[f"{P}/issues/7/comments"] = [comment(5, login, body)]
                self.assertEqual(self.watch().returncode, 0 if wakes else 1)

    def test_watch_should_judge_each_edit_of_a_bot_comment_by_its_new_text(self) -> None:
        path = f"{P}/issues/7/comments"
        self.table[path] = [
            comment(5, "coderabbitai[bot]", "No actionable comments were generated.")
        ]
        self.assertEqual(self.watch().returncode, 1)
        self.table[path] = [comment(5, "coderabbitai[bot]", "Actionable comments posted: 1")]
        self.assertEqual(self.watch().returncode, 0)
        self.table[path] = [
            comment(5, "coderabbitai[bot]", "No actionable comments were generated.")
        ]
        self.assertEqual(self.watch().returncode, 1)

    def test_watch_should_stay_asleep_on_an_edit_of_hidden_text_only(self) -> None:
        for path in (f"{P}/pulls/7/comments", f"{P}/issues/7/comments"):
            with self.subTest(path=path):
                self.state.unlink(missing_ok=True)
                self.table[path] = [comment(5, "bot", "Summary <!-- state a -->")]
                self.assertEqual(self.watch().returncode, 0)
                self.table[path] = [comment(5, "bot", "Summary <!-- state b -->")]
                self.assertEqual(self.watch().returncode, 1)
                self.table[path] = []

    def test_watch_should_wake_on_an_edit_past_the_printed_text(self) -> None:
        long = "a" * 400
        for path in (f"{P}/pulls/7/comments", f"{P}/issues/7/comments"):
            with self.subTest(path=path):
                self.state.unlink(missing_ok=True)
                self.table[path] = [comment(5, "bot", long)]
                self.assertEqual(self.watch().returncode, 0)
                self.table[path] = [comment(5, "bot", long + " more")]
                self.assertEqual(self.watch().returncode, 0)
                self.table[path] = []

    def test_watch_should_wake_on_an_edit_between_angle_brackets(self) -> None:
        for path in (f"{P}/pulls/7/comments", f"{P}/issues/7/comments"):
            with self.subTest(path=path):
                self.state.unlink(missing_ok=True)
                self.table[path] = [comment(5, "bot", "Use Vec<String> here")]
                self.assertEqual(self.watch().returncode, 0)
                self.table[path] = [comment(5, "bot", "Use Vec<u8> here")]
                self.assertEqual(self.watch().returncode, 0)
                self.table[path] = []

    def test_watch_should_judge_a_review_edit_by_the_same_rule_as_a_comment(self) -> None:
        review = {"id": 9, "user": {"login": "bot"}, "state": "COMMENTED", "html_url": "r9"}
        self.table[f"{P}/pulls/7/reviews"] = [dict(review, body="Vec<u8> <!-- state a -->")]
        self.assertEqual(self.watch().returncode, 0)
        self.table[f"{P}/pulls/7/reviews"] = [dict(review, body="Vec<u8> <!-- state b -->")]
        self.assertEqual(self.watch().returncode, 1)
        self.table[f"{P}/pulls/7/reviews"] = [dict(review, body="Vec<i8> <!-- state b -->")]
        self.assertEqual(self.watch().returncode, 0)

    def test_watch_should_wake_on_an_edited_review(self) -> None:
        review = {"id": 9, "user": {"login": "bot"}, "state": "COMMENTED", "html_url": "r9"}
        self.table[f"{P}/pulls/7/reviews"] = [dict(review, body="One")]
        self.assertEqual(self.watch().stdout, "review 9 COMMENTED bot: One r9\n")
        self.table[f"{P}/pulls/7/reviews"] = [dict(review, body="Two")]
        self.assertEqual(self.watch().stdout, "review 9 COMMENTED bot: Two r9\n")

    def test_watch_should_wait_for_a_workflow_that_has_not_started(self) -> None:
        self.table[f"{P}/commits/abcdef0123/check-runs"] = {
            "check_runs": [
                {"status": "completed", "conclusion": "skipped", "name": "plan", "html_url": "u"}
            ]
        }
        self.table[f"{P}/commits/abcdef0123/check-suites"]["check_suites"].append(
            {"app": {"slug": "github-actions"}, "status": "queued"}
        )
        self.assertEqual(self.watch().returncode, 1)

    def test_watch_should_report_a_failed_check_and_then_the_end_of_checks_once(self) -> None:
        runs = f"{P}/commits/abcdef0123/check-runs"
        non_actions = "https://ci.example/job/42abc"
        self.table[f"{P}/actions/jobs/42/logs"] = "2026-11-26T20:17:31Z E: wrong job\n"
        self.table[runs] = {
            "check_runs": [
                {
                    "status": "completed",
                    "conclusion": "failure",
                    "name": "test",
                    "html_url": non_actions,
                },
                {"status": "in_progress"},
            ]
        }
        self.assertEqual(self.watch().stdout, f"checks failed at abcdef01: test {non_actions}\n")
        self.table[runs] = {
            "check_runs": [
                {
                    "status": "completed",
                    "conclusion": "success",
                    "name": "test",
                    "html_url": non_actions,
                }
            ]
        }
        self.assertEqual(
            self.watch().stdout, "checks passed at abcdef01: 1 checks; no review pending\n"
        )
        self.assertEqual(self.watch().returncode, 1)

    def test_ci_done_should_report_when_a_review_is_pending(self) -> None:
        runs = f"{P}/commits/abcdef0123/check-runs"
        self.table[runs] = {
            "check_runs": [
                {
                    "status": "completed",
                    "conclusion": "success",
                    "name": "test",
                    "html_url": "https://example.invalid/check/1",
                }
            ]
        }
        cases: list[tuple[str, dict[str, Any]]] = [
            (
                "in-progress comment",
                {
                    f"{P}/issues/7/comments": [
                        {
                            "id": 1,
                            "user": {"login": "coderabbitai[bot]"},
                            "body": "<!-- This is an auto-generated comment: review in progress -->",
                            "html_url": "https://example.invalid/c/1",
                        }
                    ]
                },
            ),
            (
                "requested reviewer",
                {
                    f"{P}/pulls/7": {
                        "head": {"sha": "abcdef0123"},
                        "requested_reviewers": [{"login": "reviewer"}],
                    }
                },
            ),
            (
                "requested team",
                {
                    f"{P}/pulls/7": {
                        "head": {"sha": "abcdef0123"},
                        "requested_teams": [{"slug": "maintainers"}],
                    }
                },
            ),
        ]
        for label, updates in cases:
            with self.subTest(label=label):
                self.state.unlink(missing_ok=True)
                self.table[f"{P}/issues/7/comments"] = []
                self.table[f"{P}/pulls/7"] = {"head": {"sha": "abcdef0123"}}
                self.table.update(updates)
                out = self.watch()
                self.assertEqual(out.returncode, 0, out.stderr)
                self.assertEqual(
                    out.stdout, "checks passed at abcdef01: 1 checks; review pending\n"
                )

    def test_watch_should_print_stripped_error_lines_of_a_failed_actions_job(self) -> None:
        runs = f"{P}/commits/abcdef0123/check-runs"
        url = "https://github.com/sisu-lang/sisu/actions/runs/99/job/42?pr=7"
        self.table[runs] = {
            "check_runs": [
                {"status": "completed", "conclusion": "failure", "name": "Lint", "html_url": url}
            ]
        }
        long_err = "error[E0308]: " + ("x" * 280)
        capped = f"ERROR second | FAIL third | {long_err}"[:300]
        self.assertEqual(len(capped), 300)
        cases: list[tuple[str, Any, str]] = [
            (
                "bom, ansi, generic exit ignored, cleanup dropped",
                (
                    "\ufeff2026-11-26T20:17:24Z \x1b[31mE: Failed to fetch mirror 403 Forbidden\x1b[0m\n"
                    "2026-11-26T20:17:32Z ##[error]Process completed with exit code 100.\n"
                    "2026-11-26T20:17:32Z Post job cleanup.   \n"
                    "2026-11-26T20:17:32Z ##[error]cleanup noise\n"
                ),
                "E: Failed to fetch mirror 403 Forbidden",
            ),
            (
                "tail of 3 matching lines with 300-char cap and blank/bare timestamps skipped",
                (
                    "2026-11-26T20:17:20Z error: first ignored\n"
                    "2026-11-26T20:17:21Z\n"
                    "2026-11-26T20:17:22Z   \n"
                    "2026-11-26T20:17:23Z ERROR second\n"
                    "2026-11-26T20:17:24Z FAIL third\n"
                    f"2026-11-26T20:17:25Z {long_err}\n"
                ),
                capped,
            ),
            (
                "workflow annotation and clippy error: match before generic exit footer",
                (
                    "2026-11-26T20:17:23Z ##[error]line coverage 98.1% is below 98.5%\n"
                    "2026-11-26T20:17:24Z error: item foo is never used\n"
                    "2026-11-26T20:17:25Z   --> crates/sisuc/src/lib.rs:4:4\n"
                    "2026-11-26T20:17:26Z ##[error]Process completed with exit code 101.\n"
                ),
                "##[error]line coverage 98.1% is below 98.5% | error: item foo is never used",
            ),
            (
                "fallback to cleaned tail when only generic exit matches",
                (
                    "2026-11-26T20:17:24Z plain step one\n"
                    "2026-11-26T20:17:25Z plain step two\n"
                    "2026-11-26T20:17:26Z\n"
                    "2026-11-26T20:17:27Z ##[error]Process completed with exit code 1.\n"
                    "2026-11-26T20:17:28Z Post job cleanup.\n"
                ),
                "plain step one | plain step two | ##[error]Process completed with exit code 1.",
            ),
            (
                "non-utf8 bytes replaced, FAILED matched over plain lines, trailing spaces stripped",
                {
                    "__b64__": base64.b64encode(
                        b"2026-11-26T20:17:30Z running 1 test\n"
                        b"2026-11-26T20:17:31Z FAILED bad byte \xff here   \n"
                    ).decode("ascii")
                },
                "FAILED bad byte \ufffd here",
            ),
        ]
        for label, payload, expected in cases:
            with self.subTest(label=label):
                self.state.unlink(missing_ok=True)
                self.table[f"{P}/actions/jobs/42/logs"] = payload
                out = self.watch()
                self.assertEqual(out.returncode, 0, out.stderr)
                self.assertEqual(
                    out.stdout,
                    f"checks failed at abcdef01: Lint {url}\n  Lint: {expected}\n",
                )

    def test_watch_should_still_report_a_failed_job_when_log_fetch_fails_or_times_out(self) -> None:
        runs = f"{P}/commits/abcdef0123/check-runs"
        url = "https://github.com/sisu-lang/sisu/actions/runs/99/job/43"
        self.table[runs] = {
            "check_runs": [
                {"status": "completed", "conclusion": "failure", "name": "Lint", "html_url": url}
            ]
        }
        failures: tuple[tuple[str, Any, dict[str, str]], ...] = (
            ("http error with json stdout", None, {}),
            ("timeout", {"__sleep__": 0.5}, {"WATCH_PR_LOG_TIMEOUT": "0.05"}),
        )
        for label, payload, extra_env in failures:
            with self.subTest(label=label):
                self.state.unlink(missing_ok=True)
                self.table[f"{P}/actions/jobs/43/logs"] = payload
                out = self.watch(**extra_env)
                self.assertEqual(out.returncode, 0, out.stderr)
                self.assertEqual(out.stdout, f"checks failed at abcdef01: Lint {url}\n")

    def test_watch_should_emit_status_deltas_to_stderr_and_skip_duplicates(self) -> None:
        """GIVEN a pull request whose checks and review state change across polls.
        WHEN watch_pr polls until all checks pass.
        THEN stderr gets one line per status change, and stdout keeps only the pass line.
        """
        note = "<!-- This is an auto-generated comment: review in progress -->"

        def snapshot(
            runs: list[dict[str, Any]], comments: list[dict[str, Any]] | None = None
        ) -> dict[str, Any]:
            return {
                **self.table,
                f"{P}/commits/abcdef0123/check-runs": {"check_runs": runs},
                f"{P}/issues/7/comments": comments or [],
            }

        pending_build = {"status": "in_progress", "name": "build"}
        pending_test = {"status": "queued", "name": "test"}
        pending_lint = {"status": "in_progress", "name": "lint"}
        passed_build = {"status": "completed", "conclusion": "success", "name": "build"}
        passed_lint = {"status": "completed", "conclusion": "success", "name": "lint"}
        in_progress_note = [comment(1, "coderabbitai[bot]", note)]

        polls = [
            snapshot([pending_test, pending_build]),
            snapshot([pending_build, pending_test]),
            snapshot([passed_build, pending_test]),
            snapshot([passed_build, pending_lint]),
            snapshot([passed_build, pending_lint], in_progress_note),
            snapshot([passed_build, pending_lint], in_progress_note),
            snapshot([passed_build, passed_lint]),
        ]
        out = self.watch(polls, WATCH_PR_LIMIT="5")
        self.assertEqual(out.returncode, 0, out.stderr)
        self.assertEqual(out.stdout, "checks passed at abcdef01: 2 checks; no review pending\n")
        expected = [
            r"^waiting at abcdef01: 0 passed, 2 pending \(build, test\), 0 failed; no review pending \(\d+s\)$",
            r"^waiting at abcdef01: 1 passed, 1 pending \(test\), 0 failed; no review pending \(\d+s\)$",
            r"^waiting at abcdef01: 1 passed, 1 pending \(lint\), 0 failed; no review pending \(\d+s\)$",
            r"^waiting at abcdef01: 1 passed, 1 pending \(lint\), 0 failed; review pending \(\d+s\)$",
        ]
        lines = out.stderr.splitlines()
        self.assertEqual(len(lines), len(expected), out.stderr)
        for line, pattern in zip(lines, expected, strict=True):
            self.assertRegex(line, pattern)

    def test_watch_should_print_each_status_line_before_the_next_poll(self) -> None:
        """GIVEN a pull request with one pending check on poll one and a blocked second poll.
        WHEN watch_pr runs in a subprocess.
        THEN stderr prints the status line before the next poll finishes, and stdout prints only
        the pass line.
        """
        gate = self.dir / "go"
        runs_key = f"{P}/commits/abcdef0123/check-runs"
        poll1 = {
            **self.table,
            runs_key: {"check_runs": [{"status": "in_progress", "name": "test"}]},
        }
        poll2 = {
            **self.table,
            "__wait__": str(gate),
            runs_key: {
                "check_runs": [{"status": "completed", "conclusion": "success", "name": "test"}]
            },
        }
        with subprocess.Popen(
            [sys.executable, SCRIPT, "7", self.state],
            env=self._env([poll1, poll2], WATCH_PR_LIMIT="5"),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        ) as proc:
            try:
                assert proc.stderr is not None
                ready, _, _ = select.select([proc.stderr], (), (), 1.5)
                self.assertTrue(ready, "status line did not arrive before next poll")
                line = proc.stderr.readline()
                self.assertIsNone(proc.poll())
                self.assertRegex(
                    line,
                    r"^waiting at abcdef01: 0 passed, 1 pending \(test\), 0 failed; no review pending \(\d+s\)\n$",
                )
            finally:
                gate.touch()
            stdout, stderr = proc.communicate(timeout=5)
            self.assertEqual(proc.returncode, 0, stderr)
            self.assertEqual(stdout, "checks passed at abcdef01: 1 checks; no review pending\n")
            self.assertEqual(stderr, "")

    def test_watch_should_distinguish_comma_in_name_from_separate_pending_names(self) -> None:
        """GIVEN pending checks whose names split commas differently across two polls.
        WHEN watch_pr polls until all checks pass.
        THEN stderr emits two distinct status lines before the pass line.
        """
        runs_key = f"{P}/commits/abcdef0123/check-runs"
        poll1 = {
            **self.table,
            runs_key: {
                "check_runs": [
                    {"status": "in_progress", "name": "build, linux"},
                    {"status": "in_progress", "name": "test"},
                ]
            },
        }
        poll2 = {
            **self.table,
            runs_key: {
                "check_runs": [
                    {"status": "in_progress", "name": "build"},
                    {"status": "in_progress", "name": "linux, test"},
                ]
            },
        }
        poll3 = {
            **self.table,
            runs_key: {
                "check_runs": [
                    {"status": "completed", "conclusion": "success", "name": "build"},
                    {"status": "completed", "conclusion": "success", "name": "linux, test"},
                ]
            },
        }
        out = self.watch([poll1, poll2, poll3], WATCH_PR_LIMIT="5")
        self.assertEqual(out.returncode, 0, out.stderr)
        lines = out.stderr.splitlines()
        self.assertEqual(len(lines), 2, out.stderr)
        self.assertRegex(
            lines[0],
            r'^waiting at abcdef01: 0 passed, 2 pending \("build, linux", test\), 0 failed; no review pending \(\d+s\)$',
        )
        self.assertRegex(
            lines[1],
            r'^waiting at abcdef01: 0 passed, 2 pending \(build, "linux, test"\), 0 failed; no review pending \(\d+s\)$',
        )

    def test_watch_should_keep_pending_name_with_newline_on_one_stderr_line(self) -> None:
        """GIVEN a pending check whose name contains a newline character.
        WHEN watch_pr polls once and times out.
        THEN stderr prints the status on one physical line.
        """
        self.table[f"{P}/commits/abcdef0123/check-runs"] = {
            "check_runs": [{"status": "in_progress", "name": "build\nlinux"}]
        }
        out = self.watch()
        self.assertEqual(out.returncode, 1, out.stderr)
        lines = out.stderr.splitlines()
        self.assertEqual(len(lines), 1, out.stderr)
        self.assertRegex(
            lines[0],
            r'^waiting at abcdef01: 0 passed, 1 pending \("build\\nlinux"\), 0 failed; no review pending \(\d+s\)$',
        )

    def test_watch_should_suppress_duplicate_status_when_pending_names_reorder(self) -> None:
        """GIVEN two polls with the same pending checks in opposite order.
        WHEN watch_pr polls until checks pass.
        THEN stderr prints only one waiting line.
        """
        runs_key = f"{P}/commits/abcdef0123/check-runs"
        poll1 = {
            **self.table,
            runs_key: {
                "check_runs": [
                    {"status": "in_progress", "name": "test"},
                    {"status": "in_progress", "name": "build, linux"},
                ]
            },
        }
        poll2 = {
            **self.table,
            runs_key: {
                "check_runs": [
                    {"status": "in_progress", "name": "build, linux"},
                    {"status": "in_progress", "name": "test"},
                ]
            },
        }
        poll3 = {
            **self.table,
            runs_key: {
                "check_runs": [
                    {"status": "completed", "conclusion": "success", "name": "build, linux"},
                    {"status": "completed", "conclusion": "success", "name": "test"},
                ]
            },
        }
        out = self.watch([poll1, poll2, poll3], WATCH_PR_LIMIT="5")
        self.assertEqual(out.returncode, 0, out.stderr)
        lines = out.stderr.splitlines()
        self.assertEqual(len(lines), 1, out.stderr)
        self.assertRegex(
            lines[0],
            r'^waiting at abcdef01: 0 passed, 2 pending \("build, linux", test\), 0 failed; no review pending \(\d+s\)$',
        )

    def test_watch_should_keep_stdout_unchanged_when_timeout_follows_stderr_status(self) -> None:
        """GIVEN a pull request with one pending check and a zero time limit.
        WHEN watch_pr polls once and times out.
        THEN stderr receives the status line, and stdout prints only the timeout line.
        """
        out = self.watch()
        self.assertEqual(out.returncode, 1)
        self.assertEqual(out.stdout, "no event in 0 s\n")
        self.assertRegex(
            out.stderr,
            r"^waiting at abcdef01: 0 passed, 1 pending, 0 failed; no review pending \(\d+s\)\n$",
        )

    def test_watch_should_print_failed_and_passed_counts_when_failure_was_seen(self) -> None:
        """GIVEN a state file with a seen failure key and one check of each state.
        WHEN watch_pr polls once and hits the time limit.
        THEN stderr prints the passed, pending, and failed counts.
        """
        self.state.write_text(json.dumps(["ci-fail abcdef0123"]))
        self.table[f"{P}/commits/abcdef0123/check-runs"] = {
            "check_runs": [
                {"status": "completed", "conclusion": "success", "name": "build"},
                {"status": "in_progress", "name": "test"},
                {"status": "completed", "conclusion": "failure", "name": "lint", "html_url": "u"},
            ]
        }
        out = self.watch()
        self.assertEqual(out.returncode, 1, out.stderr)
        self.assertEqual(out.stdout, "no event in 0 s\n")
        self.assertRegex(
            out.stderr,
            r"^waiting at abcdef01: 1 passed, 1 pending \(test\), 1 failed; no review pending \(\d+s\)\n$",
        )

    def test_watch_should_keep_last_status_across_a_transient_gh_error(self) -> None:
        """GIVEN a pull request that stays pending around a failed gh api poll.
        WHEN watch_pr polls through the error and recovers before checks pass.
        THEN stderr prints one waiting line, one error line, and no duplicate on recovery.
        """
        runs_key = f"{P}/commits/abcdef0123/check-runs"
        waiting = {
            **self.table,
            runs_key: {"check_runs": [{"status": "in_progress", "name": "test"}]},
        }
        errored = {**self.table, runs_key: None}
        passed = {
            **self.table,
            runs_key: {
                "check_runs": [{"status": "completed", "conclusion": "success", "name": "test"}]
            },
        }
        out = self.watch([waiting, errored, waiting, passed], WATCH_PR_LIMIT="5")
        self.assertEqual(out.returncode, 0, out.stderr)
        self.assertEqual(out.stdout, "checks passed at abcdef01: 1 checks; no review pending\n")
        self.assertNotIn("None (", out.stderr)
        lines = out.stderr.splitlines()
        self.assertEqual(len(lines), 2, out.stderr)
        self.assertRegex(
            lines[0],
            r"^waiting at abcdef01: 0 passed, 1 pending \(test\), 0 failed; no review pending \(\d+s\)$",
        )
        self.assertTrue(lines[1].startswith("gh api failed, trying again:"), lines[1])


if __name__ == "__main__":
    unittest.main()
