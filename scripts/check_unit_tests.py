"""Check unit-test guards on Rust source files under `crates/sisuc/src/`.

Rejects `Instant::now` inside unit tests outside exempt files.
Checks each `rejects(` test in `crates/sisuc/src/mir/tests/certify.rs` for a positive twin
(`Ok(())` or `certifies(`), unless listed in the shrink-only baseline.

Usage: python3 check_unit_tests.py FILE.rs...
"""

import re
import sys
from pathlib import Path

# The tests: an inline `#[cfg(test)] mod name {`, which clippy's items_after_test_module keeps at
# the end of the file. A `#[cfg(test)]` step counter or helper before it is production code.
# shortcut: between the two, the pattern takes blank lines, `//` comments and attributes with one
# level of inner brackets, not a `/* */` comment; add the form when a file uses it.
TESTS = re.compile(
    r"^#\[cfg\(test\)\]\n(?:#\[(?:[^][]|\[[^]]*\])*\]\n|//[^\n]*\n|\n)*"
    r"(?:pub(?:\([^)\n]*\))? )?mod \w+ \{",
    re.MULTILINE,
)

INSTANT_NOW = re.compile(r"\bInstant::now\b")
INSTANT_EXEMPT = (
    "crates/sisuc/src/timings.rs",
    "crates/sisuc/src/fuzz_program.rs",
)

CERTIFY_PATH = "crates/sisuc/src/mir/tests/certify.rs"
TEST_FN = re.compile(
    r"#\[test\](?:\s*#\[(?:[^][]|\[[^]]*\])*\])*\s*fn\s+(\w+)\s*\([^)]*\)\s*(?:->[^{]+)?\{",
    re.DOTALL,
)
REJECTS = re.compile(r"\brejects\(")

RUST_SKIP = re.compile(
    r"//[^\n]*"
    r"|/\*"
    r"|(?<!\w)b?r(?P<hashes>#*)\".*?\"(?P=hashes)"
    r"|(?<!\w)b\"(?:[^\"\\]|\\.)*\""
    r"|\"(?:[^\"\\]|\\.)*\""
    r"|(?<!\w)b?'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}|.)|[^'\\])'",
    re.DOTALL,
)
NON_NEWLINE = re.compile(r"[^\n]")

# Legacy certify.rs tests that call `rejects(` without a positive twin. Shrink-only: remove a
# name as soon as it gains `Ok(())` or `certifies(`, stops calling `rejects(`, or is deleted.
CERTIFY_REJECTS_BASELINE: frozenset[str] = frozenset(
    {
        "a_borrow_through_an_index_should_end_at_a_call_through_a_table",
        "a_read_after_a_conversion_to_any_should_be_rejected",
        "a_read_of_an_owned_argument_after_a_call_through_a_table_should_be_rejected",
        "assignment_to_an_owned_local",
        "borrow_chain_root_released",
        "borrow_into_an_owned_binding",
        "borrow_leaves_its_scope",
        "borrow_not_ended_across_blocks",
        "borrow_reaches_a_return",
        "borrow_should_end_by_a_write_before_its_first_mention_in_a_block",
        "borrow_through_an_element_is_ended_by_a_call",
        "borrow_through_an_index_should_end_at_a_counted_store",
        "borrow_through_an_index_should_end_at_a_counted_take",
        "borrow_through_an_index_should_end_by_make_unique",
        "borrowed_binding_outlives_its_scrutinee",
        "borrowed_operand_whose_owner_a_later_sibling_consumes",
        "borrowed_or_empty_then_read",
        "certify_should_reject_a_mention_when_the_scope_block_is_unreachable",
        "certify_should_reject_a_move_of_a_slice_that_borrows",
        "certify_should_reject_a_release_of_a_slice_that_borrows",
        "certify_should_reject_a_root_write_after_the_last_event_of_a_borrow",
        "certify_should_reject_a_root_write_between_two_events_of_a_borrow",
        "certify_should_reject_a_root_write_while_a_slice_borrows",
        "certify_should_reject_a_safe_slice_that_reads_a_whole_local",
        "certify_should_reject_a_write_through_a_slice_that_borrows",
        "certify_should_report_the_first_violation_of_a_block",
        "chain_member_keeps_its_heads_clobbers",
        "clobber_after_the_last_event_of_a_block",
        "clobber_in_a_covered_block",
        "consuming_argument_read_in_place",
        "copy_never_released",
        "dbg_should_be_rejected_when_it_reads_a_moved_out_local",
        "dominators_of_intersecting_paths",
        "double_release",
        "double_release_before_a_panic",
        "dyn_call_with_mut_receiver_should_reject_read_operand",
        "dyn_call_with_mut_receiver_should_reject_read_without_out_zero",
        "end_of_an_owned_binding",
        "escape_names_the_block_that_leaves",
        "exit_from_a_block_that_skips_the_release",
        "free_of_a_freed_token_is_rejected",
        "free_of_a_local_that_is_not_a_token_is_rejected",
        "index_array_stored_between_take_and_store_should_be_rejected",
        "index_changed_between_take_and_store_should_be_rejected",
        "instability_should_reach_a_borrow_in_an_earlier_block",
        "join_beside_the_scope_block_stays_outside",
        "leak_from_a_branch_of_an_endless_loop",
        "leak_on_a_loop_back_edge",
        "leak_on_the_back_edge_of_an_endless_loop",
        "leak_on_the_some_edge",
        "leak_round_an_unrecorded_cycle",
        "mention_outside_its_scope",
        "missing_release",
        "move_after_a_move_or_a_release",
        "move_into_a_borrowed_position_leaks",
        "move_of_a_borrowed_parameter_is_rejected",
        "out_after_a_second_call_should_be_rejected",
        "out_for_another_local_should_be_rejected",
        "out_with_no_call_should_be_rejected",
        "out_zero_of_a_dyn_call_should_need_its_flag",
        "owned_and_empty_join_then_release",
        "payload_of_an_unstable_borrow_should_keep_its_clobbers",
        "push_onto_a_borrowed_array_should_be_rejected",
        "push_onto_a_moved_out_local_should_be_rejected",
        "push_through_some_should_not_write_a_borrowed_optional_array",
        "read_after_move",
        "read_after_move_before_a_panic",
        "read_at_an_owned_position_is_rejected",
        "read_between_take_and_store_should_be_rejected",
        "read_of_a_binding_after_its_arm_fails",
        "read_of_the_pushed_value_after_the_push_should_be_rejected",
        "read_on_the_none_edge",
        "released_local_comes_back_to_a_scope_release",
        "return_on_a_branch_that_skips_the_release",
        "reuse_of_a_token_twice_is_rejected",
        "scope_release_after_a_release",
        "scope_release_of_a_borrowed_parameter_is_rejected",
        "scope_release_of_an_ended_binding",
        "scrutinee_released_after_its_binding_borrows",
        "slice_that_borrows_should_keep_its_bases_clobbers",
        "store_inside_a_taken_place_should_be_rejected",
        "store_whose_taken_old_value_is_never_released_should_be_rejected",
        "stored_value_read_in_place_should_be_rejected",
        "take_with_no_store",
        "token_leaked_on_one_path_is_rejected",
        "token_scope_released_on_a_continue_edge_is_rejected",
        "two_stores_after_one_take_should_be_rejected",
        "unmentioned_parameter_reaches_a_return",
        "write_into_a_borrowed_array_should_be_rejected",
    }
)


def _matches_path(path: str, suffix: str) -> bool:
    """Return True when `path` equals `suffix` or ends with `/<suffix>`."""
    normalized = path.replace("\\", "/")
    return normalized == suffix or normalized.endswith("/" + suffix)


def _skip_block_comment(text: str, start: int) -> int:
    """Return the index after the nested `/* ... */` comment opened before `start`."""
    depth = 1
    i = start
    end = len(text)
    while i < end and depth > 0:
        pair = text[i : i + 2]
        if pair == "/*":
            depth += 1
            i += 2
        elif pair == "*/":
            depth -= 1
            i += 2
        else:
            i += 1
    return i


def strip_comments_and_strings(text: str) -> str:
    """Replace Rust comments and string or char literals with spaces, keeping line breaks."""
    parts: list[str] = []
    pos = 0
    while (match := RUST_SKIP.search(text, pos)) is not None:
        parts.append(text[pos : match.start()])
        delim = match.group(0)
        if delim == "/*":
            end = _skip_block_comment(text, match.end())
            parts.append("  ")
            parts.append(NON_NEWLINE.sub(" ", text[match.end() : end]))
            pos = end
        else:
            parts.append(NON_NEWLINE.sub(" ", delim))
            pos = match.end()
    parts.append(text[pos:])
    return "".join(parts)


def unit_test_slice(path: str, text: str) -> tuple[str, int]:
    """Return the unit-test slice of `path` and the 0-based line offset before it."""
    normalized = path.replace("\\", "/")
    if (
        normalized.startswith("tests/")
        or "/tests/" in normalized
        or normalized == "tests.rs"
        or normalized.endswith("/tests.rs")
    ):
        return text, 0
    match = TESTS.search(text)
    if match is None:
        return "", 0
    return text[match.start() :], text.count("\n", 0, match.start())


def check_instant_now(path: str, text: str) -> int:
    """Flag `Instant::now` calls inside the unit-test slice of `path`."""
    if any(_matches_path(path, exempt) for exempt in INSTANT_EXEMPT):
        return 0
    test_text, line_offset = unit_test_slice(path, text)
    if not test_text:
        return 0
    bad = 0
    cleaned = strip_comments_and_strings(test_text)
    for lineno, line in enumerate(cleaned.splitlines(), line_offset + 1):
        if INSTANT_NOW.search(line):
            print(f"{path}:{lineno}: unit test calls Instant::now; use a step counter instead")
            bad = 1
    return bad


def _find_body_end(code: str, open_brace: int) -> int:
    """Return the index after the `}` that matches `code[open_brace]`."""
    depth = 1
    i = open_brace + 1
    end = len(code)
    while i < end and depth > 0:
        char = code[i]
        if char == "{":
            depth += 1
        elif char == "}":
            depth -= 1
        i += 1
    return i


def check_certify_rejects(
    path: str,
    text: str,
    baseline: frozenset[str] = CERTIFY_REJECTS_BASELINE,
) -> int:
    """Verify every `rejects(` test in `certify.rs` has a positive twin or is baselined."""
    bad = 0
    code = strip_comments_and_strings(text)
    missing: dict[str, int] = {}
    for match in TEST_FN.finditer(code):
        name = match.group(1)
        brace = match.end() - 1
        body = code[brace : _find_body_end(code, brace)]
        if REJECTS.search(body) and "Ok(())" not in body and "certifies(" not in body:
            missing[name] = 1 + code.count("\n", 0, match.start())
    for name, lineno in sorted(missing.items(), key=lambda item: item[1]):
        if name not in baseline:
            print(
                f"{path}:{lineno}: certify test `{name}` calls rejects( "
                "without Ok(()) or certifies("
            )
            bad = 1
    for name in sorted(baseline - missing.keys()):
        print(f"{path}:1: stale CERTIFY_REJECTS_BASELINE entry `{name}`")
        bad = 1
    return bad


def main(argv: list[str]) -> int:
    """Run unit-test guards on each path in `argv`, and return the exit code."""
    bad = 0
    for path in argv:
        text = Path(path).read_text(encoding="utf-8")
        bad |= check_instant_now(path, text)
        if _matches_path(path, CERTIFY_PATH):
            bad |= check_certify_rejects(path, text)
    return bad


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
